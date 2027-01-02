#!/usr/bin/env python3
"""Gateway client API v1 original operations over HTTP and the owner-local binding.

A synthetic journal stands in for the receiving control socket; the real
owner socket, SQLite journal and idempotency are qualified in
tests/conversation_http_io.py. No model, native process or Telegram is used.
"""
from contextlib import closing
import hashlib
import json
from pathlib import Path
import sqlite3
import sys
import tempfile
import unittest
from unittest.mock import patch
import uuid

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from fastapi.testclient import TestClient
import jsonschema
from dashboard.app import create_app
from dashboard.companion import Grants, permitted
from dashboard.gateway_client import LocalClient as ReExported
from dashboard.gateway_local import LocalClient
from dashboard.home_publisher import Refusal
from dashboard.provider import Provider, ProviderUnavailable

SCHEMA = json.loads((ROOT / 'dashboard/contracts/gateway-client-v1.json').read_text())
BINDING = 'a' * 64
ENTRY = [100, {'chat_id': 100, 'thread_id': 1}, 1, 'entry']
# What the native app calls by its v1 name; the page still has its own route for each.
APP_OPERATIONS = {'topic.list', 'topic.commands', 'changes', 'file.upload', 'voice.submit',
    'speech.read', 'request.list', 'request.read', 'request.receipt', 'request.decide', 'alert.list'}
ORIGINAL_OPERATIONS = {'original.list', 'original.submit', 'original.receipt', 'original.trace', 'original.updates'}

RUNNING_TABLES = '''CREATE TABLE turns(id INTEGER PRIMARY KEY,status TEXT,session_id INTEGER,from_user_id INTEGER,
        execution_generation TEXT,execution_harness TEXT,native_thread_id TEXT);
    CREATE TABLE conversation_entry_generations(session_id INTEGER PRIMARY KEY,generation TEXT);'''


def valid(definition, value):
    jsonschema.validate(value, {**SCHEMA, '$ref': '#/$defs/' + definition})
    return value


class GatewayClientOriginals(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name)
        self.db = self.root / 'state.sqlite'
        with closing(sqlite3.connect(self.db)) as db, db:
            db.executescript('''CREATE TABLE users(tg_user_id INTEGER,allowed INTEGER);
                INSERT INTO users VALUES(100,1),(101,1);
                CREATE TABLE sessions(id INTEGER,chat_id INTEGER,thread_id INTEGER,creator_user_id INTEGER,
                    codex_thread_id TEXT,force_fresh_thread INTEGER,session_title TEXT,busy INTEGER,updated_at TEXT);
                INSERT INTO sessions VALUES(1,100,1,100,'entry',0,'Entry',0,''),(2,100,7,100,'worker',0,'Worker',0,''),
                    (3,100,8,101,'foreign',0,'Foreign',0,'');
                CREATE TABLE turns(id INTEGER PRIMARY KEY,session_id INTEGER,from_user_id INTEGER,started_at TEXT,
                    status TEXT,completed_at TEXT,native_thread_id TEXT,execution_generation TEXT,execution_harness TEXT);
                CREATE TABLE conversation_entry_generations(session_id INTEGER PRIMARY KEY,generation TEXT);
                CREATE TABLE interaction_native_messages(local_turn INTEGER,presentation_input TEXT,text TEXT,
                    native_thread TEXT,native_turn TEXT,item_id TEXT,phase TEXT,observed_at TEXT);
                CREATE TABLE conversation_inputs(id TEXT PRIMARY KEY,human_id INTEGER);
                CREATE TABLE bot_state(key TEXT,value TEXT);''')
        receiver = self.root / 'receiver.toml'
        receiver.write_text(f'''db_path={json.dumps(str(self.db))}
[codex]
binary="MUST-NOT-START-A-NATIVE-PROCESS"
[session_control]
human_id=100
socket_path={json.dumps(str(self.root / 'no-socket'))}
''')
        self.config = {'receiver_config': str(receiver), 'state_dir': str(self.root / 'dashboard'),
                       'origin': 'https://example.test', 'bot_id': 123,
                       'companion': {'enabled': True, 'grants_dir': str(self.root / 'grants')}}
        self.provider = Provider(self.config)
        self.journal, self.submissions = {}, []
        self.journey = patch.object(self.provider, 'presentation', side_effect=self.presentation)
        self.journey.start()
        self.client = TestClient(create_app(self.config, self.provider, lambda raw, bot: int(raw)),
                                 base_url=self.config['origin'])
        login = self.client.post('/api/session', json={'init_data': '100'}, headers={'origin': self.config['origin']})
        self.owner = {'authorization': 'Bearer ' + login.json()['session_token'], 'origin': self.config['origin']}
        self.owner['x-dashboard-csrf'] = self.client.get('/api/interaction/inputs', headers=self.owner).json()['csrf']
        self.local = LocalClient(self.provider)

    def tearDown(self):
        self.client.close()
        self.journey.stop()
        self.provider.close()
        self.temp.cleanup()

    def presentation(self, command):
        """Synthetic owner journal: exact-ID idempotency, no replay."""
        verb, _, argument = command.partition(' ')[2].partition(' ')
        if verb == 'list':
            items = sorted((dict(v) for v in self.journal.values()), key=lambda v: -v['sequence'])
            return {'binding': BINDING, 'entry_binding': ENTRY, 'items': items, 'more': False,
                    'cursor': items[-1]['sequence'] if items else 0, 'newest': len(self.journal)}
        if verb == 'status':
            if argument not in self.journal:
                raise ProviderUnavailable('No retained original')
            return dict(self.journal[argument])
        if verb == 'trace':
            return {'schema': 'telecodex.conversation-trace/v1', 'id': argument, 'entry_binding': ENTRY,
                    'routes': [], 'read_only': True}
        if verb in ('submit', 'submit-human'):
            body = json.loads(argument)
            if body['id'] in self.journal:
                if self.journal[body['id']]['text'] != body['text']:
                    raise ProviderUnavailable('Identity already holds another original')
                return {**self.journal[body['id']], 'new_input': False}
            self.submissions.append((verb, body))
            receipt = {'id': body['id'], 'text': body['text'], 'phase': 'accepted', 'entry_binding': ENTRY,
                       'local_turn': 5, 'sequence': len(self.journal) + 1}
            self.journal[body['id']] = receipt
            with closing(sqlite3.connect(self.db)) as db, db:
                db.execute('INSERT INTO conversation_inputs VALUES(?,100)', (body['id'],))
            return {**receipt, 'new_input': True}
        return {'binding': BINDING, 'items': []}  # Device enrollment reads the owned entry.

    def original(self, text='Synthetic original'):
        return {'binding': BINDING, 'id': str(uuid.uuid4()), 'text': text}

    def device(self, workspace=False):
        grants = Grants(self.config, self.provider)
        output = self.root / ('device-%d.json' % workspace)
        enrolled = grants.enroll('Device', output, 3600)
        if workspace:
            grants.workspace(enrolled['grant_id'], True)
        selected = json.loads(output.read_text())
        return {'authorization': selected['authorization'], 'origin': self.config['origin'],
                'x-dashboard-csrf': selected['csrf']}

    def test_original_list_is_the_interaction_list(self):
        for text in ('First', 'Second'):
            self.assertEqual(self.client.post('/api/gateway/v1/originals', json=self.original(text),
                                              headers=self.owner).status_code, 200)
        for query in ('', '?before=0&direction=before', '?before=2&direction=before', '?before=0&direction=after'):
            legacy = self.client.get('/api/interaction/inputs' + query, headers=self.owner)
            current = self.client.get('/api/gateway/v1/originals' + query, headers=self.owner)
            self.assertEqual((current.status_code, current.json()), (legacy.status_code, legacy.json()))
        self.assertEqual(self.client.get('/api/gateway/v1/originals?direction=sideways', headers=self.owner).status_code, 400)
        # The owner-local list is the same page without the browser's CSRF value.
        self.assertEqual(self.local.list(), {k: v for k, v in legacy.json().items() if k != 'csrf'})
        self.assertEqual([i['text'] for i in self.local.list()['items']], ['Second', 'First'])

    def test_a_saved_recording_is_transcribed_again_once_for_the_failure_seen(self):
        ident,sha,binding=str(uuid.uuid4()),'c'*64,'b'*64
        commands,gateway=[],{'voice_again':'v1'}
        def presentation(command):
            commands.append(command)
            if command=='input voice capabilities':return dict(gateway)
            return {'id':ident,'phase':'preparing','voice':{'audio_sha256':sha},'voice_again':{'offered':False,'why_not':'preparing','asked':3,'failure':None}}
        self.journey.stop();self.journey=patch.object(self.provider,'presentation',side_effect=presentation);self.journey.start()
        route='/api/interaction/inputs/'+ident+'/voice-again'
        body={'binding':binding,'audio_sha256':sha,'asked':2}
        self.assertEqual(self.client.post(route,json=body,headers={**self.owner,'x-dashboard-csrf':'wrong'}).status_code,403)
        for wrong in [{},{**body,'asked':-1},{**body,'asked':True},{**body,'asked':'2'},{**body,'audio_sha256':'c'},{**body,'again':False}]:
            self.assertEqual(self.client.post(route,json=wrong,headers=self.owner).status_code,400,wrong)
        self.assertEqual(commands,[])
        response=self.client.post(route,json=body,headers=self.owner)
        self.assertEqual(response.status_code,200,response.text)
        self.assertEqual(response.json()['voice_again']['asked'],3)
        name,sent=commands[1].split('{',1)
        self.assertEqual((commands[0],name),('input voice capabilities','input voice recover '))
        self.assertEqual(json.loads('{'+sent),{**body,'id':ident,'again':True})
        # A Gateway that does not know it would read the request as an ordinary recovery.
        gateway.clear();commands.clear()
        self.assertEqual(self.client.post(route,json=body,headers=self.owner).status_code,409)
        self.assertEqual(commands,['input voice capabilities'])

    def test_trace_and_updates_routes(self):
        body = self.original()
        self.client.post('/api/gateway/v1/originals', json=body, headers=self.owner)
        trace = self.client.get('/api/gateway/v1/originals/' + body['id'] + '/trace', headers=self.owner)
        self.assertEqual(trace.json(), self.client.get('/api/interaction/inputs/' + body['id'] + '/trace',
                                                       headers=self.owner).json())
        self.assertEqual(trace.json(), self.local.trace(body['id']))
        with closing(sqlite3.connect(self.db)) as db, db:
            db.execute("INSERT INTO turns(id,session_id,from_user_id,started_at,status,native_thread_id) VALUES(5,1,100,'','running','entry')")
            rows = [(5, body['id'], 'Progress %d' % n, 'entry', 'nt', 'item-%d' % n, 'commentary', 't%d' % n)
                    for n in range(9)]
            rows += [(5, body['id'], 'Final', 'entry', 'nt', 'final', 'final_answer', 't9'),
                     (5, body['id'], 'Hidden reasoning', 'entry', 'nt', 'r', 'reasoning', 't10'),
                     (5, str(uuid.uuid4()), 'Another original', 'entry', 'nt', 'o', None, 't11'),
                     (5, body['id'], 'Other thread', 'worker', 'nt', 'w', None, 't12')]
            db.executemany('INSERT INTO interaction_native_messages VALUES(?,?,?,?,?,?,?,?)', rows)
        response = self.client.get('/api/gateway/v1/originals/' + body['id'] + '/updates', headers=self.owner)
        self.assertEqual(response.status_code, 200, response.text)
        updates = valid('originalUpdates', response.json())
        self.assertEqual(updates['turn'], {'status': 'running', 'completed_at': None})
        # The newest eight associated items, oldest first; nothing from another original or thread.
        self.assertEqual([i['text'] for i in updates['items']], ['Progress %d' % n for n in range(2, 9)] + ['Final'])
        self.assertEqual(updates['items'][-1], {'source': 'native:10', 'text': 'Final', 'native_thread': 'entry',
                                                'native_turn': 'nt', 'item': 'final', 'phase': 'final_answer',
                                                'observed_at': 't9'})
        self.assertEqual(updates, self.local.updates(body['id'], ENTRY, 5))
        # A receipt naming another session or no local turn yields no items.
        self.assertEqual(self.local.updates(body['id'], [100, {}, 2, 'worker'], 5)['items'], [])
        self.assertEqual(self.local.updates(body['id'], ENTRY, None),
                         {'schema': 'daimon.gateway-original-updates/v1', 'original': body['id'], 'turn': None, 'items': []})
        with self.assertRaises(ValueError):
            self.local.updates('not-an-original', ENTRY, 5)
        missing = self.client.get('/api/gateway/v1/originals/' + str(uuid.uuid4()) + '/updates', headers=self.owner)
        self.assertEqual(missing.status_code, 503)

    def test_descriptor_and_authorization(self):
        owner = valid('descriptor', self.client.get('/api/gateway/v1', headers=self.owner).json())
        self.assertEqual(set(owner['operations']), {'topic.history', 'topic.events', 'stream.events', 'event.text', 'file.read'} | APP_OPERATIONS | ORIGINAL_OPERATIONS)
        self.assertEqual(owner['operations']['original.updates'],
                         {'method': 'GET', 'path': '/api/gateway/v1/originals/{original}/updates'})
        device = self.device()
        limited = valid('descriptor', self.client.get('/api/gateway/v1', headers=device).json())
        self.assertEqual(limited['client'], {'kind': 'device'})
        self.assertEqual(set(limited['operations']), ORIGINAL_OPERATIONS | (APP_OPERATIONS - {'topic.list', 'request.decide', 'alert.list'}) | {'stream.events', 'event.text'})
        body = self.original()
        self.assertEqual(self.client.post('/api/gateway/v1/originals', json=body, headers=device).status_code, 200)
        self.assertEqual(self.submissions[-1][0], 'submit')  # A device never gets private host access.
        for path in ('', '/' + body['id'], '/' + body['id'] + '/trace', '/' + body['id'] + '/updates'):
            self.assertEqual(self.client.get('/api/gateway/v1/originals' + path, headers=device).status_code, 200, path)
            self.assertEqual(self.client.get('/api/gateway/v1/originals' + path).status_code, 401, path)
        # A Telegram observation's trace keeps its existing device permission.
        self.assertEqual(self.client.get('/api/gateway/v1/originals/telegram%3A12/trace', headers=device).status_code,
                         self.client.get('/api/interaction/inputs/telegram%3A12/trace', headers=device).status_code)
        self.assertEqual(self.client.get('/api/gateway/v1').status_code, 401)
        self.assertEqual(self.client.get('/api/gateway/v2', headers=self.owner).status_code, 404)
        self.assertEqual(self.client.get('/api/gateway/v2/originals', headers=self.owner).status_code, 404)
        # Each v1 original route has exactly its interaction route's permission.
        sample = '/' + str(uuid.uuid4())
        for scope in ('interaction_only', 'monitor_readonly'):
            for method, current, legacy in (('GET', '', ''), ('POST', '', ''), ('GET', sample, sample),
                                            ('GET', sample + '/trace', sample + '/trace'),
                                            ('GET', sample + '/updates', sample), ('POST', sample + '/updates', sample),
                                            ('GET', '/telegram:12/trace', '/telegram:12/trace')):
                self.assertEqual(permitted(method, '/api/gateway/v1/originals' + current, scope),
                                 permitted(method, '/api/interaction/inputs' + legacy, scope), (scope, method, current))
        self.assertFalse(permitted('POST', '/api/gateway/v1/originals', 'monitor_readonly'))
        # stream.events reads with exactly original.list's permission and never writes.
        for scope in ('interaction_only', 'monitor_readonly'):
            self.assertEqual(permitted('GET', '/api/gateway/v1/stream', scope),
                             permitted('GET', '/api/interaction/inputs', scope), scope)
            self.assertFalse(permitted('POST', '/api/gateway/v1/stream', scope))
            self.assertEqual(permitted('GET', '/api/gateway/v1/stream/7/text', scope),
                             permitted('GET', '/api/gateway/v1/stream', scope), scope)
            for allowed in (False, True):  # A file: also the permission of the daimon's files.
                self.assertEqual(permitted('GET', '/api/gateway/v1/stream/7/files/' + 'a' * 64, scope, allowed),
                                 scope == 'interaction_only' and allowed, scope)
        self.assertEqual(self.client.get('/api/gateway/v1/stream', headers=device).status_code, 503)  # No stream yet.
        self.assertEqual(self.client.get('/api/gateway/v1/stream').status_code, 401)

    def test_local_client_submit_receipt_lookup(self):
        self.assertIs(ReExported, LocalClient)
        self.assertIn('original.updates', LocalClient.OPERATIONS)
        body = self.original('Owner-local original')
        self.assertIsNone(self.local.lookup(body['id']))
        first = self.local.submit(body)
        retry = self.local.submit(dict(body))
        self.assertTrue(first['new_input'])
        self.assertEqual({**retry, 'new_input': True}, first)
        self.assertEqual(self.submissions, [('submit', body)])  # One original; the default is the ordinary writer.
        owner_body = self.original('Owner session original')
        self.local.submit(owner_body, private_host_access=True)
        self.assertEqual(self.submissions[-1], ('submit-human', owner_body))
        self.submissions.pop()
        # The same original over HTTP is the same receipt and still one original.
        over_http = self.client.post('/api/gateway/v1/originals', json=body, headers=self.owner).json()
        self.assertEqual(over_http, retry)
        self.assertEqual(len(self.submissions), 1)
        receipt = self.client.get('/api/gateway/v1/originals/' + body['id'], headers=self.owner).json()
        self.assertEqual(self.local.receipt(body['id']), receipt)
        self.assertEqual(self.local.lookup(body['id']), receipt)
        foreign = str(uuid.uuid4())
        with closing(sqlite3.connect(self.db)) as db, db:
            db.execute('INSERT INTO conversation_inputs VALUES(?,101)', (foreign,))
        with self.assertRaises(Refusal) as refused:
            self.local.lookup(foreign)
        self.assertEqual((refused.exception.status, refused.exception.reason), (409, 'original_foreign'))
        with self.assertRaises(ValueError):
            self.local.lookup('not-an-original')
        with self.assertRaises(ProviderUnavailable):
            self.local.submit({**body, 'text': 'Replacement'})
        self.assertEqual(len(self.submissions), 1)

    def test_web_adapter_routes_are_the_descriptor_routes(self):
        import shutil
        import subprocess
        from dashboard.gateway_client import OPERATIONS
        node = shutil.which('node')
        if node is None:
            self.skipTest('node is required for the web adapter')
        script = ("const c=require(process.argv[1]);const id='0123abcd-0000-4000-8000-000000000000';"
                  "console.log(JSON.stringify({routes:c.routes,frozen:Object.isFrozen(c)&&Object.isFrozen(c.routes),"
                  "list:c.list(),page:c.list({before:3,direction:'after',draft:true}),submit:c.submit(),"
                  "receipt:c.receipt(id),trace:c.trace(id),updates:c.updates(id),telegram:c.trace('telegram:7'),"
                  "stream:c.stream(),streamAfter:c.stream(42),streamBefore:c.streamBefore(42),newest:c.streamBefore(0),text:c.text(7),file:c.file(7,'ab')}))")
        value = json.loads(subprocess.run([node, '-e', script, str(ROOT / 'dashboard/web/gateway-client.js')],
                                          capture_output=True, text=True, check=True, timeout=20).stdout)
        self.assertTrue(value['frozen'])
        self.assertEqual({name: [method, '/api/' + path] for name, (method, path) in value['routes'].items()},
                         {name: [method, path] for name, (method, path, _) in OPERATIONS.items()
                          if name not in APP_OPERATIONS})
        ident = '0123abcd-0000-4000-8000-000000000000'
        self.assertEqual([value[k] for k in ('list', 'page', 'submit', 'receipt', 'trace', 'updates', 'telegram')], [
            'gateway/v1/originals', 'gateway/v1/originals?before=3&direction=after&draft=text', 'gateway/v1/originals',
            'gateway/v1/originals/' + ident, 'gateway/v1/originals/' + ident + '/trace',
            'gateway/v1/originals/' + ident + '/updates', 'gateway/v1/originals/telegram%3A7/trace'])
        self.assertEqual([value['stream'], value['streamAfter']], ['gateway/v1/stream', 'gateway/v1/stream?after=42'])
        self.assertEqual([value['streamBefore'], value['newest']], ['gateway/v1/stream?before=42', 'gateway/v1/stream?before=0'])
        self.assertEqual([value['text'], value['file']], ['gateway/v1/stream/7/text', 'gateway/v1/stream/7/files/ab'])

    def test_carried_is_the_gateways_own_rule(self):
        # The provider copies Store::late_context_status for a whole page. Its
        # rule, as written there: a change there must be made here too.
        rule = (ROOT / 'src/store/late_originals.rs').read_text()
        rule = rule[rule.index('fn late_context_status'):]
        self.assertIn('receipt["packet_incorporated"] = json!(phase == "accepted" || accepted == Some(true));', rule)
        self.assertIn("SELECT phase,json_extract(doc,'$.native_input_accepted') FROM interaction_instructions WHERE id=?1", rule)
        self.assertIn('[receipt["instruction"].as_str()]', rule)
        phases = ('queued', 'submitting', 'steering', 'retained_unsent', 'accepted', 'uncertain', 'rejected', 'cancelled')
        rows, expected = [], {}
        for phase in phases:
            for accepted in (None, False, True):
                packet, late = str(uuid.uuid4()), str(uuid.uuid4())
                rows += [(packet, phase, json.dumps({'human_id': 100} | ({} if accepted is None else {'native_input_accepted': accepted}))),
                         (late, 'retained_unsent', json.dumps({'human_id': 100, 'late_context': {'instruction': packet}}))]
                expected[late] = phase == 'accepted' or accepted is True
        for receipt in ({'instruction': str(uuid.uuid4())}, {'moved_to': '100:8'}, None):  # No packet, or none it names.
            late = str(uuid.uuid4())
            rows.append((late, 'retained_unsent', json.dumps({'human_id': 100, 'late_context': receipt})))
            expected[late] = False
        with closing(sqlite3.connect(':memory:')) as db:
            db.execute('CREATE TABLE interaction_instructions(id TEXT PRIMARY KEY,phase TEXT,doc TEXT,session_id INTEGER DEFAULT 2)')
            db.executescript(RUNNING_TABLES)
            db.executemany('INSERT INTO interaction_instructions(id,phase,doc) VALUES(?,?,?)', rows)
            told = self.provider.instructions_now(expected, db)
        self.assertEqual({ident: now['status'] == 'carried' for ident, now in told.items()}, expected)

    def test_one_word_says_where_an_instruction_stands(self):
        words = json.loads((ROOT / 'dashboard/contracts/gateway-client-v1.json').read_text())['$defs']['instructionStatus']['enum']
        phases = ('queued', 'submitting', 'steering', 'retained_unsent', 'accepted', 'uncertain', 'rejected', 'cancelled')
        self.assertEqual(words, ['taken', 'carried', 'received', *phases])
        page = (ROOT / 'dashboard/web/gateway-client.js').read_text()
        listed = page[page.index('STATUSES = Object.freeze(['):]
        self.assertEqual(json.loads(listed[listed.index('['):listed.index(']') + 1]), words)
        own = {'session_id': 2, 'from_user_id': 100, 'execution_generation': 'g', 'execution_harness': 'claude', 'native_thread_id': 'n'}
        foreign = (('session_id', 3), ('from_user_id', 101), ('execution_generation', 'h'),
                   ('execution_harness', 'muse'), ('native_thread_id', 'm'))
        rows, expected, packet = [], {}, str(uuid.uuid4())
        for phase in phases:
            for core in (None, {'journal': 'j'}):
                for late in (None, {'instruction': packet}):
                    for accepted in (None, True):
                        for turn in (None, *range(1, 8)):  # None, running, completed, and not its own.
                            ident = str(uuid.uuid4())
                            rows.append((ident, phase, json.dumps({key: value for key, value in (
                                ('human_id', 100), ('new_core_journal', core), ('late_context', late),
                                ('native_input_accepted', accepted), ('local_turn', turn), ('native_thread', 'n'),
                                ('target_execution', {'harness': 'claude'})) if value is not None})))
                            expected[ident] = {'local_turn': turn, 'status': 'taken' if core else 'carried' if late
                                               else 'received' if (phase, accepted, turn) == ('submitting', True, 1) else phase}
        with closing(sqlite3.connect(':memory:')) as db:
            db.execute('CREATE TABLE interaction_instructions(id TEXT PRIMARY KEY,phase TEXT,doc TEXT,session_id INTEGER DEFAULT 2)')
            db.executescript(RUNNING_TABLES)
            db.executemany('INSERT INTO turns VALUES(?,?,?,?,?,?,?)', (
                (1, 'running', *own.values()), (2, 'completed', *own.values()),
                # A running turn that is not its own in one of the five.
                *((n, 'running', *{**own, key: value}.values()) for n, (key, value) in enumerate(foreign, 3))))
            db.execute("INSERT INTO conversation_entry_generations VALUES(2,'g'),(3,'g')")
            db.executemany('INSERT INTO interaction_instructions(id,phase,doc) VALUES(?,?,?)', [*rows, (packet, 'accepted', '{"human_id":100}')])
            told = self.provider.instructions_now(expected, db)
        self.assertEqual(told, expected)

    def test_a_session_was_last_active_when_its_latest_shown_message_was_written(self):
        page = (ROOT / 'dashboard/web/integrator-stream.js').read_text()
        listed = page[page.index('const HANDOFFS = new Set(') + len('const HANDOFFS = new Set('):]
        self.assertEqual({*json.loads(listed[:listed.index(')')]), 'handoff_acknowledgement'}, set(self.provider.SHOWN_HANDOFFS))
        at = '2026-12-07T{:02}:00:00.000Z'.format
        shown = [  # session: what the page shows, then later rows that it does not show.
            (2, 'original', 'core_originals', at(9), 'Question', {'role': 'human'}),
            (2, 'reply', 'core_deliveries', at(11), 'Answer', {'kind': 'answer'}),
            (2, 'reply', 'core_deliveries', at(8), 'Settled late', {'kind': 'answer'}),
            (2, 'status', 'core_turns', at(12), None, {'status': 'completed'}),
            (2, 'original', 'interaction_sources', at(13), 'A goal round', {'role': 'authored'}),
            (2, 'reply', 'interaction_native_messages', at(14), 'Internal', {'internal': 1}),
            (2, 'reply', 'core_deliveries', at(15), ' ', {'kind': 'answer'}),
            (2, 'status', 'topic_publications', at(16), 'Running', {'kind': 'handoff_running'}),
            (14, 'original', 'core_originals', at(11), '', {'role': 'human', 'files': [{'name': 'a photo'}]}),  # Only a file.
            *((10 + n, 'status', 'topic_publications', at(11), 'A request', {'kind': kind})
              for n, kind in enumerate(self.provider.SHOWN_HANDOFFS)),
            (3, 'original', 'interaction_sources', at(9), 'A goal round', {'role': 'authored'})]
        with closing(sqlite3.connect(self.db)) as db, db:
            self.assertEqual(self.provider.stream_activity(db, [2]), {}, 'A Gateway without the stream')
            db.execute("""CREATE TABLE integrator_stream(seq INTEGER PRIMARY KEY,human_id INTEGER,session_id INTEGER,
                kind TEXT,source TEXT,at TEXT,text TEXT,doc TEXT)""")
            db.executemany('INSERT INTO integrator_stream(human_id,session_id,kind,source,at,text,doc) VALUES(?,?,?,?,?,?,?)', [
                *((100, *row[:-1], json.dumps(row[-1])) for row in shown),
                (101, 1, 'original', 'core_originals', at(12), 'Another person', '{"role":"human"}')])
            told = self.provider.stream_activity(db, [1, 2, 3, *range(10, 15)])
        self.assertEqual(told, dict.fromkeys((2, 10, 11, 12, 13, 14), 1796641200.0))

    def test_an_original_names_its_route_and_every_retry(self):
        named = {name: str(uuid.uuid4()) for name in ('route', 'one', 'two')}
        with closing(sqlite3.connect(self.db)) as db, db:
            db.execute('CREATE TABLE interaction_instructions(id TEXT PRIMARY KEY,phase TEXT,doc TEXT,session_id INTEGER)')
            db.executemany('INSERT INTO interaction_instructions(id,phase,doc) VALUES(?,?,?)', [
                (named['route'], 'accepted', '{"human_id":100}'), (named['one'], 'retained_unsent', '{"human_id":100}'),
                (named['two'], 'retained_unsent', json.dumps({'human_id': 100, 'late_context': {'instruction': named['route']}}))])
        told = self.provider.input_instructions(
            {'routing': None, 'recoveries': [{'instruction': named['one']}, {'instruction': named['two']}]},
            {'routing': {'instruction': named['route']}}, {'recoveries': None})
        self.assertEqual({ident: now['status'] for ident, now in told.items()},
                         {named['route']: 'accepted', named['one']: 'retained_unsent', named['two']: 'carried'})

    def test_a_telegram_message_names_the_instruction_of_its_own_topic(self):
        own, routed, other = (str(uuid.uuid4()) for _ in range(3))
        with closing(sqlite3.connect(self.db)) as db, db:
            db.executescript('''CREATE TABLE interaction_instructions(id TEXT PRIMARY KEY,input_id TEXT,session_id INTEGER,phase TEXT,doc TEXT);
                CREATE TABLE interaction_sources(id TEXT PRIMARY KEY,human_id INTEGER,channel TEXT,update_id INTEGER,
                    origin_chat INTEGER,origin_thread INTEGER);
                INSERT INTO interaction_sources VALUES('in-7',100,'telegram:9',7,100,7),('in-8',101,'telegram:9',8,100,7);''')
            db.executemany('INSERT INTO interaction_instructions VALUES(?,?,?,?,?)', [
                (own, 'in-7', 2, 'cancelled', '{"human_id":100,"new_core_journal":{"journal":"j"}}'),
                (routed, 'in-7', 1, 'accepted', '{"human_id":100}'), (other, 'in-8', 2, 'queued', '{"human_id":101}')])
        page = {'items': [{'id': 'telegram:7', 'sequence': 7, 'portable_phase': 'cancelled'},
                          {'id': 'telegram:8', 'sequence': 8, 'portable_phase': 'queued'},
                          {'id': 'telegram:9', 'sequence': 9, 'portable_phase': None}]}
        with patch.object(self.provider, 'presentation', side_effect=lambda command: json.loads(json.dumps(page))):
            told = self.provider.conversation_telegram_inputs()
        self.assertEqual([item.get('instruction') for item in told['items']], [own, None, None])
        self.assertEqual(told['instructions'], {own: {'status': 'taken', 'local_turn': None}})

    def test_stream_events_reads_only_the_owner_stream_in_order(self):
        # A synthetic stream as Gateway's triggers record it (one table, one writer).
        with closing(sqlite3.connect(self.db)) as db, db:
            db.executescript('''CREATE TABLE integrator_stream(seq INTEGER PRIMARY KEY AUTOINCREMENT,
                human_id INTEGER NOT NULL,session_id INTEGER,kind TEXT NOT NULL,source TEXT NOT NULL,
                source_key TEXT NOT NULL,at TEXT NOT NULL,text TEXT,doc TEXT,UNIQUE(source,source_key,kind));''')
            rows = [(100, 2, 'original', 'interaction_sources', 'in-1', '2026-12-07T10:00:00.000Z', 'Topic original',
                     '{"channel":"telegram:9","role":"human","input_id":"in-1"}'),
                    (101, 3, 'original', 'interaction_sources', 'foreign', '2026-12-07T10:00:01.000Z', 'Foreign', '{}'),
                    (100, 1, 'original', 'conversation_inputs', 'web-1', '2026-12-07T10:00:02.000Z', 'Web original',
                     '{"channel":"conversation","role":"human","input_id":"web-1"}'),
                    (100, 2, 'status', 'interaction_instructions', 'i-1:accepted', '2026-12-07T10:00:03.000Z', None,
                     '{"input_id":"in-1","local_turn":5}'),
                    (100, 2, 'reply', 'interaction_native_messages', 'n:t:f', '2026-12-07T10:00:04.000Z', 'Topic reply',
                     '{"local_turn":5}'),
                    (100, 99, 'status', 'turns', '9:completed', '2026-12-07T10:00:05.000Z', None, 'not json')]
            db.execute('CREATE TABLE interaction_instructions(id TEXT PRIMARY KEY,phase TEXT,doc TEXT,session_id INTEGER)')
            named = {name: str(uuid.uuid4()) for name in ('crossed', 'withdrawn', 'back', 'held', 'foreign',
                                                          'carried', 'taken', 'left', 'packet', 'given', 'kept')}
            db.executemany('INSERT INTO interaction_instructions(id,phase,doc) VALUES(?,?,?)', [
                (named['crossed'], 'cancelled', '{"human_id":100,"new_core_journal":{"journal":"j"}}'),
                (named['withdrawn'], 'cancelled', '{"human_id":100}'), (named['back'], 'queued', '{"human_id":100}'),
                (named['held'], 'accepted', '{"human_id":100,"local_turn":22}'), (named['foreign'], 'queued', '{"human_id":101}'),
                # Never sent themselves: their packets were accepted, natively taken in, and not.
                *((named[name], 'retained_unsent', json.dumps({'human_id': 100, 'late_context': {'instruction': named[packet]}}))
                  for name, packet in (('carried', 'packet'), ('taken', 'given'), ('left', 'kept'))),
                (named['packet'], 'accepted', '{"human_id":100}'),
                (named['given'], 'uncertain', '{"human_id":100,"native_input_accepted":true}'),
                (named['kept'], 'retained_unsent', '{"human_id":100}')])
            db.executemany('INSERT INTO integrator_stream(human_id,session_id,kind,source,source_key,at,text,doc) '
                           'VALUES(?,?,?,?,?,?,?,?)', rows)
        topics = {row['id']: self.provider.identity(row) for row in self.provider.bindings()}
        page = valid('streamPage', self.client.get('/api/gateway/v1/stream', headers=self.owner).json())
        self.assertEqual([(i['seq'], i['kind'], i['text']) for i in page['items']],
                         [(1, 'original', 'Topic original'), (3, 'original', 'Web original'), (4, 'status', None),
                          (5, 'reply', 'Topic reply'), (6, 'status', None)])
        self.assertEqual([i['topic'] for i in page['items']], [topics[2], topics[1], topics[2], topics[2], None])
        self.assertEqual(page['items'][2]['doc'], {'input_id': 'in-1', 'local_turn': 5})
        self.assertIsNone(page['items'][4]['doc'])
        self.assertEqual((page['after'], page['more']), (6, False))
        self.assertEqual(self.local.stream(), page)
        with closing(sqlite3.connect(self.db)) as db, db:
            db.executemany('''INSERT INTO integrator_stream(human_id,session_id,kind,source,source_key,at,doc)
                VALUES(100,2,'status','interaction_instructions',?,'2026-12-07T10:00:06.000Z',?)''',
                [(named[name] + ':' + phase, json.dumps({'instruction': named[name], 'phase': phase}))
                 for name, phase in (('crossed', 'cancelled'), ('withdrawn', 'cancelled'), ('back', 'cancelled'),
                                     ('withdrawn', 'retained_unsent'), ('held', 'retained_unsent'))])
        # The history stays as recorded; the instruction says where it stands.
        stands = {named['crossed']: {'status': 'taken', 'local_turn': None},
                  named['withdrawn']: {'status': 'cancelled', 'local_turn': None},
                  named['back']: {'status': 'queued', 'local_turn': None},
                  named['held']: {'status': 'accepted', 'local_turn': 22}}
        told = valid('streamPage', self.client.get('/api/gateway/v1/stream?after=6', headers=self.owner).json())
        self.assertEqual(told['instructions'], stands)
        self.assertEqual([set(item['doc']) for item in told['items']], [{'instruction', 'phase'}] * 5)
        asked = '/api/gateway/v1/stream?instructions='
        late = self.provider.instructions_now(named[name] for name in ('carried', 'taken', 'left', 'held'))
        self.assertEqual({name: late[named[name]]['status'] for name in ('carried', 'taken', 'left', 'held')},
                         {'carried': 'carried', 'taken': 'carried', 'left': 'retained_unsent', 'held': 'accepted'})
        alone = valid('streamInstructions', self.client.get(asked + ','.join([*stands, named['foreign']]), headers=self.owner).json())
        self.assertEqual(alone, {'schema': 'daimon.gateway-stream/v1', 'instructions': stands})
        self.assertEqual(self.client.get(asked + named['back']).status_code, 401)
        for refused in ('', 'x', named['back'] + ',', ','.join([named['back']] * 129), named['back'] + '&after=1',
                        named['back'] + '&before=0'):
            self.assertEqual(self.client.get(asked + refused, headers=self.owner).status_code, 400, refused[:60])
        # The input page, one input and its trace tell it with the same words.
        route = {'instruction': named['crossed'], 'phase': 'cancelled'}
        ident = '00000000-0000-4000-8000-000000000001'
        page = {'items': [{'routing': route}, {}], 'entry_binding': None, 'binding': None}
        only = {named['crossed']: stands[named['crossed']]}
        for answer, read in ((page, self.provider.conversation_inputs),
                             ({'routing': route}, lambda: self.provider.conversation_input_status(ident)),
                             ({'routes': [route]}, lambda: self.provider.conversation_input_trace(ident))):
            with patch.object(self.provider, 'presentation', return_value=answer), \
                    patch.object(self.provider, 'retire_voice_capture'):
                self.assertEqual(read()['instructions'], only)
        with closing(sqlite3.connect(self.db)) as db, db:
            db.execute('DELETE FROM integrator_stream WHERE seq>6')
        after = self.client.get('/api/gateway/v1/stream?after=3', headers=self.owner).json()
        self.assertEqual([i['seq'] for i in after['items']], [4, 5, 6])
        self.assertEqual(self.local.stream(6), {'schema': 'daimon.gateway-stream/v1', 'items': [], 'instructions': {}, 'after': 6, 'more': False})
        with patch.object(self.provider, 'STREAM_PAGE', 2):
            with closing(self.provider.stream_look()) as look:
                self.assertEqual(look()[1], self.provider.integrator_stream(0, 2, before=0)['after'])
            first = self.provider.integrator_stream(0, 2)
        self.assertEqual(([i['seq'] for i in first['items']], first['after'], first['more']), ([1, 3], 3, True))
        # Additive: the latest page before a sequence (0: newest), oldest first.
        newest = valid('streamPage', self.client.get('/api/gateway/v1/stream?before=0', headers=self.owner).json())
        self.assertEqual(([i['seq'] for i in newest['items']], newest['before'], newest['earlier'], newest['after'], newest['more']),
                         ([1, 3, 4, 5, 6], 1, False, 6, False))
        self.assertEqual(self.local.stream(before=0), newest)
        with patch.object(self.provider, 'STREAM_PAGE', 2):
            latest = self.provider.integrator_stream(0, 2, before=0)
            earlier = self.provider.integrator_stream(0, 2, before=latest['before'])
            first = self.provider.integrator_stream(0, 2, before=earlier['before'])
        self.assertEqual([([i['seq'] for i in p['items']], p['before'], p['earlier'], p['after'], p['more']) for p in (latest, earlier, first)],
                         [([5, 6], 5, True, 6, False), ([3, 4], 3, True, 4, True), ([1], 1, False, 1, True)])
        # Additive: before, only the events of one of the owner's topics.
        only = lambda before: self.client.get(f'/api/gateway/v1/stream?before={before}&topic={topics[2]}', headers=self.owner)
        one = valid('streamPage', only(0).json())
        self.assertEqual(([i['seq'] for i in one['items']], one['topic'], one['before'], one['earlier']), ([1, 4, 5], topics[2], 1, False))
        self.assertEqual(self.local.stream(before=0, topic=topics[2]), one)
        self.assertEqual(one['items'], [i for i in newest['items'] if i['topic'] == topics[2]])
        with patch.object(self.provider, 'STREAM_PAGE', 2):
            late = self.provider.integrator_stream(0, 2, before=0, topic=topics[2])
            early = self.provider.integrator_stream(0, 2, before=late['before'], topic=topics[2])
        self.assertEqual([([i['seq'] for i in p['items']], p['before'], p['earlier']) for p in (late, early)], [([4, 5], 4, True), ([1], 1, False)])
        self.assertNotIn('topic', newest)
        for refused in ('before=0&topic=' + 'f' * 24, 'before=0&topic=', 'topic=' + topics[2], 'after=1&topic=' + topics[2],
                        f'instructions={named["back"]}&topic={topics[2]}'):
            self.assertEqual(self.client.get('/api/gateway/v1/stream?' + refused, headers=self.owner).status_code, 400, refused)
        self.assertEqual(self.client.get('/api/gateway/v1/stream?before=3&after=1', headers=self.owner).status_code, 400)
        self.assertEqual(self.client.get('/api/gateway/v1/stream?before=-1', headers=self.owner).status_code, 400)
        self.assertEqual(self.client.get('/api/gateway/v1/stream?after=-1', headers=self.owner).status_code, 400)
        self.assertEqual(self.client.get('/api/gateway/v1/stream?after=x', headers=self.owner).status_code, 422)
        self.assertEqual(self.client.get('/api/gateway/v1/stream', headers=self.device()).status_code, 200)
        self.assertIn('stream.events', LocalClient.OPERATIONS)

    def test_the_whole_text_and_the_files_of_an_event(self):
        long, echo, body = 'ñandú ' * 1000, '#Topic: ' * 500 + 'FINAL', b'bytes'
        sha = hashlib.sha256(body).hexdigest()
        files = [{'name': 'plano ñ.pdf', 'media_type': 'application/pdf', 'bytes': len(body), 'sha256': sha}]
        cut = {'cut': True, 'chars': len(long)}
        rows = [(100, 'core_deliveries', '100/100:7/d-1', long[:4000], cut), (101, 'core_deliveries', '101/100:8/d-1', long[:4000], cut),
                (100, 'core_deliveries', '100/100:7/d-2', long[:4000], cut), (100, 'core_deliveries', '100/100:7/d-3', long[:4000], cut),
                (100, 'core_deliveries', '100/100:7/d-4', 'plano ñ.pdf', {'files': files}),
                (101, 'core_deliveries', '101/100:8/d-4', 'plano ñ.pdf', {'files': files})]
        with closing(sqlite3.connect(self.db)) as db, db:
            db.executescript('''CREATE TABLE integrator_stream(seq INTEGER PRIMARY KEY AUTOINCREMENT,human_id INTEGER,
                session_id INTEGER,kind TEXT,source TEXT,source_key TEXT,at TEXT,text TEXT,doc TEXT);
                CREATE TABLE audit_log(action TEXT,details_json TEXT);''')
            db.executemany("INSERT INTO integrator_stream(human_id,session_id,kind,source,source_key,at,text,doc) VALUES(?,2,'reply',?,?,'t',?,?)",
                           [(*row[:4], json.dumps(row[4])) for row in rows])
        def text(seq, who=self.owner):
            return self.client.get(f'/api/gateway/v1/stream/{seq}/text', headers=who)
        def read(seq, digest=sha, who=self.owner):
            return self.client.get(f'/api/gateway/v1/stream/{seq}/files/{digest}', headers=who)
        # No release wrote the whole text in this store yet.
        self.assertEqual((text(1).status_code, text(5).json()['text']), (410, 'plano ñ.pdf'))
        with closing(sqlite3.connect(self.db)) as db, db:
            db.execute('ALTER TABLE integrator_stream ADD COLUMN whole TEXT')
            db.execute('UPDATE integrator_stream SET whole=? WHERE seq<3', (long,))
            # What the Gateway shows of an answer asked in the app has more around it: never read for it.
            db.execute('UPDATE integrator_stream SET text=?,doc=? WHERE seq IN (3,4)', (echo[:4000], json.dumps({'cut': True, 'chars': len(echo)})))
            db.execute('UPDATE integrator_stream SET whole=? WHERE seq=3', (echo,))
            db.executemany("INSERT INTO interaction_native_messages(item_id,text) VALUES(?,?)",
                           [(f'newcore:100:7:d-{n}', '#Topic: ' + echo) for n in (2, 3)])
        device = self.device()
        for seq, whole in ((1, long), (3, echo)):
            self.assertEqual(valid('eventText', text(seq, device).json()), {'schema': 'daimon.gateway-stream/v1', 'seq': seq, 'text': whole})
        self.assertEqual(text(4).status_code, 410)
        self.assertEqual(self.local.text(1)['text'], long)
        page = valid('streamPage', self.client.get('/api/gateway/v1/stream', headers=self.owner).json())['items']
        self.assertEqual((page[0]['text'], page[0]['doc'], 'whole' in page[0]), (long, {'chars': len(long)}, False))
        # One whose whole text is not here yet says that it is cut.
        self.assertEqual([(len(item['text']), item['doc']['cut']) for item in page if item['seq'] == 4], [(4000, True)])
        with closing(sqlite3.connect(self.db)) as db, db:  # Of an earlier release, and the start is all there is.
            db.execute('UPDATE integrator_stream SET doc=? WHERE seq=4', (json.dumps({'only_start': True}),))
        page = valid('streamPage', self.client.get('/api/gateway/v1/stream', headers=self.owner).json())['items']
        self.assertEqual([(len(item['text']), item['text'][-1]) for item in page if item['seq'] == 4], [(3999, '…')])
        self.assertEqual(text(4).status_code, 410)
        self.assertEqual([text(seq).status_code for seq in (2, 99, 0)], [404] * 3)  # Another person's, and none.
        self.assertEqual(self.client.get('/api/gateway/v1/stream/1/text').status_code, 401)
        # A file: kept beside the store of the engine flag, for a time.
        store = self.root / 'flag.sqlite'
        self.provider.receiver['engine_flag'] = {'store': str(store)}
        self.assertEqual(read(5).status_code, 410)
        kept = Path(str(store) + '.files')
        kept.mkdir(mode=0o700)
        (kept / sha).write_bytes(body)
        (kept / sha).chmod(0o600)
        got = read(5)
        self.assertEqual((got.status_code, got.content, got.headers['content-type']), (200, body, 'application/octet-stream'))
        self.assertIn('plano%20%C3%B1.pdf', got.headers['content-disposition'])
        self.assertEqual(self.local.file(5, sha), (files[0], body))
        self.assertEqual([read(6).status_code, read(1).status_code, read(5, 'b' * 64).status_code], [404] * 3)
        self.assertEqual(read(5, who=device).status_code, 403)
        (kept / sha).write_bytes(b'other')
        self.assertEqual(read(5).status_code, 410)

    def test_a_reply_of_the_new_core_is_heard_from_its_event(self):
        long = 'ñandú 🌟 ' * 700
        whole = long + '\n<daimon-result>{"requests":[],"covered":[]}</daimon-result>'
        answer = {'kind': 'answer', 'cut': True, 'chars': len(whole)}
        rows = [(100, 'reply', 'core_deliveries', '100/100:7/d-1', whole[:4000], answer, whole),
                (100, 'reply', 'core_deliveries', '100/100:7/d-2', 'A notice', {'kind': 'notice'}, None),
                (100, 'original', 'core_originals', '100/100:7/o-1', 'Asked', {'role': 'human'}, None),
                (101, 'reply', 'core_deliveries', '101/100:8/d-1', 'Of another person', {'kind': 'answer'}, None),
                (100, 'reply', 'core_deliveries', '100/100:7/d-3', 'x' * 4000, {'kind': 'answer', 'cut': True, 'chars': 5000}, None),
                (100, 'reply', 'core_deliveries', '100/100:/d-4', 'Without a topic', {'kind': 'progress'}, None)]
        with closing(sqlite3.connect(self.db)) as db, db:
            db.executescript('''CREATE TABLE integrator_stream(seq INTEGER PRIMARY KEY AUTOINCREMENT,human_id INTEGER,
                session_id INTEGER,kind TEXT,source TEXT,source_key TEXT,at TEXT,text TEXT,doc TEXT,whole TEXT);
                CREATE TABLE audit_log(action TEXT,details_json TEXT);''')
            db.executemany("INSERT INTO integrator_stream(human_id,session_id,kind,source,source_key,at,text,doc,whole) VALUES(?,2,?,?,?,'t',?,?,?)",
                           [(*row[:5], json.dumps(row[5]), row[6]) for row in rows])
        def digest(text):
            return hashlib.sha256(text.encode()).hexdigest()
        def part(seq, revision, offset=0, who=self.owner):
            return self.client.get('/api/interaction/part', params={'source': f'stream:{seq}', 'revision': revision, 'offset': offset}, headers=who)
        visible, said, offset = long.rstrip(), [], 0
        while offset is not None:
            got = part(1, digest(visible), offset)
            self.assertEqual(got.status_code, 200)
            value = got.json()
            self.assertEqual((value['kind'], value['offset'], value['entry_binding'][1]), ('session_message', offset, {'chat_id': 100, 'thread_id': 7}))
            self.assertLessEqual(len(value['text']), 1600)
            said.append(value['text'])
            offset = value['next_offset']
        self.assertEqual(''.join(said), visible, 'All of it, and only what is shown')
        self.assertEqual(part(6, digest('Without a topic')).json()['text'], 'Without a topic')
        # Another text, past its end, not something said, another person's, and one not kept whole.
        for seq, text, at in ((1, whole[:4000], 0), (1, visible, len(visible)), (2, 'A notice', 0), (3, 'Asked', 0),
                              (4, 'Of another person', 0), (5, 'x' * 4000, 0), (99, '', 0)):
            self.assertEqual(part(seq, digest(text), at).status_code, 409, seq)
        self.assertEqual(part(0, digest('')).status_code, 409)
        self.assertEqual(part(1, digest(visible), who=self.device()).status_code, 403, 'As the Topic itself')

    def test_a_part_knows_from_the_complete_reply_whether_it_opens_a_block(self):
        whole = 'El total aprobado es\n18. Queda el pago.\n\n18. Un punto.\n19. Otro.'
        digest = hashlib.sha256(whole.encode()).hexdigest()
        with closing(sqlite3.connect(self.db)) as db, db:
            db.executescript('''CREATE TABLE integrator_stream(seq INTEGER PRIMARY KEY AUTOINCREMENT,human_id INTEGER,
                session_id INTEGER,kind TEXT,source TEXT,source_key TEXT,at TEXT,text TEXT,doc TEXT,whole TEXT);
                CREATE TABLE audit_log(action TEXT,details_json TEXT);''')
            db.execute("INSERT INTO integrator_stream(human_id,session_id,kind,source,source_key,at,text,doc) VALUES(100,2,'reply','core_deliveries','100/100:7/d-1','t',?,?)",
                       (whole, json.dumps({'kind': 'answer'})))
        ident = self.provider.identity(next(row for row in self.provider.bindings() if row['id'] == 2))
        def page(_, revision, event, text_offset):
            text = whole[text_offset:text_offset + 25]
            return {'revision': revision, 'title': 'Worker', 'items': [{'id': 'd' * 32, 'position': event, 'kind': 'message', 'role': 'assistant',
                    'pending': False, 'offset': text_offset, 'characters': len(whole), 'text': text}]}
        soft, real, second = whole.index('\n18. Queda'), whole.index('\n\n18. Un'), whole.index('\n19.')
        with patch.object(self.provider, 'session_view', side_effect=page):
            for source in ('stream:1', f'session-message:{ident}:3:' + 'd' * 32):
                got = [self.provider.presentation_part(source, digest, at)['line_start']
                       for at in (0, 5, soft, soft + 1, real, real + 1, real + 2, second, second + 1)]
                self.assertEqual(got, [True, False, False, False, True, True, True, True, True], source)

    def test_the_answer_of_a_turn_of_the_gateway_is_heard(self):
        # A home with only the app: the general's answers come from its turns, with no delivery of the core.
        said = {'turns': 'Hola', 'interaction_native_messages': 'Hola de nuevo', 'interaction_results': 'Listo'}
        with closing(sqlite3.connect(self.db)) as db, db:
            db.executescript('''CREATE TABLE integrator_stream(seq INTEGER PRIMARY KEY AUTOINCREMENT,human_id INTEGER,
                session_id INTEGER,kind TEXT,source TEXT,source_key TEXT,at TEXT,text TEXT,doc TEXT,whole TEXT);
                CREATE TABLE audit_log(action TEXT,details_json TEXT);''')
            put = "INSERT INTO integrator_stream(human_id,session_id,kind,source,source_key,at,text,doc,whole) VALUES(?,?,?,?,'109','t',?,?,NULL)"
            db.executemany(put, [(100, 2, 'reply', source, text, json.dumps({'local_turn': 109})) for source, text in said.items()])
            db.executemany(put, [
                (100, 2, 'reply', 'interaction_native_messages', 'Inner', json.dumps({'local_turn': 109, 'internal': True})),
                (100, 999, 'reply', 'turns', 'Of no Topic', '{}'), (101, 2, 'reply', 'turns', 'Of another person', '{}'),
                (100, 2, 'status', 'turns', 'completed', '{}')])
        def part(seq, text, who=self.owner):
            return self.client.get('/api/interaction/part', headers=who, params={
                'source': f'stream:{seq}', 'revision': hashlib.sha256(text.encode()).hexdigest(), 'offset': 0})
        for seq, text in enumerate(said.values(), 1):
            value = part(seq, text).json()
            self.assertEqual((value['text'], value['entry_binding'][1]), (text, {'chat_id': 100, 'thread_id': 7}))
        for seq, text in ((4, 'Inner'), (5, 'Of no Topic'), (6, 'Of another person'), (7, 'completed'), (1, 'Changed')):
            self.assertEqual(part(seq, text).status_code, 409, text)
        self.assertEqual(part(1, 'Hola', self.device()).status_code, 403, 'As the Topic itself')

    def test_what_the_gateway_shows_for_the_new_core_is_read_and_heard_whole(self):
        # A general with no native thread: the event keeps 4000 characters, and the Gateway's own row all of them.
        whole, origin = ('ñandú 🌟 ' * 700).strip(), {'chat_id': 100, 'thread_id': 7, 'message_id': None}
        notice = json.dumps({'kind': 'original_notice', 'notice': True, 'origin': origin})
        with closing(sqlite3.connect(self.db)) as db, db:
            db.executescript('''CREATE TABLE integrator_stream(seq INTEGER PRIMARY KEY AUTOINCREMENT,human_id INTEGER,
                session_id INTEGER,kind TEXT,source TEXT,source_key TEXT,at TEXT,text TEXT,doc TEXT);
                CREATE TABLE audit_log(id INTEGER PRIMARY KEY,action TEXT,details_json TEXT);''')
            db.executemany('INSERT INTO audit_log VALUES(?,?,?)', [
                (8, 'canonical_routing_notice', json.dumps({'text': whole, 'origin': origin})), (9, 'another', json.dumps({'text': whole}))])
            db.executemany("INSERT INTO integrator_stream(human_id,session_id,kind,source,source_key,at,text,doc) VALUES(?,2,'reply','audit_log',?,'t',?,?)",
                           [(100, '8', whole[:4000], notice), (100, '9', whole[:4000], notice), (101, '8', whole[:4000], notice)])
        read = [self.client.get(f'/api/gateway/v1/stream/{seq}/text', headers=self.owner) for seq in (1, 2, 3)]
        self.assertEqual(read[0].json()['text'], whole)
        self.assertTrue(all(r.status_code >= 400 for r in read[1:]), 'No other row, and nobody else\'s')
        revision, said, offset = hashlib.sha256(whole.encode()).hexdigest(), [], 0
        while offset is not None:
            value = self.client.get('/api/interaction/part', params={'source': 'stream:1', 'revision': revision, 'offset': offset}, headers=self.owner).json()
            self.assertEqual(value['entry_binding'][1], {'chat_id': 100, 'thread_id': 7})
            said.append(value['text'])
            offset = value['next_offset']
        self.assertEqual(''.join(said), whole)

    def test_local_topic_history_is_the_http_page(self):
        page = {'revision': 'c' * 64, 'items': [{'id': 'm', 'text': 'Retained'}], 'before': 4, 'before_scan': False,
                'after': 9, 'after_scan': True, 'has_earlier': True, 'more': False,
                'console_replies': [{'id': 'console-reply:1:3', 'role': 'assistant',
                                     'kind': 'message', 'text': 'Console reply'}]}
        rows = {row['id']: self.provider.identity(row) for row in self.provider.bindings()}
        with patch.object(self.provider, 'session_view', return_value=page) as view:
            http = self.client.get('/api/gateway/v1/topics/' + rows[2] + '/history', headers=self.owner).json()
            local = self.local.topic_history(rows[2])
            self.assertEqual(valid('historyPage', local), http)
            self.assertEqual(http['console_replies'], page['console_replies'])
            self.local.topic_history(rows[2], before=http['earlier'])
            self.assertEqual(view.call_args.kwargs, {'revision': 'c' * 64, 'before': 4, 'scan': False})
        with self.assertRaises(ValueError):
            self.local.topic_history(rows[2], before='stale')

    def test_core_topic_state_sleeping_and_history_survives_failed_state_read(self):
        from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
        import threading
        import time
        from scripts.activity_indicator import atomic_json, inventory_source, readonly
        # Set up a flag store bound to self.db, with topic 100:7 owned by the new core,
        # topic 100:9 owned by the new core (unreachable), and topic 100:10 sleeping with a kept original.
        with closing(sqlite3.connect(self.db)) as db, db:
            db.executescript('''INSERT INTO sessions VALUES
                (4,100,9,100,'old-9',0,'Core Silent',0,''),
                (5,100,10,100,'old-10',0,'Sleeping Topic',0,'');
                CREATE TABLE interaction_instructions(id TEXT PRIMARY KEY,session_id INTEGER,phase TEXT,doc TEXT);
                INSERT INTO interaction_instructions VALUES
                    ('stale-7',2,'queued','{"target_execution":{"harness":"claude"}}'),
                    ('kept-10',5,'queued','{"target_execution":{"harness":"claude"}}');''')
        state_root = self.root / 'local-state'
        state_root.mkdir(parents=True)
        flag_path = self.root / 'flag.sqlite'
        with closing(sqlite3.connect(flag_path)) as flag, flag:
            flag.executescript('''CREATE TABLE owners(conversation TEXT PRIMARY KEY, engine TEXT NOT NULL);
                CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
                CREATE TABLE journal(seq INTEGER PRIMARY KEY AUTOINCREMENT, conversation TEXT NOT NULL, applied INTEGER DEFAULT 0);''')
            flag.execute("INSERT INTO meta VALUES('old_engine_off', 'true')")
            flag.executemany("INSERT INTO owners VALUES(?, 'new')", [('100:7',), ('100:9',)])
        now = time.time()
        recent_ms = int((now - 20) * 1000)
        reset_at = int(now) + 3600
        hits = []
        class Handler(BaseHTTPRequestHandler):
            def do_GET(self_h):
                hits.append(self_h.path)
                body = json.dumps({
                    'ok': True,
                    'topic': {
                        'conversation': '100:7', 'harness': 'claude', 'model': 'claude-opus-5-6',
                        'effort': 'high', 'execution': 'working', 'work_started_at': int((now - 45) * 1000),
                        'queued': 0, 'goal_state': 'active', 'goal_revision': 12,
                        'tools_running': True, 'stopped': False, 'error': False,
                        'last_conversation_at': recent_ms,
                        'usage': {'weekly_available_percent': 55.0, 'weekly_resets_at': reset_at, 'weekly_seen_at': int(now) - 60},
                    },
                }).encode()
                self_h.send_response(200)
                self_h.send_header('Content-Type', 'application/json')
                self_h.send_header('Content-Length', str(len(body)))
                self_h.end_headers()
                self_h.wfile.write(body)
            def log_message(self_h, *args):
                pass
        server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        for name, cid, port in (('t7', '100:7', server.server_address[1]), ('t9', '100:9', 1)):
            d = state_root / f'daimon-{name}'
            d.mkdir(parents=True)
            (d / 'entry.json').write_text(json.dumps({
                'conversation': {'id': cid, 'harness': 'claude'},
                'status': f'127.0.0.1:{port}', 'flag_store': str(flag_path),
            }))
        activity_dir = self.root / 'activity'
        activity_dir.mkdir(mode=0o700)
        with closing(readonly(self.db)) as db:
            src = inventory_source(db)
        atomic_json(activity_dir / 'topics.json', {
            'schema': 'telecodex.topic-observations/v1', 'source': src, 'connected': True,
            'observations': {
                '100:7': {'native': 'worker', 'human': 100, 'execution': 'idle', 'goal_state': 'blocked',
                          'observed_at': now, 'last_conversation_at': now - 864000},
                '100:9': {'native': 'old-9', 'human': 100, 'execution': 'idle', 'goal_state': 'blocked',
                          'observed_at': now, 'last_conversation_at': now - 864000},
            },
        })
        self.provider.receiver['interaction'] = {'human_id': 100, 'chat_id': 100, 'topic_id': 1}
        self.provider.receiver['engine_flag'] = {'store': str(flag_path)}
        self.config['activity_state_dir'] = str(activity_dir)
        self.config['core_state_root'] = str(state_root)
        # Old Gateway portable_status falsely says 100:7 is queued with goal_state unknown.
        def ws_presentation(command):
            if command.startswith('input topic-projects '):
                raise ProviderUnavailable('No topic projects')
            if command == 'input workspace':
                return {
                    'schema': 'daimon.session-destinations/v1', 'items': [],
                    'portable_status': {
                        '100:7': {'session': 2, 'execution': 'queued', 'observed_at': now,
                                  'runtime': {'harness': 'codex', 'model': 'old-model'}},
                        '100:10': {'session': 5, 'execution': 'queued', 'observed_at': now,
                                   'runtime': {'harness': 'claude', 'model': 'claude-opus-5-5'}},
                    },
                }
            return self.presentation(command)
        with patch.object(self.provider, 'presentation', side_effect=ws_presentation):
            ws = self.client.get('/api/interaction/sessions', headers=self.owner).json()
            rooms = self.provider.topic_rooms(
                next(r['topic_ref'] for r in ws['sessions'] if r['audio_key'] == '100:7'),
                include_projects=True,
            )['rooms'][0]
        # Core reader cached for a few seconds -> second view (topic_rooms) reused the first read.
        self.assertEqual(len(hits), 1)
        by_key = {row['audio_key']: row for row in ws['sessions']}
        # 100:7 shows core state, NOT stale portable_status queued or old Codex thread blocked.
        self.assertEqual((by_key['100:7']['execution'], by_key['100:7']['goal_state'],
                          by_key['100:7']['goal_revision'], by_key['100:7']['fresh']),
                         ('working', 'active', 12, True))
        self.assertEqual(by_key['100:7']['runtime']['model'], 'claude-opus-5-6')
        self.assertEqual(by_key['100:7']['runtime']['weekly_available_percent'], 55.0)
        self.assertEqual(by_key['100:7']['runtime']['weekly_seen_at'], float(int(now) - 60))
        self.assertIs(by_key['100:7']['stopped'], False)
        self.assertEqual(rooms['work']['execution'], 'working')
        # 100:9 unreachable core -> unknown and not fresh, never old thread's blocked/idle.
        self.assertEqual((by_key['100:9']['execution'], by_key['100:9']['goal_state'], by_key['100:9']['fresh']),
                         ('unknown', 'unknown', False))
        self.assertIsNone(by_key['100:9']['runtime'])
        # 100:10 sleeping in old engine with kept original.
        self.assertTrue(by_key['100:10']['sleeping'])
        self.assertEqual(by_key['100:10']['waiting_count'], 1)
        # When old Gateway state read times out (12 s limit), session_workspace AND session_view history still load!
        native = self.root / 'native'
        (native / 'sessions').mkdir(parents=True)
        rollout = native / 'sessions' / 'old-10.jsonl'
        rollout.write_text(
            json.dumps({'type': 'session_meta', 'payload': {'id': 'old-10'}}) + '\n'
            + json.dumps({'type': 'response_item', 'payload': {'type': 'message', 'role': 'assistant',
                'content': [{'type': 'output_text', 'text': 'History survived state timeout'}]}}) + '\n'
        )
        with closing(sqlite3.connect(native / 'state_5.sqlite')) as ndb, ndb:
            ndb.execute('CREATE TABLE threads(id TEXT,rollout_path TEXT,archived INTEGER)')
            ndb.execute('INSERT INTO threads VALUES(?,?,0)', ('old-10', str(rollout)))
        self.provider.native_home = native
        with patch.object(self.provider, 'presentation', side_effect=TimeoutError('12s limit')):
            ws_timeout = self.client.get('/api/interaction/sessions', headers=self.owner)
            self.assertEqual(ws_timeout.status_code, 200, ws_timeout.text)
            hist = self.client.get('/api/interaction/sessions/' + by_key['100:10']['id'], headers=self.owner)
            self.assertEqual(hist.status_code, 200, hist.text)
            self.assertEqual(hist.json()['items'][0]['text'], 'History survived state timeout')

    def test_core_topic_and_entry_suppress_old_result_and_latest_reply_and_unknown_owner_hides_portable(self):
        import time
        from scripts.activity_indicator import atomic_json, inventory_source, readonly
        with closing(sqlite3.connect(self.db)) as db, db:
            db.executescript('''INSERT INTO sessions VALUES
                (4,100,10,100,'old-10',0,'Old Topic',0,'');
                INSERT INTO turns(id,session_id,from_user_id,started_at,status,native_thread_id,execution_harness)
                VALUES(10,2,100,'2026-12-01T00:00:00Z','completed','worker','codex'),
                      (11,4,100,'2026-12-01T00:00:00Z','completed','old-10','codex');
                INSERT INTO interaction_native_messages(local_turn,text,native_thread,native_turn,item_id,phase)
                VALUES(10,'Old reply','worker','t1','item-old-7','final_answer'),
                      (11,'Old reply 10','old-10','t1','item-old-10','final_answer');''')
        state_root = self.root / 'local-state-f3'
        state_root.mkdir(parents=True)
        flag_path = self.root / 'flag-f3.sqlite'
        with closing(sqlite3.connect(flag_path)) as flag, flag:
            flag.executescript('''CREATE TABLE owners(conversation TEXT PRIMARY KEY, engine TEXT NOT NULL);
                CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);''')
            flag.executemany("INSERT INTO owners VALUES(?, 'new')", [('100:1',), ('100:7',)])
        activity_dir = self.root / 'activity-f3'
        activity_dir.mkdir(mode=0o700)
        now = time.time()
        with closing(readonly(self.db)) as db:
            src = inventory_source(db)
        atomic_json(activity_dir / 'topics.json', {
            'schema': 'telecodex.topic-observations/v1', 'source': src, 'connected': True,
            'observations': {
                '100:1': {'native': 'entry', 'human': 100, 'execution': 'idle', 'goal_state': 'absent', 'observed_at': now},
                '100:7': {'native': 'worker', 'human': 100, 'execution': 'idle', 'goal_state': 'blocked', 'observed_at': now},
                '100:10': {'native': 'old-10', 'human': 100, 'execution': 'idle', 'goal_state': 'absent', 'observed_at': now},
            },
        })
        self.provider.receiver['interaction'] = {'human_id': 100, 'chat_id': 100, 'topic_id': 1}
        self.provider.receiver['engine_flag'] = {'store': str(flag_path)}
        self.config['activity_state_dir'] = str(activity_dir)
        self.config['core_state_root'] = str(state_root)
        rev = 'b' * 64
        def ws_presentation(command):
            if command.startswith('input topic-projects '):
                raise ProviderUnavailable('No topic projects')
            if command == 'input workspace':
                return {
                    'schema': 'daimon.session-destinations/v1',
                    'entry_latest_reply': {'source': 'native:99', 'revision': rev, 'context_only': True},
                    'entry_runtime': {'harness': 'codex', 'model': 'old-entry'},
                    'items': [
                        {'audio_key': '100:7', 'destination': {'source': 'session:2', 'revision': rev},
                         'result_available': True,
                         'latest_reply': {'source': 'session:2/44', 'revision': rev},
                         'runtime': {'harness': 'codex', 'model': 'old-worker'}},
                        {'audio_key': '100:10', 'destination': {'source': 'session:4', 'revision': rev},
                         'result_available': True,
                         'latest_reply': {'source': 'session:4/55', 'revision': rev},
                         'runtime': {'harness': 'codex', 'model': 'old-10'}},
                    ],
                    'portable_status': {
                        '100:10': {'session': 4, 'execution': 'working', 'observed_at': now,
                                   'runtime': {'harness': 'claude', 'model': 'claude-opus-5-5'}},
                    },
                }
            return self.presentation(command)
        with patch.object(self.provider, 'presentation', side_effect=ws_presentation):
            ws = self.client.get('/api/interaction/sessions', headers=self.owner).json()
            by_key = {row['audio_key']: row for row in ws['sessions']}
            # Moved topic 100:7 (silent new owner): keeps destination, suppresses old result & latest_reply.
            self.assertEqual(by_key['100:7']['destination'], {'source': 'session:2', 'revision': rev})
            self.assertIsNone(by_key['100:7']['result_available'])
            self.assertIsNone(by_key['100:7']['result_revision'])
            self.assertIsNone(by_key['100:7']['latest_reply'])
            rooms7 = self.provider.topic_rooms(by_key['100:7']['topic_ref'], include_projects=True)['rooms'][0]
            self.assertFalse(rooms7['work']['result'])
            # Moved entry conversation 100:1: suppresses old entry_latest_reply and old entry_runtime.
            self.assertTrue(by_key['100:1']['is_entry'])
            self.assertIsNone(by_key['100:1']['latest_reply'])
            self.assertIsNone(by_key['100:1']['runtime'])
            # Old topic 100:10 keeps destination, result_available, latest_reply and portable override.
            self.assertTrue(by_key['100:10']['result_available'])
            self.assertEqual(by_key['100:10']['latest_reply']['source'], 'session:4/55')
            self.assertEqual(by_key['100:10']['execution'], 'working')
            # Configured store failure -> ownership unknown: NO old observation, NO portable override, NO old result/reply.
            self.provider.receiver['engine_flag'] = {'store': str(self.root / 'missing-flag.sqlite')}
            ws_fail = self.client.get('/api/interaction/sessions', headers=self.owner).json()
            fail_by_key = {row['audio_key']: row for row in ws_fail['sessions']}
            for k in ('100:1', '100:7', '100:10'):
                self.assertEqual((fail_by_key[k]['engine'], fail_by_key[k]['fresh'],
                                  fail_by_key[k]['execution'], fail_by_key[k]['goal_state']),
                                 ('unknown', False, 'unknown', 'unknown'))
                self.assertIsNone(fail_by_key[k]['runtime'])
                self.assertIsNone(fail_by_key[k]['result_available'])
                self.assertIsNone(fail_by_key[k]['latest_reply'])
                self.assertIsNone(fail_by_key[k]['human_action_pending'])

    def workspace_with(self, portable_status):
        """The session list, with this portable_status in the Gateway's answer."""
        def presentation(command):
            if command == 'input workspace':
                return {'schema': 'daimon.session-destinations/v1', 'items': [], 'portable_status': portable_status}
            return self.presentation(command)
        self.provider.receiver['interaction'] = {'human_id': 100, 'chat_id': 100, 'topic_id': 1,
                                                 'targets': [{'topic_id': 7, 'harness': 'claude'}]}
        with patch.object(self.provider, 'presentation', side_effect=presentation):
            answer = self.client.get('/api/interaction/sessions', headers=self.owner)
        self.assertEqual(answer.status_code, 200, answer.text)
        return {row['audio_key']: row for row in answer.json()['sessions']}

    def test_the_number_of_portable_sessions_never_refuses_the_list(self):
        import time
        now = time.time()
        plain = set(self.workspace_with({}))
        state = {'execution': 'working', 'observed_at': now, 'runtime': {'harness': 'claude', 'model': 'claude-opus-5-6'}}
        for count in (128, 129, 138, 600):
            with self.subTest(count=count):
                many = {f'100:{1000 + n}': {'session': 1000 + n, **state} for n in range(count - 1)}
                rows = self.workspace_with({**many, '100:7': {'session': 2, **state}})
                self.assertEqual(set(rows), plain)
                self.assertEqual((rows['100:7']['execution'], rows['100:7']['fresh']), ('working', True))
                self.assertEqual(rows['100:7']['runtime']['harness'], 'claude')

    def test_a_malformed_portable_status_leaves_its_rows_without_state_and_the_list_whole(self):
        import time
        now = time.time()
        plain = self.workspace_with({})
        for broken in (None, [], 'text', 7):
            with self.subTest(whole=broken):
                self.assertEqual(self.states(self.workspace_with(broken)), self.states(plain))
        good = {'session': 2, 'execution': 'working', 'observed_at': now, 'runtime': {'harness': 'claude'}}
        for part in ({'execution': 'dancing'}, {'execution': None}, {'execution': ['idle']}, {'observed_at': 'now'},
                     {'observed_at': None}, {'runtime': None}, {'runtime': {}}):
            with self.subTest(row=part):
                rows = self.workspace_with({'100:7': {**good, **part}, '100:1': {'session': 1, **{
                    k: v for k, v in good.items() if k != 'session'}}})
                self.assertEqual(set(rows), set(plain))
                self.assertEqual((rows['100:7']['execution'], rows['100:7']['fresh'], rows['100:7']['observed_at'],
                                  rows['100:7']['goal_state'], rows['100:7']['marker']),
                                 ('unknown', False, None, 'unknown', ''))
                # The conversation can still be opened, and the others keep their state.
                self.assertTrue(rows['100:7']['view_available'])
                self.assertEqual((rows['100:1']['execution'], rows['100:1']['fresh']), ('working', True))

    def test_a_broken_portable_status_never_shows_the_previous_thread_as_current(self):
        import time
        from scripts.activity_indicator import atomic_json, inventory_source, readonly
        with closing(sqlite3.connect(self.db)) as db, db:
            db.execute("INSERT INTO sessions VALUES(4,100,9,100,'native-9',0,'Codex topic',0,'')")
        now = time.time()
        directory = self.root / 'activity-broken'
        directory.mkdir(mode=0o700)
        with closing(readonly(self.db)) as db:
            source = inventory_source(db)
        # 100:7 is served by Claude now; 'worker' is its earlier Codex thread. 100:9 is Codex.
        atomic_json(directory / 'topics.json', {
            'schema': 'telecodex.topic-observations/v1', 'source': source, 'connected': True,
            'observations': {key: {'native': native, 'human': 100, 'execution': 'working', 'goal_state': 'active',
                                   'observed_at': now} for key, native in (('100:7', 'worker'), ('100:9', 'native-9'))}})
        self.config['activity_state_dir'] = str(directory)
        def state(rows, key):
            return tuple(rows[key][name] for name in ('execution', 'goal_state', 'fresh', 'marker'))
        observed, unknown = ('working', 'active', True, '🎯'), ('unknown', 'unknown', False, '')
        self.assertEqual(state(self.workspace_with({}), '100:7'), observed)  # Not told of: the observer's.
        for broken in (None, [], 'text', 7, {'100:7': None}, {'100:7': []}, {'100:7': 'text'}, {'100:7': {}},
                       {'100:7': {'session': None, 'execution': 'idle'}}):
            with self.subTest(broken=broken):
                rows = self.workspace_with(broken)
                self.assertEqual(state(rows, '100:7'), unknown)
                self.assertFalse(rows['100:7']['view_available'])  # Broken data opens nothing.
                self.assertEqual(state(rows, '100:9'), observed)  # An unrelated row keeps its own.

    @staticmethod
    def states(rows):
        return {key: (row['execution'], row['goal_state'], row['fresh'], row['runtime']) for key, row in rows.items()}

    def test_core_waiting_for_human_open_resolved_and_unknown_through_workspace(self):
        from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
        import threading
        import time
        from scripts import activity_indicator as activity
        with closing(sqlite3.connect(self.db)) as db, db:
            db.executescript('''INSERT INTO sessions VALUES
                (4,100,9,100,'old-9',0,'Core Unpub',0,''),
                (5,100,10,100,'old-10',0,'Core Silent',0,'');''')
        state_root = self.root / 'local-state-f4'
        state_root.mkdir(parents=True)
        flag_path = self.root / 'flag-f4.sqlite'
        with closing(sqlite3.connect(flag_path)) as flag, flag:
            flag.executescript('CREATE TABLE owners(conversation TEXT PRIMARY KEY, engine TEXT NOT NULL);')
            flag.executemany("INSERT INTO owners VALUES(?, 'new')", [('100:7',), ('100:9',), ('100:10',)])
        waiting_state = {'open': True}
        def make_server(payload_fn):
            class Handler(BaseHTTPRequestHandler):
                def do_GET(self_h):
                    body = json.dumps(payload_fn()).encode()
                    self_h.send_response(200)
                    self_h.send_header('Content-Type', 'application/json')
                    self_h.send_header('Content-Length', str(len(body)))
                    self_h.end_headers()
                    self_h.wfile.write(body)
                def log_message(self_h, *args):
                    pass
            srv = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
            threading.Thread(target=srv.serve_forever, daemon=True).start()
            self.addCleanup(srv.server_close)
            self.addCleanup(srv.shutdown)
            return srv.server_address[1]
        p7 = make_server(lambda: {
            'ok': True,
            'topic': {
                'conversation': '100:7', 'harness': 'claude', 'execution': 'idle', 'queued': 0,
                'goal_state': 'active', 'goal_revision': 2, 'tools_running': False,
                'waiting_for_human': waiting_state['open'], 'stopped': False, 'error': False,
            },
        })
        # Stopped core topic exposes stopped=True on the workspace row.
        p9 = make_server(lambda: {
            'ok': True,
            'topic': {
                'conversation': '100:9', 'harness': 'claude', 'execution': 'idle', 'queued': 0,
                'goal_state': 'absent', 'tools_running': False, 'stopped': True, 'error': False,
            },
        })
        for name, cid, port in (('t7', '100:7', p7), ('t9', '100:9', p9), ('t10', '100:10', 1)):
            d = state_root / f'daimon-{name}'
            d.mkdir(parents=True)
            (d / 'entry.json').write_text(json.dumps({
                'conversation': {'id': cid, 'harness': 'claude'},
                'status': f'127.0.0.1:{port}', 'flag_store': str(flag_path),
            }))
        self.provider.receiver['interaction'] = {'human_id': 100, 'chat_id': 100, 'topic_id': 1}
        self.provider.receiver['engine_flag'] = {'store': str(flag_path)}
        self.config['core_state_root'] = str(state_root)
        def ws_presentation(command):
            if command.startswith('input topic-projects '):
                raise ProviderUnavailable('No topic projects')
            if command == 'input workspace':
                return {'schema': 'daimon.session-destinations/v1', 'items': []}
            if command == f'input list {2**63-1} after':
                return {'routing_choices': [{'selector': 't7', 'label': 'W'}, {'selector': 't9', 'label': 'U'}, {'selector': 't10', 'label': 'S'}]}
            return self.presentation(command)
        with patch.object(self.provider, 'presentation', side_effect=ws_presentation):
            ws_open = {r['audio_key']: r for r in self.client.get('/api/interaction/sessions', headers=self.owner).json()['sessions']}
            self.assertIs(ws_open['100:7']['waiting_for_human'], True)
            self.assertIs(ws_open['100:7']['human_action_pending'], True)
            self.assertIsNone(ws_open['100:9']['waiting_for_human'])
            self.assertIsNone(ws_open['100:9']['human_action_pending'])
            self.assertIs(ws_open['100:9']['stopped'], True)
            self.assertIsNone(ws_open['100:10']['waiting_for_human'])
            self.assertIsNone(ws_open['100:10']['human_action_pending'])
            self.assertIsNone(ws_open['100:10']['stopped'])
            sonic_open = {s['id']: s for s in self.client.get('/api/interaction/sonic', headers=self.owner).json()['sources']}
            self.assertIs(sonic_open['100:7']['pending'], True)
            self.assertIsNone(sonic_open['100:9']['pending'])
            self.assertIsNone(sonic_open['100:10']['pending'])
            # Resolve the open item -> now False (not None, not True).
            waiting_state['open'] = False
            with activity._CORE_CACHE_LOCK:
                activity._CORE_CACHE.clear()
            ws_done = {r['audio_key']: r for r in self.client.get('/api/interaction/sessions', headers=self.owner).json()['sessions']}
            self.assertIs(ws_done['100:7']['waiting_for_human'], False)
            self.assertIs(ws_done['100:7']['human_action_pending'], False)
            sonic_done = {s['id']: s for s in self.client.get('/api/interaction/sonic', headers=self.owner).json()['sources']}
            self.assertIs(sonic_done['100:7']['pending'], False)

    def test_portable_session_runtime_fallback_only_on_unavailability_not_refusal_or_mismatch(self):
        from dashboard.provider import OwnerControlIdentityMismatch, OwnerControlRefused, OwnerControlReplyUnavailable
        self.journey.stop()
        try:
            self.provider.receiver['interaction'] = {
                'human_id': 100, 'chat_id': 100, 'topic_id': 1,
                'targets': [{'name': 'Worker', 'topic_id': 7, 'harness': 'claude'}],
            }
            selected = {'id': 2, 'chat_id': 100, 'thread_id': 7, 'codex_thread_id': 'worker'}
            # Genuine unavailability (timeout, no connection, closed reply) falls back to local binding.
            for err in (TimeoutError('12s limit'), ConnectionRefusedError('socket down'),
                        OwnerControlReplyUnavailable('eof')):
                with patch('dashboard.provider.control', side_effect=err):
                    self.assertEqual(self.provider.portable_session_runtime(selected), 'claude')
            # Identity mismatch (different entry_binding returned by control) MUST propagate by type.
            wrong_binding = {
                'schema': 'daimon.session-destinations/v1',
                'entry_binding': [100, {'chat_id': 100, 'thread_id': 999}, 1, 'other'],
                'items': [],
            }
            with patch('dashboard.provider.control', return_value=wrong_binding):
                with self.assertRaises(OwnerControlIdentityMismatch):
                    self.provider.portable_session_runtime(selected)
            # Explicit refusal (ok: false) MUST propagate by type.
            with patch('dashboard.provider.control', side_effect=OwnerControlRefused('denied')):
                with self.assertRaises(OwnerControlRefused):
                    self.provider.portable_session_runtime(selected)
        finally:
            self.journey.start()


if __name__ == '__main__':
    unittest.main()
