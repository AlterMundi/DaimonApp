"""Fake localharness (google-antigravity 0.1.24's SDK runtime) for the
conformance suite and the agy-sdk route (#1789). No model and no network.

It speaks what the adapter's relay and session use, as the real binary
does (checked against it with a fake model endpoint): the length-prefixed
InputConfig on stdin and OutputConfig on stdout, then protobuf JSON on a
WebSocket guarded by its key. InitializeConversationEvent opens a cascade
(CREATE_ONLY, CREATE_OR_RESUME, RESUME), user inputs become user steps (a
message written during a turn is taken by the running turn), the model
writes text steps, tools are environment steps behind the PRE_TOOL hook,
the STOP hook decides continuations (a continuation is a system step), a
halt ends the turn with FULLY_IDLE. A command left in the background keeps its
step active and a subagent keeps its trajectory running: the run then ends
waiting for them, with no STOP hook, and the end of each opens a run of its own
that gives it to the model; a halt ends them and says nothing of each. A daemon
(`task_type=daemon`) is not waited for. A command that the model cancels leaves
no word. One whose process is killed while it waits says ever after, in that
session, that it waits, also to a halt. Errors end it with an error step, a
STOP hook that names the error and FULLY_IDLE with the error. The turn
logic is the Claude fixture's, driven by the suite's directives."""
import base64
import hashlib
import json
import os
import pathlib
import queue
import socket
import struct
import sys
import threading
import time
import urllib.error
import urllib.request
import uuid

from claude_fixture import CONT, Harness
from directives import first_work, mark, parse

GUID = '258EAFA5-E914-47DA-95CA-C5AB0DC85B11'


def varint(n):
    out = b''
    while True:
        x, n = n & 0x7f, n >> 7
        if n:
            out += bytes([x | 0x80])
        else:
            return out + bytes([x])


class Ws:
    """The server side of one WebSocket (text frames, unfragmented)."""

    def __init__(self, conn):
        self.conn, self.lock = conn, threading.Lock()

    def send(self, obj):
        data = json.dumps(obj).encode()
        n = len(data)
        head = bytes([0x81]) + (bytes([n]) if n < 126 else
                                bytes([126]) + struct.pack('>H', n) if n < 65536 else
                                bytes([127]) + struct.pack('>Q', n))
        with self.lock:
            try:
                self.conn.sendall(head + data)
            except OSError:
                pass

    def exact(self, n):
        b = b''
        while len(b) < n:
            c = self.conn.recv(n - len(b))
            if not c:
                raise EOFError
            b += c
        return b

    def recv(self):
        """A text frame's text; None once the client closed."""
        while True:
            try:
                b0, b1 = self.exact(2)
                n = b1 & 0x7f
                if n == 126:
                    n = struct.unpack('>H', self.exact(2))[0]
                elif n == 127:
                    n = struct.unpack('>Q', self.exact(8))[0]
                mask = self.exact(4) if b1 & 0x80 else b'\0\0\0\0'
                data = bytes(c ^ mask[i % 4] for i, c in enumerate(self.exact(n)))
            except (EOFError, OSError):
                return None
            op = b0 & 0x0f
            if op == 8:
                return None
            if op == 9:
                with self.lock:
                    self.conn.sendall(bytes([0x8a, len(data)]) + data)
                continue
            if op in (1, 2):
                return data.decode()


class LocalHarness(Harness):
    """One cascade over the WebSocket."""

    def __init__(self, state, ws, config):
        self.ws, self.config = ws, config
        self.cid = config.get('cascadeId') or uuid.uuid4().hex
        mode = config.get('sessionContinuationMode', 'CREATE_OR_RESUME')
        cwd = os.getcwd()
        tdir = pathlib.Path(state) / 'projects' / ''.join(c if c.isalnum() else '-' for c in cwd)
        # Its store is one for every workspace: a session that moved is found.
        for kept in (pathlib.Path(state) / 'projects').glob(f'*/{self.cid}.jsonl'):
            if kept.parent != tdir:
                tdir.mkdir(parents=True, exist_ok=True)
                kept.replace(tdir / kept.name)
        exists = (tdir / f'{self.cid}.jsonl').exists()
        resume = mode == 'RESUME' or (mode == 'CREATE_OR_RESUME' and exists)
        argv = ['--resume' if resume else '--session-id', self.cid]
        identity = ((config.get('systemInstructions') or {}).get('appended') or {}).get('customIdentity', '')
        argv += ['--append-system-prompt', identity]
        servers = {s['name']: {'command': s['stdio']['command'], 'args': s['stdio'].get('args', [])}
                   for s in config.get('mcpServers', []) if 'stdio' in s}
        argv += ['--mcp-config', json.dumps({'mcpServers': servers})]
        pathlib.Path(state, 'localharness-config.json').write_text(json.dumps(config))
        self.resumed = resume and exists
        super().__init__(state, argv)
        self.n = 0
        self.index = 0
        self.step = None      # the model's text step being written
        self.said = ''
        self.continuing = False
        self.halted = False
        self.silent = False   # the model goes to its tools without a word
        self.waits = self.state / f'waits-{self.cid}'  # there while it waits; one killed then leaves it
        self.haunted = self.resumed and self.waits.exists()
        self.behind = []      # what goes on after a turn: (when it ends, its step or trajectory, directives)
        self.sent = None      # the Claude fixture's name of the message read last

    # The protocol -----------------------------------------------------
    def emit(self, **event):
        self.n += 1
        self.ws.send({'seqNum': str(self.n), 'timestampMicros': str(int(time.time() * 1e6)), **event})

    def new_step(self):
        self.index += 1
        return self.index

    def step_update(self, index, state, source, target, text='', **more):
        self.emit(stepUpdate={'cascadeId': self.cid, 'trajectoryId': self.cid, 'stepIndex': index,
                              'state': state, 'source': source, 'target': target,
                              'textDelta': '', 'text': text, **more})

    def at(self, state, trajectory=None, **more):
        child = {'parentTrajectoryId': self.cid, 'depth': 1} if trajectory else {}
        self.emit(trajectoryStateUpdate={'trajectoryId': trajectory or self.cid, **child, 'state': f'STATE_{state}', **more})

    def idle(self, **more):
        self.at('FULLY_IDLE', **more)

    def waited(self):
        """What the agent waits for, in the word of its state."""
        kinds = {d.get('task_type') for _, _, d in self.behind} - {'daemon'}
        if self.haunted and not kinds:
            return 'WAITING_FOR_TASKS'
        return kinds and ('WAITING_FOR_SUBAGENTS' if kinds == {'local_agent'} else 'WAITING_FOR_TASKS')

    def command(self, index, state, **more):
        self.step_update(index, f'STATE_{state}', 'SOURCE_MODEL', 'TARGET_ENVIRONMENT', 'work',
                         runCommand={'commandLine': 'make work', 'workingDir': self.cwd, **more})

    def background(self, d):
        self.step = None  # what it says after a tool is another step
        index = self.new_step()
        if d.get('task_type') == 'local_agent':
            it = uuid.uuid4().hex
            self.step_update(index, 'STATE_ACTIVE', 'SOURCE_MODEL', 'TARGET_ENVIRONMENT', 'work', invokeSubagent={})
            self.at('RUNNING', it)
            self.step_update(index, 'STATE_DONE', 'SOURCE_MODEL', 'TARGET_ENVIRONMENT', 'work', invokeSubagent={})
        else:
            it = index
            self.command(index, 'ACTIVE')
        if d.get('cancelled'):
            return
        self.behind.append((time.monotonic() + float(d['background']) / 1000.0, it, d))

    def cut(self):
        for _, it, d in self.behind:
            if d.get('task_type') == 'local_agent':
                self.at('FULLY_IDLE', it)
                (self.state / 'agent-interrupted').touch()
        self.behind = []

    def ends(self, due):
        """The end of one of them opens a run, as 0.1.24 tells it."""
        self.behind.remove(due)
        _, it, d = due
        if d.get('task_type') == 'local_agent':
            self.at('RUNNING')
            self.at('FULLY_IDLE', it)
            sender, content = 'system', f'Subagent {it} has gone idle. This was the subagent\'s most recent response: done'
        else:
            self.command(it, 'ACTIVE')
            self.command(it, 'DONE', exitCode=int(d.get('exit') or 0), combinedOutput='done\r\n')
            self.at('RUNNING')
            # Its tasks are not numbered as the steps it tells.
            sender = f'{self.cid}/task-{it + 1}'
            content = f'Task id "{sender}" finished with result:\n\nThe command exited with code 0.'
        mark(self.state, 'began')
        self.message(sender, content)
        self.native.received('wake', content)
        if self.nap(d.get('wake_late')):
            return self.interrupted()
        self.draft('Reading the result')
        if self.nap(d.get('wake_slow')):
            return self.interrupted()
        mark(self.state, 'said')
        self.answer_part(d.get('wake_text') or 'Background report')
        reason = self.stop_hook(False)
        if self.halted:  # while its hook was asked: the halt is of this run
            self.halted = False
            return self.interrupted()
        if reason:
            return self.turn(reason, continuation=reason[len(CONT):] if reason.startswith(CONT) else reason)
        self.finished()

    def nap(self, ms):
        """Its own run works for this long; true once it is halted."""
        ends = time.monotonic() + float(ms or 0) / 1000.0
        while (left := ends - time.monotonic()) > 0:
            try:
                ev = self.events.get(timeout=left)
            except queue.Empty:
                break
            if ev == 'EOF':
                sys.exit(0)
            if ev == 'HALT':
                return True
            self.deferred.append(ev)
        return False

    def message(self, sender, content):
        self.step_update(self.new_step(), 'STATE_DONE', 'SOURCE_SYSTEM', 'TARGET_MODEL',
                         f'[Message] timestamp=2026-12-25T00:00:00Z sender={sender} priority=MESSAGE_PRIORITY_HIGH content={content}')

    def call_hook(self, kind, args_key, args):
        """Asks the client and waits for its answer (a halt meanwhile is kept)."""
        rid = f'hook_request_{uuid.uuid4().hex[:16]}'
        # localharness's own names (LifecycleHookType): PreTool is LIFECYCLE_HOOK_PRE_TOOL.
        kind_type = 'LIFECYCLE_HOOK_' + ''.join('_' + c if c.isupper() and i else c
                                                for i, c in enumerate(kind)).upper()
        self.emit(callHookRequest={'requestId': rid, 'name': kind, 'type': kind_type,
                                   args_key: args})
        while True:
            ev = self.events.get()
            if ev == 'EOF':
                sys.exit(0)
            if isinstance(ev, dict) and ev.get('type') == 'hook' and ev['resp'].get('requestId') == rid:
                return ev['resp']
            if ev == 'HALT':
                self.halted = True
                continue
            self.deferred.append(ev)

    def compacted(self):
        # As localharness 0.1.24 tells it: a step of its own.
        step = self.new_step()
        for state in ('STATE_ACTIVE', 'STATE_ACTIVE', 'STATE_DONE'):
            self.step_update(step, state, 'SOURCE_SYSTEM', 'TARGET_USER', 'Context compaction', compaction={})

    def usage(self):
        u = {'promptTokenCount': '100', 'candidatesTokenCount': '5', 'totalTokenCount': '105'}
        self.emit(usageUpdate={'agents': [{'trajectoryId': self.cid, 'usage': u}], 'total': u})

    def asked(self, d):
        """The model's request, with every file looked at so far, as 0.1.24
        sends it (only once there is one); the error it met."""
        looked = self.state / f'looked-{self.cid}'
        if d.get('look'):
            with looked.open('a') as f:
                f.write(d['look'] + '\n')
        files = looked.read_text().split() if looked.exists() else []
        if not files and not d.get('bulk'):
            return None
        data = [{'inlineData': {'mimeType': 'video/mp4', 'data': 'A' * (int(mb) * 4_000_000 // 3)}} for mb in files]
        contents = [{'role': 'model', 'parts': [{'functionResponse': {
            'id': str(i), 'name': 'view_file', 'parts': [x], 'response': {'output': 'the file'}}}]} for i, x in enumerate(data)]
        contents.append({'role': 'user', 'parts': [{'text': 'x' * (int(d.get('bulk') or 0) * 1_000_000)}]})
        model = self.config['models'][0]
        url = f"{model['geminiApiEndpoint']['baseUrl']}/v1beta/models/{model['name']}:streamGenerateContent?alt=sse"
        try:
            urllib.request.urlopen(url, json.dumps({'contents': contents}).encode()).read()
        except urllib.error.HTTPError as e:
            said = json.loads(e.read())['error']
            return f"Error {e.code}, Message: {said['message']}, Status: {said['status']}, Details: []"
        return None

    # The Claude fixture's turn, in localharness's events ----------------
    def turn(self, text, continuation=None):
        d = parse(text)
        if d.get('fails_waiting'):
            self.accepted(text)
            return self.at(self.waited(), error='Error 503, Message: busy')
        error = None
        for step in d.get('crossed') or 'r':
            if step == 'c':
                self.at('FULLY_IDLE', self.behind[0][1], error=dropped)
            elif step == 'l':
                dropped = self.asked({'bulk': '70'})
            else:
                error = self.asked({'bulk': '1'} if d.get('crossed') else d)
        if not error:
            return super().turn(text, continuation)
        self.native.received('submit', text)
        self.entry('user', text)
        self.accepted(text)
        self.refused(error, False)
        time.sleep(0.05)
        self.ws.conn.close()  # as 0.1.24 does after a run that failed
        sys.exit(0)

    def accepted(self, text, steer=False, silent=False):
        self.silent = 'work_first' in parse(text)
        if not steer and not self.continuing:
            self.emit(trajectoryStateUpdate={'trajectoryId': self.cid, 'state': 'STATE_RUNNING'})
        if silent:
            return
        if self.continuing == 'trigger':
            self.continuing = False
            self.at('RUNNING')
            return self.message('automated_trigger', text)
        source = 'SOURCE_SYSTEM' if self.continuing else 'SOURCE_USER'
        self.continuing = False
        self.step_update(self.new_step(), 'STATE_DONE', source, 'TARGET_MODEL', text)

    def draft(self, text):
        if self.silent:
            return  # a text before a tool is a whole step here, not a draft
        if self.step is None:
            self.step = self.new_step()
        self.step_update(self.step, 'STATE_ACTIVE', 'SOURCE_MODEL', 'TARGET_USER', text)

    def answer_part(self, text, last=True):
        if self.step is None:
            self.step = self.new_step()
        self.step_update(self.step, 'STATE_DONE', 'SOURCE_MODEL', 'TARGET_USER', text)
        self.step = None
        self.said = text
        self.entry('assistant', [{'type': 'text', 'text': text}])
        if last:
            self.usage()

    def started(self, d):
        aborted, self.halted = self.halted, False
        return aborted

    def tool(self, tool, started, message=None, refused=None):
        if started:
            self.tools = getattr(self, 'tools', {})
            self.tools[tool] = self.tools.get(tool) or self.new_step()
            self.step_update(self.tools[tool], 'STATE_ACTIVE', 'SOURCE_MODEL', 'TARGET_ENVIRONMENT', 'sleep',
                             runCommand={'commandLine': 'sleep 1', 'workingDir': self.cwd})
        else:
            index = getattr(self, 'tools', {}).pop(tool, None) or self.new_step()
            self.step_update(index, 'STATE_ERROR' if refused else 'STATE_DONE', 'SOURCE_MODEL', 'TARGET_ENVIRONMENT',
                             'sleep', runCommand={'commandLine': 'sleep 1', 'workingDir': self.cwd, 'exitCode': 0,
                                                  'combinedOutput': refused or 'done'})

    def work(self):
        tool = f'w-{uuid.uuid4()}'
        self.tool(tool, True)
        self.tool(tool, False)

    def first_work(self, d, text):
        def start(tools, message):
            ran = []
            self.new_step()  # the model's message
            self.tools = getattr(self, 'tools', {})
            for tool in tools:
                self.tools[tool] = self.new_step()
                r = self.call_hook('PreTool', 'preToolArgs', {
                    'toolName': 'run_command', 'argumentsJson': '{}', 'serverName': '',
                    'callId': str(uuid.uuid4()), 'trajectoryId': self.cid, 'stepIndex': self.tools[tool]})
                if (r.get('preToolResult') or {}).get('decision') == 'DENY':
                    self.step_update(self.tools.pop(tool), 'STATE_ERROR', 'SOURCE_MODEL', 'TARGET_USER',
                                     'no ("denied by pre-tool hook: no")')
                    continue
                self.tool(tool, True)
                ran.append(tool)
            return ran
        self.silent, self.step = False, None  # what it says after a tool is another step
        first_work(self.native, d, text, lambda t: self.answer_part(t, last=False), start,
                   lambda tool: self.tool(tool, False))

    def hook_stopped(self):
        self.answer_part('I try once more')
        self.finished()

    def refused(self, kind, worked):
        message = (kind if kind.startswith('Error') else 'model unreachable: Error 429, Message: You have exhausted your capacity on this model.'
                   ', Status: RESOURCE_EXHAUSTED' if kind == 'quota'
                   else 'model unreachable: Error 503, Message: overloaded, Status: UNAVAILABLE')
        self.step_update(self.new_step(), 'STATE_ERROR', 'SOURCE_SYSTEM', 'TARGET_USER',
                         'Agent execution terminated due to error.', errorMessage='Agent execution terminated due to error.')
        self.call_hook('Stop', 'stopArgs', {'responseText': '', 'trajectoryId': self.cid, 'continuationCount': 0,
                                            'stopReason': 'STOP_REASON_UNSPECIFIED', 'errorMessage': message})
        self.idle(error=message, errorCode='RESOURCE_EXHAUSTED' if kind == 'quota' else 'UNAVAILABLE')

    def interrupted(self):
        self.cut()
        self.finished()

    def stop_hook(self, continuation):
        if self.waited():
            return None  # it asks nothing while it waits
        r = self.call_hook('Stop', 'stopArgs', {'responseText': self.said, 'trajectoryId': self.cid,
                                                'continuationCount': int(bool(continuation)),
                                                'stopReason': 'STOP_REASON_UNSPECIFIED', 'errorMessage': ''})
        result = r.get('stopResult') or {}
        if result.get('decision') == 'CONTINUE':
            self.continuing = True
            return result.get('reason') or ''
        return None

    def finished(self):
        waits = self.waited()
        if waits:
            self.waits.touch()
        elif self.waits.exists():
            self.waits.unlink()
        self.at(waits or 'FULLY_IDLE')

    def is_steer(self, ev):
        if isinstance(ev, dict) and ev.get('type') == 'user':
            return ev['text']
        return None

    def is_interrupt(self, ev):
        return ev == 'HALT'

    def run(self):
        while True:
            ev = self.get(0.05 if self.behind else 1.0)
            due = next((b for b in self.behind if b[0] <= time.monotonic()), None)
            if ev is None:
                if due:
                    self.ends(due)
                continue
            if ev == 'HALT' and self.waited():
                self.interrupted()
                continue
            if isinstance(ev, dict) and ev.get('type') == 'trigger':
                self.continuing = 'trigger'
                text = ev['text']
                self.turn(text, continuation=text[len(CONT):] if text.startswith(CONT) else text)
                continue
            if ev == 'EOF':
                if self.waits.exists() and not self.haunted:
                    self.waits.unlink()
                return
            text = self.is_steer(ev)
            if text is not None:
                self.native.record.setdefault('parts', []).append([sorted(p) for p in ev['parts']])
                self.turn(text)
            # A halt or a late hook answer while idle changes nothing.


def main():
    state = os.environ.get('DAIMON_FIXTURE_STATE') or sys.exit('no DAIMON_FIXTURE_STATE')
    pathlib.Path(state).mkdir(parents=True, exist_ok=True)
    pathlib.Path(state, 'localharness-env.json').write_text(json.dumps(dict(os.environ)))
    pathlib.Path(state, 'localharness.pid').write_text(str(os.getpid()))
    stdin = sys.stdin.buffer
    n = struct.unpack('<I', stdin.read(4))[0]
    pathlib.Path(state, 'localharness-input.bin').write_bytes(stdin.read(n))
    server = socket.socket()
    server.bind(('127.0.0.1', 0))
    server.listen(1)
    key = uuid.uuid4().hex
    port = server.getsockname()[1]
    out = b'\x08' + varint(port) + b'\x12' + varint(len(key)) + key.encode()
    sys.stdout.buffer.write(struct.pack('<I', len(out)) + out)
    sys.stdout.buffer.flush()
    conn, _ = server.accept()
    head = b''
    while b'\r\n\r\n' not in head:
        c = conn.recv(4096)
        if not c:
            return
        head += c
    headers = {l.split(':', 1)[0].strip().lower(): l.split(':', 1)[1].strip()
               for l in head.decode().split('\r\n')[1:] if ':' in l}
    if headers.get('x-goog-api-key') != key:
        conn.sendall(b'HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n')
        return
    accept = base64.b64encode(hashlib.sha1((headers['sec-websocket-key'] + GUID).encode()).digest()).decode()
    conn.sendall(('HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n'
                  f'Sec-WebSocket-Accept: {accept}\r\n\r\n').encode())
    ws = Ws(conn)
    first = ws.recv()
    if first is None:
        return
    config = json.loads(first)['config']
    places = [w.get('filesystemWorkspace', {}).get('directory', '') for w in config.get('workspaces', [])]
    if any(str(w).endswith('#fail') for w in places):
        print('refusing this workspace', file=sys.stderr)
        sys.exit(1)
    if any(str(w).endswith('#silent') for w in places):
        while ws.recv() is not None:  # never confirms in this workspace
            pass
        return
    h = LocalHarness(state, ws, config)
    history = [{'stepIndex': 0, 'state': 'STATE_DONE', 'source': 'SOURCE_USER', 'text': 'earlier'}] if h.resumed else []
    if h.haunted:
        history.append({'stepIndex': 1, 'state': 'STATE_ACTIVE', 'source': 'SOURCE_MODEL', 'text': 'work'})
    h.emit(initializeConversationResponse={'cascadeId': h.cid, 'history': history,
                                           'sandboxStatus': {'available': True}})

    def reader():
        while True:
            raw = ws.recv()
            if raw is None:
                break
            msg = json.loads(raw)
            if 'userInput' in msg:
                text = ''.join(p.get('text', '') for p in msg['userInput'].get('parts', []))
                h.events.put({'type': 'user', 'text': text, 'parts': msg['userInput'].get('parts', [])})
            elif 'automatedTrigger' in msg:
                h.events.put({'type': 'trigger', 'text': msg['automatedTrigger']})
            elif msg.get('haltRequest'):
                h.events.put('HALT')
            elif 'callHookResponse' in msg:
                h.events.put({'type': 'hook', 'resp': msg['callHookResponse']})
        h.events.put('EOF')

    def stdin_watch():
        while sys.stdin.buffer.read(4096):
            pass
        h.events.put('EOF')
    threading.Thread(target=reader, daemon=True).start()
    threading.Thread(target=stdin_watch, daemon=True).start()
    h.run()
