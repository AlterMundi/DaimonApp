#!/usr/bin/env python3
"""`current` is set to an earlier release, which does not read a pause of
everything, while one holds. That release's own programs and its own
`start-topic` serve from then on, over the host of
tests/core_journeys/j_topic_open.py: its units run under a stand-in of
systemctl, never under the manager of the host.

V1. `use` is accepted and says until when the Topics wait, and so does
    `status`. They answer the person here meanwhile. One whose entry is killed
    in the pause is given up by the earlier `start-topic`; the entry that comes
    back takes that back. When the pause ends all cross by themselves, are
    answered there once, and come back with another `use`.
V2. The same pause, ended by the person: they cross at once.

usage: pause_crossing.py <daimon-entry> <daimon-reference-adapter> <telecodex> <daimon-engine-flag> EARLIER [V1 ...]

EARLIER holds bin/ and scripts/ of that release. Of one that reads the pause nothing is tried.
"""
import datetime
import json
import os
import pathlib
import shutil
import signal
import subprocess
import sys
import time

EARLIER = pathlib.Path(sys.argv.pop(5)).resolve()
sys.path.insert(1, str(pathlib.Path(__file__).resolve().parents[1] / 'core_journeys'))
import j_one_update as one  # noqa: E402
from j_rewrite_entry import report, wait  # noqa: E402
from j_topic_open import RECORD, crossed, host, posts, write  # noqa: E402

THREADS = (60, 61)
NAMES = tuple(f't{t}' for t in THREADS)


def earlier(h):
    """core-two is that release: its programs, its scripts and its record."""
    at = h.releases / 'core-two'
    for program in (at / 'bin').iterdir():
        program.unlink()
        shutil.copy(EARLIER / 'bin' / program.name, program)
    shutil.rmtree(at / 'scripts')
    shutil.copytree(EARLIER / 'scripts', at / 'scripts', ignore=shutil.ignore_patterns('__pycache__'))
    built = json.loads(subprocess.run([at / 'bin/daimon-engine-flag', 'acceptance'], capture_output=True, text=True, timeout=30, check=True).stdout)['commit']
    (at / RECORD).write_text(json.dumps({**json.loads((at / RECORD).read_text()), 'commit': built, 'complete': True}))
    h.sums('core-two')


def paused(x, seconds):
    now = int(time.time() * 1000)
    write(x, "INSERT INTO pauses(id, person, at, number, until, since) VALUES('trial', '100', ?, 0, ?, ?)", now // 1000 * 1000, now + seconds * 1000, now)
    return now / 1000 + seconds


def set_back(h, until):
    """`current` names the earlier release, in the pause: what `use` and `status` say of it."""
    done = h.use('core-one', 'use', 'core-two')
    assert done.returncode == 0, done.stdout + done.stderr
    when = f'{datetime.datetime.fromtimestamp(int(until), datetime.UTC):%FT%TZ}'
    assert f'paused until {when}' in done.stdout and all(n in done.stdout for n in NAMES), done.stdout
    for name in NAMES:
        wait(f'status says why {name} waits', lambda: 'everything is paused until' in str(one.status(h)[0][name].get('why')), 20)
        of = one.status(h)[0][name]
        assert (of['state'], of['running']) == ('has not crossed', 'core-one') and 'core-two' in of['why'], of
    return of['why']


def answered(x, word):
    for t in THREADS:
        x.j.admit(f'And now [fixture:reply={word} {t}]', topic=t)
    for t in THREADS:
        wait('it answers', lambda: posts(x, t, f'{word} {t}'), 40)


def v1():
    with host() as (x, h):
        earlier(h)
        one.topics(x, h, *THREADS)
        native = {n: one.seen(h, n)['conversations'][0]['native_session'] for n in NAMES}
        until = paused(x, 75)
        why = set_back(h, until)
        answered(x, 'in the pause')
        first = one.pid(h, 't61')
        log = h.home / 'units/daimon-t61.log'
        os.killpg(first, signal.SIGKILL)
        wait('the earlier start-topic gives it up', lambda: 'core-two did not open: core-one left what core-two cannot take: everything is paused' in log.read_text(), 40)
        wait('it is back', lambda: one.pid(h, 't61') != first and (h.health('t61') or {}).get('release', {}).get('waits'), 40)
        assert 'refused' not in one.record(h, 't61'), one.record(h, 't61')
        x.j.admit('Again [fixture:reply=it is back]', topic=61)
        wait('it answers', lambda: posts(x, 61, 'it is back'), 40)
        assert time.time() < until - 3, 'the pause ended before the test looked'
        assert all(h.release_of(n) == ['core-one'] * 3 for n in NAMES), [h.release_of(n) for n in NAMES]
        time.sleep(max(0, until - time.time() - 2))
        assert all(h.release_of(n) == ['core-one'] * 3 for n in NAMES), 'it crossed in the pause'
        for n in NAMES:
            wait(f'{n} crossed', lambda: crossed(h, n, 'core-two'), 60)
        took = time.time() - until
        answered(x, 'in the earlier one')
        assert not one.alerts(h, 'did not open'), one.alerts(h, 'did not open')
        time.sleep(1.1)
        h.used('core-one')
        for n in NAMES:
            wait(f'{n} is back', lambda: crossed(h, n, 'core-one'), 60)
        answered(x, 'back again')
        time.sleep(2)
        counts = {word: [len(posts(x, t, f'{word} {t}')) for t in THREADS] for word in ('in the pause', 'in the earlier one', 'back again')}
        assert set(map(tuple, counts.values())) == {(1, 1)} and len(posts(x, 61, 'it is back')) == 1, counts
        assert native == {n: one.seen(h, n)['conversations'][0]['native_session'] for n in NAMES}
        report('V1 set to an earlier release in a pause, all wait here and cross by themselves when it ends', {'waits': why, 'crossed_after_s': round(took)})


def v2():
    with host() as (x, h):
        earlier(h)
        one.topics(x, h, *THREADS)
        set_back(h, paused(x, 3600))
        now = int(time.time() * 1000)
        write(x, "UPDATE pauses SET until = ? WHERE id = 'trial'", now)
        for n in NAMES:
            wait(f'{n} crossed', lambda: crossed(h, n, 'core-two'), 60)
        answered(x, 'at once')
        report('V2 the person ends the pause: they cross at once', {})


CASES = {'V1': v1, 'V2': v2}

if __name__ == '__main__':
    if "'until'" in (EARLIER / 'scripts/topic/releases.py').read_text():
        sys.exit(print('that release reads a pause: nothing holds a Topic from it, and nothing is tried here'))
    for name in sys.argv[5:] or CASES:
        CASES[name]()
