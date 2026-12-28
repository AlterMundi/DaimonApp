#!/usr/bin/env python3
"""Every Topic follows one pointer for its release, `current`, and crosses to it
by itself between two turns (docs/core-rewrite-entry.md, *One pointer*). The
production daimon-entry, relay, scripts/topic/start-topic and daimon-release,
over the host of j_topic_open.py, which says what of it is not real. Two
releases of the same commit, each with its own programs: what is shown is which
one runs. The only act of an update is `daimon-release use`.

U1. (a, g, h) three Topics cross with one act and come back with another, each
    with the native session it had, and no file of theirs changes; a fourth,
    asleep, opens on the new release while one of the three has not crossed.
U2. (b, d) one with a goal whose turns follow each other without a pause
    crosses between two of them. A message that comes at that moment is
    answered once, before the goal goes on, which it does once.
U3. (c) one with a background task does not cross, takes turns meanwhile, and
    crosses when it ends; `status` and /v1/health name what it waits for.
U4. (e) one with an uncertain delivery crosses: nothing is sent again.
U5. (f) a release that does not open for one Topic: that one goes on in the one
    before, with one alert, and the others cross. It is not tried again until
    `current` is set again.
U6. (i) with one configuration that cannot be read, or a package that is not
    whole, `use` changes nothing. What nobody resolves stops the start.
U7. (k) whatever runs is killed at any moment of a crossing: it is whole again,
    in one release, and what came is answered once.
U8. (l) a subagent of the harness that never ends: named, alerted after a day,
    and the Topic goes on.
U9. what the new release wrote cannot be read by the one before, and the new
    one does not open: the Topic does not attend, which is alerted and asked
    again, never back in silence. After the pause the new one has its tries
    again, with no second message nor alert, and once repaired it opens.
U12. a release whose entry gets ready and ends some seconds later, each time,
    did not open: the one before goes on, with one alert.
U13. `use` of the one before while a new one is still being tried: the new one,
    which wrote the store last, is asked; where it left what the other cannot
    take, the Topic does not attend, and is alerted.
U14. a relay that does not come up: while a release is tried, it did not open;
    after, the entry serves without it, with one alert, until it is back.
U15. a release whose adapter ends did not open: the one before goes on.
U16. a Topic that is down is counted, also one with no units.
U17. a login that expired is not of the release: the Topic stays in the new
    one, with no try spent, and it has opened once the login is back.
U18. a release that had opened and then keeps ending: one alert, until it has
    not for an hour.
U20. it crosses while the opener looks whether it stays open: it is open, and
    keeps its units.
U22. as U20, with a release that takes long to be prepared: it is open once
    its own entry has its adapter, not while a copy names one. One whose
    start never becomes an entry is noticed.
U23. the count of the starts cannot be written, or its alert does not end: the
    Topic starts.
U24. `use` of a release from before DMK v4, with a memory binding that v4
    converted: the Topic goes on in the one that reads it, with one alert, and
    crosses once DMK is back in v3.
U27. a Topic whose units name `current` and whose files name a release, started
    again between `use` and its crossing, runs the release of its files. A `use`
    that is refused, or that cannot tell systemd, leaves those units as they were.
U28. a release that does not open, and the store is busy when the one before is
    asked: it is not known, nothing stops it for good, there is one alert and
    one message, and it opens in the one before once the store is free.
U29. as U28, and the one before proves that it cannot take the Topic: one alert
    says why, and one message that it does not attend; it is asked again, and with the file that it lacks
    there again it opens by itself, in the same incident. A list of servers that is cut is not known,
    and opens too once it is whole.
U30. with the same old work, one whose unit was stopped by hand and one that
    fell are opened again, and do it. One with a `/stop` starts, and runs no
    turn until `/resume`; it cannot be closed. One that is closed stays down.
U11, the same with the production adapters, is tests/core_routes/one_update.py.

usage: j_one_update.py <daimon-entry> <daimon-reference-adapter> <telecodex> <daimon-engine-flag> [U1 ...]
"""
import contextlib
import json
import os
import pathlib
import signal
import subprocess
import sys
import time
import urllib.request

import j_rewrite_entry as rw
from j_rewrite_entry import report, wait
from j_topic_open import ask, crossed, host, owed, person_opens, posts, run_cases

FILES = ('entry.json', 'mcp-servers.json')
OPENED_NOT = '[[ $# = 1 && $1 = *daimon-t61/entry.json ]] && exit 1'


def files(h, name):
    return [(h.state / f'daimon-{name}' / f).read_text() for f in FILES] + [(h.units / f'daimon-{name}{u}.service').read_text() for u in ('', '-relay')]


def seen(h, name):
    status = json.loads((h.state / f'daimon-{name}/entry.json').read_text())['status']
    with urllib.request.urlopen(f'http://{status}/v1/observe', timeout=10) as answer:
        return json.load(answer)


def status(h):
    done = h.use('core-one', 'status', '--json')
    assert done.returncode == 0, done.stderr
    said = json.loads(done.stdout)
    return {t['topic']: t for t in said['topics']}, said['counts']


def alerts(h, what):
    """The alerts of the entries of one kind, by their revision."""
    h.told()
    out = [json.loads(line) for line in h.alerts.read_text().splitlines()] if h.alerts.exists() else []
    mine = {v['incident_id'] for v in out if what in v['summary'] and not v['incident_id'].startswith('topic-')}  # those are the opener's
    return [(v['revision'], v['processing_state']) for v in out if v['incident_id'] in mine]


def record(h, name):
    return json.loads((h.state / f'daimon-{name}/release.json').read_text())


def topics(x, h, *threads):
    for thread in threads:
        person_opens(x, thread, f'Topic {thread}')
        x.j.admit(f'A question [fixture:reply=open {thread}]', topic=thread)
    for thread in threads:
        wait('it is served', lambda: posts(x, thread, f'open {thread}') and (h.record(f't{thread}') or {}).get('state') == 'served' and record(h, f't{thread}').get('opened'), 60 + 60 * len(threads))  # one after another


def set_at(h):
    return int((h.releases / 'current').lstat().st_mtime)


def quick(h):
    """The pauses of start-topic in seconds, not in minutes."""
    for release in ('core-one', 'core-two'):
        path = h.releases / release / 'scripts/topic/start-topic'
        text = path.read_text()
        assert text.count('SILENT, PAUSE, LONGEST = 5, 30, 600') == 1
        path.write_text(text.replace('SILENT, PAUSE, LONGEST = 5, 30, 600', 'SILENT, PAUSE, LONGEST = 5, 2, 4'))
        h.sums(release)


def nobody(h, name, seconds=90):
    """No release can take it, and that was said."""
    return wait('no release can take it', lambda: (last := record(h, name).get('silent') or {}).get('no') and last['told'] and last, seconds)


def pid(h, name):
    return int((h.home / f'units/daimon-{name}').read_text())


def u1():
    with host() as (x, h):
        topics(x, h, 60, 61, 62, 63)
        assert h.do('close', 't63').returncode == 0, h.said[-1]
        before = {n: files(h, n) for n in ('t60', 't61', 't62', 't63')}
        native = {n: seen(h, n)['conversations'][0]['native_session'] for n in ('t60', 't61', 't62')}
        behind = time.time()
        x.j.admit('Work behind [fixture:background=80000,reply=it goes on behind]', topic=62)
        wait('it is behind', lambda: posts(x, 62, 'it goes on behind'), 30)
        h.used('core-two')
        for n in ('t60', 't61'):
            wait(f'{n} crossed', lambda: crossed(h, n, 'core-two'), 60)
        late = pathlib.Path(f'/proc/{pid(h, "t62")}/exe').readlink().parts[-3]
        took = time.time() - behind  # on a host with much to do that work may be over by now, and then it may have crossed
        assert late == 'core-one' or took > 80, (late, took)
        ask(x, h, 63, 'the one asleep', times=2)
        assert crossed(h, 't63', 'core-two'), h.release_of('t63')
        wait('t62 crossed', lambda: crossed(h, 't62', 'core-two'), 120)
        _, counts = status(h)
        assert counts == {'topics': 4, 'on_another_release': 0, 'did_not_open': 0, 'down': 0, 'files_that_name_a_release': 0}, counts
        h.used('core-one')
        for n in before:
            wait(f'{n} is back', lambda: crossed(h, n, 'core-one'), 60)
        same = {n: seen(h, n)['conversations'][0]['native_session'] == native[n] for n in native}
        for thread in (60, 61, 62):
            x.j.admit(f'And now [fixture:reply=back {thread}]', topic=thread)
            wait('it answers', lambda: posts(x, thread, f'back {thread}'), 40)
        assert all(same.values()) and before == {n: files(h, n) for n in before} and not h.told(), (same, h.told())
        report('U1 one act and all cross, one act and all are back; no file of theirs changes', {'topics': 4, 'counts': counts})


def u2():
    with host() as (x, h):
        # A continuation at once after each turn: there is never a pause.
        h.entry['core']['wait_backoff_ms'] = 0
        h.entry['core']['automatic_limit'] = 999
        h.model()
        topics(x, h, 60)
        x.j.admit('Go [fixture:goal=Keep going,finish_after=17,tool_steps,hook_delay=600]', topic=60)
        turns = lambda: [t for t in seen(h, 't60')['turns'] if t['continuation']]  # noqa: E731
        wait('the goal at work', lambda: len(turns()) >= 3, 60)
        h.slow('cp', '4')
        first = pid(h, 't60')
        h.used('core-two')
        wait('it is between two', lambda: list((h.state / 'daimon-t60').glob('copying-*')), 30)
        done = {ident for ident, ended in turns_of(h, 't60') if ended}
        x.j.admit('A person [fixture:reply=the person first]', topic=60)
        h.slow('cp', None)
        wait('it crossed', lambda: crossed(h, 't60', 'core-two'), 60)
        wait('the person is answered', lambda: posts(x, 60, 'the person first'), 30)
        try:
            wait('the goal ends', lambda: seen(h, 't60')['goals'][0]['status'] == 'complete', 120)
        except AssertionError:
            print(len(turns()), json.dumps({k: seen(h, 't60')[k] for k in ('goals', 'conversations')}), json.dumps(seen(h, 't60')['turns'][-2:]), file=sys.stderr)
            raise
        time.sleep(2)
        now = seen(h, 't60')
        after = [t for t in now['turns'] if t['id'] not in done]
        after.sort(key=lambda t: t['started_at'])
        overlaps = sum(a['result']['at'] > b['started_at'] for a, b in zip(after, after[1:])) if all('at' in (t['result'] or {}) for t in after) else 0
        counts = {'answers': len(posts(x, 60, 'the person first')), 'first_after': not after[0]['continuation'], 'unfinished': sum(not t['result'] for t in now['turns']),
                  'overlaps': overlaps, 'failed': sum('completed' not in json.dumps(t['result']) for t in now['turns']), 'another': pid(h, 't60') != first}
        assert counts == {'answers': 1, 'first_after': True, 'unfinished': 0, 'overlaps': 0, 'failed': 0, 'another': True}, (counts, after[:2])
        report('U2 a goal with no pause crosses between two turns, a person first, and goes on once', {**counts, 'continuations': len(turns())})


def turns_of(h, name):
    """The turns of its store, with its entry down: (id, whether it ended)."""
    with contextlib.closing(rw.sqlite3.connect(f'file:{h.state}/daimon-{name}/core/core.sqlite?mode=ro', uri=True)) as db:
        return [(i, json.loads(b)['state'].get('state') == 'finished') for i, b in db.execute("SELECT id, body FROM docs WHERE kind = 'turn'")]


def u3():
    with host() as (x, h):
        topics(x, h, 60)
        x.j.admit('Work behind [fixture:background=25000,reply=it goes on behind]', topic=60)
        wait('it is behind', lambda: posts(x, 60, 'it goes on behind'), 30)
        ran = pid(h, 't60')
        h.used('core-two')
        time.sleep(8)
        x.j.admit('Meanwhile [fixture:reply=I am here]', topic=60)
        wait('it takes turns', lambda: posts(x, 60, 'I am here'), 10)
        told, counts = status(h)
        told = told['t60']
        assert pid(h, 't60') == ran and (told['state'], told['running'], counts['on_another_release']) == ('has not crossed', 'core-one', 1) and told['why'] and told['since'], told
        health = h.health('t60')['release']
        assert health['waits'] and health['current'] == 'core-two', health
        wait('it crosses when it ends', lambda: crossed(h, 't60', 'core-two'), 60)
        assert len(posts(x, 60, 'I am here')) == 1 and not h.told()
        report('U3 with work in the background it does not cross, says so, and does when it ends', {'waits': told['why']})


def u4():
    with host() as (x, h):
        topics(x, h, 60)
        x.bot.drop_when = lambda body: 'lost on the way' in str(body.get('text'))
        x.j.admit('A question [fixture:reply=lost on the way]', topic=60)
        wait('its answer is uncertain', lambda: any(d['state'].get('state') == 'uncertain' for d in seen(h, 't60')['deliveries']), 60)
        x.bot.drop_when = None
        h.used('core-two')
        wait('it crossed', lambda: crossed(h, 't60', 'core-two'), 60)
        x.j.admit('And now [fixture:reply=on the other side]', topic=60)
        wait('it answers', lambda: posts(x, 60, 'on the other side'), 30)
        time.sleep(3)
        counts = {'published': len(posts(x, 60, 'lost on the way')), 'after': len(posts(x, 60, 'on the other side'))}
        assert counts == {'published': 1, 'after': 1}, counts
        report('U4 an uncertain delivery holds nothing and is not sent again', counts)


def u5():
    with host() as (x, h):
        topics(x, h, 60, 61)
        h.instead('core-two', OPENED_NOT)
        h.used('core-two')
        wait('the other crossed', lambda: crossed(h, 't60', 'core-two'), 60)
        wait('it goes on in the one before', lambda: (h.health('t61') or {}).get('release', {}).get('did_not_open'), 60)
        ran = pid(h, 't61')
        x.j.admit('And now [fixture:reply=still here]', topic=61)
        wait('it answers', lambda: posts(x, 61, 'still here'), 30)
        wait('one alert', lambda: alerts(h, 'did not open'), 30)
        time.sleep(12)
        told, counts = status(h)
        assert h.release_of('t61') == ['core-one'] * 3 and pid(h, 't61') == ran and alerts(h, 'did not open') == [(1, 'open')], (h.release_of('t61'), alerts(h, 'did not open'))
        assert 'did not open' in told['t61']['state'] and (counts['did_not_open'], counts['down'], counts['on_another_release']) == (1, 0, 1), (told, counts)
        # The same one, right this time: only then it is tried again.
        (h.releases / 'core-two/bin/the-daimon-entry').replace(h.releases / 'core-two/bin/daimon-entry')
        h.sums('core-two')
        time.sleep(1.1)  # `current` is set at another moment, in seconds
        h.used('core-two')
        wait('it crossed', lambda: crossed(h, 't61', 'core-two'), 60)
        wait('its alert ends', lambda: alerts(h, 'did not open')[-1][1] == 'resolved', 40)
        report('U5 one that does not open goes on in the one before, with one alert, and the others cross', {'why': told['t61']['why']})


def u6():
    with host() as (x, h):
        topics(x, h, 60, 61)
        at = h.state / 'daimon-t61/entry.json'
        whole, ran, out = at.read_text(), {n: pid(h, n) for n in ('t60', 't61')}, {}

        def refused(what, word):
            done = h.use('core-two')
            assert done.returncode and 'Nothing changed' in done.stderr and word in done.stderr, (what, done.stdout + done.stderr)
            assert (h.releases / 'current').readlink().name == 'core-one', what
            out[what] = done.stderr.strip()[:160]
        at.write_text(whole.replace('"dir"', '"dri"'))
        refused('a configuration', 't61')
        at.write_text(whole.replace('{release}/bin/daimon-reference-adapter', '{release}/bin/of-another-time'))
        refused('a program that it does not have', 't61')
        at.write_text(whole.replace('{release}/bin/', '{relaese}/bin/'))
        refused('what nobody resolves', 't61')
        at.write_text(whole)
        damaged = h.releases / 'core-two/scripts/topic/owed.py'
        kept = damaged.read_bytes()
        damaged.write_bytes(kept + b'\n')
        refused('a package that is not whole', 'not whole')
        damaged.write_bytes(kept)
        listed = h.releases / 'core-two/v1-acceptance-record.json'
        listed.write_text(json.dumps({**json.loads(listed.read_text()), 'complete': False}))
        h.sums('core-two')
        refused('one that is not accepted', 'not accepted')
        time.sleep(7)
        assert ran == {n: pid(h, n) for n in ran}, 'one of them was started again'
        report('U6 with one thing that is not right `use` changes nothing', out)


def u7():
    with host() as (x, h):
        topics(x, h, 60)
        out, to = [], 'core-one'
        h.slow('cp', '1')
        for n, delay in enumerate((0, 0.3, 0.7, 1.2, 1.8, 2.5, 3.2, 4)):
            to = 'core-two' if to == 'core-one' else 'core-one'
            time.sleep(1.1)
            h.used(to)
            x.j.admit(f'Question {n} [fixture:slow=400,reply=answer {n}]', topic=60)
            time.sleep(delay)
            with contextlib.suppress(OSError, ValueError):
                victim = pid(h, 't60')
                what = pathlib.Path(f'/proc/{victim}/cmdline').read_text().split('\0')
                os.killpg(victim, signal.SIGKILL)
                out.append('start-topic' if any('start-topic' in w for w in what) else 'the entry')
            wait(f'it crossed ({n})', lambda: crossed(h, 't60', to), 60)
            wait(f'it is answered ({n})', lambda: posts(x, 60, f'answer {n}') or posts(x, 60, 'cannot confirm'), 40)
        time.sleep(2)
        times = [len(posts(x, 60, f'answer {n}')) for n in range(len(out))]
        assert max(times) == 1 and set(out) == {'start-topic', 'the entry'}, (times, out)
        # A turn cut by the kill is told as cut, never given again.
        assert times.count(0) <= len(posts(x, 60, 'cannot confirm')), (times, posts(x, 60))
        assert not alerts(h, 'did not open'), alerts(h, 'did not open')
        report('U7 killed at any moment of a crossing it is whole again, in one release', {'killed': out, 'answered': times})


def u8():
    with host() as (x, h):
        topics(x, h, 60)
        x.j.admit('Send one [fixture:subagent,reply=it is sent]', topic=60)
        wait('it is sent', lambda: posts(x, 60, 'it is sent'), 30)
        h.used('core-two')
        time.sleep(8)
        told = status(h)[0]['t60']
        assert told['state'] == 'has not crossed' and 'subagent' in told['why'], told
        assert not alerts(h, 'current is core-two'), 'it is alerted before its time'
        day = time.time() - 25 * 3600
        os.utime(h.releases / 'current', (day, day), follow_symlinks=False)
        wait('it is alerted', lambda: alerts(h, 'current is core-two'), 40)
        for n in range(3):
            x.j.admit(f'Go on [fixture:reply=turn {n}]', topic=60)
            wait('it goes on', lambda: posts(x, 60, f'turn {n}'), 30)
        assert h.release_of('t60') == ['core-one'] * 3 and alerts(h, 'current is core-two') == [(1, 'open')], alerts(h, 'current is core-two')
        report('U8 a subagent that never ends is named and alerted after a day, and the Topic goes on', {'waits': told['why']})


def u9():
    with host() as (x, h):
        quick(h)
        topics(x, h, 61)
        # It gets ready, and lives long enough for a look of its alerts.
        h.instead('core-two', '[[ $# = 1 && $1 = *daimon-t61/entry.json ]] && { "$(dirname "$0")/the-daimon-entry" "$@" & p=$!; sleep 8; kill -9 $p; exit 1; }\n'
                              '[ "$1" = rollback-check ] && { echo \'{"ok": false, "blockers": ["a store of later"], "notes": []}\'; exit 1; }')
        h.used('core-two')
        nobody(h, 't61')
        wait('one alert', lambda: alerts(h, 'did not open'), 30)
        told, counts = status(h)
        assert 'refused' not in record(h, 't61') and 'a store of later' in told['t61']['why'] and counts['down'] == 1, (told, counts)
        wait('it is tried again', lambda: record(h, 't61').get('trying'), 30)
        wait('and does not open again', lambda: record(h, 't61')['silent']['times'] >= 2, 120)
        assert alerts(h, 'did not open') == [(1, 'open')], alerts(h, 'did not open')
        # What is repaired is the release that did not open, and nobody sets `current` again.
        (h.releases / 'core-two/bin/the-daimon-entry').replace(h.releases / 'core-two/bin/daimon-entry')
        h.sums('core-two')
        wait('it opens there', lambda: record(h, 't61').get('opened') == 'core-two', 120)
        x.j.admit('And now [fixture:reply=here again]', topic=61)
        wait('it answers', lambda: posts(x, 61, 'here again'), 30)
        wait('its alert ends', lambda: alerts(h, 'did not open')[-1] == (2, 'resolved'), 30)
        after = {'told': len(posts(x, 61, 'I cannot attend')), 'alerts': len(alerts(h, 'did not open')), 'silent': bool({'silent', 'said'} & {*record(h, 't61')})}
        assert after == {'told': 1, 'alerts': 2, 'silent': False}, after
        report('U9 with nobody who can take it, it is alerted and asked again, and the release that is repaired opens', {'why': told['t61']['why'], **after})


def named(h, name):
    """The files of a Topic, or of a model, as they were before all this: they name the release."""
    at, one = h.state / f'daimon-{name}', h.releases / 'core-one'
    for p in (at / f for f in FILES):
        p.write_text(p.read_text().replace('{release}', str(one)))
    unit, relay = h.units / f'daimon-{name}.service', h.units / f'daimon-{name}-relay.service'
    lines = [f'ExecStart={one}/bin/daimon-entry {at}/entry.json' if line.startswith('ExecStart') else line for line in unit.read_text().splitlines()]
    unit.write_text('\n'.join(line for line in lines if not line.endswith('ExitStatus=75')) + '\n')
    relay.write_text(relay.read_text().replace(f'{h.releases}/current/scripts/topic/start-topic {name} relay', f'{one}/scripts/telegram_relay.py'))


def pins(h, name, units=True):
    """`units` false: as #Rewrite, whose units name `current` already."""
    h.systemctl('stop', f'daimon-{name}', f'daimon-{name}-relay')
    named(h, name)
    for unit in () if units else (h.units / f'daimon-{name}{u}.service' for u in ('', '-relay')):
        unit.write_text(unit.read_text().replace(f'{h.releases}/core-one/', f'{h.releases}/current/'))
    (h.state / f'daimon-{name}/release.json').unlink()
    h.systemctl('start', f'daimon-{name}-relay', f'daimon-{name}')
    wait('it runs as before', lambda: h.health(name), 30)
    return files(h, name)


def runs_in(h, name):
    """The release of the program of its entry that runs, and the one its relay's command names."""
    relay = pathlib.Path(f'/proc/{pid(h, name + "-relay")}/cmdline').read_text().split('\0')
    return (pathlib.Path(f'/proc/{pid(h, name)}/exe').readlink().parts[-3],
            next(pathlib.Path(a).parts[-3] for a in relay if a.endswith('telegram_relay.py')))


def goes_on_in_the_one_before(x, h, seconds):
    """t61 did not open in core-two: it serves in core-one, and there is one alert."""
    wait('it goes on in the one before', lambda: (h.health('t61') or {}).get('release', {}).get('did_not_open'), seconds)
    x.j.admit('And now [fixture:reply=still here]', topic=61)
    wait('it answers', lambda: posts(x, 61, 'still here'), 40)
    wait('one alert', lambda: alerts(h, 'the release that serves the others'), 30)
    ran = pid(h, 't61')
    time.sleep(8)
    told, counts = status(h)
    assert crossed(h, 't61', 'core-one') and pid(h, 't61') == ran and counts['did_not_open'] == 1 and record(h, 't61')['ran'] == 'core-one', (told, counts)
    assert alerts(h, 'the release that serves the others') == [(1, 'open')], alerts(h, 'the release that serves the others')
    return told['t61']['why']


def u12():
    with host() as (x, h):
        topics(x, h, 61)
        h.instead('core-two', '[[ $# = 1 && $1 = *daimon-t61/entry.json ]] && { "$(dirname "$0")/the-daimon-entry" "$@" & p=$!; sleep 6; kill -9 $p; echo died >>"$HOME/died"; exit 1; }')
        h.used('core-two')
        wait('it is ready', lambda: (h.health('t61') or {}).get('release', {}).get('running') == 'core-two', 40)
        assert 'being tried' in status(h)[0]['t61']['state']
        why = goes_on_in_the_one_before(x, h, 90)
        died = len((h.home / 'died').read_text().split())
        assert died == 3, died
        report('U12 a release that gets ready and then ends did not open: the one before goes on, with one alert', {'died': died, 'why': why})


def u13():
    with host() as (x, h):
        topics(x, h, 60, 61)
        h.instead('core-two', '[[ $# = 1 && $1 = *daimon-t6*/entry.json ]] && { sleep 6; exit 1; }\n'
                              '[[ "$1" = rollback-check && $2 = *daimon-t61/* ]] && { echo \'{"ok": false, "blockers": ["a store of later"], "notes": []}\'; exit 1; }')
        h.used('core-two')
        for name in ('t60', 't61'):
            wait(f'{name} is being tried', lambda: record(h, name).get('trying'), 60)
        h.used('core-one')
        wait('one is back', lambda: h.health('t60') and (record(h, 't60').get('ran'), record(h, 't60').get('opened')) == ('core-one', 'core-one') and 'trying' not in record(h, 't60'), 60)
        nobody(h, 't61')
        wait('one alert', lambda: alerts(h, 'did not open'), 30)
        told, counts = status(h)
        assert 'a store of later' in told['t61']['why'] and (counts['down'], counts['on_another_release']) == (1, 0), (told, counts)
        assert alerts(h, 'did not open') == [(1, 'open')], alerts(h, 'did not open')
        x.j.admit('And now [fixture:reply=here]', topic=60)
        wait('it answers', lambda: posts(x, 60, 'here'), 30)
        report('U13 the way back in the middle of a try asks who wrote last', {'why': told['t61']['why']})


def u14():
    with host() as (x, h):
        topics(x, h, 61)
        relay, token = h.releases / 'core-two/scripts/telegram_relay.py', h.home / 'bot.token'
        whole = relay.read_text()
        relay.write_text('import sys\nsys.exit(1)\n')
        h.sums('core-two')
        h.used('core-two')
        # start-topic looks 80 times for a relay in each try, and the `systemctl` of this test is slow on a host with much to do.
        why = goes_on_in_the_one_before(x, h, 600)
        relay.write_text(whole)
        h.sums('core-two')
        h.used('core-two')
        wait('it crossed', lambda: crossed(h, 't61', 'core-two') and record(h, 't61').get('opened') == 'core-two', 90)
        # In the release of all, and its relay does not come back.
        token.rename(token.with_name('away'))
        h.systemctl('stop', 'daimon-t61', 'daimon-t61-relay')
        h.systemctl('start', 'daimon-t61-relay', 'daimon-t61')
        wait('it serves without it', lambda: h.health('t61'), 240)
        ran = pid(h, 't61')
        wait('one alert', lambda: alerts(h, 'does not listen'), 100)
        assert pid(h, 't61') == ran and alerts(h, 'does not listen') == [(1, 'open')], alerts(h, 'does not listen')
        token.with_name('away').rename(token)
        wait('its alert ends', lambda: alerts(h, 'does not listen')[-1][1] == 'resolved', 60)
        x.j.admit('And now [fixture:reply=with its relay]', topic=61)
        wait('it answers', lambda: posts(x, 61, 'with its relay'), 40)
        report('U14 a relay that does not come up: not opened while tried, served and told after', {'why': why})


def u15():
    with host() as (x, h):
        topics(x, h, 61)
        a = h.releases / 'core-two/bin/daimon-reference-adapter'
        a.rename(a.with_name('the-adapter'))
        a.write_text('#!/bin/bash\ncase "$*" in *--check-config*) exec "$(dirname "$0")/the-adapter" "$@";; esac\nexit 1\n')
        a.chmod(0o755)
        h.sums('core-two')
        h.used('core-two')
        report('U15 a release whose adapter ends did not open: the one before goes on, with one alert', {'why': goes_on_in_the_one_before(x, h, 120)})


def u16():
    with host() as (x, h):
        topics(x, h, 60, 61, 62)
        h.over.set()  # nobody opens what is down here
        h.timer.join()
        h.systemctl('stop', 'daimon-t60', 'daimon-t61', 'daimon-t61-relay', 'daimon-t62')
        h.systemctl('disable', 'daimon-t62')
        for u in ('', '-relay'):
            (h.units / f'daimon-t61{u}.service').unlink()
        told, counts = status(h)
        assert [told[t]['state'].split(':')[0] for t in ('t60', 't61', 't62')] == ['down', 'down', 'closed'] and (counts['topics'], counts['down']) == (3, 2), (told, counts)
        # It is no Topic less for `use` either.
        entry = h.state / 'daimon-t61/entry.json'
        entry.write_text(entry.read_text().replace('"dir"', '"dri"'))
        done = h.use('core-two')
        assert done.returncode and 't61' in done.stderr, done.stderr
        report('U16 a Topic that is down is counted, also with no units', {'counts': counts})


def u20():
    with host() as (x, h):
        topics(x, h, 60)
        look = subprocess.Popen(['/bin/bash', str(h.releases / 'current/scripts/topic/deploy-topic.sh'), '--open', 't60'], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, env=h.env)
        time.sleep(5)  # three until its first look, and then it watches the adapter
        h.used('core-two')
        said = look.communicate(timeout=200)[0]
        assert look.returncode == 0 and h.running('t60') and (h.units / 'daimon-t60.service').exists(), said
        wait('it crossed', lambda: crossed(h, 't60', 'core-two'), 60)
        x.j.admit('And now [fixture:reply=still here]', topic=60)
        wait('it answers', lambda: posts(x, 60, 'still here'), 40)
        report('U20 a crossing while the opener looks is no failure of it', {'code': look.returncode})


def u22():
    def opens():
        return subprocess.Popen(['/bin/bash', str(h.releases / 'current/scripts/topic/deploy-topic.sh'), '--open', 't60'], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, env=h.env)

    with host() as (x, h):
        topics(x, h, 60)
        h.instead('core-two', '[[ "$1" = takes-over && -e "$HOME/long" ]] && sleep 26\n[[ $# = 1 && -e "$HOME/never" ]] && sleep 600')
        look = opens()
        time.sleep(4)
        h.used('core-two')
        (h.home / 'long').touch()  # `use` asked already; the Topic, at its next look, asks again
        h.slow('cp', '8')
        said = look.communicate(timeout=300)[0]
        assert look.returncode == 0 and runs_in(h, 't60') == ('core-two', 'core-two'), said
        h.slow('cp', None)
        wait('it opened', lambda: record(h, 't60').get('opened') == 'core-two', 60)
        x.j.admit('And now [fixture:reply=still here]', topic=60)
        wait('it answers', lambda: posts(x, 60, 'still here'), 40)
        look = opens()
        time.sleep(6)  # it saw the session open, and looks whether its adapter stays
        (h.home / 'never').touch()
        os.kill(pid(h, 't60'), signal.SIGKILL)
        began = time.monotonic()
        said = look.communicate(timeout=300)[0]
        assert look.returncode == 1 and 'does not stay up' in said and time.monotonic() - began < 120, said
        report('U22 a long preparation is no failure of the opening, and one with no end is', {'seconds': round(time.monotonic() - began)})


def u23():
    with host() as (x, h):
        topics(x, h, 60)
        way = h.state / 'daimon-t60/release.json.new'
        way.mkdir()
        os.kill(pid(h, 't60'), signal.SIGKILL)
        wait('it starts with no count', lambda: h.health('t60'), 40)
        way.rmdir()
        h.instead('core-one', '[ "$1" = keeps-ending ] && { touch "$HOME/asked"; sleep 600; }')
        kept = record(h, 't60')
        kept['starts'] = {'of': 'core-one', 'at': [int(time.time())] * 4}
        (h.state / 'daimon-t60/release.json').write_text(json.dumps(kept))
        os.kill(pid(h, 't60'), signal.SIGKILL)
        wait('its alert is asked for', lambda: (h.home / 'asked').exists(), 40)
        wait('it starts without it', lambda: h.health('t60'), 70)
        x.j.admit('And now [fixture:reply=still here]', topic=60)
        wait('it answers', lambda: posts(x, 60, 'still here'), 40)
        report('U23 what counts the starts keeps no Topic down', {'starts': len(record(h, 't60')['starts']['at'])})


def u27():
    with host() as (x, h):
        topics(x, h, 62)
        old, fails = pins(h, 't62', units=False), h.home / 'units/fails'
        damaged = h.releases / 'core-two/scripts/topic/owed.py'
        kept = damaged.read_bytes()
        damaged.write_bytes(kept + b'\n')
        not_whole = h.use('core-two')
        damaged.write_bytes(kept)
        fails.write_text('daemon-reload')
        not_told = h.use('core-two')
        fails.unlink()
        assert not_whole.returncode and not_told.returncode and files(h, 't62') == old and (h.releases / 'current').readlink().name == 'core-one', (not_whole, not_told)
        ran = pid(h, 't62')
        h.used('core-two')
        assert pid(h, 't62') == ran, 'it was started again'
        for unit in ('t62-relay', 't62'):
            os.kill(pid(h, unit), signal.SIGKILL)
        wait('it is started again', lambda: pid(h, 't62') != ran and h.health('t62'), 30)
        assert runs_in(h, 't62') == ('core-one', 'core-one') and status(h)[1]['files_that_name_a_release'] == 3, (runs_in(h, 't62'), status(h))
        x.j.admit('And now [fixture:reply=still here]', topic=62)
        wait('it answers', lambda: posts(x, 62, 'still here'), 40)
        report('U27 started again before its crossing, one whose units named `current` runs the release of its files', {'units': 2})


# In front of an adapter: with nobody signed in, its harness says that and does not open.
SIGNED_OUT = """#!/usr/bin/env python3
import json, os, pathlib, subprocess, sys  # the entry gives it no HOME
real = str(pathlib.Path(__file__).with_name('the-adapter'))
if '--check-config' in sys.argv:
    os.execv(real, [real, *sys.argv[1:]])
p = subprocess.Popen([real, *sys.argv[1:]], stdout=subprocess.PIPE)
for line in p.stdout:
    if b'"opened"' in line and pathlib.Path(__file__).with_name('signed-out').exists():
        said = json.loads(line)
        of = said if said.get('event') == 'opened' else next(v for v in said.values() if isinstance(v, dict) and v.get('event') == 'opened')
        of.clear()
        of.update(event='open_failed', reason='nobody is signed in', ended=True, account=True)
        line = json.dumps(said).encode() + b'\\n'
    sys.stdout.buffer.write(line)
    sys.stdout.buffer.flush()
sys.exit(p.wait())
"""


def u17():
    with host() as (x, h):
        topics(x, h, 61)
        a = h.releases / 'core-two/bin/daimon-reference-adapter'
        a.rename(a.with_name('the-adapter'))
        a.write_text(SIGNED_OUT)
        a.chmod(0o755)
        h.sums('core-two')
        out = a.with_name('signed-out')
        out.touch()
        h.used('core-two')
        wait('it is tried', lambda: (h.health('t61') or {}).get('release', {}).get('running') == 'core-two', 40)
        ran = pid(h, 't61')
        x.j.admit('And now [fixture:reply=signed in again]', topic=61)
        time.sleep(40)  # three tries, and more
        told, _ = status(h)
        assert pid(h, 't61') == ran and record(h, 't61')['trying']['tries'] == 1 and 'being tried' in told['t61']['state'], (record(h, 't61'), told)
        assert not alerts(h, 'the release that serves the others'), 'the release is blamed'
        out.unlink()
        wait('it answers', lambda: posts(x, 61, 'signed in again'), 60)
        wait('it opened', lambda: record(h, 't61').get('opened') == 'core-two', 60)
        assert pid(h, 't61') == ran and not record(h, 't61').get('refused')
        report('U17 a login that expired is not of the release: it stays, and opened when that is over', {'tries': 1})


def u18():
    with host() as (x, h):
        topics(x, h, 61)
        h.instead('core-two', '[[ $# = 1 && $1 = *daimon-t61/entry.json && -e "$HOME/ends" ]] && { sleep 1; exit 1; }')
        h.used('core-two')
        wait('it opened', lambda: crossed(h, 't61', 'core-two') and record(h, 't61').get('opened') == 'core-two', 90)
        (h.home / 'ends').touch()
        os.kill(pid(h, 't61'), signal.SIGKILL)
        wait('one alert', lambda: alerts(h, 'keeps ending'), 60)
        time.sleep(6)
        (h.home / 'ends').unlink()
        wait('it serves', lambda: h.health('t61'), 40)
        x.j.admit('And now [fixture:reply=still here]', topic=61)
        wait('it answers', lambda: posts(x, 61, 'still here'), 40)
        time.sleep(6)
        assert alerts(h, 'keeps ending') == [(1, 'open')] and not alerts(h, 'the release that serves the others'), alerts(h, 'keeps ending')
        # An hour later.
        kept = record(h, 't61')
        kept['starts']['at'] = [at - 3600 for at in kept['starts']['at']]
        (h.state / 'daimon-t61/release.json').write_text(json.dumps(kept))
        wait('its alert ends', lambda: alerts(h, 'keeps ending')[-1][1] == 'resolved', 40)
        report('U18 a release that had opened and keeps ending is alerted, once', {'starts': len(kept['starts']['at'])})


def u28():
    with host() as (x, h):
        topics(x, h, 61)
        h.instead('core-two', OPENED_NOT)
        h.used('core-two')
        wait('it is tried', lambda: (record(h, 't61').get('trying') or {}).get('tries'), 60)
        x.j.admit('And now [fixture:reply=once it is free]', topic=61)
        # No entry of it lives from here on: whoever asks finds its store held.
        with contextlib.closing(rw.sqlite3.connect(h.state / 'daimon-t61/core/core.sqlite', timeout=30, isolation_level=None)) as held:
            held.execute('PRAGMA locking_mode=EXCLUSIVE')
            held.execute('BEGIN EXCLUSIVE')
            wait('it is not known, five times in a row', lambda: (record(h, 't61').get('silent') or {}).get('times', 0) >= 5, 420)
            wait('one alert', lambda: alerts(h, 'times in a row'), 60)
            kept = record(h, 't61')
            told, counts = status(h)
            [post] = posts(x, 61, 'I cannot start')
            [alert] = {v['summary'] for v in map(json.loads, h.alerts.read_text().splitlines()) if 'times in a row' in v['summary']}
            assert 'The person was told' in alert and 'daimon-release use' in alert, alert
            seen_ = {'down': counts['down'], 'refused': 'refused' in kept, 'why': 'locked' in kept['silent']['why'], 'told': kept['silent']['told'],
                     'says': 'The person was told' in told['t61']['why'], 'alerts': alerts(h, 'times in a row'), 'answers': len(posts(x, 61, 'once it is free'))}
            assert seen_ == {'down': 1, 'refused': False, 'why': True, 'told': True, 'says': True, 'alerts': [(1, 'open')], 'answers': 0}, (seen_, told, post)
            held.execute('ROLLBACK')
        wait('it goes on in the one before', lambda: (h.health('t61') or {}).get('release', {}).get('did_not_open'), 120)
        wait('it answers', lambda: posts(x, 61, 'once it is free'), 40)
        wait('what was said is over once it is seen open', lambda: 'said' not in record(h, 't61'), 60)
        after = {'answers': len(posts(x, 61, 'once it is free')), 'told': len(posts(x, 61, 'I cannot start')), 'ran': record(h, 't61')['ran'], 'silent': 'silent' in record(h, 't61')}
        assert after == {'answers': 1, 'told': 1, 'ran': 'core-one', 'silent': False}, after
        report('U28 a busy store is not known: the Topic is told once, is not left stopped, and opens when it is free', {**seen_, **after})


def u29():
    with host() as (x, h):
        quick(h)
        topics(x, h, 61)
        h.instead('core-two', OPENED_NOT)
        adapter, away = (h.releases / 'core-one/bin' / n for n in ('daimon-reference-adapter', 'away'))
        h.used('core-two')
        wait('it is tried', lambda: (record(h, 't61').get('trying') or {}).get('tries'), 60)
        x.j.admit('And now [fixture:reply=with its adapter]', topic=61)
        adapter.rename(away)
        nobody(h, 't61')
        wait('one alert', lambda: alerts(h, 'did not open'), 30)
        wait('it is asked again', lambda: record(h, 't61')['silent']['times'] >= 3, 120)
        told, counts = status(h)
        [post] = posts(x, 61, 'I cannot attend')
        assert 'which it does not have' in told['t61']['why'] and 'bin/' not in post, (told, post)
        assert counts['down'] == 1 and alerts(h, 'did not open') == [(1, 'open')], (counts, alerts(h, 'did not open'))
        away.rename(adapter)
        wait('it opens by itself', lambda: (h.health('t61') or {}).get('release', {}).get('did_not_open'), 60)
        wait('it answers', lambda: posts(x, 61, 'with its adapter'), 40)
        time.sleep(8)  # a look of its alerts, and more: what it says is still so
        assert alerts(h, 'did not open') == [(1, 'open')], alerts(h, 'did not open')
        # The same with a list of servers that is cut: it cannot be judged, and nobody says a no of it.
        listed = h.state / 'daimon-t61/mcp-servers.json'
        whole = listed.read_text()
        listed.write_text('{"mcpServers": {"x": {"command": "{release}/bin/daimon-en')
        kept = record(h, 't61')
        kept.pop('refused')
        (h.state / 'daimon-t61/release.json').write_text(json.dumps({**kept, 'ran': 'core-two', 'trying': {'release': 'core-two', 'since': set_at(h), 'tries': 3}}))
        os.kill(pid(h, 't61'), signal.SIGKILL)
        cut = wait('it is not known', lambda: (last := record(h, 't61').get('silent') or {}).get('times', 0) >= 2 and last, 60)
        assert cut['no'] is False and 'mcp-servers.json' in cut['why'], cut
        listed.write_text(whole)
        wait('it opens by itself again', lambda: 'silent' not in record(h, 't61') and h.health('t61'), 60)
        x.j.admit('And after [fixture:reply=whole again]', topic=61)
        wait('it answers again', lambda: posts(x, 61, 'whole again'), 40)
        after = {'answers': len(posts(x, 61, 'with its adapter')), 'told': len(posts(x, 61, 'I cannot attend'))}
        assert after == {'answers': 1, 'told': 1}, after
        report('U29 a proved no is said once and asked again, and the Topic opens by itself', {'why': told['t61']['why'], **after, 'cut': cut['why']})


def u30():
    with host() as (x, h):
        topics(x, h, 60, 61, 62, 63)
        assert h.do('close', 't63').returncode == 0, h.said[-1]
        # Each has one message that its harness was not given yet: it is queued.
        ran = {n: pid(h, n) for n in ('t60', 't61', 't62')}
        for n in (60, 61, 62):
            x.j.admit(f'Old work [fixture:slow_prepare=12000,reply=old {n}]', topic=n)
            wait('it is queued', lambda: owed(h.state / f'daimon-t{n}/core/core.sqlite')['not_taken'], 30)
            if n == 61:
                x.j.admit('/stop', topic=61)
                time.sleep(3)
                closes = h.do('close', 't61').returncode
            if n == 62:  # it falls, with what would start it again
                for unit in ('t62.main', 't62'):
                    os.killpg(pid(h, unit), signal.SIGKILL)
            else:
                h.systemctl('stop', f'daimon-t{n}')
        wait('all three are opened', lambda: all(h.health(n) and pid(h, n) != ran[n] for n in ran), 120)
        for n in (60, 62):
            wait('it does its old work', lambda: posts(x, n, f'old {n}'), 60)
        time.sleep(15)  # longer than it takes to be given
        stopped = [len(posts(x, 61, 'old 61')), owed(h.state / 'daimon-t61/core/core.sqlite')['not_taken']]
        x.j.admit('/resume', topic=61)
        wait('it does it then', lambda: posts(x, 61, 'old 61'), 60)
        counts = {'stopped': stopped, 'closes': closes, 'closed_runs': h.running('t63'), 'answers': [len(posts(x, n, f'old {n}')) for n in (60, 61, 62)]}
        assert counts == {'stopped': [0, 1], 'closes': 3, 'closed_runs': False, 'answers': [1, 1, 1]}, counts
        report('U30 what is down with old work is opened again, and only a Stop holds its turns', counts)


def u24():
    with host() as (x, h):
        topics(x, h, 61)
        binding, path = h.home / 'dmk-binding.json', h.state / 'daimon-t61/mcp-servers.json'
        binding.write_text(json.dumps({'schema': 'dmk.deep-recall.binding/v1', 'being_ref': 'b', 'body_ref': 'x', 'pools': [{'name': 'main'}]}))
        value = json.loads(path.read_text())
        value['servers'].append({'name': 'dmk', 'command': '/bin/true', 'custody': {'kind': 'dmk_recall', 'binding': str(binding), 'being_ref': 'b', 'body_ref': 'x'}})
        path.write_text(json.dumps(value))
        # What it says of itself is all that tells an earlier release here: it asks nobody about the binding.
        h.instead('core-two', '[ "$1" = takes-over ] && { echo \'{"ok": true, "state": 3, "error": null}\'; exit 0; }')
        h.used('core-two')
        wait('it goes on in the one before', lambda: (h.health('t61') or {}).get('release', {}).get('did_not_open'), 60)
        wait('one alert', lambda: alerts(h, 'did not open'), 30)
        why = status(h)[0]['t61']['why']
        assert h.release_of('t61') == ['core-one'] * 3 and 'a memory binding of DMK v4' in why and str(binding) in why, (h.release_of('t61'), why)
        x.j.admit('And now [fixture:reply=still here]', topic=61)
        wait('it answers', lambda: posts(x, 61, 'still here'), 30)
        assert len(alerts(h, 'did not open')) == 1, alerts(h, 'did not open')
        # Another schema is no way back: nobody reads it, and it is not known what the Topic would be left with.
        whole = binding.read_text()
        binding.write_text(whole.replace('dmk.deep', 'before.deep'))
        unknown = subprocess.run([str(h.releases / 'core-one/bin/daimon-entry'), 'rollback-check', str(h.state / 'daimon-t61/entry.json'), '--for', '3', '--look'], capture_output=True, text=True)
        said = json.loads(unknown.stdout)
        assert unknown.returncode == 1 and said['ok'] is False and str(binding) in said['error'] and h.release_of('t61') == ['core-one'] * 3, said
        # What `step3 --back` leaves: DMK v3's.
        binding.write_text(whole.replace('dmk.deep', 'hmk.deep'))
        time.sleep(1.1)  # `current` is set at another moment, in seconds
        h.used('core-two')
        wait('it crossed', lambda: crossed(h, 't61', 'core-two'), 60)
        report('U24 a memory that the earlier release cannot read holds the way back until DMK is back', {'why': why})


CASES = {'U1': u1, 'U2': u2, 'U3': u3, 'U4': u4, 'U5': u5, 'U6': u6, 'U7': u7, 'U8': u8, 'U9': u9, 'U12': u12, 'U13': u13, 'U14': u14, 'U15': u15, 'U16': u16, 'U17': u17, 'U18': u18, 'U20': u20, 'U22': u22, 'U23': u23, 'U24': u24, 'U27': u27, 'U28': u28, 'U29': u29, 'U30': u30}

if __name__ == '__main__':
    run_cases(CASES, 4)
