#!/usr/bin/env python3
"""Controlled session renewal (#1822), through the test entry and the
reference adapter's fixture harness, which reports health signals on a
directive: a renewal is warned once before it comes (to the human and inside
the conversation's next turn), becomes due at its threshold, never runs
during a turn, runs a handover turn at the next rest and renews the session
from it; a provider that refuses the whole thread falls back to the core's
seed and its refused message goes on in the new session, while one refused
three times stays held for the human until `/dismiss` lets it go; the
human's `/renew` and `/renew later` take the same path."""
from harness import TOPIC, Entry, binaries, check_j1_invariants, run

ENTRY, ADAPTER = binaries()

# A session renews after one served turn here: the journeys are short.
CORE = {'turn_deadline_ms': 4000, 'interrupt_grace_ms': 500, 'retry_backoff_ms': 400,
        'renewal': {'*': {'min_turns': 1}}}


def topic(obs):
    return next(c for c in obs['conversations'] if c['id'] == 'topic')


def seen(e, start):
    return [m['text'] for m in e.bot.messages(*TOPIC) if m['text'].startswith(start)]


def settled(e, text):
    u, _ = e.bot.send(*TOPIC, text)
    return u, e.wait_outcome(lambda o: e.telegram_original(o, u), 'settled')


def native_of(e, original):
    return [r for r in e.native_records() if any(h['original'] == original for h in r['history'])]


def renewal_is_warned_then_runs_at_rest_from_the_handover():
    e = Entry(ENTRY, ADAPTER, core=CORE)
    try:
        u1, obs = settled(e, 'First [fixture:compactions=2]')
        old_session = topic(obs)['session']
        e.wait('the warning', lambda o: seen(e, 'Session renewal coming'))
        assert topic(e.observe())['renewal_due'] is None
        # The conversation reads it in its next turn, once.
        u2, obs = settled(e, 'Second')
        given = [h['text'] for r in native_of(e, e.telegram_original(obs, u2)['id']) for h in r['history']
                 if h['original'] == e.telegram_original(obs, u2)['id']]
        assert any('[Gateway notice: a renewal of this native session is coming' in t for t in given), given
        # Due during a turn: nothing happens until it ends.
        u3, _ = e.bot.send(*TOPIC, 'Third [fixture:compactions=1,slow=1500]')
        e.wait('due while running', lambda o: topic(o)['renewal_due'] is not None
               and any(t['state'] == 'running' and t['conversation'] == 'topic' for t in o['turns']))
        obs = e.observe()
        assert topic(obs)['session'] == old_session
        assert not any(t['handover'] for t in obs['turns']), 'a handover beside a running turn'
        e.wait_outcome(lambda o: e.telegram_original(o, u3), 'settled')
        obs = e.wait('renewed', lambda o: topic(o)['revision'] == 2 and topic(o)['session_state'] == 'open', timeout=20)
        handover = [t for t in obs['turns'] if t['handover']]
        assert len(handover) == 1 and handover[0]['session'] == old_session, handover
        assert topic(obs)['renewal_due'] is None
        e.wait('told', lambda o: any('It starts from a handover the conversation wrote.' in t
                                     for t in seen(e, 'Session renewed')))
        assert len(seen(e, 'Session renewal coming')) == 1, 'warned more than once'
        assert not [m for m in e.bot.messages(*TOPIC) if 'core said' in m['text']], 'the handover was delivered'
        u4, obs = settled(e, 'Fourth')
        after = native_of(e, e.telegram_original(obs, u4)['id'])
        assert len(after) == 1, after
        seed = after[0]['seed']
        assert seed.startswith('Continuity seed: this conversation continues from native session'), seed
        assert '[Handover you wrote before the renewal]' in seed and '[Session renewal]' in seed, seed
        old = native_of(e, e.telegram_original(obs, u1)['id'])[0]
        assert old['id'] != after[0]['id']
        check_j1_invariants(e, obs)
    finally:
        e.close()


def a_refused_thread_falls_back_to_the_core_seed():
    e = Entry(ENTRY, ADAPTER, core=CORE)
    try:
        settled(e, 'First')
        # Every prompt of the thread is refused for its content from here
        # on; one message, retried, proves nothing of the thread.
        u2, _ = e.bot.send(*TOPIC, 'Second [fixture:refuse_thread]')
        e.wait_outcome(lambda o: e.telegram_original(o, u2), 'retained_unsent')
        # Its retries are refused too: held for the human after the third,
        # told the ways out (review r2 of #1838).
        e.wait('held', lambda o: any('/dismiss' in t for t in seen(e, 'Not started: the provider refused your message 3 times')))
        obs = e.idle(1)
        assert topic(obs)['revision'] == 1 and topic(obs)['renewal_due'] is None, topic(obs)
        # A second, different message refused too: the thread's.
        u3, _ = e.bot.send(*TOPIC, 'Third')
        obs = e.wait('renewed', lambda o: topic(o)['revision'] == 2, timeout=20)
        handover = [t for t in obs['turns'] if t['handover']]
        assert handover and handover[0]['result']['result'] == 'refused_before_work', handover
        e.wait('told', lambda o: any('No handover could be written' in t and 'refuses this native thread' in t
                                     for t in seen(e, 'Session renewed')))
        # The refused message goes on in the new session, seeded with the
        # core's record; the held one stays held (an automatic renewal).
        obs = e.wait_outcome(lambda o: e.telegram_original(o, u3), 'settled', timeout=20)
        held = e.telegram_original(obs, u2)
        assert held['outcome'] == 'unanswered' and held['held'], held
        after = native_of(e, e.telegram_original(obs, u3)['id'])
        new = [r for r in after if r['seed']]
        assert len(new) == 1 and 'No handover could be written' in new[0]['seed'], after
        assert '[Gateway record of this conversation]' in new[0]['seed'], new[0]['seed']
        assert not any(h['original'] == held['id'] for r in new for h in r['history']), new
        # The human lets it go: settled unsent, and told.
        e.bot.send(*TOPIC, '/dismiss')
        obs = e.wait_outcome(lambda o: e.telegram_original(o, u2), 'resolved')
        e.wait('dismissed', lambda o: seen(e, 'Dismissed: 1 message held'))
        check_j1_invariants(e, obs)
    finally:
        e.close()


def the_human_postpones_once_and_renews():
    e = Entry(ENTRY, ADAPTER, core=CORE)
    try:
        settled(e, 'First')
        e.bot.send(*TOPIC, '/renew later')
        e.wait('nothing to postpone', lambda o: any('no renewal is coming' in m['text'] for m in e.bot.messages(*TOPIC)))
        settled(e, 'Second [fixture:compactions=2]')
        e.wait('the warning', lambda o: seen(e, 'Session renewal coming'))
        e.bot.send(*TOPIC, '/renew later')
        e.wait('postponed', lambda o: seen(e, 'Session renewal postponed'))
        settled(e, 'Third [fixture:compactions=1]')
        obs = e.idle(1)
        assert topic(obs)['revision'] == 1 and topic(obs)['renewal_due'] is None, topic(obs)
        e.bot.send(*TOPIC, '/renew later')
        e.wait('once only', lambda o: any('postponed once already' in m['text'] for m in e.bot.messages(*TOPIC)))
        e.bot.send(*TOPIC, '/renew')
        obs = e.wait('renewed', lambda o: topic(o)['revision'] == 2, timeout=20)
        assert any(t['handover'] for t in obs['turns'])
        e.wait('told', lambda o: any(t.endswith('Reason: asked for') for t in seen(e, 'Session renewed')))
        u, obs = settled(e, 'After')
        check_j1_invariants(e, obs)
    finally:
        e.close()


run([
    ('renewal_is_warned_then_runs_at_rest_from_the_handover', renewal_is_warned_then_runs_at_rest_from_the_handover),
    ('a_refused_thread_falls_back_to_the_core_seed', a_refused_thread_falls_back_to_the_core_seed),
    ('the_human_postpones_once_and_renews', the_human_postpones_once_and_renews),
])
