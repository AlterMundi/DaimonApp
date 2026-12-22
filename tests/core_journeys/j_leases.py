#!/usr/bin/env python3
"""The processes that workers left are ended by the entry, or by the next worker
(#1635), through the production entry with the reference adapter. The records
are written here, as a worker writes them; the processes are `sleep`.

L1. at its start the entry ends the processes of a worker that is gone, whatever
    the session.
L2. the same for what is left later, with no restart.
L3. not touched: anything under a lock that is held; a process that is not the
    one written down; another running entry's; what a record that cannot be read
    may name; what a record copied from another directory names, or one of an
    earlier release that nothing proves (#1893).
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

    def record(self, state, name, process, place=None, **change):
        state.mkdir(parents=True, exist_ok=True)
        (state / f'adapter-{name}.lock').touch()
        path = state / f'adapter-{name}.owner'
        at = state.stat()
        place = place or {'path': str(state.resolve()), 'device': at.st_dev, 'inode': at.st_ino}
        path.write_text(json.dumps({'worker': None, 'place': place, 'socket': '', 'natives': [{**identity(process.pid), **change}],
                                    'session': 's~gone', 'conversation': KEY}))
        return path


def ended(*processes):
    return all(p.poll() is not None for p in processes)


def left():
    with Rig(lease_check_ms=500) as x, Rig(lease_check_ms=500) as y, Left() as some:
        state = x.root / 'entry' / 'adapter'
        x.entry.kill()
        x.entry.wait(10)

        gone, locked, other, elsewhere, copied = (some.process() for _ in range(5))
        over = some.record(state, 'gone', gone)
        some.record(state, 'other', other, start=1)
        some.record(state, 'locked', locked)
        # Written in another directory, and copied here (#1893).
        some.record(state, 'copied', copied, place={'path': '/elsewhere', 'device': 1, 'inode': 1})
        unknown, cut = state / 'adapter-unknown.owner', '{"worker": null, "nat'
        (state / 'adapter-unknown.lock').touch()
        unknown.write_text(cut)
        theirs = y.root / 'entry' / 'adapter'
        some.record(theirs, 'busy', elsewhere)
        with open(state / 'adapter-locked.lock') as held, open(theirs / 'adapter-busy.lock') as held_there:
            fcntl.flock(held, fcntl.LOCK_EX)
            fcntl.flock(held_there, fcntl.LOCK_EX)
            x.start()
            wait('the end of what was left', lambda: ended(gone), 5)
            wait('its record to go', lambda: not over.exists(), 5)
            later, there = some.process(), some.process()
            some.record(state, 'later', later)
            some.record(theirs, 'later', there)
            wait('the end of what was left later, at both', lambda: ended(later, there), 5)
            time.sleep(1)
            assert not any(p.poll() is not None for p in (locked, other, elsewhere, copied)), 'not its own'
            with contextlib.closing(urllib.request.urlopen(x.status + '/v1/health', timeout=10)) as r:
                health = json.load(r)
            [said] = [p['unknown'] for p in health['processes'] if 'unknown' in p]
            assert unknown.name in said and unknown.read_text() == cut, health
            alive = {p['pid']: p['conversation'] for p in health['processes'] if 'pid' in p}
            assert health['ok'] and alive == {locked.pid: KEY, copied.pid: KEY}, health
            assert [p['pid'] for p in health['processes'] if 'left' in p] == [copied.pid], health
        wait('the end once the lock is free', lambda: ended(locked, elsewhere), 5)


if __name__ == '__main__':
    run([('L what a worker left is ended', left)])
