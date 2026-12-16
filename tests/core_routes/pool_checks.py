#!/usr/bin/env python3
"""Checks of the Claude account pool in the new core's adapter (#1628, step
2), on both stream-JSON profiles. The pool is the old engine's own broker
(adapters/claude/account-pool.py) over a pool file, a state directory and
seats made here; Claude is the native fixture. No account, no network.

usage: pool_checks.py TARGET_DIR [claude-agent-sdk|claude-sdk]...
"""
import json
import os
import pathlib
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

    @staticmethod
    def email(slot):
        return f'{slot}@private.example'

    def seat(self, slot):
        return self.root / 'pool' / slot

    def options(self):
        return [f'account-pool={self.file}', f'account-pool-broker={BROKER}']

    def worker(self, native=None, options=None, env=()):
        options = self.options() if options is None else options
        w = Worker(self.target, self.route, options=options, native=native, root=self.root,
                   env=[f'HOME={self.root}', *env])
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
    session with its history. Both engines read where it went and why."""
    w = p.worker()
    native = w.opened()
    texts(w.run('t1', 'First'))
    origin = p.pin(native)
    resets = p.limit(origin, 600)
    answer = texts(w.run('t2', 'Second [fixture:reply=Served]'))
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
    for pid in left:
        os.kill(pid, signal.SIGSTOP)  # it does not see its worker go
    w.p.kill()
    w.p.wait()
    try:
        p.worker(native).opened()
        left = {pid for pid in left if pathlib.Path(f'/proc/{pid}').exists()}
        assert not left, 'opened beside the Claude of a dead worker'
    finally:
        for pid in left:
            if pathlib.Path(f'/proc/{pid}').exists():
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
        e.restart()
        obs = e.wait_outcome(lambda o: e.telegram_original(o, u), 'settled', timeout=60)
        told = [m['text'] for m in e.bot.messages(*TOPIC) if 'Not started' in m.get('text', '')]
        at = time.strftime('%H:%M on %Y-%m-%d', time.gmtime(resets[first] - 3 * 3600))
        assert told == [f'Not started (quota limit). Your message is kept and is sent again at {at} (UTC-3).'], told
        assert e.telegram_original(obs, u)['answers'] == 1 and p.pin(native) == first
        assert p.rows('SELECT COUNT(*) FROM pins') == [(1,)], 'another native session'
    finally:
        e.close()


def console_refuses(p):
    argv = [program(p.target, 'claude-console'), '--profile', 'console', '--state-dir', str(p.root / 'state'),
            *[a.replace('{state_dir}', str(p.root / 'state')) for a in adapter_args('claude-console')],
            *[x for o in p.options() for x in ('--option', o)]]
    (p.root / 'ws').mkdir()
    ask = {'op': 'open', 'session': 's~1', 'conversation': 'c', 'workspace': str(p.root / 'ws'), 'identity': 'k@body',
           'native_session': None, 'seed': None, 'config': {'routes': [], 'placeholders': []}, 'recovering': []}
    r = subprocess.run(argv, input=json.dumps(ask) + '\n', capture_output=True, text=True, env={}, timeout=30)
    assert 'open_failed' in r.stdout and 'no account pool' in r.stdout, r.stdout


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
    ('a refusal counts by its own reset only', unnamed_window),
    ('a seat on paid use is out', paid_use),
    ('without the pool there is no seat', pool_gone),
    ('both engines share one round robin', both_engines),
    ('the person hears once and the message waits', through_the_core),
    ('the console takes no pool', console_refuses),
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
