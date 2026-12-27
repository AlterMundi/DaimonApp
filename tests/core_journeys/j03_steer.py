#!/usr/bin/env python3
"""J3 (C4; F5, F13): a human message sent during a running turn reaches that
turn, whatever its kind (text, reply quoting the turn, voice transcript,
file); a steer whose acknowledgement is lost is neither duplicated nor
dropped after a restart."""
from harness import TOPIC, Entry, answers, binaries, check_j1_invariants, run

ENTRY, ADAPTER = binaries()


def every_kind_reaches_the_running_turn():
    e = Entry(ENTRY, ADAPTER)
    try:
        u0, _ = e.bot.send(*TOPIC, 'Earlier')
        e.wait_outcome(lambda o: e.telegram_original(o, u0), 'settled')
        earlier = e.bot.messages(*TOPIC)[-1] if e.bot.messages(*TOPIC) else {'text': 'Earlier', 'message_id': 1}
        u1, _ = e.bot.send(*TOPIC, 'Working on it [fixture:slow=1500]')
        e.wait('turn running', lambda o: any(t['state'] == 'running' and (e.telegram_original(o, u1) or {}).get('id') in t['originals'] for t in o['turns']))
        steers = [
            e.bot.send(*TOPIC, 'plain text')[0],
            e.bot.send(*TOPIC, 'about that', reply_to_message={'message_id': earlier['message_id'], 'text': earlier['text']})[0],
            e.bot.send(*TOPIC, None, voice={'file_id': 'v1', 'duration': 2, 'transcript': 'a voice transcript'})[0],
            e.bot.send(*TOPIC, None, caption='a file caption', document={'file_id': 'f1', 'file_name': 'notes.txt'})[0],
        ]
        e.web_send('topic', 'from the web client while it runs', 'wsteer')
        obs = e.wait('all settled', lambda o: all((e.telegram_original(o, u) or {}).get('outcome') == 'settled' for u in [u1] + steers)
                     and (e.web_original(o, 'wsteer') or {}).get('outcome') == 'settled')
        web = e.web_original(obs, 'wsteer')
        # Another destination (SabioAstra r3 #1797-3): never steered into the
        # Telegram turn; its own turn, answered in the web client only.
        assert web['attempts'][0]['via'] == 'submit' and web['attempts'][0]['state'] == 'incorporated', web['attempts']
        assert answers(obs, web['id']) and all(d['destination']['surface'] == 'web' for d in answers(obs, web['id'])), 'web message answered elsewhere'
        turn = next(t for t in obs['turns'] if e.telegram_original(obs, u1)['id'] in t['originals'])
        assert web['id'] not in turn['originals'], 'web message shared the Telegram turn'
        for u in steers:
            o = e.telegram_original(obs, u)
            assert o['id'] in turn['originals'], f'{o["kind"]} did not reach the running turn'
            assert o['attempts'][0]['via'] == 'steer' and o['attempts'][0]['state'] == 'incorporated', o['attempts']
            assert o['answers'] == 1
        kinds = sorted(e.telegram_original(obs, u)['kind']['kind'] for u in steers)
        assert kinds == ['file', 'quoted_reply', 'text', 'voice_transcript'], kinds
        check_j1_invariants(e, obs)
    finally:
        e.close()


def lost_steer_acknowledgement_across_restart():
    e = Entry(ENTRY, ADAPTER)
    try:
        u1, _ = e.bot.send(*TOPIC, 'Long task [fixture:hold,steer_silent]')
        e.wait('turn running', lambda o: any(t['state'] == 'running' for t in o['turns']))
        u2, _ = e.bot.send(*TOPIC, 'A correction during the task')
        e.wait('steer offered', lambda o: any(a['via'] == 'steer' for a in (e.telegram_original(o, u2) or {'attempts': []})['attempts']))
        e.wait('harness received it', lambda o: e.received(e.telegram_original(o, u2)['id']) == 1)
        e.kill()
        e.start()
        obs = e.wait('both settled', lambda o: all((e.telegram_original(o, u) or {}).get('outcome') == 'settled' for u in (u1, u2)))
        o2 = e.telegram_original(obs, u2)
        assert len(o2['attempts']) == 1, f'duplicated: {len(o2["attempts"])} attempts'
        assert o2['attempts'][0]['state'] == 'incorporated'
        assert e.received(o2['id']) == 1, 'the steer was delivered twice'
        assert o2['answers'] == 1, 'dropped or answered twice'
        check_j1_invariants(e, obs)
    finally:
        e.close()


def late_steer_ack_with_no_authorized_part():
    """Review M2-r2 point 2: the turn ends, then the incorporation of a steer
    is acknowledged; no part of the result is authorized for that
    original's audience. The incorporation is recorded, the obligation
    stays open and no answer is delivered for it."""
    e = Entry(ENTRY, ADAPTER)
    try:
        u1, _ = e.bot.send(*TOPIC, 'Private work [fixture:slow=800,steer_ack_late,private_only=200]')
        e.wait('turn running', lambda o: any(t['state'] == 'running' for t in o['turns']))
        u2, _ = e.bot.send(*TOPIC, 'A steer for everyone')
        obs = e.wait('late acknowledgement applied', lambda o: (e.telegram_original(o, u2) or {}).get('outcome') == 'unanswered')
        o2 = e.telegram_original(obs, u2)
        assert len(o2['attempts']) == 1 and o2['attempts'][0]['state'] == 'incorporated', o2['attempts']
        assert any(ev['kind'] == 'late_acknowledged' for ev in o2['attempts'][0]['evidence']), o2['attempts'][0]['evidence']
        assert o2['receipts']['incorporation'] is not None
        assert o2['obligation']['state']['state'] == 'open', o2['obligation']
        assert not answers(obs, o2['id']), 'an answer was delivered for it'
        assert o2['answers'] == 0
        assert answers(obs, o2['id'], 'notice'), 'the open obligation is not visible'
        assert not any('Private note' in m['text'] or 'Private work' in m['text'] for m in e.bot.messages(*TOPIC)), 'a restricted part reached everyone'
    finally:
        e.close()


run([
    ('J3 late steer acknowledgement with no authorized part', late_steer_ack_with_no_authorized_part),
    ('J3 every input kind reaches the running turn', every_kind_reaches_the_running_turn),
    ('J3 lost steer acknowledgement across a restart', lost_steer_acknowledgement_across_restart),
])
