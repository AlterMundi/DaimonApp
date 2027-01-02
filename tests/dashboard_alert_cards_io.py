"""Human-actionable alerts become one card in the responsible human's Questbook.

Real published Alerts HTTP/SQLite core; the Questbook is a fake Holodeck own-native
world port with the DaimonCards writer's create/read/apply semantics; Telegram is fictional.
"""
import hashlib
import json
import os
from pathlib import Path
import secrets
import socket
import socketserver
import subprocess
import sys
import tempfile
import threading
import time
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from alerts.client import AlertsUnavailable, Client
from alerts.receiver import Receiver
from alerts.cards import RETRY_SECONDS, Responsibility
from alerts.notice import load as load_notices

CORE = Path(os.environ.get('ALERTS_CORE_SOURCE', ROOT.parent / 'daimon-alerts')).resolve()
BEING = 'dm:being:v1:' + 'A' * 43
PAIRED, SEAT_OWNER, UNLANED = 'human:paired', 'human:seat-owner', 'human:no-lane'
OWN_PROJECT = '11111111-1111-4111-8111-111111111111'
OWNER_PROJECT = '22222222-2222-4222-8222-222222222222'


class FakeQuestbook:
    """One Holodeck world port: per-project access for this being and DaimonCards semantics."""
    def __init__(self, path):
        self.path, self.cards, self.operations, self.requests = str(path), {}, {}, []
        self.access = {OWN_PROJECT: True, OWNER_PROJECT: True}
        self.drop_reply_after_apply = 0
        book = self
        class Handler(socketserver.StreamRequestHandler):
            def handle(self):
                request = json.loads(self.rfile.readline())
                reply = book.handle(request)
                if reply is not None:
                    self.wfile.write(json.dumps(reply).encode() + b'\n')
        self.server = socketserver.ThreadingUnixStreamServer(self.path, Handler)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def close(self):
        self.server.shutdown()
        self.server.server_close()

    def board(self, project):
        return [card for (p, _), card in self.cards.items() if p == project]

    def handle(self, request):
        assert set(request) == {'ownNative', 'operation', 'args'} and request['ownNative'] is True
        assert request['operation'] == 'questbook'
        args = dict(request['args'])
        project = args.pop('project')
        self.requests.append((project, args))
        write = args['type'] == 'apply'
        if not self.access.get(project):
            return {'ok': False, 'code': 'access'}
        if args['type'] == 'read':
            return {'ok': True, 'result': self.cards.get((project, args['card']))}
        if not write:
            return {'ok': False, 'code': 'invalid'}
        command = args['command']
        prior = self.operations.get((project, command['operation']))
        if prior is not None:
            if prior['command'] == command:
                return {'ok': True, 'result': {'status': 'retained', 'event': prior}}
            return {'ok': True, 'result': {'status': 'conflict', 'reason': 'operation_changed',
                                           'current_revision': self.cards[(project, command['card'])]['revision']}}
        key = (project, command['card'])
        card, action = self.cards.get(key), command['action']
        if action['type'] == 'create_issue':
            if card is not None:
                return {'ok': False, 'code': 'exists'}
            card = {'id': command['card'], 'project': project, 'revision': 0, 'title': action['title'],
                    'issue_description': action['description'], 'status': 'open', 'assignee': None,
                    'evidence': [], 'revised_by': {'kind': 'daimon', 'subject': BEING}, 'objectives': []}
        elif card is None:
            return {'ok': False, 'code': 'missing'}
        if command['expected_revision'] != (card['revision'] if key in self.cards else 0):
            return {'ok': True, 'result': {'status': 'conflict', 'reason': 'stale_revision',
                                           'current_revision': card['revision']}}
        card = dict(card)
        if action['type'] == 'edit_title':
            card['title'] = action['title']
        elif action['type'] == 'set_status':
            card['status'] = action['status']
        card['revision'] += 1
        self.cards[key] = card
        event = {'committed_at_ms': int(time.time() * 1000), 'command': command, 'card': card}
        self.operations[(project, command['operation'])] = event
        if self.drop_reply_after_apply:
            self.drop_reply_after_apply -= 1
            return None
        return {'ok': True, 'result': {'status': 'applied', 'event': event}}

    def complete_as_human(self, project, card_id):
        card = dict(self.cards[(project, card_id)], status='done')
        card['revision'] += 1
        self.cards[(project, card_id)] = card


class NativeProvider:
    human = 100
    binding_bytes = b'fictional receiving authority'
    allowed = True
    def assert_binding(self): pass
    def authorized(self, human): return self.allowed and human == self.human


class NoticeSender:
    token = 'fictional-bot-binding'
    def __init__(self):
        self.calls, self.notices = [], load_notices('es')
    def assert_binding(self): pass
    held, outage = (), None
    def ready(self): pass
    def settled(self, latest, goes_on): return []
    def forget(self, db, name): pass
    def send(self, name, request, projection, latest, card=None):
        self.calls.append((projection, card, self.notices.render(projection, card=card)))
        return {'outcome': 'delivered', 'message_ref': 'message-17', 'destination_ref': 'human-100'}


class QuestbookCards(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        if not (CORE / 'target/debug/daimon-alerts').is_file():
            raise RuntimeError('Build the published pinned Daimon Alerts runtime before these tests')

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix='alert-cards-')
        self.root = Path(self.tmp.name)
        self.root.chmod(0o700)
        with socket.socket() as stream:
            stream.bind(('127.0.0.1', 0))
            port = stream.getsockname()[1]
        token = self.root / 'token'
        value = secrets.token_urlsafe(32)
        token.write_text(value)
        token.chmod(0o600)
        actor = dict(actor_id='fixture-receiver', token_sha256=hashlib.sha256(value.encode()).hexdigest(),
            producers=['fixture', 'claude-pool'], scopes=['human'], adapters=['telegram'],
            grants=['publish', 'read', 'status', 'acknowledge', 'deliver'])
        core = self.root / 'core.json'
        core.write_text(json.dumps(dict(database=str(self.root / 'core.sqlite'), listen=f'127.0.0.1:{port}',
            freshness_seconds=60, max_incidents=1000, retention_seconds=600, actors=[actor],
            routes=[dict(receiving_scope='human', adapter_id='telegram')])))
        core.chmod(0o600)
        self.process = subprocess.Popen([str(CORE / 'target/debug/daimon-alerts'), 'serve', str(core)],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        self.addCleanup(self.process.wait, 5)
        self.addCleanup(self.process.terminate)
        self.questbook = FakeQuestbook(self.root / 'world.sock')
        self.addCleanup(self.questbook.close)
        self.map = self.root / 'responsibility.json'
        self.write_map()
        self.config = dict(state_dir=str(self.root / 'receiving'), origin='https://example.test',
            prefix='/sessions', bot_id=123, alerts=dict(enabled=True, base_url=f'http://127.0.0.1:{port}',
                token_file=str(token), receiving_scope='human', adapter_id='telegram', deliver=True,
                human_grace_seconds=0, language='es', questbook=dict(responsibility_file=str(self.map))))
        self.client = Client(self.config['alerts'])
        for _ in range(100):
            try:
                self.client.call('GET', '/v1/status', 'Status')
                break
            except AlertsUnavailable:
                time.sleep(.03)
        else:
            self.fail('Published runtime was not ready')
        self.sender = NoticeSender()
        self.receiver = self.make_receiver()
        self.addCleanup(self.tmp.cleanup)

    def write_map(self, **changes):
        lane = lambda project: {'socket': self.questbook.path, 'project': project}
        data = {'schema': 'telecodex.alert-responsibility/v1', 'paired_human': PAIRED,
                'humans': {PAIRED: {'questbook': lane(OWN_PROJECT)},
                           SEAT_OWNER: {'language': 'en', 'questbook': lane(OWNER_PROJECT)},
                           UNLANED: {'language': 'es'}},
                'resources': [
                    {'producer': '^claude-pool$', 'resource': '^seat-ai002$', 'human': SEAT_OWNER,
                     'record': 'pool seat owner'},
                    {'producer': '^claude-pool$', 'resource': '^seat-ai009$', 'human': UNLANED,
                     'record': 'pool seat owner'}],
                **changes}
        self.map.write_text(json.dumps(data))

    def make_receiver(self):
        return Receiver(self.config, NativeProvider(), client=self.client, sender=self.sender)

    def incident(self, incident_id='credit-1', producer='fixture', **changes):
        now = int(time.time())
        return {'schema': 'daimon-alerts/v1', 'producer_id': producer, 'incident_id': incident_id,
                'operation_id': 'batch-1', 'revision': 1, 'receiving_scope': 'human', 'phase': 'index',
                'resource_ref': 'worker', 'severity': 'error', 'problem_code': 'payment_required',
                'summary': 'Fictional credit failure on account 42.', 'action': 'Run billing-cli topup.',
                'source_at': now, 'updated_at': now, 'processing_state': 'open', 'work_preserved': True,
                **changes}

    def publish(self, value):
        self.client.call('PUT', f"/v1/incidents/{value['producer_id']}/{value['incident_id']}", 'Acceptance', value)

    def resolve(self, value):
        self.publish({**value, 'revision': value['revision'] + 1, 'processing_state': 'resolved',
                      'updated_at': int(time.time())})

    def applies(self):
        return [args for _, args in self.questbook.requests if args['type'] == 'apply']

    def assert_plain(self, card, value):
        text = card['title'] + card['issue_description']
        for diagnostic in (value['producer_id'], value['incident_id'], value['problem_code'],
                           value['summary'], value['action'], value['resource_ref'], 'account 42'):
            self.assertNotIn(diagnostic, text)

    def test_paired_human_gets_one_plain_card_that_closes_when_the_incident_resolves(self):
        value = self.incident()
        self.publish(value)
        self.receiver.tick()
        [card] = self.questbook.board(OWN_PROJECT)
        self.assertEqual(card['title'], 'Un servicio externo que uso necesita tu ayuda')
        self.assertIn('recargá el crédito', card['issue_description'])
        self.assertIn('se agotó el crédito', card['issue_description'])
        self.assert_plain(card, value)
        self.assertEqual(self.questbook.board(OWNER_PROJECT), [])
        # The Telegram notice points to the card instead of repeating the details.
        [(_, pointer, text)] = self.sender.calls
        self.assertEqual(pointer, 'own')
        self.assertIn('Te dejé una tarjeta en tu Questbook', text)
        self.assertNotIn('recargá el crédito', text)
        self.assertEqual(self.receiver.snapshot()['local_cards'][0]['state'], 'open')
        # Later ticks and a restart neither repeat the card nor write again.
        self.receiver.tick()
        self.make_receiver().tick()
        self.assertEqual(len(self.applies()), 1)
        self.resolve(value)
        self.receiver.tick()
        [card] = self.questbook.board(OWN_PROJECT)
        self.assertEqual((card['status'], card['revision']), ('done', 2))
        # The resolution itself is never announced; the incident just leaves the human's view.
        self.assertEqual([c[0]['processing_state'] for c in self.sender.calls], ['open'])
        self.receiver.tick()
        self.assertEqual(len(self.applies()), 2)

    def test_incident_resolved_within_grace_never_becomes_a_card(self):
        self.config['alerts']['human_grace_seconds'] = 180
        self.receiver = self.make_receiver()
        value = self.incident('credit-2')
        self.publish(value)
        self.receiver.tick()
        self.resolve(value)
        self.receiver.tick()
        self.assertEqual(self.questbook.requests, [])
        self.assertEqual(self.receiver.snapshot()['local_cards'][0]['state'], 'closed')

    def test_daimon_handled_incident_gets_no_card(self):
        self.publish(self.incident('attention-1', resource_ref='gateway-attention-host', severity='critical',
                                   problem_code='service_unavailable'))
        self.receiver.tick()
        self.assertEqual(self.questbook.requests, [])
        self.assertIsNone(self.sender.calls[0][1])

    def test_seat_owner_gets_the_card_in_their_own_questbook_and_language(self):
        value = self.incident('quota-1', producer='claude-pool', resource_ref='seat-ai002',
                              problem_code='quota_exhausted')
        self.publish(value)
        self.receiver.tick()
        self.assertEqual(self.questbook.board(OWN_PROJECT), [])
        [card] = self.questbook.board(OWNER_PROJECT)
        self.assertEqual(card['title'], 'An outside service I use needs your help')
        self.assertIn('check the service quota', card['issue_description'])
        self.assert_plain(card, value)
        [(_, pointer, text)] = self.sender.calls
        self.assertEqual(pointer, 'other')
        self.assertIn('la persona responsable', text)
        self.assertNotIn('cuota', text.split('\n', 1)[1])
        self.resolve(value)
        self.receiver.tick()
        self.assertEqual(self.questbook.board(OWNER_PROJECT)[0]['status'], 'done')

    def test_no_lane_or_refused_access_never_widens_the_audience(self):
        unlaned = self.incident('quota-2', producer='claude-pool', resource_ref='seat-ai009',
                                problem_code='quota_exhausted')
        self.publish(unlaned)
        self.questbook.access[OWNER_PROJECT] = False
        refused = self.incident('quota-3', producer='claude-pool', resource_ref='seat-ai002',
                                problem_code='quota_exhausted')
        self.publish(refused)
        self.receiver.tick()
        self.assertEqual(self.questbook.cards, {})
        self.assertFalse(any(project == OWN_PROJECT for project, _ in self.questbook.requests))
        states = {c['incident_id']: c['state'] for c in self.receiver.snapshot()['local_cards']}
        self.assertEqual(states, {'quota-2': 'unrouted', 'quota-3': 'refused'})
        # Without a confirmed card the human keeps the complete plain notice.
        self.assertEqual({c[1] for c in self.sender.calls}, {None})
        self.assertTrue(all('revisá la cuota' in c[2] for c in self.sender.calls))
        # A refusal waits before asking again; the Questbook is not polled every tick.
        attempts = len(self.questbook.requests)
        self.receiver.tick()
        self.assertEqual(len(self.questbook.requests), attempts)
        self.questbook.access[OWNER_PROJECT] = True
        self.receiver.cards.reconcile([self.client.call('GET', '/v1/incidents/claude-pool/quota-3', 'Incident')],
                                      self.receiver.current_incident, lambda p: True,
                                      now=time.time() + RETRY_SECONDS + 1)
        self.assertEqual(len(self.questbook.board(OWNER_PROJECT)), 1)
        self.assertEqual(self.questbook.board(OWN_PROJECT), [])

    def test_lost_reply_retries_the_same_operation_and_opens_one_card(self):
        self.questbook.drop_reply_after_apply = 1
        value = self.incident('credit-3')
        self.publish(value)
        self.receiver.tick()
        self.assertEqual(self.receiver.snapshot()['local_cards'][0]['state'], 'waiting')
        self.assertIsNone(self.sender.calls[0][1])  # Unconfirmed card: the notice stays complete.
        self.make_receiver().tick()
        self.assertEqual(len(self.questbook.board(OWN_PROJECT)), 1)
        [first, second] = self.applies()
        self.assertEqual(first['command'], second['command'])
        self.assertEqual(self.receiver.snapshot()['local_cards'][0]['state'], 'open')

    def test_card_the_human_completed_is_not_reopened_or_rewritten(self):
        value = self.incident('credit-4')
        self.publish(value)
        self.receiver.tick()
        [card] = self.questbook.board(OWN_PROJECT)
        self.questbook.complete_as_human(OWN_PROJECT, card['id'])
        self.receiver.tick()
        self.resolve(value)
        self.receiver.tick()
        self.assertEqual(len(self.applies()), 1)
        self.assertEqual(self.questbook.board(OWN_PROJECT)[0]['status'], 'done')
        self.assertEqual(self.receiver.snapshot()['local_cards'][0]['state'], 'closed')

    def test_responsibility_map_is_closed_data(self):
        data = json.loads(self.map.read_text())
        self.assertEqual(Responsibility(data).responsible(self.incident()), PAIRED)
        for broken in ({**data, 'schema': 'other'}, {**data, 'extra': 1},
                       {**data, 'paired_human': 'nico'},
                       {**data, 'resources': [{'human': SEAT_OWNER}]},
                       {**data, 'humans': {PAIRED: {'questbook': {'socket': 'relative', 'project': OWN_PROJECT}}}}):
            with self.assertRaises(ValueError):
                Responsibility(broken)
        self.config['alerts']['questbook'] = dict(responsibility_file=str(self.map), extra=True)
        with self.assertRaises(ValueError):
            self.make_receiver()


if __name__ == '__main__':
    unittest.main()
