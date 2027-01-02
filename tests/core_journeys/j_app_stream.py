#!/usr/bin/env python3
"""A conversation the new core serves shows in DaimonApp and the Mini App
(#1827): the production entry writes its originals, replies and statuses to
the paired human's integrator stream, which the dashboard reads.

Fixture: the release build of the old engine creates its store (schema and
the stream's triggers) and stops, as in tests/integrator_stream_topic_io.py;
the paired human's topic -1001:8 is a session there, as a topic that moved
keeps its session. daimon-entry serves that topic with the reference
adapter behind the Telegram relay and a fake Bot API (j_files.Rig), with
`app_stream` naming the old store. The dashboard is the real app
(`/api/gateway/v1/stream`, the Mini App's read) over the real provider, and
the Sessions workspace renders the topic from the stream through node.

S1. a human message and its answer: the stream has the original, the turn
    running and completed, the reply and the original's phases, under the
    topic of the moved conversation; the workspace shows the message then
    the answer, the message marked done.
S2. a Stop during a turn: the turn's interrupted status reaches the stream;
    the workspace shows the message with no working mark.
S3. a restart writes the history again and adds nothing; a later message
    is appended after it, in order.
S4. another topic's session gets nothing, and nothing is written to the old
    engine's own sources.

Review of #1849 (SabioAstra, 2967), each a reproduction that failed on the
first head:
S5. two entries, topics 8 and 9, both count their ids from 1: each topic
    keeps its own first original and answer, across a restart of both.
S6. an internal session request and a part for another human are never
    copied into the stream, nor the internal turn's statuses; the human's
    own message and answer are.
S7. a topic session the paired human did not create (no viewer binding)
    gets no row at all, whatever the app would hide.
S8. a message refused for quota and retried in a later turn shows that
    turn's work, not the refused turn's phase (the statuses of the two
    attempts are not folded into one).
S9. a notice on a turn (its deadline) does not mark the message done at
    any moment of the stream: only an answer completes.

Round 2 of that review (sabioastra-1849-r2), each a reproduction that
failed on 38a34b5c:
S10. a message held while the conversation is stopped stays held when a
     turnless notice that covers nothing follows it, at every prefix.
S11. a steer acknowledged only after its turn's answer: neither message is
     done before its own answer is published; once the late steer is
     covered it is; a restart then replays every row with no conflict and
     the answer is one reply.
S12. a reply Telegram has not acknowledged is not in the app: pending
     behind a 429, handed over and never acknowledged (sending, then
     uncertain), or one part of two lost; the message is done only once its
     whole answer is acknowledged.

Where the stream starts (#1918), S14 to S17 from the review of its first head:
S13. a topic that already served is given the stream: what was open and what
     comes is told, never what was settled before.
S14. a part uncertain at the switch and settled after it comes with its
     question.
S15. the start cannot be written in the core's store: no row goes out and
     /v1/health says so; the topic serves; then nothing is missing.
S16. the app's store is away at the switch, across a restart: the start does
     not move.
S17. the record is lost, or says 0: no row goes out, at no restart, until an
     operator goes on from the last row, and the past is never told.
S18. as S15, and the entry dies with the answer out: the next start, which
     can write, still tells it (the start went with the work it covers).
S19. a topic on a copy of another one's directory, first without the stream:
     the other's start is refused, /v1/health says whose it is, and an
     operator starts it from here.
S20. the topic's session belongs to someone else: /v1/health says whom, and
     the owner is not changed.
S21. what the stream shows is never taken as input, by either engine: not
     when the app reads it, nor when the entry or the Gateway starts on it.

S22. what a turn says while it runs is in the app while it runs, after the
     message it works on, which still waits; an answer with the same words, a
     message of its own in Telegram, has its own row, once, also after a
     restart.

S23. a delivery that a person settles by hand (#1861): the running writer ends
     the wait of its message and says who ended it, never a receipt of
     Telegram; one sent again ends by its own; a restart changes nothing.
S24. files, both ways: named with type, size and digest, and read by the event
     that names them, once their message is long settled too; not with another
     digest, by another event, nor for another person; gone, only the name and
     the size are left. The note of it for the model is not in the message.
S25. an answer over the 4000 characters: its event has all its words and says
     how many, and so does whoever asks for them by the event.
S27. the same asked in the app with this topic selected: exactly the answer,
     before the Gateway shows it, whatever words it repeats.
S28. what the being sends over Matrix (its signed echo, #1829): one row, whole
     once its parts are, with its exact words, also after a repeat and a
     restart; the message that waits still waits. One that the store refused,
     and then could not be read, is kept however old it is and comes later.
S29. words said on the way to a message of the app, the last of which are its
     answer: a name says so once, also after a restart.
S30. what a microphone heard (#2189) comes in with its origin, in the app and in
     Telegram, and opens one turn, answered once in the conversation; its author
     is a module. The same id again, also after a restart, is nothing. Past the
     limit of turns in a row the next one waits, the conversation says so, and
     a person's message lets it go on.
S31. what is heard and names no conversation goes to the one that receives it,
     and is refused while none does. Whoever gave it reads its answer a text at
     a time, each while the turn still runs, and then its end, or that it is not
     there yet. It spends none of the automatic turns; past the limit of an hour
     one is kept, shown as kept and said, also after a restart, until a person
     writes.
S32. the same call heard by two microphones, the second while the first is being
     answered, is one turn and one answer, which only the first id gives. What
     was heard of it aloud opens no turn; the app has it, and the model reads it
     at the beginning of what comes next.
S26. (only with the earlier release's programs) a store where that column is:
     the earlier entry and the Gateway write and read on, the Gateway exports a
     topic, and this release goes on after them.
S33. the order of the being has every row of a conversation of the
     core, with its number and the document of its words, also of a time when
     the earlier entry, which does not know it, served in between.

usage: j_app_stream.py <daimon-entry> <daimon-reference-adapter> <telecodex (release)> [<earlier programs>]
With the earlier programs, only S26 and S33.
(daimon-engine-flag is taken from beside daimon-entry)
"""
import hashlib
import json
import pathlib
import shutil
import sqlite3
import subprocess
import sys
import time
import urllib.request
from contextlib import closing

ROOT = pathlib.Path(__file__).resolve().parents[2]
OLD = str(pathlib.Path(sys.argv[3]).resolve()) if len(sys.argv) > 3 else None
sys.path.insert(0, str(ROOT))
sys.path.insert(0, str(ROOT / 'tests'))

import own_processes
from harness import Releases, run
import j_publication as publication
from j_files import BIN, CHAT, THREAD, Rig, kept, wait

HUMAN = 100
RENDER = """const [module,name]=process.argv.slice(1);const render=require(module)[name];
let input='';process.stdin.on('data',chunk=>input+=chunk);
process.stdin.on('end',async()=>{process.stdout.write(JSON.stringify(await render(JSON.parse(input))));});"""


def node(module, name, payload):
    executable = shutil.which('node')
    assert executable, 'node is required to render the Sessions workspace'
    done = subprocess.run([executable, '-e', RENDER, str(ROOT / module), name],
                          input=json.dumps(payload), capture_output=True, text=True, cwd=ROOT,
                          timeout=120, check=True)
    return json.loads(done.stdout)


class Gateway:
    """The old engine's store, created by its release binary, with the
    paired human's moved topic and one other topic as sessions; and the
    dashboard reading it."""

    def __init__(self, creator=HUMAN):
        self.creator = creator

    def __enter__(self):
        from conversation_requests_http_io import Requests
        self.j = Requests(OLD)
        self.j.start()
        self.j.wait_control_socket(self.j.socket)
        self.j.stop()
        self.db = self.j.root / 'state.sqlite'
        with closing(sqlite3.connect(self.db)) as db, db:
            triggers = db.execute("""SELECT count(*) FROM sqlite_schema WHERE type='trigger'
                AND name LIKE 'integrator_stream_%'""").fetchone()[0]
            assert triggers >= 30, triggers
            self.moved = self.session(db, THREAD, 'Moved topic', self.creator)
            self.other = self.session(db, THREAD + 1, 'Other topic')
            self.sources = self.counts(db)
        from fastapi.testclient import TestClient

        from dashboard.app import create_app
        from dashboard.provider import Provider
        config = {'receiver_config': str(self.j.config), 'state_dir': str(self.j.root / 'dashboard'),
                  'origin': 'https://example.test', 'bot_id': 123}
        self.provider = Provider(config)
        self.topics = {row['id']: self.provider.identity(row) for row in self.provider.bindings()}
        self.topic = self.topics.get(self.moved)
        self.client = TestClient(create_app(config, self.provider, lambda raw, bot: int(raw)), base_url=config['origin'])
        self.headers = {'origin': config['origin']}
        token = self.client.post('/api/session', json={'init_data': str(HUMAN)}, headers=self.headers).json()
        self.headers['authorization'] = 'Bearer ' + token['session_token']
        return self

    def __exit__(self, *_):
        self.provider.close()
        self.j.close()

    def session(self, db, thread, title, creator=HUMAN):
        columns = {row[1]: row for row in db.execute('PRAGMA table_info(sessions)')}
        values = {'chat_id': CHAT, 'thread_id': thread, 'session_title': title,
                  'cwd': str(self.j.root), 'sandbox_mode': 'workspace-write', 'approval_policy': 'never',
                  'search_mode': 'disabled', 'add_dirs_json': '[]', 'creator_user_id': creator,
                  'created_at': '2026-12-21T06:00:00Z', 'updated_at': '2026-12-21T06:00:00Z'}
        assert all(name in values for name, row in columns.items()
                   if row[3] and row[4] is None and name != 'id'), columns
        names, marks = ','.join(values), ','.join('?' * len(values))
        return db.execute(f'INSERT INTO sessions({names}) VALUES({marks})', tuple(values.values())).lastrowid

    @staticmethod
    def counts(db):
        """Rows of the old engine's own stream sources (what it acts on)."""
        return {table: db.execute(f'SELECT count(*) FROM {table}').fetchone()[0]
                for table in ('interaction_sources', 'conversation_inputs', 'interaction_instructions',
                              'turns', 'topic_publications', 'interaction_native_messages', 'interaction_results')}

    def stream(self):
        """The Mini App's read: the newest page, then earlier pages."""
        events, before = [], 0
        while True:
            r = self.client.get('/api/gateway/v1/stream', params={'before': before}, headers=self.headers)
            assert r.status_code == 200, r.text
            page = r.json()
            assert page['schema'] == 'daimon.gateway-stream/v1', page
            events = page['items'] + events
            if not page['earlier']:
                return events
            before = page['before']

    def mine(self, topic=None):
        topic = topic or self.topic
        return [e for e in self.stream() if e['topic'] == topic]

    def rows(self):
        """Every row of the stream table, whoever may read it."""
        with closing(sqlite3.connect(self.db)) as db:
            return db.execute('SELECT session_id,source,source_key,kind,text,doc FROM integrator_stream ORDER BY seq').fetchall()

    def until(self, what, holds):
        """The moved topic's events once they satisfy `holds`."""
        def ready():
            events = self.mine()
            return events if holds(events) else None
        return wait(what, ready)

    def rendered(self):
        """The Sessions workspace's view of the moved topic, from the stream."""
        selected = [{**e, 'topic': 'b' if e['topic'] == self.topic else 'other'} for e in self.stream()]
        return node('tests/session_workspace_stream_ui.js', 'streamOrder', selected)

    def thread(self, events=None):
        """The topic's items as the app's stream reader makes them."""
        return node('dashboard/web/integrator-stream.js', 'thread', self.mine() if events is None else events)


def rig(gateway, **config):
    return Rig(app_stream={'store': str(gateway.db)}, **config)


def kinds(events):
    return [(e['kind'], e['source'], (e['doc'] or {}).get('status') or (e['doc'] or {}).get('phase')
             or (e['doc'] or {}).get('kind') or (e['doc'] or {}).get('role')) for e in events]


def answered():
    with Gateway() as g, rig(g) as x:
        x.say('Hello from the moved topic [fixture:reply=Hola desde el core]')
        wait('the answer on Telegram', lambda: x.texts('Hola desde el core'))
        events = g.until('the turn in the stream', lambda m: any(
            e['kind'] == 'status' and (e['doc'] or {}).get('phase') == 'answered' for e in m))
        assert all(e['session_id'] == g.moved for e in events), events
        original = next(e for e in events if e['kind'] == 'original')
        assert original['text'] == 'Hello from the moved topic [fixture:reply=Hola desde el core]', original
        assert original['doc']['role'] == 'human' and original['doc']['update_id'] == 1, original
        assert original['doc']['channel'] == f'telegram:{CHAT}:{THREAD}', original
        reply = next(e for e in events if e['kind'] == 'reply')
        assert 'Hola desde el core' in reply['text'] and reply['doc']['kind'] == 'answer', reply
        statuses = {(e['source'], (e['doc'] or {}).get('status') or (e['doc'] or {}).get('phase'))
                    for e in events if e['kind'] == 'status'}
        assert {('core_turns', 'running'), ('core_turns', 'completed'), ('core_originals', 'answered')} <= statuses, kinds(events)
        assert events.index(original) < events.index(reply), kinds(events)
        view = g.rendered()
        assert [row[:2] for row in view] == [
            ['user', 'Hello from the moved topic [fixture:reply=Hola desde el core]'],
            ['assistant', next(r[1] for r in view if r[0] == 'assistant')]], view
        assert 'Hola desde el core' in view[1][1] and view[0][2] == 'history', view
        items = g.thread()
        assert [(i['role'], i.get('receipt')) for i in items] == [('user', 'done'), ('assistant', None)], items


def as_it_happens():
    words = {'program': str(pathlib.Path(sys.argv[2]).resolve()), 'profile': 'words', 'args': []}
    with Gateway() as g, rig(g, adapter=words) as x:
        x.say('Build it [fixture:texts=I look first.+It is built.,every=4000,linger=6000]')

        def said(events):
            return [e['text'] for e in events if e['kind'] == 'reply']
        events = g.until('the first text in the app', lambda m: said(m))
        assert said(events) == ['I look first.'], events
        assert 'completed' not in str(kinds(events)) and ('status', 'core_turns', 'running') in kinds(events), kinds(events)
        items = g.thread()
        assert [i['role'] for i in items] == ['user', 'assistant'] and items[0]['pending'], items
        events = g.until('the turn completed', lambda m: 'completed' in str(kinds(m)) and 'answered' in str(kinds(m)))
        x.restart()
        time.sleep(3)
        assert g.mine() == events and said(events) == ['I look first.', 'It is built.', 'It is built.'], kinds(g.mine())
        # The answer has a message of its own in Telegram, and its own row here;
        # its words stay where they were said on the way.
        assert [e['doc']['kind'] for e in events if e['kind'] == 'reply'] == ['progress', 'progress', 'answer'], kinds(events)
        items = g.thread()
        assert [(i['role'], i.get('receipt')) for i in items] == [('user', 'done'), *[('assistant', None)] * 3], items


def stopped():
    with Gateway() as g, rig(g) as x:
        x.say('Work on this for a while [fixture:hold]')
        wait('the turn running in the stream', lambda: any(
            (e['doc'] or {}).get('status') == 'running' for e in g.mine()))
        x.say('/stop', control={'command': '/stop', 'args': ''})
        events = g.until('the interrupted turn in the stream', lambda m: any(
            (e['doc'] or {}).get('status') == 'interrupted' for e in m))
        assert not [e for e in events if e['kind'] == 'reply' and (e['doc'] or {}).get('kind') == 'answer'], kinds(events)
        view = g.rendered()
        assert [row[1] for row in view if row[0] == 'user'] == ['Work on this for a while [fixture:hold]'], view
        [item] = [i for i in g.thread() if i['role'] == 'user']
        assert item.get('receipt') is None and not item.get('pending'), item


def restarted():
    with Gateway() as g, rig(g) as x:
        x.say('First [fixture:reply=One]')
        wait('the first answer in the stream', lambda: any(
            (e['doc'] or {}).get('phase') == 'answered' for e in g.mine()))
        before = g.mine()
        x.restart()
        x.say('Second [fixture:reply=Two]')
        after = g.until('the second answer in the stream', lambda m: sum(
            (e['doc'] or {}).get('phase') == 'answered' for e in m) == 2)
        assert after[:len(before)] == before, 'the restart wrote the history again into the stream'
        keys = [(e['source'], e['key'], e['kind']) for e in after]
        assert len(keys) == len(set(keys)), keys
        view = g.rendered()
        texts = [row[1] for row in view]
        assert texts[0] == 'First [fixture:reply=One]' and texts[2] == 'Second [fixture:reply=Two]', view
        assert 'One' in texts[1] and 'Two' in texts[3], view


def isolated():
    with Gateway() as g, rig(g) as x:
        x.say('Only here [fixture:reply=Here]')
        wait('the answer in the stream', lambda: any(
            (e['doc'] or {}).get('phase') == 'answered' for e in g.mine()))
        with closing(sqlite3.connect(g.db)) as db:
            other = db.execute('SELECT count(*) FROM integrator_stream WHERE session_id=?', (g.other,)).fetchone()[0]
            sources = db.execute("SELECT DISTINCT source FROM integrator_stream WHERE session_id=?",
                                 (g.moved,)).fetchall()
            assert other == 0, other
            assert {s for (s,) in sources} <= {'core_originals', 'core_deliveries', 'core_turns'}, sources
            assert Gateway.counts(db) == g.sources, (Gateway.counts(db), g.sources)


def two_entries():
    with Gateway() as g, rig(g) as x, rig(g, thread=THREAD + 1) as y:
        other = g.topics[g.other]
        x.say('Eight [fixture:reply=Ocho]')
        y.say('Nine [fixture:reply=Nueve]')
        def both():
            return all(any((e['doc'] or {}).get('phase') == 'answered' for e in g.mine(t)) for t in (g.topic, other))
        wait('both answers in the stream', both)
        x.restart()
        y.restart()
        x.say('Eight again [fixture:reply=Ocho otra vez]')
        y.say('Nine again [fixture:reply=Nueve otra vez]')
        def twice():
            return all(sum((e['doc'] or {}).get('phase') == 'answered' for e in g.mine(t)) == 2 for t in (g.topic, other))
        wait('both second answers in the stream', twice)
        for topic, texts in ((g.topic, ['Eight', 'Ocho', 'Eight again', 'Ocho otra vez']),
                             (other, ['Nine', 'Nueve', 'Nine again', 'Nueve otra vez'])):
            events = g.mine(topic)
            originals = [e['text'].split(' [')[0] for e in events if e['kind'] == 'original']
            replies = [e['text'] for e in events if e['kind'] == 'reply']
            assert originals == texts[0::2], (topic, kinds(events))
            assert len(replies) == 2 and all(t in r for t, r in zip(texts[1::2], replies)), (topic, replies)
            assert [(i['role'], i.get('receipt')) for i in g.thread(events)] == [
                ('user', 'done'), ('assistant', None)] * 2, g.thread(events)
        keys = [(source, key, kind) for _, source, key, kind, _, _ in g.rows()]
        assert len(keys) == len(set(keys)), keys
        assert {k.split('/', 2)[1] for _, k, _ in keys} == {f'{CHAT}:{THREAD}', f'{CHAT}:{THREAD + 1}'}, keys


MARKER = 'internal-request-marker-2967'


def internal_hidden():
    with Gateway() as g, rig(g, cross_engine=True) as x:
        x.flag('admit', x.key, 'old', 'session_request', 'return', 'instruction:i1', json.dumps({
            'instruction': 'i1', 'text': f'Private request {MARKER} [fixture:reply=internal-answer-2967]',
            'from': f'{CHAT}:7', 'from_name': 'Integradora', 'obligation': 'ob1', 'parent': None}))
        wait('the internal request answered', lambda: [o for o in x.observe()['originals']
                                                      if MARKER in o['text'] and o['outcome'] == 'settled'])
        x.say('Mine [fixture:reply=Visible,private=200]')
        wait('the answer in the stream', lambda: any(
            (e['doc'] or {}).get('phase') == 'answered' for e in g.mine()))
        obs = x.observe()
        internal = {a['turn'] for o in obs['originals'] if MARKER in o['text'] for a in o['attempts']}
        mine = {a['turn'] for o in obs['originals'] if o['text'].startswith('Mine') for a in o['attempts']}
        assert internal and not internal & mine, (internal, mine)
        rows = g.rows()
        texts = [text or '' for *_, text, _ in rows]
        assert not any(MARKER in t or 'internal-answer-2967' in t for t in texts), rows
        assert not any('Private note for 200' in t for t in texts), rows
        assert not any(json.loads(doc or '{}').get('local_turn') in internal for *_, doc in rows), rows
        assert any(t.startswith('Mine') for t in texts) and any('Visible' in t for t in texts), rows
        assert [(i['role'], i.get('receipt')) for i in g.thread()] == [('user', 'done'), ('assistant', None)], g.thread()


def unbound():
    with Gateway(creator=200) as g, rig(g) as x:
        assert g.topic is None, g.topics
        x.say('Nobody may read this here [fixture:reply=Nor this]')
        wait('the answer on Telegram', lambda: x.texts('Nor this'))
        o = wait('settled', lambda: [o for o in x.observe()['originals'] if o['outcome'] == 'settled'])
        assert o, o
        time.sleep(3)
        assert g.rows() == [], g.rows()
        assert [e for e in g.stream() if e['session_id'] == g.moved] == []


def settled_by_hand():
    with Gateway() as g, late_rig(app_stream={'store': str(g.db)}) as x:
        for how, text, reply in (('arrived', 'First', 'Perdido uno'), ('send_again', 'Second', 'Perdido dos')):
            x.bot.drop_when = lambda body, reply=reply: reply in body.get('text', '')
            x.say(f'{text} [fixture:reply={reply}]')
            lost = wait('the answer uncertain', lambda reply=reply: [
                d for d in x.observe()['deliveries'] if d['state']['state'] == 'uncertain' and reply in d['text']], 60)[0]
            x.bot.drop_when = None
            events = g.until('its message', lambda m, text=text: text in said(m))
            assert user(g.thread(events), text).get('receipt') != 'done', events
            code, out = operator(x, 'deliveries')
            revision = next(d for d in json.loads(out)['uncertain'] if d['id'] == lost['id'])['revision']
            code, out = operator(x, 'deliveries', '--resolve', lost['id'], '--revision', revision,
                                 '--as', how, '--reason', 'looked in the topic')
            assert code == 0, out
            events = g.until('the end of its message', lambda m, text=text: user(g.thread(m), text).get('receipt') == 'done')
        assert len([e for e in events if e['kind'] == 'reply' and 'Perdido' in e['text']]) == 2, kinds(events)
        assert not any(i['pending'] for i in g.thread(events) if i['role'] == 'user'), g.thread(events)
        # Only the one that Telegram acknowledged has its receipt; the other says who ended it.
        ended = [e['doc'].get('by_hand') for e in events if (e['doc'] or {}).get('published')]
        receipts = [bool(o['receipts']['publication']) for o in x.observe()['originals']]
        assert (ended, receipts) == (['settled', None], [False, True]), (ended, receipts)
        x.restart()
        time.sleep(3)
        assert g.mine() == events, kinds(g.mine())


def files_both_ways():
    body = b'%PDF of the person'
    with Gateway() as g, rig(g) as x:
        g.provider.receiver['engine_flag'] = {'store': str(x.root / 'flag.sqlite')}
        x.bot.files['up'] = body
        document = {'file_id': 'up', 'file_size': len(body), 'file_name': 'plano ñ.pdf', 'mime_type': 'application/pdf'}
        x.say(document=document, caption='Look [fixture:file=modelo ñ.glb]')
        events = g.until('the turn', done(1))
        named = [(e, f) for e in events for f in (e['doc'] or {}).get('files', [])]
        want = [('original', 'plano ñ.pdf', 'application/pdf', body),
                ('reply', 'modelo ñ.glb', 'application/octet-stream', 'modelo ñ.glb'.encode())]
        assert [(e['kind'], f) for e, f in named] == [
            (kind, {'name': name, 'media_type': media, 'bytes': len(data), 'sha256': hashlib.sha256(data).hexdigest()})
            for kind, name, media, data in want], named
        # What the model is told of the file is not for the person, who sees it listed.
        assert named[0][0]['text'] == 'Look [fixture:file=modelo ñ.glb]', named[0][0]
        assert '[Gateway kept the Telegram document' in x.observe()['originals'][0]['text']

        def read(event, sha):
            return g.client.get(f"/api/gateway/v1/stream/{event['seq']}/files/{sha}", headers=g.headers)
        for (event, ref), (*_, data) in zip(named, want):
            got = read(event, ref['sha256'])
            assert (got.status_code, got.content) == (200, data), got
        (one, up), (_, down) = named
        assert read(one, down['sha256']).status_code == 404, 'by an event that does not name it'
        with closing(sqlite3.connect(g.db)) as db, db:
            db.execute('UPDATE integrator_stream SET human_id=101 WHERE seq=?', (one['seq'],))
        assert read(one, up['sha256']).status_code == 404, "another person's"
        (x.root / 'flag.sqlite.files' / down['sha256']).unlink()
        assert read(named[1][0], down['sha256']).status_code == 410
        assert down in next(e for e in g.mine() if e['seq'] == named[1][0]['seq'])['doc']['files']


LONG = 'ñandú y más ' * 340  # 4080 characters: one message of Telegram, over the stream's bound.


def long_answer(g, x, count=1):
    x.say(f'Tell me all {count} [fixture:reply={LONG}]')
    events = g.until('the long answer', done(count))
    return [e for e in events if e['kind'] == 'reply'][-1]


def whole(g, event):
    got = g.client.get(f"/api/gateway/v1/stream/{event['seq']}/text", headers=g.headers)
    assert got.status_code == 200, got.text
    return got.json()['text']


def cut_answer():
    with Gateway() as g, rig(g) as x:
        reply = long_answer(g, x)
        text = whole(g, reply)
        assert len(text) > 4000 and LONG.strip() in text and reply['text'] == text, len(text)
        assert reply['doc']['chars'] == len(text) and 'cut' not in reply['doc'] and 'whole' not in reply, reply
        # The original has the same words: the same page, and the same read.
        original = next(e for e in g.mine() if e['kind'] == 'original')
        assert 'cut' not in original['doc'] and LONG in original['text'] and whole(g, original) == original['text'], original
        x.restart()
        time.sleep(3)
        assert whole(g, reply) == text


def asked_in_the_app(g, x, reply, n):
    """Its answer goes to the app's general; its row, and the text the core has."""
    x.flag('admit', x.key, 'old', 'web', 'human', f'web:in-{n}', json.dumps({
        'client_id': f'in-{n}', 'text': f'From the app [fixture:reply={reply}]', 'author': 100,
        'return': {'surface': 'web', 'conversation': f'{CHAT}:1', 'message': f'in-{n}'}}))
    def rows(events):
        return [e for e in events if e['kind'] == 'reply' and e['doc']['delivery'] in ids]
    ids = {d['id']: d['text'] for d in wait('the answer handed to the app', lambda: [
        d for d in x.observe()['deliveries'] if d['destination']['surface'] == 'web' and d['state']['state'] == 'published'
        and d['destination']['message'] == f'in-{n}' and d['kind'] == 'answer'])}
    [event] = rows(g.until('its row', rows))
    return event, ids[event['doc']['delivery']]


ECHO = '#Topic: ' * 500 + 'FINAL'


def cut_answer_in_the_app():
    with Gateway() as g, rig(g) as x:
        event, text = asked_in_the_app(g, x, ECHO, 1)
        assert text.count('FINAL') == 1 and event['text'] == text and 'cut' not in event['doc'], event
        assert whole(g, event) == text, whole(g, event)[-40:]


def named_in_its_place():
    words = {'program': str(pathlib.Path(sys.argv[2]).resolve()), 'profile': 'words', 'args': []}
    with Gateway() as g, rig(g, adapter=words) as x:
        x.flag('admit', x.key, 'old', 'web', 'human', 'web:in-1', json.dumps({
            'client_id': 'in-1', 'text': 'Build it [fixture:texts=I look first.+It is built.,every=3000,linger=4000]',
            'author': 100, 'return': {'surface': 'web', 'conversation': f'{CHAT}:1', 'message': 'in-1'}}))

        def answers(events):
            """What the app has as the answer: its own rows, and those that are named."""
            return [e['doc'].get('answer') or e['doc']['delivery'] for e in events if e['source'] == 'core_deliveries'
                    and (e['doc'].get('answer') or e['doc'].get('kind') == 'answer')]
        events = g.until('the first text in the app', lambda m: any(e['kind'] == 'reply' for e in m))
        assert not answers(events), kinds(events)
        events = g.until('the answer', lambda m: answers(m) and 'completed' in str(kinds(m)))
        said = [e for e in events if e['kind'] == 'reply']
        assert [e['text'] for e in said] == ['I look first.', 'It is built.'], kinds(events)
        assert answers(events) == [said[-1]['doc']['delivery']] and len(said) == 2, kinds(events)
        x.restart()
        time.sleep(3)
        assert g.mine() == events, kinds(g.mine())


def beside_the_earlier_release():
    with Gateway() as g, rig(g) as x:
        def conflicts():
            return (x.root / 'entry.log').read_text().count('already holds another row')
        reply = long_answer(g, x)
        text = whole(g, reply)
        x.entry.kill()
        x.entry.wait(10)
        x.start(EARLIER / 'daimon-entry')
        again = long_answer(g, x, 2)
        app, app_text = asked_in_the_app(g, x, ECHO, 1)
        x.bot.files['up'] = b'%PDF'
        x.say(document={'file_id': 'up', 'file_size': 4, 'file_name': 'p.pdf', 'mime_type': 'application/pdf'}, caption='See')
        noted = next(e for e in g.until('the file', done(3)) if (e['text'] or '').startswith('See'))
        # An earlier one that left the note of the file in the text also cut the long ones.
        cuts = '[Gateway kept' in noted['text']
        told = conflicts()
        assert again['seq'] > reply['seq'] and 'cut' not in again['doc'], again
        before = g.mine()
        g.j.start()
        g.j.wait_control_socket(g.j.socket)
        g.j.admit('Seed owned native context', topic=7)
        wait('a row of the Gateway', lambda: [e for e in g.stream() if e['source'] == 'interaction_native_messages'
                                              or e['source'] == 'turns'], 60)
        g.j.stop()
        assert g.mine() == before, kinds(g.mine())
        out = g.j.root / 'exported.json'
        done_ = subprocess.run([OLD, 'continuity', 'export', '--store', str(g.db), '--topic', f'{CHAT}:{THREAD}',
                                '--out', str(out), '--floor-gb', '0'], capture_output=True, text=True, timeout=60)
        assert done_.returncode == 0 and out.exists(), done_.stdout + done_.stderr
        x.restart()
        third = long_answer(g, x, 4)
        assert noted in g.mine()
        assert third['text'] == whole(g, third) and 'cut' not in third['doc'] and whole(g, reply) == text, third
        # What the earlier one cut is whole now too.
        assert LONG.strip() in whole(g, again)
        assert whole(g, app) == app_text and 'cut' not in app['doc'], app
        # It only says that it finds the cut rows other than it writes them.
        assert conflicts() == told == (2 if cuts else 0), (x.root / 'entry.log').read_text()


def the_order_of_the_being_beside_the_earlier():
    """Each row of a conversation of the core is in the order of the being, with the number that it has in the app's table and the
    document that has its words, also those of a time when the earlier release served."""
    with Gateway() as g, rig(g) as x:
        index = g.db.with_name('being-stream.sqlite3')

        def ready():
            """Whether the entry made it: who looks neither makes it nor changes it."""
            if not index.is_file():
                return False
            with closing(sqlite3.connect(f'file:{index}?mode=ro', uri=True, timeout=20)) as db:
                return bool(db.execute("SELECT 1 FROM sqlite_schema WHERE name='being'").fetchone())

        def orders():
            with closing(sqlite3.connect(g.db, timeout=20)) as db:
                table = db.execute("SELECT seq, kind, source_key, at, doc FROM integrator_stream WHERE source LIKE 'core_%' ORDER BY seq").fetchall()
            with closing(sqlite3.connect(f'file:{index}?mode=ro', uri=True, timeout=20)) as db:
                mine = db.execute('SELECT seq, kind, key, at, links FROM stream ORDER BY seq').fetchall()
                words = db.execute('SELECT seq, shown, core, doc, id, part FROM stream ORDER BY seq').fetchall()
            return table, mine, words

        def asks(n):
            x.say(f'Ask {n} [fixture:reply=Answer {n}]')
            g.until(f'answer {n}', done(n))

        def whole_again(what):
            wait(what, lambda: ready() and (found := orders())[0] == found[1], 20)
            _, mine, words = orders()
            there = set(core_sql(x, "SELECT kind, id FROM docs WHERE kind IN ('original', 'delivery')"))
            kinds = {'original': 'original', 'reply': 'delivery'}
            for (seq, kind, key, _, _), (its, shown, *its_words) in zip(mine, words, strict=True):
                one = (kinds.get(kind), key.rsplit('/', 1)[1])
                assert (seq, shown) == (its, x.key), (seq, its, shown)
                if kind == 'status':
                    assert its_words == [None] * 4, (key, its_words)
                else:
                    assert one in there and its_words == [x.key, *one, None], (key, its_words)
            return mine

        asks(1)
        first = whole_again('the order of the being has the rows of the app')
        x.entry.kill()
        x.entry.wait(10)
        x.start(EARLIER / 'daimon-entry')
        asks(2)
        table, mine, _ = orders()
        # One that does not know the order of the being leaves it as it was; one that does goes on with it.
        assert len(table) > len(first) and (mine == first or whole_again('the earlier release goes on with the order') is not None)
        x.restart()
        second = whole_again('what the earlier release wrote is in the order of the being, with nothing new')
        assert second[:len(first)] == first and len(second) >= len(table)
        asks(3)
        third = whole_again('and it goes on')
        assert third[:len(second)] == second and len(third) > len(second)
        assert 'being-stream' not in (x.root / 'entry.log').read_text(), (x.root / 'entry.log').read_text()


def quota_retry():
    with Gateway() as g, rig(g) as x:
        x.say('Needs quota [fixture:quota_once,hold]')
        wait('the quota notice on Telegram', lambda: x.texts('quota'))

        def retried():
            [o] = [o for o in x.observe()['originals'] if o['text'].startswith('Needs quota')]
            turns = [a['turn'] for a in o['attempts']]
            return turns if len(turns) >= 2 and o['outcome'] == 'in_flight' else None
        turns = wait('the retry running', retried)

        def working():
            [user] = [i for i in g.thread() if i['role'] == 'user']
            return user if user.get('turn') == turns[-1] else None
        # The retry is the original's own status in its own turn, not the
        # refused turn's phase again.
        user = wait('the message on its retry turn', working)
        assert user.get('receipt') == 'working', user
        x.say('/stop', control={'command': '/stop', 'args': ''})
        g.until('the retry interrupted', lambda m: any(
            (e['doc'] or {}).get('status') == 'interrupted' and (e['doc'] or {}).get('local_turn') == turns[-1]
            for e in m))
        [user] = [i for i in g.thread() if i['role'] == 'user']
        assert user.get('receipt') != 'done', user


def notice_on_turn():
    tunables = {'turn_deadline_ms': 1500, 'interrupt_grace_ms': 400, 'retry_backoff_ms': 400}
    with Gateway() as g, rig(g, core=tunables) as x:
        x.say('Work without a sign [fixture:hold]')
        events = g.until('the deadline notice and the turn ended', lambda m: any(
            e['kind'] == 'reply' and (e['doc'] or {}).get('kind') == 'notice' for e in m) and any(
            (e['doc'] or {}).get('status') == 'interrupted' for e in m))
        assert not [e for e in events if (e['doc'] or {}).get('kind') == 'answer'], kinds(events)
        # What the app showed at every moment: the notice answers nothing.
        for end in range(1, len(events) + 1):
            [user] = [i for i in g.thread(events[:end]) if i['role'] == 'user']
            assert user.get('receipt') != 'done', (end, user, kinds(events[:end]))
        notice = next(i for i, e in enumerate(events) if (e['doc'] or {}).get('kind') == 'notice')
        assert events[notice]['doc']['local_turn'] is None, events[notice]


def prefixes(g, events, holds):
    """`holds(items)` at every prefix of the topic's stream."""
    for end in range(1, len(events) + 1):
        items = g.thread(events[:end])
        assert holds(items), (end, items, kinds(events[:end]))


def user(items, start):
    return next(i for i in items if i['role'] == 'user' and i['text'].startswith(start))


def held_notice():
    with Gateway() as g, rig(g) as x:
        x.say('/stop', control={'command': '/stop', 'args': ''})
        x.say('Waiting while stopped')
        g.until('the held message', lambda m: [i for i in g.thread(m) if i.get('receipt') == 'held'])
        x.say('/frobnicate', control={'command': '/frobnicate', 'args': ''})
        events = g.until('a turnless notice', lambda m: any(
            e['kind'] == 'reply' and (e['doc'] or {}).get('kind') == 'notice' for e in m))
        notice = next(e for e in events if e['kind'] == 'reply')
        assert notice['doc']['local_turn'] is None, notice
        time.sleep(2)
        events = g.mine()
        prefixes(g, events, lambda items: not [i for i in items if i['role'] == 'user'] or
                 user(items, 'Waiting').get('receipt') in ('received', 'held'))
        assert user(g.thread(events), 'Waiting')['receipt'] == 'held', g.thread(events)


def late_steer():
    with Gateway() as g, rig(g) as x:
        x.say('First [fixture:slow=2500,steer_ack_late,reply=Uno]')
        wait('the turn running', lambda: any(t['state'] == 'running' for t in x.observe()['turns']))
        x.say('Second, steered')

        def settled():
            obs = x.observe()
            mine = [o for o in obs['originals'] if o['text'].startswith(('First', 'Second'))]
            return len(mine) == 2 and all(o['receipts'].get('publication') for o in mine)
        wait('both answered by the one answer', settled, 60)
        time.sleep(2)
        events = g.mine()
        # A restart writes the history again: every row is a replay (the
        # answer's coverage grew from one original to two after it was
        # written), and the answer stays one reply.
        before = g.rows()
        x.restart()
        x.say('After the restart [fixture:reply=Tres]')
        g.until('the next answer', lambda m: any('Tres' in (e['text'] or '') for e in m))
        time.sleep(2)
        log = (x.root / 'entry.log').read_text()
        assert 'already holds another row' not in log, log[-2000:]
        after = g.rows()
        assert after[:len(before)] == before
        replies = [r for r in after if r[3] == 'reply' and 'Uno' in (r[4] or '')]
        assert len(replies) == 1, replies
        # Neither message is done before its own answered status, at any
        # prefix of what the app read.
        ids = {e['text'].split(' ')[0].rstrip(','): (e['doc'] or {})['input_id']
               for e in events if e['kind'] == 'original'}
        published = {(e['doc'] or {}).get('input_id'): i for i, e in enumerate(events)
                     if (e['doc'] or {}).get('published') is True}
        for end in range(1, len(events) + 1):
            for item in g.thread(events[:end]):
                if item['role'] == 'user' and item.get('receipt') == 'done':
                    which = ids[item['text'].split(' ')[0].rstrip(',')]
                    assert published.get(which, len(events)) < end, (end, item, kinds(events[:end]))
        assert set(published) >= set(ids.values()), (ids, kinds(events))
        assert [i.get('receipt') for i in g.thread(events) if i['role'] == 'user'] == ['done', 'done'], g.thread(events)


def acknowledged_only():
    with Gateway() as g, rig(g) as x:
        # Pending: the Bot API holds every write for a while (429).
        x.bot.retry_after = 4
        x.bot.limit_when = lambda method, body: method == 'sendMessage' and 'Mundo' in body.get('text', '')
        x.say('Hola [fixture:reply=Mundo]')
        wait('the answer held by the Bot API', lambda: any(w['x_limited'] for w in x.bot.writes))
        assert any(d['state']['state'] in ('pending', 'sending') for d in x.observe()['deliveries'])
        time.sleep(2)
        events = g.mine()
        assert not [e for e in events if e['kind'] == 'reply'], kinds(events)
        assert user(g.thread(events), 'Hola').get('receipt') != 'done', g.thread(events)
        events = g.until('its answered status', lambda m: any((e['doc'] or {}).get('published') for e in m))
        assert [e for e in events if e['kind'] == 'reply'], kinds(events)
        at = next(i for i, e in enumerate(events) if (e['doc'] or {}).get('published'))
        for end in range(1, at + 1):
            [item] = [i for i in g.thread(events[:end]) if i['role'] == 'user']
            assert item.get('receipt') != 'done', (end, item, kinds(events[:end]))
        assert user(g.thread(events), 'Hola')['receipt'] == 'done'
        # Sending, then lost: handed to Telegram, never acknowledged.
        x.bot.release.clear()
        x.bot.hold_when = lambda body: 'Perdido' in body.get('text', '')
        x.say('Otra [fixture:reply=Perdido]')
        wait('the answer sending', lambda: any(
            d['state']['state'] == 'sending' and 'Perdido' in d['text'] for d in x.observe()['deliveries']))
        time.sleep(2)
        assert not [e for e in g.mine() if e['kind'] == 'reply' and 'Perdido' in (e['text'] or '')], kinds(g.mine())
        x.bot.release.set()
        wait('the lost answer uncertain', lambda: any(
            d['state']['state'] == 'uncertain' and 'Perdido' in d['text'] for d in x.observe()['deliveries']), 60)
        time.sleep(2)
        events = g.mine()
        assert not [e for e in events if e['kind'] == 'reply' and 'Perdido' in (e['text'] or '')], kinds(events)
        assert user(g.thread(events), 'Otra').get('receipt') != 'done', g.thread(events)
        # Two parts, the second lost: the first is shown, the message is not done.
        seen = []

        def second(body):
            if 'Dos partes' in body.get('text', '') or seen:
                seen.append(body.get('text', ''))
            return len(seen) == 2
        x.bot.drop_when = second
        x.say('Dos partes [fixture:parts=2]')
        wait('a part uncertain', lambda: any(d['state']['state'] == 'uncertain' and d['parts'] == 2
                                             for d in x.observe()['deliveries']), 60)
        time.sleep(2)
        events = g.mine()
        parts = [e for e in events if e['kind'] == 'reply' and (e['doc'] or {}).get('parts') == 2]
        assert len(parts) == 1, kinds(events)
        assert user(g.thread(events), 'Dos partes').get('receipt') != 'done', g.thread(events)


def switched_on_late():
    with Gateway() as g, Rig() as x:
        answer_to(x, 'Before the switch', 'Antes')
        x.say('/stop', control={'command': '/stop', 'args': ''})
        x.say('Waits across the switch [fixture:reply=Durante]')
        wait('the held message', lambda: any('Waits across' in o['text'] for o in x.observe()['originals']))
        time.sleep(1)
        assert not x.texts('Durante'), 'the stopped conversation answered'
        switch_on(g, x)
        x.say('/resume', control={'command': '/resume', 'args': ''})
        wait('the held message answered', lambda: x.texts('Durante'))
        x.say('After the switch [fixture:reply=Despues]')

        def both(events):
            return sum((e['doc'] or {}).get('phase') == 'answered' for e in events) == 2
        g.until('both answers in the stream', both)
        x.restart()
        time.sleep(3)
        events = g.mine()
        said = [e['text'].split(' [')[0] for e in events if e['kind'] == 'original']
        assert said == ['Waits across the switch', 'After the switch'], kinds(events)
        assert not [e for e in events if 'Antes' in (e['text'] or '')], kinds(events)
        assert both(events), kinds(events)


def switch_on(g, x, start=True):
    entry = x.root / 'entry.json'
    entry.write_text(json.dumps({**json.loads(entry.read_text()), 'app_stream': {'store': str(g.db)}}))
    if start:
        x.restart()


def late_rig(**more):
    """The entry with no stream yet, and an operator's secret."""
    def secret(root):
        (root / 'control').write_text('k' * 48)
        (root / 'control').chmod(0o600)
        return str(root / 'control')
    return Rig(control_secret=secret, **more)


def operator(x, command, *more):
    p = subprocess.run([str(BIN / 'daimon-entry'), command, str(x.root / 'entry.json'), *more],
                       capture_output=True, text=True, timeout=30)
    return p.returncode, p.stdout + p.stderr


def health(x):
    with urllib.request.urlopen(x.status + '/v1/health', timeout=10) as r:
        return json.loads(r.read())


def core_sql(x, sql):
    with closing(sqlite3.connect(x.root / 'entry' / 'core.sqlite', timeout=20)) as db, db:
        return db.execute(sql).fetchall()


def said(events):
    return [e['text'].split(' [')[0] for e in events if e['kind'] == 'original']


def done(count):
    return lambda events: sum((e['doc'] or {}).get('phase') == 'answered' for e in events) == count


def answer_to(x, text, reply):
    """Answered, and its receipt kept: an entry killed before that is right
    to call the delivery uncertain."""
    x.say(f'{text} [fixture:reply={reply}]')
    wait(f'{reply} acknowledged', lambda: x.texts(reply) and any(
        o['text'].startswith(f'{text} [') and o['receipts']['publication'] for o in x.observe()['originals']))


def uncertain_part():
    with Gateway() as g, late_rig() as x:
        answer_to(x, 'Before the switch', 'Antes')
        seen = []

        def second(body):
            if 'Dos partes' in body.get('text', '') or seen:
                seen.append(body.get('text', ''))
            return len(seen) == 2
        x.bot.drop_when = second
        x.say('Dos partes [fixture:parts=2]')
        lost = wait('a part uncertain', lambda: [d for d in x.observe()['deliveries']
                                                 if d['state']['state'] == 'uncertain'], 60)[0]
        x.bot.drop_when = None
        switch_on(g, x)
        time.sleep(3)
        code, out = operator(x, 'deliveries')
        assert code == 0, out
        revision = next(d for d in json.loads(out)['uncertain'] if d['id'] == lost['id'])['revision']
        code, out = operator(x, 'deliveries', '--resolve', lost['id'], '--revision', revision,
                             '--as', 'arrived', '--reason', 'seen in the topic')
        assert code == 0, out

        def both(events):
            return len([e for e in events if e['kind'] == 'reply' and e['doc'].get('parts') == 2]) == 2
        events = g.until('both parts', both)
        assert said(events) == ['Dos partes'], kinds(events)
        order = [e['kind'] for e in events if e['kind'] in ('original', 'reply')]
        assert order == ['original', 'reply', 'reply'], kinds(events)
        x.restart()
        time.sleep(3)
        assert g.mine() == events, kinds(g.mine())


def point_not_written():
    with Gateway() as g, late_rig() as x:
        answer_to(x, 'Before the switch', 'Antes')
        core_sql(x, """CREATE TRIGGER no_mark BEFORE INSERT ON meta WHEN NEW.key='mark:app-stream'
                       BEGIN SELECT RAISE(ABORT,'no room'); END""")
        switch_on(g, x)
        answer_to(x, 'While it is not written', 'Mientras')
        time.sleep(2)
        assert not g.mine(), kinds(g.mine())
        state = health(x)
        assert state['ok'] and 'not written yet' in state['app_stream']['writes_nothing'], state
        core_sql(x, 'DROP TRIGGER no_mark')
        events = g.until('what was answered meanwhile', done(1))
        assert said(events) == ['While it is not written'], kinds(events)
        assert health(x)['app_stream']['ok'], health(x)


def point_across_a_restart():
    """Review of 7cb095f8, 1: the answer is out and its receipt kept while
    the start was not written; the entry dies, and the next one can write."""
    with Gateway() as g, late_rig() as x:
        answer_to(x, 'Before the switch', 'Antes')
        core_sql(x, """CREATE TRIGGER no_mark BEFORE INSERT ON meta WHEN NEW.key='mark:app-stream'
                       BEGIN SELECT RAISE(ABORT,'no room'); END""")
        switch_on(g, x)
        answer_to(x, 'While it is not written', 'Mientras')
        assert not g.mine() and not health(x)['app_stream']['ok'], (kinds(g.mine()), health(x))
        x.entry.kill()
        x.entry.wait(10)
        core_sql(x, 'DROP TRIGGER no_mark')
        x.start()
        events = g.until('what was answered before the restart', done(1))
        assert said(events) == ['While it is not written'], kinds(events)
        assert health(x)['app_stream']['ok'], health(x)


def another_topics():
    """Review of 7cb095f8, 2: topic 9 on a copy of topic 8's directory."""
    with Gateway() as g, late_rig() as x, late_rig(thread=THREAD + 1) as y:
        other = g.topics[g.other]
        answer_to(x, 'Eight before', 'Ocho')
        switch_on(g, x)
        answer_to(x, 'Eight after', 'Ocho despues')
        g.until('topic 8 in the stream', done(1))
        for r in (x, y):
            r.entry.kill()
            r.entry.wait(10)
        for r in (x, y):  # its adapter outlives it for a moment, and still writes there
            wait('what the entry left has ended', lambda r=r: not own_processes.find(r.root / 'entry'))
        shutil.rmtree(y.root / 'entry')
        shutil.copytree(x.root / 'entry', y.root / 'entry')
        y.start()
        answer_to(y, 'Nine without the app', 'Nueve')
        switch_on(g, y)
        answer_to(y, 'Nine refused', 'Nueve otra vez')
        time.sleep(3)
        assert not g.mine(other), kinds(g.mine(other))
        state = health(y)
        assert state['ok'] and 'of another conversation' in state['app_stream']['writes_nothing'], state
        code, out = operator(y, 'app-stream', '--again', 'here', '--reason', 'a directory used again')
        assert code == 0, out
        answer_to(y, 'Nine from here', 'Nueve desde aqui')
        wait('what comes from here', lambda: done(1)(g.mine(other)))
        assert said(g.mine(other)) == ['Nine from here'], kinds(g.mine(other))
        assert said(g.mine()) == ['Eight after'], kinds(g.mine())


def another_owner():
    """Follow-up of #1932: the topic's session was made by someone else."""
    with Gateway(creator=300) as g, rig(g) as x:
        answer_to(x, 'Whose session is it', 'De otro')
        what = wait('what it waits for', lambda: health(x)['app_stream'].get('writes_nothing'))
        assert 'belongs to 300' in what and 'human here is 100' in what, what
        assert health(x)['ok'] and not g.rows(), (health(x), g.rows())
        with closing(sqlite3.connect(g.db)) as db:
            owner = db.execute('SELECT creator_user_id FROM sessions WHERE id=?', (g.moved,)).fetchone()
        assert owner == (300,), owner


def app_away():
    with Gateway() as g, late_rig() as x:
        answer_to(x, 'Before the switch', 'Antes')
        away = g.db.with_name('away.sqlite')
        g.db.rename(away)
        switch_on(g, x)
        answer_to(x, 'While the app is away', 'Mientras')
        x.restart()
        time.sleep(2)
        assert not health(x)['app_stream']['ok'], health(x)
        away.rename(g.db)
        events = g.until('what was answered meanwhile', done(1))
        assert said(events) == ['While the app is away'], kinds(events)


def lost_record():
    with Gateway() as g, late_rig() as x:
        answer_to(x, 'Before the switch', 'Antes')
        switch_on(g, x)
        answer_to(x, 'After the switch', 'Despues')
        before = g.until('its answer in the stream', done(1))
        time.sleep(2)
        before = g.mine()
        for n, spoil in enumerate(["DELETE FROM meta WHERE key='mark:app-stream'",
                                   "UPDATE meta SET value='{\"from\":0}' WHERE key='mark:app-stream'"]):
            x.entry.kill()
            x.entry.wait(10)
            core_sql(x, spoil)
            x.start()
            answer_to(x, f'While it is lost {n}', f'Perdido {n}')
            x.restart()
            time.sleep(3)
            assert g.mine() == before, kinds(g.mine())
            state = health(x)
            assert state['ok'] and not state['app_stream']['ok'], state
            assert operator(x, 'app-stream', '--again', 'after-last')[0] == 2
            code, out = operator(x, 'app-stream', '--again', 'after-last', '--reason', 'the record was lost')
            assert code == 0, out
            g.until('what was answered meanwhile', done(2 + n))
            time.sleep(2)
            before = g.mine()
            assert said(before) == ['After the switch', *(f'While it is lost {i}' for i in range(n + 1))], kinds(before)
            assert health(x)['app_stream']['ok'], health(x)
        x.restart()
        time.sleep(3)
        assert g.mine() == before, kinds(g.mine())
        assert not [e for e in before if 'Antes' in (e['text'] or '')], kinds(before)


def never_input():
    with Gateway() as g, rig(g) as x:
        x.say('Show it there too [fixture:reply=Shown in both]')
        wait('the answer in the stream', lambda: any(
            (e['doc'] or {}).get('phase') == 'answered' for e in g.mine()))
        kept(x)
        shown = g.mine()
        assert {'original', 'reply'} <= {e['kind'] for e in shown}, kinds(shown)
        x.restart()
        g.j.start()
        g.j.wait_control_socket(g.j.socket)
        time.sleep(5)
        assert g.mine() == shown, kinds(g.mine())
        took = [i['dedup'] for i in x.flag('journal', x.key)]
        read = [o['text'] for o in x.observe()['originals']]
        assert (len(took), len(read), len(x.observe()['turns'])) == (1, 1, 1), (took, read)
        assert len(x.texts('Shown in both')) == 1, 'published again'
        g.j.stop()
        with closing(sqlite3.connect(g.db)) as db:
            assert Gateway.counts(db) == g.sources, (Gateway.counts(db), g.sources)


def sent_to_others():
    with Gateway() as g, rig(g, matrix_publication=publication.setup,
                             publication_socket=lambda root: str(root / 'owner' / 'publication.sock')) as x:
        publication.serving(x)

        def commit(*parts, of=None, later=0):
            for index, text in enumerate(parts):
                echo = publication.request(index, text, len(parts), (of or parts[0]).encode(), later)
                receipt = publication.ok(x, 'matrix publication commit ' + publication.canonical(echo))
                publication.ok(x, f"matrix publication confirm {echo['publication_id']} {receipt['request_sha256']}")

        def journal(sql):
            with closing(sqlite3.connect(x.root / 'entry' / 'publications.sqlite', timeout=20)) as db, db:
                db.execute(sql)

        def store(sql):
            with closing(sqlite3.connect(g.db, timeout=20)) as db, db:
                db.execute(sql)

        def stream():
            return health(x)['app_stream']['ok']

        def echoes():
            return [e['text'] for e in g.mine() if (e['doc'] or {}).get('sent') == 'matrix']
        direct, tribe = ('Mensaje directo a Noodles\n\nHello',), ('Mensaje a la tribu\n\nThe tide ', 'is at nine.')
        x.say('Tell them [fixture:hold]')
        wait('the turn', lambda: any(t['state'] != 'finished' and not t.get('result') for t in x.observe()['turns']))
        commit(*direct)
        commit(*tribe)
        all_of_them = [''.join(direct), ''.join(tribe)]
        wait('both echoes', lambda: echoes() == all_of_them)
        # The core has the words of each, published, and the row says which they are.
        named = [e['doc']['delivery'] for e in g.mine() if (e['doc'] or {}).get('sent') == 'matrix']
        kept = {d['id']: d for d in x.observe()['deliveries']}
        assert [(kept[d]['text'], kept[d]['state']['state'], kept[d].get('turn')) for d in named] == [
            (text, 'published', None) for text in all_of_them], (named, kept)
        items = g.thread()
        assert [i['text'] for i in items if i.get('sent')] == all_of_them, items
        assert not any(i.get('spoken') or i.get('turn') for i in items if i.get('sent')), items
        [asked] = [i for i in items if i['text'].startswith('Tell them')]
        assert asked['pending'] and asked['receipt'] == 'working', asked
        x.say('/stop', control={'command': '/stop', 'args': ''})
        wait('the stop', lambda: any(c['stopped'] for c in x.observe()['conversations']))
        commit(*direct)
        x.restart()
        x.say('/resume', control={'command': '/resume', 'args': ''})
        x.say('Go on [fixture:reply=After the restart]')
        wait('the answer', lambda: any(e['text'] == 'After the restart' for e in g.mine()))
        assert echoes() == all_of_them, echoes()
        # Refused by the store, old, and then not readable: it is owed all along.
        ours = ('Mensaje a mis otros cuerpos\n\nHello, ', 'me\n<daimon-result>{"requests":[],"covered":[]}</daimon-result>')
        store("CREATE TRIGGER no_echo BEFORE INSERT ON integrator_stream WHEN NEW.source_key LIKE '%/matrix:%' "
              "BEGIN SELECT RAISE(ABORT,'not now'); END")
        commit(*ours)
        wait('the refusal', lambda: not stream())
        journal('UPDATE conversation_matrix_publications SET not_after_ms=1,confirmed_at_ms=1')
        assert publication.ok(x, 'matrix publication retire')['retired'] == 3, 'only what the app has'
        journal("UPDATE conversation_matrix_publications SET request=json_set(request,'$.part_count','two')")
        store('DROP TRIGGER no_echo')
        x.say('And now [fixture:reply=Only this]')
        wait('the answer', lambda: any(e['text'] == 'Only this' for e in g.mine()))
        assert echoes() == all_of_them and not stream(), (echoes(), health(x))
        journal("UPDATE conversation_matrix_publications SET request=json_set(request,'$.part_count',2)")
        wait('what was owed', lambda: echoes() == [*all_of_them, ''.join(ours)])
        wait('its health', stream)
        assert [i['text'] for i in g.thread() if i.get('sent')][-1] == ''.join(ours), g.thread()
        journal('UPDATE conversation_matrix_publications SET not_after_ms=1,confirmed_at_ms=1')
        assert publication.ok(x, 'matrix publication retire')['retired'] == 2

        # Each one is owed until its own row has all its words, whoever has its place.
        def owed():
            with closing(sqlite3.connect(x.root / 'entry' / 'publications.sqlite', timeout=20)) as db:
                return [r[0] for r in db.execute(
                    "SELECT substr(json_extract(p.request,'$.text'),-1) FROM conversation_matrix_publication_owed "
                    'JOIN conversation_matrix_publications AS p USING(sequence) ORDER BY sequence')]

        def put(column, was, now):
            store(f"UPDATE integrator_stream SET {column}='{now}' WHERE {column}='{was}'")
        journal('CREATE TRIGGER still BEFORE DELETE ON conversation_matrix_publication_owed '
                "BEGIN SELECT RAISE(ABORT,'not now'); END")
        long, short, same = 'a' * 4000, 'The short 2', 'The same 3'
        for text in (long + '1', short, same):
            commit(text)
        wait('their rows', lambda: echoes()[-3:] == [long + '1', short, same])
        assert owed() == ['1', '2', '3'], owed()
        x.entry.kill()
        x.entry.wait(10)
        journal('DROP TRIGGER still')
        put('whole', long + '1', long + '9')
        put('text', short, 'Other words')
        x.start()
        wait('what is there', lambda: owed() == ['1', '2'])
        wait('its health', lambda: not stream())
        journal('UPDATE conversation_matrix_publications SET not_after_ms=1,confirmed_at_ms=1')
        assert publication.ok(x, 'matrix publication retire')['retired'] == 1
        assert owed() == ['1', '2'], owed()
        put('whole', long + '9', long + '1')
        put('text', 'Other words', short)
        wait('what was owed', lambda: owed() == [])
        wait('its health', stream)
        # One key, two obligations: the second is not there by the first one's row.
        commit('One 4', of='one binding')
        wait('the first', lambda: echoes()[-1] == 'One 4' and owed() == [])
        commit('Another 5', of='one binding', later=1)
        commit('A last 6')
        wait('the last', lambda: echoes()[-1] == 'A last 6' and owed() == ['5'])
        assert not stream() and 'Another 5' not in echoes(), (echoes(), health(x))


def sent_to_others_beside_the_earlier():
    """The earlier release opens a conversation that has what the being sent as documents of the core: it shows each once, gives
    none of them to Telegram, and what goes out meanwhile is there once too."""
    with Gateway() as g, rig(g, matrix_publication=publication.setup,
                             publication_socket=lambda root: str(root / 'owner' / 'publication.sock')) as x:
        publication.serving(x)

        def commit(text):
            echo = publication.request(0, text, 1, text.encode(), 0)
            receipt = publication.ok(x, 'matrix publication commit ' + publication.canonical(echo))
            publication.ok(x, f"matrix publication confirm {echo['publication_id']} {receipt['request_sha256']}")

        def echoes():
            return [e['text'] for e in g.mine() if (e['doc'] or {}).get('sent') == 'matrix']

        def kept():
            return [json.loads(body) for [body] in core_sql(x, "SELECT body FROM docs WHERE kind='delivery' AND id LIKE 'm-%'")]
        x.say('Hello [fixture:reply=Hi]')
        g.until('the answer', lambda m: any(e['text'] == 'Hi' for e in m))
        commit('The tide is at nine')
        g.until('the echo', lambda _: echoes() == ['The tide is at nine'])
        [one] = kept()
        assert (one['text'], one['destination']['surface'], one['state']['state']) == ('The tide is at nine', 'matrix', 'published'), one
        x.entry.kill()
        x.entry.wait(10)
        x.start(EARLIER / 'daimon-entry')
        publication.serving(x)
        commit('And again at ten')
        x.say('Still there? [fixture:reply=Here]')
        g.until('the answer', lambda m: any(e['text'] == 'Here' for e in m))
        both = ['The tide is at nine', 'And again at ten']
        g.until('both echoes', lambda _: echoes() == both)
        x.restart()
        publication.serving(x)
        commit('Good night')
        g.until('the last', lambda _: echoes() == [*both, 'Good night'])
        assert sorted(d['text'] for d in kept()) == ['Good night', 'The tide is at nine'], kept()
        assert [e['text'] for e in g.mine()].count('The tide is at nine') == 1, g.mine()
        assert not x.texts('tide') and not x.texts('Good night'), 'Matrix words went to Telegram'
        assert health(x)['app_stream']['ok'], health(x)


def heard_aloud():
    releases = Releases(new=BIN)  # noqa: F841 - its folder is there while this is
    with Gateway() as g, rig(g, core={'automatic_limit': 2}) as x:
        x.say('Hello [fixture:reply=Hi]')
        wait('the first answer', lambda: x.texts('Hi'))
        at = int(time.time() * 1000)

        def hear(key, text, **more):
            x.flag('heard', x.key, key, json.dumps({'text': text, 'place': 'kitchen', 'microphone': 'table', 'at': at, **more}))

        def chat():
            with x.bot.lock:
                return [m['text'] for m in x.bot.sent]

        def done(events, text):
            ids = [e['doc']['input_id'] for e in events if e['kind'] == 'original' and e['text'].startswith(text)]
            return len(ids) == 1 and any(e['doc'].get('published') and e['doc']['input_id'] == ids[0] for e in events)
        first = 'Are you there? [fixture:reply=Here I am]'
        for _ in range(2):
            hear('mic:1', first, seems='Ana', sure=0.82)
        events = g.until('the answer in the app', lambda m: done(m, 'Are you there?'))
        [came] = [e for e in events if e['text'] == first]
        doc = came['doc']
        assert (came['source'], doc['role'], doc['channel'], doc['client']) == ('core_originals', 'peer', 'heard', {'surface': 'heard'}), came
        assert doc['heard'] == {'place': 'kitchen', 'microphone': 'table', 'at': at, 'seems': 'Ana', 'sure': 0.82}, came
        [answer] = [e for e in events if e['kind'] == 'reply' and 'Here I am' in e['text']]
        assert answer['doc']['kind'] == 'answer' and answer['doc']['asked_by'] == {'kind': 'heard'}, answer
        item = g.thread()[2]
        assert (item['role'], item['receipt']) == ('user', 'done') and item['from'].startswith('Heard in kitchen (table)'), item
        # In Telegram the same, and the answer after it.
        shown = chat()
        assert len(shown) == 3 and shown[1].startswith('Oído en kitchen (table) · ') and 'parece Ana (82 %)\n' + first in shown[1], shown
        assert 'Here I am' in shown[2], shown
        seen = x.observe()
        [heard] = [o for o in seen['originals'] if o['text'] == first]
        assert heard['author']['kind'] == 'module' and heard['answers'] == 1, heard
        assert [t['originals'] for t in seen['turns']].count([heard['id']]) == 1 and len(seen['turns']) == 2, seen['turns']
        kept(x)
        x.restart()
        hear('mic:1', first, seems='Ana', sure=0.82)
        hear('mic:2', 'And now? [fixture:reply=Still here]')
        g.until('the second answer', lambda m: done(m, 'And now?'))
        assert len(x.observe()['turns']) == 3 and len(x.texts(first)) == 1, chat()
        # The limit: one more waits, and that is said in the conversation.
        hear('mic:3', 'Once more? [fixture:reply=Yes]')
        reason = '2 turns on what a microphone heard'
        wait('the notice', lambda: x.texts(reason))
        g.until('the notice in the app', lambda m: [e['doc']['kind'] for e in m if e['kind'] == 'reply' and reason in e['text']] == ['notice'])
        time.sleep(2)
        assert len(x.observe()['turns']) == 3 and len(x.texts('Paused:')) == 1 and not x.texts('Yes\n'), chat()
        x.say('It is me [fixture:reply=Good]')
        g.until('the one that waited', lambda m: done(m, 'Once more?'))
        assert len(x.observe()['turns']) == 5, x.observe()['turns']



def heard_for_the_being():
    """What names no conversation goes to the one that receives it, and its
    answer is read there piece by piece, as it is written."""
    releases = Releases(new=BIN)  # noqa: F841 - its folder is there while this is
    words = {'program': str(pathlib.Path(sys.argv[2]).resolve()), 'profile': 'words', 'args': []}
    with Gateway() as g, rig(g, adapter=words, core={'automatic_limit': 1}, door=lambda root: str(root / 'door.sock')) as x:
        cli = [str(BIN / 'daimon-engine-flag'), str(x.root / 'flag.sqlite')]

        def hear(key, text, code=0):
            given = {'text': text, 'place': 'kitchen', 'microphone': 'table', 'at': int(time.time() * 1000), 'seems': 'Ana', 'sure': 0.82}
            p = subprocess.run([*cli, 'heard', key, json.dumps(given)], capture_output=True, text=True, timeout=20)
            assert p.returncode == code, p.stdout + p.stderr
            return json.loads(p.stdout)

        def answer(key, after, wait_ms=20000):
            p = subprocess.run([*cli, 'heard-answer', x.key, key, str(after), str(wait_ms)], capture_output=True, text=True, timeout=40)
            return p.returncode, json.loads(p.stdout)
        assert 'none receives' in hear('mic:0', 'Hello?', code=1)['error']
        x.flag('receives', x.key, '2', '9')
        assert answer('mic:1', 0, 200) == (3, {'state': 'not_yet', 'as': 'not_here'})
        came = hear('mic:1', 'Are you there? [fixture:texts=I am here.+It is noon.,every=1500,linger=1500]')
        assert (came['conversation'], came['held']) == (x.key, False), came
        assert answer('mic:1', 0) == (0, {'state': 'piece', 'piece': 1, 'kind': 'text', 'text': 'I am here.'})
        assert [t['state'] for t in x.observe()['turns']] == ['running'], 'it waited for the end of the turn'
        code, late = answer('mic:1', 1, 100)
        assert (code, late) == (3, {'state': 'not_yet', 'as': 'working'}), late
        assert answer('mic:1', 1)[1]['text'] == 'It is noon.'
        assert answer('mic:1', 2) == (0, {'state': 'finished', 'as': 'answered', 'pieces': 2})
        # What the chat shows is the same.
        wait('the answer on Telegram', lambda: x.texts('It is noon.'))
        # The limit of automatic turns is of one: what is heard here is no such turn.
        hear('mic:2', 'And now? [fixture:texts=Still here.]')
        assert answer('mic:2', 0)[1]['text'] == 'Still here.'
        assert hear('mic:3', 'Once more? [fixture:texts=Yes.]')['held']
        wait('the limit told', lambda: x.texts('Kept: what the microphones hear'))
        wait('it is shown as kept', lambda: [m for m in x.texts('Once more?') if 'retenido' in m])
        assert answer('mic:3', 0, 500) == (3, {'state': 'not_yet', 'as': 'held'}) and len(x.observe()['turns']) == 2
        x.restart()
        assert answer('mic:3', 0, 500)[0] == 3 and len(x.texts('Kept: ')) == 1
        x.say('It is me [fixture:texts=Good.]')
        assert answer('mic:3', 0)[1]['text'] == 'Yes.'


def heard_together():
    """Two microphones hear the same call: one turn and one answer. What was
    heard of it begins what the model reads next, and the app has it."""
    releases = Releases(new=BIN)  # noqa: F841 - its folder is there while this is
    words = {'program': str(pathlib.Path(sys.argv[2]).resolve()), 'profile': 'words', 'args': []}
    with Gateway() as g, rig(g, adapter=words, door=lambda root: str(root / 'door.sock')) as x:
        def cli(*args, code=0):
            p = subprocess.run([str(BIN / 'daimon-engine-flag'), str(x.root / 'flag.sqlite'), *args], capture_output=True, text=True, timeout=40)
            assert p.returncode == code, p.stdout + p.stderr
            return json.loads(p.stdout)

        def hear(key, place, text):
            cli('heard', key, json.dumps({'text': text, 'place': place, 'microphone': 'table', 'at': int(time.time() * 1000)}))

        def answer(key, after):
            return cli('heard-answer', x.key, key, str(after), '20000')
        cli('receives', x.key, '9', '9')
        call = 'What time is it? [fixture:texts=I look.+It is noon.,every=2000,linger=2000]'
        hear('mic:1', 'the laboratory', call)
        assert answer('mic:1', 0)['text'] == 'I look.'
        hear('mic:2', 'the living room', call)
        assert answer('mic:2', 0) == {'state': 'joined', 'with': 'mic:1'}
        after, said = 1, []
        while (piece := answer('mic:1', after))['state'] == 'piece':
            said.append(piece['text'])
            after += 1
        assert piece == {'state': 'finished', 'as': 'answered', 'pieces': after} and 'It is noon.' in said[0], (said, piece)
        assert len(x.observe()['turns']) == 1, x.observe()['turns']
        assert 'mic:1' in cli('heard-receipt', x.key, 'mic:2', '1', 'spoken', code=1)['error']
        cli('heard-receipt', x.key, 'mic:1', '1', 'cut', 'noon', code=1)
        for state in ('recorded', 'already'):
            assert cli('heard-receipt', x.key, 'mic:1', '1', 'cut', 'I lo') == {'state': state}
        cli('heard-receipt', x.key, 'mic:1', '1', 'spoken', code=1)
        assert len(x.observe()['turns']) == 1, 'a receipt opened a turn'

        def aloud(events):
            return [e['doc'] for e in events if e['kind'] == 'status' and 'aloud' in e['doc']]
        events = g.until('what was heard, in the app', aloud)
        [doc] = aloud(events)
        assert (doc['aloud']['outcome'], doc['aloud']['text'], doc['aloud']['approximate']) == ('cut', 'I lo', True), doc
        [reply] = [e for e in events if e['kind'] == 'reply' and e['doc']['delivery'] == doc['delivery']]
        assert reply['text'] == 'I look.', reply
        x.say('And the day? [fixture:reply=Friday]')
        wait('the next answer', lambda: x.texts('Friday'))
        [record] = [json.loads(p.read_text()) for p in (x.root / 'entry' / 'adapter').glob('native-*.json')]
        [read] = [h['text'] for h in record['history'] if 'And the day?' in h['text']]
        assert '"I look.": cut, approximately after "I lo"' in read.split('And the day?')[0], read


if __name__ == '__main__':
    assert OLD, 'usage: j_app_stream.py <daimon-entry> <daimon-reference-adapter> <telecodex (release)>'
    if len(sys.argv) > 4:
        EARLIER = pathlib.Path(sys.argv[4]).resolve()
        run([('S26 the earlier entry and the Gateway go on where the whole text is', beside_the_earlier_release),
             ('S33 the order of the being has the rows of a time of the earlier release', the_order_of_the_being_beside_the_earlier),
             ('S34 what the being sent over Matrix is there once across a time of the earlier release', sent_to_others_beside_the_earlier)])
        sys.exit()
    run([("S1 a moved topic's message and answer reach the Mini App", answered),
         ("S2 a Stop's interrupted turn reaches the stream", stopped),
         ('S3 a restart adds nothing; a later turn follows in order', restarted),
         ("S4 only the moved topic's session, never the old engine's sources", isolated),
         ('S5 two entries with the same local ids each keep their topic, across restarts', two_entries),
         ('S6 an internal request and a part for another human are never copied', internal_hidden),
         ('S7 a topic without the paired human\'s binding gets no row', unbound),
         ('S8 a retry in a later turn is its own status, not the refused turn', quota_retry),
         ('S9 a notice on a turn completes nothing', notice_on_turn),
         ('S10 a held message stays held after a turnless notice', held_notice),
         ('S11 a late steer: each done by its own answer; a restart replays with no conflict', late_steer),
         ('S12 only acknowledged replies; done once the whole answer is acknowledged', acknowledged_only),
         ('S13 switched on late: what was open and what comes, never the past', switched_on_late),
         ('S14 a part uncertain at the switch, settled after it, comes with its question', uncertain_part),
         ('S15 the start not written: nothing goes out, the topic serves, nothing is lost', point_not_written),
         ('S16 the app away at the switch: the start stays where it was', app_away),
         ('S17 the record lost or not valid: refused and told, an operator goes on from the last row', lost_record),
         ('S18 answered while the start was not written, then a restart: it reaches the app', point_across_a_restart),
         ("S19 another topic's start in a copied directory: refused and told, nothing of before", another_topics),
         ("S20 a session of another owner: nothing written, said in health, its owner kept", another_owner),
         ('S21 what the app shows is never taken as input, by either engine', never_input),
         ('S22 what a turn says is in the app while it runs, and once', as_it_happens),
         ('S23 a delivery settled by hand ends the wait of its message', settled_by_hand),
         ('S24 a file of a message and of an answer, read by its event', files_both_ways),
         ('S25 an answer cut in its row is read whole', cut_answer),
         ('S27 one asked in the app too, exactly, before the Gateway shows it', cut_answer_in_the_app),
         ('S28 what the being sends over Matrix is there once, whole', sent_to_others),
         ('S29 the last words said to the app are its answer, once', named_in_its_place),
         ('S30 what a microphone heard comes in with its origin, and is answered once in the conversation', heard_aloud),
         ('S31 what is heard for the being goes where it was written, is read as it is answered, and waits past its limit', heard_for_the_being),
         ('S32 what two microphones hear at once is answered once, and the model and the app know what was heard of it', heard_together)])
