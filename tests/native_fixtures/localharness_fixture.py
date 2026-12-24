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
halt ends the turn with FULLY_IDLE, and errors end it with an error step, a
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
import uuid

from claude_fixture import Harness
from directives import first_work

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

    def idle(self, **more):
        self.emit(trajectoryStateUpdate={'trajectoryId': self.cid, 'state': 'STATE_FULLY_IDLE', **more})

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

    # The Claude fixture's turn, in localharness's events ----------------
    def accepted(self, text, steer=False, silent=False):
        if not steer and not self.continuing:
            self.emit(trajectoryStateUpdate={'trajectoryId': self.cid, 'state': 'STATE_RUNNING'})
        if silent:
            return
        source = 'SOURCE_SYSTEM' if self.continuing else 'SOURCE_USER'
        self.continuing = False
        self.step_update(self.new_step(), 'STATE_DONE', source, 'TARGET_MODEL', text)

    def draft(self, text):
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
            self.tools[tool] = self.new_step()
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
            for tool in tools:
                r = self.call_hook('PreTool', 'preToolArgs', {
                    'toolName': 'run_command', 'argumentsJson': '{}', 'serverName': '',
                    'callId': str(uuid.uuid4()), 'trajectoryId': self.cid, 'stepIndex': self.index})
                if (r.get('preToolResult') or {}).get('decision') == 'DENY':
                    continue
                self.tool(tool, True)
                ran.append(tool)
            return ran
        first_work(self.native, d, text, lambda t: self.answer_part(t, last=False), start,
                   lambda tool: self.tool(tool, False))

    def hook_stopped(self):
        self.answer_part('I try once more')
        self.finished()

    def refused(self, kind, worked):
        message = ('model unreachable: Error 429, Message: You have exhausted your capacity on this model.'
                   ', Status: RESOURCE_EXHAUSTED' if kind == 'quota'
                   else 'model unreachable: Error 503, Message: overloaded, Status: UNAVAILABLE')
        self.step_update(self.new_step(), 'STATE_ERROR', 'SOURCE_SYSTEM', 'TARGET_USER',
                         'Agent execution terminated due to error.', errorMessage='Agent execution terminated due to error.')
        self.call_hook('Stop', 'stopArgs', {'responseText': '', 'trajectoryId': self.cid, 'continuationCount': 0,
                                            'stopReason': 'STOP_REASON_UNSPECIFIED', 'errorMessage': message})
        self.idle(error=message, errorCode='RESOURCE_EXHAUSTED' if kind == 'quota' else 'UNAVAILABLE')

    def interrupted(self):
        self.idle()

    def stop_hook(self, continuation):
        r = self.call_hook('Stop', 'stopArgs', {'responseText': self.said, 'trajectoryId': self.cid,
                                                'continuationCount': int(bool(continuation)),
                                                'stopReason': 'STOP_REASON_UNSPECIFIED', 'errorMessage': ''})
        result = r.get('stopResult') or {}
        if result.get('decision') == 'CONTINUE':
            self.continuing = True
            return result.get('reason') or ''
        return None

    def finished(self):
        self.idle()

    def is_steer(self, ev):
        if isinstance(ev, dict) and ev.get('type') == 'user':
            return ev['text']
        return None

    def is_interrupt(self, ev):
        return ev == 'HALT'

    def run(self):
        while True:
            ev = self.get(1.0)
            if ev is None:
                continue
            if ev == 'EOF':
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
