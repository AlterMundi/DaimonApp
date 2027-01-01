#!/usr/bin/env python3
"""The one pass that gives the new engine the history of the old store (scripts/topic/seed_being_index.py, #1787), beside the production entry: the real
programs, with the reference adapter and a fake Bot API, and an old store with the real tables. Deleted together with the pass.

S1. an entry opens a core with what the pass moved there: it begins no turn and sends nothing by it, has it in its record, and serves as before. What was
    sent over Matrix is there under its own name, and the index that it goes on writing has every row of the old store.
S2. another entry serves meanwhile, and writes the same store, its core and the index: the pass leaves its core alone, says so and ends with 3. Nothing that
    the entry wrote is lost or changed, and when it is closed another run does the rest.

usage: j_seed_index.py <daimon-entry> <daimon-reference-adapter>
(daimon-engine-flag and daimon-stream are taken from beside daimon-entry)
"""
import json
import os
import pathlib
import sqlite3
import subprocess
import sys
import tempfile
from contextlib import closing

REPO = pathlib.Path(__file__).resolve().parents[2]
sys.path[1:1] = [str(REPO / 'scripts/topic')]
import seed_being_index_test as real

from harness import run
from j_files import BIN, CHAT, THREAD, Rig, wait

HUMAN = 100
SENT = 'a' * 64


class Being:
    """An old store, and the entries of two conversations in the place where the pass looks for them."""

    def __enter__(self):
        self.tmp = tempfile.TemporaryDirectory(prefix='core-seed-')
        self.at = pathlib.Path(self.tmp.name)
        self.old, self.index = self.at / 'telegram.sqlite3', self.at / 'being-stream.sqlite3'
        with closing(sqlite3.connect(self.old)) as db, db:
            db.execute('PRAGMA journal_mode = WAL')
            for made in [('src/store.rs', 'users'), *real.OLD]:
                db.execute(real.table(*made))
            db.execute('ALTER TABLE integrator_stream ADD COLUMN whole TEXT')
            db.execute("INSERT INTO users VALUES(?,'owner',1,'','')", (HUMAN,))
            for n in (1, 2):
                db.execute("INSERT INTO sessions(id,chat_id,thread_id,session_title,cwd,sandbox_mode,approval_policy,search_mode,add_dirs_json,creator_user_id,created_at,updated_at)"
                           " VALUES(?,?,?,'A title','','','','','',?,'','')", (n, CHAT, THREAD + n - 1, HUMAN))
        # No unit of anybody is asked about: these entries have none.
        (self.at / 'bin').mkdir()
        (self.at / 'bin/systemctl').write_text("#!/bin/sh\nprintf 'ActiveState=inactive\\nMainPID=0\\nJob=\\n'\n")
        (self.at / 'bin/systemctl').chmod(0o755)
        store = {'app_stream': {'store': str(self.old)}, 'human': str(HUMAN)}
        self.x = Rig(**store)
        self.x.__enter__()
        self.y = Beside(self.x, **store)
        self.y.__enter__()
        for name, rig in (('x', self.x), ('y', self.y)):
            (self.at / f'daimon-{name}').symlink_to(rig.root)
        return self

    def __exit__(self, *error):
        self.y.__exit__(*error)
        self.x.__exit__(*error)
        self.tmp.cleanup()

    def history(self, session):
        """What the old engine had of a conversation."""
        key = f'{CHAT}:{THREAD + session - 1}'
        with closing(sqlite3.connect(self.old, timeout=30)) as db, db:
            for n, (kind, source, name, text, doc) in enumerate([
                    ('original', 'conversation_inputs', f'h{session}', f'an old ask {session}', {'role': 'human'}), ('status', 'turns', f'{session}:completed', None, {}),
                    ('reply', 'turns', f'{session}', f'an old answer {session}', {}), ('reply', 'core_deliveries', f'{HUMAN}/{key}/matrix:{session}{SENT[1:]}', f'an old echo {session}',
                                                                                     {'kind': 'notice', 'sent': 'matrix', 'publication': f'{session}{SENT[1:]}'})]):
                db.execute('INSERT INTO integrator_stream(human_id,session_id,kind,source,source_key,at,text,doc) VALUES(?,?,?,?,?,?,?,?)',
                           (HUMAN, session, kind, source, name, f'2026-10-0{session}T10:00:0{n}.000Z', text, json.dumps(doc)))

    def command(self, action='apply'):
        return [sys.executable, '-B', str(REPO / 'scripts/topic/seed_being_index.py'), action, str(self.old), '--state', str(self.at), '--bin', str(BIN)]

    def seeds(self, **how):
        return subprocess.Popen(self.command(), stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, env={**os.environ, 'PATH': f'{self.at}/bin:{os.environ["PATH"]}'}, **how)

    def ended(self, p):
        out, why = p.communicate(timeout=60)
        assert p.returncode in (0, 3), why
        return p.returncode, json.loads(out)

    def rows(self):
        """(the numbers and keys of the old store, those of the index, {number: document})."""
        with closing(sqlite3.connect(self.old)) as db:
            old = db.execute('SELECT seq,source,source_key,kind FROM integrator_stream ORDER BY seq').fetchall()
        with closing(sqlite3.connect(self.index)) as db:
            return old, db.execute('SELECT seq,source,key,kind FROM stream ORDER BY seq').fetchall(), dict(db.execute('SELECT seq,id FROM stream WHERE id IS NOT NULL'))

    def whole(self):
        old, new, _ = self.rows()
        return old == new and old


class Beside(Rig):
    def __init__(self, first, **config):
        self.first = first
        super().__init__(thread=THREAD + 1, flag_store=str(first.root / 'flag.sqlite'), **config)

    def flag(self, *args):
        if args[0] == 'assign':
            super().flag(*args)  # its relay looks at the store beside it
        return self.first.flag(*args)


def stops(x):
    x.entry.kill()
    x.entry.wait(10)


def record(x):
    seen = x.observe()
    return {d['id']: d for d in seen['deliveries']}, {o['id']: o for o in seen['originals']}


def answers(x, n):
    x.say(f'A new one {n} [fixture:reply=Answer {n}]')
    wait(f'the answer {n}', lambda: any(text.endswith(f'Answer {n}') for text in x.texts(f'Answer {n}')))


def opens_with_it():
    with Being() as b:
        answers(b.x, 1)
        wait('the index has what was said', lambda: b.index.exists() and b.whole())
        b.history(1)
        b.history(2)
        stops(b.x)
        stops(b.y)
        code, said = b.ended(b.seeds())
        assert (code, said['troubles'], said['total']['moved'], said['total']['waits']) == (0, [], 6, 0), said['total']
        before = b.whole()
        assert before, b.rows()
        n = len(b.x.bot.sent)
        b.x.start()
        deliveries, originals = record(b.x)
        echo = deliveries[f'm-1{SENT[1:]}']
        assert echo['state']['state'] == 'published' and echo['text'] == 'an old echo 1', echo
        assert deliveries['d-moved-turns-1-reply']['text'] == 'an old answer 1', deliveries
        assert originals['o-moved-conversation_inputs-h1-original']['text'] == 'an old ask 1', originals
        assert not any('2' in d['text'] for d in deliveries.values()), 'of the other conversation'
        answers(b.x, 2)
        assert [m.get('text') for m in b.x.bot.sent[n:]] == [b.x.texts('Answer 2')[-1]], b.x.bot.sent[n:]
        turns = b.x.observe()['turns']
        assert len(turns) == 2, turns
        wait('the index has what came later', lambda: b.whole() and len(b.whole()) > len(before))
        # The same pass again, with the entry closed and with it open, has nothing to do.
        stops(b.x)
        for again in (b.x.start, lambda: None):
            code, said = b.ended(b.seeds())
            assert (code, said['total']['moved'], said['total']['differs'], said['conversations']) == (0, 0, 0, {'there': 2}), said
            again()


def while_another_serves():
    with Being() as b:
        b.history(1)
        b.history(2)
        answers(b.y, 1)
        wait('the entry writes the index', lambda: b.index.exists() and len(b.rows()[1]) >= 4)
        stops(b.x)
        runs, n = [], 1
        for _ in range(3):
            p = b.seeds()
            while p.poll() is None:
                n += 1
                answers(b.y, n)
            runs.append(b.ended(p))
        for code, said in runs:
            assert code == 3 and any(t == f'{b.y.key}: not written, another has its lock' for t in said['troubles']), said['troubles']
        assert runs[0][1]['cores'][b.x.key]['moved'] == 3 and not runs[1][1]['cores'][b.x.key]['moved'], runs
        deliveries, originals = record(b.y)
        assert not any('-moved-' in id or id.startswith('m-') for id in {**deliveries, **originals}), 'its core was written'
        stops(b.y)
        old, new, _ = b.rows()
        assert sum(row[1] == 'core_deliveries' for row in new) >= n - 1, 'the entry did not write meanwhile'
        left = {row[1:] for row in set(old) - set(new)}
        assert left == {('conversation_inputs', 'h2', 'original'), ('turns', '2', 'reply')}, left  # the entry wrote the row of what was sent, which names no document yet
        code, said = b.ended(b.seeds())
        assert (code, said['cores'][b.y.key]['moved'], said['total']['differs']) == (0, 3, 0), said
        assert b.whole(), b.rows()
        b.y.start()
        deliveries, _ = record(b.y)
        assert sum(f'Answer {i}' == d['text'] for i in range(1, n + 1) for d in deliveries.values()) == n, 'each answer is there once'
        assert f'm-2{SENT[1:]}' in deliveries and 'd-moved-turns-2-reply' in deliveries, deliveries.keys()
        _, new, documents = b.rows()
        assert [documents.get(row[0]) for row in new if row[2].endswith(SENT[1:])] == [f'm-{i}{SENT[1:]}' for i in (1, 2)], 'the entry left no place, and the pass filled it'
        assert len(set(documents.values())) == len(documents), 'two rows share a document'


if __name__ == '__main__':
    run([('S1 an entry opens a core with what the pass moved, and goes on as before', opens_with_it),
         ('S2 another entry serves and writes meanwhile: its core is left for another run', while_another_serves)])
