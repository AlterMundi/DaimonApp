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
X3. one disposition for each original: a reply is sent once however often it
    is asked, another text is refused, `no_reply` sends nothing, and neither
    is pending afterwards.
X4. a request goes to a member of the tribe as it is now: with the exact words
    the person wrote to the general, once; its answer comes back under that
    request and is given to the general once. To one who left, or with words
    the person did not write or only forwarded, nothing is sent.

usage: j_matrix.py <daimon-test-entry> <daimon-reference-adapter>
"""
import datetime
import hashlib
import json
import pathlib
import sys
import time
import uuid

import j_integradora_bridge as bridge
from j_integradora_bridge import mcp, wait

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
MEMBERS = 'daimon-gateway.matrix-members/v1'
OWN = {'being_ref': 'dm:being:v1:' + 'A' * 43, 'embodiment_id': 'embodiment:source'}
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


def main():
    x = Rig()
    try:
        first, second = inbox(x)
        batch(x, first)
        disposed(x, first, second)
        requested(x)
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


def requested(x):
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


if __name__ == '__main__':
    main()
