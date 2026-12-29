#!/usr/bin/env python3
"""J16 (C2, C4, C8; F13, F14): first delivery. A test conversation enters
through DaimonApp with Telegram disabled, consults an arbiter, receives a
human correction while waiting, and delivers one complete answer at the
promised place; repeated with a lost acknowledgement (the arbiter's outcome
is lost with the Gateway process and recovered from the native record).

Only the consulted obligation waits for the arbiter (ADR 0007): the
correction is answered on its own while the arbiter works, and the one
answer at the first question's place integrates both the arbiter's return
and the correction (the return carries it as context).

Regression (found by M4 under parallel load): when the arbiter returns
before the consulting turn ends, that turn's interim text must not answer
the first question; it is answered once."""
import concurrent.futures

from harness import Entry, answers, binaries, run

ENTRY, ADAPTER = binaries()


def first_delivery(restart, owner_slow=None, profile='journey'):
    e = Entry(ENTRY, ADAPTER, telegram=False, profile=profile)
    try:
        slow = 1500 if restart else 800
        owner = f',slow={owner_slow}' if owner_slow else ''
        e.web_send('app', f'Is this split fair? [fixture:arbiter=arbiter,consulted_slow={slow}{owner}]', 'q1')
        e.wait('consultation opened', lambda o: o['consultations'])
        e.web_send('app', 'Correction: the split is 60/40', 'q2')
        # An unrelated private message during the same wait (review M2-r3).
        e.web_send('app', 'Private aside: my salary is 7k', 'p1', audience='300')
        if restart:
            # The correction and the aside are answered on their own (ADR
            # 0007); the restart hits the arbiter's turn, not a message still
            # in flight (which could rightly end uncertain, C4). Reconciles
            # 6f20af95 on feat/m3-adapters.
            e.wait('correction and aside answered', lambda o: all((e.web_original(o, q) or {}).get('outcome') == 'settled' for q in ('q2', 'p1')), timeout=25)
            # Settled comes before shown: a kill in between leaves that delivery
            # uncertain, and it is never sent again (C4).
            e.wait('correction and aside shown', lambda o: all(any(m['kind'] == 'answer' and e.web_original(o, q)['id'] in m['covers'] for m in e.web_messages('app')) for q in ('q2', 'p1')))
            e.wait('arbiter working', lambda o: any(t['conversation'] == 'arbiter' and t['state'] in ('running', 'finished') for t in o['turns']))
            e.kill()
            e.start()
        obs = e.wait('answered', lambda o: all((e.web_original(o, q) or {}).get('outcome') == 'settled' for q in ('q1', 'q2', 'p1')), timeout=25)
        q1, q2 = e.web_original(obs, 'q1'), e.web_original(obs, 'q2')
        assert q1['answers'] == 1, f'q1 answered {q1["answers"]} times'
        assert q2['answers'] == 1, f'q2 answered {q2["answers"]} times'
        e.wait('visible', lambda o: any(m['kind'] == 'answer' and q1['id'] in m['covers'] for m in e.web_messages('app')))
        shown = [m for m in e.web_messages('app') if m['kind'] == 'answer' and q1['id'] in m['covers']]
        assert len({m['delivery'] for m in shown}) == 1, f'{len(shown)} answers shown for q1'
        final = shown[0]
        assert final['reply_to'] == 'q1', f'answered at {final["reply_to"]}, promised q1'
        assert 'conversation:arbiter' in final['text'], f'the arbiter answer is missing: {final["text"]}'
        assert '60/40' in final['text'], f'the answer at q1 ignores the correction: {final["text"]}'
        assert any(m['kind'] == 'answer' and q2['id'] in m['covers'] for m in e.web_messages('app')), 'the correction got no answer'
        # The private aside stays out of the public return and the answer at q1.
        p1 = e.web_original(obs, 'p1')
        assert p1['answers'] == 1
        assert 'salary' not in final['text'], f'a private message reached the public answer: {final["text"]}'
        returns = [o for o in obs['originals'] if o['author'] == {'kind': 'conversation', 'id': 'arbiter'}]
        assert returns and not any('salary' in o['text'] for o in returns), 'a private message entered the return'
        assert not any('salary' in d['text'] and d['audience'] == {'kind': 'everyone'} for d in obs['deliveries']), 'a private message was shown to everyone'
        arbiter_turns = [t for t in obs['turns'] if t['conversation'] == 'arbiter']
        assert len(arbiter_turns) == 1, f'arbiter answered {len(arbiter_turns)} times'
        assert e.received(q1['id']) == 1 and e.received(q2['id']) == 1
    finally:
        e.close()


def under_parallel_load():
    """Eight restart runs at once: the timing that answered q1 twice."""
    with concurrent.futures.ThreadPoolExecutor(max_workers=8) as pool:
        jobs = [pool.submit(first_delivery, True, 900 if i % 2 else None) for i in range(8)]
        for job in jobs:
            job.result()


run([
    ('J16 first delivery through DaimonApp, Telegram disabled', lambda: first_delivery(False)),
    ('J16 first delivery with a lost acknowledgement (restart)', lambda: first_delivery(True)),
    ('J16 the arbiter returns before the consulting turn ends (return steered)', lambda: first_delivery(False, owner_slow=1500)),
    ('J16 the arbiter returns before the consulting turn ends (no steer)', lambda: first_delivery(False, owner_slow=1500, profile='controller')),
    ('J16 restart case under parallel load (regression)', under_parallel_load),
])
