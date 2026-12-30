#!/usr/bin/env python3
"""The tribe's mail with the general on the new core: the Gateway goes on as
its host (inbox, distribution, signed sends), and the general, served by the
production entry, reads and answers through the Gateway's controller.

Fixture: the Integradora's rig (j_integradora_bridge.py: the old engine's
build, its general given to the new core, daimon-entry with the reference
adapter) with a stand-in for the Matrix body's host command
(`matrix_transport`): a script over files, with two synthetic peers. What it
signs with is not under test here; its answers have the shape of the real
operator's (tests/heartbeat_io.py runs that one against the old engine).

X1. a page of the inbox is kept before the cursor advances: a page the
    Gateway cannot keep is asked for again from the same place; each mail
    becomes one distribution job, taken once, and a restart reads only on.
X2. the mail reaches the general as one batch of the new core, with no turn of
    the old engine, and is a peer's words there, not the person's.
X8. what a peer wrote is in the paired human's stream, which the app reads,
    once and as the peer's, with its author and never as the person's: each
    mail by itself, not the batch nor its policy; and a Tribu request, with the
    end it had. A restart of the entry adds nothing.
X3. one disposition for each original: a reply is sent once however often it
    is asked, another text is refused, `no_reply` sends nothing, and neither
    is pending afterwards.
X4. a request goes to a member of the tribe as it is now: with the exact words
    the person wrote to the general, once; its answer comes back under that
    request and is given to the general once. In the person's stream that answer
    is the peer's, one row, with no other message needed, under the id by which
    the Gateway presents it. To one who left, or with words
    the person did not write or only forwarded, nothing is sent.
X9. the limit of that: an answer that the general reads and takes in with its
    own tools never reaches the core as an original. The Gateway presents it,
    once and with its author; the stream has no row of it, also after one more
    message and after a restart of the entry (#1787).
X5. `/we`: a body of the being is a conversation of the new core (a second
    production entry, on a real adapter, with that body's messaging grant). What the
    person writes to it in the app is signed by the sending body, run once by
    that conversation as the person's, also with the Gateway restarted while it
    works, and its answer comes back signed to where the person wrote. A
    message the operator picks keeps its author. While the body is not verified
    nothing is signed as it: the person reads the answer and why in the app,
    and another body is told in its thread. A body with no conversation of the
    new core to run it is refused before anything is sent.
X7. what whoever asked over `/we` was told is not the last word: when what
    blocked it is solved, the conversation's later answer goes to them signed,
    in the same thread. And a host that refuses, or is away, only delays: the
    later answer, a stopped request's end and how it goes are each told once
    when it takes them, also after a restart of the Gateway.
X6. signed publications: the Matrix body goes on calling the Gateway's socket,
    which its installation names; the entry that serves the general commits and
    signs, the Gateway finishes the group it had begun, and nothing is
    committed while the entry does not answer.

usage: j_matrix.py <daimon-test-entry> <daimon-reference-adapter>
(the adapter of the body's topic is taken from beside them)
"""
import concurrent.futures
import contextlib
import datetime
import hashlib
import json
import pathlib
import sqlite3
import subprocess
import sys
import time
import uuid

import j_integradora_bridge as bridge
import j_publication as publication
from j_integradora_bridge import mcp, wait

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / 'core_routes'))
import we_body  # noqa: E402
from we_body import ASKED  # noqa: E402

HOST = '''import hashlib, json, pathlib, sys, uuid
root = pathlib.Path(sys.argv[1])
mode = sys.argv[2] if len(sys.argv) > 2 else '--send'
asked = json.loads(sys.stdin.buffer.read(65537))
with open(root / 'calls.jsonl', 'a') as f:
    f.write(json.dumps([mode, asked]) + '\\n')
if (root / f'broken{mode}').exists():
    (root / f'broken{mode}').unlink()
    sys.exit(3)
read = lambda name: json.loads((root / name).read_text())
digest = lambda text: hashlib.sha256(text.encode()).hexdigest()
if mode == '--members':
    said = {'schema': SCHEMA, 'tribe_ref': 'dm:tribe:fixture', 'members': read('members.json')}
elif mode == '--inbox':
    items = [m for m in read('mail.json') if m['inbox_sequence'] > asked['after']][:3]
    said = {'schema': 'daimon.matrix-inbox-page/v1', 'source': asked['source'], 'channel_id': asked['channel_id'], 'after': asked['after'],
            'next_cursor': items[-1]['inbox_sequence'] if items else asked['after'], 'items': items, 'page_full': len(items) == 3,
            'meaning': 'Signed fixture originals, not human authority'}
elif mode in ('--respond', '--response-status'):
    parent = asked['parent']
    said = {'schema': 'daimon.matrix-response-outcome/v1', 'send_id': asked['send_id'], 'parent_message_id': parent['message_id'],
            'delivery': {'schema': 'dm.tribe.delivery/v1', 'send_id': asked['send_id'], 'author': asked['source'],
                         'thread_id': parent['thread_id'], 'message_id': str(uuid.uuid5(uuid.NAMESPACE_URL, asked['send_id'])),
                         'message_hash': digest(asked['text']),
                         'response_context': {'message_id': parent['message_id'], 'message_hash': parent['message_hash'],
                                              'sender_being_ref': parent['author']['being_ref'],
                                              'sender_embodiment_id': parent['author']['embodiment_id']},
                         'members': [{'being_ref': parent['author']['being_ref'], 'receiving_copy': 'proved'}]}}
else:
    request = asked['status']['request']
    submission = {'send_id': str(uuid.uuid5(uuid.NAMESPACE_URL, 'telecodex.matrix/request:' + request['id'])),
                  'message_id': str(uuid.uuid5(uuid.NAMESPACE_URL, 'sent:' + request['id'])), 'message_hash': digest(request['original']['text']),
                  'thread_id': request['id'], 'author': asked['source'], 'destination': request['destination']}
    if mode == '--receive':
        back = [r for r in read('returns.json') if r['n'] > asked['after']]
        said = {'after': asked['after'], 'next_cursor': back[-1]['n'] if back else asked['after'], 'page_full': False, 'results': [
            {'request': request['id'], 'binding': request['binding'], 'submission': submission,
             'message_id': str(uuid.uuid5(uuid.NAMESPACE_URL, r['text'])), 'message_hash': digest(r['text']),
             'author': {'being_ref': request['destination']['being_ref'], 'embodiment_id': 'embodiment:peer'},
             'text': r['text'], 'reply_kind': 'speech'} for r in back]}
    else:
        said = {'schema': 'telecodex.matrix-transport-outcome/v1', 'request': request['id'], 'binding': request['binding'],
                'submission': submission}
print(json.dumps(said))
'''
# The same being's bodies in one place: what each signed, in the shape of
# `matrix_operator.py --we-*`. A body named in `lost` is not verified: its host
# is away. One in `refuses` answers, and signs nothing.
WE = '''import fcntl, hashlib, json, pathlib, sys, uuid
root, body, mode = pathlib.Path(sys.argv[1]), sys.argv[2], sys.argv[3]
asked = json.loads(sys.stdin.buffer.read(65537))
if body in json.loads((root / 'lost.json').read_text()):
    sys.exit(1)
turn = open(root / 'turn.lock', 'w')
fcntl.flock(turn, fcntl.LOCK_EX)  # one of a Gateway that ended and one of the next can come at once
path = root / 'thread.jsonl'
thread = [json.loads(line) for line in path.read_text().splitlines()]
status = {'schema': 'dm.runtime.status/v1', 'integrity': 'ok', 'being_ref': asked['source']['being_ref'],
          'manifest_hash': 'c' * 64, 'local_origin': {'embodiment_id': body, 'incarnation_id': 'i'}}
assert asked['source']['embodiment_id'] == body
def sign(schema, request, to, thread_id, text):
    if body in json.loads((root / 'refuses.json').read_text()):
        return {'schema': schema, 'request_id': request, 'thread_id': thread_id, 'state': 'refused'}
    [known] = [e for e in thread if e['request'] == request] or [None]
    if known is None:
        known = {'request': request, 'author': body, 'to': to, 'thread_id': thread_id, 'text': text,
                 'message_id': str(uuid.uuid4()), 'receipt_event_id': str(uuid.uuid4())}
        with open(path, 'a') as f:
            f.write(json.dumps(known) + '\\n')
    return {'schema': schema, 'request_id': request, 'thread_id': thread_id, 'state': 'delivered', 'message_id': known['message_id'],
            'message_hash': hashlib.sha256(text.encode()).hexdigest(), 'receipt_event_id': known['receipt_event_id']}
if mode == '--body-status':
    said = status
elif mode == '--we-baseline':
    said = {'body': status, 'cursor': f'after-{len(thread)}'}
elif mode == '--we-origin':
    assert asked['body'] == status
    said = sign('daimon-gateway.matrix-we-origin/v1', asked['request_id'], sys.argv[4], asked['thread_id'], asked['text'])
else:
    chosen = asked['original']
    assert asked['body'] == status
    [event] = [e for e in thread if e['message_id'] == chosen['event_id'] and e['author'] == chosen['author'] and e['to'] == body]
    if mode == '--we-read':
        said = {'schema': 'daimon-gateway.matrix-we-original/v1', 'event_id': event['message_id'], 'author': event['author'],
                'thread_id': event['thread_id'], 'receipt_event_id': event['receipt_event_id'], 'text': event['text']}
    else:
        said = sign('daimon-gateway.matrix-we-return/v1', asked['send_id'], event['author'], event['thread_id'], asked['text'])
print(json.dumps(said))
'''
MEMBERS = 'daimon-gateway.matrix-members/v1'
OWN = {'being_ref': 'dm:being:v1:' + 'A' * 43, 'embodiment_id': 'embodiment:source'}
BODY = '100:8'
ANA, LEO = ('dm:being:v1:' + c * 43 for c in 'BC')


class Rig(bridge.Rig):
    def voice_setup(self):
        super().voice_setup()
        self.tribe = self.root / 'tribe'
        self.tribe.mkdir()
        script = self.tribe / 'host.py'
        script.write_text(HOST.replace('SCHEMA', repr(MEMBERS)))
        self.put('members.json', [{'being_ref': OWN['being_ref'], 'home': 'self@fixture'}, {'being_ref': ANA, 'home': 'ana@fixture'},
                                  {'being_ref': LEO, 'home': 'leo@fixture'}])
        self.put('mail.json', [])
        self.put('returns.json', [])
        (self.tribe / 'calls.jsonl').touch()
        source = ', '.join(f'{k} = {json.dumps(v)}' for k, v in {'kind': 'body', **OWN}.items())
        options = ('[interaction]\nmatrix_inbox_channel = "tribe"\nmatrix_transport = { command = '
                   + json.dumps([sys.executable, '-B', str(script), str(self.tribe)]) + f', source = {{ {source} }}, timeout_seconds = 15 }}\n')
        text = self.j.config.read_text()
        assert text.count('[interaction]\n') == 1, text
        self.j.config.write_text(text.replace('[interaction]\n', options))
        self.we_setup(options)
        # The Matrix verifier's fixture resource, for the Gateway and the entry.
        self.publishes = publication.setup(self.root)
        with open(self.j.config, 'a') as f:
            f.write('\n[interaction.matrix_publication]\n' + ''.join(f'{k} = {json.dumps(v)}\n' for k, v in self.publishes.items()))
        self.own = {'matrix_publication': self.publishes, 'publication_socket': str(self.root / 'owner' / 'publication.sock'),
                    'app_stream': {'store': str(self.j.root / 'state.sqlite')}}

    def we_setup(self, _options):
        """The body that topic is, and this Gateway's own, which sends to it."""
        script = self.tribe / 'we.py'
        script.write_text(WE)
        self.put('lost.json', [])
        self.put('refuses.json', [])
        (self.tribe / 'thread.jsonl').touch()

        def body(name, *fixed):
            return ('{ command = ' + json.dumps([sys.executable, '-B', str(script), str(self.tribe), name, *fixed])
                    + f', source = {{ kind = "body", being_ref = "{OWN["being_ref"]}", embodiment_id = "{name}" }}, timeout_seconds = 15 }}')
        with open(self.j.config, 'a') as f:
            f.write(we_body.gateway(BODY, body(ASKED), body(OWN['embodiment_id'], '--we-origin', ASKED)))

    def signed(self, by=None):
        said = [json.loads(line) for line in (self.tribe / 'thread.jsonl').read_text().splitlines()]
        return [e for e in said if by is None or e['author'] == by]

    def app(self, text, ok=True):
        """The person writes to that body in the app."""
        binding = self.j.read('presentation', 'list', '0', '0')['result']['binding']
        body = {'id': str(uuid.uuid4()), 'binding': binding, 'text': text, 'target': we_body.WORKER}
        p = subprocess.run([self.j.binary, '--control', str(self.j.config), 'input', 'submit', json.dumps(body)],
                           capture_output=True, text=True, timeout=30)
        assert (p.returncode == 0) == ok, (p.stdout, p.stderr)
        return body['id'] if ok else p.stdout + p.stderr

    def input(self, ident):
        [(phase, doc)] = self.j.row('SELECT phase, doc FROM conversation_inputs WHERE id=?', (ident,))
        return phase, json.loads(doc)

    def shown(self, needle):
        """What the app shows as answers with those words."""
        return [t for t, in self.j.row('SELECT text FROM interaction_native_messages WHERE text LIKE ?', (f'%{needle}%',))]

    def restart_gateway(self):
        self.j.stop()
        self.j.start()
        self.j.wait_control_socket(self.j.socket)

    def put(self, name, value):
        (self.tribe / name).write_text(json.dumps(value))

    def calls(self, mode):
        return [asked for m, asked in map(json.loads, (self.tribe / 'calls.jsonl').read_text().splitlines()) if m == mode]

    def mail(self, *texts):
        """Peers write: `texts` of (being, text), each a new original."""
        known = json.loads((self.tribe / 'mail.json').read_text())
        new = [{'inbox_sequence': len(known) + n, 'message_id': str(uuid.uuid4()), 'message_hash': hashlib.sha256(text.encode()).hexdigest(),
                'author': {'being_ref': being, 'embodiment_id': 'embodiment:peer'}, 'thread_id': str(uuid.uuid4()),
                'destination': {'kind': 'body', **OWN}, 'response_context': None, 'coordination': None, 'text': text,
                'state': 'available', 'mailbox': True} for n, (being, text) in enumerate(texts, 1)]
        self.put('mail.json', known + new)
        return [m['message_id'] for m in new]

    def ask(self, operation, ok=True, **arguments):
        """What the general's own controller tool answers."""
        _, _, (got,) = mcp(self, self.general, [{'operation': operation, 'arguments': arguments}])
        text = got['result']['content'][0]['text']
        assert got['result']['isError'] is not ok, (operation, arguments, text)
        return json.loads(text) if ok else text

    def jobs(self):
        return self.j.row('SELECT message_id, phase FROM distribution_jobs ORDER BY rowid')


def report(name, **counts):
    print(json.dumps({'row': name, **counts}), flush=True)


def inbox(x):
    x.put_broken = x.tribe / 'broken--inbox'
    x.put_broken.touch()
    first, second = x.mail((ANA, 'Which rope do we use? [fixture:reply=The tribe wrote]'), (LEO, 'The tide is at nine.'))
    wait('each mail is one job, taken once', lambda: x.jobs() == [(first, 'taken'), (second, 'taken')], 150)
    asked = [c['after'] for c in x.calls('--inbox')]
    assert not x.put_broken.exists() and asked[:2] == [0, 0], asked
    kept = x.j.row('SELECT message_id FROM interaction_matrix_inbox ORDER BY rowid')
    assert kept == [(first,), (second,)], kept
    x.j.stop()
    x.j.start()
    x.j.wait_control_socket(x.j.socket)
    before = len(x.calls('--inbox'))
    wait('the inbox is read on', lambda: len(x.calls('--inbox')) > before, 150)
    assert x.calls('--inbox')[-1]['after'] == 2 and len(x.jobs()) == 2, (x.calls('--inbox')[-1], x.jobs())
    report('X1 a page of the inbox is kept before its cursor, each mail one job', reads=len(asked), jobs=2)
    return first, second


def batch(x, first):
    j = x.j
    paused = j.read('heartbeat', 'pause')['result']
    generation = str(paused['generation'])
    expiry = int((datetime.datetime.now(datetime.timezone.utc) + datetime.timedelta(minutes=10)).timestamp() * 1000)
    j.read('heartbeat', 'configure-resources', generation, json.dumps({
        'contract_id': str(uuid.uuid4()), 'max_provider_attempts': 12, 'provider_attempts_per_execution': 3,
        'max_request_bytes': 1024 * 1024, 'execution_seconds': 60, 'expires_at_unix_ms': expiry}))
    configured = j.read('heartbeat', 'configure-producer', generation, json.dumps({
        'interval_seconds': 30, 'max_checks': 6, 'expires_at_unix_ms': expiry, 'matrix_replies': True, 'workflows': False,
        'session_progress': False, 'matrix_inbox': {'source': OWN, 'channel_id': 'tribe'}}))['result']
    j.read('heartbeat', 'resume-lane', 'messaging', str(configured['lanes']['messaging']['generation']))
    j.read('heartbeat', 'resume', generation)
    wait('the general reads the mail', lambda: x.harness_read('Which rope do we use?'), 120)
    wait('and answers in its Topic', lambda: x.posts('The tribe wrote'), 60)
    originals = x.originals(lambda o: 'Which rope do we use?' in o.get('text', ''))
    # The name the core knows the words of others by: nobody's authority.
    assert [o['author'] for o in originals] == [{'kind': 'module', 'name': 'heartbeat messages'}], originals
    assert first in originals[0]['text'], originals[0]['text']
    assert x.native_starts() == x.old_starts, 'a turn of the old engine'
    report("X2 a peer's mail is one batch of the new core's general", originals=1, old_native_turns=0)


def stream(x):
    with contextlib.closing(sqlite3.connect(x.j.root / 'state.sqlite')) as db:
        rows = db.execute("SELECT seq, kind, source, source_key, at, text, doc FROM integrator_stream WHERE source LIKE 'core_%' ORDER BY seq").fetchall()
    return [{'seq': seq, 'kind': kind, 'source': source, 'key': key, 'at': at, 'text': text, 'doc': json.loads(doc)}
            for seq, kind, source, key, at, text, doc in rows]


def written(events):
    return [(e['text'], e['doc']['role'], e['doc'].get('author'), e['doc'].get('message_id'))
            for e in events if e['kind'] == 'original' and e['doc']['channel'] == 'matrix']


def restart_entry(x):
    x.proc.terminate()
    x.proc.wait(30)
    x.start_entry()


def one_of_each(x, *messages, card_only=()):
    """Each of these messages of a peer is one row, and what the Gateway
    presents of it has the same id: the app shows one card
    (tests/conversation_ui.js). Those of `card_only` have no row. The items
    that the Gateway presents, by that id."""
    ids = [m for *_, m in written(stream(x)) if m]
    assert sorted(ids) == sorted(messages), (ids, messages)
    items = x.j.read('presentation', 'list', '0', '0', '0', '0', '0', '0')['result']['items']
    items = [i for i in items if i['kind'] in ('matrix_inbox', 'matrix_result')]
    shown = {i['id'].split(':', 1)[1]: i for i in items}
    assert len(items) == len(shown) and set(shown) == {*messages, *card_only}, (items, messages)
    return shown


def in_the_app(x, first, second):
    mail = [('Which rope do we use? [fixture:reply=The tribe wrote]', 'peer', ANA, first), ('The tide is at nine.', 'peer', LEO, second)]
    wait('each mail is in the stream, its author with it', lambda: written(stream(x)) == mail)
    bridge.tribe(x)
    asked = next(iter(x.records.values()))['text']

    def answered():
        return [e for e in stream(x) if e['kind'] == 'status' and e['doc'].get('phase') == 'answered' and e['doc'].get('published')]
    wait('the Tribu request and its end are there', lambda: written(stream(x))[2:] == [(asked, 'peer', 'tribe-member', None)] and answered())
    before = stream(x)
    # Nothing of the batch itself, and nothing of a peer's as the person's.
    assert not [e for e in before if 'Heartbeat batch' in (e['text'] or '')], before
    assert not [e for e in before if e['doc'].get('role') == 'human'], before
    done = subprocess.run(['node', '-e', "let i='';process.stdin.on('data',c=>i+=c).on('end',()=>console.log(JSON.stringify("
                           "require('./dashboard/web/integrator-stream.js').thread(JSON.parse(i)))))"],
                          input=json.dumps(before), capture_output=True, text=True, cwd=pathlib.Path(__file__).resolve().parents[2], timeout=60, check=True)
    shown = [(i['text'], i['from'], i.get('receipt'), i.get('pending', False)) for i in json.loads(done.stdout) if i['role'] == 'user']
    assert shown == [(mail[0][0], 'A peer · ' + 'B' * 8, None, False), (mail[1][0], 'A peer · ' + 'C' * 8, None, False),
                     (asked, 'A member of the tribe', 'done', False)], shown
    restart_entry(x)
    # A later answer is written after all that the restart went through again.
    ident = 'b' * 64
    x.records[ident] = {**x.records['a' * 64], 'id': ident, 'text': '@fixture and now [fixture:reply=Later]'}
    x.tribu('admit', ident)
    wait('it goes on', lambda: len(answered()) == 2)
    after = stream(x)
    assert after[:len(before)] == before and len(written(after)) == 4, after[len(before):]
    one_of_each(x, first, second)
    report("X8 a peer's Matrix message is in the person's stream once, as the peer's", mail=2, tribu=2)


def main():
    x = Rig()
    try:
        first, second = inbox(x)
        batch(x, first)
        in_the_app(x, first, second)
        disposed(x, first, second)
        request, answered = requested(x, first, second)
        read_by_itself(x, request, first, second, answered)
        with conversation_of(x) as (t, grant):
            another_body(x, t, grant)
            told_late(x, t, grant)
        published(x)
    except BaseException:
        print(x.tail(), file=sys.stderr)
        raise
    finally:
        x.close()


def disposed(x, first, second):
    waits = {i['source']: i for i in x.ask('matrix_response', action='pending')['items']}
    assert set(waits) == {f'matrix-inbox:{m}' for m in (first, second)}, waits
    revision = {m: waits[f'matrix-inbox:{m}']['revision'] for m in (first, second)}
    reply = {'action': 'reply', 'message_id': first, 'revision': revision[first], 'text': 'The blue one.'}
    said = [x.ask('matrix_response', **reply) for _ in range(2)]
    assert said[0]['handling']['phase'] == 'recipient_copy_proved', said[0]
    other = x.ask('matrix_response', ok=False, **{**reply, 'text': 'The red one.'})
    assert 'immutable' in other, other
    [sent] = x.calls('--respond')
    assert sent['text'] == 'The blue one.' and sent['source'] == OWN, sent
    assert (sent['parent']['message_id'], sent['parent']['author']['being_ref']) == (first, ANA), sent['parent']
    done = x.ask('matrix_response', action='no_reply', message_id=second, revision=revision[second], reason='It only tells the tide')
    assert done['handling']['phase'] == 'no_reply', done
    assert x.ask('matrix_response', action='pending')['items'] == [] and len(x.calls('--respond')) == 1
    report('X3 one disposition for each original, a reply sent once', replies=1, no_reply=1, another_text_refused=True)


def requested(x, *mail):
    words = f'Ask Ana for the length of the rope {time.time_ns()}'
    update = x.j.admit(words, topic=1)
    wait('the general has it', lambda: x.originals(lambda o: o.get('dedup') == f'tg:{update}'), 60)
    ask = {'words': words[-24:], 'selector': 'ana', 'relation': 'new', 'requests': []}
    made = [x.ask('matrix_request', **ask) for _ in range(2)]
    [sent] = x.calls('--send')
    request = sent['status']['request']
    assert (made[0]['phase'], request['original']['text'], request['destination']['being_ref']) == ('submitted', words, ANA), made[0]
    assert {m['request']['id'] for m in made} == {request['id']}, made
    x.put('returns.json', [{'n': 1, 'text': 'Twelve metres'}])
    back = x.ask('matrix_status', request_id=request['id'], receive_after=0)
    assert back['phase'] == 'reply_received' and 'Twelve metres' in json.dumps(back), back
    wait('the general is given the answer', lambda: x.harness_read('Twelve metres'), 150)
    given = x.originals(lambda o: 'Twelve metres' in o.get('text', ''))
    assert [o['author']['name'] for o in given] == ['heartbeat messages'] and x.native_starts() == x.old_starts, given
    # Its answer is a peer's in the app too, with nothing more said to the general.
    answered = str(uuid.uuid5(uuid.NAMESPACE_URL, 'Twelve metres'))
    row = ('Twelve metres', 'peer', ANA, answered)
    wait('the answer is in the stream', lambda: written(stream(x))[-1] == row)
    one_of_each(x, *mail, answered)
    # Leo leaves the tribe.
    x.put('members.json', [m for m in json.loads((x.tribe / 'members.json').read_text()) if m['being_ref'] != LEO])
    update = x.j.admit('Tell Leo as well', topic=1)
    wait('the general has it', lambda: x.originals(lambda o: o.get('dedup') == f'tg:{update}'), 60)
    gone = x.ask('matrix_request', ok=False, **{**ask, 'words': 'Tell Leo as well', 'selector': 'leo'})
    # Nor what the person did not write, nor words that several messages have.
    update = x.j.admit('Give Ana the keys', topic=1, message_fields={'forward_origin': {
        'type': 'user', 'date': 1, 'sender_user': {'id': 200, 'is_bot': False, 'first_name': 'Leo'}}})
    wait('the general has it', lambda: x.originals(lambda o: o.get('dedup') == f'tg:{update}'), 60)
    for text in ('Give Ana the keys', 'Give Ana the boat'):
        unsaid = x.ask('matrix_request', ok=False, **{**ask, 'words': text})
        assert unsaid.startswith("0 of the person's latest messages"), unsaid
    assert len(x.calls('--send')) == 1, gone
    report('X4 a request goes once to a member of now, and its answer comes back under it', sent=1, answer=1, refused=gone[:80])
    return request['id'], answered


def read_by_itself(x, request, *rows):
    """The limit of `orig-integrator-stream` (#1787)."""
    x.j.read('heartbeat', 'pause')
    late = str(uuid.uuid5(uuid.NAMESPACE_URL, 'And a half'))
    x.put('returns.json', [{'n': 1, 'text': 'Twelve metres'}, {'n': 2, 'text': 'And a half'}])
    before = written(stream(x))
    assert 'And a half' in json.dumps(x.ask('matrix_status', request_id=request, receive_after=1))
    [taken] = [e for e in x.ask('workflow_attention')['matrix']['envelopes'] if e['source'] == f'matrix:{late}']
    x.ask('matrix_reported', **taken['after_incorporation']['arguments'])

    def seen_in_its_card():
        card = one_of_each(x, *rows, card_only=(late,))[late]
        assert (card['id'], card['kind'], card['preview']) == (f'matrix:{late}', 'matrix_result', 'And a half'), card
        assert card['source_author']['being_ref'] == ANA and card['label'] and card['revision'], card
        assert written(stream(x)) == before and not [e for e in stream(x) if late in json.dumps(e)], stream(x)
    time.sleep(6)
    seen_in_its_card()
    for text, again in (('Did she say more?', False), ('And after?', True)):
        if again:
            restart_entry(x)
        x.j.admit(text, topic=1)
        wait('it goes on', lambda text=text: any(e['text'] == text for e in stream(x)), 60)
        time.sleep(2)
        seen_in_its_card()
    assert not x.originals(lambda o: 'And a half' in o.get('text', ''))
    report("X9 an answer that the general reads with its own tools is in the Gateway's card, and has no row", cards=1, rows=0)


@contextlib.contextmanager
def conversation_of(x):
    """The conversation of the new core that is the body `ASKED`, beside
    the general."""
    bridge.cli(x.store, 'assign', BODY, 'new')
    with we_body.conversation(bridge.BIN, BODY, x.store) as both:
        yield both


def body_state(t):
    """What its adapter says of the body now, and whether it started with the
    other verdict; None while a new adapter has not reported yet."""
    said = t.health()['mcp_servers']
    if not isinstance(said, dict):
        return None
    return said['body'].get('now', said['body'])['state'], 'now' in said['body']


def pick(x, text):
    """Another body's message, which the operator picks: it, and its run."""
    event = {'request': str(uuid.uuid4()), 'author': 'embodiment:third', 'to': ASKED, 'thread_id': str(uuid.uuid4()),
             'text': text, 'message_id': str(uuid.uuid4()), 'receipt_event_id': str(uuid.uuid4())}
    with open(x.tribe / 'thread.jsonl', 'a') as f:
        f.write(json.dumps(event) + '\n')
    chosen = json.dumps({'event_id': event['message_id'], 'author': event['author'], 'thread_id': event['thread_id'], 'cursor': None})
    return event, lambda: we(x, 'run', chosen)


def we(x, act, what):
    p = subprocess.run([x.j.binary, '--control', str(x.j.config), 'matrix', we_body.WORKER, act, what], capture_output=True, text=True, timeout=90)
    assert p.returncode == 0, p.stderr
    return json.loads(p.stdout)['result']


def person(x, t, text, control=None):
    """The person writes in the topic of the body."""
    t.n += 1
    update = {'update_id': 900 + t.n, 'message': {
        'message_id': 900 + t.n, 'chat': {'id': 100}, 'message_thread_id': 8, 'from': {'id': 100}, 'text': text}}
    if control:
        update['x_control'] = {'command': control, 'args': ''}
    bridge.cli(x.store, 'admit', BODY, 'old', 'telegram', 'human', f'tg:{900 + t.n}', json.dumps(update))


def stop(x, t):
    person(x, t, '/stop', '/stop')
    wait('the stop', lambda: t.observe()['conversations'][0]['stop_state'] == 'stopped')


def resume(x, t):
    person(x, t, '/resume', '/resume')
    wait('the resume', lambda: not t.observe()['conversations'][0]['stopped'])


def works_on(t, needle):
    wait('it works on it', lambda: any(o['outcome'] == 'in_flight' for o in t.observe()['originals'] if needle in o['text']), 60)


def another_body(x, t, grant):
    def asked(needle):
        return [o for o in t.observe()['originals'] if needle in o['text']]
    # The person, from the app; the Gateway restarts while it works.
    first = x.app('Which rope holds? [fixture:slow=6000,reply=The hemp one]')
    [original] = wait('the body has it', lambda: asked('Which rope holds?'), 60)
    x.restart_gateway()
    wait('the signed answer is where the person wrote', lambda: x.input(first)[0] == 'matrix_replied', 60)
    reply = x.input(first)[1]['private_matrix_reply']
    [sent], [back] = x.signed(OWN['embodiment_id']), x.signed(ASKED)
    assert (sent['to'], sent['text']) == (ASKED, 'Which rope holds? [fixture:slow=6000,reply=The hemp one]'), sent
    assert (reply['author'], reply['event_id'], back['to']) == (ASKED, back['message_id'], OWN['embodiment_id']), reply
    assert 'The hemp one' in reply['text'], reply
    author = original['author']
    assert author['id'] == 'matrix:' + OWN['embodiment_id'] and author['parent']['human'] == '100', author
    assert author['parent']['instruction'] == first and 'nothing proves that the paired person wrote it' in original['text'], original
    assert not x.originals(lambda o: 'Which rope holds?' in o['text']), 'the general was given it'

    # Another body's message, which the operator picks: once.
    event, run_it = pick(x, 'Is the tide high? [fixture:reply=It turned at nine]')
    done = [run_it(), run_it()]
    assert done[0] == done[1] and done[0]['phase'] == 'delivered', done
    [original] = asked('Is the tide high?')
    assert original['author']['id'] == 'matrix:embodiment:third' and original['author']['parent'] is None, original['author']
    assert original['author']['words'] == 'another' and 'did not write it' in original['text'], original
    [answer] = [e for e in x.signed(ASKED) if e['to'] == 'embodiment:third']
    assert answer['thread_id'] == event['thread_id'] and 'It turned at nine' in answer['text'], answer

    # What says it is blocked is its answer, and goes back signed.
    event, run_it = pick(x, 'Is the mast up? [fixture:report=blocked:The crane is missing,reply=Not yet]')
    blocked = run_it()
    [answer] = [e for e in x.signed(ASKED) if e['thread_id'] == event['thread_id']]
    assert blocked['phase'] == 'delivered' and 'Not yet' in answer['text'] and 'The crane is missing' in answer['text'], (blocked, answer)

    # One it goes on with is told, and the answer comes later.
    event, run_it = pick(x, 'Is the hull dry? [fixture:report=progress:Half of it is,reply=I look]')
    with concurrent.futures.ThreadPoolExecutor() as pool:
        later = pool.submit(run_it)

        def told_third():
            return [e['text'] for e in x.signed(OWN['embodiment_id']) if e['thread_id'] == event['thread_id']]
        [said] = wait('how it goes is told', told_third, 60)
        assert 'goes on with what you asked' in said and 'Half of it is' in said, said

        # Stopped while it works, by its person: whoever asked is told once.
        # A request of the app, too.
        cut_event, cut = pick(x, 'Is the keel sound? [fixture:slow=60000,reply=The cut one]')
        ended = pool.submit(cut)
        wait('it works on it', lambda: any(o['outcome'] == 'in_flight' for o in asked('Is the keel sound?')), 60)
        stop(x, t)
        kept = ended.result(60)
        assert (kept['phase'], kept['result']['reason'], kept['result']['asker_told']) == ('result_retained', 'stopped', True), kept
        resume(x, t)
    [notice] = [e['text'] for e in x.signed(OWN['embodiment_id']) if e['thread_id'] == cut_event['thread_id']]
    assert 'will not answer this' in notice and 'stopped' in notice, notice
    x.app('Is the rudder sound? [fixture:slow=60000,reply=The cut two]')
    wait('it works on it', lambda: any(o['outcome'] == 'in_flight' for o in asked('Is the rudder sound?')), 60)
    stop(x, t)
    wait('the person is told', lambda: x.shown('will not answer this'), 60)
    resume(x, t)
    x.restart_gateway()
    time.sleep(3)
    assert len(x.shown('will not answer this')) == 1 and not [e for e in x.signed() if 'The cut' in e['text'] and e['author'] == ASKED]

    # The entry dies between the answer and the ledger: it is signed when
    # it is up, and nobody is told that another conversation answered.
    late = x.app('Which block? [fixture:slow=1500,reply=The brass one]')
    wait('it works on it', lambda: any(o['outcome'] == 'in_flight' for o in asked('Which block?')), 60)
    with contextlib.closing(sqlite3.connect(x.store, isolation_level=None, timeout=30)) as held:
        held.execute('BEGIN IMMEDIATE')
        wait('it answered', lambda: any(o['outcome'] == 'settled' for o in asked('Which block?')), 60)
        t.entry.kill()
        t.entry.wait(10)
        held.execute('ROLLBACK')
    t.start()
    wait('it is told or signed', lambda: x.input(late)[0] == 'matrix_replied' or x.shown('The brass one'), 120)
    assert not x.shown('is not that body'), x.shown('is not that body')
    late_signed = x.input(late)[0] == 'matrix_replied'

    # The body is not verified: nothing is signed as it, and nothing is lost.
    signed = len(x.signed(ASKED))
    grant('another-body')
    wait('its adapter sees it', lambda: (body_state(t) or ' ')[0] == 'unverified', 60)
    x.app('Which knot? [fixture:reply=A bowline]')
    [told] = wait('the person is told', lambda: x.shown('A bowline'), 60)
    assert 'cannot sign today' in told and 'not of the selected body' in told, told
    event, run_it = pick(x, 'Which sail? [fixture:reply=The small one]')
    kept = run_it()
    assert (kept['phase'], kept['result']['reason'], kept['result']['asker_told']) == ('result_retained', 'body_unverified', True), kept
    assert 'The small one' in kept['result']['text'], kept
    [notice] = [e for e in x.signed(OWN['embodiment_id']) if e['thread_id'] == event['thread_id']]
    assert notice['to'] == 'embodiment:third' and 'cannot sign today' in notice['text'] and 'The small one' in notice['text'], notice
    assert len(x.signed(ASKED)) == signed, x.signed(ASKED)
    # Verified again, with nothing restarted.
    grant(ASKED)
    wait('its adapter sees it', lambda: body_state(t) == ('verified', False), 60)
    again = x.app('Which anchor? [fixture:reply=The heavy one]')
    wait('it is signed again', lambda: x.input(again)[0] == 'matrix_replied', 60)
    assert len(x.signed(ASKED)) == signed + 1

    # The Matrix host itself does not know the body: nothing is sent.
    x.put('lost.json', [ASKED])
    before = len(x.signed())
    unsent = x.app('Which flag? [fixture:reply=None]')
    wait('the person is told', lambda: x.shown('Nothing was sent'), 60)
    assert x.input(unsent)[0] == 'retained_unsent' and len(x.signed()) == before, x.input(unsent)
    x.put('lost.json', [])
    # No conversation of the new core runs it: refused before anything is sent.
    text = x.j.config.read_text()
    x.j.config.write_text(text.replace(f'new_core_conversation = "{BODY}"', 'new_core_conversation = "100:9"'))
    x.restart_gateway()
    refused = x.app('Which chart?', ok=False)
    assert 'nothing was sent' in refused and len(x.signed()) == before, refused
    assert not asked('Which chart?') and x.native_starts() == x.old_starts
    x.j.config.write_text(text)
    x.restart_gateway()
    report('X5 a body of the being that is a conversation of the new core answers signed, and unsigned says why',
           signed=signed + 1, told=5, refused=1, signed_after_a_cut=late_signed)


def told_late(x, t, _grant):
    own = OWN['embodiment_id']

    def ends(event, words):
        person(x, t, f"On commission we:{event['message_id']}, which is still open [fixture:report=done:{words}]")

    def in_thread(event, by):
        return [e['text'] for e in x.signed(by) if e['thread_id'] == event['thread_id']]

    # Blocked, which is told, and later solved while its host refuses to sign.
    event, run = pick(x, 'Is the mast up now? [fixture:report=blocked:The crane is missing,reply=Not yet]')
    assert run()['phase'] == 'delivered'
    [first] = in_thread(event, ASKED)
    assert 'The crane is missing' in first, first
    x.put('refuses.json', [ASKED])
    ends(event, 'The mast stands')
    time.sleep(4)
    assert in_thread(event, ASKED) == [first]
    x.restart_gateway()
    x.put('refuses.json', [])
    [_, solved] = wait('the later answer', lambda: (lambda all: len(all) > 1 and all)(in_thread(event, ASKED)), 60)
    assert 'later answer' in solved and 'The mast stands' in solved and not in_thread(event, own), solved
    # The person of the app reads it where they read the first.
    asked = x.app('Is the hull painted? [fixture:report=blocked:No paint,reply=Not yet]')
    wait('the block is told', lambda: x.input(asked)[0] == 'matrix_replied', 60)
    [painted] = [e for e in x.signed(own) if e['text'].startswith('Is the hull painted?')]
    ends(painted, 'The paint dried')
    wait('the person reads it', lambda: x.shown('The paint dried'), 60)

    # The operator withdraws one that is blocked: what comes later goes to nobody.
    sail, run = pick(x, 'Is the sail mended? [fixture:report=blocked:No thread,reply=Not yet]')
    assert run()['phase'] == 'delivered'
    done = [we(x, 'interrupt', sail['message_id'])['interruption_requested'] for _ in range(2)]
    ends(sail, 'The sail is whole')
    wait('it is done there', lambda: any('Is the sail mended?' not in o['text'] and sail['message_id'] in o['text'] and o['outcome'] == 'settled'
                                         for o in t.observe()['originals']), 60)
    time.sleep(3)
    assert done == [True, False] and len(in_thread(sail, ASKED)) == 1, (done, in_thread(sail, ASKED))

    # Stopped, and how one goes, with this Gateway's own host away.
    with concurrent.futures.ThreadPoolExecutor() as pool:
        cut, run = pick(x, 'Is the bow sound? [fixture:slow=60000,reply=The cut three]')
        ended = pool.submit(run)
        works_on(t, 'Is the bow sound?')
        x.put('lost.json', [own])
        stop(x, t)
        kept = ended.result(60)['result']
        assert (kept['reason'], kept['asker_told'], kept['owed']) == ('stopped', False, True), kept
        resume(x, t)
        going, run = pick(x, 'Is the deck dry? [fixture:report=progress:Half of the deck,reply=I look]')
        answer = pool.submit(run)
        wait('it said how it goes', lambda: any(o['outcome'] == 'settled' for o in t.observe()['originals'] if 'Is the deck dry?' in o['text']), 60)
        time.sleep(3)
        assert not in_thread(cut, own) and not in_thread(going, own)
        x.j.stop()
        x.put('lost.json', [])
        assert isinstance(answer.exception(60), AssertionError)
        x.j.start()
        x.j.wait_control_socket(x.j.socket)
        [notice] = wait('the end is told', lambda: in_thread(cut, own), 60)
        [goes] = wait('how it goes is told', lambda: in_thread(going, own), 60)
        assert 'will not answer this' in notice and 'Half of the deck' in goes, (notice, goes)
    now = we(x, 'status', cut['message_id'])['result']
    assert now['asker_told'] is True and 'owed' not in now, now
    # That one was open still: its answer is no later one.
    ends(going, 'The deck is dry')
    [last] = wait('its answer', lambda: in_thread(going, ASKED), 60)
    assert 'The deck is dry' in last and 'later answer' not in last, last
    # Signed is not yet recorded: a Gateway that ends between the two says that its delivery is not confirmed.
    wait('its receipt is kept', lambda: we(x, 'status', going['message_id'])['phase'] == 'delivered', 60)
    x.restart_gateway()
    time.sleep(4)
    counts = [len(in_thread(e, by)) for e in (event, cut, going) for by in (ASKED, own)]
    assert counts == [2, 0, 0, 1, 1, 1] and len(x.shown('The paint dried')) == 1, counts
    report('X7 what comes after the first word, or while a host refuses or is away, reaches whoever asked over /we once',
           later=2, waited_for_a_host=3, withdrawn=1)


def published(x):
    def ask(command, ok=True):
        verb, *rest = command.split(' ', 1)
        body = rest.pop() if verb == 'commit' else None
        p = subprocess.run([x.j.binary, '--control', str(x.j.config), 'matrix', 'publication', verb, *' '.join(rest).split()],
                           input=body, capture_output=True, text=True, timeout=40)
        assert (p.returncode == 0) == ok, (command[:40], p.stdout, p.stderr)
        return json.loads(p.stdout)['result'] if ok else p.stdout + p.stderr

    def kept(db):
        with contextlib.closing(sqlite3.connect(f'file:{db}?mode=ro', uri=True)) as c:
            return {r for r, in c.execute('SELECT publication_id FROM conversation_matrix_publications')}
    old, new = x.j.root / 'state.sqlite', x.root / 'entry' / 'publications.sqlite'
    # Without the setting the Gateway's own store goes on serving them.
    before = [publication.request(n, count=2, obligation=b'before') for n in range(2)]
    first = ask('commit ' + publication.canonical(before[0]))
    descriptor = ask('status')
    publication.verify(first, descriptor, before[0])
    text = x.j.config.read_text()
    x.j.config.write_text(text.replace('[interaction]\n', '[interaction]\nmatrix_publication_socket = ' + json.dumps(x.own['publication_socket']) + '\n', 1))
    x.restart_gateway()
    after = publication.request(obligation=b'after')
    receipt = ask('commit ' + publication.canonical(after))
    assert ask('status') == descriptor
    publication.verify(receipt, descriptor, after)
    assert ask('commit ' + publication.canonical(after)) == receipt == ask('inspect ' + after['publication_id'])
    # What the Gateway began, it finishes: the part that lacked goes there.
    assert ask('inspect ' + before[0]['publication_id']) == first
    publication.verify(ask('commit ' + publication.canonical(before[1])), descriptor, before[1])
    assert kept(old) == {r['publication_id'] for r in before} and kept(new) == {after['publication_id']}, (kept(old), kept(new))
    ask('confirm ' + after['publication_id'] + ' ' + receipt['request_sha256'])
    # The entry does not answer: nothing is committed in its place.
    x.proc.terminate()
    x.proc.wait(30)
    late = publication.request(obligation=b'late')
    refused = ask('commit ' + publication.canonical(late), ok=False)
    assert late['publication_id'] not in kept(old) | kept(new), refused
    report('X6 the Matrix body publishes through the Gateway, and the entry that serves the general commits and signs it', entry=1, gateway=2)


if __name__ == '__main__':
    main()
