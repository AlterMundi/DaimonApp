#!/usr/bin/env python3
"""J1 (C4): every original is kept and answered once, and its complete reply
becomes visible; the native result and the delivery of each part are
observed separately; a lost acknowledgement of the last published part
leaves that delivery uncertain, not the turn, also across a restart."""
import time

from harness import TOPIC, Entry, answers, binaries, check_j1_invariants, run

ENTRY, ADAPTER = binaries()


def published(e, ids):
    def done(o):
        for u in ids:
            orig = e.telegram_original(o, u)
            if not orig or orig['outcome'] != 'settled':
                return False
            if not all(d['state']['state'] == 'published' for d in answers(o, orig['id'])):
                return False
        return True
    return e.wait('answers published', done)


def kept_and_answered_once():
    e = Entry(ENTRY, ADAPTER)
    try:
        ids = []
        for text in ('First question', 'Second question [fixture:parts=3]', 'Third question'):
            ids.append(e.bot.send(*TOPIC, text)[0])
            published(e, ids)
        obs = published(e, ids)
        check_j1_invariants(e, obs)
        shown = {m.get('x_delivery'): m for m in e.bot.messages(*TOPIC)}
        for u in ids:
            o = e.telegram_original(obs, u)
            for d in answers(obs, o['id']):
                assert d['id'] in shown, f'{d["id"]} not visible to the human'
                assert shown[d['id']]['text'] == d['text']
        three = [m for m in shown.values() if 'Second question' in m['text']]
        assert len(three) == 3, f'complete reply not visible: {len(three)} parts'
        assert any('I remember 2 earlier messages' in m['text'] for m in shown.values()), 'the reply does not remember earlier turns'
        assert e.bot.reactions, 'no acceptance status was shown'
    finally:
        e.close()


def lost_last_part_acknowledgement_with_restart():
    e = Entry(ENTRY, ADAPTER)
    try:
        e.bot.hold_when = lambda body: '(2/2)' in body.get('text', '')
        u, _ = e.bot.send(*TOPIC, 'Long answer please [fixture:parts=2]')
        e.wait('last part handed over', lambda o: any('(2/2)' in m['text'] for m in e.bot.sent))
        e.kill()             # the acknowledgement is lost with the process
        e.bot.release.set()
        e.start()
        obs = e.wait('last part uncertain', lambda o: any(d['state']['state'] == 'uncertain' for d in o['deliveries']))
        o = e.telegram_original(obs, u)
        turn = next(t for t in obs['turns'] if o['id'] in t['originals'])
        assert turn['result']['result'] == 'completed', f'the turn was relabeled: {turn["result"]}'
        assert o['outcome'] == 'settled', o['outcome']
        first = next(d for d in answers(obs, o['id']) if d['part'] == 0)
        assert first['state']['state'] == 'published'
        time.sleep(0.6)
        sent = [m for m in e.bot.sent if 'Long answer' in m['text']]
        assert len(sent) == 2, f'a part was published again: {len(sent)}'
        u2, _ = e.bot.send(*TOPIC, 'Still there?')
        obs = published(e, [u2])
        check_j1_invariants(e, obs)
    finally:
        e.close()


def lost_acknowledgement_without_restart():
    e = Entry(ENTRY, ADAPTER)
    try:
        e.bot.drop_when = lambda body: 'Ack will be lost' in body.get('text', '')
        u, _ = e.bot.send(*TOPIC, 'Ack will be lost')
        obs = e.wait('delivery uncertain', lambda o: any(d['state']['state'] == 'uncertain' for d in o['deliveries']))
        assert e.telegram_original(obs, u)['outcome'] == 'settled'
        u3, _ = e.bot.send(*TOPIC, 'Next one')
        obs = published(e, [u3])
        check_j1_invariants(e, obs)
        assert len([m for m in e.bot.sent if 'Ack will be lost' in m['text']]) == 1
    finally:
        e.close()


run([
    ('J1 every original kept, answered once, complete reply visible', kept_and_answered_once),
    ('J1 lost acknowledgement of the last part, then restart', lost_last_part_acknowledgement_with_restart),
    ('J1 lost acknowledgement while running', lost_acknowledgement_without_restart),
])
