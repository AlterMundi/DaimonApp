#!/usr/bin/env python3
"""J16 (C2, C4, C8; F13, F14): first delivery. A test conversation enters
through DaimonApp with Telegram disabled, consults an arbiter, receives a
human correction while waiting, and delivers one complete answer at the
promised place; repeated with a lost acknowledgement (the arbiter's outcome
is lost with the Gateway process and recovered from the native record)."""
from harness import Entry, answers, binaries, run

ENTRY, ADAPTER = binaries()


def first_delivery(restart):
    e = Entry(ENTRY, ADAPTER, telegram=False)
    try:
        slow = 1500 if restart else 800
        e.web_send('app', f'Is this split fair? [fixture:arbiter=arbiter,consulted_slow={slow}]', 'q1')
        e.wait('consultation open', lambda o: any(c['state']['state'] == 'open' for c in o['consultations']))
        e.web_send('app', 'Correction: the split is 60/40', 'q2')
        if restart:
            e.wait('arbiter working', lambda o: any(t['conversation'] == 'arbiter' and t['state'] == 'running' for t in o['turns']))
            e.kill()
            e.start()
        obs = e.wait('answered', lambda o: all((e.web_original(o, q) or {}).get('outcome') == 'settled' for q in ('q1', 'q2')))
        q1, q2 = e.web_original(obs, 'q1'), e.web_original(obs, 'q2')
        assert q1['answers'] == 1 and q2['answers'] == 1
        final = answers(obs, q1['id'])
        assert len({d['turn'] for d in final}) == 1 and all(q2['id'] in d['covers'] for d in final), 'not one answer covering the correction'
        e.wait('visible', lambda o: any(m['kind'] == 'answer' and q1['id'] in m['covers'] for m in e.web_messages('app')))
        shown = [m for m in e.web_messages('app') if m['kind'] == 'answer']
        assert len(shown) == 1, f'{len(shown)} answers shown'
        assert shown[0]['reply_to'] == 'q1', f'answered at {shown[0]["reply_to"]}, promised q1'
        assert 'Correction: the split is 60/40' in shown[0]['text'], shown[0]['text']
        assert 'conversation:arbiter' in shown[0]['text'], 'the arbiter answer is missing'
        arbiter_turns = [t for t in obs['turns'] if t['conversation'] == 'arbiter']
        assert len(arbiter_turns) == 1, f'arbiter answered {len(arbiter_turns)} times'
        assert e.received(q1['id']) == 1 and e.received(q2['id']) == 1
    finally:
        e.close()


run([
    ('J16 first delivery through DaimonApp, Telegram disabled', lambda: first_delivery(False)),
    ('J16 first delivery with a lost acknowledgement (restart)', lambda: first_delivery(True)),
])
