#!/usr/bin/env python3
"""What the acceptance report of a conversation counts, and what it refuses."""
import contextlib
import json
import pathlib
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import topic_acceptance as report  # noqa: E402
import v1_acceptance  # noqa: E402

COMMIT = 'a' * 40
SCHEMA = '''
CREATE TABLE sessions(id INTEGER, chat_id INTEGER, thread_id INTEGER, creator_user_id INTEGER, cwd TEXT);
CREATE TABLE incoming_updates(update_id INTEGER, payload_json TEXT, forwarded_origin_json TEXT, legacy_forward_context_json TEXT);
CREATE TABLE conversation_inputs(human_id INTEGER, session_id INTEGER, doc TEXT);
CREATE TABLE live_context(chat INTEGER, topic INTEGER);
CREATE TABLE interaction_matrix_inbox(entry_session INTEGER);
CREATE TABLE interaction_matrix_requests(entry_session INTEGER);
CREATE TABLE conversation_matrix_publications(entry_session INTEGER);
CREATE TABLE tribu_admissions(chat_id INTEGER, topic_id INTEGER);
CREATE TABLE topic_publications(session_id INTEGER, kind TEXT);
CREATE TABLE interaction_goal_controls(entry_chat INTEGER, entry_topic INTEGER, target_chat INTEGER, target_topic INTEGER);
CREATE TABLE gateway_goals(chat_id INTEGER, thread_id INTEGER);
CREATE TABLE interaction_session_requests(caller_chat INTEGER, caller_topic INTEGER, target_instruction INTEGER);
CREATE TABLE interaction_instructions(id INTEGER, session_id INTEGER, phase TEXT, doc TEXT);
CREATE TABLE arbiter_consultations(caller_chat INTEGER, caller_topic INTEGER, arbiter_chat INTEGER, arbiter_topic INTEGER);
CREATE TABLE interaction_creations(entry_chat INTEGER, entry_topic INTEGER, doc TEXT, topic INTEGER);
CREATE TABLE new_topic_harness(session_id INTEGER, harness TEXT);
CREATE TABLE turns(id INTEGER PRIMARY KEY, session_id INTEGER, execution_harness TEXT, native_thread_id TEXT, execution_native_scope TEXT, started_at TEXT, completed_at TEXT, status TEXT DEFAULT 'completed', assistant_text TEXT);
CREATE TABLE interaction_workflows(entry_chat INTEGER, entry_topic INTEGER);
CREATE TABLE handoff_messages(chat_id INTEGER, thread_id INTEGER, message_id INTEGER, turn_id INTEGER, text TEXT);
CREATE TABLE team_tasks(chat_id INTEGER, owner_topic INTEGER, created_by_topic INTEGER);
INSERT INTO sessions VALUES(1, 100, 8, 100, NULL), (2, 100, 9, 100, NULL);
'''


# Whether new topics open by themselves on a host, as `daimon-engine-flag STORE new-topics` says it.
OFF = {'on': False, 'gateway': False, 'opener': False}


class Report(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = pathlib.Path(tmp.name)
        self.store = self.dir / 'old.sqlite3'
        self.db = sqlite3.connect(self.store)
        self.addCleanup(self.db.close)
        self.db.executescript(SCHEMA)
        self.n = 0
        self.flag = sqlite3.connect(self.dir / 'flag.sqlite3', isolation_level=None)
        self.addCleanup(self.flag.close)
        self.flag.executescript('CREATE TABLE journal(entry TEXT, payload TEXT); CREATE TABLE commands(entry TEXT, payload TEXT);')
        self.entry = {'flag_store': str(self.dir / 'flag.sqlite3'), 'conversation': {'id': '100:8', 'harness': 'codex'}, 'human': '100', 'adapter': {}}
        table, _ = v1_acceptance.rows(v1_acceptance.CATALOG.read_text())
        self.wanted = {'schema': 's', 'commit': COMMIT, 'catalogue_sha256': 'c', 'rows': [
            {'used': r.used, 'settings': r.settings, 'surfaces': {s: bool(n) for s, n in r.production.items()}}
            for r in table if r.v1]}
        self.record = {'commit': COMMIT, 'catalogue_sha256': 'c'}
        self.gateway = self.dir / 'gateway.toml'
        self.gateway.write_text('[codex]\n[interaction.claude]\n')

    def test_a_staged_entry_is_read_with_the_list_staged_beside_it(self):
        listing = lambda name: {'servers': [{'name': name}]}  # noqa: E731
        final, at = self.dir / 'mcp-servers.json', self.dir / 'entry.json.next'
        at.write_text(json.dumps({**self.entry, 'adapter': {'mcp_servers': str(final)}, 'adapters': {'claude': {'mcp_servers': str(final)}, 'muse': {}}}))
        read = lambda path=at: report.listed(report.read_entry(path))  # noqa: E731
        self.assertEqual(read(), [], 'neither')
        (self.dir / 'mcp-servers.json.next').write_text(json.dumps(listing('staged')))
        self.assertEqual(read(), ['staged'], 'a birth or a move: only the staged one')
        final.write_text(json.dumps(listing('installed')))
        self.assertEqual(read(), ['staged'], 'an upgrade: both')
        installed = self.dir / 'entry.json'
        installed.write_text(at.read_text())
        self.assertEqual(read(installed), ['installed'], 'an installed entry never takes a staged list')
        (self.dir / 'mcp-servers.json.next').unlink()
        self.assertEqual(read(), ['installed'], 'only the installed one')
        self.assertEqual(set(report.read_entry(at)['adapters']), {'claude', 'muse'})

    def say(self, topic=8, who=100, forwarded=None, direct=None, **message):
        self.n += 1
        message = {'message_id': self.n, 'chat': {'id': 100}, 'from': {'id': who}, 'message_thread_id': topic, **message}
        self.db.execute('INSERT INTO incoming_updates VALUES(?, ?, ?, NULL)', (self.n, json.dumps(
            {'message': message, 'direct_human_text': not forwarded if direct is None else direct}), forwarded))
        return self.n

    def make(self, given_to='birth', new_topics=OFF):
        self.db.commit()
        return report.make('100:8', self.entry, self.store, self.gateway, self.wanted, self.record, given_to, new_topics, now=5)

    def test_a_topic_has_one_spelling(self):
        for key in ('+100:8', '0100:8', '100:08', ' 100:8', '#100:8'):
            self.entry['conversation']['id'] = key
            with self.assertRaisesRegex(ValueError, 'not how a topic is written'):
                report.make(key, self.entry, self.store, self.gateway, self.wanted, self.record, 'birth', OFF, now=5)

    def test_every_use_the_catalog_names_is_measured(self):
        terms = {p for r in self.wanted['rows'] for u in r['used'] for p in u.split('+')}
        self.assertEqual([t for t in terms if not report.measurable(t)], [])
        self.assertTrue(all(n == 0 for t, n in self.make()['evidence'].items() if t != 'harness:codex'))

    def test_a_command_counts_in_any_topic_and_the_rest_in_this_one(self):
        self.say(topic=9, text='/status')
        self.say(topic=9, voice={'file_id': 'x'})
        self.say(who=7, text='/model')
        self.say(photo=[{}], forwarded='{}')
        self.say(text='x', reply_to_message={'message_id': 8})
        got = self.make()['evidence']
        self.assertEqual([got[k] for k in ('command:status', 'command:model', 'kind:voice', 'kind:media', 'kind:forward', 'kind:quote')],
                         [1, 0, 0, 1, 1, 0])
        self.say(text='x', reply_to_message={'message_id': 1, 'text': 'before'})
        self.say(text='/goal go on')
        self.say(topic=9, text='/goal go on')
        got = self.make()['evidence']
        self.assertEqual([got[k] for k in ('kind:quote', 'goal', 'command:goal')], [1, 1, 2])

    def test_the_app_counts_in_any_topic(self):
        self.db.execute("INSERT INTO conversation_inputs VALUES(100, 2, '{\"client\":{\"surface\":\"telegram\"}}')")
        self.assertEqual(self.make()['evidence']['surface:web'], 0)
        self.db.execute("INSERT INTO conversation_inputs VALUES(100, 2, '{\"client\":{\"surface\":\"daimonapp-web\"}}')")
        self.assertEqual(self.make()['evidence']['surface:web'], 1)

    def test_what_is_typed_in_the_app_for_the_new_core_counts(self):
        def keep(table, entry, **payload):
            self.flag.execute(f'INSERT INTO {table} VALUES(?, ?)', (entry, json.dumps(payload)))
        of = lambda: [self.make()['evidence'][k] for k in ('surface:web', 'command:status', 'command:model')]  # noqa: E731
        keep('journal', 'telegram', author=100, text='/status')
        keep('journal', 'web', author=7, text='/status')
        keep('journal', 'web', author=100, text='#Beta canary', client={'surface': 'deploy-canary'})
        self.flag.execute("INSERT INTO journal VALUES('web', 'null')")
        self.assertEqual(of(), [0, 0, 0])
        keep('journal', 'web', author=100, text='Good morning', client=None)
        self.assertEqual(of(), [1, 0, 0])
        keep('commands', 'web', author=100, command='/status')
        keep('journal', 'web', author=100, text='/model x')
        self.assertEqual(of(), [3, 1, 1])

    def test_a_public_mention_in_the_tribe_is_of_matrix_and_a_private_admission_is_not(self):
        of = lambda: self.make()['evidence']['surface:matrix']  # noqa: E731
        self.db.execute('INSERT INTO tribu_admissions VALUES(100, 8)')
        self.db.execute("INSERT INTO conversation_inputs VALUES(100, 1, '{\"tribu_source\":null}')")
        self.db.execute("INSERT INTO conversation_inputs VALUES(100, 2, '{\"tribu_source\":{\"room\":\"r\"}}')")  # of another topic
        self.assertEqual(of(), 0)
        self.db.execute("INSERT INTO conversation_inputs VALUES(100, 1, '{\"tribu_source\":{\"room\":\"r\"}}')")
        self.assertEqual(of(), 1)

    def test_nothing_the_person_wrote_is_in_the_report(self):
        self.say(text='/goal a secret plan')
        self.assertNotIn('secret plan', json.dumps(self.make()))

    def test_a_command_counts_under_every_name_the_gateway_gives_it(self):
        same = report.aliases()
        for names in (('topic', 'new-topic', 'new_topic'), ('think', 'effort')):
            self.assertTrue(set(names) <= same[names[0]], names)
        for n, said in enumerate(('/topic x', '/new-topic x', '/new_topic', '/New_Topic@some_bot x', '  /topic x'), 1):
            self.say(topic=9, text=said)
            self.assertEqual(self.make()['evidence']['command:new_topic'], n, said)
        self.say(caption='/think high', photo=[{}])
        self.assertEqual(self.make()['evidence']['command:effort'], 1)
        self.say(text='a /think in the middle')
        self.assertEqual(self.make()['evidence']['command:effort'], 1)
        with self.assertRaises(ValueError):
            report.aliases('fn other() {}')

    def used(self):
        return sorted(t.split(':')[1] for t, n in self.make()['evidence'].items() if t.startswith('harness:') and n)

    def test_what_the_gateway_recorded_of_its_harness_counts(self):
        self.assertEqual(self.used(), ['codex'])
        # What was chosen for it, what its last turn ran with, and what it was created with.
        self.db.execute("INSERT INTO new_topic_harness VALUES(1, 'claude')")
        for name in ('codex', 'antigravity'):
            self.db.execute('INSERT INTO turns(session_id, execution_harness) VALUES(1, ?)', (name,))
        self.db.execute('INSERT INTO interaction_creations VALUES(100, 1, ?, 8)',
                        (json.dumps({'context': {'empty_profile': {'harness': 'muse'}}}),))
        self.assertEqual(self.used(), ['antigravity', 'claude', 'codex', 'muse'])

    def test_a_route_is_its_harness_and_an_unknown_one_is_any(self):
        every = ['antigravity', 'claude', 'codex', 'muse']
        for name, want in (('claude-agent-sdk', ['claude']), ('claude-sdk', ['claude']), ('codex', ['codex']),
                           ('acp-antigravity', ['antigravity']), ('agy-sdk', ['antigravity']), ('acp-muse', ['muse']),
                           ('acp-goose', every), ('something', every), (None, every)):
            self.entry['conversation']['harness'] = name
            self.assertEqual(self.used(), want, name)
        self.entry['conversation']['harness'] = 'codex'
        self.entry['adapters'] = {'acp-muse': {}}
        self.assertEqual(self.used(), ['codex', 'muse'])

    def test_the_settings_are_the_entrys(self):
        off = self.make()['settings']
        # One that is born never had a Home publisher, nor was an arbiter.
        self.assertEqual({s for s, v in off.items() if v}, {'mcp:home', 'arbiter'})
        servers = self.dir / 'mcp.json'
        servers.write_text(json.dumps({'servers': [{'name': 'home'}]}))
        self.entry.update(alerts={'general': '100:1'}, app_stream={'store': 'x'}, voice={'c': 1}, role={'name': 'general'},
                          adapter={'mcp_servers': str(servers), 'args': ['--option', 'work-record=/x.json']})
        on = self.make()['settings']
        self.assertEqual({s for s, v in on.items() if v}, {'alerts', 'alerts.general', 'app_stream', 'voice', 'mcp_servers', 'mcp:home',
                                                           'arbiter', 'role', 'adapter.work-record'})
        # The stream writes nothing for a topic with no session of the person.
        self.db.execute('UPDATE sessions SET creator_user_id = 7')
        self.assertFalse(self.make()['settings']['app_stream'])
        # The common topic is none that exists, so it never has one: only the entry's own setting is asked of it.
        self.db.execute('DELETE FROM sessions')
        self.assertEqual({w: self.make(given_to=w)['settings']['app_stream'] for w in ('common', 'birth')}, {'common': True, 'birth': False})
        del self.entry['app_stream']
        self.assertFalse(self.make(given_to='common')['settings']['app_stream'])

    def test_a_setting_of_the_gateway_is_read_there(self):
        self.wanted['rows'].append({'used': ['matrix'], 'settings': ['gateway.new_core_conversation', 'gateway.matrix_publication_socket'], 'surfaces': {}})

        def given():
            return [self.make()['settings'][f'gateway.{s}'] for s in ('new_core_conversation', 'matrix_publication_socket')]
        self.assertEqual(given(), [False, False])
        text = self.gateway.read_text()
        self.gateway.write_text(text + 'new_core_conversation = "100:8"\n')
        self.assertEqual(given(), [True, False])
        self.gateway.write_text(text.replace('[interaction.', '[interaction]\nmatrix_publication_socket = "/s"\n[interaction.', 1))
        self.assertEqual(given(), [False, True])

    def test_a_topic_that_is_born_needs_the_switch_of_new_topics(self):
        on = {'on': True, 'gateway': True, 'opener': True}
        for to in ('birth', 'common'):
            self.assertEqual([self.make(given_to=to, new_topics=n)['settings']['new_topic_door'] for n in (OFF, on)], [False, True])
        for unsaid in ({}, {'on': None}):
            with self.assertRaisesRegex(ValueError, 'does not say'):
                self.make(new_topics=unsaid)

    def test_a_report_is_of_its_entry_its_commit_and_its_run(self):
        for change in (lambda: self.entry['conversation'].update(id='100:9'), lambda: self.record.update(commit='b' * 40),
                       lambda: self.record.update(catalogue_sha256='d'), lambda: self.wanted.update(commit='unstamped'),
                       lambda: self.wanted.update(commit=COMMIT + '-dirty')):
            self.setUp()
            change()
            with self.assertRaises(ValueError):
                self.make()

    def test_what_it_is_given_to_is_the_binarys_argument(self):
        said, real = [], report.flag
        self.addCleanup(setattr, report, 'flag', real)
        report.flag = lambda *a, **more: said.append((a[1:], more))
        for to in ('birth', 'common'):
            report.judge('b', 'K', 'R', 'S', to)
        self.assertEqual(said, [(('birth', 'K', 'R'), {'store': 'S'}), (('common', 'K', 'R'), {'store': 'S'})])

    def test_a_store_it_cannot_read_is_an_error_not_no_use(self):
        self.db.execute('DROP TABLE team_tasks')
        with self.assertRaises(sqlite3.OperationalError):
            self.make()

    def test_a_release_makes_its_report_with_what_it_carries(self):
        """No repository, no git and no gh: only the files that a release takes (scripts/topic/release-files.txt)."""
        root, release = v1_acceptance.ROOT, self.dir / 'core-x'
        files = (root / 'scripts/topic/release-files.txt').read_text().split()
        for name in files:
            (release / name).parent.mkdir(parents=True, exist_ok=True)
            if name != 'v1-acceptance-record.json':  # of the run that accepted the commit
                shutil.copy(root / name, release / name)
        text = v1_acceptance.CATALOG.read_text()
        record = v1_acceptance.record(COMMIT, text)
        (release / 'v1-acceptance-record.json').write_text(json.dumps(record))
        (release / 'bin').mkdir()
        (release / 'bin/daimon-entry').write_text(COMMIT)
        wanted = json.dumps({**self.wanted, 'catalogue_sha256': record['catalogue_sha256']})
        (release / 'bin/daimon-engine-flag').write_text(f'#!/bin/sh\n# {COMMIT}\n[ "$2" = new-topics ] && echo \'{json.dumps(OFF)}\' && exit\n[ $# = 1 ] && cat {self.dir}/wanted || echo \'{{"asked": "\'$3\'"}}\'\n')
        (release / 'bin/daimon-engine-flag').chmod(0o755)
        (self.dir / 'wanted').write_text(wanted)
        (self.dir / 'entry.json').write_text(json.dumps({**self.entry, 'flag_store': str(self.dir / 'flag.sqlite3')}))
        (self.dir / 'tools').mkdir()
        for tool in ('sh', 'cat'):
            (self.dir / 'tools' / tool).symlink_to(shutil.which(tool))
        self.db.commit()
        done = subprocess.run([sys.executable, '-B', release / 'scripts/topic_acceptance.py', '100:8', '--entry', self.dir / 'entry.json',
                               '--flag', release / 'bin/daimon-engine-flag', '--store', self.store, '--gateway', self.gateway,
                               '--for', 'birth', '--out', self.dir / 'report.json'], cwd=self.dir, env={'PATH': str(self.dir / 'tools'), 'HOME': str(self.dir)}, capture_output=True, text=True)
        self.assertEqual((done.returncode, json.loads(done.stdout or '{}')), (0, {'asked': '100:8'}), done.stderr)
        self.assertEqual(json.loads((self.dir / 'report.json').read_text())['accepted_commit'], COMMIT)
        # The opener is whole there too.
        done = subprocess.run([sys.executable, '-B', release / 'scripts/topic/open_topic.py', 'tick'], cwd=self.dir,
                              env={'PATH': str(self.dir / 'tools'), 'HOME': str(self.dir)}, capture_output=True, text=True)
        self.assertEqual((done.returncode, done.stdout[:4]), (0, 'off:'), done.stderr)


if __name__ == '__main__':
    unittest.main()
