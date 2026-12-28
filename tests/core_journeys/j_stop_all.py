#!/usr/bin/env python3
"""`/stop all`, the person's pause of every conversation of a host
(docs/session-stop.md), with the real Gateway, production entries of several
topics on one flag store, the reference adapter and a fake Bot API. The window
is short: the message that orders it has an older date.

P1. switched off, which is how it ships: nothing is stopped, not even the topic
    where it is written, and the person reads that. Switched on, somebody
    else's words, a forwarded message and DaimonApp stop nothing.
P2. the person orders it in a topic of the old engine. A turn that runs is cut
    and says so; one line says how many stopped, on which host and until when,
    and another names what cannot be told and what has no process. Asked in a
    group, the group reads none of it.
P3. meanwhile the person is answered where they write; an alert
    arrives; a heartbeat, a request and a goal wait; no commission is checked;
    an entry that starts again is still paused; an earlier release is refused.
P4. it ends with nobody doing anything: what was cut is given again once and
    answered once, the request returns to who asked, the goal goes on and the
    heartbeat is read.
P5. a /resume all from before the order that comes after it ends nothing.
    /stop in a topic during it keeps that one stopped after /resume all, and
    /resume takes one out.
P6. a row that the Gateway did not write is told to the person, who ends it.

usage: j_stop_all.py <daimon-entry> <daimon-reference-adapter> <telecodex> <daimon-engine-flag>
"""
import contextlib
import json
import pathlib
import shutil
import sqlite3
import subprocess
import sys
import time

import j_rewrite_entry as rw
from j_reverse_door import alpha_entry, down
from j_rewrite_entry import cli, report, wait

WINDOW = 140  # seconds left of the fifteen minutes; the entries bound what they write in a chat in a minute
HOST = pathlib.Path('/proc/sys/kernel/hostname').read_text().strip()
PERSON, GROUP = 100, -500  # the person's private chat with the bot, and one that others read
LEFT = [WINDOW]  # what each order leaves: the person's messages are all as much older, so that the order is not from before them
ACCEPTED = ("import json, sys; p = json.load(sys.stdin); open(sys.argv[1], 'a').write(json.dumps(p) + '\\n'); print(json.dumps({'schema': 'daimon-alerts/v1', 'accepted_at': 1, 'idempotent': False,"
            " **{k: p[k] for k in ('producer_id', 'incident_id', 'revision')}}))")


def sent():
    """The date that Telegram gives to what the person sends now."""
    return {'date': int(time.time()) - 900 + LEFT[0]}


class Topic:
    """A conversation of the new core, with an entry of its own."""

    def __init__(self, x, thread, name, **extra):
        self.x, self.thread, self.name, self.extra = x, thread, name, extra
        self.key = f'{x.chat}:{thread}'
        cli(x.store, 'assign', self.key, 'new')
        self.start()

    def start(self):
        self.proc, self.observe = alpha_entry(self.x, self.key, self.name, **self.extra)

    def say(self, text, **more):
        self.x.j.admit(text, topic=self.thread, message_fields=sent(), **more)

    def posts(self, needle):
        with self.x.bot.lock:
            return [m['text'] for m in self.x.bot.sent if m.get('message_thread_id') == self.thread and needle in m.get('text', '')]

    def read(self, needle):
        """The inputs of its harness with these words."""
        records = (self.x.root / f'{self.name.lower()}-entry' / 'adapter').glob('native-*.json')
        given = [h.get('text') or '' for path in records for h in json.loads(path.read_text())['history']]
        return [text for text in given if needle in text]

    def steps(self):
        return sum(t['continuation'] for t in self.observe()['turns'])

    def runs(self):
        return any(t['state'] == 'running' for t in self.observe()['turns'])


def said(x, needle):
    """What the Gateway wrote to the person."""
    with x.j.lock:
        return [m[0]['text'] for m in x.j.messages if needle in (m[0].get('text') or '')]


def heard(x, chat):
    """What anybody reads in this chat."""
    with x.j.lock:
        return [m[0].get('text') or '' for m in x.j.messages if m[0]['chat']['id'] == chat]


def pauses(x):
    with contextlib.closing(sqlite3.connect(x.store, timeout=20)) as db:
        return db.execute('SELECT id, person, at, until, ended FROM pauses ORDER BY n').fetchall()


def order(x, topic=7, **more):
    """The person's words; the update, for whoever reads it twice."""
    time.sleep(1.1)  # those dates are to the second
    return x.j.admit('/stop all', topic=topic, message_fields={**sent(), **more})


def state(x):
    """How each conversation stands, as its entry says."""
    with contextlib.closing(sqlite3.connect(x.store, timeout=20)) as db:
        return dict(db.execute('SELECT conversation, state FROM pause_receipts WHERE pause = (SELECT id FROM pauses ORDER BY n DESC LIMIT 1)'))


def off():
    x = rw.Rig(cross_engine=False)
    try:
        x.say('Work [fixture:slow=3000,reply=worked all along]')
        wait('its turn runs', lambda: any(t['state'] == 'running' for t in x.observe()['turns']))
        order(x, topic=8)
        text = wait('the person reads that it is off', lambda: said(x, 'switched off'))
        wait('the turn ends as if nothing', lambda: x.posts('worked all along'))
        [turn] = x.observe()['turns']
        counts = {'told': len(text), 'pauses': len(pauses(x)), 'turn': turn['result']['result'],
                  'stopped': x.observe()['conversations'][0]['stopped']}
        assert counts == {'told': 1, 'pauses': 0, 'turn': 'completed', 'stopped': False}, counts
        report('P1 switched off, nothing is stopped', counts)
    except BaseException:
        print(x.tail())
        raise
    finally:
        x.close()


def refused(x):
    app = rw.App(x)
    order(x, topic=8, **{'from': {'id': 999, 'is_bot': False, 'first_name': 'Somebody'}})
    order(x, topic=8, forward_origin={'type': 'user', 'date': 1, 'sender_user': {'id': 100, 'is_bot': False, 'first_name': 'Fixture'}})
    wait('the forwarded one is read, as any text', lambda: x.harness_read('/stop all'))
    why = app.refused('/stop all')
    in_topic = app.refused('#Beta /resume all')
    counts = {'pauses': len(pauses(x)), 'told': len(said(x, 'stop')), 'app': 'in Telegram' in why and 'in Telegram' in in_topic}
    assert counts == {'pauses': 0, 'told': 0, 'app': True}, (counts, why, in_topic)
    report('P1 nobody else orders it', counts)


def paused(x, nine, ten, eleven):
    x.j.admit('Ask [fixture:consult=Nine,consulted_slow=12000]', topic=8, message_fields=sent())
    eleven.say('Build it [fixture:slow=12000,reply=it is built]')
    wait('both work', lambda: nine.runs() and eleven.runs())
    # Last: each step writes, and the entries of a bot share 40 writes a minute.
    ten.say('Go [fixture:goal=Keep going,tool_steps,hook_delay=5000]')
    wait('the goal goes on', lambda: ten.steps() > 0)
    order(x)
    [first] = wait('the person is answered', lambda: said(x, 'I am stopping'))
    assert f'the 4 Topics that run on {HOST}' in first and 'Nothing is stopped on other hosts' in first, first
    [summary] = wait('and told what stopped', lambda: said(x, f'stopped on {HOST}'), 30)
    assert summary.startswith(f'4 stopped on {HOST}.') and 'not known: #Eleven.' in summary, summary
    assert f'#{x.chat}:12' in summary.splitlines()[-1] and 'no process' in summary, summary
    x.j.admit('/stop all status', topic=7, message_fields={**sent(), 'chat': {'id': GROUP, 'type': 'supergroup'}})
    x.j.sent_originals.pop()  # of the group: the check at the end looks for each one in the private chat
    wait('the group reads where the answer is', lambda: heard(x, GROUP))
    assert heard(x, GROUP) == ['I answered you in our private chat.'], heard(x, GROUP)
    assert len([t for t in heard(x, PERSON) if '#Eleven' in t]) == 2, heard(x, PERSON)
    for topic in (nine, eleven):  # by its own entry, within that limit: not in order with the summary
        wait('each one cut says so', lambda topic=topic: topic.posts('Paused with the rest'), 75)
    counts = {'cut_and_told': [len(t.posts('Paused with the rest')) for t in (nine, eleven)],
              'at_rest_not_told': len(x.posts('Paused with the rest')), 'person': pauses(x)[0][1],
              'states': [state(x)[t.key] for t in (nine, ten, eleven)]}
    assert counts['cut_and_told'] == [1, 1] and counts['at_rest_not_told'] == 0 and counts['person'] == '100', counts
    assert counts['states'] == ['stopped', 'stopped', 'mute'], counts
    report('P2 everything here is paused and the person knows what', counts)
    return pauses(x)[0][3] / 1000


def meanwhile(x, nine, ten, eleven, until):
    # An incident of an entry, which no model tells: it goes to the person's Alerts.
    (x.root / 'identity.md').chmod(0o666)
    cli(x.store, 'admit', ten.key, 'old', 'heartbeat', 'return', 'heartbeat:1', json.dumps(
        {'kind': 'heartbeat', 'dedup': 'heartbeat:1', 'heartbeat': {}, 'text': 'a beat to read'}))
    steps = ten.steps()
    for topic in (ten, eleven):
        topic.say('What were you doing? [fixture:reply=I was at work]')
    for topic in (ten, eleven):
        wait('the person is answered', lambda topic=topic: topic.posts('I was at work'), 60)
    ten.say('/status')
    wait('its status says it', lambda: ten.posts('Everything on this host is paused until'), 60)
    wait('the alert arrives', lambda: 'cannot use its identity' in (x.root / 'alerted.jsonl').read_text(), 60)
    # An entry that dies and starts again is still paused.
    down(nine.proc)
    config = str(x.root / 'nine.json')
    back = subprocess.run([rw.ENTRY, 'rollback-check', config, '--for', '1'], capture_output=True, text=True, timeout=60)
    said_back = json.loads(back.stdout)
    assert back.returncode and 'everything is paused' in str(said_back['blockers']) and said_back['until'] == int(until * 1000), back
    nine.start()
    # The request's date to be checked goes by, more than once.
    time.sleep(max(0, until - WINDOW + 40 - time.time()))
    assert time.time() < until - 2, 'the window was too short for this machine'
    [asked] = x.observe()['consultations']
    commission = asked.get('commission') or {}
    counts = {'beat_read': len(ten.read('a beat to read')), 'steps': ten.steps() - steps, 'runs': [t.runs() for t in (nine, ten, eleven)],
              'checks': commission.get('checks', 0), 'commission': commission.get('state'),
              'built': len(eleven.posts('it is built'))}
    assert (counts['beat_read'], counts['steps'], counts['runs'], counts['checks'], counts['built']) == (0, 0, [False] * 3, 0, 0), counts
    assert counts['commission'] != 'blocked' and state(x)[nine.key] == 'stopped', counts
    report('P3 the person is answered and alerted, and the rest waits', counts)
    return steps


def after(x, nine, ten, eleven, until, steps):
    time.sleep(max(0, until - time.time()))
    wait('the turn that was cut is done', lambda: eleven.posts('it is built'), 60)
    wait('the goal goes on', lambda: ten.steps() > steps, 60)
    wait('the beat is read', lambda: ten.read('a beat to read'), 60)
    wait('the request comes back', lambda: [c for c in x.observe()['consultations'] if (c.get('commission') or {}).get('returns')], 60)
    time.sleep(3)
    given = eleven.read('Build it')
    [asked] = x.observe()['consultations']
    counts = {'given': len(given), 'says_why': 'paused everything' in given[-1], 'answered': len(eleven.posts('it is built')),
              'request_given': len(nine.read('Ask')), 'returns': len(asked['commission']['returns']), 'blocked': asked['commission']['state'] == 'blocked',
              'beats': len(ten.read('a beat to read')), 'told_again': len(said(x, f'stopped on {HOST}')) - 2}  # the summary and the status that was asked for
    assert counts == {'given': 2, 'says_why': True, 'answered': 1, 'request_given': 2, 'returns': 1, 'blocked': False, 'beats': 1, 'told_again': 0}, counts
    report('P4 it ends by itself and all goes on, once', counts)


def taken_out(x, ten, eleven):
    for topic in (ten, eleven):
        topic.say('Again [fixture:slow=5000,reply=done again]')
    wait('both work', lambda: ten.runs() and eleven.runs())
    LEFT[0] = 600
    order(x)
    wait('all is paused', lambda: len(said(x, f'stopped on {HOST}')) == 3, 30)
    eleven.say('/stop')
    wait('that one is stopped', lambda: eleven.observe()['conversations'][0]['stopped'], 20)
    ten.say('/resume')
    wait('that one goes on', lambda: ten.posts('done again'), 60)
    x.j.admit('/resume all', topic=7, message_fields={'date': sent()['date'] - 60})
    wait('one from before is said to change nothing', lambda: said(x, 'it changed nothing'))
    assert pauses(x)[-1][4] is None, pauses(x)
    x.j.admit('/resume all', topic=7)
    wait('the person is told', lambda: said(x, 'go on. Those you stopped'))
    time.sleep(8)
    [row] = pauses(x)[1:]
    counts = {'ended': row[4] is not None, 'still_stopped': eleven.observe()['conversations'][0]['stopped'], 'answered': len(eleven.posts('done again'))}
    assert counts == {'ended': True, 'still_stopped': True, 'answered': 0}, counts
    eleven.say('/resume')
    wait('it is resumed', lambda: not eleven.observe()['conversations'][0]['stopped'])
    report('P5 a Stop in a topic outlives it, and a Resume ends it there', counts)


def foreign(x, ten):
    now = int(time.time() * 1000)
    with contextlib.closing(sqlite3.connect(x.store, timeout=20)) as db, db:
        db.execute("INSERT INTO pauses(id, person, at, number, until, since) VALUES('by-hand', '100', ?, 0, ?, ?)", (now, now + 600_000, now))
    [text] = wait('the person is told', lambda: said(x, 'did not come through me'), 30)
    wait('it holds all the same', lambda: state(x).get(ten.key) == 'stopped', 20)
    down(ten.proc)
    x.j.admit('/resume all', topic=7)
    wait('the person ends it', lambda: pauses(x)[-1][4])
    # Its core has not heard of it: the row says that nothing is in the way.
    back = subprocess.run([rw.ENTRY, 'rollback-check', str(x.root / 'ten.json'), '--for', '1'], capture_output=True, text=True, timeout=60)
    assert 'everything is paused' not in back.stdout, back
    ten.start()
    counts = {'told': len(said(x, 'did not come through me')), 'how_to_end_it': '/resume all' in text}
    assert counts == {'told': 1, 'how_to_end_it': True}, counts
    report('P6 a row from elsewhere is told to the person', counts)


def releases(root):
    """It is on where the release that serves says that all of them read a pause."""
    scripts = root / 'releases/core-now/scripts/topic'
    scripts.mkdir(parents=True)
    for name in ('daimon-release', 'releases.py', 'start-topic'):
        shutil.copy(pathlib.Path(__file__).resolve().parents[2] / 'scripts/topic' / name, scripts)
    package = scripts.parents[1]
    (package / 'bin').mkdir()
    for program in (sys.argv[1], sys.argv[4]):
        (package / 'bin' / pathlib.Path(program).name).symlink_to(pathlib.Path(program).resolve())
    (package / 'v1-acceptance-record.json').write_text('{}')  # one that says that it reads a pause is asked no more
    (package / 'release.sha256').write_text('bin/daimon-entry')
    (root / 'releases/current').symlink_to('core-now')
    return f'global_stop = "{root}/releases"\n'


def main():
    off()
    x = rw.Rig(cross_engine=False, app=True, flag=releases, settings={'ask_outside': True})
    topics = []
    try:
        x.kill()
        x.config['core']['consultation_deadline_ms'] = 15000
        (x.root / 'entry.json').write_text(json.dumps(x.config))
        x.start()
        (x.root / 'alerted.jsonl').touch()
        identity = x.root / 'identity.md'
        identity.write_text('You are the test being.\n')
        identity.chmod(0o600)
        alerts = {'command': [sys.executable, '-I', '-c', ACCEPTED, str(x.root / 'alerted.jsonl')], 'producer_id': 'core-journey', 'receiving_scope': 'fictional-human',
                  'resource_ref': 'fictional-topics', 'general': x.alpha, 'goal_after_seconds': 600}
        for thread, name, extra in ((9, 'Nine', {'standing_identity': str(identity), 'alerts': alerts}), (10, 'Ten', {}),
                                    (11, 'Eleven', {'adapter': {**x.config['adapter'], 'profile': 'mute'}})):
            topics.append(Topic(x, thread, name, **extra))
        cli(x.store, 'assign', f'{x.chat}:12', 'new')  # asleep: nobody serves it
        for topic in topics:
            topic.say('Hello [fixture:reply=Hi]')
            wait('it is served', lambda topic=topic: topic.posts('Hi'))
        refused(x)
        until = paused(x, *topics)
        steps = meanwhile(x, *topics, until)
        after(x, *topics, until, steps)
        taken_out(x, *topics[1:])
        foreign(x, topics[1])
        print('j_stop_all: all rows passed')
    except BaseException:
        print(x.tail())
        raise
    finally:
        for topic in topics:
            down(topic.proc)
        x.close()


if __name__ == '__main__':
    main()
