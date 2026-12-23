#!/usr/bin/env python3
"""J4 (C2, C4; F14): an answer reaches the original it was promised to, on
that original's surface, after a continuation, a consultation or a late
packet; one owner answers it exactly once; a result covering originals with
different audiences shows each audience only its authorized part; an
arbiter stays limited to one answer. The return arrives after the initial
turn closed. (Both directions between two production harnesses run on the
real adapters in M3; here both sides are the reference adapter.)"""
import time

from harness import TOPIC, Entry, answers, binaries, check_j1_invariants, run

ENTRY, ADAPTER = binaries()


def consultation_return_after_turn_closed():
    e = Entry(ENTRY, ADAPTER)
    try:
        u, mid = e.bot.send(*TOPIC, 'Please check with the other topic [fixture:consult=other,consulted_slow=600]')
        obs = e.wait('initial turn closed with the consultation open', lambda o: any(
            c['state']['state'] == 'open' for c in o['consultations']) and any(
            t['state'] == 'finished' and (e.telegram_original(o, u) or {}).get('id') in t['originals'] for t in o['turns']))
        obs = e.wait_outcome(lambda o: e.telegram_original(o, u), 'settled')
        o = e.telegram_original(obs, u)
        cons = obs['consultations'][0]
        assert cons['original'] == o['id'] and cons['from'] == 'topic' and cons['to'] == 'other'
        # A plain answer is delivered; only a report closes the commission.
        assert cons['state']['state'] == 'open' and len(cons['commission']['returns']) == 1, cons
        assert o['answers'] == 1
        final = answers(obs, o['id'])
        assert final and all(d['destination']['surface'] == 'telegram' and d['destination']['message'] == str(mid) for d in final), 'not at the promised place'
        assert answers(obs, o['id'], 'progress'), 'the interim text is not marked progress'
        e.wait('final visible', lambda x: any(m.get('x_delivery') == final[0]['id'] for m in e.bot.messages(*TOPIC)))
        visible = [m for m in e.bot.messages(*TOPIC) if m.get('x_kind') == 'answer' and o['id'] in m.get('x_covers', [])]
        assert len(visible) == 1, f'{len(visible)} answers shown'
        assert visible[0]['reply_parameters']['message_id'] == mid
        # No answer leaked into the consulted topic's human surface.
        assert not any('Please check' in m['text'] for m in e.bot.messages(-1001, 8))
        check_j1_invariants(e, obs)
    finally:
        e.close()


def each_surface_and_audience():
    e = Entry(ENTRY, ADAPTER, profile='controller')
    try:
        u0, _ = e.bot.send(*TOPIC, 'Busy [fixture:slow=800]')
        e.wait('busy', lambda o: any(t['state'] == 'running' for t in o['turns']))
        u1, _ = e.bot.send(*TOPIC, 'From Telegram [fixture:private=200]')
        w1 = e.web_send('topic', 'From the web, privately [fixture:private=200]', 'web-1', audience='200')
        obs = e.wait('settled', lambda o: all((e.telegram_original(o, u) or {}).get('outcome') == 'settled' for u in (u0, u1))
                     and (e.web_original(o, 'web-1') or {}).get('outcome') == 'settled')
        tg = e.telegram_original(obs, u1)
        web = e.web_original(obs, 'web-1')
        assert tg['answers'] == 1 and web['answers'] == 1
        assert all(d['destination']['surface'] == 'telegram' for d in answers(obs, tg['id']))
        assert all(d['destination']['surface'] == 'web' for d in answers(obs, web['id']))
        # Every part, not the first one: the private note is shown after it.
        parts = len(answers(obs, web['id']))
        e.wait('web answer, every part', lambda _: sum(web['id'] in m['covers'] for m in e.web_messages('topic')) >= parts)
        web_texts = [m['text'] for m in e.web_messages('topic') if web['id'] in m['covers']]
        tg_texts = [m['text'] for m in e.bot.messages(*TOPIC) if tg['id'] in m.get('x_covers', [])]
        assert any('Private note for 200' in t for t in web_texts), web_texts
        assert not any('Private note' in t for t in tg_texts), 'a private part reached everyone'
        check_j1_invariants(e, obs)
    finally:
        e.close()


def arbiter_answers_once():
    e = Entry(ENTRY, ADAPTER)
    try:
        u, _ = e.bot.send(*TOPIC, 'Is this fair? [fixture:arbiter=arbiter]')
        obs = e.wait_outcome(lambda o: e.telegram_original(o, u), 'settled')
        arbiter_turns = [t for t in obs['turns'] if t['conversation'] == 'arbiter']
        assert len(arbiter_turns) == 1, f'arbiter ran {len(arbiter_turns)} turns'
        # The arbiter cannot set a goal or forward.
        reply = e.controller('arbiter', {'op': 'goal_set', 'objective': 'no'})
        assert reply.get('reply') == 'refused', reply
        assert e.telegram_original(obs, u)['answers'] == 1
    finally:
        e.close()


def late_packet_of_web_originals():
    e = Entry(ENTRY, ADAPTER, telegram=False, profile='minimal')
    try:
        e.web_send('app', 'Busy [fixture:slow=700]', 'w0')
        e.wait('busy', lambda o: any(t['state'] == 'running' for t in o['turns']))
        for i in range(1, 4):
            e.web_send('app', f'Late web message {i}', f'w{i}')
        obs = e.wait('all web originals settled', lambda o: all((e.web_original(o, f'w{i}') or {}).get('outcome') == 'settled' for i in range(4)))
        e.wait('web answers', lambda o: all(any(e.web_original(o, f'w{i}')['id'] in m['covers'] and m['kind'] == 'answer' for m in e.web_messages('app')) for i in range(4)))
        for i in range(4):
            o = e.web_original(obs, f'w{i}')
            assert o['answers'] == 1, (i, o['answers'])
            shown = [m for m in e.web_messages('app') if o['id'] in m['covers'] and m['kind'] == 'answer']
            assert len({m['delivery'] for m in shown}) >= 1 and all(m['conversation'] == 'app' for m in shown)
        time.sleep(0.3)
    finally:
        e.close()


def private_consultation_and_missing_audience():
    """Review M2-3: a private consultation with mixed audiences, and a
    recipient for whom no part exists. What reaches each surface, and which
    obligation stays open."""
    e = Entry(ENTRY, ADAPTER)
    try:
        e.web_send('topic', 'Ask privately [fixture:consult=other,consulted_private=200]', 'w200', audience='200')
        e.wait_outcome(lambda o: e.web_original(o, 'w200'), 'settled')
        u, _ = e.bot.send(*TOPIC, 'Ask publicly [fixture:consult=other,consulted_private=200]')
        e.wait_outcome(lambda o: e.telegram_original(o, u), 'settled')
        e.web_send('topic', 'Answer only someone else [fixture:private_only=200]', 'w300', audience='300')
        obs = e.wait_outcome(lambda o: e.web_original(o, 'w300'), 'unanswered')
        w200, w300, tg = e.web_original(obs, 'w200'), e.web_original(obs, 'w300'), e.telegram_original(obs, u)
        e.wait('web answers', lambda o: any(w200['id'] in m['covers'] and m['kind'] == 'answer' for m in e.web_messages('topic'))
               and any(w300['id'] in m['covers'] and m['kind'] == 'notice' for m in e.web_messages('topic')))
        web = e.web_messages('topic')
        private_answer = [m['text'] for m in web if w200['id'] in m['covers'] and m['kind'] == 'answer']
        assert any('Private note for 200' in t for t in private_answer), private_answer
        e.wait('telegram answer', lambda o: any(tg['id'] in m.get('x_covers', []) and m['x_kind'] == 'answer' for m in e.bot.messages(*TOPIC)))
        public_answer = [m['text'] for m in e.bot.messages(*TOPIC) if tg['id'] in m.get('x_covers', []) and m['x_kind'] == 'answer']
        assert public_answer and not any('Private note' in t for t in public_answer), public_answer
        assert any('withheld' in t for t in public_answer), public_answer
        # Nobody else saw the part restricted to 200 that w300 produced.
        assert not any('Answer only someone else' in m['text'] for m in e.bot.messages(*TOPIC))
        assert not any(w300['id'] in m['covers'] and m['kind'] == 'answer' for m in web), 'w300 got a part not authorized for it'
        assert w300['answers'] == 0 and w300['obligation']['state']['state'] == 'open', w300['obligation']
        assert w200['answers'] == 1 and tg['answers'] == 1
    finally:
        e.close()


def pending_consultation_does_not_block():
    """Review M2-5: with a consultation still pending, another human original
    progresses, a correction is incorporated into the work running then,
    and the late return answers the consulted original once, at its place."""
    e = Entry(ENTRY, ADAPTER)
    try:
        u1, m1 = e.bot.send(*TOPIC, 'Ask the arbiter [fixture:arbiter=arbiter,consulted_slow=2000]')
        e.wait('consultation open', lambda o: any(c['state']['state'] == 'open' for c in o['consultations']))
        e.wait('consulting turn closed', lambda o: not any(t['state'] == 'running' and t['conversation'] == 'topic' for t in o['turns']))
        u2, _ = e.bot.send(*TOPIC, 'Another subject [fixture:slow=700]')
        e.wait('other subject running', lambda o: any(t['state'] == 'running' and (e.telegram_original(o, u2) or {}).get('id') in t['originals'] for t in o['turns']))
        u3, _ = e.bot.send(*TOPIC, 'Correction for the running work')
        obs = e.wait('both settled while pending', lambda o: all((e.telegram_original(o, u) or {}).get('outcome') == 'settled' for u in (u2, u3)))
        assert any(c['state']['state'] == 'open' for c in obs['consultations']), 'the arbiter returned first; the case proved nothing'
        o3 = e.telegram_original(obs, u3)
        assert o3['attempts'][0]['via'] == 'steer' and o3['attempts'][0]['state'] == 'incorporated', o3['attempts']
        assert e.telegram_original(obs, u1)['outcome'] == 'in_flight'
        obs = e.wait_outcome(lambda o: e.telegram_original(o, u1), 'settled', timeout=20)
        o1 = e.telegram_original(obs, u1)
        assert o1['answers'] == 1
        final = answers(obs, o1['id'])
        assert final and all(d['destination']['message'] == str(m1) for d in final), 'not at the promised place'
        assert all(e.telegram_original(obs, u)['answers'] == 1 for u in (u2, u3))
        check_j1_invariants(e, obs)
    finally:
        e.close()


run([
    ('J4 a pending consultation does not block other originals', pending_consultation_does_not_block),
    ('J4 private consultation with mixed audiences; a recipient with no part', private_consultation_and_missing_audience),
    ('J4 consultation return after the initial turn closed', consultation_return_after_turn_closed),
    ('J4 each surface and audience', each_surface_and_audience),
    ('J4 arbiter limited to one answer', arbiter_answers_once),
    ('J4 F14(b) late packet of web-only originals', late_packet_of_web_originals),
])
