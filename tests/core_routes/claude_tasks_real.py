#!/usr/bin/env python3
"""What the installed Claude Code says of the tasks of a subagent (#1951,
#1961), against the recorded sample that the adapter's unit tests read. Run by
hand when Claude changes version. A stand-in model on a local port answers:
nothing is billed, and no account is used.

waits   a subagent ends before the command it left; Claude resumes it.
fails   it fails before that.
inside  it runs inside a tool call, and its command is ended with it.

usage: claude_tasks_real.py CLAUDE_EXECUTABLE [--write]
"""
import difflib
import http.server
import json
import os
import pathlib
import re
import subprocess
import sys
import tempfile
import threading

SAMPLE = pathlib.Path(__file__).resolve().parents[2] / 'adapters/claude-contract/tests/samples/claude-tasks.json'
TASKS = ('task_started', 'task_notification', 'background_tasks_changed')
VARIES = {'uuid', 'run_id', 'session_id', 'written_at', 'report_message_uuids'}  # and no part of what is read


def tool(ident, name, **given):
    return {'type': 'tool_use', 'id': ident, 'name': name}, {'type': 'input_json_delta', 'partial_json': json.dumps(given)}


def text(said):
    return {'type': 'text', 'text': ''}, {'type': 'text_delta', 'text': said}


class Model(http.server.BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'

    def log_message(self, *_):
        pass

    def out(self, kind, body, status=200):
        self.send_response(status)
        self.send_header('Content-Type', kind)
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        self.out('application/json', b'{"data":[]}')

    do_HEAD = do_GET

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers.get('Content-Length') or 0)) or b'{}')
        said, s = json.dumps(body.get('messages') or []), self.server
        if 'count_tokens' in self.path:
            return self.out('application/json', b'{"input_tokens":10}')
        who = None if not body.get('tools') else 'main' if 'GO_WORK' in said else 'sub'
        with s.lock:
            s.asked[who] = n = s.asked.get(who, 0) + 1
            s.asked['all'] = number = s.asked.get('all', 0) + 1
        block, delta = text(f'{who} {n}')
        if who == 'main' and n == 1:
            block, delta = tool('toolu_agent', 'Agent', description='sub work', prompt='SUB_WORK do it',
                                subagent_type='general-purpose', run_in_background=s.case != 'inside')
        elif who == 'sub' and n == 1:
            block, delta = tool('toolu_command', 'Bash', command='sleep 2\necho the end', run_in_background=True)
        elif who == 'sub' and s.case == 'fails':
            return self.out('application/json', b'{"type":"error","error":{"type":"invalid_request_error","message":"broken"}}', 400)
        self.says(body, number, (block, delta))

    def says(self, body, number, *blocks):
        """The model's message, streamed: each block with its only delta."""
        stop = 'tool_use' if any(b['type'] == 'tool_use' for b, _ in blocks) else 'end_turn'
        events = [
            {'type': 'message_start', 'message': {
                'id': f'msg_{number}', 'type': 'message', 'role': 'assistant', 'model': body.get('model'), 'content': [],
                'stop_reason': None, 'stop_sequence': None, 'usage': {'input_tokens': 9, 'output_tokens': 1}}},
            *[e for i, (block, delta) in enumerate(blocks) for e in (
                {'type': 'content_block_start', 'index': i, 'content_block': {**block, **({'input': {}} if block['type'] == 'tool_use' else {})}},
                {'type': 'content_block_delta', 'index': i, 'delta': delta}, {'type': 'content_block_stop', 'index': i})],
            {'type': 'message_delta', 'delta': {'stop_reason': stop, 'stop_sequence': None}, 'usage': {'output_tokens': 5}},
            {'type': 'message_stop'}]
        self.out('text/event-stream', ''.join(f'event: {e["type"]}\ndata: {json.dumps(e)}\n\n' for e in events).encode())


def same(v, names):
    """Without what differs between two runs."""
    if isinstance(v, dict):
        return {k: same(x, names) for k, x in v.items() if k not in VARIES}
    if isinstance(v, list):
        return [same(x, names) for x in v]
    if isinstance(v, str):
        for real, name in names.items():
            v = v.replace(real, name)
        v = re.sub(r'/[^\s<"]*/tasks/', '/tmp/tasks/', v)
        return re.sub(r'(<(\w+)>)\d+(</\2>)', r'\g<1>0\3', v)
    return 0 if isinstance(v, (int, float)) and not isinstance(v, bool) else v


def record(claude, case):
    server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Model)
    server.case, server.asked, server.lock, server.daemon_threads = case, {}, threading.Lock(), True
    threading.Thread(target=server.serve_forever, daemon=True).start()
    frames, names = [], {}
    with tempfile.TemporaryDirectory(prefix='claude-tasks-', ignore_cleanup_errors=True) as home:
        p = subprocess.Popen(
            [claude, '-p', '--input-format', 'stream-json', '--output-format', 'stream-json', '--verbose', '--model',
             'claude-sonnet-5-5', '--permission-mode', 'bypassPermissions'],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, cwd=home, env={
                'HOME': home, 'CLAUDE_CONFIG_DIR': f'{home}/config', 'PATH': os.environ['PATH'], 'ANTHROPIC_API_KEY': 'none',
                'ANTHROPIC_BASE_URL': f'http://127.0.0.1:{server.server_port}', 'DISABLE_AUTOUPDATER': '1',
                'CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC': '1'})

        def send(**frame):
            p.stdin.write(json.dumps(frame) + '\n')
            p.stdin.flush()

        limit = threading.Timer(60, p.kill)
        limit.start()
        send(type='control_request', request_id='init', request={
            'subtype': 'initialize', 'hooks': {'UserPromptSubmit': [{'hookCallbackIds': ['prompt']}]}})
        send(type='user', message={'role': 'user', 'content': 'GO_WORK'})
        # The turns each case has, and the last thing it says of its tasks.
        turns, over = {'waits': 3, 'fails': 2, 'inside': 1}[case], False
        for line in p.stdout:
            v = json.loads(line)
            if v['type'] == 'control_request':
                prompt = v['request'].get('input', {}).get('prompt', '')
                if '<task-notification>' in prompt:
                    frames.append({'prompt': prompt})
                send(type='control_response', response={'subtype': 'success', 'request_id': v['request_id'], 'response': {}})
            elif v.get('subtype') in TASKS:
                frames.append(v)
                if v['subtype'] == 'task_started':
                    names.setdefault(v['task_id'], 'command' if v['task_type'] == 'local_bash' else 'agent')
                if 'tasks' in v:
                    over = not v['tasks'] and not v.get('waiting_task_ids')
            turns -= v['type'] == 'result'
            if turns <= 0 and over:
                break
        else:
            raise SystemExit(f'{case}: Claude ended, or took a minute, before its tasks did')
        limit.cancel()
        p.kill()
        p.wait()
    server.shutdown()
    return [same(f, names) for f in frames]


def main():
    claude = sys.argv[1]
    version = subprocess.run([claude, '--version'], capture_output=True, text=True, check=True).stdout.split()[0]
    now = {'claude': version, 'cases': {case: record(claude, case) for case in ('waits', 'fails', 'inside')}}
    if '--write' in sys.argv:
        SAMPLE.parent.mkdir(exist_ok=True)
        SAMPLE.write_text(json.dumps(now, indent=1, sort_keys=True, ensure_ascii=False) + '\n')
        return print(f'recorded {version}')
    kept = json.loads(SAMPLE.read_text())
    lines = [json.dumps(x['cases'], indent=1, sort_keys=True, ensure_ascii=False).splitlines() for x in (kept, now)]
    if diff := list(difflib.unified_diff(*lines, kept['claude'], version, lineterm='', n=4)):
        print('\n'.join(diff))
        raise SystemExit(f'Claude {version} does not say what {kept["claude"]} said')
    print(f'PASS Claude {version} says what the sample of {kept["claude"]} says')


if __name__ == '__main__':
    main()
