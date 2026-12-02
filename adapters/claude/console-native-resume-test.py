#!/usr/bin/env python3
"""Show what an actual Claude resume does with an accepted, unanswered prompt."""
import argparse
import importlib.util
import json
import tempfile
import threading
import time
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
p = Path(__file__).with_name("console-worker.py")
spec = importlib.util.spec_from_file_location("worker",p)
worker=importlib.util.module_from_spec(spec)
spec.loader.exec_module(worker)
original = "Persist this distinct synthetic context marker: continuity-anchor-1256."
fresh = "This is the first fresh request after resuming. Say fixture-continued."
answer = "fixture-continued"
requests = []
first = threading.Event()
subsequent = threading.Event()
class Provider(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass
    def do_POST(self):
        raw = self.rfile.read(int(self.headers.get('Content-Length', 0)))
        if self.path.split('?')[0] != '/v1/messages':
            self.send_error(404)
            return
        data = json.loads(raw)
        messages = json.dumps(data.get('messages',[]))
        requests.append((original in messages, fresh in messages))
        if original in messages and fresh not in messages:
            first.set()
            return
        if fresh in messages:
            subsequent.set()
        head={'id':'msg_fixture','type':'message','role':'assistant','content':[],'model':data.get('model','fixture'),'stop_reason':None,'stop_sequence':None,'usage':{'input_tokens':10,'output_tokens':0}}
        parts=[('message_start',{'message':head}),
               ('content_block_start',{'index':0,'content_block':{'type':'text','text':''}}),
               ('content_block_delta',{'index':0,'delta':{'type':'text_delta','text':answer}}),
               ('content_block_stop',{'index':0}),
               ('message_delta',{'delta':{'stop_reason':'end_turn','stop_sequence':None},'usage':{'output_tokens':2}}),
               ('message_stop',{})]
        payload=''.join(f'event: {kind}\ndata: '+json.dumps({'type':kind,**detail})+'\n\n' for kind,detail in parts).encode()
        self.send_response(200)
        self.send_header('Content-Type','text/event-stream')
        self.send_header('Content-Length',str(len(payload)))
        self.end_headers()
        try:
            self.wfile.write(payload)
        except BrokenPipeError:
            pass

if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('claude', type=Path)
    binary = parser.parse_args().claude.resolve(strict=True)
    with (
        tempfile.TemporaryDirectory(prefix="claude-console-resume-") as tmp,
        ThreadingHTTPServer(("127.0.0.1", 0), Provider) as provider,
    ):
        threading.Thread(target=provider.serve_forever, daemon=True).start()
        root = Path(tmp)
        worker.STATE_ROOT = root / 'state'
        (root / ".claude.json").write_text(json.dumps({
            "hasCompletedOnboarding": True,
            "numStartups": 12,
            "projects": {tmp: {"hasTrustDialogAccepted": True}},
            "customApiKeyResponses": {"approved": ["fixture-key"]},
        }))
        console = worker.Console("resume-1256-" + uuid.uuid4().hex[:12])
        env = {
            "HOME": tmp, "PATH": "/usr/bin:/bin", "TERM": "xterm-256color",
            "ANTHROPIC_API_KEY": "fixture-key",
            "ANTHROPIC_BASE_URL": f"http://127.0.0.1:{provider.server_port}",
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1", "DISABLE_AUTOUPDATER": "1",
        }
        native = str(uuid.uuid4())
        transcript = worker.cmw.workspace_transcript(str(root / ".claude"), tmp, native)
        try:
            console.start([str(binary),'--permission-mode','plan','--session-id',native],tmp,env)
            console.ready(timeout=12)
            console.paste(original)
            assert first.wait(10), 'Original did not reach loopback provider'
            for _ in range(20):
                if transcript.exists() and original in transcript.read_text():
                    break
                time.sleep(.1)
            assert transcript.exists() and original in transcript.read_text()
            assert answer not in transcript.read_text()
            console.stop()
            main_before = sum(has_original and not has_fresh for has_original, has_fresh in requests)
            console.start([str(binary),'--permission-mode','plan','--resume',native],tmp,env)
            console.ready(timeout=12)
            before = len(requests)
            time.sleep(3)
            assert sum(has_original and not has_fresh for has_original, has_fresh in requests) == main_before, (
                "Resume retransmitted accepted original before any new input"
            )
            journal = worker.Journal(transcript)
            console.paste(fresh)
            assert subsequent.wait(10), 'Fresh input did not reach loopback'
            assert any(o and f for o,f in requests[before:]), 'Continuation omitted accepted native context'
            deadline = time.monotonic() + 8
            while time.monotonic() < deadline:
                if any(row.get("type") == "assistant" and row.get("sessionId") == native
                       and answer in worker.text_of(row) for row in journal.poll()):
                    break
                time.sleep(.2)
            else:
                raise AssertionError("No fresh assistant answer in the same native transcript")
            assert console.owned_server()
            print('PASS same-session resume keeps accepted unanswered context and does not submit it spontaneously')
        finally:
            console.stop()
            console.clear_stale_socket()
            provider.shutdown()
