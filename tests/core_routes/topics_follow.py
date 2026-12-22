#!/usr/bin/env python3
"""One update for every topic: the production entry follows `current`, through
its Telegram relay, with the repository's adapters and a fake Bot API. Each
entry is started as ROOT/current/bin/daimon-entry by a supervisor that, as
`Restart=on-failure` does, starts it again when it leaves with a failure.
Nobody restarts it here: every crossing below is `current` changing.

U1. an idle topic goes to the other release and comes back, entry, adapter
    and session, and answers in both.
U2. a turn is not cut, and work it left in the background neither; each is
    named by `/v1/release` while it holds the crossing (reference, Claude and
    Codex adapters; the turn that Claude's background work wakes too).
U3. a goal that chains turns goes on once in the other release: no step is
    lost or given twice (the three adapters); a message a person writes while
    the topic is about to leave comes before the next step.
U4. messages queued as the topic leaves are answered once each, in order.
U5. a delivery whose arrival is uncertain does not hold the crossing for ever.
U6. a release that cannot serve the topic is not crossed to, and says why;
    a configuration edited after it was checked, or a list whose mode changed,
    or a link that leads to another file, is checked again before, and nothing leaves on the earlier check meanwhile.
U7. while both releases are there, the running one starts nothing of the
    other: its harness's MCP servers are its own, by content.
U8. an entry that no `current` started does not follow, and says so.
U9. the seed of a topic's first session is not read again: one that is gone
    keeps neither the check nor the start.

usage: topics_follow.py <daimon-test-entry> <daimon-reference-adapter>
(the other binaries are taken from beside them)
"""
import json
import os
import pathlib
import shutil
import subprocess
import sys
import time
import urllib.request
from http.client import HTTPException

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / 'core_journeys'))
from harness import WAIT_SCALE, child, run
from j_files import BIN, Rig, wait
from routes import ROUTES, adapter_args

BINARIES = {'reference': 'daimon-reference-adapter', 'claude': 'daimon-claude-adapter', 'codex': 'daimon-codex-adapter'}
ROUTE = {'claude': 'claude-sdk', 'codex': 'codex'}
MCP_SERVER = (pathlib.Path(__file__).resolve().parents[1] / 'native_fixtures' / 'mcp_server.py').read_text()

# Runs the entry as systemd would: again after a failure, never after a 0.
SUPERVISOR = '''
import ctypes, signal, subprocess, sys, time
die = lambda: ctypes.CDLL(None).prctl(1, signal.SIGKILL)
while True:
    code = subprocess.Popen(sys.argv[2:], preexec_fn=die).wait()
    with open(sys.argv[1], 'a') as out:
        out.write(f'{code}\\n')
    if code == 0:
        break
    time.sleep(0.1)
'''


class Topic(Rig):
    """A topic whose entry is started through ROOT/current; `current` is one."""

    def __init__(self, harness='reference', servers=None, through='current', profile='journey', **config):
        self.harness, self.servers, self.through, self.profile = harness, servers, through, profile
        core = {'wait_backoff_ms': 0, **config.pop('core', {})}
        super().__init__(core=core, adapter=self.adapter, conversation=self.conversation, **config)

    def conversation(self, _):
        return {'id': self.key, 'name': 'Files', 'harness': self.harness}

    def adapter(self, root):
        for name in ('one', 'two'):
            self.release(name)
        self.name('one')
        program = str(root / 'releases/current/bin' / BINARIES[self.harness])
        if self.harness == 'reference':
            return {'program': program, 'profile': self.profile, 'args': []}
        route = ROUTE[self.harness]
        out = {'program': program, 'profile': ROUTES[route][1], 'args': adapter_args(route)}
        if self.servers is not None:
            (root / 'mcp.json').write_text(json.dumps({'servers': self.servers(root / 'releases/current')}))
            (root / 'mcp.json').chmod(0o600)
            out['mcp_servers'] = str(root / 'mcp.json')
        return out

    def release(self, name):
        base = self.root / 'releases' / name
        (base / 'bin').mkdir(parents=True)
        (base / 'scripts').mkdir()
        for b in ('daimon-entry', BINARIES[self.harness]):
            try:
                os.link(BIN / b, base / 'bin' / b)
            except OSError:
                shutil.copy2(BIN / b, base / 'bin' / b)
        # The same server under one name, with this release's own content.
        (base / 'scripts/server.py').write_text(MCP_SERVER.replace('digest', f'digest_{name}'))

    def name(self, release):
        """The update, whole: `current` names this release."""
        new = self.root / 'releases/.new'
        new.symlink_to(release)
        os.replace(new, self.root / 'releases/current')

    def start(self, program=None):
        if program is not None:
            return super().start(program)
        ready = self.root / 'ready.json'
        with open(self.root / 'entry.log', 'ab') as log:
            self.procs.append(child(
                [sys.executable, '-c', SUPERVISOR, str(self.root / 'exits'),
                 str(self.root / 'releases' / self.through / 'bin/daimon-entry'), str(self.root / 'entry.json')],
                stdout=log, stderr=log))
        wait('the entry', lambda: ready.exists() and self.ready())

    def ready(self):
        """The running entry, where it answers."""
        try:
            said = json.loads((self.root / 'ready.json').read_text())
            self.status, self.pid = 'http://' + said['status'], said['pid']
            with urllib.request.urlopen(self.status + '/v1/release', timeout=5) as r:
                return json.loads(r.read())
        except (OSError, ValueError, HTTPException):
            return None

    def observe(self):
        """What the core says, by the entry that serves now."""
        for _ in range(100):
            try:
                if self.ready():
                    return super().observe()
            except (OSError, HTTPException):
                pass
            time.sleep(0.1)
        raise AssertionError('no entry answers')

    def runs(self, release):
        said = self.ready()
        return said if said and said['release'] == release else None

    def held(self, *words):
        """It stays, and `/v1/release` says why with these words."""
        def told():
            said = self.ready()
            return said and all(w in (said['why'] or '') for w in words) and said
        try:
            return wait(f'{words} as the reason', told, 15)
        except AssertionError as e:
            raise AssertionError(f'{e}, not {self.ready()}') from None

    def crossed(self, release, timeout=40):
        try:
            return wait(f'{release}', lambda: self.runs(release), timeout)
        except AssertionError as e:
            log = (self.root / 'entry.log').read_text()[-1500:]
            raise AssertionError(f'{e}: {self.ready()}\n{log}') from None

    def exits(self):
        path = self.root / 'exits'
        return path.read_text().split() if path.exists() else []

    def programs(self):
        """The releases that what the entry started runs from."""
        out = set()
        for p in pathlib.Path('/proc').glob('[0-9]*'):
            try:
                exe = pathlib.Path(os.readlink(p / 'exe'))
            except OSError:
                continue
            if exe.is_relative_to(self.root / 'releases'):
                out.add((exe.parts[-3], exe.name))
        return out

    def native(self):
        return list((self.root / 'entry').rglob('native-*.json'))

    def answered(self, *texts):
        """The person's messages, each answered once and in this order. An
        answer not yet sent as the topic leaves is sent by the next process."""
        wait(f'the answers to {texts}', lambda: all(self.texts(t) for t in texts))
        with self.bot.lock:
            said = [m.get('text', '') for m in self.bot.sent]
        at = []
        for t in texts:
            found = [i for i, s in enumerate(said) if t in s]
            assert len(found) == 1, (t, said)
            at += found
        assert at == sorted(at), said


def there_and_back():
    with Topic() as x:
        x.say('First question')
        wait('the first answer', lambda: x.texts('First question'))
        x.name('two')
        x.crossed('two')
        x.say('Second question')
        wait('the second answer', lambda: x.texts('Second question'))
        assert x.programs() == {('two', 'daimon-entry'), ('two', 'daimon-reference-adapter')}, x.programs()
        x.name('one')
        x.crossed('one')
        x.say('Third question')
        wait('the third answer', lambda: x.texts('Third question'))
        assert x.programs() == {('one', 'daimon-entry'), ('one', 'daimon-reference-adapter')}, x.programs()
        assert x.exits() == ['75', '75'], x.exits()
        x.answered('First question', 'Second question', 'Third question')
        said = x.ready()
        assert (said['current'], said['why'], said['follows']) == ('one', None, True), said


def not_cut(harness):
    with Topic(harness) as x:
        x.say('Long work [fixture:slow=4000]')
        wait('the turn', lambda: [t for t in x.observe()['turns'] if not t['result']])
        x.name('two')
        x.held('turn')
        assert x.runs('one') and not x.exits(), x.exits()
        x.crossed('two')
        x.answered('Long work')
        # The work a turn leaves behind holds it too, with no turn running.
        x.say('Leave it running [fixture:background=6000,wake_slow=1500,wake_text=The build passed]')
        wait('the answer', lambda: x.texts('Leave it running'))
        x.name('one')
        x.held({'reference': 'a fixture build', 'claude': 'work (local_bash)', 'codex': 'sleep 600'}[harness])
        assert len(x.exits()) == 1, x.exits()
        x.crossed('one')
        if harness == 'claude':  # the turn that work woke was told whole, once
            wait('the background report', lambda: x.texts('The build passed'))
            assert len(x.texts('The build passed')) == 1
        x.say('Anything else')
        wait('the last answer', lambda: x.texts('Anything else'))
        x.answered('Long work', 'Leave it running', 'Anything else')
        assert x.exits() == ['75', '75'], x.exits()


def goal_goes_on(harness):
    from j_goal_resume import continuations, goal

    def goes_on(x):
        before = len(continuations(x))
        wait('the goal goes on', lambda: len(continuations(x)) > before + 1)

    with Topic(harness) as x:
        x.say('Go [fixture:goal=Keep going,tool_steps=800]')
        wait('the goal', lambda: (goal(x) or {}).get('status') == 'active')
        wait('its loop', lambda: len(continuations(x)) >= 2)
        for release in ('two', 'one'):
            x.name(release)
            x.crossed(release)
            goes_on(x)
        x.say('And a question')
        wait('its answer', lambda: x.texts('And a question'))
        x.say('/stop', control={'command': '/stop', 'args': ''})
        wait('the stop', lambda: x.texts('Stopped.'))
        turns = [t for t in continuations(x) if t['result']['result'] == 'completed']
        # The session counts the steps its own loop gave: none was cut,
        # skipped or given twice. The others are the core's, one for each
        # start that found the goal going on.
        own = [t for t in turns if '(step ' in t['result']['parts'][-1]['text']]
        numbers = [int(t['result']['parts'][-1]['text'].split('(step ')[1].split(')')[0]) for t in own]
        assert numbers == list(range(1, len(numbers) + 1)), numbers
        assert len(x.texts('(step ')) == len(own), (len(x.texts('(step ')), len(own))
        by = [t for t in x.observe()['turns'] if t['result']['result'] not in ('completed', 'interrupted')]
        assert not by, by
        ends = sorted((t['started_at'], t['finished_at']) for t in x.observe()['turns'])
        assert all(a[1] <= b[0] for a, b in zip(ends, ends[1:])), f'two turns at once: {ends}'
        assert len(turns) - len(own) <= 4, [t['result'] for t in turns]
        assert x.exits() == ['75', '75'], x.exits()


def human_first():
    from j_goal_resume import continuations, goal
    with Topic() as x:
        x.say('Go [fixture:goal=Keep going,tool_steps=800,slow=200]')
        wait('its loop', lambda: len(continuations(x)) >= 2)
        for n, release in enumerate(('two', 'one', 'two')):
            x.name(release)
            # Before, during and after the question: a message at each moment.
            for k in range(3):
                x.say(f'Question {n}.{k}')
                time.sleep(0.35)
            x.crossed(release)
        asked = [f'Question {n}.{k}' for n in range(3) for k in range(3)]
        wait('every answer', lambda: all(x.texts(q) for q in asked))
        got = [o for o in x.observe()['originals'] if o['author']['kind'] == 'human']
        assert len(got) == 1 + len(asked), got
        assert (goal(x) or {}).get('status') == 'active', goal(x)
        before = len(continuations(x))
        wait('the goal goes on', lambda: len(continuations(x)) > before)


def queued_in_order():
    with Topic(profile='minimal') as x:  # it takes no correction: each waits for its own turn
        x.say('Slow one [fixture:slow=2500]')
        wait('the turn', lambda: [t for t in x.observe()['turns'] if not t['result']])
        x.name('two')
        x.held('turn')
        for n in range(3):
            x.say(f'Later {n}')
        wait('the queue', lambda: len(x.observe()['originals']) == 4)
        x.crossed('two')
        wait('the last answer', lambda: x.texts('Later 2'))
        x.answered('Slow one', 'Later 0', 'Later 1', 'Later 2')


def uncertain_delivery():
    with Topic() as x:
        x.bot.drop_when = lambda body: 'Lost answer' in str(body.get('text'))
        x.say('Lost answer')
        wait('the uncertain delivery', lambda: 'uncertain' in [d['state']['state'] for d in x.observe()['deliveries']])
        x.name('two')
        x.crossed('two')
        x.say('And now')
        wait('the next answer', lambda: x.texts('And now'))
        assert len(x.texts('Lost answer')) <= 1, x.texts('Lost answer')


def edited(x, change):
    path = x.root / 'entry.json'
    config = json.loads(path.read_text())
    change(config)
    new = path.with_suffix('.edit')
    new.write_text(json.dumps(config))
    os.replace(new, path)


def checked_first():
    with Topic() as x:
        x.say('Hello')
        wait('the answer', lambda: x.texts('Hello'))
        # A release without the adapter this topic names.
        x.release('broken')
        (x.root / 'releases/broken/bin/daimon-reference-adapter').unlink()
        x.name('broken')
        x.held('broken cannot serve this topic', 'daimon-reference-adapter')
        x.name('one')
        wait('no reason', lambda: (x.ready() or {}).get('why', '') is None)
        # A good one, checked while a turn holds the topic; then the edit.
        x.say('Slow one [fixture:slow=5000]')
        wait('the turn', lambda: [t for t in x.observe()['turns'] if not t['result']])
        x.name('two')
        x.held('turn')
        edited(x, lambda c: c.update(relay_secret=str(x.root / 'no-such-secret')))
        said = x.held('two cannot serve this topic', "the relay's secret")
        assert said['why_since'] >= said['since'] > 0, said
        wait('the answer', lambda: x.texts('Slow one'))
        time.sleep(3 * WAIT_SCALE)
        assert x.runs('one') and not x.exits(), x.exits()
        x.say('Still served')
        wait('the answer', lambda: x.texts('Still served'))
        edited(x, lambda c: c.update(relay_secret=str(x.root / 'secret')))
        x.crossed('two')
        assert x.exits() == ['75'], x.exits()


def linked_elsewhere():
    """The configuration is a link: what counts is where it leads now."""
    with Topic() as x:
        path, good, bad = (x.root / n for n in ('entry.json', 'good.json', 'bad.json'))
        config = json.loads(path.read_text())
        good.write_text(json.dumps(config))
        config['adapter']['program'] = str(x.root / 'no-such-adapter')
        bad.write_text(json.dumps(config))

        def lead(to):
            new = x.root / '.link'
            new.symlink_to(to)
            os.replace(new, path)

        lead(good)
        # Started by its link, as every start will be.
        x.name('two')
        x.crossed('two')
        x.say('Slow one [fixture:slow=5000]')
        wait('the turn', lambda: [t for t in x.observe()['turns'] if not t['result']])
        x.name('one')
        x.held('turn')
        lead(bad)
        x.held('one cannot serve this topic', 'no-such-adapter')
        wait('the answer', lambda: x.texts('Slow one'))
        time.sleep(3 * WAIT_SCALE)
        assert x.runs('two') and x.exits() == ['75'], x.exits()
        lead(good)
        x.crossed('one')
        assert x.exits() == ['75', '75'], x.exits()


def checked_meanwhile():
    """The topic comes to rest while the other release still checks an edit."""
    def servers(current):
        return [{'name': 'tool', 'command': sys.executable, 'args': [str(current / 'scripts/server.py')]}]

    with Topic('claude', servers) as x:
        hold, asked = x.root / 'hold', x.root / 'asked'
        real = x.root / 'releases/two/bin/daimon-entry'
        real.rename(real.with_name('real-entry'))
        real.write_text(f'#!/bin/sh\nif [ "$1" = check ]; then echo >> {asked}; while [ -e {hold} ]; do sleep 0.1; done; fi\n'
                        f'exec {real.with_name("real-entry")} "$@"\n')
        real.chmod(0o755)
        checks = lambda: len(asked.read_text().splitlines()) if asked.exists() else 0  # noqa: E731
        lists = x.root / 'mcp.json'
        for n, (spoil, mend, words) in enumerate([
                (lambda: edited(x, lambda c: c.update(relay_secret=str(x.root / 'no-such-secret'))),
                 lambda: edited(x, lambda c: c.update(relay_secret=str(x.root / 'secret'))), "the relay's secret"),
                (lambda: lists.chmod(0o644), lambda: lists.chmod(0o600), 'not private')]):
            x.say(f'Slow one {n} [fixture:slow=6000]')
            wait('the turn', lambda: [t for t in x.observe()['turns'] if not t['result']])
            x.name('two')
            x.held('turn')
            before = checks()
            hold.touch()
            spoil()
            wait('the next check', lambda: checks() > before)
            wait('the answer', lambda: x.texts(f'Slow one {n}'))
            time.sleep(4 * WAIT_SCALE)
            assert x.runs('one') and not x.exits(), x.exits()
            hold.unlink()
            x.held('two cannot serve this topic', words)
            assert not x.exits(), x.exits()
            x.name('one')
            mend()
            wait('no reason', lambda: (x.ready() or {}).get('why', '') is None)
        since = (x.ready() or {}).get('since')
        assert since is None, since
        x.name('two')
        x.crossed('two')
        assert x.exits() == ['75'], x.exits()


def seeded_once():
    with Topic() as x:
        x.say('Hello')
        wait('the answer', lambda: x.texts('Hello'))
        edited(x, lambda c: c['conversation'].update(seed_file=str(x.root / 'no-such-seed')))
        x.name('two')
        x.crossed('two')
        x.say('Still here')
        wait('the answer', lambda: x.texts('Still here'))
        assert x.exits() == ['75'], x.exits()


def unmixed():
    def servers(current):
        return [{'name': 'tool', 'command': sys.executable, 'args': [str(current / 'scripts/server.py')]}]

    def used(x):
        [path] = (x.root / 'entry').rglob('mcp-used.json')
        return json.loads(path.read_text())['tool']['tools']

    with Topic('claude', servers) as x:
        x.say('Start [fixture:background=12000]')
        wait('the answer', lambda: x.texts('Start'))
        assert any('digest_one' in t for t in used(x)), used(x)
        x.name('two')
        x.held('work (local_bash)')
        # A release without a script that a list names cannot serve it.
        x.release('partial')
        (x.root / 'releases/partial/scripts/server.py').unlink()
        x.name('partial')
        x.held('partial cannot serve this topic', 'scripts/server.py: this release does not have it')
        x.name('two')
        x.held('work (local_bash)')
        # The owner edits the list in the window: the running release follows
        # the edit with its own files, never with the other's.
        path = x.root / 'mcp.json'
        new = path.with_suffix('.edit')
        new.write_text(json.dumps({'servers': servers(x.root / 'releases/current') + [
            {'name': 'second', 'command': sys.executable, 'args': [str(x.root / 'releases/current/scripts/server.py')]}]}))
        new.chmod(0o600)
        os.replace(new, path)
        copy = x.root / 'entry/run/mcp-claude.json'
        wait('the edit', lambda: 'second' in copy.read_text())
        assert 'releases/one/' in copy.read_text() and 'releases/two/' not in copy.read_text(), copy.read_text()
        assert 'current' not in copy.read_text() and copy.stat().st_mode & 0o777 == 0o600
        assert x.programs() == {('one', 'daimon-entry'), ('one', 'daimon-claude-adapter')}, x.programs()
        # A second entry of the other release is refused, and touches nothing.
        was = copy.read_text(), copy.stat().st_mtime_ns
        second = subprocess.run([x.root / 'releases/two/bin/daimon-entry', x.root / 'entry.json'],
                                capture_output=True, text=True, timeout=30)
        assert second.returncode and 'one writer only' in second.stderr, second
        assert (copy.read_text(), copy.stat().st_mtime_ns) == was, copy.read_text()
        x.crossed('two')
        x.say('Go on')
        wait('the answer', lambda: x.texts('Go on'))
        assert 'releases/two/' in copy.read_text() and 'releases/one/' not in copy.read_text(), copy.read_text()
        assert any('digest_two' in t for t in used(x)), used(x)


def pinned():
    with Topic(through='one') as x:
        x.say('Hello')
        wait('the answer', lambda: x.texts('Hello'))
        x.name('two')
        x.held('never follows')
        time.sleep(3 * WAIT_SCALE)
        assert x.runs('one') and not x.exits(), x.exits()


if __name__ == '__main__':
    ONLY = os.environ.get('FOLLOW_ONLY', '')
    run([c for c in [
        ('U1 an idle topic crosses to the other release and back', there_and_back),
        *((f'U2 {h}: neither a turn nor its background work is cut', lambda h=h: not_cut(h)) for h in BINARIES),
        *((f'U3 {h}: a goal goes on once, each step once', lambda h=h: goal_goes_on(h)) for h in BINARIES),
        ('U3 a person comes before the next step, at any moment', human_first),
        ('U4 queued messages are answered once, in order', queued_in_order),
        ('U5 an uncertain delivery does not hold it for ever', uncertain_delivery),
        ('U6 a release or an edit that cannot serve it is not crossed to', checked_first),
        ('U6 nothing leaves by a link that leads elsewhere now', linked_elsewhere),
        ('U6 nothing leaves on a check that is not finished', checked_meanwhile),
        ('U7 two releases never mix, by content', unmixed),
        ('U8 an entry that names a release says that it does not follow', pinned),
        ('U9 a seed that is gone keeps no topic that has its session', seeded_once),
    ] if c[0].startswith(ONLY)])
