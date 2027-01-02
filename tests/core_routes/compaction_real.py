#!/usr/bin/env python3
"""A compaction of the real harnesses (#1914), run by hand: our adapters, the
installed Claude Code and Codex, and a stand-in model on a local port, so that
nothing is billed and no account is used. The model fills its context with one
tool call; the harness compacts by itself; what the core gives back has to be,
whole, in the first request the model gets after that. Then a subagent, whose
compaction is none of the conversation's, and the production entry: asked by a
person and by another conversation, it has to get what directs it at that
moment, and again after a restart. Run it when a harness changes version.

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

LINES = 1600  # about the longest block of the core
LOST = '\n'.join(f'- human:1 wrote: line {n} of what was lost' for n in range(LINES))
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
        tool, used = None, 900
        if 'GO_WORK' in text and self.server.split and not done:
            tool = 'agent'
        elif not summary and not done and ('GO_WORK' in text or 'SUB_WORK' in text):
            tool, used = 'shell', FULL
            self.server.fills()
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
    elif harness == 'antigravity':
        # An account of nobody: what the bridge sends with it goes to the stand-in.
        token = home / '.gemini' / 'antigravity-cli' / 'antigravity-oauth-token'
        token.parent.mkdir(parents=True)
        token.touch(0o600)
        token.write_text(json.dumps({'token': {'access_token': 'none', 'expiry': '2099-01-01T00:00:00Z'}}))
        program, up = str(pathlib.Path(o.target).resolve() / 'daimon-agy-sdk-adapter'), f'http://127.0.0.1:{port}'
        args = ['daimon-agy-sdk-adapter', '--profile', 'sdk', '--native', program, '--native-arg', '--relay',
                '--native-arg', o.localharness, '--version-arg', '--relay-version', '--version-arg', o.localharness,
                '--option', f'upstream={up}', '--option', f'token-url={up}', '--option', 'user-agent=stand-in',
                '--option', f'model={model}', '--option', 'subagents=on']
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
                '--version-arg', str(between), '--version-arg', '--version',
                *(['--option', f'model={model}'] if model else [])]
    for name, value in env.items():
        args += ['--env', f'{name}={value}']
    return str(pathlib.Path(o.target).resolve() / args[0]), args[1:]


def in_one(messages):
    """The texts of these messages, without the titles of Claude's parts."""
    from direction_checks import joined
    found = []

    def texts(v):
        if isinstance(v, dict):
            found.extend([v['text']] if isinstance(v.get('text'), str) else [])
        for w in v.values() if isinstance(v, dict) else v if isinstance(v, list) else []:
            texts(w)
    for m in messages:
        texts(m if not isinstance(m.get('content'), str) else {'text': m['content']})
    return joined('\n'.join(found))


def journey(o, harness, model, commissioned):
    """The production entry whole, over the real harness. A person or another
    conversation asks for work; the goal, the role and the plan change while the
    turn runs, and what they are now is in the first request after the
    compaction. An entry that starts again gives the files as they are then."""
    sys.argv[1:] = [f'{o.target}/daimon-test-entry', f'{o.target}/daimon-reference-adapter']
    from direction_checks import (answered, answers, conversation, entries, heading, of_compactions,
                                  rules, running, sets_goal, wait, whole)
    from j_direct import Node

    with tempfile.TemporaryDirectory(prefix='core-journey-', dir=o.scratch) as tmp:
        root, failed = pathlib.Path(tmp), []
        server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Model)
        server.asked, server.split = [], False
        threading.Thread(target=server.serve_forever, daemon=True).start()
        with entries('codex', 'Alpha') as (role, north, plan, alpha):
            program, args = adapter(o, harness, model, root, server.server_port)
            profile = args[args.index('--profile') + 1]
            del args[args.index('--profile'):][:2]
            real = type('Real', (Node,), {
                'harness': harness, 'adapter': {'program': program, 'profile': profile, 'args': args},
                'more': {'direction': {'files': [str(role), str(north)], 'resume': [str(plan)]}}})
            beta = real(root / 'beta', alpha.bot, alpha.flag_path, 20, 'Beta')

            def given():
                return [d for d in beta.observe()['deliveries'] if d['kind'] == 'answer' and 'finished' in d['text']]

            def fills():
                role.write_text(rules('second'))
                north.write_text(heading('second'))
                plan.write_text('Step two')
                try:
                    if not commissioned:
                        sets_goal(beta, 'Ship the second stage')
                except Exception as e:  # noqa: BLE001 - told by the case, not by the server
                    failed.append(e)
            server.fills = fills
            try:
                # A longer request of another conversation is kept in a file.
                work = 'GO_WORK please ' + 'word ' * (200 if commissioned else 4000)
                if commissioned:
                    answered(alpha, 'Set it up')  # its seed is not in the question
                    alpha.say(work + '[fixture:consult=Beta]')
                    [back] = wait('the answer', lambda: answers(alpha, 'Beta') or answers(alpha, beta.key), 90)
                    assert 'finished' in back['text'], back['text']
                else:
                    beta.say(work)
                    wait('the answer', given, 90)
                assert not failed, failed
                [receipt] = of_compactions(beta)
                if not commissioned:
                    wait('its rest', lambda: not running(beta), 40)
                    before = len(server.asked)
                    role.write_text(rules('third'))
                    beta.restart()
                    beta.say('And now')
                    wait('the answer after the restart', lambda: len(given()) > 1, 90)
                    [again] = [a['text'] for a in server.asked[before:] if 'And now' in a['text']][:1]
                    assert again.rfind('Integrate, second version') < again.rfind('Integrate, third version, to the end') and 'started again' in again, again[-3000:]
                    last = conversation(beta)['restorations'][-1]
                    assert (last['cause'], last['route']) == ('restarted', 'next_prompt'), last
            except AssertionError as e:
                raise AssertionError(f'{e} {(beta.root / "entry.log").read_text()[-1500:]}') from e
            finally:
                beta.close()
                server.shutdown()
        after = [a['text'] for a in server.asked if not a['summary'] and 'SUMMARY_HERE' in a['text']]
        # Codex keeps its first messages through a compaction, the old text they had too: what is given back comes after it.
        assert after[0].rfind('first version') < after[0].rfind('second version'), after[0][-3000:]
        block = in_one([m for m in json.loads(after[0]) if 'to the end' in json.dumps(m) and 'second version' in json.dumps(m)])
        for file in (rules('second'), heading('second')):
            assert whole(block, file), ('not whole', file[:30], block[-3000:])
        for says in ('Step two', str(plan), 'This turn works on' if commissioned else 'Ship the second stage'):
            assert says in after[0], (says, after[0][-3000:])
        assert receipt['route'] == 'at_once' and [f['given'] for f in receipt['files']] == ['whole'] * 3, receipt
        assert receipt['bytes'] > 24_066 and not receipt.get('gaps'), receipt
        return f'the entry gave {receipt["bytes"]} bytes of now back, in the first request after the compaction' + (
            '' if commissioned else ', and the files again after a restart')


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
        send('prepare', turn='t1', inputs=[{
            'original': 'o', 'attempt': 'a', 'author': 'conversation:peer', 'kind': {'kind': 'text'},
            'text': 'GO_WORK please ' + 'word ' * 4000, 'attachments': []}])
        wait('prepared')
        send('commit', turn='t1')
        if not split:
            asked = wait('restore_request')
            before = len(server.asked)
            send('restore', request=asked['request'], continuity=LOST)
            taken = wait('restored')['bytes']
        assert wait('outcome')['result']['result'] == 'completed', seen[-1]
        after = [a['text'] for a in server.asked if not a['summary'] and a['sub'] == split and 'SUMMARY_HERE' in a['text']]
        assert after, [(a['summary'], a['sub'], a['text'][:80]) for a in server.asked]
        told = [e for e in seen if e['event'] in ('compacted', 'restore_request', 'restored')]
        if split:
            assert not told, told
            return 'a subagent compacted, and the conversation was told of none'
        assert all(f'line {n} of' in after[0] for n in range(LINES)), f'the first request after the compaction lacks it ({before} before, {len(after[0])} long)'
        assert [e['event'] for e in told] == ['compacted', 'restore_request', 'restored'], told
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
        for case in ('main', 'subagent', 'entry', 'commissioned'):
            try:
                print('PASS', harness, model, run(o, harness, model, case == 'subagent') if case in ('main', 'subagent')
                      else journey(o, harness, model, case == 'commissioned'), flush=True)
            except Exception as e:  # noqa: BLE001
                failed = True
                print('FAIL', harness, model, case, type(e).__name__, e, flush=True)
    sys.exit(failed)


if __name__ == '__main__':
    main()
