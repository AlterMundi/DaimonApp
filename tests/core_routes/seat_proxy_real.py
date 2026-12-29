#!/usr/bin/env python3
"""The installed Claude Code through the seat proxy's own program, on the
production entry, by hand: what the simulated Claude cannot show. The proxy,
its pool, its seats and the provider behind it are made here, in a network of
its own with no way out: no account is used, nothing is billed, and the seat
proxy of this host is not touched.

1  a person's turn counts as theirs, and what comes by itself does not.
2  no seat has quota: the person is told at once, with the reset, and answered
   once later, also with the core started again between. The model reads that
   the copy above is the refusal's, and no interrupt that nobody asked for.
3  nobody behind the socket: the message is kept, and answered once.
4  the proxy is started again between turns, and in the middle of one.
5  after a tool ran, two seats are overloaded and the third has no quota: Claude
   asks again by itself, the turn is finished and the tool ran once. So with
   three that are overloaded.
6  a call that asks never to be moved reaches one seat, also when Claude Code
   sends it again by itself; one that does not ask reaches the next.
7  the proxy's own cap of the day is used up: told at once, until midnight, and
   neither Claude nor the topic says that the plan ran out.

usage: seat_proxy_real.py BIN CLAUDE_EXECUTABLE AGENT_SDK_MODULE
"""
import io
import json
import os
import pathlib
import shutil
import subprocess
import sys
import threading
import time

if len(sys.argv) != 4:
    sys.exit(__doc__)
if os.environ.get('SEAT_PROXY_REAL') != os.readlink('/proc/self/ns/net'):
    # Alone in its network, as the same user: nothing here can leave the host.
    shell = 'ip link set lo up && SEAT_PROXY_REAL=$(readlink /proc/self/ns/net) exec "$@"'
    os.execvp('unshare', ['unshare', '--map-current-user', '--keep-caps', '--net', 'sh', '-c', shell, 'sh', *[sys.executable, '-B', *sys.argv]])
target, claude, module = (str(pathlib.Path(a).resolve()) for a in sys.argv[1:])
sys.argv[1:] = [f'{target}/daimon-test-entry', f'{target}/daimon-reference-adapter']
os.environ.setdefault('CORE_JOURNEY_WAIT_SCALE', '3')
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
from claude_tasks_real import Model, text, tool  # noqa: E402
from pool_checks import far  # noqa: E402
from routes import BRIDGE  # noqa: E402
from topic_rows import far_topic, refused_and_kept, settled, wait  # noqa: E402

Provider = far().Provider


class Answers(Model):
    """The model answers each prompt with a line of its own; `limited` seats
    are refused as the false provider of the proxy's tests does. `at` is
    called with a request before it is answered."""
    at, count, lock = None, 0, threading.Lock()
    first, tried = None, []  # `first` is called with the seat of the next request, before anything

    def do_POST(self):
        raw = self.rfile.read(int(self.headers.get('Content-Length') or 0))
        self.rfile = io.BytesIO(raw)
        Answers.tried.append((self.headers.get('authorization'), raw))
        if Answers.first:
            Answers.first(self.headers.get('authorization'))
        if self.headers.get('authorization') in Provider.limited | Provider.transient:
            return Provider.do_POST(self)
        Provider.seen.append({'auth': self.headers.get('authorization'), 'body': raw, 'path': self.path})
        with Answers.lock:
            Answers.count += 1
            number = Answers.count
            at, Answers.at = Answers.at, None
        if at:
            at()
        body, said = json.loads(raw), [text(f'Answer number {number}')]
        if b'Use the tool' in raw and not results(body):
            said.append(tool(f'toolu_{number}', 'Bash', command='echo TOOL-DID-RUN | tee -a "$HOME/ran"'))
        self.says(body, number, *said)


def results(body):
    """What the tools gave since the last message that somebody wrote."""
    last = body['messages'][-1]['content'] if body['messages'][-1]['role'] == 'user' else body['messages'][-2]['content']
    return [b for b in last if isinstance(b, dict) and b['type'] == 'tool_result']


def args(root):
    state = root / 'claude'
    state.mkdir()
    env = [f'HOME={root}', f'CLAUDE_CONFIG_DIR={state}', 'PATH=/usr/bin:/bin', 'DISABLE_AUTOUPDATER=1', 'CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1']
    return ['--native', shutil.which('node'), '--native-arg', BRIDGE, '--version-arg', BRIDGE, '--version-arg', '--version',
            '--version-arg', '--claude-executable', '--version-arg', claude,
            *[a for o in (f'agent-sdk={module}', f'claude={claude}', 'model=claude-sonnet-5-5') for a in ('--option', o)],
            *[a for e in env for a in ('--env', e)]]


def once(p, x, what, since):
    """Answered, and given to the model in one turn that counted as the person's."""
    wait(f'the answer to {what}', lambda: settled(x, what), 60)
    [original] = [o for o in x.observe()['originals'] if what in o['text']]
    assert original['answers'] == 1 and not x.texts('cannot confirm'), original
    human_at, turns = p.counted()
    assert human_at and human_at >= int(since) and turns == 0, f'{what} did not count as the person: {human_at}, {turns}, {since}'


def after_a_tool(p, x, what, out):
    """The request that brings the tool's result is refused by each seat: `out`
    of them with no quota, the others overloaded, once."""
    p.serve_again()
    (p.root / 'ran').unlink(missing_ok=True)
    seats = {f'Bearer token-{s}' for s in ('s1', 's2', 's3')}
    asked = []

    def refuses(token):
        body = json.loads(Answers.tried[-1][1])
        if not results(body):
            return
        if not asked:
            Provider.limited.update(sorted(seats - {token})[:out])
            Provider.transient.update(seats - Provider.limited)
        asked.append((token, results(body)))
    Answers.first = refuses
    since = time.time()
    x.say(what)
    once(p, x, what, since)
    Answers.first = None
    used = [token for token, _ in asked]
    assert len(used) == 4 and set(used[:3]) == seats and used[3] not in Provider.limited, used
    assert all('TOOL-DID-RUN' in json.dumps(r) and not r[0].get('is_error') for _, r in asked), asked
    assert (p.root / 'ran').read_text() == 'TOOL-DID-RUN\n', 'the tool did not run once'
    p.serve_again()


def moved(p, header):
    """One call of its own, whose first seat has no quota: did it move, and
    how many seats got its text."""
    p.serve_again()
    what = f'Read this once, {"asked" if header else "not asked"}'

    def refuses(token):
        Provider.limited.add(token)
        Answers.first = None
    Answers.first = refuses
    Answers.tried = []
    home = p.root / f'call-{bool(header)}'
    home.mkdir()
    env = {'HOME': str(home), 'CLAUDE_CONFIG_DIR': str(home / 'claude'), 'PATH': '/usr/bin:/bin', 'CLAUDE_CODE_MAX_RETRIES': '2',
           'CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC': '1', 'CLAUDE_CODE_OAUTH_TOKEN': 'seat-proxy-placeholder-not-a-credential',
           **dict(e.split('=', 1) for e in p.way()), **({'ANTHROPIC_CUSTOM_HEADERS': header} if header else {})}
    r = subprocess.run([claude, '-p', what, '--output-format', 'json', '--tools', ''], env=env, cwd=home, stdin=subprocess.DEVNULL,
                       capture_output=True, text=True, timeout=120)
    assert r.stdout, r.stderr
    result = json.loads(r.stdout)
    seats = {token for token, body in Answers.tried if what.encode() in body}
    p.serve_again()
    return 'refused' if result['is_error'] else 'moved', len(seats)


def main():
    with far_topic(args, Answers, automatic_limit=2, human_goal_limit=2) as (p, x):
        since = time.time()
        x.say('First work, in\ntwo lines: "Señor"')
        once(p, x, 'First work', since)
        assert {s['auth'] for s in Provider.seen} <= {f'Bearer token-{s}' for s in ('s1', 's2', 's3')}, 'the placeholder reached the provider'
        human_at = p.counted()[0]
        x.say('/goal Paint the hull', control={'command': '/goal', 'args': 'Paint the hull'})
        wait('two turns by themselves', lambda: p.counted()[1] == 2, 60)
        assert p.counted()[0] == human_at, 'what came by itself counted as the person'
        x.say('/goal clear', control={'command': '/goal', 'args': 'clear'})
        wait('at rest', lambda: all(t['result'] for t in x.observe()['turns']), 60)
        print('PASS a person\'s turn counts as theirs and what comes by itself does not', flush=True)

        for what, again in (('Second work', False), ('Other work', True)):
            p.refuse('limited', resets=25)
            since = time.time()
            x.say(what)
            wait('the notice', lambda n=1 + again: len(x.texts('Not started (quota limit)')) == n)
            took = time.time() - since
            assert took < 20, f'told after {took:.0f} s'
            p.serves()
            if again:
                x.restart()
            once(p, x, what, since)
            read = [m['content'] if isinstance(m['content'], str) else ''.join(b.get('text', '') for b in m['content'])
                    for m in json.loads(Answers.tried[-1][1])['messages'] if m['role'] == 'user']
            before, note, after = '\n'.join(read).rpartition('[Refusal context: ')
            assert (before.count(what), after.count(what)) == (1, 1) and note, f'{what}: the model read {read}'
            assert not any('[Request interrupted by user' in t for t in read), read
            print(f'PASS with no quota the person is told ({took:.1f} s), and the message is answered once, later'
                  f'{", the core started again" if again else ""}', flush=True)

        p.down()
        since = time.time()
        x.say('Third work')
        refused_and_kept(x, 'Third work', 'harness unavailable')
        assert not p.asked('Third work')
        p.up()
        once(p, x, 'Third work', since)
        assert p.asked('Third work') == 1
        print('PASS with nobody behind the socket the message is kept, and answered once', flush=True)

        p.down()
        p.up()
        since = time.time()
        x.say('Fourth work')
        once(p, x, 'Fourth work', since)
        assert p.asked('Fourth work') == 1

        def again():
            p.down()
            threading.Timer(3, p.up).start()
        Answers.at = again
        since = time.time()
        x.say('Fifth work')
        once(p, x, 'Fifth work', since)
        assert p.asked('Fifth work') == 2, 'the request that was cut, and the one that Claude made again'
        print('PASS the proxy started again between turns and in one: the same session goes on, answered once', flush=True)

        for what, out in (('Sixth work', 1), ('Seventh work', 0)):
            after_a_tool(p, x, f'{what}. Use the tool', out)
        print('PASS seats only overloaded after a tool, also beside one with no quota: Claude finishes the turn, and the tool ran once', flush=True)

        assert moved(p, None) == ('moved', 2)
        assert moved(p, 'x-daimon-never-moved: 1') == ('refused', 1)
        print('PASS a call that asks never to be moved reaches one seat alone', flush=True)
        Answers.tried = []
        p.cap(True)
        since = time.time()
        x.say('Eighth work')
        told = wait('the notice', lambda: x.texts('Not started (quota limit)')[2:])
        assert time.time() - since < 20 and ' at 21:00 on ' in told[0] and not Answers.tried, (told, Answers.tried)
        x.say('/status', control={'command': '/status', 'args': ''})
        [status] = wait('the status', lambda: x.texts('Status of '))
        assert 'weekly limit' not in status, status
        shown = [r for f in (p.root / 'claude').rglob('*.jsonl') for r in map(json.loads, f.read_text().splitlines()) if r.get('isApiErrorMessage')]
        assert '(not your usage limit)' in json.dumps(shown[-1]) and 'daily_request_cap' in json.dumps(shown[-1]), shown[-1]
        print('PASS with the cap of the proxy used up the turn ends at once, and nobody says that the plan ran out', flush=True)
        said = (x.health().get('harness') or {}).get('version')
        print(f'Claude Code {said}', subprocess.run([claude, '--version'], capture_output=True, text=True).stdout.strip())


if __name__ == '__main__':
    main()
