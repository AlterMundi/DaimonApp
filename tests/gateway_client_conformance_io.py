#!/usr/bin/env python3
"""Gateway client API v1 conformance: web, Rust, Holodeck and TeleDaimon against one Gateway.

One real Gateway (the release binary named daimon-gateway) runs with the fake
Telegram Bot API in external TeleDaimon mode. Its general is of the new core:
what a client submits is in its journal, for its entry.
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
from tele_daimon_io import GATEWAY_CLIENT, WithTeleDaimon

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


def owner_frame(j, surface, request):
    with socket.socket(socket.AF_UNIX) as conn:
        conn.settimeout(5)
        conn.connect(str(j.socket))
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


def qualify(binary, flag, checkout, rust):
    from acceptance import gated
    nb = holodeck_bridge(checkout)
    from dashboard.app import create_app
    from dashboard.companion import Grants
    from dashboard.gateway_local import LocalClient
    from dashboard.provider import Provider

    roles = tempfile.TemporaryDirectory()
    gateway = Path(roles.name) / 'daimon-gateway'
    gateway.symlink_to(Path(binary).resolve())
    (Path(roles.name) / 'teledaimon').symlink_to(gateway.name)
    j = WithTeleDaimon(str(gateway))
    j.observed = True
    store = str(j.root / 'flag.sqlite')
    j.flag(store)
    subprocess.run(gated([flag, store, 'assign', '100:1', 'new']), check=True, stdout=subprocess.DEVNULL, timeout=60)
    server = web = client = None
    try:
        j.prepare()
        j.messages.clear()
        config = {'receiver_config': str(j.config), 'state_dir': str(j.root / 'dashboard'),
                  'origin': ORIGIN, 'bot_id': 123,
                  'companion': {'enabled': True, 'grants_dir': str(j.root / 'grants')}}
        provider = Provider(config)
        server, served, base = serve(create_app(config, provider, lambda raw, bot: int(raw)))
        web = Driver('node', ROOT / 'tests' / 'gateway_client_conformance_web.js', base, ORIGIN)

        def journal():
            """What the general's entry is to take, by what it was sent as."""
            with closing(sqlite3.connect(f'file:{store}?mode=ro', uri=True)) as db:
                return [(key, json.loads(payload)) for key, payload in db.execute("SELECT dedup, payload FROM journal WHERE conversation = '100:1' ORDER BY seq")]

        def given(words):
            return sum(words in json.dumps(payload, ensure_ascii=False) for _, payload in journal())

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


        # (a) web: an original is in the journal of the general once, also sent again, and has no receipt here.
        w = {'binding': binding, 'id': str(uuid.uuid4()), 'text': 'Original from the web Conversation'}
        for _ in range(2):
            told = web('submit', body=w)
            assert told['status'] == 200 and (told['body']['id'], told['body']['phase']) == (w['id'], 'journaled'), told
            jsonschema.validate(told['body'], {**SCHEMA, '$ref': '#/$defs/originalSubmitted'})
        assert given(w['text']) == 1 and web('receipt', id=w['id'])['status'] == 503
        print('PASS web: original.submit is journaled once, also sent again')
        # An interrupted POST is sent again under its id, and is one original.
        interrupted = {'binding': binding, 'id': str(uuid.uuid4()), 'text': 'Interrupted web original'}
        assert web('interrupt', body=interrupted)['interrupted'] is True
        assert web('submit', body=interrupted)['status'] == 200 and given(interrupted['text']) == 1
        print('PASS interrupted POST: one original, sent again under its id')

        # (b) Holodeck: NativeBridge over LocalClient on the same Gateway's provider.
        pair = {'schema': 'dm.human-endpoint/v1', 'home_ref': 'home:' + 'c' * 32, 'owner_being_ref': BEING,
                'human': {'ref': ACTOR, 'kind': 'human', 'revision': 'conformance-fixture'}}
        bridge = nb.NativeBridge(provider, lambda: pair, world_port=None, home_auth=None, gateway=LocalClient(provider))
        frozen = bridge.dispatch({'operation': 'inspect', 'actorRef': ACTOR})
        assert frozen['binding'] == binding, frozen
        print('PASS Holodeck: inspect through LocalClient reads the same conversation')

        # Wrong binding and revoked clients are refused and write nothing.
        before = len(journal())
        stale = {'binding': 'f' * 64, 'id': str(uuid.uuid4()), 'text': 'Wrong binding'}
        refused = web('submit', body=stale)
        # A definitive Gateway refusal before capture is "not sent" (#1400).
        assert refused['status'] == 409 and refused['body']['code'] == 'not_submitted' \
            and refused['body']['submission_attempted'] is False, refused
        observation = {'schema': 'holodeck.situation/v1', 'id': str(uuid.uuid4()), 'run': str(uuid.uuid4()),
                       'observer': ACTOR, 'scope': 'structured-topic-room'}
        try:
            bridge.dispatch({'operation': 'submit', 'actorRef': ACTOR, 'frozen': {**frozen, 'binding': 'f' * 64},
                             'input': {'id': str(uuid.uuid4()), 'text': 'Wrong binding'}, 'observation': observation})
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
            ORIGINAL_OPERATIONS | (APP_OPERATIONS - {'topic.list', 'request.decide', 'alert.list'}) | {'stream.events', 'event.text'})

        # The Rust client with the same grant.
        client = Driver(rust, base, output)
        # A field this contract does not describe reaches the Gateway, which refuses one it does not take.
        assert client('submit', original={**w, 'id': str(uuid.uuid4()), 'unknown': 1})['error'] == 'refused'
        assert client('descriptor')['value'] == described and client('list')['value']['binding'] == binding
        r = {'binding': binding, 'id': str(uuid.uuid4()), 'text': 'Original from the Rust client 🧭'}
        for _ in range(2):
            told = client('submit', original=r)['value']
            assert (told['id'], told['binding'], told['phase']) == (r['id'], binding, 'journaled'), told
            jsonschema.validate(told, {**SCHEMA, '$ref': '#/$defs/originalJournaled'})
        # Each refusal says what the client may do next. Other words under its identity: that attempt is refused, and the original stands.
        assert client('submit', original={**r, 'text': 'Other bytes'})['error'] == 'attempt_refused'
        assert client('submit', original={**r, 'binding': 'f' * 64, 'id': str(uuid.uuid4())})['error'] == 'attempt_refused'
        assert client('receipt', id=str(uuid.uuid4()))['error'] == 'unavailable'
        assert client('receipt', id='not an identity')['error'] == 'denied'
        assert client('stream_after', after=-1)['error'] == 'refused'
        # One it does not have is absent.
        assert client('instructions', named=[str(uuid.uuid4())])['value']['instructions'] == {}
        # What the stream says of a long answer with a file: the whole of both, and a file only by its own grant.
        whole, body = 'ñandú ' * 1000, b'\x00bytes'
        digest = hashlib.sha256(body).hexdigest()
        doc = {'kind': 'answer', 'cut': True, 'chars': len(whole),
               'files': [{'name': 'plano ñ.pdf', 'media_type': 'application/pdf', 'bytes': len(body), 'sha256': digest}]}
        upto = client('stream_after', after=0)['value']['after']
        with closing(sqlite3.connect(provider.receiver['db_path'])) as db, db:
            db.execute("INSERT INTO integrator_stream(human_id, kind, source, source_key, at, text, doc, whole)"
                       " VALUES(100, 'reply', 'core_deliveries', '100/100:1/d-1', '2026-12-29T00:00:00Z', ?, ?, ?)", (whole[:4000], json.dumps(doc), whole))
        [event] = client('stream_after', after=upto)['value']['items']
        assert (event['text'], event['doc']) == (whole, {k: v for k, v in doc.items() if k != 'cut'}), event
        assert client('event_text', seq=event['seq'])['value'] == whole
        assert client('event_text', seq=event['seq'] + 1)['error'] == 'refused'
        assert client('file', event=event)['error'] == 'denied'
        files_output = j.root / 'files.json'
        Grants(config, provider).enroll('With files', files_output, 3600, artifact_access=True)
        with_files = Driver(rust, base, files_output)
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
        # From its cursor it reads each event once, and nothing twice after a cut.
        whole = client('stream_after', after=0)['value']
        assert whole['items'] and whole['more'] is False and client('stream_after', after=whole['after'])['value']['items'] == []
        newest = client('stream_before', before=0)['value']
        assert newest['items'] == whole['items'] and newest['after'] == whole['after'] and newest['earlier'] is False
        # The published schema describes what this Gateway served to them.
        page = web('raw', method='GET', route=web('routes')['body']['stream.events'][1])['body']
        for definition, value in (('descriptor', described), ('originalSubmit', w), ('originalPage', web('list')['body']),
                                  ('streamPage', page), ('failure', refused['body'])):
            jsonschema.validate(value, {**SCHEMA, '$ref': '#/$defs/' + definition})
        assert given(r['text']) == 1 and given('Other bytes') == 0 and len(journal()) == before + 1
        print('PASS Rust client with a device grant: descriptor, stream from its cursor, the whole text and the file of an event; journaled once; each refusal typed')
        grants.revoke(enrolled['grant_id'])
        assert web('descriptor')['status'] == 401 and web('list')['status'] == 401
        assert web('submit', body={'binding': binding, 'id': str(uuid.uuid4()), 'text': 'Revoked device'})['status'] == 401
        for op, args in (('descriptor', {}), ('stream_after', {'after': 0}), ('list', {}), ('receipt', {'id': r['id']}),
                         ('submit', {'original': {**r, 'id': str(uuid.uuid4())}})):
            assert client(op, **args)['error'] == 'access_ended', op
        assert web('login', init_data=str(OWNER))['status'] == 200
        assert len(journal()) == before + 1
        print('PASS wrong binding (web and Holodeck), another pair and a revoked device grant are refused; nothing written')

        # (c) TeleDaimon: a human Telegram update is a v1 original.submit, admitted once.
        before_submits = j.observer.seen.count('original.submit')
        with j.lock:
            update_id = j.admit('Original from Telegram', topic=1)
            redelivery = json.loads(json.dumps(j.updates[-1]))
        j.wait(lambda: given('Original from Telegram') == 1)
        assert 'admit' not in j.observer.seen and j.observer.seen.count('original.submit') == before_submits + 1
        assert j.observer.offers and all(o == {'api': GATEWAY_CLIENT, 'operations': ['original.submit']}
                                         for o in j.observer.offers)
        telegram = 'telegram:%d' % update_id
        print('PASS TeleDaimon: owner-socket frame was v1 original.submit; ' + telegram + ' journaled once')

        # A redelivered update keeps its cursor and is no new original.
        with j.lock:
            j.updates.append(redelivery)
        barrier = j.asked()
        assert j.observer.seen.count('original.submit') >= before_submits + 3
        cursor = owner_frame(j, 'telegram_ingress', {'operation': 'ready', 'bot_id': 123})['result']['next_offset']
        assert cursor == barrier + 1
        duplicate = owner_frame(j, 'gateway_client', {'api': GATEWAY_CLIENT, 'operation': 'original.submit',
                                                      'bot_id': 123, 'original': {'transport': 'telegram',
                                                                                  'id': telegram, 'update': redelivery}})
        assert duplicate == {'schema': GATEWAY_CLIENT, 'ok': True, 'next_offset': cursor, 'receipt': {
            'original': telegram, 'transport': 'telegram', 'admission': 'duplicate'}}, duplicate
        assert given('Original from Telegram') == 1
        print('PASS TeleDaimon redelivery: duplicate admission at the same cursor, one original')

        # What the bot wrote itself is not a new human original: the entry is given it as a control, which starts nothing.
        bot = {'id': 123, 'is_bot': True, 'first_name': 'FixtureBot', 'username': 'FixtureBot'}
        j.admit('Echo of an answer', topic=1, message_fields={'from': bot})
        j.wait(lambda: given('Echo of an answer') == 1)
        with closing(sqlite3.connect(f'file:{store}?mode=ro', uri=True)) as db:
            kinds = dict(db.execute("SELECT dedup, kind FROM journal WHERE conversation = '100:1'"))
        [echo] = [key for key, payload in journal() if 'Echo of an answer' in json.dumps(payload)]
        assert kinds[echo] == 'control' and kinds['tg:%d' % update_id] == 'human', kinds
        print('PASS a Telegram echo of an answer is no human original')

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
        assert not j.observer.failures, j.observer.failures
        print('PASS Gateway client v1 conformance: web, Rust, Holodeck and TeleDaimon on one Gateway; zero models.')
    finally:
        for driver in (web, client):
            if driver is not None:
                driver.close()
        if server is not None:
            server.should_exit = True
            served.join(timeout=10)
        j.close()
        roles.cleanup()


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
    qualify(arguments[0], flag, checkout, rust)
