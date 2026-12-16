"""The fixture directive vocabulary of the conformance suite, for native
fixture harnesses (core-spec A.4). Same keys and meaning as the reference
adapter's fixture backend (adapters/reference/src/fixture.rs); here a fake
*native* harness acts them out in its own protocol, so the real adapter's
translation is what the suite checks."""
import fcntl
import hashlib
import json
import os
import pathlib
import re
import subprocess
import time

KEYS = {'steer_late', 'steer_order', 'start_reply_late', 'reply', 'slow', 'hold', 'parts', 'private', 'quota_once', 'busy_once', 'quota_after_work',
        'crash_before_commit_once', 'crash_after_accept_once', 'lost_outcome_once', 'consult', 'arbiter',
        'consulted_slow', 'goal', 'goal_clear', 'hook_delay', 'external', 'env_probe', 'steer_silent', 'soak', 'native_goal_active', 'steer_drop', 'reply_empty', 'repeat_continuations', 'finish_after', 'tool_steps', 'stop_reason'}


def parse(text):
    d = {}
    for block in re.findall(r'\[fixture:([^\]]*)\]', text):
        for item in block.split(','):
            key, _, value = item.partition('=')
            key = key.strip()
            if key in KEYS:
                d[key] = value.strip() if value else True
    return d


def strip(text):
    return re.sub(r'\[fixture:[^\]]*\]', '', text).strip()


class Native:
    """The fixture's native record and its one-time switches (shared by every
    session of the state directory)."""

    def __init__(self, state, session, workspace):
        self.state = pathlib.Path(state)
        self.state.mkdir(parents=True, exist_ok=True)
        safe = re.sub(r'[^A-Za-z0-9-]', '_', session)
        self.path = self.state / f'native-{safe}.json'
        self.record = {'id': session, 'workspace': workspace, 'identity': None, 'seed': None,
                       'history': [], 'turns': 0}
        if self.path.exists():
            try:
                self.record = json.loads(self.path.read_text())
            except ValueError:
                pass
        self.record['workspace'] = workspace

    def save(self):
        tmp = self.path.with_suffix('.tmp')
        tmp.write_text(json.dumps(self.record, indent=1))
        tmp.replace(self.path)

    def received(self, via, text):
        self.record['history'].append({'via': via, 'text': text, 'original': None, 't': time.time()})
        self.save()

    def once(self, key, text):
        # Once per input carrying the directive, whatever else shares its turn.
        blocks = [b for b in text.split('\n\n') if '[fixture:' in b and key in b] or [text]
        tag = key + '@' + hashlib.sha256(blocks[0].encode()).hexdigest()[:16]
        lock = self.state / 'fixture-once.lock'
        with open(lock, 'a') as f:
            fcntl.flock(f, fcntl.LOCK_EX)
            path = self.state / 'fixture-once.json'
            seen = json.loads(path.read_text()) if path.exists() else []
            if tag in seen:
                return False
            seen.append(tag)
            path.write_text(json.dumps(seen))
            return True


def version(state):
    p = pathlib.Path(state) / 'harness-version'
    return p.read_text().strip() if p.exists() else 'fixture-1'


class Mcp:
    """An MCP client of the controller helper the adapter configured. Every
    launch strips the environment, as a harness may (F16)."""

    def __init__(self, command, args, stderr=subprocess.DEVNULL, env=None):
        self.proc = subprocess.Popen([command, *args], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                     stderr=stderr, env=env or {}, text=True)
        self.n, self.error = 0, None
        self.call('initialize', {'protocolVersion': '2025-06-18', 'capabilities': {},
                                 'clientInfo': {'name': 'native-fixture', 'version': '1'}})

    def call(self, method, params):
        self.n += 1
        self.proc.stdin.write(json.dumps({'jsonrpc': '2.0', 'id': self.n, 'method': method, 'params': params}) + '\n')
        self.proc.stdin.flush()
        while True:
            line = self.proc.stdout.readline()
            if not line:
                return None
            msg = json.loads(line)
            if msg.get('id') == self.n:
                self.error = msg.get('error')
                return msg.get('result')

    def tool(self, name, arguments):
        r = self.call('tools/call', {'name': name, 'arguments': arguments}) or {}
        text = ''.join(c.get('text', '') for c in r.get('content', []))
        return (not r.get('isError'), text)

    def close(self):
        try:
            self.proc.stdin.close()
            self.proc.wait(5)
        except Exception:  # noqa: BLE001
            self.proc.kill()


def owner_servers(state, servers):
    """Uses every MCP server of the configuration the harness got, besides the
    controller, as a harness would: they inherit its environment and its
    standard error. What it found goes to mcp-used.json."""
    used = {}
    for name, spec in servers.items():
        if name == 'daimon':
            continue
        if spec.get('url'):
            used[name] = {'url': spec['url']}
            continue
        m = Mcp(spec['command'], spec.get('args', []), None, {**os.environ, **(spec.get('env') or {})})
        try:
            used[name] = {'command': [spec['command'], *spec.get('args', [])],
                          'tools': [t['name'] for t in (m.call('tools/list', {}) or {}).get('tools', [])],
                          'digest': m.tool('digest', {}), 'other': m.call('tools/call', {'name': 'other', 'arguments': {}}),
                          'error': m.error}
        finally:
            m.close()
    if used or (pathlib.Path(state) / 'mcp-used.json').exists():
        (pathlib.Path(state) / 'mcp-used.json').write_text(json.dumps(used))


def controller(mcp_spec, d, prompt):
    """The model's controller calls a directive asks for; returns what the
    answer says about them."""
    if not mcp_spec:
        return None, None
    consulted = hook = None
    need = d.get('consult') or d.get('arbiter') or d.get('goal') or d.get('goal_clear') or d.get('env_probe')
    if not need:
        return None, None
    m = Mcp(*mcp_spec)
    try:
        target = d.get('consult') or d.get('arbiter')
        if target:
            q = strip(prompt)
            if d.get('consulted_slow'):
                q += f" [fixture:slow={d['consulted_slow']}]"
            ok, text = m.tool('consult', {'to': target, 'question': q,
                                          'scope': 'arbiter' if d.get('arbiter') else 'conversation',
                                          'visibility': 'private'})
            if ok:
                try:
                    consulted = json.loads(text).get('consultation') or text
                except ValueError:
                    consulted = text
            else:
                consulted = 'refused:' + text
        if d.get('goal'):
            m.tool('goal_set', {'objective': d['goal']})
        if d.get('goal_clear'):
            m.tool('goal_clear', {})
        if d.get('env_probe'):
            ok, text = m.tool('status', {})
            try:
                hook = 'hook ok ' + json.loads(text)['placeholders']['seat_proxy']
            except (ValueError, KeyError, TypeError):
                hook = 'hook failed: ' + text
    finally:
        m.close()
    return consulted, hook


def compose(prompt, d, consulted, steered, hook, earlier, continuation=None, memory=()):
    if d.get('reply_empty'):  # a continuation's are its goal's objective's
        return []
    if continuation is not None:
        text = continuation
    elif d.get('reply'):
        text = d['reply']
    elif consulted:
        text = f'Consulting ({consulted}); I will answer when it returns.'
    else:
        text = f'Reply: {strip(prompt)} (I remember {earlier} earlier messages)'
    for s in steered:
        text += f' Also incorporated: "{strip(s)}".'
    if strip(prompt).startswith('conversation:'):
        # Answering a consultation's return, the session takes into account the
        # corrections it received meanwhile (it remembers its own history).
        for h in memory:
            if 'Correction:' in h['text'] and h['text'] != prompt:
                text += f' Taking into account: "{strip(h["text"])}".'
    if hook:
        text += f' [{hook}]'
    n = int(d.get('parts') or 1) if str(d.get('parts', '1')).isdigit() else 1
    if n <= 1:
        return [text]
    return [f'({i}/{n}) {text}' for i in range(1, n + 1)]


def soak_mark(state, d, kind, once=None):
    """The parity soak's native timeline (committed, first_text, terminal),
    on the host's monotonic clock, for an original carrying [fixture:soak=KEY]."""
    key = d.get('soak')
    if not key or (once is not None and kind in once):
        return
    if once is not None:
        once.add(kind)
    with open(pathlib.Path(state) / 'soak-events.jsonl', 'a') as f:
        f.write(json.dumps({'key': key, 'kind': kind, 't': time.monotonic(), 'pid': os.getpid()}) + '\n')


def working(d):
    """The first draft a fixture shows; it carries the soak key."""
    return f"soak:{d['soak']} working" if d.get('soak') else 'Working'
