"""Real published Alerts HTTP/SQLite boundaries; Telegram receipt is fictional."""
from contextlib import closing, nullcontext
import concurrent.futures
import hashlib
import http.server
import json
import os
from pathlib import Path
import secrets
import socket
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import unittest
import urllib.error
from unittest.mock import Mock, patch

import jsonschema

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from alerts.client import AlertsUnavailable, Client
from alerts.receiver import Receiver, settle
from alerts import sender
from alerts.private import read_json, write_json
from scripts.topic import bot_message
from dashboard.alerts_told import Told
from alerts.contract import validate
from alerts.notice import LEXICON_PATH, Notices, load as load_notices
from dashboard.app import create_app
from dashboard.menu_attention import attention_projection
from dashboard.provider import ProviderUnavailable
from fastapi.testclient import TestClient

CORE = Path(os.environ.get('ALERTS_CORE_SOURCE', ROOT.parent / 'daimon-alerts')).resolve()


# What Telegram answers of a message that it took.
SAID = 200, {'ok': True, 'result': {'message_id': 17, 'message_thread_id': 7, 'chat': {'id': 100}}}


class NativeProvider:
    human = 100
    receiver = {'interaction': {'chat_id': 100, 'topic_id': 7}}
    binding_bytes = b'fictional receiving authority'
    allowed = True
    def assert_binding(self): pass
    def authorized(self, human): return self.allowed and human == self.human
    def snapshot(self): raise ProviderUnavailable('Native state unavailable')
    def close(self): pass


class NoticeSender:
    token = 'fictional-bot-binding'
    def __init__(self):
        self.calls = []
        self.outcome = {'outcome': 'delivered', 'message_ref': 'message-17', 'destination_ref': 'human-100'}
    def assert_binding(self): pass
    held, outage = (), None
    def settled(self, latest, goes_on): return []
    def forget(self, db, name): pass
    def send(self, name, request, projection, latest, card=None):
        self.calls.append(projection)
        return dict(self.outcome)


class Receiving(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        if not (CORE / 'target/debug/daimon-alerts').is_file():
            raise RuntimeError('Build the published pinned Daimon Alerts runtime before these tests')

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix='telecodex-alerts-')
        self.root = Path(self.tmp.name)
        self.root.chmod(0o700)
        with socket.socket() as stream:
            stream.bind(('127.0.0.1', 0))
            port = stream.getsockname()[1]
        self.base = f'http://127.0.0.1:{port}'
        self.token = self.root / 'token'
        value = secrets.token_urlsafe(32)
        self.token.write_text(value)
        self.token.chmod(0o600)
        actor = dict(actor_id='fixture-receiver', token_sha256=hashlib.sha256(value.encode()).hexdigest(),
            producers=['fixture'], scopes=['human', 'other', 'daimon'], adapters=['telegram'],
            grants=['publish', 'read', 'status', 'acknowledge', 'deliver', *getattr(self, 'extra_grants', [])])
        config = dict(database=str(self.root / 'core.sqlite'), listen=f'127.0.0.1:{port}',
            freshness_seconds=60, max_incidents=1000, retention_seconds=600, actors=[actor],
            routes=[dict(receiving_scope='human', adapter_id='telegram'),
                    dict(receiving_scope='other', adapter_id='telegram')])
        core_config = self.root / 'core.json'
        core_config.write_text(json.dumps(config))
        core_config.chmod(0o600)
        self.process = subprocess.Popen([str(CORE / 'target/debug/daimon-alerts'), 'serve', str(core_config)],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        self.config = dict(state_dir=str(self.root / 'receiving'), origin='https://example.test',
            prefix='/sessions', bot_id=123, alerts=dict(enabled=True, base_url=self.base,
                token_file=str(self.token), receiving_scope='human', adapter_id='telegram', deliver=True,
                human_grace_seconds=0))
        self.provider = NativeProvider()
        self.sender = NoticeSender()
        self.client = Client(self.config['alerts'])
        for _ in range(100):
            try:
                self.client.call('GET', '/v1/status', 'Status')
                break
            except AlertsUnavailable:
                if self.process.poll() is not None:
                    self.fail('Published runtime failed to start')
                time.sleep(.03)
        else:
            self.fail('Published runtime was not ready')
        # A deliberate hold is receipted `withheld` by a revision 1.1 core and `failed` by an older one.
        try:
            self.held = 'withheld' if 'withheld' in self.client.call('GET', '/v1/contract', 'Contract')['receipt_outcomes'] else 'failed'
        except AlertsUnavailable as error:
            self.assertEqual(str(error), 'not_found')
            self.held = 'failed'
        self.receiver = self.make_receiver()
        self.projection = dict(schema='daimon-alerts/v1', producer_id='fixture', incident_id='credit-1',
            operation_id='batch-1', revision=1, receiving_scope='human', phase='index', resource_ref='worker',
            severity='error', problem_code='payment_required', summary='Fictional credit failure.',
            action='Restore credit, then explicitly resume.', source_at=int(time.time()),
            updated_at=int(time.time()), processing_state='open', work_preserved=True)
        self.publish()

    def tearDown(self):
        self.process.terminate()
        self.process.wait(timeout=5)
        self.tmp.cleanup()

    def make_receiver(self):
        return Receiver(self.config, self.provider, client=self.client, sender=self.sender)

    def web(self, config=None, **given):
        """The old web over what the receiver wrote."""
        config = config or self.config
        app = create_app(config, self.provider, lambda raw, bot: int(raw), **given)
        client = TestClient(app, base_url='https://example.test')
        self.addCleanup(client.close)
        return client

    def person(self, language=None):
        """What concerns the person, as it was last selected, in the words of a language."""
        with self.receiver.lock:
            view = self.receiver.view
        return self.receiver.answer(view, *self.receiver.reading(view), language)

    def publish(self, projection=None):
        value = projection or self.projection
        return self.client.call('PUT', f"/v1/incidents/{value['producer_id']}/{value['incident_id']}", 'Acceptance', value)

    def incident(self):
        return self.client.call('GET', '/v1/incidents/fixture/credit-1', 'Incident')

    def test_launcher_attention_is_signed_read_only_and_origin_scoped(self):
        config = {**self.config, 'bot_username':'TestBot', 'miniapp_short_name':'sessions',
                  'launcher_url':'https://pair.example.test/apps/',
                  'alerts':{**self.config['alerts'], 'launcher_origins':['https://apps.example.test']}}
        client = self.web(config)
        self.receiver.tick()
        endpoint = '/api/alerts/attention'
        headers = {'origin':'https://apps.example.test'}
        self.assertEqual(client.get(endpoint).status_code, 405)
        self.assertEqual(client.post(endpoint, json={'init_data':'100'}).status_code, 403)
        self.assertEqual(client.post(endpoint, headers=headers, json={'init_data':'bad'}).status_code, 401)
        self.assertEqual(client.post(endpoint, headers=headers, json={'init_data':'101'}).status_code, 403)
        response = client.post(endpoint, headers=headers, json={'init_data':'100'})
        self.assertEqual(response.status_code, 200)
        value = response.json()
        self.assertEqual(value['symbol'], '🔴')
        self.assertEqual(value['count'], 1)
        self.assertEqual(value['app_url'], 'https://t.me/TestBot/sessions?mode=compact')
        self.assertEqual(value['bot_username'], 'TestBot')
        self.assertNotIn('session_token', value)
        self.assertNotIn('csrf', value)
        self.assertNotIn('set-cookie', response.headers)
        self.assertEqual(set(value['summaries'][0]), {'symbol','summary'})
        # The launcher card reads the human's plain headline; producer text stays diagnostic.
        self.assertEqual(value['summaries'][0]['summary'], self.receiver.notices.headline(self.projection))
        for diagnostic in (self.projection['summary'], self.projection['action'], 'fixture', 'payment_required'):
            self.assertNotIn(diagnostic, value['summaries'][0]['summary'])
        self.assertIn('recargá el crédito', load_notices('es').headline(self.projection))
        # Launcher origins are not accepted on the session/control surfaces.
        self.assertEqual(client.post('/api/session', headers=headers, json={'init_data':'100'}).status_code, 403)
        self.provider.allowed = False
        self.assertEqual(client.post(endpoint, headers=headers, json={'init_data':'100'}).status_code, 403)

    def test_storage_pressure_contract_and_receiving_projection(self):
        value = dict(self.projection, incident_id='storage-1', phase='storage', problem_code='storage_pressure',
                     resource_ref='fictional-host', severity='critical',
                     summary='Root storage critical: 95% used; 4 GiB available.')
        self.publish(value)
        self.receiver.tick()
        snapshot = self.receiver.snapshot()
        item = next(row for row in snapshot['incidents'] if row['projection']['incident_id'] == value['incident_id'])
        self.assertEqual(item['projection']['severity'], 'critical')
        self.assertEqual(item['projection']['problem_code'], 'storage_pressure')
        self.assertEqual(self.sender.calls[-1]['summary'], value['summary'])

    def test_closed_contract_and_credential_boundaries(self):
        for changed in [dict(self.projection, revision=True), dict(self.projection, summary='private\nraw'),
                        dict(self.projection, raw_provider_error='secret'), dict(self.projection, schema='other/v1')]:
            with self.assertRaises(ValueError): validate(changed, 'IncidentInput')
        self.token.chmod(0o644)
        with self.assertRaises(AlertsUnavailable): Client(self.config['alerts'])
        self.token.chmod(0o600)
        link = self.root / 'symlink'
        link.symlink_to(self.token)
        with self.assertRaises(OSError): Client({**self.config['alerts'], 'token_file': str(link)})
        for base in ['https://example.test', 'http://localhost:8791', self.base + '/private', self.base + '?token=x']:
            with self.assertRaises(ValueError): Client({**self.config['alerts'], 'base_url': base})
        self.assertEqual(self.receiver.db_path.stat().st_mode & 0o077, 0)

    def test_scope_claim_receipt_resolution_and_restart(self):
        self.publish(dict(self.projection, incident_id='foreign', receiving_scope='other'))
        self.receiver.tick()
        self.assertEqual(self.receiver.snapshot()['state'], 'available')
        self.assertEqual(self.receiver.snapshot()['observer_state'], 'unobserved')
        self.assertEqual(len(self.receiver.snapshot()['incidents']), 1)
        self.assertEqual(len(self.sender.calls), 1)
        self.assertEqual(self.incident()['deliveries'][0]['state'], 'delivered')
        self.receiver = self.make_receiver()
        self.receiver.tick()
        self.assertEqual(len(self.sender.calls), 1)
        Told(self.config, self.provider).acknowledge('fixture', 'credit-1', 'same-request')
        Told(self.config, self.provider).acknowledge('fixture', 'credit-1', 'same-request')
        self.assertEqual(len(self.incident()['acknowledgments']), 1)
        with self.assertRaises(AlertsUnavailable): Told(self.config, self.provider).acknowledge('fixture', 'foreign', 'no')
        self.publish(dict(self.projection, revision=2, processing_state='resolved'))
        self.receiver.tick()
        # A resolution leaves the human's view silently: no resolution notice is sent.
        self.assertEqual(len(self.sender.calls), 1)
        resolution = [d for d in self.incident()['deliveries'] if d['projection']['processing_state'] == 'resolved']
        self.assertEqual([d['state'] for d in resolution], [self.held])
        local = {d['delivery_id']: d for d in self.receiver.snapshot()['local_deliveries']}
        self.assertEqual(local[resolution[0]['delivery_id']]['withheld_reason'], 'resolution_silent')
        self.assertEqual(self.receiver.snapshot()['incidents'], [])
        self.assertEqual(self.receiver.snapshot()['resolved_incidents'][0]['projection']['processing_state'], 'resolved')

    def test_parallel_receivers_and_ambiguous_send_do_not_repeat(self):
        self.receiver = self.core()
        other = self.make_receiver()
        with concurrent.futures.ThreadPoolExecutor(max_workers=2) as pool:
            list(pool.map(lambda receiver: receiver.tick(), [self.receiver, other]))
        self.assertEqual(len(self.asked('notice')), 1)
        self.assertEqual(self.incident()['deliveries'][0]['state'], 'uncertain')
        self.stands('in_doubt')
        self.receiver = self.make_receiver()
        self.receiver.tick()
        self.assertEqual(len(self.asked('notice')), 1)
        self.assertEqual(self.receiver.snapshot()['local_deliveries'][0]['outcome'], 'uncertain')

    def test_lost_claim_reply_and_revocation_before_send(self):
        original = self.client.call
        def lost(method, path, shape, value=None):
            result = original(method, path, shape, value)
            if path.endswith('/claim'): raise AlertsUnavailable('operation_unconfirmed')
            return result
        self.client.call = lost
        self.receiver.tick()
        self.assertEqual(self.sender.calls, [])
        self.assertEqual(self.incident()['deliveries'][0]['state'], 'uncertain')
        self.client.call = original
        self.make_receiver().tick()
        # The service has it as claimed by this attempt, of which nothing was offered: it is told, once.
        self.assertEqual(len(self.sender.calls), 1)
        self.make_receiver().tick()
        self.assertEqual(len(self.sender.calls), 1)
        # A new recurrence receives a new incident, preserving the operation.
        self.publish(dict(self.projection, incident_id='credit-2'))
        def revoke(method, path, shape, value=None):
            result = original(method, path, shape, value)
            if path.endswith('/claim'): self.provider.allowed = False
            return result
        self.client.call = revoke
        self.receiver.tick()
        self.assertEqual(len(self.sender.calls), 1)
        self.assertEqual(self.receiver.snapshot()['state'], 'unavailable')
        # It is told once the person is let in again, and not before.
        self.client.call = original
        self.receiver.tick()
        self.assertEqual(len(self.sender.calls), 1)
        self.provider.allowed = True
        self.receiver.tick()
        self.receiver.tick()
        self.assertEqual([p['incident_id'] for p in self.sender.calls], ['credit-1', 'credit-2'])

    def test_lost_receipt_reply_reconciles_without_telegram_replay(self):
        original = self.client.call
        def lost(method, path, shape, value=None):
            if path.endswith('/receipt'): raise AlertsUnavailable('service_unavailable')
            return original(method, path, shape, value)
        self.client.call = lost
        self.receiver.tick()
        self.assertEqual(len(self.sender.calls), 1)
        self.assertEqual(self.incident()['deliveries'][0]['state'], 'uncertain')
        self.client.call = original
        self.make_receiver().tick()
        self.assertEqual(len(self.sender.calls), 1)
        self.assertEqual(self.incident()['deliveries'][0]['state'], 'delivered')

    def test_pagination_is_bounded_and_does_not_hide_active_work_as_idle(self):
        for i in range(201): self.publish(dict(self.projection, incident_id=f'incident-{i}'))
        self.receiver.deliver = False
        self.receiver.tick()
        self.assertEqual(len(self.receiver.snapshot()['incidents']), 200)
        self.assertTrue(self.receiver.snapshot()['truncated'])
        with self.receiver.lock: self.receiver.view['observed_at'] = time.time() - 120
        self.assertEqual(self.receiver.snapshot()['state'], 'stale')

    def test_dashboard_alerts_survive_native_failure_and_keep_receiving_auth(self):
        self.receiver.deliver = False
        self.receiver.tick()
        client = self.web()
        self.assertEqual(client.get('/api/alerts').status_code, 401)
        headers = {'origin': 'https://example.test'}
        session = client.post('/api/session', json={'init_data': '100'}, headers=headers).json()
        headers['authorization'] = 'Bearer ' + session['session_token']
        self.assertEqual(client.get('/api/state', headers=headers).status_code, 503)
        response = client.get('/api/alerts', headers=headers)
        self.assertEqual(response.status_code, 200)
        self.assertEqual(response.json()['incidents'][0]['projection']['problem_code'], 'payment_required')
        self.assertNotIn(self.token.read_text(), response.text)
        body = dict(producer_id='fixture', incident_id='credit-1', request_id='ack-from-phone')
        self.assertEqual(client.post('/api/alerts/acknowledge', json=body, headers=headers).status_code, 403)
        headers['x-dashboard-csrf'] = response.json()['csrf']
        self.assertEqual(client.post('/api/alerts/acknowledge', json=body, headers=headers).status_code, 200)
        bad_origin = {**headers, 'origin': 'https://foreign.test'}
        self.assertEqual(client.post('/api/alerts/acknowledge', json=body, headers=bad_origin).status_code, 403)
        for invalid in [list(body), {**body, 'incident_id': '../foreign'}, {**body, 'token': 'no'}]:
            self.assertEqual(client.post('/api/alerts/acknowledge', json=invalid, headers=headers).status_code, 400)
        self.provider.allowed = False
        self.assertEqual(client.get('/api/alerts', headers=headers).status_code, 401)
        self.assertEqual(client.post('/api/alerts/acknowledge', json=body, headers=headers).status_code, 401)

    def test_telegram_split_preserves_sessions_without_adapter_or_bot_token(self):
        from dashboard.companion import Grants, authority
        from alerts.private import write_json
        from dashboard.provider import Provider
        from dashboard.telegram_split import prepare
        from alerts.meter import Meter
        from scripts.bot_traffic import Journal, private_token

        root = self.root / 'split'
        root.mkdir(mode=0o700)

        def profile(name, content):
            path = root / name
            path.write_text(content)
            path.chmod(0o600)
            return path

        token = profile('bot-key', '123:' + 'synthetic_only_' * 4)
        socket_path = root / 'absent-owner.sock'
        db_path = root / 'gateway.sqlite'
        with closing(sqlite3.connect(db_path)) as db, db:
            db.executescript('CREATE TABLE users(tg_user_id int, allowed int); INSERT INTO users VALUES(100,1);')
        owner = f'[session_control]\nsocket_path="{socket_path}"\nhuman_id=100\n'
        general = '[interaction]\nchat_id=100\ntopic_id=7\n'
        state = f'db_path="{db_path}"\n'
        before_config = f'[telegram]\napi_base="http://127.0.0.1:8081"\nbot_token_file="{token}"\n'
        old_profile = profile('embedded.toml', state + owner + general + before_config)
        gateway_profile = profile('gateway.toml', state + owner + general + '[telegram]\nexternal_polling=true\n')
        adapter_profile = profile('adapter.toml', owner + before_config + 'external_polling=true\n')
        meter = profile('meter.toml', f'port=8081\ntoken_file="{token}"\nstate_dir="{root}/meter"\n')
        journal = Journal(root / 'meter')
        self.addCleanup(journal.close)
        journal.bind_bot(private_token(token).hex())
        grants = root / 'grants'
        config = {**self.config, 'bot_username': 'FixtureBot', 'receiver_config': str(old_profile),
                  'alerts': {**self.config['alerts'], 'core': {'flag_store': '/fictional'}},
                  'state_dir': str(root / 'sessions'), 'traffic': {'enabled': True, 'meter_config': str(meter)},
                  'companion': {'enabled': True, 'grants_dir': str(grants)}}
        legacy = Provider(config)
        device_token = secrets.token_urlsafe(32)
        write_json(grants / (hashlib.sha256(device_token.encode()).hexdigest() + '.json'),
                   {'schema':'telecodex.companion-grant/v1', 'scope':'interaction_only',
                    'authority':authority(config, legacy), 'human':100, 'expires':int(time.time())+3600,
                    'csrf':secrets.token_urlsafe(32)})
        receiver = Receiver(config, legacy)
        with receiver.database() as db:
            db.execute("INSERT INTO attempts VALUES('held','request-held','sending',NULL,1)")
        traffic = Meter(config, legacy, health=lambda:{'ok':True,'dropped_records':0})
        old_app = create_app(config, legacy, lambda raw, bot: int(raw))
        old_browser = TestClient(old_app, base_url='https://example.test')
        self.addCleanup(old_browser.close)
        origin = {'origin':'https://example.test'}
        token_result = old_browser.post('/api/session', json={'init_data':'100'}, headers=origin)
        old_session = token_result.json()['session_token']
        migration = root / 'split.json'
        prepare(config, gateway_profile, adapter_profile, migration)
        new_config = {**config, 'receiver_config':str(gateway_profile), 'telegram_split_binding':str(migration)}
        token.unlink()  # The migrated web process can no longer open the Telegram credential.
        candidate = Provider(new_config)
        self.assertEqual(authority(config, legacy), authority(new_config, candidate))
        self.assertEqual(Grants(new_config, candidate).authenticate(device_token)['human'], 100)
        new_alerts = Receiver(new_config, candidate)
        with new_alerts.database() as db:
            self.assertEqual(tuple(db.execute("SELECT request_id,state FROM attempts WHERE delivery_id='held'").fetchone()),
                             ('request-held','sending'))
        new_traffic = Meter(new_config, candidate, health=lambda:{'ok':True,'dropped_records':0})
        self.assertEqual(traffic.state['binding'], new_traffic.state['binding'])
        new_app = create_app(new_config, candidate)
        new_browser = TestClient(new_app, base_url='https://example.test')
        self.addCleanup(new_browser.close)
        headers = {**origin, 'authorization':'Bearer ' + old_session}
        self.assertEqual(new_browser.get('/api/alerts', headers=headers).status_code, 200)
        self.assertEqual(new_browser.get('/api/alerts', headers=origin).status_code, 401)
        record = json.loads(migration.read_text())
        write_json(migration, {**record, 'human':999})
        self.assertEqual(new_browser.get('/api/alerts', headers=headers).status_code, 503)

    def test_journal_binding_and_live_credential_changes_fail_closed(self):
        original = self.config['alerts']['receiving_scope']
        self.config['alerts']['receiving_scope'] = 'other'
        with self.assertRaises(ValueError): self.make_receiver()
        self.config['alerts']['receiving_scope'] = original
        self.token.write_text(secrets.token_urlsafe(32))
        self.receiver.tick()
        self.assertEqual(self.receiver.snapshot()['error'], 'credential_binding_changed')

    def core(self, **last_resort):
        """A receiver that tells by the core: its `daimon-engine-flag` is a file that keeps notices as that one does, for the
        store whose identity is what the file of the store says. `says` has it answer something else."""
        self.answers = self.root / 'answers.json'
        self.answers.write_text('{}')
        flag = self.root / 'flag'
        flag.write_text(f'''#!/usr/bin/python3
import json, pathlib, sys
root = pathlib.Path({str(self.root)!r})
store, args = pathlib.Path(sys.argv[1]), sys.argv[2:]
with open(root / 'asked', 'a') as asked: asked.write(json.dumps(args) + chr(10))
said = json.loads((root / 'answers.json').read_text())
if said.get('all') == 'down' or not store.exists(): sys.exit(1)
if args == ['identity']: print(json.dumps(store.read_text() or None)); sys.exit()
of, identity, command, *rest = args
assert of == 'of'
if identity != store.read_text(): print(json.dumps(dict(state='another_store'))); sys.exit()
if said.get(command) == 'down': sys.exit(1)
if command in said: print(json.dumps(said[command])); sys.exit()
if command.startswith('bot-'): print('null'); sys.exit()
kept = root / ('notices-' + identity)
notices = json.loads(kept.read_text()) if kept.exists() else dict()
one = notices.get(rest[1])
if command == 'notice' and one is None: one = notices[rest[1]] = dict(text=rest[2], state='written')
if command == 'notice': assert one['text'] == rest[2]
if command == 'notice-withdraw' and one and one['state'] == 'written': one['state'] = 'withdrawn'
kept.write_text(json.dumps(notices))
print(json.dumps(dict(state=one['state'] if one else 'none')))
''')
        flag.chmod(0o700)
        self.store = self.root / 'flag.sqlite'
        self.store.write_text('first')
        self.config['alerts']['core'] = {'flag_store': str(self.store), **({'last_resort': last_resort} if last_resort else {})}
        patched = patch('alerts.sender.FLAG', flag)
        patched.start()
        self.addCleanup(patched.stop)
        self.sender, self.config['state_dir'] = None, str(self.root / 'by-the-core')
        return self.make_receiver()

    def says(self, **answers):
        """What the flag answers from now on to each command, or to `all`. None: what it keeps."""
        self.answers.write_text(json.dumps({k.replace('_', '-'): v for k, v in answers.items()}))

    def stands(self, state, of='first'):
        """The entry did this with all that were written."""
        kept = self.root / f'notices-{of}'
        kept.write_text(json.dumps({name: {**one, 'state': state if one['state'] != 'withdrawn' else 'withdrawn'}
                                    for name, one in json.loads(kept.read_text()).items()}))

    def asked(self, command):
        rows = [json.loads(line) for line in (self.root / 'asked').read_text().splitlines()] if (self.root / 'asked').exists() else []
        return [row[3:] for row in rows if row[0] == 'of' and row[2] == command]

    def bot(self, *replies):
        """A Telegram that answers these in order: (code, body), or None, which breaks the answer."""
        calls, replies = [], list(replies)
        class Handler(http.server.BaseHTTPRequestHandler):
            def do_POST(handler):
                calls.append(json.loads(handler.rfile.read(int(handler.headers['Content-Length']))))
                reply = replies.pop(0)
                if reply is None:
                    return handler.connection.close()
                raw = json.dumps(reply[1]).encode()
                handler.send_response(reply[0])
                handler.send_header('Content-Length', str(len(raw)))
                handler.end_headers()
                handler.wfile.write(raw)
            def log_message(handler, *args): pass
        server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Handler)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        token = self.root / 'bot-token'
        token.write_text('123:fictional')
        token.chmod(0o600)
        return calls, {'token_file': str(token), 'api_base': f'http://127.0.0.1:{server.server_port}'}

    def state(self, receiver):
        [local] = receiver.snapshot()['local_deliveries']
        return self.incident()['deliveries'][0]['state'], local['told']

    def older(self, receiver, seconds):
        with receiver.database() as db:
            db.execute('UPDATE given SET at=at-?, waits=waits-?', (seconds, seconds))
            db.execute('UPDATE outage SET at=at-?, again=max(0, again-?)', (seconds, seconds))
            db.execute('UPDATE attempts SET updated=updated-?', (seconds,))

    def given(self, receiver):
        with receiver.database() as db:
            return [dict(row) for row in db.execute('SELECT * FROM given ORDER BY at, delivery_id')]

    def reasons(self, receiver):
        return [d.get('withheld_reason') for d in receiver.snapshot()['local_deliveries']]

    def outage(self, receiver):
        return receiver.snapshot()['outage']['told']

    def unknown(self, receiver):
        return patch.object(receiver, 'incident_of', side_effect=AlertsUnavailable('service_unavailable'))

    def test_the_core_tells_it_once_and_how_it_went_is_read_later(self):
        receiver = self.core()
        receiver.tick()
        self.assertEqual(self.state(receiver), ('uncertain', 'not_known'))
        [[key, name, text]] = self.asked('notice')
        self.assertEqual(key, '100:7')
        for diagnostic in (self.projection['summary'], self.projection['action'], 'fixture', 'payment_required'):
            self.assertNotIn(diagnostic, text)
        # It waits for the entry for as long as its day lasts, also after a restart and with no answer. It is offered once.
        receiver = self.make_receiver()
        self.older(receiver, sender.WAIT)
        for state in ('written', 'down', 'taken', 'pending'):
            self.says(**({'all': 'down'} if state == 'down' else {}))
            if state != 'down':
                self.stands(state)
            receiver.tick()
            self.assertEqual(self.state(receiver), ('uncertain', 'not_known'), state)
        self.stands('delivered')
        receiver.tick()
        receiver.tick()
        self.assertEqual(self.state(receiver), ('delivered', 'core'))
        self.assertEqual((len(self.asked('notice')), self.asked('notice-withdraw'), self.given(receiver)), (1, [], []))

    # What is said of it, at each cut between reading, claiming, offering and answering.

    def resolve(self, **changes):
        self.publish({**self.projection, 'revision': 2, 'processing_state': 'resolved', 'updated_at': self.projection['updated_at'] + 1, **changes})

    def said(self, receiver):
        """For each one offered, whether its words say that nothing was lost, that it is not known, or neither."""
        words = receiver.notices.languages[receiver.notices.language]
        return ['safe' if words['work_preserved'] in text else 'doubt' if words['work_unconfirmed'] in text else '' for _, _, text in self.asked('notice')]

    def test_what_is_offered_is_said_as_it_is_then(self):
        loss, safe = {'work_preserved': False}, {}
        for changes, then in ((None, 'safe'), ('unknown', 'doubt'), (loss, 'doubt'), (safe, None)):
            for cut in ('claimed', 'not written'):
                with self.subTest(changes=changes, cut=cut):
                    self.tearDown()
                    self.setUp()
                    receiver = self.core()
                    def happens():
                        if isinstance(changes, dict):
                            self.resolve(**changes)
                    if cut == 'claimed':
                        # It changes as it is claimed, after it was read for that.
                        call = self.client.call
                        def claims(method, route, *rest):
                            said = call(method, route, *rest)
                            if route.endswith('/claim'):
                                happens()
                                if changes == 'unknown':
                                    self.client.call = lambda *_: (_ for _ in ()).throw(AlertsUnavailable('service_unavailable'))
                            return said
                        self.client.call = claims
                        receiver.tick()
                        self.client.call = call
                    else:
                        # The first offer does not get there: its words are of then, and are not kept for later.
                        self.says(notice='down')
                        receiver.tick()
                        (self.root / 'asked').unlink()
                        self.says()
                        happens()
                        receiver = self.make_receiver()
                        if changes == 'unknown':
                            with self.unknown(receiver):
                                receiver.settle()
                        else:
                            receiver.settle()
                    self.assertEqual(self.said(receiver), [then] if then else [])
                    if then is None:
                        receiver.tick()
                        self.assertIn('already_resolved', self.reasons(receiver))
                        self.assertEqual((self.incident()['deliveries'][0]['state'], self.given(receiver)), (self.held, []))

    def cut(self, receiver, where):
        """This process ends: before the service has its claim, once it has it and nobody read the answer, or once it was
        read and nothing was offered."""
        class End(BaseException): pass
        call = self.client.call
        def ends(method, route, *rest):
            if where == 'before' and route.endswith('/claim'):
                raise End
            said = call(method, route, *rest)
            if where == 'answer' and route.endswith('/claim'):
                raise End
            return said
        self.client.call = ends
        finish = patch.object(receiver, 'finish', side_effect=End) if where == 'offer' else nullcontext()
        try:
            with finish, self.assertRaises(End):
                receiver.tick()
        finally:
            self.client.call = call
        self.assertEqual(self.asked('notice'), [])

    def test_one_that_was_cut_before_it_was_offered_is_told_once(self):
        loss, safe = {'work_preserved': False}, {}
        for where in ('before', 'answer', 'offer'):
            for changes, then in ((None, 'safe'), (loss, 'doubt'), (safe, None)):
                with self.subTest(where=where, changes=changes):
                    self.tearDown()
                    self.setUp()
                    receiver = self.core()
                    self.cut(receiver, where)
                    self.assertEqual(self.incident()['deliveries'][0]['state'], 'pending' if where == 'before' else 'uncertain')
                    if changes is not None:
                        self.resolve(**changes)
                    receiver = self.make_receiver()
                    self.older(receiver, 180)
                    receiver.tick()
                    self.assertEqual(self.said(receiver), [then] if then else [])
                    # Its answer is lost too, and it starts again: nothing of it is said twice.
                    self.stands('delivered') if then else None
                    receipt = patch.object(receiver, 'receipt', side_effect=AlertsUnavailable('service_unavailable'))
                    with receipt:
                        receiver.tick()
                    receiver = self.make_receiver()
                    receiver.tick()
                    receiver.tick()
                    self.assertEqual(len(self.asked('notice')), 1 if then else 0)
                    ended = next(d for d in self.incident()['deliveries'] if d['projection']['processing_state'] == 'open')
                    self.assertEqual(ended['state'], 'delivered' if then else self.held)
                    self.assertEqual((receiver.snapshot()['deliveries_unknown'], self.given(receiver)), ([], []))

    def test_one_that_was_to_be_withheld_ends_so_after_a_cut(self):
        for where in ('before', 'answer', 'offer'):
            with self.subTest(where=where):
                self.tearDown()
                self.setUp()
                self.resolve()
                receiver = self.core()
                self.cut(receiver, where)
                receiver = self.make_receiver()
                receiver.tick()
                receiver.tick()
                self.assertEqual(self.asked('notice'), [])
                self.assertEqual({d['state'] for d in self.incident()['deliveries']}, {self.held})

    def test_one_that_is_of_another_or_that_was_replaced_is_left(self):
        receiver = self.core()
        self.cut(receiver, 'before')
        name = self.incident()['deliveries'][0]['delivery_id']
        # Another receiver claimed it meanwhile.
        self.client.call('POST', f'/v1/deliveries/{name}/claim', 'Claim', {'request_id': 'another'})
        receiver = self.make_receiver()
        receiver.tick()
        self.older(receiver, 3600)
        receiver.tick()
        self.assertEqual((self.asked('notice'), receiver.snapshot()['deliveries_unknown']), ([], []))
        self.tearDown()
        self.setUp()
        receiver = self.core()
        self.cut(receiver, 'before')
        # A graver one of its incident takes its place: that one is told, and this one waits for nobody.
        self.publish({**self.projection, 'revision': 2, 'severity': 'critical'})
        receiver = self.make_receiver()
        self.older(receiver, 3600)
        receiver.tick()
        receiver.tick()
        self.assertEqual((len(self.asked('notice')), receiver.snapshot()['deliveries_unknown']), (1, []))

    def test_what_nobody_can_prove_is_seen_until_somebody_settles_it_and_is_never_told_again(self):
        receiver = self.core()
        self.cut(receiver, 'answer')
        receiver = self.make_receiver()
        name = self.incident()['deliveries'][0]['delivery_id']
        with receiver.database() as db:
            db.execute("UPDATE attempts SET state='claim_unconfirmed'")  # Of a release that told them without `given`.
        self.resolve(work_preserved=False)
        receiver.tick()
        self.assertEqual(receiver.snapshot()['deliveries_unknown'], [])
        self.assertEqual(settle(self.config, name, 'failed'), 'not_unknown', 'it is not known yet that no look settles it')
        self.older(receiver, 3600)
        for _ in range(2):
            receiver = self.make_receiver()
            receiver.tick()
            self.assertEqual(receiver.snapshot()['deliveries_unknown'], [name])
            [said] = json.loads(receiver.daimon_report_path.read_text())['incidents']
            self.assertEqual((said['incident_id'], said['problem_code'], said['work_preserved']), (name, 'notification_unavailable', False))
        with self.assertRaises(ValueError):
            settle(self.config, name, 'delivered')
        self.assertEqual([settle(self.config, name, 'failed') for _ in range(2)], ['decided'] * 2)
        self.assertEqual(self.attempt(receiver, name)['receipt'], None, 'the command ends none')
        receiver.tick()
        receiver.tick()
        self.assertEqual((settle(self.config, name, 'failed'), settle(self.config, name, 'uncertain')), ('settled', 'not_unknown'))
        self.assertEqual((receiver.snapshot()['deliveries_unknown'], json.loads(receiver.daimon_report_path.read_text())['incidents']), ([], []))
        ended = next(d for d in self.incident()['deliveries'] if d['delivery_id'] == name)
        self.assertEqual((ended['state'], self.asked('notice')), ('failed', []))

    def attempt(self, receiver, name):
        with receiver.database() as db:
            return dict(db.execute('SELECT * FROM attempts WHERE delivery_id=?', (name,)).fetchone())

    def test_of_who_settles_one_and_who_tells_it_the_first_alone_ends_it(self):
        for where in ('before', 'answer'):
            for first in ('settles', 'tells'):
                with self.subTest(where=where, first=first):
                    self.tearDown()
                    self.setUp()
                    receiver = self.core()
                    self.cut(receiver, where)
                    receiver = self.make_receiver()
                    self.older(receiver, 3600)
                    name = self.incident()['deliveries'][0]['delivery_id']
                    send, stands = receiver.sender.send, []
                    def sends(*args, **fields):
                        # The other one comes in at the last step before it is offered, or right after it.
                        if first == 'settles':
                            stands.append(settle(self.config, name, 'failed'))
                        ended = send(*args, **fields)
                        if first == 'tells':
                            stands.append(settle(self.config, name, 'failed'))
                        return ended
                    with patch.object(receiver.sender, 'send', side_effect=sends):
                        receiver.tick()
                    self.assertEqual(stands, ['decided' if first == 'settles' else 'told'])
                    self.stands('delivered') if first == 'tells' else None
                    for _ in range(2):
                        receiver = self.make_receiver()
                        receiver.tick()
                    self.assertEqual(len(self.asked('notice')), 0 if first == 'settles' else 1)
                    self.assertEqual(self.incident()['deliveries'][0]['state'], 'failed' if first == 'settles' else 'delivered')
                    self.assertEqual((self.given(receiver), receiver.snapshot()['deliveries_unknown']), ([], []))

    def test_one_that_is_withheld_after_it_was_settled_ends_as_it_was_settled(self):
        self.resolve()
        receiver = self.core()
        self.cut(receiver, 'answer')
        receiver = self.make_receiver()
        self.older(receiver, 3600)
        [name], ended, stands = [d['delivery_id'] for d in self.incident()['deliveries'] if d['state'] == 'uncertain'], receiver.ended, []
        def ends(delivery_id, outcome):
            stands.append(settle(self.config, name, 'uncertain')) if delivery_id == name else None
            return ended(delivery_id, outcome)
        with patch.object(receiver, 'ended', side_effect=ends):
            receiver.tick()
        self.assertEqual(stands, ['decided'])
        receiver.tick()
        self.assertEqual((json.loads(self.attempt(receiver, name)['receipt'])['outcome'], self.asked('notice')), ('uncertain', []))

    def test_one_settled_that_waits_at_the_service_ends_there_and_is_never_told(self):
        for answers in (True, False):
            with self.subTest(answers=answers):
                self.tearDown()
                self.setUp()
                receiver = self.core()
                self.cut(receiver, 'before')
                receiver = self.make_receiver()
                with receiver.database() as db:
                    db.execute("UPDATE attempts SET state='claim_unconfirmed'")  # Of a release that wrote it so.
                self.older(receiver, 3600)
                name = self.incident()['deliveries'][0]['delivery_id']
                self.assertEqual(self.incident()['deliveries'][0]['state'], 'pending')
                self.assertEqual(settle(self.config, name, 'failed'), 'decided')
                call = self.client.call
                if not answers:  # The service does not take it for now, and it is kept for as long as that lasts.
                    def no(method, route, *rest):
                        if name in route:
                            raise AlertsUnavailable('claim_conflict')
                        return call(method, route, *rest)
                    self.client.call = no
                receiver.tick()
                self.client.call = call
                self.assertEqual(self.attempt(receiver, name)['state'], 'receipted' if answers else 'refused')
                self.assertEqual(self.incident()['deliveries'][0]['state'], 'failed' if answers else 'pending')
                # A month later, with others that came since and after starting again.
                self.older(receiver, 31 * 86400)
                self.publish({**self.projection, 'incident_id': 'another'})
                for _ in range(2):
                    receiver = self.make_receiver()
                    receiver.tick()
                self.assertNotIn(name, [row[1] for row in self.asked('notice')])
                self.assertEqual(len(self.asked('notice')), 1)

    def test_one_that_ended_at_the_service_is_closed_here_and_one_of_another_is_kept(self):
        for outcome, state in (('failed', 'closed'), (None, 'not_dispatched')):
            with self.subTest(outcome=outcome):
                self.tearDown()
                self.setUp()
                receiver = self.core()
                self.cut(receiver, 'before')
                name = self.incident()['deliveries'][0]['delivery_id']
                self.client.call('POST', f'/v1/deliveries/{name}/claim', 'Claim', {'request_id': 'another'})
                if outcome:
                    self.client.call('PUT', f'/v1/deliveries/{name}/receipt', 'Delivery', {'request_id': 'another', 'outcome': outcome})
                receiver = self.make_receiver()
                receiver.tick()
                self.assertEqual((self.attempt(receiver, name)['state'], self.asked('notice')), (state, []))

    def test_those_that_are_closed_take_no_turn_of_the_receipts_to_give(self):
        receiver, call = self.core(), self.client.call
        with receiver.database() as db:
            for n in range(10):
                db.execute("INSERT INTO attempts VALUES(?,?,'closed',?,?)",
                           (f'{n:064x}', f'{n:032x}', json.dumps({'request_id': f'{n:032x}', 'outcome': 'failed'}), int(time.time()) - 100))
        def ended(method, route, *rest):
            # What the service says of those: each ended there by another request.
            if route.startswith('/v1/deliveries/' + '0' * 60):
                if route.endswith('/receipt'):
                    raise AlertsUnavailable('claim_conflict')
                return {'dispatch_allowed': False, 'state': 'failed'}
            return call(method, route, *rest)
        self.client.call = ended
        receiver.tick()
        self.stands('delivered')
        with patch.object(receiver, 'receipt', side_effect=AlertsUnavailable('service_unavailable')):
            receiver.tick()
        receiver.tick()
        self.assertEqual((self.incident()['deliveries'][0]['state'], len(self.asked('notice'))), ('delivered', 1))

    def test_one_that_the_service_does_not_have_is_asked_once(self):
        receiver = self.core()
        self.cut(receiver, 'answer')
        receiver = self.make_receiver()
        name, call, asked = self.incident()['deliveries'][0]['delivery_id'], self.client.call, []
        def none(method, route, *rest):
            if name in route:
                asked.append(route)
                raise AlertsUnavailable('not_found')
            said = call(method, route, *rest)
            return {**said, 'items': []} if route.startswith('/v1/deliveries?') else said
        self.client.call = none
        for _ in range(3):
            receiver.tick()
        self.older(receiver, 3600)
        receiver.tick()
        self.assertEqual((len(asked), receiver.snapshot()['deliveries_unknown'], self.asked('notice')), (1, [name], []))

    def test_one_that_is_there_is_not_offered_again_and_changes_only_if_what_it_says_is_not_so(self):
        receiver = self.core()
        receiver.tick()
        name = self.asked('notice')[0][1]
        with self.unknown(receiver):
            receiver.settle()
        self.assertEqual((self.said(receiver), self.asked('notice-withdraw')), (['safe'], []))
        self.resolve(work_preserved=False)
        receiver.settle()
        self.assertEqual([row[1] for row in self.asked('notice')], [name, name + '-loss'])
        self.assertEqual((self.said(receiver), len(self.asked('notice-withdraw'))), (['safe', 'doubt'], 1))
        receiver.settle()
        self.stands('delivered')
        receiver.tick()
        self.assertEqual((self.state_of('credit-1'), len(self.asked('notice')), self.given(receiver)), ('delivered', 2, []))

    def test_what_the_entry_took_stays_as_it_was_said(self):
        for changes in ({}, {'work_preserved': False}):
            with self.subTest(changes=changes):
                self.tearDown()
                self.setUp()
                receiver = self.core()
                receiver.tick()
                self.resolve(**changes)
                self.says(**{'notice_withdraw': {'state': 'taken'}})  # As it is taken back.
                receiver.settle()
                self.says()
                self.assertEqual(self.waits_for(receiver), {'taken'})
                self.stands('delivered')
                receiver.settle()
                self.assertEqual((len(self.asked('notice')), self.given(receiver)), (1, []))
                self.assertIn('core', {d['told'] for d in receiver.snapshot()['local_deliveries']})

    def test_what_ended_before_it_was_taken_is_withheld(self):
        receiver = self.core()
        receiver.tick()
        self.resolve()
        # It is known, but the service does not say yet if it takes that.
        call = self.client.call
        self.client.call = lambda method, route, *rest: call(method, route, *rest) if route != '/v1/contract' else (
            _ for _ in ()).throw(AlertsUnavailable('service_unavailable'))
        receiver.tick()
        self.assertEqual(self.waits_for(receiver), {'over'})
        self.client.call = call
        for _ in range(2):
            receiver.tick()
        [local] = [d for d in receiver.snapshot()['local_deliveries'] if d.get('withheld_reason') == 'already_resolved']
        self.assertEqual((local['outcome'], local['told'], self.given(receiver)), ('withheld', 'not_told', []))
        self.assertEqual(self.incident()['deliveries'][0]['state'], self.held)

    def test_after_its_day_nothing_more_is_given_or_taken_back(self):
        for way, state, ended in (('core', 'written', ('uncertain', 'not_known')), ('core', 'delivered', ('delivered', 'core')),
                                  ('core', 'withdrawn', ('failed', 'not_told')), ('over', 'withdrawn', ('withheld', 'not_told')),
                                  ('taken', 'pending', ('uncertain', 'not_known')), ('core', 'down', ('uncertain', 'not_known'))):
            with self.subTest(way=way, state=state):
                self.tearDown()
                self.setUp()
                receiver = self.core()
                receiver.tick()
                self.older(receiver, sender.ASKED + 5)
                with receiver.database() as db:
                    db.execute('UPDATE given SET way=?', (way,))
                self.says(**({'all': 'down'} if state == 'down' else {}))
                if state != 'down':
                    self.stands(state)
                receiver.settle()
                [local] = receiver.snapshot()['local_deliveries']
                self.assertEqual((local['outcome'] if local['outcome'] != 'failed' or ended[0] != 'withheld' else 'withheld', local['told']), ended)
                self.assertEqual((len(self.asked('notice')), self.asked('notice-withdraw'), self.given(receiver)), (1, [], []))

    def test_a_day_that_ends_while_its_incident_is_read_ends_it(self):
        for changes, kept in (({}, True), ({'work_preserved': False}, True), (None, False)):
            with self.subTest(changes=changes, kept=kept):
                self.tearDown()
                self.setUp()
                receiver = self.core()
                self.says(**({} if kept else {'notice': 'down'}))
                receiver.tick()
                self.says()
                if changes is not None:
                    self.resolve(**changes)
                clock, whole, before = Mock(wraps=time), receiver.incident_of, len(self.asked('notice'))
                def ages(*args):
                    clock.time = lambda: time.time() + sender.ASKED + 1
                    return whole(*args)
                receiver.incident_of = ages
                with patch.object(sender, 'time', clock):
                    receiver.settle()
                self.assertEqual((len(self.asked('notice')), self.asked('notice-withdraw'), self.given(receiver)), (before, [], []))

    # Where it goes: the store, by its own identity, and the general conversation.

    def test_what_was_given_to_one_store_is_asked_of_no_other(self):
        receiver = self.core()
        receiver.tick()
        away, before = self.root / 'away', len(self.asked('notice'))
        self.resolve(work_preserved=False)
        for restarts in (False, True):
            # Another one in its place, in the same file too: that it has none says nothing of the one that was there.
            self.store.write_text('second')
            receiver = self.make_receiver() if restarts else receiver
            receiver.settle()
            self.assertEqual((len(self.asked('notice')), len(self.asked('notice-withdraw'))), (before, 0))
            receiver.tick()
            self.assertEqual((receiver.snapshot()['deliveries_held'], self.state_of('credit-1')), (1, 'uncertain'))
            self.store.rename(away)  # None is there: it is not known, and none is made.
            receiver.settle()
            self.assertFalse(self.store.exists())
            self.store.write_text('second')
        # What is new goes to the one that is there.
        self.publish({**self.projection, 'incident_id': 'new'})
        receiver.tick()
        self.assertEqual(json.loads((self.root / 'notices-second').read_text()).keys(), {self.incident_of('new')['deliveries'][0]['delivery_id']})
        # The first one comes back, also in another place.
        moved = self.root / 'moved'
        moved.write_text('first')
        self.config['alerts']['core']['flag_store'] = str(moved)
        receiver = self.make_receiver()
        receiver.settle()
        self.assertEqual(self.asked('notice')[-1][1][-5:], '-loss')
        self.assertIn('-loss', (self.root / 'notices-first').read_text())

    def incident_of(self, incident):
        return self.client.call('GET', f'/v1/incidents/fixture/{incident}', 'Incident')

    def state_of(self, incident):
        return self.incident_of(incident)['deliveries'][0]['state']

    def test_one_with_no_store_to_give_it_to_waits_for_one_and_is_then_of_that(self):
        receiver = self.core()
        for there in ('', None):
            self.store.unlink() if there is None else self.store.write_text(there)  # No release that gives it an identity opened it.
            receiver.tick()
            self.assertEqual((self.asked('notice'), [row['store'] for row in self.given(receiver)]), ([], ['']))
            self.assertEqual((receiver.snapshot()['state'], receiver.snapshot()['deliveries_held']), ('available', 1))
        self.store.write_text('first')
        receiver.tick()
        self.assertEqual(([row['store'] for row in self.given(receiver)], len(self.asked('notice'))), (['first'], 1))

    def test_the_general_conversation_is_the_one_of_the_gateway_whoever_the_microphones_are_of(self):
        receiver = self.core()
        for named in (None, {}, {'chat_id': 100}, {'chat_id': -200, 'topic_id': 7}, {'chat_id': 101, 'topic_id': 7}):
            with patch.object(self.provider, 'receiver', {'interaction': named}), self.assertRaises(ValueError):
                self.make_receiver()
        receiver.tick()
        self.assertEqual([row[0] for row in self.asked('notice')], ['100:7'])
        # With another one it is another way: what was given is not asked there.
        with patch.object(self.provider, 'receiver', {'interaction': {'chat_id': 100, 'topic_id': 8}}):
            receiver = self.make_receiver()
            receiver.settle()
            self.publish({**self.projection, 'incident_id': 'new'})
            receiver.tick()
        self.assertEqual([row[0] for row in self.asked('notice')], ['100:7', '100:8'])
        self.assertEqual(receiver.snapshot()['deliveries_held'], 1)

    def installed(self, knows):
        """The one release of the home, and whether it says that it knows what a notice is."""
        entry = self.root / 'releases/one/bin/daimon-entry'
        entry.parent.mkdir(parents=True, exist_ok=True)
        entry.write_text(f'#!/bin/sh\necho \'{json.dumps({"notice": knows})}\'\n')
        entry.chmod(0o700)

    @unittest.skipUnless(os.environ.get('ENGINE_FLAG'), 'needs the program of the flag store')
    def test_with_the_real_flag_store(self):
        receiver = self.core()
        flag = Path(os.environ['ENGINE_FLAG']).resolve()
        ask = lambda *args: json.loads(subprocess.run([flag, self.store, *args], capture_output=True, text=True, check=True).stdout)  # noqa: E731
        with patch.object(sender, 'FLAG', flag), patch.dict(os.environ, DAIMON_CORE_RELEASES=str(self.root / 'releases')):
            # None is made by who tells.
            self.store.unlink()
            receiver.tick()
            self.assertEqual((self.store.exists(), receiver.snapshot()['deliveries_held']), (False, 1))
            ask('owners')
            # While a release is installed that would begin a turn with it, it is not given: it waits, and nothing of it is lost.
            self.installed(knows=False)
            receiver.tick()
            [row] = self.given(receiver)
            self.assertEqual((ask('notice-state', '100:7', row['dedup'])['state'], receiver.sender.held), ('none', {row['delivery_id']}))
            self.installed(knows=True)
            receiver.settle()
            self.assertEqual(receiver.sender.held, set())
            [row] = self.given(receiver)
            stands = lambda name, *of: ask(*of, 'notice-state', '100:7', name)['state']  # noqa: E731
            self.assertEqual((row['store'], stands(row['dedup'])), (ask('identity'), 'written'))
            # Another one in the same place, made in the same file: nothing is done with what the first one has.
            self.resolve(work_preserved=False)
            away = {path: path.read_bytes() for path in self.root.glob('flag.sqlite*')}
            for path in away:
                path.unlink()
            ask('owners')
            self.assertNotEqual(ask('identity'), row['store'])
            for again in (receiver, self.make_receiver()):
                again.settle()
                self.assertEqual(([each['store'] for each in self.given(again)], again.sender.held), ([row['store']], {row['delivery_id']}))
                self.assertEqual([stands(row['dedup'] + end) for end in ('', '-loss')], ['none', 'none'])
            for path in self.root.glob('flag.sqlite*'):
                path.unlink()
            for path, whole in away.items():
                path.write_bytes(whole)
            receiver.settle()
            self.assertEqual([stands(row['dedup'] + end) for end in ('', '-loss')], ['withdrawn', 'written'])
            self.resolve(work_preserved=True, revision=3)
            receiver.settle()
            self.assertEqual((stands(row['dedup'] + '-loss'), self.given(receiver)), ('withdrawn', []))

    # What fails of one holds that one.

    def test_what_fails_of_one_holds_neither_the_others_nor_the_rest_of_the_look(self):
        receiver = self.core()
        receiver.tick()
        old, whole = self.given(receiver)[0]['delivery_id'], receiver.sender.look
        for error in (AlertsUnavailable('core_unavailable'), OSError('no such file'), ValueError('not read'), ProviderUnavailable('no')):
            with self.subTest(error=error):
                def look(name, *rest):
                    if name == old:
                        raise error
                    return whole(name, *rest)
                receiver.sender.look = look
                new = type(error).__name__.lower()
                self.publish({**self.projection, 'incident_id': new})
                receiver.daimon_report_path.unlink()
                receiver.tick()
                view = receiver.snapshot()
                self.assertEqual((view['state'], view['deliveries_held'], receiver.daimon_report_path.exists()), ('available', 1, True))
                self.assertIn(self.incident_of(new)['deliveries'][0]['delivery_id'], [row[1] for row in self.asked('notice')])

    # That the alerts do not arrive is told once, by the bot, and is another thing than each of them.

    def waits(self, *replies):
        """A receiver with one that waits for too long, and its bot."""
        calls, bot = self.bot(*replies)
        receiver = self.core(**bot)
        receiver.tick()
        self.assertEqual((calls, self.outage(receiver)), ([], None))
        self.older(receiver, sender.WAIT)
        return receiver, calls

    def test_an_outage_is_told_once_and_no_notice_changes_its_way(self):
        receiver, calls = self.waits(SAID)
        # Also with the service of the alerts down.
        call, self.client.call = self.client.call, lambda *_: (_ for _ in ()).throw(AlertsUnavailable('service_unavailable'))
        receiver.tick()
        self.client.call = call
        [sent] = calls
        self.assertEqual((sent['chat_id'], sent['message_thread_id'], sent['text']), (100, 7, receiver.notices.outage(1)))
        self.assertEqual(self.outage(receiver), 'told')
        # A second alert in the same outage, and a restart.
        self.publish({**self.projection, 'incident_id': 'second'})
        receiver.tick()
        self.older(receiver, sender.WAIT)
        receiver = self.make_receiver()
        for _ in range(2):
            receiver.tick()
        self.assertEqual((len(calls), self.asked('notice-withdraw'), len(self.asked('notice'))), (1, [], 2))
        self.assertEqual([self.state_of(one) for one in ('credit-1', 'second')], ['uncertain', 'uncertain'])

    def another(self, receiver, name):
        """Another alert waits for too long."""
        self.publish({**self.projection, 'incident_id': name})
        receiver.tick()
        self.older(receiver, sender.WAIT)
        receiver.tick()

    def test_two_outages_of_a_day_with_one_told_between_them_are_both_told(self):
        receiver, calls = self.waits(SAID, SAID)
        receiver.tick()
        self.stands('delivered')
        receiver.tick()
        self.assertEqual((self.state(receiver), len(calls)), (('delivered', 'core'), 1))
        self.another(receiver, 'second')
        self.assertEqual((len(calls), self.outage(receiver)), (2, 'told'))
        self.another(receiver, 'third')
        self.assertEqual(len(calls), 2)

    def test_one_that_was_told_before_it_was_said_does_not_say_it_again(self):
        receiver = self.core(**self.bot()[1])
        self.says(notice={'state': 'delivered'})
        with patch.object(receiver, 'gives'):  # Its receipt goes to the service later than the bot.
            receiver.tick()
        self.says()
        calls, bot = self.bot(SAID)
        self.config['alerts']['core']['last_resort'] = bot
        receiver = self.make_receiver()
        with patch.object(receiver, 'gives'):
            self.another(receiver, 'second')
        for _ in range(2):
            receiver.tick()
        self.assertEqual((self.state_of('credit-1'), len(calls)), ('delivered', 1))

    def test_an_outage_longer_than_a_day_is_told_each_day(self):
        receiver, calls = self.waits(SAID, SAID)
        receiver.tick()
        self.older(receiver, sender.ASKED - 60)
        self.another(receiver, 'second')
        self.assertEqual(len(calls), 1 + (sender.WAIT > 60))
        receiver.tick()
        self.assertEqual(len(calls), 2)

    def test_an_outage_in_which_all_ended_by_themselves_hides_no_later_one(self):
        receiver, calls = self.waits(SAID, SAID)
        receiver.tick()
        self.resolve()
        receiver.tick()
        self.assertEqual((self.given(receiver), len(calls)), ([], 1))
        self.another(receiver, 'soon')  # The same outage, as far as anybody knows.
        self.assertEqual(len(calls), 1)
        self.older(receiver, 30 * 86400)
        receiver.tick()
        self.another(receiver, 'later')
        self.assertEqual((len(calls), self.outage(receiver)), (2, 'told'))

    def test_one_that_the_entry_took_and_did_not_tell_waits_too(self):
        receiver, calls = self.waits(SAID)
        self.stands('pending')
        receiver.tick()
        self.assertEqual((self.waits_for(receiver), len(calls)), ({'taken'}, 1))

    def test_an_outage_is_told_also_with_the_store_down(self):
        receiver, calls = self.waits(SAID)
        self.says(all='down')
        receiver.tick()
        self.assertEqual((len(calls), self.outage(receiver)), (1, 'told'))

    def test_one_that_is_told_in_time_or_is_over_begins_no_outage(self):
        receiver, calls = self.waits()
        self.resolve()
        receiver.tick()
        self.assertEqual((calls, self.outage(receiver), self.given(receiver)), ([], None, []))

    def asked_more(self, told, *replies):
        """The bot answers each time as in `replies`; asked no more than that, it is `told`."""
        receiver, calls = self.waits(*replies)
        for _ in range(2):
            receiver.tick()
        self.assertEqual(len(calls), 1)
        receiver = self.make_receiver()
        self.older(receiver, 60)
        for _ in range(2):
            receiver.tick()
        self.assertEqual((len(calls), self.outage(receiver), self.state(receiver)), (len(replies), told, ('uncertain', 'not_known')))

    LIMIT = 429, {'ok': False, 'parameters': {'retry_after': 40}}

    def test_the_bot_is_asked_once_more_after_the_time_that_telegram_says(self):
        self.asked_more('told', self.LIMIT, SAID)

    def test_the_bot_is_asked_no_third_time(self):
        self.asked_more('not_told', self.LIMIT, self.LIMIT)

    def test_what_may_have_arrived_by_the_bot_is_not_sent_again(self):
        self.asked_more('not_known', None)

    def test_what_telegram_refuses_was_not_told(self):
        self.asked_more('not_told', (400, {}))

    def test_an_answer_without_its_evidence_is_not_known(self):
        self.asked_more('not_known', (200, {'ok': False}))

    def test_one_that_was_cut_as_it_was_sent_is_not_sent_again(self):
        receiver, calls = self.waits()
        with patch('scripts.topic.bot_message.send', side_effect=KeyboardInterrupt), self.assertRaises(KeyboardInterrupt):
            receiver.tick()
        receiver = self.make_receiver()
        receiver.tick()
        self.assertEqual((self.outage(receiver), calls), ('not_known', []))

    def test_a_bot_that_may_not_write_now_is_asked_later_and_that_is_no_try(self):
        receiver, calls = self.waits(SAID)
        self.says(bot_write=(time.time() + 50) * 1000)
        receiver.tick()
        self.assertEqual((calls, self.outage(receiver)), ([], 'not_yet'))
        self.older(receiver, 60)
        self.says()
        receiver.tick()
        self.assertEqual((self.outage(receiver), len(calls)), ('told', 1))

    def test_a_bot_that_cannot_be_asked_holds_no_alert_and_is_asked_once_it_can(self):
        receiver, calls = self.waits(SAID)
        token = Path(self.config['alerts']['core']['last_resort']['token_file'])
        whole = token.read_text()
        for n, breaks in enumerate((lambda: token.unlink(), lambda: token.write_text('124:fictional'), lambda: token.write_text(''))):
            breaks()
            if token.exists():
                token.chmod(0o600)
            # Also as it starts.
            for again in (receiver, self.make_receiver()):
                self.publish({**self.projection, 'incident_id': f'beside-{n}-{again is receiver}'.lower()})
                before = len(self.asked('notice'))
                again.tick()
                view = again.snapshot()
                self.assertEqual((view['state'], view['deliveries_held'], view['outage']['ready'], view['outage']['told']), ('available', 0, False, 'not_yet'))
                self.assertEqual((len(self.asked('notice')), calls), (before + 1, []))
        token.write_text(whole)
        token.chmod(0o600)
        receiver.tick()
        self.assertEqual((len(calls), self.outage(receiver)), (1, 'told'))

    def test_its_bot_is_the_one_of_this_being(self):
        _, bot = self.bot()
        self.core(**bot)
        named = self.config.pop('bot_id')
        with self.assertRaises(ValueError): self.make_receiver()
        self.config['bot_id'] = named
        for wrong in ({'api_base': 'http://example.test'}, {'api_base': bot['api_base'], 'token_file': bot['token_file'], 'more': 1}):
            self.config['alerts']['core']['last_resort'] = wrong
            with self.assertRaises(ValueError): self.make_receiver()

    def test_the_report_says_how_the_person_was_told_and_not_only_that_it_is_for_them(self):
        receiver = self.core()
        self.publish(self.attention_incident('grave-1', severity='critical'))

        def reported():
            receiver.tick()
            return {i['incident_id']: (i['for_the_person'], i['told']) for i in json.loads(receiver.daimon_report_path.read_text())['incidents']}

        self.assertEqual(reported(), {'grave-1': (True, None)})
        self.assertEqual(reported(), {'grave-1': (True, 'not_known')})
        self.stands('delivered')
        self.assertEqual(reported(), {'grave-1': (True, 'core')})

    def waits_for(self, receiver):
        """What is kept of the one that was given and did not end."""
        with receiver.database() as db:
            return {row['way'] for row in db.execute('SELECT way FROM given')}

    def test_only_what_telegram_says_it_put_there_is_told(self):
        number = SAID[1]['result']
        for body in ({'ok': False}, {'ok': True}, {'ok': True, 'result': {**number, 'chat': {'id': 101}}},
                     {'ok': True, 'result': {**number, 'message_thread_id': 8}}, {'ok': True, 'result': {**number, 'message_id': True}}, []):
            self.assertIsNone(bot_message.message_of(json.dumps(body).encode(), 100, 7), body)
        self.assertEqual(bot_message.message_of(json.dumps(SAID[1]).encode(), 100, 7), 17)
        # One that does not say in which Topic may be in any; where there is none, it says none.
        alone = json.dumps({'ok': True, 'result': {k: v for k, v in number.items() if k != 'message_thread_id'}}).encode()
        self.assertEqual([bot_message.message_of(alone, 100, thread) for thread in (7, 0)], [None, 17])
        self.assertIsNone(bot_message.message_of(json.dumps(SAID[1]).encode(), 100, 0))

    def test_a_bot_that_nobody_answers_for_is_asked_a_few_times_ever_later_and_telegram_once(self):
        receiver, calls = self.waits(SAID)
        waits, refused = [], urllib.error.URLError(ConnectionRefusedError())
        with patch.object(bot_message.urllib.request, 'urlopen', side_effect=refused):
            for _ in range(sender.REACH):
                receiver.tick()
                row = receiver.sender.outage.last()
                waits.append(round((row['again'] - time.time()) / 60))
                self.assertEqual(row['tried'], 0)
                self.older(receiver, 60 * waits[-1] + 1)
        self.assertEqual(waits, [1, 2, 4])
        receiver.tick()
        self.assertEqual((self.outage(receiver), len(calls)), ('told', 1))

    def test_a_bot_that_nobody_answers_for_to_the_end_did_not_tell_it(self):
        receiver, _ = self.waits()
        refused = urllib.error.URLError(ConnectionRefusedError())
        with patch.object(bot_message.urllib.request, 'urlopen', side_effect=refused):
            for _ in range(sender.REACH + 1):
                receiver.tick()
                self.older(receiver, 600)
        self.assertEqual(self.outage(receiver), 'not_told')

    def several_given(self, count):
        receiver = self.core()
        for n in range(1, count):
            self.publish({**self.projection, 'incident_id': f'credit-{n + 1}'})
        receiver.tick()
        with receiver.database() as db:
            self.assertEqual(db.execute('SELECT count(*) FROM given').fetchone()[0], count)
        return receiver

    def test_those_that_wait_leave_time_to_what_is_new_and_all_have_their_turn(self):
        receiver = self.several_given(3)
        looked, whole, receiver.settling = [], receiver.sender.look, 0
        def look(name, latest):
            looked.append(name)
            return whole(name, latest)
        receiver.sender.look = look
        self.publish({**self.projection, 'incident_id': 'new'})
        for _ in range(4):
            receiver.tick()
        self.assertEqual((len(looked), len(set(looked))), (5, 4))  # One in each, and the new one as it is given.

    def test_what_ended_is_kept_at_once_also_if_this_is_asked_to_end(self):
        receiver = self.several_given(3)
        self.stands('delivered')
        whole = receiver.ended
        def ended(*args):
            receiver.closed.set()
            return whole(*args)
        receiver.ended = ended
        receiver.settle()
        with receiver.database() as db:
            self.assertEqual((db.execute("SELECT count(*) FROM attempts WHERE state='delivered'").fetchone()[0],
                              db.execute('SELECT count(*) FROM given').fetchone()[0]), (1, 2))

    def refuses(self):
        raise AlertsUnavailable('receipt_conflict')

    def test_a_receipt_that_the_service_refuses_holds_nothing(self):
        receiver = self.core()
        self.says(notice={'state': 'delivered'})
        call, given = self.client.call, []
        self.client.call = lambda method, route, *rest: call(method, route, *rest) if not route.endswith('/receipt') else next(
            given.append(route) or self.refuses() for _ in range(1))
        receiver.tick()
        self.publish({**self.projection, 'incident_id': 'new'})
        receiver.tick()
        self.assertEqual((len(self.asked('notice')), receiver.snapshot()['state']), (2, 'available'))
        # Nor is it given again, also after this starts again.
        receiver.tick()
        self.assertEqual((len(given), len(set(given))), (2, 2))
        receiver = self.make_receiver()
        receiver.tick()
        self.assertEqual(len(given), 2)

    def test_what_another_receiver_wrote_is_not_known(self):
        self.receiver.tick()
        told = Told(self.config, self.provider)
        self.assertEqual((told.for_person()['state'], told.snapshot()['state']), ('known', 'available'))
        other = {**self.config, 'alerts': {**self.config['alerts'], 'receiving_scope': 'other'}}
        theirs = Told(other, self.provider)
        # Neither under its own name, nor with the file of another one in its place.
        for _ in range(2):
            view = theirs.snapshot()
            self.assertEqual((theirs.for_person()['state'], view['state'], view['person']['state'], view['incidents']),
                             ('unknown', 'unavailable', 'unknown', []))
            theirs.path.write_bytes(told.path.read_bytes())
            theirs.path.chmod(0o600)
        # Who watches now takes it away, and a report with no clock too: nothing is said before its first look.
        report = self.receiver.daimon_report_path
        of_the_web = report.with_name('daimon-report.json')
        of_the_web.write_text(json.dumps({'schema': 'telecodex.daimon-alert-report/v1', 'incidents': []}))
        self.make_receiver()
        self.assertEqual([path.exists() for path in (theirs.path, of_the_web, told.path, report)], [False, False, True, True])
        self.assertEqual(report.stem, 'daimon-report-' + json.loads(report.read_text())['receiving'])
        whole = report.read_text()
        for change in ({'receiving_scope': 'other'}, {'daimon_scopes': ['daimon']}):
            # Its journal is of another one and this one does not start, or the scopes of the report are others.
            report.write_text(whole)
            with patch.dict(self.config['alerts'], change):
                try:
                    self.make_receiver()
                except ValueError:
                    self.assertIn('receiving_scope', change)
            self.assertFalse(report.exists(), change)

    def test_an_old_look_marks_nothing_as_of_the_person(self):
        self.receiver.tick()
        told = Told(self.config, self.provider)
        self.assertEqual([attention_projection(told.snapshot())[key] for key in ('level', 'count')], ['error', 1])
        path = self.receiver.view_path
        path.write_text(json.dumps({**json.loads(path.read_text()), 'valid_until': time.time() - 1}))
        view = told.snapshot()
        self.assertEqual((view['state'], view['person']['state'], len(view['incidents'])), ('stale', 'unknown', 1))
        self.assertEqual([attention_projection(view)[key] for key in ('level', 'count', 'summaries')], ['unknown', 0, []])

    def many(self, count):
        row = self.receiver.view['incidents'][0]
        long = {'summary': 'ñ' * 280, 'action': '🛠' * 250}
        return [{**row, 'projection': {**row['projection'], 'incident_id': f'credit-{n:03}', **long}} for n in range(count)]

    def test_any_number_that_the_service_gives_is_read_and_then_none(self):
        self.receiver.tick()
        told = Told(self.config, self.provider)
        for count in (200, 0):
            self.receiver.publish({**self.receiver.view, 'observed_at': time.time(), 'incidents': self.many(count)})
            self.receiver.write_down()
            self.assertEqual((told.for_person()['state'], len(told.for_person()['alerts'])), ('known', count))
            self.assertEqual((told.snapshot()['state'], attention_projection(told.snapshot())['count']), ('available', count))
        # One that no reader takes is not written, and what was so before is replaced.
        path = self.root / 'record.json'
        write_json(path, {'a': 1}, 64)
        with self.assertRaises(ValueError): write_json(path, {'a': 'b' * 64}, 64)
        self.assertEqual(read_json(path, 64), {'a': 1})
        path.write_text('b' * 100)
        write_json(path, {'a': 2}, 64)
        self.assertEqual(read_json(path, 64), {'a': 2})
        path.write_text('ñ' * 40)
        path.chmod(0o644)
        with self.assertRaises(ValueError): write_json(path, {'a': 3}, 64)

    def test_the_report_has_as_many_as_the_heartbeat_takes(self):
        self.receiver.tick()
        rows = [{**row, 'projection': {**row['projection'], 'problem_code': 'service_unavailable'}} for row in self.many(60)]
        self.receiver.report_to_daimon(rows, False)
        report = json.loads(self.receiver.daimon_report_path.read_text())
        size = len(json.dumps(report['incidents'], ensure_ascii=False, separators=(',', ':')).encode())
        self.assertTrue(report['truncated'] and 0 < len(report['incidents']) < 40 and size <= 64 * 1024, (len(report['incidents']), size))

    def attention_incident(self, incident_id, **changes):
        return {**self.projection, 'producer_id': 'fixture', 'incident_id': incident_id, 'operation_id': 'attention',
                'phase': 'availability', 'resource_ref': 'gateway-attention-host', 'severity': 'critical',
                'problem_code': 'service_unavailable', 'summary': 'automatic attention could not be observed.',
                'action': 'Inspect the Gateway heartbeat status, then resume it through the supported control.',
                **changes}

    def test_the_app_is_told_what_telegram_is_and_nothing_of_what_the_daimon_handles(self):
        schema = json.loads((ROOT / 'dashboard/contracts/gateway-client-v1.json').read_text())
        client = self.web()
        def read(query=''):
            response = client.get('/api/gateway/v1/alerts' + query)
            self.assertEqual(response.status_code, 200, response.text)
            value = response.json()
            jsonschema.validate(value, {**schema, '$ref': '#/$defs/alerts'})
            return value
        self.assertEqual(client.get('/api/gateway/v1/alerts').status_code, 401)
        session = client.post('/api/session', headers={'origin': 'https://example.test'}, json={'init_data': '100'})
        client.headers['authorization'] = 'Bearer ' + session.json()['session_token']
        # Before the first look nothing is said, neither that all is well.
        self.assertEqual(read(), {'schema': 'daimon.gateway-alerts/v1', 'state': 'unknown',
                                  'observed_at': None, 'valid_for': None, 'alerts': []})
        self.publish(self.attention_incident('quiet-1', severity='error', resource_ref='index', phase='index'))
        self.publish(self.attention_incident('critical-1'))
        self.receiver.tick()
        value = read('?language=es-AR')
        self.assertEqual(value['state'], 'known')
        self.assertEqual(sorted(a['needs_you'] for a in value['alerts']), [False, True])
        self.assertEqual({p['incident_id'] for p in self.sender.calls}, {'credit-1', 'critical-1'})
        [credit] = [a for a in value['alerts'] if a['needs_you']]
        words = load_notices('es').render(self.projection).split('\n')
        self.assertEqual(['⚠️ ' + credit['title'], credit['meaning'], credit['next']], words)
        self.assertEqual([read('?language=en')['alerts'][0]['id'], read()['alerts'][0]['id']], [value['alerts'][0]['id']] * 2)
        self.assertNotEqual(read('?language=en')['alerts'][0]['title'], value['alerts'][0]['title'])
        for private in ('fixture', 'credit-1', 'payment_required', self.projection['summary'], 'quiet'):
            self.assertNotIn(private, json.dumps(value))
        # The web shows the same, and marks which ones those are.
        shown = self.receiver.snapshot()
        self.assertEqual(shown['person']['alerts'], read()['alerts'])
        self.assertEqual({r['projection']['incident_id'] for r in shown['incidents'] if r['person_alert']},
                         {'credit-1', 'critical-1'})
        self.assertEqual(attention_projection(shown)['count'], 2)
        # It is not there any more once it ends.
        self.publish({**self.projection, 'revision': 2, 'processing_state': 'resolved'})
        self.receiver.tick()
        self.assertEqual([a['needs_you'] for a in read()['alerts']], [False])
        # An old look is not repeated as if it were now.
        path = self.receiver.person_path
        path.write_text(json.dumps({**json.loads(path.read_text()), 'valid_until': time.time() - 1}))
        self.assertEqual((read()['state'], read()['alerts']), ('unknown', []))

    def test_the_app_waits_the_same_grace_and_tells_one_stall_once(self):
        now, channel = time.time(), ('^stuck-',)
        self.receiver.notices = load_notices('es', channel)
        def incident(name, ago, **changes):
            projection = {**self.attention_incident(name, severity='error'), 'source_at': int(now - ago), **changes}
            return {'projection': projection, 'deliveries': [], 'acknowledgments': []}
        def told(*incidents, truncated=False):
            self.receiver.publish({**self.receiver.view, 'state': 'available', 'observed_at': time.time(),
                                   'incidents': list(incidents), 'truncated': truncated})
            value = self.person()
            return value['state'], [int(now) - a['since'] for a in value['alerts']]
        self.receiver.grace = 180
        paid = {'problem_code': 'payment_required'}
        self.assertEqual(told(incident('credit-2', 60, **paid)), ('known', []))
        self.assertEqual(told(incident('credit-2', 200, **paid)), ('known', [200]))
        self.assertEqual(told(incident('stuck-1', 500)), ('known', []))
        self.assertEqual(told(incident('stuck-2', 700), incident('stuck-1', 900), incident('credit-2', 200, **paid)),
                         ('known', [900, 200]))
        # One that is told by itself, for how severe it is, also tells that the channel is broken. As in
        # Telegram, what was told before it stays, and what would be told after it is held.
        severe = {'severity': 'critical'}
        self.assertEqual(told(incident('stuck-3', 1200, **severe), incident('stuck-1', 900)), ('known', [1200]))
        self.assertEqual(told(incident('stuck-3', 200, **severe), incident('stuck-1', 900)), ('known', [900, 200]))
        self.receiver.channel_grace = 600
        self.assertEqual(told(incident('stuck-3', 450, **severe), incident('stuck-1', 900)), ('known', [900, 450]))
        self.assertEqual(told(incident('stuck-3', 500, **severe), incident('stuck-1', 700)), ('known', [500]))
        # None of the person's in a list that was cut is not none.
        self.assertEqual(told(incident('quiet-1', 900), truncated=True), ('unknown', []))

    def test_all_that_is_shown_comes_of_one_look(self):
        # Another look is published while the answer is being made.
        self.publish(self.attention_incident('critical-1'))
        self.receiver.tick()
        with self.receiver.lock:
            full = self.receiver.view
        empty = {**full, 'incidents': [], 'personal': []}
        whole = self.receiver.reading
        for before, after, count in ((empty, full, 0), (full, empty, 2)):
            with self.receiver.lock:
                self.receiver.view = before
            def late(*args):
                with self.receiver.lock:
                    self.receiver.view = after
                return whole(*args)
            with patch.object(self.receiver, 'reading', late):
                shown = self.receiver.snapshot()
            attention = attention_projection(shown)
            self.assertEqual((len(shown['person']['alerts']), attention['count'], len(attention['summaries']),
                              attention['level'] != 'unknown' and attention['level'] != 'clear'), (count, count, count, bool(count)))

    def test_what_the_person_saw_is_not_told_from_the_next_look(self):
        self.publish(self.attention_incident('critical-1'))
        self.receiver.tick()
        self.assertEqual(len(self.person()['alerts']), 2)
        Told(self.config, self.provider).acknowledge('fixture', 'credit-1', 'seen-1')
        self.receiver.tick()
        shown = self.receiver.snapshot()
        self.assertEqual((len(shown['person']['alerts']), attention_projection(shown)['count']), (1, 1))

    def written(self, name):
        return json.loads((self.root / 'receiving/alerts' / name).read_text())

    def test_what_is_written_says_until_when_it_holds_and_a_look_that_failed_says_nothing(self):
        began = time.time()
        self.receiver.tick()
        person, report, view = map(self.written, (self.receiver.person_path.name, self.receiver.daimon_report_path.name, 'view.json'))
        self.assertTrue(began <= person['observed_at'] <= time.time())
        self.assertEqual(person['valid_until'], person['observed_at'] + 30)
        self.assertEqual((report['observed_at'], report['valid_until']), (person['observed_at'], person['observed_at'] + 300))
        self.assertEqual((view['state'], view['observed_at']), ('available', person['observed_at']))
        # The same alerts in each language, as an app reads them.
        self.assertEqual(set(person['alerts']), set(load_notices().languages))
        self.assertEqual({tag: [a['id'] for a in said] for tag, said in person['alerts'].items()},
                         {tag: [self.receiver.person_id(self.projection)] for tag in person['alerts']})
        self.assertEqual(set(person['alerts'][person['language']][0]), {'id', 'since', 'needs_you', 'title', 'meaning', 'next'})
        self.assertEqual(self.receiver.person_path.stat().st_mode & 0o777, 0o600)
        # The next look finds no service: the person is not told that all is well, and the daimon's report grows old.
        self.process.terminate()
        self.process.wait(timeout=5)
        self.receiver.tick()
        after = self.written(self.receiver.person_path.name)
        self.assertEqual((after['valid_until'], set(map(len, after['alerts'].values()))), (None, {0}))
        self.assertEqual(self.written(self.receiver.daimon_report_path.name), report)
        self.assertEqual(self.written('view.json')['state'], 'unavailable')
        self.assertEqual(Told(self.config, self.provider).for_person()['state'], 'unknown')

    def test_it_runs_by_itself_one_for_each_being_and_takes_the_next_release(self):
        """The program, as its unit runs it: no web in it, no store of conversations, and no bot that it can send by."""
        receiver = self.root / 'receiver.toml'
        receiver.write_text(f'db_path="{self.root}/there-is-none.sqlite"\n[session_control]\nhuman_id=100\n')
        config = self.root / 'alerts.toml'
        config.write_text(f'state_dir="{self.root}/alone"\nreceiver_config="{receiver}"\n[alerts]\nenabled=true\n'
                          f'base_url="{self.base}"\ntoken_file="{self.token}"\nreceiving_scope="human"\n'
                          'adapter_id="telegram"\ninterval_seconds=5\nhuman_grace_seconds=0\n')
        current = self.root / 'current'
        current.symlink_to(ROOT)
        command = ['/usr/bin/python3', '-I', '-B', str(current / 'alerts'), '--config', str(config)]
        run = lambda *more: subprocess.run([*command, *more], cwd=self.root, capture_output=True, text=True, timeout=20)
        before = run('--state')
        self.assertEqual((before.returncode, json.loads(before.stdout)['state']), (1, 'unavailable'))
        running = subprocess.Popen(command, cwd=self.root, stderr=subprocess.PIPE, text=True)
        try:
            for _ in range(200):
                if (self.root / 'alone/alerts/view.json').exists():
                    break
                time.sleep(.05)
            state = json.loads(run('--state').stdout)
            self.assertEqual((state['state'], state['open_incidents']), ('available', 1))
            second = run()
            self.assertEqual((second.returncode, second.stdout), (1, ''))
            self.assertIn('it cannot watch', second.stderr)
            self.assertIsNone(running.poll())
            # Another release serves: it ends by itself, and its unit starts that one.
            later = self.root / 'later'
            (later / 'alerts').mkdir(parents=True)
            (self.root / 'next').symlink_to(later)
            os.replace(self.root / 'next', current)
            _, said = running.communicate(timeout=20)
        finally:
            running.kill()
        self.assertEqual((running.returncode, said), (0, ''))

    def test_it_ends_when_it_is_asked_to(self):
        receiver = self.root / 'receiver.toml'
        receiver.write_text(f'db_path="none"\n[session_control]\nhuman_id=100\n')
        config = self.root / 'alerts.toml'
        config.write_text(f'state_dir="{self.root}/alone"\nreceiver_config="{receiver}"\n[alerts]\nenabled=true\n'
                          f'base_url="{self.base}"\ntoken_file="{self.token}"\nreceiving_scope="human"\nadapter_id="telegram"\n')
        running = subprocess.Popen(['/usr/bin/python3', '-I', '-B', str(ROOT / 'alerts'), '--config', str(config)], stderr=subprocess.PIPE, text=True)
        try:
            for _ in range(200):
                if (self.root / 'alone/alerts/view.json').exists():
                    break
                time.sleep(.05)
            running.terminate()
            _, said = running.communicate(timeout=20)
        finally:
            running.kill()
        self.assertEqual((running.returncode, said), (0, ''))

    def between(self, route, happens):
        """Lets it happen once, just after the open list was read and before the look goes on."""
        whole, done = self.receiver.client.collection, []
        def collection(asked, *args, **fields):
            result = whole(asked, *args, **fields)
            if asked == route and fields.get('processing_state') == 'open' and not done:
                done.append(1)
                happens()
            return result
        return patch.object(self.receiver.client, 'collection', collection)

    def test_what_comes_after_a_look_is_told_by_the_next_one_in_every_place(self):
        self.publish({**self.projection, 'revision': 2, 'processing_state': 'resolved'})
        shown = lambda: (len(self.receiver.snapshot()['person']['alerts']),
                         attention_projection(self.receiver.snapshot())['count'], self.told('attention-x'))
        with self.between('/v1/incidents', lambda: self.publish(self.attention_incident('attention-x'))):
            self.receiver.tick()
        self.assertEqual(shown(), (0, 0, []))
        [waits] = self.deliveries_of('attention-x')
        self.assertEqual(waits['state'], 'pending', 'nothing was claimed')
        for _ in range(2):
            self.receiver.tick()
            self.assertEqual(shown(), (1, 1, ['attention-x']))

    def test_what_is_outside_a_list_that_was_cut_is_still_told(self):
        whole = self.receiver.client.collection
        def cut(route, *args, **fields):
            items, truncated = whole(route, *args, **fields)
            if route == '/v1/incidents' and fields.get('processing_state') == 'open':
                return [], True
            return items, truncated
        self.publish(self.attention_incident('attention-x'))
        with patch.object(self.receiver.client, 'collection', cut):
            self.receiver.tick()
        self.assertEqual(self.told('attention-x'), ['attention-x'])
        self.assertEqual(self.receiver.snapshot()['person']['state'], 'unknown')

    def test_what_got_worse_after_a_look_is_not_left_to_the_daimon_for_ever(self):
        self.publish({**self.projection, 'revision': 2, 'processing_state': 'resolved'})
        self.receiver.grace, clock = 180, time.time
        self.publish(self.attention_incident('attention-x', severity='warning', resource_ref='index', phase='index'))
        worse = self.attention_incident('attention-x', revision=2, resource_ref='index', phase='index', summary='Worse.')
        with patch('alerts.receiver.time.time', lambda: clock() + 190):
            with self.between('/v1/incidents', lambda: self.publish(worse)):
                self.receiver.tick()
            self.assertEqual(self.told('attention-x'), [])
            for _ in range(2):
                self.receiver.tick()
                self.assertEqual(self.told('attention-x'), ['attention-x'])
                self.assertEqual(len(self.receiver.snapshot()['person']['alerts']), 1)

    def goes(self, name, *severities, preserved=True, **changes):
        """The same incident, with one more revision for each of these severities."""
        for severity in severities:
            self.revision = getattr(self, 'revision', 0) + 1
            self.publish(self.attention_incident(name, revision=self.revision, severity=severity, phase='index',
                                                 resource_ref='index', work_preserved=preserved, **changes))

    def later(self, name, seconds, restart=False):
        """What of it was told in all, after a look so much later, with the same receiver or a new one."""
        if restart:
            self.receiver = self.make_receiver()
        self.receiver.grace, clock = 180, time.time
        with patch('alerts.receiver.time.time', lambda: clock() + seconds):
            self.receiver.tick()
            shown = len(self.receiver.snapshot()['person']['alerts'])
        self.assertEqual(self.receiver.snapshot()['state'], 'available')
        return [p['severity'] for p in self.sender.calls if p['incident_id'] == name], shown

    def test_what_is_less_for_a_while_is_told_when_it_is_grave_again(self):
        self.publish({**self.projection, 'revision': 2, 'processing_state': 'resolved'})
        self.goes('dip-1', 'critical', 'warning')
        for restart in (False, True):
            self.assertEqual(self.later('dip-1', 200, restart), ([], 0), 'silent while it is less')
            self.assertEqual([d['state'] for d in self.deliveries_of('dip-1')], ['pending'], 'and nothing claimed')
        self.goes('dip-1', 'critical')
        # Its grace is of when it was given: no other one begins.
        self.assertEqual(self.later('dip-1', 210), (['critical'], 1))
        self.assertEqual(self.later('dip-1', 220, restart=True), (['critical'], 1))
        self.goes('dip-1', 'warning')
        self.assertEqual(self.later('dip-1', 600, restart=True), (['critical'], 0))
        self.goes('dip-1', 'critical')
        self.assertEqual(self.later('dip-1', 900, restart=True), (['critical'], 1), 'each height once')

    def test_what_was_less_when_it_ended_is_not_told_and_does_not_stay(self):
        self.publish({**self.projection, 'revision': 2, 'processing_state': 'resolved'})
        self.goes('dip-2', 'critical', 'warning')
        self.assertEqual(self.later('dip-2', 200), ([], 0))
        self.goes('dip-2', 'warning', processing_state='resolved')
        self.assertEqual(self.later('dip-2', 400), ([], 0))
        self.assertEqual([d['state'] for d in self.deliveries_of('dip-2')], [self.held, self.held])

    def test_what_was_never_for_the_person_is_left_to_the_daimon_at_once(self):
        self.goes('dip-3', 'warning')
        self.assertEqual(self.later('dip-3', 200), ([], 1))  # The one shown is the other incident.
        self.assertEqual([d['state'] for d in self.deliveries_of('dip-3')], [self.held])

    def test_a_rise_that_fell_before_it_was_told_is_told_when_it_rises_again(self):
        """The service that gives a rise a delivery of its own (Daimon Alerts #105) gives each height once."""
        self.publish({**self.projection, 'revision': 2, 'processing_state': 'resolved'})
        self.goes('dip-4', 'warning')
        self.assertEqual(self.later('dip-4', 0), ([], 0))
        self.goes('dip-4', 'critical', 'warning')
        states = lambda: [d['state'] for d in self.deliveries_of('dip-4')]
        if len(states()) == 1:
            self.skipTest('this Daimon Alerts gives a rise no delivery of its own')
        for restart in (False, True):
            self.assertEqual(self.later('dip-4', 200, restart), ([], 0))
            self.assertEqual(states(), ['withheld', 'pending'])
        self.goes('dip-4', 'critical')
        self.assertEqual(self.later('dip-4', 500), (['critical'], 1))
        self.assertEqual(self.later('dip-4', 510, restart=True), (['critical'], 1))
        self.goes('dip-4', 'warning', 'critical')
        self.assertEqual(self.later('dip-4', 900, restart=True), (['critical'], 1))
        self.assertEqual(states(), ['withheld', 'delivered'])

    def dips(self, count):
        """So many incidents that were grave, are less now and stay open: each has a notice that waits."""
        names = [f'many-{n}' for n in range(count)]
        with concurrent.futures.ThreadPoolExecutor(8) as pool:
            for revision, severity in ((1, 'critical'), (2, 'warning')):
                list(pool.map(lambda name: self.publish(self.attention_incident(
                    name, revision=revision, severity=severity, phase='index', resource_ref='index')), names))
        return names

    def waiting(self):
        count, cursor = 0, ''
        while cursor is not None:
            page = self.client.call('GET', '/v1/deliveries?state=pending&limit=100' + cursor, 'DeliveryPage')
            count, cursor = count + len(page['items']), page['next_cursor'] and '&cursor=' + page['next_cursor']
        return count

    def behind(self):
        return self.receiver.snapshot().get('deliveries_behind_since')

    def test_a_rise_behind_any_number_that_wait_is_told_once(self):
        self.publish({**self.projection, 'revision': 2, 'processing_state': 'resolved'})
        self.receiver.tick()
        # Before them in the list of incidents, and its notice after theirs where a rise has one of its own.
        self.goes('first-1', 'critical', 'warning')
        self.dips(200)
        self.goes('last-1', 'critical')
        self.assertEqual(self.later('last-1', 200)[0], ['critical'])
        self.assertIsNone(self.behind())
        self.goes('first-1', 'critical')
        self.assertEqual(self.later('first-1', 500, restart=True)[0], ['critical'])
        self.assertEqual(self.waiting(), 200)
        for name in ('first-1', 'last-1'):
            self.assertEqual(self.later(name, 600, restart=True)[0], ['critical'])

    def test_a_rise_with_its_own_notice_behind_all_that_wait_is_told_once(self):
        """The case of the review of Daimon Alerts #105."""
        self.publish({**self.projection, 'revision': 2, 'processing_state': 'resolved'})
        self.goes('storage-main', 'warning')
        self.later('storage-main', 200)
        self.dips(200)
        self.goes('storage-main', 'critical')
        if self.waiting() == 200:
            self.skipTest('this Daimon Alerts gives a rise no delivery of its own')
        self.assertEqual(self.later('storage-main', 500)[0], ['critical'])
        self.assertEqual(self.later('storage-main', 600, restart=True)[0], ['critical'])

    def test_a_reading_that_its_time_cuts_says_so_goes_on_and_loses_none(self):
        self.publish({**self.projection, 'revision': 2, 'processing_state': 'resolved'})
        self.receiver.tick()
        names, looked, whole = self.dips(120), [], self.receiver.triage
        for name in (names[3], names[60], names[119]):
            self.publish(self.attention_incident(name, revision=3, phase='index', resource_ref='index'))
        def triage(delivery, *rest):
            looked.append(delivery['incident_id'])
            return whole(delivery, *rest)
        self.receiver.triage, self.receiver.deciding = triage, 0
        self.later(names[0], 200)
        since = self.behind()
        self.assertEqual(len(looked), 1, 'one at least')
        self.assertIsNotNone(since)
        for _ in range(130):
            self.later(names[0], 200)
        self.assertEqual(sorted(looked[:120]), sorted(names), 'each of them once, before any of them again')
        self.assertEqual(self.behind(), since, 'since the first that did not reach the end')
        self.receiver.deciding = 10
        self.later(names[0], 200)
        self.assertIsNone(self.behind())
        self.assertEqual(sorted(p['incident_id'] for p in self.sender.calls),
                         sorted((names[3], names[60], names[119])))
        self.assertEqual(self.waiting(), 117)

    def test_more_to_send_than_go_in_one_tick_are_all_sent_once(self):
        self.publish({**self.projection, 'revision': 2, 'processing_state': 'resolved'})
        self.receiver.tick()
        names = [f'many-{n}' for n in range(25)]
        for name in names:
            self.publish(self.attention_incident(name))
        for sent, behind in ((10, True), (20, True), (25, False), (25, False)):
            self.receiver.tick()
            self.assertEqual((len(self.sender.calls), self.behind() is not None), (sent, behind))
        self.assertEqual(sorted(p['incident_id'] for p in self.sender.calls), sorted(names))

    def test_what_leaves_the_queue_while_it_is_read_moves_none_out_of_the_reading(self):
        self.publish({**self.projection, 'revision': 2, 'processing_state': 'resolved'})
        self.receiver.tick()
        names = [f'many-{n}' for n in range(130)]
        for name in names:
            self.publish(self.attention_incident(name))
        with patch('alerts.receiver.SENDS', 200):
            self.receiver.tick()
        self.assertEqual(sorted(p['incident_id'] for p in self.sender.calls), sorted(names))
        self.assertEqual((self.waiting(), self.behind()), (0, None))

    def test_a_reading_left_in_its_first_page_is_whole_only_when_one_tick_decides_on_all(self):
        self.publish({**self.projection, 'revision': 2, 'processing_state': 'resolved'})
        self.receiver.tick()
        names, looked, whole = self.dips(3), [], self.receiver.triage
        def triage(delivery, *rest):
            looked.append(delivery['incident_id'])
            return whole(delivery, *rest)
        self.receiver.triage, self.receiver.deciding = triage, 0
        self.later(names[0], 200)
        self.receiver.deciding = 10
        self.later(names[0], 200)
        self.assertEqual((sorted(looked[:3]), sorted(looked[3:])), (names, names))
        self.assertIsNone(self.behind())

    def test_one_that_cannot_be_read_when_time_ends_hides_none_behind_it(self):
        self.publish({**self.projection, 'revision': 2, 'processing_state': 'resolved'})
        self.receiver.tick()
        for name in ('gone-1', 'after-1'):
            self.publish(self.attention_incident(name))
        original, self.receiver.deciding = self.client.call, 0
        def gone(method, path, shape, value=None):
            if method == 'GET' and path.endswith('/incidents/fixture/gone-1'):
                raise AlertsUnavailable('not_found')
            return original(method, path, shape, value)
        with patch.object(self.client, 'call', gone):
            for _ in range(3):
                self.receiver.tick()
        self.assertEqual(self.told('gone-1', 'after-1'), ['after-1'])
        self.receiver.tick()
        self.assertEqual(self.told('gone-1', 'after-1'), ['after-1', 'gone-1'])

    def test_what_ended_after_a_look_with_work_that_may_be_lost_is_still_told(self):
        self.publish({**self.projection, 'revision': 2, 'processing_state': 'resolved'})
        self.receiver.grace, clock = 180, time.time
        with patch('alerts.receiver.time.time', lambda: clock() + 190):
            for name, preserved in (('attention-x', False), ('attention-y', True)):
                its = {'resource_ref': 'index', 'phase': 'index'}
                self.publish(self.attention_incident(name, severity='warning', **its))
                over = self.attention_incident(name, revision=2, processing_state='resolved',
                                               work_preserved=preserved, **its)
                with self.subTest(preserved=preserved):
                    with self.between('/v1/incidents', lambda: self.publish(over)):
                        self.receiver.tick()
                    self.assertEqual(self.told(name), [])
                    [given] = [d for d in self.deliveries_of(name) if d['projection']['processing_state'] == 'open']
                    self.assertEqual(given['state'] == 'pending', not preserved)
                    for _ in range(2):
                        self.receiver.tick()
                        told = [p['work_preserved'] for p in self.sender.calls if p['incident_id'] == name]
                        self.assertEqual(told, [] if preserved else [False])

    def test_what_the_person_saw_in_sessions_is_still_told_once_in_telegram(self):
        """An acknowledgment takes the card away from the screens. It withholds no first notice."""
        self.receiver.grace, clock = 180, time.time
        self.publish(self.projection)
        self.receiver.tick()
        self.assertEqual(self.sender.calls, [])
        Told(self.config, self.provider).acknowledge('fixture', 'credit-1', 'seen-1')
        with patch('alerts.receiver.time.time', lambda: clock() + 190):
            for _ in range(2):
                self.receiver.tick()
                self.assertEqual([p['incident_id'] for p in self.sender.calls], ['credit-1'])
                self.assertEqual(len(self.receiver.snapshot()['person']['alerts']), 0)

    def test_one_reading_looks_at_the_clock_once(self):
        self.publish(self.projection)
        self.receiver.tick()
        limit = self.receiver.view['observed_at'] + max(30, self.receiver.interval * 2)
        self.assertAlmostEqual(self.person()['valid_for'], limit - time.time(), delta=5)
        for clock in ([limit - 5e-3, limit + 1e-5, limit + 2e-5], [limit + 1e-5, limit - 5e-3], [limit - 1e-5, limit - 5e-3]):
            left = iter(clock)
            with patch('alerts.receiver.time.time', lambda: next(left)):
                value = self.person()
            count = len(value['alerts'])
            self.assertEqual((value['state'], value['valid_for'] is None), (('known', False) if count else ('unknown', True)))
            self.assertNotEqual(value['valid_for'], 0, 'what does not hold is not known')
            left = iter(clock)
            with patch('alerts.receiver.time.time', lambda: next(left)):
                shown = self.receiver.snapshot()
            self.assertEqual((shown['person']['state'], shown['state'], attention_projection(shown)['level']),
                             ('known', 'available', 'error') if count else ('unknown', 'stale', 'unknown'))

    def test_telegram_and_the_app_tell_the_same_of_one_look_also_a_late_one(self):
        self.receiver.grace, self.receiver.channel_grace = 180, 600
        clock = time.time
        for turn in (1, 2):  # In whatever order they came, and at once, the first time that it looks.
            reports, messaging = f'heartbeat-reports-{turn}', f'heartbeat-messaging-{turn}'
            names = {self.receiver.person_id({'producer_id': 'fixture', 'incident_id': n}): n for n in (reports, messaging)}
            shown = lambda: {names[a['id']] for a in self.person()['alerts'] if a['id'] in names}
            severe = {'severity': 'critical'}
            for name in (reports, messaging)[::1 if turn == 1 else -1]:
                self.publish(self.lane_incident(name, **(severe if name == messaging else {})))
            with self.subTest(turn=turn), patch('alerts.receiver.time.time', lambda: clock() + 610):
                for _ in range(2):
                    self.receiver.tick()
                    self.assertEqual((self.told(reports, messaging), shown()), ([messaging], {messaging}))
                self.publish(self.lane_incident(messaging, **severe, revision=2, processing_state='resolved'))
                self.receiver.tick()
                self.assertEqual((self.told(reports, messaging), shown()), ([messaging, reports], {reports}))
                self.publish(self.lane_incident(reports, revision=2, processing_state='resolved'))
                self.receiver.tick()
                self.assertEqual(shown(), set())

    def test_what_telegram_told_first_stays_where_another_ends_its_grace_before(self):
        reports, messaging = 'heartbeat-reports-1', 'heartbeat-messaging-1'
        self.receiver.channel_grace = 0
        self.publish(self.lane_incident(reports))
        self.receiver.tick()
        self.publish(self.lane_incident(messaging, severity='critical'))
        self.receiver.channel_grace = 3600  # By its grace alone it would be after the other one.
        self.receiver.tick()
        self.assertEqual(self.told(reports, messaging), [reports, messaging])

    def deliveries_of(self, incident_id):
        return self.client.call('GET', f'/v1/incidents/fixture/{incident_id}', 'Incident')['deliveries']

    def test_human_notice_is_plain_localized_and_carries_no_diagnostics(self):
        value = self.attention_incident('attention-1')
        for language, needle in (('es', 'No hace falta que hagas nada'), ('es-AR', 'No hace falta que hagas nada'),
                                 ('en', "You don't need to do anything")):
            text = load_notices(language).render(value)
            self.assertIn(needle, text)
            for diagnostic in (value['producer_id'], value['incident_id'], value['resource_ref'], value['phase'],
                               value['problem_code'], value['summary'], value['action'], 'Processing', 'heartbeat'):
                self.assertNotIn(diagnostic, text)
        self.assertIn('Mi atención automática', load_notices('es').render(dict(value, processing_state='resolved')))
        human = load_notices('es').render(self.projection)
        self.assertIn('recargá el crédito', human)
        self.assertNotIn(self.projection['summary'], human)
        # A body its holders retired says so to the person, with one critical incident and no route of its own.
        retired = dict(value, incident_id='we-retired-1', producer_id='dmk-memory', resource_ref='memory',
                       phase='embodiment_retired', severity='critical', problem_code='service_unavailable')
        self.assertTrue(load_notices('es').notify_human(retired))
        self.assertIn('Este cuerpo mío fue dado de baja', load_notices('es').render(retired))
        self.assertIn('la firma que uso', load_notices('es').render(retired))
        self.assertIn('This body of mine was retired', load_notices('en').render(retired))
        # Unknown languages fall back to the lexicon default, never to code.
        self.assertEqual(load_notices('xx').language, 'en')
        # A language added as data alone is selected and complete.
        data = json.loads(LEXICON_PATH.read_text(encoding='utf-8'))
        data['languages']['pt'] = {**data['languages']['es'], 'daimon_next': 'Não precisa fazer nada.'}
        self.assertIn('Não precisa fazer nada.', Notices(data, 'pt-BR').render(value))
        broken = json.loads(LEXICON_PATH.read_text(encoding='utf-8'))
        del broken['languages']['es']['daimon_next']
        with self.assertRaises(ValueError): Notices(broken, 'es')
        # The receiver adopts the human request language when no explicit one is configured.
        self.provider.receiver = {'telegram': {'human_request_language': 'es'}}
        self.assertEqual(self.make_receiver().notices.language, 'es')
        self.config['alerts']['language'] = 'en'
        self.assertEqual(self.make_receiver().notices.language, 'en')

    def test_transient_incident_within_grace_never_reaches_the_human(self):
        self.config['alerts']['human_grace_seconds'] = 180
        self.receiver = self.make_receiver()
        self.publish(self.attention_incident('attention-1'))
        self.receiver.tick()
        self.assertEqual(self.sender.calls, [])
        self.assertEqual({d['state'] for d in self.deliveries_of('attention-1')}, {'pending'})
        self.publish(self.attention_incident('attention-1', revision=2, processing_state='resolved'))
        self.receiver.tick()
        self.assertEqual(self.sender.calls, [])
        deliveries = self.deliveries_of('attention-1')
        self.assertEqual([d['state'] for d in deliveries], [self.held, self.held])
        self.assertTrue(all('message_ref' not in d['receipt'] for d in deliveries))
        local = {d['delivery_id']: d for d in self.receiver.snapshot()['local_deliveries']}
        self.assertEqual({local[d['delivery_id']]['outcome'] for d in deliveries}, {'withheld'})
        self.assertEqual({local[d['delivery_id']]['withheld_reason'] for d in deliveries},
                         {'resolution_silent', 'resolved_within_grace'})
        # A restart cannot turn a withheld notice into a late send.
        self.make_receiver().tick()
        self.assertEqual([p['incident_id'] for p in self.sender.calls], [])

    def test_persistent_critical_incident_is_told_once_and_its_resolution_is_silent(self):
        self.config['alerts']['human_grace_seconds'] = 180
        self.receiver = self.make_receiver()
        self.publish(self.attention_incident('attention-2'))
        self.receiver.tick()
        self.assertEqual(self.sender.calls, [])
        self.receiver.grace = 0  # The grace period has elapsed with the incident still open.
        self.receiver.tick()
        self.assertEqual([p['incident_id'] for p in self.sender.calls if p['incident_id'] == 'attention-2'],
                         ['attention-2'])
        self.publish(self.attention_incident('attention-2', revision=2, processing_state='resolved'))
        self.receiver.tick()
        sent = [p['processing_state'] for p in self.sender.calls if p['incident_id'] == 'attention-2']
        self.assertEqual(sent, ['open'])

    def test_escalation_within_grace_reaches_the_human_and_resolved_outage_stays_silent(self):
        self.config['alerts']['human_grace_seconds'] = 180
        self.receiver = self.make_receiver()
        self.publish(self.attention_incident('attention-4', severity='warning'))
        self.receiver.tick()
        self.publish(self.attention_incident('attention-4', revision=2, severity='critical'))
        self.receiver.grace = 0
        self.receiver.tick()
        self.assertIn('attention-4', [p['incident_id'] for p in self.sender.calls])
        # Resolved before this receiver saw it, even after a long outage: nothing reaches the human.
        self.receiver.grace = 180
        self.publish(self.attention_incident('attention-5'))
        self.publish(self.attention_incident('attention-5', revision=2, processing_state='resolved'))
        self.receiver.grace = -1  # Its duration exceeds the grace period.
        self.receiver.tick()
        sent = [p['processing_state'] for p in self.sender.calls if p['incident_id'] == 'attention-5']
        self.assertEqual(sent, [])
        local = {d['outcome'] for d in self.receiver.snapshot()['local_deliveries']
                 if d['delivery_id'] in {x['delivery_id'] for x in self.deliveries_of('attention-5')}}
        self.assertEqual(local, {'withheld'})
        reasons = {d['withheld_reason'] for d in self.receiver.snapshot()['local_deliveries']
                   if d['delivery_id'] in {x['delivery_id'] for x in self.deliveries_of('attention-5')}}
        self.assertEqual(reasons, {'already_resolved', 'resolution_silent'})

    def test_what_is_still_open_when_work_may_be_lost_is_told_first_with_that(self):
        self.receiver = self.make_receiver()
        original = self.receiver.dispatch

        def lost_meanwhile(delivery, withhold=None):
            if delivery['incident_id'] == 'attention-9':
                self.publish(self.attention_incident('attention-9', revision=2, work_preserved=False))
            return original(delivery, withhold=withhold)
        self.publish(self.attention_incident('attention-9'))
        self.receiver.dispatch = lost_meanwhile
        self.receiver.tick()
        [sent] = [p for p in self.sender.calls if p['incident_id'] == 'attention-9']
        self.assertEqual((sent['processing_state'], sent['work_preserved']), ('open', False))

    def test_resolved_outage_with_unconfirmed_work_is_told_once(self):
        self.config['alerts']['human_grace_seconds'] = 180
        self.receiver = self.make_receiver()
        self.publish(self.attention_incident('attention-7'))
        self.publish(self.attention_incident('attention-7', revision=2, processing_state='resolved',
                                             work_preserved=False))
        self.receiver.grace = -1  # Its duration exceeds the grace period.
        self.receiver.tick()
        sent = [p for p in self.sender.calls if p['incident_id'] == 'attention-7']
        # Possible work loss is never hidden: the open notice goes out once, carrying the loss.
        self.assertEqual([(p['processing_state'], p['work_preserved']) for p in sent], [('open', False)])
        self.make_receiver().tick()
        self.assertEqual(len([p for p in self.sender.calls if p['incident_id'] == 'attention-7']), 1)

    def test_incident_resolved_after_triage_is_withheld_before_send(self):
        self.publish(self.attention_incident('attention-8'))
        original = self.receiver.dispatch
        def resolved_meanwhile(delivery, withhold=None):
            # The open view was read at tick start; the incident resolves before the send.
            if delivery['incident_id'] == 'attention-8' and delivery['projection']['processing_state'] == 'open':
                self.publish(self.attention_incident('attention-8', revision=2, processing_state='resolved'))
            return original(delivery, withhold=withhold)
        self.receiver.dispatch = resolved_meanwhile
        self.receiver.tick()
        self.receiver.dispatch = original
        self.assertNotIn('attention-8', [p['incident_id'] for p in self.sender.calls])
        local = {d['delivery_id']: d for d in self.receiver.snapshot()['local_deliveries']}
        [opened] = [d for d in self.deliveries_of('attention-8') if d['projection']['processing_state'] == 'open']
        self.assertEqual(opened['state'], self.held)
        self.assertEqual(local[opened['delivery_id']]['withheld_reason'], 'already_resolved')
        # A restart cannot turn the withheld notice into a late send.
        self.make_receiver().tick()
        self.assertNotIn('attention-8', [p['incident_id'] for p in self.sender.calls])

    def test_failed_reread_before_send_retries_and_still_delivers(self):
        self.publish(self.attention_incident('attention-9'))
        original, failures = self.client.call, []
        def transient(method, path, shape, value=None):
            if method == 'GET' and path.endswith('/incidents/fixture/attention-9') and not failures:
                failures.append(path)
                raise AlertsUnavailable('service_unavailable')
            return original(method, path, shape, value)
        self.client.call = transient
        self.receiver.tick()
        self.client.call = original
        self.assertEqual(len(failures), 1)
        self.assertNotIn('attention-9', [p['incident_id'] for p in self.sender.calls])
        # Nothing was claimed: the notice stays pending and is not stranded locally.
        self.assertEqual({d['state'] for d in self.deliveries_of('attention-9')}, {'pending'})
        local = {d['delivery_id'] for d in self.receiver.snapshot()['local_deliveries']}
        self.assertFalse(local & {d['delivery_id'] for d in self.deliveries_of('attention-9')})
        self.receiver.tick()
        self.assertEqual([p['incident_id'] for p in self.sender.calls if p['incident_id'] == 'attention-9'],
                         ['attention-9'])

    def test_persistently_failing_reread_does_not_block_other_deliveries(self):
        self.publish(self.attention_incident('attention-11'))
        self.publish(self.attention_incident('attention-12'))
        original, failures = self.client.call, []
        def gone(method, path, shape, value=None):
            if method == 'GET' and path.endswith('/incidents/fixture/attention-11'):
                failures.append(path)
                raise AlertsUnavailable('not_found')
            return original(method, path, shape, value)
        self.client.call = gone
        self.receiver.tick()
        self.client.call = original
        self.assertTrue(failures)
        self.assertEqual([p['incident_id'] for p in self.sender.calls if p['incident_id'] == 'attention-12'],
                         ['attention-12'])
        self.assertNotIn('attention-11', [p['incident_id'] for p in self.sender.calls])
        self.assertEqual({d['state'] for d in self.deliveries_of('attention-11')}, {'pending'})
        # A delivery already claimed here returns before any re-read, even if that read now fails.
        [sent] = self.deliveries_of('attention-12')
        def unreadable(method, path, shape, value=None):
            if method == 'GET' and path.endswith('/incidents/fixture/attention-12'):
                raise AlertsUnavailable('not_found')
            return original(method, path, shape, value)
        self.client.call = unreadable
        self.receiver.dispatch({**sent, 'projection': {**sent['projection'], 'processing_state': 'open'}})
        self.client.call = original
        self.assertEqual(len([p for p in self.sender.calls if p['incident_id'] == 'attention-12']), 1)

    def test_failed_claim_stops_the_tick_and_strands_no_later_delivery(self):
        self.publish(self.attention_incident('attention-13'))
        self.publish(self.attention_incident('attention-14'))
        original, claims = self.client.call, []
        def down(method, path, shape, value=None):
            if method == 'POST' and path.endswith('/claim'):
                claims.append(path)
                raise AlertsUnavailable('service_unavailable')
            return original(method, path, shape, value)
        self.client.call = down
        self.receiver.tick()
        self.client.call = original
        # The first claim failed after its local intent; no later delivery was claimed locally.
        self.assertEqual(len(claims), 1)
        self.assertEqual(self.sender.calls, [])
        snapshot = self.receiver.snapshot()
        self.assertEqual((snapshot['state'], snapshot['error']), ('unavailable', 'service_unavailable'))
        local = {d['delivery_id'] for d in snapshot['local_deliveries']}
        self.assertEqual(len(local), 1)
        others = [d for i in ('credit-1', 'attention-13', 'attention-14') for d in self.deliveries_of(i)
                  if d['delivery_id'] not in local]
        self.assertEqual(len(others), 2)
        self.assertEqual({d['state'] for d in others}, {'pending'})
        # All are delivered once the service is back: of the first one nothing was offered either.
        self.receiver.tick()
        self.assertEqual(len(self.sender.calls), 3)

    def test_failing_rereads_take_no_slot_from_other_deliveries(self):
        failing = [f'attention-gone-{n}' for n in range(10)]
        for incident in failing:
            self.publish(self.attention_incident(incident))
        self.publish(self.attention_incident('attention-15'))
        original = self.client.call
        def gone(method, path, shape, value=None):
            if method == 'GET' and path.rsplit('/', 1)[-1] in failing:
                raise AlertsUnavailable('not_found')
            return original(method, path, shape, value)
        self.client.call = gone
        self.receiver.tick()
        self.client.call = original
        sent = [p['incident_id'] for p in self.sender.calls]
        self.assertIn('attention-15', sent)
        self.assertFalse(set(failing) & set(sent))
        for incident in failing:
            self.assertEqual({d['state'] for d in self.deliveries_of(incident)}, {'pending'})

    def test_resolved_within_grace_with_unconfirmed_work_is_still_told(self):
        self.config['alerts']['human_grace_seconds'] = 180
        self.receiver = self.make_receiver()
        self.publish(self.attention_incident('attention-10'))
        self.publish(self.attention_incident('attention-10', revision=2, processing_state='resolved',
                                             work_preserved=False))
        self.receiver.tick()
        sent = [p for p in self.sender.calls if p['incident_id'] == 'attention-10']
        self.assertEqual([(p['processing_state'], p['work_preserved']) for p in sent], [('open', False)])
        self.make_receiver().tick()
        self.assertEqual(len([p for p in self.sender.calls if p['incident_id'] == 'attention-10']), 1)

    def test_interrupted_withhold_never_releases_a_resolution_note(self):
        self.config['alerts']['human_grace_seconds'] = 180
        self.receiver = self.make_receiver()
        self.publish(self.attention_incident('attention-6', severity='warning'))
        original = self.client.call
        target = self.deliveries_of('attention-6')[0]['delivery_id']
        def lost(method, path, shape, value=None):
            if path.endswith(f'{target}/receipt'): raise AlertsUnavailable('service_unavailable')
            return original(method, path, shape, value)
        self.client.call = lost
        self.receiver.grace = 0
        self.receiver.tick()
        self.assertEqual(self.deliveries_of('attention-6')[0]['state'], 'uncertain')
        self.client.call = original
        self.publish(self.attention_incident('attention-6', revision=2, processing_state='resolved'))
        self.make_receiver().tick()
        self.assertNotIn('attention-6', [p['incident_id'] for p in self.sender.calls])
        self.assertEqual([d['state'] for d in self.deliveries_of('attention-6')], [self.held, self.held])

    def test_withheld_receipt_carries_its_reason_on_a_revision_1_1_core(self):
        if self.held != 'withheld':
            self.skipTest('Pinned Daimon Alerts core predates contract revision 1.1')
        self.publish(self.attention_incident('attention-9', severity='warning'))
        self.receiver.tick()
        [delivery] = self.deliveries_of('attention-9')
        self.assertEqual(delivery['state'], 'withheld')
        self.assertEqual(delivery['receipt'], {'request_id': delivery['request_id'], 'outcome': 'withheld',
                                               'withheld_reason': 'daimon_handles'})
        # Not a failed delivery: the service's failed filter does not see it.
        failed = self.client.call('GET', '/v1/deliveries?state=failed', 'DeliveryPage')['items']
        self.assertNotIn(delivery['delivery_id'], [d['delivery_id'] for d in failed])
        again = self.make_receiver()
        again.tick()
        self.assertEqual(self.deliveries_of('attention-9')[0]['receipt'], delivery['receipt'])
        # The incident that carries it is still read, and shown.
        self.assertIn('attention-9', [i['projection']['incident_id'] for i in again.snapshot()['incidents']])

    def test_pre_revision_core_receives_a_v1_failed_receipt_for_a_hold(self):
        original = self.client.call
        def pre_revision(method, path, shape, value=None):
            if path == '/v1/contract':
                raise AlertsUnavailable('not_found')  # What a pre-1.1 core answers.
            return original(method, path, shape, value)
        self.client.call = pre_revision
        self.publish(self.attention_incident('attention-10', severity='warning'))
        self.receiver.tick()
        [delivery] = self.deliveries_of('attention-10')
        self.assertEqual(delivery['state'], 'failed')
        self.assertEqual(delivery['receipt'], {'request_id': delivery['request_id'], 'outcome': 'failed'})
        local = {d['delivery_id']: d for d in self.receiver.snapshot()['local_deliveries']}
        self.assertEqual((local[delivery['delivery_id']]['outcome'], local[delivery['delivery_id']]['withheld_reason']),
                         ('withheld', 'daimon_handles'))

    def test_unavailable_contract_discovery_claims_nothing(self):
        original = self.client.call
        def down(method, path, shape, value=None):
            if path == '/v1/contract':
                raise AlertsUnavailable('service_unavailable')
            return original(method, path, shape, value)
        self.client.call = down
        self.publish(self.attention_incident('attention-11', severity='warning'))
        self.receiver.tick()
        self.assertEqual(self.receiver.snapshot()['error'], 'service_unavailable')
        self.assertEqual(self.deliveries_of('attention-11')[0]['state'], 'pending')
        self.assertNotIn(self.deliveries_of('attention-11')[0]['delivery_id'],
                         [d['delivery_id'] for d in self.receiver.snapshot()['local_deliveries']])
        self.client.call = original
        self.receiver.tick()
        self.assertEqual(self.deliveries_of('attention-11')[0]['state'], self.held)

    def contract_fails(self, *order):
        """The contract cannot be read, and the pending deliveries come in this order. How often it was asked."""
        call, collection, asked = self.client.call, self.client.collection, []
        def down(method, path, shape, value=None):
            if path == '/v1/contract':
                asked.append(path)
                raise AlertsUnavailable('capacity_exceeded')
            return call(method, path, shape, value)
        def ordered(route, shape, **filters):
            items, truncated = collection(route, shape, **filters)
            if route == '/v1/deliveries':
                items = sorted(items, key=lambda d: order.index(d['incident_id']))
            return items, truncated
        self.client.call, self.client.collection = down, ordered
        return asked, lambda: setattr(self.client, 'call', call)

    def holds_wait_and_the_payment_is_told_once(self, receiver, asked, recovers, *holds):
        def seen(receiver, state):
            self.assertEqual([p['incident_id'] for p in self.sender.calls].count('payment'), 1)
            local = [d['delivery_id'] for d in receiver.snapshot()['local_deliveries']]
            for hold in holds:
                for delivery in self.deliveries_of(hold):
                    self.assertEqual(delivery['state'], state, hold)
                    self.assertEqual(delivery['delivery_id'] in local, state != 'pending', hold)
                self.assertNotIn(hold, [p['incident_id'] for p in self.sender.calls])
        receiver.tick()
        seen(receiver, 'pending')
        self.assertEqual((receiver.snapshot()['state'], receiver.snapshot()['error']), ('unavailable', 'capacity_exceeded'))
        self.assertEqual(len(asked), 1)
        # A restart with the same fault asks again, once, and tells nothing twice.
        again = self.make_receiver()
        again.tick()
        seen(again, 'pending')
        self.assertEqual(len(asked), 2)
        recovers()
        for _ in range(2):
            again = self.make_receiver()
            again.tick()
            self.assertEqual(again.snapshot()['state'], 'available')
            seen(again, self.held)

    def test_a_contract_that_cannot_be_read_holds_back_no_send(self):
        self.receiver.tick()
        for hold in ('before', 'after'):
            self.publish(self.attention_incident(hold, severity='warning'))
        self.publish({**self.projection, 'incident_id': 'payment'})
        asked, recovers = self.contract_fails('before', 'payment', 'after')
        self.holds_wait_and_the_payment_is_told_once(self.receiver, asked, recovers, 'before', 'after')

    def test_a_hold_decided_at_the_reread_holds_back_no_send_either(self):
        self.receiver.tick()
        self.publish(self.attention_incident('resolves'))
        self.publish({**self.projection, 'incident_id': 'payment'})
        asked, recovers = self.contract_fails('resolves', 'payment')
        original = self.receiver.dispatch
        def resolved_meanwhile(delivery, withhold=None):
            if delivery['incident_id'] == 'resolves':
                self.assertIsNone(withhold)
                self.publish(self.attention_incident('resolves', revision=2, processing_state='resolved'))
            return original(delivery, withhold=withhold)
        self.receiver.dispatch = resolved_meanwhile
        self.holds_wait_and_the_payment_is_told_once(self.receiver, asked, recovers, 'resolves')

    def test_daimon_handled_incident_goes_to_the_daimon_report_not_the_human(self):
        self.publish(self.attention_incident('attention-3', severity='warning'))
        self.receiver.tick()
        self.assertEqual([p['incident_id'] for p in self.sender.calls], ['credit-1'])
        [delivery] = self.deliveries_of('attention-3')
        self.assertEqual(delivery['state'], self.held)
        report = json.loads(self.receiver.daimon_report_path.read_text())
        self.assertEqual(self.receiver.daimon_report_path.stat().st_mode & 0o077, 0)
        self.assertEqual(report['schema'], 'telecodex.daimon-alert-report/v2')
        [item] = report['incidents']  # The human-actionable credit incident is not the daimon's.
        self.assertEqual((item['incident_id'], item['for_the_person']), ('attention-3', False))
        self.assertIn('Gateway heartbeat', item['action'])
        self.publish(self.attention_incident('attention-3', revision=2, processing_state='resolved'))
        self.receiver.tick()
        self.assertEqual([p['incident_id'] for p in self.sender.calls], ['credit-1'])
        self.assertEqual(json.loads(self.receiver.daimon_report_path.read_text())['incidents'], [])

    def reported(self, *rows):
        self.receiver.report_to_daimon([{'projection': row} for row in rows], False)
        report = json.loads(self.receiver.daimon_report_path.read_text())
        return [i['incident_id'] for i in report['incidents']], report['truncated']

    def one(self, producer, incident, severity='error', at=100, **changes):
        return {**self.attention_incident(incident, severity=severity), 'producer_id': producer, 'source_at': at,
                'updated_at': at, 'receiving_scope': self.receiver.scope, 'processing_state': 'open', **changes}

    def test_a_producer_with_many_open_incidents_never_hides_another_from_the_daimon(self):
        old = [self.one('hmk-fictional', f'chapter-{n:03}', at=n) for n in range(128)]
        told, truncated = self.reported(*old, self.one('storage-fictional', 'disk-low', 'warning', at=5),
                                        self.one('hmk-fictional', 'zz-newest', at=500),
                                        self.one('hmk-fictional', 'zz-gravest', 'critical', at=1))
        self.assertTrue(truncated)
        self.assertEqual(told, [*(f'chapter-{n:03}' for n in range(91, 128)), 'zz-gravest', 'zz-newest', 'disk-low'])

    def test_an_update_of_one_left_out_puts_none_in_or_out_unless_it_is_graver(self):
        rows = [self.one('hmk-fictional', f'chapter-{n:03}', at=100 + n % 2) for n in range(41)]
        before, _ = self.reported(*rows)
        [out] = {r['incident_id'] for r in rows} - set(before)
        def updated(at, **changes):
            return [{**r, 'updated_at': at, **changes} if r['incident_id'] == out else r for r in rows]
        for at in range(1000, 1008):
            self.assertEqual(self.reported(*updated(at, summary=f'Another text {at}.'))[0], before)
        self.assertIn(out, self.reported(*updated(2000, severity='critical'))[0])

    def lane_incident(self, incident_id, **changes):
        # As the Gateway publishes a stuck Heartbeat lane (heartbeat_lane_alerts_prepare).
        return self.attention_incident(incident_id, **{'phase': 'heartbeat_reports', 'severity': 'warning',
            'problem_code': 'dispatch_unresolved', 'resource_ref': 'service-compaii-telegram', **changes})

    def told(self, *incidents):
        return [p['incident_id'] for p in self.sender.calls if p['incident_id'] in incidents]

    def test_a_stuck_heartbeat_is_never_left_to_the_daimon_and_is_told_once(self):
        reports, messaging = 'heartbeat-reports-28-1797899431417', 'heartbeat-messaging-28-1797922290625'
        self.publish(self.lane_incident(reports))
        self.receiver.tick()
        self.assertEqual(self.told(reports), [])  # It may still repair itself.
        self.assertEqual(self.deliveries_of(reports)[0]['state'], 'pending')
        self.receiver.channel_grace = 0
        self.publish(self.lane_incident(messaging, phase='heartbeat_messaging'))
        self.receiver.tick()
        self.receiver.tick()
        self.assertEqual(len(self.told(reports, messaging)), 1)  # One stall, one notice.
        [first] = self.told(reports, messaging)
        second = messaging if first == reports else reports
        self.assertEqual(self.deliveries_of(second)[0]['state'], 'pending')  # Not settled: it waits for the first.
        reasons = {d.get('withheld_reason') for d in self.receiver.snapshot()['local_deliveries']}
        self.assertNotIn('daimon_handles', reasons)
        report = {i['incident_id']: i for i in json.loads(self.receiver.daimon_report_path.read_text())['incidents']}
        self.assertEqual({i: report[i]['for_the_person'] for i in (reports, messaging)}, {reports: True, messaging: True})
        # Resolved: told no more, and a later stall is a new one.
        for incident, lane in ((reports, 'heartbeat_reports'), (messaging, 'heartbeat_messaging')):
            self.publish(self.lane_incident(incident, phase=lane, revision=2, processing_state='resolved'))
        later = 'heartbeat-reports-28-1798000000000'
        self.publish(self.lane_incident(later))
        self.receiver.tick()
        self.assertEqual(len(self.told(reports, messaging)), 1)
        self.assertEqual(self.told(later), [later])

    def test_a_second_stuck_lane_is_told_when_the_first_ends_and_it_goes_on(self):
        self.receiver.channel_grace = 0
        phases = {'heartbeat-messaging-28-1797922290625': 'heartbeat_messaging',
                  'heartbeat-reports-28-1797922290700': 'heartbeat_reports'}
        for incident, phase in phases.items():
            self.publish(self.lane_incident(incident, phase=phase))
        for _ in range(3):
            self.receiver.tick()
        [first] = self.told(*phases)
        self.publish(self.lane_incident(first, phase=phases[first], revision=2, processing_state='resolved'))
        for _ in range(3):
            self.receiver.tick()
        self.assertEqual(sorted(self.told(*phases)), sorted(phases))  # The one that goes on, once.

    def test_a_stuck_channel_is_told_in_plain_words_without_promising_that_the_daimon_handles_it(self):
        value = self.lane_incident('heartbeat-reports-28-1797899431417')
        for language, asks, promise in (('es', 'pedime que lo revise', 'me estoy ocupando'),
                                        ('en', 'ask me to check it', 'I am taking care of it')):
            notices = load_notices(language)
            for text in (notices.render(value), notices.headline(value)):
                self.assertIn(asks, text)
                self.assertNotIn(promise, text)
                for diagnostic in (value['incident_id'], value['phase'], value['problem_code'], value['summary']):
                    self.assertNotIn(diagnostic, text)
        # An ordinary incident of the daimon's is still its own, quietly.
        self.assertFalse(load_notices('es').notify_human(self.attention_incident('attention-3', severity='warning')))

    def test_a_topics_incident_names_what_is_wrong_and_not_the_service_it_comes_from(self):
        said = {}
        for phase in ('matrix_body', 'topic_turns', 'session_start', 'session_held', 'entry_ends', 'release_refused', 'loop_brake',
                      'goal_recovery', 'topic_repetition', 'harness_version', 'release_behind', 'identity', 'standing_identity', 'relay_down'):
            value = self.lane_incident(f'core-{phase}-100_8-1', phase=phase)
            for language, telegram in (('es', 'Telegram'), ('en', 'Telegram')):
                notices = load_notices(language)
                self.assertEqual(telegram in notices.headline(value), phase == 'relay_down', (phase, language))
                self.assertNotEqual(notices.subject(value), 'default')
                said[phase, language] = notices.subject(value)
        self.assertEqual({said['matrix_body', 'es'], said['topic_turns', 'es'], said['identity', 'es']}, {'signature', 'conversation', 'identity'})
        # A lost signature is nothing the person can repair: no notice, no card.
        self.assertFalse(load_notices('es').notify_human(self.lane_incident(
            'core-matrix_body-100_8-1', phase='matrix_body', severity='error', problem_code='service_unavailable')))

    def test_the_owner_names_the_general_conversations_own_failures_as_the_channel(self):
        general, other = 'core-topic_turns-100_1-1798000000000', 'core-topic_turns-100_8-1798000000000'
        self.config['alerts']['daimon_channel'] = ['^core-[a-z_]+-100_1-']
        self.receiver = self.make_receiver()
        self.receiver.channel_grace = 0
        for incident in (general, other):
            self.publish(self.lane_incident(incident, phase='topic_turns', severity='error'))
        self.receiver.tick()
        self.assertEqual(self.told(general, other), [general])
        self.config['alerts']['daimon_channel'] = '^core-'
        with self.assertRaises(ValueError): self.make_receiver()

    def test_daimon_scope_incident_reaches_only_the_daimon_report(self):
        # The 'daimon' scope has no route: the service creates no delivery for it.
        self.config['alerts']['daimon_scopes'] = ['daimon']
        self.receiver = self.make_receiver()
        # A human-action code at critical severity: the daimon-only scope still decides.
        self.publish(self.attention_incident('loop-1', receiving_scope='daimon', problem_code='payment_required'))
        self.receiver.tick()
        self.assertEqual([p['incident_id'] for p in self.sender.calls], ['credit-1'])
        self.assertEqual(self.deliveries_of('loop-1'), [])
        view = self.receiver.snapshot()
        self.assertNotIn('loop-1', [r['projection']['incident_id'] for r in view['incidents']])
        report = json.loads(self.receiver.daimon_report_path.read_text())
        [item] = report['incidents']
        self.assertEqual((item['incident_id'], item['receiving_scope'], item['for_the_person']),
                         ('loop-1', 'daimon', False))
        self.publish(self.attention_incident('loop-1', revision=2, receiving_scope='daimon',
                                             processing_state='resolved', work_preserved=False))
        self.receiver.tick()
        # Resolved: it leaves the report and was never shown or sent to the human.
        self.assertEqual(json.loads(self.receiver.daimon_report_path.read_text())['incidents'], [])
        view = self.receiver.snapshot()
        self.assertNotIn('loop-1', [r['projection']['incident_id']
                                    for r in view['incidents'] + view['resolved_incidents']])
        self.assertEqual([p['incident_id'] for p in self.sender.calls], ['credit-1'])
        with self.assertRaises(AlertsUnavailable):
            Told(self.config, self.provider).acknowledge('fixture', 'loop-1', 'a' * 32)

    def test_read_only_receiver_without_a_bot_carries_the_daimon_report(self):
        # A body whose human chose no Telegram bot: no bot_id, no bot token, nothing to send with.
        self.provider.receiver = {'telegram': {'enabled': False}}
        config = {**self.config, 'state_dir': str(self.root / 'no-bot'),
                  'alerts': {**self.config['alerts'], 'deliver': False, 'daimon_scopes': ['daimon']}}
        del config['bot_id']
        receiver = Receiver(config, self.provider, client=self.client)
        self.assertIsNone(receiver.sender)
        self.publish(self.attention_incident('loop-2', receiving_scope='daimon'))
        receiver.tick()
        [item] = json.loads(receiver.daimon_report_path.read_text())['incidents']
        self.assertEqual((item['incident_id'], item['receiving_scope'], item['for_the_person']),
                         ('loop-2', 'daimon', False))
        self.assertEqual(self.deliveries_of('loop-2'), [])
        with self.assertRaises(ValueError):
            Receiver({**config, 'alerts': {**config['alerts'], 'deliver': True}}, self.provider, client=self.client)

    def test_daimon_scopes_are_bounded_and_exclude_the_receiving_scope(self):
        for scopes in ('daimon', ['human'], ['daimon', 'daimon'], ['bad scope']):
            self.config['alerts']['daimon_scopes'] = scopes
            with self.assertRaises((ValueError, AlertsUnavailable)):
                self.make_receiver()

    def test_bot_rotation_denies_cached_browser_view(self):
        bot_token = self.root / 'bot-token'
        bot_token.write_text('fictional-original-bot-token')
        bot_token.chmod(0o600)
        self.provider.receiver = {'telegram': {'bot_token_file': str(bot_token)}}
        config = {**self.config, 'bot_username': 'TestBot'}
        self.receiver.deliver = False
        self.receiver.tick()
        client = self.web(config)
        headers = {'origin': 'https://example.test'}
        session = client.post('/api/session', json={'init_data': '100'}, headers=headers).json()
        headers['authorization'] = 'Bearer ' + session['session_token']
        self.assertEqual(client.get('/api/alerts', headers=headers).status_code, 200)
        bot_token.write_text('fictional-replacement-bot-token')
        self.assertEqual(client.get('/api/alerts', headers=headers).status_code, 503)


if __name__ == '__main__': unittest.main(verbosity=2)
