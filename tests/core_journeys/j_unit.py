#!/usr/bin/env python3
"""The production entry as a systemd unit, with the properties the runbook gives
it (docs/runbooks/core-rewrite-switch-on.md), the reference adapter and a fake
Bot API. The unit is a transient one of a manager of this test alone
(tests/own_manager.py): with that of a host, or with none, the case fails.

U1. the worker runs inside the unit of its conversation, one for the turns of
    the session and none started per turn. The entry dies in a turn: systemd
    starts it again, in the same unit, and the message is answered once. That
    answer comes from recovery: the turn cut is the one that ends, with what
    the harness kept of it, and the message is not given to the harness again.
    (What a worker left behind does is j_leases.py's.)

usage: j_unit.py <daimon-test-entry> <daimon-reference-adapter>
(daimon-entry and daimon-engine-flag are taken from beside them)
"""
import json
import os
import pathlib
import signal
import subprocess
import sys
import uuid

sys.path.insert(1, str(pathlib.Path(__file__).resolve().parents[1]))
import own_manager
from harness import run
from j_files import BIN, Rig, wait


def systemctl(*args):
    return subprocess.run(['systemctl', '--user', *args], capture_output=True, text=True, timeout=30)


class Unit(Rig):
    def start(self, program=None):
        own_manager.guard()
        self.unit = f'daimon-journey-{uuid.uuid4().hex[:12]}'
        done = subprocess.run(['systemd-run', '--user', f'--unit={self.unit}', '--collect', '-p', 'Restart=on-failure', '-p', 'KillMode=process',
                               str(program or BIN / 'daimon-entry'), str(self.root / 'entry.json')],
                              capture_output=True, text=True, timeout=30)
        assert done.returncode == 0, f'no unit: {done.stderr}'
        self.serving(0)

    def serving(self, before):
        """The entry's process, once it is ready and is not `before`."""
        ready = self.root / 'ready.json'
        wait('the entry', lambda: self.main() not in (0, before) and ready.exists() and ready.read_text().strip())
        self.status = 'http://' + json.loads(ready.read_text())['status']
        return self.main()

    def main(self):
        return int(systemctl('show', self.unit, '-p', 'MainPID', '--value').stdout or 0)

    def inside(self):
        """{pid: (parent, command)} of the unit's processes."""
        group = systemctl('show', self.unit, '-p', 'ControlGroup', '--value').stdout.strip()
        out = {}
        for pid in map(int, pathlib.Path(f'/sys/fs/cgroup{group}/cgroup.procs').read_text().split()):
            try:
                parent = int(pathlib.Path(f'/proc/{pid}/stat').read_text().rsplit(')', 1)[1].split()[1])
                out[pid] = (parent, pathlib.Path(f'/proc/{pid}/cmdline').read_bytes().split(b'\0')[0].decode())
            except (FileNotFoundError, ProcessLookupError):
                pass
        return out

    def worker(self):
        main = self.main()
        [pid] = [p for p, (parent, cmd) in self.inside().items() if parent == main and cmd.endswith('-adapter')]
        return pid

    def __exit__(self, *a):
        systemctl('kill', '--kill-whom=all', '--signal=KILL', self.unit)
        systemctl('stop', self.unit)
        super().__exit__(*a)


def resident():
    with Unit() as x:
        workers = []
        for n in range(3):
            x.say(f'Turn {n}')
            wait('the answer', lambda n=n: x.texts(f'Turn {n}'))
            workers.append(x.worker())
        assert len(set(workers)) == 1, f'a worker for each turn: {workers}'

        main = x.main()
        (x.root / 'ready.json').unlink()
        x.say('Cut [fixture:slow=2000]')
        cut = wait('at work', lambda: [t for t in x.observe()['turns'] if t['state'] == 'running'])
        os.kill(main, signal.SIGKILL)
        again = x.serving(main)
        assert int(systemctl('show', x.unit, '-p', 'NRestarts', '--value').stdout) == 1
        wait('its answer', lambda: x.texts('Cut'), 40)
        x.say('After')
        wait('the next answer', lambda: x.texts('After'))
        inside = x.inside()
        assert again in inside and x.worker() in inside, inside
        answers = [t for t in x.texts('Cut') if t.startswith('Reply')]
        assert len(answers) == 1 and not x.texts('cannot confirm'), x.bot.sent
        # Which path answered: another delivery would be another turn, and a
        # second input in the harness's own record.
        view = x.observe()
        [original] = [o for o in view['originals'] if (o['text'] or '').startswith('Cut')]
        turns = [(t['id'], t['state']) for t in view['turns'] if original['id'] in t['originals']]
        read = sum('Cut' in (h.get('text') or '') for p in (x.root / 'entry' / 'adapter').glob('native-*.json')
                   for h in json.loads(p.read_text())['history'])
        assert turns == [(cut[0]['id'], 'finished')] and read == 1, (cut, turns, read)
        print('  the cut message was answered by recovery of its own turn, not by a second delivery', flush=True)


if __name__ == '__main__':
    own_manager.own()
    run([('U1 one resident worker inside the unit of its conversation, which systemd starts again', resident)])
