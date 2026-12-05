"""Synthetic Gateway journal, Codex stores and console directory; no provider calls."""
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import stat
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'scripts'))
import topic_harness_migration as m

CHAT, HUMAN, ENTRY = 100, 7, 900
ACCOUNT = 'slot-account@example.test'


def sha(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


class Cases(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.db = self.root / 'gateway.sqlite3'
        self.codex = self.root / 'codex'
        self.console = self.root / 'console'
        self.console.mkdir()
        (self.console / 'topics.json').write_text(json.dumps({'55': '/elsewhere/other.json'}))
        self.config = self.root / 'gateway.toml'
        self.config.write_text(f'''db_path = {json.dumps(str(self.db))}
[interaction]
human_id = {HUMAN}
chat_id = {CHAT}
topic_id = {ENTRY}
[[interaction.targets]]
name = "Moved"
topic_id = 7
harness = "claude"
[[interaction.targets]]
name = "Conflict"
topic_id = 8
harness = "claude"
[[interaction.arbiter_topics]]
topic_id = 9
daily_requests_per_caller = 1
weekly_requests_per_caller = 1
max_request_tokens = 1
max_answer_tokens = 1
[[codex.session_profiles]]
chat_id = {CHAT}
topic_id = 6
profile = "pinned"
''')
        c = self.c = sqlite3.connect(self.db)
        self.addCleanup(c.close)
        c.executescript('''
        CREATE TABLE sessions(id INTEGER PRIMARY KEY,chat_id INTEGER,thread_id INTEGER,session_title TEXT,codex_thread_id TEXT,
          force_fresh_thread INTEGER DEFAULT 0,cwd TEXT,model TEXT,reasoning_effort TEXT,topic_folder TEXT,busy INTEGER DEFAULT 0,
          creator_user_id INTEGER,updated_at TEXT);
        CREATE TABLE turns(id INTEGER PRIMARY KEY,session_id INTEGER,prompt TEXT,assistant_text TEXT,status TEXT,started_at TEXT,
          execution_harness TEXT DEFAULT 'codex',native_thread_id TEXT);
        CREATE TABLE conversation_inputs(id TEXT PRIMARY KEY,session_id INTEGER,phase TEXT,retired INTEGER DEFAULT 0,created_at TEXT);
        CREATE TABLE interaction_creations(id TEXT PRIMARY KEY,doc TEXT);
        CREATE TABLE interaction_enrollments(target_topic INTEGER,session_id INTEGER,creation_id TEXT);
        CREATE TABLE interaction_observer_attempts(id TEXT PRIMARY KEY,observed_at TEXT);
        CREATE TABLE interaction_observer_cards(session_id INTEGER,native_thread TEXT,revision INTEGER,attempt_id TEXT,doc TEXT);
        ''')
        topics = [(1, 3, 'Default', 'thread-a'), (2, 4, 'Explicit', 'thread-b'), (3, 5, 'Firefighter', 'thread-c'),
                  (4, 6, 'Pinned', 'thread-d'), (5, 7, 'Moved', None), (6, 8, 'Conflict', 'thread-f'),
                  (7, 9, 'Arbiter', None), (8, ENTRY, 'General', 'thread-g'), (9, 0, None, 'thread-h'),
                  (10, 10, 'Busy', 'thread-i'), (11, 11, 'Uncertain', 'thread-j'), (12, 12, 'Active goal', 'thread-k'),
                  (13, 13, 'Console', 'thread-l'), (14, 14, 'Unenrolled', 'thread-m'), (15, 15, 'Mixed', 'thread-n')]
        for sid, topic, title, thread in topics:
            c.execute('INSERT INTO sessions VALUES(?,?,?,?,?,0,"/work/project","gpt-6.2-sol","medium",NULL,0,?,"r")',
                      (sid, CHAT, topic, title, thread, HUMAN))
        c.execute('UPDATE sessions SET busy=1 WHERE id=10')
        for sid, profile in [(2, {'harness': 'codex'}), (6, {'harness': 'codex'}), (5, {'harness': 'claude'})]:
            c.execute('INSERT INTO interaction_creations VALUES(?,?)', (f'c{sid}', json.dumps({'context': {'empty_profile': profile}})))
            c.execute('INSERT INTO interaction_enrollments VALUES(?,?,?)', ({2: 4, 6: 8, 5: 7}[sid], sid, f'c{sid}'))
        for turn, (prompt, reply, started) in enumerate([('old question', 'old answer', '2026-12-01T00:00:00Z'),
                                                         ('latest decision', 'latest reply', '2026-12-03T00:00:00Z')], 1):
            c.execute('INSERT INTO turns(id,session_id,prompt,assistant_text,status,started_at) VALUES(?,1,?,?,"completed",?)',
                      (turn, prompt, reply, started))
        c.execute('INSERT INTO interaction_creations VALUES("c14",?)', (json.dumps({'context': {'empty_profile': {'harness': 'antigravity'}}}),))
        c.execute('ALTER TABLE interaction_creations ADD COLUMN topic INTEGER')
        c.execute('UPDATE interaction_creations SET topic=14 WHERE id="c14"')
        c.execute('INSERT INTO turns(id,session_id,prompt,status,started_at,execution_harness) VALUES(900,15,"x","completed","2026-11-01","claude")')
        c.execute('INSERT INTO interaction_observer_attempts VALUES("att","2026-12-02T00:00:00Z")')
        c.execute('INSERT INTO interaction_observer_cards VALUES(1,"thread-a",3,"att",?)',
                  (json.dumps({'summary': 'Purpose: fixture. Decisions: keep paused.', 'source_revision': 'rev', 'boundary': 'b',
                               'gap': False, 'bounded': True}),))
        c.execute('INSERT INTO conversation_inputs VALUES("u1",11,"uncertain",0,"t")')
        c.commit()
        (self.codex / 'sessions/2026/12/01').mkdir(parents=True)
        self.rollout = self.codex / 'sessions/2026/12/01/rollout-2026-12-01T00-00-00-thread-a.jsonl'
        self.rollout.write_text('{"native":"history"}\n')
        g = sqlite3.connect(self.codex / 'goals_1.sqlite')
        g.execute('CREATE TABLE thread_goals(thread_id TEXT PRIMARY KEY,goal_id TEXT,objective TEXT,status TEXT,token_budget INTEGER,'
                  'tokens_used INTEGER,time_used_seconds INTEGER,created_at_ms INTEGER,updated_at_ms INTEGER)')
        g.execute('INSERT INTO thread_goals VALUES("thread-a","g1","Finish the fixture","paused",NULL,1234,60,1,2)')
        g.execute('INSERT INTO thread_goals VALUES("thread-k","g2","Running","active",NULL,1,1,1,2)')
        g.commit(); g.close()
        (self.console / 'topics.json').write_text(json.dumps({'55': '/elsewhere/other.json', '13': '/elsewhere/console.json'}))
        self.gw = m.Gateway(self.config, self.codex, self.console / 'topics.json')
        self.template = {'binary': '/bin/claude', 'home': '/home/x', 'workspace': '/old', 'topicId': '0', 'model': 'x',
                         'subscriptionEmail': 'template@example.test', 'body': {'beingRef': 'b'}}
        self.slots = {'slot-1': {'configurationDirectory': '/private/slot-1', 'subscriptionEmail': ACCOUNT}}
        self.dirs = {k: self.root / k for k in ('receipts', 'archive', 'staging')}

    def classes(self):
        return {t['topic']: t['classification'] for t in m.inventory(self.gw, [5])['topics']}

    def plan(self, topic=3, slot='slot-1'):
        return m.plan(self.gw, topic, pool_slot=slot)

    def run_apply(self, p, execute=True):
        return m.apply(self.gw, p, self.dirs['receipts'], self.dirs['archive'], self.dirs['staging'],
                       self.template, self.slots, execute)

    def test_inventory_separates_default_from_deliberate_and_unclear(self):
        self.assertEqual(self.classes(), {
            3: 'codex-default', 4: 'codex-deliberate', 5: 'keep-codex', 6: 'codex-deliberate', 7: 'other-harness',
            8: 'unclear', 9: 'keep-codex', ENTRY: 'unclear', 0: 'unclear', 10: 'codex-default',
            11: 'codex-default', 12: 'codex-default', 13: 'unclear', 14: 'unclear', 15: 'unclear'})
        default = next(t for t in m.inventory(self.gw)['topics'] if t['topic'] == 3)
        self.assertEqual(default['goal']['status'], 'paused')
        self.assertEqual(default['evidence'], ['gateway_default_codex'])

    def test_plan_refuses_unsafe_or_non_default_topics(self):
        self.assertIn('not_codex_default:codex-deliberate', self.plan(4)['refusals'])
        self.assertIn('topic_active', self.plan(10)['refusals'])
        self.assertIn('uncertain_inputs_present', self.plan(11)['refusals'])
        self.assertIn('active_goal_pause_first', self.plan(12)['refusals'])
        self.assertIn('pool_slot_required', self.plan(3, None)['refusals'])
        self.assertTrue(self.plan()['eligible'])
        self.assertEqual(self.plan()['migration_id'], self.plan()['migration_id'])

    def test_dry_run_writes_nothing(self):
        result = self.run_apply(self.plan(), execute=False)
        self.assertEqual(result['pending_phases'], ['fenced', 'archived', 'seeded', 'staged'])
        self.assertFalse(any(d.exists() for d in self.dirs.values()))

    def test_apply_archives_seeds_stages_and_resumes_without_touching_sources(self):
        before = (sha(self.db), sha(self.codex / 'goals_1.sqlite'), sha(self.rollout), sha(self.console / 'topics.json'))
        p = self.plan()
        self.assertEqual(self.run_apply(p)['phase'], 'staged')
        receipt = json.loads((self.dirs['receipts'] / (p['migration_id'] + '.json')).read_text())
        self.assertEqual([x['phase'] for x in receipt['phases']], ['planned', 'fenced', 'archived', 'seeded', 'staged'])
        copy = self.dirs['archive'] / '3' / p['migration_id'] / self.rollout.name
        self.assertEqual(stat.S_IMODE(copy.stat().st_mode), 0o400)
        self.assertEqual(copy.read_bytes(), self.rollout.read_bytes())
        seed = (self.dirs['staging'] / p['migration_id'] / 'seed.md').read_text()
        self.assertIn('Decisions: keep paused.', seed)
        self.assertIn('latest decision', seed)
        self.assertNotIn('old question', seed)
        self.assertIn('paused on the archived Codex thread', seed)
        profile = json.loads((self.dirs['staging'] / p['migration_id'] / 'console-profile.json').read_text())
        self.assertEqual((profile['workspace'], profile['topicId'], profile['codeMode']), ('/work/project', '1', True))
        self.assertNotIn(ACCOUNT, json.dumps(receipt))
        self.assertEqual(self.run_apply(p)['phase'], 'staged')
        again = json.loads((self.dirs['receipts'] / (p['migration_id'] + '.json')).read_text())
        self.assertEqual(len(again['phases']), 5)
        after = (sha(self.db), sha(self.codex / 'goals_1.sqlite'), sha(self.rollout), sha(self.console / 'topics.json'))
        self.assertEqual(before, after)

    def test_changed_topic_or_plan_refuses(self):
        p = self.plan()
        self.c.execute('INSERT INTO turns(id,session_id,prompt,assistant_text,status,started_at) VALUES(3,1,"new","r","completed","2026-12-04")')
        self.c.commit()
        with self.assertRaisesRegex(ValueError, 'topic_changed_since_plan'):
            self.run_apply(p)
        self.assertFalse(self.dirs['receipts'].exists())
        fresh = self.plan()
        self.assertNotEqual(fresh['migration_id'], p['migration_id'])
        self.run_apply(fresh)
        fresh['to']['model'] = 'other'
        with self.assertRaisesRegex(ValueError, 'different_plan_for_migration_id'):
            self.run_apply(fresh)

    def test_truncated_delta_requires_observer_refresh(self):
        for i in range(10, 10 + m.DELTA_LIMIT + 2):
            self.c.execute('INSERT INTO turns(id,session_id,prompt,assistant_text,status,started_at) VALUES(?,1,"q","a","completed","2026-12-04")', (i,))
        self.c.commit()
        self.assertIn('observer_refresh_required', self.plan()['refusals'])

    def test_activate_verify_and_revert(self):
        p = self.plan()
        self.run_apply(p)
        self.assertTrue(m.activate(self.gw, p, self.dirs['receipts'], self.dirs['staging'], self.console)['dry_run'])
        self.assertEqual(m.activate(self.gw, p, self.dirs['receipts'], self.dirs['staging'], self.console, True)['phase'], 'activated')
        topics = json.loads((self.console / 'topics.json').read_text())
        self.assertEqual(topics['55'], '/elsewhere/other.json')
        self.assertTrue(topics['1'].endswith('topic-3-1.json'))
        self.assertFalse(m.verify(self.gw, p, self.dirs['receipts'])['verified'])
        m.revert(p, self.dirs['receipts'], self.console, True)
        self.assertNotIn('1', json.loads((self.console / 'topics.json').read_text()))

    def test_verify_requires_completed_claude_turn_and_kept_goal(self):
        p = self.plan()
        self.run_apply(p)
        m.activate(self.gw, p, self.dirs['receipts'], self.dirs['staging'], self.console, True)
        self.c.execute('INSERT INTO turns(id,session_id,prompt,assistant_text,status,started_at,execution_harness) '
                       'VALUES(50,1,"next","ok","completed","2999-01-01","claude")')
        self.c.commit()
        result = m.verify(self.gw, p, self.dirs['receipts'])
        self.assertTrue(result['verified'] and result['goal_kept'])
        with self.assertRaisesRegex(ValueError, 'recover_forward'):
            m.revert(p, self.dirs['receipts'], self.console, True)


if __name__ == '__main__':
    unittest.main()
