#!/usr/bin/env python3
"""What the acceptance report of a conversation counts, and what it refuses."""
import contextlib
import json
import pathlib
import sqlite3
import sys
import tempfile
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import topic_acceptance as report  # noqa: E402
import v1_acceptance  # noqa: E402

COMMIT = 'a' * 40
SCHEMA = '''
CREATE TABLE sessions(id INTEGER, chat_id INTEGER, thread_id INTEGER, creator_user_id INTEGER);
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
CREATE TABLE interaction_instructions(id INTEGER, session_id INTEGER);
CREATE TABLE arbiter_consultations(caller_chat INTEGER, caller_topic INTEGER);
CREATE TABLE interaction_creations(entry_chat INTEGER, entry_topic INTEGER, doc TEXT, topic INTEGER);
CREATE TABLE new_topic_harness(session_id INTEGER, harness TEXT);
CREATE TABLE turns(id INTEGER PRIMARY KEY, session_id INTEGER, execution_harness TEXT, native_thread_id TEXT);
CREATE TABLE interaction_workflows(entry_chat INTEGER, entry_topic INTEGER);
CREATE TABLE handoff_messages(chat_id INTEGER, thread_id INTEGER, message_id INTEGER, turn_id INTEGER, text TEXT);
CREATE TABLE team_tasks(chat_id INTEGER, owner_topic INTEGER, created_by_topic INTEGER);
INSERT INTO sessions VALUES(1, 100, 8, 100), (2, 100, 9, 100);
'''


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

    def say(self, topic=8, who=100, forwarded=None, **message):
        self.n += 1
        message = {'message_id': self.n, 'chat': {'id': 100}, 'from': {'id': who}, 'message_thread_id': topic, **message}
        self.db.execute('INSERT INTO incoming_updates VALUES(?, ?, ?, NULL)', (self.n, json.dumps({'message': message}), forwarded))
        return self.n

    def make(self, words=(), **more):
        self.db.commit()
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

    def test_nothing_the_person_wrote_is_in_the_report(self):
        self.say(text='/goal a secret plan')
        self.assertNotIn('secret', json.dumps(self.make()))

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
        self.assertFalse(any(off.values()), off)
        servers = self.dir / 'mcp.json'
        servers.write_text(json.dumps({'servers': [{'name': 'home'}]}))
        self.entry.update(alerts={'general': '100:1'}, app_stream={'store': 'x'}, voice={'c': 1}, adapter={'mcp_servers': str(servers)})
        on = self.make()['settings']
        self.assertEqual({s for s, v in on.items() if v}, {'alerts', 'alerts.general', 'app_stream', 'voice', 'mcp_servers', 'mcp:home'})
        # The stream writes nothing for a topic with no session of the person.
        self.db.execute('UPDATE sessions SET creator_user_id = 7')
        self.assertFalse(self.make()['settings']['app_stream'])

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

    def test_a_word_is_a_message_the_person_wrote(self):
        mine, theirs = self.say(topic=9, text='x'), self.say(who=7, text='x')
        self.assertEqual(self.make([f'cmd-status={mine}'])['words'], {'cmd-status': f'telegram:{mine}'})
        for given in ([f'cmd-status={theirs}'], ['cmd-status=999'], ['cmd-status=yes'], [f'r={mine}', f'r={mine}'],
                      [f'r=0{mine}'], [f'r=+{mine}'], ['r=١'], [f'r={mine}', f's={mine}'], [f'r={mine}', f's=0{mine}']):
            with self.assertRaises(ValueError):
                self.make(given)

    ASKED = 'Each number decides one row.\n1. No drafts? (a)\n2. No icon\n   for now? (b)\n3. Which? (c) or not\n4. Same? (d)'
    ANSWERED = 'ok\n1 yes\n2) yes, but\n  only this one\n4. yes\n4. no\n5.\n3.5 hours'

    def test_the_mark_of_an_item(self):
        for text, bare, want in (('1 sí', True, 'sí'), ('1 sí', False, None), ('1 - sí', True, 'sí'), ('1. sí', True, 'sí'),
                                 ('1 sí\n2 no', True, 'sí'), ('1. sí\n1 no', True, None), ('1 sí\n1) no', True, None), ('1\nsí', True, None),
                                 ('1 sí\n1', True, None), ('1.5 no', True, None), ('10 no', True, None), ('1°', True, None)):
            self.assertEqual(report.item(text, 1, bare), want, (text, bare))

    def test_a_numbered_answer_is_a_word_for_the_row_its_question_named(self):
        """In the old store, and in the database of a conversation of the new core."""
        core = self.dir / 'core.sqlite'
        with contextlib.closing(sqlite3.connect(core)) as db, db:
            db.execute('CREATE TABLE docs(kind TEXT, id TEXT, body TEXT)')
            place = {'surface': 'telegram', 'conversation': '100:9'}
            for n, (author, text) in {51: (None, self.ASKED), 52: ('100', self.ANSWERED), 53: ('7', self.ANSWERED), 54: (None, self.ASKED)}.items():
                kind, doc = ('original', {'surface': 'telegram', 'author': {'kind': 'human', 'id': author},
                                          'return_address': {**place, 'message': str(n)}}) if author else (
                    'delivery', {'destination': {**place, 'message': None}, 'state': {'state': 'published', 'message': str(n)}})
                db.execute('INSERT INTO docs VALUES(?, ?, ?)', (kind, str(n), json.dumps({**doc, 'text': text})))
        self.n = 20
        self.db.execute('INSERT INTO handoff_messages VALUES(100, 9, 20, 1, ?)', (self.ASKED,))
        old = self.say(topic=9, text=self.ANSWERED)
        self.db.execute('INSERT INTO handoff_messages VALUES(100, 9, 22, 1, ?)', (self.ASKED,))
        for q, a, late, more in ((20, old, 22, {}), (51, 52, 54, {'answers': [core]})):
            r = self.make([f'a={q}/{a}#1', f'b={q}/{a}#2'], **more)
            self.assertEqual(r['words'], {'a': f'telegram:{q}/{a}#1', 'b': f'telegram:{q}/{a}#2'})
            self.assertEqual(r['answers']['b'], {'question': '2. No icon for now? (b)', 'answer': '2. yes, but only this one'})
            for given in ([f'b={q}/{a}#1'], [f'c={q}/{a}#3'], [f'd={q}/{a}#4'], [f'a={late}/{a}#1'], [f'a={a}/{a}#1'], [f'a={q}/{q}#1'],
                          [f'a={q}/{a}#1', f'b={a}'], [f'b={a}', f'a={q}/{a}#1'], [f'a={q}/{a}#9'], [f'a={a}#1'], [f'a={q}/{a}']):
                with self.assertRaises(ValueError, msg=given):
                    self.make(given, **more)
        self.assertEqual(self.make(['x=52'], answers=[core])['answers'], {})
        for given in (['a=51/52#1'], ['a=51/53#1']):
            with self.assertRaises(ValueError):
                self.make(given, answers=[core] if '53' in given[0] else [])

    def test_a_report_is_of_its_entry_its_commit_and_its_run(self):
        for change in (lambda: self.entry['conversation'].update(id='100:9'), lambda: self.record.update(commit='b' * 40),
                       lambda: self.record.update(catalogue_sha256='d'), lambda: self.wanted.update(commit='unstamped'),
                       lambda: self.wanted.update(commit=COMMIT + '-dirty')):
            self.setUp()
            change()
            with self.assertRaises(ValueError):
                self.make()

    def test_a_store_it_cannot_read_is_an_error_not_no_use(self):
        self.db.execute('DROP TABLE team_tasks')
        with self.assertRaises(sqlite3.OperationalError):
            self.make()


if __name__ == '__main__':
    unittest.main()
