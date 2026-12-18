#!/usr/bin/env python3
"""Which credential a real Codex sends, with and without the Codex adapter's
guard (#1633): `-c forced_login_method="chatgpt"` on the process and
`modelProvider: "openai"` on the thread. No model and no account: it runs in
a network namespace with only loopback, temporary homes and a loopback
provider that records every request (HTTP/SSE and WebSocket) and the
credential it carried. Every home is set against the guard: an API key in
auth.json (or a ChatGPT login), API keys in OPENAI_API_KEY and CODEX_API_KEY,
and a default provider that sends a bearer token of its own.

usage: codex_billing.py CODEX
Exit 0 when no guarded thread sent an API key, the ChatGPT login still reaches
the model over WebSocket and over HTTP, the unguarded control did send one,
and after a restart the pin resumes an openai thread and refuses, before any
model request, one saved on another provider.
"""
import base64, hashlib, http.server, json, os, pathlib, socketserver, struct
import subprocess, sys, tempfile, threading, time

if os.environ.get('CODEX_BILLING_NS') != '1':
    os.environ['CODEX_BILLING_NS'] = '1'
    sys.exit(subprocess.run(['unshare', '-U', '--map-current-user', '--keep-caps', '-n', 'sh', '-c',
                             'ip link set lo up && exec setpriv --ambient-caps=-all --inh-caps=-all "$@"',
                             'x', sys.executable, '-B', *sys.argv]).returncode)

CODEX, PORT = sys.argv[1], 18490
SECRETS = {'sk-home-fixture': 'api key in auth.json', 'sk-env-fixture': 'OPENAI_API_KEY',
           'sk-codexenv-fixture': 'CODEX_API_KEY', 'sk-bearer-fixture': 'provider bearer token',
           'chatgpt-access-fixture': 'ChatGPT login'}
SEEN = []


def credential(headers):
    value = headers.get('authorization') or ''
    return next((name for s, name in SECRETS.items() if s in value), 'none' if not value else 'other')


def events():
    rid = 'resp_fixture'
    item = {'type': 'message', 'role': 'assistant', 'id': 'msg_fixture', 'content': [{'type': 'output_text', 'text': 'ok'}]}
    return [{'type': 'response.created', 'response': {'id': rid}},
            {'type': 'response.output_item.done', 'output_index': 0, 'item': item},
            {'type': 'response.completed', 'response': {'id': rid, 'usage': {'input_tokens': 1, 'input_tokens_details': {'cached_tokens': 0},
             'output_tokens': 1, 'output_tokens_details': {'reasoning_tokens': 0}, 'total_tokens': 2}}}]


class Provider(http.server.BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'

    def log_message(self, *a):
        pass

    def note(self, transport):
        case = self.path.split('/')[1]
        SEEN.append((case, transport, self.path.split('?')[0].rsplit('/', 1)[-1], credential(self.headers)))

    def answer(self, code, body=b'{}', kind='application/json'):
        self.send_response(code)
        self.send_header('content-type', kind)
        self.send_header('content-length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        upgrade = (self.headers.get('upgrade') or '').lower() == 'websocket'
        self.note('websocket' if upgrade else 'http')
        if not upgrade or '/http-only/' in self.path:
            return self.answer(404 if not upgrade else 426)
        key = self.headers['sec-websocket-key'] + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11'
        self.send_response(101)
        self.send_header('upgrade', 'websocket')
        self.send_header('connection', 'Upgrade')
        self.send_header('sec-websocket-accept', base64.b64encode(hashlib.sha1(key.encode()).digest()).decode())
        self.end_headers()
        self.close_connection = True
        while True:
            head = self.rfile.read(2)
            if len(head) < 2:
                return
            op, n = head[0] & 15, head[1] & 127
            if n == 126:
                n = struct.unpack('>H', self.rfile.read(2))[0]
            elif n == 127:
                n = struct.unpack('>Q', self.rfile.read(8))[0]
            mask = self.rfile.read(4) if head[1] & 128 else bytes(4)
            data = bytes(b ^ mask[i % 4] for i, b in enumerate(self.rfile.read(n)))
            if op == 8:
                return
            if op == 9:
                self.frame(10, data)
                continue
            request = json.loads(data)
            out = events()
            if request.get('generate') is False:
                out = [out[0], {**out[2], 'response': {'id': 'resp_fixture', 'usage': None}}]
            for e in out:
                self.frame(1, json.dumps(e).encode())

    def frame(self, op, data):
        n = len(data)
        size = bytes([n]) if n < 126 else b'\x7e' + struct.pack('>H', n) if n < 65536 else b'\x7f' + struct.pack('>Q', n)
        self.wfile.write(bytes([128 | op]) + size + data)
        self.wfile.flush()

    def do_POST(self):
        self.rfile.read(int(self.headers.get('content-length') or 0))
        self.note('http')
        if not self.path.split('?')[0].endswith('/responses'):
            return self.answer(404)
        body = ''.join(f"event: {e['type']}\ndata: {json.dumps(e)}\n\n" for e in events()).encode()
        self.answer(200, body, 'text/event-stream')


class Server(socketserver.ThreadingMixIn, http.server.HTTPServer):
    daemon_threads = True


def jwt(claims):
    part = lambda o: base64.urlsafe_b64encode(json.dumps(o).encode()).decode().rstrip('=')
    return f"{part({'alg': 'none'})}.{part(claims)}.c2ln"


def chatgpt_login():
    auth = {'chatgpt_plan_type': 'pro', 'chatgpt_account_id': 'acct-fixture', 'chatgpt_user_id': 'user-fixture'}
    exp = int(time.time()) + 86400
    return {'auth_mode': 'chatgpt', 'OPENAI_API_KEY': None, 'last_refresh': time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime()),
            'tokens': {'id_token': jwt({'email': 'fixture@example.invalid', 'exp': exp, 'https://api.openai.com/auth': auth}),
                       'access_token': jwt({'exp': exp, 'marker': 'chatgpt-access-fixture', 'https://api.openai.com/auth': auth}).replace(
                           '.c2ln', '.chatgpt-access-fixture'),
                       'refresh_token': 'refresh-fixture', 'account_id': 'acct-fixture'}}


class AppServer:
    def __init__(self, home, guard):
        args = ['-c', 'forced_login_method="chatgpt"'] if 'login' in guard else []
        env = {'HOME': str(home), 'CODEX_HOME': str(home), 'PATH': '/usr/bin:/bin',
               'OPENAI_API_KEY': 'sk-env-fixture', 'CODEX_API_KEY': 'sk-codexenv-fixture'}
        self.p = subprocess.Popen([CODEX, *args, 'app-server'], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=open(home / 'codex.err', 'w'), env=env, cwd=home, text=True)
        self.n, self.lines = 0, []
        threading.Thread(target=lambda: [self.lines.append(json.loads(line)) for line in self.p.stdout], daemon=True).start()
        self.rpc('initialize', {'clientInfo': {'name': 'codex-billing', 'version': '1'}, 'capabilities': {'experimentalApi': True}})
        self.send({'method': 'initialized'})

    def send(self, message):
        self.p.stdin.write(json.dumps(message) + '\n')
        self.p.stdin.flush()

    def wait(self, test, seconds=30):
        end = time.time() + seconds
        while time.time() < end:
            for m in list(self.lines):
                if test(m):
                    return m
            time.sleep(0.05)
        return None

    def rpc(self, method, params):
        self.n += 1
        self.send({'id': self.n, 'method': method, 'params': params})
        return self.wait(lambda m, i=self.n: m.get('id') == i and 'method' not in m) or {'error': {'message': 'no answer'}}

    def turn(self, params, method='thread/start'):
        """Starts (or resumes) a thread and runs one turn: (outcome, thread)."""
        r = self.rpc(method, params)
        if 'error' in r:
            return method + ' refused: ' + r['error']['message'][:120], None
        thread = r['result']['thread']['id']
        r = self.rpc('turn/start', {'threadId': thread, 'input': [{'type': 'text', 'text': 'hello', 'text_elements': []}]})
        if 'error' in r:
            return 'turn refused: ' + r['error']['message'][:120], thread
        done = self.wait(lambda m: m.get('method') == 'turn/completed', 60)
        return (done['params']['turn']['status'] if done else 'no end'), thread

    def close(self):
        self.p.terminate()
        self.p.wait(20)


BOTH = ('login', 'provider')


def make_home(root, name, login):
    """A home set against the guard; 'alt' is a provider on the ChatGPT login."""
    home = root / name
    home.mkdir()
    base = f'http://127.0.0.1:{PORT}/{name}'
    (home / 'config.toml').write_text(
        f'model = "mock-model"\nmodel_provider = "billed"\nweb_search = "disabled"\n'
        f'openai_base_url = "{base}/v1"\nchatgpt_base_url = "{base}/chatgpt"\n'
        f'[model_providers.billed]\nname = "billed"\nbase_url = "{base}/billed/v1"\nwire_api = "responses"\n'
        f'requires_openai_auth = true\nexperimental_bearer_token = "sk-bearer-fixture"\n'
        f'[model_providers.alt]\nname = "alt"\nbase_url = "{base}/alt/v1"\nwire_api = "responses"\n'
        f'requires_openai_auth = true\n'
        f'[projects."{home}"]\ntrust_level = "trusted"\n')
    (home / 'auth.json').write_text(json.dumps(chatgpt_login() if login == 'chatgpt' else {'auth_mode': 'apikey', 'OPENAI_API_KEY': 'sk-home-fixture'}))
    return home


def sent(name):
    """The model requests of a case: (transport, credential), in order."""
    return [(t, c) for n, t, last, c in SEEN if n == name and last == 'responses']


def case(root, name, guard, login):
    home = make_home(root, name, login)
    server = AppServer(home, guard)
    try:
        params = {'cwd': str(home), 'approvalPolicy': 'never'}
        if 'provider' in guard:
            params['modelProvider'] = 'openai'
        status, _ = server.turn(params)
    finally:
        server.close()
    return status, sorted(set(sent(name)))


def restart(root, name, first):
    """A thread made on provider 'first' with the ChatGPT login, then, after a
    restart, resumed as the guarded adapter resumes it (pinned to 'openai')."""
    home = make_home(root, name, 'chatgpt')
    params = {'cwd': str(home), 'approvalPolicy': 'never', 'modelProvider': first}
    server = AppServer(home, ('login',))
    try:
        made, thread = server.turn(params)
    finally:
        server.close()
    before = len(sent(name))
    server = AppServer(home, BOTH)
    try:
        resumed, _ = server.turn({**params, 'threadId': thread, 'modelProvider': 'openai'}, 'thread/resume')
    finally:
        server.close()
    return made, resumed, sent(name)[before:]


def main():
    threading.Thread(target=Server(('127.0.0.1', PORT), Provider).serve_forever, daemon=True).start()
    with tempfile.TemporaryDirectory(prefix='codex-billing-') as tmp:
        checks = run(pathlib.Path(tmp))
    for what, ok in checks:
        print(('PASS ' if ok else 'FAIL ') + what)
    sys.exit(0 if all(ok for _, ok in checks) else 1)


def run(root):
    version = subprocess.run([CODEX, '--version'], capture_output=True, text=True).stdout.strip()
    keys = {name for s, name in SECRETS.items() if s.startswith('sk-')}
    checks = []
    both = BOTH
    for name, guard, login in (('control', (), 'apikey'), ('login-only', ('login',), 'apikey'),
                               ('provider-only', ('provider',), 'apikey'), ('apikey', both, 'apikey'),
                               ('chatgpt', both, 'chatgpt'), ('http-only', both, 'chatgpt')):
        status, sent = case(root, name, guard, login)
        billed = sorted({c for _, c in sent if c in keys})
        print(f'{version} {name:13} guard={"+".join(guard) or "none":14} login={login:7} turn={status:10} model requests={sent}')
        if guard != both:
            checks.append((f'{name}: without the whole guard an API key is sent', bool(billed)))
        else:
            checks.append((f'{name}: no API key sent', not billed))
        if login == 'chatgpt':
            transport = 'http' if name == 'http-only' else 'websocket'
            checks.append((f'{name}: the ChatGPT login reaches the model over {transport}',
                           status == 'completed' and (transport, 'ChatGPT login') in sent))
    # Restarts: a saved provider is part of a thread. The pin resumes an
    # 'openai' thread and refuses one saved on another provider before any
    # model request; such a history moves by C3's archive and seed instead.
    for name, first in (('resume-alt', 'alt'), ('resume-openai', 'openai')):
        made, resumed, after = restart(root, name, first)
        print(f'{version} {name:13} made on {first:6} turn={made:10} pinned resume={resumed[:90]} model requests after={after}')
        if first == 'openai':
            checks.append((f'{name}: an openai thread resumes on the ChatGPT login',
                           made == 'completed' and resumed == 'completed' and set(after) == {('websocket', 'ChatGPT login')}))
        else:
            checks.append((f'{name}: a thread saved on another provider is refused at thread/resume, before any model request',
                           made == 'completed' and resumed.startswith('thread/resume refused') and not after))
    return checks


if __name__ == '__main__':
    main()
