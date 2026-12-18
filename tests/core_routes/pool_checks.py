#!/usr/bin/env python3
"""Checks of the Claude account pool in the new core's adapter (#1628, step
2), on both stream-JSON profiles. The pool is the old engine's own broker
(adapters/claude/account-pool.py) over a pool file, a state directory and
seats made here; Claude is the native fixture. No account, no network.

usage: pool_checks.py TARGET_DIR [claude-agent-sdk|claude-sdk]...
"""
import contextlib
import functools
import hashlib
import json
import os
import pathlib
import resource
import shutil
import signal
import sqlite3
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / 'core_journeys'))
from claude_checks import BOTH, Worker, goal, steer, texts, turn, until  # noqa: E402
from harness import TOPIC, Entry  # noqa: E402
from routes import adapter_args, entry_adapter, program  # noqa: E402

BROKER = str(pathlib.Path(__file__).resolve().parents[2] / 'adapters' / 'claude' / 'account-pool.py')
# What `claude auth status` says of a seat: its `account` file is its login.
CLAUDE = '''#!/bin/sh
read -r who < "$CLAUDE_CONFIG_DIR/account" || exit 1
echo '{"loggedIn":true,"authMethod":"claude.ai","apiProvider":"firstParty","email":"'"$who"'","subscriptionType":"team"}'
'''
# The broker, which answers nobody while the test holds it, and fails once
# where it is told to.
HELD = f'''import pathlib, sys, time
here = pathlib.Path(__file__).parent
if (here / 'fail').exists():
    (here / 'fail').unlink()
    sys.exit(1)
while (here / 'hold').exists():
    (here / 'at').touch()
    time.sleep(0.02)
__file__ = {BROKER!r}
exec(compile(open(__file__).read(), __file__, 'exec'))
'''


class Pool:
    def __init__(self, target, route, seats=('s1', 's2', 's3')):
        self.target, self.route = target, route
        self.root = pathlib.Path(tempfile.mkdtemp(prefix='pool-checks-')).resolve()
        self.workers = []
        for d in ('state', *seats):
            (self.root / 'pool' / d).mkdir(parents=True)
            (self.root / 'pool' / d).chmod(0o700)
        for s in seats:
            (self.seat(s) / 'account').write_text(self.email(s) + '\n')
        binary = self.root / 'claude-auth'
        binary.write_text(CLAUDE)
        binary.chmod(0o755)
        self.file = self.root / 'pool' / 'pool.json'
        self.file.write_text(json.dumps({
            'binary': str(binary), 'stateDirectory': str(self.root / 'pool' / 'state'), 'failover': True,
            'accounts': [{'slot': s, 'email': self.email(s), 'configurationDirectory': str(self.seat(s))} for s in seats]}))
        self.file.chmod(0o600)
        (self.root / 'broker.py').write_text(HELD)

    @staticmethod
    def email(slot):
        return f'{slot}@private.example'

    def seat(self, slot):
        return self.root / 'pool' / slot

    def options(self):
        return [f'account-pool={self.file}', f'account-pool-broker={self.root / "broker.py"}']

    @contextlib.contextmanager
    def held(self):
        """While the broker is asked for a seat and does not answer."""
        hold, at = self.root / 'hold', self.root / 'at'
        at.unlink(missing_ok=True)
        hold.touch()
        yield lambda: until('the broker was not asked', at.exists, 20)
        time.sleep(0.3)  # what was sent meanwhile has arrived
        hold.unlink()

    def worker(self, native=None, options=None, env=(), extra=()):
        options = self.options() if options is None else options
        w = Worker(self.target, self.route, options=options, native=native, root=self.root,
                   env=[f'HOME={self.root}', *env], extra=extra)
        self.workers.append(w)
        return w

    def limit(self, slot, seconds, **more):
        """The provider refuses this seat for so long; nobody knows yet."""
        resets = int(time.time()) + seconds
        (self.seat(slot) / 'limit.json').write_text(json.dumps({'resetsAt': resets, 'rateLimitType': 'five_hour', **more}))
        return resets

    def old_engine(self, operation, request=None):
        """The old engine's worker asks its broker."""
        r = subprocess.run([sys.executable, '-B', BROKER, operation, str(self.file)], input=json.dumps(request or {}),
                           capture_output=True, text=True, check=True)
        return json.loads(r.stdout) if r.stdout.strip() else None

    def old_engine_saw(self, slot, resets):
        self.old_engine('observe', {'configurationDirectory': str(self.seat(slot)), 'observations': [
            {'window': 'five_hour', 'status': 'rejected', 'resetsAt': resets}]})

    def rows(self, query, *args):
        db = sqlite3.connect(self.root / 'pool' / 'state' / 'rotation.sqlite3', timeout=10)
        try:
            return db.execute(query, args).fetchall()
        finally:
            db.close()

    def pin(self, native):
        return self.rows('SELECT email FROM pins WHERE native=?', native)[0][0].split('@')[0]

    def prompts(self, slot, native):
        """The user's side of the history a seat holds."""
        found = list(self.seat(slot).glob(f'projects/*/{native}.jsonl'))
        entries = [json.loads(x) for x in found[0].read_text().splitlines()] if found else []
        return [str(e['message']['content']) for e in entries if e['type'] == 'user']

    def done(self):
        for w in self.workers:
            try:
                os.kill(int((w.state / 'claude.pid').read_text()), signal.SIGKILL)
            except (OSError, ValueError):
                pass
            w.close()
        shutil.rmtree(self.root, ignore_errors=True)


def seen(w, *events):
    return [e for e in w.seen if e.get('event') in events]


def times(w, text):
    return sum(text in h for h in w.history())


def moves(p):
    """A turn refused before any work runs once on another seat, in the same
    session with its history and its picture (#1554). Both engines read where it went and why."""
    picture = hashlib.sha256(b'a picture').hexdigest()
    (p.root / picture).write_bytes(b'a picture')
    w = p.worker(options=[*p.options(), f'attachments={p.root}'])
    native = w.opened()
    texts(w.run('t1', 'First'))
    origin = p.pin(native)
    resets = p.limit(origin, 600)
    prepare, commit = turn('t2', 'Second [fixture:reply=Served]')
    prepare['inputs'][0]['attachments'] = [{'name': 'photo.jpg', 'media_type': 'image/jpeg', 'bytes': 9, 'digest': f'sha256:{picture}'}]
    w.send(prepare, commit)
    answer = texts(w.wait('outcome', 15, turn='t2')['result'])
    shown = [i for r in w.state.glob('native-*.json') for i in json.loads(r.read_text())['images'].values()]
    assert shown == [[['image/jpeg', picture]]] * 2, f'the other seat was not shown the picture: {shown}'
    assert answer == ['Served'], answer
    target = p.pin(native)
    assert target != origin, f'it stayed on {origin}'
    assert len(seen(w, 'outcome')) == 2 and len(seen(w, 'prepared')) == 2, w.seen
    assert times(w, 'Second') == 2, w.history()  # the refused one, and the one that ran
    said = p.prompts(target, native)
    assert any('First' in s for s in said), f'the history did not move: {said}'
    assert len([s for s in p.prompts(origin, native) if 'Second' in s]) == 1, 'the refused seat was given it again'
    transfer, = p.old_engine('transfers', {'native': native})
    assert (transfer['origin'], transfer['target'], transfer['step']) == (origin, target, 'committed'), transfer
    assert p.rows('SELECT resets FROM limits WHERE email=?', p.email(origin)) == [(resets,)]
    # Nothing of the accounts reaches the core.
    assert '@private.example' not in json.dumps(w.seen), w.seen


def runs(pid):
    """Ended and not reaped yet is not running."""
    try:
        return pathlib.Path(f'/proc/{pid}/stat').read_text().rsplit(')', 1)[1].split()[0] not in 'ZX'
    except OSError:
        return False


def worker_dies(p):
    """Claude that started on another seat in the middle of a turn is, like
    any other, ended before the next worker opens (#1633)."""
    w = p.worker()
    native = w.opened()
    texts(w.run('t1', 'First'))
    origin = p.pin(native)
    p.limit(origin, 600)
    w.send(*turn('t2', 'Second [fixture:slow=2000]'))
    # The history that moved holds the refused prompt; then it is given again.
    until('the turn did not move', lambda: sum('Second' in s for s in p.prompts(p.pin(native), native)) == 2, 20)
    started = subprocess.run(['pgrep', '-P', str(w.p.pid)], capture_output=True, text=True, check=True).stdout.split()
    left = {int(pid) for pid in (*started, (w.state / 'claude.pid').read_text())}
    # It does not see its worker go. Only Claude: a stopped supervisor, the
    # leader of its process group, gets SIGHUP from the kernel as the worker ends.
    os.kill(int((w.state / 'claude.pid').read_text()), signal.SIGSTOP)
    w.p.kill()
    w.p.wait()
    try:
        p.worker(native).opened()
        left = {pid for pid in left if runs(pid)}
        assert not left, 'opened beside the Claude of a dead worker'
    finally:
        for pid in left:
            if runs(pid):
                os.kill(pid, signal.SIGKILL)


def every_seat(p):
    """Two seats are out and nobody knew: the third one runs it."""
    w = p.worker()
    native = w.opened()
    texts(w.run('t1', 'First'))
    last = 's3' if p.pin(native) != 's3' else 's2'
    for s in {'s1', 's2', 's3'} - {last}:
        p.limit(s, 600)
    assert texts(w.run('t2', 'Second [fixture:reply=Served]')) == ['Served']
    assert p.pin(native) == last


def after_work(p):
    """Work was done: the outcome stays, nothing runs again. The next turn
    starts on another seat."""
    w = p.worker()
    native = w.opened()
    texts(w.run('t1', 'First'))
    origin = p.pin(native)
    p.limit(origin, 600, after_work=True)
    result = w.run('t2', 'Second')
    assert result['result'] == 'interrupted' and 'quota_after_work' in json.dumps(result), result
    time.sleep(0.5)
    assert times(w, 'Second') == 1 and p.pin(native) == origin, (w.history(), p.pin(native))
    until('the limit was not recorded', lambda: p.rows('SELECT 1 FROM limits WHERE email=?', p.email(origin)))
    texts(w.run('t3', 'Third'))
    assert p.pin(native) != origin and times(w, 'Second') == 1


def steered(p):
    """A turn with a correction in it is more than its prompt: it is refused
    to the core and not run again here. The next turn moves."""
    w = p.worker()
    native = w.opened()
    texts(w.run('t1', 'First'))
    origin = p.pin(native)
    p.limit(origin, 600)
    w.send(*turn('t2', 'Second [fixture:slow=1500]'))
    until('the prompt did not arrive', lambda: times(w, 'Second'))
    time.sleep(0.3)
    w.send(steer('t2', 'a-s', 'correction'))
    out = w.wait('outcome', 10, turn='t2')
    assert out and out['result'] == {'result': 'refused_before_work', 'reason': 'quota', 'reset': None}, out
    assert p.pin(native) == origin and times(w, 'Second') == 1, w.history()
    texts(w.run('t3', 'Third'))
    assert p.pin(native) != origin


def stays(p):
    """With quota left it stays, also after a restart of the worker and with
    freer seats beside it."""
    w = p.worker()
    native = w.opened()
    texts(w.run('t1', 'First'))
    seat = p.pin(native)
    p.old_engine('observe', {'configurationDirectory': str(p.seat(seat)), 'observations': [
        {'window': 'five_hour', 'status': 'allowed_warning', 'utilization': 0.97, 'resetsAt': int(time.time()) + 600}]})
    texts(w.run('t2', 'Second'))
    w.close()
    w = p.worker(native=native)
    assert w.opened() == native
    answer = texts(w.run('t3', 'Third'))
    assert 'remember 2 earlier' in answer[0], answer
    assert p.pin(native) == seat
    assert not p.rows('SELECT 1 FROM transitions')


def nowhere(p):
    """No seat left: the core gets the earliest reset of all of them, and the
    harness never sees the message. At that time it runs there."""
    w = p.worker()
    native = w.opened()
    texts(w.run('t1', 'First'))
    first = 's2' if p.pin(native) != 's2' else 's1'
    resets = {s: p.limit(s, 20 if s == first else 600) for s in ('s1', 's2', 's3')}
    want = {'result': 'refused_before_work', 'reason': 'quota', 'reset': resets[first] * 1000}
    result = w.run('t2', 'Second')
    assert result == want, (result, want)
    before = len(w.history())
    assert w.run('t3', 'Waits') == want
    assert len(w.history()) == before and not [e for e in seen(w, 'prepared') if e['turn'] == 't3'], w.history()
    time.sleep(max(0, resets[first] - time.time()) + 0.1)
    texts(w.run('t4', 'Waits'))
    assert p.pin(native) == first and times(w, 'Waits') == 1


def opens_without_a_seat(p):
    """A worker that starts while no seat is free serves once one is."""
    resets = int(time.time()) + 10
    for s in ('s1', 's2', 's3'):
        p.old_engine_saw(s, resets)
    w = p.worker()
    w.opened()
    assert w.run('t1', 'First') == {'result': 'refused_before_work', 'reason': 'quota', 'reset': resets * 1000}
    time.sleep(max(0, resets - time.time()) + 0.1)
    texts(w.run('t2', 'First'))
    assert times(w, 'First') == 1


def told_by_the_old_engine(p):
    """The old engine saw this seat run out: the next turn starts on another
    one and is not refused first."""
    w = p.worker()
    native = w.opened()
    texts(w.run('t1', 'First'))
    origin = p.pin(native)
    p.old_engine_saw(origin, p.limit(origin, 600))
    texts(w.run('t2', 'Second'))
    assert p.pin(native) != origin and times(w, 'Second') == 1, w.history()
    # And the other way: a session of the old engine keeps off that seat.
    other = '22222222-2222-4222-8222-222222222222'
    chosen = p.old_engine('select', {'home': str(p.root), 'workspace': str(p.root), 'native': other, 'resumed': False, 'original': None})
    assert chosen['slot'] != origin, chosen


def from_before(p):
    """A session that began on one fixed seat stays on it with the pool."""
    w = p.worker(options=[], env=[f'CLAUDE_CONFIG_DIR={p.seat("s2")}'])
    native = w.opened()
    texts(w.run('t1', 'First'))
    w.close()
    w = p.worker(native=native, env=[f'CLAUDE_CONFIG_DIR={p.seat("s2")}'])
    w.opened()
    answer = texts(w.run('t2', 'Second'))
    assert 'remember 1 earlier' in answer[0] and p.pin(native) == 's2', answer
    p.limit('s2', 600)
    texts(w.run('t3', 'Third'))
    assert p.pin(native) != 's2'


def no_other_payment(p):
    """No key, token or other provider of the configuration reaches Claude."""
    w = p.worker(env=['ANTHROPIC_API_KEY=k', 'ANTHROPIC_AUTH_TOKEN=k', 'CLAUDE_CODE_OAUTH_TOKEN=k',
                      'CLAUDE_CODE_USE_BEDROCK=1', 'LANG=C.UTF-8'])
    native = w.opened()
    texts(w.run('t1', 'First'))
    env = json.loads((w.state / 'claude-env.json').read_text())
    assert not [k for k in env if k.startswith('ANTHROPIC_') or k in ('CLAUDE_CODE_OAUTH_TOKEN', 'CLAUDE_CODE_USE_BEDROCK')], sorted(env)
    assert env['LANG'] == 'C.UTF-8' and env['CLAUDE_CONFIG_DIR'] == str(p.seat(p.pin(native)))


def goal_moves(p):
    """A goal's continuation that a seat refuses goes on on another one."""
    w = p.worker()
    native = w.opened()
    w.send(goal(1))
    assert w.wait('goal_synced', 5)
    texts(w.run('t1', 'Work'))
    origin = p.pin(native)
    ask = w.wait('continuation_request', 5)
    p.limit(origin, 600)
    w.send({'op': 'continuation', 'request': ask['request'], 'decision': {'decision': 'continue', 'turn': 'tc'}})
    out = w.wait('outcome', 20, turn='tc')
    assert out and out['result']['result'] == 'completed', out
    assert p.pin(native) != origin


def background_stays(p):
    """Work in the background would end with Claude: the session waits for
    it, with no time given, and then moves."""
    w = p.worker()
    native = w.opened()
    texts(w.run('t1', 'Start it [fixture:background=8000]'))
    origin = p.pin(native)
    p.limit(origin, 600)
    for t in ('t2', 't3'):
        result = w.run(t, 'Second')
        assert result == {'result': 'refused_before_work', 'reason': 'quota', 'reset': None}, (t, result)
    assert p.pin(native) == origin, 'it moved'
    assert w.wait('late_text', 20), 'the background work was lost'
    time.sleep(0.5)  # the end of that turn
    texts(w.run('t4', 'Second'))
    assert p.pin(native) != origin


def blocked(p, background, seconds):
    """A session that must leave its seat while its background work runs."""
    w = p.worker()
    native = w.opened()
    texts(w.run('t1', f'Start it [fixture:background={background}]'))
    origin = p.pin(native)
    resets = int(time.time()) + seconds
    p.old_engine_saw(origin, resets)

    def refused(tid):
        result = w.run(tid, 'Second')
        assert result == {'result': 'refused_before_work', 'reason': 'quota', 'reset': None}, (tid, result)

    def alerts():
        return p.rows("SELECT state, reason FROM breaker_alerts WHERE key=? AND tier='blocked' ORDER BY id", native)
    return w, native, origin, resets, refused, alerts


def past_the_bound(p):
    """The broker's 15 minutes pass."""
    db = sqlite3.connect(p.root / 'pool' / 'state' / 'rotation.sqlite3', timeout=10)
    with db:
        assert db.execute('UPDATE move_blocks SET since=since-900').rowcount == 1, 'the wait is not counted'
    db.close()


def blocked_move_alerts(p):
    """A move that background work holds up is told once, by the broker's own
    alert after its 15 minutes, and is over when the session moves (#1666)."""
    w, native, origin, _, refused, alerts = blocked(p, 8000, 600)
    refused('t2')
    assert alerts() == [], 'told at once'
    past_the_bound(p)
    refused('t3')
    refused('t4')
    assert alerts() == [('open', 'move_session_not_idle')], alerts()
    assert p.pin(native) == origin and w.wait('late_text', 20), 'the background work was cut'
    time.sleep(0.5)
    texts(w.run('t5', 'Second'))
    assert p.pin(native) != origin
    # By the move, or by the person's message that comes with it.
    assert [state for state, _ in alerts()] == ['open', 'resolved'] and not p.rows('SELECT 1 FROM move_blocks'), alerts()


def blocked_move_not_needed(p):
    """Its own seat has quota again before the work ends: the alert is over,
    and the next wait starts from zero."""
    w, native, origin, resets, refused, alerts = blocked(p, 20000, 8)
    refused('t2')
    past_the_bound(p)
    refused('t3')
    time.sleep(max(0, resets - time.time()) + 0.1)
    texts(w.run('t4', 'Second'))
    assert p.pin(native) == origin
    assert alerts() == [('open', 'move_session_not_idle'), ('resolved', 'served')], alerts()
    assert not p.rows('SELECT 1 FROM move_blocks')


def nowhere_to_move(p):
    """With every seat out it is the quota that the session waits for."""
    *_, refused, alerts = blocked(p, 8000, 600)
    for s in ('s1', 's2', 's3'):
        p.old_engine_saw(s, int(time.time()) + 600)
    refused('t2')
    assert not p.rows('SELECT 1 FROM move_blocks') and alerts() == []


def pool_gone(p):
    """A pool that cannot be read gives no seat, and no default login."""
    w = p.worker()
    w.opened()
    p.file.chmod(0o644)  # the broker refuses a pool others can read
    assert w.run('t1', 'First') == {'result': 'refused_before_work', 'reason': 'unavailable', 'reset': None}
    assert not (w.state / 'claude.pid').exists(), 'Claude started without a seat'
    p.file.chmod(0o600)
    texts(w.run('t2', 'First'))


def both_engines(p):
    """Eight sessions of the old engine and one of the new core take their seats
    at the same time, from the same records."""
    asks = [subprocess.Popen([sys.executable, '-B', BROKER, 'select', str(p.file)], stdin=subprocess.PIPE,
                             stdout=subprocess.PIPE, text=True) for _ in range(8)]
    for n, a in enumerate(asks):
        a.stdin.write(json.dumps({'home': str(p.root), 'workspace': str(p.root), 'resumed': False, 'original': None,
                                  'native': f'33333333-3333-4333-8333-33333333333{n}'}))
        a.stdin.close()
    w = p.worker()
    native = w.opened()
    texts(w.run('t1', 'First', 60))
    slots = [json.loads(a.stdout.read())['slot'] for a in asks]
    assert all(a.wait(30) == 0 for a in asks)
    everyone = [*slots, p.pin(native)]
    assert p.rows('SELECT COUNT(*) FROM pins') == [(9,)]
    # One round robin: nine sessions on three equal seats.
    assert sorted(map(everyone.count, ('s1', 's2', 's3'))) == [3, 3, 3], everyone


def unnamed_window(p):
    """A refusal for a window the pool has no name for counts for its seat; one
    with no reset proves nothing, and the session stays."""
    w = p.worker()
    native = w.opened()
    texts(w.run('t1', 'First'))
    origin = p.pin(native)
    p.limit(origin, 600, status='allowed')
    result = w.run('t2', 'Second')
    assert result['result'] == 'refused_before_work' and result['reason'] == 'quota', result
    assert p.pin(native) == origin and not p.rows('SELECT 1 FROM limits')
    p.limit(origin, 600, rateLimitType='seven_day_overage_included')
    texts(w.run('t3', 'Third'))
    assert p.pin(native) != origin


def own_turn_stays(p):
    """A turn that background work woke is not cut either."""
    w = p.worker()
    native = w.opened()
    texts(w.run('t1', 'Start it [fixture:background=300,wake_slow=3000]'))
    origin = p.pin(native)
    time.sleep(1)
    p.old_engine_saw(origin, p.limit(origin, 600))
    result = w.run('t2', 'Second')
    assert result == {'result': 'refused_before_work', 'reason': 'quota', 'reset': None}, result
    assert w.wait('late_text', 10), 'the report was lost'
    time.sleep(0.5)
    texts(w.run('t3', 'Second'))
    assert p.pin(native) != origin


def paid_use(p):
    """A seat that goes on past its plan's quota would be charged by use: for
    both engines it is out."""
    w = p.worker()
    native = w.opened()
    texts(w.run('t1', 'First'))
    origin = p.pin(native)
    resets = p.limit(origin, 600, status='allowed', isUsingOverage=True, serves=True)
    texts(w.run('t2', 'Second'))
    until('not recorded', lambda: p.rows('SELECT resets FROM limits WHERE email=?', p.email(origin)) == [(resets,)])
    texts(w.run('t3', 'Third'))
    assert p.pin(native) != origin


def paid_use_of_its_own(p):
    """The provider may name no plan window, only the paid use itself: then
    nobody knows when the plan's quota returns, and the seat is out for both
    engines until every window of the plan has passed."""
    w = p.worker()
    native = w.opened()
    texts(w.run('t1', 'First'))
    origin = p.pin(native)
    p.limit(origin, 600, status='allowed', rateLimitType='overage', isUsingOverage=True, serves=True)
    texts(w.run('t2', 'Second'))
    texts(w.run('t3', 'Third'))
    assert p.pin(native) != origin, f'it ran again on {origin}'
    (until_,), = p.rows('SELECT resets FROM limits WHERE email=?', p.email(origin))
    assert until_ - time.time() > 6.9 * 86400, until_
    other = '22222222-2222-4222-8222-222222222222'
    for _ in range(3):  # a round of the seats
        chosen = p.old_engine('select', {'home': str(p.root), 'workspace': str(p.root), 'native': other, 'resumed': False, 'original': None})
        assert chosen['slot'] != origin, chosen
        other = other[:-1] + str(int(other[-1]) + 1)


def paid_use_unrecorded(p):
    """The pool takes no record when a seat reports paid use: the session does
    not run until it does, also in another worker, and then elsewhere."""
    w = p.worker()
    native = w.opened()
    texts(w.run('t1', 'First'))
    origin = p.pin(native)
    w.send(*turn('t2', 'Second [fixture:slow=1500]'))
    until('the prompt did not arrive', lambda: times(w, 'Second'))
    p.file.chmod(0o644)
    p.limit(origin, 600, status='allowed', isUsingOverage=True, serves=True)
    assert w.wait('outcome', 15, turn='t2')['result']['result'] == 'completed'
    refused = {'result': 'refused_before_work', 'reason': 'unavailable', 'reset': None}
    assert w.run('t3', 'Third') == refused
    w.p.kill()
    w.p.wait()
    w = p.worker(native)
    w.opened()
    assert w.run('t4', 'Third') == refused
    p.file.chmod(0o600)
    texts(w.run('t5', 'Third'))
    assert p.pin(native) != origin and times(w, 'Third') == 1, (p.pin(native), w.history())
    assert p.rows('SELECT 1 FROM limits WHERE email=?', p.email(origin)), 'not recorded'


def on_paid_use(p, before=lambda kept: None):
    """A worker that knows of paid use which the pool did not take, then dies."""
    w = p.worker()
    native = w.opened()
    texts(w.run('t1', 'First'))
    origin = p.pin(native)
    w.send(*turn('t2', 'Second [fixture:slow=1500]'))
    until('the prompt did not arrive', lambda: times(w, 'Second'))
    p.file.chmod(0o644)
    before(next(w.state.glob('seat-out-*.json')))
    p.limit(origin, 600, status='allowed', isUsingOverage=True, serves=True)
    assert w.wait('outcome', 15, turn='t2')['result']['result'] == 'completed'
    assert w.run('t3', 'Third')['result'] == 'refused_before_work'
    w.p.kill()
    w.p.wait()
    return native, origin, next(w.state.glob('seat-out-*.json'))


def moved_off(p, native, origin, tid):
    w = p.worker(native)
    w.opened()
    texts(w.run(tid, 'Third'))
    assert p.pin(native) != origin, 'ran on the seat that is on paid use'
    assert p.rows('SELECT 1 FROM limits WHERE email=?', p.email(origin)), 'not recorded'
    w.p.kill()
    w.p.wait()


def paid_use_unreadable(p):
    """What an earlier worker kept cannot be read: no turn runs on a guess."""
    native, origin, kept = on_paid_use(p)
    p.file.chmod(0o600)
    text = kept.read_text()
    for damage in ('no json', '{}', '[{}]', None):
        kept.chmod(0) if damage is None else kept.write_text(damage)
        w = p.worker(native)
        w.opened()
        assert w.run('t4', 'Third')['result'] == 'refused_before_work', damage
        w.p.kill()
        w.p.wait()
        kept.chmod(0o600)
        kept.write_text(text)
    moved_off(p, native, origin, 't5')


def paid_use_no_rename(p):
    """The report cannot replace the file: it is written over it. With no file
    to write, the turn before is refused."""
    blocked = []

    def block(kept):
        blocked.append(kept.with_suffix('.tmp'))
        blocked[0].mkdir()
    native, origin, kept = on_paid_use(p, block)
    blocked[0].rmdir()
    p.file.chmod(0o600)
    moved_off(p, native, origin, 't5')
    kept.unlink()
    kept.mkdir()
    blocked[0].mkdir()
    w = p.worker(native)
    w.opened()
    assert w.run('t6', 'Fourth')['result'] == 'refused_before_work'


def paid_use_seat_moved(p):
    """The seat's directory moves before the pool records it: it stays out."""
    native, origin, kept = on_paid_use(p)
    p.file.chmod(0o600)
    pool = json.loads(p.file.read_text())
    seat = next(a for a in pool['accounts'] if a['slot'] == origin)
    old = pathlib.Path(seat['configurationDirectory'])
    new = old.with_name(old.name + '-moved')
    for source, target in ((old, new), (new, old)):
        source.rename(target)
        seat['configurationDirectory'] = str(target)
        p.file.write_text(json.dumps(pool))
        if target == new:  # the pool knows the session's history by its old path
            w = p.worker(native)
            w.opened()
            assert w.run('t4', 'Third')['result'] == 'refused_before_work'
            w.p.kill()
            w.p.wait()
    moved_off(p, native, origin, 't5')
    # A seat that left the pool keeps its limit for when it is back.
    kept.write_text(json.dumps([{'account': 'gone', 'until': int(time.time()) + 600}]))
    w = p.worker(native)
    w.opened()
    texts(w.run('t6', 'Fourth'))
    assert 'gone' in kept.read_text(), 'forgotten before the pool had it'


def paid_use_seats_renamed(p):
    """A slot without a name is called by its place in the list. The limit
    stays with the account it is of, and no other one gets it."""
    pool = json.loads(p.file.read_text())
    for account in pool['accounts']:
        del account['slot']
    p.file.write_text(json.dumps(pool))
    native, origin, _ = on_paid_use(p)
    first = next(a for a in pool['accounts'] if a['email'] == p.email(origin))
    pool['accounts'].remove(first)
    pool['accounts'].append(first)
    p.file.write_text(json.dumps(pool))
    p.file.chmod(0o600)
    moved_off(p, native, origin, 't4')
    assert not any('Third' in s for s in p.prompts(origin, native)), 'the seat on paid use got the prompt'
    assert [e for e, in p.rows('SELECT email FROM limits')] == [p.email(origin)], p.rows('SELECT * FROM limits')


def asked_to_continue(p, **seat):
    """A session whose goal asks to continue, its seat and how to say yes.
    `seat`: what the seat reports in the turn before."""
    w = p.worker()
    native = w.opened()
    texts(w.run('t1', 'First'))
    w.send(goal(1))
    assert w.wait('goal_synced', 5)
    origin = p.pin(native)
    if seat:
        p.limit(origin, 600, **seat)
    texts(w.run('t2', 'Second'))
    ask = w.wait('continuation_request', 5)

    def go():
        w.send({'op': 'continuation', 'request': ask['request'], 'decision': {'decision': 'continue', 'turn': 'tc'}})
        return w.wait('outcome', 20, turn='tc')['result']
    return w, native, origin, go


def goal_on_a_seat_that_is_out(p):
    """The old engine saw the seat run out while the core decided: the
    continuation never reaches it, and runs on another one."""
    w, native, origin, go = asked_to_continue(p)
    p.old_engine_saw(origin, int(time.time()) + 600)
    result = go()
    assert result['result'] == 'completed', result
    assert p.pin(native) != origin, f'it went on on {origin}'
    assert not [s for s in p.prompts(origin, native) if 'Write the report' in s], 'the seat that is out got it'
    assert times(w, 'Write the report') == 1, w.history()


def goal_after_paid_use(p):
    """The turn itself said that its seat is on paid use."""
    for kind in ('five_hour', 'overage'):
        w, native, origin, go = asked_to_continue(p, status='allowed', rateLimitType=kind, isUsingOverage=True, serves=True)
        result = go()
        assert result['result'] == 'completed', result
        assert p.pin(native) != origin, f'{kind}: it went on on {origin}'
        w.close()


def goal_without_the_pool(p):
    """Nobody can say whether the seat has quota: it does not go on."""
    w, native, origin, go = asked_to_continue(p)
    p.file.chmod(0o644)
    assert go() == {'result': 'refused_before_work', 'reason': 'unavailable', 'reset': None}
    assert not times(w, 'Write the report'), w.history()
    p.file.chmod(0o600)
    texts(w.run('t3', 'Third'))
    assert p.pin(native) == origin


def stopped(p):
    """A Stop while a refused turn gets another seat, or its Claude starts
    there: the prompt goes to nobody. The next turn runs there."""
    for wait in ('broker', 'start'):
        w = p.worker()
        native = w.opened()
        texts(w.run('t1', 'First'))
        origin = p.pin(native)
        p.limit(origin, 5)
        before = (w.state / 'claude.pid').read_text()
        stop = {'op': 'interrupt', 'turn': 't2'}
        if wait == 'broker':
            w.send(*turn('t2', f'Second {wait} [fixture:slow=1500]'))
            until('the prompt did not arrive', lambda: times(w, f'Second {wait}'))
            with p.held() as there:  # it is asked again once the seat refuses
                there()
                w.send(stop)
        else:
            for s in {'s1', 's2', 's3'} - {origin}:
                (p.seat(s) / 'slow-start').write_text('2')
            w.send(*turn('t2', f'Second {wait}'))
            until('the turn did not move', lambda: (w.state / 'claude.pid').read_text() not in ('', before), 20)
            w.send(stop)
        out = w.wait('outcome', 20, turn='t2')
        assert out and out['result']['result'] == 'interrupted', (wait, out)
        texts(w.run('t3', f'Third {wait}'))
        assert times(w, f'Second {wait}') == 1, (wait, w.history())  # on the seat that refused it
        assert p.pin(native) != origin and times(w, f'Third {wait}') == 1, (wait, w.history())
        w.close()
        (p.seat(origin) / 'limit.json').unlink()


def goal_stopped(p):
    """A Stop while the pool says whether the seat may go on: Claude does not."""
    w, native, origin, _ = asked_to_continue(p)
    ask = next(e for e in w.seen if e.get('event') == 'continuation_request')
    with p.held() as there:
        w.send({'op': 'continuation', 'request': ask['request'], 'decision': {'decision': 'continue', 'turn': 'tc'}})
        there()
        w.send({'op': 'interrupt', 'turn': 'tc'})
    out = w.wait('outcome', 20, turn='tc')
    assert out and out['result']['result'] == 'interrupted', out
    texts(w.run('t3', 'Third'))
    assert not times(w, 'Write the report') and times(w, 'Third') == 1, w.history()


def goal_changed(p):
    """The goal is paused or replaced while the pool says whether the seat may
    go on: what was granted for the goal before never runs."""
    for change in ('paused', 'replaced'):
        w, native, origin, _ = asked_to_continue(p)
        ask = next(e for e in w.seen if e.get('event') == 'continuation_request')
        objective = 'Check the front door' if change == 'replaced' else 'Write the report'
        status = 'paused' if change == 'paused' else 'active'
        with p.held() as there:
            w.send({'op': 'continuation', 'request': ask['request'], 'decision': {'decision': 'continue', 'turn': 'tc'}})
            there()
            w.send({'op': 'goal_sync', 'goal': {'objective': objective, 'revision': 2, 'status': status}})
        out = w.wait('outcome', 20, turn='tc')
        assert out and out['result']['result'] == 'refused_before_work', (change, out)
        texts(w.run('t3', f'Third {change}'))
        assert not times(w, 'Write the report') and not times(w, 'Check the front door'), (change, w.history())
        w.close()


def goal_brought(where, change, p):
    """A Stop, pause or replacement while the continuation's new Claude is
    brought (the second lookup of the seat, or its start, on the same seat or
    another one): it never gets the continuation."""
    w, native, origin, _ = asked_to_continue(p)
    ask = next(e for e in w.seen if e.get('event') == 'continuation_request')
    before = (w.state / 'claude.pid').read_text()
    if where == 'moved':
        p.old_engine_saw(origin, int(time.time()) + 600)
    else:
        (p.root / 'fail').touch()  # the first lookup, before the wait
    for s in ({'s1', 's2', 's3'} - {origin} if where == 'moved' else {origin} if where == 'same' else ()):
        (p.seat(s) / 'slow-start').write_text('2')
    controls = {
        'paused': {'op': 'goal_sync', 'goal': {'objective': 'Write the report', 'revision': 2, 'status': 'paused'}},
        'replaced': {'op': 'goal_sync', 'goal': {'objective': 'Check the front door', 'revision': 2, 'status': 'active'}},
        'interrupt': {'op': 'interrupt', 'turn': 'tc'},
    }
    grant = {'op': 'continuation', 'request': ask['request'], 'decision': {'decision': 'continue', 'turn': 'tc'}}
    if where == 'lookup':
        with p.held() as there:
            w.send(grant)
            there()
            w.send(controls[change])
    else:
        w.send(grant)
        until('Claude did not start again', lambda: (w.state / 'claude.pid').read_text() not in ('', before), 20)
        w.send(controls[change])
    out = w.wait('outcome', 20, turn='tc')
    expected = 'interrupted' if change == 'interrupt' else 'refused_before_work'
    assert out and out['result']['result'] == expected, (where, change, out)
    time.sleep(0.5)
    assert not times(w, 'Write the report') and not times(w, 'Check the front door'), (where, change, w.history())


def goal_recovers(p):
    """The pool cannot say once whether the seat may go on, and then gives the
    same one: the continuation runs there, once."""
    w, native, origin, go = asked_to_continue(p)
    (p.root / 'fail').touch()
    result = go()
    assert result['result'] == 'completed' and not (p.root / 'fail').exists(), result
    assert times(w, 'Write the report') == 1 and p.pin(native) == origin, w.history()


def unregistered(p):
    """The Claude of a moved turn gets nothing before the next worker could
    find it: where the lock cannot name it, it is ended."""
    w = p.worker()
    native = w.opened()
    texts(w.run('t1', 'First'))
    origin = p.pin(native)
    p.limit(origin, 600)
    for s in {'s1', 's2', 's3'} - {origin}:
        (p.seat(s) / 'slow-start').write_text('2')
    pid = w.state / 'claude.pid'
    before = pid.read_text()
    w.send(*turn('t2', 'Second'))
    until('the turn did not move', lambda: pid.read_text() not in ('', before), 20)
    new = int(pid.read_text())
    size = resource.prlimit(w.p.pid, resource.RLIMIT_FSIZE, (0, resource.RLIM_INFINITY))
    out = w.wait('outcome', 20, turn='t2')
    resource.prlimit(w.p.pid, resource.RLIMIT_FSIZE, size)
    assert out and out['result'] == {'result': 'refused_before_work', 'reason': 'unavailable', 'reset': None}, out
    assert times(w, 'Second') == 1, w.history()  # on the seat that refused it
    until('the Claude that nobody can find lives on', lambda: not runs(new))
    texts(w.run('t3', 'Second'))
    assert times(w, 'Second') == 2, w.history()


def through_the_core(p):
    """The person hears once that the message waits, with the earliest reset;
    it waits over a restart of the entry and is answered once, on that seat
    and in the same native session."""
    adapter = entry_adapter(p.target, p.route)
    adapter['args'] += ['--env', f'HOME={p.root}', *[x for o in p.options() for x in ('--option', o)]]
    e = Entry(str(pathlib.Path(p.target) / 'daimon-test-entry'), adapter['program'], profile=adapter['profile'],
              adapter_args=adapter['args'], adapters={p.route: adapter},
              conversations=[{'id': 'topic', 'harness': p.route, 'telegram': list(TOPIC)}],
              core={'turn_deadline_ms': 15000, 'interrupt_grace_ms': 1000, 'retry_backoff_ms': 400})
    try:
        u, _ = e.bot.send(*TOPIC, 'First')
        e.wait_outcome(lambda o: e.telegram_original(o, u), 'settled', timeout=30)
        (native,), = p.rows('SELECT native FROM pins')
        first = 's2' if p.pin(native) != 's2' else 's1'
        resets = {s: p.limit(s, 25 if s == first else 600) for s in ('s1', 's2', 's3')}
        u, _ = e.bot.send(*TOPIC, 'Second')
        e.wait_outcome(lambda o: e.telegram_original(o, u), 'retained_unsent', timeout=30)
        # The notice must reach Telegram before the restart: a delivery that
        # was sending when the entry died is uncertain and is never sent again.
        until('the quota notice is posted', lambda: any(
            'Not started' in m.get('text', '') for m in e.bot.messages(*TOPIC)), timeout=30)
        e.restart()
        obs = e.wait_outcome(lambda o: e.telegram_original(o, u), 'settled', timeout=60)
        told = [m['text'] for m in e.bot.messages(*TOPIC) if 'Not started' in m.get('text', '')]
        at = time.strftime('%H:%M on %Y-%m-%d', time.gmtime(resets[first] - 3 * 3600))
        assert told == [f'Not started (quota limit). Your message is kept and is sent again at {at} (UTC-3).'], told
        assert e.telegram_original(obs, u)['answers'] == 1 and p.pin(native) == first
        assert p.rows('SELECT COUNT(*) FROM pins') == [(1,)], 'another native session'
    finally:
        e.close()


CHECKS = [
    ('a turn refused before work runs once on another seat', moves),
    ('the Claude of a moved turn does not outlive its worker', worker_dies),
    ('every seat is tried before the turn is refused', every_seat),
    ('after work nothing runs again', after_work),
    ('a steered turn is not given again', steered),
    ('a session keeps its seat, also across a restart', stays),
    ('no seat left: the earliest reset, then it runs', nowhere),
    ('a session opens while no seat is free', opens_without_a_seat),
    ('a limit the old engine saw counts here, and back', told_by_the_old_engine),
    ('a session from before the pool keeps its seat', from_before),
    ('no other way to pay reaches Claude', no_other_payment),
    ('a goal goes on on another seat', goal_moves),
    ('background work is not cut', background_stays),
    ('a turn that background work woke is not cut', own_turn_stays),
    ('a move held up past the bound is told once', blocked_move_alerts),
    ('a move that is no longer needed ends its alert', blocked_move_not_needed),
    ('no seat to move to is no held-up move', nowhere_to_move),
    ('a refusal counts by its own reset only', unnamed_window),
    ('a seat on paid use is out', paid_use),
    ('a seat on paid use is out, whatever window it names', paid_use_of_its_own),
    ('paid use counts until the pool has it', paid_use_unrecorded),
    ('what is known of the seats cannot be read', paid_use_unreadable),
    ('paid use is kept where no file can be replaced', paid_use_no_rename),
    ('paid use stays with a seat that moved', paid_use_seat_moved),
    ('paid use stays with a seat that has another name', paid_use_seats_renamed),
    ('a goal leaves a seat that is out', goal_on_a_seat_that_is_out),
    ('a goal leaves a seat on paid use', goal_after_paid_use),
    ('a goal waits for the pool', goal_without_the_pool),
    ('a stopped turn goes to no other seat', stopped),
    ('a goal that is stopped while the pool is asked does not go on', goal_stopped),
    ('a goal that changes while the pool is asked does not go on', goal_changed),
    ('a goal goes on on the same seat once the pool answers again', goal_recovers),
    *[(f'a goal {change} while its Claude is brought ({where}) does not go on', functools.partial(goal_brought, where, change))
      for where in ('lookup', 'same', 'moved') for change in ('paused', 'replaced', 'interrupt')],
    ('a Claude that cannot be registered gets no input', unregistered),
    ('without the pool there is no seat', pool_gone),
    ('both engines share one round robin', both_engines),
    ('the person hears once and the message waits', through_the_core),
]


def main():
    target, routes = sys.argv[1], sys.argv[2:] or BOTH
    failed = 0
    for route in routes:
        for name, fn in CHECKS:
            p = Pool(target, route)
            try:
                fn(p)
                print('PASS', route, name, flush=True)
            except Exception as ex:  # noqa: BLE001
                failed += 1
                print('FAIL', route, name + ':', repr(ex)[:900], flush=True)
            finally:
                p.done()
    sys.exit(1 if failed else 0)


if __name__ == '__main__':
    main()
