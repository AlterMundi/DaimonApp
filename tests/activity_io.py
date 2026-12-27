#!/usr/bin/env python3
"""Activity observer regressions using real files, SQLite and loopback Telegram HTTP."""
from contextlib import closing
import importlib.util
import http.server
import json
import os
import pathlib
import sqlite3
import subprocess
import tempfile
import threading
import time
import unittest
from unittest import mock

spec = importlib.util.spec_from_file_location('activity', pathlib.Path(__file__).resolve().parents[1] / 'scripts/activity_indicator.py')
activity = importlib.util.module_from_spec(spec)
spec.loader.exec_module(activity)


class ActivityIO(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.root = pathlib.Path(self.temporary.name)
        self.calls = []
        self.answers = []
        owner = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_POST(self):
                payload = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
                method = self.path.rsplit('/', 1)[-1]
                owner.calls.append((method, payload))
                default = True if method in ('deleteMessage', 'editForumTopic') else {
                    'message_id': payload.get('message_id', 100 + sum(m == 'sendMessage' for m, _ in owner.calls)),
                    'chat': {'id': payload['chat_id']},
                    'message_thread_id': payload.get('message_thread_id', 7)}
                value = owner.answers.pop(0) if owner.answers else {'ok': True, 'result': default}
                if value is None:
                    self.connection.shutdown(2)  # Actual ambiguous transport failure.
                    return
                body = json.dumps(value).encode()
                self.send_response(200)
                self.send_header('Content-Length', str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, *_):
                pass

        self.server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Handler)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        token = self.root / 'bot.token'
        token.write_text('synthetic-activity-token')
        token.chmod(0o600)
        self.telegram = activity.Telegram({'bot_token_file': str(token), 'api_base': f'http://127.0.0.1:{self.server.server_port}'})
        self.path = self.root / 'messages.json'
        self.publisher = activity.Publisher(self.telegram, self.path)

    def elapse_bot_cooldown(self):
        """These cases pass explicit observation times; the bot-wide cooldown
        runs on its own clock, so let its retry_after elapse explicitly."""
        self.telegram.budget.memory.pop('cooldown_until', None)

    def bot(self, budget_dir=None):
        return activity.Telegram({'bot_token_file': str(self.root / 'bot.token'),
                                  'api_base': f'http://127.0.0.1:{self.server.server_port}'}, budget_dir)

    def test_telegram_429_stops_every_card_and_process_sharing_the_bot(self):
        shared = self.root / 'budget'
        first, second = self.bot(shared), self.bot(shared)
        cards = activity.Publisher(first, self.root / 'first.json')
        other = activity.Publisher(second, self.root / 'second.json')
        self.answers = [{'ok': False, 'error_code': 429, 'parameters': {'retry_after': 32000}}]
        cards.update('100:7', 100, 7, 'turn-a', 'Working', 100)
        self.assertEqual(len(self.calls), 1)
        # Another card of this process and another process holding the same bot
        # never reach Telegram while the flood wait lasts, in any chat.
        cards.update('100:8', 100, 8, 'turn-b', 'Working', 100)
        other.update('200:7', 200, 7, 'turn-c', 'Working', 100, requested=True)
        restarted = activity.Publisher(self.bot(shared), self.root / 'first.json')
        restarted.update('100:9', 100, 9, 'turn-d', 'Working', 100)
        self.assertEqual(len(self.calls), 1)
        self.assertGreater(other.entries['200:7']['retry_after_until'], 100 + 31000)
        self.assertFalse(other.entries['200:7']['attempted'])  # Refused, never ambiguous.
        retained = json.loads((shared / f"{first.budget.path.stem}.json").read_text())
        self.assertGreater(retained['cooldown_until'], time.time() + 31000)
        self.assertEqual(oct((shared / f"{first.budget.path.stem}.json").stat().st_mode & 0o777), '0o600')
        self.assertNotIn('synthetic-activity-token', (shared / f"{first.budget.path.stem}.json").read_text())
        # A different bot keeps its own limit.
        token = self.root / 'other.token'
        token.write_text('another-synthetic-token')
        token.chmod(0o600)
        separate = activity.Telegram({'bot_token_file': str(token),
                                      'api_base': f'http://127.0.0.1:{self.server.server_port}'}, shared)
        activity.Publisher(separate, self.root / 'third.json').update('100:7', 100, 7, 'turn-e', 'Working', 100)
        self.assertEqual(len(self.calls), 2)

    def test_automatic_calls_have_a_bounded_share_and_explicit_status_keeps_priority(self):
        clock = [1000.0]
        self.telegram.budget.clock = lambda: clock[0]
        with mock.patch.object(self.telegram, 'pace'):
            for topic in range(1, 13):
                self.publisher.update(f'100:{topic}', 100, topic, f'turn-{topic}', 'Working', 1000)
            self.assertEqual(len(self.calls), activity.BACKGROUND_CHAT_BUDGET)
            refused = [key for key, entry in self.publisher.entries.items() if 'message_id' not in entry]
            self.assertTrue(refused and all(not self.publisher.entries[key]['attempted'] for key in refused))
            # An explicit /status answer is not part of the automatic share.
            self.publisher.update('100:12', 100, 12, 'turn-12', 'Working', 1000, requested=True)
            self.assertEqual(len(self.calls), activity.BACKGROUND_CHAT_BUDGET + 1)
            clock[0] += activity.BUDGET_WINDOW + 1
            for topic in range(1, 13):
                self.publisher.update(f'100:{topic}', 100, topic, f'turn-{topic}', 'Working', 1061)
        sent = [payload['message_thread_id'] for method, payload in self.calls if method == 'sendMessage']
        self.assertEqual(sorted(sent), list(range(1, 13)))  # Every card arrives, once.

    def test_idle_pending_cards_do_not_follow_their_minute_clock(self):
        # The incident shape: a dozen pending-request cards whose quota countdown
        # changes every minute, observed every 8 seconds for an hour.
        clock = [5000.0]
        self.telegram.budget.clock = lambda: clock[0]
        with mock.patch.object(self.telegram, 'pace'):
            for second in range(0, 3600, 8):
                clock[0] = 5000.0 + second
                label = f'📋 Human requests · 1 pending · /pending · weekly 0% available · reset in 3h {59 - second // 60}m'
                for topic in range(1, 13):
                    self.publisher.update(f'100:{topic}', 100, topic, f'turn-{topic}', label, clock[0],
                                          markup=activity.pending_markup(True),
                                          interval=activity.BACKGROUND_INTERVAL)
        times = [call for call in self.calls]
        self.assertLessEqual(len(times), 12 * (3600 // activity.BACKGROUND_INTERVAL + 1))
        self.assertTrue(all(method in ('sendMessage', 'editMessageText') for method, _ in times))
        # Work resuming on an idle card is shown at once, not after the idle cadence.
        before = len(self.calls)
        with mock.patch.object(self.telegram, 'pace'):
            clock[0] += activity.BUDGET_WINDOW
            self.publisher.update('100:1', 100, 1, 'turn-1', '⏳ Working · 1m', clock[0], interval=30)
        self.assertEqual(len(self.calls), before + 1)
        self.assertEqual(self.calls[-1][0], 'editMessageText')

    def test_bot_budget_file_must_be_owner_only_and_rejects_unknown_bots(self):
        loose = self.root / 'loose'
        loose.mkdir(mode=0o755)
        loose.chmod(0o755)
        with self.assertRaises(ValueError):
            activity.BotBudget('a' * 64, loose)
        with self.assertRaises(ValueError):
            activity.BotBudget('not-a-fingerprint')

    def tearDown(self):
        self.server.shutdown()
        self.server.server_close()
        self.temporary.cleanup()

    def pending_database(self):
        database=sqlite3.connect(self.root/'pending.sqlite');database.row_factory=sqlite3.Row
        database.executescript("""CREATE TABLE users(tg_user_id INTEGER,allowed INTEGER);
            INSERT INTO users VALUES(100,1),(101,1),(102,0);
            CREATE TABLE sessions(id INTEGER,chat_id INTEGER,thread_id INTEGER,codex_thread_id TEXT,creator_user_id INTEGER);
            INSERT INTO sessions VALUES(1,100,7,'origin',100),(2,100,8,'other',100);
            CREATE TABLE app_instance_lock(key TEXT,instance_id TEXT,heartbeat_at TEXT);
            CREATE TABLE human_interactions(session_id INTEGER,requester INTEGER,native_thread TEXT,kind TEXT,state TEXT,instance_id TEXT);
            CREATE TABLE incoming_updates(update_id INTEGER,status TEXT,payload_json TEXT,updated_at TEXT);
            INSERT INTO human_interactions VALUES(1,100,'origin','native','pending','bridge'),
                (1,100,'origin','task','pending','old'),(1,101,'origin','task','pending','old'),
                (1,102,'origin','task','pending','old'),(2,100,'other','task','pending','old');""")
        database.execute("INSERT INTO app_instance_lock VALUES('main','bridge',datetime('now'))")
        database.commit();return database

    def test_portable_activity_uses_only_the_current_owned_turn(self):
        with closing(self.pending_database()) as database:
            database.executescript("""
                CREATE TABLE turns(id INTEGER,session_id INTEGER,from_user_id INTEGER,
                    execution_harness TEXT,status TEXT,started_at TEXT,native_thread_id TEXT);
                CREATE TABLE interaction_instructions(session_id INTEGER,instance_id TEXT,phase TEXT,doc TEXT);
                INSERT INTO turns VALUES(10,1,100,'claude','running','2026-11-26T08:00:00Z',NULL);
                INSERT INTO interaction_instructions VALUES
                    (1,'bridge','queued','{"local_turn":10,"target_execution":{"harness":"claude"}}'),
                    (1,'bridge','queued','{"target_execution":{"harness":"claude"}}'),
                    (1,'old','queued','{"target_execution":{"harness":"claude"}}'),
                    (1,'bridge','queued','{"target_execution":{"harness":"goose"}}');
            """)
            database.execute('ALTER TABLE sessions ADD COLUMN force_fresh_thread INTEGER DEFAULT 0')
            database.execute("UPDATE sessions SET codex_thread_id=NULL,force_fresh_thread=1 WHERE id=1")
            self.assertEqual([row['thread_id'] for row in activity.activity_topics(database, False)], [8])
            self.assertEqual(sorted(row['thread_id'] for row in activity.activity_topics(database, True)), [7, 8])
            started = activity.timestamp('2026-11-26T08:00:00Z')
            early = activity.portable_activity(database, 100, 7, 100, started + 5)
            self.assertFalse(early['visible'])
            self.assertIn('Claude Code · starting · 5s · 1 waiting', early['text'])
            self.assertIsNone(activity.portable_activity(database, 100, 7, 101, started + 61))
            database.execute("UPDATE turns SET native_thread_id='approved' WHERE id=10")
            database.execute("UPDATE interaction_instructions SET phase='submitting' WHERE json_extract(doc,'$.local_turn')=10")
            active = activity.portable_activity(database, 100, 7, 100, started + 61)
            self.assertTrue(active['visible'])
            self.assertEqual(active['native'], 'approved')
            self.assertEqual(active['turn'], early['turn'])
            self.assertIn('Claude Code · working · 1m · 1 waiting', active['text'])
            database.execute("UPDATE app_instance_lock SET instance_id='replacement'")
            self.assertIsNone(activity.portable_activity(database, 100, 7, 100, started + 61))

    def test_idle_card_quiet_defaults_to_ten_seconds_and_follows_the_gateway_key(self):
        self.assertEqual(activity.idle_status_card_seconds({}), 10)
        self.assertEqual(activity.idle_status_card_seconds({'interaction': {'idle_status_card_seconds': 45}}), 45)
        for invalid in (4, 301, True, '10', 7.5):
            with self.assertRaises(ValueError):
                activity.idle_status_card_seconds({'interaction': {'idle_status_card_seconds': invalid}})
        # A Codex topic: the automatic card follows the selected quiet.
        reader = activity.Rollout(self.root / 'unused', 'parent')
        now = int(time.time())
        reader.consume({'timestamp': time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime(now)),
            'type': 'event_msg', 'payload': {'type': 'item_completed', 'item': {'type': 'UserMessage', 'id': 'r'}}})
        active = {'type': 'active'}
        self.assertIsNone(activity.status_line(active, reader, [], now+9, automatic=True))
        self.assertIn('Working', activity.status_line(active, reader, [], now+10, automatic=True))
        self.assertIsNone(activity.status_line(active, reader, [], now+44, automatic=True, quiet=45))
        self.assertIn('Working', activity.status_line(active, reader, [], now+45, automatic=True, quiet=45))

    def test_general_claude_original_shows_the_portable_card_after_the_quiet(self):
        with closing(self.pending_database()) as database:
            database.executescript("""
                CREATE TABLE turns(id INTEGER,session_id INTEGER,from_user_id INTEGER,
                    execution_harness TEXT,status TEXT,started_at TEXT,native_thread_id TEXT);
                CREATE TABLE interaction_instructions(session_id INTEGER,instance_id TEXT,phase TEXT,doc TEXT);
                CREATE TABLE conversation_inputs(id TEXT,human_id INTEGER,session_id INTEGER,phase TEXT,
                    local_turn INTEGER,retired INTEGER,doc TEXT,instance_id TEXT);
                INSERT INTO turns VALUES(20,1,100,'claude','running','2026-11-26T08:00:00Z','claude-native');
                INSERT INTO conversation_inputs VALUES
                    ('now',100,1,'sending',20,0,'{"portable":{"harness":"claude"}}','bridge'),
                    ('next',100,1,'queued',NULL,0,'{"portable":{"harness":"claude"}}','bridge'),
                    ('old',100,1,'queued',NULL,0,'{"portable":{"harness":"claude"}}','old');
            """)
            started = activity.timestamp('2026-11-26T08:00:00Z')
            # No interaction instruction: the general conversation's original owns the turn.
            self.assertFalse(activity.portable_activity(database, 100, 7, 100, started + 9)['visible'])
            card = activity.portable_activity(database, 100, 7, 100, started + 10)
            self.assertTrue(card['visible'])
            self.assertEqual(card['native'], 'claude-native')
            self.assertIn('Claude Code · working · 10s · 1 waiting', card['text'])
            self.assertFalse(activity.portable_activity(database, 100, 7, 100, started + 20, 30)['visible'])
            database.execute("UPDATE conversation_inputs SET phase='claude_replied' WHERE id='now'")
            self.assertIsNone(activity.portable_activity(database, 100, 7, 100, started + 61))
            database.execute("UPDATE conversation_inputs SET phase='sending' WHERE id='now'")
            database.execute("UPDATE app_instance_lock SET instance_id='replacement'")
            self.assertIsNone(activity.portable_activity(database, 100, 7, 100, started + 61))

    def background(self, count, now, overflow=0):
        observed = {'resident': True, 'sessionId': 'claude-native', 'overflow': overflow, 'lastReplyAt': now - 100,
                    'items': [{'kind': 'agent' if n % 2 == 0 else 'shell', 'description': f'Task {n}',
                               'startedAt': now - 60 * (count - n)} for n in range(count)]}
        return activity.background_view(observed)

    def test_background_card_is_one_compact_card_after_the_quiet(self):
        now = int(time.time())
        self.assertIsNone(activity.background_view({'resident': False, 'items': [{'kind': 'agent'}]}))
        self.assertIsNone(activity.background_view({'resident': True, 'items': []}))
        work = self.background(7, now, overflow=3)
        text = activity.background_text(work, now)
        self.assertEqual(text.splitlines(), [
            '⚙ 10 background task(s) working · 7m',
            '• agent · Task 0 · 7m', '• command · Task 1 · 6m', '• agent · Task 2 · 5m',
            '• command · Task 3 · 4m', '• agent · Task 4 · 3m', '+5 more'])
        self.assertEqual(activity.background_text(work, now, during_turn=True), '⚙ 10 background task(s)')
        latest = {'message_id': 41, 'at': now - 5}
        hidden, position = activity.background_card(work, latest, now, 10)
        self.assertIsNone(hidden)
        self.assertEqual(position, {'exchange': now - 100, 'input_id': 41})
        shown, _ = activity.background_card(work, latest, now + 5, 10)
        self.assertEqual(shown, activity.background_text(work, now + 5))
        # A console reply is an exchange too.
        work['last_reply_at'] = now
        self.assertIsNone(activity.background_card(work, None, now + 9, 10)[0])
        self.assertIsNotNone(activity.background_card(work, None, now + 10, 10)[0])

    def test_card_labels_follow_the_selected_human_language(self):
        now = int(time.time())
        work = self.background(2, now)
        self.assertIs(activity.card_labels({}), activity.CARD_LABELS['en'])
        self.assertIs(activity.card_labels({'telegram': {'human_request_language': 'xx'}}), activity.CARD_LABELS['en'])
        spanish = activity.card_labels({'telegram': {'human_request_language': 'es'}})
        self.assertEqual(activity.background_text(work, now, labels=spanish).splitlines(), [
            '⚙ 2 tarea(s) trabajando en segundo plano · 2m', '• agente · Task 0 · 2m', '• comando · Task 1 · 1m'])
        self.assertEqual(activity.background_text(work, now, during_turn=True, labels=spanish),
                         '⚙ 2 tarea(s) en segundo plano')
        self.assertEqual(set(activity.CARD_LABELS['es']), set(activity.CARD_LABELS['en']))
        with closing(self.pending_database()) as database:
            database.executescript("""
                CREATE TABLE turns(id INTEGER,session_id INTEGER,from_user_id INTEGER,
                    execution_harness TEXT,status TEXT,started_at TEXT,native_thread_id TEXT);
                CREATE TABLE interaction_instructions(session_id INTEGER,instance_id TEXT,phase TEXT,doc TEXT);
                INSERT INTO turns VALUES(10,1,100,'claude','running','2026-11-26T08:00:00Z',NULL);
                INSERT INTO interaction_instructions VALUES
                    (1,'bridge','queued','{"local_turn":10,"target_execution":{"harness":"claude"}}'),
                    (1,'bridge','queued','{"target_execution":{"harness":"claude"}}');
            """)
            started = activity.timestamp('2026-11-26T08:00:00Z')
            card = activity.portable_activity(database, 100, 7, 100, started + 61, labels=spanish)
            self.assertIn('Claude Code · iniciando · 1m · 1 en espera', card['text'])

    def test_background_card_is_edited_at_most_every_few_minutes_and_retired_when_work_ends(self):
        now = int(time.time())
        work = self.background(2, now)
        def publish(at, value=work, **kwargs):
            text = activity.background_text(value, at) if value else None
            self.publisher.update('100:7', 100, 7, 'background:claude-native', text, at,
                                  position={'exchange': now - 100, 'input_id': 41},
                                  native_thread='claude-native', interval=activity.BACKGROUND_INTERVAL, **kwargs)
        publish(now)
        self.assertEqual([method for method, _ in self.calls], ['sendMessage'])
        self.assertTrue(self.calls[0][1]['disable_notification'])
        for later in (60, 120, 299):
            publish(now + later)  # The age changed, the card waits.
        self.assertEqual(len(self.calls), 1)
        publish(now + 300)
        self.assertEqual([method for method, _ in self.calls], ['sendMessage', 'editMessageText'])
        self.assertIn('2 background task(s) working · 7m', self.calls[1][1]['text'])
        # The work ended: the one card is retired at once, no new message.
        publish(now + 310, value=None)
        self.assertEqual([method for method, _ in self.calls], ['sendMessage', 'editMessageText', 'deleteMessage'])
        self.assertNotIn('100:7', json.loads(self.path.read_text()))

    def test_console_topics_join_the_sweep_and_background_reaches_the_inventory(self):
        with closing(self.pending_database()) as database:
            database.executescript("""
                ALTER TABLE sessions ADD COLUMN force_fresh_thread INTEGER DEFAULT 0;
                CREATE TABLE turns(id INTEGER,session_id INTEGER,from_user_id INTEGER,
                    execution_harness TEXT,status TEXT,started_at TEXT,native_thread_id TEXT);
                INSERT INTO sessions VALUES(3,100,9,NULL,100,0);
            """)
            self.assertEqual(sorted(row['thread_id'] for row in activity.activity_topics(database, True)), [7, 8])
            self.assertEqual(sorted(row['thread_id'] for row in activity.activity_topics(database, True, [3])), [7, 8, 9])
            self.assertEqual(sorted(row['thread_id'] for row in activity.activity_topics(database, False, [3])), [7, 8])
        consoles = self.root / 'consoles'
        for name in ('3', '12', 'tmp', '04x'):
            (consoles / name).mkdir(parents=True)
        self.assertEqual(activity.console_sessions(consoles), [3, 12])
        self.assertEqual(activity.console_sessions(self.root / 'missing'), [])
        reader = activity.load_console_background()
        self.assertIsNotNone(reader)

    def test_pending_metadata_is_scoped_and_native_channels_require_a_fresh_owner(self):
        database=self.pending_database()
        try:
            pending=activity.pending_requests(database,100,7,100)
            self.assertEqual(pending['pending'],2)
            self.assertEqual(activity.pending_requests(database,100,7,101)['pending'],1)
            self.assertIsNone(activity.pending_requests(database,100,7,102))
            self.assertEqual(activity.pending_requests(database,100,8,100)['pending'],1)
            self.assertIsNone(activity.pending_requests(database,101,7,100))
            database.execute("UPDATE app_instance_lock SET heartbeat_at=datetime('now','-300 seconds')")
            self.assertEqual(activity.pending_requests(database,100,7,100)['pending'],1)
            database.execute("UPDATE human_interactions SET state='unknown' WHERE kind='native'")
            self.assertIn('answer outcome unconfirmed',activity.pending_requests(database,100,7,100)['line'])
            database.execute("UPDATE sessions SET codex_thread_id='replacement' WHERE id=1")
            self.assertEqual(activity.pending_requests(database,100,7,100)['pending'],0)
            self.assertIn('source session changed',activity.pending_requests(database,100,7,100)['line'])
        finally:database.close()

    def test_pending_card_reopens_and_removes_its_button_without_claiming_work(self):
        pending={'pending':1,'line':'📋 Human requests · 1 pending · /pending'}
        text=activity.with_pending(None,pending)
        self.assertNotIn('Working',text)
        self.publisher.update('100:7',100,7,'turn-a',text,100,markup=activity.pending_markup(pending))
        self.assertEqual(self.calls[-1][1]['reply_markup']['inline_keyboard'][0][0]['callback_data'],'qpending')
        self.publisher.update('100:7',100,7,'turn-a','Working',140)
        self.assertEqual(self.calls[-1][1]['reply_markup'],{'inline_keyboard':[]})
        self.publisher.update('100:7',100,7,'turn-a',None,180)
        self.assertEqual(self.calls[-1][0],'deleteMessage')

    def test_status_reads_requesting_humans_pending_metadata_and_supports_old_schemas(self):
        database=self.pending_database()
        try:
            requests=activity.StatusRequests(database,self.telegram,self.root/'status-pending.json')
            update={'message':{'chat':{'id':100},'message_thread_id':7,'message_id':20,'from':{'id':101},'text':'/status'}}
            database.execute("INSERT INTO incoming_updates VALUES(1,'handled',?,datetime('now'))",(json.dumps(update),));database.commit()
            requests.respond({'100:7':'◻️ Idle'},lambda:'weekly 78%',{'100:7':'origin'})
            self.assertIn('1 pending',self.calls[-1][1]['text'])
            self.assertNotIn('2 pending',self.calls[-1][1]['text'])
            self.assertEqual(self.calls[-1][1]['reply_markup']['inline_keyboard'][0][0]['callback_data'],'qpending')
            database.execute('DROP TABLE human_interactions')
            self.assertIsNone(activity.pending_requests(database,100,7,100))
        finally:database.close()

    def test_explicit_update_receipt_explains_wait_deadline_and_liveness(self):
        path = self.root / 'update.json'
        record = {'activation':'waiting_for_idle', 'topic_key':'100:7',
                  'waiting_for':'conversations_idle', 'worker_pid':os.getpid(),
                  'busy_conversations':2, 'deadline_at':3700, 'at':100}
        activity.atomic_json(path, record)
        line = activity.pending_update_line(path, '100:7', 100)
        self.assertIn('waiting for 2 conversation(s) to finish', line)
        self.assertIn('deadline in 1h 0m', line)
        self.assertIsNone(activity.pending_update_line(path, '100:8', 100))
        report, active, automatic = activity.combine_update_status('◻️ Idle', None, None, line)
        self.assertEqual((report, active, automatic), (line, line, line))
        self.assertIn('heartbeat stale', activity.pending_update_line(path, '100:7', 130))
        worker = subprocess.Popen(['/usr/bin/true'])
        worker.wait()
        record.update(worker_pid=worker.pid)
        activity.atomic_json(path, record)
        self.assertIn('process unavailable', activity.pending_update_line(path, '100:7', 100))
        record.update(worker_pid=os.getpid())
        record.update(at=3701)
        activity.atomic_json(path, record)
        self.assertIn('deadline elapsed', activity.pending_update_line(path, '100:7', 3701))
        record.update(activation='active')
        activity.atomic_json(path, record)
        self.assertIsNone(activity.pending_update_line(path, '100:7', 3701))
        record.update(activation='waiting_for_idle', at=100)
        activity.atomic_json(path, record)
        path.chmod(0o644)
        self.assertIsNone(activity.pending_update_line(path, '100:7', 100))

    def test_one_silent_message_survives_observer_restart_and_retires_itself(self):
        self.publisher.update('100:7', 100, 7, 'turn-a', 'Working', 100)
        message = self.publisher.entries['100:7']['message_id']
        restarted = activity.Publisher(self.telegram, self.path)
        restarted.update('100:7', 100, 7, 'turn-a', 'Waiting for agents', 140)
        restarted.update('100:7', 100, 7, 'turn-a', 'Too soon', 141)
        restarted.update('100:7', 100, 7, 'turn-a', None, 180)
        self.assertEqual([method for method, _ in self.calls], ['sendMessage', 'editMessageText', 'deleteMessage'])
        self.assertTrue(self.calls[0][1]['disable_notification'])
        self.assertEqual(self.calls[0][1]['message_thread_id'], 7)
        self.assertTrue(all(payload['message_id'] == message for _, payload in self.calls[1:]))
        self.assertEqual(json.loads(self.path.read_text()), {})
        receipt = json.loads((self.root / 'retirements.json').read_text())['100:7']
        self.assertEqual(receipt['outcome'], 'deleted')
        self.assertEqual(receipt['message_id'], message)

    def test_command_activity_is_live_scoped_and_received_status_does_not_dispatch(self):
        database = sqlite3.connect(':memory:')
        database.row_factory = sqlite3.Row
        database.executescript("""CREATE TABLE bot_state(key TEXT PRIMARY KEY,value TEXT);
            CREATE TABLE app_instance_lock(key TEXT,instance_id TEXT,heartbeat_at TEXT);
            CREATE TABLE incoming_updates(update_id INTEGER PRIMARY KEY,payload_json TEXT,status TEXT,updated_at TEXT);
            CREATE TABLE users(tg_user_id INTEGER PRIMARY KEY,allowed INTEGER);
            CREATE TABLE sessions(chat_id INTEGER,thread_id INTEGER,codex_thread_id TEXT,creator_user_id INTEGER);
            INSERT INTO users VALUES(1,1);
            INSERT INTO sessions VALUES(100,7,'parent',1);""")
        now=time.time()
        stamp=time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime(now))
        database.execute("INSERT INTO app_instance_lock VALUES('main','instance',?)", (stamp,))
        data={'instance_id':'instance','operation':'operation','phase':'synthesizing_handoff','started_at':now-40}
        database.execute("INSERT INTO bot_state VALUES('command_activity:100:7',?)", (json.dumps(data),))
        command=activity.command_activity(database,100,7,now)
        self.assertIn('Synthesizing focused handoff',command['line'])
        self.assertIsNone(activity.command_activity(database,100,8,now))
        self.assertIsNone(activity.command_activity(database,100,7,now+70))
        requests=activity.StatusRequests(database,self.telegram,self.root/'command-requests.json')
        payload={'message':{'chat':{'id':100},'message_thread_id':7,'from':{'id':1},'message_id':1001,'text':'/status'}}
        database.execute("INSERT INTO incoming_updates VALUES(1,?,'received',datetime('now'))",(json.dumps(payload),))
        contexts={'100:7':{'command':'operation','active':True,'turn':'operation'}}
        requests.respond({'100:7':command['line']},lambda:'weekly 75% available',{'100:7':'parent'},contexts)
        self.assertIn('Synthesizing focused handoff',self.calls[-1][1]['text'])
        self.assertEqual(database.execute('SELECT status FROM incoming_updates').fetchone()[0],'received')
        requests.respond({'100:7':command['line']},lambda:'weekly',{'100:7':'parent'},contexts)
        self.assertEqual(len(self.calls),1)
        database.execute("UPDATE app_instance_lock SET instance_id='new-instance'")
        self.assertIsNone(activity.command_activity(database,100,7,now))
        # Completion removes the lease; automatic cards use existing cleanup.
        self.publisher.update('100:7',100,7,'operation',command['line'],now)
        database.execute('DELETE FROM bot_state')
        self.publisher.update('100:7',100,7,'operation',None,now+1)
        self.assertEqual(self.calls[-1][0],'deleteMessage')
        database.close()

    def test_retained_card_keeps_its_observed_native_binding(self):
        path = self.root / 'retained-card.json'
        activity.atomic_json(path, {'100:7': {'chat_id':100, 'topic':7, 'message_id':101,
                                             'turn':'original-turn', 'attempted':True}})
        publisher = activity.Publisher(self.telegram,path)
        publisher.update('100:7',100,7,'original-turn','Same native report',time.time(),
                         native_thread='original-native')
        self.assertEqual(json.loads(path.read_text())['100:7']['native_thread'], 'original-native')
        self.assertEqual([method for method,_ in self.calls], ['editMessageText'])
        restarted = activity.Publisher(self.telegram,path)
        restarted.update('100:7',100,7,'replacement-turn','Foreign report',time.time(),
                         native_thread='replacement-native')
        self.assertEqual([method for method,_ in self.calls], ['editMessageText'])
        self.assertEqual(restarted.snapshot()['100:7']['message_id'], 101)

    def test_ambiguous_send_is_not_repeated_after_restart(self):
        self.answers = [None]
        self.publisher.update('100:7', 100, 7, 'turn-a', 'Working', 100)
        restarted = activity.Publisher(self.telegram, self.path)
        restarted.update('100:7', 100, 7, 'turn-a', 'Still working', 150)
        self.assertEqual(len(self.calls), 1)
        self.assertTrue(restarted.entries['100:7']['attempted'])

    def test_new_human_request_reposts_once_and_final_answer_retires_active_outer_task(self):
        reader = activity.Rollout(self.root / 'unused', 'parent')
        now = time.time()
        stamp = lambda: time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime(now - 20))
        event = lambda item: {'timestamp': stamp(), 'type': 'event_msg',
                              'payload': {'type': 'item_completed', 'item': item}}
        reader.consume(event({'type': 'UserMessage', 'id': 'request-a'}))
        line = activity.status_line({'type': 'active'}, reader, [], now)
        self.assertNotIn('updated', line)
        self.publisher.update('100:7', 100, 7, reader.request_id, line, now)
        original_message = self.publisher.entries['100:7']['message_id']
        reader.consume(event({'type': 'AgentMessage', 'phase': 'final_answer'}))
        self.assertIsNone(activity.status_line({'type': 'active'}, reader, [], now))
        # A child or a pending tool must keep the indicator alive after a final.
        self.assertIn('Waiting for 1 agent', activity.status_line({'type': 'active'}, reader, [{'type': 'active'}], now))
        reader.calls['pending'] = 'tools'
        self.assertIn('tool call', activity.status_line({'type': 'active'}, reader, [], now))
        reader.calls.clear()
        reader.consume(event({'type': 'UserMessage', 'id': 'request-b'}))
        line = activity.status_line({'type': 'active'}, reader, [], now)
        self.publisher.update('100:7', 100, 7, reader.request_id, line, now)
        self.publisher.update('100:7', 100, 7, reader.request_id, line, now + 1)
        self.assertEqual([m for m, _ in self.calls], ['sendMessage', 'deleteMessage', 'sendMessage'])
        self.assertNotEqual(original_message, self.publisher.entries['100:7']['message_id'])
        self.assertEqual(self.calls[1][1]['message_id'], original_message)
        reader.consume(event({'type': 'AgentMessage', 'phase': 'final_answer'}))
        self.publisher.update('100:7', 100, 7, reader.request_id,
                              activity.status_line({'type': 'active'}, reader, [], now), now)
        self.assertEqual(self.calls[-1][0], 'deleteMessage')
        self.assertEqual(self.publisher.entries, {})

    def test_status_only_answers_new_handled_authorized_bound_commands_once(self):
        database = sqlite3.connect(':memory:')
        database.row_factory = sqlite3.Row
        database.executescript('''CREATE TABLE incoming_updates(update_id INTEGER PRIMARY KEY,
            payload_json TEXT,status TEXT,updated_at TEXT);
            CREATE TABLE users(tg_user_id INTEGER PRIMARY KEY,allowed INTEGER);
            INSERT INTO users VALUES(1,1),(2,0);''')
        def add(identifier, text='/status', user=1, topic=7, status='handled'):
            payload = {'message': {'chat': {'id': 100}, 'message_thread_id': topic,
                'from': {'id': user}, 'message_id': identifier + 1000, 'text': text}}
            database.execute("INSERT INTO incoming_updates VALUES(?,?,?,datetime('now'))",
                             (identifier, json.dumps(payload), status))
        add(1)  # History must not trigger an unsolicited response at activation.
        path = self.root / 'status-requests.json'
        requests = activity.StatusRequests(database, self.telegram, path)
        for identifier, options in [(2, {}), (3, {'user': 2}), (4, {'topic': 99}),
                                    (5, {'text': 'secret prompt'}), (6, {'status': 'processing'})]:
            add(identifier, **options)
        reports = {'100:7': '◻️ Idle'}
        quota = lambda: 'weekly 75% available · reset in 2d 3h'
        requests.respond(reports, quota)
        self.assertEqual(len(self.calls), 1)
        payload = self.calls[0][1]
        self.assertEqual(payload['text'], '◻️ Idle · weekly 75% available · reset in 2d 3h')
        self.assertEqual(payload['reply_parameters'], {'message_id': 1002})
        self.assertEqual(payload['message_thread_id'], 7)
        self.assertNotIn('secret', path.read_text())
        restarted = activity.StatusRequests(database, self.telegram, path)
        restarted.respond(reports, quota)
        self.assertEqual(len(self.calls), 1)
        database.execute("UPDATE incoming_updates SET status='handled' WHERE update_id=6")
        self.answers = [None]
        restarted.respond(reports, quota)
        activity.StatusRequests(database, self.telegram, path).respond(reports, quota)
        self.assertEqual(len(self.calls), 2)  # Unknown delivery is never replayed.
        database.close()

    def test_status_is_not_supplemented_for_a_topic_served_outside_codex(self):
        # Refactor, 2026-12-09 02:27Z: an idle Claude topic with a retained Codex
        # thread got a second /status line with the Codex account's weekly quota.
        database = sqlite3.connect(':memory:')
        database.row_factory = sqlite3.Row
        database.executescript('''CREATE TABLE incoming_updates(update_id INTEGER PRIMARY KEY,
            payload_json TEXT,status TEXT,updated_at TEXT);
            CREATE TABLE users(tg_user_id INTEGER PRIMARY KEY,allowed INTEGER);
            CREATE TABLE sessions(id INTEGER,chat_id INTEGER,thread_id INTEGER,codex_thread_id TEXT,creator_user_id INTEGER);
            CREATE TABLE turns(id INTEGER,session_id INTEGER,execution_harness TEXT);
            INSERT INTO users VALUES(1,1);
            INSERT INTO sessions VALUES(63,100,7,'retained-codex',1),(64,100,8,'codex-a',1);
            INSERT INTO turns VALUES(1,63,'codex'),(2,63,'claude'),(3,64,'claude'),(4,64,'codex');''')
        requests = activity.StatusRequests(database, self.telegram, self.root / 'served.json')
        for identifier, topic in ((1, 7), (2, 8)):
            payload = {'message': {'chat': {'id': 100}, 'message_thread_id': topic,
                'from': {'id': 1}, 'message_id': identifier + 1000, 'text': '/status'}}
            database.execute("INSERT INTO incoming_updates VALUES(?,?,'handled',datetime('now'))",
                             (identifier, json.dumps(payload)))
        requests.respond({'100:7': '◻️ Idle', '100:8': '◻️ Idle'}, lambda: 'weekly 0% available')
        self.assertEqual([payload['message_thread_id'] for _, payload in self.calls], [8])
        database.close()

    def test_disconnect_and_recovery_replace_live_claim_without_waiting_for_cadence(self):
        self.publisher.update('100:7', 100, 7, 'turn-a', 'Working', 100)
        self.publisher.update('100:7', 100, 7, 'turn-a', '⚠️ Connection unavailable', 101)
        self.publisher.update('100:7', 100, 7, 'turn-a', 'Working', 102)
        self.assertEqual([method for method, _ in self.calls], ['sendMessage', 'editMessageText', 'editMessageText'])
        self.assertIn('Connection unavailable', self.calls[1][1]['text'])
        self.assertEqual(self.calls[2][1]['text'], 'Working')

    def observe_sweeps(self, schedule):
        """Run the real observer loop over loopback Telegram; each schedule item is
        one sweep ('ok' or 'timeout'), 8 s of observer time apart."""
        from types import SimpleNamespace
        bridge = self.root / 'bridge.sqlite'
        with closing(sqlite3.connect(bridge)) as database:
            database.executescript('''CREATE TABLE users(tg_user_id INTEGER,allowed INTEGER);
                INSERT INTO users VALUES(100,1);
                CREATE TABLE sessions(id INTEGER,chat_id INTEGER,thread_id INTEGER,
                    creator_user_id INTEGER,codex_thread_id TEXT,force_fresh_thread INTEGER,session_title TEXT);
                INSERT INTO sessions VALUES(1,100,7,100,'one',0,NULL);
                CREATE TABLE turns(id INTEGER,session_id INTEGER,from_user_id INTEGER,started_at TEXT,status TEXT);
                CREATE TABLE bot_state(key TEXT,value TEXT);
                CREATE TABLE incoming_updates(update_id INTEGER,payload_json TEXT,updated_at TEXT);''')
        home = self.root / 'native'
        (home / 'sessions').mkdir(parents=True)
        rollout = home / 'sessions' / 'one.jsonl'
        started = time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime(time.time() - 3600))
        rollout.write_text(json.dumps({'type': 'session_meta', 'payload': {'id': 'one'}}) + '\n' +
                           json.dumps({'timestamp': started, 'type': 'event_msg',
                                       'payload': {'type': 'task_started', 'turn_id': 'turn-a'}}) + '\n')
        with closing(sqlite3.connect(home / 'state_5.sqlite')) as database, database:
            database.execute('CREATE TABLE threads(id TEXT,archived INTEGER,rollout_path TEXT,source TEXT)')
            database.execute('INSERT INTO threads VALUES(?,0,?,NULL)', ('one', str(rollout)))
        config = self.root / 'config.toml'
        config.write_text(f'db_path = {json.dumps(str(bridge))}\n[codex]\n[telegram]\n'
                          f'bot_token_file = {json.dumps(str(self.root / "bot.token"))}\n'
                          f'api_base = "http://127.0.0.1:{self.server.server_port}"\n')
        clock = [1000.0]
        sweep = [0]

        class Native:
            def __init__(self, binary):
                pass
            def rpc(self, method, params):
                return None
            def status(self, thread):
                if schedule[sweep[0]] == 'timeout':
                    raise TimeoutError()
                return {'type': 'active'}
            def goal_observation(self, thread):
                return {'state': 'absent', 'goal': None}
            def close(self):
                pass

        class Stopped:
            """Observer time advances only between sweeps."""
            def __init__(self):
                self.flag = False
            def is_set(self):
                return self.flag
            def set(self):
                self.flag = True
            def wait(self, seconds):
                clock[0] += seconds
                sweep[0] += 1
                self.flag = sweep[0] >= len(schedule)

        real = activity.NativeOutage if hasattr(activity, 'NativeOutage') else None
        args = SimpleNamespace(config=config, state_dir=self.root / 'observer', inventory=False,
            restore_topic_markers=False, probe=False, topic_markers=False,
            status_requests=False, pending_update_record=None, activity_days=7,
            claude_console_state=self.root / 'consoles', retain_projections=True,
            telegram_budget_dir=None)
        threads = SimpleNamespace(Event=Stopped, Thread=threading.Thread,
                                  Lock=threading.Lock, RLock=threading.RLock)
        with (mock.patch.object(activity, 'threading', threads),
              mock.patch.object(activity, 'NativeOutage', create=True,
                                new=lambda: real(clock=lambda: clock[0])),
              mock.patch.object(activity, 'Native', Native),
              mock.patch.object(activity.signal, 'signal'),
              mock.patch.dict(os.environ, {'CODEX_HOME': str(home)})):
            activity.run(args)
        return [payload['text'] for method, payload in self.calls
                if method in ('sendMessage', 'editMessageText')]

    def test_one_slow_native_read_keeps_the_card_without_a_warning(self):
        texts = self.observe_sweeps(['ok', 'timeout', 'ok'])
        self.assertTrue(texts and texts[0].startswith('⏳ Working'), texts)
        self.assertFalse([text for text in texts if 'unavailable' in text], texts)

    def test_native_failure_beyond_grace_is_published_once(self):
        # First failure at 8 s; 45 s of continuous failure is reached at 56 s.
        texts = self.observe_sweeps(['ok'] + ['timeout'] * 9)
        warnings = [text for text in texts if 'Native connection unavailable' in text]
        self.assertEqual(len(warnings), 1, texts)
        self.assertEqual(texts[-1], warnings[0])
        self.assertTrue(texts[0].startswith('⏳ Working'), texts)

    def test_recovery_after_the_warning_restores_the_normal_card(self):
        texts = self.observe_sweeps(['ok'] + ['timeout'] * 7 + ['ok'])
        self.assertIn('Native connection unavailable', texts[-2])
        self.assertTrue(texts[-1].startswith('⏳ Working'), texts)

    def test_wrong_topic_receipt_never_becomes_an_edit_target(self):
        self.answers = [{'ok': True, 'result': {'message_id': 900, 'chat': {'id': 100}, 'message_thread_id': 8}}]
        self.publisher.update('100:7', 100, 7, 'turn-a', 'Working', 100)
        self.publisher.update('100:7', 100, 7, 'turn-a', 'Still working', 150)
        self.publisher.update('100:7', 100, 7, 'turn-a', None, 200)
        self.assertEqual([method for method, _ in self.calls], ['sendMessage'])

    def test_delete_failure_makes_status_inactive_without_touching_assistant_messages(self):
        self.publisher.update('100:7', 100, 7, 'turn-a', 'Working', 100)
        self.answers = [{'ok': False, 'error_code': 400, 'description': "message can't be deleted"}, {'ok': True, 'result': {}}]
        self.publisher.update('100:7', 100, 7, 'turn-a', None, 140)
        self.assertEqual(self.calls[-1][0], 'editMessageText')
        self.assertIn('Activity monitoring ended', self.calls[-1][1]['text'])
        self.assertEqual(self.calls[-1][1]['message_id'], 101)
        self.assertEqual(self.publisher.entries, {})
        self.assertEqual(json.loads((self.root / 'retirements.json').read_text())['100:7']['outcome'], 'marked_inactive')

    def test_explicit_rate_limit_delays_safe_retry(self):
        self.answers = [{'ok': False, 'error_code': 429, 'parameters': {'retry_after': 60}}]
        self.publisher.update('100:7', 100, 7, 'turn-a', 'Working', 100)
        self.publisher.update('100:7', 100, 7, 'turn-a', 'Still working', 140)
        self.assertEqual(len(self.calls), 1)
        self.elapse_bot_cooldown()
        self.publisher.update('100:7', 100, 7, 'turn-a', 'Still working', 161)
        self.assertEqual(len(self.calls), 2)
        self.assertEqual(self.publisher.entries['100:7']['message_id'], 102)

    def test_unchanged_cards_survive_restart_but_changed_buttons_are_published(self):
        self.publisher.update('100:7', 100, 7, 'a', 'Waiting for your answer', 100)
        self.publisher = activity.Publisher(self.telegram, self.path)
        self.publisher.update('100:7', 100, 7, 'a', 'Waiting for your answer', 140)
        self.publisher.update('100:7', 100, 7, 'a', 'Waiting for your answer', 180, requested=True)
        self.assertEqual(len(self.calls), 1)
        markup = {'inline_keyboard': [[{'text': 'Review', 'callback_data': 'test'}]]}
        self.publisher.update('100:7', 100, 7, 'a', 'Waiting for your answer', 220, markup=markup)
        self.assertEqual([m for m, _ in self.calls], ['sendMessage', 'editMessageText'])
        self.assertEqual(self.calls[-1][1]['reply_markup'], markup)
        self.publisher.update('100:7', 100, 7, 'a', 'Waiting for your answer', 260)
        self.assertEqual(self.calls[-1][1]['reply_markup'], {'inline_keyboard': []})
        self.assertNotIn('Waiting for your answer', self.path.read_text())

    def test_rejected_edit_is_not_hammered_and_cleanup_respects_retry_after(self):
        self.publisher.update('100:7', 100, 7, 'a', 'Working', 100)
        self.answers = [{'ok': False, 'error_code': 400, 'description': 'message is not modified'}]
        self.publisher.entries['100:7'].pop('accepted_payload')  # Pre-upgrade receipt.
        self.publisher.update('100:7', 100, 7, 'a', 'Working', 140)
        self.publisher.update('100:7', 100, 7, 'a', 'Working', 180)
        self.assertEqual(len(self.calls), 2)
        self.answers = [{'ok': False, 'error_code': 400, 'description': 'invalid presentation'}]
        self.publisher.update('100:7', 100, 7, 'a', 'New state', 220)
        self.publisher = activity.Publisher(self.telegram, self.path)
        self.publisher.update('100:7', 100, 7, 'a', 'New state', 260)
        self.assertEqual(len(self.calls), 3)
        self.answers = [{'ok': False, 'error_code': 429, 'parameters': {'retry_after': 3600}}]
        self.publisher.update('100:7', 100, 7, 'a', None, time.time())
        self.publisher.update('100:7', 100, 7, 'b', 'New turn', time.time()+60)
        self.assertEqual(self.calls[-1][0], 'deleteMessage')
        self.assertEqual(len(self.calls), 4)  # No edit fallback or replacement send.

    def test_incremental_native_tools_agents_partial_records_and_binding(self):
        path = self.root / 'rollout.jsonl'
        records = [
            {'type': 'session_meta', 'payload': {'id': 'native-a'}},
            {'timestamp': '2026-10-06T12:00:00Z', 'type': 'event_msg', 'payload': {'type': 'task_started', 'turn_id': 'turn-a'}},
            {'type': 'response_item', 'payload': {'type': 'function_call', 'call_id': 'tool-1', 'name': 'secret_command', 'arguments': 'NEVER DISPLAY'}},
            {'type': 'event_msg', 'payload': {'type': 'item_completed', 'item': {'type': 'SubAgentActivity', 'kind': 'started', 'agent_thread_id': 'child-a'}}},
        ]
        path.write_text(''.join(json.dumps(record) + '\n' for record in records))
        reader = activity.Rollout(path, 'native-a')
        reader.refresh()
        self.assertEqual(len(reader.calls), 1)
        line = activity.status_line({'type': 'active'}, reader, [{'type': 'active'}], activity.timestamp('2026-10-06T12:02:00Z'))
        self.assertIn('1 tool call(s) active', line)
        self.assertIn('1 agent(s) active', line)
        self.assertNotIn('secret', line)
        self.assertNotIn('NEVER DISPLAY', line)
        partial = json.dumps({'type': 'response_item', 'payload': {'type': 'function_call_output', 'call_id': 'tool-1'}})
        with path.open('a') as stream:
            stream.write(partial[:20])
        offset = reader.offset
        reader.refresh()
        self.assertEqual(reader.offset, offset)
        with path.open('a') as stream:
            stream.write(partial[20:] + '\n')
        reader.refresh()
        self.assertEqual(reader.calls, {})
        self.assertIsNone(activity.status_line({'type': 'idle'}, reader, [{'type': 'idle'}], time.time()))
        self.assertIn('Waiting for 1 agent', activity.status_line({'type': 'idle'}, reader, [{'type': 'active'}], time.time()))
        with self.assertRaises(ValueError):
            activity.Rollout(path, 'other-native-thread').refresh()

    def test_sqlite_observation_is_readonly_and_never_reads_input_payloads(self):
        path = self.root / 'bridge.sqlite'
        with sqlite3.connect(path) as connection:
            connection.execute('CREATE TABLE sessions(id INTEGER, codex_thread_id TEXT)')
            connection.execute("INSERT INTO sessions VALUES(1,'bound-thread')")
        connection = activity.readonly(path)
        try:
            self.assertEqual(connection.execute('SELECT codex_thread_id FROM sessions').fetchone()[0], 'bound-thread')
            with self.assertRaises(sqlite3.OperationalError):
                connection.execute('DELETE FROM sessions')
        finally:
            connection.close()

    def test_native_goal_read_is_scoped_and_never_changes_idle_to_working(self):
        native = object.__new__(activity.Native)
        calls = []
        goal = {'threadId': 'native-a', 'status': 'paused', 'objective': '  Shared resources\n projection  '}
        def rpc(method, params):
            calls.append((method, params))
            return {'goal': goal}
        native.rpc = rpc
        self.assertIn('paused · Shared resources projection', activity.goal_line(native.goal('native-a')))
        self.assertEqual(calls, [('thread/goal/get', {'threadId': 'native-a'})])
        with self.assertRaises(ValueError):
            native.goal('native-b')
        goal['status'] = 'blocked'
        self.assertIn('blocked', activity.goal_line(goal))
        for status in ('active', 'paused', 'blocked', 'usageLimited', 'budgetLimited', 'complete'):
            goal['status'] = status
            self.assertIn(status, activity.goal_line(goal))
        goal['objective'] = 'x' * 1000
        self.assertLess(len(activity.goal_line(goal)), 220)
        self.assertIsNone(activity.goal_line(None))
        goal['status'] = 'invented'
        self.assertIsNone(activity.goal_line(goal))
        reader = activity.Rollout(self.root / 'unused', 'native-a')
        self.assertIsNone(activity.status_line({'type': 'idle'}, reader, [], 100, automatic=True))

    def test_observer_methods_cannot_consume_updates_or_start_turns(self):
        for method in ('getUpdates', 'getMe', 'sendDocument'):
            with self.assertRaises(ValueError):
                self.telegram.call(method, {})
        native = object.__new__(activity.Native)
        for method in ('turn/start', 'turn/steer', 'thread/resume', 'thread/goal/set', 'thread/goal/clear'):
            with self.assertRaises(ValueError):
                native.rpc(method, {})
        self.assertEqual(self.calls, [])

    def test_child_status_requires_native_ancestry_not_a_rollout_reference(self):
        database = sqlite3.connect(':memory:')
        database.row_factory = sqlite3.Row
        database.execute('CREATE TABLE threads(id TEXT,source TEXT,archived INTEGER)')
        for child, parent in [('child-a', 'parent-a'), ('nested', 'child-a'), ('foreign', 'parent-b'), ('cycle', 'cycle')]:
            source = json.dumps({'subagent': {'thread_spawn': {'parent_thread_id': parent}}})
            database.execute('INSERT INTO threads VALUES(?,?,0)', (child, source))
        try:
            self.assertTrue(activity.linked_child(database, 'child-a', 'parent-a'))
            self.assertTrue(activity.linked_child(database, 'nested', 'parent-a'))
            self.assertFalse(activity.linked_child(database, 'foreign', 'parent-a'))
            self.assertFalse(activity.linked_child(database, 'cycle', 'parent-a'))
            self.assertFalse(activity.linked_child(database, 'missing', 'parent-a'))
        finally:
            database.close()

    def test_weekly_available_uses_duration_and_codex_bucket(self):
        window = lambda used, duration: {'usedPercent': used, 'windowDurationMins': duration}
        response = {'rateLimits': {'primary': window(80, 300), 'secondary': window(25, 10080)}}
        self.assertEqual(activity.weekly_available(response), 75)
        response['rateLimitsByLimitId'] = {'codex': {'primary': window(40, 10080), 'secondary': window(70, 300)},
                                         'other': {'secondary': window(90, 10080)}}
        self.assertEqual(activity.weekly_available(response), 60)
        self.assertEqual(activity.weekly_label(60), 'weekly 60% available · reset n/a')
        for value in (None, {}, {'rateLimits': {'secondary': window(40, 300)}},
                      {'rateLimits': {'secondary': window(float('nan'), 10080)}}):
            self.assertIsNone(activity.weekly_available(value))

    def test_weekly_read_is_cached_and_failure_never_keeps_an_old_percentage(self):
        class FakeNative:
            count = 0
            def rpc(self, method, params):
                self.count += 1
                self.method, self.params = method, params
                if self.count > 1:
                    raise TimeoutError()
                return {'rateLimits': {'secondary': {'usedPercent': 20, 'windowDurationMins': 10080, 'resetsAt': 200000}}}
        native, limit = FakeNative(), activity.WeeklyLimit()
        self.assertEqual(limit.read(native, 100), 80)
        self.assertEqual(limit.read(native, 159), 80)
        self.assertEqual(native.count, 1)
        self.assertEqual(limit.resets_at, 200000)
        self.assertIsNone(limit.read(native, 160))
        self.assertIsNone(limit.resets_at)
        self.assertEqual(native.method, 'account/rateLimits/read')
        self.assertIsNone(native.params)
        self.assertEqual(activity.weekly_label(limit.available), 'weekly n/a')

    def test_weekly_reset_uses_same_window_and_countdown_changes_without_refetch(self):
        window = lambda duration, reset: {'usedPercent': 25, 'windowDurationMins': duration, 'resetsAt': reset}
        response = {'rateLimits': {'primary': window(300, 100), 'secondary': window(10080, 200000)}}
        self.assertEqual(activity.weekly_snapshot(response), (75, 200000))
        response['rateLimitsByLimitId'] = {'codex': {'primary': window(10080, 300000)}}
        self.assertEqual(activity.weekly_snapshot(response), (75, 300000))
        for seconds, expected in [(183600, '2d 3h'), (7500, '2h 5m'), (180, '3m'), (59, '<1m'), (-60, '<1m')]:
            self.assertEqual(activity.weekly_label(75, 200000, 200000 - seconds),
                             f'weekly 75% available · reset in {expected}')
        for invalid in [None, True, '300000', float('nan'), float('inf'), -10]:
            response['rateLimitsByLimitId']['codex']['primary']['resetsAt'] = invalid
            self.assertEqual(activity.weekly_snapshot(response), (75, None))

    def test_unloaded_native_session_is_idle_and_child_work_remains_visible(self):
        reader = activity.Rollout(self.root / 'unused', 'parent')
        now = time.time()
        reader.work_running = False
        # Unloading a stored thread is a successful native read, not a lost connection.
        self.assertEqual(activity.status_report({'type': 'notLoaded'}, reader, [], now), '◻️ Idle')
        self.assertIsNone(activity.status_line({'type': 'notLoaded'}, reader, [], now, automatic=True))
        self.assertIn('Waiting for 1 agent', activity.status_report(
            {'type': 'notLoaded'}, reader, [{'type': 'active'}], now))
        for kind in ('unknown', 'systemError'):
            self.assertIn('unavailable', activity.status_report({'type': kind}, reader, [], now))

    def test_automatic_indicator_shows_silent_work_and_ignores_tool_identity_churn(self):
        # The thirty-second quiet configured by an older profile.
        reader = activity.Rollout(self.root / 'unused', 'parent')
        now = int(time.time())
        def exchange(kind, at):
            reader.consume({'timestamp': time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime(at)),
                'type': 'event_msg', 'payload': {'type': 'item_completed', 'item': kind}})
        exchange({'type': 'UserMessage', 'id': 'request'}, now)
        self.assertIn('Working', activity.status_line({'type': 'active'}, reader, [], now))
        self.assertIsNone(activity.status_line({'type': 'active'}, reader, [], now, automatic=True, quiet=30))
        self.assertIsNone(activity.status_line({'type': 'active'}, reader, [], now+29, automatic=True, quiet=30))
        self.assertIn('Working', activity.status_line({'type': 'active'}, reader, [], now+30, automatic=True, quiet=30))
        reader.calls['pending-a'] = 'tools'
        self.assertIn('tool call', activity.status_line({'type': 'active'}, reader, [], now+31, automatic=True, quiet=30))
        reader.calls = {'pending-b': 'tools'}
        self.assertIn('tool call', activity.status_line({'type': 'active'}, reader, [], now+32, automatic=True, quiet=30))
        exchange({'type': 'AgentMessage', 'phase': 'commentary'}, now+33)
        self.assertIsNone(activity.status_line({'type': 'active'}, reader, [], now+33, automatic=True, quiet=30))
        self.assertIsNone(activity.status_line({'type': 'active'}, reader, [], now+62, automatic=True, quiet=30))
        self.assertIn('tool call', activity.status_line({'type': 'active'}, reader, [], now+63, automatic=True, quiet=30))
        reader.calls.clear()
        exchange({'type': 'AgentMessage', 'phase': 'final_answer'}, now+64)
        self.assertIsNone(activity.status_line({'type': 'active'}, reader, [], now+94, automatic=True, quiet=30))
        self.assertIsNone(activity.status_line({'type': 'idle'}, reader, [], now+94, automatic=True, quiet=30))

    def test_status_cache_revalidates_binding_and_marks_stale_snapshots_unconfirmed(self):
        db = sqlite3.connect(':memory:')
        db.row_factory = sqlite3.Row
        db.executescript('''CREATE TABLE incoming_updates(update_id INTEGER PRIMARY KEY,
            payload_json TEXT,status TEXT,updated_at TEXT);
            CREATE TABLE users(tg_user_id INTEGER PRIMARY KEY,allowed INTEGER);
            CREATE TABLE sessions(chat_id INTEGER,thread_id INTEGER,codex_thread_id TEXT,creator_user_id INTEGER);
            INSERT INTO users VALUES(1,1);
            INSERT INTO sessions VALUES(100,7,'original',1);''')
        requests = activity.StatusRequests(db, self.telegram, self.root / 'status-requests.json')
        cache = activity.StatusCache()
        quota = activity.WeeklyLimit()
        quota.available, quota.resets_at = 75, time.time()+3600
        contexts = {'100:7': {'turn': 'request-a', 'active': True}}
        cache.update({'100:7':'Working'}, {'100:7':'original'}, quota, contexts)
        def add(identifier):
            db.execute("INSERT INTO incoming_updates VALUES(?,?,?,datetime('now'))", (identifier,
                json.dumps({'message':{'chat':{'id':100}, 'message_thread_id':7, 'from':{'id':1},
                'message_id':identifier+1000,'text':'/status'}}), 'handled'))
        add(1)
        db.execute("UPDATE sessions SET codex_thread_id='replacement'")
        cache.respond(requests, self.publisher)
        self.assertEqual(self.calls, [])
        cache.update({'100:7':'Working'}, {'100:7':'replacement'}, quota, contexts)
        reports, bindings, available, reset, observed, contexts = cache.value
        cache.value = (reports, bindings, available, reset, observed-30, contexts)
        cache.respond(requests, self.publisher)
        self.assertIn('unconfirmed', self.calls[0][1]['text'])
        self.assertIn('weekly n/a', self.calls[0][1]['text'])
        self.assertEqual(self.publisher.snapshot(), {})
        cache.respond(requests, self.publisher)
        self.assertEqual(len(self.calls),1)
        db.close()

    def test_goal_status_is_literal_escaped_and_topic_scoped_over_http(self):
        db = sqlite3.connect(':memory:')
        db.row_factory = sqlite3.Row
        db.executescript("CREATE TABLE incoming_updates(update_id INTEGER PRIMARY KEY,\n            payload_json TEXT,status TEXT,updated_at TEXT);\n            CREATE TABLE users(tg_user_id INTEGER PRIMARY KEY,allowed INTEGER);\n            CREATE TABLE sessions(chat_id INTEGER,thread_id INTEGER,codex_thread_id TEXT,creator_user_id INTEGER);\n            INSERT INTO users VALUES(1,1);\n            INSERT INTO sessions VALUES(100,7,'native-a',1);\n            INSERT INTO sessions VALUES(100,8,'native-b',1);")
        try:
            requests = activity.StatusRequests(db, self.telegram, self.root / 'goal-requests.json')
            cache, quota = activity.StatusCache(), activity.WeeklyLimit()
            for number, topic in ((1, 7), (2, 8)):
                payload = {'message': {'chat': {'id': 100}, 'message_thread_id': topic,
                    'from': {'id': 1}, 'message_id': number, 'text': '/status'}}
                db.execute("INSERT INTO incoming_updates VALUES(?,?,'handled',datetime('now'))",
                           (number, json.dumps(payload)))
            cache.update({'100:7': activity.with_goal('◻️ Idle', activity.goal_line({'status': 'paused', 'objective': 'Project <A>'})),
                          '100:8': activity.with_goal('◻️ Idle', activity.goal_line({'status': 'blocked', 'objective': 'Project B'}))},
                         {'100:7': 'native-a', '100:8': 'native-b'}, quota)
            cache.respond(requests, self.publisher)
            self.assertEqual(len(self.calls), 2)
            self.assertIn('paused · Project &lt;A&gt;', self.calls[0][1]['text'])
            self.assertNotIn('Project B', self.calls[0][1]['text'])
            self.assertIn('blocked · Project B', self.calls[1][1]['text'])
            self.assertNotIn('Project &lt;A&gt;', self.calls[1][1]['text'])
            self.assertFalse(self.publisher.entries, 'paused/blocked goals published a Working card')
        finally:
            db.close()

    def test_automatic_work_card_keeps_goal_metadata_and_retires_at_idle(self):
        now = time.time()
        reader = activity.Rollout(self.root / 'goal-card.jsonl', 'parent')
        reader.started = time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime(now - 90))
        goal = activity.goal_line({'status': 'active', 'objective': 'Check <goal> ' + 'x' * 250})
        text = activity.with_goal(activity.status_line({'type': 'active'}, reader, [], now,
                                                       automatic=True), goal)
        self.publisher.update('100:7', 100, 7, 'request-a', text, now)
        self.assertIn('Working', self.calls[0][1]['text'])
        self.assertIn('Goal · active · Check &lt;goal&gt;', self.calls[0][1]['text'])
        self.assertIn('…', self.calls[0][1]['text'])
        self.assertEqual(self.calls[0][1]['message_thread_id'], 7)
        blocked = activity.goal_line({'status': 'blocked', 'objective': 'Waiting for a person'})
        idle = activity.with_goal(activity.status_line({'type': 'idle'}, reader, [], now + 35,
                                                      automatic=True), blocked)
        self.assertIsNone(idle, 'goal metadata created automatic work while idle')
        self.publisher.update('100:7', 100, 7, 'request-a', idle, now + 35)
        self.assertEqual(self.publisher.snapshot(), {})
        self.assertEqual(self.calls[-1][0], 'deleteMessage')

    def test_status_command_is_answered_while_native_observation_is_not_running(self):
        path = self.root / 'bridge.sqlite3'
        db = sqlite3.connect(path)
        db.executescript('''CREATE TABLE incoming_updates(update_id INTEGER PRIMARY KEY,
            payload_json TEXT,status TEXT,updated_at TEXT);
            CREATE TABLE users(tg_user_id INTEGER PRIMARY KEY,allowed INTEGER);
            CREATE TABLE sessions(chat_id INTEGER,thread_id INTEGER,codex_thread_id TEXT,creator_user_id INTEGER);
            INSERT INTO users VALUES(1,1);
            INSERT INTO sessions VALUES(100,7,'bound',1);''')
        db.commit()
        cache = activity.StatusCache()
        quota = activity.WeeklyLimit()
        quota.available, quota.resets_at = 78, time.time()+86400
        cache.update({'100:7':'Working'}, {'100:7':'bound'}, quota)
        stopped = threading.Event()
        worker = threading.Thread(target=activity.watch_status_requests,
            args=({'db_path':str(path)}, self.root, cache, stopped, self.telegram))
        worker.start()
        try:
            deadline=time.monotonic()+2
            while not (self.root/'status-requests.json').exists():
                self.assertLess(time.monotonic(), deadline)
                time.sleep(.01)
            started=time.monotonic()
            db.execute("INSERT INTO incoming_updates VALUES(1,?,'handled',datetime('now'))", (json.dumps(
                {'message':{'chat':{'id':100},'message_thread_id':7,'from':{'id':1},
                'message_id':1001,'text':'/status'}}),))
            db.commit()
            while not self.calls:
                self.assertLess(time.monotonic()-started, 1.5)
                time.sleep(.01)
            self.assertIn('Working',self.calls[0][1]['text'])
            self.assertIn('weekly 78%',self.calls[0][1]['text'])
            self.assertEqual(self.calls[0][1]['reply_parameters'], {'message_id':1001})
        finally:
            stopped.set()
            worker.join(timeout=2)
            db.close()
        self.assertFalse(worker.is_alive())

    def test_active_status_commands_share_the_automatic_message_and_finish_cleanup(self):
        db = sqlite3.connect(':memory:')
        db.row_factory = sqlite3.Row
        db.executescript('''CREATE TABLE incoming_updates(update_id INTEGER PRIMARY KEY,
            payload_json TEXT,status TEXT,updated_at TEXT);
            CREATE TABLE users(tg_user_id INTEGER PRIMARY KEY,allowed INTEGER);
            CREATE TABLE sessions(chat_id INTEGER,thread_id INTEGER,codex_thread_id TEXT,creator_user_id INTEGER);
            INSERT INTO users VALUES(1,1);
            INSERT INTO sessions VALUES(100,7,'bound',1);''')
        requests = activity.StatusRequests(db, self.telegram, self.root / 'requests.json')
        cache, quota = activity.StatusCache(), activity.WeeklyLimit()
        quota.available, quota.resets_at = 78, time.time() + 86400
        cache.update({'100:7': 'Working'}, {'100:7': 'bound'}, quota,
                     {'100:7': {'turn': 'request-a', 'active': True}})
        now = time.time()
        self.publisher.update('100:7', 100, 7, 'request-a', 'Working', now)
        original = self.publisher.snapshot()['100:7']['message_id']
        for update in (1, 2):
            db.execute("INSERT INTO incoming_updates VALUES(?,?,'handled',datetime('now'))", (update,
                json.dumps({'message': {'chat': {'id': 100}, 'message_thread_id': 7,
                    'from': {'id': 1}, 'message_id': 1000 + update, 'text': '/status'}})))
            cache.respond(requests, self.publisher)
        self.assertEqual([method for method, _ in self.calls],
                         ['sendMessage', 'editMessageText'])
        self.assertEqual([receipt['message_id'] for receipt in requests.state['attempted'].values()],
                         [original, original])
        restarted = activity.Publisher(self.telegram, self.path)
        # A new commentary exchange would suppress automatic creation, but the
        # explicitly requested card must keep updating for this same request.
        restarted.update('100:7', 100, 7, 'request-a', None, now + 40,
                         active_text='Waiting for 1 agent · weekly 78% available')
        self.assertEqual(self.calls[-1][0], 'editMessageText')
        self.assertEqual(self.calls[-1][1]['message_id'], original)
        self.assertIn('Waiting for 1 agent', self.calls[-1][1]['text'])
        restarted.update('100:7', 100, 7, 'request-a', None, now + 48)
        self.assertEqual(self.calls[-1][0], 'deleteMessage')
        self.assertEqual(restarted.snapshot(), {})
        # The explicit request does not bypass silence grace for a later turn.
        restarted.update('100:7', 100, 7, 'request-b', None, now + 50, active_text='Working')
        self.assertEqual(restarted.snapshot(), {})
        db.close()

    def test_concurrent_manual_and_automatic_status_create_only_one_card(self):
        barrier = threading.Barrier(2)
        def publish(requested):
            barrier.wait(timeout=2)
            self.publisher.update('100:7', 100, 7, 'request-a', 'Working', time.time(),
                                  requested=requested, reply_to=1001 if requested else None)
        threads = [threading.Thread(target=publish, args=(requested,)) for requested in (True, False)]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join(timeout=3)
            self.assertFalse(thread.is_alive())
        self.assertEqual(sum(method == 'sendMessage' for method, _ in self.calls), 1)
        entry = self.publisher.snapshot()['100:7']
        self.assertTrue(entry['requested'])
        self.assertEqual(entry['message_id'], 101)

    def test_reactivated_child_shows_automatic_status_after_quiet_parent_final(self):
        path = self.root / 'reactivated.jsonl'
        now = time.time()
        stamp = lambda seconds: time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime(now - seconds))
        records = [
            {'type': 'session_meta', 'payload': {'id': 'parent'}},
            {'timestamp': stamp(90), 'type': 'event_msg',
             'payload': {'type': 'task_started', 'turn_id': 'request-a'}},
            {'timestamp': stamp(80), 'type': 'event_msg', 'payload': {'type': 'item_completed',
             'item': {'type': 'AgentMessage', 'phase': 'final_answer'}}},
            {'timestamp': stamp(75), 'type': 'event_msg', 'payload': {'type': 'item_completed',
             'item': {'type': 'SubAgentActivity', 'kind': 'completed', 'agent_thread_id': 'child'}}},
            {'timestamp': stamp(31), 'type': 'event_msg', 'payload': {'type': 'item_completed',
             'item': {'type': 'SubAgentActivity', 'kind': 'interacted', 'agent_thread_id': 'child'}}},
        ]
        path.write_text(''.join(json.dumps(r) + '\n' for r in records))
        index = sqlite3.connect(':memory:')
        index.row_factory = sqlite3.Row
        index.execute('CREATE TABLE threads(id TEXT,source TEXT,archived INTEGER)')
        index.execute('INSERT INTO threads VALUES(?,?,0)', ('child', json.dumps(
            {'subagent': {'thread_spawn': {'parent_thread_id': 'parent'}}})))
        reader = activity.Rollout(path, 'parent')
        reader.refresh()
        self.assertFalse(reader.work_running)
        self.assertEqual(reader.agents, {'child'})
        children = [{'type': 'active'} for child in reader.agents
                    if activity.linked_child(index, child, 'parent')]
        line = activity.status_line({'type': 'idle'}, reader, children, now, automatic=True)
        self.assertIn('Waiting for 1 agent', line)
        self.publisher.update('100:7', 100, 7, reader.request_id, line, now)
        self.assertEqual(self.calls[0][0], 'sendMessage')  # No /status command.
        self.assertTrue(self.publisher.snapshot()['100:7']['message_id'])
        # Routine subagent events must not restart the thirty-second silence grace.
        self.assertEqual(reader.last_exchange, stamp(80))
        records[-1]['payload']['item']['kind'] = 'completed'
        with path.open('a') as stream:
            stream.write(json.dumps(records[-1]) + '\n')
        reader.refresh()
        self.assertEqual(reader.agents, set())
        line = activity.status_line({'type': 'idle'}, reader, [], now + 8, automatic=True)
        self.publisher.update('100:7', 100, 7, reader.request_id, line, now + 8)
        self.assertEqual(self.calls[-1][0], 'deleteMessage')
        index.close()

    def test_same_turn_card_moves_below_new_exchanges_then_edits_in_place(self):
        old = {'exchange': 'commentary-a', 'input_id': 1000}
        new = {'exchange': 'commentary-b', 'input_id': 1000}
        self.publisher.update('100:7', 100, 7, 'request-a', 'Working', 100,
                              requested=True, position=old)
        first = self.publisher.snapshot()['100:7']['message_id']
        # Same native request, but an assistant message is now below the card.
        self.publisher.update('100:7', 100, 7, 'request-a', None, 101,
                              active_text='Working', position=new)
        self.assertEqual([m for m, _ in self.calls], ['sendMessage', 'deleteMessage'])
        self.assertEqual(self.calls[-1][1]['message_id'], first)
        self.assertEqual(self.publisher.snapshot(), {})
        self.publisher.update('100:7', 100, 7, 'request-a', 'Working', 132,
                              active_text='Working', position=new)
        last = self.publisher.snapshot()['100:7']['message_id']
        self.assertNotEqual(first, last)
        self.publisher.update('100:7', 100, 7, 'request-a', 'Waiting for agent', 163,
                              position=new)
        self.assertEqual(self.calls[-1][0], 'editMessageText')
        self.assertEqual(self.calls[-1][1]['message_id'], last)
        # A slash command creates no native user item, but still moves the card.
        command = dict(new, input_id=1004)
        self.publisher.update('100:7', 100, 7, 'request-a', None, 164,
                              active_text='Working', position=command)
        self.assertEqual(self.calls[-1][0], 'deleteMessage')
        self.assertEqual(self.publisher.snapshot(), {})

    def test_status_command_repositions_card_after_standard_session_details(self):
        db = sqlite3.connect(':memory:'); db.row_factory = sqlite3.Row
        db.executescript('''CREATE TABLE incoming_updates(update_id INTEGER PRIMARY KEY,
            payload_json TEXT,status TEXT,updated_at TEXT);
            CREATE TABLE users(tg_user_id INTEGER PRIMARY KEY,allowed INTEGER);
            CREATE TABLE sessions(chat_id INTEGER,thread_id INTEGER,codex_thread_id TEXT,creator_user_id INTEGER);
            INSERT INTO users VALUES(1,1);
            INSERT INTO users VALUES(2,0);
            INSERT INTO sessions VALUES(100,7,'bound',1);''')
        requests = activity.StatusRequests(db, self.telegram, self.root / 'requests.json')
        old = {'exchange': 'commentary', 'input_id': 1000}
        now = time.time()
        self.publisher.update('100:7', 100, 7, 'request-a', 'Working', now, position=old)
        original = self.publisher.snapshot()['100:7']['message_id']
        for update, sender, topic in ((1, 1, 7), (2, 2, 7), (3, 1, 8)):
            db.execute("INSERT INTO incoming_updates VALUES(?,?,'handled',datetime('now'))", (update,
                json.dumps({'message': {'chat': {'id': 100}, 'message_thread_id': topic,
                    'from': {'id': sender}, 'message_id': 1000 + update,
                    'date': int(now), 'text': '/status'}})))
        latest = activity.latest_input(db, 100, 7)
        self.assertEqual(latest['message_id'], 1001)
        self.assertEqual(latest['at'], int(now))
        requests.respond({'100:7': 'Working'}, lambda: 'weekly 78% available', {'100:7': 'bound'},
                         {'100:7': {'active': True, 'turn': 'request-a', 'position': old}}, self.publisher)
        self.assertEqual([m for m, _ in self.calls], ['sendMessage', 'deleteMessage', 'sendMessage'])
        self.assertNotEqual(original, self.publisher.snapshot()['100:7']['message_id'])
        self.assertEqual(self.calls[-1][1]['reply_parameters'], {'message_id': 1001})
        self.assertEqual(self.publisher.snapshot()['100:7']['position']['input_id'], 1001)
        db.close()

    def test_async_question_does_not_mark_continuing_native_work_completed(self):
        reader = activity.Rollout(self.root / 'unused', 'parent')
        now = time.time()
        stamp = lambda seconds: time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime(now - seconds))
        reader.consume({'timestamp': stamp(90), 'type': 'event_msg',
                        'payload': {'type': 'task_started', 'turn_id': 'request-a'}})
        reader.consume({'timestamp': stamp(31), 'type': 'event_msg', 'payload': {
            'type': 'item_completed', 'item': {'type': 'AgentMessage',
                'phase': 'final_answer', 'delivery': 'async', 'questions': [{}]}}})
        line = activity.status_line({'type': 'active'}, reader, [], now, automatic=True)
        self.assertIn('Working', line)
        reader.consume({'timestamp': stamp(0), 'type': 'event_msg',
                        'payload': {'type': 'task_complete'}})
        self.assertIsNone(activity.status_line({'type': 'idle'}, reader, [], now, automatic=True))

    def test_manual_request_respects_retry_deadline_and_does_not_replay_ambiguous_send(self):
        self.answers = [{'ok': False, 'error_code': 429, 'parameters': {'retry_after': 60}}]
        self.publisher.update('100:7', 100, 7, 'request-a', 'Working', 100, requested=True)
        self.publisher.update('100:7', 100, 7, 'request-a', 'Working', 140, requested=True)
        self.assertEqual(len(self.calls), 1)
        self.elapse_bot_cooldown()
        self.answers = [None]
        self.publisher.update('100:7', 100, 7, 'request-a', 'Working', 161, requested=True)
        restarted = activity.Publisher(self.telegram, self.path)
        restarted.update('100:7', 100, 7, 'request-a', 'Working', 200, requested=True)
        self.assertEqual(len(self.calls), 2)



    def marker_database(self):
        database = sqlite3.connect(self.root / 'markers.sqlite')
        database.row_factory = sqlite3.Row
        database.executescript('''CREATE TABLE users(tg_user_id INTEGER,allowed INTEGER);
            INSERT INTO users VALUES(100,1);
            CREATE TABLE sessions(id INTEGER,chat_id INTEGER,thread_id INTEGER,
                creator_user_id INTEGER,codex_thread_id TEXT,force_fresh_thread INTEGER,session_title TEXT);
            INSERT INTO sessions VALUES(1,100,7,100,'one',0,'Unverified summary');
            CREATE TABLE turns(session_id INTEGER,from_user_id INTEGER,started_at TEXT);
            CREATE TABLE bot_state(key TEXT,value TEXT);''')
        database.execute('INSERT INTO bot_state VALUES(?,?)', ('topic_catalog:100:7',
            json.dumps({'name': {'value': 'Human title', 'source': {'kind': 'rename_receipt'}},
                        'lifecycle': {'value': 'open'}, 'icon_color': {'value': 123}})))
        self.addCleanup(database.close)
        return database

    def marker_snapshot(self, now):
        return {'connected': True, 'observations': {'100:7': {'native': 'one', 'human': 100,
            'observed_at': now, 'goal_state': 'active', 'execution': 'idle'}}}

    def test_known_name_with_unknown_lifecycle_still_shows_observed_native_goal(self):
        database = self.marker_database()
        doc = json.loads(database.execute('SELECT value FROM bot_state').fetchone()[0])
        doc.pop('lifecycle')
        database.execute('UPDATE bot_state SET value=?', (json.dumps(doc),))
        markers = activity.TopicMarkers(self.telegram, self.root / 'unknown-lifecycle.json')
        now = time.time()
        markers.update(database, self.marker_snapshot(now), now=now)
        self.assertEqual(self.calls, [('editForumTopic',
            {'chat_id': 100, 'message_thread_id': 7, 'name': '🎯 Human title'})])
        self.assertEqual(json.loads(database.execute('SELECT value FROM bot_state').fetchone()[0]), doc)
        self.assertNotIn('lifecycle', doc)  # No inferred open/reopen operation.

    def test_topic_markers_preserve_canonical_names_and_icons_and_restore_without_loop(self):
        database = self.marker_database()
        path = self.root / 'markers.json'
        markers = activity.TopicMarkers(self.telegram, path)
        now = time.time()
        snapshot = self.marker_snapshot(now)
        before = database.execute('SELECT value FROM bot_state').fetchone()[0]
        markers.update(database, snapshot, now=now)
        self.assertEqual(self.calls, [('editForumTopic',
            {'chat_id': 100, 'message_thread_id': 7, 'name': '🎯 Human title'})])
        self.assertEqual(database.execute('SELECT value FROM bot_state').fetchone()[0], before)
        restarted = activity.TopicMarkers(self.telegram, path)
        restarted.update(database, snapshot, now=now + 1)
        self.assertEqual(len(self.calls), 1)
        # Graceful retirement restores only our own acknowledged decoration,
        # without waiting thirty seconds or changing the canonical/native name.
        restarted.update(database, snapshot, restore=True, now=now + 2)
        self.assertEqual(self.calls[-1][1]['name'], 'Human title')
        restarted.update(database, snapshot, restore=True, now=now + 3)
        self.assertEqual(len(self.calls), 2)

    def test_uncertain_topic_marker_is_not_replayed_or_restored_after_restart(self):
        database = self.marker_database()
        path = self.root / 'markers.json'
        markers = activity.TopicMarkers(self.telegram, path)
        now = time.time()
        snapshot = self.marker_snapshot(now)
        self.answers = [None]  # Server accepted body, connection lost before ACK.
        markers.update(database, snapshot, now=now)
        self.assertEqual(markers.state['100:7']['phase'], 'uncertain')
        restarted = activity.TopicMarkers(self.telegram, path)
        snapshot['observations']['100:7']['observed_at'] = now + 90
        restarted.update(database, snapshot, now=now + 90)
        restarted.update(database, snapshot, restore=True, now=now + 91)
        self.assertEqual(len(self.calls), 1)
        # A genuine newly observed human name supersedes the old projection.
        database.execute('UPDATE bot_state SET value=?', (json.dumps({
            'name': {'value': 'A new human title', 'source': {'kind': 'telegram_update', 'update_id': 99}},
            'lifecycle': {'value': 'open'}}),))
        restarted.update(database, snapshot, now=now + 92)
        self.assertEqual(self.calls[-1][1]['name'], '🎯 A new human title')
        self.assertEqual(len(self.calls), 2)

    def test_topic_marker_rejection_binding_changes_revocation_and_long_names(self):
        database = self.marker_database()
        markers = activity.TopicMarkers(self.telegram, self.root / 'markers.json')
        now = time.time()
        snapshot = self.marker_snapshot(now)
        self.answers = [{'ok': False, 'error_code': 429, 'parameters': {'retry_after': 60}}]
        markers.update(database, snapshot, now=now)
        snapshot['observations']['100:7']['observed_at'] = now + 40
        markers.update(database, snapshot, now=now + 40)
        self.assertEqual(len(self.calls), 1)
        self.elapse_bot_cooldown()
        snapshot['observations']['100:7']['observed_at'] = now + 61
        markers.update(database, snapshot, now=now + 61)
        self.assertEqual(len(self.calls), 2)
        database.execute("UPDATE sessions SET codex_thread_id='different'")
        markers.update(database, snapshot, now=now + 92)
        self.assertEqual(self.calls[-1][1]['name'], 'Human title')  # No stale working claim.
        database.execute('UPDATE users SET allowed=0')
        markers.update(database, snapshot, now=now + 123)
        self.assertEqual(len(self.calls), 3)
        database.execute('UPDATE users SET allowed=1')
        database.execute("UPDATE sessions SET codex_thread_id='one'")
        database.execute('UPDATE bot_state SET value=?', (json.dumps({
            'name': {'value': 'a'*128}, 'lifecycle': {'value': 'open'}}),))
        snapshot['observations']['100:7']['observed_at'] = now + 124
        markers.update(database, snapshot, now=now + 124)
        self.assertEqual(len(self.calls), 3)  # Never truncate a human name to add a marker.

    def test_finite_marker_retirement_uses_receipts_without_a_native_connection(self):
        database = self.marker_database()
        database.commit()
        state = self.root / 'marker-state'
        state.mkdir(mode=0o700)
        markers = activity.TopicMarkers(self.telegram, state / 'topic-markers.json')
        now = time.time()
        markers.update(database, self.marker_snapshot(now), now=now)
        config = self.root / 'marker-config.toml'
        config.write_text(f'db_path = {json.dumps(str(self.root / "markers.sqlite"))}\n'
            '[telegram]\n' + f'bot_token_file = {json.dumps(str(self.root / "bot.token"))}\n'
            f'api_base = {json.dumps(self.telegram.base)}\n')
        result = subprocess.run(['python3', '-B', str(pathlib.Path(activity.__file__)),
            '--config', str(config), '--state-dir', str(state), '--restore-topic-markers'],
            capture_output=True, text=True, timeout=5, check=True)
        self.assertEqual(json.loads(result.stdout)['outcomes']['100:7'], 'applied')
        self.assertEqual(self.calls[-1][1]['name'], 'Human title')
        self.assertEqual(len(self.calls), 2)
        restored = activity.TopicMarkers(self.telegram, state / 'topic-markers.json')
        other = sqlite3.connect(self.root / 'another-database.sqlite')
        other.row_factory = sqlite3.Row
        try:
            with self.assertRaises(ValueError):
                restored.update(other, {}, restore=True)
        finally:
            other.close()
        self.assertEqual(len(self.calls), 2)


class TopicActivityIO(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.root = pathlib.Path(self.temporary.name)
        self.path = self.root / 'bridge.sqlite'
        self.database = sqlite3.connect(self.path)
        self.database.row_factory = sqlite3.Row
        self.database.executescript('''CREATE TABLE users(tg_user_id INTEGER,allowed INTEGER);
            INSERT INTO users VALUES(100,1),(101,0);
            CREATE TABLE sessions(id INTEGER,chat_id INTEGER,thread_id INTEGER,
                creator_user_id INTEGER,codex_thread_id TEXT,force_fresh_thread INTEGER,session_title TEXT);
            CREATE TABLE turns(session_id INTEGER,from_user_id INTEGER,started_at TEXT);
            CREATE TABLE bot_state(key TEXT,value TEXT);
            INSERT INTO sessions VALUES(1,100,7,100,'one',0,'Summary only'),
                (2,100,8,100,'two',0,NULL),(3,100,9,100,'three',0,NULL),
                (4,100,10,100,'four',0,NULL),(5,100,11,100,NULL,0,NULL),
                (6,100,12,101,'denied',0,NULL);''')
        self.now = time.time()
        def observation(native, goal, execution='idle'):
            return {'native': native, 'human': 100, 'goal_state': goal,
                    'execution': execution, 'observed_at': self.now,
                    'last_conversation_at': None}
        self.snapshot = {'schema': 'telecodex.topic-observations/v1',
                         'source': activity.inventory_source(self.database), 'connected': True,
                         'observations': {'100:7': observation('one', 'active'),
                            '100:8': observation('two', 'absent', 'working'),
                            '100:9': observation('three', 'paused'),
                            '100:10': observation('four', 'blocked')}}

    def tearDown(self):
        self.database.close()
        self.temporary.cleanup()

    def inventory(self, **kwargs):
        return activity.topic_activity_inventory(self.database, self.snapshot, now=self.now, **kwargs)

    def test_inventory_carries_a_fresh_console_background_for_its_human_only(self):
        work = {'native': 'claude-native', 'count': 1, 'overflow': 0, 'last_reply_at': None,
                'items': [{'kind': 'agent', 'description': 'Review', 'started_at': int(self.now) - 60}]}
        self.snapshot['observations']['100:11'] = {'native': 'claude-native', 'human': 100, 'goal_state': 'unavailable',
            'execution': 'working', 'observed_at': self.now, 'background': work}
        items = {item['key']: item for item in self.inventory()['items']}
        self.assertEqual(items['100:11']['background'], work)
        self.assertIsNone(items['100:7']['background'])
        self.snapshot['observations']['100:11']['observed_at'] = self.now - 21
        self.assertIsNone({item['key']: item for item in self.inventory()['items']}['100:11']['background'])
        self.snapshot['observations']['100:11'].update(observed_at=self.now, human=101)
        self.assertIsNone({item['key']: item for item in self.inventory()['items']}['100:11']['background'])

    def test_goal_work_passive_and_unknown_are_separate_with_evidence_only_recency(self):
        self.snapshot['observations']['100:9']['last_conversation_at'] = self.now - 60
        self.database.execute('INSERT INTO bot_state VALUES(?,?)', ('topic_catalog:100:7',
            json.dumps({'name': {'value': 'Human title', 'source': {'kind': 'telegram_update'}}})))
        view = self.inventory()
        self.assertEqual(view['counts'], {'active_goal': 1, 'working_without_active_goal': 1,
            'passive': 2, 'unknown': 1, 'passive_recent': 1, 'passive_recency_unknown': 1})
        items = {row['key']: row for row in view['items']}
        self.assertEqual(items['100:7']['marker'], '🎯')  # Active goal, idle execution.
        self.assertEqual(items['100:7']['execution'], 'idle')
        self.assertEqual(items['100:7']['telegram']['name']['value'], 'Human title')
        self.assertEqual(items['100:7']['title_summary'], 'Summary only')
        self.assertEqual(items['100:8']['marker'], '⚙')
        self.assertEqual(items['100:9']['goal_state'], 'paused')
        self.assertEqual(items['100:9']['marker'], '')
        self.assertIsNone(items['100:10']['recent_conversation'])
        self.assertNotIn('100:12', items)
        # Tool/metadata polling is not conversation and cannot make an old tail recent.
        self.snapshot['observations']['100:9']['last_conversation_at'] = self.now - 8*86400
        self.assertEqual(self.inventory()['counts']['passive_recent'], 0)
        self.assertEqual(self.inventory(days=9)['counts']['passive_recent'], 1)

    def test_current_bindings_authorization_and_per_row_freshness_are_revalidated(self):
        self.snapshot['observations']['100:7']['observed_at'] -= 21
        self.snapshot['observations']['100:8']['goal_state'] = 'unknown'
        self.database.execute("UPDATE sessions SET codex_thread_id='replacement' WHERE id=3")
        self.database.execute('UPDATE sessions SET force_fresh_thread=1 WHERE id=4')
        self.assertEqual(self.inventory()['counts']['unknown'], 5)
        self.snapshot['observations']['100:7']['observed_at'] = self.now + 1
        self.assertEqual(self.inventory()['counts']['unknown'], 5)  # Future clocks unconfirmed.
        self.database.execute('UPDATE users SET allowed=0 WHERE tg_user_id=100')
        self.assertEqual(self.inventory()['items'], [])

    def test_disconnect_keeps_history_without_live_claims_or_cached_counts(self):
        self.snapshot['connected'] = False
        self.snapshot['counts'] = {'active_goal': 999}
        self.snapshot['observations']['100:9']['last_conversation_at'] = self.now - 60
        view = self.inventory()
        self.assertEqual(view['counts']['unknown'], 5)
        passive = next(row for row in view['items'] if row['key'] == '100:9')
        self.assertEqual(passive['goal_state'], 'unknown')
        self.assertTrue(passive['recent_conversation'])

    def test_goal_absence_and_unsupported_read_are_different_without_mutation(self):
        native = object.__new__(activity.Native)
        calls = []
        responses = iter(({'goal': None}, None, {}, {'goal': {'threadId': 'one', 'status': 'blocked'}}))
        native.rpc = lambda method, params: (calls.append((method, params)) or next(responses))
        self.assertEqual([native.goal_observation('one')['state'] for _ in range(4)],
                         ['absent', 'unknown', 'unknown', 'blocked'])
        self.assertTrue(all(method == 'thread/goal/get' for method, _ in calls))

    def test_rollout_recency_does_not_reset_on_task_start_or_change_on_tools(self):
        reader = activity.Rollout(self.root / 'unused', 'one')
        stamp = '2026-10-20T00:00:00Z'
        reader.consume({'timestamp': stamp, 'payload': {'type': 'item_completed',
            'item': {'type': 'UserMessage', 'id': 'human'}}})
        expected = reader.last_conversation_at
        reader.consume({'timestamp': '2026-10-20T01:00:00Z',
                        'payload': {'type': 'task_started', 'turn_id': 'later'}})
        reader.consume({'timestamp': '2026-10-20T02:00:00Z', 'type': 'response_item',
                        'payload': {'type': 'function_call', 'call_id': 'call', 'name': 'read'}})
        self.assertEqual(reader.last_conversation_at, expected)

    def test_finite_cli_reads_cached_inventory_without_token_native_or_publication(self):
        self.database.commit()
        state = self.root / 'state'
        state.mkdir(mode=0o700)
        activity.atomic_json(state / 'topics.json', self.snapshot)
        config = self.root / 'config.toml'
        config.write_text(f'db_path = {json.dumps(str(self.path))}\n')
        result = subprocess.run(['python3', '-B', str(pathlib.Path(activity.__file__)),
            '--config', str(config), '--state-dir', str(state), '--inventory'],
            capture_output=True, text=True, timeout=5, check=True)
        view = json.loads(result.stdout)
        self.assertEqual(view['counts']['active_goal'], 1)
        self.assertFalse((state / 'observer.lock').exists())
        self.assertFalse((state / 'messages.json').exists())
        self.snapshot['source'] = 'a different database'
        activity.atomic_json(state / 'topics.json', self.snapshot)
        self.assertEqual(activity.read_topic_inventory(self.database, state / 'topics.json')['counts']['unknown'], 5)
        (state / 'topics.json').chmod(0o644)
        with self.assertRaises(ValueError):
            activity.read_topic_inventory(self.database, state / 'topics.json')

    def test_observer_sweep_persists_actual_binding_observations_before_retirement(self):
        from types import SimpleNamespace
        import contextlib
        import io
        self.database.executescript('''ALTER TABLE turns ADD COLUMN status TEXT;
            ALTER TABLE turns ADD COLUMN id INTEGER;
            CREATE TABLE incoming_updates(update_id INTEGER,payload_json TEXT,updated_at TEXT);''')
        self.database.commit()
        home = self.root / 'native'
        (home / 'sessions').mkdir(parents=True)
        rollout = home / 'sessions' / 'one.jsonl'
        rollout.write_text(json.dumps({'type': 'session_meta', 'payload': {'id': 'one'}})+'\n')
        with sqlite3.connect(home / 'state_5.sqlite') as database:
            database.execute('CREATE TABLE threads(id TEXT,archived INTEGER,rollout_path TEXT,source TEXT)')
            database.execute('INSERT INTO threads VALUES(?,0,?,NULL)', ('one', str(rollout)))
        database.close()
        config = self.root / 'config.toml'
        config.write_text(f'db_path = {json.dumps(str(self.path))}\n[codex]\n')
        state = self.root / 'observer'
        class Native:
            def __init__(self, binary):
                pass
            def rpc(self, method, params):
                assert method == 'account/rateLimits/read'
                return None
            def status(self, thread):
                assert thread == 'one'
                return {'type': 'idle'}
            def goal_observation(self, thread):
                assert thread == 'one'
                return {'state': 'active', 'goal': {'status': 'active', 'objective': 'Private objective'}}
            def close(self):
                pass
        args = SimpleNamespace(config=config, state_dir=state, inventory=False,
            restore_topic_markers=False, probe=True, topic_markers=False,
            status_requests=False, pending_update_record=None, activity_days=7,
            claude_console_state=self.root / 'consoles')
        with (mock.patch.object(activity, 'Native', Native),
              mock.patch.object(activity.signal, 'signal'),
              mock.patch.dict(os.environ, {'CODEX_HOME': str(home)}),
              contextlib.redirect_stdout(io.StringIO())):
            activity.run(args)
        retained = json.loads((state / 'topics.json').read_text())
        self.assertFalse(retained['connected'])  # Probe ended, no live observer claimed.
        self.assertEqual(retained['observations']['100:7']['native'], 'one')
        self.assertEqual(retained['observations']['100:7']['goal_state'], 'active')
        self.assertNotIn('Private objective', (state / 'topics.json').read_text())
        health = json.loads((state / 'health.json').read_text())
        self.assertEqual(health['topic_activity']['counts']['active_goal'], 1)
        self.assertFalse((state / 'messages.json').exists())


class CoreTopicStateIO(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.root = pathlib.Path(self.temporary.name)
        self.path = self.root / 'bridge.sqlite'
        self.database = sqlite3.connect(self.path)
        self.database.row_factory = sqlite3.Row
        self.database.executescript('''CREATE TABLE users(tg_user_id INTEGER,allowed INTEGER);
            INSERT INTO users VALUES(100,1);
            CREATE TABLE sessions(id INTEGER,chat_id INTEGER,thread_id INTEGER,
                creator_user_id INTEGER,codex_thread_id TEXT,force_fresh_thread INTEGER,session_title TEXT);
            CREATE TABLE turns(id INTEGER PRIMARY KEY,session_id INTEGER,from_user_id INTEGER,started_at TEXT,
                status TEXT,execution_harness TEXT);
            CREATE TABLE interaction_instructions(id TEXT PRIMARY KEY,session_id INTEGER,phase TEXT,doc TEXT);
            CREATE TABLE bot_state(key TEXT,value TEXT);
            INSERT INTO sessions VALUES
                (1,100,7,100,'old-thread-7',0,'Moved active'),
                (2,100,8,100,'old-thread-8',0,'Moved paused'),
                (3,100,9,100,'old-thread-9',0,'Moved silent'),
                (4,100,10,100,'old-thread-10',0,'Old engine'),
                (5,100,11,100,'old-thread-11',0,'Sleeping kept');
            INSERT INTO turns VALUES(1,1,100,'2026-12-01T00:00:00Z','completed','codex');
            INSERT INTO interaction_instructions VALUES
                ('stale-core-q',1,'queued','{"target_execution":{"harness":"claude"}}'),
                ('sleep-kept-q',5,'queued','{"target_execution":{"harness":"claude"}}');''')
        self.database.commit()
        self.state_root = self.root / 'local-state'
        self.state_root.mkdir(parents=True)
        self.flag_path = self.root / 'flag-rewrite.sqlite'
        with sqlite3.connect(self.flag_path) as flag:
            flag.executescript('''CREATE TABLE owners(conversation TEXT PRIMARY KEY, engine TEXT NOT NULL,
                    revision INTEGER DEFAULT 1, position INTEGER DEFAULT 0, changed_at INTEGER DEFAULT 0);
                CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
                CREATE TABLE journal(seq INTEGER PRIMARY KEY AUTOINCREMENT, conversation TEXT NOT NULL,
                    entry TEXT, kind TEXT, dedup TEXT, payload TEXT, at INTEGER, taken_by TEXT, applied INTEGER DEFAULT 0);''')
            flag.execute("INSERT INTO meta VALUES('old_engine_off', 'false')")
            flag.executemany("INSERT INTO owners(conversation, engine) VALUES(?, 'new')",
                             [('100:7',), ('100:8',), ('100:9',)])
            flag.commit()
        self.now = time.time()
        self.snapshot = {'schema': 'telecodex.topic-observations/v1',
                         'source': activity.inventory_source(self.database), 'connected': True,
                         'observations': {
                             '100:7': {'native': 'old-thread-7', 'human': 100, 'goal_state': 'blocked',
                                       'execution': 'idle', 'observed_at': self.now,
                                       'last_conversation_at': self.now - 13 * 86400},
                             '100:8': {'native': 'old-thread-8', 'human': 100, 'goal_state': 'complete',
                                       'execution': 'working', 'observed_at': self.now,
                                       'last_conversation_at': self.now - 10 * 86400},
                             '100:9': {'native': 'old-thread-9', 'human': 100, 'goal_state': 'blocked',
                                       'execution': 'idle', 'observed_at': self.now,
                                       'last_conversation_at': self.now - 9 * 86400},
                             '100:10': {'native': 'old-thread-10', 'human': 100, 'goal_state': 'active',
                                        'execution': 'working', 'observed_at': self.now,
                                        'last_conversation_at': self.now - 60},
                         }}
        self.servers = []

    def tearDown(self):
        for server in self.servers:
            server.shutdown()
            server.server_close()
        self.database.close()
        self.temporary.cleanup()

    def serve_core(self, name, conv_id, routes, *, delay=0.0):
        from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
        hits = []
        class Handler(BaseHTTPRequestHandler):
            def do_GET(self_h):
                hits.append(self_h.path)
                if delay:
                    time.sleep(delay)
                answer = routes.get(self_h.path)
                if answer is None:
                    self_h.send_response(404)
                    self_h.end_headers()
                    return
                body = json.dumps(answer).encode()
                self_h.send_response(200)
                self_h.send_header('Content-Type', 'application/json')
                self_h.send_header('Content-Length', str(len(body)))
                self_h.end_headers()
                try:
                    self_h.wfile.write(body)
                except OSError:
                    pass
            def log_message(self_h, *args):
                pass
        server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.servers.append(server)
        port = server.server_address[1]
        entry_dir = self.state_root / f'daimon-{name}'
        entry_dir.mkdir(parents=True, exist_ok=True)
        (entry_dir / 'entry.json').write_text(json.dumps({
            'conversation': {'id': conv_id, 'name': name, 'harness': 'claude'},
            'status': f'127.0.0.1:{port}',
            'flag_store': str(self.flag_path),
        }))
        return hits

    def test_core_topics_override_old_thread_and_unreachable_core_never_holds_list(self):
        recent_ms = int((self.now - 30) * 1000)
        reset_at = int(self.now) + 7200
        # Core 100:7 serves compact /v1/health topic status (active goal + running turn + tools + runtime).
        hits7 = self.serve_core('active', '100:7', {
            '/v1/health': {
                'ok': True,
                'topic': {
                    'conversation': '100:7',
                    'harness': 'claude',
                    'model': 'claude-opus-5-6',
                    'effort': 'high',
                    'execution': 'working',
                    'work_started_at': int((self.now - 90) * 1000),
                    'queued': 0,
                    'goal_state': 'active',
                    'goal_revision': 43,
                    'tools_running': True,
                    'stopped': False,
                    'error': False,
                    'last_conversation_at': recent_ms,
                    'usage': {
                        'weekly_available_percent': 62.0,
                        'weekly_resets_at': reset_at,
                        'session_available_percent': 80.0,
                        'session_resets_at': reset_at,
                    },
                },
            },
        })
        # Core 100:8 is an older release without health.topic -> unknown, not fresh, and never asks /v1/observe.
        hits8 = self.serve_core('no-topic', '100:8', {
            '/v1/health': {'ok': True, 'harness': {'harness': 'codex'}},
            '/v1/observe': {'conversations': [{'id': '100:8'}]},
        })
        # Core 100:9 hangs for 2.5 s -> exceeds 0.4 s timeout, must become unknown & not fresh without delaying the list.
        self.serve_core('silent', '100:9', {'/v1/health': {'ok': True}}, delay=2.5)
        # Without a configured flag_store, there is no new core and everything stays as before.
        unconfigured = activity.read_core_states(None, core_state_root=self.state_root, timeout=0.4, cache_ttl=0)
        self.assertEqual((unconfigured['new_owners'], unconfigured['entries'], unconfigured['old_engine_off']),
                         (set(), {}, False))
        self.assertEqual(hits7, [])
        self.assertEqual(hits8, [])

        started = time.monotonic()
        core_states = activity.read_core_states(self.flag_path, core_state_root=self.state_root,
                                                timeout=0.4, cache_ttl=0)
        elapsed = time.monotonic() - started
        self.assertLess(elapsed, 1.5, 'Parallel short timeout prevents a hanging core from holding the list')
        view = activity.topic_activity_inventory(self.database, self.snapshot, now=self.now,
                                                 core_states=core_states)
        items = {row['key']: row for row in view['items']}
        # 100:7: active goal + running turn from core, NOT old thread's blocked/idle/13d-old date or stale queued.
        t7 = items['100:7']
        self.assertEqual((t7['engine'], t7['fresh'], t7['execution'], t7['goal_state'], t7['goal_revision']),
                         ('new', True, 'working', 'active', 43))
        self.assertTrue(t7['tools_running'])
        self.assertIsNone(t7['waiting_for_human'])
        self.assertEqual(t7['runtime']['model'], 'claude-opus-5-6')
        self.assertEqual(t7['runtime']['effort'], 'high')
        self.assertEqual(t7['runtime']['harness'], 'claude')
        self.assertEqual(t7['runtime']['weekly_available_percent'], 62.0)
        self.assertAlmostEqual(t7['last_observed_conversation_at'], recent_ms / 1000.0, places=2)
        # 100:8: older core entry without health.topic -> unknown, not fresh, never old thread's facts, never /v1/observe.
        self.assertEqual(hits8, ['/v1/health'])
        t8 = items['100:8']
        self.assertEqual((t8['engine'], t8['fresh'], t8['execution'], t8['goal_state'], t8['goal_revision']),
                         ('new', False, 'unknown', 'unknown', None))
        self.assertIsNone(t8['last_observed_conversation_at'])
        self.assertIsNone(t8['runtime'])
        # 100:9: core did not answer -> unknown, not fresh, never old thread's blocked/idle.
        t9 = items['100:9']
        self.assertEqual((t9['engine'], t9['fresh'], t9['execution'], t9['goal_state'], t9['goal_revision']),
                         ('new', False, 'unknown', 'unknown', None))
        self.assertIsNone(t9['last_observed_conversation_at'])
        self.assertIsNone(t9['runtime'])
        # 100:10: old-engine Topic unchanged.
        t10 = items['100:10']
        self.assertEqual((t10['fresh'], t10['execution'], t10['goal_state']), (True, 'working', 'active'))
        # Counts reflect core active_goal (100:7) + old active_goal (100:10) = 2; 100:8 and 100:9 are unknown.
        self.assertEqual(view['counts']['active_goal'], 2)
        # Telegram activity status text uses configured language labels (EN and ES), never English for ES.
        card7_en = activity.core_status_line(core_states['states']['100:7'], self.now, labels=activity.CARD_LABELS['en'])
        self.assertIn('Working', card7_en)
        self.assertIn('Goal · active (r43)', card7_en)
        self.assertIn('Tools running', card7_en)
        card7_es = activity.core_status_line(core_states['states']['100:7'], self.now, labels=activity.CARD_LABELS['es'])
        self.assertIn('Trabajando', card7_es)
        self.assertIn('Objetivo · activo (r43)', card7_es)
        self.assertIn('Usando herramientas', card7_es)
        self.assertNotIn('Working', card7_es)
        self.assertNotIn('Goal', card7_es)
        card9_en = activity.core_status_line(core_states['states'].get('100:9'), self.now, labels=activity.CARD_LABELS['en'])
        self.assertIn('unavailable', card9_en.lower())
        card9_es = activity.core_status_line(core_states['states'].get('100:9'), self.now, labels=activity.CARD_LABELS['es'])
        self.assertIn('no disponible', card9_es.lower())
        self.assertNotIn('unavailable', card9_es.lower())
        # Entry listing shares the states cache TTL: removing entry.json does not trigger a re-read within TTL.
        cached1 = activity.read_core_states(self.flag_path, core_state_root=self.state_root, timeout=0.4, cache_ttl=10)
        count_after_first = len(hits7)
        (self.state_root / 'daimon-active' / 'entry.json').unlink()
        cached2 = activity.read_core_states(self.flag_path, core_state_root=self.state_root, timeout=0.4, cache_ttl=10)
        self.assertEqual(len(hits7), count_after_first)
        self.assertEqual(cached1['states']['100:7'], cached2['states']['100:7'])

    def test_sleeping_old_engine_topic_reports_kept_originals_when_old_engine_off(self):
        with sqlite3.connect(self.flag_path) as flag:
            flag.execute("UPDATE meta SET value='true' WHERE key='old_engine_off'")
            flag.execute("INSERT INTO journal(conversation, applied) VALUES('100:11', 0)")
            flag.commit()
        core_states = activity.read_core_states(self.flag_path, core_state_root=self.state_root,
                                                timeout=0.4, cache_ttl=0)
        view = activity.topic_activity_inventory(self.database, self.snapshot, now=self.now,
                                                 core_states=core_states)
        items = {row['key']: row for row in view['items']}
        # 100:11 sleeps with kept originals (1 in flag journal + 1 queued in old store).
        self.assertTrue(items['100:11']['sleeping'])
        self.assertEqual(items['100:11']['waiting_count'], 2)
        # 100:10 sleeps with nothing kept.
        self.assertTrue(items['100:10']['sleeping'])
        self.assertEqual(items['100:10']['waiting_count'], 0)
        # 100:7 is owned by the new core -> never sleeping, never counts old store's stale queued row.
        self.assertFalse(items['100:7']['sleeping'])

    def test_ownership_never_cached_across_move_and_store_failure_is_unknown(self):
        # Prime the cache while 100:7 is new (healthy) and 100:10 is old (fresh/working/active).
        hits7 = self.serve_core('active', '100:7', {
            '/v1/health': {
                'ok': True,
                'topic': {
                    'conversation': '100:7', 'harness': 'claude', 'execution': 'working',
                    'work_started_at': int((self.now - 30) * 1000), 'queued': 0,
                    'goal_state': 'active', 'goal_revision': 4, 'tools_running': False,
                    'waiting_for_human': False, 'stopped': False, 'error': False,
                },
            },
        })
        first = activity.read_core_states(self.flag_path, core_state_root=self.state_root,
                                          timeout=0.4, cache_ttl=30)
        v1 = {r['key']: r for r in activity.topic_activity_inventory(
            self.database, self.snapshot, now=self.now, core_states=first)['items']}
        self.assertEqual((v1['100:10']['engine'], v1['100:10']['fresh'], v1['100:10']['execution']),
                         ('old', True, 'working'))
        self.assertEqual(len(hits7), 1)
        # Move 100:10 to the new core while the observation cache is still warm.
        with sqlite3.connect(self.flag_path) as flag:
            flag.execute("INSERT OR REPLACE INTO owners(conversation, engine) VALUES('100:10', 'new')")
            flag.commit()
        after_move = activity.read_core_states(self.flag_path, core_state_root=self.state_root,
                                               timeout=0.4, cache_ttl=30)
        v2 = {r['key']: r for r in activity.topic_activity_inventory(
            self.database, self.snapshot, now=self.now, core_states=after_move)['items']}
        # 100:10 must reflect the new owner immediately (never cached old/fresh/working/active).
        self.assertEqual((v2['100:10']['engine'], v2['100:10']['fresh'],
                          v2['100:10']['execution'], v2['100:10']['goal_state']),
                         ('new', False, 'unknown', 'unknown'))
        # 100:7 kept the same owner and reused its cached observation.
        self.assertEqual(len(hits7), 1)
        self.assertEqual((v2['100:7']['engine'], v2['100:7']['fresh'], v2['100:7']['execution']),
                         ('new', True, 'working'))
        # Configured flag store fails (SQLite OperationalError) -> ownership unknown for all topics.
        orig_readonly = activity.readonly
        def failing_flag(path):
            if pathlib.Path(path) == self.flag_path:
                raise sqlite3.OperationalError('database is locked')
            return orig_readonly(path)
        with unittest.mock.patch.object(activity, 'readonly', side_effect=failing_flag):
            failed = activity.read_core_states(self.flag_path, core_state_root=self.state_root,
                                               timeout=0.4, cache_ttl=30)
        self.assertTrue(failed.get('ownership_unknown'))
        v3 = {r['key']: r for r in activity.topic_activity_inventory(
            self.database, self.snapshot, now=self.now, core_states=failed)['items']}
        for key in ('100:7', '100:10'):
            self.assertEqual((v3[key]['engine'], v3[key]['fresh'],
                              v3[key]['execution'], v3[key]['goal_state']),
                             ('unknown', False, 'unknown', 'unknown'))
            self.assertIsNone(v3[key]['waiting_for_human'])
            self.assertIsNone(v3[key]['runtime'])
            self.assertIsNone(v3[key]['last_observed_conversation_at'])

    def test_truncated_and_oversized_entry_isolated_beside_healthy_peer(self):
        from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
        self.serve_core('healthy', '100:7', {
            '/v1/health': {
                'ok': True,
                'topic': {
                    'conversation': '100:7', 'harness': 'claude', 'execution': 'working',
                    'work_started_at': int((self.now - 20) * 1000), 'queued': 0,
                    'goal_state': 'active', 'goal_revision': 7, 'tools_running': True,
                    'waiting_for_human': False, 'stopped': False, 'error': False,
                },
            },
        })
        class TruncatedHandler(BaseHTTPRequestHandler):
            protocol_version = 'HTTP/1.1'
            def do_GET(self_h):
                self_h.send_response(200)
                self_h.send_header('Content-Type', 'application/json')
                self_h.send_header('Transfer-Encoding', 'chunked')
                self_h.end_headers()
                # Advertise a 512-byte chunk (0x200) and close mid-chunk -> real http.client.IncompleteRead.
                self_h.wfile.write(b'200\r\n{"ok": true, "top')
                self_h.wfile.flush()
                self_h.close_connection = True
            def log_message(self_h, *args):
                pass
        trunc_srv = ThreadingHTTPServer(('127.0.0.1', 0), TruncatedHandler)
        threading.Thread(target=trunc_srv.serve_forever, daemon=True).start()
        self.servers.append(trunc_srv)
        trunc_dir = self.state_root / 'daimon-truncated'
        trunc_dir.mkdir(parents=True, exist_ok=True)
        (trunc_dir / 'entry.json').write_text(json.dumps({
            'conversation': {'id': '100:8', 'name': 'truncated', 'harness': 'claude'},
            'status': f'127.0.0.1:{trunc_srv.server_address[1]}',
            'flag_store': str(self.flag_path),
        }))
        # Oversized body on 100:9.
        self.serve_core('huge', '100:9', {
            '/v1/health': {'ok': True, 'pad': 'x' * (activity.CORE_HEALTH_MAX_BYTES + 1024)},
        })
        core_states = activity.read_core_states(self.flag_path, core_state_root=self.state_root,
                                                timeout=0.5, cache_ttl=0)
        view = activity.topic_activity_inventory(self.database, self.snapshot, now=self.now,
                                                 core_states=core_states)
        items = {r['key']: r for r in view['items']}
        self.assertEqual((items['100:7']['engine'], items['100:7']['fresh'], items['100:7']['execution']),
                         ('new', True, 'working'))
        for key in ('100:8', '100:9'):
            self.assertIn(key, core_states['new_owners'])
            self.assertEqual((items[key]['engine'], items[key]['fresh'],
                              items[key]['execution'], items[key]['goal_state']),
                             ('new', False, 'unknown', 'unknown'))


if __name__ == '__main__':
    unittest.main()
