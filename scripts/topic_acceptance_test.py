#!/usr/bin/env python3
"""What the acceptance report of a conversation counts, and what it refuses."""
import contextlib
import datetime
import json
import os
import pathlib
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
import unittest
import unittest.mock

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
        self.entry = {'conversation': {'id': '100:8', 'harness': 'codex'}, 'human': '100', 'adapter': {}}
        table, _ = v1_acceptance.rows(v1_acceptance.CATALOG.read_text())
        self.wanted = {'schema': 's', 'commit': COMMIT, 'catalogue_sha256': 'c', 'rows': [
            {'used': r.used, 'settings': r.settings, 'surfaces': {s: bool(n) for s, n in r.production.items()}}
            for r in table if r.v1]}
        self.record = {'commit': COMMIT, 'catalogue_sha256': 'c'}
        self.gateway, self.owner = self.dir / 'gateway.toml', self.dir / 'owner.json'
        self.gateway.write_text(f'[codex]\n[interaction.claude_foreground]\nworker_command=["n", "--profile", "{self.owner}"]\n')
        self.owner.write_text(json.dumps({'sharedDmk': {'a': 1}}))
        # Codex's own configuration is never the one of who runs this.
        codex = self.dir / 'codex'
        codex.mkdir()
        (codex / 'config.toml').write_text('')
        home = unittest.mock.patch.dict(os.environ, CODEX_HOME=str(codex))
        home.start()
        self.addCleanup(home.stop)
        self.logs = self.dir / 'mcp-logs'
        logs = unittest.mock.patch.object(report, 'MCP_LOGS', self.logs)
        logs.start()
        self.addCleanup(logs.stop)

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

    def make(self, words=(), **more):
        self.db.commit()
        more.setdefault('new_topics', OFF)
        return report.make('100:8', self.entry, self.store, self.gateway, self.wanted, self.record, words,
                           now=5, consoles=self.dir / 'topics.json', **more)

    def test_a_topic_has_one_spelling(self):
        for key in ('+100:8', '0100:8', '100:08', ' 100:8', '#100:8'):
            self.entry['conversation']['id'] = key
            with self.assertRaisesRegex(ValueError, 'not how a topic is written'):
                report.make(key, self.entry, self.store, self.gateway, self.wanted, self.record, (), now=5)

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

    def test_a_fresh_topic_is_measured_by_the_one_it_replaces(self):
        self.db.execute('INSERT INTO interaction_creations VALUES(100, 9, "{}", NULL)')
        self.assertEqual(self.make()['evidence']['creation'], 0)
        got = self.make(replaces='100:9')
        self.assertEqual((got['evidence']['creation'], got['measured'], got['conversation']), (1, ['100:8', '100:9'], '100:8'))
        # What the topic uses itself is not hidden by the one it replaces.
        self.say(voice={'file_id': 'x'})
        self.assertEqual([self.make(**m)['evidence']['kind:voice'] for m in ({}, {'replaces': '100:9'}, {'replaces': '100:8'})], [1, 1, 1])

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

    def used(self, **more):
        return sorted(t.split(':')[1] for t, n in self.make(**more)['evidence'].items() if t.startswith('harness:') and n)

    def test_the_harness_of_both_topics_counts(self):
        # Codex 100:8 takes over 100:9, which the old engine recorded on Claude.
        self.db.execute("INSERT INTO new_topic_harness VALUES(2, 'claude')")
        self.assertEqual(self.used(), ['codex'])
        self.assertEqual(self.used(replaces='100:9'), ['claude', 'codex'])
        # What its last turn ran with, and what it was created with, count too.
        for name in ('codex', 'antigravity'):
            self.db.execute('INSERT INTO turns(session_id, execution_harness) VALUES(2, ?)', (name,))
        self.db.execute("DELETE FROM new_topic_harness")
        self.assertEqual(self.used(replaces='100:9'), ['antigravity', 'codex'])
        self.db.execute("INSERT INTO new_topic_harness VALUES(2, 'claude')")
        self.db.execute('INSERT INTO interaction_creations VALUES(100, 1, ?, 9)',
                        (json.dumps({'context': {'empty_profile': {'harness': 'muse'}}}),))
        self.assertEqual(self.used(replaces='100:9'), ['antigravity', 'claude', 'codex', 'muse'])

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
        # The old engine says nothing of the topic it takes over.
        self.assertEqual(self.used(replaces='100:9'), every)

    def test_the_settings_are_the_entrys(self):
        off = self.make()['settings']
        # A Home publisher that the old engine never gave it is none to set.
        self.assertEqual({s for s, v in off.items() if v}, {'mcp:home', 'new_topic_door', 'arbiter'})
        servers = self.dir / 'mcp.json'
        servers.write_text(json.dumps({'servers': [{'name': 'home'}]}))
        self.entry.update(alerts={'general': '100:1'}, app_stream={'store': 'x'}, voice={'c': 1}, role={'name': 'general'},
                          adapter={'mcp_servers': str(servers), 'args': ['--option', 'work-record=/x.json']})
        on = self.make()['settings']
        self.assertEqual({s for s, v in on.items() if v}, {'alerts', 'alerts.general', 'app_stream', 'voice', 'mcp_servers', 'mcp:home', 'new_topic_door',
                                                           'arbiter', 'role', 'adapter.work-record'})
        # The stream writes nothing for a topic with no session of the person.
        self.db.execute('UPDATE sessions SET creator_user_id = 7')
        self.assertFalse(self.make()['settings']['app_stream'])
        # The common topic is none that exists, so it never has one: only the entry's own setting is asked of it.
        self.db.execute('DELETE FROM sessions')
        self.assertEqual({w: self.make(given_to=w)['settings']['app_stream'] for w in ('common', 'birth', None)}, {'common': True, 'birth': False, None: False})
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

    def test_only_an_arbiter_of_the_old_engine_now_has_to_be_one(self):
        self.db.execute('INSERT INTO arbiter_consultations VALUES(100, 8, 100, 9)')
        asks = self.make()
        self.assertEqual((asks['settings']['arbiter'], asks['evidence']['arbiter']), (True, 1))
        self.db.execute('INSERT INTO arbiter_consultations VALUES(100, 9, 100, 8)')
        was = self.make()
        self.assertEqual((was['settings']['arbiter'], was['evidence']['arbiter'], was['arbiter']), (True, 2, {'now': False, 'consulted': 1}), 'it was one, and is told')
        before = self.gateway.read_text()
        for chat, topic, now in ((100, 9, False), (101, 8, False), (100, 8, True)):
            self.gateway.write_text(f'{before}[interaction]\nchat_id = {chat}\n[[interaction.arbiter_topics]]\ntopic_id = {topic}\n')
            is_one = self.make()
            self.assertEqual((is_one['settings']['arbiter'], is_one['arbiter']['now']), (not now, now))
        self.db.execute('DELETE FROM arbiter_consultations')
        self.assertFalse(self.make()['settings']['arbiter'], 'by its configuration, consulted or not')
        self.entry['arbiter'] = {}
        self.assertTrue(self.make()['settings']['arbiter'])

    def test_the_servers_a_topic_had_are_the_ones_it_keeps(self):
        """Claude 100:8, with a Home grant of its own and without."""
        self.db.execute("INSERT INTO turns(session_id, execution_harness, native_thread_id) VALUES(1, 'claude', 'one')")
        quiet = self.dir / 'one.jsonl'
        quiet.write_text('{}')
        self.entry['conversation']['harness'] = 'claude'
        self.wanted['rows'].append({'used': ['mcp:home'], 'settings': ['mcp:home'], 'surfaces': {}})
        servers = self.dir / 'mcp.json'
        self.entry['adapter'] = {'mcp_servers': str(servers)}

        def judge(*names, **more):
            servers.write_text(json.dumps({'servers': [n if isinstance(n, dict) else {'name': n} for n in names]}))
            r = self.make(**{'sessions': [quiet], **more})
            return r['mcp_servers']['lost'], r['settings']['mcp_servers'], r['evidence']['mcp:home']
        self.assertEqual(judge('dmk'), ([], True, 0))
        # The old profile also gives the command that writes.
        (self.dir / 'dmk').touch(0o700)
        for tools, lacks in (({}, ['hmk (writing)']), ({'hostTools': ['Read']}, [])):
            self.owner.write_text(json.dumps({'sharedDmk': {'a': 1}, 'hostToolDirectory': str(self.dir), **tools}))
            self.assertEqual(judge('dmk'), (lacks, not lacks, 0))
            self.assertEqual(judge('dmk', 'dmk_curate'), ([], True, 0))
        self.owner.write_text(json.dumps({'sharedDmk': {'a': 1}}))
        self.assertEqual(judge('drive'), (['hmk'], False, 0))
        self.assertEqual(judge({'name': 'dmk', 'harnesses': ['codex']}), (['hmk'], False, 0))
        grants = self.dir / 'grants'
        grants.mkdir()
        self.owner.write_text(json.dumps({'sharedDmk': {'a': 1}, 'homePublisher': {'grants': str(grants)}}))
        (grants / '2.json').write_text('{}')  # another topic's
        self.assertEqual(judge('dmk'), ([], True, 0))
        (grants / '1.json').write_text('{}')
        self.assertEqual(judge('dmk'), (['home_publisher'], False, 1))
        self.assertEqual(judge('dmk', 'home'), ([], True, 1))
        # Its console's own profile, in the place of the owner's.
        console = self.dir / 'console.json'
        console.write_text(json.dumps({'matrixStatusCommand': ['x'], 'mcpServers': {'cad': {}}}))
        (self.dir / 'topics.json').write_text(json.dumps({'1': str(console)}))
        self.assertEqual(judge('dmk'), (['cad', 'matrix'], False, 0))
        self.assertEqual(judge('cad', 'matrix_foundation'), ([], True, 0))
        # What its session called counts; what it was only offered is named.
        said = self.dir / 'more' / 'one.jsonl'
        said.parent.mkdir()
        said.write_text('\n'.join(map(json.dumps, (
            {'attachment': {'addedNames': ['mcp__daimon_drive__read', 'mcp__mail__send', 'Read']}},
            {'message': {'content': [{'type': 'tool_use', 'name': 'mcp__daimon_drive__read'}]}}, {'message': {'content': 'mcp__x__y'}}))))
        self.assertEqual(judge('cad', 'matrix', sessions=[said]), (['daimon_drive'], False, 0))
        self.assertEqual(self.make(sessions=[said])['mcp_servers']['offered_unused'], ['mail'])
        (said.parent / 'one' / 'subagents').mkdir(parents=True)
        (said.parent / 'one' / 'subagents' / 'agent-a.jsonl').write_text(
            json.dumps({'message': {'content': [{'type': 'tool_use', 'name': 'mcp__mail__send'}]}}))
        self.assertEqual(judge('cad', 'matrix', 'daimon_drive', sessions=[said]), (['mail'], False, 0))

    def test_a_server_that_never_let_it_sign_in_is_told_and_not_asked(self):
        self.db.execute("INSERT INTO turns(session_id, execution_harness, native_thread_id) VALUES(1, 'claude', 'one')")
        servers = self.dir / 'mcp.json'
        servers.write_text(json.dumps({'servers': [{'name': 'dmk'}]}))
        self.entry['adapter'] = {'mcp_servers': str(servers)}
        file, no = self.dir / 'one.jsonl', 'Incompatible auth server: does not support dynamic client registration'

        def judge(*ends):
            """One call for each end: (what it answered, whether as an error), or None, no answer."""
            lines = [{'attachment': {'addedNames': ['mcp__plugin_x_drive__get']}}]
            for n, end in enumerate(ends):
                lines.append({'message': {'content': [{'type': 'tool_use', 'id': f'c{n}', 'name': 'mcp__plugin_x_drive__get'}]}})
                if end:
                    lines.append({'message': {'content': [{'type': 'tool_result', 'tool_use_id': f'c{n}', 'content': end[0], 'is_error': end[1]}]}})
            file.write_text('\n'.join(map(json.dumps, lines)))
            r = self.make(sessions=[file])
            return r['mcp_servers']['lost'], r['mcp_servers']['never_signed_in'], r['settings']['mcp_servers'], r['mcp_servers']['offered_unused']
        self.assertEqual(judge((no, True), ([{'type': 'text', 'text': no}], True)), ([], {'plugin_x_drive': 2}, True, []))
        # One that worked, that failed for another reason, that has no answer, or that only quotes those words, is a use.
        for other in (('a file', False), ('not found', True), None, (no, False), (f'the page says: {no}', True)):
            lost, told, passes, _ = judge((no, True), other)
            self.assertEqual((lost, told, passes), (['plugin_x_drive'], {}, False), other)
        # To ask for the sign-in is no use of it either, whatever it answers; with a tool of its own called, it is one.
        for sign in ('authenticate', 'complete_authentication'):
            asks = {'message': {'content': [{'type': 'tool_use', 'id': 's', 'name': f'mcp__plugin_x_drive__{sign}'}]}}
            end = {'message': {'content': [{'type': 'tool_result', 'tool_use_id': 's', 'content': '', 'is_error': False}]}}
            file.write_text('\n'.join(map(json.dumps, (asks, end))))
            r = self.make(sessions=[file])['mcp_servers']
            self.assertEqual((r['lost'], r['never_signed_in']), ([], {'plugin_x_drive': 1}))
            used = {'message': {'content': [{'type': 'tool_use', 'id': 'u', 'name': 'mcp__plugin_x_drive__get'}]}}
            file.write_text('\n'.join(map(json.dumps, (asks, end, used))))
            self.assertEqual(self.make(sessions=[file])['mcp_servers']['lost'], ['plugin_x_drive'])
        # Only by its whole name, and only where no other tool of the server was ever there: in any of its sessions, offered or called.
        self.db.execute("INSERT INTO turns(session_id, execution_harness, native_thread_id) VALUES(1, 'claude', 'two')")
        two = self.dir / 'two.jsonl'

        def of(tool, *offered):
            file.write_text(json.dumps({'message': {'content': [{'type': 'tool_use', 'id': 's', 'name': tool}]}}))
            two.write_text(json.dumps({'attachment': {'addedNames': list(offered)}}))
            r = self.make(sessions=[file, two])['mcp_servers']
            return r['lost'], r['never_signed_in'], r['offered_unused']
        self.assertEqual(of('mcp__shop__authenticate', 'mcp__shop__authenticate'), ([], {'shop': 1}, []))
        self.assertEqual(of('mcp__shop__authenticate', 'mcp__shop__buy'), (['shop'], {}, []))
        self.assertEqual(of('mcp__bank__user__authenticate'), (['bank'], {}, []))
        self.assertEqual(of('Read', 'mcp__shop__authenticate', 'mcp__shop__buy'), ([], {}, ['shop']))
        self.db.execute("DELETE FROM turns WHERE native_thread_id = 'two'")
        judge((no, True))
        # Declared for the topic, it is asked whatever became of its calls.
        self.owner.write_text(json.dumps({'mcpServers': {'plugin_x_drive': {}}}))
        self.assertEqual(judge((no, True))[:3], (['plugin_x_drive'], {}, False))

    def test_a_session_with_no_transcript_is_read_from_claudes_own_mcp_logs(self):
        self.db.execute("INSERT INTO turns(session_id, execution_harness, native_thread_id, started_at, completed_at) VALUES"
                        "(1, 'claude', 'one', '2026-11-28T01:57:09.560613109+00:00', '2026-11-28T03:55:03.768277937+00:00')")
        (self.dir / 'topics.json').write_text('{}')
        servers = self.dir / 'mcp.json'
        servers.write_text(json.dumps({'servers': [{'name': 'dmk'}, {'name': 'matrix_foundation'}]}))
        self.entry['adapter'] = {'mcp_servers': str(servers)}

        def put(where, logs, written=None):
            shutil.rmtree(where, ignore_errors=True)
            for server, at, session in logs:
                file = where / f'-w/mcp-logs-{server}/{at}.jsonl'
                file.parent.mkdir(parents=True, exist_ok=True)
                file.write_text(json.dumps({'debug': 'one', 'sessionId': session}) + '\n')
                seen = (written or start)[:19].replace('Z', '')
                seen = datetime.datetime.strptime(seen, '%Y-%m-%dT%H-%M-%S').replace(tzinfo=datetime.UTC).timestamp()
                os.utime(file, (seen, seen))

        def judge(*logs, written=None, copy=None, **more):
            put(self.logs, logs, written)
            if copy is not None:
                put(self.dir / 'copy', copy)
                more['mcp_logs'] = [str(self.dir / 'copy')]
            r = self.make(**more)
            return r['mcp_servers']['from_mcp_logs'], r['mcp_servers']['lost'], r['settings']['mcp_servers'], r['home_publisher']['old_engine']
        start, late = '2026-11-28T01-57-12-432Z', '2026-11-28T03-09-18-000Z'
        both = (('hmk', start, 'one'), ('matrix-foundation', start, 'one'))
        self.assertEqual(judge(*both), ({'one': ['hmk', 'matrix_foundation']}, [], True, 'never'))
        self.assertEqual(self.make()['mcp_servers']['sessions_not_read'], [])
        # Called or not, one that they name counts.
        self.assertEqual(judge(*both, ('plugin-x-mail', late, 'one'))[1:3], (['plugin-x-mail'], False))
        self.assertEqual(judge(*both, ('home-publisher', late, 'one'))[1:], (['home_publisher'], False, 'had'))
        # None, those of another session, or only what is left of them: it is as unreadable as before.
        for logs in ((), (('hmk', start, 'two'),), (('hmk', late, 'one'),), (('hmk', 'what', 'one'),)):
            self.assertEqual(judge(*logs), ({}, ['unreadable: the claude session one, not given with --session'], False, 'unknown'), logs)
        # The controller is the core's own, as in a transcript.
        self.assertEqual(judge(*both, ('daimon', start, 'one')), ({'one': ['hmk', 'matrix_foundation']}, [], True, 'never'))
        # Half deleted: a file that went on being written stayed, and nothing else of then. The copy has the rest.
        unread = ({}, ['unreadable: the claude session one, not given with --session'], False, 'unknown')
        self.assertEqual(judge(both[0], written=late), unread)
        mail = ('plugin-x-mail', start, 'one')
        self.assertEqual(judge(both[0], written=late, copy=[*both, mail])[:3], ({'one': ['hmk', 'matrix_foundation', 'plugin-x-mail']}, ['plugin-x-mail'], False))
        self.assertEqual(judge(copy=both)[1:3], ([], True))
        # What it has not yet counts too, and a copy that is not there gives nothing.
        self.assertEqual(judge(('plugin-x-mail', late, 'one'), written=late, copy=both)[1], ['plugin-x-mail'])
        self.assertEqual(judge(both[0], written=late, mcp_logs=[str(self.dir / 'none')]), unread)
        # The way back writes its turns' times as `@seconds`; one that is no time leaves it unread, and the report is made.
        self.db.execute("INSERT INTO turns(session_id, execution_harness, native_thread_id, started_at, completed_at) VALUES(1, 'claude', 'one', '@1795831800', '@1795831800')")
        self.assertEqual(report.when('@1795831800').isoformat(), '2026-11-28T02:10:00+00:00')
        self.assertEqual(judge(*both)[1:3], ([], True))
        for bad in ('@', '@x', 'yesterday', '@99999999999999999999', None):
            self.db.execute("UPDATE turns SET started_at = ?, completed_at = NULL WHERE started_at IS NULL OR started_at NOT LIKE '2026%'", (bad,))
            self.assertEqual(judge(*both), unread, bad)
        self.db.execute("DELETE FROM turns WHERE started_at IS NULL")
        # With its transcript, that is what is read.
        judge(*both, ('plugin-x-mail', late, 'one'))
        (self.dir / 'one.jsonl').write_text('{}')
        r = self.make(sessions=[self.dir / 'one.jsonl'])['mcp_servers']
        self.assertEqual((r['from_mcp_logs'], r['lost']), ({}, []))

    def test_a_turn_whose_instruction_was_never_sent_had_no_session(self):
        self.db.execute("INSERT INTO turns(id, session_id, execution_harness) VALUES(7, 1, 'claude')")
        (self.dir / 'topics.json').write_text('{}')
        servers = self.dir / 'mcp.json'
        servers.write_text(json.dumps({'servers': [{'name': 'dmk'}]}))
        self.entry['adapter'] = {'mcp_servers': str(servers)}

        def judge(*kept):
            self.db.execute('DELETE FROM interaction_instructions')
            self.db.executemany('INSERT INTO interaction_instructions(session_id, phase, doc) VALUES(1, ?, ?)',
                                [(phase, json.dumps({'local_turn': turn, 'native_thread': native})) for phase, turn, native in kept])
            r = self.make()
            return r['settings']['mcp_servers'], r['home_publisher']['old_engine']
        self.assertEqual(judge(('retained_unsent', 7, None)), (True, 'never'))
        for kept in ((), (('retained_unsent', 6, None),), (('accepted', 7, None),), (('retained_unsent', 7, 'one'),),
                     (('retained_unsent', 7, None), ('uncertain', 7, None))):
            self.assertEqual(judge(*kept), (False, 'unknown'), kept)

    def test_only_the_messages_stand_for_the_messages_of_codex(self):
        """Codex's `matrix` carries messages, and Claude's a status: the foundation stands only for the second."""
        (self.dir / 'codex/config.toml').write_text('[mcp_servers.matrix]\ncommand = "x"\n[mcp_servers.matrix_foundation]\ncommand = "x"\n')
        self.db.execute("INSERT INTO turns(session_id, execution_harness, native_thread_id) VALUES(1, 'codex', 'one')")
        servers = self.dir / 'mcp.json'
        self.entry['adapter'] = {'mcp_servers': str(servers)}

        def lost(*names):
            servers.write_text(json.dumps({'servers': [{'name': n} for n in names]}))
            return self.make()['mcp_servers']['lost']
        self.assertEqual(lost('matrix_foundation'), ['matrix (messages)'])
        self.assertEqual(lost('matrix_foundation', 'matrix'), ['matrix (messages)'])
        self.assertEqual(lost('matrix_chat'), ['matrix_foundation'])
        self.assertEqual(lost('matrix_foundation', 'matrix_chat'), [])

    def test_only_the_memory_of_the_being_stands_for_the_dmk_of_codex(self):
        """Where Codex has another `dmk` of its own, the entry's goes by the name `dmk_recall` (`thread_params` leaves out one with the same name)."""
        (self.dir / 'codex/config.toml').write_text('[mcp_servers.dmk]\ncommand = "x"\n')
        self.db.execute("INSERT INTO turns(session_id, execution_harness, native_thread_id) VALUES(1, 'codex', 'one')")
        servers, binding = self.dir / 'mcp.json', self.dir / 'binding.json'
        custody = {'kind': 'dmk_recall', 'binding': str(binding), 'being_ref': 'B', 'body_ref': 'codex:b'}
        adapter = self.dir / 'adapter'

        def lost(name='dmk_recall', state='configured', of='codex', code=0, waits=False, **more):
            adapter.write_text('#!/bin/sh\n[ "$7 $#" = "--state-dir 12" ] || exit 3\n' + f"echo '{json.dumps({'harness': of, 'servers': [{'name': name, 'state': state}], 'wait_for_the_body': [name] * waits})}'\nexit {code}\n")
            adapter.chmod(0o700)
            self.entry['adapter'] = {'program': str(adapter), 'profile': 'p', 'args': ['--option', 'a=b'], 'mcp_servers': str(servers)}
            servers.write_text(json.dumps({'servers': [{'name': name, 'custody': custody, **more}]}))
            return self.make()['mcp_servers']['lost']
        self.assertEqual(lost(), [])
        self.assertEqual(lost(harnesses=['codex']), [])
        for other in ({'custody': None}, {'custody': {'kind': 'private_file', 'path': '/x'}}, {'harnesses': ['claude']}, {'name': 'dmk_curate'}):
            self.assertEqual(lost(**other), ['dmk'], other)
        self.assertEqual(lost(state='left_out', waits=True), [], 'it lacks only the Matrix body, which comes back by itself')
        # Whose the binding is, and all else that its adapter checks before a start, is for the adapter to say: of that harness, and that it would give it.
        for unsaid in ({'state': 'left_out'}, {'state': 'not_selected'}, {'of': 'antigravity'}, {'code': 2}):
            for name in ('dmk_recall', 'dmk'):
                self.assertEqual(lost(name, **unsaid), ['dmk'], unsaid)
            self.assertEqual(self.make()['mcp_servers']['not_confirmed'], ['dmk'])
        lost()
        self.entry['adapter']['program'] = str(self.dir / 'none')
        self.assertEqual(self.make()['mcp_servers']['lost'], ['dmk'])

    def test_the_memory_of_another_harness_is_none_by_the_adapter_itself(self):
        """With the adapter of this release, where it is built (DAIMON_CODEX_ADAPTER): the rule is its own."""
        program = os.environ.get('DAIMON_CODEX_ADAPTER')
        if not program:
            self.skipTest('no adapter')
        (self.dir / 'codex/config.toml').write_text('[mcp_servers.dmk]\ncommand = "x"\n')
        self.db.execute("INSERT INTO turns(session_id, execution_harness, native_thread_id) VALUES(1, 'codex', 'one')")
        servers, binding = self.dir / 'mcp.json', self.dir / 'binding.json'
        self.entry['adapter'] = {'program': program, 'profile': 'app-server', 'mcp_servers': str(servers)}
        for body, missing in (('codex:b', []), ('antigravity:b', ['dmk'])):
            for path, content in ((binding, {'schema': 'hmk.deep-recall.binding/v1', 'being_ref': 'B', 'body_ref': body, 'pools': [{'name': 'main'}]}),
                                  (servers, {'servers': [{'name': 'dmk_recall', 'command': '/bin/true', 'custody': {'kind': 'dmk_recall', 'binding': str(binding), 'being_ref': 'B', 'body_ref': body}}]})):
                path.write_text(json.dumps(content))
                path.chmod(0o600)
            self.assertEqual(self.make()['mcp_servers']['lost'], missing, body)

    def test_only_the_servers_of_the_harness_of_the_next_turn_are_asked_for(self):
        """What it had in another one it has not there today either: it is named, and the move is not held for it."""
        (self.dir / 'codex/config.toml').write_text('[mcp_servers.posts]\nurl = "https://posts.example/mcp"\n')
        self.owner.write_text(json.dumps({'mcpServers': {'cad': {}}}))
        turn = lambda harness, native, at: self.db.execute('INSERT INTO turns(session_id, execution_harness, native_thread_id, started_at) VALUES(1, ?, ?, ?)', (harness, native, at))  # noqa: E731
        turn('claude', 'one', '2026-12-01T10:00:00+00:00')
        turn('codex', 'two', '2026-12-08T10:00:00+00:00')
        one, servers = self.dir / 'one.jsonl', self.dir / 'mcp.json'
        one.write_text(json.dumps({'message': {'content': [{'type': 'tool_use', 'name': 'mcp__drive__read'}]}}))
        self.entry['adapter'] = {'mcp_servers': str(servers)}

        def judge(goes_on, *names, sessions=(one,), entry=None):
            self.entry['conversation']['harness'] = entry or goes_on or 'claude'
            servers.write_text(json.dumps({'servers': [{'name': n} for n in names]}))
            r = self.make(goes_on=goes_on, sessions=sessions)
            return r['mcp_servers']['lost'], r['settings']['mcp_servers'], r['mcp_servers']['left_before']
        of = lambda harness, at, calls=None: [{'harness': harness, 'ran': True, 'calls': calls, 'last_turn_there': at}]  # noqa: E731
        posts, claudes = {'posts': of('codex', '2026-12-08')}, {'cad': of('claude', '2026-12-01'), 'drive': of('claude', '2026-12-01', 1)}
        self.assertEqual(judge('codex'), (['posts'], False, claudes), 'its next turn is in Codex: it would lose it')
        self.assertEqual(judge('codex', 'posts'), ([], True, claudes))
        self.assertEqual(judge('claude', 'cad', 'drive'), ([], True, posts), 'its next turn is in Claude, which does not have it: named')
        self.assertEqual(judge('claude', 'cad', 'drive', 'posts'), ([], True, {}), 'its entry gives it all the same')
        self.assertEqual(judge('claude', 'drive'), (['cad'], False, posts), 'what Claude has today, with no turn there since')
        self.assertEqual(judge('claude', 'cad'), (['drive'], False, posts), 'and what its session of Claude called')
        for unknown in (None, 'another'):
            self.assertEqual(judge(unknown, 'cad', 'drive', entry='claude'), (['posts'], False, {}), 'where it runs next is not known: all are asked for')
        # A session of Claude that is not here may have used any server of Claude.
        self.assertFalse(judge('claude', 'cad', 'drive', sessions=())[1])
        self.assertTrue(judge('codex', 'posts', sessions=())[1])
        # One that both had is lost with the move, and not left before it.
        self.owner.write_text(json.dumps({'mcpServers': {'cad': {}, 'posts': {}}}))
        self.assertEqual(judge('claude', 'cad', 'drive'), (['posts'], False, {}))

    def test_a_next_turn_takes_nothing_off_that_its_entry_would_lose(self):
        """Where the Gateway goes on counts only for an entry of that same harness."""
        (self.dir / 'codex/config.toml').write_text('[mcp_servers.posts]\nurl = "https://posts.example/mcp"\n')
        self.owner.write_text(json.dumps({'mcpServers': {'cad': {}}}))
        servers, one = self.dir / 'mcp.json', self.dir / 'one.jsonl'
        servers.write_text(json.dumps({'servers': [{'name': 'cad'}]}))
        one.write_text('{}')
        self.entry['adapter'] = {'mcp_servers': str(servers)}
        turn = lambda harness: self.db.execute("INSERT INTO turns(session_id, execution_harness, native_thread_id) VALUES(1, ?, 'one')", (harness,))  # noqa: E731

        def lost(entry, goes_on):
            self.entry['conversation']['harness'] = entry
            r = self.make(goes_on=goes_on, sessions=[one])
            return r['mcp_servers']['lost'], r['settings']['mcp_servers'], r['mcp_servers']['left_before']
        turn('codex')
        turn('claude')
        self.assertEqual(lost('claude', 'claude')[:2], ([], True), 'both are the same: only its servers')
        for goes_on in ('claude', None, 'another'):
            self.assertEqual(lost('codex', goes_on), (['posts'], False, {}), goes_on)
        for goes_on in ('codex', None, 'another'):
            self.assertEqual(lost('claude', goes_on), (['posts'], False, {}), goes_on)
        self.db.execute("DELETE FROM turns WHERE execution_harness = 'codex'")
        self.assertEqual(lost('codex', None), (['posts'], False, {}), 'it never ran there, and its entry does')
        self.db.execute('DELETE FROM turns')
        self.assertEqual(lost('codex', 'codex'), (['posts'], False, {}), 'it never ran, and its next turn would have it')

    def test_a_server_that_only_the_logs_of_claude_name_is_told_and_one_never_used_is_not_said_to_be_given(self):
        self.db.execute("INSERT INTO turns(session_id, execution_harness, native_thread_id, started_at, completed_at) VALUES(1, 'claude', 'gone', '@1795831800', '@1795831800'),"
                        " (1, 'claude', 'here', '@1795831900', '@1795831900'), (1, 'codex', 'two', '@1795832000', '@1795832000')")
        self.owner.write_text('{}')
        here = self.dir / 'here.jsonl'
        here.write_text(json.dumps({'attachment': {'addedNames': ['mcp__mail__send']}}))  # there it was only offered
        with unittest.mock.patch.object(report, 'logged_servers', lambda db, session, *_: {'mail'} if session == 'gone' else None):
            left = self.make(goes_on='codex', sessions=[here])['mcp_servers']
        self.assertEqual((left['from_mcp_logs'], left['lost']), ({'gone': ['mail']}, []))
        self.assertEqual(left['left_before'], {'mail': [{'harness': 'claude', 'ran': True, 'calls': None, 'last_turn_there': '2026-11-28'}]})
        # A session that nobody can read is no server: it is told apart.
        self.assertEqual(self.make(goes_on='codex', sessions=[here])['mcp_servers']['left_before'], {})
        self.assertEqual(self.make(goes_on='codex', sessions=[here])['mcp_servers']['sessions_not_read'], ['the claude session gone', 'the codex session two'])
        # Chosen for it, and never a turn there.
        self.db.execute("DELETE FROM turns WHERE execution_harness = 'claude'")
        self.db.execute("INSERT INTO new_topic_harness VALUES(1, 'claude')")
        self.owner.write_text(json.dumps({'mcpServers': {'cad': {}}}))
        self.assertEqual(self.make(goes_on='codex')['mcp_servers']['left_before'], {'cad': [{'harness': 'claude', 'ran': False, 'calls': None, 'last_turn_there': None}]})
        said = report.left_words('100:8', self.make(goes_on='codex')['mcp_servers'])
        self.assertEqual(len(said), 1)
        self.assertIn('cad is configured for 100:8 in claude, where it never had a turn', said[0])
        self.assertNotIn('given', said[0])
        self.assertNotIn('called', said[0])
        [said] = report.left_words('100:8', left)
        self.assertIn('mail was given to 100:8 in claude, where its last turn was on 2026-11-28', said)
        self.assertNotIn('called', said)

    def test_a_home_publisher_of_another_harness_is_still_one_that_it_had(self):
        self.wanted['rows'].append({'used': ['mcp:home'], 'settings': ['mcp:home'], 'surfaces': {}})
        self.db.execute("INSERT INTO turns(session_id, execution_harness, native_thread_id) VALUES(1, 'claude', 'one'), (1, 'codex', 'two')")
        one = self.dir / 'one.jsonl'
        one.write_text(json.dumps({'message': {'content': [{'type': 'tool_use', 'name': 'mcp__home_publisher__publish'}]}}))
        self.assertEqual(self.make(goes_on='codex', sessions=[one])['home_publisher']['old_engine'], 'had')
        self.assertEqual(self.make(goes_on='codex')['home_publisher'], self.make()['home_publisher'], 'one not read is as unknown as it was')

    def test_the_tribe_chat_of_a_console_is_the_matrix_chat_of_an_entry(self):
        """A console gives the body's own messages under another name: they are not lost with `matrix_chat`, and nothing else stands for them."""
        self.db.execute("INSERT INTO turns(session_id, execution_harness, native_thread_id) VALUES(1, 'claude', 'one')")
        session, consoles, console, servers = (self.dir / n for n in ('one.jsonl', 'topics.json', 'console.json', 'mcp.json'))
        session.write_text('{}')
        console.write_text(json.dumps({'mcpServers': {'tribe_chat': {}}}))
        consoles.write_text(json.dumps({'1': str(console)}))
        self.entry['conversation']['harness'] = 'claude'
        self.entry['adapter'] = {'mcp_servers': str(servers)}

        def judge(*names):
            servers.write_text(json.dumps({'servers': [{'name': n} for n in names]}))
            r = self.make(sessions=(session,))
            return r['mcp_servers']['old'], r['mcp_servers']['lost'], r['settings']['mcp_servers']
        self.assertEqual(judge('dmk', 'matrix_foundation'), (['tribe_chat'], ['tribe_chat'], False))
        self.assertEqual(judge('dmk', 'matrix_chat'), (['tribe_chat'], [], True))

    def test_the_switch_of_new_topics_is_asked_of_who_uses_it(self):
        """`new_topic_door` of 100:8: at its birth and once it creates topics, never of one that only moves; its real value is always said."""
        on = {'on': True, 'gateway': True, 'opener': True}

        def judge(**more):
            r = self.make(**more)
            return r['settings']['new_topic_door'], r['new_topic_door']['on'], r['new_topic_door']['asked']
        for to in (None, 'hv-1'):
            self.assertEqual(judge(given_to=to), (True, False, False))
        for to in ('birth', 'common'):
            self.assertEqual(judge(given_to=to), (False, False, True))
            self.assertEqual(judge(given_to=to, new_topics=on), (True, True, True))
        created = lambda: self.make()['new_topic_door']['topics_created']  # noqa: E731
        self.say(topic=9, text='/topic Another')
        self.assertEqual((created(), judge()[2]), ({'count': 0, 'source': {'interaction_creations': 0, 'incoming_updates, /topic': 0}}, False))
        # What cannot be counted is not none.
        with unittest.mock.patch.object(report, 'aliases', side_effect=[report.aliases(), ValueError('no table')]):
            r = self.make()['new_topic_door']
        self.assertEqual((r['topics_created']['count'], r['asked']), (None, True))
        # The person's command here, then one its session created.
        self.say(text='/new_topic Garden')
        self.assertEqual((created()['count'], judge()), (1, (False, False, True)))
        self.db.execute("INSERT INTO interaction_creations(entry_chat, entry_topic) VALUES(100, 8)")
        self.assertEqual((created()['count'], judge()), (2, (False, False, True)))
        self.assertEqual(judge(new_topics=on), (True, True, True))
        for unsaid in ({}, {'on': None}):
            with self.assertRaisesRegex(ValueError, 'does not say'):
                self.make(new_topics=unsaid)

    def test_a_topic_that_never_had_a_home_publisher_does_not_lose_one(self):
        """`mcp:home` of 100:8 (session 1), by what the old configuration gives or gave it."""
        ran = "INSERT INTO turns(session_id, execution_harness, native_thread_id) VALUES(1, ?, 'one')"
        self.db.execute(ran, ('claude',))
        quiet, consoles, servers, grants = (self.dir / n for n in ('one.jsonl', 'topics.json', 'mcp.json', 'grants'))
        quiet.write_text('{}')
        consoles.write_text('{}')
        self.entry['conversation']['harness'] = 'claude'
        self.entry['adapter'] = {'mcp_servers': str(servers)}

        def judge(*names, sessions=(quiet,), **more):
            servers.write_text(json.dumps({'servers': [n if isinstance(n, dict) else {'name': n} for n in names]}))
            r = self.make(sessions=sessions, **more)
            return r['home_publisher']['old_engine'], r['settings']['mcp:home'], r['home_publisher']['by'] + r['home_publisher']['not_read']
        self.assertEqual(judge('dmk'), ('never', True, []))
        # What cannot be read is not "never", and a publisher in the core is enough by itself.
        name = 'the profile of claude_foreground'
        self.owner.write_text(json.dumps({'homePublisher': {'grants': str(grants)}}))
        self.assertEqual(judge('dmk'), ('unknown', False, [name]))
        self.assertEqual(judge('dmk', 'home'), ('unknown', True, [name]))
        grants.mkdir()
        (grants / '2.json').write_text('{}')
        self.assertEqual(judge('dmk'), ('never', True, []))
        self.assertEqual(judge('dmk', sessions=()), ('unknown', False, ['the claude session one, not given with --session']))
        consoles.unlink()
        self.assertEqual(judge('dmk'), ('unknown', False, ['the consoles of its sessions']))
        consoles.write_text('{}')
        # An expired grant says that it had one.
        (grants / '1.json').write_text(json.dumps({'expires': 1}))
        self.assertEqual(judge('dmk')[:2], ('had', False))
        (grants / '1.json').unlink()
        # A console of its own.
        (self.dir / 'console.json').write_text(json.dumps({'mcpServers': {'home_publisher': {}}}))
        consoles.write_text(json.dumps({'1': str(self.dir / 'console.json')}))
        self.assertEqual(judge('dmk')[:2], ('had', False))
        self.assertEqual(judge('dmk', 'home')[:2], ('had', True))
        consoles.write_text('{}')
        # The Gateway's grant for Codex counts, whatever ran last; that of another chat does not.
        was = self.gateway.read_text()
        for chat, want in ((100, ('had', False)), (101, ('never', True))):
            self.gateway.write_text(was.replace('[codex]\n', f'[codex]\nhome_publisher = {{chat_id = {chat}, grants = "{grants}"}}\n'))
            (grants / '8.json').write_text('{}')
            self.assertEqual(judge('dmk')[:2], want)
        self.gateway.write_text(was)
        # A turn on Codex before: its own configuration counts too.
        self.db.execute("INSERT INTO turns(id, session_id, execution_harness) VALUES(-1, 1, 'codex')")
        self.assertEqual(judge('dmk')[:2], ('never', True))
        (self.dir / 'codex/config.toml').write_text('[mcp_servers.home_publisher]\ncommand = "x"\n')
        self.assertEqual(judge('dmk')[:2], ('had', False))
        (self.dir / 'codex/config.toml').unlink()
        self.assertEqual(judge('dmk')[:2], ('unknown', False))
        # In the core, one with no current grant of this topic is not there.
        for ends, there in (({'expires': time.time() + 600}, True), ({'expires': 1}, False), ({}, True)):
            (grants / '8.json').write_text(json.dumps(ends))
            for chat in (100, 101):
                home = {'name': 'home', 'custody': {'kind': 'home_publisher', 'chat_id': chat, 'grants': str(grants)}}
                self.assertEqual(judge('dmk', home)[1], there and chat == 100)

    def test_every_claude_session_of_the_topic_is_read_or_named(self):
        """100:8: Codex, a Claude console, then the SDK worker with a new session."""
        add = 'INSERT INTO turns(session_id, execution_harness, native_thread_id) VALUES(1, ?, ?)'
        self.db.execute(add, ('claude', None))
        servers = self.dir / 'mcp.json'
        servers.write_text(json.dumps({'servers': [{'name': 'dmk'}]}))
        self.entry['adapter'] = {'mcp_servers': str(servers)}
        self.wanted['rows'].append({'used': ['mcp:home'], 'settings': ['mcp_servers'], 'surfaces': {}})
        paths = {n: self.dir / f'{n}.jsonl' for n in ('console', 'worker')}
        paths['console'].write_text(json.dumps({'message': {'content': [{'type': 'tool_use', 'name': 'mcp__mail__send'}]}}))
        paths['worker'].write_text('{}')

        def judge(*given):
            r = self.make(sessions=[paths[n] for n in given])
            return r['mcp_servers']['lost'], r['mcp_servers']['sessions_not_read'], r['settings']['mcp_servers'], r['evidence']['mcp:home']

        def unread(*names):
            return [f'unreadable: the claude session {n}, not given with --session' for n in names]
        lacks, _, ok, home = judge()
        self.assertEqual((len(lacks), ok, home), (1, False, 1))
        for turn in (('codex', 'thread'), ('claude', 'console'), ('claude-sdk', 'worker')):
            self.db.execute(add, turn)
        named = ['the claude session console', 'the claude session worker', 'the codex session thread']
        self.assertEqual(judge(), (unread('console', 'worker'), named, False, 2))
        self.assertEqual(judge('worker'), (unread('console'), [named[0], named[2]], False, 1))
        self.assertEqual(judge('worker', 'console'), (['mail'], named[2:], False, 0))
        servers.write_text(json.dumps({'servers': [{'name': 'dmk'}, {'name': 'mail'}]}))
        self.assertEqual(judge('worker'), (unread('console'), [named[0], named[2]], False, 1))
        self.assertEqual(judge('worker', 'console'), ([], named[2:], True, 0))

    def test_servers_it_cannot_read_hold_the_move(self):
        self.db.execute("INSERT INTO turns(session_id, execution_harness) VALUES(1, 'antigravity')")
        servers = self.dir / 'mcp.json'
        servers.write_text(json.dumps({'servers': [{'name': 'home'}, {'name': 'dmk'}]}))
        self.entry['adapter'] = {'mcp_servers': str(servers)}
        self.wanted['rows'].append({'used': ['mcp:home'], 'settings': [], 'surfaces': {}})
        r = self.make()
        self.assertEqual((r['settings']['mcp_servers'], r['evidence']['mcp:home']), (False, 1))
        self.assertIn('antigravity', r['mcp_servers']['lost'][0])

    def test_the_servers_antigravity_had_are_read_from_its_worker_and_from_agys_own_files(self):
        self.db.execute("INSERT INTO turns(session_id, execution_harness, native_thread_id, execution_native_scope) VALUES(1, 'antigravity', 'n', 'agy-cli/w')")
        self.db.execute("INSERT INTO turns(session_id, execution_harness) VALUES(1, 'antigravity')")  # it failed before it ran
        home, work = self.dir / 'home', self.dir / 'work/topic'
        for d in (home / '.gemini/config', work, self.dir / 'work/.agents'):
            d.mkdir(parents=True)
        self.db.execute('UPDATE sessions SET cwd = ? WHERE id = 1', (str(work),))
        own, profile = home / '.gemini/config/mcp_config.json', self.dir / 'agy.json'
        fields = {'adapter': 'agy', 'home': str(home), 'cwd': str(home), 'sharedMemory': {'a': 1}, 'matrixStatusCommand': ['s'], 'matrixMessaging': {'a': 1}}
        profile.write_text(json.dumps(fields))
        own.write_text(json.dumps({'mcpServers': {'drive': {}, 'off': {'disabled': True}}}))
        before = self.gateway.read_text()
        route = f'[interaction.antigravity_foreground]\nagy_cli = true\nworker_command = ["n", "--profile", "{profile}"]\n'
        self.gateway.write_text(before + route)
        servers = self.dir / 'mcp.json'
        servers.write_text(json.dumps({'servers': [{'name': n} for n in ('drive', 'dmk', 'matrix_chat', 'matrix_foundation')]}))
        self.entry['adapter'] = {'mcp_servers': str(servers)}

        def judge():
            r = self.make()
            return r['mcp_servers']['old'], r['mcp_servers']['lost'], r['settings']['mcp_servers'], r['home_publisher']['old_engine']
        had = ['drive', 'hmk', 'matrix', 'matrix_chat']
        self.assertEqual(judge(), (had, [], True, 'never'))
        # One of its workspace, or of a directory above it, counts too; an empty file is one agy made.
        above = self.dir / 'work/.agents/mcp_config.json'
        above.write_text(json.dumps({'mcpServers': {'mail': {}}}))
        self.assertEqual(judge()[1:3], (['mail'], False))
        above.write_text('')
        self.assertEqual(judge()[1:3], ([], True))
        # A grant says that it had a Home publisher.
        (self.dir / 'grants').mkdir()
        profile.write_text(json.dumps({**fields, 'homePublisher': {'grants': str(self.dir / 'grants')}}))
        self.assertEqual(judge()[3], 'never')
        (self.dir / 'grants/1.json').write_text('{}')
        self.assertEqual((judge()[1], judge()[3]), (['home_publisher'], 'had'))
        profile.write_text(json.dumps(fields))
        # What it cannot read is never none: plugins, a broken file, no profile, another route, a turn of another one.
        unread = lambda: (len(judge()[1]) == 1 and judge()[1][0].startswith(report.UNKNOWN), judge()[2:])  # noqa: E731
        held = (True, (False, 'unknown'))
        (home / '.gemini/config/plugins/one').mkdir(parents=True)
        self.assertEqual(unread(), held)
        (home / '.gemini/config/plugins/one').rmdir()
        self.assertEqual(judge(), (had, [], True, 'never'))
        (home / '.gemini/config/plugins').rmdir()
        (home / '.gemini/config/plugins').write_text('')
        self.assertEqual(unread(), held, 'nor is it a directory')
        (home / '.gemini/config/plugins').unlink()
        for text in ('{', '[]', '{"mcpServers": []}', '{"servers": {"mail": {}}}', '{"mcpServers": {}, "extra": {"a": 1}}', '{"mcpServers": {}, "extra": []}'):
            above.write_text(text)
            self.assertEqual(unread(), held, text)
        above.write_text('{"mcpServers": {}, "extra": {}}')
        self.assertEqual(judge(), (had, [], True, 'never'), 'an empty list of anything starts nothing')
        above.unlink()
        self.gateway.write_text(before + route.replace('true', 'false'))
        self.assertEqual(unread(), held)
        self.gateway.write_text(before + route)
        self.db.execute("INSERT INTO turns(session_id, execution_harness, native_thread_id, execution_native_scope) VALUES(1, 'antigravity', 'n', 'w')")
        self.assertEqual(unread(), held)
        self.db.execute("DELETE FROM turns WHERE execution_native_scope = 'w'")
        self.assertEqual(judge(), (had, [], True, 'never'))
        profile.unlink()
        self.assertEqual(unread(), held)

    def test_a_slot_that_runs_the_echo_of_the_deploys_had_no_server_by_its_command(self):
        # Made with Codex, whose turns failed without a word; the echo answered since.
        (self.dir / 'codex/config.toml').write_text('[mcp_servers.mail]\ncommand = "m"\n[mcp_servers.home]\ncommand = "m"\n')
        self.db.execute("INSERT INTO interaction_creations(entry_chat, topic, doc) VALUES(100, 8, ?)",
                        (json.dumps({'context': {'empty_profile': json.dumps({'harness': 'codex'})}}),))
        self.db.execute("INSERT INTO turns(session_id, execution_harness, native_thread_id, status) VALUES(1, 'codex', 'c', 'failed')")
        self.db.execute("INSERT INTO turns(session_id, execution_harness, native_thread_id) VALUES(1, 'goose', 'n')")
        before = self.gateway.read_text()

        def judge(command, slot='goose'):
            self.gateway.write_text(f'{before}[interaction.{slot}_foreground]\nworker_command = {json.dumps(command)}\n')
            r = self.make()
            return r['mcp_servers']['lost'], r['settings']['mcp_servers'], r['home_publisher']['old_engine']
        echo = '/r/deploy/daimon-deploy/canary_worker.py'
        real = ['/usr/bin/python3', '-B', echo]
        self.assertEqual(judge(real), ([], True, 'never'), 'and its entry has no list')
        self.assertEqual(judge(['python3.13', echo]), ([], True, 'never'))
        # Any other command of that slot, or the echo in the slot of another harness, is not that.
        held = (['home', 'mail', f'{report.UNKNOWN}the own list of goose'], False, 'had')
        for command in (['goose', 'acp'], ['/usr/bin/python3', '-B', '/r/canary_worker.py'], ['goose', echo], [*real, '--profile'],
                        ['/usr/bin/python3', '/r/other.py', echo], [echo], [], 'python3'):
            self.assertEqual(judge(command), held, command)
        self.assertEqual(judge(real, 'qwen'), held)
        # Once Codex answered there, or said something, or is what it has now, its servers count.
        codex = (['home', 'mail'], False, 'had')
        for change, back in (("UPDATE turns SET status = 'completed' WHERE id = 1", "UPDATE turns SET status = 'failed' WHERE id = 1"),
                             ("UPDATE turns SET assistant_text = 'a' WHERE id = 1", 'UPDATE turns SET assistant_text = NULL WHERE id = 1'),
                             ("INSERT INTO new_topic_harness VALUES(1, 'codex')", 'DELETE FROM new_topic_harness')):
            self.db.execute(change)
            self.assertEqual(judge(real), codex, change)
            self.db.execute(back)
        self.assertEqual(judge(real), ([], True, 'never'))
        # One of a real harness that was in that slot before has its scope: what it had is not known.
        self.db.execute("INSERT INTO turns(id, session_id, execution_harness, native_thread_id, execution_native_scope) VALUES(9, 1, 'goose', 'r', 'goose-acp/w')")
        self.assertEqual(judge(real), held)
        self.db.execute("INSERT INTO turns(id, session_id, execution_harness, native_thread_id) VALUES(10, 1, 'goose', 'n')")
        self.assertEqual(judge(real), held, 'nor when the echo came after it')
        # The same in a slot whose harness has a profile, which the echo has not.
        self.db.execute("UPDATE turns SET execution_harness = 'muse' WHERE execution_harness = 'goose'")
        self.assertEqual(judge(real, 'muse')[0][-1], f'{report.UNKNOWN}the own list of muse')
        self.db.execute('DELETE FROM turns WHERE id = 9')
        self.assertEqual(judge(real, 'muse'), ([], True, 'never'))
        # Any other topic needs a list.
        self.db.execute('DELETE FROM turns')
        self.assertFalse(judge(real)[1])

    def test_a_host_with_no_codex_configuration_cannot_say_what_codex_had(self):
        (self.dir / 'codex/config.toml').unlink()
        self.assertEqual(self.make()['mcp_servers']['lost'], [], 'a topic that never ran Codex is not held')
        self.db.execute("INSERT INTO turns(session_id, execution_harness) VALUES(1, 'codex')")
        r = self.make()
        self.assertEqual((r['settings']['mcp_servers'], r['mcp_servers']['lost']), (False, ['unreadable: the Codex configuration of this host']))

    def test_a_word_is_a_message_the_person_wrote(self):
        mine, theirs = self.say(topic=9, text='x'), self.say(who=7, text='x')
        self.assertEqual(self.make([f'cmd-status={mine}'])['words'], {'cmd-status': f'telegram:{mine}'})
        for given in ([f'cmd-status={theirs}'], ['cmd-status=999'], ['cmd-status=yes'], [f'r={mine}', f'r={mine}'],
                      [f'r=0{mine}'], [f'r=+{mine}'], ['r=١'], [f'r={mine}', f's={mine}'], [f'r={mine}', f's=0{mine}']):
            with self.assertRaises(ValueError):
                self.make(given)
        for passed_on in (self.say(text='x', forwarded='{}'), self.say(text='x', direct=False)):
            with self.assertRaisesRegex(ValueError, 'a forward'):
                self.make([f'cmd-status={passed_on}'])

    ASKED = 'Each number decides one row.\n1. No drafts? (a)\n2. No icon\n   for now? (b)\n3. Which? (c) or not\n4. Same? (d)'
    ANSWERED = '1 yes\n2) yes, but only this one\n4.\n'

    def test_the_mark_of_an_item(self):
        for line, bare, want in (('1 sí', True, ('1', 'sí')), ('1 sí', False, None), ('1 - sí', True, ('1', 'sí')), ('1. sí', False, ('1', 'sí')),
                                 (' 12) no', False, ('12', 'no')), ('1', True, ('1', '')), ('1.5 no', True, None), ('12:30 no', True, None),
                                 ('1°', True, None), ('sí', True, None)):
            self.assertEqual(report.numbered(line, bare), want, (line, bare))

    def test_what_a_numbered_message_answers(self):
        read = lambda text: report.replies(text, self.ASKED)  # noqa: E731
        self.assertEqual(read('1. yes\n\n2 no'), {'1': 'yes', '2': 'no'})
        # The question pasted back is not an answer, in lines of its own or not.
        self.assertEqual(read(self.ASKED + '\n1. yes'), {'1': 'yes'})
        self.assertEqual(read('1. No drafts? (a) yes\n2. No icon for now? (b)'), {'1': 'yes', '2': ''})
        # What is outside the numbers may take back what they say.
        for text, why in (('1. yes\n2. yes\nSorry: 1 is a no', 'outside'), ('Draft, do not act on this yet:\n1. yes', 'outside'),
                          ('1. yes\n  only this one', 'outside'), ('1. yes\n2. yes\n1. no', 'the number 1 twice'), ('1 yes\n1)', 'twice')):
            with self.assertRaisesRegex(ValueError, why, msg=text):
                read(text)

    def core(self, *messages):
        """The database of a conversation of the new core, with (id, text) of
        the daimon and (id, text, raw update) of the person."""
        path = self.dir / 'core.sqlite'
        path.unlink(missing_ok=True)
        with contextlib.closing(sqlite3.connect(path)) as db, db:
            db.execute('CREATE TABLE docs(kind TEXT, id TEXT, body TEXT)')
            place = {'surface': 'telegram', 'conversation': '100:9'}
            for n, text, *raw in messages:
                kind, doc = ('original', {'surface': 'telegram', 'author': {'kind': 'human', 'id': raw[1] if raw[1:] else '100'},
                                          'return_address': {**place, 'message': str(n)}, 'envelope': {'raw': raw[0]}}) if raw else (
                    'delivery', {'destination': {**place, 'message': None}, 'state': {'state': 'published', 'message': str(n)}})
                db.execute('INSERT INTO docs VALUES(?, ?, ?)', (kind, str(n), json.dumps({**doc, 'text': text})))
        return path

    def both(self, answer, *sent, reply=None, direct=True, topic=9):
        """`make` over the same exchange in the old store, and in a database of
        the new core: the daimon sent `sent`, (id, text), and the person `answer`."""
        reply = {'reply_to_message': reply} if reply else {}
        self.db.execute('DELETE FROM handoff_messages')
        self.db.execute('DELETE FROM incoming_updates')
        for n, text, *at in sent:
            self.db.execute('INSERT INTO handoff_messages VALUES(100, ?, ?, 1, ?)', (*(at or [9]), n, text))
        self.n = answer[0] - 1
        self.say(topic=topic, text=answer[1], direct=direct, **reply)
        yield self.make
        self.db.execute('DELETE FROM handoff_messages')
        self.db.execute('DELETE FROM incoming_updates')
        if all(len(m) == 2 for m in sent):
            path = self.core(*sent, (*answer, {'message': reply, 'direct_human_text': direct}))
            yield lambda given: self.make(given, answers=[path])

    def test_a_numbered_answer_is_a_word_for_the_row_its_question_named(self):
        for n, make in enumerate(self.both((21, self.ANSWERED), (20, self.ASKED), (22, self.ASKED))):
            r = make(['a=20/21#1', 'b=20/21#2'])
            self.assertEqual(r['words'], {'a': 'telegram:20/21#1', 'b': 'telegram:20/21#2'})
            self.assertEqual(r['answers']['b'], {'form': 'Each number decides one row.', 'question': '2. No icon for now? (b)',
                                                 'answer': '2. yes, but only this one', 'message': self.ANSWERED})
            for given in (['b=20/21#1'], ['c=20/21#3'], ['d=20/21#4'], ['a=22/21#1'], ['a=21/21#1'], ['a=20/20#1'], ['a=20/21#1', 'b=21'],
                          ['b=21', 'a=20/21#1'], ['a=20/21#9'], ['a=21#1'], ['a=20/21']):
                with self.assertRaises(ValueError, msg=(n, given)):
                    make(given)
            self.assertEqual(make(['x=21'])['answers'], {})
        path = self.core((20, self.ASKED), (21, self.ANSWERED, {'direct_human_text': True}, '7'), (23, self.ANSWERED, {'direct_human_text': True}))
        for given, answers in ((['a=20/21#1'], [path]), (['a=20/23#1'], [])):
            with self.assertRaises(ValueError):
                self.make(given, answers=answers)

    def test_an_answer_is_to_the_question_it_replies_to(self):
        other = 'Each number decides one row.\n1. Shall I keep the harvest? (c)'
        two, first = ((20, self.ASKED), (22, other)), {'message_id': 3}
        for reply, right, wrong in ((None, 'c=22/23#1', 'a=20/23#1'), (first, 'c=22/23#1', 'a=20/23#1'),
                                    ({'message_id': 22, 'text': other}, 'c=22/23#1', 'a=20/23#1'),
                                    ({'message_id': 20, 'text': self.ASKED}, 'a=20/23#1', 'c=22/23#1')):
            for make in self.both((23, '1. yes'), *two, reply=reply):
                self.assertEqual(list(make([right])['words']), [right[0]])
                with self.assertRaisesRegex(ValueError, 'message 23 answers 2[02], not 2[02]', msg=reply):
                    make([wrong])
        # A list the daimon sent between counts, whatever it was for; one that
        # has no numbers does not, nor one of another topic.
        for between, ok in ((('1. Done\n2. Tested',), False), (('Done.',), True), (('1. Done', 8), True)):
            for make in self.both((23, '1. yes'), (20, self.ASKED), (22, *between)):
                with contextlib.nullcontext() if ok else self.assertRaisesRegex(ValueError, 'answers 22'):
                    make(['a=20/23#1'])
        # In the new core one message may hold several texts: none hides another.
        path = self.core((20, self.ASKED), (22, '1. Shall I delete the old folder?'), (22, 'Working on it.'),
                         (23, '1. yes', {'direct_human_text': True}))
        with self.assertRaisesRegex(ValueError, 'answers 22, not 20'):
            self.make(['a=20/23#1'], answers=[path])
        # A reply to something else, with or without words, is to no question here.
        for reply in ({'message_id': 21, 'text': 'my own'}, {'message_id': 21}):
            for make in self.both((23, '1. yes'), (20, self.ASKED), reply=reply):
                with self.assertRaisesRegex(ValueError, 'answers 21, not 20'):
                    make(['a=20/23#1'])

    def test_a_forwarded_answer_is_not_the_persons(self):
        for make in self.both((21, '1. yes'), (20, self.ASKED), direct=False):
            for given in ('a=20/21#1', 'a=21'):
                with self.assertRaisesRegex(ValueError, 'a forward'):
                    make([given])

    def test_text_outside_the_numbers_refuses_the_whole_answer(self):
        for text in ('1. yes\n2. yes\nSorry: 1 is a no', '1. yes\n2. yes\n2. no'):
            for make in self.both((21, text), (20, self.ASKED)):
                with self.assertRaisesRegex(ValueError, 'ask the person again'):
                    make(['a=20/21#1'])

    def test_the_question_says_that_each_number_decides_one_row(self):
        items = '1. No drafts? (a)'
        for first, ok in (('Each number decides one row.', True), ('Tres cosas. Cada número decide una sola cosa. Así: «1. sí».', True),
                          ('Cada nu\u0301mero decide una fila.', True), ('Three things:', False), ('Three things:\nEach number decides one row.', False)):
            for make in self.both((21, '1. yes'), (20, f'{first}\n{items}')):
                with contextlib.nullcontext() if ok else self.assertRaisesRegex(ValueError, 'the first line of the question 20'):
                    make(['a=20/21#1'])

    def test_a_report_is_of_its_entry_its_commit_and_its_run(self):
        for change in (lambda: self.entry['conversation'].update(id='100:9'), lambda: self.record.update(commit='b' * 40),
                       lambda: self.record.update(catalogue_sha256='d'), lambda: self.wanted.update(commit='unstamped'),
                       lambda: self.wanted.update(commit=COMMIT + '-dirty')):
            self.setUp()
            change()
            with self.assertRaises(ValueError):
                self.make()

    def test_a_report_with_something_of_the_topic_alone_is_its_own(self):
        mine = self.say(text='go without it', direct=True)
        self.assertEqual([self.make()['own'], self.make(own=True)['own'], self.make([f'cmd-status={mine}'])['own'], self.make(replaces='100:9')['own']],
                         [False, True, True, True])

    def test_what_it_is_given_to_is_the_binarys_argument(self):
        said, real = [], report.flag
        self.addCleanup(setattr, report, 'flag', real)
        report.flag = lambda *a, **more: said.append((a[1:], more))
        for to in (None, 'birth', 'common', 'hv-1'):
            report.judge('b', 'K', 'R', 'S', to)
        store = {'store': 'S'}
        self.assertEqual(said, [(('K', 'R'), {}), (('birth', 'K', 'R'), store), (('common', 'K', 'R'), store), (('accepted', 'hv-1', 'R'), store)])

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
        (release / 'bin/daimon-engine-flag').write_text(f'#!/bin/sh\n# {COMMIT}\n[ "$2" = new-topics ] && echo \'{json.dumps(OFF)}\' && exit\n[ $# = 1 ] && cat {self.dir}/wanted || echo \'{{"asked": "\'$2\'"}}\'\n')
        (release / 'bin/daimon-engine-flag').chmod(0o755)
        (self.dir / 'wanted').write_text(wanted)
        (self.dir / 'entry.json').write_text(json.dumps({**self.entry, 'flag_store': str(self.dir / 'flag')}))
        (self.dir / 'consoles').write_text('{}')
        (self.dir / 'tools').mkdir()
        for tool in ('sh', 'cat'):
            (self.dir / 'tools' / tool).symlink_to(shutil.which(tool))
        self.db.commit()
        def made(consoles):
            return subprocess.run([sys.executable, '-B', release / 'scripts/topic_acceptance.py', '100:8', '--entry', self.dir / 'entry.json',
                                   '--flag', release / 'bin/daimon-engine-flag', '--store', self.store, '--gateway', self.gateway, '--consoles', self.dir / consoles,
                                   '--out', self.dir / 'report.json'], cwd=self.dir, env={'PATH': str(self.dir / 'tools'), 'HOME': str(self.dir)}, capture_output=True, text=True)
        done = made('none')
        self.assertEqual((done.returncode, 'no report: there is no ' in done.stderr), (1, True), 'a selection of consoles that is not there is not none')
        done = made('consoles')
        self.assertEqual((done.returncode, json.loads(done.stdout or '{}')), (0, {'asked': '100:8'}), done.stderr)
        self.assertEqual(json.loads((self.dir / 'report.json').read_text())['accepted_commit'], COMMIT)
        # The opener is whole there too.
        done = subprocess.run([sys.executable, '-B', release / 'scripts/topic/open_topic.py', 'tick'], cwd=self.dir,
                              env={'PATH': str(self.dir / 'tools'), 'HOME': str(self.dir)}, capture_output=True, text=True)
        self.assertEqual((done.returncode, done.stdout[:4]), (0, 'off:'), done.stderr)


if __name__ == '__main__':
    unittest.main()
