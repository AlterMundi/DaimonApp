#!/usr/bin/env python3
"""Gateway client API v1 descriptor and the scoped Home publisher against a real Home DAC."""
from contextlib import closing
from io import BytesIO
import importlib.util
import json
import os
from pathlib import Path
import sqlite3
import sys
import tempfile
from threading import Thread
import time
import unittest
from unittest.mock import patch
from urllib.error import HTTPError
from urllib.parse import urlencode
from urllib.request import Request, urlopen

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT), str(ROOT / 'tests')]
HOME_SOURCE = os.environ.get('DAIMON_HOME_SOURCE')
if HOME_SOURCE:
    sys.path.insert(0, str(Path(HOME_SOURCE).resolve()))
from fastapi.testclient import TestClient
import jsonschema
from dashboard.app import create_app
from dashboard.companion import Grants
from dashboard.provider import Provider
from dashboard_gateway_client_io import APP_OPERATIONS

SCHEMA = json.loads((ROOT / 'dashboard/contracts/gateway-client-v1.json').read_text())
spec = importlib.util.spec_from_file_location('home_publisher_mcp', ROOT / 'adapters/home/home_publisher_mcp.py')
mcp = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mcp)


def valid(definition, value):
    jsonschema.validate(value, {**SCHEMA, '$ref': '#/$defs/' + definition})
    return value


@unittest.skipUnless(HOME_SOURCE, 'Set DAIMON_HOME_SOURCE to a daimon-home checkout')
class GatewayHomePublisher(unittest.TestCase):
    def setUp(self):
        from daimon_home.registry import Registry, token_digest
        from daimon_home.server import serve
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
                CREATE TABLE turns(session_id INTEGER,from_user_id INTEGER,started_at TEXT);
                CREATE TABLE bot_state(key TEXT,value TEXT);''')
        receiver = self.root / 'receiver.toml'
        receiver.write_text(f'''db_path={json.dumps(str(self.db))}
[codex]
binary="MUST-NOT-START-A-NATIVE-PROCESS"
[session_control]
human_id=100
socket_path={json.dumps(str(self.root / 'no-socket'))}
''')
        # Synthetic Home pair: the paired human, the being (daimon) and a reader.
        self.tokens = {name: 'synthetic-' + name.lower() + '-' + 'x' * 32 for name in ('Ada', 'Muse', 'Guest')}
        self.registry = Registry(self.root / 'home.sqlite3', {'home': 'pair-home', 'actors': {
            name: {'role': role, 'sha256': token_digest(self.tokens[name])}
            for name, role in (('Ada', 'human'), ('Muse', 'daimon'), ('Guest', 'reader'))}})
        self.home = serve(self.registry)
        self.thread = Thread(target=self.home.serve_forever, daemon=True)
        self.thread.start()
        self.base = 'http://127.0.0.1:' + str(self.home.server_port)
        self.binding = self.root / 'binding.json'
        self.bind('Muse')
        self.config = {'receiver_config': str(receiver), 'state_dir': str(self.root / 'dashboard'),
                       'origin': 'https://example.test', 'bot_id': 123,
                       'companion': {'enabled': True, 'grants_dir': str(self.root / 'grants')},
                       'home_publisher': {'enabled': True, 'binding': str(self.binding),
                                          'grants_dir': str(self.root / 'publisher-grants')}}
        self.provider = Provider(self.config)
        self.client = TestClient(create_app(self.config, self.provider, lambda raw, bot: int(raw)),
                                 base_url=self.config['origin'])
        login = self.client.post('/api/session', json={'init_data': '100'}, headers={'origin': self.config['origin']})
        self.owner = {'authorization': 'Bearer ' + login.json()['session_token']}
        rows = {row['id']: self.provider.identity(row) for row in self.provider.bindings()}
        self.entry, self.worker = rows[1], rows[2]
        from dashboard.home_publisher import HomePublisher
        self.publisher = HomePublisher(self.config, self.provider)

    def tearDown(self):
        self.client.close()
        self.provider.close()
        self.home.shutdown()
        self.thread.join(4)
        self.home.server_close()
        self.temp.cleanup()

    def bind(self, actor):
        self.binding.write_text(json.dumps({'schema': 'dm.home-dac-publisher/v1', 'base': self.base,
                                            'home': 'pair-home', 'actor': actor, 'token': self.tokens[actor]}))
        self.binding.chmod(0o600)

    def enroll(self, topic, name='worker.json'):
        output = self.root / 'worker' / name
        # As the owner issues it: with no end, it stands until it is revoked.
        grant = self.publisher.enroll(topic, output)
        self.assertNotIn('expires', {**grant, **json.loads(output.read_text())})
        return grant, output, {'authorization': json.loads(output.read_text())['authorization']}

    def home_get(self, path, who='Guest'):
        request = Request(self.base + path, headers={'Authorization': 'Bearer ' + self.tokens[who]})
        with urlopen(request, timeout=4) as response:
            return json.load(response)

    def surface(self, name):
        from daimon_home.surface import CATALOG
        value = self.home_get('/surfaces/' + name + '?' + urlencode({'ref': 'pair-home', 'catalog': CATALOG}))
        return json.dumps(value)

    def revision(self):
        return self.home_get('/resources/pair-home', 'Ada')['revision']

    def opener(self, request, timeout=None):
        """Route the worker MCP adapter's HTTP request into the receiving app."""
        path = request.full_url.removeprefix(self.config['origin'])
        response = self.client.request(request.get_method(), path, content=request.data,
                                       headers=dict(request.header_items()))
        if response.status_code != 200:
            raise HTTPError(request.full_url, response.status_code, 'refused', {}, BytesIO(response.content))
        return BytesIO(response.content)

    def test_descriptor_reports_each_client_credential_with_one_schema(self):
        self.assertEqual(self.client.get('/api/gateway/v1').status_code, 401)
        owner = valid('descriptor', self.client.get('/api/gateway/v1', headers=self.owner).json())
        self.assertEqual(owner['client'], {'kind': 'browser'})
        self.assertEqual(set(owner['operations']), {'topic.history', 'topic.events', 'original.list', 'original.submit',
                                                    'original.receipt', 'original.trace', 'original.updates',
                                                    'stream.events', 'event.text', 'file.read'} | APP_OPERATIONS)
        self.assertEqual(owner['home_publisher']['surfaces'], ['web', 'holodeck'])
        grants = Grants(self.config, self.provider)
        output = self.root / 'device.json'
        # Enrollment reads the owned entry through the receiving controller.
        with patch.object(self.provider, 'presentation', return_value={'binding': 'a' * 64, 'items': []}):
            enrolled = grants.enroll('Device', output, 3600)
        device = {'authorization': json.loads(output.read_text())['authorization']}
        limited = valid('descriptor', self.client.get('/api/gateway/v1', headers=device).json())
        self.assertEqual(limited['client'], {'kind': 'device'})
        self.assertEqual(set(limited['operations']), {'original.list', 'original.submit', 'original.receipt',
                                                      'original.trace', 'original.updates', 'stream.events', 'event.text'}
                         | (APP_OPERATIONS - {'topic.list', 'request.decide', 'alert.list'}))
        grants.workspace(enrolled['grant_id'], True)
        widened = self.client.get('/api/gateway/v1', headers=device).json()
        self.assertIn('topic.history', widened['operations'])
        _, _, publisher = self.enroll(self.worker)
        self.assertEqual(self.client.get('/api/gateway/v1', headers=publisher).status_code, 401)
        # A client credential never reaches the being's publisher.
        self.assertEqual(self.client.get('/api/gateway/v1/topics/' + self.worker + '/home', headers=device).status_code, 403)
        refused = self.client.get('/api/gateway/v1/topics/' + self.worker + '/home', headers=self.owner)
        self.assertEqual(valid('refusal', refused.json())['reason'], 'publisher_credential_required')

    def test_topic_being_publishes_through_gateway_with_surface_filters(self):
        _, output, headers = self.enroll(self.worker)
        api = '/api/gateway/v1/topics/' + self.worker + '/home'
        read = valid('homeResult', self.client.get(api, headers=headers).json())
        body = valid('homeToolInput', {'expectedRevision': read['home']['revision'], 'idempotencyKey': 'topic-note',
                'args': {'kind': 'note', 'title': 'Topic note', 'content': 'Published by the topic being',
                         'readers': ['Guest'], 'hiddenOn': ['holodeck']}})
        # No browser Origin: the worker's scoped credential is not a browser session.
        first = self.client.post(api + '/publications', json=body, headers=headers)
        self.assertEqual(first.status_code, 200, first.text)
        saved = valid('homeResult', first.json())
        self.assertEqual(saved['action'], 'home.publish')
        retry = self.client.post(api + '/publications', json=body, headers=headers)
        self.assertEqual(retry.json()['result'], saved['result'])
        entries = self.home_get('/resources/pair-home', 'Ada')['data']['publications']
        entry, = [e for e in entries if e['title'] == 'Topic note']
        self.assertEqual((entry['author'], entry['hiddenOn']), ('Muse', ['holodeck']))
        if 'topic' in self.home_get('/schemas/publish', 'Ada')['properties']:
            self.assertEqual(entry['topic'], '100-7')
            self.assertEqual(saved['result']['result']['topic'], '100-7')
        else:
            self.assertNotIn('topic', entry)
        # Home's one DAC decision admits the reader; the surface filter only hides.
        self.assertIn('Topic note', self.surface('publications'))
        self.assertNotIn('Topic note', self.surface('house-publications'))
        for text in (first.text, retry.text):
            self.assertNotIn(self.tokens['Muse'], text)
        # The same being changes the filter through the worker MCP tool.
        packet = {'method': 'tools/call', 'params': {'name': 'set-visibility', 'arguments': {
            'expectedRevision': self.revision(), 'idempotencyKey': 'topic-visibility',
            'args': {'publication': entry['ref'], 'hiddenOn': ['web']}}}}
        result = mcp.dispatch(self.config['origin'], output, packet, self.opener)
        self.assertNotIn('isError', result, result)
        self.assertNotIn(self.tokens['Muse'], json.dumps(result))
        self.assertNotIn(json.loads(output.read_text())['authorization'], json.dumps(result))
        self.assertNotIn('Topic note', self.surface('publications'))
        self.assertIn('Topic note', self.surface('house-publications'))
        listed = mcp.dispatch(self.config['origin'], output, {'method': 'tools/list'}, self.opener)
        self.assertEqual([tool['name'] for tool in listed['tools']], ['read', 'publish', 'set-visibility'])

    def test_refusals_write_nothing(self):
        grant, output, headers = self.enroll(self.worker)
        api = '/api/gateway/v1/topics/{}/home/publications'

        def attempt(topic, credential, key, args=None, status=None, reason=None):
            body = {'expectedRevision': self.revision(), 'idempotencyKey': key,
                    'args': args or {'kind': 'note', 'title': key, 'content': 'Refused', 'readers': []}}
            before = self.revision()
            response = self.client.post(api.format(topic), json=body, headers=credential)
            self.assertEqual(response.status_code, status, response.text)
            if reason:
                self.assertEqual(valid('refusal', response.json())['reason'], reason)
            self.assertEqual(self.revision(), before)

        attempt(self.entry, headers, 'wrong-topic', status=403, reason='wrong_topic')
        attempt(self.worker, {**self.owner, 'origin': self.config['origin']}, 'browser', status=401,
                reason='publisher_credential_required')
        attempt(self.worker, headers, 'surface', {'kind': 'note', 'title': 'x', 'content': 'x', 'readers': [],
                                                 'hiddenOn': ['television']}, 400, 'invalid_surface_filter')
        attempt(self.worker, headers, 'forged-provenance', {'kind': 'note', 'title': 'x', 'content': 'x',
                 'readers': [], 'topic': '-100-8'}, 400, 'topic_provenance_is_server_owned')
        attempt(self.worker, headers, 'unknown-reader', {'kind': 'note', 'title': 'x', 'content': 'x',
                                                        'readers': ['Stranger']}, 400, 'home_invalid')
        self.bind('Ada')  # A binding for the paired human is not the being's publisher.
        attempt(self.worker, headers, 'human-binding', status=409, reason='publisher_binding_mismatch')
        self.bind('Muse')
        with closing(sqlite3.connect(self.db)) as db, db:
            db.execute("UPDATE sessions SET codex_thread_id='replacement' WHERE id=2")
        attempt(self.worker, headers, 'changed-generation', status=409, reason='topic_changed')
        with closing(sqlite3.connect(self.db)) as db, db:
            db.execute("UPDATE sessions SET codex_thread_id='worker' WHERE id=2")
        self.publisher.revoke(grant['grant_id'])
        attempt(self.worker, headers, 'revoked', status=401, reason='publisher_credential_unavailable')
        # The publisher credential reaches no other route, with or without Origin.
        self.assertEqual(self.client.post('/api/gateway/v1/originals', json={}, headers=headers).status_code, 403)
        self.assertEqual(self.client.get('/api/gateway/v1/topics/' + self.worker + '/history',
                                         headers=headers).status_code, 401)
        entries = self.home_get('/resources/pair-home', 'Ada')['data']['publications']
        self.assertEqual(entries, [])

    def test_registered_worker_tool_reaches_only_its_topic(self):
        """The per-topic registration a harness adds, served over loopback HTTP."""
        import shutil
        import socket
        import subprocess
        import uvicorn
        node = shutil.which('node')
        if node is None:
            self.skipTest('node is required for the harness registration')
        listener = socket.socket()
        listener.bind(('127.0.0.1', 0))
        base = 'http://127.0.0.1:' + str(listener.getsockname()[1])
        server = uvicorn.Server(uvicorn.Config(self.client.app, lifespan='off', log_level='error'))
        serving = Thread(target=server.run, kwargs={'sockets': [listener]}, daemon=True)
        serving.start()
        self.addCleanup(serving.join, 4)
        self.addCleanup(setattr, server, 'should_exit', True)
        grants = self.root / 'topic-grants'
        selection = {'command': [sys.executable, '-I', str(ROOT / 'adapters/home/home_publisher_mcp.py')],
                     'base': base, 'grants': str(grants)}

        def registration(topic='7'):
            script = ("import { homePublisherRegistration } from " + json.dumps(str(ROOT / 'adapters/home/registration.mjs'))
                      + "; const [selection, topic, home] = process.argv.slice(-3);"
                      + " console.log(JSON.stringify(await homePublisherRegistration(JSON.parse(selection), topic, home) ?? null));")
            done = subprocess.run([node, '--input-type=module', '-e', script, json.dumps(selection), topic, str(self.root)],
                                  capture_output=True, text=True, timeout=20, check=True)
            return json.loads(done.stdout)

        self.assertIsNone(registration())  # No grant: no tool.
        grant = self.publisher.enroll(self.worker, grants / '7.json', 3600)
        registered = registration()
        self.assertIsNone(registration('1'))  # The entry topic on the same host has no grant.
        server_args = registered['server']['args']
        self.assertEqual(registered['server']['command'], '/usr/bin/env')
        self.assertEqual(server_args[:3], ['-i', 'PATH=/usr/bin:/bin', 'HOME=' + str(self.root)])
        self.assertEqual(server_args[-4:], ['--base', base, '--credential', str(grants / '7.json')])
        stored = json.loads((grants / '7.json').read_text())
        for secret in (self.tokens['Muse'], stored['authorization'].split()[1]):
            self.assertNotIn(secret, json.dumps(registered))
        while not server.started:
            time.sleep(.02)
        worker = subprocess.Popen([registered['server']['command'], *server_args], stdin=subprocess.PIPE,
                                  stdout=subprocess.PIPE, text=True)
        self.addCleanup(worker.wait, 5)
        self.addCleanup(worker.stdout.close)
        self.addCleanup(worker.stdin.close)
        ids = iter(range(1, 100))

        def call(name, arguments):
            worker.stdin.write(json.dumps({'jsonrpc': '2.0', 'id': next(ids), 'method': 'tools/call',
                                           'params': {'name': name, 'arguments': arguments}}) + '\n')
            worker.stdin.flush()
            result = json.loads(worker.stdout.readline())['result']
            self.assertNotIn(self.tokens['Muse'], json.dumps(result))
            self.assertNotIn(stored['authorization'], json.dumps(result))
            return result

        def publish(key, title):
            return call('publish', {'expectedRevision': self.revision(), 'idempotencyKey': key,
                                    'args': {'kind': 'note', 'title': title, 'content': 'Synthetic', 'readers': []}})

        read = json.loads(call('read', {})['content'][0]['text'])
        self.assertEqual(read['topic'], self.worker)
        arguments = {'expectedRevision': read['home']['revision'], 'idempotencyKey': 'registered-note',
                     'args': {'kind': 'note', 'title': 'Registered note', 'content': 'Synthetic', 'readers': []}}
        first = call('publish', arguments)
        retry = call('publish', arguments)  # Identical retry: the same Home result, one publication.
        self.assertNotIn('isError', first, first)
        self.assertEqual(retry, first)
        entries = self.home_get('/resources/pair-home', 'Ada')['data']['publications']
        entry, = [e for e in entries if e['title'] == 'Registered note']
        self.assertEqual(entry['author'], 'Muse')  # Home records the being's daimon actor.

        def refused(reason, key):
            before = self.revision()
            result = publish(key, key)
            self.assertEqual((result.get('isError'), result['content'][0]['text']), (True, reason))
            self.assertEqual(self.revision(), before)

        # A grant file whose credential names another topic of the same host.
        (grants / '7.json').write_text(json.dumps({**stored, 'topic': self.entry}))
        refused('wrong_topic', 'same-host-wrong-topic')
        (grants / '7.json').write_text(json.dumps(stored))
        with closing(sqlite3.connect(self.db)) as db, db:
            db.execute("UPDATE sessions SET codex_thread_id='replacement' WHERE id=2")
        refused('topic_changed', 'stale-binding')
        with closing(sqlite3.connect(self.db)) as db, db:
            db.execute("UPDATE sessions SET codex_thread_id='worker' WHERE id=2")
        self.bind('Ada')
        refused('publisher_binding_mismatch', 'human-author')
        self.bind('Muse')
        self.publisher.revoke(grant['grant_id'])
        refused('publisher_credential_unavailable', 'revoked')
        (grants / '7.json').unlink()
        self.assertIsNone(registration())
        titles = [e['title'] for e in self.home_get('/resources/pair-home', 'Ada')['data']['publications']]
        self.assertEqual(titles, ['Registered note'])

    def test_every_topic_of_the_human_holds_a_grant_that_works(self):
        outputs = self.root / 'grants-of-topics'
        file = lambda thread: outputs / f'{thread}.json'
        held = lambda thread: json.loads(file(thread).read_text())
        every = lambda: self.publisher.enroll_all(100, outputs)
        def sql(*statements):
            with closing(sqlite3.connect(self.db)) as db, db:
                for statement in statements:
                    db.execute(statement)
        def whole():
            """Each topic of the chat works with its own file, and there is one record for each."""
            rows = {row['thread_id']: self.provider.identity(row) for row in self.provider.bindings() if row['chat_id'] == 100}
            for thread, topic in rows.items():
                self.assertEqual(self.publisher.works(file(thread), topic), held(thread)['grant_id'])
            self.assertEqual({path.stem for path in (self.root / 'publisher-grants').glob('*.json')},
                             {held(thread)['grant_id'] for thread in rows})
        self.assertEqual(every(), {'enrolled': [1, 7], 'failed': {}})
        self.assertNotIn('expires', held(7))
        self.assertFalse(file(8).exists())  # another human's
        whole()
        # Again, and with the same number in another chat of the same human: nothing is issued.
        sql("INSERT INTO sessions VALUES(5,200,7,100,'elsewhere',0,'Elsewhere',0,'')")
        before = held(7)
        self.assertEqual((every()['enrolled'], held(7)), ([], before))
        # A new topic, one whose grant was revoked and one of another generation.
        self.publisher.revoke(held(1)['grant_id'])
        sql("UPDATE sessions SET codex_thread_id='next' WHERE id=2", "INSERT INTO sessions VALUES(4,100,9,100,NULL,0,'New',0,'')")
        self.assertEqual(every(), {'enrolled': [1, 7, 9], 'failed': {}})
        whole()
        # Cut at each step of a replacement: the next pass ends it, and leaves no record of the cut one.
        import dashboard.home_publisher as module
        class Cut(BaseException):
            pass
        for number, (owner, name) in enumerate(((module.os, 'open'), (module.json, 'dump'), (module.os, 'replace'), (self.publisher, 'revoke'))):
            sql(f"UPDATE sessions SET codex_thread_id='cut-{number}' WHERE id=2")
            real = getattr(owner, name)
            def cut(*args, **more):
                # Of the publisher's own writes only, not of the records'.
                if name in ('open', 'replace') and not str(args[0]).endswith('.json.new'):
                    return real(*args, **more)
                if name == 'dump' and 'authorization' not in args[0]:
                    return real(*args, **more)
                raise Cut
            # As a process that ends there: what would tidy up after an error does not run either.
            with self.subTest(name), patch.object(owner, name, cut), patch.object(Path, 'unlink', lambda *a, **k: None):
                self.assertRaises(Cut, every)
            every()
            whole()
            self.assertFalse((outputs / '7.json.new').exists())
        # A file that is not a whole credential is replaced, whatever it holds.
        for broken in ('', '{', '[]', '{}', json.dumps({**held(1), 'schema': 'other'}), json.dumps({**held(1), 'grant_id': 'f' * 64}),
                       json.dumps({**held(1), 'expires': 0}), json.dumps({**held(1), 'expires': 'never'}),
                       json.dumps(held(1)) + ' ' * 4096):
            with self.subTest(broken=broken[:12]):
                file(1).write_text(broken)
                self.assertEqual(every(), {'enrolled': [1], 'failed': {}})
                whole()
        # One that fails each time leaves one record at most, and works again once it can.
        real = os.replace
        def refused(source, target):
            if str(target).endswith('/7.json'):
                raise OSError
            return real(source, target)
        sql("UPDATE sessions SET codex_thread_id='refused' WHERE id=2")
        with patch.object(module.os, 'replace', refused):
            for _ in range(3):
                self.assertEqual(every(), {'enrolled': [], 'failed': {7: 'OSError'}})
                self.assertLessEqual(len(list((self.root / 'publisher-grants').glob('*.json'))), 3)
        self.assertEqual(every()['enrolled'], [7])
        whole()
        # A revocation that another one holds: told, the others go on, and the next pass ends it.
        sql("UPDATE sessions SET codex_thread_id='busy' WHERE id=1")
        file(9).unlink()
        self.publisher.revoke(next(path.stem for path in (self.root / 'publisher-grants').glob('*.json')
                                   if json.loads(path.read_text())['label'].endswith(':9')))
        with module.lock(self.root / 'publisher-grants/owner-mutation.lock'):
            told = every()
        self.assertEqual((told['enrolled'], list(told['failed'])), ([9], [1]))
        self.assertEqual(every(), {'enrolled': [1], 'failed': {}})
        whole()
        # One that fails is told, and the others go on.
        file(1).unlink()
        file(1).mkdir()
        file(9).unlink()
        told = every()
        self.assertEqual((told['enrolled'], list(told['failed'])), ([9], [1]))

    def test_foreign_topic_is_never_enrolled(self):
        foreign = next(self.provider.identity(row) for row in [
            {'id': 3, 'chat_id': 100, 'thread_id': 8, 'codex_thread_id': 'foreign'}])
        from dashboard.home_publisher import Refusal
        with self.assertRaises(Refusal):
            self.publisher.enroll(foreign, self.root / 'foreign.json', 3600)
        self.assertFalse((self.root / 'foreign.json').exists())

    def test_private_native_credential_is_referenced_and_actor_checked(self):
        native = self.root / 'native.json'
        native.write_text(json.dumps({'actor': 'Muse', 'token': self.tokens['Muse']}))
        native.chmod(0o600)
        self.binding.write_text(json.dumps({'schema': 'dm.home-dac-publisher/v1', 'base': self.base,
                                           'home': 'pair-home', 'actor': 'Muse',
                                           'credential_file': str(native)}))
        _, _, headers = self.enroll(self.worker)
        api = '/api/gateway/v1/topics/' + self.worker + '/home'
        self.assertEqual(self.client.get(api, headers=headers).status_code, 200)
        native.write_text(json.dumps({'actor': 'Ada', 'token': self.tokens['Ada']}))
        response = self.client.get(api, headers=headers)
        self.assertEqual(response.status_code, 503)
        self.assertEqual(response.json()['reason'], 'home_binding_unavailable')


if __name__ == '__main__':
    unittest.main()
