#!/usr/bin/env python3
"""A compaction of the real harnesses (#1914), run by hand: our adapters, the
installed Claude Code and Codex, and a stand-in model on a local port, so that
nothing is billed and no account is used. The model fills its context with one
tool call; the harness compacts by itself; what the core gives back has to be,
whole, in the first request the model gets after that. Then the same for a
subagent, which has to get its project, and for a commissioned conversation
of the production entry, which has to get what directs it at that moment. Run it when a harness changes version.

  python3 -B tests/core_routes/compaction_real.py TARGET_DIR \\
      [--claude EXECUTABLE --agent-sdk sdk.mjs] [--codex EXECUTABLE]
"""
import argparse
import http.server
import json
import os
import pathlib
import queue
import shutil
import subprocess
import sys
import tempfile
import threading
import time

from routes import BRIDGE

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / 'core_journeys'))
import harness as _  # noqa: E402,F401  (it runs this file again, in a scope of its own)

LOST = '\n'.join(f'- human:1 wrote: line {n} of what was lost' for n in range(330))
PROJECT = {'id': 'alpha', 'revision': 'r2', 'status': 'Guide at revision r2, which its origin has now.',
           'brief': 'Its criteria. ' * 600 + 'BRIEF_END'}
FULL = 250_000

# Codex takes no other provider from us (#1633): this one stands between.
FILTER = '''import subprocess, sys
p = subprocess.Popen([{codex!r}] + [a.replace('="chatgpt"', '="api"') for a in sys.argv[1:]], stdin=subprocess.PIPE, text=True)
for line in sys.stdin:
    p.stdin.write(line.replace('"modelProvider":"openai"', '"modelProvider":"standin"'))
    p.stdin.flush()
p.stdin.close()
p.wait()
'''


class Model(http.server.BaseHTTPRequestHandler):
    """Every request it got is in `asked`."""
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
        self.out('application/json', b'{"data":[],"models":[]}')

    do_HEAD = do_GET

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers.get('Content-Length') or 0)) or b'{}')
        messages = body.get('messages') or body.get('input') or []
        text, last = json.dumps(messages), json.dumps(messages[-4:])
        if 'count_tokens' in self.path or not messages or not isinstance(messages, list):
            return self.out('application/json', b'{"input_tokens":1000}')
        summary = 'CONTEXT CHECKPOINT COMPACTION' in last or 'create a detailed summary' in last.lower() \
            or 'Respond with TEXT ONLY' in last
        self.server.asked.append({'text': text, 'summary': summary, 'sub': self.server.split and 'GO_WORK' not in text})
        results = '"type": "tool_result"' in text
        if results and not summary and 'SUMMARY_HERE' not in text and ('GO_WORK' in text) != self.server.split:
            # Claude waits for this word before it compacts with its newer
            # models; with the older ones it compacts before it asks.
            self.server.asked.pop()
            return self.out('application/json', json.dumps({'type': 'error', 'error': {
                'type': 'invalid_request_error', 'message': 'prompt is too long: 250000 tokens > 200000 maximum'}}).encode(), 400)
        done = '"type": "tool_result"' in text or '"type": "function_call_output"' in text or 'SUMMARY_HERE' in text
        steps = sum('SUB_WORK' in a['text'] and not a['summary'] for a in self.server.asked)
        tool, used = None, 900
        if 'GO_WORK' in text and self.server.split and not done:
            tool = 'agent'
        elif not summary and not done and ('GO_WORK' in text or 'SUB_WORK' in text):
            tool, used = 'shell', FULL
            self.server.fills()
        elif '/responses' in self.path and not summary and self.server.split and 'GO_WORK' not in text and 'SUMMARY_HERE' in text and steps < 6:
            tool = 'shell'  # a subagent of Codex reads it one step later
        elif 'GO_WORK' in text and self.server.split:
            time.sleep(6)  # its subagent is at work
        events = (self.claude if '/messages' in self.path else self.codex)(body, tool, used, summary, len(self.server.asked))
        self.out('text/event-stream', ''.join(f'event: {e["type"]}\ndata: {json.dumps(e)}\n\n' for e in events).encode())

    @staticmethod
    def claude(body, tool, used, summary, n):
        names = [t.get('name') for t in body.get('tools') or []]
        if tool:
            name = 'Bash' if tool == 'shell' else 'Agent' if 'Agent' in names else 'Task'
            given = {'command': 'echo one', 'description': 'x'} if tool == 'shell' else {
                'description': 'work', 'prompt': 'SUB_WORK do it ' + 'word ' * 4000, 'subagent_type': 'general-purpose',
                'run_in_background': False}
            block, stop = {'type': 'tool_use', 'id': f'toolu_{n}', 'name': name, 'input': {}}, 'tool_use'
            delta = {'type': 'input_json_delta', 'partial_json': json.dumps(given)}
        else:
            block, stop = {'type': 'text', 'text': ''}, 'end_turn'
            delta = {'type': 'text_delta', 'text': '<summary>SUMMARY_HERE</summary>' if summary else 'finished'}
        usage = {'input_tokens': min(used, 195_000), 'output_tokens': 5, 'cache_creation_input_tokens': 0, 'cache_read_input_tokens': 0}
        return [{'type': 'message_start', 'message': {
                    'id': f'msg_{n}', 'type': 'message', 'role': 'assistant', 'model': body.get('model'), 'content': [],
                    'stop_reason': None, 'stop_sequence': None, 'usage': usage}},
                {'type': 'content_block_start', 'index': 0, 'content_block': block},
                {'type': 'content_block_delta', 'index': 0, 'delta': delta}, {'type': 'content_block_stop', 'index': 0},
                {'type': 'message_delta', 'delta': {'stop_reason': stop, 'stop_sequence': None}, 'usage': {'output_tokens': 5}},
                {'type': 'message_stop'}]

    @staticmethod
    def codex(body, tool, used, summary, n):
        tools = [(t.get('name') if t.get('type') == 'namespace' else None, u.get('name'))
                 for t in body.get('tools') or [] for u in (t.get('tools') or [t])]
        if tool:
            named = ('spawn_agent',) if tool == 'agent' else ('exec_command', 'shell_command', 'shell')
            space, name = next(t for t in tools if t[1] in named)
            given = {'spawn_agent': {'message': 'SUB_WORK do it', 'task_name': 'probe', 'fork_turns': 'none'},
                     'exec_command': {'cmd': 'echo one'}, 'shell_command': {'command': 'echo one'}}.get(name, {'command': ['echo', 'one']})
            item = {'type': 'function_call', 'id': f'fc_{n}', 'call_id': f'c{n}', 'name': name, 'arguments': json.dumps(given),
                    **({'namespace': space} if space else {})}
        else:
            item = {'type': 'message', 'id': f'm_{n}', 'role': 'assistant', 'content': [
                {'type': 'output_text', 'text': 'SUMMARY_HERE' if summary else 'finished', 'annotations': []}]}
        usage = {'input_tokens': used, 'input_tokens_details': {'cached_tokens': 0}, 'output_tokens': 5,
                 'output_tokens_details': {'reasoning_tokens': 0}, 'total_tokens': used + 5}
        return [{'type': 'response.created', 'response': {'id': f'r{n}'}},
                {'type': 'response.output_item.done', 'output_index': 0, 'item': item},
                {'type': 'response.completed', 'response': {'id': f'r{n}', 'usage': usage}}]


def adapter(o, harness, model, root, port):
    """Our adapter over the real harness and the stand-in: program, arguments."""
    home = root / 'home'
    home.mkdir()
    env = {'HOME': home, 'PATH': os.environ['PATH']}
    if harness == 'claude':
        env |= {'CLAUDE_CONFIG_DIR': home, 'ANTHROPIC_BASE_URL': f'http://127.0.0.1:{port}', 'ANTHROPIC_API_KEY': 'none',
                'CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC': '1', 'DISABLE_AUTOUPDATER': '1',
                'CLAUDE_CODE_AUTO_COMPACT_WINDOW': '200000', 'CLAUDE_AUTOCOMPACT_PCT_OVERRIDE': '20'}
        args = ['daimon-claude-adapter', '--profile', 'agent-sdk', '--native', shutil.which('node'), '--native-arg', BRIDGE,
                '--version-arg', BRIDGE, '--version-arg', '--version', '--version-arg', '--claude-executable',
                '--version-arg', o.claude, '--option', f'agent-sdk={o.agent_sdk}', '--option', f'claude={o.claude}',
                '--option', f'model={model}']
    else:
        env['CODEX_HOME'] = home
        between = root / 'between.py'
        between.write_text(FILTER.format(codex=o.codex))
        (home / 'config.toml').write_text(
            f'model = "gpt-5.4"\nmodel_auto_compact_token_limit = 200000\n[model_providers.standin]\nname = "standin"\n'
            f'base_url = "http://127.0.0.1:{port}/v1"\nwire_api = "responses"\nrequires_openai_auth = false\n'
            '[features]\nmulti_agent = true\n')
        args = ['daimon-codex-adapter', '--profile', 'app-server', '--native', sys.executable,
                '--native-arg', str(between), '--native-arg', 'app-server',
                '--version-arg', str(between), '--version-arg', '--version']
    for name, value in env.items():
        args += ['--env', f'{name}={value}']
    return str(pathlib.Path(o.target).resolve() / args[0]), args[1:]


def journey(o, harness, model):
    """The production entry whole, over the real harness: another conversation
    asks for work about a project, the role and the guide change while the turn
    runs, and what they are now is in the first request after the compaction."""
    sys.argv[1:] = [f'{o.target}/daimon-test-entry', f'{o.target}/daimon-reference-adapter']
    from project_checks import CRITERION, entries, wait
    from j_direct import Node, answers

    with tempfile.TemporaryDirectory(prefix='core-journey-', dir=o.scratch) as tmp:
        root = pathlib.Path(tmp)
        role, plan = root / 'ROLE.md', root / 'PLAN.md'
        role.write_text('Integrate, first version.')
        plan.write_text('Step two')
        server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Model)
        server.asked, server.split = [], False
        threading.Thread(target=server.serve_forever, daemon=True).start()
        with entries(('Alpha', 'codex')) as (project, alpha):
            def fills():
                role.write_text('Integrate, second version.')
                project.write({'NORTE.md': '# Map\n\nAnother way.\n'})
            server.fills = fills
            program, args = adapter(o, harness, model, root, server.server_port)
            profile = args[args.index('--profile') + 1]
            del args[args.index('--profile'):][:2]
            real = type('Real', (Node,), {
                'harness': harness, 'adapter': {'program': program, 'profile': profile, 'args': args},
                'more': {'projects_registry': str(project.list), 'direction': {'role': str(role), 'resume': [str(plan)]}}})
            beta = real(root / 'beta', alpha.bot, alpha.flag_path, 20, 'Beta')
            try:
                alpha.say('GO_WORK please ' + 'word ' * 4000 + '[fixture:consult=Beta,about=alpha-net]')
                [back] = wait('the answer', lambda: answers(alpha, 'Beta') or answers(alpha, beta.key), 90)
                assert 'finished' in back['text'], back['text']
                [receipt] = beta.observe()['conversations'][0]['restorations']
            except AssertionError as e:
                raise AssertionError(f'{e} {(beta.root / "entry.log").read_text()[-1500:]}') from e
            finally:
                beta.close()
                server.shutdown()
            head = project.head()
        before = [a['text'] for a in server.asked if not a['summary'] and 'SUMMARY_HERE' not in a['text']]
        after = [a['text'] for a in server.asked if not a['summary'] and 'SUMMARY_HERE' in a['text']]
        assert CRITERION in before[0], before[0][-3000:]
        # Codex keeps the prompt through its compaction, so the old text too: what is given back comes after it.
        assert after[0].rfind('first version') < after[0].rfind('second version'), after[0][-3000:]
        for says in ('Integrate, second version.', str(plan), 'This turn works on', f'Guide at revision {head}'):
            assert says in after[0], (says, after[0][-3000:])
        assert receipt['route'] == 'at_once' and receipt['project']['revision'] == head, receipt
        return f'the entry gave {receipt["bytes"]} bytes of now back, in the first request after the compaction'


def run(o, harness, model, split):
    root = pathlib.Path(tempfile.mkdtemp(prefix='core-compaction-', dir=o.scratch))
    server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Model)
    server.asked, server.split, server.fills = [], split, lambda: None
    threading.Thread(target=server.serve_forever, daemon=True).start()
    (root / 'ws').mkdir()
    program, args = adapter(o, harness, model, root, server.server_port)
    p = subprocess.Popen([program, '--harness', harness, '--state-dir', str(root / 'state'), *args], text=True,
                         stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=open(root / 'err', 'w'))
    events, seen = queue.Queue(), []
    threading.Thread(target=lambda: [events.put(json.loads(x)) for x in p.stdout], daemon=True).start()

    def send(op, **more):
        p.stdin.write(json.dumps({'op': op, **more}) + '\n')
        p.stdin.flush()

    def wait(event, limit=90):
        end = time.time() + limit
        while time.time() < end:
            try:
                seen.append(events.get(timeout=0.2))
            except queue.Empty:
                continue
            if seen[-1]['event'] == event:
                return seen[-1]
        raise AssertionError(f'no {event}: {[e["event"] for e in seen]} {(root / "err").read_text()[-1500:]}')

    try:
        send('open', session='s~1', conversation='c', workspace=str(root / 'ws'), identity='k@body', native_session=None,
             seed=None, config={'routes': [], 'placeholders': []}, recovering=[])
        wait('opened')
        send('prepare', turn='t1', project=PROJECT, inputs=[{
            'original': 'o', 'attempt': 'a', 'author': 'conversation:peer', 'kind': {'kind': 'text'},
            'text': 'GO_WORK please ' + 'word ' * 4000, 'attachments': []}])
        wait('prepared')
        send('commit', turn='t1')
        if split:
            asked = wait('restore_request')
            assert asked.get('subagent_of') == 'alpha', asked
            send('restore', request=asked['request'], project={**PROJECT, 'revision': 'r3', 'brief': PROJECT['brief'] + ' AS_IT_IS_NOW'})
        else:
            asked = wait('restore_request')
            before = len(server.asked)
            send('restore', request=asked['request'], continuity=LOST, project=PROJECT)
            taken = wait('restored')['bytes']
        assert wait('outcome')['result']['result'] == 'completed', seen[-1]
        after = [a['text'] for a in server.asked if not a['summary'] and a['sub'] == split and 'SUMMARY_HERE' in a['text']]
        assert after, [(a['summary'], a['sub'], a['text'][:80]) for a in server.asked]
        has = [('BRIEF_END' + ' AS_IT_IS_NOW' * split in t) and (split or all(f'line {n} of' in t for n in range(330))) for t in after]
        if split:
            assert True in has[:2], f'its project did not come back: {has}'
            return f'a subagent has its project in request {has.index(True) + 1} after its compaction'
        assert has[0], f'the first request after the compaction lacks it ({before} before, {len(after[0])} long)'
        told = [e for e in seen if e['event'] == 'compacted']
        assert len(told) == 1, told
        return f'{taken} bytes, whole, in the first request after the compaction'
    finally:
        p.stdin.close()
        try:
            p.wait(10)
        except subprocess.TimeoutExpired:
            p.kill()
        server.shutdown()
        if o.scratch:
            (pathlib.Path(o.scratch) / f'{harness}-{model[:3]}-{split}.json').write_text(json.dumps(
                {'asked': server.asked, 'seen': seen, 'stderr': (root / 'err').read_text()}))
        shutil.rmtree(root, ignore_errors=True)


def main():
    a = argparse.ArgumentParser()
    a.add_argument('target')
    a.add_argument('--claude')
    a.add_argument('--agent-sdk')
    a.add_argument('--codex')
    a.add_argument('--scratch')
    o, failed = a.parse_args(), False
    routes = [('claude', 'claude-sonnet-5-5'), ('claude', 'pin:claude-sonnet-4-5'), ('codex', '')]
    for harness, model in [r for r in routes if getattr(o, r[0])]:
        for split in (False, True, None):
            try:
                print('PASS', harness, model, journey(o, harness, model) if split is None else run(o, harness, model, split), flush=True)
            except Exception as e:  # noqa: BLE001
                failed = True
                print('FAIL', harness, model, {None: 'entry', True: 'subagent', False: 'main'}[split], type(e).__name__, e, flush=True)
    sys.exit(failed)


if __name__ == '__main__':
    main()
