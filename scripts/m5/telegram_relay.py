#!/usr/bin/env python3
"""Plain-HTTP to Bot API relay for the M5 test move (docs/core-m5-test-move.md).

The test entry (the new core's host) speaks plain HTTP only. This relay listens
on loopback, adds the bot token read from a file (it never appears in a
command line or in the core's configuration) and forwards only the writes the
entry makes (messages, drafts and "typing"), only to the one test
conversation, the creation of a topic in its chat (#1778) and a new name for
the conversation's own topic, or a new icon (`editForumTopic`, #1825; the icons there are, `getForumTopicIconStickers`). A reaction (#1776) goes only on a message of --human in this
conversation that the engine flag's journal holds for the new engine, and only
with one of the stage emojis (or none, to take it away). A text is edited, or
deleted, only in a message this relay sent to this conversation (#1931): it
knows them from the answers of Telegram, and after a restart from --log. A file goes as multipart/form-data, with the same filter.
`downloadFile` gives the bytes of a file, by its file id (getFile and the
download in one; only the bytes come back), only to who sends the secret of
--secret-file (a file of 0600 that the entry reads too), and only of one that a
message in this conversation (of anyone) brings while it waits in the engine
flag's journal for the new engine. Without these three no file is given, and what
is refused is not looked up. Files are downloaded from --download-api (default:
--api, the cloud Bot API, which gives no file over 20 MB): a local Bot API server
(`telegram-bot-api --local`, the host's http://127.0.0.1:8081) answers getFile
with an absolute path on this host, and that file is copied (#1844). A file of
up to --max-download bytes (default 2 GiB) is streamed to the entry, never held
in memory:

  telegram_relay.py --token-file FILE --listen 127.0.0.1:PORT --chat CHAT --thread THREAD
                    --journal FLAG_STORE --human ID --secret-file FILE
                    [--download-api http://127.0.0.1:8081] [--max-download BYTES]

The entry's Bot API base is then http://127.0.0.1:PORT/bot (no token).
getUpdates is refused: the old engine's TeleDaimon stays the only poller.
"""
import argparse
import contextlib
import email
import email.policy
import hmac
import http.client
import json
import os
import pathlib
import sqlite3
import stat
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

ALLOWED = {'sendMessage', 'sendMessageDraft', 'sendChatAction'}
# A reaction carries no topic (M5 review r1), so the per-topic filter cannot
# keep it inside the conversation: it is let through only on a message the
# journal holds for this conversation (`reacts`), and only with these.
REACTION = 'setMessageReaction'
STAGE_EMOJIS = {'👀', '✍', '👌', '😱', '😴'}
# A new topic in this chat (#1778): a topic has no thread yet, so it is let
# through on the chat alone, with only these fields.
CREATE_TOPIC = 'createForumTopic'
# The texts of a turn are added to one message by edits (#1931). They name no
# topic either, and a bot that is an administrator may delete anyone's message:
# only a message this relay sent here, with only these fields.
CHANGES = {'editMessageText': {'chat_id', 'message_id', 'text'}, 'deleteMessage': {'chat_id', 'message_id'}}
# How the text of an edit is read, if it says so: as a message's own.
FORMAT = {'editMessageText': {'parse_mode'}}
CREATE_TOPIC_FIELDS = {'chat_id', 'name', 'icon_color', 'icon_custom_emoji_id'}
# The person's /rename of this conversation's own topic (#1825): only its
# chat and thread, and only a new name, or only an icon: a custom emoji's id,
# or nothing for the default one.
EDIT_TOPIC = 'editForumTopic'
EDIT_TOPIC_FIELDS = {'chat_id', 'message_thread_id'}
TOPIC_ICONS = 'getForumTopicIconStickers'


def new_look(payload):
    """Whether this changes the name, or the icon, and nothing else."""
    what = set(payload) - EDIT_TOPIC_FIELDS
    name, icon = payload.get('name'), payload.get('icon_custom_emoji_id')
    return (what == {'name'} and isinstance(name, str) and name.strip() != '' and len(name) <= 128
            or what == {'icon_custom_emoji_id'} and isinstance(icon, str) and len(icon) <= 64
            and (icon == '' or icon.isascii() and icon.isdigit()))


# The methods that upload a file, and the field that carries it.
UPLOADS = {'sendPhoto': 'photo', 'sendVideo': 'video', 'sendAudio': 'audio', 'sendDocument': 'document'}
# The largest file the entry is given by default (--max-download): what a local
# Bot API server gives (2 GB); the cloud one gives no file over 20 MB.
MAX_DOWNLOAD = 2 * 1024 * 1024 * 1024
# How much of a file is read and written at once.
PIECE = 256 * 1024
# The largest file a bot may send (50 MB), with its form around it.
MAX_BODY = 51_000_000


# How long a connection to the Bot API may take to be made, by address: less in
# all than the entry waits for a text, so that it reads that nothing was sent.
CONNECT = 4


class NotSent(OSError):
    """No connection was made: not a byte of the request was written."""


def forward(request, timeout):
    """urlopen, which tells the two apart: NotSent when its first connection was
    not made (a name that does not resolve, a refusal, no answer to the
    connection or to its TLS), and any other error for what may have arrived.
    urllib gives URLError for both."""
    began = []

    def connection(base):
        class Connection(base):
            def connect(self):
                self.timeout = min(CONNECT, timeout)
                try:
                    super().connect()
                except OSError as e:
                    if began:  # a redirect: the first request was written
                        raise
                    raise NotSent(type(e).__name__) from e
                began.append(True)
                self.sock.settimeout(timeout)
        return Connection

    class Plain(urllib.request.HTTPHandler):
        def http_open(self, req):
            return self.do_open(connection(http.client.HTTPConnection), req)

    class Tls(urllib.request.HTTPSHandler):
        def https_open(self, req):
            return self.do_open(connection(http.client.HTTPSConnection), req, context=self._context)

    try:
        return urllib.request.build_opener(Plain, Tls).open(request, timeout=timeout)
    except urllib.error.HTTPError:
        raise
    except urllib.error.URLError as e:
        raise e.reason if isinstance(e.reason, OSError) else e from None


class TooLarge(Exception):
    """A file over --max-download."""


def form(content_type, body):
    """The fields of an upload: texts, and (file name, size) for a file.
    Raises ValueError when it is not a form that names each field once."""
    head = f'Content-Type: {content_type}\r\n\r\n'.encode('latin-1')
    message = email.message_from_bytes(head + body, policy=email.policy.HTTP)
    if not message.is_multipart():
        raise ValueError('not a form')
    fields = {}
    for part in message.iter_parts():
        name = part.get_param('name', header='content-disposition')
        if not name or name in fields:
            raise ValueError('a field without a name, or twice')
        data = part.get_payload(decode=True)
        file_name = part.get_filename()
        fields[name] = data.decode() if file_name is None else (file_name, len(data))
    return fields


def brings(update, file_id):
    """Whether the message of an update brings this file, itself: what it
    quotes or answers does not count. Anyone's message in this conversation
    counts (2026-12-19); the journal holds only this conversation's."""
    message = update.get('message') or update.get('edited_message') or {}
    files = [f for v in message.values() for f in (v if isinstance(v, list) else [v]) if isinstance(f, dict)]
    return any(f.get('file_id') == file_id for f in files)


def waits(journal, conversation, human, file_id):
    """Whether a message in this conversation, of anyone, that its entry has
    not settled yet brings this file. `human` is kept for the reactions'
    check and the command line; it no longer limits downloads."""
    if not journal or not isinstance(file_id, str):
        return False
    with contextlib.closing(sqlite3.connect(pathlib.Path(journal).resolve().as_uri() + '?mode=ro', uri=True, timeout=10)) as db:
        found = db.execute("SELECT payload FROM journal WHERE conversation = ? AND entry = 'telegram'"
                           " AND taken_by = 'new' AND applied = 0", (conversation,))
        return any(brings(json.loads(payload), file_id) for payload, in found)


def reacts(journal, conversation, chat, thread, human, payload):
    """Whether a reaction may go on this message: one stage emoji or none, on
    a message of this person in this chat and thread that the journal holds
    for the new engine, settled or not."""
    message_id, reaction = payload.get('message_id'), payload.get('reaction')
    if not journal or human is None or payload.get('chat_id') != chat:
        return False
    if not isinstance(message_id, int) or isinstance(message_id, bool) or not isinstance(reaction, list):
        return False
    if len(reaction) > 1 or set(payload) - {'chat_id', 'message_id', 'reaction'}:
        return False
    for r in reaction:
        if not isinstance(r, dict) or set(r) != {'type', 'emoji'} or r['type'] != 'emoji' \
                or r['emoji'] not in STAGE_EMOJIS:
            return False
    with contextlib.closing(sqlite3.connect(pathlib.Path(journal).resolve().as_uri() + '?mode=ro', uri=True, timeout=10)) as db:
        found = db.execute("SELECT payload FROM journal WHERE conversation = ? AND entry = 'telegram'"
                           " AND taken_by = 'new'", (conversation,))
        for payload_json, in found:
            message = (json.loads(payload_json) or {}).get('message') or {}
            if (message.get('message_id') == message_id
                    and (message.get('from') or {}).get('id') == human
                    and (message.get('chat') or {}).get('id') == chat
                    and message.get('message_thread_id') == thread):
                return True
    return False


def sent_before(log, conversation):
    """The messages an earlier run of this relay sent to this conversation."""
    found = set()
    if log and os.path.exists(log):
        with open(log, errors='replace') as lines:
            for line in lines:
                if '"message_id"' not in line:
                    continue
                try:
                    entry = json.loads(line)
                except ValueError:
                    continue
                if entry.get('conversation') == conversation and isinstance(entry.get('message_id'), int):
                    found.add(entry['message_id'])
    return found


def shared(path):
    """The secret of a file that only its user can read."""
    if os.stat(path).st_mode & 0o077:
        sys.exit(f'{path}: others can read the secret')
    secret = pathlib.Path(path).read_text().strip()
    if len(secret) < 32:
        sys.exit(f'{path}: the secret is shorter than 32 characters')
    return secret.encode()


def main():
    p = argparse.ArgumentParser()
    p.add_argument('--token-file', required=True)
    p.add_argument('--listen', default='127.0.0.1:0')
    p.add_argument('--chat', type=int, required=True)
    p.add_argument('--thread', type=int, required=True)
    p.add_argument('--journal', default=None, help='the engine flag store: whose files may be downloaded')
    p.add_argument('--human', type=int, default=None, help='the paired human: only files of this person')
    p.add_argument('--secret-file', default=None, help='the secret a download must bring, shared with the entry')
    p.add_argument('--log', default=None)
    p.add_argument('--api', default='https://api.telegram.org', help='another Bot API (tests)')
    p.add_argument('--download-api', default=None,
                   help='the Bot API files are downloaded from (default: --api); a local one (--local) answers '
                        'getFile with an absolute path on this host, which is copied')
    p.add_argument('--getfile-timeout', type=float, default=900,
                   help='seconds a getFile may take: a local Bot API answers once it has the whole file (default 900)')
    p.add_argument('--max-download', type=int, default=MAX_DOWNLOAD,
                   help='the largest file given to the entry, in bytes (default 2 GiB)')
    a = p.parse_args()
    downloads = (a.download_api or a.api).rstrip('/')
    token = open(a.token_file).read().strip()
    secret = shared(a.secret_file) if a.secret_file else None
    host, port = a.listen.rsplit(':', 1)
    conversation = f'{a.chat}:{a.thread}'
    mine = sent_before(a.log, conversation)
    out = open(a.log, 'a', buffering=1) if a.log else sys.stderr

    def note(entry):
        # Every line carries its time, so the driver's close can tell that the
        # log covers the whole run (M5 review r2).
        print(json.dumps({'at': time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime()), **entry}), file=out)

    def opened(stack, path):
        """The file getFile named, to read, and its length. A local Bot API
        gives an absolute path on this host: the file itself. Otherwise it is
        downloaded; one whose length is not announced is first written to a
        private temporary file, never held in memory."""
        if os.path.isabs(path):
            source = stack.enter_context(open(path, 'rb'))
            facts = os.fstat(source.fileno())
            if not stat.S_ISREG(facts.st_mode):
                raise OSError('not a regular file')
            return source, facts.st_size
        source = stack.enter_context(urllib.request.urlopen(
            f'{downloads}/file/bot{token}/{urllib.parse.quote(path)}', timeout=20))
        announced = source.headers.get('Content-Length')
        if announced is not None:
            return source, int(announced)
        spool = stack.enter_context(tempfile.TemporaryFile())
        copied = 0
        while piece := source.read(PIECE):
            copied += len(piece)
            if copied > a.max_download:
                raise TooLarge()
            spool.write(piece)
        spool.seek(0)
        return spool, copied

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def reply(self, code, body):
            self.send(code, 'application/json', json.dumps(body).encode())

        def send(self, code, kind, data):
            self.send_response(code)
            self.send_header('Content-Type', kind)
            self.send_header('Content-Length', str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def download(self, body):
            """The bytes of one file, as they come: its path and the token stay
            here, and a file of any size is never held in memory."""
            given = (self.headers.get('X-Relay-Secret') or '').encode()
            if secret is None or not hmac.compare_digest(given, secret):
                note({'refused': 'downloadFile', 'reason': 'not the entry'})
                return self.reply(403, {'ok': False, 'description': 'relay: not the entry'})
            try:
                file_id = json.loads(body)['file_id']
                if not waits(a.journal, f'{a.chat}:{a.thread}', a.human, file_id):
                    note({'refused': 'downloadFile', 'reason': 'of no message that waits here'})
                    return self.reply(403, {'ok': False, 'description': 'relay: of no message that waits here'})
                asked = urllib.request.Request(f'{downloads}/bot{token}/getFile', data=json.dumps({'file_id': file_id}).encode(),
                                               headers={'Content-Type': 'application/json'}, method='POST')
                with urllib.request.urlopen(asked, timeout=a.getfile_timeout) as r:
                    found = json.load(r)['result']
                path, declared = found['file_path'], found.get('file_size')
                with contextlib.ExitStack() as stack:
                    source, length = opened(stack, path)
                    if isinstance(declared, int) and not isinstance(declared, bool) and declared > 0 \
                            and length != declared:
                        # Not the whole file Telegram has (a local Bot API may
                        # still be writing it): nothing is given, the entry asks again.
                        note({'refused': 'downloadFile', 'reason': 'incomplete', 'bytes': length, 'declared': declared})
                        return self.reply(502, {'ok': False, 'description': 'relay: incomplete'})
                    if length > a.max_download:
                        note({'refused': 'downloadFile', 'reason': 'too large', 'bytes': length})
                        return self.reply(413, {'ok': False, 'description': 'relay: too large'})
                    self.send_response(200)
                    self.send_header('Content-Type', 'application/octet-stream')
                    self.send_header('Content-Length', str(length))
                    self.end_headers()
                    left = length
                    try:
                        while left:
                            piece = source.read(min(PIECE, left))
                            if not piece:
                                break
                            self.wfile.write(piece)
                            left -= len(piece)
                    except (OSError, http.client.HTTPException):
                        # The head is sent: no other answer may follow it.
                        pass
                    if left:
                        # The entry reads less than announced: it is not whole.
                        self.close_connection = True
                        note({'method': 'downloadFile', 'status': 200, 'cut_short': left})
                        return None
            except urllib.error.HTTPError as e:
                note({'method': 'downloadFile', 'status': e.code})
                return self.reply(e.code, {'ok': False, 'description': 'relay: not downloaded'})
            except TooLarge:
                note({'refused': 'downloadFile', 'reason': 'too large'})
                return self.reply(413, {'ok': False, 'description': 'relay: too large'})
            except (OSError, sqlite3.Error) as e:
                note({'method': 'downloadFile', 'failed': type(e).__name__})
                return self.reply(502, {'ok': False, 'description': f'relay: {type(e).__name__}'})
            except (KeyError, TypeError, ValueError, http.client.HTTPException):
                return self.reply(400, {'ok': False, 'description': 'relay: bad request'})
            note({'method': 'downloadFile', 'status': 200, 'bytes': length})
            return None

        def do_GET(self):
            note({'probe': self.path})
            self.reply(403, {'ok': False, 'description': 'relay: writes only'})

        def do_POST(self):
            method = self.path.rsplit('/', 1)[-1]
            length = int(self.headers.get('Content-Length') or 0)
            if length > MAX_BODY:
                note({'refused': method, 'reason': 'too large'})
                self.close_connection = True
                return self.reply(413, {'ok': False, 'description': 'relay: too large'})
            body = self.rfile.read(length)
            if self.path == '/bot/downloadFile':
                return self.download(body)
            content_type, field = 'application/json', UPLOADS.get(method)
            try:
                if field:
                    content_type = self.headers.get('Content-Type') or ''
                    payload = form(content_type, body)
                    for name in ('chat_id', 'message_thread_id'):
                        payload[name] = int(payload.get(name, ''))
                    if not isinstance(payload.get(field), tuple):
                        raise ValueError('no file')
                else:
                    payload = json.loads(body or b'{}')
            except (TypeError, ValueError):
                return self.reply(400, {'ok': False, 'description': 'relay: bad request'})
            if method == CREATE_TOPIC and self.path == '/bot/' + CREATE_TOPIC:
                name = payload.get('name') if isinstance(payload, dict) else None
                if (not isinstance(payload, dict) or payload.get('chat_id') != a.chat
                        or set(payload) - CREATE_TOPIC_FIELDS
                        or not isinstance(name, str) or not name.strip() or len(name) > 128):
                    note({'refused': method, 'reason': 'not a topic of this chat'})
                    return self.reply(403, {'ok': False, 'description': 'relay: not a topic of this chat'})
            elif method == EDIT_TOPIC and self.path == '/bot/' + EDIT_TOPIC:
                if (not isinstance(payload, dict) or payload.get('chat_id') != a.chat
                        or payload.get('message_thread_id') != a.thread or not new_look(payload)):
                    note({'refused': method, 'reason': 'not a new name or icon of this topic'})
                    return self.reply(403, {'ok': False, 'description': 'relay: not a new name or icon of this topic'})
            elif method == TOPIC_ICONS and self.path == '/bot/' + TOPIC_ICONS and payload == {}:
                pass  # Reads what every bot may read; it names no chat.
            elif method == REACTION and self.path == '/bot/' + REACTION:
                if not isinstance(payload, dict) or not reacts(a.journal, f'{a.chat}:{a.thread}', a.chat,
                                                                a.thread, a.human, payload):
                    note({'refused': method, 'reason': 'not a message of this conversation'})
                    return self.reply(403, {'ok': False, 'description': 'relay: not a message of this conversation'})
            elif method in CHANGES and self.path == '/bot/' + method:
                if (not isinstance(payload, dict) or set(payload) - FORMAT.get(method, set()) != CHANGES[method]
                        or 'parse_mode' in payload and payload['parse_mode'] != 'HTML'
                        or payload['chat_id'] != a.chat or payload['message_id'] not in mine
                        or isinstance(payload['message_id'], bool)):
                    note({'refused': method, 'reason': 'not a message sent here'})
                    return self.reply(403, {'ok': False, 'description': 'relay: not a message sent here'})
            elif method not in ALLOWED | set(UPLOADS) or not self.path.startswith('/bot/'):
                note({'refused': method})
                return self.reply(403, {'ok': False, 'description': f'relay: {method} not allowed'})
            elif payload.get('chat_id') != a.chat or payload.get('message_thread_id') != a.thread:
                note({'refused': method, 'reason': 'not the test conversation'})
                return self.reply(403, {'ok': False, 'description': 'relay: not the test conversation'})
            req = urllib.request.Request(f'{a.api}/bot{token}/{method}', data=body,
                                         headers={'Content-Type': content_type}, method='POST')
            try:
                try:
                    with forward(req, 120 if field else 20) as r:
                        code, out = r.status, r.read()
                except urllib.error.HTTPError as e:
                    code, out = e.code, e.read()
                    if code == 502:
                        # The API had it, whatever it says: a 502 that the entry reads is only this relay's own word.
                        note({'method': method, 'failed': 'HTTP 502', 'written': True})
                        return self.reply(502, {'ok': False, 'description': 'relay: HTTP 502, it may have arrived'})
            except NotSent as e:
                # Proven: the entry sends it again. Nothing else here says `relay`.
                note({'method': method, 'failed': str(e), 'written': False})
                return self.reply(502, {'ok': False, 'description': f'relay: {e}, nothing was sent', 'relay': 'not_sent'})
            except (OSError, http.client.HTTPException) as e:
                note({'method': method, 'failed': type(e).__name__, 'written': True})
                return self.reply(502, {'ok': False, 'description': f'relay: {type(e).__name__}, it may have arrived'})
            entry = {'method': method, 'status': code}
            if method == 'sendMessage' and code == 200:
                try:
                    entry.update(message_id=json.loads(out)['result']['message_id'], conversation=conversation)
                    mine.add(entry['message_id'])
                except (KeyError, TypeError, ValueError):
                    pass
            note(entry)
            self.send(code, 'application/json', out)

    server = ThreadingHTTPServer((host, int(port)), Handler)
    note({'listen': f'{host}:{server.server_address[1]}'})
    server.serve_forever()


if __name__ == '__main__':
    main()
