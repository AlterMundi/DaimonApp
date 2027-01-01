#!/usr/bin/env python3
"""An app becomes a device of the person: it asks, they accept in their Home, and it speaks as them."""
import hashlib
import json
import secrets
import sys
import time
import unittest
import uuid
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import dashboard_companion_io as companion
from dashboard import devices as devices_module
from dashboard.companion import APP_LIFE

HOME = 'https://home.example.test'
BASE = '/api/gateway/v1/devices'


class Devices(unittest.TestCase):
    def setUp(self):
        self.fixture = companion.Companion()
        self.fixture.setUp()
        self.config, self.provider = self.fixture.config, self.fixture.provider
        self.headers, self.device = self.fixture.headers, self.fixture.device
        self.config['shared_auth'] = {'enabled': True, 'home_origin': HOME, 'workspace_access': True,
            'artifact_access': True, 'native_decision_access': True}
        self.config['additional_origins'] = [HOME]
        self.fixture.client.close()
        self.client = self.again()
        self.identity = {'contract': 'dm.home-session/v1', 'origin': HOME, 'expires': int(time.time()) + 3600,
            'actor': {'kind': 'human', 'ref': 'human:telegram:100', 'name': 'Ada'}}
        patcher = patch('dashboard.home_auth.identity_response', side_effect=lambda *_: self.identity)
        patcher.start()
        self.addCleanup(patcher.stop)
        self.browser = {'Host': 'home.example.test', 'Origin': HOME, 'Cookie': '__Host-home=' + 'h' * 43}
        self.browser['X-Dashboard-CSRF'] = self.client.get(
            '/api/interaction/access', headers=self.browser).json()['csrf']
        self.secret = secrets.token_urlsafe(32)
        self.challenge = hashlib.sha256(self.secret.encode()).hexdigest()
        self.app = {'Host': 'home.example.test', 'Origin': HOME, 'Authorization': 'Companion ' + self.secret,
            'X-Dashboard-CSRF': devices_module.csrf(self.challenge)}

    def again(self):
        self.fixture.client = self.fixture.client_for()
        return self.fixture.client

    def tearDown(self):
        self.fixture.tearDown()

    def ask(self, **more):
        body = {'challenge': self.challenge, 'label': 'Phone of Ada', 'device': 'phone', **more}
        return self.client.post(BASE + '/ask', json=body, headers={'Origin': HOME})

    def claim(self, secret=None):
        return self.client.post(BASE + '/claim', json={'secret': secret or self.secret}, headers={'Origin': HOME})

    def decide(self, accept=True, headers=None):
        return self.client.post(f'{BASE}/waiting/{self.challenge}', json={'accept': accept},
                                headers=headers or self.browser)

    def pair(self):
        self.assertEqual(self.ask().status_code, 200)
        self.assertEqual(self.decide().json(), {'state': 'accepted'})
        return self.claim().json()

    def path(self):
        return Path(self.config['companion']['grants_dir']) / (self.challenge + '.json')

    def test_the_person_accepts_and_the_app_is_in(self):
        asked = self.ask()
        self.assertEqual(asked.status_code, 200, asked.text)
        code = asked.json()['code']
        self.assertRegex(code, r'^\d{6}$')
        self.assertEqual(asked.json()['page'], HOME + '/interaction/pair?device=' + self.challenge)
        self.assertEqual(self.claim().json(), {'state': 'waiting'})
        self.assertEqual(self.client.get('/api/gateway/v1/originals', headers=self.app).status_code, 401)
        seen = self.client.get(f'{BASE}/waiting/{self.challenge}', headers=self.browser)
        self.assertEqual(seen.json(), {'label': 'Phone of Ada', 'device': 'phone', 'code': code})
        self.assertEqual(self.decide().json(), {'state': 'accepted'})
        given = self.claim()
        self.assertEqual({k: given.json()[k] for k in ('state', 'origin', 'prefix', 'grant_id')},
            {'state': 'accepted', 'origin': HOME, 'prefix': '/interaction', 'grant_id': self.challenge})
        # Nothing that opens a door went by: neither the answer nor the grant has the secret.
        self.assertNotIn(self.secret, given.text + self.path().read_text())
        self.assertEqual(self.claim().status_code, 404, 'a second claim gives nothing')
        self.assertEqual(self.decide().status_code, 404, 'nor is it accepted twice')
        self.assertEqual(self.ask().status_code, 400, 'nor does it ask again')

    def test_an_app_knows_whose_it_is_and_two_people_of_one_gateway_are_two(self):
        def whose():
            self.secret = secrets.token_urlsafe(32)
            self.challenge = hashlib.sha256(self.secret.encode()).hexdigest()
            self.app['Authorization'] = 'Companion ' + self.secret
            self.pair()
            said = self.client.get('/api/gateway/v1', headers=self.app).json()['client']
            self.assertEqual(set(said), {'kind', 'person'})
            self.assertRegex(said['person'], '^[a-f0-9]{64}$')
            self.assertNotEqual(said['person'], json.loads(self.path().read_text())['authority'])
            return said['person']
        ada = whose()
        self.assertEqual(whose(), ada, 'the same person who connects again')
        # Another person of the same Gateway: the same number there, another one at the Home.
        self.config['shared_auth']['human_ref'] = 'human:local:berta'
        self.identity['actor']['ref'] = 'human:local:berta'
        self.fixture.client.close()
        self.client = self.again()
        self.browser['X-Dashboard-CSRF'] = self.client.get(
            '/api/interaction/access', headers=self.browser).json()['csrf']
        self.assertNotEqual(whose(), ada)
        operator = self.client.get('/api/gateway/v1', headers=self.headers).json()['client']
        self.assertEqual(operator, {'kind': 'device'}, 'an enrolled device is of the operator')

    def test_what_it_writes_is_the_persons_with_the_app_and_its_device(self):
        self.pair()
        calls = []
        self.provider.conversation_input_submit = lambda body, **how: calls.append((body, how)) or {'phase': 'queued'}
        body = {'id': str(uuid.uuid4()), 'text': 'Synthetic', 'client': {'surface': 'telegram'}}
        sent = self.client.post('/api/gateway/v1/originals', json=body, headers=self.app)
        self.assertEqual(sent.status_code, 200, sent.text)
        self.assertEqual(calls, [({**body, 'client': {'surface': 'daimonapp', 'device': 'phone'}},
                                  {'private_host_access': True})])
        wrong = {**self.app, 'X-Dashboard-CSRF': 'x' * 43}
        self.assertEqual(self.client.post('/api/gateway/v1/originals', json=body, headers=wrong).status_code, 403)
        self.assertEqual(len(calls), 1)

    def test_what_is_said_to_it_carries_the_app_and_its_device_too(self):
        self.pair()
        calls = []
        self.provider.conversation_voice_submit = lambda metadata, data, **how: calls.append((metadata, how)) or {'phase': 'preparing'}
        sound = b'OggS synthetic'
        spoken = {'X-Input-Binding': 'a' * 64, 'X-Input-Id': str(uuid.uuid4()), 'Content-Type': 'audio/ogg',
                  'X-Audio-Sha256': hashlib.sha256(sound).hexdigest()}
        said = self.client.post('/api/gateway/v1/voice', content=sound, headers={**self.app, **spoken})
        self.assertEqual(said.status_code, 200, said.text)
        self.assertEqual(calls[0][0]['client'], {'surface': 'daimonapp', 'device': 'phone'})
        self.assertEqual(calls[0][1], {'paired': True})
        # The browser says nothing of itself here, and the Gateway calls that voice, as before.
        self.assertEqual(self.client.post('/api/gateway/v1/voice', content=sound, headers={**self.browser, **spoken}).status_code, 200)
        self.assertNotIn('client', calls[1][0])

    def test_how_long_ago_it_was_given_counts_what_the_request_took_to_come_in(self):
        self.pair()
        calls = []
        self.provider.conversation_input_submit = lambda body, **how: calls.append(body) or {'phase': 'queued'}
        self.provider.conversation_voice_submit = lambda metadata, data, **how: calls.append(metadata) or {'phase': 'preparing'}

        def slow(data):
            yield data[:5]
            time.sleep(0.3)
            yield data[5:]
        body = {'id': str(uuid.uuid4()), 'text': 'Synthetic', 'given_ago_ms': 1000}
        sound = b'OggS synthetic'
        spoken = {'X-Input-Binding': 'a' * 64, 'X-Input-Id': str(uuid.uuid4()), 'Content-Type': 'audio/ogg',
                  'X-Audio-Sha256': hashlib.sha256(sound).hexdigest()}

        def write(ago):
            data = json.dumps({**body, 'given_ago_ms': ago}).encode()
            return self.client.post('/api/gateway/v1/originals', content=slow(data), headers={**self.app, 'Content-Type': 'application/json'})

        def say(ago):
            return self.client.post('/api/gateway/v1/voice', content=slow(sound), headers={**self.app, **spoken, 'X-Given-Ago-Ms': ago})
        for given in (write(1000), say('1000')):
            self.assertEqual(given.status_code, 200, given.text)
            self.assertIn(calls[-1]['given_ago_ms'], range(1300, 20000))
        for wrong in (-1, 1.5, True, '1000', None):
            self.assertEqual(write(wrong).status_code, 400, wrong)
        for wrong in ('-1', '1.5', 'now', '', '٣'.encode()):
            self.assertEqual(say(wrong).status_code, 400, wrong)
        self.assertEqual(len(calls), 2)
        # A client that does not say it adds nothing.
        del body['given_ago_ms']
        self.assertEqual(self.client.post('/api/gateway/v1/originals', json=body, headers=self.app).status_code, 200)
        self.assertNotIn('given_ago_ms', calls[-1])

    def test_a_removed_one_hears_nothing_more_in_what_it_had_open(self):
        self.pair()
        self.provider.receiver = {'db_path': str(self.fixture.root / 'source.db')}

        async def changes(paths, subscriptions, **_):
            yield {'conversation'}
            answer = self.fixture.grants.revoke(self.challenge)
            self.assertTrue(answer['revoked'])
            yield set()   # not even an empty heartbeat is written to it
            self.fail('it went on after the device was taken back')

        with patch('dashboard.live.changes', changes):
            heard = self.client.get('/api/gateway/v1/changes', headers=self.app)
        self.assertEqual(heard.text.count('data: {"changes"'), 1, heard.text)
        self.assertTrue(heard.text.endswith('event: expired\ndata: {}\n\n'))
        self.assertNotIn('keepalive', heard.text)

    def test_what_a_heartbeat_finds_is_not_told_to_one_that_was_removed_meanwhile(self):
        self.pair()
        self.provider.receiver = {'db_path': str(self.fixture.root / 'source.db')}
        looks, revoke = [], self.fixture.grants.revoke

        class Look:
            def __call__(self):
                looks.append(1)
                if len(looks) == 3:
                    revoke(challenge)
                return len(looks), len(looks)

            def close(self):
                pass

        challenge = self.challenge

        async def changes(paths, subscriptions, **_):
            yield {'conversation'}
            yield set()   # an empty heartbeat that finds something: told, with its grant looked at
            yield set()   # the device is removed while this one looks
            self.fail('it went on after the device was taken back')

        self.provider.stream_look = Look
        with patch('dashboard.live.changes', changes):
            heard = self.client.get('/api/gateway/v1/changes', headers=self.app).text
        self.assertEqual(len(looks), 3)
        self.assertEqual(heard.count('data: {"changes"'), 2, heard)
        self.assertTrue(heard.endswith('event: expired\ndata: {}\n\n'))

    def test_it_can_what_the_person_can_at_that_moment(self):
        self.pair()
        operations = self.client.get('/api/gateway/v1', headers=self.app).json()['operations']
        in_browser = self.client.get('/api/gateway/v1', headers=self.browser).json()['operations']
        self.assertEqual(operations, in_browser)
        self.assertIn('request.decide', operations)
        self.assertIn('topic.list', operations)
        # The Home's standing narrows, and the same grant with it.
        self.config['shared_auth'].update(native_decision_access=False, artifact_access=False)
        self.client.close()
        self.client = self.again()
        operations = self.client.get('/api/gateway/v1', headers=self.app).json()['operations']
        self.assertNotIn('request.decide', operations)
        self.assertNotIn('file.read', operations)
        for key in ('workspace_access', 'native_decision_access', 'artifact_access', 'alerts_access'):
            self.assertNotIn(key, json.loads(self.path().read_text()))
        # Another person is paired: the app of the one before is nobody's.
        self.config['shared_auth']['human_ref'] = 'human:telegram:101'
        self.client.close()
        self.client = self.again()
        self.assertEqual(self.client.get('/api/gateway/v1', headers=self.app).status_code, 401)

    def test_only_the_person_in_their_browser_accepts_lists_and_removes(self):
        self.pair()
        listed = self.client.get(BASE, headers=self.browser).json()['devices']
        self.assertEqual([(one['id'], one['label']) for one in listed], [(self.challenge, 'Phone of Ada')])
        other = hashlib.sha256(b'other').hexdigest()
        self.ask(challenge=other)
        for headers in (self.app, self.headers):
            for method, path, body in (('GET', BASE, None), ('GET', f'{BASE}/waiting/{other}', None),
                    ('POST', f'{BASE}/waiting/{other}', {'accept': True}), ('POST', f'{BASE}/{self.challenge}/remove', {})):
                answer = self.client.request(method, path, json=body, headers=headers)
                self.assertEqual(answer.status_code, 403, (path, answer.text))
        no_token = {k: v for k, v in self.browser.items() if k != 'X-Dashboard-CSRF'}
        self.assertEqual(self.client.post(f'{BASE}/waiting/{other}', json={'accept': True}, headers=no_token).status_code, 403)
        self.assertEqual(self.client.post(f'{BASE}/{self.challenge}/remove', json={}, headers=no_token).status_code, 403)
        self.identity['actor']['ref'] = 'human:telegram:101'
        self.assertEqual(self.client.get(BASE, headers=self.browser).status_code, 403)

    def test_a_removed_one_ends_at_once_and_does_not_come_back(self):
        self.pair()
        self.assertEqual(self.client.get('/api/gateway/v1', headers=self.app).status_code, 200)
        self.assertEqual(self.client.post(f'{BASE}/{self.challenge}/remove', json={}, headers=self.browser).status_code, 200)
        self.assertEqual(self.client.get('/api/gateway/v1', headers=self.app).status_code, 401)
        self.assertFalse(self.path().exists())
        self.assertEqual(self.client.get(BASE, headers=self.browser).json(), {'devices': []})
        # An enrolled device is the operator's: it is neither listed nor removed here.
        enrolled = self.device['grant_id']
        self.assertEqual(self.client.post(f'{BASE}/{enrolled}/remove', json={}, headers=self.browser).status_code, 404)

    def test_it_has_no_end_and_its_last_use_is_told(self):
        self.pair()
        grant = json.loads(self.path().read_text())
        self.path().write_text(json.dumps({**grant, 'expires': int(time.time()) + 60}))
        self.assertEqual(self.client.get('/api/gateway/v1', headers=self.app).status_code, 200)
        renewed = json.loads(self.path().read_text())
        self.assertGreater(renewed['expires'], time.time() + APP_LIFE - 60)
        self.assertEqual({**renewed, 'expires': 0}, {**grant, 'expires': 0})
        # Put away for a hundred days: it is still listed, and it enters as before.
        long_ago = int(time.time()) - 100 * 86400
        self.path().write_text(json.dumps({**grant, 'expires': long_ago + APP_LIFE}))
        one, = self.client.get(BASE, headers=self.browser).json()['devices']
        self.assertEqual(one['used'], long_ago)
        self.assertEqual(self.client.get('/api/gateway/v1', headers=self.app).status_code, 200)
        one, = self.client.get(BASE, headers=self.browser).json()['devices']
        self.assertGreater(one['used'], time.time() - 60)

    def test_what_was_refused_late_or_unknown_gives_nothing(self):
        self.assertEqual(self.claim().status_code, 404)
        self.assertEqual(self.decide().status_code, 404)
        self.ask()
        self.assertEqual(self.decide(False).json(), {'state': 'refused'})
        self.assertEqual(self.claim().json(), {'state': 'refused'})
        self.assertFalse(self.path().exists())
        self.ask()
        late = time.time() + devices_module.WAIT + 1
        with patch('dashboard.devices.time.time', return_value=late):
            self.assertEqual(self.claim().status_code, 404)
        self.assertEqual(self.claim(secrets.token_urlsafe(32)).status_code, 404)
        self.assertFalse(self.path().exists())

    def test_the_door_without_a_credential_is_narrow(self):
        for body in ({'challenge': 'x'}, {'label': ''}, {'label': 'a\nb'}, {'label': 'x' * 65}, {'device': 'toaster'},
                     {'more': 1}):
            self.assertEqual(self.ask(**body).status_code, 400, body)
        for n in range(devices_module.WAITING):
            self.assertEqual(self.ask(challenge=hashlib.sha256(str(n).encode()).hexdigest()).status_code, 200)
        self.assertEqual(self.ask().status_code, 429)
        self.assertEqual(self.client.post(BASE + '/ask', json={}, headers={'Origin': 'https://other.test'}).status_code, 403)

    def test_each_name_has_the_permission_of_its_route(self):
        from dashboard.companion import V1_NAMES, permitted
        flags = [{}, {'workspace_access': True}, {'native_decision_access': True}, {'artifact_access': True}]
        for name, route in V1_NAMES.items():
            tails = ('', '/' + '0' * 32, '/' + '0' * 32 + '/receipt') if name == 'requests' else ('',)
            for tail in tails:
                for method in ('GET', 'POST'):
                    for scope in ('interaction_only', 'monitor_readonly'):
                        for given in flags:
                            self.assertEqual(
                                permitted(method, f'/api/gateway/v1/{name}{tail}', scope, **given),
                                permitted(method, f'/api/interaction/{route}{tail}', scope, **given), (name, tail, method))
        self.assertFalse(permitted('GET', '/api/gateway/v1/topics/../devices', workspace_access=True))

    def test_the_page_is_there(self):
        page = self.client.get('/pair')
        self.assertEqual(page.status_code, 200)
        self.assertIn('assets/pair.js', page.text)
        for name in ('pair.js', 'pair.css'):
            self.assertEqual(self.client.get('/assets/' + name).status_code, 200)


if __name__ == '__main__':
    unittest.main()
