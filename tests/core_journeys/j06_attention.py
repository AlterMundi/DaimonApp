#!/usr/bin/env python3
"""J6 (C4; F1, F2, F10; #1823): attention returns (heartbeat, alerts,
inbox, mailbox) are offered, settled and never left stuck, through the
attention module of the new core. The heartbeat is a schedule source of the
shared driver: its batches are module originals of `attention`, one pending
at a time. A return whose outcome is lost stays uncertain: never resent and
never dismissed by age (design §9.1)."""
import json
import time

from harness import TOPIC, Entry, binaries, run

ENTRY, ADAPTER = binaries()
ATT = {'heartbeat': ['topic'], 'heartbeat_ms': 800, 'stuck_after_ms': 1500}


def returns(obs, conv='topic', kind=None):
    return [o for o in obs['originals'] if o['conversation'] == conv and o['author']['kind'] == 'module'
            and (kind is None or o['author'].get('name') == kind)]


def entry(**kw):
    return Entry(ENTRY, ADAPTER, attention=kw.pop('attention', ATT), **kw)


def heartbeat_plain():
    e = entry()
    try:
        e.wait('three heartbeats settled', lambda o: sum(1 for x in returns(o, kind='attention') if x['outcome'] == 'settled') >= 3, 20)
        obs = e.observe()
        beats = returns(obs, kind='attention')
        assert all(b['answers'] <= 1 for b in beats)
        assert sum(1 for b in beats if b['outcome'] != 'settled') <= 1, 'heartbeats piled up'
        for b in beats:
            assert e.received(b['id']) <= 1, 'a heartbeat reached the harness twice'
    finally:
        e.close()


def inbox_mailbox_alert():
    e = entry(attention={'stuck_after_ms': 1500})
    try:
        ids = [e.attention('topic', k, f'{k}-1', f'{k} item one')['original'] for k in ('alert', 'inbox', 'mailbox')]
        again = e.attention('topic', 'inbox', 'inbox-1', 'inbox item one')['original']
        assert again == ids[1], 'the same inbox item was queued twice'
        e.wait('settled', lambda o: all(x['outcome'] == 'settled' for x in returns(o)) and len(returns(o)) == 3)
        for i in ids:
            assert e.received(i) == 1
    finally:
        e.close()


def human_first():
    e = entry(attention={'stuck_after_ms': 5000})
    try:
        e.bot.send(*TOPIC, 'Busy [fixture:slow=600]')
        e.wait('running', lambda o: any(t['state'] == 'running' for t in o['turns']))
        a = e.attention('topic', 'alert', 'a1', 'An alert')['original']
        u, _ = e.bot.send(*TOPIC, 'A human question')
        obs = e.wait('both settled', lambda o: all((x or {}).get('outcome') == 'settled'
                                                    for x in (e.telegram_original(o, u), next((y for y in o['originals'] if y['id'] == a), None))))
        h = e.telegram_original(obs, u)
        human_turn = next(i for i, t in enumerate(obs['turns']) if h['id'] in t['originals'])
        alert_turn = next(i for i, t in enumerate(obs['turns']) if a in t['originals'])
        assert human_turn <= alert_turn, 'the alert went before the human'
    finally:
        e.close()


def terminal_recovery():
    e = entry(attention={'stuck_after_ms': 30000})
    try:
        a = e.attention('topic', 'mailbox', 'm1', 'A slow mailbox item [fixture:slow=1500]')['original']
        e.wait('running', lambda o: any(t['state'] == 'running' and a in t['originals'] for t in o['turns']))
        e.restart()
        e.attention('topic', 'mailbox', 'm1', 'A slow mailbox item [fixture:slow=1500]')
        e.wait_outcome(lambda o: next((x for x in o['originals'] if x['id'] == a), None), 'settled')
        assert e.received(a) == 1, 'replayed after the restart'
        assert len(returns(e.observe(), kind='mailbox')) == 1
    finally:
        e.close()


def retained_then_settled():
    e = entry(attention={'stuck_after_ms': 30000})
    try:
        a = e.attention('topic', 'inbox', 'q1', 'Needs quota [fixture:quota_once]')['original']
        find = lambda o: next((x for x in o['originals'] if x['id'] == a), None)  # noqa: E731
        seen = set()
        deadline = time.time() + 15
        while time.time() < deadline:
            x = find(e.observe())
            seen.add(x['outcome'])
            if x['outcome'] == 'settled':
                break
            time.sleep(0.05)
        assert 'retained_unsent' in seen and 'uncertain' not in seen, seen
        assert find(e.observe())['outcome'] == 'settled'
    finally:
        e.close()


def never_stuck():
    e = entry(core={'turn_deadline_ms': 1500, 'interrupt_grace_ms': 300, 'retry_backoff_ms': 300})
    try:
        a = e.attention('topic', 'alert', 'lost', 'An alert whose outcome is lost [fixture:lost_outcome_once]')['original']
        find = lambda o: next((x for x in o['originals'] if x['id'] == a), None)  # noqa: E731
        e.wait_outcome(find, 'uncertain', 20)
        e.wait('a heartbeat after it', lambda o: any(x['outcome'] == 'settled' for x in returns(o, kind='attention')), 15)
        x = find(e.observe())
        assert x['outcome'] == 'uncertain', x
        assert 'dismissed' not in json.dumps(x['phase']), 'dismissed by age'
        assert e.received(a) == 1, 'the lost return was sent again'
    finally:
        e.close()


def stop_holds_heartbeats():
    e = entry()
    try:
        e.control('topic', 'stop')
        time.sleep(3)
        obs = e.observe()
        pending = [b for b in returns(obs, kind='attention') if b['outcome'] != 'settled']
        assert len(pending) <= 1, f'{len(pending)} heartbeats piled up behind the stop'
        assert not any(b['outcome'] == 'settled' for b in returns(obs, kind='attention')), 'served while stopped'
        other = e.web_send('general', 'The general goes on', 'g1')
        e.wait_outcome(lambda o: e.web_original(o, 'g1'), 'settled')
        e.control('topic', 'resume')
        e.wait('served after resume', lambda o: any(x['outcome'] == 'settled' for x in returns(o, kind='attention')), 15)
        assert other
    finally:
        e.close()


run([
    ('J6 heartbeat offered on schedule, settled once, never piled', heartbeat_plain),
    ('J6 alert, inbox and mailbox each settled once (duplicates not queued)', inbox_mailbox_alert),
    ('J6 a human original goes before an attention return', human_first),
    ('J6 terminal recovery: a return in flight survives a restart, not replayed', terminal_recovery),
    ('J6 F10: retained_unsent, then settled, never relabeled', retained_then_settled),
    ('J6 a return whose outcome is lost stays uncertain, is never resent, and heartbeats go on', never_stuck),
    ('J6 F1: a stop holds heartbeats without piling them; others go on', stop_holds_heartbeats),
])
