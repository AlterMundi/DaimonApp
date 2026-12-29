"""Fake `codex app-server` (JSON-RPC lines on standard input and output) for
the conformance suite. It implements the v2 methods the adapter uses:
initialize, thread/start, thread/resume, turn/start, turn/steer and
turn/interrupt, with turn/started, item/completed, agentMessage deltas,
error and turn/completed notifications. Threads persist in the state
directory. No model and no network.

As Codex 0.177.4 and 0.178.0 do (#1633): the idle status comes before
turn/completed (hook_delay and steer_order give the other order), closing the
input interrupts the running turn without a terminal event, and a tool that
would need an approval is refused under `never`."""
import json
import os
import pathlib
import queue
import subprocess
import sys
import threading
import time
import uuid

from directives import Native, aside, compose, controller, first_work, mark, parse, signed, silent, soak_mark, strip, usage, working


HOOK_KEY, HOOK_HASH = '/<session-flags>/config.toml:pre_tool_use:0:0', 'sha256:fixture'
BACK_KEY, BACK_HASH = '/<session-flags>/config.toml:session_start:0:0', 'sha256:fixture-compacted'
SUB_KEY, SUB_HASH = '/<session-flags>/config.toml:subagent_start:0:0', 'sha256:fixture-subagent'


def merge(below, above):
    """One configuration layer over another, as Codex does: key by key."""
    out = dict(below)
    for k, v in above.items():
        out[k] = merge(out[k], v) if isinstance(v, dict) and isinstance(out.get(k), dict) else v
    return out



def ask_server(spec, *calls):
    """The answers of a configured MCP server, which inherits the harness's
    environment and standard error."""
    p = subprocess.Popen([spec['command'], *spec.get('args', [])], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                         env={**os.environ, **(spec.get('env') or {})}, text=True)
    answers = []
    for n, (method, params) in enumerate((('initialize', {}), *calls)):
        p.stdin.write(json.dumps({'jsonrpc': '2.0', 'id': f'n-{n}', 'method': method, 'params': params}) + '\n')
        p.stdin.flush()
        answers.append(json.loads(p.stdout.readline()))
        assert answers[-1]['id'] == f'n-{n}', answers[-1]
    p.stdin.close()
    p.wait(5)
    return answers[1:]


class AppServer:
    def __init__(self, state, argv):
        self.state = pathlib.Path(state)
        self.dir = self.state / 'codex-threads'
        self.dir.mkdir(parents=True, exist_ok=True)
        self.events = queue.Queue()
        self.deferred = []
        self.late = None
        self.thread = None
        self.mcp = None
        self.ask = False
        self.idle_late = False
        self.cwd = os.getcwd()
        # One command hook before each tool, as `-c hooks.PreToolUse=...`
        # gives it: it runs only in a thread that trusts its hash.
        self.hook = self.back_hook = self.sub_hook = None
        for a in argv:
            # A Codex without hooks: the state directory says so.
            if a.startswith('hooks.') and not (pathlib.Path(state) / 'no-hooks').exists():
                command = json.loads(a.split('command=', 1)[1].rsplit(',timeout', 1)[0])
                if a.startswith('hooks.PreToolUse='):
                    self.hook = command
                elif a.startswith('hooks.SessionStart=[{matcher="compact",') and 'additionalContextLimit=0' in a:
                    self.back_hook = command
                elif a.startswith('hooks.SubagentStart='):
                    self.sub_hook = command
        self.trusted = self.back_trusted = self.sub_trusted = False
        self.steps = 0
        self.left = []  # what turns left running: until when, whether a subagent, how
        self.own = None  # the turn that one of those opened: until when, itself, how
        # Its home also holds an API key, billed per use: only the ChatGPT
        # login and the built-in provider keep a thread off it (#1633).
        self.chatgpt_only = 'forced_login_method="chatgpt"' in argv

        def reader():
            for line in sys.stdin:
                try:
                    self.events.put(json.loads(line))
                except ValueError:
                    pass
            self.events.put('EOF')
        threading.Thread(target=reader, daemon=True).start()

    # ---- plumbing -----------------------------------------------------
    def emit(self, obj):
        obj.setdefault('jsonrpc', '2.0')
        sys.stdout.write(json.dumps(obj) + '\n')
        sys.stdout.flush()

    def note(self, method, params):
        self.emit({'method': method, 'params': {'threadId': self.thread['id'] if self.thread else None, **params}})

    def ok(self, msg, result):
        self.emit({'id': msg['id'], 'result': result})

    def fail(self, msg, message, info=None, code=-32000):
        self.emit({'id': msg['id'], 'error': {'code': code, 'message': message,
                                              **({'data': {'codexErrorInfo': info}} if info else {})}})

    def get(self, timeout):
        # Fresh requests first, so an interrupt is never stuck behind requests
        # deferred to the main loop.
        try:
            return self.events.get_nowait()
        except queue.Empty:
            pass
        if self.deferred and timeout >= 0.5:
            return self.deferred.pop(0)
        try:
            return self.events.get(timeout=timeout)
        except queue.Empty:
            return None

    def save(self):
        tmp = self.dir / f"{self.thread['id']}.json.tmp"
        tmp.write_text(json.dumps(self.thread))
        tmp.replace(self.dir / f"{self.thread['id']}.json")

    def load(self, tid):
        p = self.dir / f'{tid}.json'
        return json.loads(p.read_text()) if p.exists() else None

    def ambient(self, cwd):
        """The MCP servers of Codex's own configuration (codex-ambient.json in
        the state directory): the profile's, the project's and the plugins'."""
        path = self.state / 'codex-ambient.json'
        own = json.loads(path.read_text()) if path.exists() else {}
        return own.get('user', {}), own.get('projects', {}).get(cwd, {}), own.get('plugins', {})

    def use_servers(self, servers, asks):
        """Lists and calls the tools of every server but the controller; what
        it found goes to mcp-used.json. A call that would need an approval is
        refused, as Codex does with an unannotated tool (#1633)."""
        used = {}
        for name, spec in servers.items():
            if name == 'daimon' or spec.get('url'):
                used[name] = spec
                continue
            listed, digest, other = ask_server(spec, ('tools/list', {}), ('tools/call', {'name': 'digest'}), ('tools/call', {'name': 'other'}))
            modes = {t: (spec.get('tools') or {}).get(t, {}).get('approval_mode', spec.get('default_tools_approval_mode'))
                     for t in ('digest', 'other')}
            used[name] = {'command': [spec['command'], *spec.get('args', [])], 'tools': [t['name'] for t in listed['result']['tools']],
                          'digest': digest, 'other': other, 'runs': [t for t, mode in modes.items() if mode == 'approve' or not asks]}
        (self.state / 'mcp-used.json').write_text(json.dumps(used))

    def configure(self, params):
        """The thread's servers; starting or resuming a thread trusts its project."""
        if not self.chatgpt_only or params.get('modelProvider') != 'openai':
            return 'this thread could use the API key: a route billed per use'
        config = params.get('config') or {}
        # What the thread was configured with, for the checks.
        (self.state / 'codex-thread-params.json').write_text(json.dumps(
            {'sandbox': params.get('sandbox'), 'features': config.get('features'),
             'memories': config.get('memories'), 'agents.max_depth': config.get('agents.max_depth')}))
        user, project, plugins = self.ambient(params.get('cwd') or self.cwd)
        servers = merge(merge(user, project), config.get('mcp_servers') or {})
        if (config.get('features') or {}).get('plugins') is not False:
            servers = merge(plugins, servers)
        for name, spec in servers.items():
            if not spec.get('command') and not spec.get('url'):
                return f'failed to load configuration: invalid transport in mcp_servers.{name}'
        servers = {k: v for k, v in servers.items() if v.get('enabled') is not False}
        spec = servers.get('daimon')
        if spec:
            self.mcp = (spec['command'], spec.get('args', []))
        state = (params.get('config') or {}).get('hooks.state') or {}
        self.trusted = state.get(HOOK_KEY, {}).get('trusted_hash') == HOOK_HASH
        self.back_trusted = state.get(BACK_KEY, {}).get('trusted_hash') == BACK_HASH
        self.sub_trusted = state.get(SUB_KEY, {}).get('trusted_hash') == SUB_HASH
        # Full access runs every tool; any other sandbox asks, and `never` refuses.
        # Without one, the fixture's own configuration has no full access.
        self.ask = params.get('approvalPolicy') == 'never' and params.get('sandbox') != 'danger-full-access'
        self.servers = servers
        self.use_servers(servers, self.ask)
        if params.get('cwd'):
            self.cwd = params['cwd']
        return None

    def refuses(self, tool):
        a = tool.get('annotations') or {}
        free = a.get('readOnlyHint') or (a.get('destructiveHint') is False and a.get('openWorldHint') is False)
        return 'MCP tool call requires approval, but approval policy is never' if self.ask and not free else None

    def unapproved(self, tool):
        """As `refuses`, for a server of the list: its own approval counts."""
        spec = self.servers['dmk_curate' if tool.get('name') == 'dmk_remember' else 'matrix_chat']
        mode = (spec.get('tools') or {}).get(tool.get('name'), {}).get('approval_mode', spec.get('default_tools_approval_mode'))
        return None if mode == 'approve' else self.refuses(tool)

    def interrupted(self, turn):
        """The input closed under a running turn: stored, never reported."""
        turn['status'] = 'interrupted'
        self.save()
        sys.exit(0)

    # ---- the session --------------------------------------------------
    def run(self):
        while True:
            msg = self.get(0.05 if (self.left or self.own) and not self.deferred else 1.0)
            self.own_turn()
            if msg is None:
                continue
            if msg == 'EOF':
                return
            method = msg.get('method')
            if 'id' not in msg:
                continue
            p = msg.get('params') or {}
            if method == 'initialize':
                self.experimental = (p.get('capabilities') or {}).get('experimentalApi') is True
                self.ok(msg, {'userAgent': 'codex-fixture'})
            elif method == 'hooks/list':
                hooks = [{'key': key, 'eventName': event, 'command': command, 'source': 'sessionFlags',
                          'currentHash': digest, 'trustStatus': 'untrusted'} for key, event, command, digest in (
                              (HOOK_KEY, 'preToolUse', self.hook, HOOK_HASH),
                              (BACK_KEY, 'sessionStart', self.back_hook, BACK_HASH),
                              (SUB_KEY, 'subagentStart', self.sub_hook, SUB_HASH)) if command]
                self.ok(msg, {'data': [{'cwd': self.cwd, 'hooks': hooks, 'warnings': [], 'errors': []}]})
            elif method == 'model/list':
                self.ok(msg, {'data': [{'id': m, 'model': m, 'hidden': m == 'two'} for m in ('one', 'two')], 'nextCursor': None})
            elif method == 'skills/list':
                skills = [{'name': 'fixture-skill', 'description': 'd', 'scope': 'user', 'enabled': True, 'path': '/s', 'pluginId': None}]
                self.ok(msg, {'data': [{'cwd': cwd, 'skills': skills, 'errors': []} for cwd in p['cwds']]})
            elif method == 'config/read':
                # A project not trusted yet is a layer, not in effect.
                user, project, _ = self.ambient(p.get('cwd') or self.cwd)
                layers = [{'name': {'type': 'project'}, 'config': {'mcp_servers': project}, 'disabledReason': 'untrusted'},
                          {'name': {'type': 'user'}, 'config': {'mcp_servers': user}}]
                self.ok(msg, {'config': {'mcp_servers': user}, 'layers': layers if p.get('includeLayers') else None})
            elif method == 'thread/start':
                refused = self.configure(p)
                if refused:
                    self.fail(msg, refused)
                    continue
                self.thread = {'id': str(uuid.uuid4()), 'cwd': self.cwd, 'instructions': p.get('developerInstructions'),
                               'turns': []}
                self.native = Native(self.state, self.thread['id'], self.cwd)
                self.native.record['identity'] = p.get('developerInstructions')
                self.native.record['told'] = [p.get('developerInstructions')]
                self.native.save()
                self.save()
                self.ok(msg, {'thread': {'id': self.thread['id']}, 'cwd': self.cwd, 'model': 'fixture'})
            elif method == 'thread/resume':
                cwd = p.get('cwd') or ''
                if silent(cwd):
                    continue
                if cwd.endswith('#fail'):
                    self.fail(msg, 'cannot resume in that directory')
                    continue
                held = self.state / 'writer-held'  # a test fault: refusals left
                left = int(held.read_text()) if held.exists() else 0
                if left:
                    held.write_text(str(left - 1))
                    self.fail(msg, f"thread {p['threadId']} already has an active writer")
                    continue
                t = self.load(p['threadId'])
                if not t:
                    self.fail(msg, f"no rollout found for thread id {p['threadId']}", code=-32600)
                    continue
                # One that is open here already stays where it is, as in Codex.
                at = self.cwd if self.thread and self.thread['id'] == t['id'] else None
                refused = self.configure(p)
                if refused:
                    self.fail(msg, refused)
                    continue
                self.thread = t
                self.thread['cwd'] = self.cwd = at or self.cwd
                self.native = Native(self.state, t['id'], self.cwd)
                self.native.record['identity'] = p.get('developerInstructions')
                self.native.save()
                self.save()
                said = {'cwd': self.cwd}
                if (self.state / 'no-cwd').exists():  # a test fault: it does not say where
                    said = {}
                elif cwd.endswith('#gone'):  # it is elsewhere, and neither is there any more
                    os.rmdir(cwd)
                    said = {'cwd': f'{cwd}-before'}
                self.ok(msg, {'thread': {'id': t['id']}, **said, 'model': 'fixture'})
            elif method == 'turn/start':
                # What the model is told (`told`): the first instructions stay
                # on a resume, and a context is added when it changed.
                if p.get('additionalContext') is not None:
                    if not self.experimental:
                        self.fail(msg, 'turn/start.additionalContext requires experimentalApi capability')
                        continue
                    for key, entry in p['additionalContext'].items():
                        known = self.native.record.setdefault('context', {})
                        if known.get(key) != entry:
                            known[key] = entry
                            self.native.record['told'].append(entry['value'])
                self.images(p)
                self.native.record.setdefault('models', []).append(p.get('model'))
                self.native.record.setdefault('efforts', []).append(p.get('effort'))
                text = ''.join(i.get('text', '') for i in p.get('input', []))
                tid = str(uuid.uuid4())
                late, self.late = self.late, None
                if parse(text).get('start_reply_late'):
                    self.late = (msg, tid)  # answered only once the next turn has started
                else:
                    self.ok(msg, {'turn': {'id': tid, 'status': 'inProgress', 'items': []}})
                self.turn(tid, text, late=late)
            elif self.goal_control(msg) or self.asked_what_runs(msg, method, p):
                pass
            elif method == 'turn/interrupt':
                # A turn that already ended (or an automatic one being stopped),
                # or a subagent's, by its own thread and turn.
                self.ok(msg, {})
                agent = p.get('threadId')
                if self.own and p.get('turnId') == self.own[1]['id'] and not self.own[2].get('deaf'):
                    turn, self.own = self.own[1], None
                    self.finish(turn, 'interrupted')
                if p.get('turnId') == f'turn-of-{agent}' and any(w[1] == agent and not w[2].get('deaf') for w in self.left):
                    self.left = [w for w in self.left if w[1] != agent]
                    (self.state / 'agent-interrupted').write_text(agent)
                    self.emit({'method': 'turn/completed', 'params': {
                        'threadId': agent, 'turn': {'id': p['turnId'], 'status': 'interrupted', 'items': []}}})
            elif method == 'turn/steer':
                self.fail(msg, 'no active turn')
            else:
                self.fail(msg, f'unknown method {method}')

    def asked_what_runs(self, msg, method, p):
        """As codex-cli 0.177.4 answers: a command that a turn left running
        shows in its thread's background terminals and not in its status; a
        subagent is a loaded thread of its own. A Codex without these methods:
        the file `no-lists` in the state directory."""
        if (self.state / 'no-lists').exists():
            return False
        agents = [w[1] for w in self.left if w[1]]
        if method == 'thread/loaded/list':
            self.ok(msg, {'data': [self.thread['id'], *agents], 'nextCursor': None})
        elif method == 'thread/read':
            works = p['threadId'] in agents or self.own and p['threadId'] == self.thread['id']
            kind = {'type': 'active', 'activeFlags': []} if works else {'type': 'idle'}
            self.ok(msg, {'thread': {'id': p['threadId'], 'status': kind}})
        elif method == 'thread/backgroundTerminals/list':
            between = self.state / 'starts-between'  # a subagent's turn, after its thread was read
            if between.exists():
                between.unlink()
                self.agent({}, 60)
            mine = [w for w in self.left if not w[1] and p['threadId'] == self.thread['id']]
            self.ok(msg, {'data': [{'itemId': 'i', 'processId': '1', 'command': 'sleep 600'} for _ in mine], 'nextCursor': None})
        else:
            return False
        return True

    def agent(self, d, seconds):
        """A subagent begins to work, on a thread of its own."""
        agent = f'agent-{uuid.uuid4()}'
        self.left.append((time.monotonic() + seconds, agent, d))
        self.emit({'method': 'turn/started', 'params': {
            'threadId': agent, 'turn': {'id': f'turn-of-{agent}', 'status': 'inProgress', 'items': []}}})

    def own_turn(self):
        """What was left running ends; with `wake=turn` it opens a turn that
        nobody submitted, which says its report after `wake_slow`."""
        now = time.monotonic()
        over = [w for w in self.left if w[0] <= now]
        self.left = [w for w in self.left if w[0] > now]
        for _, agent, d in over:
            if d.get('wake') == 'turn' and not self.own:
                turn = {'id': str(uuid.uuid4()), 'status': 'inProgress', 'items': []}
                self.thread['turns'].append(turn)
                self.own = (now + float(d.get('wake_slow') or 0) / 1000.0, turn, d)
                mark(self.state, 'began')
                self.note('thread/status/changed', {'status': {'type': 'active', 'activeFlags': []}})
                self.note('turn/started', {'turn': {'id': turn['id'], 'status': 'inProgress', 'items': []}})
        if self.own and self.own[0] <= now:
            (_, turn, d), self.own = self.own, None
            mark(self.state, 'said')
            self.item(turn, {'type': 'agentMessage', 'id': str(uuid.uuid4()), 'text': d.get('wake_text') or 'Background report', 'phase': 'final_answer'})
            self.finish(turn, 'completed')

    def goal_control(self, msg):
        """thread/goal/set and thread/goal/clear, answered at once (also
        while a turn runs)."""
        method, p = msg.get('method'), msg.get('params') or {}
        # A test fault (goal-fault.json in the state directory): goal changes
        # answered late, or refused a number of times.
        fault_file = self.state / 'goal-fault.json'
        fault = json.loads(fault_file.read_text()) if fault_file.exists() else {}
        # Per objective too: {"reject": {"B": 1}, "delay": {"A": 1500}}.
        objective = p.get('objective') or ''
        reject, delay = fault.get('reject', 0), fault.get('delay_ms')
        if isinstance(fault.get('reject_by'), dict):
            reject = fault['reject_by'].get(objective, 0)
        if isinstance(fault.get('delay_by'), dict):
            delay = fault['delay_by'].get(objective)
        if method in ('thread/goal/set', 'thread/goal/clear') and reject > 0 and not msg.get('_late'):
            if isinstance(fault.get('reject_by'), dict):
                fault['reject_by'][objective] -= 1
            else:
                fault['reject'] -= 1
            fault_file.write_text(json.dumps(fault))
            self.fail(msg, 'goal update refused')
            return True
        if method in ('thread/goal/set', 'thread/goal/clear') and delay and not msg.get('_late'):
            late = dict(msg, _late=True)
            threading.Timer(delay / 1000, lambda: self.events.put(late)).start()
            return True
        if method == 'thread/goal/set':
            g = self.thread.get('goal') or {}
            g.update({k: p[k] for k in ('objective', 'status') if p.get(k) is not None})
            g.setdefault('status', 'active')
            self.thread['goal'] = g
            self.save()
            self.ok(msg, {'goal': g})
            self.note('thread/goal/updated', {'goal': {'threadId': self.thread['id'], **g}})
            return True
        if method == 'thread/goal/clear':
            self.thread['goal'] = None
            self.save()
            self.ok(msg, {'cleared': True})
            self.note('thread/goal/cleared', {})
            return True
        return False

    def subagent(self, turn):
        """A subagent of this turn, as codex-cli 0.177.4 tells its client:
        the parent's spawn and followup are its own tool items; the
        subagent's status, turns, drafts, commentary and answers come in its
        own thread, named by each notification's threadId."""
        sub = str(uuid.uuid4())
        parent = self.thread['id']

        def of_sub(method, params):
            self.emit({'method': method, 'params': {'threadId': sub, **params}})

        def call(tool):
            item = {'type': 'collabAgentToolCall', 'id': str(uuid.uuid4()), 'tool': tool,
                    'senderThreadId': parent, 'receiverThreadIds': [sub], 'status': 'completed'}
            self.note('item/started', {'turnId': turn['id'], 'item': {**item, 'status': 'inProgress'}})
            self.item(turn, item)

        def activity(kind):
            self.item(turn, {'type': 'subAgentActivity', 'id': str(uuid.uuid4()), 'kind': kind,
                             'agentThreadId': sub, 'agentPath': '/root/reviewer'})

        def works(n, commentary, answer):
            tid = str(uuid.uuid4())
            of_sub('thread/status/changed', {'status': {'type': 'active', 'activeFlags': []}})
            of_sub('turn/started', {'turn': {'id': tid, 'status': 'inProgress', 'items': []}})
            of_sub('item/agentMessage/delta', {'turnId': tid, 'itemId': f'c{n}', 'delta': commentary})
            of_sub('item/completed', {'turnId': tid, 'item': {'type': 'agentMessage', 'id': f'c{n}', 'text': commentary, 'phase': 'commentary'}})
            of_sub('item/started', {'turnId': tid, 'item': {'type': 'commandExecution', 'id': f'x{n}'}})
            of_sub('item/completed', {'turnId': tid, 'item': {'type': 'commandExecution', 'id': f'x{n}', 'status': 'completed'}})
            of_sub('item/agentMessage/delta', {'turnId': tid, 'itemId': f'a{n}', 'delta': answer})
            of_sub('item/completed', {'turnId': tid, 'item': {'type': 'agentMessage', 'id': f'a{n}', 'text': answer, 'phase': 'final_answer'}})
            of_sub('thread/status/changed', {'status': {'type': 'idle'}})
            of_sub('turn/completed', {'turn': {'id': tid, 'status': 'completed', 'items': []}})
            activity('completed')

        given = {}
        if self.sub_hook and self.sub_trusted:
            r = subprocess.run(['/bin/sh', '-c', self.sub_hook], capture_output=True, text=True, env={}, input=json.dumps({
                'hook_event_name': 'SubagentStart', 'session_id': parent, 'turn_id': turn['id'], 'cwd': self.cwd,
                'agent_id': sub, 'agent_type': 'default'}))
            given = json.loads(r.stdout or '{}')
        self.native.subagent(given)
        call('spawnAgent')
        activity('started')
        of_sub('thread/started', {'thread': {'id': sub}})
        works(1, 'Subagent progress: checking the curves', 'Subagent verdict one')
        call('sendInput')
        activity('interacted')
        works(2, 'Subagent progress: recomputing', 'Subagent verdict two')

    def item(self, turn, item):
        turn['items'].append(item)
        self.save()
        self.note('item/completed', {'turnId': turn['id'], 'item': item, 'completedAtMs': int(time.time() * 1000)})

    def allowed(self, turn, tool):
        """The PreToolUse hook's answer to a call."""
        if not (self.hook and self.trusted):
            return True
        r = subprocess.run(['/bin/sh', '-c', self.hook], capture_output=True, text=True, env={}, input=json.dumps({
            'session_id': self.thread['id'], 'turn_id': turn['id'], 'hook_event_name': 'PreToolUse',
            'tool_name': 'Bash', 'tool_input': {'command': 'true'}, 'tool_use_id': tool}))
        out = json.loads(r.stdout).get('hookSpecificOutput', {}) if r.stdout.strip() else {}
        return out.get('permissionDecision') != 'deny'

    def early_tool(self, turn, text):
        """One call around a steer's answer and read, recorded as `early`
        with whether it ran."""
        time.sleep(0.2)  # what came before reached the adapter
        tool = f'early-{uuid.uuid4()}'
        ran = self.allowed(turn, tool)
        if ran:
            self.note('item/started', {'turnId': turn['id'], 'item': {'type': 'commandExecution', 'id': tool}})
        self.note('thread/tokenUsage/updated', {'turnId': turn['id'], 'tokenUsage': {}})
        if ran:
            self.item(turn, {'type': 'commandExecution', 'id': tool, 'status': 'completed'})
        name = strip(text).split('\n\n')[-1].split(': ', 1)[-1][:40]
        self.native.record.setdefault('effects', []).append({'early': ran, 'for': name, 't': time.time()})
        self.native.save()
        time.sleep(0.2)

    def first_work(self, turn, d, text):
        """As codex-cli 0.177.4 does: a refused call is no item, and the
        step's token usage comes after its parallel hooks."""
        allowed = lambda tool: self.allowed(turn, tool)  # noqa: E731

        def start(tools, step):
            tools = [f'{t}-{uuid.uuid4()}' for t in tools]
            # The hook has its own way to the adapter. A real model thinks for
            # longer than what Codex said before the call takes to get there.
            time.sleep(0.2)
            ran = [t for t in tools if allowed(t)]
            for t in ran:
                self.note('item/started', {'turnId': turn['id'], 'item': {'type': 'commandExecution', 'id': t}})
            self.note('thread/tokenUsage/updated', {'turnId': turn['id'], 'tokenUsage': {}})
            return ran

        def asked():
            # Nothing refuses: the steer may come while the tool runs.
            end = time.monotonic() + 0.3
            while time.monotonic() < end:
                msg = self.get(0.02)
                if isinstance(msg, dict) and msg.get('method') == 'turn/steer':
                    s = ''.join(i.get('text', '') for i in msg['params'].get('input', []))
                    self.native.received('steer', s)
                    self.ok(msg, {'turnId': turn['id']})
                    return True
                if msg is not None:
                    self.deferred.append(msg)
            return False
        first_work(self.native, d, text,
                   lambda t: self.item(turn, {'type': 'agentMessage', 'id': str(uuid.uuid4()), 'text': t, 'phase': 'commentary'}),
                   start, lambda t: self.item(turn, {'type': 'commandExecution', 'id': t, 'status': 'completed'}),
                   None if self.hook and self.trusted else asked)

    def finish(self, turn, status, error=None):
        turn['status'] = status
        if error:
            turn['error'] = error
        self.save()
        if not self.idle_late:
            self.note('thread/status/changed', {'status': {'type': 'idle'}})
        self.note('turn/completed', {'turn': {'id': turn['id'], 'status': status, 'items': [], 'error': error}})

    def images(self, p):
        if paths := [i['path'] for i in p.get('input', []) if i['type'] == 'localImage']:
            self.native.record.setdefault('images', []).append(paths)

    def scripted(self, turn, steps, steers, answer):
        """The steers of one turn, a, b... in order of arrival, acted out
        step by step: rX answers X as incorporated, eX echoes it as a user
        item, xX refuses it, end completes the turn, idle rests."""
        echo = {}
        for x, (_, s) in steers.items():
            if {'r' + x, 'e' + x} & set(steps):
                self.native.received('steer', s)
                echo[x] = {'type': 'userMessage', 'id': str(uuid.uuid4()), 'content': [{'type': 'text', 'text': s}]}
                turn['items'].append(echo[x])
                answer += f' Also incorporated: "{strip(s)}".'
        self.save()
        for step in steps:
            if step == 'end':
                self.item(turn, {'type': 'agentMessage', 'id': str(uuid.uuid4()), 'text': answer, 'phase': 'final_answer'})
                self.finish(turn, 'completed')
            elif step == 'idle':
                self.note('thread/status/changed', {'status': {'type': 'idle'}})
            elif step[0] == 'r':
                self.ok(steers[step[1]][0], {'turnId': turn['id']})
            elif step[0] == 'e':
                self.note('item/completed', {'turnId': turn['id'], 'item': echo[step[1]]})
            else:
                self.fail(steers[step[1]][0], 'no active turn')

    def turn(self, tid, text, automatic=False, late=None):
        turn = {'id': tid, 'status': 'inProgress', 'items': [], 'automatic': automatic}
        self.thread['turns'].append(turn)
        d = parse(text)
        earlier = len(self.native.record['history'])
        self.native.received('submit', text)
        self.idle_late = bool(d.get('hook_delay') or d.get('steer_order'))
        self.note('thread/status/changed', {'status': {'type': 'active', 'activeFlags': []}})
        self.note('turn/started', {'turn': {'id': tid, 'status': 'inProgress', 'items': []}})
        if late:
            self.ok(late[0], {'turn': {'id': late[1], 'status': 'inProgress', 'items': []}})
        for kind, info in (('quota_once', 'usageLimitExceeded'), ('busy_once', 'serverOverloaded')):
            if d.get(kind) and self.native.once(kind, text):
                time.sleep(float(d.get('slow') or 0) / 1000.0)  # a steer meanwhile is not read
                err = {'message': 'refused', 'codexErrorInfo': info}
                self.note('error', {'turnId': tid, 'error': err, 'willRetry': False})
                return self.finish(turn, 'failed', err)
        self.item(turn, {'type': 'userMessage', 'id': str(uuid.uuid4()), 'content': [{'type': 'text', 'text': text}]})
        soak_mark(self.state, d, 'committed')
        if limits := [{'usedPercent': used, 'windowDurationMins': minutes, 'resetsAt': resets}
                      for minutes, used, resets in usage(d)]:
            told = {'limitId': 'codex', 'primary': limits[0], 'secondary': (limits + [None])[1]}
            self.note('account/rateLimits/updated', {'rateLimits': told})
            # Of one model alone: not the account's.
            self.note('account/rateLimits/updated', {'rateLimits': {
                'limitId': 'premium', 'primary': {**limits[0], 'usedPercent': 1}, 'secondary': None}})
        if d.get('compact') == 'sub':
            # A subagent's thread: no hook runs there.
            sub = str(uuid.uuid4())
            self.emit({'method': 'thread/started', 'params': {'thread': {'id': sub}}})
            self.emit({'method': 'item/completed', 'params': {'threadId': sub, 'turnId': 's', 'item': {
                'type': 'contextCompaction', 'id': str(uuid.uuid4())}}})
            self.emit({'method': 'thread/compacted', 'params': {'threadId': sub, 'turnId': 's'}})
        elif d.get('compact'):
            # Codex 0.177 reports a compaction as an item, then the older notice.
            times = 2 if d['compact'] == 'twice' else 1
            for _ in range(times):
                item = {'type': 'contextCompaction', 'id': str(uuid.uuid4())}
                self.note('item/started', {'turnId': tid, 'item': item})
                self.item(turn, item)
                self.note('thread/compacted', {'threadId': self.thread['id'], 'turnId': tid})
            if d['compact'] == 'cut':
                # Nobody reads what the hook prints.
                read, write = os.pipe()
                os.close(read)
                subprocess.run(['/bin/sh', '-c', self.back_hook], stdout=write, stderr=subprocess.DEVNULL, env={}, text=True,
                               input=json.dumps({'hook_event_name': 'SessionStart', 'source': 'compact'}))
                os.close(write)
            elif d['compact'] in ('ask', 'step', 'back', 'twice') and self.back_hook and self.back_trusted:
                for _ in range(times):
                    r = subprocess.run(['/bin/sh', '-c', self.back_hook], capture_output=True, text=True, env={},
                                       input=json.dumps({'hook_event_name': 'SessionStart', 'source': 'compact',
                                                         'session_id': self.thread['id'], 'cwd': self.cwd}))
                    out = json.loads(r.stdout or '{}').get('hookSpecificOutput') or {}
                    self.native.restored([out.get('additionalContext')])
        if d.get('lost_outcome_once') and self.native.once('lost_outcome', text):
            self.note('item/agentMessage/delta', {'turnId': tid, 'itemId': 'x', 'delta': 'Draft of an answer whose outcome will be lost'})
            while True:
                if self.get(0.5) == 'EOF':
                    self.interrupted(turn)
        if d.get('quota_after_work') and self.native.once('quota_after_work', text):
            self.item(turn, {'type': 'commandExecution', 'id': str(uuid.uuid4()), 'command': 'true', 'status': 'completed'})
            err = {'message': 'usage limit', 'codexErrorInfo': 'usageLimitExceeded'}
            self.note('error', {'turnId': tid, 'error': err, 'willRetry': False})
            return self.finish(turn, 'failed', err)
        if d.get('approval'):
            for n, kind in enumerate(('commandExecution', 'fileChange')):
                self.emit({'id': f'approve-{n}', 'method': f'item/{kind}/requestApproval',
                           'params': {'threadId': self.thread['id'], 'turnId': tid, 'itemId': kind}})
            (self.state / 'approval.json').write_text(json.dumps([self.get(5) for _ in range(2)]))
        consulted, hook = controller(self.mcp, d, text, self.refuses)
        hook = signed(self.servers, d, hook, self.unapproved)
        steered, scripted = [], []
        # A held turn ends by itself only where the case restarts the worker.
        hold = bool(d.get('hold'))
        ends = time.monotonic() + 2 if d.get('steer_silent') or d.get('steer_drop') else float('inf')
        # The runner's own turn lasts long enough for a client's interrupt to
        # land on a loaded machine; one never interrupted still completes.
        step = self.thread.get('tool_steps') if text.startswith('Continue working on the goal: ') else 0
        delay = float(d.get('slow') or (2000 if automatic else max(40, float(step or 0)))) / 1000.0
        start = time.monotonic()
        soak_mark(self.state, d, 'first_text')
        if not d.get('reply_empty'):
            self.note('item/agentMessage/delta', {'turnId': tid, 'itemId': 'draft', 'delta': working(d)})
        if d.get('message'):
            self.item(turn, {'type': 'agentMessage', 'id': str(uuid.uuid4()), 'text': working(d), 'phase': 'final_answer'})
        if d.get('aside'):
            self.item(turn, {'type': 'agentMessage', 'id': str(uuid.uuid4()), 'text': aside(d), 'phase': 'commentary'})
        self.first_work(turn, d, text)
        if d.get('background'):
            seconds = float(d['background']) / 1000.0
            if d.get('task_type') == 'local_agent':
                self.agent(d, seconds)
            else:
                self.left.append((time.monotonic() + seconds, None, d))
        if d.get('subagent'):
            self.subagent(turn)
        command = {'type': 'commandExecution', 'id': 'long', 'command': 'sleep', 'status': 'inProgress'}
        if d.get('long_tool'):
            self.note('item/started', {'turnId': tid, 'item': command})
        while (hold and time.monotonic() < ends) or time.monotonic() - start < delay:
            msg = self.get(0.02)
            if msg is None:
                continue
            if msg == 'EOF':
                self.interrupted(turn)
            m = msg.get('method')
            p = msg.get('params') or {}
            if self.goal_control(msg):
                continue
            if m == 'turn/interrupt' and d.get('deaf'):
                continue
            if m == 'turn/interrupt':
                self.ok(msg, {})
                return self.finish(turn, 'interrupted')
            if m == 'turn/steer' and d.get('steer_drop'):
                continue  # lost: no record, no answer
            if m == 'turn/steer' and d.get('steer_order'):
                steps = d['steer_order'].split('+')
                names = sorted({s[1] for s in steps if s not in ('end', 'idle')})
                scripted.append((msg, ''.join(i.get('text', '') for i in p.get('input', []))))
                if len(scripted) == len(names):
                    return self.scripted(turn, steps, dict(zip(names, scripted)), f'Reply: {strip(text)}')
                continue
            if m == 'turn/steer' and d.get('steer_late'):
                self.deferred.append(msg)  # read only after the turn ended: refused then
                break
            if m == 'turn/steer':
                if p.get('expectedTurnId') != tid:
                    self.fail(msg, 'expected turn mismatch')
                    continue
                self.images(p)
                s = ''.join(i.get('text', '') for i in p.get('input', []))
                steered.append(s)
                self.native.received('steer', s)
                # Taken now, read at the model's next step: `said_before_read`
                # completes a message written before that step. `steer_seq`
                # orders the answer (ack), the read, a message (said) and a
                # tool call (tool), e.g. `read+tool+ack` (review r2 of #1795).
                sd = parse(s)
                seq = sd.get('steer_seq') or ('ack+said+read' if sd.get('said_before_read') else 'ack+read')
                for step in seq.split('+'):
                    if step == 'ack' and not d.get('steer_silent'):
                        self.ok(msg, {'turnId': tid})
                    elif step == 'said':
                        self.item(turn, {'type': 'agentMessage', 'id': str(uuid.uuid4()), 'text': 'Still on it', 'phase': 'commentary'})
                    elif step == 'read':
                        self.item(turn, {'type': 'userMessage', 'id': str(uuid.uuid4()), 'content': [{'type': 'text', 'text': s}]})
                    elif step == 'tool':
                        self.early_tool(turn, s)
                self.first_work(turn, sd, s)
                continue
            self.deferred.append(msg)
        if d.get('long_tool'):
            self.item(turn, {**command, 'status': 'completed'})
        soak_mark(self.state, d, 'terminal')
        cont = None
        if d.get('repeat_continuations'):
            self.thread['repeat'] = True
        if d.get('tool_steps'):
            self.thread['tool_steps'] = d['tool_steps']
        if d.get('finish_after'):
            self.thread['finish_after'] = int(d['finish_after'])
        if text.startswith('Continue working on the goal: '):
            self.thread['continuations'] = n = self.thread.get('continuations', 0) + 1
            objective = text[len('Continue working on the goal: '):]
            if self.thread.get('tool_steps'):
                self.item(turn, {'type': 'commandExecution', 'id': str(uuid.uuid4()), 'command': 'true', 'status': 'completed'})
            cont = f'Continuing goal: {objective}' if self.thread.get('repeat') else f'Continuing goal: {objective} (step {n})'
            if self.thread.get('finish_after') and n >= self.thread['finish_after']:
                controller(self.mcp, {'goal_clear': True}, text, self.refuses)
        for part in compose(text, d, consulted, steered, hook, earlier, cont, self.native.record['history']):
            self.note('item/agentMessage/delta', {'turnId': tid, 'itemId': 'm', 'delta': part})
            self.item(turn, {'type': 'agentMessage', 'id': str(uuid.uuid4()), 'text': part, 'phase': 'final_answer'})
        self.finish(turn, 'completed')
        if d.get('native_goal_active') and self.thread.get('goal'):
            # The model resumes its own goal behind the client's back.
            self.thread['goal']['status'] = 'active'
            self.save()
            self.note('thread/goal/updated', {'goal': {'threadId': self.thread['id'], **self.thread['goal']}})
        self.idle(d)

    def idle(self, d):
        """The thread at rest; with an active native goal, Codex's own runner
        would start the next turn now (the adapter keeps it paused)."""
        if d.get('hook_delay'):
            end = time.monotonic() + float(d['hook_delay']) / 1000.0
            while time.monotonic() < end:
                msg = self.get(0.02)
                if msg == 'EOF':
                    sys.exit(0)
                if msg is not None and not self.goal_control(msg):
                    self.deferred.append(msg)
            self.note('thread/status/changed', {'status': {'type': 'idle'}})
        # Requests that arrived with the turn's end (the client pausing the
        # goal) are seen before the runner decides.
        # (With native_goal_active the runner races the client: it starts at once.)
        end = time.monotonic() + (0 if d.get('native_goal_active') else 0.05)
        while time.monotonic() < end:
            msg = self.get(0.01)
            if msg == 'EOF':
                sys.exit(0)
            if msg is not None and not self.goal_control(msg):
                self.deferred.append(msg)
        g = self.thread.get('goal')
        if g and g.get('status') == 'active':
            self.turn(str(uuid.uuid4()), 'Continue working on the goal: ' + g['objective'], automatic=True)
