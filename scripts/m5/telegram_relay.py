#!/usr/bin/env python3
"""Plain-HTTP to Bot API relay for the M5 test move (docs/core-m5-test-move.md).

The test entry (the new core's host) speaks plain HTTP only. This relay listens
on loopback, adds the bot token read from a file (it never appears in a
command line or in the core's configuration) and forwards only the writes the
entry makes (messages and drafts, never reactions), only to the one test
conversation. A file goes as multipart/form-data, with the same filter.
`downloadFile` gives the bytes of a file a message brought, by its file id
(getFile and the download in one; only the bytes come back):

  telegram_relay.py --token-file FILE --listen 127.0.0.1:PORT --chat CHAT --thread THREAD

The entry's Bot API base is then http://127.0.0.1:PORT/bot (no token).
getUpdates is refused: the old engine's TeleDaimon stays the only poller.
"""
import argparse
import email
import email.policy
import http.client
import json
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

# No reactions (M5 review r1): a reaction carries no topic, so the per-topic
# filter below could not keep it inside the test topic.
ALLOWED = {'sendMessage', 'sendMessageDraft'}
# The methods that upload a file, and the field that carries it.
UPLOADS = {'sendPhoto': 'photo', 'sendDocument': 'document'}
# The largest file a bot may download.
MAX_DOWNLOAD = 20 * 1024 * 1024
# The largest file a bot may send (50 MB), with its form around it.
MAX_BODY = 51_000_000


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


def main():
    p = argparse.ArgumentParser()
    p.add_argument('--token-file', required=True)
    p.add_argument('--listen', default='127.0.0.1:0')
    p.add_argument('--chat', type=int, required=True)
    p.add_argument('--thread', type=int, required=True)
    p.add_argument('--log', default=None)
    p.add_argument('--api', default='https://api.telegram.org', help='another Bot API (tests)')
    a = p.parse_args()
    token = open(a.token_file).read().strip()
    host, port = a.listen.rsplit(':', 1)
    out = open(a.log, 'a', buffering=1) if a.log else sys.stderr

    def note(entry):
        # Every line carries its time, so the driver's close can tell that the
        # log covers the whole run (M5 review r2).
        print(json.dumps({'at': time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime()), **entry}), file=out)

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
            """The bytes of one file. Its path and the token stay here."""
            try:
                file_id = json.loads(body)['file_id']
                asked = urllib.request.Request(f'{a.api}/bot{token}/getFile', data=json.dumps({'file_id': file_id}).encode(),
                                               headers={'Content-Type': 'application/json'}, method='POST')
                with urllib.request.urlopen(asked, timeout=20) as r:
                    path = json.load(r)['result']['file_path']
                with urllib.request.urlopen(f'{a.api}/file/bot{token}/{urllib.parse.quote(path)}', timeout=20) as r:
                    data = r.read(MAX_DOWNLOAD + 1)
                    whole = len(data) == int(r.headers.get('Content-Length') or len(data))
            except urllib.error.HTTPError as e:
                note({'method': 'downloadFile', 'status': e.code})
                return self.reply(e.code, {'ok': False, 'description': 'relay: not downloaded'})
            except OSError as e:
                return self.reply(502, {'ok': False, 'description': f'relay: {type(e).__name__}'})
            except (KeyError, TypeError, ValueError, http.client.HTTPException):
                return self.reply(400, {'ok': False, 'description': 'relay: bad request'})
            if len(data) > MAX_DOWNLOAD:
                return self.reply(413, {'ok': False, 'description': 'relay: too large'})
            if not whole:
                return self.reply(502, {'ok': False, 'description': 'relay: cut short'})
            note({'method': 'downloadFile', 'status': 200, 'bytes': len(data)})
            self.send(200, 'application/octet-stream', data)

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
            if method not in ALLOWED | set(UPLOADS) or not self.path.startswith('/bot/'):
                note({'refused': method})
                return self.reply(403, {'ok': False, 'description': f'relay: {method} not allowed'})
            if payload.get('chat_id') != a.chat or payload.get('message_thread_id') != a.thread:
                note({'refused': method, 'reason': 'not the test conversation'})
                return self.reply(403, {'ok': False, 'description': 'relay: not the test conversation'})
            req = urllib.request.Request(f'{a.api}/bot{token}/{method}', data=body,
                                         headers={'Content-Type': content_type}, method='POST')
            try:
                with urllib.request.urlopen(req, timeout=120 if field else 20) as r:
                    code, out = r.status, r.read()
            except urllib.error.HTTPError as e:
                code, out = e.code, e.read()
            except OSError as e:
                return self.reply(502, {'ok': False, 'description': f'relay: {type(e).__name__}'})
            note({'method': method, 'status': code})
            self.send(code, 'application/json', out)

    server = ThreadingHTTPServer((host, int(port)), Handler)
    note({'listen': f'{host}:{server.server_address[1]}'})
    server.serve_forever()


if __name__ == '__main__':
    main()
