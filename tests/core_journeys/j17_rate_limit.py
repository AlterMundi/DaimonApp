#!/usr/bin/env python3
"""J17 (F15; review of #1579): a rate limit from the surface stops every
writer of the account. A reaction in one chat is answered 429 with
retry_after while final replies are pending in two chats: nothing is
written to any chat until it lifts, then a final reply goes first, and the
refused reaction is not lost (it is written once the limit lifts). A draft
refused for good (400) is retired: tried once, and the reply is not held
behind retries of it. A private chat gets no draft at all (#1601)."""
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

        def rewritten():
            with e.bot.lock:
                reactions = [w for w in e.bot.writes if w['x_method'] == 'setMessageReaction']
            refused = {w['original'] for w in reactions if w['x_limited']}
            return any(w['original'] in refused for w in reactions if not w['x_limited'])
        # It follows the replies by some milliseconds: both can be visible
        # before it is written.
        e.wait('the refused reaction written again', lambda o: rewritten())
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


def a_refused_draft_is_retired():
    """A draft the surface refuses for good (400) is tried once, never again
    while it is the latest, and the final reply takes the next free write of
    the chat. When that write is free is the pace's to say
    (daimon-test-entry, `a_reply_waits_one_interval_after_a_draft`): here the
    time between both is mostly the turn's own."""
    convs = [{'id': 'topic', 'harness': 'reference', 'telegram': list(A)}]
    e = Entry(ENTRY, ADAPTER, profile='one-audience', conversations=convs, pacing_ms=1000)
    try:
        e.wait('session open', lambda o: all(c['native_session'] for c in o['conversations']))
        e.bot.refuse_when = lambda method, body: 400 if method == 'sendMessageDraft' else None
        u, _ = e.bot.send(*A, 'a question [fixture:draft=Working on it,slow=1500]')
        e.wait('answered', lambda o: (e.telegram_original(o, u) or {}).get('outcome') == 'settled', timeout=20)
        e.wait('reply visible', lambda o: any(m.get('x_kind') == 'answer' for m in e.bot.sent))
        with e.bot.lock:
            writes = list(e.bot.writes)
        drafts = [w for w in writes if w['x_method'] == 'sendMessageDraft']
        assert len(drafts) == 1 and drafts[0]['x_refused'] == 400, [(w['text'], w['x_refused']) for w in drafts]
        paced = [(w['x_method'], w.get('x_kind')) for w in writes if w['x_method'] in ('sendMessage', 'sendMessageDraft')]
        assert paced[:2] == [('sendMessageDraft', None), ('sendMessage', 'answer')], paced
    finally:
        e.close()


def a_private_chat_gets_no_draft():
    """The same turn in a group and in a private chat: the group's draft is
    written, none is tried in the private chat, and each gets its answer once."""
    private = (100, 7)
    convs = [{'id': 'topic', 'harness': 'reference', 'telegram': list(A)},
             {'id': 'private', 'harness': 'reference', 'telegram': list(private)}]
    e = Entry(ENTRY, ADAPTER, profile='one-audience', conversations=convs, pacing_ms=1000)
    try:
        e.wait('sessions open', lambda o: all(c['native_session'] for c in o['conversations']))
        asked = [e.bot.send(*at, 'a question [fixture:draft=Working on it,slow=1500]')[0] for at in (A, private)]
        e.wait('both answered', lambda o: all((e.telegram_original(o, u) or {}).get('outcome') == 'settled' for u in asked),
               timeout=20)

        def written(method, kind=None):
            with e.bot.lock:
                return sorted(int(w['chat_id']) for w in e.bot.writes
                              if w['x_method'] == method and kind in (None, w.get('x_kind')))
        e.wait('both replies visible', lambda o: len(written('sendMessage', 'answer')) >= 2)
        assert written('sendMessage', 'answer') == [A[0], private[0]], written('sendMessage', 'answer')
        assert written('sendMessageDraft') == [A[0]], written('sendMessageDraft')
    finally:
        e.close()


run([('J17 a 429 stops every writer; the final reply goes first when it lifts', rate_limit_stops_every_writer),
     ('J17 a draft refused for good is tried once; the reply takes the next free write', a_refused_draft_is_retired),
     ('J17 a private chat gets no draft, and its answer once', a_private_chat_gets_no_draft)])
