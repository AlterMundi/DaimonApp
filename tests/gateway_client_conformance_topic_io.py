#!/usr/bin/env python3
"""Gateway client API v1 conformance: a console-turn original's reply in topic.history.

The Sessions web view and owner-local adapters read one owned Claude topic
through topic.history (HTTP and LocalClient) and the selected-session view. A
synthetic Gateway journal holds a human original answered by a resident
console turn, a reply the console published outside a turn, an unsent original
that Gateway later carried into a turn as late context, and an original that
is still unsent. The real portable reader runs on that journal. No model,
native process or Telegram is used.

A second journal holds two turn pairs with console replies published between
them (one recorded before publications carried a creation time), an original
whose failed turn left its delivery unconfirmed and was answered in the
console, and an original that is still queued. The selected-session payload
is rendered by the actual Sessions workspace module (node) and must read in
time order, with only the queued original last.
"""
from contextlib import closing
import hashlib
import json
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
sys.path.insert(0, str(ROOT / 'tests'))
import dashboard_gateway_client_io as originals
from dashboard_gateway_client_io import valid

HUMAN, SESSION, CHAT, THREAD, GENERATION = 100, 2, 100, 7, 'console-generation'


class ConsoleTurnTopicHistory(originals.GatewayClientOriginals):
    """Reuses the original-operations fixture; its own cases run in their file."""
    locals().update({name: None for name in dir(originals.GatewayClientOriginals) if name.startswith('test')})

    def setUp(self):
        super().setUp()
        binding = hashlib.sha256(json.dumps(
            [HUMAN, {'chat_id': CHAT, 'thread_id': THREAD}, SESSION, GENERATION],
            ensure_ascii=False, separators=(',', ':')).encode()).hexdigest()
        target = {'harness': 'claude', 'revision': binding}
        with closing(sqlite3.connect(self.db)) as db, db:
            db.executescript('''
                ALTER TABLE turns ADD COLUMN execution_harness TEXT;
                ALTER TABLE turns ADD COLUMN execution_generation TEXT;
                ALTER TABLE turns ADD COLUMN assistant_text TEXT;
                CREATE TABLE conversation_entry_generations(session_id INTEGER, generation TEXT);
                CREATE TABLE interaction_instructions(sequence INTEGER, input_id INTEGER, doc TEXT,
                    session_id INTEGER, phase TEXT, id TEXT);
                CREATE TABLE interaction_sources(id INTEGER, human_id INTEGER, doc TEXT, channel TEXT,
                    event_id TEXT, update_id INTEGER, origin_chat INTEGER, origin_thread INTEGER,
                    origin_message INTEGER, created_at TEXT);
                CREATE TABLE interaction_session_authors(input_id INTEGER);
                CREATE TABLE interaction_results(id INTEGER, local_turn INTEGER, native_thread TEXT,
                    native_turn TEXT, item_id TEXT, body TEXT);
                CREATE TABLE topic_publications(id INTEGER, kind TEXT, source TEXT, session_id INTEGER,
                    human_id INTEGER, local_turn INTEGER, body TEXT, phase TEXT);''')
            db.execute('INSERT INTO conversation_entry_generations VALUES(?,?)', (SESSION, GENERATION))
            # A human original answered by the resident Claude console turn.
            db.execute("""INSERT INTO interaction_sources(id,human_id,doc,channel,event_id,created_at)
                VALUES(1,?,?,'conversation','console-original','2026-12-07T06:14:00Z')""",
                       (HUMAN, json.dumps({'text': 'Coordinate with the Gateway topic'})))
            db.execute("INSERT INTO interaction_instructions VALUES(1,1,?,?,'accepted','instruction-1')",
                       (json.dumps({'local_turn': 11, 'native_turn': 'console-turn-11',
                                    'target_execution': target}), SESSION))
            db.execute("""INSERT INTO turns(id,session_id,from_user_id,started_at,status,completed_at,
                native_thread_id,execution_harness,execution_generation,assistant_text)
                VALUES(11,?,?,'2026-12-07T06:14:48Z','completed','2026-12-07T06:15:08Z',
                'console-thread','claude',?,'Written to the Gateway topic.')""", (SESSION, HUMAN, GENERATION))
            db.execute("""INSERT INTO interaction_results VALUES(1,11,'console-thread','console-turn-11',
                'final','Written to the Gateway topic.')""")
            # A reply the persistent console published outside a Gateway turn.
            db.execute("""INSERT INTO topic_publications VALUES(1,'notice','console:published',?,?,11,
                'Console progress reply','sent')""", (SESSION, HUMAN))
            # Unsent Telegram originals; Gateway later carried the first one as late context.
            for ident, update, text, extra in (
                    (2, 50, 'Are you there?', {'late_context': {'state': 'delivered_as_late_context',
                                                                'packet': 'late-packet'}}),
                    (3, 51, 'Still unsent', {})):
                db.execute("""INSERT INTO interaction_sources VALUES(?,?,?,'telegram:fixture',?,?,?,?,?,
                    '2026-12-06T05:06:28Z')""", (ident, HUMAN, json.dumps({'text': text}), str(update),
                                                 update, CHAT, THREAD, 900 + ident))
                db.execute("INSERT INTO interaction_instructions VALUES(?,?,?,?,'retained_unsent',?)",
                           (ident, ident, json.dumps({'target_execution': target, **extra}), SESSION,
                            'instruction-%d' % ident))
        self.topic = {row['id']: self.provider.identity(row) for row in self.provider.bindings()}[SESSION]
        self.runtime = patch.object(self.provider, 'portable_session_runtime', return_value='claude')
        self.runtime.start()

    def tearDown(self):
        self.runtime.stop()
        super().tearDown()

    def assert_reply_visible(self, page):
        messages = [(item['role'], item['text']) for item in page['items']]
        self.assertEqual(messages, [('user', 'Coordinate with the Gateway topic'),
                                    ('assistant', 'Written to the Gateway topic.')])
        self.assertEqual(page['items'][0]['input_id'], 'console-original')
        self.assertEqual([(item['role'], item['text']) for item in page['console_replies']],
                         [('assistant', 'Console progress reply')])
        # Only the original that is still unsent waits; the carried one does not.
        self.assertEqual([(item['input_id'], item['portable_phase']) for item in page['pending_items']],
                         [('telegram:51', 'retained_unsent')])

    def test_console_turn_reply_reaches_every_topic_reader(self):
        http = self.client.get('/api/gateway/v1/topics/' + self.topic + '/history', headers=self.owner)
        self.assertEqual(http.status_code, 200, http.text)
        self.assert_reply_visible(valid('historyPage', http.json()))
        local = self.local.topic_history(self.topic)
        self.assertEqual(local, http.json())
        view = self.client.get('/api/interaction/sessions/' + self.topic, headers=self.owner)
        self.assertEqual(view.status_code, 200, view.text)
        self.assertEqual(view.json()['schema'], 'daimon.session-view/v1')
        self.assert_reply_visible(view.json())


RENDER = """const {renderOrder}=require(process.argv[1]);
let input='';process.stdin.on('data',chunk=>input+=chunk);
process.stdin.on('end',async()=>{process.stdout.write(JSON.stringify(await renderOrder(JSON.parse(input))));});"""


def rendered(payload):
    """The actual workspace module's DOM order for one session-view payload."""
    node = shutil.which('node')
    if node is None:
        raise AssertionError('node is required to render the Sessions workspace')
    done = subprocess.run([node, '-e', RENDER, str(ROOT / 'tests/session_workspace_ui.js')],
                          input=json.dumps(payload), capture_output=True, text=True, cwd=ROOT,
                          timeout=60, check=True)
    return json.loads(done.stdout)


class ChronologicalTopicThread(originals.GatewayClientOriginals):
    """Human originals and daimon replies of one Claude topic read in time order."""
    locals().update({name: None for name in dir(originals.GatewayClientOriginals) if name.startswith('test')})

    def setUp(self):
        super().setUp()
        binding = hashlib.sha256(json.dumps(
            [HUMAN, {'chat_id': CHAT, 'thread_id': THREAD}, SESSION, GENERATION],
            ensure_ascii=False, separators=(',', ':')).encode()).hexdigest()
        target = {'harness': 'claude', 'revision': binding}
        with closing(sqlite3.connect(self.db)) as db, db:
            db.executescript('''
                ALTER TABLE turns ADD COLUMN execution_harness TEXT;
                ALTER TABLE turns ADD COLUMN execution_generation TEXT;
                ALTER TABLE turns ADD COLUMN assistant_text TEXT;
                CREATE TABLE conversation_entry_generations(session_id INTEGER, generation TEXT);
                CREATE TABLE interaction_instructions(sequence INTEGER, input_id INTEGER, doc TEXT,
                    session_id INTEGER, phase TEXT, id TEXT);
                CREATE TABLE interaction_sources(id INTEGER, human_id INTEGER, doc TEXT, channel TEXT,
                    event_id TEXT, update_id INTEGER, origin_chat INTEGER, origin_thread INTEGER,
                    origin_message INTEGER, created_at TEXT);
                CREATE TABLE interaction_session_authors(input_id INTEGER);
                CREATE TABLE interaction_results(id INTEGER, local_turn INTEGER, native_thread TEXT,
                    native_turn TEXT, item_id TEXT, body TEXT);
                CREATE TABLE topic_publications(id INTEGER, kind TEXT, source TEXT, session_id INTEGER,
                    human_id INTEGER, local_turn INTEGER, body TEXT, phase TEXT, created_at TEXT);
                CREATE TABLE topic_publication_parts(publication INTEGER, part INTEGER, body TEXT,
                    phase TEXT, message_id INTEGER);''')
            db.execute('INSERT INTO conversation_entry_generations VALUES(?,?)', (SESSION, GENERATION))

            def turn(local, status, started, completed, answer=None):
                db.execute("""INSERT INTO turns(id,session_id,from_user_id,started_at,status,completed_at,
                    native_thread_id,execution_harness,execution_generation,assistant_text)
                    VALUES(?,?,?,?,?,?,'console-thread','claude',?,?)""",
                           (local, SESSION, HUMAN, started, status, completed, GENERATION, answer))
                if answer:
                    db.execute("""INSERT INTO interaction_results VALUES(?,?,'console-thread',?,'final',?)""",
                               (local, local, 'native-%d' % local, answer))

            def original(ident, text, captured, phase, local=None, telegram=None):
                doc = {'target_execution': target}
                if local:
                    doc.update(local_turn=local, native_turn='native-%d' % local)
                if telegram is None:
                    db.execute("""INSERT INTO interaction_sources(id,human_id,doc,channel,event_id,created_at)
                        VALUES(?,?,?,'conversation',?,?)""",
                               (ident, HUMAN, json.dumps({'text': text}), 'web-%d' % ident, captured))
                else:
                    db.execute("""INSERT INTO interaction_sources VALUES(?,?,?,'telegram:fixture',?,?,?,?,?,?)""",
                               (ident, HUMAN, json.dumps({'text': text}), str(ident), ident,
                                CHAT, THREAD, telegram, captured))
                db.execute('INSERT INTO interaction_instructions VALUES(?,?,?,?,?,?)',
                           (ident, ident, json.dumps(doc), SESSION, phase, 'instruction-%d' % ident))

            def publication(ident, kind, local, body, created=None, message=None):
                db.execute('INSERT INTO topic_publications VALUES(?,?,?,?,?,?,?,?,?)',
                           (ident, kind, '%s:%d' % ('console' if kind == 'notice' else kind, ident), SESSION, HUMAN, local, body, 'sent', created))
                if message is not None:
                    db.execute("INSERT INTO topic_publication_parts VALUES(?,0,?,'sent',?)", (ident, body, message))

            turn(11, 'completed', '2026-12-07T06:14:48.000067213+00:00',
                 '2026-12-07T06:15:08.150161441+00:00', 'First answer')
            original(1, 'First question', '2026-12-07T06:14:40.000000000+00:00', 'accepted', 11)
            # Written before publications recorded their creation time.
            publication(1, 'portable_topic_original', 11, 'First question', message=900)
            publication(2, 'portable_topic_exchange', 11, 'First answer', message=901)
            publication(3, 'notice', 11, 'Earlier console reply', message=905)
            publication(4, 'notice', 11, 'Console reply at seven', created='2026-12-07T07:00:00.000+00:00',
                        message=906)
            # A Telegram original elsewhere in the same chat, captured before the
            # historical reply was sent (smaller message id): its latest known time.
            db.execute("""INSERT INTO interaction_sources VALUES(90,?,?,'telegram:fixture','90',90,?,8,904,
                '2026-12-07T06:40:00.000000000+00:00')""", (HUMAN, json.dumps({'text': 'Another topic'}), CHAT))
            # Delivery of this original stayed unconfirmed and its turn failed;
            # the persistent console answered it outside a turn.
            turn(12, 'failed', '2026-12-07T08:00:05.000000000+00:00', '2026-12-07T08:01:00.000000000+00:00')
            original(60, 'Old question in a failed turn', '2026-12-07T08:00:00.000000000+00:00',
                     'uncertain', 12, telegram=910)
            publication(5, 'notice', 11, 'Console answer to the old question',
                        created='2026-12-07T08:05:00.000+00:00', message=912)
            turn(13, 'completed', '2026-12-07T09:00:00.000000000+00:00',
                 '2026-12-07T09:00:30.000000000+00:00', 'Second answer')
            original(2, 'Second question', '2026-12-07T08:59:58.000000000+00:00', 'accepted', 13)
            publication(6, 'portable_topic_original', 13, 'Second question',
                        created='2026-12-07T09:00:01.000+00:00', message=913)
            # Still waiting to be sent.
            original(61, 'Waiting question', '2026-12-07T09:10:00.000000000+00:00', 'queued', telegram=920)
        self.topic = {row['id']: self.provider.identity(row) for row in self.provider.bindings()}[SESSION]
        self.runtime = patch.object(self.provider, 'portable_session_runtime', return_value='claude')
        self.runtime.start()

    def tearDown(self):
        self.runtime.stop()
        super().tearDown()

    def view(self):
        view = self.client.get('/api/interaction/sessions/' + self.topic, headers=self.owner)
        self.assertEqual(view.status_code, 200, view.text)
        return view.json()

    def test_topic_thread_reads_in_time_order(self):
        page = self.view()
        order = rendered(page)
        self.assertEqual([row[1] for row in order], [
            'First question', 'First answer', 'Earlier console reply', 'Console reply at seven',
            'Old question in a failed turn', 'Console answer to the old question',
            'Second question', 'Second answer', 'Waiting question'])
        self.assertEqual(order[4][2:4], ['unconfirmed', 'delivery:uncertain'])
        self.assertEqual(order[-1][2:4], ['pending', 'delivery:queued'])
        replies = {item['text']: item for item in page['console_replies']}
        self.assertEqual(replies['Earlier console reply']['timestamp'], '2026-12-07T06:40:00.000000000+00:00')
        self.assertIs(replies['Earlier console reply']['timestamp_estimated'], True)
        self.assertEqual(replies['Console reply at seven']['timestamp'], '2026-12-07T07:00:00.000+00:00')
        self.assertNotIn('timestamp_estimated', replies['Console reply at seven'])
        self.assertEqual([(item['input_id'], item['portable_phase']) for item in page['unconfirmed_items']],
                         [('telegram:60', 'uncertain')])
        self.assertEqual([(item['input_id'], item['portable_phase']) for item in page['pending_items']],
                         [('telegram:61', 'queued')])
        history = self.client.get('/api/gateway/v1/topics/' + self.topic + '/history', headers=self.owner)
        self.assertEqual(history.status_code, 200, history.text)
        public = valid('historyPage', history.json())
        self.assertEqual(public['unconfirmed_items'], page['unconfirmed_items'])
        self.assertEqual(public['console_replies'], page['console_replies'])
        self.assertEqual(self.local.topic_history(self.topic), public)

    def test_page_with_earlier_history_keeps_older_entries_for_their_page(self):
        with patch('dashboard.session_view.MAX_ITEMS', 2):
            page = self.view()
        self.assertTrue(page['has_earlier'])
        self.assertEqual([item['text'] for item in page['items']], ['Second question', 'Second answer'])
        self.assertEqual(page['console_replies'], [])
        self.assertEqual(page['unconfirmed_items'], [])
        self.assertEqual([row[1] for row in rendered(page)],
                         ['Second question', 'Second answer', 'Waiting question'])


if __name__ == '__main__':
    unittest.main()
