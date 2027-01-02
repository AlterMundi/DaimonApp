#!/usr/bin/env python3
"""The core's Alerts client on the production entry (#1824), through
daimon-entry and its relay, with the reference adapter, a fake Bot API and a
fake Alerts command that speaks the old engine's contract (one
`daimon-alerts/v1` projection on stdin, the service's receipt on stdout).

A1. three failed turns in a row open one incident (revision 1, phase
    topic_turns); a completed turn resolves it (revision 2, the same
    provenance). The general (owned by the old engine) is given each stage
    once, attributed to the alerts module, never as human speech; nothing is
    sent to the human about it.
A2. an Alerts command that refuses keeps the open: offered again with the
    same content until accepted; the resolution never goes before it. Across
    a restart of the entry nothing is opened again.
A3. a general owned by the new core gets the stage journaled for its entry
    (never a direct admission), which takes it as the alerts module's.
A4. the loop brake's pause of a goal opens an incident; a person's message
    lifts it, its turn completes the goal, and the incident resolves.
A5. (#1848) the receiving general on the new core consumes an alert (the
    alerts module's payload, and an old engine's alert without a module)
    while its goal is braked: each is retained once, across a restart, and
    the brake stays (routine attention, #1840).
A6. (#1848) the entry dies right after the service accepted a projection,
    before it recorded the receipt, for the open and for the resolution: the
    restart replays the same content (one incident, byte-identical offers),
    and the general gets one journal item per stage.
A7. (#1848) with no valid standing identity the entry still refuses to
    start, and the identity incident is opened before it does, also to the
    configured general; refused twice, it opens one; the next start that
    serves resolves it.
A11. an identity that stops being valid while a valid revision is kept: the
    entry goes on, also through a start (what its harness is given is K54's),
    opens one incident and tells the general once; valid again, it is resolved
    and the general is told. The person is sent nothing: /status says it.
A8. (#1848 r2) a second entry for the same conversation, blocked by the
    writer lock, with no valid identity, reports nothing and leaves the
    serving producer's state alone.
A9. (#1848 r3) an incident keeps its general: opened and told to one, the
    entry restarts with another general configured; the resolution goes to
    the first one, the new general gets nothing of it, and the next incident
    goes to the new general.
A10. a session that does not open (its adapter does not start), with
    messages waiting: one incident and the general told once, also across a
    restart of the entry while it lasts; the first worker that opens it
    resolves both, and the messages are answered.
A12. that incident, open and not yet accepted, does not keep an earlier entry
    from taking the conversation back: `alerts.json` holds nothing it does not
    know, `rollback-check` lets it go and names what is owed, the earlier entry
    serves and leaves that as it is, and this release then delivers it, and
    its end. With EARLIER_ENTRY=PATH a real earlier daimon-entry does it.
A13. three automatic rounds fail in a row: the next ones wait, also across a
    restart of the entry, the person is told once, and one incident opens; a
    person's message is answered, then what waited, and the incident resolves.
A14. held so, one thing that waits is tried now and then, also across a restart:
    a failed trial brings no notice at all; when the provider is back, with nobody writing,
    one completes, the rest goes on, that is told once and the incident
    resolves. Under a Stop nothing is tried.

usage: j_entry_alerts.py <daimon-test-entry> <daimon-reference-adapter>
(daimon-entry and daimon-engine-flag are taken from beside them)
"""
import json
import os
import pathlib
import re
import subprocess
import sys
import time
import urllib.request

import own_processes
from harness import Releases, run
from j_files import ADAPTER, BIN, CHAT, KEY, Rig, breakable, wait

GENERAL = f'{CHAT}:7'

FAKE = r'''
import json, pathlib, sys
here = pathlib.Path(sys.argv[1])
p = json.loads(sys.stdin.read())
with open(here / 'alerts.log', 'a') as f:
    f.write(json.dumps(p) + '\n')
if (here / 'refuse').exists():
    sys.exit(1)
print(json.dumps({'schema': 'daimon-alerts/v1', 'producer_id': p['producer_id'], 'incident_id': p['incident_id'],
                  'revision': p['revision'], 'accepted_at': 1, 'idempotent': False}), flush=True)
crash = here / 'crash'
if crash.exists():
    # The entry dies once the service accepted, before it records it.
    crash.unlink()
    import os, signal
    os.kill(os.getppid(), signal.SIGKILL)
'''


def alerts_config(general=GENERAL):
    def make(root):
        (root / 'fake_alerts.py').write_text(FAKE)
        return {'command': [sys.executable, '-I', str(root / 'fake_alerts.py'), str(root)],
                'producer_id': 'core-journey', 'receiving_scope': 'fictional-human',
                'resource_ref': 'fictional-topics', 'general': general, 'goal_after_seconds': 600}
    return make


def published(x):
    log = x.root / 'alerts.log'
    return [json.loads(line) for line in log.read_text().splitlines()] if log.exists() else []


def recorded(x):
    """The entry keeps the receipts of what it offered: killed before that,
    it offers the same again (A6)."""
    wait('the receipts', lambda: not json.loads((x.root / 'entry' / 'alerts.json').read_text()).get('outbox'), 30)


def journal(x, key):
    return x.flag('journal', key)


def failing_turns(x, n, start=1):
    for i in range(start, start + n):
        x.say(f'Work {i} [fixture:quota_after_work]')
        wait(f'turn {i} failed', lambda: sum(1 for t in x.observe()['turns']
                                             if (t.get('result') or {}).get('result') == 'interrupted') >= i - start + 1)


def streak():
    with Rig(alerts=alerts_config()) as x:
        x.flag('assign', GENERAL, 'old')
        failing_turns(x, 3)
        [opened] = wait('the incident', lambda: published(x), 30)
        assert (opened['revision'], opened['phase'], opened['processing_state']) == (1, 'topic_turns', 'open'), opened
        assert opened['problem_code'] == 'quota_exhausted' and opened['schema'] == 'daimon-alerts/v1', opened
        [told] = wait('the general is told', lambda: journal(x, GENERAL), 30)
        assert (told['entry'], told['kind'], told['payload']['module']) == ('alert', 'return', 'alerts'), told
        assert told['payload']['text'].startswith(f'[Core topic alert · {opened["incident_id"]} · open]')
        assert 'not human speech' in told['payload']['text']
        x.say('All good now')
        wait('the answer', lambda: x.texts('All good now'))
        got = wait('resolved', lambda: published(x)[1:], 30)
        resolved = got[0]
        assert (resolved['revision'], resolved['processing_state']) == (2, 'resolved'), resolved
        for field in ('incident_id', 'operation_id', 'source_at', 'phase', 'receiving_scope', 'resource_ref'):
            assert resolved[field] == opened[field], field
        told = wait('the general hears it ended', lambda: journal(x, GENERAL)[1:], 30)
        assert told[0]['payload']['text'].startswith(f'[Core topic alert · {opened["incident_id"]} · resolved]')
        assert not x.texts('Core topic alert'), 'an alert reached the human'
        assert len(published(x)) == 2 and len(journal(x, GENERAL)) == 2


def refused_then_accepted():
    with Rig(alerts=alerts_config()) as x:
        x.flag('assign', GENERAL, 'old')
        (x.root / 'refuse').write_text('')
        failing_turns(x, 3)
        wait('offered twice', lambda: len(published(x)) >= 2, 30)
        x.say('Healed')
        wait('the answer', lambda: x.texts('Healed'))
        offers = published(x)
        assert {o['revision'] for o in offers} == {1}, 'a resolution before its open was accepted'
        assert len({json.dumps(o, sort_keys=True) for o in offers}) == 1, 'the open changed between offers'
        x.restart()
        (x.root / 'refuse').unlink()
        wait('resolved', lambda: any(o['revision'] == 2 for o in published(x)), 30)
        incidents = {o['incident_id'] for o in published(x)}
        assert len(incidents) == 1, incidents
        # Settled once its receipt is recorded (a replay before that is the
        # contract: the service takes the same content again).
        state = x.root / 'entry' / 'alerts.json'
        wait('settled', lambda: state.exists() and not json.loads(state.read_text())['outbox']
             and not json.loads(state.read_text())['active'], 30)
        n = len(published(x))
        x.restart()
        x.say('Still fine')
        wait('the answer', lambda: x.texts('Still fine'))
        time.sleep(6)
        assert len(published(x)) == n, 'offered again after it was settled'


def general_on_the_new_core():
    with Rig(alerts=alerts_config()) as x:
        x.flag('assign', GENERAL, 'new')
        failing_turns(x, 3)
        [told] = wait('journaled for the general', lambda: journal(x, GENERAL), 30)
        assert told['payload']['dedup'].startswith('alert:topic_failure_alert:'), told


def loop_brake():
    # The same answer again and again, and nothing at all.
    for start in (lambda x: x.say('Start [fixture:goal=Polish the draft,repeat_continuations]'),
                  lambda x: x.say('/goal', {'command': '/goal', 'args': 'Say nothing [fixture:reply_empty]'})):
        with Rig(alerts=alerts_config(general=None),
                 core={'automatic_limit': 3, 'human_goal_limit': 3, 'wait_backoff_ms': 0}) as x:
            braked_and_lifted(x, start)


def braked_and_lifted(x, start):
    start(x)
    braked = wait('braked', lambda: [o for o in published(x) if o['phase'] == 'loop_brake'], 60)
    assert braked[0]['revision'] == 1, braked
    # The alert and the notice in the topic say the same: why, and what lifts it.
    [view] = [c for c in x.observe()['conversations'] if c.get('loop_paused')]
    why, lifts = view['loop_paused']['reason'], view['lifted_by']
    assert why in braked[0]['summary'] and lifts in braked[0]['action'], braked
    assert 'goal_resume does not lift it' in lifts, lifts
    if x.texts('Reply: '):  # else no person wrote yet, and the notice waits for the first who does
        [notice] = wait('the notice', lambda: x.texts('Paused: '), 30)
        assert why in notice and lifts in notice, notice
    with urllib.request.urlopen(x.status + '/v1/health', timeout=10) as r:
        limit = json.loads(r.read())['automatic_limit']
    assert (limit['value'], limit['from']) == (3, 'written in entry.json'), limit

    def seen():
        now = x.observe()
        [goal] = now['goals']
        return goal['status'], bool(goal.get('braked')), sum(1 for t in now['turns'] if t['continuation'])
    paused = seen()
    assert paused[:2] == ('active', True) and paused[2] >= 1, paused
    time.sleep(3)
    assert seen() == paused, 'it went on'
    x.say('Enough, the draft is done [fixture:goal_clear]')
    wait('resolved', lambda: any(o['phase'] == 'loop_brake' and o['revision'] == 2 for o in published(x)), 60)


def braked_goal(x):
    x.say('Start [fixture:goal=Polish the draft,repeat_continuations]')

    def goal():
        return next((g for g in x.observe()['goals'] if g['status'] == 'active' and g.get('braked')), None)
    return wait('braked', goal, 60)


def receiving_general():
    with Rig(core={'automatic_limit': 3, 'human_goal_limit': 3, 'wait_backoff_ms': 0}) as x:
        g = braked_goal(x)
        continuations = sum(1 for t in x.observe()['turns'] if t['continuation'])
        new = {'kind': 'topic_failure_alert', 'source': 'core-loop_brake-x-1:open', 'module': 'alerts',
               'dedup': 'alert:topic_failure_alert:core-loop_brake-x-1:open',
               'text': '[Core topic alert · core-loop_brake-x-1 · open] not human speech'}
        old = {'kind': 'topic_failure_alert', 'source': 'old-incident',
               'text': '[Topic failure alert] from the old engine'}
        for dedup, payload in ((new['dedup'], new), ('alert:topic_failure_alert:old-incident', old)):
            x.flag('admit', KEY, 'old', 'alert', 'return', dedup, json.dumps(payload))

        def kept(text):
            return [o for o in x.observe()['originals'] if o['text'] == text]
        [a] = wait('the alert is taken', lambda: kept(new['text']), 30)
        [b] = wait('the old alert is taken', lambda: kept(old['text']), 30)
        assert a['author'] == {'kind': 'module', 'name': 'alerts'}, a
        assert b['author'] == {'kind': 'module', 'name': 'return, on somebody else\'s words'}, b
        time.sleep(3)
        after = next(h for h in x.observe()['goals'] if h['conversation'] == g['conversation'])
        assert after.get('braked'), f'an alert lifted the goal brake: {after}'
        assert after['revision'] == g['revision'], after
        assert sum(1 for t in x.observe()['turns'] if t['continuation']) == continuations, 'the goal went on'
        x.restart()
        time.sleep(2)
        assert len(kept(new['text'])) == 1 and len(kept(old['text'])) == 1, 'not retained once'
        assert next(h for h in x.observe()['goals'] if h['conversation'] == g['conversation']).get('braked')


def crash_after_acceptance():
    with Rig(alerts=alerts_config()) as x:
        x.flag('assign', GENERAL, 'old')
        (x.root / 'crash').write_text('')
        failing_turns(x, 3)
        wait('the entry died after the receipt', lambda: x.entry.poll() is not None, 30)
        x.restart()
        wait('the open again', lambda: len(published(x)) >= 2, 30)
        recorded(x)
        (x.root / 'crash').write_text('')
        x.say('Healed')
        wait('the answer', lambda: x.texts('Healed'))
        wait('the entry died after the resolution', lambda: x.entry.poll() is not None, 30)
        x.restart()
        wait('the resolution again', lambda: sum(1 for o in published(x) if o['revision'] == 2) >= 2, 30)
        state = x.root / 'entry' / 'alerts.json'
        wait('settled', lambda: not json.loads(state.read_text())['outbox'], 30)
        offers = published(x)
        assert len({o['incident_id'] for o in offers}) == 1, offers
        for revision in (1, 2):
            same = {json.dumps(o, sort_keys=True) for o in offers if o['revision'] == revision}
            assert len(same) == 1, f'revision {revision} changed between offers: {same}'
        told = wait('the general', lambda: journal(x, GENERAL)[1:] and journal(x, GENERAL), 30)
        assert sorted(t['dedup'] for t in told) == sorted({t['dedup'] for t in told}), told
        assert len(told) == 2, told


def standing(root):
    f = root / 'identity.md'
    f.write_text('You are the test being.\n')
    f.chmod(0o600)
    return str(f)


def unusable(x):
    """No valid standing identity at all: the file is group-writable and no
    revision is kept."""
    (x.root / 'identity.md').chmod(0o666)
    (x.root / 'entry' / 'standing-identity.last-valid').unlink(missing_ok=True)


def entry_once(x):
    return subprocess.run([str(BIN / 'daimon-entry'), str(x.root / 'entry.json')], capture_output=True, text=True,
                          timeout=60)


def identity_refusal():
    with Rig(alerts=alerts_config(), standing_identity=standing) as x:
        x.flag('assign', GENERAL, 'old')
        x.entry.kill()
        x.entry.wait(10)
        unusable(x)
        for _ in range(2):
            p = entry_once(x)
            assert p.returncode != 0, p.stderr
            assert 'no valid revision is kept' in p.stderr, p.stderr
        [opened] = [o for o in published(x) if o['phase'] == 'identity']
        assert (opened['revision'], opened['problem_code']) == (1, 'dispatch_unresolved'), opened
        # The configured general is told, once, also from a refused start.
        told = [t for t in journal(x, GENERAL) if opened['incident_id'] in t['dedup']]
        assert len(told) == 1 and told[0]['dedup'].endswith(':open'), told
        (x.root / 'identity.md').chmod(0o600)
        x.start()
        wait('resolved', lambda: any(o['phase'] == 'identity' and o['revision'] == 2 for o in published(x)), 30)
        assert len([o for o in published(x) if o['phase'] == 'identity' and o['revision'] == 1]) == 1
        wait('the general hears it ended',
             lambda: any(t['dedup'].endswith(f'{opened["incident_id"]}:resolved') for t in journal(x, GENERAL)), 30)


def identity_kept():
    with Rig(alerts=alerts_config(), standing_identity=standing) as x:
        x.flag('assign', GENERAL, 'old')
        x.say('Hello')
        wait('the answer', lambda: x.texts('Hello'))
        (x.root / 'identity.md').write_text('You are another being.\n')
        (x.root / 'identity.md').chmod(0o666)

        def stages():
            return [o['revision'] for o in published(x) if o['phase'] == 'identity']
        wait('the incident', stages, 60)
        for n in range(2):
            recorded(x)
            x.restart()
            x.say(f'Still {n}')
            wait('the answer', lambda n=n: x.texts(f'Still {n}'))
        [incident] = {o['incident_id'] for o in published(x) if o['phase'] == 'identity'}

        def general():
            return [t['dedup'].rsplit(':', 1)[1] for t in journal(x, GENERAL) if incident in t['dedup']]
        assert (set(stages()), general(), x.texts('identity file')) == ({1}, ['open'], []), (stages(), general(), x.bot.sent)
        x.say('/status', control={'command': '/status', 'args': ''})
        wait('/status says so', lambda: x.texts('Standing identity: its file is not valid'), 30)
        (x.root / 'identity.md').chmod(0o600)
        wait('resolved', lambda: 2 in stages(), 60)
        wait('the general hears it ended', lambda: general() == ['open', 'resolved'], 30)
        assert not x.texts('valid again'), 'the person is sent nothing of it'


def blocked_duplicate():
    with Rig(alerts=alerts_config(), standing_identity=standing) as x:
        x.flag('assign', GENERAL, 'old')
        state = x.root / 'entry' / 'alerts.json'
        x.say('Hello')
        wait('serving', lambda: x.texts('Hello'))
        unusable(x)
        before = state.read_text() if state.exists() else None
        p = entry_once(x)
        assert p.returncode != 0 and 'one writer only' in p.stderr, p.stderr
        assert not any('standing_identity_unreadable' in json.dumps(o) for o in published(x)), \
            'a blocked duplicate reported a startup incident'
        assert not any('identity_unreadable' in json.dumps(t) for t in journal(x, GENERAL))
        # The serving producer's own state is its own: no startup episode in it.
        after = state.read_text() if state.exists() else None
        assert after is None or 'standing_identity_unreadable' not in after, (before, after)


def destination_kept():
    other = f'{CHAT}:9'
    with Rig(alerts=alerts_config()) as x:
        x.flag('assign', GENERAL, 'old')
        x.flag('assign', other, 'old')
        failing_turns(x, 3)
        [opened] = wait('the incident', lambda: published(x), 30)
        wait('the general is told', lambda: journal(x, GENERAL), 30)
        config = json.loads((x.root / 'entry.json').read_text())
        config['alerts']['general'] = other
        (x.root / 'entry.json').write_text(json.dumps(config))
        recorded(x)
        x.restart()
        x.say('All good now')
        wait('the answer', lambda: x.texts('All good now'))
        wait('resolved', lambda: published(x)[1:], 30)
        told = wait('the first general hears it ended', lambda: journal(x, GENERAL)[1:], 30)
        assert told[0]['payload']['text'].startswith(f'[Core topic alert · {opened["incident_id"]} · resolved]')
        time.sleep(2)
        assert not journal(x, other), f'the resolution went to {other}: {journal(x, other)}'
        for i in range(4, 7):
            x.say(f'Work {i} [fixture:quota_after_work]')
            wait(f'turn {i} failed', lambda: sum(1 for t in x.observe()['turns']
                                                 if (t.get('result') or {}).get('result') == 'interrupted') >= i)
        wait('the next incident', lambda: len(published(x)) >= 3, 30)
        [new] = wait('the new general is told', lambda: journal(x, other), 30)
        assert '· open]' in new['payload']['text'], new
        assert len(journal(x, GENERAL)) == 2, journal(x, GENERAL)


def session_does_not_open():
    with Rig(alerts=alerts_config(), adapter=breakable, core={'retry_backoff_ms': 400}) as x:
        x.flag('assign', GENERAL, 'old')
        x.say('Hello')
        wait('the answer', lambda: x.texts('said "Hello"'))
        (x.root / 'broken').touch()
        assert own_processes.end(x.root, name=re.escape(pathlib.Path(ADAPTER).name))
        x.say('Anybody?')
        [opened] = wait('the incident', lambda: published(x), 30)
        assert (opened['phase'], opened['processing_state'], opened['problem_code']) == (
            'session_start', 'open', 'dispatch_unresolved'), opened
        [told] = wait('the general is told', lambda: journal(x, GENERAL), 30)
        assert 'does not open' in told['payload']['text'] and '· open]' in told['payload']['text'], told
        recorded(x)
        x.restart()
        time.sleep(12)
        assert len(published(x)) == 1 and len(journal(x, GENERAL)) == 1, published(x)
        (x.root / 'broken').unlink()
        wait('the message that waited is answered', lambda: x.texts('Anybody?'), 30)
        wait('resolved', lambda: len(published(x)) == 2, 30)
        resolved = published(x)[1]
        assert (resolved['incident_id'], resolved['revision'], resolved['processing_state']) == (
            opened['incident_id'], 2, 'resolved'), resolved
        ended = wait('the general hears it ended', lambda: journal(x, GENERAL)[1:], 30)
        assert '· resolved]' in ended[0]['payload']['text'] and len(ended) == 1, ended


def way_back():
    # One that does not know `session_start`, where there is one.
    earlier = os.environ.get('EARLIER_ENTRY')
    with Rig(alerts=alerts_config(), adapter=breakable, core={'retry_backoff_ms': 400}) as x:
        x.flag('assign', GENERAL, 'old')
        (x.root / 'broken').touch()
        (x.root / 'refuse').touch()
        x.restart()
        x.say('Anybody?')
        [opened] = {json.dumps(p) for p in wait('the incident is offered', lambda: published(x), 30)}
        opened = json.loads(opened)
        assert opened['phase'] == 'session_start', opened
        x.entry.kill()
        x.entry.wait(10)
        known, later = (x.root / 'entry' / n for n in ('alerts.json', 'alerts-later.json'))
        kept = later.read_bytes()
        assert 'session_start' not in known.read_text() and list(json.loads(kept)['active']) == ['session_start'], known.read_text()
        p = subprocess.run([str(BIN / 'daimon-entry'), 'rollback-check', str(x.root / 'entry.json')], capture_output=True, text=True, timeout=60)
        got = json.loads(p.stdout)
        assert (p.returncode, got['ok'], got['blockers']) == (0, True, []) and opened['incident_id'] in got['notes'][0], got
        x.start(earlier)
        (x.root / 'broken').unlink()
        wait('the message that waited is answered', lambda: x.texts('Anybody?'), 30)
        time.sleep(6)
        offered = len(published(x))
        assert not earlier or (later.read_bytes() == kept and offered == len(published(x))), later.read_text()
        (x.root / 'refuse').unlink()
        x.restart()
        wait('resolved', lambda: published(x)[-1]['processing_state'] == 'resolved', 30)
        stages = [(p['incident_id'], p['processing_state']) for p in published(x)[offered:]]
        assert stages[-2:] == [(opened['incident_id'], 'open'), (opened['incident_id'], 'resolved')], stages
        [first, ended] = wait('the general hears both', lambda: len(journal(x, GENERAL)) == 2 and journal(x, GENERAL), 30)
        assert '· open]' in first['payload']['text'] and '· resolved]' in ended['payload']['text'], (first, ended)


def failure_circuit():
    with Rig(alerts=alerts_config()) as x:
        x.say('Hello')
        wait('the answer', lambda: x.texts('Hello'))

        def round_(n, text):
            x.flag('admit', KEY, 'old', 'heartbeat', 'return', f'heartbeat:{n}', json.dumps(
                {'kind': 'heartbeat', 'dedup': f'heartbeat:{n}', 'heartbeat': {}, 'text': text}))

        def turns():
            return len(x.observe()['turns'])

        def held():
            return x.observe()['conversations'][0].get('failures_held')
        for n in (1, 2, 3):
            assert not held(), 'held too soon'
            round_(n, f'Round {n} [fixture:fail]')
            wait(f'round {n} ended', lambda: sum(1 for t in x.observe()['turns'] if t['state'] == 'finished') == n + 1, 30)
        wait('the pause', held)
        for n in (4, 5):
            round_(n, f'Round {n}')
        time.sleep(3)
        assert turns() == 4, 'an automatic round ran while held'
        wait('the incident', lambda: published(x), 30)
        recorded(x)
        x.restart()
        wait('the rounds are kept', lambda: len([o for o in x.observe()['originals'] if o['text'] in ('Round 4', 'Round 5')]) == 2, 30)
        time.sleep(2)
        assert turns() == 4 and held(), 'the restart let it go'
        assert len(x.texts('automatic turns in a row failed')) == 1, x.texts('Paused')
        opened = wait('the incident', lambda: published(x), 30)
        assert [(o['phase'], o['revision']) for o in opened] == [('topic_turns', 1)], opened
        x.say('Is it better now?')
        wait('the person is answered', lambda: x.texts('Is it better now?'))
        assert not held()
        wait('what waited is served', lambda: all(o['outcome'] == 'settled' for o in x.observe()['originals']
                                                  if o['text'] in ('Round 4', 'Round 5')), 30)
        wait('resolved', lambda: [o['revision'] for o in published(x)] == [1, 2], 30)
        assert len(x.texts('automatic turns in a row failed')) == 1


def trials():
    with Rig(alerts=alerts_config(), core={'failure_trials_ms': [8000]}) as x:
        x.say('Hello')
        wait('the answer', lambda: x.texts('Hello'))
        sent = iter(range(1, 100))

        def rounds(*texts):
            for text in texts:
                n = next(sent)
                x.flag('admit', KEY, 'old', 'heartbeat', 'return', f'heartbeat:{n}', json.dumps(
                    {'kind': 'heartbeat', 'dedup': f'heartbeat:{n}', 'heartbeat': {}, 'text': text}))

        def ended():
            return sum(1 for t in x.observe()['turns'] if t['state'] == 'finished')

        def view():
            return x.observe()['conversations'][0]

        def fail(k):
            for i in range(3):
                before = ended()
                rounds(f'{k}{i} [fixture:fail]')
                wait('it failed', lambda: ended() == before + 1, 30)
            wait('held', lambda: view().get('failures_held'))

        def notices():
            return sum(1 for d in x.observe()['deliveries'] if d['kind'] == 'notice')

        def told():
            return len(x.texts('automatic turns in a row failed')), len(x.texts('Going on again'))
        fail('First')
        before = ended()
        rounds('Down [fixture:fail]', 'Back', 'After')
        x.say('/status', {'command': '/status', 'args': ''})
        [status] = wait('the status', lambda: x.texts('Status of'))
        assert 'held after failed turns since 20' in status and 'it tries one thing that waits at 20' in status, status
        opened = wait('the incident', lambda: published(x), 30)
        recorded(x)
        assert ended() == before and told() == (1, 0), told()
        quiet = notices()
        x.restart()
        wait('a trial failed', lambda: ended() > before, 40)
        assert ended() == before + 1 and view().get('failures_held') and told() == (1, 0), told()
        assert notices() == quiet, 'a failed trial was told'
        wait('the rest is served', lambda: ended() >= before + 3, 40)
        assert not view().get('failures_held')
        wait('told that it is back', lambda: told() == (1, 1))
        assert notices() == quiet + 1 and 'cut: 1.' in x.texts('Going on again')[0], x.texts('Going on')
        wait('resolved', lambda: [(o['incident_id'], o['revision']) for o in published(x)] == [
            (opened[0]['incident_id'], n) for n in (1, 2)], 30)

        fail('Second')
        x.say('/stop', {'command': '/stop', 'args': ''})
        wait('stopped', lambda: view()['stopped'])
        before = ended()
        rounds('Not under a Stop')
        time.sleep(12)
        assert ended() == before and view()['stopped'], 'tried under a Stop'
        assert told() == (2, 1), told()


def told_by_a_module():
    releases = Releases(new=BIN)  # noqa: F841 - its folder is there while this is
    with Rig(door=lambda root: str(root / 'entry.sock')) as x:
        x.say('Hello')
        wait('the answer', lambda: x.texts('Hello'))

        def state(dedup, verb='notice-state', *text):
            return x.flag(verb, x.key, dedup, *text)['state']

        def delivered(dedup, text):
            wait('it is told', lambda: state(dedup) == 'delivered', 30)
            assert len(x.texts(text)) == 1, x.texts(text)

        before = len(x.observe()['turns'])
        assert state('alert:0') == 'none'
        state('alert:1', 'notice', 'The disk is full')
        delivered('alert:1', 'The disk is full')
        assert state('alert:1', 'notice', 'The disk is full') == 'delivered'
        assert state('alert:1', 'notice-withdraw') == 'delivered', 'taken back after it was told'

        x.entry.kill()
        x.entry.wait(10)
        assert state('alert:2', 'notice', 'Nobody took this') == 'written'
        assert state('alert:3', 'notice', 'This one waits') == 'written'
        assert state('alert:2', 'notice-withdraw') == 'withdrawn'
        x.start()
        delivered('alert:3', 'This one waits')
        x.restart()
        x.say('Still there?')
        wait('the answer', lambda: x.texts('Still there?'))
        assert state('alert:2') == 'withdrawn' and not x.texts('Nobody took this')
        assert state('alert:2', 'notice', 'Nobody took this') == 'withdrawn', 'given again after it was taken back'
        delivered('alert:1', 'The disk is full')
        delivered('alert:3', 'This one waits')
        assert len(x.observe()['turns']) == before + 1, 'a notice began a turn'


if __name__ == '__main__':
    run([('A1 a failure streak opens and resolves one incident; the general is told each stage', streak),
         ('A2 a refused open is offered again unchanged; no resolution before it; restarts open nothing', refused_then_accepted),
         ('A3 a general on the new core gets the alert through its journal', general_on_the_new_core),
         ('A4 the loop brake opens an incident; a person lifts it and it resolves', loop_brake),
         ('A5 the receiving general keeps an alert once and its goal stays braked', receiving_general),
         ('A6 a crash after an acceptance replays the same content, one incident', crash_after_acceptance),
         ('A7 a start refused for the identity opens its incident first, and tells the general', identity_refusal),
         ('A11 an identity no longer valid: it goes on, the general is told once, and once when valid, and /status says it', identity_kept),
         ('A8 a duplicate blocked by the writer lock leaves the producer alone', blocked_duplicate),
         ('A9 an incident keeps its general across a configuration change', destination_kept),
         ('A10 a session that does not open is one incident, told to the general, until one opens', session_does_not_open),
         ('A12 an alert that an earlier entry does not know never blocks the way back to it', way_back),
         ('A13 a streak of failed turns holds the automatic rounds, tells the person once, and their message lets go', failure_circuit),
         ('A14 held for failed turns, it tries one thing now and then and goes on by itself; never under a Stop', trials),
         ('A15 what a module tells the person is told once by the entry, or taken back and never told by it', told_by_a_module)])
