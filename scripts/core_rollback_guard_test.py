#!/usr/bin/env python3
"""Cases of scripts/core_rollback_guard.py (reviews r4 and r5 of #1838); no build needed.

    python3 -B scripts/core_rollback_guard_test.py
"""
import json
import pathlib
import sqlite3
import subprocess
import sys
import tempfile

GUARD = pathlib.Path(__file__).resolve().with_name('core_rollback_guard.py')


def store(path, originals, wal=False):
    db = sqlite3.connect(path)
    if wal:
        db.execute('PRAGMA journal_mode=WAL')
    db.execute('CREATE TABLE docs(kind TEXT, id TEXT, body TEXT, PRIMARY KEY(kind, id))')
    for i, o in enumerate(originals):
        db.execute("INSERT INTO docs VALUES('original', ?, ?)", (f'o{i}', json.dumps(o)))
    db.commit()
    db.close()


def held(conv='c1', phase='unanswered', mark=True):
    return {'id': f'{conv}-o', 'conversation': conv, 'held': mark, 'phase': {'phase': phase, 'turn': 't1'}}


def release(root, name, aware):
    (root / name / 'bin').mkdir(parents=True)
    line = b'daimon-store-features: handover-turn held-originals' if aware else b'an older core'
    (root / name / 'bin' / 'daimon-entry').write_bytes(b'\x7fELF...' + line + b'\0...')
    return root / name


def guard(*args):
    return subprocess.run([sys.executable, '-I', str(GUARD), *map(str, args)], capture_output=True, text=True)


def main():
    fails = 0

    def case(name, got, want, out=''):
        nonlocal fails
        ok = got == want
        fails += not ok
        print(f"{'ok' if ok else 'FAIL'}: {name} (exit {got}, want {want}){'' if ok else ' ' + out}")

    with tempfile.TemporaryDirectory() as d:
        d = pathlib.Path(d)
        old, new = release(d, 'B', False), release(d, 'A', True)
        store(d / 'held.db', [held()], wal=True)
        store(d / 'clear.db', [held(mark=False), held('c2', phase='answered')])
        store(d / 'dismissed.db', [held(phase='dismissed')])
        sqlite3.connect(d / 'empty.db').execute('CREATE TABLE other(x)').connection.commit()
        (d / 'garbage.db').write_bytes(b'not a database at all, not at all' * 64)
        db = sqlite3.connect(d / 'badjson.db')
        db.execute('CREATE TABLE docs(kind TEXT, id TEXT, body TEXT)')
        db.execute("INSERT INTO docs VALUES('original', 'o', '{broken')")
        db.commit()
        db.close()

        r = guard(d / 'held.db', old)
        case('held store, unaware release: refused', r.returncode, 3, r.stdout)
        case('the reason names the message', 'c1: c1-o' in r.stdout, True, r.stdout)
        case('held store, aware release', guard(d / 'held.db', new).returncode, 0)
        case('unreadable store, aware release: no scan needed', guard(d / 'garbage.db', new).returncode, 0)
        case('nothing held', guard(d / 'clear.db', old).returncode, 0)
        case('a dismissed message is not held', guard(d / 'dismissed.db', old).returncode, 0)
        case('no store', guard(d / 'missing.db', old).returncode, 0)
        case('not a database: fail closed', guard(d / 'garbage.db', old).returncode, 4)
        case('no docs table: fail closed', guard(d / 'empty.db', old).returncode, 4)
        case('an undecodable original: fail closed', guard(d / 'badjson.db', old).returncode, 4)
        # SabioAstra r5 #3: a WAL store under an exclusive lock (3 before, 4 during, 3 after).
        lock = sqlite3.connect(d / 'held.db', isolation_level=None)
        lock.execute('PRAGMA locking_mode=EXCLUSIVE')
        lock.execute('BEGIN EXCLUSIVE')
        lock.execute("UPDATE docs SET body = body WHERE kind = 'original'")
        r = guard(d / 'held.db', old)
        case('exclusively locked: fail closed', r.returncode, 4, r.stdout + r.stderr)
        case('the error says it is not a hold', 'not a hold' in r.stdout, True, r.stdout)
        lock.execute('COMMIT')
        lock.close()
        case('after the lock: refused again', guard(d / 'held.db', old).returncode, 3)
        case('usage', guard(d / 'held.db').returncode, 2)
    if fails:
        print(f'{fails} case(s) failed')
        return 1
    print('core_rollback_guard: ok')
    return 0


if __name__ == '__main__':
    sys.exit(main())
