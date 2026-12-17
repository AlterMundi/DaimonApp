"""Fake ACP v1 agent (JSON-RPC lines on standard input and output) for the
conformance suite: initialize, session/new, session/load (with its history
replay), session/prompt with session/update notifications, session/cancel
and the MiniMax Code steer extension (mcode/session/steer). Sessions
persist in the state directory. No model and no network."""
import json
import os
import pathlib
import queue
import sys
import threading
import time
import uuid

from directives import Native, aside, compose, controller, first_work, parse, soak_mark, working


class Agent:
    QUOTA = 'Quota exceeded: your token plan limit was reached (429)'

    def __init__(self, state, argv):
        self.state = pathlib.Path(state)
        self.dir = self.state / 'acp-sessions'
        self.dir.mkdir(parents=True, exist_ok=True)
        self.events = queue.Queue()
        self.deferred = []
        self.session = None
        self.mcp = None

        def reader():
            for line in sys.stdin:
                try:
                    self.events.put(json.loads(line))
                except ValueError:
                    pass
            self.events.put('EOF')
        threading.Thread(target=reader, daemon=True).start()

    def emit(self, obj):
        obj['jsonrpc'] = '2.0'
        sys.stdout.write(json.dumps(obj) + '\n')
        sys.stdout.flush()

    def ok(self, msg, result):
        self.emit({'id': msg['id'], 'result': result})

    def fail(self, msg, message, code=-32000):
        self.emit({'id': msg['id'], 'error': {'code': code, 'message': message}})

    def update(self, **u):
        self.emit({'method': 'session/update', 'params': {'sessionId': self.session['id'], 'update': u}})

    def get(self, timeout):
        if self.deferred:
            return self.deferred.pop(0)
        try:
            return self.events.get(timeout=timeout)
        except queue.Empty:
            return None

    def save(self):
        tmp = self.dir / f"{self.session['id']}.json.tmp"
        tmp.write_text(json.dumps(self.session))
        tmp.replace(self.dir / f"{self.session['id']}.json")

    def servers(self, p):
        for s in p.get('mcpServers') or []:
            if s.get('name') == 'daimon':
                self.mcp = (s['command'], s.get('args', []))

    def run(self):
        while True:
            msg = self.get(1.0)
            if msg is None:
                continue
            if msg == 'EOF':
                return
            if 'id' not in msg:
                continue
            m, p = msg.get('method'), msg.get('params') or {}
            if m == 'initialize':
                self.ok(msg, {'protocolVersion': 1, **self.hello()})
            elif m == 'session/new':
                self.servers(p)
                self.session = {'id': 'sess-' + uuid.uuid4().hex[:12], 'cwd': p.get('cwd'), 'history': []}
                self.native = Native(self.state, self.session['id'], p.get('cwd'))
                self.save()
                self.ok(msg, {'sessionId': self.session['id'], **self.opened(m, p)})
            elif m == 'session/load':
                cwd = p.get('cwd') or ''
                if cwd.endswith('#silent'):
                    continue
                if cwd.endswith('#fail'):
                    self.fail(msg, 'cannot load the session in that directory')
                    continue
                path = self.dir / f"{p['sessionId']}.json"
                if not path.exists():
                    self.fail(msg, 'session not found')
                    continue
                self.servers(p)
                self.session = json.loads(path.read_text())
                self.session['cwd'] = cwd
                self.native = Native(self.state, self.session['id'], cwd)
                for role, text in self.session['history']:
                    self.update(sessionUpdate='user_message_chunk' if role == 'user' else 'agent_message_chunk',
                                content={'type': 'text', 'text': text})
                self.save()
                self.ok(msg, self.opened(m, p))
            elif m == 'session/prompt':
                text = ''.join(b.get('text', '') for b in p.get('prompt', []))
                self.prompt(msg, text)
                self.prompted(p, parse(text))
            elif m == 'mcode/session/steer':
                self.fail(msg, 'Invalid params: Steering requires an admitted, active ACP prompt Turn for this Session.', -32602)
            else:
                self.other(msg, m, p)

    def hello(self):
        """What initialize tells beside the protocol version."""
        return {'agentCapabilities': {'loadSession': True}, 'agentInfo': {'name': 'acp-fixture', 'version': '1'}}

    def opened(self, method, params):
        """What session/new and session/load answer beside the session."""
        return {}

    def prompted(self, params, d):
        """After a prompt was answered."""

    def other(self, msg, method, params):
        self.fail(msg, f'unknown method {method}', -32601)

    def at_work(self, d):
        """In a turn, before its wait."""

    def first_work(self, d, text):
        """ACP refuses nothing with a reason: the tool runs, and an agent
        that steers may be asked for its words meanwhile."""
        def start(tools, step):
            for t in tools:
                self.update(sessionUpdate='tool_call', toolCallId=t, title='run', status='in_progress')
            return tools

        def asked():
            end = time.monotonic() + 0.3
            while time.monotonic() < end:
                ev = self.get(0.02)
                if isinstance(ev, dict) and ev.get('method') == 'mcode/session/steer':
                    self.native.received('steer', ev['params']['text'])
                    self.ok(ev, {'accepted': True})
                    return True
                if ev is not None:
                    self.deferred.append(ev)
                    time.sleep(0.02)
            return False
        first_work(self.native, d, text,
                   lambda t: self.update(sessionUpdate='agent_message_chunk', content={'type': 'text', 'text': t}), start,
                   lambda t: self.update(sessionUpdate='tool_call_update', toolCallId=t, status='completed'), asked)

    def prompt(self, msg, text):
        d = parse(text)
        earlier = len(self.native.record['history'])
        self.native.received('submit', text)
        if d.get('quota_once') and self.native.once('quota', text):
            return self.fail(msg, self.QUOTA)
        if d.get('refuse') and self.native.once('refuse', text):
            return self.fail(msg, d['refuse'])
        if d.get('busy_once') and self.native.once('busy', text):
            return self.fail(msg, 'Server overloaded, try again later (529)')
        self.session['history'].append(['user', text])
        self.save()
        soak_mark(self.state, d, 'committed')
        if d.get('lost_outcome_once') and self.native.once('lost_outcome', text):
            self.update(sessionUpdate='agent_message_chunk', content={'type': 'text', 'text': 'Draft of an answer whose outcome will be lost'})
            while True:
                if self.get(0.5) == 'EOF':
                    sys.exit(0)
        if d.get('quota_after_work') and self.native.once('quota_after_work', text):
            if d['quota_after_work'] == 'thought':
                self.update(sessionUpdate='agent_thought_chunk', content={'type': 'text', 'text': 'Hm'})
            else:
                self.update(sessionUpdate='tool_call', toolCallId='t1', title='run', status='completed')
            return self.fail(msg, self.QUOTA)
        consulted, hook = controller(self.mcp, d, text)
        steered = []
        # A held turn ends by itself only where the case restarts the worker.
        hold = bool(d.get('hold'))
        ends = time.monotonic() + 2 if d.get('steer_silent') or d.get('steer_drop') else float('inf')
        delay = float(d.get('slow') or 40) / 1000.0
        start = time.monotonic()
        self.update(sessionUpdate='agent_thought_chunk', content={'type': 'text', 'text': 'Working'})
        if d.get('aside'):
            self.update(sessionUpdate='agent_thought_chunk', content={'type': 'text', 'text': aside(d)})
        if d.get('early') and hold:  # otherwise its chunks would be the answer's
            self.update(sessionUpdate='agent_message_chunk', messageId='m', content={'type': 'text', 'text': working(d)})
        self.first_work(d, text)
        self.at_work(d)
        if d.get('long_tool'):
            self.update(sessionUpdate='tool_call', toolCallId='long', title='sleep', status='in_progress')
        final = gone = False
        while (hold and time.monotonic() < ends) or time.monotonic() - start < delay:
            ev = self.get(0.02)
            if ev is None:
                continue
            if ev == 'EOF' and d.get('deaf'):
                gone = True
                continue
            if ev == 'EOF':
                final = True
                break
            if ev.get('method') == 'session/cancel' and d.get('deaf'):
                continue
            if ev.get('method') == 'session/cancel':
                return self.ok(msg, {'stopReason': 'cancelled'})
            if ev.get('method') == 'mcode/session/steer' and d.get('steer_drop'):
                continue  # lost: no record, no answer
            if ev.get('method') == 'mcode/session/steer':
                s = ev['params']['text']
                steered.append(s)
                self.native.received('steer', s)
                self.session['history'].append(['user', s])
                self.save()
                if not d.get('steer_silent'):
                    self.ok(ev, {'accepted': True})
                self.first_work(parse(s), s)
                continue
            self.deferred.append(ev)
        if d.get('long_tool'):
            self.update(sessionUpdate='tool_call_update', toolCallId='long', status='completed')
        soak_mark(self.state, d, 'first_text')
        soak_mark(self.state, d, 'terminal')
        for i, part in enumerate(compose(text, d, consulted, steered, hook, earlier, memory=self.native.record['history'])):
            self.update(sessionUpdate='agent_message_chunk', messageId=f'm{i}', content={'type': 'text', 'text': part})
            self.session['history'].append(['agent', part])
        self.save()
        self.ok(msg, {'stopReason': d.get('stop_reason') or 'end_turn'})
        if final or gone:
            sys.exit(0)
