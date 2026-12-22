#!/usr/bin/env python3
"""The move's closing act (scripts/continuity_close.py) on a scratch store:
a dry run writes nothing; close writes `closed_by_move` with its reason and
the previous state, exactly for the listed rows, recorded in a 0600 file;
a row that changed since the export refuses the whole act; reopen restores
before the flip and refuses after it."""
import json
import os
import pathlib
import sqlite3
import stat
import subprocess
import sys
import tempfile

HERE = pathlib.Path(__file__).resolve().parent
CLOSE = HERE / 'continuity_close.py'


def run(*args, ok=True):
    r = subprocess.run([sys.executable, '-B', str(CLOSE), *map(str, args)], capture_output=True, text=True, timeout=60)
    out = json.loads(r.stdout) if r.stdout.strip().startswith('{') else {}
    assert (r.returncode == 0) == ok, (args, r.returncode, r.stdout, r.stderr)
    return out


def store(path):
    c = sqlite3.connect(path)
    c.executescript('''
        CREATE TABLE interaction_instructions(id TEXT PRIMARY KEY, input_id TEXT, session_id INTEGER, sequence INTEGER,
            phase TEXT NOT NULL, doc TEXT NOT NULL, instance_id TEXT);
        CREATE TABLE incoming_updates(update_id INTEGER PRIMARY KEY, payload_json TEXT, status TEXT NOT NULL,
            instance_id TEXT, turn_id INTEGER, updated_at TEXT);
        CREATE TABLE turns(id INTEGER PRIMARY KEY, status TEXT NOT NULL);
        INSERT INTO interaction_instructions VALUES('a','s',15,1,'retained_unsent','{"text":"hola","phase":"retained_unsent"}','x');
        INSERT INTO interaction_instructions VALUES('b','s2',15,2,'accepted','{"text":"done"}','x');
        INSERT INTO incoming_updates VALUES(7,'{}','stop_held','x',NULL,'t');
        INSERT INTO turns VALUES(3,'running');
    ''')
    c.commit()
    return c


def rows(c):
    return {
        'a': c.execute("SELECT phase, doc FROM interaction_instructions WHERE id='a'").fetchone(),
        'b': c.execute("SELECT phase FROM interaction_instructions WHERE id='b'").fetchone()[0],
        'u': c.execute('SELECT status FROM incoming_updates WHERE update_id=7').fetchone()[0],
        't': c.execute('SELECT status FROM turns WHERE id=3').fetchone()[0],
    }


def flag(dir, engine):
    p = pathlib.Path(dir) / f'flag-{engine}'
    p.write_text(f'#!/bin/sh\necho \'{{"engine":"{engine}","revision":1}}\'\n')
    p.chmod(0o700)
    return p


def main():
    with tempfile.TemporaryDirectory() as d:
        db = os.path.join(d, 'old.sqlite3')
        c = store(db)
        pending = {'key': '100:7', 'pending': [
            {'original': 'o-instr-a', 'table': 'interaction_instructions', 'key_column': 'id', 'key': 'a',
             'column': 'phase', 'state': 'retained_unsent', 'label': 'paired human', 'line': 'hola'},
            {'original': 'o-tg7', 'table': 'incoming_updates', 'key_column': 'update_id', 'key': 7,
             'column': 'status', 'state': 'stop_held', 'label': 'paired human', 'line': ''},
            {'original': None, 'table': 'turns', 'key_column': 'id', 'key': 3, 'column': 'status',
             'state': 'running', 'label': None, 'line': ''},
        ]}
        p = os.path.join(d, 'pending.json')
        pathlib.Path(p).write_text(json.dumps(pending))
        record = os.path.join(d, 'closed.json')
        before = rows(c)
        # A dry run lists and writes nothing.
        out = run('close', db, p, record, '--dry-run')
        assert out['dry_run'] and out['closed'] == 3, out
        assert rows(c) == before and not os.path.exists(record)
        # A table the act does not close, or a column it does not write: refused whole.
        bad = dict(pending, pending=pending['pending'] + [dict(pending['pending'][0], table='sessions')])
        pathlib.Path(p).write_text(json.dumps(bad))
        run('close', db, p, record, ok=False)
        assert rows(c) == before and not os.path.exists(record)
        # A row that changed since the export: refused whole.
        changed = dict(pending, pending=[dict(pending['pending'][0], state='queued'), *pending['pending'][1:]])
        pathlib.Path(p).write_text(json.dumps(changed))
        run('close', db, p, record, ok=False)
        assert rows(c) == before
        # Close: exactly those rows, with the reason and the previous state.
        pathlib.Path(p).write_text(json.dumps(pending))
        out = run('close', db, p, record)
        assert out['closed'] == 3, out
        after = rows(c)
        assert after['a'][0] == 'closed_by_move' and after['u'] == 'closed_by_move' and after['t'] == 'closed_by_move', after
        assert after['b'] == 'accepted', after
        doc = json.loads(after['a'][1])
        assert doc['phase'] == 'closed_by_move' and doc['text'] == 'hola', doc
        assert doc['closed_by_move']['reason'] == 'closed by the move, not processed'
        assert doc['closed_by_move']['previous'] == 'retained_unsent'
        assert stat.S_IMODE(os.stat(record).st_mode) == 0o600
        rec = json.load(open(record))
        assert [r['previous'] for r in rec['rows']] == ['retained_unsent', 'stop_held', 'running'], rec
        # Recorded once: a second close into the same record is refused.
        run('close', db, p, record, ok=False)
        # Reopen after the flip: refused, nothing changes.
        run('reopen', db, record, flag(d, 'new'), os.path.join(d, 'flag.sqlite'), ok=False)
        assert rows(c) == after
        # Reopen before the flip: a dry run first, then each row as it was.
        out = run('reopen', db, record, flag(d, 'old'), os.path.join(d, 'flag.sqlite'), '--dry-run')
        assert out['reopened'] == 3 and rows(c) == after, out
        run('reopen', db, record, flag(d, 'old'), os.path.join(d, 'flag.sqlite'))
        again = rows(c)
        assert again['u'] == 'stop_held' and again['t'] == 'running' and again['a'][0] == 'retained_unsent', again
        assert json.loads(again['a'][1]) == {'text': 'hola', 'phase': 'retained_unsent'}, again
    print('continuity_close: all cases passed')


if __name__ == '__main__':
    main()
