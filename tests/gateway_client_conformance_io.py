#!/usr/bin/env python3
"""Gateway client API v1 conformance: web, Rust, Holodeck and TeleDaimon against one Gateway.

One real Gateway (the release binary named daimon-gateway) runs with the
fixture native peer and the fake Telegram Bot API in external TeleDaimon mode.
Its four clients use their own bindings of the same operations:

- web: dashboard/web/gateway-client.js under node, making real loopback HTTP
  requests to the Sessions dashboard app with the owner's dashboard session;
- Rust: crates/daimon-client, driven by its example of the same name, over the
  same HTTP with a device grant;
- Holodeck: NativeBridge from a pinned checkout of the public Holodeck
  repository, driven through LocalClient on the same Gateway's provider;
- TeleDaimon: the same release binary named teledaimon, polling the fake Bot
  API and submitting over the owner socket, observed in between.

All identities, peers and output are synthetic; zero model calls.

Usage: gateway_client_conformance_io.py BINARY --client EXAMPLE --flag ENGINE_FLAG [--holodeck CHECKOUT]
EXAMPLE: cargo build -p daimon-client --example gateway_client_conformance
ENGINE_FLAG: cargo build -p daimon-engine-flag
The Holodeck checkout defaults to $HOLODECK_CHECKOUT, then ./.holodeck.
"""
from contextlib import closing
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import socket
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import uuid

import jsonschema

ROOT = Path(__file__).resolve().parents[1]
SCHEMA = json.loads((ROOT / 'dashboard/contracts/gateway-client-v1.json').read_text())
sys.path[:0] = [str(ROOT), str(ROOT / 'tests'), str(ROOT / 'tests' / 'core_journeys')]
from dashboard_gateway_client_io import APP_OPERATIONS
from topic_projection_io import GATEWAY_CLIENT, OwnerSocketObserver, Projected

# Holodeck main whose integrations/native_bridge.py is a Gateway client v1
# (LocalClient first). CI checks out this exact ref.
HOLODECK_REF = '236756384465ebf09d2fc281629027e6b0c59fda'
NATIVE_BRIDGE_SHA256 = '5718c0c92ac2babd59bfb8f49c12fbb1562ce1029f6f29f395d45f7cf1d0de5b'
ORIGIN = 'https://example.test'
OWNER = 100
ACTOR = 'human:telegram:%d' % OWNER
BEING = 'dm:being:v1:' + 'm' * 43
ORIGINAL_OPERATIONS = {'original.list', 'original.submit', 'original.receipt', 'original.trace',
                       'original.updates'}


def holodeck_bridge(checkout):
    checkout = Path(checkout).resolve()
    source = checkout / 'integrations' / 'native_bridge.py'
    digest = hashlib.sha256(source.read_bytes()).hexdigest()
    assert digest == NATIVE_BRIDGE_SHA256, f'Holodeck native_bridge.py is not the pinned file: {digest}'
    if (checkout / '.git').exists():
        head = subprocess.run(['git', '-C', str(checkout), 'rev-parse', 'HEAD'], capture_output=True,
                              text=True, check=True).stdout.strip()
        assert head == HOLODECK_REF, f'Holodeck checkout is {head}, not the pinned {HOLODECK_REF}'
    spec = importlib.util.spec_from_file_location('holodeck_native_bridge', source)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class Conformance(Projected):
    """External TeleDaimon whose owner-socket requests pass the observer."""
    observer = None

    def start_adapter(self):
        if self.observer is None:
            adapter_socket = self.root / 'adapter-owner.sock'
            config = self.adapter_config.read_text()
            assert f'socket_path="{self.socket}"' in config
            self.adapter_config.write_text(
                config.replace(f'socket_path="{self.socket}"', f'socket_path="{adapter_socket}"'))
            self.observer = OwnerSocketObserver(self.socket, adapter_socket)
        super().start_adapter()

    def reply_to(self, text):
        """The fixture native peer answers the running conversation turn."""
        turn = self.web_turn
        self.broadcast(self.web_thread, 'item/completed', {'turnId': turn, 'item': {
            'id': turn + '-answer', 'type': 'agentMessage', 'phase': 'final_answer', 'text': text}})
        self.broadcast(self.web_thread, 'turn/completed', {'turn': {'id': turn, 'status': 'completed'}})
        self.wait(lambda: self.row('SELECT count(*) FROM interaction_native_messages WHERE native_turn=?',
                                   (turn,)) == [(1,)])
        self.idle()

    def owner_frame(self, surface, request):
        with socket.socket(socket.AF_UNIX) as conn:
            conn.settimeout(5)
            conn.connect(str(self.socket))
            conn.sendall(json.dumps({surface: request}).encode() + b'\n')
            with conn.makefile('rb') as stream:
                return json.loads(stream.readline())


class Driver:
    """One client in a process of its own: a JSON request and its answer per line."""

    def __init__(self, *command):
        self.process = subprocess.Popen([str(part) for part in command],
                                        stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)

    def __call__(self, op, **args):
        self.process.stdin.write(json.dumps({'op': op, 'args': args}) + '\n')
        self.process.stdin.flush()
        answer = json.loads(self.process.stdout.readline())
        assert answer.pop('ok'), answer.get('error')
        return answer

    def close(self):
        self.process.stdin.close()
        self.process.wait(timeout=10)


def serve(app):
    import uvicorn
    listener = socket.socket()
    listener.bind(('127.0.0.1', 0))
    server = uvicorn.Server(uvicorn.Config(app, log_level='warning', lifespan='off'))
    thread = threading.Thread(target=server.run, kwargs={'sockets': [listener]}, daemon=True)
    thread.start()
    deadline = time.monotonic() + 15
    while not server.started:
        assert time.monotonic() < deadline and thread.is_alive(), 'Loopback dashboard did not start'
        time.sleep(0.02)
    return server, thread, 'http://127.0.0.1:%d' % listener.getsockname()[1]


def qualify(binary, checkout, rust):
    nb = holodeck_bridge(checkout)
    from dashboard.app import create_app
    from dashboard.companion import Grants
    from dashboard.gateway_local import LocalClient
    from dashboard.provider import Provider

    roles = tempfile.TemporaryDirectory()
    gateway = Path(roles.name) / 'daimon-gateway'
    gateway.symlink_to(Path(binary).resolve())
    (Path(roles.name) / 'teledaimon').symlink_to(gateway.name)
    j = Conformance(str(gateway))
    j.external = True
    server = web = client = None
    try:
        j.start()
        j.admit('Seed integrating conversation', topic=1)
        j.wait(lambda: j.has('Initial goal turn delivered.', 1))
        j.idle()
        j.messages.clear()
        config = {'receiver_config': str(j.config), 'state_dir': str(j.root / 'dashboard'),
                  'origin': ORIGIN, 'bot_id': 123,
                  'companion': {'enabled': True, 'grants_dir': str(j.root / 'grants')}}
        provider = Provider(config)
        server, served, base = serve(create_app(config, provider, lambda raw, bot: int(raw)))
        web = Driver('node', ROOT / 'tests' / 'gateway_client_conformance_web.js', base, ORIGIN)

        def originals():
            return j.row('SELECT count(*) FROM conversation_inputs')[0][0]

        # Versioned surface: anonymous v1 is refused, there is no v2.
        assert web('anonymous', method='GET', route='gateway/v1')['status'] == 401
        assert web('anonymous', method='GET', route='gateway/v2')['status'] == 404
        assert web('anonymous', method='GET', route=web('routes')['body']['original.list'][1])['status'] == 401
        login = web('login', init_data=str(OWNER))
        assert login['status'] == 200, login
        binding = login['body']['binding']
        assert web('raw', method='GET', route='gateway/v2')['status'] == 404
        descriptor = web('descriptor')
        assert descriptor['status'] == 200, descriptor
        operations = descriptor['body']['operations']
        assert ORIGINAL_OPERATIONS <= set(operations)
        for name, (method, route) in web('routes')['body'].items():
            assert operations[name] == {'method': method, 'path': '/api/' + route}, name
        print('PASS web adapter: anonymous v1 401, v2 404, its route table is the owner descriptor')

        # (a) web: submit, identical retry, receipt, list, trace, updates.
        w = {'binding': binding, 'id': str(uuid.uuid4()), 'text': 'Original from the web Conversation'}
        first = web('submit', body=w)
        assert first['status'] == 200 and first['body']['new_input'] is True, first
        j.wait(lambda: len(j.packets) == 1)
        assert j.packets[0][1]['clientUserMessageId'] == 'conversation:' + w['id']
        retry = web('submit', body=w)
        assert retry['status'] == 200 and retry['body']['new_input'] is False, retry
        assert retry['body']['id'] == w['id']
        receipt = web('receipt', id=w['id'])
        assert receipt['status'] == 200 and receipt['body']['text'] == w['text'], receipt
        listed = web('list')['body']
        assert listed['binding'] == binding and [i['id'] for i in listed['items']].count(w['id']) == 1
        assert web('trace', id=w['id'])['body']['id'] == w['id']
        j.reply_to('Reply to the web original')
        updates = web('updates', id=w['id'])['body']
        assert [i['text'] for i in updates['items']] == ['Reply to the web original'], updates
        assert len(j.packets) == 1 and originals() == 1
        print('PASS web: original.submit admitted once; identical retry new_input=false; receipt/list/trace/updates')
        # The integrating stream recorded the web original at ingest, once, in
        # the integrating conversation's own session, read with stream.events.
        stream = web('raw', method='GET', route=web('routes')['body']['stream.events'][1])
        assert stream['status'] == 200 and stream['body']['schema'] == 'daimon.gateway-stream/v1', stream
        recorded = [i for i in stream['body']['items'] if i['key'] == w['id'] and i['kind'] == 'original']
        assert len(recorded) == 1 and recorded[0]['text'] == w['text'], stream['body']
        assert recorded[0]['source'] == 'conversation_inputs' and recorded[0]['doc']['role'] == 'human', recorded
        seqs = [i['seq'] for i in stream['body']['items']]
        assert seqs == sorted(seqs) and stream['body']['after'] == seqs[-1], seqs
        print('PASS stream: the web original is recorded once in the integrator stream at ingest')

        # (b) Holodeck: NativeBridge over LocalClient on the same Gateway's provider.
        pair = {'schema': 'dm.human-endpoint/v1', 'home_ref': 'home:' + 'c' * 32, 'owner_being_ref': BEING,
                'human': {'ref': ACTOR, 'kind': 'human', 'revision': 'conformance-fixture'}}
        bridge = nb.NativeBridge(provider, lambda: pair, world_port=None, home_auth=None,
                                 gateway=LocalClient(provider))
        frozen = bridge.dispatch({'operation': 'inspect', 'actorRef': ACTOR})
        assert frozen['binding'] == binding and frozen['entry'] == receipt['body']['entry_binding']
        h = {'id': str(uuid.uuid4()), 'text': 'Original from the Holodeck Conversation'}
        h_sha = hashlib.sha256(h['text'].encode()).hexdigest()
        observation = {'schema': 'holodeck.situation/v1', 'id': str(uuid.uuid4()), 'run': str(uuid.uuid4()),
                       'observer': ACTOR, 'scope': 'structured-topic-room'}
        lookup = {'operation': 'lookup', 'actorRef': ACTOR, 'id': h['id'], 'textSha256': h_sha}
        assert bridge.dispatch(lookup)['state'] == 'absent'
        submit = {'operation': 'submit', 'actorRef': ACTOR, 'frozen': frozen, 'input': h,
                  'observation': observation}
        submitted = bridge.dispatch(submit)
        assert submitted['retainedOriginal'] is True, submitted
        j.wait(lambda: len(j.packets) == 2)
        assert j.packets[1][1]['clientUserMessageId'] == 'conversation:' + h['id']
        again = bridge.dispatch(submit)
        assert again['retainedOriginal'] is True and len(j.packets) == 2 and originals() == 2
        retained = bridge.dispatch(lookup)
        assert retained['state'] == 'retained' and retained['textSha256'] == h_sha
        assert retained['observation'] == observation
        status = bridge.dispatch({'operation': 'status', 'actorRef': ACTOR, 'frozen': frozen, 'id': h['id']})
        assert status['retainedOriginal'] is True and status['phase'] in ('queued', 'working'), status
        j.reply_to('Reply to the Holodeck original')
        status = bridge.dispatch({'operation': 'status', 'actorRef': ACTOR, 'frozen': frozen, 'id': h['id']})
        assert status['message'] == 'Reply to the Holodeck original', status
        print('PASS Holodeck: inspect/lookup/submit/status through LocalClient; identical submit adds no original or turn')

        # Cross-client: the same originals with the same IDs through both bindings.
        page = web('list')['body']['items']
        assert [i['id'] for i in page][:2] == [h['id'], w['id']], page
        seen_by_web = web('receipt', id=h['id'])['body']
        assert seen_by_web['text'] == h['text'] and seen_by_web['files'][0]['name'] == 'holodeck-situation.json'
        local = bridge.gateway
        assert [i['id'] for i in local.list()['items']][:2] == [h['id'], w['id']]
        assert local.receipt(w['id'])['text'] == w['text'] and local.lookup(w['id'])['id'] == w['id']
        seen_by_holodeck = bridge.dispatch({'operation': 'status', 'actorRef': ACTOR, 'frozen': frozen,
                                            'id': w['id']})
        assert seen_by_holodeck['message'] == 'Reply to the web original', seen_by_holodeck
        # Holodeck never adopts or resubmits a web original as a world interaction.
        try:
            bridge.dispatch({**lookup, 'id': w['id'], 'textSha256': None})
            raise AssertionError('Holodeck adopted a web original')
        except nb.BridgeError as error:
            assert error.code == 'id-reuse', error.code
        # A web identical retry of the Holodeck original's ID with other bytes is refused.
        reused = web('submit', body={'binding': binding, 'id': h['id'], 'text': 'Other bytes'})
        assert reused['status'] == 503, reused
        assert len(j.packets) == 2 and originals() == 2
        print('PASS cross-client: web and Holodeck originals are listed/received by the other with the same IDs; '
              'ID reuse with other bytes is refused without a new original')

        # An interrupted POST is resolved by reading its receipt, never by sending again.
        interrupted = {'binding': binding, 'id': str(uuid.uuid4()), 'text': 'Interrupted web original'}
        assert web('interrupt', body=interrupted)['interrupted'] is True
        deadline = time.monotonic() + 15
        while (read := web('receipt', id=interrupted['id']))['status'] != 200:
            assert read['status'] == 503 and time.monotonic() < deadline, read
            time.sleep(0.1)
        assert read['body']['text'] == interrupted['text']
        j.wait(lambda: len(j.packets) == 3)
        assert j.packets[2][1]['clientUserMessageId'] == 'conversation:' + interrupted['id']
        j.reply_to('Reply to the interrupted original')
        assert [i['id'] for i in web('list')['body']['items']].count(interrupted['id']) == 1
        assert len(j.packets) == 3 and originals() == 3
        print('PASS interrupted POST: one original, resolved by original.receipt without resubmission')

        # Wrong binding and revoked clients are refused and write nothing.
        stale = {'binding': 'f' * 64, 'id': str(uuid.uuid4()), 'text': 'Wrong binding'}
        refused = web('submit', body=stale)
        # A definitive Gateway refusal before capture is "not sent" (#1400).
        assert refused['status'] == 409 and refused['body']['code'] == 'not_submitted' \
            and refused['body']['submission_attempted'] is False, refused
        assert web('receipt', id=stale['id'])['status'] == 503
        try:
            bridge.dispatch({**submit, 'frozen': {**frozen, 'binding': 'f' * 64},
                             'input': {'id': str(uuid.uuid4()), 'text': 'Wrong binding'}})
            raise AssertionError('Holodeck submitted to a stale binding')
        except nb.BridgeError as error:
            assert error.code == 'binding', error.code
        other = {**pair, 'human': {**pair['human'], 'ref': 'human:telegram:101'}}
        try:
            nb.NativeBridge(provider, lambda: other, gateway=LocalClient(provider)).dispatch(
                {'operation': 'inspect', 'actorRef': ACTOR})
            raise AssertionError('Holodeck accepted another pair')
        except nb.BridgeError as error:
            assert error.code == 'identity', error.code
        output = j.root / 'device.json'
        grants = Grants(config, provider)
        enrolled = grants.enroll('Conformance device', output, 3600)
        device = json.loads(output.read_text())
        web('use', authorization=device['authorization'], csrf=device['csrf'])
        described = web('descriptor')['body']
        assert described['client'] == {'kind': 'device'} and set(described['operations']) == (
            ORIGINAL_OPERATIONS | (APP_OPERATIONS - {'topic.list', 'request.decide'}) | {'stream.events', 'event.text'})
        assert web('receipt', id=w['id'])['body']['text'] == w['text']

        # The Rust client with the same grant: what it reads is what the others wrote.
        client = Driver(rust, base, output)
        # A field this contract does not describe reaches the Gateway, which refuses one it does not take.
        assert client('submit', original={**w, 'id': str(uuid.uuid4()), 'unknown': 1})['error'] == 'refused'
        assert client('descriptor')['value'] == described
        assert client('list')['value']['binding'] == binding
        assert [i['id'] for i in client('list')['value']['items']] == [interrupted['id'], h['id'], w['id']]
        assert client('updates', id=w['id'])['value'] == updates
        # The published schema describes what this Gateway served to them.
        for definition, value in (('descriptor', described), ('originalSubmit', w), ('originalReceipt', first['body']),
                                  ('originalReceipt', web('receipt', id=h['id'])['body']), ('originalPage', web('list')['body']),
                                  ('originalUpdates', updates), ('streamPage', stream['body']), ('failure', refused['body'])):
            jsonschema.validate(value, {**SCHEMA, '$ref': '#/$defs/' + definition})
        # From its cursor it reads each event once, and nothing twice after a cut.
        whole = client('stream_after', after=0)['value']
        assert [i['seq'] for i in whole['items']][:len(seqs)] == seqs and whole['more'] is False
        assert client('stream_after', after=whole['after'])['value']['items'] == []
        newest = client('stream_before', before=0)['value']
        assert newest['items'] == whole['items'] and newest['after'] == whole['after'] and newest['earlier'] is False
        older = client('stream_before', before=whole['items'][-1]['seq'])['value']
        assert older['items'] == whole['items'][:-1] and older['more'] is True
        r = {'binding': binding, 'id': str(uuid.uuid4()), 'text': 'Original from the Rust client 🧭'}
        sent = client('submit', original=r)['value']
        assert sent['new_input'] is True and sent['text'] == r['text'], sent
        j.wait(lambda: len(j.packets) == 4)
        assert j.packets[3][1]['clientUserMessageId'] == 'conversation:' + r['id']
        assert client('submit', original=r)['value']['new_input'] is False
        j.reply_to('Reply to the Rust original')
        assert [i['text'] for i in client('updates', id=r['id'])['value']['items']] == ['Reply to the Rust original']
        assert web('receipt', id=r['id'])['body']['text'] == r['text']
        after = client('stream_after', after=whole['after'])['value']['items']
        assert [i['text'] for i in after if i['kind'] == 'original'] == [r['text']], after
        assert 'Reply to the Rust original' in [i['text'] for i in after if i['kind'] == 'reply'], after
        # One it does not have is absent.
        assert client('instructions', named=[str(uuid.uuid4())])['value']['instructions'] == {}
        # Each refusal says what the client may do next.
        assert client('submit', original={**r, 'binding': 'f' * 64, 'id': str(uuid.uuid4())})['error'] == 'attempt_refused'
        assert client('submit', original={**r, 'text': 'Other bytes'})['error'] == 'unconfirmed'
        assert client('receipt', id=str(uuid.uuid4()))['error'] == 'unavailable'
        assert client('receipt', id='not an identity')['error'] == 'denied'
        assert client('stream_after', after=-1)['error'] == 'refused'
        assert len(j.packets) == 4 and originals() == 4
        print('PASS Rust client with a device grant: descriptor, stream from its cursor, submit once, receipt and '
              'updates; read by the web; each refusal typed')
        grants.revoke(enrolled['grant_id'])
        assert web('descriptor')['status'] == 401 and web('list')['status'] == 401
        revoked = web('submit', body={'binding': binding, 'id': str(uuid.uuid4()), 'text': 'Revoked device'})
        assert revoked['status'] == 401, revoked
        for op, args in (('descriptor', {}), ('stream_after', {'after': 0}), ('list', {}), ('receipt', {'id': r['id']}),
                         ('submit', {'original': {**r, 'id': str(uuid.uuid4())}})):
            assert client(op, **args)['error'] == 'access_ended', op
        assert web('login', init_data=str(OWNER))['status'] == 200
        assert len(j.packets) == 4 and originals() == 4
        print('PASS wrong binding (web and Holodeck), another pair and a revoked device grant are refused; nothing written')

        # (c) TeleDaimon: a human Telegram update is a v1 original.submit, admitted once.
        before_turns, before_submits = j.native_turns, j.observer.seen.count('original.submit')
        replies = sum(m['text'] == 'Initial goal turn delivered.' for m, _ in j.messages)
        with j.lock:
            update_id = j.admit('Original from Telegram', topic=1)
            redelivery = json.loads(json.dumps(j.updates[-1]))
        j.wait(lambda: sum(m['text'] == 'Initial goal turn delivered.' for m, _ in j.messages) == replies + 1)
        j.idle()
        assert j.native_turns == before_turns + 1
        assert 'admit' not in j.observer.seen and j.observer.seen.count('original.submit') == before_submits + 1
        assert j.observer.offers and all(o == {'api': GATEWAY_CLIENT, 'operations': ['original.submit']}
                                         for o in j.observer.offers)
        assert j.row('SELECT count(*) FROM incoming_updates WHERE update_id=?', (update_id,)) == [(1,)]
        telegram = 'telegram:%d' % update_id
        trace = web('trace', id=telegram)
        assert trace['status'] == 200 and trace['body']['id'] == telegram, trace
        # Known gap: original.receipt (input status) accepts only UUID originals.
        assert web('receipt', id=telegram)['status'] == 400
        print('PASS TeleDaimon: owner-socket frame was v1 original.submit; ' + telegram +
              ' admitted once and read through original.trace')

        # A redelivered update keeps its cursor and starts no new turn.
        with j.lock:
            j.updates.append(redelivery)
        barrier = j.admit('/status@FixtureBot', topic=1)
        j.wait(lambda: j.row('SELECT status FROM incoming_updates WHERE update_id=?', (barrier,)) == [('handled',)])
        assert j.observer.seen.count('original.submit') >= before_submits + 3
        assert j.row('SELECT count(*) FROM incoming_updates WHERE update_id=?', (update_id,)) == [(1,)]
        assert j.native_turns == before_turns + 1
        cursor = j.owner_frame('telegram_ingress', {'operation': 'ready', 'bot_id': 123})['result']['next_offset']
        assert cursor == barrier + 1
        duplicate = j.owner_frame('gateway_client', {'api': GATEWAY_CLIENT, 'operation': 'original.submit',
                                                     'bot_id': 123, 'original': {'transport': 'telegram',
                                                                                 'id': telegram, 'update': redelivery}})
        assert duplicate == {'schema': GATEWAY_CLIENT, 'ok': True, 'next_offset': cursor, 'receipt': {
            'original': telegram, 'transport': 'telegram', 'admission': 'duplicate'}}, duplicate
        assert j.native_turns == before_turns + 1
        print('PASS TeleDaimon redelivery: duplicate admission at the same cursor, no new turn')

        # A Telegram echo of a projected reply is not a new human original.
        echo_text = 'Reply to the web original'
        bot = {'id': 123, 'is_bot': True, 'first_name': 'FixtureBot', 'username': 'FixtureBot'}
        echo = j.admit(echo_text, topic=1, message_fields={'from': bot})
        barrier = j.admit('/status@FixtureBot', topic=1)
        j.wait(lambda: j.row('SELECT status FROM incoming_updates WHERE update_id=?', (barrier,)) == [('handled',)])
        assert j.row('SELECT count(*) FROM incoming_updates WHERE update_id=?', (echo,)) == [(1,)]
        assert j.native_turns == before_turns + 1 and len(j.packets) == 4 and originals() == 4
        assert [i['id'] for i in web('list')['body']['items']][:4] == [r['id'], interrupted['id'], h['id'], w['id']]
        assert not any(w['text'] in m['text'] or h['text'] in m['text'] for m, _ in j.messages)
        print('PASS a Telegram echo of a reply enters no native turn and no original')

        # A revoked owner is refused by every client.
        with sqlite3.connect(j.root / 'state.sqlite') as db:
            db.execute('UPDATE users SET allowed=0 WHERE tg_user_id=?', (OWNER,))
        assert web('list')['status'] == 401
        assert web('submit', body={**w, 'id': str(uuid.uuid4())})['status'] == 401
        try:
            bridge.dispatch({'operation': 'inspect', 'actorRef': ACTOR})
            raise AssertionError('Holodeck served a revoked owner')
        except nb.BridgeError as error:
            assert error.code == 'identity', error.code
        assert len(j.packets) == 4 and originals() == 4
        print('PASS Gateway client v1 conformance: web, Rust, Holodeck and TeleDaimon on one Gateway; zero models.')
    finally:
        for driver in (web, client):
            if driver is not None:
                driver.close()
        if server is not None:
            server.should_exit = True
            served.join(timeout=10)
        try:
            j.close()
        finally:
            if j.observer is not None:
                j.observer.close()
            roles.cleanup()


def owned_by_the_new_core(binary, flag, rust):
    """The same client when the new core owns the integrating conversation: the
    original is in the journal of the engines, and has no receipt."""
    from acceptance import gated
    from conversation_input_control_io import Inputs
    from dashboard.app import create_app
    from dashboard.companion import Grants
    from dashboard.provider import Provider

    j = Inputs(binary)
    store = str(j.root / 'flag.sqlite')
    with open(j.config, 'a') as config:
        config.write(f'\n[engine_flag]\nstore = "{store}"\ntopics = ["*"]\ncross_engine = true\n')
    server = client = None
    try:
        j.start()
        j.admit('Seed integrating conversation', topic=1)
        j.wait(lambda: j.has('Initial goal turn delivered.', 1))
        j.idle()
        j.wait_control_socket(j.socket)
        subprocess.run(gated([flag, store, 'assign', '100:1', 'new']), check=True, stdout=subprocess.DEVNULL, timeout=60)

        def journal():
            with closing(sqlite3.connect(f'file:{store}?mode=ro', uri=True)) as db:
                return db.execute("SELECT payload FROM journal WHERE dedup LIKE 'web:%'").fetchall()

        config = {'receiver_config': str(j.config), 'state_dir': str(j.root / 'dashboard'),
                  'origin': ORIGIN, 'bot_id': 123,
                  'companion': {'enabled': True, 'grants_dir': str(j.root / 'grants')}}
        provider = Provider(config)
        server, served, base = serve(create_app(config, provider, lambda raw, bot: int(raw)))
        output = j.root / 'device.json'
        Grants(config, provider).enroll('Conformance device', output, 3600)
        client = Driver(rust, base, output)
        original = {'binding': client('list')['value']['binding'], 'id': str(uuid.uuid4()),
                    'text': 'Original for the new core'}
        for _ in range(2):
            told = client('submit', original=original)['value']
            assert (told['id'], told['binding'], told['phase']) == (original['id'], original['binding'], 'journaled'), told
            jsonschema.validate(told, {**SCHEMA, '$ref': '#/$defs/originalJournaled'})
            jsonschema.validate(told, {**SCHEMA, '$ref': '#/$defs/originalSubmitted'})
        assert client('receipt', id=original['id'])['error'] == 'unavailable'
        # Other words under its identity: that attempt is refused, and the original stands.
        assert client('submit', original={**original, 'text': 'Other bytes'})['error'] == 'attempt_refused'
        # What the stream says of a long answer with a file: the whole of both, and a file only by its own grant.
        whole, body = 'ñandú ' * 1000, b'\x00bytes'
        digest = hashlib.sha256(body).hexdigest()
        doc = {'kind': 'answer', 'cut': True, 'chars': len(whole),
               'files': [{'name': 'plano ñ.pdf', 'media_type': 'application/pdf', 'bytes': len(body), 'sha256': digest}]}
        before = client('stream_after', after=0)['value']['after']
        with closing(sqlite3.connect(provider.receiver['db_path'])) as db, db:
            # As the new core does before it writes the first one.
            db.execute('ALTER TABLE integrator_stream ADD COLUMN whole TEXT')
            db.execute("INSERT INTO integrator_stream(human_id, kind, source, source_key, at, text, doc, whole)"
                       " VALUES(100, 'reply', 'core_deliveries', '100/100:1/d-1', '2026-12-29T00:00:00Z', ?, ?, ?)", (whole[:4000], json.dumps(doc), whole))
        [event] = client('stream_after', after=before)['value']['items']
        assert (event['text'], event['doc']) == (whole[:4000], doc), event
        assert client('event_text', seq=event['seq'])['value'] == whole
        assert client('event_text', seq=event['seq'] + 1)['error'] == 'refused'
        assert client('file', event=event)['error'] == 'denied'
        output = j.root / 'files.json'
        Grants(config, provider).enroll('With files', output, 3600, artifact_access=True)
        with_files = Driver(rust, base, output)
        try:
            assert set(with_files('descriptor')['value']['operations']) >= {'event.text', 'file.read'}
            assert with_files('file', event=event)['error'] == 'refused', 'It is not kept'
            files = Path(store + '.files')
            files.mkdir(mode=0o700, exist_ok=True)
            (files / digest).write_bytes(body)
            (files / digest).chmod(0o600)
            assert bytes(with_files('file', event=event)['value']) == body
        finally:
            with_files.close()
        kept = journal()
        assert len(kept) == 1 and json.loads(kept[0][0])['text'] == original['text'], kept
        assert not j.packets and j.row('SELECT count(*) FROM conversation_inputs') == [(0,)]
        print('PASS Rust client while the new core owns the conversation: journaled once, also sent again; '
              'other words under its ID are a refused attempt; the whole text and the file of an event')
    finally:
        if client is not None:
            client.close()
        if server is not None:
            server.should_exit = True
            served.join(timeout=10)
        j.close()


if __name__ == '__main__':
    arguments = sys.argv[1:]
    checkout = os.environ.get('HOLODECK_CHECKOUT', str(ROOT / '.holodeck'))
    rust = None
    if '--holodeck' in arguments:
        index = arguments.index('--holodeck')
        checkout = arguments[index + 1]
        del arguments[index:index + 2]
    if '--client' in arguments:
        index = arguments.index('--client')
        rust = arguments[index + 1]
        del arguments[index:index + 2]
    flag = None
    if '--flag' in arguments:
        index = arguments.index('--flag')
        flag = arguments[index + 1]
        del arguments[index:index + 2]
    if len(arguments) != 1 or rust is None or flag is None:
        sys.exit(__doc__)
    # Each program is started from a directory of its own.
    arguments[0], flag, rust = (str(Path(program).resolve()) for program in (arguments[0], flag, rust))
    owned_by_the_new_core(arguments[0], flag, rust)
    qualify(arguments[0], checkout, rust)
