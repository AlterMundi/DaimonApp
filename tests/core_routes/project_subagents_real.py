#!/usr/bin/env python3
"""The subagents of the real harnesses have their conversation's project
(#1784), run by hand: the production entry, our adapters, the installed Claude
Code and Codex, and a stand-in model on a local port, so that nothing is billed
and no account is used. Asked about a project, the model starts a subagent in the background and ends
its turn; with no turn running, that subagent starts another; the first request
of each has to carry the project's guide, and no other's. With Claude, each of
them also has the being's identity and its own text before any word of Claude Code.
Run it when a harness changes version.

  python3 -B tests/core_routes/project_subagents_real.py TARGET_DIR \\
      [--claude EXECUTABLE --agent-sdk sdk.mjs] [--codex EXECUTABLE]
"""
import argparse
import http.server
import json
import pathlib
import sys
import tempfile
import threading
import time

import compaction_real

WORDS = {'main': 'GO_WORK', 'sub': 'SUB_WORK', 'nested': 'NESTED_WORK'}
WHO = 'I am Beta, and this is who I am.'
OWN = 'My own long story, whole. ' + 'I remember. ' * 6000 + 'Here it ends.'
STARTS = {'main': 'sub', 'sub': 'nested'}


class Model(compaction_real.Model):
    """The first request of each session is in `first`, by whose it is."""

    def do_POST(self):
        body, s = json.loads(self.rfile.read(int(self.headers.get('Content-Length') or 0)) or b'{}'), self.server
        text = json.dumps(body.get('messages') or body.get('input') or [])
        who = next((w for w, word in WORDS.items() if word in text), None)
        if 'count_tokens' in self.path or not who or not body.get('tools'):
            if '/messages' in self.path and 'count_tokens' not in self.path:
                return self.reply(self.claude(body, None, 900, False, 0))
            return self.out('application/json', b'{"input_tokens":1000}')
        with s.lock:
            begins = who not in s.first
            s.first.setdefault(who, text)
            s.system.setdefault(who, [b['text'] for b in body.get('system') or [] if isinstance(b, dict)])
            s.tools.setdefault(who, {t.get('name') for t in body['tools']})
            s.number += 1
            n = s.number
        if begins and who == 'sub':
            s.ended.wait(30)  # the turn that started it is over
        starts = STARTS.get(who) if begins else None
        face = self.claude if '/messages' in self.path else self.codex
        events = face(body, 'agent' if starts else None, 900, False, n)
        if starts and face == self.claude:
            events[2]['delta']['partial_json'] = json.dumps({
                'description': starts, 'prompt': f'{WORDS[starts]} do it', 'subagent_type': s.kinds[starts],
                'run_in_background': True})
        elif starts:
            events[1]['item']['arguments'] = json.dumps({
                'message': f'{WORDS[starts]} do it', 'task_name': starts, 'fork_turns': 'none'})
        self.reply(events)

    def reply(self, events):
        self.out('text/event-stream', ''.join(f'event: {e["type"]}\ndata: {json.dumps(e)}\n\n' for e in events).encode())


def nested(o, harness, model, kind=''):
    sys.argv[1:] = [f'{o.target}/daimon-test-entry', f'{o.target}/daimon-reference-adapter']
    from j_direct import Node, answers
    from project_checks import entries, given, running, wait
    server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Model)
    server.system, server.tools, server.kinds = {}, {}, {'sub': 'general-purpose', 'nested': kind}
    server.first, server.number, server.lock, server.ended = {}, 0, threading.Lock(), threading.Event()
    server.daemon_threads = True
    threading.Thread(target=server.serve_forever, daemon=True).start()
    with tempfile.TemporaryDirectory(prefix='core-subagents-', dir=o.scratch, ignore_cleanup_errors=True) as tmp, \
            entries(('Alpha', 'codex')) as (project, alpha):
        root = pathlib.Path(tmp)
        program, args = compaction_real.adapter(o, harness, model, root, server.server_port)
        profile = args[args.index('--profile') + 1]
        del args[args.index('--profile'):][:2]
        for name, text in (('identity.md', WHO), ('OWN-TEXT.md', OWN)):
            (root / name).write_text(text)
            (root / name).chmod(0o600)
        node = type('Real', (Node,), {
            'harness': harness, 'adapter': {'program': program, 'profile': profile, 'args': args},
            'more': {'standing_identity': str(root / 'identity.md')},
            'projects': {'projects_registry': str(project.list)}})(
                root / 'beta', alpha.bot, alpha.flag_path, 20, 'Beta')
        try:
            # Another conversation asks: a person is owed words before any tool.
            alpha.say('Set it up [fixture:reply=begun]')
            wait('its first turn', lambda: 'begun' in given(alpha) and not running(alpha), 40)
            alpha.say('GO_WORK please [fixture:consult=Beta,about=alpha-net]')
            [back] = wait('the answer', lambda: answers(alpha, 'Beta') or answers(alpha, node.key), 90)
            assert 'finished' in back['text'], back['text']
            wait('the end of its turn', lambda: not running(node), 30)
            assert 'nested' not in server.first
            server.ended.set()
            wait('the subagent of its subagent', lambda: 'nested' in server.first, 60)
            time.sleep(1)
        except AssertionError as e:
            raise AssertionError(f'{e}: {sorted(server.first)} {(node.root / "entry.log").read_text()[-1500:]}') from e
        finally:
            node.close()
            server.shutdown()
        for who, text in server.first.items():
            for says in ('Project alpha-net: current context', project.head(), 'docs/criteria/one.md', 'The first stage.'):
                assert says in text, (who, says, text[-4000:])
            assert 'beta-net' not in text, (who, text[-4000:])
        for who, system in server.system.items() if harness == 'claude' else ():
            whole = '\n'.join(system)
            assert f'{WHO}\n\n{OWN}' in whole, (who, [b[:200] for b in system])
            assert 'Claude Code' not in whole.split(WHO)[0], (who, whole[:400])
        if kind in ('Explore', 'Plan', 'web-fetch'):
            assert not {'Edit', 'Write', 'Agent', 'NotebookEdit'} & server.tools['nested'], server.tools['nested']
        return 'a subagent in the background, and the one it started with no turn running, had the guide'


def main():
    a = argparse.ArgumentParser()
    a.add_argument('target')
    for option in ('--claude', '--agent-sdk', '--codex', '--scratch'):
        a.add_argument(option)
    a.add_argument('--kinds', default='general-purpose,Explore,Plan,web-fetch,statusline-setup', help="Claude's, comma separated")
    o, failed = a.parse_args(), False
    claude = [('claude', 'claude-sonnet-5-5', kind) for kind in o.kinds.split(',')]
    for harness, *how in (*claude, ('codex', '')):
        if not getattr(o, harness):
            continue
        try:
            print('PASS', harness, *how[1:], nested(o, harness, *how), flush=True)
        except Exception as e:  # noqa: BLE001
            failed = True
            print('FAIL', harness, type(e).__name__, e, flush=True)
    sys.exit(failed)


if __name__ == '__main__':
    main()
