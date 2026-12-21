#!/usr/bin/env python3
"""The general routes a human original to a topic, answered at its origin
(#1826): production entries (daimon-entry) on one engine flag store, the
reference adapter, the Telegram relay and a fake Bot API.

R1. new -> new: a human message in the general (Alpha) is routed to a topic
    of the new engine (Beta). Beta receives it once as the human's original
    (author, surface and origin carried), shows what was routed in its own
    topic and answers it there; the general's own answer stays in the
    general; the general is told once (its receipt) and Beta's answer is not
    sent to it.
R2. the target is down when the route is handed on: the route waits in its
    journal; started again, Beta answers it once.
R3. a message of the app routed by the general is answered in the app, at
    its origin (a Gateway answer for the app conversation), not on Telegram.
R4. new -> old: a target the old engine owns is asked through the old
    Gateway, by the thread its title named when the route was resolved, as a
    visible request standing on the human's message (its parent in the
    ledger is the message's Telegram update); the general is told.
R5. old -> new: the item the old Gateway journals for a human's Telegram
    message routed from its general (`new_core::telegram_route`) is answered
    by the new core in its own topic, as the human's.
R6. a route to the general itself, to a key of another chat, or to a
    registered topic of another chat the new engine owns (by title or key),
    is refused and told; nothing is journaled.

usage: j_routes.py <daimon-test-entry> <daimon-reference-adapter>
(daimon-entry and daimon-engine-flag are taken from beside them)
"""
import contextlib
import json
import pathlib
import sqlite3
import tempfile
import time

from harness import FakeBot, run
from j_direct import Node, flag_cli
from j_files import CHAT, wait


@contextlib.contextmanager
def pair(start_beta=True):
    tmp = tempfile.TemporaryDirectory(prefix='core-routes-')
    root, bot = pathlib.Path(tmp.name), FakeBot()
    flag = root / 'flag.sqlite'
    nodes = []
    try:
        nodes.append(Node(root / 'alpha', bot, flag, 8, 'Alpha'))
        nodes.append(Node(root / 'beta', bot, flag, 9, 'Beta'))
        if not start_beta:
            nodes[1].entry.kill()
            nodes[1].entry.wait(10)
        yield nodes[0], nodes[1], flag, bot
    finally:
        for n in nodes:
            n.close()
        bot.close()
        tmp.cleanup()


def rows(flag, sql, *args):
    with contextlib.closing(sqlite3.connect(flag, timeout=10)) as db:
        return db.execute(sql, args).fetchall()


def routes(node):
    return node.observe()['routes']


def routed_at(node):
    """The originals the conversation received as routed human messages."""
    return [o for o in node.observe()['originals']
            if o['author']['kind'] == 'human' and '[Routed here by #' in o['text']]


def told(node, needle):
    return [o['text'] for o in node.observe()['originals']
            if o['author']['kind'] == 'core' and needle in o['text']]


def sent(bot, thread, needle):
    with bot.lock:
        return [m for m in bot.sent if m.get('message_thread_id') == thread and needle in m.get('text', '')]


def new_to_new():
    with pair() as (alpha, beta, flag, bot):
        alpha.say('Open the room for the sabios [fixture:route=Beta]')
        [o] = wait('the original at Beta', lambda: routed_at(beta), 30)
        assert (o['author'], o['surface']) == ({'kind': 'human', 'id': '100'}, 'telegram'), o
        assert '[Routed here by #Alpha (%s:8)' % CHAT in o['text'], o['text']
        assert 'Open the room for the sabios' in o['text'], o['text']
        assert '[Note from #Alpha, not the human\'s words: Routed by the fixture]' in o['text'], o['text']
        # Beta shows what was routed in its topic, then answers it there.
        wait('the routed post in Beta', lambda: sent(bot, 9, '→ Routed from #Alpha'), 30)
        wait("Beta's answer in its own topic", lambda: [
            m for m in sent(bot, 9, 'Open the room for the sabios') if '→ Routed' not in m['text']], 30)
        [r] = wait('admitted', lambda: [r for r in routes(alpha) if r['state']['state'] == 'admitted'], 30)
        assert (r['to'], r['author'], r['surface']) == ('Beta', {'kind': 'human', 'id': '100'}, 'telegram'), r
        assert r['origin']['conversation'] == alpha.key and r['source'] == 'tg:8001', r
        wait('the receipt in the general', lambda: told(alpha, f'Route {r["id"]}: the message'), 30)
        [(dedup, entry, kind)] = rows(flag, "SELECT dedup, entry, kind FROM journal WHERE conversation = ? "
                                            "AND dedup LIKE 'instruction:route-%'", beta.key)
        assert (entry, kind) == ('session_request', 'return'), (entry, kind)
        time.sleep(1)
        # Once, everywhere: one original at Beta, one receipt, nothing of
        # Beta's answer delivered to the general.
        assert len(routed_at(beta)) == 1 and len(told(alpha, 'Route ')) == 1
        assert not [o for o in alpha.observe()['originals'] if o['author'].get('id') == beta.key]
        assert not sent(bot, 8, '→ Routed')
        # Beta's turn read the same directive and asked to route it again: the
        # core refused the second hop, so nothing was recorded or journaled.
        assert routes(beta) == [], routes(beta)
        assert not rows(flag, "SELECT 1 FROM journal WHERE conversation = ? AND dedup LIKE 'instruction:route-%'",
                        alpha.key)


def target_down():
    with pair(start_beta=False) as (alpha, beta, flag, bot):
        alpha.say('Later for Beta [fixture:route=Beta]')
        wait('admitted', lambda: [r for r in routes(alpha) if r['state']['state'] == 'admitted'], 30)
        assert rows(flag, "SELECT 1 FROM journal WHERE conversation = ? AND applied = 0", beta.key)
        beta.start()
        wait('the original at Beta', lambda: routed_at(beta), 30)
        wait("Beta's answer", lambda: [m for m in sent(bot, 9, 'Later for Beta') if '→ Routed' not in m['text']], 30)
        alpha.restart()
        time.sleep(1.5)
        assert len(routed_at(beta)) == 1 and len(told(alpha, 'Route ')) == 1


def from_the_app():
    with pair() as (alpha, beta, flag, bot):
        flag_cli(flag, 'admit', alpha.key, 'old', 'web', 'human', 'web:in-1', json.dumps({
            'text': 'From the app, for Beta [fixture:route=Beta]', 'client_id': 'in-1', 'author': 100,
            'return': {'surface': 'web', 'conversation': alpha.key, 'message': 'in-1'}}))
        [o] = wait('the original at Beta', lambda: routed_at(beta), 30)
        assert o['surface'] == 'web', o
        [(surface, destination, message)] = wait("Beta's answer for the app", lambda: rows(
            flag, "SELECT surface, destination, message FROM gateway_answers WHERE conversation = ? AND text LIKE ?",
            beta.key, '%From the app, for Beta%'), 30)
        assert (surface, destination, message) == ('web', alpha.key, 'in-1'), (surface, destination, message)
        time.sleep(1)
        assert not sent(bot, 9, 'From the app'), 'answered on Telegram'


def new_to_old():
    with pair() as (alpha, beta, flag, bot):
        with contextlib.closing(sqlite3.connect(flag, timeout=10)) as db, db:
            db.execute("INSERT INTO conversations(id, name, at) VALUES(?, 'Gamma', 0)", (f'{CHAT}:10',))
        alpha.say('For the old topic [fixture:route=Gamma]')
        [(state, body)] = wait('the request', lambda: rows(flag, 'SELECT state, body FROM requests'), 30)
        body = json.loads(body)
        # Asked of the conversation the title named when it was resolved, by
        # its thread (SabioAstra r3): a later rename never changes it.
        assert (state, body['selector'], body['parent'], body['private']) == ('pending', 't10', 'tg:8001', False), body
        assert body['text'].startswith('[Route from #Alpha: a message of the human 100'), body
        assert 'For the old topic' in body['text'], body
        [r] = wait('consulting', lambda: [r for r in routes(alpha) if r['state']['state'] == 'consulting'], 30)
        wait('the receipt', lambda: told(alpha, f'Route {r["id"]}: Gamma is not a conversation of this engine'), 30)
        assert not routed_at(beta)
        assert not rows(flag, "SELECT 1 FROM journal WHERE dedup LIKE 'instruction:route-%'")


def old_to_new():
    with pair() as (alpha, beta, flag, bot):
        # What the old Gateway journals for its general's routed human
        # message (`routing::dispatch` -> `new_core::telegram_route`).
        flag_cli(flag, 'admit', beta.key, 'old', 'session_request', 'return', 'instruction:i9', json.dumps({
            'instruction': 'i9', 'dedup': 'instruction:i9', 'text': 'Routed by the old general', 'author': 100,
            'route': {'from': f'{CHAT}:1', 'from_name': 'Integradora', 'surface': 'telegram',
                      'origin': {'surface': 'telegram', 'conversation': f'{CHAT}:1', 'message': '77'}}}))
        [o] = wait('the original at Beta', lambda: routed_at(beta), 30)
        assert o['author'] == {'kind': 'human', 'id': '100'} and o['dedup'] == 'instruction:i9', o
        wait('the routed post', lambda: sent(bot, 9, '→ Routed from #Integradora'), 30)
        wait("Beta's answer", lambda: [m for m in sent(bot, 9, 'Routed by the old general')
                                       if '→ Routed' not in m['text']], 30)
        [(applied,)] = rows(flag, "SELECT applied FROM journal WHERE dedup = 'instruction:i9'")
        assert applied == 1


def refused():
    with pair() as (alpha, beta, flag, bot):
        def refusal(text, needle, n):
            """Says `text`, waits for the n-th refusal that reads `needle` and
            for the general's answer to it: a message said while that turn
            runs would steer it, and a steered message routes nothing."""
            alpha.say(text)
            wait(f'told: {text}', lambda: len(told(alpha, needle)) >= n, 30)
            receipts = len(told(alpha, 'Route '))
            wait(f'the general answered: {text}',
                 lambda: len(sent(bot, 8, '[core] Route ')) >= receipts, 30)

        refusal('To myself [fixture:route=Alpha]', 'it names this conversation itself', 1)
        refusal('Elsewhere [fixture:route=-5:3]', 'is a conversation of another chat', 1)
        # A registered topic of another chat that the new engine owns, by its
        # title and by its key (SabioAstra r2): refused all the same.
        with contextlib.closing(sqlite3.connect(flag, timeout=10)) as db, db:
            db.execute("INSERT INTO conversations(id, name, at) VALUES('-5:4', 'Faraway', 0)")
            db.execute("INSERT INTO owners(conversation, engine, revision, position, changed_at) "
                       "VALUES('-5:4', 'new', 0, 0, 0)")
        refusal('Far by title [fixture:route=Faraway]', 'is a conversation of another chat', 2)
        refusal('Far by key [fixture:route=-5:4]', 'is a conversation of another chat', 3)
        assert [r['state']['state'] for r in routes(alpha)] == ['refused'] * 4
        assert not rows(flag, "SELECT 1 FROM journal WHERE dedup LIKE 'instruction:route-%'")
        assert not routed_at(beta)


if __name__ == '__main__':
    run([('R1 new -> new: answered in the target topic as the human\'s; the general gets a receipt', new_to_new),
         ('R2 a target that is down answers the route once when it starts', target_down),
         ('R3 a message of the app routed by the general is answered in the app', from_the_app),
         ('R4 new -> old: a visible request standing on the human\'s message', new_to_old),
         ('R5 old -> new: the Gateway\'s routed item is answered in the topic', old_to_new),
         ('R6 a route to itself or another chat is refused and told', refused)])
