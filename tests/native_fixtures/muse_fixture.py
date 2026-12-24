"""Fake `muse serve` (MSP v1, JSON-RPC lines on standard input and output), as
Muse 1.4.29 behaves: durable sessions that one process holds at a time, each
with the log the adapter reads; turns that start, queue or are steered;
view/page, the MCP inventory and the account. Work left in the background
wakes it when no turn runs. No model and no network.

In the state directory: muse-account.json is what account/read answers
(with once_open, only after a session opened),
muse-plugins.json the MCP servers its plugins bring; with muse-forgets it
records another standing identity."""
import base64
import fcntl
import hashlib
import json
import os
import pathlib
import queue
import sys
import threading
import time
import uuid

from codex_fixture import ask_server
from directives import Native, aside, compose, controller, first_work, parse, shared_skill, signed, soak_mark, working

QUOTA = 'API error 429 Too Many Requests: Subscription quota exhausted.'


class Muse:
    def __init__(self, state, argv):
        self.state = pathlib.Path(state)
        self.argv = argv
        self.settings = dict(v.split('=', 1) for k, v in zip(argv, argv[1:]) if k == '-c')
        self.events = queue.Queue()
        self.deferred, self.queued = [], []
        self.session = self.lock = self.mcp = self.wake = self.waits = None
        self.running = None
        self.steps = 0

        def reader():
            for line in sys.stdin:
                self.events.put(json.loads(line))
            self.events.put('EOF')
        threading.Thread(target=reader, daemon=True).start()

    # ---- plumbing -----------------------------------------------------
    def emit(self, obj):
        sys.stdout.write(json.dumps({'jsonrpc': '2.0', **obj}) + '\n')
        sys.stdout.flush()

    def note(self, method, live=False, **params):
        event = {'method': method, 'params': {'sessionId': self.session['id'], **params}}
        if not live:  # an event of the session's view, which view/page gives again
            self.session['view'].append(event)
            self.save()
        self.emit(event)

    def ok(self, msg, result):
        self.emit({'id': msg['id'], 'result': result})

    def accept(self, msg, **result):
        self.ok(msg, {'commandId': msg['params']['commandId'], 'status': 'accepted', **result})

    def fail(self, msg, kind, message='refused'):
        self.emit({'id': msg['id'], 'error': {'code': -32000, 'message': message, 'data': {'kind': kind}}})

    def get(self, timeout):
        try:
            return self.events.get(timeout=timeout)
        except queue.Empty:
            return None

    def dir(self, sid):
        return self.state / 'muse-sessions' / sid

    def save(self):
        path = self.dir(self.session['id']) / 'view.json'
        path.with_suffix('.tmp').write_text(json.dumps(self.session))
        path.with_suffix('.tmp').replace(path)

    def log(self, of, **payload):
        with open(self.dir(self.session['id']) / 'session.jsonl', 'a') as f:
            f.write(json.dumps({'payload_type': of, 'payload': payload}) + '\n')

    def run_log(self, turn, kind, **event):
        self.log('runtime.session', kind='run', run_id=turn, event={'kind': kind, **event})

    # ---- the session --------------------------------------------------
    def run(self):
        while True:
            msg = self.deferred.pop(0) if self.deferred else self.get(0.05)
            if msg == 'EOF':
                if self.session and (self.dir(self.session['id']) / 'view.json').exists():
                    self.session['closed'] = True
                    self.save()
                return
            if msg is not None and 'method' in msg and 'id' in msg:
                self.request(msg)
            if self.wake and time.monotonic() >= self.wake[0]:
                self.own_turn(self.wake[1])
            if self.session and self.fires('idle'):
                self.own_turn({'fire': True, 'wake_text': 'Fired'})
            while self.queued:
                self.turn(self.queued.pop(0))

    def request(self, msg):
        m, p = msg['method'], msg.get('params') or {}
        if m == 'initialize':
            self.ok(msg, {'schema': {'version': 1}, 'sessionDurability': 'durable',
                          'experimentalApi': p['capabilities'].get('experimentalApi') is True})
        elif m == 'account/read':
            path = self.state / 'muse-account.json'
            found = json.loads(path.read_text()) if path.exists() else {}
            if found.pop('once_open', False) and not self.session:
                found = {}
            self.ok(msg, found or {'state': 'accountLogin', 'credentialRequired': True})
        elif m in ('session/start', 'session/resume'):
            self.open(msg, p)
        elif m == 'mcpServer/readInventory':
            self.ok(msg, {'servers': [{'name': n, 'state': 'connected', 'required': True} for n in self.servers()]})
        elif m == 'view/page':
            view, end = self.session['view'], int(p.get('cursor') or len(self.session['view']))
            start = max(0, end - min(p['limit'], 7))  # short pages, so that callers must turn them
            self.ok(msg, {'events': view[start:end], 'nextCursor': str(start) if start else None})
        elif m == 'session/read':
            self.ok(msg, {'session': {'sessionId': self.session['id'], 'quiescent': self.quiescent()}})
        elif m == 'schedule/list':
            path = self.state / 'muse-schedules.json'
            self.ok(msg, {'schedules': json.loads(path.read_text()) if path.exists() else []})
        elif m == 'turn/start':
            self.turn(msg)
        elif m == 'turn/interrupt':
            self.accept(msg, turnId=p.get('turnId'))
        elif m == 'turn/unqueue':
            self.fail(msg, 'commandRejected', 'the turn is not queued')
        elif m == 'turn/steer':
            self.fail(msg, 'commandRejected', 'already_terminal')
        elif m == 'approval/decide':
            (self.state / 'approval.json').write_text(json.dumps(p))
            self.accept(msg)
        else:
            self.fail(msg, 'methodNotFound', f'unknown method {m}')

    def quiescent(self):
        """No turn runs, no work is in the background and no result of it waits."""
        return self.running is None and self.wake is None and self.waits is None

    def fires(self, when):
        """What someone scheduled is due: while the session is idle, or, after a
        process that was killed, when the next turn runs."""
        path = self.state / 'muse-fires'
        due = path.exists() and path.read_text() == when
        if due:
            path.unlink()
        return due

    def left_behind(self):
        """What Muse 1.4.29 does with the work of the process before this one:
        a command, and an agent when it was killed, are over without a word. Of
        a monitor (and an agent, when it ended in order) it tells, after an
        ordered end in a turn of its own at once, else in the next turn."""
        left, closed = self.session.get('left', []), self.session.pop('closed', False)
        told = [d for _, _, d in left if d.get('monitor')]
        self.put_away()
        if told and closed:
            self.wake = (0, told[0])
        elif told:
            self.waits = told[0]

    def servers(self):
        plugins = self.state / 'muse-plugins.json'
        return {**{k.removeprefix('mcpServers.'): json.loads(v) for k, v in self.settings.items()
                   if k.startswith('mcpServers.')},
                **(json.loads(plugins.read_text()) if plugins.exists() else {})}

    def open(self, msg, p):
        cwd = p['workspaceRoot']
        assert p['workspaceRoots'] == [cwd] and p['recoveryMode'] == 'off', p
        if cwd.endswith('#silent'):
            return
        if cwd.endswith('#fail'):
            return self.fail(msg, 'invalidParams', 'not an existing directory')
        sid = p.get('sessionId') or str(uuid.uuid4())
        new = msg['method'] == 'session/start'
        # Muse 1.4.29 does not always find a session that never had a turn.
        view, lucky = self.dir(sid) / 'view.json', (self.state / 'muse-finds-empty').exists()
        if not new and not (view.exists() and (lucky or json.loads(view.read_text())['view'])):
            return self.fail(msg, 'sessionNotFound')
        self.dir(sid).mkdir(parents=True, exist_ok=True)
        self.lock = open(self.dir(sid) / 'lock', 'w')
        try:
            fcntl.flock(self.lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except OSError:
            return self.fail(msg, 'sessionInUse')
        self.session = {'id': sid, 'workspaceRoot': cwd, 'view': []} if new \
            else json.loads((self.dir(sid) / 'view.json').read_text())
        self.save()
        self.native = Native(self.state, sid, cwd)
        identity = json.loads(self.settings.get('run.system_prompt_append', 'null'))
        self.native.record.update(identity=identity, argv=self.argv)
        self.native.record.setdefault('opened', []).append([msg['method'], cwd, identity])
        self.native.save()
        if (self.state / 'muse-forgets').exists():  # a Muse that does not apply the setting
            identity = 'somebody else'
        self.log('runtime.session.metadata', record={'system_prompt_append': {'text': identity.strip()}} if identity else {})
        spec = self.servers().get('daimon')
        self.mcp = (spec['command'], spec['args']) if spec else None
        self.left_behind()
        self.ok(msg, {'session': {
            'sessionId': sid, 'status': 'running' if self.wake else 'idle', 'workspaceRoot': self.session['workspaceRoot'],
            'path': str(self.dir(sid) / 'session.jsonl'), 'quiescent': self.quiescent(), 'approvalMode': {'mode': 'allowAll'}}})

    def use_servers(self):
        """Lists and calls the tools of every stdio server but the controller."""
        used = {}
        for name, spec in self.servers().items():
            if name == 'daimon' or 'url' in spec:
                used[name] = spec
                continue
            listed, digest, other = ask_server(spec, ('tools/list', {}), ('tools/call', {'name': 'digest'}), ('tools/call', {'name': 'other'}))
            used[name] = {'tools': [t['name'] for t in listed['result']['tools']], 'digest': digest, 'other': other}
        (self.state / 'mcp-used.json').write_text(json.dumps(used))

    # ---- turns --------------------------------------------------------
    def item(self, turn, kind, how='completed', live=False, **item):
        item = {'itemId': str(uuid.uuid4()), **item}
        self.note(f'item/{how}', live, item={'kind': kind, 'turnId': turn, 'recordedAt': '2026-12-16T00:00:00Z', **item})
        return item['itemId']

    def say(self, turn, text, phase='finalAnswer'):
        at = self.item(turn, 'agentMessage', 'started', True, text='', messagePhase=phase)
        self.note('item/delta', True, itemId=at, field='text', delta=text[:3])
        self.note('item/delta', True, itemId=at, field='text', delta=text[3:])
        self.item(turn, 'agentMessage', itemId=at, text=text, messagePhase=phase)

    def begin(self, turn, command):
        self.running = turn
        self.run_log(turn, 'started')
        self.note('turn/started', turnId=turn, commandId=command)

    def end(self, turn, terminal, **more):
        self.running = None
        self.run_log(turn, 'terminal', terminal=terminal)
        self.note('turn/completed', turnId=turn, terminal=terminal, **more)

    def step(self, turn, d=None):
        tokens = int((d or {}).get('tokens') or 100)
        self.run_log(turn, 'model_completed', usage={'input_tokens': tokens})

    def refused(self, turn, d):
        """The provider refuses the model request of this turn."""
        facet = {'kind': 'external_attempt', 'http_status': 429, 'error_kind': 'tier_limit'}
        self.log('runtime.session', kind='task', run_id=turn, event={'kind': 'status', 'details': {'facets': [facet]}})
        error = {'kind': 'modelError', 'message': QUOTA, 'retryable': False}
        if d.get('quota_reset'):
            error['quota'] = {'limitKind': 'tierLimit', 'resetsAtMs': int(d['quota_reset'])}
        self.end(turn, 'failed', error=error)

    def first_work(self, turn, d, text):
        def start(tools, step):
            for t in tools:
                self.tool(turn, t)
            return tools

        def asked():
            end = time.monotonic() + 0.3
            while time.monotonic() < end:
                msg = self.get(0.02)
                if isinstance(msg, dict) and msg.get('method') == 'turn/steer':
                    self.steered(msg)
                    return True
                if msg is not None:
                    self.deferred.append(msg)
            return False
        first_work(self.native, d, text, lambda t: self.say(turn, t, 'commentary'), start,
                   lambda t: self.item(turn, 'toolCall', itemId=t), asked)

    def tool(self, turn, at):
        self.log('tool_batch.submitted')
        self.item(turn, 'toolCall', 'started', itemId=at)

    def steered(self, msg, answer=True):
        text = msg['params']['input'][0]['text']
        self.native.received('steer', text)
        self.item(self.running, 'userMessage', text=text, commandId=msg['params']['commandId'])
        if answer:
            self.accept(msg, turnId=self.running)
        return text

    def busy_request(self, msg):
        """A request while a turn runs that does not concern it."""
        m, p = msg.get('method'), msg.get('params') or {}
        if m == 'turn/start':
            self.queued.append(msg)
            self.accept(msg, turnId=p['commandId'], disposition='queued', startedNewTurn=False)
            p['_queued'] = True
        elif m == 'turn/unqueue' and any(q['params']['commandId'] == p['turnId'] for q in self.queued):
            self.queued = [q for q in self.queued if q['params']['commandId'] != p['turnId']]
            self.accept(msg, turnId=p['turnId'])
            self.note('turn/unqueued', turnId=p['turnId'], commandId=p['turnId'])
        elif m == 'turn/steer':
            self.fail(msg, 'commandRejected', 'expected turn mismatch')
        elif m in ('account/read', 'mcpServer/readInventory', 'view/page', 'session/read', 'schedule/list'):
            self.request(msg)
        else:
            self.deferred.append(msg)

    def turn(self, msg):
        p = msg['params']
        turn, text = p['commandId'], p['input'][0]['text']
        d = parse(text.rpartition('[end Gateway continuity block]')[2])
        if d.get('busy_once') and self.native.once('busy', text):
            self.native.received('submit', text)
            return self.fail(msg, 'overloaded', 'the host is overloaded')
        earlier = len(self.native.record['history'])
        self.native.record.setdefault('images', []).append(
            [[i['mediaType'], hashlib.sha256(base64.b64decode(i['base64Data'])).hexdigest()] for i in p['input'][1:]])
        self.native.received('submit', text)
        if not p.get('_queued'):
            self.accept(msg, turnId=turn, disposition='started', startedNewTurn=True)
        self.begin(turn, turn)
        self.item(turn, 'userMessage', text=text, commandId=turn)
        if d.get('quota_once') and self.native.once('quota', text):
            return self.refused(turn, d)
        if d.get('refuse') and self.native.once('refuse', text):
            return self.end(turn, 'failed', error={'kind': 'modelError', 'message': d['refuse'], 'retryable': True})
        soak_mark(self.state, d, 'committed')
        if d.get('lost_outcome_once') and self.native.once('lost_outcome', text):
            at = self.item(turn, 'agentMessage', 'started', True, text='', messagePhase='finalAnswer')
            self.note('item/delta', True, itemId=at, field='text', delta='Draft of an answer whose outcome will be lost')
            while self.get(0.5) != 'EOF':
                pass
            sys.exit(0)
        if d.get('quota_after_work') and self.native.once('quota_after_work', text):
            if d['quota_after_work'] != 'log':  # 'log': only the durable log tells of the step
                self.item(turn, 'toolCall', 'started', itemId='t1')
                self.item(turn, 'toolCall', itemId='t1')
            self.step(turn)
            return self.refused(turn, d)
        if d.get('approval'):
            self.emit({'id': 'approve', 'method': 'approval/request', 'params': {
                'sessionId': self.session['id'], 'approvalId': 'ap-1', 'currentRequirementId': {'stage': 1},
                'availableChoices': [{'choiceId': 'c-yes', 'decision': 'approved'}, {'choiceId': 'c-no', 'decision': 'denied'}]}})
        self.use_servers()
        self.item(turn, 'reasoning', 'started', True)
        if d.get('compact'):
            # As Muse 1.5.5 tells it.
            at = self.item(turn, 'compaction', 'started', status='inProgress', trigger='auto', tokensBefore=57028)
            self.item(turn, 'compaction', itemId=at, status='completed', trigger='auto', outcome='compacted',
                      tokensBefore=57028, tokensAfter=27643)
        consulted, hook = controller(self.mcp, d, text)
        hook = signed(self.servers(), d, hook)
        if d.get('skill'):
            hook = shared_skill(self.servers().get('shared_skills'), d['skill'])
        steered = []
        hold = bool(d.get('hold'))
        ends = time.monotonic() + 2 if d.get('steer_silent') or d.get('steer_drop') else float('inf')
        delay = float(d.get('slow') or 40) / 1000.0
        start = time.monotonic()
        soak_mark(self.state, d, 'first_text')
        draft = self.item(turn, 'agentMessage', 'started', True, text='', messagePhase='finalAnswer')
        if not d.get('reply_empty'):
            self.note('item/delta', True, itemId=draft, field='text', delta=working(d))
        if d.get('message'):
            self.say(turn, working(d))
        if d.get('aside'):
            self.say(turn, aside(d), 'commentary')
        self.first_work(turn, d, text)
        if late := self.session.pop('late_model', None):
            self.give(*late)
        for tool in ('model', 'accepted', 'check'):
            if d.get(tool):
                self.give(*self.ask(turn, tool, d[tool]))
        if d.get('late_model'):  # it goes on in the background until the next turn
            late = self.ask(turn, 'model', d['late_model'])
            self.item(turn, 'toolCall', 'updated', itemId=late[1], backgroundStatus={'state': 'backgrounded'})
            self.session['late_model'] = late
        if d.get('background'):
            tool = {'itemId': 'bg-' + uuid.uuid4().hex[:8]}
            self.tool(turn, tool['itemId'])
            self.item(turn, 'toolCall', 'updated', backgroundStatus={'state': 'backgrounded'}, **tool)
            self.session.setdefault('left', []).append((turn, tool, d))
            self.save()
        if d.get('long_tool'):
            self.tool(turn, 'long')
        gone = False
        while (hold and time.monotonic() < ends) or time.monotonic() - start < delay:
            ev = self.get(0.02)
            if self.wake and self.wake[1].get('wake_joins') and time.monotonic() >= self.wake[0]:
                # The result of that work is told to the model in this turn.
                told, self.wake = self.wake[1], None
                self.put_away()
                self.say(turn, told.get('wake_text') or 'Background report')
            m = ev.get('method') if isinstance(ev, dict) else None
            if ev is None:
                continue
            if ev == 'EOF' and d.get('deaf'):
                gone = True
            elif ev == 'EOF':
                sys.exit(0)
            elif m == 'turn/interrupt' and d.get('deaf'):
                pass
            elif m == 'turn/interrupt':
                self.accept(ev, turnId=turn)
                return self.end(turn, 'cancelled', reason='interrupted')
            elif m == 'turn/steer' and d.get('steer_drop'):
                pass  # lost: no record, no answer
            elif m == 'turn/steer' and ev['params']['expectedTurnId'] == turn:
                s = self.steered(ev, not d.get('steer_silent'))
                steered.append(s)
                self.first_work(turn, parse(s), s)
            elif m == 'approval/decide':
                self.request(ev)
            elif m:
                self.busy_request(ev)
        if d.get('long_tool'):
            self.item(turn, 'toolCall', itemId='long')
        soak_mark(self.state, d, 'terminal')
        self.step(turn, d)
        if self.fires('next'):
            self.item(turn, 'scheduledFire')
        if self.waits:
            told, self.waits = self.waits, None
            self.say(turn, told.get('wake_text') or 'Background report')
        for part in compose(text, d, consulted, steered, hook, earlier, memory=self.native.record['history']):
            self.say(turn, part)
        # Muse's own check after each turn, which holds the turn open.
        child = self.item(turn, 'reminderChild', 'started', reminderAgentId='goal-reminder')
        self.item(turn, 'reminderChild', itemId=child, reminderAgentId='goal-reminder')
        self.end(turn, 'completed')
        if gone:
            sys.exit(0)
        if d.get('background'):
            self.wake = (time.monotonic() + float(d['background']) / 1000.0, d)

    def ask(self, turn, how, job):
        """A call of a generation tool starts: a new job ('accepted': its files do
        not arrive), or a 'check' that fetches the files of one."""
        item = {'itemId': 'job-' + uuid.uuid4().hex[:8],
                'tool': 'mcp__muse_3d__' + ('check_3d_job' if how == 'check' else 'generate_3d_model')}
        self.log('tool_batch.submitted')
        self.item(turn, 'toolCall', 'started', **item)
        return turn, item['itemId'], item['tool'], how, job

    def give(self, turn, at, tool, how, job):
        """The call ends, with the result Muse 1.4.29 shows of the tools' server
        (adapters/muse/generation-mcp.mjs)."""
        self.model(job, how != 'accepted')
        text = f'Generation accepted: job {job}. The download did not finish.'
        if how != 'accepted':
            text = f'3D model downloaded ({"download" if how == "check" else "generate"}, job {job}, variant pro).\nPackage directory: /x/'
        self.item(turn, 'toolCall', itemId=at, tool=tool, visibleOutput=text + '\n\nElapsed: 1 s. Muse Code session: s.')

    def model(self, job, saved=True):
        """A 3D job is written down with the package that it saved, as the
        generation tools' server does (adapters/muse/models.mjs)."""
        root = pathlib.Path(self.session['workspaceRoot'])
        folder = root / 'generated_models' / job
        if not saved:
            with open(root / '.muse-3d-jobs.jsonl', 'a') as ledger:
                ledger.write(json.dumps({'schema': 'daimon-gateway.muse-3d-job/v1', 'jobId': job, 'saved': None}) + '\n')
            return
        folder.mkdir(parents=True, exist_ok=True)
        def made(name, **more):
            (folder / name).write_text(f'{name} of {job}')
            return {'path': str(folder / name), 'sha256': hashlib.sha256((folder / name).read_bytes()).hexdigest(), **more}
        receipt = {'schema': 'daimon-gateway.muse-3d-job/v1', 'jobId': job, 'conceptImage': made('concept.png')['path'],
                   'saved': {'directory': str(folder), 'primary': made('model.glb'), 'preview': made('preview.png')['path'],
                             'companions': [made('skin.bin', kind='texture')]}}
        with open(root / '.muse-3d-jobs.jsonl', 'a') as ledger:
            ledger.write(json.dumps({'schema': receipt['schema'], 'jobId': job}) + '\n' + json.dumps(receipt) + '\n')

    def put_away(self):
        for turn, tool, _ in self.session.pop('left', []):
            self.item(turn, 'toolCall', backgroundStatus={'state': 'backgrounded'}, **tool)

    def own_turn(self, d):
        """The background work is done: a turn of Muse's own."""
        self.wake = None
        self.put_away()
        turn, tool = str(uuid.uuid4()), 'own-' + uuid.uuid4().hex[:8]
        self.begin(turn, turn)
        if d.get('fire'):
            self.item(turn, 'scheduledFire')
        self.item(turn, 'toolCall', 'started', itemId=tool)
        end = time.monotonic() + float(d.get('wake_slow') or 50) / 1000.0
        while time.monotonic() < end:
            ev = self.get(0.02)
            if ev == 'EOF':
                sys.exit(0)
            if ev is None or 'method' not in ev:
                continue
            if ev['method'] == 'turn/interrupt' and d.get('wake_stop') == 'refused':
                self.fail(ev, 'commandRejected')
                continue
            if ev['method'] == 'turn/interrupt':
                self.accept(ev, turnId=turn)
                if d.get('wake_stop') == 'late':
                    time.sleep(1.2)
                self.item(turn, 'toolCall', itemId=tool)
                return self.end(turn, 'cancelled', reason='interrupted')
            self.busy_request(ev)
        if d.get('fire'):  # it goes on in the background
            self.item(turn, 'toolCall', 'updated', backgroundStatus={'state': 'backgrounded'}, itemId=tool)
            self.session.setdefault('left', []).append((turn, {'itemId': tool}, d))
            self.save()
        else:
            self.item(turn, 'toolCall', itemId=tool)
        self.step(turn)
        if d.get('wake_model'):
            self.give(*self.ask(turn, 'model', d['wake_model']))
        self.say(turn, d.get('wake_text') or 'Background report')
        self.end(turn, 'completed')
        if d.get('fire'):
            self.wake = (time.monotonic() + 600, {'wake_text': 'PRIVATE_SCHEDULE_REPORT'})
