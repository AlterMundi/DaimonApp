#!/usr/bin/env python3
"""The one pass that gives the new engine the history of the old store (scripts/topic/seed_being_index.py, #1787), beside the production entry: the real
programs, with the reference adapter and a fake Bot API, and an old store with the real tables. Deleted together with the pass.

S1. an entry opens a core with what the pass moved there: to it all is as it was, it begins no turn and sends nothing by it, and serves as before. The door of the
    apps reads every row of the old store, those of before and those that the entry goes on writing.
S2. another entry serves meanwhile, and writes the same store, its core and the index: the pass leaves that conversation alone, says so and ends with 3. Nothing that
    the entry wrote is lost or changed, and when it is closed another run does the rest.
S4. a file that the person sends and one that the entry sends are named by their rows: they are kept for as long as those, and once the core has let go of them and
    the entry has swept what is staged, the door of the apps gives both. The person sends the same file again then: who serves the web has it too, as any new one.
S6. the pass comes before the entry tells the index of its own rows: it leaves them to it and says how many, and the door does not have them until the entry starts.
    Then nothing is left, and each is as its entry wrote it, with who wrote it.
S3. (only with the earlier release's programs) the earlier entry, with its own adapter, opens a core with every kind of document that the pass moves: it begins
    no turn, sends nothing by it, sees none of it and serves. This release goes on after it, and each of those documents is as the pass wrote it.
S5. (the same) the file of a row comes again to the earlier entry, which sweeps it 30 days later: the row still has it, by the door, and the pass agrees.

usage: j_seed_index.py <daimon-entry> <daimon-reference-adapter> [<earlier programs>]
(daimon-engine-flag, daimon-reception and daimon-stream are taken from beside daimon-entry)
"""
import contextlib
import hashlib
import json
import os
import pathlib
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
from contextlib import closing

REPO = pathlib.Path(__file__).resolve().parents[2]
sys.path[1:1] = [str(REPO / 'scripts/topic'), str(REPO)]
import seed_being_index_test as real

from dashboard.files import read_kept
from harness import run
from j_files import BIN, CHAT, THREAD, Rig, kept, wait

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
                    ('original', 'conversation_inputs', f'h{session}', f'an old ask {session}', {'role': 'human', 'channel': 'conversation'}), ('status', 'turns', f'{session}:completed', None, {}),
                    ('reply', 'turns', f'{session}', f'an old answer {session}', {}), ('reply', 'core_deliveries', f'{HUMAN}/{key}/matrix:{session}{SENT[1:]}', f'an old echo {session}',
                                                                                     {'kind': 'notice', 'sent': 'matrix', 'publication': f'{session}{SENT[1:]}'})]):
                db.execute('INSERT INTO integrator_stream(human_id,session_id,kind,source,source_key,at,text,doc) VALUES(?,?,?,?,?,?,?,?)',
                           (HUMAN, session, kind, source, name, f'2026-10-0{session}T10:00:0{n}.000Z', text, json.dumps(doc)))

    def command(self, action='apply'):
        return [sys.executable, '-B', str(REPO / 'scripts/topic/seed_being_index.py'), action, str(self.old), '--state', str(self.at), '--bin', str(BIN)]

    def seeds(self, action='apply', **how):
        return subprocess.Popen(self.command(action), stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, env={**os.environ, 'PATH': f'{self.at}/bin:{os.environ["PATH"]}'}, **how)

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


def echo(session):
    """What the pass calls what the being had sent over Matrix there: its entry left no place, for its core has no document of it."""
    return f'o-moved-core_deliveries-{HUMAN}/{CHAT}:{THREAD + session - 1}/matrix:{session}{SENT[1:]}-reply'


def stops(x):
    x.entry.kill()
    x.entry.wait(10)


def record(x):
    seen = x.observe()
    return {d['id']: d for d in seen['deliveries']}, {o['id']: o for o in seen['originals']}


def answers(x, n):
    x.say(f'A new one {n} [fixture:reply=Answer {n}]')
    wait(f'the answer {n}', lambda: any(text.endswith(f'Answer {n}') for text in x.texts(f'Answer {n}')))
    kept(x)  # killed before that, it would tell the person that it does not know whether it arrived


def past(x):
    """What the pass put in its core."""
    with closing(sqlite3.connect(x.root / 'entry/core.sqlite')) as db:
        return dict(db.execute("SELECT id, body FROM docs WHERE kind = 'past_original'"))


def whole(b):
    """Every row of the old store is read by the door as it is there."""
    code, said = b.ended(b.seeds('check'))
    got = said['compared']
    assert code == 0 and got['rows'] == got['in the index'] + got.get('waits', 0) > 0, said


def opens_with_it():
    with Being() as b:
        answers(b.x, 1)
        wait('the index has what was said', lambda: b.index.exists() and b.whole())
        b.history(1)
        b.history(2)
        wait('its message shows that it is answered', lambda: all(o['receipts']['shown']['stage'] == 'answered' for o in record(b.x)[1].values()))
        seen = record(b.x)
        stops(b.x)
        stops(b.y)
        code, said = b.ended(b.seeds())
        assert (code, said['troubles'], said['total']['moved'], said['total']['waits']) == (0, [], 6, 0), said['total']
        before = b.whole()
        assert before, b.rows()
        n = len(b.x.bot.sent)
        b.x.start()
        now = record(b.x)
        assert now == seen, ('to the core all is as it was', [(was.get(id), its.get(id)) for was, its in zip(seen, now) for id in {*was, *its} if was.get(id) != its.get(id)])
        assert set(past(b.x)) == {echo(1), 'o-moved-turns-1-reply', 'o-moved-conversation_inputs-h1-original'}, past(b.x).keys()
        answers(b.x, 2)
        assert [m.get('text') for m in b.x.bot.sent[n:]] == [b.x.texts('Answer 2')[-1]], b.x.bot.sent[n:]
        turns = b.x.observe()['turns']
        assert len(turns) == 2, turns
        wait('the index has what came later', lambda: len(b.whole() or ()) > len(before))
        whole(b)
        # The same pass again, with the entry closed and with it open, has nothing to do.
        stops(b.x)
        for again in (b.x.start, lambda: None):
            code, said = b.ended(b.seeds())
            assert (code, said['total']['moved'], said['total']['sown'], said['conversations']) == (0, 0, 0, {'there': 2}), said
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
        assert not past(b.y), 'its core was written'
        stops(b.y)
        old, new, _ = b.rows()
        assert sum(row[1] == 'core_deliveries' for row in new) >= n - 1, 'the entry did not write meanwhile'
        left = {row[1:] for row in set(old) - set(new)}
        assert left == {('conversation_inputs', 'h2', 'original'), ('turns', '2', 'reply'), ('turns', '2:completed', 'status')}, left  # the entry wrote the row of what was sent, which names no document yet
        code, said = b.ended(b.seeds())
        assert (code, said['cores'][b.y.key]['moved'], said['total']['waits']) == (0, 3, 0), said
        assert b.whole(), b.rows()
        whole(b)
        b.y.start()
        deliveries, _ = record(b.y)
        assert sum(f'Answer {i}' == d['text'] for i in range(1, n + 1) for d in deliveries.values()) == n, 'each answer is there once'
        assert echo(2) in past(b.y) and not set(past(b.y)) & set(deliveries), deliveries.keys()
        _, new, documents = b.rows()
        assert [documents.get(row[0]) for row in new if row[2].endswith(SENT[1:])] == [echo(i) for i in (1, 2)], 'the entry left no place, and the pass filled it'
        assert len(set(documents.values())) == len(documents), 'two rows share a document'


def files_stay():
    body = b'%PDF of the person'
    with Being() as b:
        b.x.bot.files['up'] = body
        b.x.say(document={'file_id': 'up', 'file_size': len(body), 'file_name': 'plano.pdf', 'mime_type': 'application/pdf'}, caption='Look [fixture:file=modelo.glb]')

        def named():
            if not b.index.exists():
                return []
            with closing(sqlite3.connect(b.index)) as db:
                return [f['sha256'] for links, in db.execute("SELECT links FROM stream WHERE json_array_length(links, '$.files') > 0 ORDER BY seq") for f in json.loads(links)['files']]
        wait('both rows', lambda: len(named()) == 2)
        assert {path.name for path in kept_of(b.x).iterdir()} == set(named())
        kept(b.x)
        sweeps(b.x)
        sent, made = named()
        staged = b.x.root / 'flag.sqlite.files'
        assert not (staged / made).exists(), 'what is kept is not staged again'
        (staged / sent).unlink(missing_ok=True)  # the entry has it for a day yet, and stages it as it starts
        b.x.bot.files['again'] = body
        b.x.say(document={'file_id': 'again', 'file_size': len(body), 'file_name': 'plano.pdf', 'mime_type': 'application/pdf'}, caption='Again [fixture:reply=It came again]')
        wait('the row of the same file', lambda: named() == [sent, made, sent])
        assert read_kept(b.x.root / 'flag.sqlite', sent, len(body), len(body)) == body, 'who serves the web reads only what is staged'
        assert (staged / sent).stat().st_ino == (kept_of(b.x) / sent).stat().st_ino, 'one file with two names'
        wait('its answer', lambda: b.x.texts('It came again'))
        kept(b.x)
        stops(b.x)
        stops(b.y)
        code, said = b.ended(b.seeds())
        assert (code, said['compared']['files'], said['files']['files'], said['files']['not_named']) == (0, 3, 2, 0), said


def the_pass_before_its_entry():
    with Being() as b:
        def ended():
            """How many are answered by what the table and the index have: an entry that is closed before that puts the rest as it starts again."""
            rows = b.whole() or ()
            return min(sum(row[1] == 'core_originals' and ':answered:' in row[2] for row in rows), sum(row[1::2] == ('core_deliveries', 'reply') and '/matrix:' not in row[2] for row in rows))
        answers(b.x, 1)
        wait('the index has what was said, and that it is answered', lambda: b.index.exists() and ended() == 1)
        stops(b.x)
        stops(b.y)
        for path in b.at.glob('being-stream.sqlite3*'):
            path.unlink()
        b.history(1)
        code, said = b.ended(b.seeds())
        left = said['left to their entries']
        assert (code, left['core_originals original'], left['core_deliveries reply'], said['ways']['own document']) == (0, 1, 1, 3), said

        def index():
            with closing(sqlite3.connect(b.index)) as db:
                return db.execute('SELECT seq, core, doc, id, links, moved FROM stream ORDER BY seq').fetchall()
        before = index()
        assert len(before) == 4 and said['compared']['its entry puts it'] == sum(left.values()) == len(b.rows()[0]) - 4, (before, said)
        b.x.start()
        wait('its entry puts them', b.whole)
        answers(b.x, 2)
        wait('the index has what came later', lambda: ended() == 2)
        assert [row for row in index() if row[5]] == before, (before, index())
        assert ['human'] * 2 == [json.loads(links)['role'] for _, _, doc, _, links, moved in index() if doc == 'original' and not moved], index()
        assert 'something else is there' not in (b.x.root / 'entry.log').read_text()
        stops(b.x)
        code, said = b.ended(b.seeds())
        assert (code, said['left to their entries'], said['total']['moved'], said['total']['sown']) == (0, {}, 0, 0), said
        whole(b)


def kept_of(x):
    return x.root / 'flag.sqlite.kept'


def sweeps(x, program=None):
    """The entry starts 31 days after the last file was staged, which is when it looks at them. What it stages again then, it stages now."""
    stops(x)
    staged, before = list((x.root / 'flag.sqlite.files').iterdir()), time.time() - 31 * 24 * 3600
    assert staged

    def old(path):
        with contextlib.suppress(FileNotFoundError):
            return path.stat().st_mtime < before + 3600
    for path in staged:
        os.utime(path, (before, before))
    for last in (False, False, True):
        x.start(program)
        # It looks once as it starts, and not while it stages a file itself: it looks again an hour later, or as it starts again.
        try:
            return wait('the sweep', lambda: not any(map(old, staged)), 20 if last else 5)
        except AssertionError:
            if last:
                raise
            stops(x)


def with_the_earlier():
    earlier = pathlib.Path(sys.argv[3]).resolve()
    with Being() as b:
        answers(b.x, 1)
        b.history(1)
        with closing(sqlite3.connect(b.old, timeout=30)) as db, db:  # and of the other kinds
            for n, (kind, source, text, doc) in enumerate([
                    ('original', 'interaction_sources', 'from a session', {'role': 'authored'}), ('original', 'conversation_inputs', 'of a peer', {'role': 'peer'}),
                    ('original', 'interaction_sources', 'by Telegram', {'role': 'human', 'channel': 'telegram:1', 'voice': True}), ('reply', 'audit_log', 'a notice', {}),
                    ('reply', 'interaction_native_messages', 'a native one', {'local_turn': 7}), ('status', 'gateway_goals', 'an objective', {'goal': 'g'}),
                    ('status', 'interaction_voice_inputs', 'by voice', {})]):
                db.execute('INSERT INTO integrator_stream(human_id,session_id,kind,source,source_key,at,text,doc) VALUES(?,1,?,?,?,?,?,?)',
                           (HUMAN, kind, source, f'k{n}', f'2026-10-02T10:00:0{n}.000Z', text, json.dumps(doc)))
        stops(b.x)
        stops(b.y)
        code, said = b.ended(b.seeds())
        assert (code, said['total']['moved']) == (0, 10), said

        before, config = past(b.x), b.x.root / 'entry.json'
        assert len(before) == 10, before.keys()
        ours = config.read_text()
        theirs = json.loads(ours)
        theirs['adapter']['program'] = str(earlier / 'daimon-reference-adapter')
        for n, (program, settings) in enumerate(((earlier / 'daimon-entry', json.dumps(theirs)), (None, ours)), 2):
            config.write_text(settings)
            sent = len(b.x.bot.sent)
            b.x.start(program)
            assert pathlib.Path(f'/proc/{b.x.entry.pid}/exe').resolve() == pathlib.Path(program or BIN / 'daimon-entry').resolve()
            deliveries, originals = record(b.x)
            assert not set(before) & {*deliveries, *originals}, set(before) & {*deliveries, *originals}
            answers(b.x, n)
            # What it began or sent by itself would be before this answer.
            assert [m.get('text') for m in b.x.bot.sent[sent:]] == [b.x.texts(f'Answer {n}')[-1]], b.x.bot.sent[sent:]
            assert len(b.x.observe()['turns']) == n, b.x.observe()['turns']
            if not program:
                wait('the index has also what the earlier one wrote', b.whole)
            stops(b.x)
            assert past(b.x) == before, [id for id in before if past(b.x).get(id) != before[id]]
        code, said = b.ended(b.seeds())
        assert (code, said['total']['moved'], said['total']['waits']) == (0, 0, 0), said['total']


def the_same_file_again_in_the_earlier():
    earlier, body = pathlib.Path(sys.argv[3]).resolve(), b'%PDF of the person'
    sha256 = hashlib.sha256(body).hexdigest()
    with Being() as b:
        answers(b.x, 1)
        (old := b.at / 'telegram.sqlite3.files').mkdir(mode=0o700)
        (old / sha256).write_bytes(body)
        (old / sha256).chmod(0o600)
        with closing(sqlite3.connect(b.old, timeout=30)) as db, db:
            db.execute("INSERT INTO integrator_stream(human_id,session_id,kind,source,source_key,at,text,doc) VALUES(?,1,'reply','audit_log','7','2026-10-02T10:00:00.000Z',NULL,?)",
                       (HUMAN, json.dumps({'kind': 'original_notice', 'files': [{'name': 'plano.pdf', 'media_type': 'application/pdf', 'bytes': len(body), 'sha256': sha256}]})))
        stops(b.x)
        stops(b.y)
        code, said = b.ended(b.seeds())
        assert (code, said['compared']['files']) == (0, 1), said
        config = b.x.root / 'entry.json'
        theirs = json.loads(config.read_text())
        theirs['adapter']['program'] = str(earlier / 'daimon-reference-adapter')
        config.write_text(json.dumps(theirs))
        b.x.start(earlier / 'daimon-entry')
        b.x.bot.files['again'] = body
        b.x.say(document={'file_id': 'again', 'file_size': len(body), 'file_name': 'plano.pdf', 'mime_type': 'application/pdf'}, caption='Again [fixture:reply=It came again]')
        wait('the same file, staged by the earlier one', lambda: b.x.texts('It came again') and (b.x.root / 'flag.sqlite.files' / sha256).exists())
        kept(b.x)
        sweeps(b.x, earlier / 'daimon-entry')
        stops(b.x)
        shutil.rmtree(old)
        shutil.rmtree(b.x.root / 'flag.sqlite.files')  # it goes on staging what its own rows name, and sweeping it
        code, said = b.ended(b.seeds('check'))
        assert said['compared']['files'] >= 1 and 'files that nobody has any more' not in said['compared'] and 'not its files' not in said['compared'], said


if __name__ == '__main__':
    run([('S3 the earlier release opens what the pass moved and serves, and this one goes on', with_the_earlier),
         ('S5 the file of a row comes again to the earlier release, which sweeps it, and the row still has it', the_same_file_again_in_the_earlier)] if len(sys.argv) > 3 else [
        ('S1 an entry opens a core with what the pass moved, and goes on as before', opens_with_it),
        ('S2 another entry serves and writes meanwhile: its core is left for another run', while_another_serves),
        ('S4 a file that a row names is kept with its row and the door gives it', files_stay),
        ('S6 the rows that an entry did not put yet are left to it, and it puts them as it starts', the_pass_before_its_entry)])
