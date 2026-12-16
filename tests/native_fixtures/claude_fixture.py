"""Fake Claude Code for the conformance suite: stream-JSON mode (`sdk`) and
the interactive console (`console`, run inside tmux by the adapter). No
model and no network. It speaks the parts of Claude Code's protocol the
adapter uses: initialize with hook callbacks, user messages and their
replay, partial text, assistant messages, rate-limit events, results,
interrupts, Stop and UserPromptSubmit hooks, command hooks from --settings,
the --mcp-config controller helper and the session transcript."""
import json
import os
import pathlib
import queue
import re
import select
import socket
import subprocess
import sys
import threading
import time
import uuid

from directives import Native, compose, controller, first_work, parse, soak_mark, strip, working

CONT = 'Continue working on the goal: '


def opts(argv):
    o = {'resume': None, 'session': None, 'identity': '', 'mcp': None, 'settings': None}
    it = iter(argv)
    for a in it:
        if a == '--resume':
            o['resume'] = o['session'] = next(it)
        elif a == '--session-id':
            o['session'] = next(it)
        elif a == '--append-system-prompt':
            o['identity'] = next(it)
        elif a == '--mcp-config':
            o['mcp'] = next(it)
        elif a == '--settings':
            o['settings'] = next(it)
    return o


class Harness:
    """What both modes share: the session, its record and transcript, and the
    turn logic driven by the directives."""

    def __init__(self, state, argv):
        self.o = opts(argv)
        self.state = pathlib.Path(state)
        self.cwd = os.getcwd()
        if self.cwd.endswith('#fail'):
            print('refusing this workspace', file=sys.stderr)
            sys.exit(1)
        self.session = self.o['session'] or str(uuid.uuid4())
        # Claude Code keeps a session's transcript under its working directory's project.
        tdir = self.state / 'projects' / re.sub(r'[^A-Za-z0-9]', '-', self.cwd)
        tdir.mkdir(parents=True, exist_ok=True)
        self.transcript = tdir / f'{self.session}.jsonl'
        if self.o['resume'] and not self.transcript.exists():
            print(f'No conversation found with session ID: {self.session}', file=sys.stderr)
            sys.exit(1)
        self.native = Native(state, self.session, self.cwd)
        self.native.record['identity'] = self.o['identity']
        self.native.save()
        self.mcp = None
        if self.o['mcp']:
            spec = json.loads(pathlib.Path(self.o['mcp']).read_text())['mcpServers'].get('daimon')
            if spec:
                self.mcp = (spec['command'], spec.get('args', []))
        self.events = queue.Queue()
        self.deferred = []
        self.draft_visible = True

    def entry(self, kind, content, **extra):
        e = {'type': kind, 'sessionId': self.session, 'uuid': str(uuid.uuid4()), 'cwd': self.cwd,
             'message': {'role': kind, 'content': content}, **extra}
        with self.transcript.open('a') as f:
            f.write(json.dumps(e) + '\n')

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

    def client_gone(self):
        return False

    # The turn ---------------------------------------------------------
    def turn(self, text, continuation=None):
        d = parse(text)
        if d.get('repeat_continuations'):
            self.native.record['repeat'] = True
        if d.get('tool_steps'):
            self.native.record['tool_steps'] = True
        if d.get('finish_after'):
            self.native.record['finish_after'] = int(d['finish_after'])
        earlier = len(self.native.record['history'])
        self.native.received('continuation' if continuation else 'submit', text)
        self.entry('user', text)
        if d.get('quota_once') and self.native.once('quota', text):
            self.accepted(text)
            return self.refused('quota', False)
        if d.get('busy_once') and self.native.once('busy', text):
            self.accepted(text)
            return self.refused('busy', False)
        self.accepted(text)
        marks = set()
        self.soak = lambda kind: soak_mark(self.state, d, kind, marks)
        self.soak('committed')
        if d.get('lost_outcome_once') and self.native.once('lost_outcome', text):
            self.draft('Draft of an answer whose outcome will be lost')
            while True:  # the outcome is lost: nothing answers, interrupts are ignored
                ev = self.get(0.5)
                if ev == 'EOF':
                    sys.exit(0)
        if d.get('quota_after_work') and self.native.once('quota_after_work', text):
            self.work()
            return self.refused('quota', True)
        if continuation and self.native.record.get('tool_steps'):
            self.work()
        consulted, hook = controller(self.mcp, d, text)
        steered = []
        hold = bool(d.get('hold'))
        delay = float(d.get('slow') or 40) / 1000.0
        start = time.monotonic()
        if self.draft_visible:
            self.soak('first_text')
        if not d.get('reply_empty'):
            self.draft(working(d))
        self.first_work(d, text)
        if d.get('long_tool'):
            self.tool('long', started=True)
        if d.get('background'):
            self.background(d)
        while hold or time.monotonic() - start < delay:
            ev = self.get(0.02)
            if ev is None:
                if hold and self.client_gone():
                    break
                continue
            if ev == 'EOF':
                self.complete(text, d, consulted, steered, hook, earlier, continuation, final=True)
                sys.exit(0)
            if self.is_interrupt(ev):
                self.entry('user', '[Request interrupted by user]')
                return self.interrupted()
            s = self.is_steer(ev)
            if s is not None and d.get('steer_drop'):
                continue  # the harness loses it: no record, no acknowledgement
            if s is not None:
                steered.append(s)
                self.native.received('steer', s)
                self.entry('user', s)
                self.accepted(s, steer=True, silent=bool(d.get('steer_silent')))
                self.first_work(parse(s), s)
                continue
            self.deferred.append(ev)
        if d.get('long_tool'):
            self.tool('long', started=False)
        return self.complete(text, d, consulted, steered, hook, earlier, continuation)

    def work(self):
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
                   lambda tool: self.tool(tool, False))

    def ask_hook(self, event, payload):
        raise NotImplementedError

    def background(self, d):
        pass

    def complete(self, text, d, consulted, steered, hook, earlier, continuation, final=False):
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
        self.stop_first = bool(d.get('stop_first'))
        if hasattr(self, 'soak'):
            self.soak('first_text')
            self.soak('terminal')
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
            self.entry('user', 'Stop hook feedback:\n' + reason)
            objective = reason[len(CONT):] if reason.startswith(CONT) else reason
            return self.turn(reason, continuation=objective)
        self.finished()
        if d.get('external'):
            self.external(d['external'])

    def external(self, text):
        pass


class Sdk(Harness):
    """claude -p --input-format stream-json --output-format stream-json."""

    def __init__(self, state, argv):
        super().__init__(state, argv)
        self.hooks = {}
        self.n = 0
        self.wakes = []
        self.end_first = False
        self.early = None

        def reader():
            for line in sys.stdin:
                try:
                    self.events.put(json.loads(line))
                except ValueError:
                    pass
            self.events.put('EOF')
        threading.Thread(target=reader, daemon=True).start()

    def emit(self, obj):
        sys.stdout.write(json.dumps(obj) + '\n')
        sys.stdout.flush()

    def respond(self, rid, response):
        self.emit({'type': 'control_response', 'response': {'subtype': 'success', 'request_id': rid, 'response': response}})

    def call_hook(self, cb, payload):
        ids = [k for k, v in self.hooks.items() if v == cb]
        if not ids:
            return {}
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
                self.respond(ev['request_id'], {})
                continue
            self.deferred.append(ev)

    def accepted(self, text, steer=False, silent=False):
        if not steer:
            self.call_hook('UserPromptSubmit', {'hook_event_name': 'UserPromptSubmit', 'prompt': text})
        if not silent:
            self.emit({'type': 'user', 'isReplay': True, 'session_id': self.session, 'parent_tool_use_id': None,
                       'message': {'role': 'user', 'content': [{'type': 'text', 'text': text}]}})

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

    def tool(self, tool, started, message=None, refused=None):
        self.emit(super().tool(tool, started, message, refused))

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

    def notified(self, tool, d):
        named = {} if d.get('wake_anon') else {'tool_use_id': tool}
        self.emit({'type': 'system', 'subtype': 'task_notification', 'session_id': self.session,
                   'task_id': 'task-' + tool, **named, 'status': 'completed'})

    def wake(self, tool, d):
        """Its end wakes the session: a native turn nobody submitted."""
        self.notified(tool, d)
        if d.get('wake') == 'notice':
            return
        if d.get('wake') != 'silent':
            self.draft('Reading the result')
            time.sleep(float(d.get('wake_slow') or 0) / 1000.0)
            self.answer_part(d.get('wake_text') or 'Background report')
        self.stop_hook(False)
        self.finished()

    def refused(self, kind, worked):
        if kind == 'quota':
            # In whole seconds, as Claude sends it. With + 1 it could be a few
            # milliseconds away, and the refusal over before anyone saw it.
            self.emit({'type': 'rate_limit_event', 'rate_limit_info': {'status': 'rejected', 'resetsAt': int(time.time()) + 2}})
            self.emit({'type': 'assistant', 'error': 'rate_limit', 'parent_tool_use_id': None,
                       'message': {'model': '<synthetic>', 'content': [{'type': 'text', 'text': 'Claude AI usage limit reached'}]}})
            self.emit({'type': 'result', 'subtype': 'success', 'is_error': True, 'api_error_status': 429, 'result': 'limit'})
        else:
            self.emit({'type': 'result', 'subtype': 'success', 'is_error': True, 'api_error_status': 529, 'result': 'Overloaded'})

    def interrupted(self):
        self.emit({'type': 'result', 'subtype': 'error_during_execution', 'is_error': True})

    def stop_hook(self, continuation):
        r = self.call_hook('Stop', {'hook_event_name': 'Stop', 'stop_hook_active': continuation})
        return r.get('reason') if r.get('decision') == 'block' else None

    def finished(self):
        if self.early:
            self.notified(*self.early)
            self.early = None
        self.emit({'type': 'result', 'subtype': 'success', 'is_error': False, 'session_id': self.session})

    def is_steer(self, ev):
        if isinstance(ev, dict) and ev.get('type') == 'user':
            return ''.join(b.get('text', '') for b in ev['message']['content'])
        return None

    def is_interrupt(self, ev):
        if isinstance(ev, dict) and ev.get('type') == 'control_request' and ev['request'].get('subtype') == 'interrupt':
            self.respond(ev['request_id'], {'still_queued': []})
            return True
        return False

    def run(self):
        while True:
            due = [w for w in self.wakes if w[0] <= time.monotonic()]
            for w in due:
                self.wakes.remove(w)
                self.wake(*w[1:])
            ev = self.get(0.05 if self.wakes else 1.0)
            if ev is None:
                continue
            if ev == 'EOF':
                return
            if ev.get('type') == 'control_request':
                req = ev['request']
                if req.get('subtype') == 'initialize':
                    if self.cwd.endswith('#silent'):
                        continue  # never confirms in this workspace
                    for event, matchers in (req.get('hooks') or {}).items():
                        for m in matchers:
                            for cb in m.get('hookCallbackIds', []):
                                self.hooks[cb] = event
                    self.respond(ev['request_id'], {'commands': []})
                else:
                    self.respond(ev['request_id'], {})
                continue
            text = self.is_steer(ev)
            if text is not None:
                self.turn(text)


class Console(Harness):
    """The interactive console inside a tmux pane: bracketed paste and Enter
    submit, Escape interrupts, command hooks from --settings run with a
    stripped environment, and the transcript carries every message."""

    def __init__(self, state, argv):
        super().__init__(state, argv)
        settings = json.loads(pathlib.Path(self.o['settings']).read_text()) if self.o['settings'] else {}
        self.hooks = settings.get('hooks', {})
        self.socket = None
        self.stop_first, self.unwritten = False, None
        for matchers in self.hooks.values():
            for m in matchers:
                for h in m.get('hooks', []):
                    parts = re.findall(r"'([^']*)'", h.get('command', ''))
                    if '--hook' in parts:
                        self.socket = parts[parts.index('--hook') + 1]
        self.draft_visible = False  # a console shows its answer in the transcript only
        threading.Thread(target=self.keyboard, daemon=True).start()
        threading.Thread(target=self.watch, daemon=True).start()

    def watch(self):
        while self.state.exists():
            time.sleep(0.5)
        os._exit(0)

    def keyboard(self):
        import termios
        import tty
        fd = sys.stdin.fileno()
        try:
            tty.setraw(fd)
        except termios.error:
            pass
        sys.stdout.write('\x1b[?2004h')
        sys.stdout.flush()
        buf, paste, line = b'', None, b''
        while True:
            r, _, _ = select.select([fd], [], [], 0.05)
            if r:
                chunk = os.read(fd, 65536)
                if not chunk:
                    self.events.put('EOF')
                    return
                buf += chunk
            elif buf == b'\x1b':
                buf = b''
                self.events.put(('escape',))
                continue
            while buf:
                if paste is not None:
                    end = buf.find(b'\x1b[201~')
                    if end < 0:
                        break
                    # tmux sends a pasted line feed as a carriage return
                    line += buf[:end].replace(b'\r', b'\n')
                    buf, paste = buf[end + 6:], None
                    # Like Claude Code, the console draws what it read once
                    # the whole paste is in (a long one as a placeholder).
                    shown = line.decode(errors='replace')
                    lines = shown.count('\n') + 1
                    shown = f'[Pasted text #1 +{lines} lines]' if lines > 1 else shown[-60:]
                    sys.stdout.write('\r\x1b[2K> ' + shown)
                    sys.stdout.flush()
                    continue
                if buf.startswith(b'\x1b[200~'):
                    buf, paste = buf[6:], True
                    continue
                if buf == b'\x1b' or b'\x1b[200~'.startswith(buf):
                    break
                ch, buf = buf[:1], buf[1:]
                if ch == b'\r':
                    self.events.put(('submit', line.decode(errors='replace')))
                    line = b''
                elif ch == b'\x1b':
                    self.events.put(('escape',))
                else:
                    line += ch

    def run_hook(self, event, payload):
        out = {}
        for m in self.hooks.get(event, []):
            for h in m.get('hooks', []):
                data = json.dumps({'session_id': self.session, 'transcript_path': str(self.transcript),
                                   'cwd': self.cwd, 'hook_event_name': event, **payload})
                try:
                    r = subprocess.run(['/bin/sh', '-c', h['command']], input=data, capture_output=True,
                                       text=True, env={}, timeout=h.get('timeout', 60))
                    if r.stdout.strip():
                        out = json.loads(r.stdout.strip().splitlines()[-1])
                except (subprocess.TimeoutExpired, ValueError):
                    pass
        return out

    def client_gone(self):
        if not self.socket:
            return False
        s = socket.socket(socket.AF_UNIX)
        try:
            s.connect(self.socket)
            return False
        except OSError:
            return True
        finally:
            s.close()

    def accepted(self, text, steer=False, silent=False):
        if not silent:
            self.run_hook('UserPromptSubmit', {'prompt': text})

    def answer_part(self, text, last=True):
        e = {'type': 'assistant', 'sessionId': self.session, 'uuid': str(uuid.uuid4()), 'cwd': self.cwd,
             'message': {'role': 'assistant', 'content': [{'type': 'text', 'text': text}],
                         'stop_reason': 'end_turn' if last else 'tool_use', 'usage': {'output_tokens': 5}}}
        if last and self.stop_first:
            self.unwritten = (text, e)
            return
        self.write(e)

    def write(self, e):
        with self.transcript.open('a') as f:
            f.write(json.dumps(e) + '\n')

    def work(self):
        self.entry('assistant', [{'type': 'tool_use', 'id': 't1', 'name': 'Bash', 'input': {}}])

    def ask_hook(self, event, payload):
        return self.run_hook(event, payload)

    def refused(self, kind, worked):
        text = 'Claude AI usage limit reached' if kind == 'quota' else 'API Error: Overloaded'
        self.entry('assistant', [{'type': 'text', 'text': text}], isApiErrorMessage=True)

    def interrupted(self):
        pass

    def stop_hook(self, continuation):
        text, e = self.unwritten or (None, None)
        said = {'last_assistant_message': text} if text else {}
        r = self.run_hook('Stop', {'stop_hook_active': continuation, **said})
        if e:
            self.write(e)
            self.unwritten = None
        return r.get('reason') if r.get('decision') == 'block' else None

    def is_steer(self, ev):
        return ev[1] if isinstance(ev, tuple) and ev[0] == 'submit' else None

    def is_interrupt(self, ev):
        return isinstance(ev, tuple) and ev[0] == 'escape'

    def external(self, text):
        self.turn(text)

    def run(self):
        if self.cwd.endswith('#silent'):
            while True:
                time.sleep(1)
        self.run_hook('SessionStart', {'source': 'resume' if self.o['resume'] else 'startup'})
        while True:
            ev = self.get(1.0)
            if ev is None or ev == 'EOF' or self.is_interrupt(ev):
                continue
            text = self.is_steer(ev)
            if text:
                self.turn(text)
