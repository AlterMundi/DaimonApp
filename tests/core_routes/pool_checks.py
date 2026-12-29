#!/usr/bin/env python3
"""Checks of the Claude account pool in the new core's adapter (#1628, step
2), on both stream-JSON profiles. The pool is the old engine's own broker
(adapters/claude/account-pool.py) over a pool file, a state directory and
seats made here; Claude is the native fixture. No account, no network.

The checks of a body with no login go through the seat proxy itself
(adapters/claude/seat-proxy.py) over such a pool, in front of the false
provider of its own tests (adapters/claude/seat-proxy-test.py).

usage: pool_checks.py TARGET_DIR [claude-agent-sdk|claude-sdk]...
"""
import contextlib
import functools
import hashlib
import importlib.util
import json
import os
import pathlib
import re
import resource
import shutil
import signal
import socket
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import traceback

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / 'core_journeys'))
from claude_checks import BOTH, Worker, goal, steer, texts, turn, until  # noqa: E402
from harness import TOPIC, Entry  # noqa: E402
from routes import adapter_args, entry_adapter, program  # noqa: E402

BROKER = str(pathlib.Path(__file__).resolve().parents[2] / 'adapters' / 'claude' / 'account-pool.py')
MCP_SERVER = str(pathlib.Path(__file__).resolve().parents[1] / 'native_fixtures' / 'mcp_server.py')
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
    def __init__(self, target, route, seats=('s1', 's2', 's3'), proactive=False):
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
            'proactiveMoves': proactive,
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

    def worker(self, native=None, options=None, env=(), extra=(), config=None):
        options = self.options() if options is None else options
        w = Worker(self.target, self.route, options=options, native=native, root=self.root,
                   env=[f'HOME={self.root}', *env], extra=extra, config=config)
        self.workers.append(w)
        return w

    def limit(self, slot, seconds, **more):
        """The provider refuses this seat for so long; nobody knows yet."""
        resets = int(time.time()) + seconds
        path = self.seat(slot) / 'limit.json'
        tmp = path.with_suffix('.tmp')
        tmp.write_text(json.dumps({'resetsAt': resets, 'rateLimitType': 'five_hour', **more}))
        tmp.replace(path)
        return resets

    def old_engine(self, operation, request=None):
        """The old engine's worker asks its broker."""
        r = subprocess.run([sys.executable, '-B', BROKER, operation, str(self.file)], input=json.dumps(request or {}),
                           capture_output=True, text=True, check=True)
        return json.loads(r.stdout) if r.stdout.strip() else None

    def used(self, slot, utilization):
        """The provider told one engine how much of the seat's five hours is used."""
        self.old_engine('observe', {'configurationDirectory': str(self.seat(slot)), 'observations': [
            {'window': 'five_hour', 'status': 'allowed', 'utilization': utilization,
             'resetsAt': int(time.time()) + 3600}]})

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


@functools.cache
def far():
    """The seat proxy's own tests: its program, a false provider and a client."""
    spec = importlib.util.spec_from_file_location('seat_proxy_test', pathlib.Path(BROKER).with_name('seat-proxy-test.py'))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class Proxied(Pool):
    """A body with no login: its Claude goes out by a socket to the seat proxy
    of this pool, in front of the false provider."""

    def __init__(self, target, route, provider=None, **more):
        super().__init__(target, route, **more)
        self.sock, self.p = self.root / 'body' / 'claude.sock', None
        for s in ('s1', 's2', 's3'):
            path = self.seat(s) / '.credentials.json'
            path.write_text(json.dumps({'claudeAiOauth': {'accessToken': f'token-{s}', 'expiresAt': int((time.time() + 7200) * 1000)}}))
            path.chmod(0o600)
        self.provider = far().http.server.ThreadingHTTPServer(('127.0.0.1', 0), provider or far().Provider)
        threading.Thread(target=self.provider.serve_forever, daemon=True).start()
        for kept in (far().Provider.seen, far().Provider.limited, far().Provider.unauthorized, far().Provider.transient):
            kept.clear()
        self.up()

    def up(self):
        path = self.root / 'seat-proxy.json'
        path.write_text(json.dumps({
            'pool': str(self.file), 'state': str(self.root / 'seat-proxy-state'),
            'upstream': {'host': '127.0.0.1', 'port': self.provider.server_address[1], 'tls': False},
            'bodies': {'far': {'socket': str(self.sock), 'dailyRequests': 500}}}))
        path.chmod(0o600)
        self.sock.unlink(missing_ok=True)
        self.p = subprocess.Popen([sys.executable, '-B', str(pathlib.Path(BROKER).with_name('seat-proxy.py')), 'serve', str(path)],
                                  stdout=subprocess.DEVNULL)

        def serves():
            try:
                far().UnixHTTPConnection(str(self.sock)).connect()
            except OSError:
                return False
            return True
        until('the seat proxy does not serve', serves, 20)

    def cap(self, used):
        """The body has used up its requests of the day, or none of them."""
        with contextlib.closing(sqlite3.connect(self.root / 'seat-proxy-state' / 'seat-proxy.sqlite3', timeout=10)) as db, db:
            db.execute('UPDATE requests SET count=?', (500 if used else 0,))

    def down(self):
        """It ends, and leaves its socket with nobody behind it."""
        if self.p:
            self.p.kill()
            self.p.wait(10)
            self.p = None

    @contextlib.contextmanager
    def hung(self, full=True):
        """A proxy that listens and takes nobody: its queue is full, so
        connecting itself waits; or not `full`, and nobody answers."""
        self.down()
        self.sock.unlink(missing_ok=True)
        waiting = []
        with socket.socket(socket.AF_UNIX) as listener:
            listener.bind(str(self.sock))
            listener.listen(0 if full else 64)
            while full:
                waiting.append(socket.socket(socket.AF_UNIX))
                waiting[-1].setblocking(False)
                try:
                    waiting[-1].connect(str(self.sock))
                except BlockingIOError:
                    break
            try:
                yield
            finally:
                for one in waiting:
                    one.close()

    @contextlib.contextmanager
    def instead(self, handler):
        """Another server on the body's socket."""
        self.down()
        self.sock.unlink(missing_ok=True)
        server = far().proxy.UnixServer(str(self.sock), handler)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            yield
        finally:
            server.shutdown()
            server.server_close()

    def options(self):
        return ['seat-proxy=on']

    def way(self):
        """Where the proxy is, in the adapter's `--env`."""
        return [f'ANTHROPIC_UNIX_SOCKET={self.sock}', 'ANTHROPIC_BASE_URL=http://localhost', 'CLAUDE_CODE_SUBSCRIPTION_TYPE=team']

    def worker(self, *args, env=(), **more):
        return super().worker(*args, env=[*self.way(), *env], **more)

    def refuse(self, how, seats=('s1', 's2', 's3'), resets=3600):
        """The provider refuses these seats: `limited`, `unauthorized`, or
        `transient`, which is once each."""
        far().Provider.resets = resets
        getattr(far().Provider, how).update(f'Bearer token-{s}' for s in seats)

    def serves(self):
        """The seats have quota, and the pool goes by the reset it was told."""
        far().Provider.limited.clear()

    def serve_again(self):
        """The seats serve, and the pool knows."""
        self.serves()
        with contextlib.closing(sqlite3.connect(self.root / 'pool' / 'state' / 'rotation.sqlite3', timeout=10)) as db, db:
            db.execute('DELETE FROM limits')
            db.execute('DELETE FROM usage')

    def asked(self, needle):
        """How many requests with this text reached the provider."""
        return sum(needle.encode() in s['body'] for s in far().Provider.seen)

    def origin(self, text):
        """Who the proxy was told began the turn that this text opened or joined."""
        found = self.rows('SELECT origin FROM breaker_origins WHERE digest=?', far().pooler.turn_digest(text))
        return found[0][0] if found else None

    def counted(self):
        """When the breaker last saw a person in the session, and the automatic
        turns since."""
        (found,) = self.rows('SELECT human_at, turns FROM breaker')
        return found

    def done(self):
        self.down()
        self.provider.shutdown()
        self.provider.server_close()
        super().done()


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
    texts(w.run('t1', 'First [fixture:usage=11+22]'))
    origin = p.pin(native)
    told = json.loads((w.state / 'usage.json').read_text())['windows']
    assert [(u['minutes'], round(u['used_percent'])) for u in told] == [(300, 11), (10080, 22)], told
    resets = p.limit(origin, 600)
    for seat in ('s1', 's2', 's3'):
        if seat != origin:
            p.used(seat, 0.4)
    prepare, commit = turn('t2', 'Second [fixture:reply=Served]')
    prepare['inputs'][0]['attachments'] = [{'name': 'photo.jpg', 'media_type': 'image/jpeg', 'bytes': 9, 'digest': f'sha256:{picture}'}]
    w.send(prepare, commit)
    answer = texts(w.wait('outcome', 15, turn='t2')['result'])
    shown = [i for r in w.state.glob('native-*.json') for i in json.loads(r.read_text())['images'].values()]
    assert shown == [[['image/jpeg', picture]]] * 2, f'the other seat was not shown the picture: {shown}'
    assert answer == ['Served'], answer
    target = p.pin(native)
    assert target != origin, f'it stayed on {origin}'
    # The seat an entry's /status tells: the slot, never the account.
    reported = json.loads((w.state / 'seat.json').read_text())
    assert reported == {'harness': 'claude', 'slot': target}, reported
    # And how much of it is used, as another session on it was told: not of the seat it left.
    told = json.loads((w.state / 'usage.json').read_text())['windows']
    assert [(u['minutes'], round(u['used_percent'])) for u in told] == [(300, 40)], told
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


def moves_with_servers(p):
    """The Claude on the other seat connects its MCP servers anew: the prompt
    waits for the slow one as in any new Claude, and names the one that is
    missing there."""
    down = p.root / 'down'
    chosen = p.root / 'mcp-list.json'
    chosen.write_text(json.dumps({'servers': [
        {'name': name, 'command': sys.executable, 'args': [MCP_SERVER, *more]}
        for name, more in (('drive', ('--slow', '3')), ('notes', ('--down', str(down))))]}))
    chosen.chmod(0o600)
    w = p.worker(extra=['--mcp-servers', str(chosen)])
    native = w.opened()
    texts(w.run('t1', 'First'))
    origin = p.pin(native)
    p.limit(origin, 600)
    down.touch()
    assert texts(w.run('t2', 'Second [fixture:reply=Served]')) == ['Served']
    waited = time.time() - (w.state / 'claude.pid').stat().st_mtime
    assert p.pin(native) != origin, 'it did not move'
    assert waited > 2.5, f'the prompt went {waited:.1f} s after its Claude began'
    refused, served = [h for h in w.history() if 'Second' in h]
    line = 'were not connected when this message was sent: notes.'
    assert (line in refused, line in served) == (False, True), (refused, served)


HANGS = '''
import sys, time
def say(what):
    open(sys.argv[1], 'a').write(f'{what} {time.time()}\\n')
say('start')
for line in sys.stdin:
    pass
say('end')
'''


def trial_ends(p):
    """A server that Claude gave up and that hangs is tried beside the turns:
    a Stop ends the trial, and so does the next Claude before it begins."""
    down, log, chosen = p.root / 'down', p.root / 'trials', p.root / 'mcp-list.json'
    down.touch()
    chosen.write_text(json.dumps({'servers': [
        {'name': 'notes', 'command': sys.executable, 'args': ['-c', HANGS, str(log), '--down', str(down)]}]}))
    chosen.chmod(0o600)

    def said():
        return [line.split() for line in log.read_text().splitlines()] if log.exists() else []
    w = p.worker(extra=['--mcp-servers', str(chosen)])
    native = w.opened()
    texts(w.run('t1', 'First'))
    assert not said(), 'tried for a new Claude'
    w.send(*turn('t2', 'Second [fixture:slow=9000]'))
    until('the prompt did not arrive', lambda: times(w, 'Second'), 15)
    assert [what for what, _ in said()] == ['start'], said()
    w.send({'op': 'interrupt', 'turn': 't2'})
    assert w.wait('outcome', 10, turn='t2')['result']['result'] == 'interrupted'
    until('the Stop left the trial', lambda: len(said()) == 2, 4)
    texts(w.run('t3', 'Third'))
    until('it is not tried again', lambda: len(said()) == 3)
    p.limit(p.pin(native), 600)
    texts(w.run('t4', 'Fourth'))
    assert [what for what, _ in said()] == ['start', 'end'] * 2, said()
    assert float(said()[3][1]) < (w.state / 'claude.pid').stat().st_mtime, 'two of it could run'


def after_left_work(p):
    """A new worker's Claude first ends a native turn of its own, about a
    command the one before left, with a result that names no message (#1921).
    The person's prompt given meanwhile is not over by it: it is answered, and
    refused for quota it runs on another seat like any other."""
    w = p.worker()
    native = w.opened()
    texts(w.run('t1', 'First'))
    origin = p.pin(native)
    for tid, out in (('t2', False), ('t3', True)):
        w.close()
        (p.seat(origin) / 'leftover').touch()
        if out:
            p.limit(origin, 600)
        w = p.worker(native)
        w.opened()
        said = w.run(tid, f'Turn {tid} [fixture:reply=Served]')
        assert not (p.seat(origin) / 'leftover').exists(), 'nothing was left over'
        assert texts(said) == ['Served'], said
        assert (p.pin(native) != origin) == out, p.pin(native)
        assert times(w, f'Turn {tid}') == 1 + out, w.history()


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


def dies_in_a_move(another, p):
    """A worker killed while its session moves to another directory leaves the
    history there: the next one finds it, also where a seat that it left has a
    copy."""
    w = p.worker()
    native = w.opened()
    texts(w.run('t1', 'First'))
    if another:
        p.limit(p.pin(native), 600)
    texts(w.run('t2', 'Second'))
    there = p.root / 'there#silent'
    there.mkdir()
    before = p.prompts(p.pin(native), native)
    places = p.seat(p.pin(native)) / 'projects'
    move = {'op': 'relocate', 'workspace': str(there)}
    w.send(move)

    def left():
        if w.wait('relocate_failed', 0.05):  # Claude was not idle yet
            w.send(move)
        return list(places.glob(f'*there-silent/{native}.jsonl'))
    until('the history did not move', left, 20)
    w.p.kill()
    w.p.wait()
    w = p.worker(native)
    assert w.opened() == native
    assert texts(w.run('t3', 'Third [fixture:reply=Served]')) == ['Served']
    after = p.prompts(p.pin(native), native)
    assert after[:len(before)] == before and 'Third' in after[-1], (before, after)


def told(w, message):
    """How each prompt that carried it began: how often it was refused, or None."""
    given = [json.loads(p.read_text())['history'] for p in w.state.glob('native-*.json')]
    texts = [h['text'] for g in given for h in g if message in h['text']]
    found = [re.match(r"\[Refusal context: the model's provider refused, (.*?), what", t) for t in texts]
    return [f[1] if f else t if 'Refusal context' in t else None for f, t in zip(found, texts)]


def refusals_told(p):
    """Each prompt after a refusal says how often it was refused and that a
    copy above is not the person's: in the turn that changes seat, in the one
    that comes after no seat had quota, and over a restart. No other does."""
    w = p.worker()
    native = w.opened()
    texts(w.run('t1', 'First'))
    last = 's3' if p.pin(native) != 's3' else 's2'
    for s in {'s1', 's2', 's3'} - {last}:
        p.limit(s, 600)
    texts(w.run('t2', 'Second'))
    assert (told(w, 'First'), told(w, 'Second')) == ([None], [None, 'once', '2 times']), w.history()
    p.limit(last, 600)
    assert w.run('t3', 'Third')['reason'] == 'quota'
    (p.seat(last) / 'limit.json').unlink()
    with contextlib.closing(sqlite3.connect(p.root / 'pool' / 'state' / 'rotation.sqlite3', timeout=10)) as db, db:
        db.execute('DELETE FROM limits WHERE email LIKE ?', (f'{last}@%',))
    w.close()
    w = p.worker(native=native)
    w.opened()
    texts(w.run('t4', 'Third again'))
    texts(w.run('t5', 'Fourth'))
    assert (told(w, 'Third again'), told(w, 'Fourth')) == (['at least once'], [None]), w.history()


def never_given(p):
    """No seat could take a goal's step, which went nowhere: the next prompt
    speaks of no refusal."""
    w, _, _, go = asked_to_continue(p)
    for s in ('s1', 's2', 's3'):
        p.old_engine_saw(s, int(time.time()) + 600)
    result = go()
    assert (result['result'], result.get('reason')) == ('refused_before_work', 'quota'), result
    assert not times(w, 'Write the report'), w.history()
    with contextlib.closing(sqlite3.connect(p.root / 'pool' / 'state' / 'rotation.sqlite3', timeout=10)) as db, db:
        db.execute('DELETE FROM limits')
    w.send(goal(2, 'paused'))
    texts(w.run('t3', 'Third'))
    assert told(w, 'Third') == [None], w.history()


def returns(p):
    """A session goes back at once to a seat it left: Claude wrote lines of its
    own there as it ended, and they went with it. No copy is set aside, and
    the history has every turn."""
    w = p.worker()
    native = w.opened()
    texts(w.run('t0', 'First'))
    (w.state / 'closes').touch()
    been = [p.pin(native)]
    for n in range(4):
        p.limit(been[-1], 600)
        assert texts(w.run(f'm{n}', f'Move {n} [fixture:reply=Served {n}]')) == [f'Served {n}']
        been.append(p.pin(native))
        assert been[-1] != been[-2], been
        (p.seat(been[-2]) / 'limit.json').unlink()
        with contextlib.closing(sqlite3.connect(p.root / 'pool' / 'state' / 'rotation.sqlite3', timeout=10)) as db, db:
            db.execute('DELETE FROM limits')
            db.execute('DELETE FROM usage')
    assert len(set(been)) < len(been), been
    asked = p.prompts(been[-1], native)
    assert all(any(f'Move {n}' in said for said in asked) for n in range(4)) and 'First' in asked[0], asked
    assert not list(p.root.glob('pool/**/*.diverged-*')), 'a copy was set aside'
    [now] = p.seat(been[-1]).glob(f'projects/*/{native}.jsonl')
    for left in p.root.glob(f'pool/s?/projects/*/{native}.jsonl'):
        assert now.read_bytes().startswith(left.read_bytes()), f'{left} has lines that the session lost'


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
    assert told(w, 'Write the report') == [None, 'once'], w.history()


NOTE = 'this session moved to another Claude account'


def noted(w):
    """What told the model that a move cut its work: messages of their own,
    never part of anyone's prompt."""
    told = [h for h in w.history() if NOTE in h]
    assert all(h.lstrip().startswith('<task-notification>') for h in told), told
    return told


def told_late(w, turn):
    """What Claude said of the cut work went where that work belonged."""
    def said():
        return [e for e in seen(w, 'late_text') if NOTE in e['text']]
    def heard():
        w.wait('late_text', 0.2)
        return said()
    until('nothing was said of the cut work', lambda: said() or heard(), 20)
    assert [e.get('turn') for e in said()] == [turn], said()


def out_with_work(p):
    """A session with a subagent in the background, whose seat runs out."""
    w = p.worker()
    native = w.opened()
    texts(w.run('t1', 'Start it [fixture:background=9000,task_type=local_agent]'))
    origin = p.pin(native)
    pid = int((w.state / 'claude.pid').read_text())
    p.old_engine_saw(origin, p.limit(origin, 600))
    return w, native, origin, pid


def background_moves(p):
    """A seat that is out serves no background work either: at the next turn
    boundary it is cut, the session moves at once, and the model is told what
    to take up again, by the work's own ids (#1794). Nothing is held up,
    nothing alerts."""
    w, native, origin, pid = out_with_work(p)
    texts(w.run('t2', 'Second'))
    assert p.pin(native) != origin, 'it stayed'
    assert not runs(pid), 'the Claude that held the work lives on'
    note, = noted(w)
    assert 'work (local_agent)' in note and 'quota' in note and 'Second' not in note, note
    assert times(w, 'Second') == 1, w.history()
    told_late(w, 't1')
    assert not p.rows('SELECT 1 FROM move_blocks') and not p.rows("SELECT 1 FROM breaker_alerts WHERE tier='blocked'")
    texts(w.run('t3', 'Third'))
    assert len(noted(w)) == 1, 'told twice'
    assert not list(w.state.glob('seat-cut-*.json')), 'kept after Claude read it'


def init_keeps_running_work(p):
    """Claude says init with every prompt: a second ordinary request on the
    same process does not tell the core that its running task ended
    (SabioAstra, #1801 r2, point 2). It stays listed until it really ends."""
    w = p.worker()
    w.opened()
    texts(w.run('t1', 'Long [fixture:background=9000,task_type=local_agent]'))
    pid = int((w.state / 'claude.pid').read_text())
    texts(w.run('t2', 'Second'))
    texts(w.run('t3', 'Third'))
    w.wait('background', 0.5)
    assert int((w.state / 'claude.pid').read_text()) == pid, 'another Claude'
    lists = [e['tasks'] for e in seen(w, 'background')]
    first = lists.index(['work (local_agent)'])
    assert all(t == ['work (local_agent)'] for t in lists[first:]), lists


def finished_work_is_not_cut(p):
    """The cut uses the list of background tasks the core is told of (#1798):
    a task that finished (its notification) before the seat ran out is not
    told as cut; the one still running is, by its own task and tool ids. When
    the cut Claude ends, the core hears that no background work is left."""
    w = p.worker()
    native = w.opened()
    texts(w.run('t1', 'Long [fixture:background=9000,task_type=local_agent]'))
    texts(w.run('t1b', 'Short [fixture:background=300]'))
    lists = lambda: [e['tasks'] for e in seen(w, 'background')]  # noqa: E731
    def short_done():
        w.wait('background', 0.2)
        return lists() and lists()[-1] == ['work (local_agent)']
    until('the short task did not end', short_done, 20)
    # Its notification woke a native turn of its own, which reports and ends.
    def reported():
        w.wait('late_text', 0.2)
        return [e for e in seen(w, 'late_text') if 'Background report' in e['text']]
    until('the short task did not report', reported, 20)
    assert ['work (local_agent)', 'work (local_bash)'] in lists(), lists()
    origin = p.pin(native)
    pid = int((w.state / 'claude.pid').read_text())
    p.old_engine_saw(origin, p.limit(origin, 600))
    texts(w.run('t2', 'Second'))
    assert p.pin(native) != origin and not runs(pid)
    note, = noted(w)
    assert note.count('<task-notification>') == 1, note
    assert 'work (local_agent)' in note and 'local_bash' not in note, note
    assert '<task-id>task-bg-' in note and '<tool-use-id>bg-' in note, note
    assert lists()[-1] == [], lists()
    told_late(w, 't1')


def completed_while_the_broker_is_asked(p, also_long, anon=False):
    """A task completes while the broker is asked for a seat, before the cut
    (#1801 review r2, point 1): its completion wins. It is never told as
    killed or to be started again; a task still running is, by its ids."""
    w = p.worker()
    native = w.opened()
    if also_long:
        texts(w.run('t0', 'Long [fixture:background=60000,task_type=local_agent]'))
    texts(w.run('t1', 'Short [fixture:background=2500,wake=notice' + (',list_anon=1]' if anon else ']')))
    origin = p.pin(native)
    marker = p.seat(origin) / 'notified'
    pid = int((w.state / 'claude.pid').read_text())
    p.old_engine_saw(origin, p.limit(origin, 600))
    with p.held() as asked:
        w.send(*turn('t2', 'Second'))
        asked()
        assert not marker.exists(), 'it completed before the lookup'
        until('the short task did not complete', marker.exists, 20)
    out = w.wait('outcome', 30, turn='t2')
    assert out and out['result']['result'] == 'completed', out
    assert p.pin(native) != origin and not runs(pid)
    done, = marker.read_text().split()
    note, = noted(w)
    blocks = note.split('<task-notification>')[1:]
    short = [b for b in blocks if f'<task-id>{done}</task-id>' in b]
    assert len(short) == 1, note
    assert '<status>completed</status>' in short[0] and 'Start it again' not in short[0], note
    assert 'killed' not in short[0] and 'do not start it again' in short[0], note
    long_ = [b for b in blocks if done not in b]
    if also_long:
        assert len(long_) == 1 and '<status>killed</status>' in long_[0], note
        assert 'work (local_agent)' in long_[0] and '<tool-use-id>bg-' in long_[0], note
    else:
        assert not long_ and 'Start it again' not in note, note
    assert times(w, 'Second') == 1, w.history()
    if anon:
        # The tool id came with the completion only: the answer about that
        # work still goes to the turn that started it (#1801 review r3).
        assert '<tool-use-id>bg-' in short[0], note
        told_late(w, 't1')


def task_id_used_again(p):
    """A later process uses a task id again, with another tool call, while
    the earlier cut is not heard yet (its notice refused): the later cut keeps
    both, each by its own tool id (#1801 review r3, point 1)."""
    w = p.worker()
    native = w.opened()
    long_ = 'background=60000,task_type=local_agent,task_id=task-same'
    texts(w.run('t1', f'First [fixture:{long_}]'))
    first = p.pin(native)
    for s in ('s1', 's2', 's3'):
        (p.seat(s) / 'busy-notice').write_text('0')
    p.old_engine_saw(first, p.limit(first, 600))
    texts(w.run('t2', 'Second', 30))
    second = p.pin(native)
    assert second != first and list(w.state.glob('seat-cut-*.json'))
    (p.seat(second) / 'busy-notice').write_text('0')
    texts(w.run('t3', f'Third [fixture:{long_}]', 30))
    assert p.pin(native) == second and list(w.state.glob('seat-cut-*.json'))
    p.old_engine_saw(second, p.limit(second, 600))
    texts(w.run('t4', 'Fourth', 30))
    assert p.pin(native) not in (first, second)
    note = noted(w)[-1]
    blocks = [b for b in note.split('<task-notification>')[1:] if '<task-id>task-same</task-id>' in b]
    tools = {b.split('<tool-use-id>')[1].split('</tool-use-id>')[0] for b in blocks}
    assert len(blocks) == 2 and len(tools) == 2, note
    assert all('<status>killed</status>' in b for b in blocks), note


def stopped_before_commit(p):
    """The move cuts the work as a turn is prepared, and that turn is stopped
    before it is committed: the work is still taken up again, as the work of
    its own turn, and the next request, which has nothing to do with it, does
    not carry it."""
    w, native, origin, pid = out_with_work(p)
    prepare, _ = turn('t2', 'Second')
    w.send(prepare)
    assert w.wait('prepared', 20, turn='t2'), w.seen[-5:]
    # The core never committed it: a Stop settles nothing, and nothing
    # starts until the next request is given.
    w.send({'op': 'interrupt', 'turn': 't2'})
    assert p.pin(native) != origin and not runs(pid)
    quiet(w)
    texts(w.run('t3', 'Unrelated'))
    told_late(w, 't1')
    prompt, = [h for h in w.history() if 'Unrelated' in h]
    assert NOTE not in prompt, prompt
    assert len(noted(w)) == 1 and not times(w, 'Second'), w.history()


def quiet(w, seconds=1.5):
    """Nothing starts in Claude meanwhile: no message, no late text."""
    before = len(w.history())
    time.sleep(seconds)
    w.wait('late_text', 0.1)
    assert len(w.history()) == before and not [e for e in seen(w, 'late_text') if NOTE in e['text']], w.history()


def restarted_before_commit(p):
    """The worker dies after the move cut the work and before Claude heard of
    it: the next worker of the session opens without starting anything, and
    tells it with the first prompt it is given, before that prompt."""
    w, native, origin, pid = out_with_work(p)
    for s in {'s1', 's2', 's3'} - {origin}:
        (p.seat(s) / 'slow-start').write_text('3')
    prepare, _ = turn('t2', 'Second')
    w.send(prepare)
    until('the work was not cut', lambda: not runs(pid), 20)
    assert list(w.state.glob('seat-cut-*.json')), 'what was cut is not kept'
    w.p.kill()
    w.p.wait()
    for s in ('s1', 's2', 's3'):
        (p.seat(s) / 'slow-start').unlink(missing_ok=True)
    w = p.worker(native)
    w.opened()
    quiet(w)
    assert not noted(w), w.history()
    texts(w.run('t3', 'Unrelated'))
    told_late(w, None)
    note, = noted(w)
    assert 'work (local_agent)' in note, note
    prompt, = [h for h in w.history() if 'Unrelated' in h]
    assert NOTE not in prompt and len(noted(w)) == 1, w.history()
    assert p.pin(native) != origin and not list(w.state.glob('seat-cut-*.json'))


def notice_refused(p):
    """The new seat answers the notice of the cut work with 529 while the
    turn's prompt waits for it: that ends no turn of the core. The prompt
    then runs once, as its own turn. The notice is told again with the next
    prompt only, never on the adapter's own."""
    w, native, origin, pid = out_with_work(p)
    for s in {'s1', 's2', 's3'} - {origin}:
        (p.seat(s) / 'busy-notice').write_text('1')
    out = w.run('t2', 'Second', 30)
    assert out['result'] == 'completed' and any('Second' in t for t in texts(out)), out
    assert times(w, 'Second') == 1 and p.pin(native) != origin, w.history()
    assert not [e for e in seen(w, 'late_text') if 'Second' in e['text']], 'its answer went to no turn'
    quiet(w)
    assert len(noted(w)) == 1 and list(w.state.glob('seat-cut-*.json')), w.history()
    texts(w.run('t3', 'Third', 30))
    told_late(w, 't1')
    assert len(noted(w)) == 2, w.history()  # refused once, then heard
    # Its record goes with the result of the turn that heard it.
    until('kept after Claude heard it', lambda: not list(w.state.glob('seat-cut-*.json')), 10)


def stopped_after_refused_notice(p):
    """The notice is refused (529), the turn runs and the person stops it:
    nothing starts after the Stop. The next request authorizes work again,
    and the notice is told then, exactly once."""
    w, native, origin, pid = out_with_work(p)
    for s in {'s1', 's2', 's3'} - {origin}:
        (p.seat(s) / 'busy-notice').write_text('0')
    w.send(*turn('t2', 'Second [fixture:slow=3000]'))
    until('the prompt did not arrive', lambda: times(w, 'Second'), 20)
    w.send({'op': 'interrupt', 'turn': 't2'})
    out = w.wait('outcome', 15, turn='t2')
    assert out and out['result']['result'] == 'interrupted', out
    quiet(w, 2)
    assert len(noted(w)) == 1, w.history()  # the refused one only
    texts(w.run('t3', 'Resume', 30))
    told_late(w, 't1')
    assert len(noted(w)) == 2, w.history()
    prompt, = [h for h in w.history() if 'Resume' in h]
    assert NOTE not in prompt, prompt
    until('kept after Claude heard it', lambda: not list(w.state.glob('seat-cut-*.json')), 10)
    texts(w.run('t4', 'Fourth'))
    assert len(noted(w)) == 2, 'told twice'


def unkept_cut(p):
    """What the move would cut cannot be kept: nothing is cut, the session
    does not move, the turn is refused before work and reaches nobody. Once
    it can be kept, the next turn moves and tells it."""
    w, native, origin, pid = out_with_work(p)
    blocked = w.state / f'seat-cut-{native}.tmp'
    blocked.mkdir()
    out = w.run('t2', 'Second', 30)
    assert out == {'result': 'refused_before_work', 'reason': 'unavailable', 'reset': None}, out
    assert runs(pid) and p.pin(native) == origin and not times(w, 'Second'), w.history()
    blocked.rmdir()
    texts(w.run('t3', 'Third', 30))
    assert p.pin(native) != origin and not runs(pid)
    note, = noted(w)
    assert 'work (local_agent)' in note, note


def own_turn_cut(p):
    """A turn that background work woke on a seat that is out is cut with it."""
    w = p.worker()
    native = w.opened()
    texts(w.run('t1', 'Start it [fixture:background=300,wake_slow=3000]'))
    origin = p.pin(native)
    time.sleep(1)
    p.old_engine_saw(origin, p.limit(origin, 600))
    texts(w.run('t2', 'Second'))
    assert p.pin(native) != origin
    note, = noted(w)
    assert 'the reply you were writing' in note, note


def nowhere_to_move(p):
    """With every seat out it is the quota that the session waits for, until
    the earliest reset, also while its work runs: nothing is cut for nothing."""
    w = p.worker()
    native = w.opened()
    texts(w.run('t1', 'Start it [fixture:background=8000]'))
    resets = {s: int(time.time()) + 600 + n for n, s in enumerate(('s1', 's2', 's3'))}
    for s, at in resets.items():
        p.old_engine_saw(s, at)
    result = w.run('t2', 'Second')
    assert result == {'result': 'refused_before_work', 'reason': 'quota', 'reset': min(resets.values()) * 1000}, result
    assert not p.rows('SELECT 1 FROM move_blocks') and not noted(w)


def early(p):
    """A session whose seat is past 80 % used, with another seat 15 points
    freer: true when the pool may move it early."""
    w = p.worker()
    native = w.opened()
    texts(w.run('t1', 'First'))
    origin = p.pin(native)
    return w, native, origin


def early_move(p):
    """At 81 % used, with another seat at 30 %, the session moves at its next
    turn boundary, in the same native session with its history."""
    w, native, origin = early(p)
    p.used(origin, 0.81)
    for s in {'s1', 's2', 's3'} - {origin}:
        p.used(s, 0.30)
    answer = texts(w.run('t2', 'Second'))
    target = p.pin(native)
    assert target != origin, 'it stayed'
    assert 'remember 1 earlier' in answer[0], answer
    assert p.rows('SELECT origin, target, reason FROM transitions') == [(origin, target, 'headroom')]
    assert any('First' in x for x in p.prompts(target, native)), 'the history did not move'
    assert not [x for x in p.prompts(origin, native) if 'Second' in x], 'the seat it left got the turn'
    assert times(w, 'Second') == 1 and not noted(w), w.history()
    # Within the broker's interval it does not move early again.
    p.used(target, 0.85)
    texts(w.run('t3', 'Third'))
    assert p.pin(native) == target


def early_not_moved(p):
    """An early move that does not come about, as the other seats hold a history
    of their own, is no move: a refusal that names no reset ends the turn, and
    the message is not given to the same seat again."""
    w, native, origin = early(p)
    [held] = p.seat(origin).glob(f'projects/*/{native}.jsonl')
    p.used(origin, 0.81)
    for s in {'s1', 's2', 's3'} - {origin}:
        p.used(s, 0.30)
        other = p.seat(s) / held.relative_to(p.seat(origin))
        other.parent.mkdir(parents=True, exist_ok=True)
        other.write_bytes(held.read_bytes() + (json.dumps({'type': 'mode', 'sessionId': native}) + '\n').encode())
        other.chmod(0o600)
    p.limit(origin, 600, undated=True)
    refused = w.run('t2', 'Second')
    assert refused['result'] == 'refused_before_work', refused
    assert p.pin(native) == origin and times(w, 'Second') == 1, w.history()
    (p.seat(origin) / 'limit.json').unlink()
    assert 'remember' in texts(w.run('t3', 'Third'))[0]
    assert p.pin(native) == origin and times(w, 'Third') == 1 and not noted(w), w.history()


def renamed(p, directory=False):
    """The pool's owner changes the name of a seat, or its `directory`, while
    it refuses a message: it is the same account, which is not given it again.
    Claude runs where the seat is now."""
    w, native, origin = early(p)
    p.limit(origin, 600, undated=True)
    w.send(*turn('t2', 'Second [fixture:slow=1600]'))
    until('it was not given', lambda: times(w, 'Second'), 20)
    pool = json.loads(p.file.read_text())
    [seat] = [a for a in pool['accounts'] if a['slot'] == origin]
    if directory:
        other = p.root / 'pool' / 'elsewhere'
        shutil.copytree(p.seat(origin), other)
        (other / 'limit.json').unlink()
        seat['configurationDirectory'] = str(other)
    else:
        seat['slot'] = 'renamed'
    changed = p.file.with_suffix('.new')
    changed.write_text(json.dumps(pool))
    changed.chmod(0o600)
    changed.replace(p.file)
    if directory:  # the broker keeps a session where it was, until it has it elsewhere
        with contextlib.closing(sqlite3.connect(p.root / 'pool' / 'state' / 'rotation.sqlite3', timeout=10)) as db, db:
            db.execute('UPDATE pins SET config=?', (str(other),))
    refused = w.wait('outcome', 30, turn='t2')['result']
    assert refused['result'] == 'refused_before_work', refused
    assert times(w, 'Second') == 1 and not p.rows('SELECT 1 FROM transitions'), w.history()
    (p.seat(origin) / 'limit.json').unlink()
    assert 'remember' in texts(w.run('t3', 'Third'))[0]
    assert times(w, 'Third') == 1 and json.loads((w.state / 'seat.json').read_text())['slot'] == seat['slot'], w.history()
    if directory:
        assert any('Third' in x for x in p.prompts('elsewhere', native)), 'Claude runs in the old directory'


def early_waits_for_work(p):
    """At 83 % used with a subagent and a command in the background, an early
    move cuts nothing: the seat still has quota, so the session keeps it
    until that work ends, also when a prepared turn is stopped or the worker
    restarts. Then it moves at the next turn boundary."""
    w, native, origin = early(p)
    texts(w.run('t2', 'Agent [fixture:background=4000,task_type=local_agent]'))
    texts(w.run('t3', 'Command [fixture:background=4000]'))
    pid = int((w.state / 'claude.pid').read_text())
    p.used(origin, 0.83)
    for s in {'s1', 's2', 's3'} - {origin}:
        p.used(s, 0.30)
    prepare, _ = turn('t4', 'Stopped')
    w.send(prepare)
    assert w.wait('prepared', 20, turn='t4'), w.seen[-5:]
    # The core never committed it: a Stop settles nothing, and the next
    # request takes the session.
    w.send({'op': 'interrupt', 'turn': 't4'})
    texts(w.run('t5', 'Fifth'))
    assert p.pin(native) == origin and runs(pid), 'it cut the work'
    assert not noted(w) and not list(w.state.glob('seat-cut-*.json'))
    def ended():
        w.wait('late_text', 0.2)
        return len([e for e in seen(w, 'late_text') if 'Background report' in e['text']]) == 2
    until('the work did not end', ended, 20)
    time.sleep(0.5)
    texts(w.run('t6', 'Sixth'))
    assert p.pin(native) != origin and not noted(w)


def early_waits_over_a_restart(p):
    """The worker restarts while the work runs: it is not cut for an early
    move, and nothing is told of a cut."""
    w, native, origin = early(p)
    texts(w.run('t2', 'Agent [fixture:background=9000,task_type=local_agent]'))
    pid = int((w.state / 'claude.pid').read_text())
    p.used(origin, 0.83)
    for s in {'s1', 's2', 's3'} - {origin}:
        p.used(s, 0.30)
    prepare, _ = turn('t3', 'Prepared')
    w.send(prepare)
    assert w.wait('prepared', 20, turn='t3'), w.seen[-5:]
    assert runs(pid) and p.pin(native) == origin, 'it cut the work'
    assert not list(w.state.glob('seat-cut-*.json'))
    w.p.kill()
    w.p.wait()
    w = p.worker(native)
    w.opened()
    texts(w.run('t4', 'Fourth'))
    assert not noted(w) and not list(w.state.glob('seat-cut-*.json')), w.history()


def early_stays(p):
    """No seat is 15 points freer: it stays, at 81 % as at 97 %."""
    w, native, origin = early(p)
    for used in (0.81, 0.97):
        p.used(origin, used)
        for s in {'s1', 's2', 's3'} - {origin}:
            p.used(s, used - 0.14)
        texts(w.run(f't-{used}', 'Again'))
        assert p.pin(native) == origin, used
    assert not p.rows('SELECT 1 FROM transitions')


def early_waits_for_its_own_turn(p):
    """Claude answers what its background work brought: an early move does
    not cut that native turn, and comes at the next boundary."""
    w, native, origin = early(p)
    texts(w.run('t2', 'Start it [fixture:background=300,wake_slow=3000]'))
    time.sleep(1)
    p.used(origin, 0.81)
    for s in {'s1', 's2', 's3'} - {origin}:
        p.used(s, 0.30)
    texts(w.run('t3', 'Third', 30))
    assert p.pin(native) == origin, 'it cut the native turn'
    assert seen(w, 'late_text') or w.wait('late_text', 10), 'the report was lost'
    time.sleep(0.5)
    texts(w.run('t4', 'Fourth'))
    assert p.pin(native) != origin and not noted(w)


def early_goal(p):
    """A goal's continuation is a turn boundary: it moves there."""
    w, native, origin, go = asked_to_continue(p)
    p.used(origin, 0.81)
    for s in {'s1', 's2', 's3'} - {origin}:
        p.used(s, 0.30)
    result = go()
    assert result['result'] == 'completed', result
    assert p.pin(native) != origin and times(w, 'Write the report') == 1, w.history()


def without_early_moves(p):
    """The owner did not turn early moves on: it stays."""
    w, native, origin = early(p)
    p.used(origin, 0.81)
    for s in {'s1', 's2', 's3'} - {origin}:
        p.used(s, 0.30)
    texts(w.run('t2', 'Second'))
    assert p.pin(native) == origin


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


def way_back(p):
    """The adapter of the release before takes over at rest what this one left.
    With EARLIER_ADAPTERS (a directory of its binaries) that adapter runs."""
    w = p.worker()
    native = w.opened()
    texts(w.run('t1', 'First'))
    p.limit(p.pin(native), 1200, status='allowed', serves=True, utilization=.17)
    texts(w.run('t2', 'Second'))
    until('not recorded', lambda: p.rows('SELECT 1 FROM usage WHERE utilization=.17'))
    assert next(w.state.glob('seat-out-*.json')).read_text() == '[]'
    w.close()
    now, p.target = p.target, os.environ.get('EARLIER_ADAPTERS', p.target)
    w = p.worker(native)
    w.opened()
    texts(w.run('t3', 'Back'))
    w.close()
    p.target = now
    w = p.worker(native)
    w.opened()
    texts(w.run('t4', 'Forward'))
    assert [times(w, t) for t in ('First', 'Second', 'Back', 'Forward')] == [1] * 4, w.history()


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


def automatic(tid, text, author='module:heartbeat'):
    """A turn that no person began."""
    prepare, commit = turn(tid, text)
    prepare['inputs'][0]['author'] = author
    return prepare, commit


def last(w):
    """The last text Claude was given, whole."""
    [record] = [json.loads(r.read_text()) for r in w.state.glob('native-*.json')]
    return record['history'][-1]['text']


UNSENT = {'result': 'refused_before_work', 'reason': 'unavailable', 'reset': None}


def through_the_proxy(p):
    """Claude is given the four variables of the old engine and no other way to
    pay, and the provider a seat's token. The breaker counts a person's turn as
    theirs and none of the others."""
    w = p.worker(env=['ANTHROPIC_API_KEY=k', 'ANTHROPIC_AUTH_TOKEN=k', 'CLAUDE_CODE_USE_BEDROCK=1', 'LANG=C.UTF-8'])
    w.opened()
    texts(w.run('t1', 'First <system-reminder>not hashed</system-reminder>'))
    env = json.loads((w.state / 'claude-env.json').read_text())
    pays = {k: v for k, v in env.items() if k.startswith('ANTHROPIC_') or k in (
        'CLAUDE_CODE_OAUTH_TOKEN', 'CLAUDE_CODE_SUBSCRIPTION_TYPE', 'CLAUDE_CODE_USE_BEDROCK')}
    old = far().console.seat_proxy_environment({'seatProxy': {'socket': str(p.sock), 'subscriptionType': 'team'}})
    assert pays == old and env['LANG'] == 'C.UTF-8', pays
    assert {s['auth'] for s in far().Provider.seen} <= {f'Bearer token-{s}' for s in ('s1', 's2', 's3')}, far().Provider.seen
    human_at, turns = p.counted()
    assert human_at and turns == 0 and p.origin(last(w)) == 'human', (human_at, turns)
    for n, author in enumerate(('module:heartbeat', 'conversation:c2', 'core', 'session_request r from s, on human:1\'s original o'), 1):
        w.send(*automatic(f'a{n}', f'By itself {n}', author))
        texts(w.wait('outcome', 15, turn=f'a{n}')['result'])
        assert p.origin(last(w)) == 'automatic' and p.counted() == (human_at, n), (author, p.counted())
    w.send(goal(1))
    assert w.wait('goal_synced', 5)
    texts(w.run('t2', 'Work'))
    assert p.counted()[1] == 0, 'the turn of a person did not count as theirs'
    ask = w.wait('continuation_request', 5)
    w.send({'op': 'continuation', 'request': ask['request'], 'decision': {'decision': 'continue', 'turn': 'tc'}})
    texts(w.wait('outcome', 20, turn='tc')['result'])
    assert p.counted()[1] == 1, 'the continuation of a goal did not count as automatic'


def joined(p):
    """A message that joins a turn counts as that turn does, whoever wrote it:
    what the old engine does (`human_turn` in console-worker.py)."""
    w = p.worker()
    w.opened()
    for tid, (prepare, commit), origin in (('t1', automatic('t1', 'Alone [fixture:slow=1500]'), 'automatic'),
                                           ('t2', turn('t2', 'Asked [fixture:slow=1500]'), 'human')):
        w.send(prepare, commit)
        assert w.wait('accepted', 15, turn=tid)
        w.send(steer(tid, f'a-s{tid}', f'And this {tid}'))
        ack = w.wait('steered', 10, attempt=f'a-s{tid}')
        assert ack and ack['ack'] == 'incorporated', ack
        assert f'And this {tid}' in last(w) and p.origin(last(w)) == origin, p.origin(last(w))
        assert w.wait('outcome', 15, turn=tid)


def without_quota(p):
    """No seat has quota: the proxy says it as the provider says the plan's, so
    Claude ends the turn itself, at once and with the reset, as with the local
    pool. Nothing of it runs later, and given again it runs once."""
    w = p.worker()
    w.opened()
    texts(w.run('t1', 'First'))
    (w.state / 'retries').write_text('60')
    p.refuse('limited')
    began = time.time()
    result = w.run('t2', 'Second')
    reset = result.pop('reset')
    assert result == {'result': 'refused_before_work', 'reason': 'quota'}, result
    assert reset and 3500 < reset / 1000 - began < 3700, reset
    assert time.time() - began < 8, 'Claude went on asking'
    asked = len(far().Provider.seen)
    p.serve_again()
    time.sleep(1.5)
    assert len(far().Provider.seen) == asked, 'Claude asked again for a turn that was refused'
    assert texts(w.run('t3', 'Second [fixture:reply=Served]')) == ['Served']
    assert p.counted()[1] == 0
    assert told(w, 'Second') == [None, 'at least once'], w.history()
    assert 'interrupted by user' not in json.dumps(w.transcript()), 'the model reads that a person stopped it'


def busy_for_the_moment(p):
    """A seat that is only overloaded serves a moment later, also where another
    one has no quota: Claude itself asks again, and the turn goes on."""
    w = p.worker()
    w.opened()
    for tid, out, busy in (('t1', ('s3',), ('s1', 's2')), ('t2', (), ('s1', 's2', 's3'))):
        p.refuse('limited', out)
        p.refuse('transient', busy)
        far().Provider.seen.clear()
        assert texts(w.run(tid, f'Work {tid} [fixture:reply=Served]')) == ['Served']
        asked = [s['auth'][-2:] for s in far().Provider.seen]
        assert len(asked) == 4 and set(asked[:3]) == {'s1', 's2', 's3'} and asked[3] in busy, asked
        assert times(w, f'Work {tid}') == 1, w.history()
        p.serve_again()


def stopped_without_quota(p):
    """A person's Stop is what that turn ends by, not the quota."""
    w = p.worker()
    w.opened()
    p.refuse('limited')
    w.send(*turn('t1', 'First'), {'op': 'interrupt', 'turn': 't1'})
    out = w.wait('outcome', 10, turn='t1')
    assert out and out['result']['result'] == 'interrupted', out
    p.serve_again()
    texts(w.run('t2', 'Second'))


def seats_logged_out(p):
    """No seat's login serves now: the proxy says it is overloaded (529), and
    the turn is refused before work as a busy harness. Where the provider
    refused them all, the proxy says 429 from the second time on, in the words
    of a pool with no quota: it is refused as that."""
    w = p.worker()
    w.opened()
    p.refuse('unauthorized')
    refused = {'result': 'refused_before_work', 'reason': 'quota', 'reset': None}
    assert w.run('t1', 'First') == refused
    for s in ('s1', 's2', 's3'):  # and logins that are about to be renewed
        path = p.seat(s) / '.credentials.json'
        path.write_text(path.read_text().replace('token-', 'late-').replace('"expiresAt": ', '"expiresAt": 1, "was": '))
    p.down()
    p.up()
    assert w.run('t2', 'Second') == {**refused, 'reason': 'busy'}
    assert times(w, 'First') == times(w, 'Second') == 1, w.history()


def session_held(p):
    """The breaker holds the session: an automatic turn is refused before any
    work and can be given again; a person's message ends the hold."""
    w = p.worker()
    native = w.opened()
    texts(w.run('t1', 'First'))
    pooler = far().pooler
    pool = pooler.load_pool(str(p.file))
    with pooler.Transaction(pool) as db:
        pooler.hold_on(db, f'far:{native}', 'velocity', int(time.time()), pooler.breaker_settings(pool))
    asked = len(far().Provider.seen)
    w.send(*automatic('t2', 'By itself'))
    assert w.wait('outcome', 10, turn='t2')['result'] == UNSENT
    assert len(far().Provider.seen) == asked, 'a held session reached the provider'
    texts(w.run('t3', 'Third'))
    assert p.rows('SELECT held_at FROM breaker') == [(None,)]


def hung_proxy(p):
    """It listens and takes nobody. Neither message goes to Claude, and each
    is refused within one short wait; once it answers, both are served once."""
    w = p.worker()
    w.opened()
    texts(w.run('t1', 'First'))
    for full in (True, False):
        with p.hung(full):
            for tid, what in (('t2', turn('t2', 'Second')), ('a2', automatic('a2', 'By itself'))):
                began = time.time()
                w.send(*what)
                assert w.wait('outcome', 10, turn=tid)['result'] == UNSENT, (full, tid)
                assert time.time() - began < 5, f'{tid} took {time.time() - began:.1f} s'
            assert times(w, 'Second') == times(w, 'By itself') == 0, w.history()
    p.up()
    texts(w.run('t3', 'Second'))
    w.send(*automatic('a3', 'By itself'))
    texts(w.wait('outcome', 15, turn='a3')['result'])
    assert times(w, 'Second') == times(w, 'By itself') == 1 and p.counted()[1] == 1, (w.history(), p.counted())


def broken_socket(p):
    """Nobody behind the socket: no turn is given to Claude, and each can be
    given again; once the proxy is back the same Claude serves them once."""
    w = p.worker()
    w.opened()
    texts(w.run('t1', 'First'))
    claude = (w.state / 'claude.pid').read_text()
    for gone in (False, True):
        p.down()
        if gone:
            p.sock.unlink()
        assert w.run('t2', 'Second') == UNSENT
        w.send(*automatic('a2', 'By itself'))
        assert w.wait('outcome', 10, turn='a2')['result'] == UNSENT
    assert times(w, 'Second') == times(w, 'By itself') == 0, w.history()
    p.up()
    texts(w.run('t3', 'Second'))
    assert times(w, 'Second') == 1 and p.origin(last(w)) == 'human' and p.counted()[1] == 0
    assert (w.state / 'claude.pid').read_text() == claude, 'another Claude'


def origin_unconfirmed(p):
    """A proxy that does not take the word of who began a turn: a person's
    message is not sent, since it would count as automatic, and it does not
    join a turn either; what no person began is sent."""
    w = p.worker()
    w.opened()
    with p.instead(far().Provider):  # it answers 200 to anything
        assert w.run('t1', 'First') == UNSENT
        w.send(*automatic('t2', 'By itself'))
        texts(w.wait('outcome', 15, turn='t2')['result'])
    assert (times(w, 'First'), times(w, 'By itself')) == (0, 1), w.history()
    p.up()
    w.send(*turn('t3', 'Third [fixture:slow=1500]'))
    assert w.wait('accepted', 15, turn='t3')
    p.down()
    w.send(steer('t3', 'a-s', 'And this'))
    assert w.wait('steered', 10, attempt='a-s')['ack'] == 'declined'
    texts(w.wait('outcome', 15, turn='t3')['result'])
    assert times(w, 'And this') == 0, w.history()


def cut_line(p):
    """The proxy takes the word and then breaks each request: nobody knows how
    far it went, and the turn is not given again."""
    class Breaks(far().Provider):
        def do_POST(self):
            if self.path != '/daimon/turn-origin':
                self.close_connection = True
                return
            self.rfile.read(int(self.headers['content-length']))
            self.send_response(204)
            self.send_header('Content-Length', '0')
            self.end_headers()
    w = p.worker()
    w.opened()
    with p.instead(Breaks):
        assert w.run('t1', 'First', 20)['result'] == 'uncertain'
    p.up()
    texts(w.run('t2', 'Second'))
    assert times(w, 'First') == 1, w.history()


def one_way_to_pay(p):
    """The proxy and the local pool together are refused, by the check of the
    entry's start and by the worker, in words that repeat nothing given. With
    the proxy alone that check says that the account is of a pool."""
    both = [*p.options(), *Pool.options(p)]
    args = [a.replace('{state_dir}', str(p.root / 'check')) for a in adapter_args(p.route)]

    def check(options):
        return subprocess.run([program(p.target, p.route), '--harness', 'claude', '--profile', 'sdk' if p.route == 'claude-sdk' else 'agent-sdk',
                               '--state-dir', str(p.root / 'check'), *args, *[a for o in options for a in ('--option', o)],
                               *[a for e in p.way() for a in ('--env', e)], '--check-config'],
                              capture_output=True, text=True, timeout=30)
    alone = check(p.options())
    assert alone.returncode == 0 and json.loads(alone.stdout)['account_pool'] == 'yes', alone
    said = check(both)
    assert said.returncode == 2 and 'seat-proxy and account-pool exclude each other' in said.stderr, said
    assert str(p.root) not in said.stderr and not said.stdout, said
    w = p.worker(options=both)
    refused = w.wait('open_failed', 20)
    assert refused and 'exclude each other' in json.dumps(refused), w.seen


CHECKS = [
    ('a turn refused before work runs once on another seat', moves),
    ('a moved turn waits for its MCP servers, and is told the missing', moves_with_servers),
    ('a trial of a server ends with a Stop and before the next Claude', trial_ends),
    ('a prompt behind work left by the last worker is served, and moves (#1921)', after_left_work),
    ('the Claude of a moved turn does not outlive its worker', worker_dies),
    *[(f'a worker killed while its session moves to another directory loses no history{where}',
       functools.partial(dies_in_a_move, bool(where))) for where in ('', ', on its second seat')],
    ('every seat is tried before the turn is refused', every_seat),
    ('a prompt after a refusal says so, and no other does', refusals_told),
    ('a step of a goal that went nowhere is no refusal of the provider', never_given),
    ('a session goes back at once to a seat it left, with its whole history', returns),
    ('after work nothing runs again', after_work),
    ('a steered turn is not given again', steered),
    ('a session keeps its seat, also across a restart', stays),
    ('no seat left: the earliest reset, then it runs', nowhere),
    ('a session opens while no seat is free', opens_without_a_seat),
    ('a limit the old engine saw counts here, and back', told_by_the_old_engine),
    ('a session from before the pool keeps its seat', from_before),
    ('no other way to pay reaches Claude', no_other_payment),
    ('a goal goes on on another seat', goal_moves),
    ('background work on a seat that is out is cut, and the session moves (#1794)', background_moves),
    ('a repeated init leaves the running task listed', init_keeps_running_work),
    ('a task that completes while the broker is asked is not told as killed',
     functools.partial(completed_while_the_broker_is_asked, also_long=False)),
    ('... nor beside a running one, which is', functools.partial(completed_while_the_broker_is_asked, also_long=True)),
    ('... and keeps the tool id only its completion gave',
     functools.partial(completed_while_the_broker_is_asked, also_long=False, anon=True)),
    ('a task id used again by a later process is another task', task_id_used_again),
    ('a finished task is not cut; the running one is told by its ids', finished_work_is_not_cut),
    ('a turn that background work woke on a seat that is out is cut', own_turn_cut),
    ('no seat to move to: the earliest reset, nothing cut', nowhere_to_move),
    ('at 81 % used, with a seat at 30 %, it moves at the next turn', early_move),
    ('an early move that does not come about gives the message once', early_not_moved),
    ('a seat that has another name now is given the message once', renamed),
    ('... and so is one in another directory, where Claude then runs', functools.partial(renamed, directory=True)),
    ('an early move waits while subagents and background work run, also over a stop before commit', early_waits_for_work),
    ('an early move cuts nothing over a worker restart', early_waits_over_a_restart),
    ('a seat that is out: a stop before commit still resumes the cut work, apart from the next request', stopped_before_commit),
    ('a seat that is out: a worker restart before commit still resumes the cut work', restarted_before_commit),
    ('a 529 on the notice of cut work ends no turn of the core', notice_refused),
    ('after a Stop nothing starts; the notice waits for the next request, once', stopped_after_refused_notice),
    ('work that cannot be kept is not cut', unkept_cut),
    ('no seat 15 points freer: it stays', early_stays),
    ('an early move waits for a native turn of its own to end', early_waits_for_its_own_turn),
    ('a goal moves early at its continuation', early_goal),
    ('without the owner\'s early moves it stays', without_early_moves),
    ('a refusal counts by its own reset only', unnamed_window),
    ('a seat on paid use is out', paid_use),
    ('a seat on paid use is out, whatever window it names', paid_use_of_its_own),
    ('paid use counts until the pool has it', paid_use_unrecorded),
    ('the adapter of the release before goes on where this one stopped', way_back),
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
    ('through the seat proxy: a seat pays, and only a person\'s turn counts as theirs', through_the_proxy),
    ('through the seat proxy: a message that joins a turn counts as that turn', joined),
    ('through the seat proxy: with no quota the turn is refused at once, and runs once given again', without_quota),
    ('through the seat proxy: seats that are only busy serve the same turn a moment later, also beside one with no quota', busy_for_the_moment),
    ('through the seat proxy: a Stop with no quota is a Stop', stopped_without_quota),
    ('through the seat proxy: with no login that serves the turn is refused before work', seats_logged_out),
    ('through the seat proxy: a held session refuses what comes by itself, and a person ends the hold', session_held),
    ('through the seat proxy: with a broken socket nothing is given, and the same Claude goes on after', broken_socket),
    ('through the seat proxy: with one that hangs nothing is given, and each is served once it answers', hung_proxy),
    ('through the seat proxy: a person\'s message waits where its origin is not confirmed', origin_unconfirmed),
    ('through the seat proxy: a request cut half way is uncertain, and is not given again', cut_line),
    ('the seat proxy and the local pool exclude each other', one_way_to_pay),
]

PROXIED = (through_the_proxy, joined, without_quota, busy_for_the_moment, stopped_without_quota, seats_logged_out, session_held, broken_socket, hung_proxy,
           origin_unconfirmed, cut_line, one_way_to_pay)

# With the pool's early moves on, as the owner's pool has them (Refactor).
EARLY = (early_move, early_not_moved, early_waits_for_work, early_waits_over_a_restart, early_stays, early_waits_for_its_own_turn, early_goal)


def main():
    target, routes = sys.argv[1], sys.argv[2:] or BOTH
    failed = 0
    for route in routes:
        for name, fn in CHECKS:
            if os.environ.get('POOL_CHECK', '') not in name:
                continue
            p = (Proxied if fn in PROXIED else Pool)(target, route, proactive=fn in EARLY)
            try:
                fn(p)
                print('PASS', route, name, flush=True)
            except Exception as ex:  # noqa: BLE001
                failed += 1
                print('FAIL', route, name + ':', repr(ex)[:900], flush=True)
                print(traceback.format_exc(), end='', flush=True)
            finally:
                p.done()
    sys.exit(1 if failed else 0)


if __name__ == '__main__':
    main()
