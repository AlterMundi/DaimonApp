#!/usr/bin/env python3
"""Integradora on the new core, the old Gateway still its receiver (#1785).

Fixture: the release build of the old engine with its general conversation
(topic 1, the Integradora) and a heartbeat over one owned report; the flag
names the new core the owner of the general, served by daimon-entry with the
reference adapter. The old engine stays the Telegram poller, the heartbeat
producer and the DaimonApp backend.

H. heartbeat batch -> new conversation turn -> answer -> ack: the producer's
   non-empty batch is journaled once for the new core (self-contained: the
   report's content inlined, no old-engine reader) and never opens a native
   turn of the old engine; the new conversation answers it in its Telegram
   topic (the echo); once the entry applied it, the old producer records it
   reviewed (nothing pending, its source fenced in the cursor).
W. DaimonApp submission -> answer delivered back: a web submission to the
   general is journaled with its return address; the new conversation's
   answer is handed back through the flag store and shown once in the app
   conversation (an `integrator_answer`, which the audio client speaks), with
   the Gateway's receipt; it is not posted on Telegram.
C. a command typed in DaimonApp to the general: `/status` is answered in the
   app conversation with the general's state, once, not posted on Telegram
   and never given to the model; so is `/model`.
G. the general's Gateway duties: the Gateway's `--new-core-mcp` server (what
   the kit's `gateway_controller` custody starts for the conversation) serves
   the catalog and the heartbeat's control to the new-core general through the
   owner socket, and refuses any other conversation.
S. a Stop cuts a batch at work: a slow heartbeat batch is running in the new
   core when the human stops the conversation; it may have worked, so it ends
   without a review and the checks after the resume do not offer the same
   report again; one that changed is offered, answered and reviewed.
T. Tribu: the paired human's @ request admitted by the Tribu listener is
   journaled once (`tribu:SOURCE`), answered by the new conversation in its
   topic, with no old-engine turn.
V. voice: a DaimonApp voice capture, transcribed by the Gateway, is journaled
   once (`web:ID`, voice), answered in the app through the Gateway, and not
   posted on Telegram.

usage: j_integradora_bridge.py <daimon-test-entry> <daimon-reference-adapter>
(daimon-entry, daimon-engine-flag and telecodex are taken from beside them)
With CORE_OLD_ENGINE_OFF=1 the Gateway runs with the old engine switched off.
"""
import datetime
import copy
import hashlib
import http.server
import io
import json
import math
import os
import re
import socket
import ssl
import struct
import threading
import wave
import pathlib
import sqlite3
import subprocess
import sys
import tempfile
import time
import uuid

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
sys.path.insert(0, str(HERE))
from acceptance import gated  # noqa: E402
from harness import FakeBot  # noqa: E402

BIN = pathlib.Path(sys.argv[1]).resolve().parent
ADAPTER = str(pathlib.Path(sys.argv[2]).resolve())
ENTRY, OLD, FLAG = (str(BIN / n) for n in ('daimon-entry', 'telecodex', 'daimon-engine-flag'))


def cli(*args):
    p = subprocess.run(gated([FLAG, *args]), capture_output=True, text=True, timeout=20)
    assert p.returncode == 0, p.stdout + p.stderr
    return json.loads(p.stdout)


def wait(what, pred, timeout=60):
    deadline = time.time() + timeout
    while time.time() < deadline:
        v = pred()
        if v:
            return v
        time.sleep(0.2)
    raise AssertionError(f'timed out waiting for {what}')


def report(name, counts):
    print(json.dumps({'row': name, **counts}))


class Rig:
    own = {}  # settings of the entry, for a journey that adds some

    def __init__(self):
        from session_requests_io import Sessions
        self.tmp = tempfile.TemporaryDirectory(prefix='core-integradora-bridge-')
        self.root = pathlib.Path(self.tmp.name)
        self.store = self.root / 'flag.sqlite'
        self.j = Sessions(OLD, control=True)
        with open(self.j.config, 'a') as fh:
            fh.write(f'\n[engine_flag]\nstore = "{self.store}"\n')
        self.proc = None
        j = self.j
        # As Telegram does, the fixture confirms an update only through the
        # next poll's offset: the Gateway stopped below may drop a poll's
        # answer it had not taken yet, and is then given the update again
        # (#1845: the fixture's default handed `/status` once, and a stop that
        # caught that answer in flight lost it from the old store).
        j.acknowledged_updates = True
        j.prepare(seed_entry=True)
        # Each update the fixture sent is the old engine's before it stops, so
        # the final continuity check never depends on when that stop came.
        j.wait(lambda: j.row('SELECT count(*) FROM incoming_updates WHERE update_id BETWEEN 1 AND ?',
                             (j.sequence,))[0][0] == j.sequence, 30)
        # Tribu and voice need the interaction profile prepare() wrote.
        j.stop()
        self.tribu_setup()
        self.voice_setup()
        # The same journey with the old engine switched off (j_shutdown.py).
        if os.environ.get('CORE_OLD_ENGINE_OFF') == '1':
            text = j.config.read_text()
            j.config.write_text(text.replace('[engine_flag]\n', '[engine_flag]\nold_engine_off = true\n'))
        j.start()
        j.wait_control_socket(j.socket)
        j.wait_control_socket(self.tribu_socket)
        self.chat = j.row('SELECT chat_id FROM sessions WHERE thread_id=1')[0][0]
        self.general = f'{self.chat}:1'
        assert j.row('SELECT codex_thread_id FROM sessions WHERE thread_id=1')[0][0], 'the general has a native session'
        self.native = j.row('SELECT codex_thread_id FROM sessions WHERE thread_id=1')[0][0]
        j.idle()
        # Single writer: from here the new core owns the Integradora.
        self.old_starts = self.native_starts()
        assert cli(self.store, 'assign', self.general, 'new')['engine'] == 'new'
        self.bot = FakeBot()
        self.config = {
            'dir': str(self.root / 'entry'),
            'adapter': {'program': ADAPTER, 'profile': 'journey', 'args': []},
            'conversation': {'id': self.general, 'name': 'Integradora', 'harness': 'reference'},
            'flag_store': str(self.store),
            'telegram': self.bot.api,
            'telegram_pacing_ms': 0,
            'status': '127.0.0.1:0',
            'ready_file': str(self.root / 'ready.json'),
            'human': '100', 'being': 'test-being', 'embodiment': 'test-body',
            'core': {'turn_deadline_ms': 20000, 'interrupt_grace_ms': 500, 'retry_backoff_ms': 400},
            **self.own,
        }
        (self.root / 'entry.json').write_text(json.dumps(self.config))
        self.log = open(self.root / 'entry.log', 'ab')
        self.start_entry()

    def start_entry(self):
        ready = pathlib.Path(self.config['ready_file'])
        ready.unlink(missing_ok=True)
        self.proc = subprocess.Popen([ENTRY, str(self.root / 'entry.json')], stdout=self.log, stderr=self.log)
        wait('the entry is ready', lambda: ready.exists() and ready.read_text().strip() or self.proc.poll() is not None, 20)
        assert self.proc.poll() is None, self.tail()
        self.status = 'http://' + json.loads(ready.read_text())['status']

    def tribu_setup(self):
        """A synthetic Tribu authority (TLS) and the listener's configuration
        (tests/tribu_interaction_io.py)."""
        private = self.root / 'tribu'
        private.mkdir(mode=0o700)
        cert, key = private / 'ca.pem', private / 'key.pem'
        subprocess.run(['openssl', 'req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-keyout', str(key),
                        '-out', str(cert), '-days', '1', '-subj', '/CN=127.0.0.1',
                        '-addext', 'subjectAltName=IP:127.0.0.1', '-addext', 'basicConstraints=critical,CA:FALSE'],
                       check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        self.records = {}
        records = self.records

        class Source(http.server.BaseHTTPRequestHandler):
            def log_message(self, *_args):
                pass

            def do_POST(self):
                body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
                assert self.headers.get('Authorization') == 'Bearer synthetic-tribu-token'
                record = copy.deepcopy(records.get(body['id']))
                raw = json.dumps({'ok': True, 'being_ref': 'fixture-being',
                                  'result': {'actionable': record is not None, 'request': record}}).encode()
                self.send_response(200)
                self.send_header('content-type', 'application/json')
                self.send_header('content-length', str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)
        self.authority = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Source)
        tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls.load_cert_chain(cert, key)
        self.authority.socket = tls.wrap_socket(self.authority.socket, server_side=True)
        threading.Thread(target=self.authority.serve_forever, daemon=True).start()
        token, owner = private / 'token', private / 'owner.json'
        token.write_text('synthetic-tribu-token')
        token.chmod(0o600)
        cert.chmod(0o600)
        owner.write_text(json.dumps({'schema': 'dm.tribu-human-client/v1', 'being_ref': 'fixture-being',
                                     'token_file': str(token), 'service_ca': str(cert),
                                     'service_url': f'https://127.0.0.1:{self.authority.server_port}'}))
        owner.chmod(0o600)
        self.tribu_socket = private / 'attention.sock'
        with open(self.j.config, 'a') as fh:
            fh.write(f'''\n[tribu]
mode="interaction"
socket_path="{self.tribu_socket}"
owner_client_file="{owner}"
being_ref="fixture-being"
body_label="fixture.worker@fixture"
embodiment_id="fixture-body"
human_id=100
chat_id=100
topic_id=1
activated_after=1
max_pending=20
''')

    def voice_setup(self):
        """A synthetic transcriber: the text registered for the audio's digest."""
        script = self.root / 'asr.py'
        script.write_text('''import hashlib,json,pathlib,sys
root=pathlib.Path(sys.argv[1]);digest=hashlib.sha256(pathlib.Path(sys.argv[-1]).read_bytes()).hexdigest()
print(json.dumps({'text':json.loads((root/'transcripts.json').read_text())[digest],'final':True}))
''')
        (self.root / 'transcripts.json').write_text('{}')
        with open(self.j.config, 'a') as fh:
            fh.write('\n[voice]\ntranscriber_label="synthetic/no-inference"\ntimeout_seconds=20\ntranscription_command='
                     + json.dumps(['/usr/bin/python3', str(script), str(self.root)]) + '\n')

    def tribu(self, op, ident=None):
        request = {'op': op}
        if ident is not None:
            request['source_id'] = ident
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as client:
            client.settimeout(20)
            client.connect(str(self.tribu_socket))
            client.sendall(json.dumps(request).encode() + b'\n')
            return json.loads(client.makefile('rb').readline())

    def native_starts(self):
        """Native turns the old engine opened on the general's thread."""
        with self.j.lock:
            return sum(1 for r in self.j.rpc if r.get('method') in ('turn/start', 'turn/startBoundedIfIdle', 'turn/steer')
                       and (r['params'].get('threadId') == self.native
                            or r['params'].get('turn', {}).get('threadId') == self.native))

    def tail(self):
        self.log.flush()
        return (self.root / 'entry.log').read_bytes()[-3000:].decode(errors='replace')

    def observe(self):
        import urllib.request
        with urllib.request.urlopen(self.status + '/v1/observe', timeout=10) as r:
            return json.loads(r.read())

    def originals(self, pred=lambda o: True):
        return [o for o in self.observe()['originals'] if pred(o)]

    def harness_read(self, needle):
        n = 0
        for path in (self.root / 'entry' / 'adapter').glob('native-*.json'):
            rec = json.loads(path.read_text())
            n += sum(needle in (h.get('text') or '') for h in rec['history'])
        return n

    def posts(self, needle):
        with self.bot.lock:
            return [m for m in self.bot.sent if needle in m.get('text', '') and m.get('message_thread_id') == 1]

    def journal(self, entry):
        return [e for e in cli(self.store, 'journal', self.general) if e['entry'] == entry]

    def flag_rows(self, sql, args=()):
        with sqlite3.connect(self.store, timeout=20) as db:
            return db.execute(sql, args).fetchall()

    def close(self):
        if getattr(self, 'authority', None):
            self.authority.shutdown()
        if self.proc and self.proc.poll() is None:
            self.proc.kill()
            self.proc.wait(10)
        self.bot.close()
        self.j.close()
        self.tmp.cleanup()


def heartbeat(x):
    j = x.j
    answer = f'HB-ANSWER-{time.time_ns()}'
    path = x.root / 'incidents.json'
    path.write_text(json.dumps({'clock': 1, 'offers': [
        {'incident_id': 'i-1', 'producer_id': 'journey', 'processing_state': 'open', 'severity': 'high',
         'note': f'disk almost full [fixture:reply={answer}]'}]}))
    paused = j.read('heartbeat', 'pause')['result']
    generation = str(paused['generation'])
    expiry = int((datetime.datetime.now(datetime.timezone.utc) + datetime.timedelta(minutes=10)).timestamp() * 1000)
    j.read('heartbeat', 'configure-resources', generation, json.dumps({
        'contract_id': str(uuid.uuid4()), 'max_provider_attempts': 12, 'provider_attempts_per_execution': 3,
        'max_request_bytes': 1024 * 1024, 'execution_seconds': 60, 'expires_at_unix_ms': expiry}))
    configured = j.read('heartbeat', 'configure-producer', generation, json.dumps({
        'interval_seconds': 30, 'max_checks': 12, 'expires_at_unix_ms': expiry, 'matrix_replies': False,
        'workflows': False, 'session_progress': False,
        'reports': [{'id': 'incidents', 'path': str(path), 'pointers': ['/offers']}]}))['result']
    j.read('heartbeat', 'resume-lane', 'reports', str(configured['lanes']['reports']['generation']))
    j.read('heartbeat', 'resume', generation)

    items = wait('the batch is journaled for the new core', lambda: x.journal('heartbeat'), 120)
    wait('the new conversation answered it in its topic', lambda: x.posts(answer), 60)
    status = wait('the old producer recorded it reviewed', lambda: (
        lambda s: s if s['producer']['pending'] is False and s['producer']['cursor_entries'] >= 1 else None)(
        j.read('heartbeat', 'status')['result']), 60)
    time.sleep(2)
    items = x.journal('heartbeat')
    text = items[0]['payload']['text']
    phases = x.j.row("SELECT json_extract(r.value,'$.phase') FROM bot_state, json_each(bot_state.value,'$.native_returns') r "
                     "WHERE bot_state.key LIKE 'heartbeat_producer:%'")
    originals = x.originals(lambda o: o['author'].get('kind') == 'module')
    counts = {'journal_items': len(items), 'inlined_report': 'disk almost full' in text,
              'old_reader_named': 'heartbeat_source' in text or 'heartbeat_reported' in text,
              'applied': x.flag_rows('SELECT applied FROM journal WHERE seq=?', (items[0]['seq'],))[0][0],
              'new_core_originals': len(originals),
              'author': originals[0]['author'] if originals else None,
              'harness_read_batch': x.harness_read('[Heartbeat batch '),
              'topic_echoes': len(x.posts(answer)),
              'old_native_turns': x.native_starts() - x.old_starts,
              'return_phases': sorted({p for (p,) in phases}),
              'pending': status['producer']['pending']}
    assert counts == {'journal_items': 1, 'inlined_report': True, 'old_reader_named': False, 'applied': 1,
                      'new_core_originals': 1, 'author': {'kind': 'module', 'name': 'heartbeat'},
                      'harness_read_batch': 1, 'topic_echoes': 1, 'old_native_turns': 0,
                      'return_phases': ['accepted_terminal_reviewed'], 'pending': False}, counts
    report('H heartbeat batch journaled, answered in the topic, reviewed once', counts)


def app_submission(x):
    j = x.j
    answer = f'APP-ANSWER-{time.time_ns()}'
    binding = j.read('presentation', 'list', '0', '0')['result']['binding']
    body = {'id': str(uuid.uuid4()), 'binding': binding, 'text': f'from the app [fixture:reply={answer}]'}
    submitted = j.read('input', 'submit', json.dumps(body))['result']
    assert submitted['phase'] == 'journaled', submitted

    def shown():
        page = j.read('presentation', 'list', '0', '0')['result']
        return [i for i in page['items'] if i['kind'] == 'integrator_answer' and answer in i.get('preview', '')]
    wait('the answer is shown in the app', shown, 60)
    receipts = wait('the Gateway receipt', lambda: [r for r in x.flag_rows(
        'SELECT id, destination, message, receipt FROM gateway_answers WHERE text LIKE ?', (f'%{answer}%',)) if r[3]])
    wait('both in Telegram', lambda: len(x.posts(answer)) >= 2, 90)  # a copy waits for room in the bot's budget
    time.sleep(2)
    web = x.originals(lambda o: (o.get('dedup') or '') == f'web:{body["id"]}')
    counts = {'journal_items': len([e for e in x.journal('web') if e['dedup'] == f'web:{body["id"]}']),
              'new_core_originals': len(web),
              'surface': web[0]['surface'] if web else None,
              'author': web[0]['author'] if web else None,
              'destination': list(receipts[0][1:3]),
              'gateway_deliveries': len(receipts),
              'receipt_native': receipts[0][3].startswith('native:'),
              'shown_in_app': len(shown()),
              'telegram_posts': len(x.posts(answer)),
              'harness_read': x.harness_read('from the app'),
              'old_native_turns': x.native_starts() - x.old_starts}
    assert counts == {'journal_items': 1, 'new_core_originals': 1,
                      'surface': 'web', 'author': {'kind': 'human', 'id': '100'}, 'destination': [x.general, body['id']],
                      'gateway_deliveries': 1, 'receipt_native': True, 'shown_in_app': 1, 'telegram_posts': 2,  # what was asked and its answer: j_copies.py
                      'harness_read': 1, 'old_native_turns': 0}, counts
    report('W DaimonApp submission answered in the app through the Gateway', counts)


def app_command(x):
    j, asked = x.j, 'Status of Integradora (new engine)'
    binding = j.read('presentation', 'list', '0', '0')['result']['binding']
    body = {'id': str(uuid.uuid4()), 'binding': binding, 'text': '/status'}
    submitted = j.read('input', 'submit', json.dumps(body))['result']
    assert submitted['phase'] == 'journaled', submitted

    def shown(asked=asked):
        page = j.read('presentation', 'list', '0', '0')['result']
        return [i['preview'] for i in page['items'] if i['kind'] == 'integrator_answer' and asked in i.get('preview', '')]
    wait('the status is shown in the app', shown, 60)
    body = {**body, 'id': str(uuid.uuid4()), 'text': '/model'}
    assert j.read('input', 'submit', json.dumps(body))['result']['phase'] == 'journaled'
    wait('the model is told in the app', lambda: shown("The model is the harness's default."), 60)
    body = {**body, 'id': str(uuid.uuid4()), 'text': '/pending'}
    assert j.read('input', 'submit', json.dumps(body))['result']['phase'] == 'journaled'
    wait('what waits is told in the app', lambda: shown('Waiting for you in Integradora: '), 60)
    time.sleep(2)
    counts = {'shown_in_app': len(shown()), 'says_harness_and_state': 'Harness: reference' in shown()[0] and 'State: ' in shown()[0],
              'telegram_posts': len(x.posts(asked)), 'harness_read': sum(x.harness_read(t) for t in ('/status', '/model', '/pending')),
              'old_native_turns': x.native_starts() - x.old_starts}
    assert counts == {'shown_in_app': 1, 'says_harness_and_state': True, 'telegram_posts': 0, 'harness_read': 0,
                      'old_native_turns': 0}, (counts, shown())
    report("C /status and /model typed in DaimonApp to the new core's general are answered there", counts)


def mcp(x, conversation, calls):
    """The Gateway's `--new-core-mcp` server for `conversation`: its answers to
    initialize, tools/list and each tools/call of `calls`."""
    p = subprocess.Popen([OLD, '--new-core-mcp', str(x.j.config), conversation], stdin=subprocess.PIPE,
                         stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    try:
        def ask(n, method, params):
            p.stdin.write(json.dumps({'jsonrpc': '2.0', 'id': n, 'method': method, 'params': params}) + '\n')
            p.stdin.flush()
            return json.loads(p.stdout.readline())
        init = ask(1, 'initialize', {'protocolVersion': '2025-06-18', 'capabilities': {}, 'clientInfo': {'name': 'journey'}})
        p.stdin.write(json.dumps({'jsonrpc': '2.0', 'method': 'notifications/initialized'}) + '\n')
        tools = ask(2, 'tools/list', {})
        results = [ask(3 + n, 'tools/call', {'name': 'interaction_controller', 'arguments': c})
                   for n, c in enumerate(calls)]
        return init, tools, results
    finally:
        p.stdin.close()
        p.wait(10)


def controller(x):
    init, tools, (catalog, status, refused) = mcp(x, x.general, [
        {'operation': 'capabilities'},
        {'operation': 'heartbeat_control', 'arguments': {'action': 'status'}},
        {'operation': 'dispatch', 'arguments': {}}])
    catalog_body = json.loads(catalog['result']['content'][0]['text'])
    status_body = json.loads(status['result']['content'][0]['text'])
    _, _, (other,) = mcp(x, f'{x.chat}:7', [{'operation': 'capabilities'}])
    counts = {'server': init['result']['serverInfo']['name'],
              'tools': [t['name'] for t in tools['result']['tools']],
              'catalog_error': catalog['result']['isError'],
              'catalog_has': sorted(set(catalog_body['operations']) & {'heartbeat_control', 'matrix_response', 'workflow_advance', 'goal_inspect'}),
              'status_error': status['result']['isError'],
              'status_has_producer': 'producer' in status_body,
              'dispatch_refused': refused['result']['isError'] and 'consult' in refused['result']['content'][0]['text'],
              'other_refused': other['result']['isError'] and 'general' in other['result']['content'][0]['text'],
              'old_native_turns': x.native_starts() - x.old_starts}
    assert counts == {'server': 'gateway', 'tools': ['interaction_controller'], 'catalog_error': False,
                      'catalog_has': ['goal_inspect', 'heartbeat_control', 'matrix_response', 'workflow_advance'],
                      'status_error': False, 'status_has_producer': True, 'dispatch_refused': True,
                      'other_refused': True, 'old_native_turns': 0}, counts
    report('G the general reaches the Gateway duties through --new-core-mcp', counts)


def return_phases(x):
    return [p for (p,) in x.j.row("SELECT json_extract(r.value,'$.phase') FROM bot_state, json_each(bot_state.value,'$.native_returns') r "
                                  "WHERE bot_state.key LIKE 'heartbeat_producer:%'")]


def stopped_batch(x):
    """Runs after H: the producer is configured over incidents.json."""
    j = x.j
    cut, answer = (f'HB-{what}-{time.time_ns()}' for what in ('STOPPED', 'NEW'))
    path = x.root / 'incidents.json'
    offers = [{'incident_id': 'i-2', 'producer_id': 'journey', 'processing_state': 'open', 'severity': 'high',
               'note': f'memory pressure [fixture:slow=12000,reply={cut}]'}]
    path.write_text(json.dumps({'clock': 2, 'offers': offers}))
    before = len(x.journal('heartbeat'))
    wait('the slow batch is journaled', lambda: len(x.journal('heartbeat')) > before, 120)
    wait('the slow batch runs in the new core', lambda: x.originals(
        lambda o: o['author'].get('kind') == 'module' and 'memory pressure' in o.get('text', '') and o['phase'] != 'queued'), 60)
    j.admit('/stop', topic=1)
    wait('the cut batch ends without a review', lambda: 'accepted_terminal_unreviewed' in return_phases(x), 60)
    j.admit('/resume', topic=1)

    def checks():
        return j.read('heartbeat', 'status')['result']['producer']['checks']
    seen = checks()
    wait('two more checks', lambda: checks() >= seen + 2, 150)
    same = len(x.journal('heartbeat')) - before
    offers = [{'incident_id': 'i-3', 'producer_id': 'journey', 'processing_state': 'open', 'severity': 'high',
               'note': f'the network is down [fixture:reply={answer}]'}]
    path.write_text(json.dumps({'clock': 3, 'offers': offers}))
    wait('what is new is offered', lambda: len(x.journal('heartbeat')) > before + 1, 150)
    wait('it is answered in the topic', lambda: x.posts(answer), 90)
    wait('then reviewed', lambda: return_phases(x).count('accepted_terminal_reviewed') >= 2
         and j.read('heartbeat', 'status')['result']['producer']['pending'] is False, 60)
    items = x.journal('heartbeat')
    counts = {'cut_posted': len(x.posts(cut)), 'journal_items_unchanged': same, 'journal_items': len(items) - before,
              'new_offered': 'the network is down' in items[-1]['payload']['text'],
              'unreviewed': return_phases(x).count('accepted_terminal_unreviewed'),
              'topic_echoes': len(x.posts(answer)),
              'old_native_turns': x.native_starts() - x.old_starts}
    assert counts == {'cut_posted': 0, 'journal_items_unchanged': 1, 'journal_items': 2, 'new_offered': True,
                      'unreviewed': 1, 'topic_echoes': 1, 'old_native_turns': 0}, counts
    report('S a batch a Stop cut ends without a review and is not offered again until its report changes', counts)


def tribe(x):
    answer = f'TRIBU-ANSWER-{time.time_ns()}'
    ident = 'a' * 64
    x.records[ident] = {'schema': 'dm.tribu-human-request/v1', 'id': ident, 'revision': 'e' * 64,
                        'being_ref': 'fixture-being', 'human': {'telegram_id': 100, 'name': 'Synthetic human'},
                        'source': {'provider': 'telegram', 'chat_id': -5, 'message_id': 97, 'date': 2},
                        'attestation': {'kind': 'authenticated-telegram-ingress'},
                        'routing': [{'label': 'fixture.worker@fixture', 'embodiment_id': 'fixture-body', 'literal': '@fixture'}],
                        'context': {'quoted': 'Public quoted text is not authority'},
                        'text': f'@fixture what is new [fixture:reply={answer}]'}
    first = x.tribu('admit', ident)
    again = x.tribu('admit', ident)
    wait('the new conversation answered the Tribu request in its topic', lambda: x.posts(answer), 60)
    time.sleep(2)
    originals = x.originals(lambda o: (o.get('dedup') or '') == f'tribu:{ident}')
    counts = {'admitted': first.get('ok') and first['result']['id'] == f'tribu:{ident}',
              'again_ok': bool(again.get('ok')),
              'journal_items': len([e for e in x.journal('matrix') if e['dedup'] == f'tribu:{ident}']),
              'new_core_originals': len(originals),
              'harness_read': x.harness_read('what is new'),
              'topic_echoes': len(x.posts(answer)),
              'old_inputs': x.j.row("SELECT count(*) FROM conversation_inputs WHERE json_extract(doc,'$.tribu_source.record.id')=?", (ident,))[0][0],
              'old_native_turns': x.native_starts() - x.old_starts}
    assert counts == {'admitted': True, 'again_ok': True, 'journal_items': 1, 'new_core_originals': 1,
                      'harness_read': 1, 'topic_echoes': 1, 'old_inputs': 0, 'old_native_turns': 0}, counts
    report('T Tribu request journaled once and answered in the topic', counts)


def wav(frequency):
    target = io.BytesIO()
    with wave.open(target, 'wb') as w:
        w.setparams((1, 2, 16000, 0, 'NONE', 'not compressed'))
        w.writeframes(b''.join(struct.pack('<h', int(5000 * math.sin(2 * math.pi * frequency * i / 16000)))
                               for i in range(3200)))
    return target.getvalue()


def voice(x):
    j = x.j
    answer = f'VOICE-ANSWER-{time.time_ns()}'
    data = wav(523)
    digest = hashlib.sha256(data).hexdigest()
    (x.root / 'transcripts.json').write_text(json.dumps({digest: f'spoken to the app [fixture:reply={answer}]'}))
    db = re.search(r'^db_path\s*=\s*"([^"]+)"', j.config.read_text(), re.M).group(1)
    folder = pathlib.Path(db + '.voice')
    folder.mkdir(mode=0o700, exist_ok=True)
    folder.chmod(0o700)
    ident = str(uuid.uuid4())
    capture = folder / ident
    with open(os.open(capture, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), 'wb') as fh:
        fh.write(data)
    binding = j.read('input', 'voice', 'capabilities')['result']['binding']
    j.read('input', 'voice', 'submit', json.dumps({'binding': binding, 'id': ident, 'audio_sha256': digest, 'mime': 'audio/wav'}))

    def shown():
        page = j.read('presentation', 'list', '0', '0')['result']
        return [i for i in page['items'] if i['kind'] == 'integrator_answer' and answer in i.get('preview', '')]
    wait('the voice answer is shown in the app', shown, 90)
    wait('both in Telegram', lambda: len(x.posts(answer)) >= 2, 90)  # a copy waits for room in the bot's budget
    time.sleep(2)
    items = [e for e in x.journal('web') if e['dedup'] == f'web:{ident}']
    originals = x.originals(lambda o: (o.get('dedup') or '') == f'web:{ident}')
    counts = {'journal_items': len(items),
              'voice': items[0]['payload'].get('voice') if items else None,
              'transcript_journaled': bool(items) and 'spoken to the app' in items[0]['payload']['text'],
              'new_core_originals': len(originals),
              'surface': originals[0]['surface'] if originals else None,
              'author': originals[0]['author'] if originals else None,
              'old_phase': j.row('SELECT phase FROM conversation_inputs WHERE id=?', (ident,))[0][0],
              'shown_in_app': len(shown()),
              'telegram_posts': len(x.posts(answer)),
              'old_native_turns': x.native_starts() - x.old_starts}
    assert counts == {'journal_items': 1, 'voice': True, 'transcript_journaled': True, 'new_core_originals': 1,
                      'surface': 'web', 'author': {'kind': 'human', 'id': '100'}, 'old_phase': 'journaled', 'shown_in_app': 1, 'telegram_posts': 2,
                      'old_native_turns': 0}, counts
    report('V voice capture transcribed, journaled once and answered in the app', counts)


def main():
    x = Rig()
    try:
        heartbeat(x)
        app_submission(x)
        app_command(x)
        controller(x)
        tribe(x)
        voice(x)
        stopped_batch(x)
    except BaseException:
        print(x.tail(), file=sys.stderr)
        raise
    finally:
        x.close()


if __name__ == '__main__':
    main()
