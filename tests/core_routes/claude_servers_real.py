#!/usr/bin/env python3
"""Whether the installed Claude Code still does with slow MCP servers what the
adapter asks of it (`waits` in adapters/claude-contract/src/sdk.rs), by two
variables that Claude does not document for this. Run by hand when Claude
changes version, with claude_tasks_real.py. A stand-in model on a local port
answers: nothing is billed, and no account is used. Takes 45 seconds.

hold    a prompt does not wait for a server that is still connecting.
time    one that needs 40 seconds connects, started once, in that process.

usage: claude_servers_real.py CLAUDE_EXECUTABLE
"""
import http.server
import json
import os
import pathlib
import re
import subprocess
import sys
import tempfile
import threading
import time

from claude_tasks_real import text

ADAPTER = pathlib.Path(__file__).resolve().parents[2] / 'adapters/claude-contract/src'
SLOW = 40
SERVER = '''
import json, sys, time
open(sys.argv[1], 'a').write('started\\n')
for line in sys.stdin:
    m = json.loads(line)
    if m.get('method') == 'initialize':
        time.sleep(float(sys.argv[2]))
        said = {'protocolVersion': m['params']['protocolVersion'], 'capabilities': {'tools': {}}, 'serverInfo': {'name': 'notes', 'version': '1'}}
    else:
        said = {'tools': [{'name': 'read_note', 'inputSchema': {'type': 'object'}}]}
    if 'id' in m:
        print(json.dumps({'jsonrpc': '2.0', 'id': m['id'], 'result': said}), flush=True)
'''


def asked_of_claude():
    """The variables as the adapter sets them."""
    source = (ADAPTER / 'sdk.rs').read_text()
    [hold] = re.findall(r'"CLAUDE_CODE_MCP_STARTUP_WAIT_MS", "(\d+)"', source)
    assert '"MCP_TIMEOUT", trial::START.as_millis()' in source, 'the adapter sets another MCP_TIMEOUT'
    [start] = re.findall(r'const START: Duration = Duration::from_secs\((\d+)\)', (ADAPTER / 'trial.rs').read_text())
    return {'CLAUDE_CODE_MCP_STARTUP_WAIT_MS': hold, 'MCP_TIMEOUT': start + '000'}


class Model(http.server.BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'

    def log_message(self, *_):
        pass

    def out(self, kind, body):
        self.send_response(200)
        self.send_header('Content-Type', kind)
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        self.out('application/json', b'{"data":[]}')

    do_HEAD = do_GET

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers.get('Content-Length') or 0)) or b'{}')
        if 'count_tokens' in self.path:
            return self.out('application/json', b'{"input_tokens":10}')
        if body.get('tools'):
            has = any(t.get('name') == 'mcp__notes__read_note' for t in body['tools'])
            self.server.asked.append((time.time() - self.server.began, has))
        block, delta = text('noted')
        events = [
            {'type': 'message_start', 'message': {
                'id': 'msg_1', 'type': 'message', 'role': 'assistant', 'model': body.get('model'), 'content': [],
                'stop_reason': None, 'stop_sequence': None, 'usage': {'input_tokens': 9, 'output_tokens': 1}}},
            {'type': 'content_block_start', 'index': 0, 'content_block': block},
            {'type': 'content_block_delta', 'index': 0, 'delta': delta}, {'type': 'content_block_stop', 'index': 0},
            {'type': 'message_delta', 'delta': {'stop_reason': 'end_turn', 'stop_sequence': None}, 'usage': {'output_tokens': 5}},
            {'type': 'message_stop'}]
        self.out('text/event-stream', ''.join(f'event: {e["type"]}\ndata: {json.dumps(e)}\n\n' for e in events).encode())


def main():
    claude, wrong = sys.argv[1], []
    server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Model)
    server.asked, server.began, server.daemon_threads = [], time.time(), True
    threading.Thread(target=server.serve_forever, daemon=True).start()
    with tempfile.TemporaryDirectory(prefix='claude-servers-', ignore_cleanup_errors=True) as home:
        mark = pathlib.Path(home) / 'mark'
        servers = {'mcpServers': {'notes': {'type': 'stdio', 'command': sys.executable, 'args': ['-c', SERVER, str(mark), str(SLOW)]}}}
        p = subprocess.Popen(
            [claude, '-p', '--input-format', 'stream-json', '--output-format', 'stream-json', '--verbose', '--model',
             'claude-sonnet-5-5', '--permission-mode', 'bypassPermissions', '--strict-mcp-config', '--mcp-config', json.dumps(servers)],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, cwd=home, env={
                'HOME': home, 'CLAUDE_CONFIG_DIR': f'{home}/config', 'PATH': os.environ['PATH'], 'ANTHROPIC_API_KEY': 'none',
                'ANTHROPIC_BASE_URL': f'http://127.0.0.1:{server.server_port}', 'DISABLE_AUTOUPDATER': '1',
                'CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC': '1', 'ENABLE_TOOL_SEARCH': 'false', **asked_of_claude()})
        limit = threading.Timer(120, p.kill)
        limit.start()

        def turn():
            """The seconds a prompt waited, and whether its turn had the tool."""
            at, n = time.time() - server.began, len(server.asked)
            p.stdin.write(json.dumps({'type': 'user', 'message': {'role': 'user', 'content': 'Go on'}}) + '\n')
            p.stdin.flush()
            if not any(json.loads(line)['type'] == 'result' for line in p.stdout):
                raise SystemExit('Claude ended, or took two minutes')
            when, has = server.asked[n]
            return when - at, has
        held, has = turn()
        if held > 10 or has:
            wrong.append(f'hold: the first prompt waited {held:.0f} s for a server that connects (CLAUDE_CODE_MCP_STARTUP_WAIT_MS)')
        time.sleep(max(0, server.began + SLOW + 3 - time.time()))
        held, has = turn()
        starts = mark.read_text().count('started')
        if not has or starts != 1:
            wrong.append(f'time: after {SLOW + 3} s its tool is {"there" if has else "missing"}, and it was started {starts} times (MCP_TIMEOUT)')
        limit.cancel()
        p.kill()
        p.wait()
    server.shutdown()
    if wrong:
        raise SystemExit('\n'.join(wrong))
    print('PASS a slow MCP server holds no prompt, and connects late')


if __name__ == '__main__':
    main()
