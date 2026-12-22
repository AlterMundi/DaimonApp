#!/usr/bin/env python3
"""The closing act of a move (SabioFable's ruling on #1883): what is still
pending in the old store for the conversation that moves is closed, not
processed, so the conversation moves with nothing pending. It needs no
working old engine: it writes the old store directly, in one transaction.

  continuity_close.py close  STORE PENDING.json RECORD.json FLAG_STORE [--dry-run]
  continuity_close.py reopen STORE RECORD.json FLAG_STORE [--dry-run]

PENDING.json is `daimon-continuity-bridge pending M1.json.gz` of an export of
this store: the rows the import calls pending, each with its state, its
session, the conversation's chat and thread and the SHA-256 of its exported
document.

What it closes. Only original instructions (`interaction_instructions`)
kept unsent or queued, never exposed: the old engine's own terminal form
for them is the owner's retirement (`input retire-unsent`,
src/store/original_delivery.rs): phase `cancelled` with an
`owner_retirement` receipt, which every delivery, recovery and late-packet
path of the old Gateway already leaves alone and which its deserializer
(src/interaction.rs `Instruction`) reads. The act writes exactly that, with
the receipt `{reason, kind: "closed_by_move", act, previous_phase,
retired_at}`. Anything else pending (another table, a turn still queued or
running) is refused by name: the old engine finishes it, or the move waits.

Exactly the same row. Inside the transaction each row must still be in the
state the export saw, in the same session, of this conversation's chat and
thread, with the same document (SHA-256), and never exposed (no native turn
or receipt, no exposure evidence, no running turn, not the target of a
session request still requested). An original the old engine packed into a
late packet (`late_context`, delivered as late context) is closed only
together with that packet's instruction, of the same session, in the same
act: the packet was never sent, so neither was the original. One row that is not: the whole act is
refused ("export again").

The act. Each act has an id (uuid4), written in every row it closes and in
RECORD.json (mode 0600, never overwritten), with each row's previous phase
and document in full and the SHA-256 of what the act wrote.

`reopen` undoes exactly that act on exactly that store: only rows that still
carry its id and the document it wrote (by SHA-256) are put back as they
were; any other row is left alone (a later act, or a row the old engine
changed since, is never touched).

A late packet and the originals packed into it are one linked set (the
record names it per row): every row is checked before any is written, and a
set is reopened whole or left whole, with the reason, never split (an
original put back while its packet stays closed would be retried by
neither). The late packet's row must list the original among its
originals, and the pending list's key must be its own chat and thread.

Lock order, the same in `close` and `reopen`: the flag store's write lock
(`BEGIN IMMEDIATE`) first, held from reading the owner until the old store
commits or rolls back; then the old store's (`BEGIN IMMEDIATE`). The old
Gateway never holds both (its old-store transactions are inside `Store`
methods, which never open the flag store; its flag transactions are in
src/engine_flag.rs), and the new core never writes the old store, so no
writer takes them the other way round. Under the flag lock:
- `close` needs the old engine to own the conversation and a handover in
  progress at `at_rest` or `writer_yielded` (the old engine no longer takes
  the topic; the base export comes after the act);
- `reopen` needs the old engine to own it and no handover in progress (the
  handover was aborted, or never begun), so no flip can follow without a new
  export, whose pending list would show the reopened rows again.

`--dry-run` takes the same locks, lists what it would do and writes nothing.
"""
import hashlib
import json
import os
import sqlite3
import sys
import time
import uuid

REASON = 'closed by the move, not processed'
KIND = 'closed_by_move'
CLOSABLE = {'interaction_instructions': ('id', 'phase')}
UNSENT = ('retained_unsent', 'queued')
# Bindings or bookkeeping, never evidence the native session saw the original
# (src/store/original_delivery.rs RETIRE_NEUTRAL_FIELDS).
NEUTRAL = ('native_thread',)
CLOSE_STEPS = ('at_rest', 'writer_yielded')


class Refused(Exception):
    pass


def sha(text):
    return hashlib.sha256(text.encode()).hexdigest()


def fail(message):
    print(json.dumps({'ok': False, 'error': message}, ensure_ascii=False))
    sys.exit(1)


def connect(path):
    conn = sqlite3.connect(path, timeout=30, isolation_level=None)
    conn.execute('PRAGMA busy_timeout=30000')
    return conn


def write_record(path, record):
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, 'w') as f:
        json.dump(record, f, indent=1, ensure_ascii=False)
        f.write('\n')


def flag_state(flag, key):
    """Owner engine and the handover in progress, read under the flag lock."""
    owner = flag.execute('SELECT engine FROM owners WHERE conversation=?', (key,)).fetchone()
    handover = flag.execute('SELECT id, step, lease_until FROM handovers WHERE conversation=?', (key,)).fetchone()
    now = int(time.time() * 1000)
    if handover and handover[2] < now:
        handover = None   # a lease that ran out is an aborted handover
    return (owner[0] if owner else 'old'), handover


def exposure(doc):
    for k, v in doc.items():
        if (k.startswith('native_') or k.startswith('console_')) and k not in NEUTRAL and v not in (None, False):
            return k
    certainty = (doc.get('gateway_failure') or {}).get('certainty')
    if certainty not in (None, 'not_submitted'):
        return f'gateway_failure.certainty={certainty}'
    return None


def late_packet(conn, key, doc, session, closing):
    """An original the old engine packed into a late packet is exposed only as
    far as its packet: accepted when the packet's instruction is closed by the
    same act (so it was never sent either); anything else refuses."""
    late = doc.get('late_context')
    if late in (None, False):
        return
    if not isinstance(late, dict) or late.get('state') != 'delivered_as_late_context':
        raise Refused(f'{key}: carries exposure evidence (late_context {late!r:.80})')
    packet = conn.execute('SELECT session_id, originals FROM late_original_packets WHERE id=? AND instruction=?',
                          (late.get('packet'), late.get('instruction'))).fetchone()
    if packet is None or packet[0] != session:
        raise Refused(f'{key}: its late packet {late.get("packet")} is not of this session')
    try:
        originals = json.loads(packet[1] or 'null')
    except ValueError:
        originals = None
    if not isinstance(originals, list) or key not in originals:
        raise Refused(f'{key}: its late packet {late.get("packet")} does not list it among its originals')
    if late.get('instruction') not in closing:
        raise Refused(f'{key}: packed into the late packet {late.get("packet")}, whose instruction '
                      f'{late.get("instruction")} is not closed by this act: export again, or the move waits')


def check_row(conn, item, chat, thread, closing):
    key = item['key']
    row = conn.execute(
        'SELECT i.phase, i.doc, i.session_id, i.input_id, s.chat_id, s.thread_id '
        'FROM interaction_instructions i LEFT JOIN sessions s ON s.id=i.session_id WHERE i.id=?', (key,)).fetchone()
    if row is None:
        raise Refused(f'{key}: not in the store')
    phase, doc_text, session, input_id, row_chat, row_thread = row
    if phase != item.get('state'):
        raise Refused(f'{key}: {phase!r} now, {item.get("state")!r} in the export: export again')
    if phase not in UNSENT:
        raise Refused(f'{key}: {phase!r} is not kept unsent or queued')
    if session != item.get('session'):
        raise Refused(f'{key}: session {session} now, {item.get("session")} in the export: export again')
    if (row_chat, row_thread) != (chat, thread):
        raise Refused(f'{key}: of {row_chat}:{row_thread}, not of this conversation {chat}:{thread}')
    if sha(doc_text) != item.get('doc_sha256'):
        raise Refused(f'{key}: its document changed since the export: export again')
    doc = json.loads(doc_text)
    if doc.get('owner_retirement'):
        raise Refused(f'{key}: already carries a retirement receipt')
    if doc.get('native_turn') is not None:
        raise Refused(f'{key}: has a native turn; it was exposed')
    evidence = exposure(doc)
    if evidence:
        raise Refused(f'{key}: carries exposure evidence ({evidence})')
    late_packet(conn, key, doc, session, closing)
    local = doc.get('local_turn')
    if phase == 'queued' and local is not None:
        raise Refused(f'{key}: queued with an execution ({local})')
    if local is not None and conn.execute(
            "SELECT 1 FROM turns WHERE id=? AND status IN ('queued','running','observing')", (local,)).fetchone():
        raise Refused(f'{key}: its turn {local} is still running')
    update = conn.execute('SELECT update_id FROM interaction_sources WHERE id=?', (input_id,)).fetchone()
    if update and update[0] is not None and conn.execute(
            'SELECT 1 FROM native_input_receipts WHERE update_id=?', (update[0],)).fetchone():
        raise Refused(f'{key}: has a native input receipt')
    asked = conn.execute(
        "SELECT id, caller_chat, caller_topic FROM interaction_session_requests "
        "WHERE target_instruction=? AND phase='requested'", (key,)).fetchone()
    if asked:
        raise Refused(f'{key}: the target of session request {asked[0]} from {asked[1]}:{asked[2]}, still requested: '
                      'withdraw it first')
    return phase, doc_text, doc


def close(store, pending_path, record_path, flag_path, dry):
    pending = json.load(open(pending_path))
    key = pending.get('key')
    chat, thread = pending.get('chat'), pending.get('thread')
    items = pending.get('pending') or []
    if not key or chat is None or thread is None:
        fail('the pending list names no conversation (key, chat, thread): take it from a fresh export')
    if key != f'{chat}:{thread}':
        fail(f'the pending list names the conversation {key} but the chat and thread {chat}:{thread}: '
             'take it from a fresh export')
    if os.path.exists(record_path) and not dry:
        fail(f'{record_path} exists: a closing act is recorded there already')
    for item in items:
        if item.get('table') not in CLOSABLE or item.get('column') != CLOSABLE[item['table']][1]:
            what = item.get('table') if item.get('table') != 'turns' else f'turn {item.get("key")} ({item.get("state")})'
            fail(f'not closed by this act: {what} {item.get("key")}: the old engine finishes it, or the move waits')
    act = str(uuid.uuid4())
    at = time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime())
    flag, conn = connect(flag_path), connect(store)
    rows = []
    flag.execute('BEGIN IMMEDIATE')
    try:
        engine, handover = flag_state(flag, key)
        if engine != 'old':
            fail(f'the {engine} engine owns {key}: nothing is closed')
        if not handover or handover[1] not in CLOSE_STEPS:
            fail(f'{key}: no handover at {" or ".join(CLOSE_STEPS)} (found {handover[1] if handover else "none"}): '
                 'begin, at-rest and writer first; close before the base export')
        conn.execute('BEGIN IMMEDIATE')
        try:
            closing = {item['key'] for item in items}
            for item in items:
                phase, before, doc = check_row(conn, item, chat, thread, closing)
                receipt = {'reason': REASON, 'kind': KIND, 'act': act, 'previous_phase': phase, 'retired_at': at}
                doc['phase'] = 'cancelled'
                doc['owner_retirement'] = receipt
                after = json.dumps(doc, ensure_ascii=False, separators=(',', ':'))
                late = doc.get('late_context') if isinstance(doc.get('late_context'), dict) else {}
                rows.append({'table': 'interaction_instructions', 'key': item['key'], 'previous': phase,
                             'previous_doc': before, 'closed_doc_sha256': sha(after),
                             'packet_of': late.get('instruction'),
                             'original': item.get('original'), 'label': item.get('label'), 'line': item.get('line')})
                if not dry:
                    changed = conn.execute(
                        "UPDATE interaction_instructions SET phase='cancelled', doc=? WHERE id=? AND phase=? AND doc=?",
                        (after, item['key'], phase, before)).rowcount
                    if changed != 1:
                        raise Refused(f'{item["key"]}: changed while it was being closed')
            for r in rows:   # a late packet and its originals: one linked set, reopened whole or not at all
                r['linked'] = sorted({r['key']} | {o['key'] for o in rows
                                                   if o['packet_of'] in (r['key'], r['packet_of']) and o['packet_of']}
                                     | ({r['packet_of']} if r['packet_of'] else set()))
            record = {'act': act, 'key': key, 'store': os.path.realpath(store), 'reason': REASON, 'at': at,
                      'handover': handover[0], 'rows': rows}
            if dry:
                conn.execute('ROLLBACK')
            else:
                write_record(record_path, record)
                conn.execute('COMMIT')
        except BaseException:
            if conn.in_transaction:
                conn.execute('ROLLBACK')
            raise
    except Refused as e:
        fail(f'nothing closed: {e}')
    finally:
        if flag.in_transaction:
            flag.execute('ROLLBACK')
    shown = [{k: r[k] for k in ('table', 'key', 'previous', 'original', 'label', 'line')} for r in rows]
    print(json.dumps({'ok': True, 'dry_run': dry, 'act': act if not dry else None, 'closed': len(rows), 'rows': shown},
                     ensure_ascii=False, indent=1))


def reopen(store, record_path, flag_path, dry):
    record = json.load(open(record_path))
    if os.path.realpath(store) != record.get('store'):
        fail(f'this act ({record.get("act")}) closed rows of {record.get("store")}, not of {os.path.realpath(store)}')
    act, key = record['act'], record['key']
    flag, conn = connect(flag_path), connect(store)
    reopened, left = [], []
    flag.execute('BEGIN IMMEDIATE')
    try:
        engine, handover = flag_state(flag, key)
        if engine != 'old':
            fail(f'the {engine} engine owns the conversation (after the flip): nothing is reopened')
        if handover:
            fail(f'a handover of {key} is in progress ({handover[1]}): abort it first; nothing is reopened')
        conn.execute('BEGIN IMMEDIATE')
        try:
            # Check every row, then every linked set whole, before writing any.
            rows = {row['key']: row for row in record['rows']}
            why = {}
            current = {}
            for k, row in rows.items():
                if row['table'] not in CLOSABLE:
                    fail(f"the closing act does not reopen rows of {row['table']!r}")
                now = conn.execute('SELECT phase, doc FROM interaction_instructions WHERE id=?', (k,)).fetchone()
                current[k] = now
                if not now:
                    why[k] = 'no longer in the store'
                elif now[0] != 'cancelled' or (json.loads(now[1]).get('owner_retirement') or {}).get('act') != act:
                    why[k] = f'no longer closed by this act (now {now[0]})'
                elif sha(now[1]) != row['closed_doc_sha256']:
                    why[k] = 'changed since this act closed it'
            for k, row in rows.items():
                if k in why:
                    continue
                broken = [o for o in row.get('linked', [k]) if o != k and (o not in rows or o in why)]
                if broken:
                    why[k] = ('kept closed with its linked set (a late packet and its originals): '
                              + ', '.join(f'{o} {why.get(o, "not in this act")}' for o in broken))
            for k, row in rows.items():
                if k in why:
                    left.append(k)
                    continue
                reopened.append(k)
                if not dry:
                    changed = conn.execute('UPDATE interaction_instructions SET phase=?, doc=? WHERE id=? AND doc=?',
                                           (row['previous'], row['previous_doc'], k, current[k][1])).rowcount
                    if changed != 1:
                        raise Refused(f'{k}: changed while it was being reopened')
            conn.execute('ROLLBACK' if dry else 'COMMIT')
        except BaseException:
            if conn.in_transaction:
                conn.execute('ROLLBACK')
            raise
    except Refused as e:
        fail(f'nothing reopened: {e}')
    finally:
        if flag.in_transaction:
            flag.execute('ROLLBACK')
    print(json.dumps({'ok': True, 'dry_run': dry, 'act': act, 'reopened': len(reopened), 'rows': reopened,
                      'left_alone': left, 'why': {k: why[k] for k in left}}, ensure_ascii=False, indent=1))


def main(argv):
    dry = '--dry-run' in argv
    args = [a for a in argv if a != '--dry-run']
    if len(args) == 5 and args[0] == 'close':
        close(args[1], args[2], args[3], args[4], dry)
    elif len(args) == 4 and args[0] == 'reopen':
        reopen(args[1], args[2], args[3], dry)
    else:
        print(__doc__, file=sys.stderr)
        sys.exit(2)


if __name__ == '__main__':
    main(sys.argv[1:])
