#!/usr/bin/env python3
"""The one session-change path a renewal and a harness switch share (review
of #1872, conditions 3 and 4), through the test entry's renewal.

C1. an active goal is carried across a renewal: the previous worker's stop
    hook went with it (it would ask only much later here), so the core takes
    the goal up in the new session, at the new revision, without a human
    message. Before, the goal sat at the new revision with nothing to
    continue it.
C2. the previous worker's end is confirmed before the new session opens:
    when its end is not observed (a failed wait, injected), the renewal is
    refused, says so, and changes nothing; once that worker is reaped, the
    renewal goes and the conversation is served in the new session.
"""
import os
import pathlib
import time

from harness import TOPIC, Entry, binaries, run

ENTRY, ADAPTER = binaries()
REASON = 'the provider refuses the thread'


def topic(obs):
    return next(c for c in obs['conversations'] if c['id'] == 'topic')


def goal_carried_across_a_renewal():
    e = Entry(ENTRY, ADAPTER)
    try:
        u1, _ = e.bot.send(*TOPIC, 'Go [fixture:goal=Keep going,hook_delay=600000]')
        e.wait_outcome(lambda o: e.telegram_original(o, u1), 'settled')
        e.wait('the goal', lambda o: (o['goals'] or [{}])[0].get('status') == 'active')
        old = topic(e.observe())
        r = e.control('topic', 'renew_session', reason=REASON)
        assert r.get('ok') is True, r
        obs = e.observe()
        new = topic(obs)
        assert new['session'] != old['session'] and new['revision'] == old['revision'] + 1, new
        goal = obs['goals'][0]
        assert goal['status'] == 'active' and goal['session'] == new['session'], goal
        # Nobody writes: the goal goes on in the new session.
        obs = e.wait('the goal continued in the new session', lambda o: any(
            t['continuation'] and t['session'] == new['session'] and t['state'] != 'withdrawn'
            for t in o['turns']))
        assert not any(t['continuation'] and t['session'] == old['session'] for t in obs['turns']), \
            'a continuation in the archived session'
    finally:
        e.close()


def renewal_waits_for_the_previous_worker_to_end():
    marker = pathlib.Path(os.environ.get('TMPDIR', '/tmp')) / f'end-unobserved-{os.getpid()}'
    os.environ['DAIMON_TEST_END_UNOBSERVED'] = str(marker)
    try:
        e = Entry(ENTRY, ADAPTER)
    finally:
        del os.environ['DAIMON_TEST_END_UNOBSERVED']
    try:
        u1, _ = e.bot.send(*TOPIC, 'Before [fixture:reply=First]')
        e.wait_outcome(lambda o: e.telegram_original(o, u1), 'settled')
        old = topic(e.observe())
        marker.write_text('40')
        r = e.control('topic', 'renew_session', reason=REASON)
        assert r.get('status') == 400 and 'not observed' in r.get('error', ''), r
        assert not marker.exists(), 'the injection was not taken'
        now = topic(e.observe())
        assert (now['session'], now['revision']) == (old['session'], old['revision']), now
        # Accounted for until it is reaped; then the renewal goes.
        deadline = time.time() + 20
        while True:
            r = e.control('topic', 'renew_session', reason=REASON)
            if r.get('ok') is True:
                break
            assert r.get('status') == 400 and 'nothing was renewed' in r.get('error', ''), r
            assert time.time() < deadline, r
            time.sleep(0.2)
        new = topic(e.observe())
        assert new['session'] != old['session'] and new['revision'] == old['revision'] + 1, new
        u2, _ = e.bot.send(*TOPIC, 'After [fixture:reply=Second]')
        obs = e.wait_outcome(lambda o: e.telegram_original(o, u2), 'settled')
        served = [t for t in obs['turns'] if e.telegram_original(obs, u2)['id'] in t['originals']]
        assert served and all(t['session'] == new['session'] for t in served), served
    finally:
        marker.unlink(missing_ok=True)
        e.close()


run([
    ('C1 an active goal is carried across a renewal and goes on there', goal_carried_across_a_renewal),
    ('C2 a renewal waits for the previous worker to be seen to end, failing closed',
     renewal_waits_for_the_previous_worker_to_end),
])
