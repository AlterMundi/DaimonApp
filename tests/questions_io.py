#!/usr/bin/env python3
"""Native question journeys through real HTTP, WebSocket and SQLite boundaries.

All accounts, native threads, bot tokens and model responses are synthetic.
No live model, Telegram or Matrix call is made.
"""
import base64
import collections
import hashlib
import http.server
import html
import json
import os
import pathlib
import signal
import socketserver
import socket
import sqlite3
import struct
import subprocess
import sys
import tempfile
import threading
import time
import traceback

# See Journey.wait: CI sets this to give the bounded waits room on a loaded runner.
WAIT_SCALE = max(1.0, float(os.environ.get('TELECODEX_TEST_WAIT_SCALE') or 1))


def client_gone(connection):
    """True when the HTTP client already closed its end (its process exited)."""
    try:
        return connection.recv(1, socket.MSG_PEEK | socket.MSG_DONTWAIT) == b''
    except (BlockingIOError, InterruptedError):
        return False
    except OSError:
        return True


_WEB_JOURNEYS = []


def _watch_web_clients(journey):
    """Register what the in-process dashboard Provider submits to a journey.

    The Provider talks to the receiver through dashboard.provider.control; when
    that module is loaded, its control is wrapped once to hand every accepted
    submission to the live journey whose root holds the socket."""
    import weakref
    if not any(ref() is journey for ref in _WEB_JOURNEYS):
        _WEB_JOURNEYS.append(weakref.ref(journey))
    provider = sys.modules.get('dashboard.provider')
    if provider is None or getattr(provider.control, 'journey_recorded', False):
        return
    original = provider.control

    def control(path, nonce=None, command=None, **options):
        result = original(path, nonce, command, **options)
        if isinstance(command, str):
            for ref in list(_WEB_JOURNEYS):
                live = ref()
                if live is not None and str(path).startswith(str(live.root)):
                    live.record_web_input(command, result)
        return result
    control.journey_recorded = True
    provider.control = control


class Journey:
    def __init__(self, binary, mode, *, state=None, resume=False):
        self.binary, self.mode = binary, mode
        self.temporary = None if state else tempfile.TemporaryDirectory(prefix='telecodex-questions-')
        self.root = pathlib.Path(state) if state else pathlib.Path(self.temporary.name)
        if state:
            self.root.mkdir(parents=True, mode=0o700, exist_ok=resume)
        self.lock = threading.RLock()
        self.updates = collections.deque()
        self.rpc, self.messages, self.answers, self.errors = [], [], [], []
        self.sequence, self.message_id, self.thread_sequence = 0, 500, 0
        self.finished = threading.Event()
        self.question = threading.Event()
        self.delivery_reply = threading.Event()
        owner = self

        class Native(socketserver.BaseRequestHandler):
            def handle(self):
                try:
                    owner.native_connection(self.request)
                except (ConnectionError, OSError):
                    pass  # Deliberate disconnect/restart scenarios.
                except Exception:
                    owner.errors.append(traceback.format_exc())
                    owner.finished.set()

        class NativeServer(socketserver.ThreadingTCPServer):
            allow_reuse_address, daemon_threads = True, True

        self.native = NativeServer(('127.0.0.1', 0), Native)
        threading.Thread(target=self.native.serve_forever, daemon=True).start()

        class Telegram(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                file_id = self.path.rsplit('/', 1)[-1]
                data = getattr(owner, 'media_files', {}).get(file_id)
                if data is None:
                    self.send_error(404)
                    return
                self.send_response(200)
                self.send_header('Content-Length', str(len(data)))
                self.end_headers()
                self.wfile.write(data)

            def do_POST(self):
                method = self.path.rsplit('/', 1)[-1]
                if hasattr(owner,'telegram_methods'):owner.telegram_methods.append(method)
                if hasattr(owner, 'telegram_priority'):
                    owner.telegram_priority.append((method, self.headers.get('X-Telecodex-Priority')))
                raw = self.rfile.read(int(self.headers.get('Content-Length', '0')))
                failure = getattr(owner, 'telegram_failures', {}).get(method)
                if failure is not None:
                    body = (b'proxy error' if method in getattr(owner, 'invalid_telegram_failure_body', ())
                            else json.dumps({'ok': False, 'error_code': failure,
                                             'description': 'Synthetic Bot API failure'}).encode())
                    self.send_response(failure)
                    self.send_header('Content-Length', str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                    return
                if self.headers.get_content_type()=='multipart/form-data':
                    assert hasattr(owner,'multipart_reply'),'Unexpected multipart upload'
                    response=owner.multipart_reply(method,self.headers,raw)
                    if response is False:return
                    body=json.dumps(response).encode()
                    self.send_response(200);self.send_header('Content-Length',str(len(body)));self.end_headers()
                    try:self.wfile.write(body)
                    except (BrokenPipeError,ConnectionResetError):pass
                    return
                payload = json.loads(raw or b'{}')
                if method == 'getMe':
                    result = {'id': 123, 'is_bot': True, 'first_name': 'Fixture',
                              'username': 'FixtureBot', 'has_topics_enabled': True}
                elif method == 'getChatMenuButton':
                    result = getattr(owner, 'menu_button', {'type': 'default'})
                elif method == 'setChatMenuButton':
                    assert payload['chat_id'] == 100
                    owner.menu_button = payload['menu_button']
                    result = True
                elif method == 'getUpdates':
                    with owner.lock:
                        if hasattr(owner, 'poll_offsets'):
                            owner.poll_offsets.append(payload.get('offset') or 0)
                        if client_gone(self.connection):
                            # A poll the stopped Gateway sent before it exited can
                            # reach this handler only after a restart's new update
                            # was queued (a loaded runner delays the handler thread).
                            # Its client is gone: never hand it an update to lose.
                            result = []
                        elif getattr(owner, 'acknowledged_updates', False):
                            # A response can be lost during listener replacement.
                            # Telegram confirms updates only through the next offset.
                            while owner.updates and owner.updates[0]['update_id'] < (payload.get('offset') or 0):
                                owner.updates.popleft()
                            result = list(owner.updates)[:1]
                        else:
                            result = [owner.updates.popleft()] if owner.updates else []
                        # What Gateway was actually handed: only these originals
                        # are expected back after the continuity round trip.
                        owner.delivered_updates = getattr(owner, 'delivered_updates', set()) | {
                            u['update_id'] for u in result}
                    before_poll_reply = getattr(owner, 'before_poll_reply', None)
                    if before_poll_reply is not None:
                        before_poll_reply(result)
                    if not result:
                        time.sleep(.03)
                elif method == 'getFile' and payload.get('file_id') in getattr(owner, 'media_files', {}):
                    file_id = payload['file_id']
                    result = {'file_id': file_id, 'file_unique_id': file_id, 'file_path': 'voice/'+file_id, 'file_size': len(owner.media_files[file_id])}
                elif method == 'createForumTopic' and hasattr(owner, 'created_topic'):
                    result = owner.created_topic(payload)
                elif method == 'editMessageText':
                    with owner.lock:
                        previous=next(m for m,_ in reversed(owner.messages) if m['message_id']==payload['message_id'])
                        result=dict(previous,text=html.unescape(payload['text']))
                        owner.messages.append((dict(result),payload))
                elif method == 'sendMessageDraft' and hasattr(owner, 'observed_draft'):
                    result = owner.observed_draft(payload)
                elif method == 'sendMessage':
                    with owner.lock:
                        owner.message_id += 1
                        result = {'message_id': owner.message_id,
                                  'chat': {'id': payload['chat_id'], 'type': 'private'},
                                  'from': {'id':123,'is_bot':True,'first_name':'Fixture'},
                                  'message_thread_id': payload.get('message_thread_id'),
                                  'text': html.unescape(payload['text'])}
                        if owner.mode == 'wrong_receipt' and payload['text'].startswith('Codex question'):
                            result['message_thread_id'] = 8
                        owner.messages.append((dict(result), payload))
                        if payload['text'].startswith('Codex question'):
                            owner.question.set()
                else:
                    result = True
                if owner.mode == 'restart_gap' and method == 'sendMessage' and payload['text'].startswith('Codex question'):
                    owner.delivery_reply.wait(timeout=10)
                if method == 'sendChatAction' and hasattr(owner, 'before_send_chat_action_reply'):
                    owner.before_send_chat_action_reply(payload)
                if method == 'setMyCommands':
                    owner.command_menu = payload['commands']
                if method in ('getMe', 'setMyCommands') and hasattr(owner, 'before_telegram_startup_reply'):
                    owner.before_telegram_startup_reply(method)
                response = {'ok': True, 'result': result}
                if method == 'sendMessage' and hasattr(owner, 'before_send_message_reply'):
                    override = owner.before_send_message_reply(payload)
                    if override is False:
                        return  # Synthetic receipt lost after the request was observed.
                    if isinstance(override, dict):
                        response = override
                body = json.dumps(response).encode()
                self.send_response(200)
                self.send_header('Content-Length', str(len(body)))
                self.end_headers()
                try:
                    self.wfile.write(body)
                except (BrokenPipeError, ConnectionResetError):
                    pass

            def log_message(self, *_):
                pass

        self.telegram = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Telegram)
        threading.Thread(target=self.telegram.serve_forever, daemon=True).start()
        fake = self.root / 'codex'
        fake.write_text(f'''#!/usr/bin/python3
import os,socket,sys,threading
if sys.argv[1:]==['login','status']:
    print('Logged in using synthetic local auth'); sys.exit(0)
if sys.argv[1:]!=['app-server','proxy']: sys.exit(7)
s=socket.create_connection(('127.0.0.1',{self.native.server_address[1]}),timeout=30)
# Bound connection setup, not an idle native conversation. The owning fixture
# retains its observation deadline and explicitly terminates this proxy.
s.settimeout(None)
def upload():
    while True:
        data=os.read(0,8192)
        if not data: break
        s.sendall(data)
threading.Thread(target=upload,daemon=True).start()
while True:
    data=s.recv(8192)
    if not data: break
    os.write(1,data)
''')
        fake.chmod(0o700)
        token = self.root / 'bot.token'
        token.write_text('synthetic-question-token'); token.chmod(0o600)
        self.config = self.root / 'local.toml'
        self.config.write_text(f'''db_path="{self.root}/state.sqlite"
startup_admin_ids=[100,101]
poll_timeout_seconds=1
edit_debounce_ms=100
[telegram]
bot_token_file="{token}"
api_base="http://127.0.0.1:{self.telegram.server_port}"
show_unfinished_messages=false
[codex]
binary="{fake}"
default_cwd="{self.root}"
default_model="fixture-model"
shared_app_server=true
auto_attach_latest_history=false
import_cli_history=false
import_desktop_history=false
''')
        self.process = None

    def start(self):
        env = {'PATH': '/usr/bin:/bin', 'HOME': str(self.root), 'CODEX_HOME': str(self.root / 'codex-home'),
               'LANG': 'C.UTF-8', 'RUST_LOG': 'warn'}
        env.update(getattr(self, 'extra_env', {}))
        self.process = subprocess.Popen([self.binary, str(self.config)], cwd=self.root, env=env,
                                        stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        self.started = True
        _watch_web_clients(self)

    def wait_control_socket(self, path):
        """A stale socket pathname is not a live receiving process."""
        def ready():
            try:
                with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as client:
                    client.connect(str(path))
                    return not hasattr(socket,'SO_PEERCRED') or int.from_bytes(client.getsockopt(socket.SOL_SOCKET,socket.SO_PEERCRED,12)[:4],sys.byteorder)==self.process.pid
            except OSError:
                return False
        self.wait(ready)

    def stop(self):
        if self.process:
            self.process.send_signal(signal.SIGINT)
            _, error = self.process.communicate(timeout=8 * WAIT_SCALE)
            assert 'synthetic-question-token' not in error
            self.process = None

    # Every journey that leaves a store ends with the common continuity close
    # (core-spec §2.1, M1): every conversation of the store exports, verifies,
    # restores, and each original the test sent is read back exactly once from
    # its own conversation's restored store. A journey opts out only with a
    # reason recorded in docs/runbooks/core-export-verify.md.
    continuity_round_trip = True

    # Engine-neutral observation (core-spec §2.1 rule 3), read from the
    # conversation's continuity bundle rather than from the engine's tables.
    def observe_outcome(self, ref, topic):
        import continuity_observation
        return continuity_observation.outcome(self.binary, self.root / 'state.sqlite', ref, topic)

    def observe_running(self, topic):
        import continuity_observation
        return continuity_observation.running(self.binary, self.root / 'state.sqlite', topic)

    def observe_work(self, ref):
        import continuity_observation
        return continuity_observation.work_outcome(self.binary, self.root / 'state.sqlite', ref)

    def observe_consultations(self):
        import continuity_observation
        return continuity_observation.consultations(self.binary, self.root / 'state.sqlite')

    def observe_consultation(self, ref):
        return next((c['state'] for c in self.observe_consultations() if c['ref'] == ref), None)

    def observe_results(self, body):
        import continuity_observation
        return continuity_observation.results_with_body(self.binary, self.root / 'state.sqlite', body)

    def observe_originals(self):
        import continuity_observation
        return continuity_observation.original_refs(self.binary, self.root / 'state.sqlite')

    def continuity_check(self):
        import continuity_observation
        delivered = getattr(self, 'delivered_updates', set())
        # A conversation the fixture deletes itself (raw SQL) is not expected back.
        removed = getattr(self, 'continuity_removed', set())
        sent = [(100, t, u) for u, t, user in getattr(self, 'sent_originals', ())
                if user == 100 and u in delivered and (100, t) not in removed]
        web = [(c, t, i) for c, t, i in getattr(self, 'web_originals', ()) if (c, t) not in removed]
        return continuity_observation.round_trip(self.binary, self.root / 'state.sqlite', sent,
                                                 archive=getattr(self, 'continuity_media_archive', None), web=web)

    # The test web clients (the in-process dashboard Provider, and the owner
    # CLI through web_control) register each original the receiver accepted,
    # with the conversation it went to, for the continuity close.
    WEB_SUBMIT = ('input submit ', 'input submit-human ', 'input voice submit ', 'input voice submit-human ')

    def web_entry(self):
        """The web client's entry conversation, from the receiver config."""
        import tomllib
        try:
            profile = tomllib.loads(pathlib.Path(self.config).read_text()).get('interaction', {})
        except (OSError, ValueError, AttributeError):
            return None, None
        chat, thread = profile.get('chat_id'), profile.get('topic_id')
        return (chat, thread) if type(chat) is int and type(thread) is int else (None, None)

    def record_web_input(self, command, result):
        """Register what a web client selected and what the receiver accepted.

        A presentation read gives the client the binding of a conversation
        (entry_binding names it); a submission carries the binding it selected.
        The expected conversation of an accepted original is the one its
        binding was read for, else the fixture's configured entry; with neither
        it is recorded as unknown, which fails the close."""
        if not isinstance(result, dict):
            return
        binding, entry = result.get('binding'), result.get('entry_binding')
        if (not any(command.startswith(prefix) for prefix in self.WEB_SUBMIT) and isinstance(binding, str)
                and isinstance(entry, list) and len(entry) > 1 and isinstance(entry[1], dict)
                and type(entry[1].get('chat_id')) is int and type(entry[1].get('thread_id')) is int):
            with self.lock:
                self.__dict__.setdefault('web_bindings', {})[binding] = (entry[1]['chat_id'], entry[1]['thread_id'])
            return
        if not any(command.startswith(prefix) for prefix in self.WEB_SUBMIT):
            return
        try:
            body = json.loads(command[command.index('{'):])
        except ValueError:
            return
        if not isinstance(body, dict) or result.get('id') != body.get('id'):
            return
        # Handed to the conversation's other engine: this store never holds it.
        if result.get('phase') == 'journaled':
            return
        selected = getattr(self, 'web_bindings', {}).get(body.get('binding'))
        chat, thread = selected or self.web_entry()
        with self.lock:
            originals = self.__dict__.setdefault('web_originals', [])
            if not any(i == body['id'] for _, _, i in originals):
                originals.append((chat, thread, body['id']))

    def web_control(self, *arguments, ok=True):
        """The owner CLI as a web client: run, check, and register what it submitted."""
        run = subprocess.run([self.binary, '--control', str(self.config), *map(str, arguments)],
                             capture_output=True, text=True, timeout=20)
        assert (run.returncode == 0) == ok, run.stderr
        reply = json.loads(run.stdout)
        if run.returncode == 0 and isinstance(reply, dict) and reply.get('ok') is True:
            self.record_web_input(' '.join(map(str, arguments)) + ' ', reply.get('result'))
        return reply

    def close(self):
        failure = None
        # Only after a journey that passed: never mask the journey's own failure.
        # A journey whose receiver ran must leave its store: a lost store fails.
        if self.continuity_round_trip and not self.errors and sys.exc_info()[0] is None:
            try:
                if getattr(self, 'started', False) or (self.root / 'state.sqlite').exists():
                    assert (self.root / 'state.sqlite').exists(), ('journey store missing at close', str(self.root))
                    self.continuity_check()
            except BaseException as error:  # Report after the fixture is released.
                failure = error
        self.stop()
        for server in (self.telegram, self.native):
            server.shutdown(); server.server_close()
        if self.temporary is not None:
            self.temporary.cleanup()
        if failure is not None:
            raise failure

    def admit(self, text=None, *, topic=7, user=100, callback=None, reply=None, message_fields=None):
        with self.lock:
            self.sequence += 1
            sender = {'id': user, 'is_bot': False, 'first_name': 'Fixture'}
            if callback:
                message, data = callback
                message = dict(message, message_thread_id=topic)
                update = {'update_id': self.sequence, 'callback_query': {
                    'id': str(self.sequence), 'from': sender, 'data': data, 'message': message}}
            else:
                message = {'message_id': self.sequence, 'message_thread_id': topic,
                           'from': sender, 'chat': {'id': 100, 'type': 'private'}, 'text': text}
                message.update(message_fields or {})
                if reply:
                    message['reply_to_message'] = next((dict(m[0]) for m in self.messages if m[0]['message_id']==reply), {'message_id': reply})
                update = {'update_id': self.sequence, 'message': message}
                self.sent_originals = getattr(self, 'sent_originals', []) + [(self.sequence, topic, user)]
            self.updates.append(update)
            return self.sequence

    def wait(self, condition, seconds=15):
        # A wait returns as soon as its condition holds, so its budget only bounds
        # a real failure. The CI text job runs four Gateways with their fixtures
        # on a four-CPU hosted runner, where the same boundaries can take several
        # times longer than locally (bounded waits of 5-15 s failed at different
        # boundaries across runs). CI scales every budget with
        # TELECODEX_TEST_WAIT_SCALE instead of raising them one by one; the
        # shutdown and SQLITE_SCHEMA retry budgets below scale with it too.
        deadline = time.monotonic() + seconds * WAIT_SCALE
        while time.monotonic() < deadline:
            assert not self.errors, self.errors
            exit_code = self.process.poll() if self.process is not None else None
            if exit_code is not None:
                # A fixture child may still hold the pipe open after its parent exits.
                # Preserve available startup diagnostics without waiting for that child.
                fd = self.process.stderr.fileno()
                os.set_blocking(fd, False)
                try:
                    detail = os.read(fd, 4096).decode(errors='replace')
                except BlockingIOError:
                    detail = ''
                finally:
                    os.set_blocking(fd, True)
                detail = detail.replace('synthetic-question-token', '[redacted]').strip()
                raise AssertionError(f'{self.mode}: bridge exited ({exit_code}); stderr: {detail or "(empty)"}')
            if condition():
                return
            time.sleep(.02)
        raise AssertionError(f'{self.mode}: boundary did not complete; messages={self.messages!r}; rpc={self.rpc!r}')

    def row(self, sql, params=()):
        # Startup migrations may invalidate a concurrently prepared read. Only
        # retry the same SELECT for SQLITE_SCHEMA; never replay fixture mutations
        # or hide another database error behind the readiness poll.
        deadline = time.monotonic() + 2 * WAIT_SCALE
        while True:
            try:
                with sqlite3.connect(self.root / 'state.sqlite') as db:
                    return db.execute(sql, params).fetchall()
            except sqlite3.OperationalError as error:
                if (getattr(error, 'sqlite_errorcode', None) != sqlite3.SQLITE_SCHEMA
                        or not sql.lstrip().upper().startswith('SELECT')
                        or time.monotonic() >= deadline):
                    raise
                time.sleep(.01)

    def controls(self, index, topic=7, *, header=None):
        with self.lock:
            rows = [m for m in self.messages if html.unescape(m[1]['text']).startswith(f'Codex question {index}/') and m[0]['message_thread_id'] == topic and 'inline_keyboard' in m[1].get('reply_markup', {}) and (header is None or header in html.unescape(m[1]['text']))]
            return rows[-1] if rows else None

    def button(self, control, suffix):
        for row in control[1]['reply_markup']['inline_keyboard']:
            for button in row:
                if button.get('callback_data', '').endswith(suffix):
                    if button['callback_data'].startswith('q:') and self.mode != 'restart_gap':
                        # Synthetic HTTP visibility precedes client handling of
                        # its response and the retained native-question receipt.
                        # Click a confirmed control, not an unbound HTTP request.
                        # restart_gap deliberately clicks an uncertain old control.
                        self.wait(lambda: self.row(
                            'SELECT message_id FROM question_messages WHERE message_id=?',
                            (control[0]['message_id'],)))
                    return control[0], button['callback_data']
        raise AssertionError('missing answer control')

    def native_connection(self, sock):
        stream = sock.makefile('rb')
        headers = {}
        while True:
            line = stream.readline()
            if line == b'\r\n': break
            if not line: return
            if b':' in line:
                key, value = line.split(b':', 1); headers[key.strip().lower()] = value.strip()
        accept = base64.b64encode(hashlib.sha1(headers[b'sec-websocket-key'] +
            b'258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest())
        sock.sendall(b'HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: '+accept+b'\r\n\r\n')
        thread = None; turn = None; question_id = None; manifest = None; answered_ids = set()
        def send(value):
            data = json.dumps(value).encode(); size = len(data)
            head = bytes([129, size]) if size < 126 else b'\x81\x7e'+struct.pack('!H',size)
            sock.sendall(head+data)
        def event(method, params):
            send({'method': method, 'params': {'threadId': thread, 'turnId': turn, **params}})
        def finish(status='completed'):
            event('turn/completed', {'turn': {'id': turn, 'status': status}})
            self.finished.set()
        def ask():
            questions = [{'id': 'scope', 'header': 'Scope', 'question': ('Choose the scope' + (' 🌿<body>' * 1000 if self.mode == 'long' else '')),
                'isOther': True, 'isSecret': self.mode == 'secret', 'options': [{'label': 'Small', 'description': 'One increment'},
                                          {'label': 'Large', 'description': 'More work'}]},
                {'id': 'notes', 'header': 'Notes', 'question': 'Any notes?', 'options': None}]
            params = {'threadId': thread, 'turnId': turn, 'itemId': 'question-item',
                      'isBlocking': self.mode != 'async', 'questions': questions}
            # Requests/resolutions from another subscribed thread must be ignored.
            send({'id': 'foreign-question', 'method': 'item/tool/requestUserInput',
                  'params': {**params, 'threadId': 'foreign-thread'}})
            send({'method': 'serverRequest/resolved', 'params': {
                'threadId': 'foreign-thread', 'requestId': question_id}})
            send({'id': question_id, 'method': 'item/tool/requestUserInput', 'params': params})
            send({'id': question_id, 'method': 'item/tool/requestUserInput', 'params': params})
            if self.mode in ('async','multi'):
                event('item/completed', {'item': {'type': 'agentMessage', 'id': 'continuing',
                    'phase': 'commentary', 'text': 'Native work continued while awaiting the answer.'}})
            if self.mode == 'multi':
                send({'id':'parallel-'+thread,'method':'item/tool/requestUserInput','params':{
                    **params,'isBlocking':False,'itemId':'parallel-item','questions':[
                    {'id':'parallel','header':'Parallel','question':'Second independent question','options':None}]}})
        while True:
            first = stream.read(2)
            if len(first) < 2: return
            opcode = first[0] & 15; size = first[1] & 127
            if size == 126: size = struct.unpack('!H',stream.read(2))[0]
            elif size == 127: size = struct.unpack('!Q',stream.read(8))[0]
            mask = stream.read(4); data = stream.read(size)
            if opcode == 8: return
            if opcode != 1: continue
            message = json.loads(bytes(v ^ mask[i%4] for i,v in enumerate(data)))
            method, request_id, params = message.get('method'), message.get('id'), message.get('params', {})
            with self.lock: self.rpc.append(message)
            if method is None and question_id is not None and request_id in (question_id,'parallel-'+thread):
                self.answers.append(message)
                answered_ids.add(request_id)
                if self.mode == 'disconnect':
                    self.finished.set(); return
                event('serverRequest/resolved', {'requestId': request_id})
                if self.mode == 'multi' and len(answered_ids)<2:
                    event('item/completed',{'item':{'type':'agentMessage','id':'continue','phase':'commentary','text':'One answer received; other question remains open.'}})
                    continue
                if self.mode.startswith('durable') or self.mode in ('invalid_tasks','symlink_tasks'):
                    declaration={'schema':'telecodex.human-requests/v1','requests':[
                        {'id':'phone-test','title':'Phone playback','action':'Open the app and report playback.','links':[]},
                        {'id':'approve-copy','title':'Check wording','action':'Check the copy on your phone.','links':[]}]}
                    if self.mode=='invalid_tasks': declaration['requests'][1]['id']='phone-test'
                    if self.mode=='symlink_tasks':
                        target=self.root/'private-control';target.write_text(json.dumps(declaration));manifest.symlink_to(target)
                    else: manifest.write_text(json.dumps(declaration))
                event('item/completed' , {'item': {'type': 'agentMessage', 'id': 'answer',
                    'phase': 'final_answer', 'text': 'Plan completed with the exact native answers.'}})
                finish()
            elif method == 'initialize': send({'id': request_id, 'result': {}})
            elif method == 'collaborationMode/list':
                send({'id': request_id, 'result': {'data': [] if self.mode == 'unsupported' else
                    [{'mode': 'plan'}, {'mode': 'default'}]}})
            elif method in ('thread/start','thread/resume'):
                with self.lock:
                    if method == 'thread/start':
                        self.thread_sequence += 1
                        thread = f'native-topic-{self.thread_sequence + 6}'
                    else:
                        assert params.get('excludeTurns') is True, params
                        thread = params['threadId']
                turn = 'turn-' + thread
                question_id = 17 if self.mode == 'numeric' else 'question-' + thread
                # A metadata-only resume still binds the existing thread and receives live events.
                send({'id': request_id, 'result': {'thread': {'id': thread, 'turns': []}, 'model': 'fixture-model'}})
            elif method == 'thread/name/set': send({'id': request_id, 'result': {}})
            elif method == 'turn/start':
                import re
                match=re.search(r'explicitly declare it in ([^\s]+human-requests.json)',''.join(v['value'] for k,v in sorted(params.get('additionalContext',{}).items()) if k=='telecodex.runtime' or k.startswith('telecodex.runtime.')))
                assert match,params
                manifest=pathlib.Path(match[1])
                assert params['collaborationMode']=={'mode': ('default' if params['input'][0]['text']=='implement after planning' else 'plan'),'settings':{
                    'model':'fixture-model','reasoning_effort':None,'developer_instructions':None}}, params
                send({'id': request_id, 'result': {'turn': {'id': turn}}})
                event('turn/started', {'turn': {'id': turn}})
                if self.mode.startswith('durable') and params['input'][0]['text'].startswith('[Feedback for human request:'):
                    assert thread=='native-topic-7'
                    assert params['input'][0]['text']=='[Feedback for human request: Check wording]\nThe copy is clear.'
                    event('item/completed',{'item':{'type':'agentMessage','id':'feedback-final','phase':'final_answer','text':'Task feedback received on the existing native thread.'}})
                    finish();continue
                if params['collaborationMode']['mode']=='default':
                    event('item/completed', {'item': {'type':'agentMessage','id':'default-answer',
                        'phase':'final_answer','text':'Default mode continued the same native thread.'}})
                    finish()
                else:
                    ask()
            elif method == 'turn/steer':
                send({'id': request_id, 'result': {'turnId': turn}})
            elif method == 'turn/interrupt':
                send({'id': request_id, 'result': {}})
                event('serverRequest/resolved', {'requestId': question_id}); finish('interrupted')
            elif method and request_id is not None:
                send({'id': request_id, 'result': {}})


def scenario(binary, mode):
    j = Journey(binary, mode)
    question_id = 17 if mode == 'numeric' else 'question-native-topic-7'
    try:
        j.start(); original = j.admit('/plan produce a small plan')
        if mode == 'unsupported':
            j.wait(lambda: any('does not advertise plan mode' in m[1]['text'] for m in j.messages))
            assert not any(m.get('method') == 'turn/start' for m in j.rpc)
            assert j.row('SELECT collaboration_mode FROM sessions') == [('plan',)]
            print(json.dumps({'scenario':mode,'no_native_turn_submitted':True}),flush=True); return
        if mode == 'secret':
            j.wait(lambda: any('secret input' in m[1]['text'] for m in j.messages))
            assert not j.controls(1) and not j.answers
            print(json.dumps({'scenario':mode,'secret_not_rendered_in_plaintext':True}),flush=True); return
        if mode == 'wrong_receipt':
            j.wait(lambda: any('delivery did not confirm' in m[1]['text'] for m in j.messages))
            assert not j.answers
            print(json.dumps({'scenario':mode,'unbound_controls_rejected':True}),flush=True); return
        # Concurrent independent requests can both have a first question.
        # Select the Scope request, not whichever first-page control arrived last.
        header = 'Scope' if mode == 'multi' else None
        j.wait(lambda: j.controls(1, header=header))
        first = j.controls(1, header=header)
        assert len([m for m in j.messages if html.unescape(m[1]['text']).startswith('Codex question 1/') and 'inline_keyboard' in m[1].get('reply_markup', {}) and (header is None or header in html.unescape(m[1]['text']))]) == 1
        assert all(len(html.unescape(m[1]['text']).encode('utf-16-le'))//2 <= 4096 for m in j.messages)
        if mode in ('restart', 'restart_gap'):
            if mode == 'restart':
                j.wait(lambda: bool(j.row('SELECT message_id FROM question_messages')))
            j.stop(); j.delivery_reply.set(); j.start()
            j.admit('late reply',reply=first[0]['message_id'])
            j.admit(callback=j.button(first, ':0'))
            j.admit('/questions')
            j.wait(lambda: any(('0 pending for you' in m[1]['text'] or 'No pending questions' in m[1]['text']) for m in j.messages))
            assert not j.answers
            assert sum(m.get('method') == 'turn/start' for m in j.rpc)==1
            assert j.row('SELECT collaboration_mode FROM sessions') == [('plan',)]
            assert j.row('SELECT status FROM incoming_updates WHERE update_id=?',(original,))==[('undetermined',)]
            print(json.dumps({'scenario':mode,'stale_replies_not_replayed':True}),flush=True); return
        if mode == 'stop_phrase':
            # A typed stop order in the topic interrupts its running turn as a
            # scoped control: confirmed visibly, never submitted as a prompt.
            j.admit('pará')
            j.wait(lambda: j.finished.is_set())
            j.wait(lambda: any(html.unescape(m[1]['text']).startswith('Stopped the turn in #') for m in j.messages))
            assert any(m.get('method') == 'turn/interrupt' for m in j.rpc)
            assert not any(m.get('method') in ('turn/start', 'turn/steer') and 'pará' in json.dumps(m, ensure_ascii=False) for m in j.rpc)
            assert sum(m.get('method') == 'turn/start' for m in j.rpc) == 1
            assert not j.answers
            assert j.row("SELECT COUNT(*) FROM audit_log WHERE action='stop_order_interrupt'") == [(1,)]
            print(json.dumps({'scenario':mode,'native_turn_interrupted':True,'stop_order_consumed':True}),flush=True); return
        if mode in ('cancel','stop'):
            if mode == 'stop':
                j.admit(callback=j.button(first, ':text'))
                j.wait(lambda: any('Send your answer as text' in m[1]['text'] for m in j.messages))
                j.admit('/stop')
            else:
                j.admit(callback=j.button(first, ':cancel'))
            j.wait(lambda: j.finished.is_set())
            j.wait(lambda: j.row('SELECT status FROM turns') == [('cancelled',)])
            assert not j.answers
            assert any(m.get('method') == 'turn/interrupt' for m in j.rpc)
            print(json.dumps({'scenario':mode,'native_turn_interrupted':True}),flush=True); return
        if mode == 'async':
            j.wait(lambda: any('Native work continued' in m[1]['text'] for m in j.messages))
            assert j.row('SELECT status FROM turns') == [('running',)]
        if mode == 'roundtrip':
            j.admit(callback=j.button(first, ':0'),user=101)
            j.admit(callback=j.button(first, ':0'),topic=8)
            j.admit(callback=(first[0],j.button(first, ':0')[1].replace(':0:0',':9:0')))
            j.admit('/questions')
            j.wait(lambda: any('Human requests · 1 pending for you' in m[1]['text'] for m in j.messages))
            assert not j.answers
            picker = next(m for m in reversed(j.messages) if 'Human requests · 1 pending for you' in m[1]['text'])
            reopen = picker[1]['reply_markup']['inline_keyboard'][0][0]['callback_data']
            j.admit(callback=(picker[0], reopen))
            j.wait(lambda: j.controls(1)[0]['message_id'] != first[0]['message_id'])
            j.admit(callback=j.button(first, ':0'))
            first = j.controls(1)
        if mode == 'two_topics':
            j.admit('/plan independent second plan',topic=8)
            j.wait(lambda: j.controls(1,8))
            other = j.controls(1,8)
            j.admit(callback=j.button(first, ':0'),topic=8)
            j.admit(callback=j.button(other, ':0'),topic=7)
            j.admit('Other scope',topic=8,reply=other[0]['message_id'])
            j.wait(lambda: j.controls(2,8))
            j.admit('Other notes',topic=8,reply=j.controls(2,8)[0]['message_id'])
            j.wait(lambda: len(j.answers)==1)
            assert j.answers[0] == {'id':'question-native-topic-8','result':{'answers':{
                'scope':{'answers':['Other scope']},'notes':{'answers':['Other notes']}}}}
            j.wait(lambda: j.row('SELECT status FROM turns ORDER BY id') == [('running',),('completed',)])
        if mode == 'multi':
            j.wait(lambda:any('Second independent question' in m[1]['text'] for m in j.messages))
            j.wait(lambda: j.row("SELECT COUNT(*) FROM human_interactions WHERE state='pending'")==[(2,)])
            j.admit('/pending');j.wait(lambda:any('Human requests · 2 pending for you' in m[1]['text'] for m in j.messages))
            picker=next(m for m in reversed(j.messages) if 'Human requests · 2 pending for you' in m[1]['text'])
            control=next(b['callback_data'] for row in picker[1]['reply_markup']['inline_keyboard'] for b in row if 'Parallel' in b['text'])
            previous=next(m for m in reversed(j.messages) if 'Second independent question' in m[1]['text'])
            j.admit(callback=(picker[0],control));j.wait(lambda:any('Second independent question' in m[1]['text'] and m[0]['message_id']!=previous[0]['message_id'] for m in j.messages))
            second=next(m for m in reversed(j.messages) if 'Second independent question' in m[1]['text'])
            j.admit('parallel answer',reply=second[0]['message_id']);j.wait(lambda:len(j.answers)==1)
            j.wait(lambda:j.row("SELECT state FROM human_interactions WHERE json_extract(payload_json,'$.title')='Parallel'")==[('answered',)])
            assert j.row("SELECT state FROM human_interactions WHERE json_extract(payload_json,'$.title')='Scope'")==[('pending',)]
            j.admit('/pending');j.wait(lambda:any('Human requests · 1 pending for you' in m[1]['text'] for m in j.messages))
        option_id = j.admit(callback=j.button(first, ':0'))
        j.wait(lambda: j.controls(2))
        second = j.controls(2)
        j.admit(callback=j.button(first, ':0'))  # Duplicate old control must not answer question two.
        if mode == 'roundtrip':
            j.admit('keep the scope narrow')  # Ordinary steering remains ordinary steering.
            j.wait(lambda: any(m.get('method') == 'turn/steer' for m in j.rpc))
        text_control = None
        if mode != 'numeric':
            text_control = j.admit(callback=j.button(second, ':text'))
            j.wait(lambda: any('Send your answer as text' in m[1]['text'] for m in j.messages))
        if mode in ('implicit_reply', 'force_reply'):
            prompts = [m for m in j.messages if m[1].get('reply_markup', {}).get('force_reply') is True]
            assert prompts and prompts[-1][0]['message_thread_id'] == 7, prompts
            prompt = prompts[-1]
            assert prompt[1]['reply_markup']['input_field_placeholder'] == 'Your answer'
            # HTTP fixture receipt precedes the client's response handling and SQLite commit.
            j.wait(lambda: j.row('SELECT message_id FROM question_messages WHERE message_id=?',
                                 (prompt[0]['message_id'],)))
            # Expired explicit quotes must not consume the armed free-text answer.
            stale_id = j.admit('old question reply', reply=first[0]['message_id'])
            j.wait(lambda: j.row('SELECT status FROM incoming_updates WHERE update_id=?',(stale_id,)) == [('handled',)])
            assert not j.answers
        reply = second[0]['message_id'] if mode == 'numeric' else 77 if mode == 'implicit_reply' else prompt[0]['message_id'] if mode == 'force_reply' else None
        answer_id = j.admit('Exact free text', reply=reply)
        j.wait(lambda: len(j.answers)==(2 if mode in ('two_topics','multi') else 1))
        expected = {'id':question_id,'result':{'answers':{'scope':{'answers':['Small']},
                    'notes':{'answers':['Exact free text']}}}}
        assert j.answers[-1] == expected and len(j.answers) == (2 if mode in ('two_topics','multi') else 1), j.answers
        assert sum(m.get('method') == 'turn/start' for m in j.rpc)==(2 if mode == 'two_topics' else 1)
        j.wait(lambda: all(r==(0,) for r in j.row('SELECT busy FROM sessions')))
        if mode in ('invalid_tasks','symlink_tasks'):
            j.wait(lambda:j.row('SELECT status FROM turns')==[('failed',)])
            assert j.row("SELECT COUNT(*) FROM human_interactions WHERE kind='task'")==[(0,)]
            assert list((j.root/'.telecodex/turns').glob('*/human-requests.json'))
            print(json.dumps({'scenario':mode,'invalid_declaration_retained_without_partial_admission':True}),flush=True);return
        if mode.startswith('durable'):
            j.wait(lambda:j.row('SELECT status FROM turns')==[('completed',)])
            j.stop();j.start();j.admit('/pending')
            j.wait(lambda:any('Human requests · 2 pending for you' in m[1]['text'] for m in j.messages))
            picker=next(m for m in reversed(j.messages) if 'Human requests · 2 pending for you' in m[1]['text'])
            opener=next(b['callback_data'] for row in picker[1]['reply_markup']['inline_keyboard'] for b in row if 'Phone playback' in b['text'])
            j.admit(callback=(picker[0],opener),user=101);j.admit(callback=(picker[0],opener),topic=8)
            j.wait(lambda:len([m for m in j.messages if 'not available for you' in m[1]['text']])>=2)
            j.admit(callback=(picker[0],opener));j.wait(lambda:any(m[1]['text'].startswith('Human request: Phone playback') for m in j.messages))
            task=next(m for m in reversed(j.messages) if m[1]['text'].startswith('Human request: Phone playback'))
            j.admit(callback=j.button(task,':reply'));j.wait(lambda:any(m[1].get('reply_markup',{}).get('force_reply') and m[1]['text'].startswith('Human request: ') for m in j.messages))
            prompt=next(m for m in reversed(j.messages) if m[1].get('reply_markup',{}).get('force_reply') and m[1]['text'].startswith('Human request: '))
            j.wait(lambda:j.row('SELECT message_id FROM human_interaction_messages WHERE message_id=?',(prompt[0]['message_id'],)))
            j.admit(callback=j.button(task,':done'));j.wait(lambda:j.row("SELECT state FROM human_interactions WHERE json_extract(payload_json,'$.title')='Phone playback'")==[('completed',)])
            j.admit('late task reply',reply=prompt[0]['message_id']);j.admit(callback=j.button(task,':done'))
            j.wait(lambda:any('no current answer target' in m[1]['text'] for m in j.messages))
            assert sum(m.get('method')=='turn/start' for m in j.rpc)==1
            assert j.row("SELECT state FROM human_interactions WHERE json_extract(payload_json,'$.title')='Check wording'")==[('pending',)]
            j.admit('/pending');j.wait(lambda:any('Human requests · 1 pending for you' in m[1]['text'] for m in j.messages))
            picker=next(m for m in reversed(j.messages) if 'Human requests · 1 pending for you' in m[1]['text'])
            opener=next(b['callback_data'] for row in picker[1]['reply_markup']['inline_keyboard'] for b in row if 'Check wording' in b['text'])
            j.admit(callback=(picker[0],opener));j.wait(lambda:any(m[1]['text'].startswith('Human request: Check wording') for m in j.messages))
            task=next(m for m in reversed(j.messages) if m[1]['text'].startswith('Human request: Check wording'))
            j.wait(lambda:j.row('SELECT message_id FROM human_interaction_messages WHERE message_id=?',(task[0]['message_id'],)))
            if mode != 'durable':
                before=len(j.messages)
                j.admit(callback=j.button(task,':reply'))
                j.wait(lambda:any(m[1].get('reply_markup',{}).get('force_reply') and m[1]['text'].startswith('Human request: Check wording') for m in j.messages[before:]))
                armed=next(m for m in reversed(j.messages) if m[1].get('reply_markup',{}).get('force_reply') and m[1]['text'].startswith('Human request: Check wording'))
                j.wait(lambda:j.row('SELECT message_id FROM human_interaction_messages WHERE message_id=?',(armed[0]['message_id'],)))
                # Commands and expired explicit task/native quotes must not consume capture.
                ids=[j.admit('/pending'),j.admit('old native answer',reply=first[0]['message_id']),j.admit('old completed task',reply=prompt[0]['message_id'])]
                for update in ids:
                    j.wait(lambda u=update:j.row('SELECT status FROM incoming_updates WHERE update_id=?',(u,))==[('handled',)])
                assert j.row("SELECT state FROM human_interactions WHERE json_extract(payload_json,'$.title')='Check wording'")==[('pending',)]
                if mode in ('durable_restart_capture','durable_stop_capture'):
                    if mode=='durable_restart_capture':
                        j.stop();j.start()
                    else:
                        stopped=j.admit('/stop');j.wait(lambda:j.row('SELECT status FROM incoming_updates WHERE update_id=?',(stopped,))==[('handled',)])
                    previous=len(j.rpc)
                    ordinary=j.admit('ordinary text after clearing selection',reply=77)
                    j.wait(lambda:any(m.get('method')=='turn/start' for m in j.rpc[previous:]))
                    start=next(m for m in j.rpc[previous:] if m.get('method')=='turn/start')
                    assert start['params']['input'][0]['text']=='ordinary text after clearing selection'
                    assert j.row("SELECT state FROM human_interactions WHERE kind='task' AND json_extract(payload_json,'$.title')='Check wording'")==[('pending',)]
                    j.admit('/stop');j.wait(lambda:all(r==(0,) for r in j.row('SELECT busy FROM sessions')))
                    print(json.dumps({'scenario':mode,'cleared_capture_does_not_relabel_ordinary_input':True}),flush=True);return
            feedback=j.admit('The copy is clear.',reply=77 if mode=='durable_implicit' else None if mode=='durable_noquote' else task[0]['message_id'])
            j.wait(lambda:j.row('SELECT status FROM turns ORDER BY id')==[('completed',),('completed',)])
            j.wait(lambda:j.row('SELECT status FROM incoming_updates WHERE update_id=?',(feedback,))==[('settled',)])
            assert j.row("SELECT state FROM human_interactions WHERE json_extract(payload_json,'$.title')='Check wording'")==[('answered',)]
            starts=[m for m in j.rpc if m.get('method')=='turn/start']
            assert len(starts)==2 and starts[0]['params']['threadId']==starts[1]['params']['threadId']
            j.admit('duplicate feedback',reply=task[0]['message_id']);j.wait(lambda:len([m for m in j.messages if 'no current answer target' in m[1]['text']])>=2)
            assert len([m for m in j.rpc if m.get('method')=='turn/start'])==2
            print(json.dumps({'scenario':mode,'two_tasks_survive_native_completion_and_restart':True,'scoped_force_reply_and_stale_controls':True}),flush=True);return
        if mode == 'disconnect':
            # Session busy is cleared before record_turn_finished commits the
            # uncertain answers. Observe that durable outcome before restart;
            # an idle session alone is not a receipt for the answer's result.
            j.wait(lambda: all(j.row('SELECT status FROM incoming_updates WHERE update_id=?',
                                     (update_id,))==[('undetermined',)]
                               for update_id in (option_id, answer_id)))
            for update_id in (option_id, answer_id):
                assert j.row('SELECT status FROM incoming_updates WHERE update_id=?',(update_id,))==[('undetermined',)]
            j.stop(); j.start(); j.admit('late answer',reply=second[0]['message_id']); j.admit('/questions')
            j.wait(lambda: any(('0 pending for you' in m[1]['text'] or 'No pending questions' in m[1]['text']) for m in j.messages))
            assert j.answers == [expected]
            assert sum(m.get('method') == 'turn/start' for m in j.rpc)==1
        else:
            j.wait(lambda: all(r==('completed',) for r in j.row('SELECT status FROM turns')))
            for update_id in (original, option_id, answer_id):
                assert j.row('SELECT status FROM incoming_updates WHERE update_id=?',(update_id,))==[('settled',)]
            if text_control is not None:
                assert j.row('SELECT status FROM incoming_updates WHERE update_id=?',(text_control,))==[('handled',)]
        if mode == 'default':
            default_id = j.admit('/default implement after planning')
            j.wait(lambda: j.row('SELECT status FROM turns ORDER BY id')==[('completed',),('completed',)])
            assert j.row('SELECT collaboration_mode FROM sessions') == [('default',)]
            assert j.row('SELECT status FROM incoming_updates WHERE update_id=?',(default_id,)) == [('settled',)]
            starts=[m for m in j.rpc if m.get('method')=='turn/start']
            assert [m['params']['collaborationMode']['mode'] for m in starts] == ['plan','default']
            assert starts[0]['params']['threadId']==starts[1]['params']['threadId']
            j.wait(lambda: any(m[1].get('text') == 'Default mode continued the same native thread.' for m in j.messages))
        assert any(m.get('method')=='initialize' and m['params']['capabilities']['experimentalApi'] for m in j.rpc)
        print(json.dumps({'scenario':mode,'exact_request_answered_once':True,'new_turns_from_answers':0}),flush=True)
    finally:
        j.close()


if __name__ == '__main__':
    binary = str(pathlib.Path(sys.argv[1]).resolve())
    for mode in sys.argv[2:] or ['implicit_reply','force_reply','roundtrip','async','numeric','long','two_topics','default','cancel','stop','stop_phrase','secret','restart','restart_gap','disconnect','unsupported','wrong_receipt','multi','durable','durable_implicit','durable_noquote','durable_restart_capture','durable_stop_capture','invalid_tasks','symlink_tasks']:
        scenario(binary, mode)
