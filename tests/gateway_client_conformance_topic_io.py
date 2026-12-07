#!/usr/bin/env python3
"""Gateway client API v1 conformance: a console-turn original's reply in topic.history.

The Sessions web view and owner-local adapters read one owned Claude topic
through topic.history (HTTP and LocalClient) and the selected-session view. A
synthetic Gateway journal holds a human original answered by a resident
console turn, a reply the console published outside a turn, an unsent original
that Gateway later carried into a turn as late context, and an original that
is still unsent. The real portable reader runs on that journal. No model,
native process or Telegram is used.
"""
from contextlib import closing
import hashlib
import json
from pathlib import Path
import sqlite3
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


if __name__ == '__main__':
    unittest.main()
