#!/usr/bin/env python3
"""J2 (C4, C5; F1): under each fault J1 holds and the topic serves again.
Faults (M2 gate): worker_crash, gateway_restart, quota_refusal and the new
lost_outcome."""
import time

from harness import TOPIC, Entry, answers, binaries, check_j1_invariants, run

ENTRY, ADAPTER = binaries()


def serves_again(e, replay_allowed=()):
    u, _ = e.bot.send(*TOPIC, 'Are you back?')
    obs = e.wait_outcome(lambda o: e.telegram_original(o, u), 'settled')
    check_j1_invariants(e, obs, replay_allowed)
    return obs


def worker_crash():
    e = Entry(ENTRY, ADAPTER)
    try:
        # Before commit: proven not sent, answered once without help.
        u1, _ = e.bot.send(*TOPIC, 'First [fixture:crash_before_commit_once]')
        obs = e.wait_outcome(lambda o: e.telegram_original(o, u1), 'settled')
        o1 = e.telegram_original(obs, u1)
        assert o1['answers'] == 1 and e.received(o1['id']) == 1
        # After acceptance: uncertain, shown with a resolve action, never replayed.
        u2, _ = e.bot.send(*TOPIC, 'Second [fixture:crash_after_accept_once]')
        obs = e.wait_outcome(lambda o: e.telegram_original(o, u2), 'uncertain')
        o2 = e.telegram_original(obs, u2)
        e.wait('resolve notice visible', lambda o: any(o2['id'] in m['text'] for m in e.bot.messages(*TOPIC)))
        time.sleep(0.5)
        assert e.received(o2['id']) == 1, 'replayed after the crash'
        e.bot.send(*TOPIC, f'/resolve {o2["id"]} settled')
        e.wait_outcome(lambda o: e.telegram_original(o, u2), 'resolved')
        serves_again(e)
    finally:
        e.close()


def gateway_restart():
    e = Entry(ENTRY, ADAPTER)
    try:
        u, _ = e.bot.send(*TOPIC, 'Slow work [fixture:slow=1500]')
        e.wait('turn running', lambda o: any(t['state'] == 'running' for t in o['turns']))
        e.kill()
        e.start()
        obs = e.wait_outcome(lambda o: e.telegram_original(o, u), 'settled')
        o = e.telegram_original(obs, u)
        assert o['answers'] == 1 and e.received(o['id']) == 1
        e.wait('answer visible', lambda x: all(d['state']['state'] == 'published' for d in answers(x, o['id'])))
        assert len([m for m in e.bot.messages(*TOPIC) if 'Slow work' in m['text']]) == 1
        serves_again(e)
    finally:
        e.close()


def quota_refusal():
    e = Entry(ENTRY, ADAPTER)
    try:
        before = {c['id']: (c['harness'], c['revision'], c['session']) for c in e.observe()['conversations']}
        u, _ = e.bot.send(*TOPIC, 'Needs quota [fixture:quota_once]')
        e.wait_outcome(lambda o: e.telegram_original(o, u), 'retained_unsent')
        e.wait('quota notice visible', lambda o: any('quota' in m['text'] for m in e.bot.messages(*TOPIC)))
        obs = e.wait_outcome(lambda o: e.telegram_original(o, u), 'settled')
        after = {c['id']: (c['harness'], c['revision'], c['session']) for c in obs['conversations']}
        assert before == after, 'the provider or session changed'
        o = e.telegram_original(obs, u)
        assert o['answers'] == 1 and e.received(o['id']) == 1
        serves_again(e)
    finally:
        e.close()


def lost_outcome():
    e = Entry(ENTRY, ADAPTER, core={'turn_deadline_ms': 1200, 'interrupt_grace_ms': 400, 'retry_backoff_ms': 400})
    try:
        u, _ = e.bot.send(*TOPIC, 'Outcome will be lost [fixture:lost_outcome_once]')
        obs = e.wait_outcome(lambda o: e.telegram_original(o, u), 'uncertain')
        o = e.telegram_original(obs, u)
        e.wait('resolve notice visible', lambda x: any(o['id'] in m['text'] for m in e.bot.messages(*TOPIC)))
        held, _ = e.bot.send(*TOPIC, 'While uncertain')
        time.sleep(0.8)
        obs = e.observe()
        assert e.received(o['id']) == 1, 'replayed automatically'
        assert e.telegram_original(obs, held)['outcome'] == 'queued', 'the fenced session served'
        # The human decides to send it again.
        e.bot.send(*TOPIC, f'/resolve {o["id"]} again')
        obs = e.wait('both settled', lambda x: all((e.telegram_original(x, k) or {}).get('outcome') == 'settled' for k in (u, held)))
        assert e.telegram_original(obs, u)['answers'] == 1
        serves_again(e, replay_allowed=(o['id'],))
    finally:
        e.close()


run([
    ('J2 worker_crash', worker_crash),
    ('J2 gateway_restart', gateway_restart),
    ('J2 quota_refusal', quota_refusal),
    ('J2 lost_outcome', lost_outcome),
])
