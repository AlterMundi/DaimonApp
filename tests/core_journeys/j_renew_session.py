#!/usr/bin/env python3
"""A session renewal on the same harness: the way out of a native thread the
provider no longer takes. Refused while a turn runs; once the conversation is
at rest a new native session is opened at a new revision with the continuity
seed, the old one is archived (it receives nothing more), the human is told,
and the conversation continues there, also after a restart."""
from harness import TOPIC, Entry, binaries, check_j1_invariants, run

ENTRY, ADAPTER = binaries()


def topic(obs):
    return next(c for c in obs['conversations'] if c['id'] == 'topic')


def native_of(e, original):
    return [r for r in e.native_records() if any(h['original'] == original for h in r['history'])]


def renewal_continues_in_a_new_seeded_native_session():
    e = Entry(ENTRY, ADAPTER)
    try:
        u1, _ = e.bot.send(*TOPIC, 'Before the renewal')
        obs = e.wait_outcome(lambda o: e.telegram_original(o, u1), 'settled')
        before = native_of(e, e.telegram_original(obs, u1)['id'])
        assert len(before) == 1, before
        old_native, old_session = before[0]['id'], topic(obs)['session']
        # Never beside a running turn.
        u2, _ = e.bot.send(*TOPIC, 'Long work [fixture:hold]')
        e.wait('running', lambda o: any(t['state'] == 'running' and t['conversation'] == 'topic' for t in o['turns']))
        r = e.control('topic', 'renew_session', reason='the provider refuses the thread')
        assert r.get('status') == 400 and 'running turn' in r.get('error', ''), r
        assert topic(e.observe())['session'] == old_session
        e.bot.send(*TOPIC, '/stop')
        e.wait_outcome(lambda o: e.telegram_original(o, u2), 'interrupted')
        e.wait('stop confirmed', lambda o: topic(o)['stop_state'] == 'stopped')
        r = e.control('topic', 'renew_session', reason='the provider refuses the thread')
        assert r.get('ok') is True, r
        obs = e.observe()
        assert topic(obs)['session'] != old_session and topic(obs)['revision'] == 2, topic(obs)
        assert topic(obs)['harness'] == 'reference', topic(obs)
        e.bot.send(*TOPIC, '/resume')
        u3, _ = e.bot.send(*TOPIC, 'After the renewal')
        obs = e.wait_outcome(lambda o: e.telegram_original(o, u3), 'settled')
        after = native_of(e, e.telegram_original(obs, u3)['id'])
        assert len(after) == 1 and after[0]['id'] != old_native, after
        assert after[0]['seed'] == (f'Continuity seed: this conversation continues from native session {old_native}'
                                    ' of reference (archived read-only). What was said there is read with the `history` tool of the daimon server, when earlier work of this conversation is needed.'), after[0]['seed']
        e.wait('the human is told', lambda o: any(m['text'].startswith('Session renewed') and
                                                 m['text'].endswith('the provider refuses the thread')
                                                 for m in e.bot.messages(*TOPIC)))
        # A restart resumes the renewed session, never the archived one.
        renewed = topic(obs)['session']
        e.restart()
        u4, _ = e.bot.send(*TOPIC, 'After the restart')
        obs = e.wait_outcome(lambda o: e.telegram_original(o, u4), 'settled')
        assert topic(obs)['session'] == renewed
        later = native_of(e, e.telegram_original(obs, u4)['id'])
        assert [r['id'] for r in later] == [after[0]['id']], later
        old = next(r for r in e.native_records() if r['id'] == old_native)
        new_originals = {e.telegram_original(obs, u)['id'] for u in (u3, u4)}
        assert not any(h['original'] in new_originals for h in old['history']), 'the archived session received more'
        check_j1_invariants(e, obs)
    finally:
        e.close()


run([
    ('renewal_continues_in_a_new_seeded_native_session', renewal_continues_in_a_new_seeded_native_session),
])
