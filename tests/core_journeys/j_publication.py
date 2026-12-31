#!/usr/bin/env python3
"""Signed conversation publications to the tribe from the new core (#1829),
through the production entry's owner socket, as the Matrix body's
`ConversationJournalTransport` speaks to the Gateway's control socket: one
JSON line `{"command": "matrix publication ...", "nonce": ...}`, one answer
`{"ok": ..., "result" | "error": ...}`.

Fixture: daimon-entry with the reference adapter behind the relay and a fake
Bot API (j_files.Rig), `matrix_publication` with the Matrix verifier's
fixture resource (tests/fixtures/matrix-publication-v1.json, seed 0x70 x 32)
and `publication_socket`.

P1. the descriptor is the fixture's (same surface, audience and receipt key
    as the old engine's code gives for that custody); a commit returns a
    receipt signed over its canonical body, bound to the request's digest
    and text; a repeat and an inspection return the same receipt; the host's
    acknowledgment is taken once and repeats safely; the page lists it.
P2. a Stop pauses new publications while a repeat still gets its receipt;
    after /resume a new one is committed.
P3. a restart keeps the journal: the receipt is inspected unchanged, and a
    conflicting request under its id is refused.
P4. only `matrix publication` commands, only from this user: anything else
    is refused, and the socket is 0600.
P5. a durable publication hold (#1829 rollback, review of #1862), placed
    with the entry stopped: `rollback-check` names it; this release refuses
    a fresh part under it and still serves a repeat; with
    DAIMON_PREVIOUS_ENTRY (an entry built from an earlier release, which
    knows nothing of the hold) the journal itself refuses the fresh part and
    adds no row. Released at rest, the check passes and the earlier entry
    commits again.
P6. an entry whose journal cannot be read yet refuses a new publication and
    keeps nothing of it; once it is read, the same request is committed.

usage: j_publication.py <daimon-entry> <daimon-reference-adapter>
(daimon-engine-flag is taken from beside daimon-entry)
"""
import base64
import hashlib
import json
import os
import pathlib
import socket
import sqlite3
import stat
import subprocess
import uuid

from harness import run
from j_files import BIN, Rig, wait

ROOT = pathlib.Path(__file__).resolve().parents[2]
FIXTURE = json.loads((ROOT / 'tests' / 'fixtures' / 'matrix-publication-v1.json').read_text())
RESOURCE = FIXTURE['policy']['publication']


def canonical(value):
    return json.dumps(value, sort_keys=True, ensure_ascii=False, separators=(',', ':'))


def setup(root):
    key = root / 'publication.key'
    key.write_bytes(b'p' * 32)
    key.chmod(0o600)
    (root / 'owner').mkdir(mode=0o700, exist_ok=True)
    return {'surface_ref': RESOURCE['surface_ref'], 'audience': RESOURCE['audience'],
            'signing_key_file': str(key)}


def rig():
    return Rig(matrix_publication=setup, publication_socket=lambda root: str(root / 'owner' / 'publication.sock'))


def exchange(x, command):
    path = x.root / 'owner' / 'publication.sock'
    wait('the owner socket', path.exists)
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as s:
        s.settimeout(10)
        s.connect(str(path))
        s.sendall(canonical({'command': command, 'nonce': str(uuid.uuid4())}).encode() + b'\n')
        raw = b''
        while not raw.endswith(b'\n'):
            chunk = s.recv(65536)
            assert chunk, raw
            raw += chunk
    return json.loads(raw)


def ok(x, command):
    answer = exchange(x, command)
    assert answer.get('ok') is True, answer
    return answer['result']


def request(index=0, text=None, count=1, obligation=b'native obligation', later=0):
    binding = hashlib.sha256(obligation).hexdigest()
    not_after = 4102444800000 + later
    return {'schema': 'dm.visibility.publication/v1',
            'publication_id': str(uuid.uuid5(uuid.NAMESPACE_URL, f'dm:visibility:{binding}:{not_after}:{index}')),
            'binding_sha256': binding, 'not_after_ms': not_after, 'surface_ref': RESOURCE['surface_ref'],
            'audience': RESOURCE['audience'], 'part_index': index, 'part_count': count,
            'text': text or f'Daimon Matrix visibility · part {index + 1}/{count}\nAn exchange, attributed 😀'}


def pad(text):
    return text + '=' * (-len(text) % 4)


def verify(receipt, descriptor, sent):
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PublicKey
    body = {k: v for k, v in receipt.items() if k != 'signature'}
    key = Ed25519PublicKey.from_public_bytes(base64.urlsafe_b64decode(pad(descriptor['receipt_key'])))
    key.verify(base64.urlsafe_b64decode(pad(receipt['signature'])), canonical(body).encode())
    assert body['schema'] == 'dm.visibility.publication-receipt/v1' and body['durable'] is True, body
    assert body['request_sha256'] == hashlib.sha256(canonical(sent).encode()).hexdigest(), body
    assert body['text_sha256'] == hashlib.sha256(sent['text'].encode()).hexdigest(), body
    assert (body['surface_ref'], body['audience'], body['publication_id']) == (
        sent['surface_ref'], sent['audience'], sent['publication_id']), body


def serving(x):
    """The entry answers a message. It listens on the socket, and says that it is
    ready, before it knows that its journal holds no Stop; until then it refuses
    new publications, and answers nobody (P6)."""
    word = f'Served {x.n + 1}'
    x.say(f'Hello [fixture:reply={word}]')
    wait('an answer', lambda: x.texts(word))
    wait('its receipt', lambda: all(d['state']['state'] == 'published' for d in x.observe()['deliveries']))


def committed():
    with rig() as x:
        serving(x)
        descriptor = ok(x, 'matrix publication status')
        assert descriptor == RESOURCE, descriptor
        assert ok(x, 'matrix publication completion-status')['requires'] == 'pinned-unacknowledged-multipart'
        sent = request()
        receipt = ok(x, 'matrix publication commit ' + canonical(sent))
        verify(receipt, descriptor, sent)
        assert ok(x, 'matrix publication commit ' + canonical(sent)) == receipt
        assert ok(x, 'matrix publication inspect ' + sent['publication_id']) == receipt
        confirm = f"matrix publication confirm {sent['publication_id']} {receipt['request_sha256']}"
        assert ok(x, confirm)['publication_acknowledged'] is True
        assert ok(x, confirm)['publication_acknowledged'] is True
        page = ok(x, 'matrix publication list 0')
        assert [i['publication_id'] for i in page['items']] == [sent['publication_id']], page
        assert page['items'][0]['current'] is True and page['more'] is False, page
        # The fixture request of the Matrix verifier is accepted as it is.
        fixture = ok(x, 'matrix publication commit ' + canonical(FIXTURE['request']))
        assert fixture['request_sha256'] == FIXTURE['receipt']['request_sha256'], fixture
        verify(fixture, descriptor, FIXTURE['request'])


def paused():
    with rig() as x:
        serving(x)
        first = request()
        receipt = ok(x, 'matrix publication commit ' + canonical(first))
        x.say('/stop', control={'command': '/stop', 'args': ''})
        wait('the stop', lambda: any(c['stopped'] for c in x.observe()['conversations']))
        assert ok(x, 'matrix publication commit ' + canonical(first)) == receipt
        refused = exchange(x, 'matrix publication commit ' + canonical(request(obligation=b'after the stop')))
        assert refused['ok'] is False and 'paused' in refused['error'], refused
        x.say('/resume', control={'command': '/resume', 'args': ''})
        wait('the resume', lambda: not any(c['stopped'] for c in x.observe()['conversations']))
        later = request(obligation=b'after the resume')
        verify(ok(x, 'matrix publication commit ' + canonical(later)), RESOURCE, later)


def restarted():
    with rig() as x:
        serving(x)
        sent = request()
        receipt = ok(x, 'matrix publication commit ' + canonical(sent))
        x.restart()
        assert ok(x, 'matrix publication inspect ' + sent['publication_id']) == receipt
        serving(x)
        conflict = exchange(x, 'matrix publication commit ' + canonical({**sent, 'text': 'Other words'}))
        assert conflict['ok'] is False and conflict['error'].startswith('Existing publication belongs to another'), conflict
        assert len(ok(x, 'matrix publication list 0')['items']) == 1


def owner_only():
    with rig() as x:
        path = x.root / 'owner' / 'publication.sock'
        wait('the owner socket', path.exists)
        mode = os.stat(path).st_mode
        assert stat.S_ISSOCK(mode) and mode & 0o077 == 0, oct(mode)
        for command in ['stop all', 'matrix owner publication status', 'matrix publication publish everything',
                        'matrix publication inspect not-a-uuid']:
            answer = exchange(x, command)
            assert answer['ok'] is False and answer['error'], (command, answer)
        assert x.observe()['conversations'][0]['stopped'] is False


def held_across_releases():
    def cli(*args):
        p = subprocess.run([str(BIN / 'daimon-entry'), *args], capture_output=True, text=True, timeout=60)
        return p.returncode, json.loads(p.stdout) if p.stdout.strip() else p.stderr

    def rows(x):
        with sqlite3.connect(f"file:{x.root / 'entry' / 'publications.sqlite'}?mode=ro", uri=True) as db:
            return db.execute('SELECT count(*) FROM conversation_matrix_publications').fetchone()[0]

    def stopped(x):
        x.entry.kill()
        x.entry.wait(10)

    previous = os.environ.get('DAIMON_PREVIOUS_ENTRY')
    with rig() as x:
        config = str(x.root / 'entry.json')
        serving(x)
        first = request()
        receipt = ok(x, 'matrix publication commit ' + canonical(first))
        stopped(x)
        code, placed = cli('publication-hold', config, 'acquire', 'cutover-1829:p5')
        assert code == 0 and placed['hold']['mode'] == 'closed', placed
        code, got = cli('rollback-check', config)
        assert code == 1 and any('publication hold cutover-1829:p5' in b for b in got['blockers']), got
        fresh = request(obligation=b'under the hold')
        for program in [previous, None] if previous else [None]:
            x.start(program)
            serving(x)
            refused = exchange(x, 'matrix publication commit ' + canonical(fresh))
            assert refused['ok'] is False and 'publication hold' in refused['error'], (program, refused)
            assert ok(x, 'matrix publication commit ' + canonical(first)) == receipt, program
            assert ok(x, 'matrix publication inspect ' + first['publication_id']) == receipt, program
            assert rows(x) == 1, program
            stopped(x)
        assert cli('publication-hold', config, 'release', 'cutover-1829:other')[0] != 0
        code, lifted = cli('publication-hold', config, 'release', 'cutover-1829:p5')
        assert code == 0 and lifted['hold'] is None, lifted
        code, got = cli('rollback-check', config)
        assert code == 0, got
        x.start(previous)
        serving(x)
        verify(ok(x, 'matrix publication commit ' + canonical(fresh)), RESOURCE, fresh)
        assert rows(x) == 2


def before_the_journal_is_read():
    def journal(sql):
        with sqlite3.connect(x.root / 'flag.sqlite', timeout=20) as db:
            db.execute(sql)

    with rig() as x:
        serving(x)
        x.entry.kill()
        x.entry.wait(10)
        # The entry cannot take what waits in its journal, as at a slow start.
        journal('CREATE TRIGGER held BEFORE UPDATE ON journal'
                " BEGIN SELECT RAISE(ABORT, 'held for the test'); END")
        x.say('Hello [fixture:reply=Late]')
        x.start()
        sent = request()
        refused = exchange(x, 'matrix publication commit ' + canonical(sent))
        assert refused['ok'] is False and 'a Stop the journal held at start' in refused['error'], refused
        assert ok(x, 'matrix publication list 0')['items'] == [] and not x.texts('Late')
        journal('DROP TRIGGER held')
        wait('the answer', lambda: x.texts('Late'))
        verify(ok(x, 'matrix publication commit ' + canonical(sent)), RESOURCE, sent)


if __name__ == '__main__':
    run([('P1 a commit is signed, repeated, inspected, acknowledged and listed', committed),
         ('P2 a Stop pauses new publications, not repeats', paused),
         ('P3 a restart keeps the journal; a conflict is refused', restarted),
         ('P4 only publication commands, only from this user', owner_only),
         ('P5 a publication hold holds across releases until its cutover releases it', held_across_releases),
         ('P6 nothing new is published before the journal is read', before_the_journal_is_read)])
