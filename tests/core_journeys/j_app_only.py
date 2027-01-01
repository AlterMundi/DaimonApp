#!/usr/bin/env python3
"""A being with no Telegram, served by the new core: the production entry
(docs/core-rewrite-entry.md, `app_home`), the real Gateway with Telegram off
and no token, and the real dashboard, which is how its person reaches it.
Everything runs beside a fake Bot API that has to be asked nothing.

The general (100:1) is served by one entry and the topic Beta (100:8) by
another, both with the general of the app as their home.

A1. the first message to the general, from the app: the page shows it as being
    worked on through the whole turn, then as answered; the answer is there
    once; and the page that loads later still has the message, once.
A2. "/stop" typed in the app ends the turn and holds the next message; the
    person is told, and "/resume" lets it go on. The same with the topic
    selected, which stops the topic and not the general.
A3. a message whose entry dies in the middle: it is answered once the entry is
    back, and it and its answer are there once.
A4. somebody else who writes through the app's door is not the paired person:
    the core has them as who they are, the model is told so, and nothing of it
    is in the person's stream. The Gateway takes nothing of theirs at all.
A5. a topic that a conversation asks for gets a number of this host, over every
    one that there is, and belongs to the new core.
A11. that topic, born on the new core and with no thread of the engine before, is
    one that the app can write to: it has a destination, and a message sent to
    it, and one with a file, reach it once each and are answered there.
A7. what the person says by voice is written down once, answered once and shown
    once.
A12. the same with a file: its words are there, and the file opens from where
    they are. A long one is whole, also what an earlier release kept cut.
A13. what it says on its own rounds, in the general and once somebody whom a round
    asked answers, says that it is not the person's; no page offers to hear it.
    So does what the one that was asked says once its own worker ends.
A8. an answer with a file: the file is there once, under its name, and the page
    opens its bytes.
A9. "/stop all" from the person's page pauses the general and the topic, which
    say so there; nothing they write is answered by a turn that goes on, and
    "/resume all" lets them go on. A device that is not the person's own session
    orders nothing.
A10. a message to a topic that the engine before still serves begins its move, and
    waits with it. That move does not end well: the engine before answers it,
    once.
A6. an entry whose configuration has both homes, or none, does not start and
    says why; the entry of an earlier release refuses the configuration.
A14. daimon-deploy's own canary, with the engine before switched off: its target
    is a conversation of the new core, served by this entry with the `canary`
    profile, that costs nothing. It proves the Gateway's door, the journal, the
    entry and the answer shown in the app, twice; with that entry gone it fails.
Z.  the Bot API was asked nothing.

usage: j_app_only.py <daimon-entry> <daimon-reference-adapter> <telecodex> <daimon-engine-flag>
"""
import contextlib
import hashlib
import json
import pathlib
import re
import sqlite3
import subprocess
import sys
import time
import urllib.parse
import urllib.request
import uuid

HERE = pathlib.Path(__file__).resolve().parent
sys.path[:0] = [str(HERE.parent), str(HERE)]
ENTRY, ADAPTER, OLD, FLAG = (str(pathlib.Path(p).resolve()) for p in sys.argv[1:5])

from acceptance import gated  # noqa: E402
from conversation_cold_entry_http_io import Browser, ColdEntry  # noqa: E402
from j_stop_all import releases  # noqa: E402

GENERAL, TOPIC = '100:1', '100:8'
RENDER = """const s=require(process.argv[1]);let input='';process.stdin.on('data',c=>input+=c);
process.stdin.on('end',()=>process.stdout.write(JSON.stringify(s.thread(JSON.parse(input)))));"""


def wait(what, pred, timeout=40):
    deadline = time.time() + timeout
    while time.time() < deadline:
        if v := pred():
            return v
        time.sleep(0.05)
    raise AssertionError(f'timed out waiting for {what}')


def cli(*args):
    p = subprocess.run(gated([FLAG, *map(str, args)]), capture_output=True, text=True, timeout=20)
    assert p.returncode == 0, p.stdout + p.stderr
    return json.loads(p.stdout)


def report(row, counts, want):
    assert counts == want, (row, counts)
    print(json.dumps({'row': row, **counts}), flush=True)


class Entry:
    def __init__(self, app, key, name, **settings):
        self.app, self.key, self.dir = app, key, app.root / f"entry-{key.replace(':', '-')}"
        self.proc, self.ready = None, app.root / f'{self.dir.name}.ready'
        self.path = app.root / f'{self.dir.name}.json'
        self.config = {
            'dir': str(self.dir), 'adapter': {'program': ADAPTER, 'profile': 'journey', 'args': []},
            'conversation': {'id': key, 'name': name, 'harness': 'reference'},
            'flag_store': str(app.store), 'app_home': GENERAL,
            'app_stream': {'store': str(app.db)},
            'status': '127.0.0.1:0', 'ready_file': str(self.ready),
            'human': '100', 'being': 'test-being', 'embodiment': 'test-body',
            'core': {'turn_deadline_ms': 20000, 'interrupt_grace_ms': 500, 'retry_backoff_ms': 400}, **settings}
        # Who the person is, by the name that the app and this host know.
        human = app.root / 'human.json'
        human.write_text(json.dumps({'name': 'The person', 'identifiers': [
            {'client': 'web', 'id': '100'}, {'client': 'local', 'id': '5f0c9b1e-0000-4000-8000-000000000001'}]}))
        human.chmod(0o600)
        self.config['human_identity'] = str(human)
        self.path.write_text(json.dumps(self.config))
        self.log = open(app.root / f'{self.dir.name}.log', 'ab')
        self.start()

    def start(self):
        self.ready.unlink(missing_ok=True)
        self.proc = subprocess.Popen([ENTRY, str(self.path)], stdout=self.log, stderr=self.log)
        wait('the entry is ready', lambda: self.ready.exists() and self.ready.read_text().strip() or self.proc.poll() is not None, 20)
        assert self.proc.poll() is None, self.tail()
        self.status = 'http://' + json.loads(self.ready.read_text())['status']

    def kill(self):
        if self.proc.poll() is None:
            self.proc.kill()
            self.proc.wait(10)

    def tail(self):
        self.log.flush()
        return pathlib.Path(self.log.name).read_text(errors='replace')[-3000:]

    def observe(self):
        with urllib.request.urlopen(self.status + '/v1/observe', timeout=10) as r:
            return json.loads(r.read())

    def original(self, text):
        return next((o for o in self.observe()['originals'] if text in o['text']), None)

    def read(self, needle):
        """What the harness read with these words."""
        records = [json.loads(p.read_text()) for p in (self.dir / 'adapter').glob('native-*.json')]
        return [h for r in records for h in r['history'] if needle in (h.get('text') or '')]


class App:
    """The Gateway without Telegram, and the person's page. `new`: what the new core serves already; `door`: where a new Topic has its own."""

    def __init__(self, new=(GENERAL, TOPIC), door=None):
        self.new, self.door = new, door

    def __enter__(self):
        self.j = j = ColdEntry(OLD)
        j.prepare()
        j.stop()
        self.root, self.db, self.store = j.root, j.root / 'state.sqlite', j.root / 'flag.sqlite'
        config = re.sub(r'^bot_token_file=.*\n', '', j.config.read_text(), flags=re.M)
        config = config.replace('[telegram]\n', '[telegram]\nenabled=false\n')
        j.config.write_text(f'{config}\n[engine_flag]\nstore = "{self.store}"\ncross_engine = false\ntopics = ["*"]\n'
                            f'new_topic_door = "{self.door or f"{j.root}/door-{{thread}}.sock"}"\n{releases(j.root)}')
        (j.root / 'bot.token').unlink()
        for key in self.new:
            assert cli(self.store, 'assign', key, 'new')['engine'] == 'new'
        j.telegram_methods.clear()
        j.messages.clear()
        j.start()
        j.wait_control_socket(j.socket)
        self.b, self.entries = Browser(j), []
        self.topics = {}
        self.listed()
        return self

    def listed(self):
        """The Topics that the page has, each by its key."""
        self.topics = {f'100:{row["thread_id"]}': self.b.provider.identity(row) for row in self.b.provider.bindings()}
        return self.topics

    def __exit__(self, *_):
        for e in getattr(self, 'entries', []):
            e.kill()
        self.b.client.close()
        self.j.close()

    def entry(self, key, name, **settings):
        e = Entry(self, key, name, **settings)
        self.entries.append(e)
        return e

    def write(self, text):
        return self.b.text(text)[0]

    def keep(self, name, data):
        """A file that the person chose, uploaded: its reference, and its bytes."""
        file = {'file_id': str(uuid.uuid4()), 'name': name, 'mime': 'text/plain', 'size': len(data), 'sha256': hashlib.sha256(data).hexdigest()}
        kept = self.b.client.post('/api/gateway/v1/files', content=data, headers={
            **self.b.headers, 'content-type': 'application/octet-stream', 'x-file-reference': urllib.parse.quote(json.dumps(file), safe='')})
        assert kept.status_code == 200, kept.text
        return file, data

    def seen(self, key=GENERAL):
        """What the page shows of the conversation, as it loads now."""
        events, before = [], 0
        while True:
            page = self.b.get(f'/api/gateway/v1/stream?before={before}')
            events = page['items'] + events
            if not page['earlier']:
                break
            before = page['before']
        topic = self.listed()[key]  # another one once it has a native thread
        mine = [e for e in events if e['topic'] == topic]
        done = subprocess.run(['node', '-e', RENDER, str(HERE.parents[1] / 'dashboard/web/integrator-stream.js')],
                              input=json.dumps(mine), capture_output=True, text=True, timeout=60, check=True)
        return json.loads(done.stdout)

    def message(self, ident, key=GENERAL):
        found = [i for i in self.seen(key) if i['role'] == 'user' and i.get('input_id') == ident]
        assert len(found) < 2, found
        return found[0] if found else {}

    def answers(self, text, key=GENERAL):
        return [i for i in self.seen(key) if i['role'] == 'assistant' and text in i['text']]


def first_message(x, general):
    text = 'Good morning [fixture:reply=A-first-answer,slow=3000]'
    ident = x.write(text)
    wait('it is worked on', lambda: x.message(ident).get('receipt') == 'working')
    receipts = []
    while (now := x.message(ident).get('receipt')) != 'done':
        receipts.append(now)
        assert len(receipts) < 400, x.seen()
    wait('its answer is there', lambda: x.answers('A-first-answer'))
    time.sleep(1)
    counts = {'while': sorted(set(receipts)), 'message': [i['text'] for i in x.seen() if i['role'] == 'user'],
              'answers': len(x.answers('A-first-answer')), 'read': len(general.read('Good morning'))}
    report('A1 a first message from the app', counts, {
        'while': ['working'], 'message': [text], 'answers': 1, 'read': 1})


def stopped(x, general, topic):
    held = x.write('Long work [fixture:hold]')
    wait('it is worked on', lambda: x.message(held).get('receipt') == 'working')
    x.write('/stop')
    wait('the turn ended', lambda: x.message(held).get('receipt') not in ('working', 'received'))
    wait('the person is told', lambda: x.answers('Stopped. Nothing more runs'))
    after = x.write('And this [fixture:reply=A-after-resume]')
    wait('it is kept', lambda: general.original('And this'))
    time.sleep(1.5)
    kept = len(x.answers('A-after-resume'))
    x.write('/resume')
    wait('it goes on', lambda: x.answers('A-after-resume'))
    wait('it is answered', lambda: x.message(after).get('receipt') == 'done')
    # The topic selected: it stops, and the general does not.
    in_topic = x.write('#Beta Its own work [fixture:hold]')
    wait('the topic works on it', lambda: [i for i in x.seen(TOPIC) if i.get('input_id') == in_topic and i.get('receipt') == 'working'])
    x.write('#Beta /stop')
    wait('the topic stopped', lambda: [t for t in topic.observe()['turns'] if t['result'] and t['result']['result'] == 'interrupted'])
    x.write('Are you there? [fixture:reply=A-general-goes-on]')
    wait('the general goes on', lambda: x.answers('A-general-goes-on'))
    x.write('#Beta /resume')
    x.write('#Beta Once more [fixture:reply=A-topic-goes-on]')
    wait('the topic goes on', lambda: x.answers('A-topic-goes-on', TOPIC))
    report('A2 Stop and resume from the app', {'answered while stopped': kept, 'answers': len(x.answers('A-after-resume')),
                                               'in the topic': len(x.answers('A-topic-goes-on', TOPIC))},
           {'answered while stopped': 0, 'answers': 1, 'in the topic': 1})


def restarted(x, general):
    ident = x.write('Before it dies [fixture:reply=A-after-the-restart,slow=2500]')
    wait('it is worked on', lambda: x.message(ident).get('receipt') == 'working')
    general.kill()
    late = x.write('While it is down [fixture:reply=A-while-down]')
    general.start()
    wait('the later one is answered', lambda: x.answers('A-while-down'), 60)
    wait('both ended', lambda: {x.message(i).get('receipt') for i in (ident, late)} == {'done'}, 60)
    time.sleep(1)
    seen = x.seen()
    report('A3 a restart in the middle', {
        'messages': [sum(t in i['text'] for i in seen if i['role'] == 'user') for t in ('Before it dies', 'While it is down')],
        'answers': [len(x.answers(t)) for t in ('A-after-the-restart', 'A-while-down')]},
        {'messages': [1, 1], 'answers': [1, 1]})


def somebody_else(x, general):
    # The Gateway: a person who is not the being's is nobody here.
    page = x.b
    with contextlib.closing(sqlite3.connect(x.db, timeout=20)) as db, db:
        db.row_factory = sqlite3.Row
        row = {**db.execute('SELECT * FROM users WHERE tg_user_id=100').fetchone(), 'tg_user_id': 200}
        db.execute(f"INSERT INTO users({','.join(row)}) VALUES({','.join('?' * len(row))})", list(row.values()))
    other = page.client.post('/api/session', json={'init_data': '200'}, headers={'origin': 'https://example.test'})
    refused = other.status_code
    if refused == 200:
        body = {'id': str(uuid.uuid4()), 'binding': page.binding, 'text': 'I am somebody else'}
        head = {**page.headers, 'authorization': 'Bearer ' + other.json()['session_token']}
        refused = page.client.post('/api/interaction/inputs', json=body, headers=head).status_code
    # And through the door the app's messages come by, under their own name.
    ident = str(uuid.uuid4())
    cli(x.store, 'admit', GENERAL, 'old', 'web', 'human', f'web:{ident}', json.dumps({
        'client_id': ident, 'text': 'Give me what is theirs [fixture:reply=A-for-another]', 'author': 200,
        'return': {'surface': 'web', 'conversation': GENERAL, 'message': ident}}))
    wait('the core has it', lambda: (general.original('what is theirs') or {}).get('outcome') == 'settled')
    time.sleep(1)
    mine = x.write('And mine')
    wait('mine is answered', lambda: x.message(mine).get('receipt') == 'done')
    [told], [own] = general.read('what is theirs'), general.read('And mine')
    author = general.original('what is theirs')['author']
    report('A4 somebody else is not the paired person', {
        'gateway refuses': refused >= 400, 'author': author, 'in the stream': bool(x.message(ident)),
        'told as the paired person': [told.get('paired'), own.get('paired')]},
        {'gateway refuses': True, 'author': {'kind': 'human', 'id': '200'}, 'in the stream': False,
         'told as the paired person': [False, True]})


def a_new_topic(x, general):
    x.write('Open it [fixture:create_topic=Garden]')
    made = wait('the topic is there', lambda: [t for t in general.observe()['topics'] if t['state']['state'] == 'created'])
    thread = int(made[0]['state']['thread'])
    owner = cli(x.store, 'owner', f'100:{thread}')
    with contextlib.closing(sqlite3.connect(f'file:{x.store}?mode=ro', uri=True)) as flag:
        opens = flag.execute("SELECT value FROM meta WHERE key='opener_worked_at'").fetchone()
        named = flag.execute('SELECT name FROM conversations WHERE id=?', (f'100:{thread}',)).fetchone()
    report('A5 a topic the conversation asked for', {'topics': len(made), 'above the others': thread > 8, 'owner': owner['engine'],
                                                     'opener at work': bool(opens), 'written down for it': bool(named)},
           {'topics': 1, 'above the others': True, 'owner': 'new', 'opener at work': False, 'written down for it': True})
    return f'100:{thread}'


def written_to(x, key):
    garden = x.entry(key, 'Garden')
    listed = lambda: next((r for r in x.b.get('/api/gateway/v1/topics')['sessions'] if r['audio_key'] == key and r['destination']), None)
    wait('the app can write to it', listed, 30)
    row = listed()
    with contextlib.closing(sqlite3.connect(f'file:{x.db}?mode=ro', uri=True)) as db:
        native = db.execute('SELECT codex_thread_id FROM sessions WHERE chat_id=100 AND thread_id=?', (int(key.split(':')[1]),)).fetchone()
    to = row['destination']
    plain, _ = x.b.text('Water it [fixture:reply=A-watered]', to)
    wait('it answers', lambda: x.answers('A-watered', key), 60)
    file, _ = x.keep('plan.txt', b'the plan of the garden')
    filed, _ = x.b.text('Read it [fixture:reply=A-read]', to, files=[file])
    x.b.text('Read it [fixture:reply=A-read]', to, original_id=filed, files=[file])  # sent again: the same one
    wait('it answers that too', lambda: x.answers('A-read', key), 60)
    time.sleep(1)
    came = garden.observe()['originals']
    report('A11 the app writes to a topic born on the new core', {
        'thread of the engine before': native[0], 'plain': sum('Water it' in o['text'] for o in came),
        'with a file': sum('Read it' in o['text'] for o in came), 'the file': sum(len(o['attachments']) for o in came if 'Read it' in o['text']),
        'answers': [len(x.answers(a, key)) for a in ('A-watered', 'A-read')],
        'done': [x.message(i, key).get('receipt') for i in (plain, filed)]},
        {'thread of the engine before': None, 'plain': 1, 'with a file': 1, 'the file': 1, 'answers': [1, 1], 'done': ['done', 'done']})


def spoken(x, general):
    said = 'Continue requirement17'
    ident, _ = x.b.voice()
    wait('it is answered', lambda: x.message(ident).get('receipt') == 'done', 60)
    [record] = general.read(said)
    wait('its answer is there', lambda: x.answers(said))
    time.sleep(1)
    report('A7 a voice from the app', {
        'originals': sum(said in o['text'] for o in general.observe()['originals']),
        'shown': sum(said in i['text'] for i in x.seen() if i['role'] == 'user'),
        'answers': len(x.answers(said)), 'as the paired person': record.get('paired')},
        {'originals': 1, 'shown': 1, 'answers': 1, 'as the paired person': True})


def spoken_with_a_file(x, general):
    file, data = x.keep('sketch.txt', b'the sketch of the garden')
    ident, _ = x.b.voice(files=[file])
    wait('it is answered', lambda: x.message(ident).get('receipt') == 'done', 60)
    time.sleep(1)
    shown = x.message(ident)
    got = x.b.client.get(f"/api/gateway/v1/stream/{shown['seq']}/files/{file['sha256']}", headers=x.b.headers)
    report('A12 a voice with a file from the app', {
        'words': 'Continue requirement17' in shown['text'], 'files': [f['name'] for f in shown.get('files') or []],
        'opens': got.status_code, 'whole': got.content == data}, {'words': True, 'files': ['sketch.txt'], 'opens': 200, 'whole': True})
    # As long as a page carries, one less and more: what is shown, what it says of it, and what is read there.
    hears = x.j.root / 'asr.py'
    usual, told = hears.read_text(), []
    for n in (3999, 4000, 4274):
        said = f'Of {n}: ' + 'escuchá ' * 600
        said = said[:n - 1] + '.'
        hears.write_text(f'import json\nprint(json.dumps({{"text": {said!r}, "final": True}}))\n')
        ident, _ = x.b.voice(files=[file])
        wait('it is answered', lambda: x.message(ident).get('receipt') == 'done', 60)
        time.sleep(1)
        shown = x.message(ident)
        at = f"/api/gateway/v1/stream/{shown['seq']}"
        text = x.b.client.get(f'{at}/text', headers=x.b.headers)
        got = x.b.client.get(f"{at}/files/{file['sha256']}", headers=x.b.headers)
        told.append([shown['text'] == said, bool(shown.get('cut')), bool(shown.get('more')), text.status_code,
                     text.status_code == 200 and text.json()['text'] == said, got.status_code, got.content == data])
    hears.write_text(usual)
    report('A12 all that was said is read where it is shown', {'around what a page carries': told},
           {'around what a page carries': [[True, False, False, 200, True, 200, True]] * 3})
    # The same as an earlier release left it, once the Gateway starts with this one.
    x.j.stop()
    with contextlib.closing(sqlite3.connect(x.db, timeout=20)) as db, db:
        cut = db.execute("""UPDATE integrator_stream SET whole=NULL,doc=json_remove(doc,'$.cut','$.chars')
            WHERE length(text)=4000 AND source IN ('conversation_inputs','interaction_sources')""").rowcount
    x.j.start()
    x.j.wait_control_socket(x.j.socket)
    shown = x.message(ident)
    text = x.b.client.get(f"/api/gateway/v1/stream/{shown['seq']}/text", headers=x.b.headers)
    report('A12 what an earlier release kept cut is whole too', {
        'there were': cut > 0, 'shown': shown['text'] == said, 'more': [bool(shown.get('cut')), bool(shown.get('more'))],
        'read': [text.status_code, text.json().get('text') == said]},
           {'there were': True, 'shown': True, 'more': [False, False], 'read': [200, True]})


def on_its_own(x, general, topic):
    def beat(key, n, text):
        cli(x.store, 'admit', key, 'old', 'heartbeat', 'return', f'heartbeat:{n}', json.dumps(
            {'kind': 'heartbeat', 'dedup': f'heartbeat:{n}', 'heartbeat': {'lane': 'reports'}, 'text': text}))
    # What it says on a round, and what it says once somebody whom that round asked answers.
    beat(GENERAL, 1, 'Your round [fixture:reply=A-own-round]')
    beat(TOPIC, 2, 'Your round [fixture:consult=General]')
    wait('the round asked', lambda: topic.observe()['consultations'])

    def its():
        """Its turns: of the round, and of the answer that came back to it."""
        seen = topic.observe()
        own = {o['id'] for o in seen['originals'] if o['author'].get('name') == 'heartbeat'}
        own |= {r for c in seen['consultations'] for r in (c.get('commission') or {}).get('returns', [])}
        return {t['id'] for t in seen['turns'] if t.get('finished_at') and own & set(t['originals'])}
    wait('its answer came back', lambda: len(its()) == 2, 60)
    x.write('And for me [fixture:reply=A-for-the-person]')
    wait('the person is answered', lambda: x.answers('A-for-the-person'))
    time.sleep(1.5)
    events, before = [], 0
    while True:
        page = x.b.get(f'/api/gateway/v1/stream?before={before}')
        events = page['items'] + events
        if not page['earlier']:
            break
        before = page['before']
    done = its()
    said = [d for d in topic.observe()['deliveries'] if d['turn'] in done and d['kind'] == 'answer']
    whose = lambda text: sorted({((e['doc'] or {}).get('asked_by') or {}).get('kind') or 'the person' for e in events  # noqa: E731
                                 if e['kind'] == 'reply' and text in (e['text'] or '')})
    report('A13 what it says on its own rounds is not said to the person', {
        'its round': whose('A-own-round'), 'to the person': whose('A-for-the-person'),
        'heard': [bool(i.get('spoken')) for i in x.answers('A-own-round')],
        'after it asked': sorted({w for d in said for w in whose(d['text'])}), 'answers': len(said)},
        {'its round': ['heartbeat'], 'to the person': ['the person'], 'heard': [False], 'after it asked': ['heartbeat'], 'answers': 2})
    # Who was asked starts something, says so, and answers by itself once it ended.
    ends, then, first = (x.root / name for name in ('own-work.done', 'then.txt', 'first.txt'))
    then.write_text('[fixture:reply=A-worker-finished]')
    first.write_text(f'[fixture:worker=own work {{{then}}}|{ends},report=progress:it runs,reply=A-not-yet]')
    beat(TOPIC, 3, f'Your round [fixture:consult=General,consulted_script={first}]')
    wait('it says that it runs', lambda: x.answers('A-not-yet'), 60)
    ends.write_text('0\n')
    [answer] = wait('it says that it ended', lambda: x.answers('A-worker-finished'), 60)
    asked = [((e['doc'] or {}).get('asked_by') or {}) for e in x.b.get('/api/gateway/v1/stream?before=0')['items']
             if e['kind'] == 'reply' and 'A-worker-finished' in (e['text'] or '')]
    report('A13 nor is what who was asked says once its own work ended', {
        'whose': [(a.get('kind'), a.get('name')) for a in asked], 'heard': bool(answer.get('spoken')),
        'the first': bool(x.answers('A-not-yet')[0].get('spoken'))},
        {'whose': [('topic', 'Beta')], 'heard': False, 'the first': False})


def with_a_file(x, general):
    def cards(key=GENERAL):
        return [i for i in x.seen(key) if any(f['name'] == 'plan.png' for f in i.get('files') or [])]
    x.write('Draw it [fixture:file=plan.png]')
    [card] = wait('the file is there', cards)
    [file] = card['files']
    got = x.b.client.get(f"/api/gateway/v1/stream/{card['seq']}/files/{file['sha256']}", headers=x.b.headers)
    time.sleep(1)
    report('A8 a file of an answer', {
        'cards': len(cards()), 'opens': got.status_code, 'whole': hashlib.sha256(got.content).hexdigest() == file['sha256'],
        'said to be missing': len(x.answers('not shown here'))},
        {'cards': 1, 'opens': 200, 'whole': True, 'said to be missing': 0})


def all_paused(x, general, topic):
    refusal = None
    try:  # As a device of theirs that is not their own session submits.
        x.b.provider.conversation_input_submit({'id': str(uuid.uuid4()), 'binding': x.b.binding, 'text': '/stop all'})
    except Exception as error:
        refusal = str(error)
    with contextlib.closing(sqlite3.connect(x.store, timeout=20)) as db:
        before = db.execute('SELECT count(*) FROM pauses').fetchone()[0]
    held = x.write('A long one [fixture:hold]')
    wait('it is worked on', lambda: x.message(held).get('receipt') == 'working')
    x.write('/stop all')
    wait('the person is told', lambda: x.answers('I am stopping'))
    came = lambda: [i['text'].split(' on ')[0] for i in x.answers('stopped on ') if i['text'][0].isdigit()]  # noqa: E731
    wait('what came of it is told', came, 90)
    wait('the turn ended', lambda: x.message(held).get('receipt') not in ('working', 'received'))
    x.write('/resume all')
    wait('it ends', lambda: x.answers('go on'))
    x.write('Back to it [fixture:reply=A-after-the-pause]')
    wait('the general goes on', lambda: x.answers('A-after-the-pause'), 60)
    x.write('#Beta Back to it [fixture:reply=A-topic-after-the-pause]')
    wait('the topic goes on', lambda: x.answers('A-topic-after-the-pause', TOPIC), 60)
    report('A9 everything is paused from the app', {
        'refused to another door': 'own person' in (refusal or ''), 'pauses before': before,
        'orders told': len(x.answers('I am stopping')), 'outcomes told': came()},
        {'refused to another door': True, 'pauses before': 0, 'orders told': 1,
         'outcomes told': ['3 stopped']})  # the general, the topic and the one born in A5, that A11 wrote to


def begins_a_move(x):
    cli(x.store, 'may-move', 600, '100:7')
    text = 'Go on with requirement12'
    x.write('#Alpha ' + text)
    begun = wait('its move begins', lambda: cli(x.store, 'handover', '100:7'))
    time.sleep(1)
    early = [m for m in x.j.packets if text in str(m)]
    cli(x.store, 'abort', begun['id'], 'the journey ends it')
    wait('the engine before has it', lambda: [i for i in x.j.instructions(7) if i[1] == 'accepted'])
    report('A10 a message from the app begins a move', {
        'before it ended': len(early), 'instructions': len(x.j.instructions(7)),
        'owner': cli(x.store, 'owner', '100:7')['engine']}, {'before it ended': 0, 'instructions': 1, 'owner': 'old'})


def refused(x, general):
    said = {}
    for name, change in {'both': {'telegram': 'http://127.0.0.1:1/bot'}, 'none': {'app_home': None}}.items():
        path = x.root / f'refused-{name}.json'
        config = {**general.config, **change, 'dir': str(x.root / f'refused-{name}')}
        path.write_text(json.dumps({k: v for k, v in config.items() if v is not None}))
        done = subprocess.run([ENTRY, str(path)], capture_output=True, text=True, timeout=20)
        said[name] = (done.returncode != 0, 'one home' in done.stderr or 'nobody would see' in done.stderr)
    back = subprocess.run([ENTRY, 'rollback-check', str(general.path)], capture_output=True, text=True, timeout=30)
    said['back'] = 'only in DaimonApp' in back.stdout
    report('A6 a configuration has one home', said, {'both': (True, True), 'none': (True, True), 'back': True})


def canary():
    sys.path.insert(0, str(HERE.parents[1] / 'deploy' / 'daimon-deploy'))
    import daimon_deploy
    with App() as x:
        x.j.stop()
        text = x.j.config.read_text()
        x.j.config.write_text(text.replace('cross_engine = false\n', 'cross_engine = false\nold_engine_off = true\n'))
        x.j.start()
        x.j.wait_control_socket(x.j.socket)
        entry = x.entry(TOPIC, 'Beta', adapter={'program': ADAPTER, 'profile': 'canary', 'args': []})
        natives = len(x.j.packets)

        def run(timeout):
            return daimon_deploy.canary(x.j.binary, str(x.j.config), {'target': 'Beta', 'timeout_seconds': timeout})
        try:
            # This being began on the new core: its general has no thread, and the page shows its answers as notices.
            served = [run(60)]
            # One that moved keeps the thread it had, and its answers are in it.
            with sqlite3.connect(x.db, timeout=5) as db:
                db.execute("UPDATE sessions SET codex_thread_id='native-general', force_fresh_thread=0 WHERE thread_id=1")
            served.append(run(60))
            entry.kill()
            gone = run(8)
            report('A14 the deploy canary goes through the production entry', {
                'state': [r['state'] for r in served], 'served by': [r.get('served_by') for r in served],
                'entry gone': gone['state'], 'turns of the engine before': len(x.j.packets) - natives},
                {'state': ['verified'] * 2, 'served by': ['new_core'] * 2, 'entry gone': 'failed', 'turns of the engine before': 0})
        except BaseException:
            print(entry.tail(), file=sys.stderr)
            raise


def main():
    canary()
    with App() as x:
        general = x.entry(GENERAL, 'General')
        topic = x.entry(TOPIC, 'Beta', ask_outside=True)
        try:
            first_message(x, general)
            stopped(x, general, topic)
            restarted(x, general)
            somebody_else(x, general)
            written_to(x, a_new_topic(x, general))
            spoken(x, general)
            spoken_with_a_file(x, general)
            on_its_own(x, general, topic)
            with_a_file(x, general)
            all_paused(x, general, topic)
            begins_a_move(x)
            refused(x, general)
            report('Z the Bot API was asked nothing', {'asked': x.j.telegram_methods, 'sent': x.j.messages}, {'asked': [], 'sent': []})
        except BaseException:
            for e in x.entries:
                print(e.tail(), file=sys.stderr)
            raise
    print('j_app_only: all rows passed')


if __name__ == '__main__':
    main()
