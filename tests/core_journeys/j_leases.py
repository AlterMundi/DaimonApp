#!/usr/bin/env python3
"""The processes a worker left are ended by the entry when nobody will take them
over (#1635), through the production entry with the reference adapter. The
records are written here, as a worker writes them; the processes are `sleep`.

L1. at its start the entry ends a process kept for a session nobody serves, and
    the harness processes of a worker that is gone, whatever the session.
L2. the same for what is left later, with no restart.
L3. not touched: what is kept for the session that is served, whose term it
    renews; anything under a lock that is held; a process that is not the one
    written down; what another running entry serves; what a record that cannot be
    read may name.
L4. GET /v1/health names those that are alive, and the records it cannot read.

usage: j_leases.py <daimon-test-entry> <daimon-reference-adapter>
"""
import contextlib
import fcntl
import json
import os
import pathlib
import subprocess
import time
import urllib.request

from harness import run
from j_files import KEY, Rig, wait


def identity(pid):
    stat = pathlib.Path(f'/proc/{pid}/stat').read_text().rsplit(')', 1)[1].split()
    boot = pathlib.Path('/proc/sys/kernel/random/boot_id').read_text().strip()
    return {'pid': pid, 'start': int(stat[19]), 'boot': boot}


class Left:
    """Processes with the records of their workers."""

    def __enter__(self):
        self.all = []
        return self

    def __exit__(self, *_):
        for p in self.all:
            p.kill()
            p.wait()

    def process(self):
        self.all.append(subprocess.Popen(['sleep', '300']))
        return self.all[-1]

    def record(self, state, name, session, native=None, kept=None, **change):
        state.mkdir(parents=True, exist_ok=True)
        (state / f'adapter-{name}.lock').touch()
        path = state / f'adapter-{name}.owner'
        kept = kept and {'process': {**identity(kept.pid), **change}, 'purpose': 'console', 'term_ms': 60_000}
        natives = [{**identity(native.pid), **change}] if native else []
        path.write_text(json.dumps({'worker': None, 'socket': '', 'natives': natives, 'session': session,
                                    'conversation': KEY, 'kept': kept}))
        return path


def ended(*processes):
    return all(p.poll() is not None for p in processes)


def left():
    with Rig(lease_check_ms=500) as x, Rig(lease_check_ms=500) as y, Left() as some:
        state = x.root / 'entry' / 'adapter'
        x.say('Hello')
        wait('the answer', lambda: x.texts('Hello'))
        [served] = [c['session'] for c in x.observe()['conversations'] if c['id'] == KEY]
        x.entry.kill()
        x.entry.wait(10)

        gone, native, own, locked, other, elsewhere = (some.process() for _ in range(6))
        over = some.record(state, 'gone', 's~gone', kept=gone)
        some.record(state, 'native', served, native=native)
        mine = some.record(state, 'own', served, kept=own)
        os.utime(mine, (time.time() - 50,) * 2)
        some.record(state, 'other', 's~gone', native=other, kept=other, start=1)
        y.say('Hello')
        wait('the answer of the other entry', lambda: y.texts('Hello'))
        [theirs] = [c['session'] for c in y.observe()['conversations'] if c['id'] == KEY]
        theirs = some.record(y.root / 'entry' / 'adapter', 'own', theirs, kept=elsewhere)
        os.utime(theirs, (time.time() - 50,) * 2)
        unknown, cut = state / 'adapter-unknown.owner', '{"worker": null, "nat'
        (state / 'adapter-unknown.lock').touch()
        unknown.write_text(cut)
        some.record(state, 'locked', 's~gone', native=locked, kept=locked)
        with open(state / 'adapter-locked.lock') as held:
            fcntl.flock(held, fcntl.LOCK_EX)
            x.start()
            wait('the end of what was left', lambda: ended(gone, native), 5)
            wait('its record to go', lambda: not over.exists(), 5)
            later = some.process()
            some.record(state, 'later', 's~gone', kept=later)
            wait('the end of what was left later', lambda: ended(later), 5)
            time.sleep(1)
            assert not any(p.poll() is not None for p in (own, locked, other, elsewhere)), 'not its own'
            assert time.time() - mine.stat().st_mtime < 5, 'its term was not renewed'
            with contextlib.closing(urllib.request.urlopen(x.status + '/v1/health', timeout=10)) as r:
                health = json.load(r)
            assert time.time() - theirs.stat().st_mtime < 5, 'the other entry does not run'
            [said] = [p['unknown'] for p in health['processes'] if 'unknown' in p]
            assert unknown.name in said and unknown.read_text() == cut, health
            alive = {p['pid']: p for p in health['processes'] if 'pid' in p}
            assert health['ok'] and set(alive) == {own.pid, locked.pid}, health
            assert alive[own.pid]['conversation'] == KEY and alive[own.pid]['purpose'] == 'console', health
            assert alive[own.pid]['expires_at'] > time.time() * 1000, health
        wait('the end once the lock is free', lambda: ended(locked), 5)


if __name__ == '__main__':
    run([('L what a worker left ends when nobody takes it over', left)])
