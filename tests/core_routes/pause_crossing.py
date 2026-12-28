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
V3. The release that serves is itself still tried, and its entry is killed
    after `use` of the one before, in the pause: that one's `start-topic` finds
    nobody who can take the Topic, with its alert, and asks again: within ten
    minutes by itself, and at once with another `use`. In the pause that opens
    nothing. After its end it does, and what came is answered once. A
    `start-topic` of before that (no `Silent` in its releases.py) leaves it
    stopped for good: that `use` and then a start of its unit bring it back.
V4. `/stop all` with every release reading a pause: it is on. The earlier one
    is installed afterwards and serves a Topic: that one is told as not
    reached, with its release, at once and in the summary. The Gateway starts
    again: it serves, the order is off, and names that release.
V5. Only with an earlier release that reads the pause: nothing holds a Topic
    from it. It crosses in the pause with a turn cut, stays paused there and
    answers the person, and that turn is done once, there, after the end. It
    comes back with another `use`.

usage: pause_crossing.py <daimon-entry> <daimon-reference-adapter> <telecodex> <daimon-engine-flag> EARLIER [V1 ...]

EARLIER holds bin/ and scripts/ of that release. With one that reads the pause V5 is tried, and nothing else.
"""
import contextlib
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
ASKS = 'class Silent' in (EARLIER / 'scripts/topic/releases.py').read_text()  # it asks again when no release can take the Topic
sys.path.insert(1, str(pathlib.Path(__file__).resolve().parents[1] / 'core_journeys'))
import j_one_update as one  # noqa: E402
import j_stop_all as stop  # noqa: E402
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
        x.j.admit(f'And now [fixture:reply={word} {t}]', topic=t, message_fields={'date': int(time.time())})  # without it, one of the second of the pause counts as from before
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


def v3():
    with host() as (x, h):
        earlier(h)
        one.topics(x, h, 60)
        h.used('core-one', 'use', 'core-two')
        wait('it crossed to the earlier one', lambda: crossed(h, 't60', 'core-two'), 60)
        time.sleep(1.1)
        h.used('core-one')

        def tried():
            with contextlib.suppress(OSError, TypeError, ValueError):  # between two of its processes
                return h.release_of('t60') == ['core-one'] * 3 and h.health('t60').get('release')
        wait('the new one is tried', tried, 60)
        until = paused(x, 120)
        time.sleep(1.1)
        h.used('core-one', 'use', 'core-two')
        kept = one.record(h, 't60')
        assert (kept['opened'], kept['ran']) == ('core-two', 'core-one'), f'too late, it had opened: {kept}'
        os.killpg(one.pid(h, 't60'), signal.SIGKILL)
        wait('nobody can take it', lambda: (one.record(h, 't60').get('silent' if ASKS else 'refused') or {}).get('no' if ASKS else 'stopped'), 40)
        assert time.time() < until - 3, 'the pause ended before the test looked'
        x.j.admit('Meanwhile [fixture:reply=it was kept]', topic=60)
        said = one.status(h)[0]['t60']
        if ASKS:
            asked = one.record(h, 't60')['silent']['at']
            time.sleep(1.1)
            h.used('core-one', 'use', 'core-two')
            wait('it is asked again', lambda: one.record(h, 't60')['silent']['at'] > asked, 50)
            assert time.time() < until and one.record(h, 't60')['opened'] == 'core-two' and not posts(x, 60, 'it was kept'), one.record(h, 't60')
        time.sleep(max(0, until - time.time()) + 5)
        if not ASKS:
            assert not h.running('t60'), 'the end of the pause started it'
        h.used('core-one', 'use', 'core-two')
        if not ASKS:
            started = h.systemctl('start', 'daimon-t60')
            assert started.returncode == 0, started.stderr
        wait('it is back', lambda: crossed(h, 't60', 'core-two'), 60)
        wait('what came is answered', lambda: posts(x, 60, 'it was kept'), 40)
        time.sleep(5)
        assert len(posts(x, 60, 'it was kept')) == 1, posts(x, 60)
        told = one.alerts(h, 'did not open')
        assert told and told[0] == (1, 'open'), told
        report('V3 the entry of a release that is still tried ends in the pause: nobody takes the Topic until its end, and then `use` brings it back' + ('' if ASKS else ', with a start of its unit'), {'status': said['state'], 'why': said['why']})


def v4():
    with host() as (x, h):
        config = pathlib.Path(x.j.config)
        config.write_text(config.read_text().replace('[engine_flag]\n', f'[engine_flag]\nglobal_stop = "{h.releases}"\n'))

        def again():
            x.j.stop()
            x.j.start()

        def told(words):
            return wait(f'the person reads: {words}', lambda: stop.said(x, words), 90)
        stop.LEFT[0] = 900  # each order as it is sent, whole
        again()
        one.topics(x, h, 60)
        earlier(h)
        h.used('core-one', 'use', 'core-two')
        wait('it crossed to the earlier one', lambda: crossed(h, 't60', 'core-two'), 60)
        stop.order(x)
        [at_once] = told('I am stopping')
        apart = 'The order did not reach these and they go on working, because their release does not understand it: #Topic 60 (core-two).'
        assert 'the 1 Topics' in at_once and apart in at_once, at_once  # the one is #Rewrite, of this release
        assert len(stop.pauses(x)) == 1
        [late] = told('1 stopped on')
        assert apart in late and 'They do not answer' not in late, late
        x.j.admit('/resume all', topic=7, message_fields=stop.sent())
        wait('the person ends it', lambda: stop.pauses(x)[-1][4])
        # The earlier one serves, and does not know the question; then this one, which names it.
        again()
        stop.order(x)
        told('because I could not find out whether every release')
        h.used('core-one', 'use', 'core-one')
        wait('it crossed back', lambda: crossed(h, 't60', 'core-one'), 60)
        again()
        stop.order(x)
        [off] = told('do not understand this order: core-two.')
        assert 'switched off' in off and len(stop.pauses(x)) == 1, off
        x.j.admit('And now [fixture:reply=it serves]', topic=60)
        wait('it answers', lambda: posts(x, 60, 'it serves'), 40)
        report('V4 a Topic of an earlier release is told as not reached, and with that release installed the order is off', {'at_once': at_once.splitlines()[-1], 'off': off.splitlines()[-1]})


def v5():
    with host() as (x, h):
        earlier(h)
        one.topics(x, h, 60)
        x.j.admit('Build [fixture:slow=9000,reply=BUILT]', topic=60)

        def runs():
            return any(t['state'] == 'running' for t in one.seen(h, 't60')['turns'])
        wait('the turn at work', runs, 40)
        time.sleep(1)
        until = paused(x, 90)
        wait('it is cut', lambda: not runs(), 40)
        h.used('core-one', 'use', 'core-two')
        wait('it crossed in the pause', lambda: crossed(h, 't60', 'core-two'), 60)
        x.j.admit('And now [fixture:reply=in the pause]', topic=60)
        wait('it answers there', lambda: posts(x, 60, 'in the pause'), 40)
        assert time.time() < until - 3, 'the pause ended before the test looked'
        time.sleep(max(0, until - time.time() - 1))
        assert not posts(x, 60, 'BUILT'), 'it went on in the pause'
        wait('what was cut is done there', lambda: posts(x, 60, 'BUILT'), 60)
        time.sleep(1.1)
        h.used('core-one')
        wait('it is back', lambda: crossed(h, 't60', 'core-one'), 60)
        x.j.admit('And here [fixture:reply=back again]', topic=60)
        wait('it answers', lambda: posts(x, 60, 'back again'), 40)
        time.sleep(3)
        counts = [len(posts(x, 60, w)) for w in ('in the pause', 'BUILT', 'back again')]
        assert counts == [1] * 3 and not one.alerts(h, 'did not open'), (counts, one.alerts(h, 'did not open'))
        report('V5 set to an earlier release that reads the pause: it crosses in it, stays paused there, and what was cut is done once after the end', {})


CASES = {'V1': v1, 'V2': v2, 'V3': v3, 'V4': v4}

if __name__ == '__main__':
    if "'until'" in (EARLIER / 'scripts/topic/releases.py').read_text():
        CASES = {'V5': v5}
    for name in sys.argv[5:] or CASES:
        CASES[name]()
