#!/usr/bin/env python3
"""J17 (F15; review of #1579): a rate limit from the surface stops every
writer of the account. A reaction in one chat is answered 429 with
retry_after while final replies are pending in two chats: nothing is
written to any chat until it lifts, then a final reply goes first, and the
refused reaction is not lost (it is written once the limit lifts)."""
from harness import Entry, binaries, run

ENTRY, ADAPTER = binaries()
A, B = (-1001, 7), (-2002, 9)


def rate_limit_stops_every_writer():
    convs = [{'id': 'topic', 'harness': 'reference', 'telegram': list(A)},
             {'id': 'other', 'harness': 'reference', 'telegram': list(B)}]
    e = Entry(ENTRY, ADAPTER, conversations=convs)
    try:
        e.wait('sessions open', lambda o: all(c['native_session'] for c in o['conversations']))
        e.bot.retry_after = 2
        e.bot.limit_when = lambda method, body: method == 'setMessageReaction'
        ua, _ = e.bot.send(*A, 'first question [fixture:slow=500]')
        ub, _ = e.bot.send(*B, 'second question [fixture:slow=500]')
        e.wait('both answered', lambda o: all((e.telegram_original(o, u) or {}).get('outcome') == 'settled'
                                              for u in (ua, ub)), timeout=20)
        e.wait('both replies visible', lambda o: len([m for m in e.bot.sent if m.get('x_kind') == 'answer']) >= 2)
        with e.bot.lock:
            writes = list(e.bot.writes)
        limited = [w for w in writes if w['x_limited']]
        assert len(limited) == 1 and limited[0]['x_method'] == 'setMessageReaction', limited
        t = limited[0]['t']
        after = [w for w in writes if w['t'] > t]
        early = [w for w in after if w['t'] < t + e.bot.retry_after - 0.05]
        assert not early, f'{len(early)} writes during the rate limit: {[(w["x_method"], round(w["t"] - t, 3)) for w in early]}'
        assert after and after[0]['x_method'] == 'sendMessage', [(w['x_method'], round(w['t'] - t, 3)) for w in after]
        # The refused reaction was kept and written once the limit lifted.
        assert any(w['x_method'] == 'setMessageReaction' and w['original'] == limited[0]['original'] for w in after), \
            'the refused reaction was lost'
    finally:
        e.close()


run([('J17 a 429 stops every writer; the final reply goes first when it lifts', rate_limit_stops_every_writer)])
