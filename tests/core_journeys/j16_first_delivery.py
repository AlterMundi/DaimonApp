#!/usr/bin/env python3
"""J16 (C2, C4, C8; F13, F14): first delivery. A test conversation enters
through DaimonApp with Telegram disabled, consults an arbiter, receives a
human correction while waiting, and delivers one complete answer at the
promised place; repeated with a lost acknowledgement (the arbiter's outcome
is lost with the Gateway process and recovered from the native record).

Only the consulted obligation waits for the arbiter (review M2-5): the
correction is answered on its own while the arbiter works, and the late
return answers the first question once, at its place."""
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
            # The correction is answered on its own (ADR 0007); the restart
            # hits the arbiter's turn, not a correction still in flight (which
            # would rightly end uncertain, C4).
            e.wait('correction answered', lambda o: (e.web_original(o, 'q2') or {}).get('outcome') == 'settled')
            e.wait('arbiter working', lambda o: any(t['conversation'] == 'arbiter' and t['state'] == 'running' for t in o['turns']))
            e.kill()
            e.start()
        obs = e.wait('answered', lambda o: all((e.web_original(o, q) or {}).get('outcome') == 'settled' for q in ('q1', 'q2')))
        q1, q2 = e.web_original(obs, 'q1'), e.web_original(obs, 'q2')
        assert q1['answers'] == 1 and q2['answers'] == 1
        final = answers(obs, q1['id'])
        assert len({d['turn'] for d in final}) == 1, 'more than one answer to the consulted question'
        e.wait('visible', lambda o: any(m['kind'] == 'answer' and q1['id'] in m['covers'] for m in e.web_messages('app')))
        shown = [m for m in e.web_messages('app') if m['kind'] == 'answer' and q1['id'] in m['covers']]
        assert len({m['delivery'] for m in shown}) == 1, f'{len(shown)} answers shown for q1'
        assert shown[0]['reply_to'] == 'q1', f'answered at {shown[0]["reply_to"]}, promised q1'
        assert 'conversation:arbiter' in shown[0]['text'], 'the arbiter answer is missing'
        corrected = [m for m in e.web_messages('app') if m['kind'] == 'answer' and q2['id'] in m['covers']]
        assert corrected and corrected[0]['reply_to'] == 'q2', corrected
        assert 'Correction: the split is 60/40' in corrected[0]['text'], corrected[0]['text']
        arbiter_turns = [t for t in obs['turns'] if t['conversation'] == 'arbiter']
        assert len(arbiter_turns) == 1, f'arbiter answered {len(arbiter_turns)} times'
        assert e.received(q1['id']) == 1 and e.received(q2['id']) == 1
    finally:
        e.close()


run([
    ('J16 first delivery through DaimonApp, Telegram disabled', lambda: first_delivery(False)),
    ('J16 first delivery with a lost acknowledgement (restart)', lambda: first_delivery(True)),
])
