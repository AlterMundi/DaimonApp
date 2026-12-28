#!/usr/bin/env python3
"""The units that a Topic's harness starts have an owner, a purpose and an
expiry (docs/process-leases.md, row `process-owner-expiry`), through the
production entry and each harness's own adapter. The harness is a stand-in that
runs a script in a login shell, as a model does. The units are real ones, of a
manager of these tests alone (own_manager.py).

Z1. a unit started with nothing special has this Topic as its owner, a purpose
    and 24 h, also when a program started it, and when a unit did. In a login
    shell, which sets PATH anew, a program that is not bash starts one with none.
Z2. one that says 6 s is told to the session once when they are over, with the
    commands, and goes on. Renewed it is told once more when that is over.
    `daimon-lease stop` ends it, and the file it wrote stays.
Z3. the owner's entry is down as a unit expires: it goes on, no other Topic is
    told, the daily probe lists it, and the owner is told when it is back.
Z4. with the wrapper broken a unit starts the same, with no lease; also when
    what broke had said something. So does one that a person starts.
Z5. a stop is of the owner or of a person of the host, by the whole name or a
    part that is of one unit alone, and never of a unit with no lease.
Z6. a timer put on a service that was there: the stop ends the timer, never the
    service; with a service of its own, both.
Z7. another unit takes the name while a stop is on its way: it goes on.
Z8. the PATH and the variables that the caller gives its unit, or a command,
    are what it has, also in bash.
Z9. with the folders of several releases in PATH the real one runs, once.
Z10. everything is paused (`/stop all`) as a lease ends, with a start of the
    entry in it: the owner is told later by as long as that stood.
Z11. a stopped Topic begins no turn for it, and is told once it goes on.
Z12. a second start with a name that is taken fails, and a renewal is of the
    unit that runs; with none, it fails.
Z13. an answer of systemd with no Documentation is no proof that a unit ended:
    its record stays, the probe says that it does not know, and the owner is
    told once the answer is whole.
Z14. the entry and the probe refuse the same records.
Z15. in a shell that has only the copy Claude Code makes of the functions of
     another, without those that begin with `_`, both commands do the same.

usage: unit_leases.py <daimon-test-entry> <daimon-reference-adapter>
"""
import concurrent.futures
import contextlib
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
from unittest import mock

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / 'core_journeys'))
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[2] / 'scripts'))
import live_probes  # noqa: E402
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

    def topic(self, route, **more):
        """A Topic that `daimon-entry` serves with the adapter of that harness."""
        assert (BIN / 'daimon-entry').exists()

        def adapter(root):
            made = entry_adapter(BIN, route)
            return {'args': [*made['args'], '--env', f'PATH={os.environ["PATH"]}',
                             '--env', f'XDG_RUNTIME_DIR={os.environ["XDG_RUNTIME_DIR"]}']}
        return topic(route, adapter, unit_leases=str(self.records), unit_shims=str(SHIMS), lease_check_ms=300, **more)

    def leases(self):
        return [json.loads(p.read_text()) for p in self.records.glob('*.json')]

    def lease(self, unit):
        found = [lease for lease in self.leases() if lease['unit'] == unit]
        return found[0] if found else None

    def shell(self, x, script):
        """The model of the topic runs it; what it said."""
        path = self.root / uuid.uuid4().hex
        path.write_text(script + '\necho DONE\n')
        x.say(f'Run it {path.name} [fixture:shell={path},reply=RAN]')
        out = pathlib.Path(f'{path}.out')
        wait('the script', lambda: out.exists() and out.read_text().endswith('DONE\n'), 60)
        wait('its answer', lambda: settled(x, path.name))
        return out.read_text()


def active(unit):
    return systemctl('show', '-p', 'ActiveState', '--value', unit) == 'active'


def told(x, unit):
    return given(x, f'The unit {unit} that you started')


def person(h, *args, **env):
    """What `daimon-lease` says to somebody in a terminal of the host, or in another conversation."""
    env = {**{k: v for k, v in os.environ.items() if not k.startswith('DAIMON_')}, 'DAIMON_ENTRY': str(BIN / 'daimon-entry'), 'DAIMON_LEASES': str(h.records), **env}
    done = subprocess.run([SHIMS / 'daimon-lease', *args], env=env, capture_output=True, text=True, timeout=150)
    return done.returncode, done.stdout + done.stderr


def probe(h):
    return live_probes.reaper_health({'dir': str(h.records)})


def owned(route):
    with Host() as h, h.topic(route) as x:
        name = f'{h.tag}-program'
        nested = f"systemd-run --user --collect --unit={h.tag}-nested sleep 300"
        said = h.shell(x, f"""
PATH=$HARNESS_PATH python3 -c 'import subprocess; subprocess.run(["systemd-run", "--user", "--collect", "--unit={name}", "--description=A bench", "sleep", "300"])'
echo "a program finds $(type -P systemd-run)"
python3 -c 'import subprocess; subprocess.run(["systemd-run", "--user", "--collect", "--unit={h.tag}-login", "sleep", "300"])'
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
        login = f'{h.tag}-login.service'  # where /etc/profile leaves PATH as it was there is no such limit
        assert active(login) and (h.lease(login) is None) == (f'a program finds {SHIMS}/systemd-run' not in said), (said, h.leases())
        assert plain['purpose'] == 'runs sh; no purpose was given' and others[0]['purpose'] == 'A bench', (plain, others)


def expires(route):
    with Host() as h, h.topic(route) as x:
        kept, unit = h.root / 'kept', f'{h.tag}-bench.service'
        h.shell(x, f"DAIMON_LEASE=6s systemd-run --user --collect --unit={unit} --description='A bench' sh -c 'echo kept > {kept}; exec sleep 300'")
        wait('its notice', lambda: told(x, unit) == 1, 40)
        [notice] = [t for t in history(x) if f'The unit {unit} that you started' in t]
        for part in ('A bench', 'reached its expiry on', 'UTC', f'`daimon-lease renew {unit} 24h`', f'`daimon-lease stop {unit}`'):
            assert part in notice, notice
        time.sleep(3)
        assert active(unit) and told(x, unit) == 1, 'told again, or stopped'
        said = h.shell(x, f'daimon-lease renew {unit} 6s')
        assert unit in said, said
        time.sleep(4)
        assert told(x, unit) == 1, 'told before its new time was over'
        wait('the notice of its new time', lambda: told(x, unit) == 2, 40)
        time.sleep(3)
        assert active(unit) and told(x, unit) == 2, 'told again, or stopped'
        said = h.shell(x, f'daimon-lease stop {unit}')
        assert f'{{"kept":"its files, output and folders","stopped":["{unit}"]}}' in said, said
        assert not active(unit) and kept.read_text() == 'kept\n' and h.leases() == [], h.leases()


def owner_away():
    with Host() as h, h.topic('codex') as x, h.topic('codex', thread=9) as other:
        unit = f'{h.tag}-away.service'
        h.shell(x, f'DAIMON_LEASE=4s systemd-run --user --collect --unit={unit} sleep 300')
        x.entry.kill()
        x.entry.wait(10)
        time.sleep(7)
        ok, detail = probe(h)
        assert active(unit) and ok and f'{unit} of {x.key}' in detail, detail
        assert told(other, unit) == 0 and other.texts(unit) == [], 'told to somebody else'
        x.start()
        wait('its notice', lambda: told(x, unit) == 1, 40)
        x.restart()
        time.sleep(3)
        assert told(x, unit) == 1 and active(unit), 'told again after a start'
        systemctl('stop', unit)
        assert 'expired=[]' in probe(h)[1], probe(h)
        with contextlib.suppress(FileNotFoundError):
            [path] = h.records.glob('*.json')
            path.write_text('{')
            assert not probe(h)[0] and path.name in probe(h)[1], probe(h)
            path.unlink()


def broken(route):
    with Host() as h, h.topic(route) as x:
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


def stopped_by():
    with Host() as h, h.topic('codex') as x:
        name = f'{h.tag}-mine'
        h.shell(x, f"""
for n in a b; do systemd-run --user --collect --unit={name}-$n sleep 300; done
systemd-run --user --unit={name}-b.service --on-calendar=yearly
""")
        subprocess.run(['/usr/bin/systemd-run', '--user', '--collect', f'--unit={h.tag}-person', 'sleep', '300'], check=True, capture_output=True, timeout=30)
        for args, env in ((('stop', f'{name}-a'), {'DAIMON_CONVERSATION': '-1001:9'}), (('stop', f'{h.tag}-person'), {}),
                          (('stop', f'{name}-b'), {}), (('stop', f'{name}-c'), {}), (('stop',), {})):
            code, said = person(h, *args, **env)
            assert code == 1 and said.startswith('daimon-lease: '), said
        assert 'several units' in person(h, 'stop', f'{name}-b')[1]
        for unit in f'{name}-a.service', f'{name}-b.service', f'{name}-b.timer', f'{h.tag}-person.service':
            assert active(unit), unit
        code, said = person(h, 'stop', f'{name}-a')
        assert code == 0 and json.loads(said)['stopped'] == [f'{name}-a.service'] and not active(f'{name}-a.service'), said
        # With the variables of nobody, the records of the user and the program beside it.
        assert person(h, 'renew', f'{name}-b.timer', '2d')[0] == 0 and h.lease(f'{name}-b.timer')['length_ms'] == 2 * 86_400_000
        code, said = person(h, 'stop', f'{name}-b.timer')
        assert code == 0 and json.loads(said)['stopped'] == [f'{name}-b.timer'] and active(f'{name}-b.service'), said


def timers():
    with Host() as h, h.topic('codex') as x:
        there, own = f'{h.tag}-there', f'{h.tag}-own'
        subprocess.run(['/usr/bin/systemd-run', '--user', '--collect', f'--unit={there}', 'sleep', '300'], check=True, capture_output=True, timeout=30)
        h.shell(x, f"""
systemd-run --user --unit={there}.service --on-calendar=yearly
systemd-run --user --collect --unit={own} --on-active=1s --timer-property=AccuracySec=100ms --timer-property=RemainAfterElapse=yes sleep 300
""")
        wait('its service', lambda: active(f'{own}.service'))
        said = h.shell(x, f'daimon-lease stop {there}; daimon-lease stop {own}')
        assert f'"stopped":["{there}.timer"]' in said and f'"stopped":["{own}.timer","{own}.service"]' in said, said
        assert active(f'{there}.service') and not any(active(f'{n}.timer') for n in (there, own)) and not active(f'{own}.service')


BUSCTL = '''#!/bin/sh
touch "$0.held"
while [ -e "$0.hold" ]; do sleep 0.05; done
exec /usr/bin/busctl "$@"
'''


def name_taken_by_another():
    with Host() as h, h.topic('codex') as x:
        unit, held = f'{h.tag}-again.service', h.root / 'bin' / 'busctl'
        h.shell(x, f'systemd-run --user --collect --unit={unit} sleep 300')
        held.parent.mkdir()
        held.write_text(BUSCTL)
        held.chmod(0o755)
        hold = pathlib.Path(f'{held}.hold')
        hold.touch()
        with concurrent.futures.ThreadPoolExecutor() as pool:
            asked = pool.submit(person, h, 'stop', unit, PATH=f'{held.parent}:{os.environ["PATH"]}')
            wait('the stop on its way', pathlib.Path(f'{held}.held').exists)
            systemctl('stop', unit)
            subprocess.run(['/usr/bin/systemd-run', '--user', '--collect', f'--unit={unit}', 'sleep', '300'], check=True, capture_output=True, timeout=30)
            hold.unlink()
            code, said = asked.result(60)
        assert code == 1 and 'had ended by itself' in said and active(unit), said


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
        # What it has with no wrapper: only the PATH that somebody set.
        ours, run = '/usr/bin:/bin', "--user --wait --pipe --collect --quiet"
        test = f"""/bin/bash -c 'test "$PATH" = {ours}'"""
        said = h.shell(x, f"""
systemd-run {run} -E PATH={ours} {test}; echo setenv $?
PATH={ours} systemd-run {run} --setenv=PATH {test}; echo name $?
systemd-run {run} -p Environment=PATH={ours} {test}; echo property $?
systemd-run {run} -p ExecSearchPath=/usr/bin -p ExecSearchPath=/bin {test}; echo search $?
systemd-run {run.replace("--wait --pipe", "--scope")} -E PATH={ours} {test}; echo scope $?
PATH={ours} {test}; echo command $?
""")
        assert said.splitlines()[-7:] == [*(f'{n} 0' for n in ('setenv', 'name', 'property', 'search', 'scope', 'command')), 'DONE'], said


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


def copied_functions():
    with Host() as h, h.topic('claude-agent-sdk') as x:
        unit, copy = f'{h.tag}-copied.service', h.root / 'copy.sh'
        said = h.shell(x, f"""
for f in $(declare -F | cut -d' ' -f3 | grep -v '^_'); do declare -f $f; done > {copy}
export PATH={SHIMS}:$PATH
env -u BASH_ENV bash -c '. {copy}; type -t systemd-run daimon-lease; systemd-run --user --collect --unit={unit} sleep 300; daimon-lease list'
""")
        assert said.count('function') == 2 and said.count(unit) >= 1, said
        assert active(unit) and [lease['unit'] for lease in h.leases()] == [unit], h.leases()


def pause_all(x, seconds):
    """The person's `/stop all`, as the Gateway writes it; its end."""
    now = int(time.time() * 1000)
    with contextlib.closing(sqlite3.connect(x.root / 'flag.sqlite', timeout=10)) as db, db:
        db.execute('INSERT INTO pauses(id, person, at, number, until, since) VALUES(?, ?, ?, 0, ?, ?)',
                   (f'by-hand-{now}', '100', now // 1000 * 1000, now + seconds * 1000, now))
    return (now + seconds * 1000) / 1000


def paused_as_it_ends():
    with Host() as h, h.topic('codex') as x:
        unit = f'{h.tag}-paused.service'
        h.shell(x, f'DAIMON_LEASE=5s systemd-run --user --collect --unit={unit} sleep 300')
        made = h.lease(unit)['made_at'] / 1000
        until = pause_all(x, 12)
        x.restart()
        while time.time() < until - 0.5:
            assert told(x, unit) == 0, 'its time went by in the pause'
            time.sleep(0.3)
        assert until - made < 16, 'the pause stood too late for this case'
        wait('its notice', lambda: told(x, unit) == 1, 40)
        assert time.time() - made > 16.5 and active(unit), time.time() - made


def stopped_topic():
    with Host() as h, h.topic('codex') as x:
        unit = f'{h.tag}-stopped.service'
        h.shell(x, f'DAIMON_LEASE=4s systemd-run --user --collect --unit={unit} sleep 300')
        x.say('/stop', control={'command': '/stop', 'args': ''})
        wait('its Stop', lambda: x.texts('Stopped.'))
        turns = len(x.observe()['turns'])
        time.sleep(6)
        x.restart()
        time.sleep(2)
        assert len(x.observe()['turns']) == turns and active(unit), 'a turn began in a stopped Topic'
        x.say('/resume', control={'command': '/resume', 'args': ''})
        wait('what it was told', lambda: told(x, unit) == 1, 40)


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
        first, second = sorted(h.leases(), key=lambda lease: lease['made_at'])
        assert first['expires_at'] - first['began_at'] == 3 * 86_400_000, first
        assert second['expires_at'] - second['made_at'] == 86_400_000, second
        systemctl('stop', name)
        assert 'NOT RENEWED' in h.shell(x, f'daimon-lease renew {name} 3d || echo NOT RENEWED')


UNSAID = '''#!/bin/sh
out=$(/usr/bin/systemctl "$@")
code=$?
printf '%s\\n' "$out" | grep -v '^Documentation='
exit $code
'''


def not_said():
    with Host() as h, h.topic('codex') as x:
        unit, less = f'{h.tag}-unsaid.service', h.root / 'bin' / 'systemctl'
        h.shell(x, f'systemd-run --user --collect --unit={unit} sleep 300')
        less.parent.mkdir()
        less.write_text(UNSAID)
        less.chmod(0o755)
        x.entry.terminate()
        x.entry.wait(60)
        [path] = h.records.glob('*.json')
        lease = json.loads(path.read_text())
        path.write_text(json.dumps({**lease, **{k: lease[k] - 2 * 86_400_000 for k in ('made_at', 'began_at', 'expires_at')}}))
        with mock.patch.dict(os.environ, PATH=f'{less.parent}:{os.environ["PATH"]}'):
            x.start()
            time.sleep(3)
            ok, detail = probe(h)
        assert path.exists() and active(unit) and told(x, unit) == 0, 'its only record is gone'
        assert not ok and path.name in detail, detail
        x.restart()
        wait('its notice', lambda: told(x, unit) == 1, 40)
        assert probe(h)[0] and unit in probe(h)[1], probe(h)


def same_records():
    now = int(time.time() * 1000)
    good = {'unit': 'daimon-lease-test-none.service', 'owner': '-1001:8', 'purpose': 'x', 'made_at': 1, 'length_ms': 1, 'began_at': 1, 'expires_at': now + 9_000_000}
    text = json.dumps(good)
    taken = [good, {**good, 'later': {'a': [1.5, None]}}, {**good, 'expires_at': 2}]
    taken = [*map(json.dumps, taken), text[:-1] + ', "expires_at": 2}', text[:-1] + ', "unit": "b.service"}']
    refused = [None, [], 1, 'x', {}, {'expires_at': good['expires_at']}, list(good.values())]
    refused += [{k: v for k, v in good.items() if k != name} for name in good]
    refused += [{**good, name: wrong} for name in good for wrong in (None, True, 1.0, -1, 2 ** 64, [], {})]
    refused += [{**good, name: 1 if isinstance(good[name], str) else '1'} for name in good]
    refused = [*map(json.dumps, refused), '', '{', text + 'x', '\ufeff' + text, text[:-1] + ', "later": NaN}', text[:-1] + ', "later": 1e999}',
               text.replace('"x"', '"\\ud800"'), text.encode().replace(b'"x"', b'"\xff"'), text.encode('utf-16')]
    with Host() as h:
        h.records.mkdir()
        path = h.records / 'a.json'
        for raw, reads in [(t, True) for t in taken] + [(t, False) for t in refused]:
            path.write_bytes(raw if isinstance(raw, bytes) else raw.encode())
            [entry] = json.loads(person(h, 'list')[1])
            ok, detail = probe(h)
            assert ('unreadable' not in entry, ok) == (reads, reads), (raw, entry, detail)
            assert reads or path.name in detail, (raw, detail)
        path.unlink()


if __name__ == '__main__':
    own_manager.own()
    run([
        ('Z1 Claude: a unit that its session starts has an owner, a purpose and an expiry', lambda: owned('claude-agent-sdk')),
        ('Z1 Codex: a unit that its session starts has an owner, a purpose and an expiry', lambda: owned('codex')),
        ('Z1 Antigravity: a unit that its session starts has an owner, a purpose and an expiry', lambda: owned('acp-antigravity')),
        ('Z1 Muse: a unit that its session starts has an owner, a purpose and an expiry', lambda: owned('acp-muse')),
        ('Z1 Antigravity SDK: a unit that its session starts has an owner, a purpose and an expiry', lambda: owned('agy-sdk')),
        ('Z2 Claude: an expired unit is told once for each time it was given, and goes on until its owner stops it', lambda: expires('claude-agent-sdk')),
        ('Z2 Codex: an expired unit is told once for each time it was given, and goes on until its owner stops it', lambda: expires('codex')),
        ('Z2 Antigravity: an expired unit is told once for each time it was given, and goes on until its owner stops it', lambda: expires('acp-antigravity')),
        ('Z2 Muse: an expired unit is told once for each time it was given, and goes on until its owner stops it', lambda: expires('acp-muse')),
        ('Z2 Antigravity SDK: an expired unit is told once for each time it was given, and goes on until its owner stops it', lambda: expires('agy-sdk')),
        ('Z3 a unit whose Topic is down goes on, is in the report, and is told once when the Topic is back', owner_away),
        ('Z4 Claude: with the wrapper broken a unit starts the same', lambda: broken('claude-agent-sdk')),
        ('Z4 Codex: with the wrapper broken a unit starts the same', lambda: broken('codex')),
        ('Z4 Antigravity: with the wrapper broken a unit starts the same', lambda: broken('acp-antigravity')),
        ('Z4 Muse: with the wrapper broken a unit starts the same', lambda: broken('acp-muse')),
        ('Z4 Antigravity SDK: with the wrapper broken a unit starts the same', lambda: broken('agy-sdk')),
        ('Z5 its owner or a person stops a unit, and nobody one with no lease', stopped_by),
        ('Z6 the stop of a timer ends its own service, and not one that was there', timers),
        ('Z7 a unit that takes the name while a stop is on its way goes on', name_taken_by_another),
        ('Z8 the environment that the caller gives its unit wins', callers_environment),
        ('Z9 with the folders of several releases in PATH a unit starts once, with one lease', several_releases),
        ('Z10 the time that everything is paused is no part of a lease, also over a start of the entry', paused_as_it_ends),
        ('Z11 a stopped Topic begins no turn for its lease, and is told when it goes on', stopped_topic),
        ('Z12 a renewal is of the unit that runs, never of a start that failed', renewed_by_name),
        ('Z13 a unit of which systemd does not say all keeps its record, and is told when it does', not_said),
        ('Z14 the entry and the probe refuse the same records', same_records),
        ('Z15 a shell with the functions that Claude Code copies has both commands', copied_functions)])
