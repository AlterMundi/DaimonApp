"""For the tests: the `say-in-app` of daimon-engine-flag, with its table and its rule (the same words under an id are one; other words are refused), and the
Gateway that shows what waits there. Beside the store, `cut` = before|after makes one call of it end without an answer: before or after it is kept."""
import contextlib
import pathlib
import sqlite3
import sys

TABLE = 'CREATE TABLE IF NOT EXISTS gateway_answers(id TEXT, conversation TEXT, destination TEXT, text TEXT, receipt TEXT, PRIMARY KEY(conversation, id))'
PROGRAM = f'''#!{sys.executable}
import pathlib, sqlite3, sys
_, store, what, key, home, id, text = sys.argv
assert what == 'say-in-app'
cut = pathlib.Path(store + '.cut')
how = cut.read_text() if cut.exists() else ''
cut.unlink(missing_ok=True)
if how == 'before':
    sys.exit(1)
with sqlite3.connect(store) as db:
    db.execute({TABLE!r})
    db.execute('CREATE TABLE IF NOT EXISTS obligations(id, author, state)')  # which the store always has
    db.execute('INSERT OR IGNORE INTO gateway_answers VALUES(?, ?, ?, ?, NULL)', (id, key, home, text))
    [(there, words)] = db.execute('SELECT destination, text FROM gateway_answers WHERE id = ? AND conversation = ?', (id, key))
sys.exit(1 if how or (there, words) != (home, text) else 0)
'''


def install(release):
    program = pathlib.Path(release) / 'bin/daimon-engine-flag'
    program.parent.mkdir(parents=True, exist_ok=True)
    program.write_text(PROGRAM)
    program.chmod(0o755)


def cut(store, how):
    pathlib.Path(f'{store}.cut').write_text(how)


def rows(store):
    """[(id, text)] of what was handed over."""
    with contextlib.closing(sqlite3.connect(store)) as db, db:
        db.execute(TABLE)
        return db.execute('SELECT id, text FROM gateway_answers ORDER BY rowid').fetchall()


def receipt(store, value):
    """What the Gateway says of all of it."""
    with contextlib.closing(sqlite3.connect(store)) as db, db:
        db.execute('UPDATE gateway_answers SET receipt = ?', (value,))
