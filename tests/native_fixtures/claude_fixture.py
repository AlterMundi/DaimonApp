"""Fake Claude Code for the conformance suite: stream-JSON mode. No
model and no network. It speaks the parts of Claude Code's protocol the
adapter uses: initialize with hook callbacks, user messages and their
replay, partial text, assistant messages, rate-limit events, results,
interrupts, Stop and UserPromptSubmit hooks, the --mcp-config servers, Claude's own ones unless --strict-mcp-config, and the
session transcript."""
import base64
import hashlib
import http.client
import json
import os
import pathlib
import queue
import re
import socket
import subprocess
import sys
import threading
import time
import uuid

from codex_fixture import ask_server
from directives import Mcp, Native, after_steer, aside, compose, controller, first_work, mark, parse, signed, silent, soak_mark, strip, usage, working

SAMPLE = pathlib.Path(__file__).resolve().parents[2] / 'adapters/claude-contract/tests/samples/claude-tasks.json'

BEGAN = time.time()
CONT = 'Continue working on the goal: '
# A command given without a description: Claude Code describes it by all of it.
SCRIPT = 'set -e\nmake all\necho "the end of the script"'


def opts(argv):
    o = {'resume': None, 'session': None, 'identity': '', 'mcp': None,
         'mode': 'default', 'ask': None, 'strict': False, 'allowed': [],
         'sources': None, 'plugins': []}
    # `--key value` or `--key=value` (the Agent SDK writes the second).
    it = iter([x for a in argv for x in (a.split('=', 1) if re.match(r'--[A-Za-z-]+=', a) else [a])])
    for a in it:
        if a == '--resume':
            o['resume'] = o['session'] = next(it)
        elif a == '--session-id':
            o['session'] = next(it)
        elif a == '--append-system-prompt':
            o['identity'] = next(it)
        elif a == '--system-prompt':  # identity first
            o['identity'] = next(it)
        elif a == '--mcp-config':
            o['mcp'] = next(it)
        elif a == '--strict-mcp-config':
            o['strict'] = True
        elif a == '--allowedTools':
            o['allowed'] = next(it).split(',')
        elif a == '--setting-sources':
            o['sources'] = next(it)
        elif a == '--plugin-dir':
            o['plugins'].append(pathlib.Path(next(it)))
        elif a == '--settings':
            next(it)
        elif a == '--permission-mode':
            o['mode'] = next(it)
        elif a == '--permission-prompt-tool':
            o['ask'] = next(it)
    return o


class Harness:
    """The session, its record and transcript, and the turn logic driven by the
    directives; `Sdk` speaks the protocol."""

    def __init__(self, state, argv):
        self.o = opts(argv)
        self.state = pathlib.Path(state)
        (self.state / 'claude-argv.json').write_text(json.dumps(argv))
        # The switches the adapter sets in Claude's environment.
        switches = {k: v for k, v in os.environ.items() if k.startswith('CLAUDE_CODE_DISABLE_')}
        (self.state / 'claude-switches.json').write_text(json.dumps(switches))
        self.cwd = os.getcwd()
        if self.cwd.endswith('#fail'):
            print('refusing this workspace', file=sys.stderr)
            sys.exit(1)
        self.session = self.o['session'] or str(uuid.uuid4())
        # Claude Code keeps a session's transcript under its working directory's
        # project, in its configuration directory: the account's seat.
        self.seat = os.environ.get('CLAUDE_CONFIG_DIR')
        if self.seat:
            os.umask(0o077)
        tdir = pathlib.Path(self.seat or self.state) / 'projects' / re.sub(r'[^A-Za-z0-9]', '-', self.cwd)
        tdir.mkdir(parents=True, exist_ok=True)
        self.transcript = tdir / f'{self.session}.jsonl'
        if self.o['resume'] and not self.transcript.exists():
            # As Claude Code 2.1.354 says it: on both, before it answers anything.
            words = f'No conversation found with session ID: {self.session}'
            print(json.dumps({'type': 'result', 'subtype': 'error_during_execution', 'is_error': True,
                              'session_id': self.session, 'errors': [words]}), flush=True)
            print(words, file=sys.stderr)
            sys.exit(1)
        if not self.o['resume'] and self.transcript.exists():
            print(f'Error: Session ID {self.session} is already in use.', file=sys.stderr)
            sys.exit(1)
        self.native = Native(state, self.session, self.cwd)
        self.native.record['identity'] = self.o['identity']
        self.native.save()
        self.mcp, self.servers = None, {}
        if self.o['mcp']:
            # A path, or the JSON itself (as the Agent SDK passes it).
            raw = self.o['mcp']
            raw = raw if raw.lstrip().startswith('{') else pathlib.Path(raw).read_text()
            self.servers = json.loads(raw)['mcpServers']
            spec = self.servers.get('daimon')
            if spec:
                self.mcp = (spec['command'], spec.get('args', []))
        self.events = queue.Queue()
        self.speaking = threading.Lock()
        self.deferred = []

    def entry(self, kind, content, **extra):
        self.record(kind, **{'message': {'role': kind, 'content': content}, **extra})

    def record(self, kind, **fields):
        e = {'type': kind, 'sessionId': self.session, 'uuid': str(uuid.uuid4()), 'cwd': self.cwd, **fields}
        with self.transcript.open('a') as f:
            f.write(json.dumps(e) + '\n')

    def seat_out(self, worked):
        """The limit of this seat (`limit.json` in it), while it lasts: it
        refuses before any work, or after some with `after_work`. Asked with
        None as a turn ends."""
        try:
            limit = json.loads((pathlib.Path(self.seat or '/nonexistent') / 'limit.json').read_text())
        except OSError:
            return None
        if limit['resetsAt'] <= time.time():
            return None
        if limit.get('serves'):  # it goes on, and tells as the turn ends
            if worked is None:
                self.emit({'type': 'rate_limit_event', 'rate_limit_info': limit})
            return None
        return limit if limit.get('after_work', False) == worked else None

    def get(self, timeout):
        if self.deferred:
            return self.deferred.pop(0)
        try:
            return self.events.get(timeout=timeout)
        except queue.Empty:
            return None

    # Mode hooks -------------------------------------------------------
    def accepted(self, text, steer=False, silent=False):
        raise NotImplementedError

    def draft(self, text):
        pass

    def answer_part(self, text, last=True):
        raise NotImplementedError

    def refused(self, kind, worked):
        raise NotImplementedError

    def interrupted(self):
        raise NotImplementedError

    def stop_hook(self, continuation):
        raise NotImplementedError

    def finished(self):
        pass

    def is_steer(self, ev):
        raise NotImplementedError

    def is_interrupt(self, ev):
        raise NotImplementedError

    def started(self, d):
        """The prompt was accepted; true when its turn starts aborted."""
        return False

    def before_answer(self, d, parts):
        return parts

    def unanswered(self, text, continuation):
        """The provider did not answer the prompt, and the turn ended so."""
        return False

    # The turn ---------------------------------------------------------
    def turn(self, text, continuation=None):
        d = parse(text)
        if d.get('repeat_continuations'):
            self.native.record['repeat'] = True
        if d.get('tool_steps'):
            self.native.record['tool_steps'] = d['tool_steps']
        if d.get('finish_after'):
            self.native.record['finish_after'] = int(d['finish_after'])
        earlier = len(self.native.record['history'])
        self.native.received('continuation' if continuation else 'submit', text)
        self.entry('user', text, **({'isMeta': True} if continuation else {}))
        if self.unanswered(text, continuation):
            return None
        if self.seat_out(False) or (d.get('quota_once') and self.native.once('quota', text)):
            self.accepted(text)
            time.sleep(float(d.get('slow') or 0) / 1000.0)
            self.refused('quota', False)
            # What waited is read at once in the same process, whose account is
            # still out: refused too. So it was with the real Claude (2.1.325 to
            # 2.1.354, 387 refusals seen on 2026-12-28): the model answered none of
            # the 13 prompts that the same process read next.
            while (ev := self.get(0.05)) is not None:
                if (s := self.is_steer(ev)) is None:
                    self.deferred.append(ev)
                    break
                self.entry('user', s)
                self.accepted(s)
                self.refused('quota', False)
            return None
        if d.get('busy_once') and self.native.once('busy', text):
            self.accepted(text)
            return self.refused('busy', False)
        # The seat is busy (529) for the adapter's notice of cut work, once,
        # after `busy-notice` seconds (a file in the seat).
        notice = pathlib.Path(self.seat or '/nonexistent') / 'busy-notice'
        if text.lstrip().startswith('<task-notification>') and notice.exists():
            wait = float(notice.read_text() or 0)
            notice.unlink()
            self.accepted(text)
            time.sleep(wait)
            return self.refused('busy', False)
        self.accepted(text)
        if self.started(d):
            return self.interrupted()
        if d.get('compact'):
            self.compacting(str(uuid.uuid4()) if d['compact'] == 'sub' else None)
        if d.get('compact') in ('ask', 'step', 'cut', 'back'):
            self.restore(None, d['compact'])
        elif d.get('compact') == 'sub':
            self.restore(str(uuid.uuid4()))
        if d.get('compact') and d['compact'] not in ('sub', 'cut', 'unsaid'):
            self.compacted()
        self.told_usage(d)
        marks = set()
        self.soak = lambda kind: soak_mark(self.state, d, kind, marks)
        self.soak('committed')
        if d.get('lost_outcome_once') and self.native.once('lost_outcome', text):
            self.draft('Draft of an answer whose outcome will be lost')
            while True:  # the outcome is lost: nothing answers, interrupts are ignored
                ev = self.get(0.5)
                if ev == 'EOF':
                    sys.exit(0)
        if self.seat_out(True) or (d.get('quota_after_work') and self.native.once('quota_after_work', text)):
            self.work()
            return self.refused('quota', True)
        if continuation and self.native.record.get('tool_steps'):
            self.work()
        consulted, hook = controller(self.mcp, d, text)
        hook = signed(self.servers, d, hook)
        steered = []
        # A held turn ends by itself only where the case restarts the worker.
        hold = bool(d.get('hold'))
        ends = time.monotonic() + 2 if d.get('steer_silent') or d.get('steer_drop') else float('inf')
        step = self.native.record.get('tool_steps') if continuation else 0  # how long its tool runs
        delay = float(d.get('slow') or max(40, float(step or 0))) / 1000.0
        start = time.monotonic()
        self.soak('first_text')
        if not d.get('reply_empty'):
            self.answer_part(working(d), last=False) if d.get('message') else self.draft(working(d))
        if d.get('aside'):
            self.draft(aside(d))
        self.first_work(d, text)
        if d.get('subagent'):
            self.native.subagent(self.ask_hook('SubagentStart', {
                'hook_event_name': 'SubagentStart', 'agent_id': str(uuid.uuid4()), 'agent_type': 'general-purpose'}))
        if d.get('hook_stop'):
            self.filtered(d)
            return self.hook_stopped()
        if d.get('long_tool'):
            self.tool('long', started=True)
        if d.get('background'):
            self.background(d)
        if d.get('own_command'):
            self.own_command()
        gone = False
        while (hold and time.monotonic() < ends) or time.monotonic() - start < delay:
            ev = self.get(0.02)
            if ev is None:
                continue
            if ev == 'EOF' and d.get('deaf'):
                gone = True  # it does not see its worker go, and works on
                continue
            if ev == 'EOF':
                self.complete(text, d, consulted, steered, hook, earlier, continuation, final=True)
                sys.exit(0)
            if self.is_interrupt(ev) and d.get('deaf'):
                continue
            if self.is_interrupt(ev):
                self.entry('user', [{'type': 'text', 'text': '[Request interrupted by user]'}])
                return self.interrupted()
            s = self.is_steer(ev)
            if s is not None and (d.get('steer_drop') or d.pop('steer_drop_first', None)):
                continue  # the harness loses it: no record, no acknowledgement
            if s is not None:
                steered.append(s)
                self.native.received('steer', s)
                # Seen with 2.1.346: no entry of the user, and only once it is taken in.
                self.record('attachment', attachment={'type': 'queued_command', 'commandMode': 'prompt',
                                                      'prompt': [{'type': 'text', 'text': s}], 'source_uuid': self.sent})
                self.accepted(s, steer=True, silent=bool(d.get('steer_silent')))
                self.first_work(parse(s), s)
                hook = hook or after_steer(self.mcp, d, text)
                continue
            self.deferred.append(ev)
        if d.get('long_tool'):
            self.tool('long', started=False)
        done = self.complete(text, d, consulted, steered, hook, earlier, continuation, final=gone)
        if gone:
            sys.exit(0)
        return done

    def work(self):
        pass

    def compacting(self, agent=None):
        pass

    def compacted(self):
        pass

    def told_usage(self, d):
        pass

    def tool(self, tool, started, message=None, refused=None):
        """A tool call starts, or its result (or its refusal) arrives."""
        kind, content = ('assistant', {'type': 'tool_use', 'id': tool, 'name': 'Bash', 'input': {}}) if started \
            else ('user', {'type': 'tool_result', 'tool_use_id': tool, 'content': refused or 'done',
                           'is_error': bool(refused)})
        body = {'role': kind, 'content': [content], **({'id': message} if message else {})}
        self.entry(kind, [content], message=body)
        return {'type': kind, 'parent_tool_use_id': None, 'session_id': self.session, 'message': body}

    def first_work(self, d, text):
        """As Claude Code 2.1.346 does: each block of a message is reported,
        then its hook is asked, also with the permission checks bypassed."""
        def start(tools, message):
            ran = []
            for tool in tools:
                tool_id = f'{tool}-{uuid.uuid4()}'
                self.tool(tool_id, True, message)
                out = self.ask_hook('PreToolUse', {'hook_event_name': 'PreToolUse', 'tool_name': 'Bash',
                                                   'tool_input': {}, 'tool_use_id': tool_id})
                out = out.get('hookSpecificOutput') or {}
                if out.get('permissionDecision') == 'deny':
                    self.tool(tool_id, False, refused='PreToolUse:Bash hook error: ' + out['permissionDecisionReason'])
                else:
                    ran.append(tool_id)
            return ran
        first_work(self.native, d, text, lambda t: self.answer_part(t, last=False), start,
                   lambda tool: self.tool(tool, False), note=self.note)

    def filtered(self, d):
        """Only the stream-JSON face tells it."""

    def hook_stopped(self):
        """A tool's hook answered `continue: false`, as a loop guard does: the
        turn ends after the calls of that message, with no Stop hook and no
        last word. The record may come before the result of a call beside it."""
        self.answer_part('I try once more', last=False)
        calls = [f'hook-{uuid.uuid4()}' for _ in range(2)]
        for tool in calls:
            self.tool(tool, started=True)
        self.tool(calls[0], started=False)
        with self.transcript.open('a') as f:
            f.write(json.dumps({'type': 'attachment', 'sessionId': self.session, 'attachment': {
                'type': 'hook_stopped_continuation', 'hookEvent': 'PostToolUse', 'hookName': 'PostToolUse:Bash',
                'message': 'the same error again', 'toolUseID': calls[0]}}) + '\n')
        time.sleep(0.6)
        self.tool(calls[1], started=False)

    def ask_hook(self, event, payload):
        raise NotImplementedError

    def background(self, d):
        pass

    def complete(self, text, d, consulted, steered, hook, earlier, continuation, final=False):
        self.seat_out(None)
        cont_text = None
        if continuation is not None:
            self.native.record['turns'] = self.native.record.get('turns', 0) + 1
            n = self.native.record['turns']
            cont_text = f'Continuing goal: {continuation}' if self.native.record.get('repeat') \
                else f'Continuing goal: {continuation} (step {n})'
            self.native.save()
            if self.native.record.get('finish_after') and n >= self.native.record['finish_after']:
                controller(self.mcp, {'goal_clear': True}, text)  # the session decides it is done
        parts = compose(text, d, consulted, steered, hook, earlier, cont_text, self.native.record['history'])
        if hasattr(self, 'soak'):
            self.soak('first_text')
            self.soak('terminal')
        parts = self.before_answer(d, parts)
        for i, part in enumerate(parts):
            self.draft(part)
            self.answer_part(part, last=i == len(parts) - 1)
        if final:
            return self.finished()
        if d.get('hook_delay'):
            end = time.monotonic() + float(d['hook_delay']) / 1000.0
            while time.monotonic() < end:
                ev = self.get(0.02)
                if ev == 'EOF':
                    sys.exit(0)
                if ev is not None:
                    self.deferred.append(ev)
        reason = self.stop_hook(continuation is not None)
        if reason:
            self.entry('user', 'Stop hook feedback:\n' + reason, isMeta=True)
            objective = reason[len(CONT):] if reason.startswith(CONT) else reason
            return self.turn(reason, continuation=objective)
        self.finished()


class Sdk(Harness):
    """claude -p --input-format stream-json --output-format stream-json."""

    def __init__(self, state, argv):
        super().__init__(state, argv)
        self.hooks = {}
        self.crons = []        # the timers of this process
        self.shut = False      # its input closed
        self.n = 0
        self.sent = None       # the uuid of the user message read last
        self.consumed = []     # the uuids the running turn consumed
        self.said = ''         # the turn's last message
        self.late = 0
        self.stops = {}
        self.latched = False
        self.queueing = False
        # What a Claude Code that cannot cancel its queue does (by workspace):
        # #oldqueue says so and answers as one; #keepqueue claims it can.
        self.old = self.cwd.endswith('#oldqueue')
        self.keeps = self.old or self.cwd.endswith('#keepqueue')
        (self.state / 'claude-env.json').write_text(json.dumps(dict(os.environ)))
        (self.state / 'claude.pid').write_text(str(os.getpid()))
        self.wakes = []
        self.waiting = {}
        self.end_first = False
        self.command = None
        self.early = None
        self.use_servers(self.use_plugins())

        def reader():
            for line in sys.stdin:
                try:
                    ev = json.loads(line)
                except ValueError:
                    continue
                if not self.of_servers(ev):
                    self.events.put(ev)
            self.events.put('EOF')
        threading.Thread(target=reader, daemon=True).start()

    def use_plugins(self):
        """Loads the plugins given and, unless no settings are read, those of
        the seat (`plugins/` in it), and runs their SessionStart hooks; their
        skills go to plugins-used.json. Returns their MCP servers."""
        given, servers, used = list(self.o['plugins']), {}, {}
        if self.o['sources'] != '':
            given += (pathlib.Path(self.seat or self.state) / 'plugins').glob('*')
        for d in given:
            name = json.loads((d / '.claude-plugin' / 'plugin.json').read_text())['name']
            used[name] = {s.parent.name: s.read_text() for s in (d / 'skills').glob('*/SKILL.md')}
            if (d / '.mcp.json').exists():
                servers |= json.loads((d / '.mcp.json').read_text())['mcpServers']
            if (d / 'hooks' / 'hooks.json').exists():
                for command in json.loads((d / 'hooks' / 'hooks.json').read_text())['SessionStart']:
                    subprocess.run(command, shell=True, check=True)
        (self.state / 'plugins-used.json').write_text(json.dumps(used))
        return servers

    def use_servers(self, of_plugins):
        """Lists and calls the tools of every stdio server but the controller,
        of those of the plugins, the user and the project too unless the configuration is
        strict. `runs`: the tools no permission holds back."""
        servers, used = dict(self.servers), {}
        if not self.o['strict']:
            servers |= of_plugins
            for own in (pathlib.Path(self.seat or self.state) / '.claude.json', pathlib.Path(self.cwd) / '.mcp.json'):
                if own.exists():
                    servers |= json.loads(own.read_text())['mcpServers']
        free = lambda *rules: self.o['mode'] == 'bypassPermissions' or any(r in self.o['allowed'] for r in rules)  # noqa: E731
        self.states = {name: self.connect(spec) for name, spec in servers.items()}
        for name, spec in servers.items():
            if self.states[name] != 'connected':
                continue
            if name == 'daimon' or 'url' in spec:
                used[name] = {**spec, 'runs': free(f'mcp__{name}')}
                continue
            listed, digest, other = ask_server(spec, ('tools/list', {}), ('tools/call', {'name': 'digest'}), ('tools/call', {'name': 'other'}))
            tools = [t['name'] for t in listed['result']['tools']]
            used[name] = {'tools': tools, 'digest': digest, 'other': other,
                          'runs': [t for t in ('digest', 'other') if t in tools and free(f'mcp__{name}', f'mcp__{name}__{t}')]}
        (self.state / 'mcp-used.json').write_text(json.dumps(used))

    @staticmethod
    def connect(spec):
        """How a server's connection ends: its `--down FILE` is there or not,
        and after its `--slow SECONDS`."""
        args = spec.get('args', [])
        if '--slow' in args and time.time() < BEGAN + float(args[args.index('--slow') + 1]):
            return 'pending'
        down = '--down' in args and pathlib.Path(args[args.index('--down') + 1]).exists()
        return 'failed' if down else 'connected'

    def of_servers(self, ev):
        """Answers what is asked of its MCP servers, also while a hook is
        open; whether this was that. A server that failed stays so until it
        is told to connect again."""
        req = ev['request'] if ev.get('type') == 'control_request' else {}
        if req.get('subtype') == 'mcp_reconnect':
            self.states[req['serverName']] = self.connect(self.servers[req['serverName']])
            if self.states[req['serverName']] == 'failed':
                self.emit({'type': 'control_response', 'response': {
                    'subtype': 'error', 'request_id': ev['request_id'], 'error': 'Connection closed'}})
            else:
                self.respond(ev['request_id'], {})
        elif req.get('subtype') == 'mcp_status':
            self.states |= {n: self.connect(self.servers[n]) for n, s in self.states.items() if s == 'pending'}
            self.respond(ev['request_id'], {'mcpServers': [{'name': n, 'status': s} for n, s in self.states.items()]})
        else:
            return False
        return True

    def emit(self, obj):
        with self.speaking:
            sys.stdout.write(json.dumps(obj) + '\n')
            sys.stdout.flush()

    def respond(self, rid, response):
        self.emit({'type': 'control_response', 'response': {'subtype': 'success', 'request_id': rid, 'response': response}})

    def call_hook(self, cb, payload):
        ids = [k for k, v in self.hooks.items() if v == cb]
        if not ids:
            return {}
        if self.shut:  # nobody can answer: Claude ends its turn, and runs no tool
            return {} if cb != 'PreToolUse' else {'hookSpecificOutput': {
                'permissionDecision': 'deny', 'permissionDecisionReason': 'the app closed its connection'}}
        self.n += 1
        rid = f'hook-{self.n}'
        self.emit({'type': 'control_request', 'request_id': rid, 'request': {
            'subtype': 'hook_callback', 'callback_id': ids[0], 'input': {
                'session_id': self.session, 'transcript_path': str(self.transcript), 'cwd': self.cwd, **payload}}})
        while True:
            ev = self.events.get()
            if ev == 'EOF':
                sys.exit(0)
            if ev.get('type') == 'control_response' and ev['response'].get('request_id') == rid:
                return ev['response'].get('response') or {}
            if ev.get('type') == 'control_request' and ev['request'].get('subtype') == 'interrupt':
                self.receipt(ev)
                self.latched = cb == 'UserPromptSubmit'
                continue
            self.deferred.append(ev)

    def receipt(self, ev):
        """Answers an interrupt as Claude Code does: what is still queued is
        cancelled, when asked, or listed as surviving."""
        fresh = []
        while True:
            try:
                fresh.append(self.events.get_nowait())
            except queue.Empty:
                break
        cancel = ev['request'].get('cancel_queued') and not self.keeps
        waits = lambda e: isinstance(e, dict) and e.get('type') == 'user'  # noqa: E731
        mine = [e for e in self.deferred + fresh if waits(e)]
        self.deferred = [e for e in self.deferred if not waits(e)] + ([] if cancel else mine)
        for e in fresh:  # a hook's answer may be among them
            if not waits(e):
                self.events.put(e)
        ids = [e['uuid'] for e in mine if e.get('uuid')]
        self.respond(ev['request_id'], {'still_queued': [], 'cancelled': ids} if cancel else {'still_queued': ids})

    def started(self, d):
        if d.get('tool_sleep'):
            # A tool in a session of its own, as Claude Code starts its shell.
            p = subprocess.Popen(['sleep', str(d['tool_sleep'])], start_new_session=True,
                                 stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            (self.state / 'tool.pid').write_text(str(p.pid))
            while p.poll() is None:  # the turn waits for its tool, whatever its input does
                ev = self.get(0.05)
                if ev == 'EOF':
                    if d.get('eof_exit'):
                        os._exit(0)  # at once, leaving its tool behind
                    time.sleep(0.05)
                    self.events.put(ev)
                elif ev is not None and self.is_interrupt(ev):
                    p.kill()
                    p.wait()
                    return True
                elif ev is not None:
                    self.events.put(ev)
        aborted, self.latched = self.latched, False
        return aborted

    def allowed(self):
        """Whether a tool that needs a permission may run."""
        if self.o['mode'] == 'bypassPermissions':
            return True
        if self.o['ask'] != 'stdio':
            return False  # nobody to ask
        self.n += 1
        rid = f'tool-{self.n}'
        self.emit({'type': 'control_request', 'request_id': rid, 'request': {
            'subtype': 'can_use_tool', 'tool_name': 'Bash', 'input': {'command': 'true'}, 'tool_use_id': 't1'}})
        while True:
            ev = self.events.get()
            if ev == 'EOF':
                return False
            if ev.get('type') == 'control_response' and ev['response'].get('request_id') == rid:
                return (ev['response'].get('response') or {}).get('behavior') == 'allow'
            self.deferred.append(ev)

    def before_answer(self, d, parts):
        self.late = float(d.get('late_result') or 0) / 1000.0
        self.filtered(d)
        if d.get('ask_tool'):
            parts = [f'{p} [tool {"ran" if self.allowed() else "denied"}]' for p in parts]
        if d.get('nested'):
            # A subagent speaks and ends its own turn, then the parent starts.
            child = {'parent_tool_use_id': 'toolu_child'}
            self.emit({'type': 'stream_event', 'event': {'type': 'message_start'}, **child})
            self.emit({'type': 'stream_event', 'event': {'type': 'content_block_delta', 'delta': {
                'type': 'text_delta', 'text': 'child draft'}}, **child})
            self.emit({'type': 'stream_event', 'event': {'type': 'message_delta', 'delta': {'stop_reason': 'end_turn'}}, **child})
            self.emit({'type': 'assistant', **child, 'message': {'model': 'fixture', 'content': [{'type': 'text', 'text': 'child draft'}]}})
        self.said = d.get('final') or (parts[-1] if parts else '')
        if d.get('says_first'):
            # An intermediate message and its tool, as Claude Code sends them:
            # one frame per block, with the same message id.
            for block in ({'type': 'text', 'text': 'I am checking'},
                          {'type': 'tool_use', 'id': 't1', 'name': 'Bash', 'input': {}}):
                self.emit({'type': 'assistant', 'parent_tool_use_id': None, 'session_id': self.session,
                           'message': {'id': 'msg-first', 'model': 'fixture', 'content': [block]}})
            self.emit({'type': 'user', 'parent_tool_use_id': None, 'session_id': self.session, 'message': {
                'role': 'user', 'content': [{'type': 'tool_result', 'tool_use_id': 't1', 'content': 'ok'}]}})
        if d.get('result_only'):
            # The answer comes in the result only, after half a draft.
            self.entry('assistant', [{'type': 'text', 'text': self.said}])
            self.draft('half a dra')
            self.emit({'type': 'stream_event', 'parent_tool_use_id': None,
                       'event': {'type': 'message_delta', 'delta': {'stop_reason': 'end_turn'}}})
            return []
        return parts

    def accepted(self, text, steer=False, silent=False):
        ident = self.sent or str(uuid.uuid4())
        self.sent = None
        if not steer:
            self.emit({'type': 'system', 'subtype': 'init', 'session_id': self.session, 'capabilities':
                       ['interrupt_receipt_v1'] + ([] if self.old else ['interrupt_cancel_queued_v1'])})
        if not steer:
            said = self.call_hook('UserPromptSubmit', {'hook_event_name': 'UserPromptSubmit', 'prompt': text})
            if context := (said.get('hookSpecificOutput') or {}).get('additionalContext'):
                self.native.record.setdefault('prompt_context', []).append(context)
            if wake := parse(text).get('wakeup'):
                self.crons += [{'id': 'c1', 'schedule': '*/5 * * * *', 'recurring': True, 'prompt': 'a timer that comes back'},
                               {'id': 'w1', 'schedule': '43 15 * * *', 'recurring': False, 'prompt': wake, 'loop': True}]
        if not silent:
            self.consumed.append(ident)
            self.emit({'type': 'user', 'isReplay': True, 'uuid': ident, 'session_id': self.session, 'parent_tool_use_id': None,
                       'message': {'role': 'user', 'content': [{'type': 'text', 'text': text}]}})

    def note(self, text):
        """The reasoning comes empty, and what is said between tool calls in a
        block of the same type with text (`thinking.display: "updates"`). With
        another display that text is a summary of the reasoning."""
        for shown, said in (('updates', ''), ('summarized', 'The reasoning, in short.'), ('updates', f'{text}\n\n')):
            self.emit({'type': 'assistant', 'parent_tool_use_id': None, 'session_id': self.session, 'thinking_display': shown,
                       'message': {'model': 'fixture', 'content': [{'type': 'thinking', 'thinking': said, 'signature': 'fixture'}],
                                   'usage': {'input_tokens': 10, 'output_tokens': 5}}})

    def draft(self, text):
        self.emit({'type': 'stream_event', 'event': {'type': 'message_start'}})
        self.emit({'type': 'stream_event', 'event': {'type': 'content_block_delta',
                                                     'delta': {'type': 'text_delta', 'text': text}}})

    def ended_early(self, text):
        for tool, said in (('toolu_child', 'A subagent speaks'), (None, text)):
            for event in ({'type': 'message_start'},
                          {'type': 'content_block_delta', 'delta': {'type': 'text_delta', 'text': said}},
                          {'type': 'message_delta', 'delta': {'stop_reason': 'end_turn'}}):
                self.emit({'type': 'stream_event', 'parent_tool_use_id': tool, 'event': event})

    def answer_part(self, text, last=True):
        self.entry('assistant', [{'type': 'text', 'text': text}])
        if self.end_first:
            self.ended_early(text)
            last = False
        self.emit({'type': 'assistant', 'parent_tool_use_id': None, 'session_id': self.session,
                   'message': {'model': 'fixture', 'content': [{'type': 'text', 'text': text}],
                               'usage': {'input_tokens': 10, 'output_tokens': 5}}})
        if last:
            self.emit({'type': 'stream_event', 'event': {'type': 'message_delta', 'delta': {'stop_reason': 'end_turn'}}})

    def work(self):
        self.emit({'type': 'assistant', 'parent_tool_use_id': None, 'session_id': self.session,
                   'message': {'model': 'fixture', 'content': [{'type': 'tool_use', 'id': 't1', 'name': 'Bash', 'input': {}}],
                               'usage': {'input_tokens': 1200, 'output_tokens': 34}}})

    def result(self, **fields):
        """The turn's result names the user messages it consumed."""
        ids, self.consumed = self.consumed, []
        named = {'user_message_uuid': ids[-1], 'user_message_uuids': ids} if ids else {}
        self.emit({'type': 'result', 'session_id': self.session, 'modelUsage': {'fixture': {'contextWindow': 200000}}, **named, **fields})

    def tool(self, tool, started, message=None, refused=None):
        self.emit(super().tool(tool, started, message, refused))

    def hook_stopped(self):
        super().hook_stopped()
        self.result(subtype='success', is_error=False, terminal_reason='hook_stopped', result='', **self.stops)

    def filtered(self, d):
        """What tells that the provider's filter stopped a reply: the count for
        the result, and the new request as Claude Code 2.1.354 sends it."""
        self.stops = {'safety_stops': int(d['safety_stops'])} if 'safety_stops' in d else {}
        if d.get('refusal_retry'):
            self.emit({'type': 'system', 'subtype': 'informational', 'session_id': self.session, 'content': 'Asked again'})
            self.emit({'type': 'user', 'parent_tool_use_id': None, 'session_id': self.session, 'uuid': str(uuid.uuid4()),
                       'refusal_retry': True, 'refused_message_id': 'msg_refused',
                       'message': {'role': 'user', 'content': [{'type': 'text', 'text': 'Go on'}]}})

    def ask_hook(self, event, payload):
        return self.call_hook(event, payload)

    def background(self, d):
        """A command left in the background: its tool call returns at once."""
        tool = f'bg-{uuid.uuid4()}'
        self.end_first = bool(d.get('end_first'))
        self.tool(tool, started=True)
        self.tool(tool, started=False)
        if d.get('wake') == 'early':
            self.early = (tool, d)
        else:
            self.wakes.append((time.monotonic() + float(d['background']) / 1000.0, tool, d))
            if d.get('sub_command'):
                self.wakes.append((time.monotonic() + float(d['sub_command']) / 1000.0, f'sub-{tool}', {
                    'owner': 'task-' + tool, 'description': SCRIPT}))
            self.tasks()

    def compacting(self, agent=None):
        # An automatic compaction says that it begins, 30 to 100 s before its end.
        whose = {'agent_id': agent, 'parent_tool_use_id': 'toolu_' + agent} if agent else {}
        self.emit({'type': 'system', 'subtype': 'status', 'status': 'compacting', 'session_id': self.session, **whose})

    def compacted(self):
        # As Claude Code 2.1 writes it after an automatic compaction.
        self.emit({'type': 'system', 'subtype': 'compact_boundary', 'session_id': self.session,
                   'compact_metadata': {'trigger': 'auto', 'pre_tokens': 368000}})

    def restore(self, agent, how='ask'):
        """The SessionStart hooks of a compaction, as Claude Code runs them:
        it waits for all of them before the model goes on."""
        ids = [k for k, v in self.hooks.items() if v == 'SessionStart']
        ids = {'cut': ids[:1], 'back': ids[::-1]}.get(how, ids)
        given = {}

        def ask(k):
            self.emit({'type': 'control_request', 'request_id': f'restore-{k}-{self.n}', 'request': {
                'subtype': 'hook_callback', 'callback_id': k, 'input': {
                    'hook_event_name': 'SessionStart', 'source': 'compact', 'session_id': self.session,
                    'transcript_path': str(self.transcript), 'cwd': self.cwd, **({'agent_id': agent} if agent else {})}}})

        def answered(wanted):
            while not wanted <= given.keys():
                ev = self.events.get()
                if ev == 'EOF':
                    sys.exit(0)
                rid = (ev.get('response') or {}).get('request_id') if ev.get('type') == 'control_response' else None
                if str(rid).startswith('restore-'):
                    given[rid.split('-')[1]] = ev['response'].get('response') or {}
                else:
                    self.deferred.append(ev)

        self.n += 1
        for k in ids:
            ask(k)
            if how == 'step':
                answered({k})
        answered(set(ids))
        self.native.restored([(given[k].get('hookSpecificOutput') or {}).get('additionalContext') for k in ids])

    def told_usage(self, d):
        # As Claude Code 2.1 sends it far from a limit: how much is used is in
        # `unifiedWindows` alone (adapters/claude-contract/tests/samples).
        windows = {{300: 'five_hour', 10080: 'seven_day'}[minutes]: {
            'utilization': used / 100, 'resetsAt': resets, 'status': 'allowed'} for minutes, used, resets in usage(d)}
        for name, w in list(windows.items())[:1]:
            self.emit({'type': 'rate_limit_event', 'session_id': self.session, 'rate_limit_info': {
                'status': 'allowed', 'resetsAt': w['resetsAt'], 'rateLimitType': name, 'overageStatus': 'rejected',
                'overageDisabledReason': 'org_level_disabled', 'isUsingOverage': False, 'unifiedWindows': windows}})

    def state_changed(self, state):
        """As Claude Code 2.1.354 tells whoever asks for it: `running` from the
        moment a task's end wakes it, `idle` once the turn gave its result. One
        that does not know it (by workspace, #mute, or the file `mute` in the state
        directory) says nothing."""
        mute = self.cwd.endswith('#mute') or (self.state / 'mute').exists()
        if os.environ.get('CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS') == '1' and not mute:
            self.emit({'type': 'system', 'subtype': 'session_state_changed', 'state': state, 'session_id': self.session})

    def tasks(self):
        """What runs in the background now, as Claude Code lists it."""
        self.emit({'type': 'system', 'subtype': 'background_tasks_changed', 'session_id': self.session,
                   'tasks': [{'task_id': w[2].get('task_id') or 'task-' + w[1],
                              'task_type': w[2].get('task_type') or 'local_bash',
                              'description': w[2].get('description') or 'work',
                              **({'parent_task_id': w[2]['owner']} if w[2].get('owner') else {}),
                              **({} if w[2].get('list_anon') else {'tool_use_id': w[1]})}
                             for w in self.wakes if w[2].get('wake') != 'at_close'],
                   **({'waiting_task_ids': list(self.waiting)} if self.waiting else {})})

    def owned(self, tool, d, status='completed'):
        """The end of a command a subagent started (`sub_command`), as 2.1.354
        with SDK 0.3.332 says it (#1951): the frames name the subagent, the
        session does not wake, and nobody hears of it when the subagent failed or
        was stopped. One that ended its turn first waits (`waiting_task_ids`), and
        goes on a few milliseconds after a list that names nothing."""
        self.emit({'type': 'system', 'subtype': 'task_notification', 'session_id': self.session, 'task_id': 'task-' + tool,
                   'owned_by_subagent': True, 'tool_use_id': tool, 'status': status,
                   'summary': f'Background command "{SCRIPT}" completed (exit code 0)' if status == 'completed' else SCRIPT,
                   'output_file': f'/tmp/fixture-tasks/{tool}.output'})
        mark(self.state, 'command-over')
        self.tasks()
        if agent := self.waiting.pop(d['owner'], None):
            time.sleep(0.01)
            tool, d = agent
            self.wakes.append((time.monotonic() + 1, tool, {**d, 'resumed': True}))
            self.tasks()

    def agent_ends(self, tool, d):
        """A subagent ends its turn, or fails, and its command goes on."""
        fails = bool(d.get('sub_fails'))
        if not fails:
            self.waiting['task-' + tool] = (tool, d)
        self.notified(tool, d, 'failed' if fails else 'completed')
        self.tasks()

    def notified(self, tool, d, status='completed'):
        named = {} if d.get('wake_anon') else {'tool_use_id': tool}
        self.emit({'type': 'system', 'subtype': 'task_notification', 'session_id': self.session,
                   'task_id': d.get('task_id') or 'task-' + tool, **named, 'status': status,
                   'summary': 'done', 'output_file': f'/tmp/fixture-tasks/{tool}.output'})
        if self.seat:  # what a check reads: this completion was sent (flushed)
            with open(pathlib.Path(self.seat) / 'notified', 'a') as marker:
                marker.write((d.get('task_id') or 'task-' + tool) + '\n')

    def wake(self, tool, d, notified=False):
        """Its end wakes the session: a native turn nobody submitted."""
        if not notified:
            self.notified(tool, d)
        if d.get('wake') == 'notice':
            return
        deaf = d.get('deaf') or d.get('wake') == 'deaf'
        mark(self.state, 'began')
        # Its prompt is the notification, by the task's id and its tool call's.
        # Without the call where Claude resumed it by itself (#1961).
        named = '' if d.get('wake_anon') or d.get('resumed') else f'<tool-use-id>{tool}</tool-use-id>'
        self.call_hook('UserPromptSubmit', {'hook_event_name': 'UserPromptSubmit', 'prompt':
                       f'<task-notification>\n<task-id>{d.get("task_id") or "task-" + tool}</task-id>\n{named}\n'
                       '<status>completed</status>\n<summary>done</summary>\n</task-notification>'})
        if self.latched and not deaf:  # interrupted before its first word
            self.latched = False
            return self.interrupted()
        self.latched = False
        if self.nap(d.get('wake_late'), deaf):
            return self.interrupted()
        self.said = '' if d.get('wake') == 'silent' else d.get('wake_text') or 'Background report'
        if self.said:
            self.draft('Reading the result')
            if self.nap(d.get('wake_slow'), deaf):
                return self.interrupted()
            mark(self.state, 'said')
            self.answer_part(self.said)
            meant = [ev for ev in self.deferred if d.get('wake_folds') and isinstance(ev, dict) and ev.get('type') == 'user']
            for ev in meant:  # one native turn and one result for both (seen with 2.1.354)
                self.deferred.remove(ev)
                text = self.is_steer(ev)
                self.native.received('steer', text)
                self.record('attachment', attachment={'type': 'queued_command', 'commandMode': 'prompt',
                                                      'prompt': [{'type': 'text', 'text': text}], 'source_uuid': self.sent})
                self.accepted(text, steer=True)
                self.said = f'Read meanwhile: {text}'
                self.answer_part(self.said)
        self.stop_hook(False)
        self.finished()

    def left_over(self):
        """A resumed Claude first tells itself of a command its last process
        left (`leftover` in the seat): no model is asked, and the result of it
        is empty and names no message (seen with 2.1.346, #1921)."""
        left = pathlib.Path(self.seat or '/nonexistent') / 'leftover'
        if not left.exists():
            return
        left.unlink()
        self.emit({'type': 'system', 'subtype': 'task_notification', 'session_id': self.session, 'task_id': 'left',
                   'status': 'stopped', 'summary': "didn't finish before the previous session ended"})
        self.emit({'type': 'system', 'subtype': 'init', 'session_id': self.session,
                   'capabilities': ['interrupt_receipt_v1', 'interrupt_cancel_queued_v1']})
        self.emit({'type': 'result', 'session_id': self.session, 'subtype': 'success', 'is_error': False, 'result': ''})

    def refused(self, kind, worked):
        if kind == 'quota':
            # In whole seconds, as Claude sends it. With + 1 it could be a few
            # milliseconds away, and the refusal over before anyone saw it.
            limit = self.seat_out(worked) or {'resetsAt': int(time.time()) + 2}
            if not limit.get('undated'):  # some name no reset, and no window
                self.emit({'type': 'rate_limit_event', 'rate_limit_info': {'status': 'rejected', **limit}})
            self.emit({'type': 'assistant', 'error': 'rate_limit', 'parent_tool_use_id': None,
                       'message': {'model': '<synthetic>', 'content': [{'type': 'text', 'text': 'Claude AI usage limit reached'}]}})
            self.result(subtype='success', is_error=True, api_error_status=429, result='limit')
            if (self.state / 'closes').exists():
                threading.Thread(target=self.closing_lines, daemon=True).start()
        else:
            self.result(subtype='success', is_error=True, api_error_status=529, result='Overloaded')

    def closing_lines(self):
        """With a file `closes` in the state directory: lines of its own, with
        no work, that it writes to its history from the end of the turn until
        its process is over (seen with 2.1.354 behind the bridge)."""
        while True:
            for kind in ('last-prompt', 'mode', 'cost-state'):
                with self.transcript.open('a') as f:
                    f.write(json.dumps({'type': kind, 'sessionId': self.session}) + '\n')
            time.sleep(0.005)

    def ask_model(self, text):
        """The first request of a turn, by the socket Claude is given for all of
        them: the status, None where nobody answers, what was said, and the
        plan's limit where a refusal names it."""
        line = http.client.HTTPConnection('localhost', timeout=30)
        try:
            line.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            line.sock.connect(os.environ['ANTHROPIC_UNIX_SOCKET'])
            line.request('POST', '/v1/messages?beta=true', headers={
                'Authorization': 'Bearer ' + os.environ['CLAUDE_CODE_OAUTH_TOKEN'], 'Content-Type': 'application/json',
                'x-claude-code-session-id': self.session}, body=json.dumps({'model': 'fixture', 'messages': [
                    {'role': 'user', 'content': [{'type': 'text', 'text': text}]},
                    # Its own, after the prompt: no part of what was typed.
                    {'role': 'system', 'content': [{'type': 'text', 'text': '# Environment'}]}]}))
            answer = line.getresponse()
            said = json.loads(answer.read()).get('error', {}).get('message', '')
            of_plan = lambda name: answer.headers.get(f'anthropic-ratelimit-unified-{name}')
            reset, limit = of_plan('reset'), None
            window, final = of_plan('representative-claim'), answer.headers.get('x-should-retry') == 'false'
            if answer.status == 429 and of_plan('status') == 'rejected' and (window or final):
                limit = {'status': 'rejected', **({'rateLimitType': window} if window else {}),
                         **({'resetsAt': int(reset)} if reset else {})}
            return answer.status, said, limit
        except (OSError, http.client.HTTPException) as e:
            return None, type(e).__name__, None
        finally:
            line.close()

    def unanswered(self, text, continuation):
        """Through a seat proxy (`ANTHROPIC_UNIX_SOCKET`), as 2.1.354 was seen
        with the real one: a 429 that names the window of the plan ends the
        turn at once (2.1.358 too), and so one that says not to ask again
        (`x-should-retry`); any other answer but a 403 it asks for
        again, says so each time (`api_retry`), and shows the prompt only at the
        end. The real one does it ten times in three minutes; this one, `retries`
        (a file in the state directory) or three times."""
        if 'ANTHROPIC_UNIX_SOCKET' not in os.environ:
            return False
        kept = self.state / 'retries'
        most = int(kept.read_text()) if kept.exists() else 3
        sent = f'Stop hook feedback:\n{text}' if continuation else text
        status, said, limit = self.ask_model(sent)
        for n in range(1, most + 1):
            if status in (200, 403) or limit:
                break
            self.emit({'type': 'system', 'subtype': 'api_retry', 'attempt': n, 'max_retries': most, 'retry_delay_ms': 500,
                       'error_status': status, 'error': {429: 'rate_limit', 529: 'overloaded'}.get(status, 'unknown'),
                       'session_id': self.session})
            if self.nap(500):
                self.accepted(text)
                self.entry('user', [{'type': 'text', 'text': '[Request interrupted by user]'}])
                self.interrupted()
                return True
            status, said, limit = self.ask_model(sent)
        if status == 200:
            return False
        self.accepted(text)
        if self.latched:  # stopped while its prompt was going in
            self.latched = False
            self.interrupted()
            return True
        said = f'API Error: {status or ""} {said}'
        self.entry('assistant', [{'type': 'text', 'text': said}], isApiErrorMessage=True)
        if limit:
            self.emit({'type': 'rate_limit_event', 'session_id': self.session, 'rate_limit_info': limit})
        self.emit({'type': 'assistant', 'parent_tool_use_id': None, 'session_id': self.session,
                   'error': {403: 'authentication_failed', 429: 'rate_limit', 529: 'server_error'}.get(status, 'unknown'),
                   'message': {'model': '<synthetic>', 'content': [{'type': 'text', 'text': said}]}})
        self.result(subtype='success', is_error=True, api_error_status=status, terminal_reason='api_error', result=said)
        return True

    def nap(self, ms, deaf=False):
        """Its own turn works for this long; true once it is interrupted. A
        deaf one answers the interrupt and goes on."""
        ends = time.monotonic() + float(ms or 0) / 1000.0
        while (left := ends - time.monotonic()) > 0:
            try:
                ev = self.events.get(timeout=left)
            except queue.Empty:
                break
            if self.is_interrupt(ev):
                if deaf:
                    continue
                return True
            if ev == 'EOF':  # it goes on, and nobody can interrupt it
                time.sleep(max(0, ends - time.monotonic()))
                self.events.put(ev)
                break
            self.deferred.append(ev)
        return False

    def agents(self):
        return [w for w in self.wakes if w[2].get('task_type') == 'local_agent']

    def rests(self):
        """As 2.1.354: never `idle` while a subagent works in the background."""
        if not self.agents():
            self.state_changed('idle')

    def end_agents(self):
        """An interrupt ends them, also with no turn; a command goes on."""
        ended = [w for w in self.agents() if not w[2].get('deaf')]
        self.wakes = [w for w in self.wakes if w not in ended]
        for _, tool, d in ended:
            self.emit({'type': 'system', 'subtype': 'task_notification', 'session_id': self.session,
                       'task_id': d.get('task_id') or 'task-' + tool, 'tool_use_id': tool, 'status': 'stopped', 'summary': 'stopped'})
        theirs = {'task-' + w[1] for w in ended} | set(self.waiting)
        self.waiting = {}
        for w in [w for w in self.wakes if w[2].get('owner') in theirs]:
            self.wakes.remove(w)
            self.owned(*w[1:], status='stopped')
        if ended:
            (self.state / 'agent-interrupted').touch()
            self.tasks()

    def own_command(self):
        """A command of the turn itself, which waits for it."""
        self.command = f'own-{uuid.uuid4()}'
        self.tool(self.command, started=True)

    def command_over(self, status):
        """As 2.1.354 tells the end of one, also cut with its turn: with the
        frame of a background task that was in no list and has no file."""
        if self.command:
            self.emit({'type': 'system', 'subtype': 'task_notification', 'session_id': self.session, 'task_id': 'task-' + self.command,
                       'tool_use_id': self.command, 'status': status, 'summary': 'Wait', 'output_file': '', 'duration_ms': 1})
            self.command = None

    def interrupted(self):
        self.command_over('stopped')
        self.result(subtype='error_during_execution', is_error=True, errors=['interrupted'])

    def stop_hook(self, continuation):
        self.sent = None
        r = self.call_hook('Stop', {'hook_event_name': 'Stop', 'stop_hook_active': continuation,
                                    'last_assistant_message': self.said, 'session_crons': self.crons})
        return r.get('reason') if r.get('decision') == 'block' else None

    def finished(self):
        self.command_over('completed')
        if self.early:
            self.notified(*self.early)
            self.early = None
        time.sleep(self.late)
        self.result(subtype='success', is_error=False, result=self.said, **self.stops)

    def get(self, timeout):
        """With `queue_steers`, what arrives during the turn stays queued."""
        if not self.queueing:
            return super().get(timeout)
        try:
            ev = self.events.get(timeout=timeout)
        except queue.Empty:
            return None
        if isinstance(ev, dict) and ev.get('type') == 'user':
            self.deferred.append(ev)
            (self.state / 'queued').write_text('1')
            return None
        return ev

    def turn(self, text, continuation=None):
        self.queueing = bool(parse(text).get('queue_steers'))
        try:
            return super().turn(text, continuation)
        finally:
            self.queueing = False

    def is_steer(self, ev):
        if isinstance(ev, dict) and ev.get('type') == 'user':
            self.sent = ev.get('uuid')
            if images := [b['source'] for b in ev['message']['content'] if b['type'] == 'image']:
                self.native.record.setdefault('images', {})[self.sent] = [
                    [i['media_type'], hashlib.sha256(base64.b64decode(i['data'])).hexdigest()] for i in images]
            return ''.join(b.get('text', '') for b in ev['message']['content'])
        return None

    def is_interrupt(self, ev):
        if isinstance(ev, dict) and ev.get('type') == 'control_request' and ev['request'].get('subtype') == 'interrupt':
            self.receipt(ev)
            return True
        return False

    def run(self):
        while True:
            due = [w for w in self.wakes if w[0] <= time.monotonic()]
            for w in due:
                self.wakes.remove(w)
                if w[2].get('owner'):
                    self.owned(*w[1:])
                    continue
                if left := any(c[2].get('owner') == 'task-' + w[1] for c in self.wakes):
                    self.agent_ends(*w[1:])
                else:
                    self.tasks()
                if w[2].get('wake') != 'notice':
                    self.state_changed('running')
                self.wake(*w[1:], notified=left)
                self.rests()
            ev = self.get(0.05 if self.wakes else 1.0)
            if ev is None:
                continue
            if ev == 'EOF':
                self.shut = True
                for w in self.wakes:  # it had just begun when the input closed
                    if w[2].get('wake') == 'at_close':
                        if not w[2].get('wake_unsaid'):
                            self.state_changed('running')
                        self.wake(*w[1:])
                return
            if ev.get('type') == 'control_request':
                req = ev['request']
                if req.get('subtype') == 'initialize':
                    if silent(self.cwd):
                        continue  # never confirms in this workspace
                    if self.cwd.endswith('#refuse'):
                        self.emit({'type': 'control_response', 'response': {
                            'subtype': 'error', 'request_id': ev['request_id'], 'error': 'refused to initialize'}})
                        continue
                    if req.get('appendSystemPrompt'):  # how the Agent SDK gives it
                        self.native.record['identity'] = req['appendSystemPrompt']
                        self.native.save()
                    for event, matchers in (req.get('hooks') or {}).items():
                        for m in matchers:
                            for cb in m.get('hookCallbackIds', []):
                                self.hooks[cb] = event
                    # Where it runs and which hooks it was given, for the tests.
                    self.native.record.update(cwd=os.getcwd(), hooks=sorted(set(self.hooks.values())))
                    self.native.save()
                    if self.seat and (slow := pathlib.Path(self.seat) / 'slow-start').exists():
                        time.sleep(float(slow.read_text()))
                    version = self.state / 'claude-version'  # a test's own, or the qualified one
                    self.respond(ev['request_id'], {
                        'commands': [{'name': 'compact'}, {'name': 'context'}], 'models': [
                            {'value': 'default', 'resolvedModel': 'fixture-one'}, {'value': 'one', 'resolvedModel': 'fixture-one'},
                            {'value': 'two'}],
                        'claude_code_version': version.read_text() if version.exists() else json.loads(SAMPLE.read_text())['claude']})
                elif req.get('subtype') == 'interrupt':
                    self.end_agents()
                    self.receipt(ev)
                    self.rests()
                else:
                    self.respond(ev['request_id'], {})
                continue
            text = self.is_steer(ev)
            if text is not None:
                self.left_over()
                self.state_changed('running')
                self.turn(text)
                self.rests()
