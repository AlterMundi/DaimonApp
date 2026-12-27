#!/usr/bin/env python3
"""The closing act of a move (SabioFable's ruling on #1883): what is still
pending in the old store for the conversation that moves is closed, not
processed, so the conversation moves with nothing pending. It needs no
working old engine: it writes the old store directly, in one transaction.

  continuity_close.py close  STORE PENDING.json RECORD.json FLAG_STORE [--dry-run]
  continuity_close.py reopen STORE RECORD.json FLAG_STORE [--dry-run]
  continuity_close.py check  STORE PENDING.json FLAG_STORE

`close --crossing` and `check` are of a Topic that moves by itself (below).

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

A Topic that moves by itself (SabioFable's ruling of 2026-12-24, which corrects
#1883: nobody closes anything by hand). `--crossing` closes more, by the state
the old engine kept of each one:
- never started and nobody waits for it: closed, as above. Also a message of a
  person that a Stop held (`incoming_updates` `stop_held` becomes `closed_by_move`),
  a step of a workflow that ended or is past its date, and what was moved to another Topic before;
- never started and somebody waits for it (a session request still open, of the
  current admission epoch, whose asker was not told that it ended): it crosses.
  Its row is terminal here and says so (`moved`: `{act, at, as: "asked"}`); after
  the flip the Gateway hands it to the new engine under its own obligation. One that
  the conversation had asked of itself is written the same way and does not cross:
  the Gateway tells it, with the ones that were cut, that it never started;
- a delivery of the Gateway to the conversation (`general_deliveries`) that no native
  session ever had: its own notices (OWN_NOTICES) and the return of a session, whose
  text the daimon reads as old (`left_behind` of the bridge), are closed. One of any
  other kind may carry words of a person: it is never only closed, it `travels`: the
  person reads its beginning, the daimon all of it. Its phase is terminal here, and
  `settlement` says which act wrote it; `deliveries` counts them by kind;
- what somebody wrote or said in DaimonApp (`conversation_inputs`) and never reached a
  session `travels` the same way;
- it started and nobody knows how it ended (it carries exposure evidence, or its
  request is open with no result): it is not repeated. `moved.as` is `cut`, and
  the Gateway tells its asker. One kept unsent is `uncertain` from here on.
A step of a workflow that still runs refuses the act: somebody waits for it, and
it has no way across. `check` says what `--crossing` would do of a Topic at any
time, by counts, and writes nothing; it needs no handover.

`--dry-run` takes the same locks, lists what it would do and writes nothing.
"""
import collections
import datetime
import hashlib
import json
import os
import pathlib
import sqlite3
import sys
import time
import uuid

REASON = 'closed by the move, not processed'
KIND = 'closed_by_move'
CLOSABLE = {'interaction_instructions': ('id', 'phase')}
WORKFLOW_ENDED = ('completed', 'superseded', 'withdrawn')
# What the Gateway writes by itself, of no person (src/store/general_deliveries.rs `kind`). Its cause is watched where it is, and offered again.
OWN_NOTICES = ('heartbeat_attention', 'topic_failure_alert', 'standing_identity_alert')
NEVER_BEGUN = {'incoming_updates': ('stop_held',), **dict.fromkeys(('general_deliveries', 'conversation_inputs'), ('retained', 'retained_unsent'))}  # what only `--crossing` closes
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


def connect(path, reads=False):
    conn = sqlite3.connect(f'{pathlib.Path(path).resolve().as_uri()}?mode=ro' if reads else path, uri=reads, timeout=30, isolation_level=None)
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


def waited(conn, flag, key):
    """The open request that asked for this instruction, while its asker waits: (id, whether it was told that it ended)."""
    row = conn.execute("SELECT id, doc, human_id FROM interaction_session_requests WHERE target_instruction=? AND phase='requested'", (key,)).fetchone()
    if row is None:
        return None
    epoch = conn.execute('SELECT value FROM bot_state WHERE key=?', (f'stop_admission_epoch:{row[2]}',)).fetchone()
    if json.loads(row[1]).get('epoch') != (epoch[0] if epoch else 'initial'):
        return None   # a Stop of the person after it withdrew it
    ended = flag.execute("SELECT 1 FROM obligation_events WHERE obligation=? AND kind<>'progress'", (row[0],)).fetchone()
    gone = flag.execute("SELECT 1 FROM obligations WHERE id=? AND state='withdrawn'", (row[0],)).fetchone()
    return None if gone or ended else row[0]


def workflow(conn, input_id):
    """The workflow that has this input as a step, as it stands, and whether it still runs.
    One past its date never gives a step again (`live_on`, src/store/workflows.rs): the old
    engine shows it as `retired`, but its row stays `active` and no tool can end it."""
    row = conn.execute('SELECT doc FROM interaction_session_authors WHERE input_id=?', (input_id,)).fetchone()
    author = json.loads(row[0]) if row else {}
    if author.get('kind') != 'workflow_step':
        return None, False
    found = conn.execute('SELECT phase, doc FROM interaction_workflows WHERE id=?', (author.get('workflow'),)).fetchone()
    if not found:
        return {'id': author.get('workflow'), 'phase': None, 'expires_at': None}, True
    expires = (json.loads(found[1]).get('plan') or {}).get('expires_at')
    runs = found[0] not in WORKFLOW_ENDED and not (found[0] == 'active' and past(expires))
    return {'id': author.get('workflow'), 'phase': found[0], 'expires_at': expires}, runs


def past(when):
    """A date that cannot be read, or has no zone, is not past: the act refuses instead of guessing."""
    try:
        return datetime.datetime.fromisoformat(when) <= datetime.datetime.now(datetime.timezone.utc)
    except (TypeError, ValueError):
        return False


def check_held(conn, item, chat, thread):
    """A message of a person that a Stop held: no turn took it."""
    row = conn.execute('SELECT status, payload_json, turn_id FROM incoming_updates WHERE update_id=?', (item['key'],)).fetchone()
    if row is None or row[0] != 'stop_held' or item.get('state') != 'stop_held':
        raise Refused(f'update {item["key"]}: {row and row[0]!r} now, {item.get("state")!r} in the export')
    message = json.loads(row[1]).get('message') or {}
    if ((message.get('chat') or {}).get('id'), message.get('message_thread_id')) != (chat, thread):
        raise Refused(f'update {item["key"]}: not of this conversation {chat}:{thread}')
    if row[2] is not None:
        raise Refused(f'update {item["key"]}: the turn {row[2]} took it')


def check_delivery(conn, item, chat, thread):
    """A delivery of the Gateway that no native session ever had: (kind, phase, settlement before)."""
    key = item['key']
    row = conn.execute('SELECT d.phase, d.kind, d.body, d.native_session, d.settlement, d.session_id, s.chat_id, s.thread_id, t.status FROM general_deliveries d '
                       'LEFT JOIN sessions s ON s.id=d.session_id LEFT JOIN turns t ON t.id=d.local_turn WHERE d.id=?', (key,)).fetchone()
    if row is None:
        raise Refused(f'{key}: not in the store')
    phase, kind, body, native, settlement, session, row_chat, row_thread, turn = row
    if phase != item.get('state') or session != item.get('session') or sha(body) != item.get('doc_sha256'):
        raise Refused(f'{key}: changed since the export: export again')
    if (row_chat, row_thread) != (chat, thread):
        raise Refused(f'{key}: of {row_chat}:{row_thread}, not of this conversation {chat}:{thread}')
    if native is not None or turn in ('queued', 'running', 'observing'):
        raise Refused(f'{key}: a native session may have it (turn {turn})')
    return kind, phase, settlement


def check_input(conn, item, chat, thread):
    """What somebody wrote or said in DaimonApp and no turn took: its phase."""
    key = item['key']
    row = conn.execute('SELECT i.phase, i.doc, i.local_turn, i.session_id, s.chat_id, s.thread_id FROM conversation_inputs i '
                       'LEFT JOIN sessions s ON s.id=i.session_id WHERE i.id=?', (key,)).fetchone()
    if row is None or (row[0], row[3], sha(row[1])) != (item.get('state'), item.get('session'), item.get('doc_sha256')):
        raise Refused(f'{key}: changed since the export: export again')
    if row[4:] != (chat, thread):
        raise Refused(f'{key}: of {row[4]}:{row[5]}, not of this conversation {chat}:{thread}')
    if conn.execute("SELECT 1 FROM turns WHERE id=? AND status IN ('queued','running','observing')", (row[2],)).fetchone():
        raise Refused(f'{key}: its turn {row[2]} is still running')
    return row[0]


def answered(conn, key):
    """Whether a result says that it was done (src/store/session_requests.rs, result_status_on): a partial one, one put off
    and one that only ended leave its asker waiting."""
    for (raw,) in conn.execute('SELECT doc FROM interaction_deliveries WHERE request_id=?', (key,)):
        d = json.loads(raw)
        if d.get('completed') and (not d.get('declared') or key in (d.get('covered') or ())):
            return True
    return False


def unanswered(conn, flag, chat, thread, but):
    """Requests to this conversation that started, or were dropped, not done and nobody told: (instruction, phase, doc)."""
    rows = conn.execute(
        "SELECT i.id, i.phase, i.doc FROM interaction_session_requests r JOIN interaction_instructions i ON i.id=r.target_instruction "
        "JOIN sessions s ON s.id=i.session_id WHERE r.phase='requested' AND s.chat_id=? AND s.thread_id=? "
        "AND i.phase NOT IN ('queued','retained_unsent')",
        (chat, thread)).fetchall()
    return [r for r in rows if r[0] not in but and 'moved' not in json.loads(r[2]) and waited(conn, flag, r[0]) and not answered(conn, r[0])]


def check_row(conn, item, chat, thread, closing, crossing=False):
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
    if evidence and crossing:
        return phase, doc_text, doc, input_id, True
    if evidence:
        raise Refused(f'{key}: carries exposure evidence ({evidence})')
    if not (crossing and isinstance(doc.get('late_context'), dict) and doc['late_context'].get('moved_to')):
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
        if crossing:
            return phase, doc_text, doc, input_id, True
        raise Refused(f'{key}: has a native input receipt')
    asked = conn.execute(
        "SELECT id, caller_chat, caller_topic FROM interaction_session_requests "
        "WHERE target_instruction=? AND phase='requested'", (key,)).fetchone()
    if asked and not crossing:
        raise Refused(f'{key}: the target of session request {asked[0]} from {asked[1]}:{asked[2]}, still requested: '
                      'withdraw it first')
    return phase, doc_text, doc, input_id, False


def write(conn, rows, item, phase, before, doc, after_phase, becomes, dry):
    after = json.dumps(doc, ensure_ascii=False, separators=(',', ':'))
    late = doc.get('late_context') if isinstance(doc.get('late_context'), dict) else {}
    rows.append({'table': 'interaction_instructions', 'key': item['key'], 'previous': phase, 'as': becomes,
                 'previous_doc': before, 'closed_doc_sha256': sha(after), 'closed_phase': after_phase,
                 'packet_of': late.get('instruction'),
                 'original': item.get('original'), 'label': item.get('label'), 'line': item.get('line')})
    if not dry and conn.execute('UPDATE interaction_instructions SET phase=?, doc=? WHERE id=? AND phase=? AND doc=?',
                                (after_phase, after, item['key'], phase, before)).rowcount != 1:
        raise Refused(f'{item["key"]}: changed while it was being closed')


def close(store, pending_path, record_path, flag_path, dry, crossing=False, check=False):
    pending = json.load(open(pending_path))
    key = pending.get('key')
    chat, thread = pending.get('chat'), pending.get('thread')
    items = pending.get('pending') or []
    if not key or chat is None or thread is None:
        fail('the pending list names no conversation (key, chat, thread): take it from a fresh export')
    if key != f'{chat}:{thread}':
        fail(f'the pending list names the conversation {key} but the chat and thread {chat}:{thread}: '
             'take it from a fresh export')
    if not dry and os.path.exists(record_path):
        fail(f'{record_path} exists: a closing act is recorded there already')
    for item in items:
        if crossing and item.get('state') in NEVER_BEGUN.get(item.get('table'), ()):
            continue
        if item.get('table') not in CLOSABLE or item.get('column') != CLOSABLE[item['table']][1]:
            what = item.get('table') if item.get('table') != 'turns' else f'turn {item.get("key")} ({item.get("state")})'
            fail(f'not closed by this act: {what} {item.get("key")}: the old engine finishes it, or the move waits')
    act = str(uuid.uuid4())
    at = time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime())
    flag, conn = connect(flag_path, check), connect(store, check)
    begin = 'BEGIN' if check else 'BEGIN IMMEDIATE'
    rows = []
    flag.execute(begin)
    try:
        engine, handover = flag_state(flag, key)
        if engine != 'old':
            fail(f'the {engine} engine owns {key}: nothing is closed')
        if not check and (not handover or handover[1] not in CLOSE_STEPS):
            fail(f'{key}: no handover at {" or ".join(CLOSE_STEPS)} (found {handover[1] if handover else "none"}): '
                 'begin, at-rest and writer first; close before the base export')
        conn.execute(begin)
        try:
            closing = {item['key'] for item in items}
            for item in items:
                if item['table'] == 'incoming_updates':
                    check_held(conn, item, chat, thread)
                    rows.append({'table': 'incoming_updates', 'key': item['key'], 'previous': 'stop_held', 'as': 'closed', 'packet_of': None,
                                 'original': item.get('original'), 'label': item.get('label'), 'line': item.get('line')})
                    if not dry and conn.execute("UPDATE incoming_updates SET status='closed_by_move' WHERE update_id=? AND status='stop_held'",
                                                (item['key'],)).rowcount != 1:
                        raise Refused(f'update {item["key"]}: changed while it was being closed')
                    continue
                if item['table'] == 'conversation_inputs':
                    phase = check_input(conn, item, chat, thread)
                    rows.append({'table': 'conversation_inputs', 'key': item['key'], 'previous': phase, 'as': 'travels', 'packet_of': None,
                                 'original': item.get('original'), 'label': item.get('label'), 'line': item.get('line')})
                    if not dry and conn.execute("UPDATE conversation_inputs SET phase='closed_by_move' WHERE id=? AND phase=?", (item['key'], phase)).rowcount != 1:
                        raise Refused(f'{item["key"]}: changed while it was being closed')
                    continue
                if item['table'] == 'general_deliveries':
                    kind, phase, before = check_delivery(conn, item, chat, thread)
                    becomes = 'closed' if kind in OWN_NOTICES or kind == 'session_return' else 'travels'
                    after = json.dumps({'act': act, 'at': at, 'as': becomes, 'previous_phase': phase})
                    rows.append({'table': 'general_deliveries', 'key': item['key'], 'previous': phase, 'as': becomes, 'kind': kind, 'packet_of': None,
                                 'previous_settlement': before, 'settlement': after, 'original': item.get('original'), 'label': item.get('label'), 'line': item.get('line')})
                    if not dry and conn.execute("UPDATE general_deliveries SET phase='closed_by_move', settlement=? WHERE id=? AND phase=?",
                                                (after, item['key'], phase)).rowcount != 1:
                        raise Refused(f'{item["key"]}: changed while it was being closed')
                    continue
                phase, before, doc, input_id, started = check_row(conn, item, chat, thread, closing, crossing)
                becomes = 'closed'
                step = None
                if crossing:
                    step, runs = workflow(conn, input_id)
                    if runs:
                        raise Refused(f'{item["key"]}: a step of the workflow {step["id"]}, which still runs')
                    becomes = 'cut' if started else 'asked' if waited(conn, flag, item['key']) else 'closed'
                doc['phase'] = after_phase = 'uncertain' if becomes == 'cut' else 'cancelled'
                if becomes == 'closed':
                    doc['owner_retirement'] = {'reason': REASON, 'kind': KIND, 'act': act, 'previous_phase': phase, 'retired_at': at}
                else:
                    doc['moved'] = {'act': act, 'at': at, 'as': becomes}
                write(conn, rows, item, phase, before, doc, after_phase, becomes, dry)
                if step:
                    rows[-1]['workflow'] = step   # as it was; its own row is not written
            if crossing:
                for key_, phase, before in unanswered(conn, flag, chat, thread, closing):
                    doc = json.loads(before)
                    doc['moved'] = {'act': act, 'at': at, 'as': 'cut'}
                    write(conn, rows, {'key': key_}, phase, before, doc, phase, 'cut', dry)
            for r in rows:   # a late packet and its originals: one linked set, reopened whole or not at all
                r['linked'] = sorted({r['key']} | {o['key'] for o in rows
                                                   if o['packet_of'] in (r['key'], r['packet_of']) and o['packet_of']}
                                     | ({r['packet_of']} if r['packet_of'] else set()))
            record = {'act': act, 'key': key, 'store': os.path.realpath(store), 'reason': REASON, 'at': at,
                      'handover': handover and handover[0], 'rows': rows}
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
    if crossing:   # it is read by a program: counts, never a text
        askers = {conn.execute('SELECT caller_chat, caller_topic FROM interaction_session_requests WHERE target_instruction=?', (r['key'],)).fetchone()
                  for r in rows if r['as'] == 'cut'} - {None}   # each is told once of all of theirs
        print(json.dumps({'ok': True, 'act': act if not dry else None, 'rows': len(rows),
                          'as': {**{k: sum(r['as'] == k for r in rows) for k in ('closed', 'asked', 'cut', 'travels')}, 'told': len(askers),
                                 'deliveries': dict(collections.Counter(r['kind'] for r in rows if 'kind' in r))}}))
        return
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
                if row['table'] == 'incoming_updates':
                    now = conn.execute('SELECT status FROM incoming_updates WHERE update_id=?', (k,)).fetchone()
                    if not now or now[0] != 'closed_by_move':
                        why[k] = 'no longer closed by the move'
                    continue
                if row['table'] == 'conversation_inputs':
                    if conn.execute('SELECT phase FROM conversation_inputs WHERE id=?', (k,)).fetchone() != ('closed_by_move',):
                        why[k] = 'no longer closed by the move'
                    continue
                if row['table'] == 'general_deliveries':
                    now = conn.execute('SELECT phase, settlement FROM general_deliveries WHERE id=?', (k,)).fetchone()
                    if now != ('closed_by_move', row['settlement']):
                        why[k] = 'no longer closed by this act'
                    continue
                if row['table'] not in CLOSABLE:
                    fail(f"the closing act does not reopen rows of {row['table']!r}")
                now = conn.execute('SELECT phase, doc FROM interaction_instructions WHERE id=?', (k,)).fetchone()
                current[k] = now
                if not now:
                    why[k] = 'no longer in the store'
                elif now[0] != row.get('closed_phase', 'cancelled') or act not in [
                        (json.loads(now[1]).get(k_) or {}).get('act') for k_ in ('owner_retirement', 'moved')]:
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
                if row['table'] == 'incoming_updates':
                    if not dry:
                        conn.execute("UPDATE incoming_updates SET status='stop_held' WHERE update_id=? AND status='closed_by_move'", (k,))
                    continue
                if row['table'] == 'conversation_inputs':
                    if not dry:
                        conn.execute("UPDATE conversation_inputs SET phase=? WHERE id=? AND phase='closed_by_move'", (row['previous'], k))
                    continue
                if row['table'] == 'general_deliveries':
                    if not dry:
                        conn.execute('UPDATE general_deliveries SET phase=?, settlement=? WHERE id=? AND settlement=?', (row['previous'], row['previous_settlement'], k, row['settlement']))
                    continue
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
    crossing = '--crossing' in argv
    args = [a for a in argv if a not in ('--dry-run', '--crossing')]
    if len(args) == 5 and args[0] == 'close':
        close(args[1], args[2], args[3], args[4], dry, crossing)
    elif len(args) == 4 and args[0] == 'check':
        close(args[1], args[2], None, args[3], True, True, check=True)
    elif len(args) == 4 and args[0] == 'reopen':
        reopen(args[1], args[2], args[3], dry)
    else:
        print(__doc__, file=sys.stderr)
        sys.exit(2)


if __name__ == '__main__':
    main(sys.argv[1:])
