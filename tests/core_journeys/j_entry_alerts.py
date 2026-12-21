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

usage: j_entry_alerts.py <daimon-test-entry> <daimon-reference-adapter>
(daimon-entry and daimon-engine-flag are taken from beside them)
"""
import json
import sys
import time

from harness import run
from j_files import CHAT, Rig, wait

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
                  'revision': p['revision'], 'accepted_at': 1, 'idempotent': False}))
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
        wait('settled', lambda: state.exists() and not json.loads(state.read_text())['episodes'], 30)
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
    with Rig(alerts=alerts_config(general=None),
             core={'automatic_limit': 3, 'human_goal_limit': 3, 'wait_backoff_ms': 0}) as x:
        x.say('Start [fixture:goal=Polish the draft,repeat_continuations]')
        braked = wait('braked', lambda: [o for o in published(x) if o['phase'] == 'loop_brake'], 60)
        assert braked[0]['revision'] == 1, braked
        x.say('Enough, the draft is done [fixture:goal_clear]')
        wait('resolved', lambda: any(o['phase'] == 'loop_brake' and o['revision'] == 2 for o in published(x)), 60)


if __name__ == '__main__':
    run([('A1 a failure streak opens and resolves one incident; the general is told each stage', streak),
         ('A2 a refused open is offered again unchanged; no resolution before it; restarts open nothing', refused_then_accepted),
         ('A3 a general on the new core gets the alert through its journal', general_on_the_new_core),
         ('A4 the loop brake opens an incident; a person lifts it and it resolves', loop_brake)])
