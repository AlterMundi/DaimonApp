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
        assert cons['state']['state'] == 'returned'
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
        w1 = e.web_send('topic', 'From the web, privately', 'web-1', audience='200')
        obs = e.wait('settled', lambda o: all((e.telegram_original(o, u) or {}).get('outcome') == 'settled' for u in (u0, u1))
                     and (e.web_original(o, 'web-1') or {}).get('outcome') == 'settled')
        tg = e.telegram_original(obs, u1)
        web = e.web_original(obs, 'web-1')
        assert tg['answers'] == 1 and web['answers'] == 1
        assert all(d['destination']['surface'] == 'telegram' for d in answers(obs, tg['id']))
        assert all(d['destination']['surface'] == 'web' for d in answers(obs, web['id']))
        e.wait('web answer', lambda o: any(web['id'] in m['covers'] for m in e.web_messages('topic')))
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


run([
    ('J4 consultation return after the initial turn closed', consultation_return_after_turn_closed),
    ('J4 each surface and audience', each_surface_and_audience),
    ('J4 arbiter limited to one answer', arbiter_answers_once),
    ('J4 F14(b) late packet of web-only originals', late_packet_of_web_originals),
])
