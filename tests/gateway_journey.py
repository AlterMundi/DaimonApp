"""The fixture of the Gateway for the journeys: the real program with a
Telegram, a store and a configuration of its own. No live model, Telegram or
Matrix call is made; every account and token is synthetic."""
import collections
import hashlib
import html
import http.server
import io
import json
import math
import os
import pathlib
import signal
import socket
import socketserver
import sqlite3
import struct
import subprocess
import sys
import tempfile
import threading
import time
import traceback
import urllib.parse
import uuid
import wave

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


class Journey:
    """The Gateway with a Telegram of its own. `native` is where its `codex`
    connects: a test that needs one says what it answers (native_connection)."""

    def __init__(self, binary):
        self.binary = binary
        self.temporary = tempfile.TemporaryDirectory(prefix='gateway-journey-')
        self.root = pathlib.Path(self.temporary.name)
        self.lock = threading.RLock()
        self.updates = collections.deque()
        self.messages, self.errors = [], []
        self.sequence, self.message_id = 0, 500
        self.delivered_updates = set()  # what the poller was handed
        owner = self

        class Native(socketserver.BaseRequestHandler):
            def handle(self):
                try:
                    owner.native_connection(self.request)
                except (ConnectionError, OSError):
                    pass  # Deliberate disconnect/restart scenarios.
                except Exception:
                    owner.errors.append(traceback.format_exc())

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
                        owner.delivered_updates |= {u['update_id'] for u in result}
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
                        owner.messages.append((dict(result), payload))
                else:
                    result = True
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
        token.write_text('synthetic-gateway-token'); token.chmod(0o600)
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
            assert 'synthetic-gateway-token' not in error
            self.process = None

    def close(self):
        self.stop()
        for server in (self.telegram, self.native):
            server.shutdown(); server.server_close()
        self.temporary.cleanup()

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
                detail = detail.replace('synthetic-gateway-token', '[redacted]').strip()
                raise AssertionError(f'the Gateway exited ({exit_code}); stderr: {detail or "(empty)"}')
            if condition():
                return
            time.sleep(.02)
        raise AssertionError(f'boundary did not complete; messages={self.messages!r}')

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

    def native_connection(self, sock):
        """No Codex answers here."""

    def control(self, *arguments, ok=True):
        """The owner's CLI over the control socket."""
        run = subprocess.run([self.binary, '--control', str(self.config), *map(str, arguments)],
                             capture_output=True, text=True, timeout=20)
        assert (run.returncode == 0) == ok, run.stderr
        return json.loads(run.stdout)

    def has(self, text, topic=None):
        return any(text in html.unescape(payload.get('text', '')) and (topic is None or payload.get('message_thread_id') == topic)
                   for _, payload in list(self.messages))


TOPICS = {1: 'General', 7: 'Alpha', 8: 'Beta'}


class Gateway(Journey):
    """The Gateway of a paired person (100) with the general (Topic 1) and two
    Topics, Alpha (7) and Beta (8). The new core has them all: the Gateway
    takes what is written and hands it over, and runs no turn."""

    def __init__(self, binary):
        super().__init__(binary)
        self.telegram_methods = []
        self.socket = self.root / 'control.sock'
        targets = ''.join(f'[[interaction.targets]]\nname="{name}"\ntopic_id={topic}\n' for topic, name in TOPICS.items() if topic != 1)
        self.config.write_text(self.config.read_text() + f'''[session_control]
socket_path="{self.socket}"
human_id=100
[interaction]
human_id=100
chat_id=100
topic_id=1
telegram_ingress=true
{targets}''')

    def flag(self, store, more=''):
        """Where the owners of the conversations are; `more` of its settings."""
        with self.config.open('a') as config:
            config.write(f'[engine_flag]\nstore="{store}"\n{more}')

    def session(self, thread, title, creator=100):
        """A Topic as the Gateway keeps it."""
        with sqlite3.connect(self.root / 'state.sqlite') as db:
            # Alpha lived before the core, in a session of it; the others have none, as all that was born there.
            lived = 'native-alpha' if title == 'Alpha' else None
            values = {'chat_id': 100, 'thread_id': thread, 'session_title': title, 'codex_thread_id': lived,
                      'cwd': str(self.root), 'sandbox_mode': 'workspace-write', 'approval_policy': 'never',
                      'search_mode': 'disabled', 'add_dirs_json': '[]', 'creator_user_id': creator,
                      'created_at': '2026-12-21T06:00:00Z', 'updated_at': '2026-12-21T06:00:00Z'}
            db.execute(f"INSERT OR IGNORE INTO sessions({','.join(values)}) VALUES({','.join('?' * len(values))})", tuple(values.values()))

    def prepare(self):
        """Its store, with its Topics, and the Gateway up."""
        self.start()
        self.wait_control_socket(self.socket)
        self.stop()
        for thread, title in TOPICS.items():
            self.session(thread, title)
        self.messages.clear()
        self.start()
        self.wait_control_socket(self.socket)

    def hears(self, text):
        """What the transcriber says of any voice; no model runs."""
        script = self.root / 'asr.py'
        script.write_text(f'import json\nprint(json.dumps({{"text": {text!r}, "final": True}}))\n')
        with self.config.open('a') as config:
            config.write('[voice]\ntranscriber_label="synthetic/no-inference"\ntimeout_seconds=25\ntranscription_command='
                         + json.dumps(['/usr/bin/python3', str(script)]) + '\n')


def audio(frequency=440, frames=3200):
    """A tone, as a WAV."""
    target = io.BytesIO()
    with wave.open(target, 'wb') as wav:
        wav.setparams((1, 2, 16000, 0, 'NONE', 'not compressed'))
        wav.writeframes(b''.join(struct.pack('<h', int(5000 * math.sin(2 * math.pi * frequency * i / 16000))) for i in range(frames)))
    return target.getvalue()


class Browser:
    """The page of the person: the real dashboard over this Gateway."""

    def __init__(self, j, **more):
        sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))
        from dashboard.app import create_app
        from dashboard.provider import Provider
        from fastapi.testclient import TestClient
        config = {'receiver_config': str(j.config), 'state_dir': str(j.root / 'dashboard'), 'origin': 'https://example.test', 'bot_id': 123, **more}
        self.provider = Provider(config)
        self.client = TestClient(create_app(config, self.provider, lambda raw, bot: int(raw)), base_url=config['origin'])
        self.headers = {'origin': config['origin']}
        self.headers['authorization'] = 'Bearer ' + self.post('/api/session', json={'init_data': '100'})['session_token']
        page = self.get('/api/interaction/inputs')
        self.binding, self.headers['x-dashboard-csrf'] = page['binding'], page['csrf']

    def get(self, path):
        answer = self.client.get(path, headers=self.headers)
        assert answer.status_code == 200, answer.text
        return answer.json()

    def post(self, path, headers=None, **what):
        answer = self.client.post(path, headers={**self.headers, **(headers or {})}, **what)
        assert answer.status_code == 200, answer.text
        return answer.json()

    def text(self, text, reply=None, *, original_id=None, files=None):
        body = {'id': original_id or str(uuid.uuid4()), 'binding': self.binding, 'text': text}
        if reply:
            body['reply'] = reply
        if files:
            body['files'] = files
        return body['id'], self.post('/api/interaction/inputs', json=body)

    def status(self, ident):
        return self.get('/api/interaction/inputs/' + ident)

    def voice(self, reply=None, *, files=None):
        clip, ident = audio(), str(uuid.uuid4())
        headers = {'content-type': 'audio/wav', 'x-input-id': ident, 'x-input-binding': self.binding, 'x-audio-sha256': hashlib.sha256(clip).hexdigest()}
        if reply:
            headers |= {'x-reply-source': reply['source'], 'x-reply-revision': reply['revision']}
        if files:
            headers['x-file-references'] = urllib.parse.quote(json.dumps(files), safe='')
        return ident, self.post('/api/interaction/voice', headers=headers, content=clip)
