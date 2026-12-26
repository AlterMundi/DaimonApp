#!/usr/bin/env python3
"""The units that a Topic's harness starts have an owner, a purpose and an
expiry (docs/process-leases.md, row `process-owner-expiry`), through the
production entry and each harness's own adapter. The harness is a stand-in that
runs a script in a login shell, as a model does. The units are real ones of the
user's manager, with names of their own, gone at the end; with no user manager
the cases fail.

Z1. a unit started with nothing special has this Topic as its owner, a purpose
    and 24 h, also when a program started it, and when a unit did.
Z2. one that says 6 s is told to the session once when they are over. Renewed
    it goes on; not renewed it stops after the grace, with a receipt in the
    Topic, and the file it wrote stays.
Z3. an open register_worker that names it renews it with no notice.
Z4. with the wrapper broken a unit starts the same, with no lease, and is never
    stopped. So does one that a person starts in a terminal.
Z5. the owner's entry is down: another Topic's stops the unit later, and the
    owner is told when it is back.

usage: unit_leases.py <daimon-test-entry> <daimon-reference-adapter>
"""
import json
import os
import pathlib
import subprocess
import sys
import tempfile
import time
import uuid

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / 'core_journeys'))
from harness import run  # noqa: E402
from j_files import BIN, wait  # noqa: E402
from routes import entry_adapter  # noqa: E402
from topic_rows import given, settled, topic  # noqa: E402

SHIMS = pathlib.Path(__file__).resolve().parents[2] / 'scripts' / 'units'


def systemctl(*args):
    return subprocess.run(['systemctl', '--user', *args], capture_output=True, text=True, timeout=60).stdout.strip()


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
        self.tmp.cleanup()

    def topic(self, route, grace=6000, **more):
        """A Topic that `daimon-entry` serves with the adapter of that harness."""
        assert (BIN / 'daimon-entry').exists()

        def adapter(root):
            made = entry_adapter(BIN, route)
            return {'args': [*made['args'], '--env', f'PATH={os.environ["PATH"]}',
                             '--env', f'XDG_RUNTIME_DIR={os.environ["XDG_RUNTIME_DIR"]}']}
        return topic(route, adapter, unit_leases=str(self.records), unit_shims=str(SHIMS), unit_grace_ms=grace,
                     lease_check_ms=300, **more)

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
""")
        person = subprocess.run(['systemd-run', '--user', '--collect', f'--unit={h.tag}-person', 'sleep', '300'],
                                capture_output=True, text=True, timeout=30)
        assert person.returncode == 0, person.stderr
        time.sleep(4)
        for name in 'a', 'b', 'c', 'person':
            assert active(f'{h.tag}-{name}.service'), (name, said)
            assert systemctl('show', '-p', 'Documentation', '--value', f'{h.tag}-{name}.service') == '', name
        assert h.leases() == [] and given(x, '[core] The unit') == 0


def owner_away():
    with Host() as h, h.topic('codex') as owner:
        unit = f'{h.tag}-away.service'
        h.shell(owner, f"systemd-run --user --collect --unit={unit} --description='Is left alone' sleep 300")
        owner.entry.kill()
        owner.entry.wait(10)
        # As it is an hour and the grace after its time.
        [path] = h.records.glob('*.json')
        lease = json.loads(path.read_text())
        path.write_text(json.dumps({**lease, 'expires_at': int(time.time() * 1000) - 3_600_000 - 6000}))
        with h.topic('codex', thread=9) as other:
            wait('its stop by the other', lambda: not active(unit), 40)
            assert given(other, unit) == 0 and other.texts(unit) == [], 'told to somebody else'
        assert h.lease(unit)['stopped_at']
        owner.start()
        wait('the receipt', lambda: given(owner, f'The unit {unit} was stopped') == 1, 40)
        wait('its record to go', lambda: h.leases() == [])


if __name__ == '__main__':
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
        ('Z5 a unit whose Topic is down is stopped later, and its Topic is told when it is back', owner_away)])
