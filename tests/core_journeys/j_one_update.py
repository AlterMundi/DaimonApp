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
    one does not open: the Topic stays stopped and alerted, never back in
    silence.
U10. the first crossing: a Topic whose files name a release is not moved by
    `use`, and is by first-crossing.py, once; one that does not open there is
    put back as it was.
U11. (a) Claude, Codex and Muse, by their production adapters over the stand-ins
    of tests/core_routes: they cross with one act, each once its harness says
    that it is at rest.

usage: j_one_update.py <daimon-entry> <daimon-reference-adapter> <telecodex> <daimon-engine-flag> [U1 ...]
"""
import concurrent.futures
import contextlib
import json
import os
import pathlib
import signal
import subprocess
import sys
import time
import urllib.request

sys.path.insert(1, str(pathlib.Path(__file__).resolve().parents[1] / 'core_routes'))
import j_rewrite_entry as rw
import routes
from j_rewrite_entry import report, wait
from j_topic_open import ask, crossed, host, person_opens, posts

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
    mine = {v['incident_id'] for v in out if what in v['summary']}
    return [(v['revision'], v['processing_state']) for v in out if v['incident_id'] in mine]


def record(h, name):
    return json.loads((h.state / f'daimon-{name}/release.json').read_text())


def topics(x, h, *threads):
    for thread in threads:
        person_opens(x, thread, f'Topic {thread}')
        x.j.admit(f'A question [fixture:reply=open {thread}]', topic=thread)
    for thread in threads:
        wait('it is served', lambda: posts(x, thread, f'open {thread}') and (h.record(f't{thread}') or {}).get('state') == 'served' and record(h, f't{thread}').get('opened'), 150)


def pid(h, name):
    return int((h.home / f'units/daimon-{name}').read_text())


def u1():
    with host() as (x, h):
        topics(x, h, 60, 61, 62, 63)
        assert h.do('close', 't63').returncode == 0, h.said[-1]
        before = {n: files(h, n) for n in ('t60', 't61', 't62', 't63')}
        native = {n: seen(h, n)['conversations'][0]['native_session'] for n in ('t60', 't61', 't62')}
        x.j.admit('Work behind [fixture:background=45000,reply=it goes on behind]', topic=62)
        wait('it is behind', lambda: posts(x, 62, 'it goes on behind'), 30)
        h.used('core-two')
        for n in ('t60', 't61'):
            wait(f'{n} crossed', lambda: crossed(h, n, 'core-two'), 60)
        ask(x, h, 63, 'the one asleep', times=2)
        late = pathlib.Path(f'/proc/{pid(h, "t62")}/exe').readlink().parts[-3]
        assert late == 'core-one' and crossed(h, 't63', 'core-two'), (late, h.release_of('t63'))
        wait('t62 crossed', lambda: crossed(h, 't62', 'core-two'), 90)
        _, counts = status(h)
        assert counts == {'topics': 5, 'on_another_release': 0, 'did_not_open': 0, 'stopped': 0, 'files_that_name_a_release': 0}, counts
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
        assert 'did not open' in told['t61']['state'] and (counts['did_not_open'], counts['stopped'], counts['on_another_release']) == (1, 0, 1), (told, counts)
        # The same one, right this time: only then it is tried again.
        (h.releases / 'core-two/bin/the-entry').replace(h.releases / 'core-two/bin/daimon-entry')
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
        topics(x, h, 61)
        h.instead('core-two', OPENED_NOT + '\n[ "$1" = rollback-check ] && { echo \'{"ok": false, "blockers": ["a store of later"], "notes": []}\'; exit 1; }')
        h.used('core-two')
        wait('it is stopped', lambda: record(h, 't61').get('refused') and not h.running('t61'), 60)
        wait('one alert', lambda: alerts(h, 'did not open'), 30)
        told, counts = status(h)
        assert record(h, 't61')['refused']['stopped'] and 'a store of later' in told['t61']['why'] and counts['stopped'] == 1, (told, counts)
        h.systemctl('start', 'daimon-t61')
        time.sleep(3)
        assert not h.running('t61') and alerts(h, 'did not open') == [(1, 'open')], alerts(h, 'did not open')
        (h.releases / 'core-two/bin/the-entry').replace(h.releases / 'core-two/bin/daimon-entry')
        h.sums('core-two')
        time.sleep(1.1)
        h.used('core-two')
        h.systemctl('start', 'daimon-t61')
        wait('it opens there', lambda: crossed(h, 't61', 'core-two'), 60)
        x.j.admit('And now [fixture:reply=here again]', topic=61)
        wait('it answers', lambda: posts(x, 61, 'here again'), 30)
        report('U9 with nobody who can take it, it stays stopped and alerted', {'why': told['t61']['why']})


def u10():
    with host() as (x, h):
        topics(x, h, 60, 61)

        def pins(name):
            """Its files as they were before: they name the release."""
            at, one = h.state / f'daimon-{name}', h.releases / 'core-one'
            h.systemctl('stop', f'daimon-{name}', f'daimon-{name}-relay')
            for p in (at / f for f in FILES):
                p.write_text(p.read_text().replace('{release}', str(one)))
            unit, relay = h.units / f'daimon-{name}.service', h.units / f'daimon-{name}-relay.service'
            lines = [f'ExecStart={one}/bin/daimon-entry {at}/entry.json' if line.startswith('ExecStart') else line for line in unit.read_text().splitlines()]
            unit.write_text('\n'.join(line for line in lines if '75' not in line) + '\n')
            relay.write_text(relay.read_text().replace(f'{h.releases}/current/scripts/topic/start-topic {name} relay', f'{one}/scripts/telegram_relay.py'))
            (at / 'release.json').unlink()
            h.systemctl('start', f'daimon-{name}-relay', f'daimon-{name}')
            wait('it runs as before', lambda: h.health(name), 30)
            return files(h, name)
        old = {n: pins(n) for n in ('t60', 't61')}
        h.instead('core-two', OPENED_NOT)
        h.used('core-two')
        time.sleep(8)
        told, counts = status(h)
        assert counts['files_that_name_a_release'] == 6 and told['t60']['state'] == 'follows no release' and old == {n: files(h, n) for n in old}, (told, counts)

        def cross(name):
            return subprocess.run([sys.executable, '-B', str(h.releases / 'core-two/scripts/topic/first-crossing.py'), name], capture_output=True, text=True, env=h.env, timeout=400)
        x.j.admit('Long work [fixture:slow=12000,reply=the long work is done]', topic=60)
        wait('at work', lambda: any(t['state'] == 'running' for t in seen(h, 't60')['turns']), 20)
        busy = cross('t60')
        assert busy.returncode == 3, busy.stdout + busy.stderr
        wait('it ends', lambda: posts(x, 60, 'the long work is done'), 30)
        time.sleep(2)
        done = cross('t60')
        assert done.returncode == 0 and crossed(h, 't60', 'core-two'), done.stdout + done.stderr
        again = cross('t60')
        assert again.returncode == 0 and 'name no release' in again.stdout, again.stdout
        fails = cross('t61')
        assert fails.returncode == 1 and 'release of before was started' in fails.stdout and files(h, 't61') == old['t61'], fails.stdout + fails.stderr
        for thread in (60, 61):
            x.j.admit(f'And now [fixture:reply=on {thread}]', topic=thread)
            wait('it answers', lambda: posts(x, thread, f'on {thread}'), 40)
        h.used('core-one')
        wait('from then on it follows', lambda: crossed(h, 't60', 'core-one'), 60)
        report('U10 the first crossing takes one whose files name a release, once, and puts back one that does not open', {'counts': counts})


def u11():
    # Each production adapter over the stand-in of its harness (tests/core_routes/routes.py).
    harnesses = {60: ('claude-agent-sdk', 'claude'), 61: ('codex', 'codex'), 62: ('acp-muse', 'muse')}
    with host() as (x, h):
        for release in ('core-one', 'core-two'):
            for program in {routes.ALL_ROUTES[route][0] for route, _ in harnesses.values()}:
                subprocess.run(['strip', '-o', h.releases / release / 'bin' / program, pathlib.Path(rw.ADAPTER).with_name(program)], check=True)
            h.sums(release)
        servers = h.entry['adapter']['mcp_servers']
        listed = json.loads(pathlib.Path(servers).read_text())
        for server in listed['servers']:
            server['harnesses'] = [harness for _, harness in harnesses.values()]
        pathlib.Path(servers).write_text(json.dumps(listed))
        for thread, (route, harness) in harnesses.items():
            program, profile, _ = routes.ALL_ROUTES[route]
            h.entry['adapter'] = {'program': f'{{release}}/bin/{program}', 'profile': profile, 'args': routes.adapter_args(route, test_faults=False), 'mcp_servers': servers}
            h.entry['conversation']['harness'] = harness
            h.model()
            try:
                topics(x, h, thread)
            except AssertionError:
                print((h.state / f'daimon-t{thread}/acceptance.verdict').read_text()[-1500:], file=sys.stderr)
                raise
        native = {t: seen(h, f't{t}')['conversations'][0] for t in harnesses}
        assert [c['harness'] for c in native.values()] == ['claude', 'codex', 'muse'], native
        before = {t: files(h, f't{t}') for t in harnesses}
        x.j.admit('Work behind [fixture:background=20000,reply=it goes on behind]', topic=60)
        wait('it is behind', lambda: posts(x, 60, 'it goes on behind'), 40)
        h.used('core-two')
        for t in (61, 62):
            wait(f'{t} crossed', lambda: crossed(h, f't{t}', 'core-two'), 60)
        waits = status(h)[0]['t60']
        assert waits['state'] == 'has not crossed' and 'background work' in waits['why'], waits
        wait('and the first, when its work ended', lambda: crossed(h, 't60', 'core-two'), 90)
        for t in harnesses:
            x.j.admit(f'And now [fixture:reply=on the other side {t}]', topic=t)
            wait('it answers', lambda: posts(x, t, f'on the other side {t}'), 40)
        time.sleep(2)
        counts = {'answers': [len(posts(x, t, f'on the other side {t}')) for t in harnesses], 'same_files': before == {t: files(h, f't{t}') for t in harnesses},
                  'same_sessions': all(seen(h, f't{t}')['conversations'][0]['native_session'] == native[t]['native_session'] for t in harnesses)}
        assert counts == {'answers': [1, 1, 1], 'same_files': True, 'same_sessions': True}, counts
        report('U11 a Topic of Claude, one of Codex and one of Muse cross with one act, each when its harness is at rest', {**counts, 'waits': waits['why']})


CASES = {'U1': u1, 'U2': u2, 'U3': u3, 'U4': u4, 'U5': u5, 'U6': u6, 'U7': u7, 'U8': u8, 'U9': u9, 'U10': u10, 'U11': u11}


def alone(name):
    done = subprocess.run([sys.executable, '-B', __file__, *sys.argv[1:5], name], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    print(done.stdout, end='', flush=True)
    return done.returncode


if __name__ == '__main__':
    if len(sys.argv) > 5:
        for case in sys.argv[5:]:
            CASES[case]()
    else:  # each has a host of its own, and most of its time is waiting
        with concurrent.futures.ThreadPoolExecutor(3) as pool:
            sys.exit(any(list(pool.map(alone, CASES))))
