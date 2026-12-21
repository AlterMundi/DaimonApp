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

usage: j_app_stream.py <daimon-entry> <daimon-reference-adapter> <telecodex (release)>
(daimon-engine-flag is taken from beside daimon-entry)
"""
import json
import pathlib
import shutil
import sqlite3
import subprocess
import sys
from contextlib import closing

ROOT = pathlib.Path(__file__).resolve().parents[2]
OLD = str(pathlib.Path(sys.argv[3]).resolve()) if len(sys.argv) > 3 else None
sys.path.insert(0, str(ROOT))
sys.path.insert(0, str(ROOT / 'tests'))

from harness import run
from j_files import CHAT, THREAD, Rig, wait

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
            self.moved = self.session(db, THREAD, 'Moved topic')
            self.other = self.session(db, THREAD + 1, 'Other topic')
            self.sources = self.counts(db)
        from fastapi.testclient import TestClient

        from dashboard.app import create_app
        from dashboard.provider import Provider
        config = {'receiver_config': str(self.j.config), 'state_dir': str(self.j.root / 'dashboard'),
                  'origin': 'https://example.test', 'bot_id': 123}
        self.provider = Provider(config)
        self.topic = {row['id']: self.provider.identity(row) for row in self.provider.bindings()}[self.moved]
        self.client = TestClient(create_app(config, self.provider, lambda raw, bot: int(raw)), base_url=config['origin'])
        self.headers = {'origin': config['origin']}
        token = self.client.post('/api/session', json={'init_data': str(HUMAN)}, headers=self.headers).json()
        self.headers['authorization'] = 'Bearer ' + token['session_token']
        return self

    def __exit__(self, *_):
        self.provider.close()
        self.j.close()

    def session(self, db, thread, title):
        columns = {row[1]: row for row in db.execute('PRAGMA table_info(sessions)')}
        values = {'chat_id': CHAT, 'thread_id': thread, 'session_title': title,
                  'cwd': str(self.j.root), 'sandbox_mode': 'workspace-write', 'approval_policy': 'never',
                  'search_mode': 'disabled', 'add_dirs_json': '[]', 'creator_user_id': HUMAN,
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

    def mine(self):
        return [e for e in self.stream() if e['topic'] == self.topic]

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

    def thread(self):
        """The topic's items as the app's stream reader makes them."""
        return node('dashboard/web/integrator-stream.js', 'thread', self.mine())


def rig(gateway):
    return Rig(app_stream={'store': str(gateway.db)})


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


if __name__ == '__main__':
    assert OLD, 'usage: j_app_stream.py <daimon-entry> <daimon-reference-adapter> <telecodex (release)>'
    run([("S1 a moved topic's message and answer reach the Mini App", answered),
         ("S2 a Stop's interrupted turn reaches the stream", stopped),
         ('S3 a restart adds nothing; a later turn follows in order', restarted),
         ("S4 only the moved topic's session, never the old engine's sources", isolated)])
