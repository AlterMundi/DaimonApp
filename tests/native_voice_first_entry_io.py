#!/usr/bin/env python3
"""Voice-first metadata creation through the real native owner; zero inference."""
import base64
import hashlib
import json
import struct
import sys
from pathlib import Path
from concurrent.futures import ThreadPoolExecutor
from gateway_journey import Gateway


class Voice(Gateway):
    """With a Codex that only opens and reads native threads."""
    def __init__(self, binary):
        super().__init__(binary)
        self.rpc = []

    def native_connection(self, sock):
        stream = sock.makefile('rb')
        key = None
        while (line := stream.readline()) != b'\r\n':
            if not line:
                return
            name, _, value = line.partition(b':')
            if name.strip().lower() == b'sec-websocket-key':
                key = value.strip()
        accept = base64.b64encode(hashlib.sha1(key + b'258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest())
        sock.sendall(b'HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ' + accept + b'\r\n\r\n')
        while len(head := stream.read(2)) == 2:
            size = head[1] & 127
            if size == 126:
                size = struct.unpack('!H', stream.read(2))[0]
            mask, raw = stream.read(4), stream.read(size)
            if head[0] & 15 == 8:
                return
            if head[0] & 15 != 1:
                continue
            asked = json.loads(bytes(v ^ mask[i % 4] for i, v in enumerate(raw)))
            with self.lock:
                self.rpc.append(asked)
            if 'id' not in asked or 'method' not in asked:
                continue
            given = {'thread/start': {'thread': {'id': 'native-general', 'turns': []}, 'model': 'fixture-model'},
                     'thread/resume': {'thread': {'id': 'native-general', 'turns': []}, 'model': 'fixture-model'},
                     'thread/read': {'thread': {'id': 'native-general', 'status': {'type': 'idle'}}}}.get(asked['method'], {})
            answer = json.dumps({'id': asked['id'], 'result': given}).encode()
            sock.sendall((bytes([129, len(answer)]) if len(answer) < 126 else b'\x81\x7e' + struct.pack('!H', len(answer))) + answer)


def run(binary):
    j=Voice(str(Path(binary).resolve()))
    j.config.write_text(j.config.read_text()+'\n[voice]\ntranscription_command=["/usr/bin/false"]\ntranscriber_label="synthetic/must-not-run"\n')
    try:
        j.start();j.wait_control_socket(j.socket)
        caps=j.control('input','voice','capabilities')['result']
        binding=caps['binding']
        assert caps['voice_available'] is True and caps['entry_binding'][3].startswith('claude-general:'),caps
        assert j.row('SELECT count(*) FROM turns')==[(0,)]
        assert not [r for r in j.rpc if r.get('method')=='thread/start']
        rejected=j.control('input','voice','native','initialize',json.dumps({'binding':'f'*64}),ok=False)
        assert rejected['ok'] is False
        def initialize():return j.control('input','voice','native','initialize',json.dumps({'binding':binding}))['result']
        with ThreadPoolExecutor(max_workers=2) as workers:
            futures=[workers.submit(initialize) for _ in range(2)]
            outcomes=[future.result(timeout=15) for future in futures]
        result=outcomes[0];assert outcomes[1]==result,outcomes
        native=result['entry_binding'][3]
        assert native=='native-general' and result['binding']==binding,result
        assert len([r for r in j.rpc if r.get('method')=='thread/start'])==1,j.rpc
        assert not [r for r in j.rpc if r.get('method')=='turn/start'],j.rpc
        for table in ('turns','conversation_inputs','incoming_updates'):
            assert j.row('SELECT count(*) FROM '+table)==[(0,)],table
        again=j.control('input','voice','native','initialize',json.dumps({'binding':binding}))['result']
        assert again==result,(again,result)
        j.stop();j.start();j.wait_control_socket(j.socket)
        reopened=j.control('input','voice','native','initialize',json.dumps({'binding':binding}))['result']
        assert reopened['entry_binding'][3]==native and reopened['binding']==binding
        assert len([r for r in j.rpc if r.get('method')=='thread/start'])==1
        assert j.row("SELECT json_extract(native_initialization,'$.phase') FROM conversation_entry_generations WHERE session_id=?",(result['entry_binding'][2],))==[('bound',)]
        print('PASS voice-first native owner: one thread/start, zero turn/start or invented input, stable logical binding, concurrent starts, warm retry and receiver restart reuse exact retained native metadata; zero providers.')
    finally:j.close()

if __name__=='__main__':run(sys.argv[1])
