#!/usr/bin/env python3
"""The units that a Topic's harness starts have an owner, a purpose and an
expiry (docs/process-leases.md, row `process-owner-expiry`), through the
production entry and each harness's own adapter. The harness is a stand-in that
runs a script in a login shell, as a model does. The units are real ones, of a
manager of these tests alone (own_manager.py).

Z1. a unit started with nothing special has this Topic as its owner, a purpose
    and 24 h, also when a program started it, and when a unit did.
Z2. one that says 6 s is told to the session once when they are over. Renewed
    it goes on; not renewed it stops after the grace, with a receipt in the
    Topic, and the file it wrote stays.
Z3. an open register_worker that names it renews it with no notice.
Z4. with the wrapper broken a unit starts the same, with no lease, and is never
    stopped; also when what broke had said something. So does one that a person
    starts in a terminal.
Z5. the owner's entry is down: another Topic's gives it the whole grace from
    its own first look, then stops the unit, and the owner is told when it is
    back. One that the owner waits for is not stopped, though it died with no
    look after it began to wait.
Z10. the owner's entry runs, of a release that knows no leases: nobody stops
    its unit, however late it is, nor when it is down after that: what it waited
    for is not known.
Z6. a timer put on a service that was there: the timer stops, never the service.
Z7. a wait for the service of a timer keeps the lease, which is of the timer.
Z8. the PATH and the variables that the caller gives its unit are what it has.
Z9. with the folders of several releases in PATH the real one runs, once.
Z11. everything is paused (`/stop all`) as a lease ends, and again in its grace,
    with a start of the entry in each: the owner is told and the unit stopped
    later by as long as that stood.
Z12. the Topic is stopped (`/stop`) when its lease ends, and its entry starts
    again: no turn begins, the grace goes on, and its receipt comes.
Z13. an entry died with a stop begun: what it finds gone gets no receipt of a
    stop that was seen; what runs and is waited for goes on.
Z14. a second start with a name that is taken fails, and a renewal is of the
    unit that runs; with none, it fails.
Z15. a stop is about to be sent, and another Topic begins to wait for the unit:
    nothing stops it, and that same look renews it.
Z16. a wait that comes once the stop was sent is taken, in any Topic, and who
    waits reads that the unit ended by expiry, with the hour.
Z17. while the service of a timer is looked at, somebody puts another timer in
    its place with the same name: that one is not stopped.
Z18. the entry dies with its stop in the hands of a `systemctl` that lives on, or
    before it sent one. A wait is taken meanwhile. In the first case who waits
    and the owner are told; in the second the unit goes on.
Z19. what cannot be read whole (the record, what an entry waits for, the pauses)
    stops nothing, refuses nothing, and the daily probe says it until it can.
Z20. everything is paused while the last question before a stop is answered:
    nothing is stopped.
Z21. a wait for a service that was there is taken while a timer put on it is
    stopped, and goes on after.
Z22. a wait that is refused leaves nothing: no file, no renewal.
Z23. a renewal before the last look at the records counts; one that comes later
    fails, and names the stop and its hour.

usage: unit_leases.py <daimon-test-entry> <daimon-reference-adapter>
"""
import contextlib
import fcntl
import json
import os
import pathlib
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
import uuid

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / 'core_journeys'))
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[2] / 'scripts'))
import own_manager  # noqa: E402
from harness import run  # noqa: E402
from j_files import BIN, wait  # noqa: E402
from routes import entry_adapter  # noqa: E402
from topic_rows import given, history, settled, topic  # noqa: E402

SHIMS = pathlib.Path(__file__).resolve().parents[2] / 'scripts' / 'units'


def systemctl(*args):
    return subprocess.run(['/usr/bin/systemctl', '--user', *args], capture_output=True, text=True, timeout=60).stdout.strip()


class Host:
    """The records of a host, and names for the units of one case."""

    def __enter__(self):
        self.tmp = tempfile.TemporaryDirectory(prefix='unit-leases-')
        self.root = pathlib.Path(self.tmp.name)
        self.records = self.root / 'leases'
        self.tag = 'daimon-lease-test-' + uuid.uuid4().hex[:10]
        return self

    def __exit__(self, *_):
        names = {f'{self.tag}*', *(lease['unit'] for lease in self.leases())}
        systemctl('stop', *names)
        systemctl('reset-failed', *names)
        self.tmp.cleanup()

    def topic(self, route, grace=6000, **more):
        """A Topic that `daimon-entry` serves with the adapter of that harness."""
        assert (BIN / 'daimon-entry').exists()

        def adapter(root):
            made = entry_adapter(BIN, route)
            return {'args': [*made['args'], '--env', f'PATH={os.environ["PATH"]}',
                             '--env', f'XDG_RUNTIME_DIR={os.environ["XDG_RUNTIME_DIR"]}']}
        return topic(route, adapter, unit_leases=str(self.records), unit_shims=str(SHIMS), unit_grace_ms=grace,
                     **{'lease_check_ms': 300, **more})

    @contextlib.contextmanager
    def with_unit(self):
        """What starts here is the entry of a Topic with a unit, as start-topic
        starts it. A stand-in for the unit, which this can end as a crash does."""
        unit = f'{self.tag}-topic'
        subprocess.run(['/usr/bin/systemd-run', '--user', f'--unit={unit}', 'sleep', '300'], check=True, capture_output=True, timeout=30)
        os.environ['DAIMON_RELEASE_RECORD'] = str(self.root / unit / 'release.json')
        os.environ['INVOCATION_ID'] = systemctl('show', '-p', 'InvocationID', '--value', f'{unit}.service')
        try:
            yield f'{unit}.service'
        finally:
            del os.environ['DAIMON_RELEASE_RECORD'], os.environ['INVOCATION_ID']

    def entry(self, x):
        """What the entry of that Topic says of itself."""
        return json.loads((self.records / 'entries' / f'{x.key.replace(":", "_")}.json').read_text())

    def leases(self, over=False):
        """Those of units that nobody stopped; or, over, those with a receipt."""
        found = [json.loads(p.read_text()) for p in self.records.glob('*.json')]
        return [lease for lease in found if bool(lease.get('closed_at')) == over]

    def record(self, unit):
        [path] = [p for p in self.records.glob('*.json') if json.loads(p.read_text())['unit'] == unit]
        return path

    def lease(self, unit):
        found = [lease for lease in self.leases() if lease['unit'] == unit]
        return found[0] if found else None

    @contextlib.contextmanager
    def changed(self, unit):
        """The record of that unit, to change while no entry looks at it."""
        with open(self.records / 'lock', 'w') as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            path = self.record(unit)
            lease = json.loads(path.read_text())
            yield lease
            path.write_text(json.dumps(lease))

    def shell(self, x, script):
        """The model of the topic runs it; what it said."""
        path = self.root / uuid.uuid4().hex
        path.write_text(script + '\necho DONE\n')
        x.say(f'Run it {path.name} [fixture:shell={path},reply=RAN]')
        out = pathlib.Path(f'{path}.out')
        wait('the script', lambda: out.exists() and out.read_text().endswith('DONE\n'), 60)
        wait('its answer', lambda: settled(x, path.name))
        return out.read_text()


ASKED = '''#!/usr/bin/python3 -I
"""systemctl, which writes down what the entry asks and holds one of its questions while the file `hold` is there."""
import os, pathlib, sys, time
at, said = pathlib.Path(__file__).parent, ' '.join(sys.argv[1:])
with open(at / 'asked', 'a') as log:
    log.write(said + '\\n')
hold = at / 'hold'
try:
    left, verb, unit = hold.read_text().split()
except (OSError, ValueError):
    left = verb = unit = None
if sys.argv[2:3] == [verb] and sys.argv[-1] == unit and (verb == 'stop' or 'Documentation' in said):
    if int(left) > 1:
        hold.write_text(f'{int(left) - 1} {verb} {unit}')
    else:
        (at / 'held').touch()
        while hold.exists():
            time.sleep(0.05)
os.execv('/usr/bin/systemctl', ['systemctl', *sys.argv[1:]])
'''


class Asked:
    """What the entries that start here ask of the manager."""

    def __init__(self, h):
        self.h, self.at = h, h.root / 'asked-bin'

    def __enter__(self):
        self.at.mkdir()
        (self.at / 'systemctl').write_text(ASKED)
        (self.at / 'systemctl').chmod(0o755)
        self.path = os.environ['PATH']
        os.environ['PATH'] = f'{self.at}:{self.path}'
        return self

    def __exit__(self, *_):
        os.environ['PATH'] = self.path
        self.goes_on()

    def goes_on(self):
        (self.at / 'hold').unlink(missing_ok=True)

    def holds(self, lease_of, times, verb, unit):
        """The next look finds the lease and its grace over, and is held as it asks that for the so manieth time."""
        now = int(time.time() * 1000)
        with self.h.changed(lease_of) as lease:
            lease.update(expires_at=now - 90_000_000, ended_at=now - 90_000_000, told_at=now - 86_400_000, looked_at=now - 1000, grace_used_ms=86_400_000)
            (self.at / 'hold').write_text(f'{times} {verb} {unit}')
        wait('the look to be held', lambda: (self.at / 'held').exists(), 40)

    def stops(self):
        return [line for line in (self.at / 'asked').read_text().splitlines() if line.startswith('--user stop ')]


LAST = 2  # the question about a unit that comes right before its stop
SELDOM = {'lease_check_ms': 3_600_000}


def bench(h, x, name, before='systemd-run'):
    unit = f'{h.tag}-{name}.service'
    h.shell(x, f'{before} --user --collect --unit={unit} sleep 300')
    return unit


def waits_for(h, topic, unit):
    """The model registers it: taken, and soon known to the others."""
    topic.say(f'Wait for it [fixture:worker=bench|unit:{unit},reply=WAITING]')
    wait('its wait', lambda: topic.texts('WAITING') and h.entry(topic)['waits'] == [unit], 40)
    assert not topic.texts('refused'), topic.texts('refused')


def probe(h):
    """What the daily probe says of the records."""
    import live_probes
    return live_probes.reaper_health({'dir': str(h.records)})


def wait_wins():
    with Host() as h, Asked(h) as asked, h.topic('codex', lease_check_ms=6000) as x, h.topic('codex', thread=9, **SELDOM) as other:
        unit = bench(h, x, 'wanted')
        asked.holds(unit, LAST, 'show', unit)
        waits_for(h, other, unit)
        asked.goes_on()
        wait('its renewal by that same look', lambda: h.lease(unit)['expires_at'] > time.time() * 1000, 3)
        time.sleep(8)
        assert active(unit) and asked.stops() == [] and h.lease(unit)['stopping_at'] is None, asked.stops()


def stop_wins():
    with Host() as h, Asked(h) as asked, h.topic('codex') as x, h.topic('codex', thread=9, **SELDOM) as other:
        unit = bench(h, x, 'late')
        asked.holds(unit, 1, 'stop', unit)
        for topic in other, x:
            waits_for(h, topic, unit)
        assert active(unit)
        asked.goes_on()
        wait('its receipt', lambda: x.texts(f'The unit {unit} was stopped'), 40)
        for topic in other, x:
            wait('why it ended', lambda t=topic: given(t, 'by expiry') == 1, 60)
            assert any(unit in text and ' UTC' in text for text in history(topic) if 'by expiry' in text)
            wait('its wait to be over', lambda t=topic: h.entry(t)['waits'] == [])
        assert not active(unit) and h.lease(unit) is None and len(asked.stops()) == 1, asked.stops()
        assert 'too late' in h.shell(x, f'daimon-lease renew {unit} 1h 2>&1')


def dies_with_its_stop_sent():
    with Host() as h, Asked(h) as asked, h.topic('codex') as x, h.topic('codex', thread=9, **SELDOM) as other:
        unit = bench(h, x, 'orphan')
        asked.holds(unit, 1, 'stop', unit)
        x.entry.kill()
        x.entry.wait(10)
        waits_for(h, other, unit)
        x.start()
        wait('its renewal', lambda: h.lease(unit)['expires_at'] > time.time() * 1000, 40)
        assert active(unit) and len(asked.stops()) == 1, asked.stops()
        asked.goes_on()
        wait('its end', lambda: not active(unit), 40)
        wait('why it ended', lambda: given(other, 'by expiry') == 1, 60)
        [receipt] = wait('the receipt', lambda: x.texts(f'The stop of the unit {unit}'), 40)
        assert 'nobody saw' in receipt and ' UTC' in receipt, receipt
        time.sleep(2)
        assert len(x.texts(f'the unit {unit}')) == 1 and h.lease(unit) is None and len(asked.stops()) == 1


def dies_before_its_stop():
    with Host() as h, Asked(h) as asked, h.topic('codex') as x, h.topic('codex', thread=9, **SELDOM) as other:
        unit = bench(h, x, 'cut')
        asked.holds(unit, LAST, 'show', unit)
        x.entry.kill()
        x.entry.wait(10)
        waits_for(h, other, unit)
        asked.goes_on()
        x.start()
        wait('its renewal', lambda: h.lease(unit)['expires_at'] > time.time() * 1000, 40)
        time.sleep(4)
        assert active(unit) and asked.stops() == [] and not x.texts('does not run') and given(other, 'by expiry') == 0


def unreadable():
    with Host() as h, Asked(h) as asked, h.topic('codex') as x, h.topic('codex', thread=9, **SELDOM) as other:
        unit, apart = bench(h, x, 'unread'), bench(h, x, 'apart')
        assert probe(h)[0], probe(h)
        # Its own record, while the last question is answered.
        path = h.record(unit)
        asked.holds(unit, LAST, 'show', unit)
        said = path.read_text()
        path.write_text(said[:40])
        asked.goes_on()
        time.sleep(3)
        ok, detail = probe(h)
        assert active(unit) and asked.stops() == [], 'stopped with a record that cannot be read'
        assert not ok and path.name in detail, detail
        # What another entry waits for. No other unit's record is needed to know it.
        entries = h.records / 'entries'
        (entries / 'gone.json').write_text('{')
        path.write_text(said)
        wait('that it is held', lambda: 'gone.json' in (h.lease(unit)['held'] or ''), 40)
        time.sleep(2)
        ok, detail = probe(h)
        assert active(unit) and asked.stops() == [] and not ok and unit in detail and 'gone.json' in detail, detail
        waits_for(h, other, apart)
        # The pauses.
        with contextlib.closing(sqlite3.connect(x.root / 'flag.sqlite', timeout=10)) as db, db:
            db.execute('ALTER TABLE pauses RENAME TO away')
        (entries / 'gone.json').unlink()
        wait('that it is held', lambda: 'pause' in (h.lease(unit)['held'] or ''), 40)
        assert active(unit) and asked.stops() == [] and not probe(h)[0]
        with contextlib.closing(sqlite3.connect(x.root / 'flag.sqlite', timeout=10)) as db, db:
            db.execute('ALTER TABLE away RENAME TO pauses')
        # Read whole, it stops; the other goes on.
        wait('its receipt', lambda: x.texts(f'The unit {unit} was stopped'), 40)
        wait('that nothing is held', lambda: probe(h)[0], 40)
        assert active(apart) and len(asked.stops()) == 1, asked.stops()


def paused_at_the_last_question():
    with Host() as h, Asked(h) as asked, h.topic('codex') as x:
        unit = bench(h, x, 'pausing')
        asked.holds(unit, LAST, 'show', unit)
        until = pause_all(x, 12)
        asked.goes_on()
        while time.time() < until - 0.5:
            assert active(unit) and asked.stops() == [], 'stopped in the pause'
            time.sleep(0.3)
        wait('its receipt', lambda: x.texts(f'The unit {unit} was stopped'), 40)


def service_that_was_there():
    with Host() as h, Asked(h) as asked, h.topic('codex') as x, h.topic('codex', thread=9, **SELDOM) as other:
        name = f'{h.tag}-there'
        subprocess.run(['/usr/bin/systemd-run', '--user', '--collect', f'--unit={name}', 'sleep', '300'], check=True, timeout=30)
        h.shell(x, f'systemd-run --user --unit={name}.service --on-calendar=yearly')
        asked.holds(f'{name}.timer', 1, 'stop', f'{name}.timer')
        waits_for(h, other, f'{name}.service')
        asked.goes_on()
        wait('the receipt', lambda: x.texts(f'The unit {name}.timer was stopped'), 40)
        time.sleep(12)
        assert active(f'{name}.service') and given(other, 'by expiry') == 0 and h.entry(other)['waits'] == [f'{name}.service']
        assert asked.stops() == [f'--user stop -- {name}.timer'], asked.stops()


def refused_whole():
    with Host() as h, h.topic('codex', **SELDOM) as x:
        unit = bench(h, x, 'refused')
        before = h.lease(unit)
        x.say(f'Wait for both [fixture:worker=bench|unit:{unit}|no/path,reply=WAITING]')
        wait('that it is refused', lambda: x.texts('register_worker refused'), 40)
        time.sleep(1)
        assert h.entry(x)['waits'] == [] and h.lease(unit) == before


def renewed_in_time():
    with Host() as h, Asked(h) as asked, h.topic('codex') as x:
        def renewed(unit, held, *hold):
            asked.holds(unit, *hold, unit)
            said = h.root / f'{held}-said'
            h.shell(x, f'(daimon-lease renew {unit} 3d; echo "rc=$?") > {said} 2>&1 &')
            time.sleep(3)
            assert 'rc=' not in said.read_text(), said.read_text()
            asked.goes_on()
            (asked.at / 'held').unlink()
            return wait('its answer', lambda: 'rc=' in said.read_text() and said.read_text(), 40)
        first, second = bench(h, x, 'first'), bench(h, x, 'second')
        said = renewed(first, 'first', LAST, 'show')
        assert 'rc=0' in said, said
        wait('its new time', lambda: h.lease(first)['expires_at'] - h.lease(first)['began_at'] == 3 * 86_400_000)
        said = renewed(second, 'second', 1, 'stop')
        assert 'rc=1' in said and 'too late' in said and 'by expiry' in said and ' UTC' in said, said
        wait('its receipt', lambda: x.texts(f'The unit {second} was stopped'), 40)
        assert active(first) and not active(second) and len(asked.stops()) == 1, asked.stops()


def replaced_by_another():
    with Host() as h, Asked(h) as asked, h.topic('codex') as x:
        name = f'{h.tag}-again'
        h.shell(x, f'systemd-run --user --unit={name} --on-calendar=yearly sleep 300')
        asked.holds(f'{name}.timer', 1, 'show', f'{name}.service')  # after that about the timer
        systemctl('stop', f'{name}.timer')
        subprocess.run(['/usr/bin/systemd-run', '--user', f'--unit={name}', '--on-calendar=yearly', 'sleep', '300'], check=True, capture_output=True, timeout=30)
        asked.goes_on()
        looks = (asked.at / 'asked').read_text().count(f'{name}.timer')
        wait('more looks', lambda: (asked.at / 'asked').read_text().count(f'{name}.timer') > looks + 4, 40)
        assert active(f'{name}.timer') and asked.stops() == [], asked.stops()
        assert h.lease(f'{name}.timer')['stopping_at'] is None and not x.texts('was stopped'), h.lease(f'{name}.timer')


def active(unit):
    return systemctl('show', '-p', 'ActiveState', '--value', unit) == 'active'


def owned(route):
    with Host() as h, h.topic(route) as x:
        name = f'{h.tag}-program'
        nested = f"systemd-run --user --collect --unit={h.tag}-nested sleep 300"
        said = h.shell(x, f"""
python3 -c 'import subprocess; subprocess.run(["systemd-run", "--user", "--collect", "--unit={name}", "--description=A bench", "sleep", "300"])'
export PATH=$HOME/.local/bin:/usr/bin:$PATH
systemd-run --user --collect sh -c 'exec sleep 300' --token=hidden
systemd-run --user --collect --unit={h.tag}-outer sh -c '{nested}; exec sleep 300'
""")
        wait('the unit that a unit starts', lambda: h.lease(f'{h.tag}-nested.service'), 20)
        [plain] = [lease for lease in h.leases() if not lease['unit'].startswith(h.tag)]
        others = [h.lease(f'{h.tag}-{n}.service') for n in ('program', 'outer', 'nested')]
        for lease in (plain, *others):
            assert lease['owner'] == x.key and lease['expires_at'] - lease['made_at'] == 86_400_000, (lease, said)
            assert active(lease['unit']), (lease, said)
        assert plain['purpose'] == 'runs sh; no purpose was given' and others[0]['purpose'] == 'A bench', (plain, others)


def expires(route):
    with Host() as h, h.topic(route) as x:
        kept, renewed, gone = h.root / 'kept', f'{h.tag}-renewed.service', f'{h.tag}-gone.service'
        h.shell(x, f"""
DAIMON_LEASE=6s systemd-run --user --collect --unit={renewed} --description='Goes on' sleep 300
DAIMON_LEASE=6s systemd-run --user --collect --unit={gone} --description='Is left' sh -c 'echo kept > {kept}; exec sleep 300'
""")
        assert active(renewed) and active(gone)
        for unit in (renewed, gone):
            wait(f'the notice of {unit}', lambda u=unit: given(x, f'The unit {u} that you started') == 1, 40)
        assert active(renewed) and active(gone), 'stopped with no grace'
        h.shell(x, f'daimon-lease renew {renewed} 8h')
        [receipt] = wait('the receipt', lambda: x.texts(f'The unit {gone} was stopped'), 40)
        for part in ('Is left', x.key, 'no renewal came', 'UTC'):
            assert part in receipt, receipt
        assert not active(gone) and kept.read_text() == 'kept\n' and h.lease(gone) is None
        time.sleep(3)
        assert active(renewed) and h.lease(renewed)['told_at'] is None, h.lease(renewed)
        for unit in (renewed, gone):
            assert given(x, f'The unit {unit} that you started') == 1, 'told more than once'
        assert given(x, 'was stopped') == 0, 'the receipt woke a turn'


def waited(route):
    with Host() as h, h.topic(route) as x:
        unit = f'{h.tag}-waited.service'
        h.shell(x, f"DAIMON_LEASE=5s systemd-run --user --collect --unit={unit} --description='Is waited for' sleep 300")
        first = h.lease(unit)['expires_at']
        x.say(f'Wait for it [fixture:worker=bench|unit:{unit},reply=WAITING]')
        wait('its renewal', lambda: h.lease(unit)['expires_at'] > first, 40)
        time.sleep(6)
        assert active(unit) and given(x, 'reached its expiry') == 0


def broken(route):
    with Host() as h, h.topic(route, grace=1000) as x:
        said = h.shell(x, f"""
DAIMON_ENTRY=/nonexistent DAIMON_LEASE=1s systemd-run --user --collect --unit={h.tag}-a sleep 300
DAIMON_LEASES=/proc/none DAIMON_LEASE=1s systemd-run --user --collect --unit={h.tag}-b sleep 300
env -u DAIMON_CONVERSATION DAIMON_LEASE=1s systemd-run --user --collect --unit={h.tag}-c sleep 300
printf '#!/bin/sh\necho --unit=incomplete\nexit 1\n' > {h.root}/broken; chmod +x {h.root}/broken
DAIMON_ENTRY={h.root}/broken systemd-run --user --collect --unit={h.tag}-d sh -c 'printf "%s|" "$@" > {h.root}/args; exec sleep 300' - 'a  b' '' '*'
""")
        person = subprocess.run(['systemd-run', '--user', '--collect', f'--unit={h.tag}-person', 'sleep', '300'],
                                capture_output=True, text=True, timeout=30)
        assert person.returncode == 0, person.stderr
        time.sleep(4)
        assert (h.root / 'args').read_text() == 'a  b||*|', said
        for name in 'a', 'b', 'c', 'd', 'person':
            assert active(f'{h.tag}-{name}.service'), (name, said)
            assert systemctl('show', '-p', 'Documentation', '--value', f'{h.tag}-{name}.service') == '', name
        assert h.leases() == [] and given(x, '[core] The unit') == 0


def owner_away():
    # The owner's entry looks once, as it starts: not after what comes next.
    with Host() as h, h.with_unit() as entry, h.topic('codex', lease_check_ms=3_600_000) as owner:
        unit, held = f'{h.tag}-away.service', f'{h.tag}-held.service'
        h.shell(owner, f"""
systemd-run --user --collect --unit={unit} --description='Is left alone' sleep 300
systemd-run --user --collect --unit={held} --description='Is waited for' sleep 300
""")
        owner.say(f'Wait for it [fixture:worker=bench|unit:{held},reply=WAITING]')
        wait('the wait beside its lease', lambda: h.entry(owner)['waits'] == [held])
        assert h.entry(owner)['unit'] == entry and h.lease(unit)['entry'] == owner.key
        owner.entry.kill()
        owner.entry.wait(10)
        systemctl('kill', '--signal=KILL', entry)
        wait('its unit to be down', lambda: not active(entry))
        for name in unit, held:
            with h.changed(name) as lease:
                lease['expires_at'] = int(time.time() * 1000) - 30 * 86_400_000
        with h.topic('codex', thread=9) as other:
            wait('its first look', lambda: h.lease(unit).get('looked_at'))
            time.sleep(4)
            assert active(unit) and active(held), 'stopped at its first look'
            # As if it had looked for an hour and the grace.
            with h.changed(unit) as lease:
                lease['grace_used_ms'] = 3_600_000 + 6000
            wait('its stop by the other', lambda: not active(unit), 40)
            assert given(other, unit) == 0 and other.texts(unit) == [], 'told to somebody else'
            time.sleep(2)
            assert active(held), 'stopped with its wait open'
        wait('its record', lambda: h.lease(unit)['stopped_at'])
        owner.start()
        wait('the receipt', lambda: given(owner, f'The unit {unit} was stopped') == 1, 40)
        wait('its record to go', lambda: h.lease(unit) is None)
        wait('its renewal by the wait', lambda: h.lease(held)['expires_at'] > time.time() * 1000)
        assert active(held) and given(owner, f'The unit {held}') == 0


def owner_on_another_release():
    with Host() as h, h.with_unit() as entry, h.topic('codex') as owner:
        unit = f'{h.tag}-kept.service'
        h.shell(owner, f'systemd-run --user --collect --unit={unit} sleep 300')
        assert h.entry(owner)['unit'] == entry
        path = owner.root / 'entry.json'
        path.write_text(json.dumps({**json.loads(path.read_text()), 'unit_shims': '/nonexistent'}))
        systemctl('restart', entry)
        owner.restart()
        with h.changed(unit) as lease:
            lease.update(expires_at=int(time.time() * 1000) - 30 * 86_400_000, grace_used_ms=3_600_000 + 6000)
        with h.topic('codex', thread=9):
            time.sleep(5)
            assert active(unit) and h.lease(unit)['stopped_at'] is None, 'stopped with its owner alive'
            systemctl('kill', '--signal=KILL', entry)
            wait('its unit to be down', lambda: not active(entry))
            time.sleep(5)
            assert active(unit) and h.lease(unit)['stopped_at'] is None, 'stopped, and nobody knows what it waited for'


def timer_of_another():
    with Host() as h, h.topic('codex', grace=2000) as x:
        name = f'{h.tag}-other'
        subprocess.run(['/usr/bin/systemd-run', '--user', '--collect', f'--unit={name}', 'sleep', '300'], check=True, timeout=30)
        h.shell(x, f'DAIMON_LEASE=2s systemd-run --user --unit={name}.service --on-calendar=yearly')
        assert active(f'{name}.timer') and h.lease(f'{name}.timer')
        wait('the receipt', lambda: x.texts(f'The unit {name}.timer was stopped'), 40)
        assert not active(f'{name}.timer') and active(f'{name}.service'), 'a service with no lease was stopped'


def waited_by_its_service():
    with Host() as h, h.topic('codex', grace=2000) as x:
        name = f'{h.tag}-later'
        h.shell(x, f'DAIMON_LEASE=5s systemd-run --user --collect --unit={name} --on-active=1s --timer-property=AccuracySec=100ms sleep 300')
        wait('its service', lambda: active(f'{name}.service'))
        first = h.lease(f'{name}.timer')['expires_at']
        x.say(f'Wait for it [fixture:worker=bench|unit:{name}.service,reply=WAITING]')
        wait('its renewal', lambda: h.lease(f'{name}.timer')['expires_at'] > first + 5000, 40)
        assert active(f'{name}.service') and given(x, 'reached its expiry') == 0


def callers_environment():
    with Host() as h, h.topic('codex') as x:
        show = f"sh -c 'echo $PATH $BASH_ENV > {h.root}/$0; exec sleep 300'"
        h.shell(x, f"""
systemd-run --user --collect -p Environment=PATH=/venv/bin:/usr/bin -p Environment=BASH_ENV=/mine {show} property
systemd-run --user --collect -E PATH=/venv/bin:/usr/bin --setenv=BASH_ENV=/mine {show} setenv
systemd-run --user --collect {show} none
""")
        for name in 'property', 'setenv':
            got = wait(name, lambda n=name: (h.root / n).exists() and (h.root / n).read_text())
            assert got == '/venv/bin:/usr/bin /mine\n', (name, got)
        got = wait('ours', lambda: (h.root / 'none').exists() and (h.root / 'none').read_text())
        assert got.startswith(f'{SHIMS}:') and got.endswith(f' {SHIMS}/bash-env\n'), got
        assert len(h.leases()) == 3


def several_releases():
    with Host() as h, h.topic('codex') as x:
        for name in 'a', 'b':
            shutil.copytree(SHIMS, h.root / name)
        unit = f'{h.tag}-once.service'
        h.shell(x, f"""
export PATH={h.root}/a:{h.root}/b:$PATH
timeout 20 python3 -c 'import subprocess; subprocess.run(["systemd-run", "--user", "--collect", "--unit={unit}", "sleep", "300"])'
""")
        assert active(unit) and [lease['unit'] for lease in h.leases()] == [unit], h.leases()


def pause_all(x, seconds):
    """The person's `/stop all`, as the Gateway writes it; its end."""
    now = int(time.time() * 1000)
    with contextlib.closing(sqlite3.connect(x.root / 'flag.sqlite', timeout=10)) as db, db:
        db.execute('INSERT INTO pauses(id, person, at, number, until, since) VALUES(?, ?, ?, 0, ?, ?)',
                   (f'by-hand-{now}', '100', now // 1000 * 1000, now + seconds * 1000, now))
    return (now + seconds * 1000) / 1000


def paused_as_it_ends():
    with Host() as h, h.topic('codex', grace=8000) as x:
        unit, told = f'{h.tag}-paused.service', f'The unit {h.tag}-paused.service that you started'
        h.shell(x, f"DAIMON_LEASE=5s systemd-run --user --collect --unit={unit} sleep 300")
        made = h.lease(unit)['made_at'] / 1000
        until = pause_all(x, 12)
        x.restart()
        while time.time() < until - 0.5:
            assert given(x, told) == 0 and h.lease(unit)['ended_at'] is None, 'its time went by in the pause'
            time.sleep(0.3)
        wait('its notice', lambda: given(x, told) == 1, 40)
        ended = h.lease(unit)['ended_at'] / 1000
        assert 16.5 < ended - made < 17.5, ended - made
        time.sleep(2)
        until = pause_all(x, 12)
        x.restart()
        while time.time() < until - 0.5:
            assert active(unit) and h.lease(unit)['stopping_at'] is None, 'stopped in the pause'
            time.sleep(0.3)
        wait('its receipt', lambda: x.texts(f'The unit {unit} was stopped'), 40)
        assert time.time() - ended > 12 + 8 and not active(unit), 'the pause was part of its grace'
        assert given(x, told) == 1, 'told more than once'


def stopped_topic():
    with Host() as h, h.topic('codex', grace=5000) as x:
        unit = f'{h.tag}-stopped.service'
        h.shell(x, f"DAIMON_LEASE=6s systemd-run --user --collect --unit={unit} sleep 300")
        x.say('/stop', control={'command': '/stop', 'args': ''})
        wait('its Stop', lambda: x.texts('Stopped.'))
        turns = len(x.observe()['turns'])
        wait('its time to be over', lambda: h.lease(unit)['told_at'], 40)
        x.restart()
        wait('its receipt', lambda: x.texts(f'The unit {unit} was stopped'), 40)
        assert not active(unit) and h.lease(unit) is None
        assert len(x.observe()['turns']) == turns, 'a turn began in a stopped Topic'
        x.say('/resume', control={'command': '/resume', 'args': ''})
        wait('what it was told', lambda: given(x, f'The unit {unit} that you started') == 1, 40)


def died_with_a_stop_begun():
    with Host() as h, h.topic('codex', grace=600_000) as x:
        gone, kept = f'{h.tag}-gone.service', f'{h.tag}-kept.service'
        h.shell(x, f"""
systemd-run --user --collect --unit={gone} sleep 300
systemd-run --user --collect --unit={kept} sleep 300
""")
        x.entry.kill()
        x.entry.wait(10)
        now = int(time.time() * 1000)
        for unit in gone, kept:
            with h.changed(unit) as lease:
                lease.update(expires_at=now - 90_000_000, ended_at=now - 90_000_000, told_at=now - 86_400_000,
                             looked_at=now - 1000, grace_used_ms=0, stopping_at=now)
        systemctl('stop', gone)
        x.start()
        [receipt] = wait('the receipt', lambda: x.texts(f'The stop of the unit {gone}'), 40)
        assert 'nobody saw' in receipt and not x.texts('was stopped on'), receipt
        assert active(kept)
        x.say(f'Wait for it [fixture:worker=bench|unit:{kept},reply=WAITING]')
        wait('its renewal', lambda: h.lease(kept)['expires_at'] > now, 40)
        assert active(kept) and given(x, 'by expiry') == 0


def renewed_by_name():
    with Host() as h, h.topic('codex') as x:
        name = f'{h.tag}-twice'
        said = h.shell(x, f"""
systemd-run --user --collect --unit={name} sleep 300
sleep 1
systemd-run --user --collect --unit={name} sleep 300 || echo TAKEN
daimon-lease renew {name} 3d || echo NOT RENEWED
daimon-lease renew {h.tag}-none 3d || echo NONE
""")
        assert 'TAKEN' in said and 'NOT RENEWED' not in said and 'NONE' in said, said
        wait('its new time', lambda: any(lease['began_at'] > lease['made_at'] for lease in h.leases()))
        first, second = sorted(h.leases(), key=lambda lease: lease['made_at'])
        assert (first['length_ms'], first['expires_at'] - first['began_at']) == (86_400_000, 3 * 86_400_000), first
        assert second['expires_at'] - second['made_at'] == 86_400_000, second
        systemctl('stop', name)
        assert 'NOT RENEWED' in h.shell(x, f'daimon-lease renew {name} 3d || echo NOT RENEWED')


if __name__ == '__main__':
    own_manager.own()
    run([
        ('Z1 Claude: a unit that its session starts has an owner, a purpose and an expiry', lambda: owned('claude-agent-sdk')),
        ('Z1 Codex: a unit that its session starts has an owner, a purpose and an expiry', lambda: owned('codex')),
        ('Z1 Antigravity: a unit that its session starts has an owner, a purpose and an expiry', lambda: owned('acp-antigravity')),
        ('Z1 Muse: a unit that its session starts has an owner, a purpose and an expiry', lambda: owned('acp-muse')),
        ('Z1 Antigravity SDK: a unit that its session starts has an owner, a purpose and an expiry', lambda: owned('agy-sdk')),
        ('Z2 Claude: an expired unit is told once, and stops with a receipt unless it is renewed', lambda: expires('claude-agent-sdk')),
        ('Z2 Codex: an expired unit is told once, and stops with a receipt unless it is renewed', lambda: expires('codex')),
        ('Z2 Antigravity: an expired unit is told once, and stops with a receipt unless it is renewed', lambda: expires('acp-antigravity')),
        ('Z2 Muse: an expired unit is told once, and stops with a receipt unless it is renewed', lambda: expires('acp-muse')),
        ('Z2 Antigravity SDK: an expired unit is told once, and stops with a receipt unless it is renewed', lambda: expires('agy-sdk')),
        ('Z3 Claude: an open wait for the unit renews it', lambda: waited('claude-agent-sdk')),
        ('Z3 Codex: an open wait for the unit renews it', lambda: waited('codex')),
        ('Z3 Antigravity: an open wait for the unit renews it', lambda: waited('acp-antigravity')),
        ('Z3 Muse: an open wait for the unit renews it', lambda: waited('acp-muse')),
        ('Z3 Antigravity SDK: an open wait for the unit renews it', lambda: waited('agy-sdk')),
        ('Z4 Claude: with the wrapper broken a unit starts the same, and nobody stops it', lambda: broken('claude-agent-sdk')),
        ('Z4 Codex: with the wrapper broken a unit starts the same, and nobody stops it', lambda: broken('codex')),
        ('Z4 Antigravity: with the wrapper broken a unit starts the same, and nobody stops it', lambda: broken('acp-antigravity')),
        ('Z4 Muse: with the wrapper broken a unit starts the same, and nobody stops it', lambda: broken('acp-muse')),
        ('Z4 Antigravity SDK: with the wrapper broken a unit starts the same, and nobody stops it', lambda: broken('agy-sdk')),
        ('Z5 a unit whose Topic is down is stopped a whole grace later, unless the Topic waits for it, and it is told when it is back', owner_away),
        ('Z6 a timer put on a service that was there stops with its lease, and the service does not', timer_of_another),
        ('Z7 an open wait for the service of a timer renews the lease of the timer', waited_by_its_service),
        ('Z8 the environment that the caller gives its unit wins', callers_environment),
        ('Z9 with the folders of several releases in PATH a unit starts once, with one lease', several_releases),
        ('Z10 while the entry of the owner runs, of a release with no leases, nobody stops its unit', owner_on_another_release),
        ('Z11 the time that everything is paused is no part of a lease nor of its grace, also over a start of the entry', paused_as_it_ends),
        ('Z12 a stopped Topic begins no turn for its lease, and reads its receipt', stopped_topic),
        ('Z13 a stop that an entry left begun decides nothing, and no receipt says that it was seen', died_with_a_stop_begun),
        ('Z14 a renewal is of the unit that runs, never of a start that failed', renewed_by_name),
        ('Z15 a wait that comes before the last look at the records renews the unit there, and nothing stops it', wait_wins),
        ('Z16 a wait that comes after it is taken in any Topic, and reads that the unit ended by expiry and when', stop_wins),
        ('Z17 a unit put in the place of the one that was looked at is not stopped', replaced_by_another),
        ('Z18 an entry dies and its stop lives on: who waits and the owner are told', dies_with_its_stop_sent),
        ('Z18 an entry dies before its stop was sent: who waits keeps the unit', dies_before_its_stop),
        ('Z19 what cannot be read whole stops nothing and refuses nothing, and the daily probe says it', unreadable),
        ('Z20 a pause written while the last question is answered stops the stop', paused_at_the_last_question),
        ('Z21 a wait for a service that was there is taken while a timer put on it is stopped', service_that_was_there),
        ('Z22 a wait that is refused leaves no file and renews nothing', refused_whole),
        ('Z23 a renewal counts until the last look at the records, and after it fails with the stop and its hour', renewed_in_time)])
