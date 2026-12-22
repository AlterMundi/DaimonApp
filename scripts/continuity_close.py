#!/usr/bin/env python3
"""The closing act of a move (SabioFable's ruling on #1883): what is still
pending in the old store for the conversation that moves is closed, not
processed, so the conversation moves with nothing pending. It needs no
working old engine: it writes the old store directly, in one transaction.

  continuity_close.py close  STORE PENDING.json RECORD.json [--dry-run]
  continuity_close.py reopen STORE RECORD.json FLAG FLAG_STORE [--dry-run]

PENDING.json is `daimon-continuity-bridge pending M1.json.gz` of an export of
this store: the rows the import calls pending (kept unsent, queued, held, a
turn still running), with the state each had. `close` writes, for exactly
those rows, the state `closed_by_move` (read by the bridge as "closed by the
move, not processed": history, never run), and in a row that has a JSON
document also `closed_by_move: {reason, at, previous}`. It refuses whole when
any row is not in the state the export saw (export again), or names a table
or column this act does not close. RECORD.json (mode 0600, never
overwritten) keeps every row's previous state: the closure is recorded with
its reason.

`reopen` undoes it, only before the flip: it asks the engine flag
(`FLAG FLAG_STORE owner KEY`) and refuses once the new core owns the
conversation; it restores each recorded row still `closed_by_move`.

`--dry-run` lists what it would do and writes nothing.
"""
import json
import os
import sqlite3
import subprocess
import sys
import time

REASON = 'closed by the move, not processed'
CLOSED = 'closed_by_move'
# The rows the closing act may write: table -> (key column, state column,
# document column or None).
TABLES = {
    'interaction_instructions': ('id', 'phase', 'doc'),
    'conversation_inputs': ('id', 'phase', 'doc'),
    'incoming_updates': ('update_id', 'status', None),
    'general_deliveries': ('id', 'phase', None),
    'engine_flag_returns': ('dedup', 'phase', None),
    'turns': ('id', 'status', None),
}


def fail(message):
    print(json.dumps({'ok': False, 'error': message}))
    sys.exit(1)


def checked(item):
    table = item.get('table')
    if table not in TABLES:
        fail(f'the closing act does not close rows of {table!r}')
    key_column, column, doc = TABLES[table]
    if item.get('key_column') != key_column or item.get('column') != column:
        fail(f'{table}: expected key {key_column} and state {column}, got {item.get("key_column")} and {item.get("column")}')
    return table, key_column, column, doc


def connect(store):
    conn = sqlite3.connect(store, timeout=30, isolation_level=None)
    conn.execute('PRAGMA busy_timeout=30000')
    return conn


def write_record(path, record):
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, 'w') as f:
        json.dump(record, f, indent=1)
        f.write('\n')


def close(store, pending_path, record_path, dry):
    pending = json.load(open(pending_path))
    items = pending.get('pending') or []
    if os.path.exists(record_path) and not dry:
        fail(f'{record_path} exists: a closing act is recorded there already')
    at = time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime())
    conn = connect(store)
    rows = []
    conn.execute('BEGIN IMMEDIATE')
    try:
        for item in items:
            table, key_column, column, doc = checked(item)
            found = conn.execute(f'SELECT {column} FROM {table} WHERE {key_column}=?', (item['key'],)).fetchone()
            if found is None:
                fail(f'{table} {item["key"]}: not in the store')
            if found[0] != item['state']:
                fail(f'{table} {item["key"]}: {found[0]!r} now, {item["state"]!r} in the export: export again')
            rows.append({'table': table, 'key': item['key'], 'previous': found[0],
                         'original': item.get('original'), 'label': item.get('label'), 'line': item.get('line')})
            if dry:
                continue
            conn.execute(f'UPDATE {table} SET {column}=? WHERE {key_column}=? AND {column}=?',
                         (CLOSED, item['key'], found[0]))
            if doc:
                mark = json.dumps({'reason': REASON, 'at': at, 'previous': found[0]})
                conn.execute(f"UPDATE {table} SET {doc}=json_set({doc},'$.closed_by_move',json(?)) WHERE {key_column}=?",
                             (mark, item['key']))
                conn.execute(f"UPDATE {table} SET {doc}=json_set({doc},'$.phase',?) "
                             f"WHERE {key_column}=? AND json_type({doc},'$.phase') IS NOT NULL", (CLOSED, item['key']))
        record = {'key': pending.get('key'), 'store': os.path.abspath(store), 'reason': REASON, 'at': at, 'rows': rows}
        if dry:
            conn.execute('ROLLBACK')
        else:
            write_record(record_path, record)
            conn.execute('COMMIT')
    except BaseException:
        if conn.in_transaction:
            conn.execute('ROLLBACK')
        raise
    print(json.dumps({'ok': True, 'dry_run': dry, 'closed': len(rows), 'rows': rows}, ensure_ascii=False, indent=1))


def reopen(store, record_path, flag, flag_store, dry):
    record = json.load(open(record_path))
    owner = subprocess.run([flag, flag_store, 'owner', record['key']], capture_output=True, text=True, timeout=60)
    if owner.returncode != 0:
        fail(f'the engine flag did not answer: {owner.stderr.strip()[-300:]}')
    engine = (json.loads(owner.stdout or 'null') or {}).get('engine')
    if engine == 'new':
        fail('the new core owns the conversation (after the flip): nothing is reopened')
    conn = connect(store)
    reopened = []
    conn.execute('BEGIN IMMEDIATE')
    try:
        for row in record['rows']:
            if row['table'] not in TABLES:
                fail(f"the closing act does not reopen rows of {row['table']!r}")
            table = row['table']
            key_column, column, doc = TABLES[table]
            now = conn.execute(f'SELECT {column} FROM {table} WHERE {key_column}=?', (row['key'],)).fetchone()
            if not now or now[0] != CLOSED:
                continue
            reopened.append(row)
            if dry:
                continue
            conn.execute(f'UPDATE {table} SET {column}=? WHERE {key_column}=?', (row['previous'], row['key']))
            if doc:
                conn.execute(f"UPDATE {table} SET {doc}=json_set({doc},'$.phase',?) "
                             f"WHERE {key_column}=? AND json_type({doc},'$.phase') IS NOT NULL", (row['previous'], row['key']))
                conn.execute(f"UPDATE {table} SET {doc}=json_remove({doc},'$.closed_by_move') WHERE {key_column}=?",
                             (row['key'],))
        conn.execute('ROLLBACK' if dry else 'COMMIT')
    except BaseException:
        if conn.in_transaction:
            conn.execute('ROLLBACK')
        raise
    print(json.dumps({'ok': True, 'dry_run': dry, 'reopened': len(reopened), 'rows': reopened}, ensure_ascii=False, indent=1))


def main(argv):
    dry = '--dry-run' in argv
    args = [a for a in argv if a != '--dry-run']
    if len(args) == 4 and args[0] == 'close':
        close(args[1], args[2], args[3], dry)
    elif len(args) == 5 and args[0] == 'reopen':
        reopen(args[1], args[2], args[3], args[4], dry)
    else:
        print(__doc__, file=sys.stderr)
        sys.exit(2)


if __name__ == '__main__':
    main(sys.argv[1:])
