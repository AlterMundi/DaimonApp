#!/usr/bin/env python3
"""Shared harness of the core parity journeys (core-spec §2.1, M2 gate).

The journeys run against the new core through the test entry
(crates/daimon-test-entry) with the reference adapter's fixture backend. They
use the same kinds of fake surfaces as the old engine's journeys: a fake
Telegram Bot API, the web client and a fake Matrix host. They assert outcomes
only, through engine-neutral observations:

- what the human saw (the fake surfaces' records),
- what the harness received (the fixture's native records),
- the core's observation view (the outcome vocabulary of the M1 bundle).

Everything is synthetic, local and isolated; no model and no network.
"""
import ctypes
import email
import email.policy
import glob
import html
import json
import os
import pathlib
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
import traceback
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import own_processes
import run_scope

# Fixtures run in this run's own process group with a per-run TMPDIR; both are
# gone when the journey ends (run_scope.py).
run_scope.isolate('core-journey')

LIBC = ctypes.CDLL(None)


def child(args, **kwargs):
    """A process of the journey that ends with it, however the journey ends (a
    failed start, a timeout, SIGKILL). Call it from the main thread."""
    return subprocess.Popen(args, preexec_fn=lambda: LIBC.prctl(1, signal.SIGKILL), **kwargs)  # PR_SET_PDEATHSIG


class Releases:
    """The releases of a host: a folder with `bin` of each, `current`, and the line that `daimon-release use` writes of it. What is started from here
    on looks at this one (DAIMON_CORE_RELEASES), as what hears does to know which may serve."""

    def __init__(self, **bins):
        self.tmp = tempfile.TemporaryDirectory(prefix='core-releases-')  # gone with this object
        self.at = pathlib.Path(self.tmp.name)
        for name, at in bins.items():
            (self.at / name).mkdir()
            (self.at / name / 'bin').symlink_to(pathlib.Path(at).resolve())
        os.environ['DAIMON_CORE_RELEASES'] = str(self.at)
        self.serves = None
        self.use(next(iter(bins)))

    def use(self, name):
        link, new = self.at / 'current', self.at / 'current.new'
        new.symlink_to(name)
        new.replace(link)
        with open(self.at / 'deploy-log.txt', 'a') as log:
            log.write(f'2027-01-01T00:00:00Z current: {self.serves} -> {name}\n')
        self.serves = name


# The methods that carry a file.
UPLOADS = ('sendPhoto', 'sendVideo', 'sendAudio', 'sendDocument')
WAIT_SCALE = float(os.environ.get('CORE_JOURNEY_WAIT_SCALE', '1'))
# M4: run the journeys with every entry point resolving the owner from the
# engine flag, set to this engine for every conversation ('' = no flag).
ENGINE = os.environ.get('CORE_JOURNEY_ENGINE', '')
TOKEN = 'TEST'


# The longest multipart boundary the Bot API reads (RFC 2046: 1 to 70
# characters); a longer one is refused with a bare 400.
MAX_BOUNDARY = 70

# The longest message text the Bot API takes, in UTF-16 units after the
# entities are parsed: a longer one is refused with a 400.
MAX_TEXT = 4096


def text_units(body):
    """UTF-16 units of a message's text as Telegram counts it."""
    return len((body.get('text') or '').encode('utf-16-le')) // 2


def read_format(body):
    """The text of a message as a person sees it, in `text`, and as it was sent
    in `x_html`, if it says that it is HTML. Why it is refused, if it is: a tag
    that is not one of Telegram's, or not closed in its order."""
    if (body.get('parse_mode') or '').upper() != 'HTML' or 'text' not in body:
        return None
    sent, opened = body['text'], []
    for end, name in re.findall(r'<(/?)([^\s>]*)[^>]*>', sent):
        if name not in ('a', 'b', 'strong', 'i', 'em', 'u', 's', 'code', 'pre', 'tg-emoji', 'blockquote', 'tg-spoiler'):
            return f'unsupported start tag "{name}"'
        if not end:
            opened.append(name)
        elif not opened or opened.pop() != name:
            return f'unexpected end tag "{name}"'
    if opened:
        return f'can\'t find end tag corresponding to start tag "{opened[-1]}"'
    body['x_html'] = sent
    body['text'] = html.unescape(re.sub(r'<[^>]*>', '', sent))
    return None


def boundary(content_type):
    message = email.message_from_bytes(f'Content-Type: {content_type}\r\n\r\n'.encode(), policy=email.policy.HTTP)
    return message.get_boundary() or ''


def upload(content_type, body):
    """An upload as the human gets it: `file` is its name, type and content."""
    message = email.message_from_bytes(f'Content-Type: {content_type}\r\n\r\n'.encode() + body,
                                       policy=email.policy.HTTP)
    out = {}
    for part in message.iter_parts():
        name, data = part.get_param('name', header='content-disposition'), part.get_payload(decode=True)
        if part.get_filename() is None:
            out[name] = json.loads(data)
        else:
            out['file'] = (part.get_filename(), part.get_content_type(), data)
    return out


# The icons this Telegram gives topics, and the custom emoji of each.
ICONS = {'🚀': '1111', '❤️': '2222'}


class FakeBot:
    """A fake Telegram Bot API: getUpdates, sendMessage, sendPhoto,
    sendVideo, sendAudio, sendDocument, editMessageText, deleteMessage,
    setMessageReaction, sendChatAction, createForumTopic. It
    refuses a text over MAX_TEXT, as Telegram does."""

    def __init__(self):
        self.lock = threading.Condition()
        self.updates = []
        self.next_update = 1
        self.next_message = 1000
        self.sent = []            # messages the bot published (what the human saw)
        self.edits = []           # every edit and deletion of one of them
        self.deleted = []         # those taken away again
        self.drafts = []          # drafts shown while a turn runs
        self.reactions = []
        self.topics = []          # topics created (createForumTopic)
        self.renames = []         # topics renamed (editForumTopic)
        self.icons = []           # icons of topics changed (editForumTopic)
        self.next_thread = 500
        self.actions = []         # chat actions ("typing")
        self.writes = []          # every write attempt, answered or refused
        self.limit_when = None    # predicate (method, body): answer 429 once
        self.refuse_when = None   # predicate (method, body) -> status: refuse every time
        self.refuses_formats = False  # what refuse_when refuses, it does for the format
        self.refusal = None       # what it says of what refuse_when refuses
        self.retry_after = 2
        self.drop_when = None     # predicate: publish, then close without answering
        self.slow_when = None     # predicate -> seconds: publish, then answer that much later
        self.hold_when = None     # predicate: publish, then wait for release before closing
        self.release = threading.Event()
        self.hold_reaction_when = None  # predicate: take one reaction, and answer it only after release
        self.files = {}           # what a human attached, by file id
        self.looked_up = []       # every getFile, by file id
        self.downloads = []
        self.too_big = None       # getFile refuses a larger file, as the cloud Bot API over 20 MB
        self.local_dir = None     # a local Bot API (--local): getFile answers an absolute path there
        self.local_short = {}     # file id -> bytes the local file has yet (still being written)
        self.give = threading.Event()  # cleared: a download waits for it
        self.give.set()
        bot = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *a):
                pass

            def do_GET(self):
                file_id = self.path.rsplit('/', 1)[-1]
                with bot.lock:
                    bot.downloads.append(file_id)
                bot.give.wait(60)
                self.reply(bot.files[file_id])

            def do_POST(self):
                length = int(self.headers.get('Content-Length') or 0)
                body = self.rfile.read(length) or b'{}'
                kind = self.headers.get('Content-Type') or ''
                if kind.startswith('multipart/') and len(boundary(kind)) > MAX_BOUNDARY:
                    # As the Bot API does (2026-12-20, #BrainStorm): a 400
                    # with no body, before anything is read or published.
                    return self.reply(b'', 400)
                body = upload(kind, body) if kind.startswith('multipart/') else json.loads(body)
                method = self.path.rsplit('/', 1)[-1]
                if method in ('sendMessage', *UPLOADS, 'sendMessageDraft', 'setMessageReaction',
                              'editMessageText', 'deleteMessage',
                              'sendChatAction', 'createForumTopic', 'editForumTopic', 'getForumTopicIconStickers'):
                    with bot.lock:
                        misread = read_format(body)
                        limited = bool(bot.limit_when and bot.limit_when(method, body))
                        if limited:
                            bot.limit_when = None
                        refused = bot.refuse_when(method, body) if bot.refuse_when else None
                        long = (method in ('sendMessage', 'sendMessageDraft', 'editMessageText')
                                and text_units(body) > MAX_TEXT)
                        if long:
                            refused = 400
                        if misread:
                            refused = 400
                        elif refused and 'x_html' in body and bot.refuses_formats:
                            misread = 'refused by the test'
                        bot.writes.append(dict(body, x_method=method, t=time.monotonic(), x_limited=limited,
                                               x_refused=refused))
                    if refused:
                        return self.reply({'ok': False, 'error_code': refused,
                                           'description': (bot.refusal or 'Bad Request') + ': message is too long' * long
                                           + f": can't parse entities: {misread}" * bool(misread)}, refused)
                    if limited:
                        return self.reply({'ok': False, 'error_code': 429, 'description': 'Too Many Requests',
                                           'parameters': {'retry_after': bot.retry_after}}, 429)
                if method == 'getUpdates':
                    deadline = time.time() + min(float(body.get('timeout', 0)), 1.0)
                    with bot.lock:
                        while True:
                            ready = [u for u in bot.updates if u['update_id'] >= body.get('offset', 0)]
                            if ready or time.time() >= deadline:
                                break
                            bot.lock.wait(0.05)
                    return self.reply({'ok': True, 'result': ready})
                if method in ('sendMessage', *UPLOADS):
                    with bot.lock:
                        message_id = bot.next_message
                        bot.next_message += 1
                        record = dict(body, message_id=message_id, x_method=method, t=time.monotonic())
                        bot.sent.append(record)
                        drop = bool(bot.drop_when and bot.drop_when(body))
                        slow = bot.slow_when(body) if bot.slow_when else None
                        hold = bool(bot.hold_when and bot.hold_when(body))
                        if drop:
                            bot.drop_when = None
                        if hold:
                            bot.hold_when = None
                        bot.lock.notify_all()
                    if drop:
                        self.close_connection = True
                        self.connection.close()
                        return
                    if hold:
                        bot.release.wait(30)
                        self.close_connection = True
                        try:
                            self.connection.close()
                        except OSError:
                            pass
                        return
                    time.sleep(slow or 0)
                    return self.reply({'ok': True, 'result': {'message_id': message_id}})
                if method in ('editMessageText', 'deleteMessage'):
                    with bot.lock:
                        drop = bool(bot.drop_when and bot.drop_when(dict(body, x_method=method)))
                        why = bot.change(method, body)
                        if drop:
                            bot.drop_when = None
                        bot.lock.notify_all()
                    if drop:
                        self.close_connection = True
                        self.connection.close()
                        return
                    if why:
                        return self.reply({'ok': False, 'error_code': 400, 'description': f'Bad Request: {why}'}, 400)
                    return self.reply({'ok': True, 'result': True if method == 'deleteMessage'
                                       else {'message_id': body['message_id']}})
                if method == 'getFile':
                    bot.looked_up.append(body['file_id'])
                    if body['file_id'] not in bot.files:
                        return self.reply({'ok': False, 'description': 'Bad Request: wrong file_id'}, 400)
                    data = bot.files[body['file_id']]
                    if bot.too_big is not None and len(data) > bot.too_big:
                        return self.reply({'ok': False, 'error_code': 400, 'description': 'Bad Request: file is too big'}, 400)
                    if bot.local_dir is not None:
                        with bot.lock:
                            bot.downloads.append(body['file_id'])
                        path = pathlib.Path(bot.local_dir) / 'documents' / body['file_id']
                        path.parent.mkdir(parents=True, exist_ok=True)
                        path.write_bytes(data[:bot.local_short.get(body['file_id'], len(data))])
                        return self.reply({'ok': True, 'result': {'file_path': str(path), 'file_size': len(data)}})
                    return self.reply({'ok': True, 'result': {'file_path': f'photos/{body["file_id"]}'}})
                if method == 'sendMessageDraft':
                    with bot.lock:
                        bot.drafts.append(dict(body, t=time.monotonic()))
                    return self.reply({'ok': True, 'result': True})
                if method == 'createForumTopic':
                    with bot.lock:
                        thread = bot.next_thread
                        bot.next_thread += 1
                        bot.topics.append(dict(body, message_thread_id=thread, t=time.monotonic()))
                        drop = bool(bot.drop_when and bot.drop_when(body))
                        if drop:
                            bot.drop_when = None
                        bot.lock.notify_all()
                    if drop:
                        self.close_connection = True
                        self.connection.close()
                        return
                    return self.reply({'ok': True, 'result': {'message_thread_id': thread, 'name': body.get('name'),
                                                              'icon_color': 7322096}})
                if method == 'getForumTopicIconStickers':
                    return self.reply({'ok': True, 'result': [{'emoji': e, 'custom_emoji_id': i} for e, i in ICONS.items()]})
                if method == 'editForumTopic' and 'name' not in body:
                    with bot.lock:
                        same = [r['icon_custom_emoji_id'] for r in bot.icons][-1:]
                        bot.icons.append(dict(body, t=time.monotonic()))
                    if same == [body['icon_custom_emoji_id']]:
                        return self.reply({'ok': False, 'error_code': 400, 'description': 'Bad Request: TOPIC_NOT_MODIFIED'}, 400)
                    return self.reply({'ok': True, 'result': True})
                if method == 'editForumTopic':
                    with bot.lock:
                        same = [r['name'] for r in bot.renames if r['message_thread_id'] == body['message_thread_id']][-1:]
                        bot.renames.append(dict(body, t=time.monotonic()))
                    if same == [body['name']]:
                        return self.reply({'ok': False, 'error_code': 400, 'description': 'Bad Request: TOPIC_NOT_MODIFIED'}, 400)
                    with bot.lock:
                        drop = bool(bot.drop_when and bot.drop_when(body))
                        hold = bool(bot.hold_when and bot.hold_when(body))
                        if drop:
                            bot.drop_when = None
                        if hold:
                            bot.hold_when = None
                        bot.lock.notify_all()
                    if drop:
                        self.close_connection = True
                        self.connection.close()
                        return
                    if hold:
                        bot.release.wait(30)
                        self.close_connection = True
                        try:
                            self.connection.close()
                        except OSError:
                            pass
                        return
                    return self.reply({'ok': True, 'result': True})
                if method == 'setMessageReaction':
                    with bot.lock:
                        bot.reactions.append(dict(body, t=time.monotonic()))
                        hold = bool(bot.hold_reaction_when and bot.hold_reaction_when(body))
                        if hold:
                            bot.hold_reaction_when = None
                    if hold:
                        bot.release.wait(30)
                    return self.reply({'ok': True, 'result': True})
                if method == 'sendChatAction':
                    with bot.lock:
                        bot.actions.append(dict(body, t=time.monotonic()))
                    return self.reply({'ok': True, 'result': True})
                self.reply({'ok': False}, 404)

            def reply(self, value, status=200):
                data = value if isinstance(value, bytes) else json.dumps(value).encode()
                try:
                    self.send_response(status)
                    self.send_header('Content-Type', 'application/json')
                    self.send_header('Content-Length', str(len(data)))
                    self.end_headers()
                    self.wfile.write(data)
                except OSError:
                    pass

        self.handler = Handler
        self.server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
        self.server.daemon_threads = True
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.api = f'http://127.0.0.1:{self.server.server_address[1]}/bot{TOKEN}'

    def change(self, method, body):
        """An edit or a deletion of a message the bot sent, or why not."""
        found = next((m for m in self.sent if m['message_id'] == body['message_id']
                      and m.get('chat_id') == body['chat_id']), None)
        if method == 'deleteMessage':
            if found is None:
                return 'message to delete not found'
            self.sent.remove(found)
            self.deleted.append(found)
        elif found is None:
            return 'message to edit not found'
        elif (found.get('text'), found.get('x_html')) == (body['text'], body.get('x_html')):
            return 'message is not modified: specified new message content is exactly the same'
        else:
            found['text'] = body['text']
            found.pop('x_html', None)
            found.update({k: body[k] for k in ('x_html',) if k in body})
        self.edits.append(dict(body, x_method=method, t=time.monotonic()))
        return None

    def take_away(self, message_id):
        """A person deletes one of the bot's messages."""
        with self.lock:
            found = next(m for m in self.sent if m['message_id'] == message_id)
            self.sent.remove(found)
            self.deleted.append(found)

    def restart(self, down_seconds):
        """The Bot API goes away (connection refused) and comes back on the same port."""
        port = self.server.server_address[1]
        self.server.shutdown()
        self.server.server_close()
        time.sleep(down_seconds)
        self.server = ThreadingHTTPServer(('127.0.0.1', port), self.handler)
        self.server.daemon_threads = True
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def send(self, chat, thread, text=None, **extra):
        """The human writes in Telegram. Returns (update_id, message_id)."""
        with self.lock:
            update_id = self.next_update
            self.next_update += 1
            message_id = self.next_message
            self.next_message += 1
            message = {'message_id': message_id, 'chat': {'id': chat}, 'message_thread_id': thread,
                       'from': {'id': 100}, 'date': int(time.time())}
            if text is not None:
                message['text'] = text
            message.update(extra)
            self.updates.append({'update_id': update_id, 'message': message})
            self.lock.notify_all()
        return update_id, message_id

    def messages(self, chat, thread):
        with self.lock:
            return [m for m in self.sent if m.get('chat_id') == chat and m.get('message_thread_id') == thread]

    def close(self):
        self.release.set()
        self.server.shutdown()


class FakeMatrix:
    """A fake Matrix host answering body-status checks; it can stall."""

    def __init__(self):
        self.stalled = threading.Event()
        self.verified = True
        self.calls = 0
        host = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *a):
                pass

            def do_GET(self):
                host.calls += 1
                if host.stalled.is_set():
                    time.sleep(5)
                data = json.dumps({'verified': host.verified}).encode()
                try:
                    self.send_response(200)
                    self.send_header('Content-Length', str(len(data)))
                    self.end_headers()
                    self.wfile.write(data)
                except OSError:
                    pass

        self.server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
        self.server.daemon_threads = True
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.url = f'http://127.0.0.1:{self.server.server_address[1]}'

    def close(self):
        self.server.shutdown()


TOPIC = (-1001, 7)
OTHER = (-1001, 8)
GENERAL = (-1001, 0)


def default_conversations():
    return [
        {'id': 'topic', 'harness': 'reference', 'telegram': list(TOPIC), 'reachable': ['arbiter', 'other']},
        {'id': 'other', 'harness': 'reference', 'telegram': list(OTHER), 'reachable': ['topic']},
        {'id': 'general', 'harness': 'reference', 'telegram': list(GENERAL), 'reachable': ['topic', 'other', 'arbiter']},
        {'id': 'app', 'harness': 'reference', 'reachable': ['arbiter']},
        {'id': 'arbiter', 'harness': 'reference', 'arbiter': True},
    ]


class Entry:
    """The test entry running the new core with the reference adapter."""

    def __init__(self, binary, adapter, profile='journey', telegram=True, matrix=False, core=None, conversations=None,
                 flag=None, bot=None, telegram_poll=True, adapter_state=None,
                 adapter_args=None, adapters=None, placeholders=None, attention=None, pacing_ms=0):
        self.binary = binary
        self.adapter = adapter
        self.root = pathlib.Path(tempfile.mkdtemp(prefix='core-journey-'))
        self.own_bot = bot is None
        self.bot = bot if bot is not None else (FakeBot() if telegram else None)
        self.matrix = FakeMatrix() if matrix else None
        self.adapter_state = pathlib.Path(adapter_state) if adapter_state else self.root / 'state' / 'adapter'
        if flag is None and ENGINE:
            flag = {'store': str(self.root / 'flag.sqlite'), 'engine': ENGINE, 'assign': True}
        self.config = {
            'dir': str(self.root / 'state'),
            'adapter': {'program': adapter, 'profile': profile, 'args': adapter_args or []},
            'adapters': adapters or {},
            'placeholders': placeholders or [],
            'attention': attention,
            'telegram_pacing_ms': pacing_ms,
            'telegram': self.bot.api if self.bot else None,
            'web': '127.0.0.1:0',
            'matrix': self.matrix.url if self.matrix else None,
            'conversations': conversations or default_conversations(),
            # The fixtures' goal steps run no tool: no back-off between them
            # unless a journey asks for it (the core's own tests cover it).
            'core': {'wait_backoff_ms': 0, **(core or {'turn_deadline_ms': 4000, 'interrupt_grace_ms': 500,
                                                     'retry_backoff_ms': 400})},
            'ready_file': str(self.root / 'ready.json'),
            'telegram_poll': telegram_poll,
        }
        if flag:
            self.config['flag'] = flag
        if adapter_state:
            self.config['adapter_state'] = str(adapter_state)
        (self.root / 'config.json').write_text(json.dumps(self.config))
        self.proc = None
        self.log = open(self.root / 'entry.log', 'ab')
        self.start()

    def start(self):
        ready = pathlib.Path(self.config['ready_file'])
        if ready.exists():
            ready.unlink()
        self.proc = subprocess.Popen([self.binary, str(self.root / 'config.json')], stdout=self.log, stderr=self.log)
        deadline = time.time() + 20 * WAIT_SCALE
        while time.time() < deadline:
            if ready.exists() and ready.read_text().strip():
                self.web = 'http://' + json.loads(ready.read_text())['web']
                return
            if self.proc.poll() is not None:
                raise AssertionError('test entry exited: ' + self.tail())
            time.sleep(0.05)
        raise AssertionError('test entry not ready')

    def kill(self, sig=signal.SIGKILL):
        """The Gateway process dies; its adapter workers see their input close."""
        if self.proc and self.proc.poll() is None:
            self.proc.send_signal(sig)
            self.proc.wait(20)

    def restart(self):
        self.kill()
        self.start()

    def tail(self, n=4000):
        self.log.flush()
        return (self.root / 'entry.log').read_bytes()[-n:].decode(errors='replace')

    # ---- web client -------------------------------------------------
    def request(self, method, path, body=None):
        data = json.dumps(body).encode() if body is not None else None
        req = urllib.request.Request(self.web + path, data=data, method=method,
                                     headers={'Content-Type': 'application/json'})
        try:
            with urllib.request.urlopen(req, timeout=10) as r:
                return json.loads(r.read())
        except urllib.error.HTTPError as e:
            return json.loads(e.read() or b'{}') | {'status': e.code}

    def web_send(self, conv, text, client_id, **extra):
        return self.request('POST', f'/v1/conversations/{conv}/messages', {'text': text, 'client_id': client_id, **extra})['original']

    def web_messages(self, conv):
        return self.request('GET', f'/v1/conversations/{conv}/messages')['messages']

    def control(self, conv, op, **extra):
        return self.request('POST', f'/v1/conversations/{conv}/control', {'op': op, **extra})

    def resolve(self, original=None, delivery=None, action='settled'):
        return self.request('POST', '/v1/resolve', {'original': original, 'delivery': delivery, 'action': action})

    def attention(self, conv, kind, key, text):
        """A producer offers an attention return (alert, inbox, mailbox)."""
        return self.request('POST', '/v1/attention', {'conversation': conv, 'kind': kind, 'key': key, 'text': text})

    def controller(self, conv, op):
        return self.request('POST', '/v1/controller', {'conversation': conv, 'op': op})

    def observe(self):
        return self.request('GET', '/v1/observe')

    # ---- observations ------------------------------------------------
    def wait(self, what, pred, timeout=15):
        deadline = time.time() + timeout * WAIT_SCALE
        last = None
        while time.time() < deadline:
            try:
                last = self.observe()
                if pred(last):
                    return last
            except OSError:
                pass
            time.sleep(0.05)
        raise AssertionError(f'timed out waiting for {what}\n{json.dumps(summary(last), indent=1)[:6000]}\n{self.tail()}')

    def idle(self, seconds):
        time.sleep(seconds * WAIT_SCALE)
        return self.observe()

    def telegram_original(self, obs, update_id):
        return next((o for o in obs['originals'] if o.get('dedup') == f'tg:{update_id}'), None)

    def web_original(self, obs, client_id):
        return next((o for o in obs['originals'] if o.get('dedup') == f'web:{client_id}'), None)

    def wait_outcome(self, find, outcome, timeout=15):
        return self.wait(f'outcome {outcome}', lambda o: (find(o) or {}).get('outcome') == outcome, timeout)

    def native_records(self):
        """What the harness received: the fixture's native records."""
        out = []
        for path in glob.glob(str(self.adapter_state / 'native-*.json')):
            try:
                out.append(json.loads(pathlib.Path(path).read_text()))
            except (OSError, ValueError):
                pass
        return out

    def received(self, original_id):
        """How many times the harness received an original (submit or steer)."""
        return sum(1 for r in self.native_records() for h in r['history'] if h['original'] == original_id)

    def close(self):
        self.kill()
        # What outlives the entry does not outlive the test: workers that
        # finish a turn.
        own_processes.end(self.root, sig=signal.SIGKILL)
        if self.bot and self.own_bot:
            self.bot.close()
        if self.matrix:
            self.matrix.close()
        self.log.close()
        if os.environ.get('CORE_JOURNEY_KEEP'):
            print('kept', self.root)
        else:
            shutil.rmtree(self.root, ignore_errors=True)


def quiesce_new_engine(e, conv, handover, timeout=15):
    """R2 on the core that gives it away: wait until the conversation is quiet under the
    handover hold, ask the external writer to yield for this handover (it
    stays yielded until the handover ends), end the worker, and wait until it
    is at rest with no writer left. Returns the evidence for the flag, or
    'none' (then the conversation stays on its engine)."""
    def rest():
        return e.request('GET', f'/v1/handover/rest/{conv}')

    def quiet(r):
        x = r.get('rest') or {}
        return x.get('held') and not x.get('running_turn') and not x.get('in_flight') and not x.get('delivering')

    e.wait('quiet under the hold', lambda _: quiet(rest()), timeout)
    e.request('POST', '/v1/handover/yield-writer', {'conversation': conv, 'handover': handover})
    deadline = time.time() + 3 * WAIT_SCALE
    while rest()['writer'] is None and time.time() < deadline:
        time.sleep(0.05)
    ended = e.request('POST', '/v1/handover/end-writer', {'conversation': conv})
    if 'writer' not in ended:
        return 'none'
    e.wait('at rest with no writer left', lambda _: rest()['at_rest'], timeout)
    return 'not-declared' if ended['writer'] == 'not_declared' else ended['evidence']


def summary(obs):
    if not obs:
        return obs
    return {
        'conversations': obs['conversations'],
        'originals': [{k: o[k] for k in ('id', 'conversation', 'text', 'outcome', 'answers')} for o in obs['originals']],
        'turns': [{k: t[k] for k in ('id', 'conversation', 'state', 'originals', 'continuation')} for t in obs['turns']],
        'deliveries': [{k: d[k] for k in ('id', 'kind', 'text', 'state', 'covers')} for d in obs['deliveries']],
    }


def answers(obs, original_id, kind='answer'):
    return [d for d in obs['deliveries'] if d['kind'] == kind and original_id in d['covers']]


def check_j1_invariants(entry, obs, replay_allowed=()):
    """The parity soak's J1 invariants, engine-neutral:
    lost_original, unsafe_replay, partial_marked_complete,
    no_visible_status_or_reply, reply_without_native_terminal."""
    turns = {t['id']: t for t in obs['turns']}
    if entry.bot:
        for u in entry.bot.updates:
            text = u['message'].get('text') or u['message'].get('caption') or ''
            if text.startswith('/'):
                continue
            assert entry.telegram_original(obs, u['update_id']), f'lost_original: update {u["update_id"]}'
    for o in obs['originals']:
        if o['author']['kind'] != 'human':
            continue
        if o['id'] not in replay_allowed:
            assert entry.received(o['id']) <= 1, f'unsafe_replay: {o["id"]} received {entry.received(o["id"])} times'
        assert o['answers'] <= 1, f'{o["id"]} answered {o["answers"]} times'
        if o['outcome'] == 'settled':
            ds = answers(obs, o['id'])
            assert ds, f'no_visible_status_or_reply: {o["id"]}'
            parts = {d['part'] for d in ds if d['turn'] == ds[0]['turn']}
            assert len(parts) == ds[0]['parts'], f'partial_marked_complete: {o["id"]} {parts}'
            for d in ds:
                assert turns[d['turn']]['result'], f'reply_without_native_terminal: {d["id"]}'
        if o['outcome'] in ('uncertain', 'retained_unsent'):
            assert answers(obs, o['id'], 'notice'), f'no_visible_status_or_reply: {o["id"]} {o["outcome"]}'


def run(cases):
    """Runs journey cases given as (name, function); exits non-zero on failure."""
    failed = []
    only = os.environ.get('CORE_JOURNEY_CASE')
    for name, fn in cases:
        if only and only not in name:
            continue
        start = time.time()
        try:
            fn()
            print(f'PASS {name} ({time.time() - start:.1f}s)', flush=True)
        except Exception as e:  # noqa: BLE001 - report every failing case
            failed.append(name)
            print(f'FAIL {name}: {e}', flush=True)
            print(traceback.format_exc(), end='', flush=True)
    if failed:
        print('failed:', ', '.join(failed))
        sys.exit(1)


def binaries():
    if len(sys.argv) < 3:
        print(f'usage: {sys.argv[0]} <daimon-test-entry> <daimon-reference-adapter>')
        sys.exit(2)
    return sys.argv[1], sys.argv[2]
