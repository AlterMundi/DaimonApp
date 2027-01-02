"""Takes the history of the old store ONCE to the new cores and to the index of the being (#1787). Deleted together with the old engine.

  seed_being_index.py plan STORE [--state DIR]                 reads, and prints what `apply` would do: counts as JSON, with no text and no id of a message
  seed_being_index.py apply STORE [--state DIR] [--bin DIR]    does it, and at the end compares each row with its source, as an app reads it. Again, also after a
                                                               kill at any point: what is done stays, and it does the rest
  seed_being_index.py check STORE [--state DIR] [--bin DIR]    only compares
It ends with 4 where a row is not as its source (`compared`), and with 3 where something waits for another run; `troubles` says what.

STORE is the old store (telegram.sqlite3). The index is `being-stream.sqlite3` beside it, which `daimon-stream` makes (--bin: the programs of this release,
which are beside this file in a release), and the cores are those of the entries of DIR (~/.local/state/daimon-*/entry.json) whose `app_stream` names STORE.
All that is asked of STORE in one run is of one moment. Each row of `integrator_stream` keeps its number, its hour and its links, and in place of its words
it says which document has them. An entry writes its own rows there too: one of those is never changed.

WHO WROTE IT is not said of any row that this writes: an app is given `role: peer` and `author unknown`, and so has it the record of the being. What the old record said is
beside it as data, in `recorded`, copied from the row as it is: its `role` (human, peer or authored) and its `name`, or nothing where the row says nothing. Nobody takes
that for an author, nor those words for an order of the person. Nothing is inferred from a kind, a source or a document.

The words of an answer are those that the old engine published of it: without the block that it ends with for the machine, by the very rule of that engine, which takes a whole
one and leaves any other as it is. Where the links do not have that block as `claim`, they have it as it was, as `block`: nothing that was recorded is lost.

WHERE THE WORDS OF A ROW ARE. Every row that this writes with words or files has a document of its own: none is said to be a document that was there. Where the core
had the same words the being finds them twice in its own record (`seen twice`). Nobody is joined to another by likeness: what the record has twice is there twice.

WHAT IS LEFT OUT, by the key of the event and never by likeness:
- `by its entry`: a row that an entry wrote in the index stands as it wrote it. Only where it does not say where the words are of what went over Matrix, by the key of
  that obligation, this says it (`its place filled`), and changes nothing else of it.
- `its entry puts it`: the core has the document of that very key with those words (of a voice, any words), and the entry of the conversation puts the row in the index
  as it starts (crates/daimon-entry/src/order.rs). Until then the door does not have it: no door of a house is opened before this is zero (`left to their entries`).
- `published again`: an answer that the old engine published again in the general (`portable_general_exchange`), where the row of its very turn is in the same
  conversation with the same words. That one stands.

Where a row is of another conversation now, what this wrote of it in the earlier one goes, once the index says where it is.

WHO SEES IT. Every document that this writes is for the paired person alone, also of a group: nothing is worked out from where something was written. What a core
already had is not touched. `plan` counts, by conversation, what the old web showed to another person (`shown to others`); where there is any, `apply`
writes nothing until it is decided what becomes of it.

AT THE END each row is compared with its source: its words, files, hour and `recorded` as the door of the apps gives them and as the document has them, and that
neither says who wrote it.

THE PAST IS PAST. Those documents are of a kind of their own (`past_original`), which no rule of a core reads, of this release or of an earlier
one: who reads them is the door of the apps (crates/daimon-reception/src/cores.rs) and the record that a conversation reads of itself
(crates/daimon-core/src/history.rs). No other document is written, nor its hour: when it happened is in the index.

What the index does not have is kept as text, a file of `history-as-text/` beside STORE for each conversation: the rows of one with no core, those of a session
that is not there any more, what came to no conversation, and a row whose number the index has for another. The first line says which it is, its title and how
many rows; each other line is a row with all that the source says of it. Each file is written whole beside and renamed, and never made smaller.

The files that a row names are kept for as long as the row, in one folder beside the store of the entries where the door looks for them and that no release sweeps
(`keep_gateway_file` of crates/daimon-engine-flag/src/gateway.rs): another name of the file that the entries or the old engine have, never a copy. `daimon-reception
files` says how much they take. Those of a row that is text are beside the text. One that cannot have another name there (another file system) is told by its name, and
its row is not counted as kept; one that nobody has any more is counted apart, and so is one that only the source's own table names (`only in their table`): its row
gives an app no name to open it by, and nothing keeps it.

What cannot be read is not what is not there: a folder, an entry, a core or a file that gives an error ends this, and nothing more is written.

What the person put away goes to the store of the entries (`daimon-engine-flag put-away`, where the latest that they said stands), as of the last thing that was
said there, so that no history brings it back. What is known of a conversation that does not run goes to the index (`daimon-stream knows`).

One `apply` runs at a time on a STORE, by a lock that ends with its process. A conversation is written, in its core and in the index, only while its entry is
closed, as the release scripts know it: the lock of the Topic, its unit down, and the lock of its one writer, which are held meanwhile."""
import argparse
import collections
import contextlib
import datetime
import fcntl
import hashlib
import json
import os
import pathlib
import re
import sqlite3
import subprocess
import sys
import tempfile

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import releases  # noqa: E402
from move_topic import Memory  # noqa: E402

FILE = 'being-stream.sqlite3'
TEXTS = 'history-as-text'  # beside the store
LOCK = 'being-stream.seeds.lock'  # the same
PROGRAMS = 'daimon-stream', 'daimon-engine-flag', 'daimon-reception'
BATCH = 'heartbeat messages'  # PEER_MESSAGES of crates/daimon-core/src/model.rs
UNKNOWN = 'author unknown'  # as the door of the apps says it (crates/daimon-reception/src/cores.rs)
AGAIN = 'portable_general_exchange'  # an answer, published again in the general (src/store/topic_publications.rs)
SPOKEN = 'conversation_inputs', 'interaction_voice_inputs'  # their statuses with words have those of who spoke
ANSWERS = 'interaction_native_messages', 'interaction_results', 'turns'  # what the harness answered; what was published of it is in `topic_publications`
OPENS, CLOSES = '\n<daimon-result>', '</daimon-result>'
SPACES = '\t\n\x0b\x0c\r \x85\xa0\u1680\u2000\u2001\u2002\u2003\u2004\u2005\u2006\u2007\u2008\u2009\u200a\u2028\u2029\u202f\u205f\u3000'  # what Rust trims
# crates/daimon-stream/src/words.rs
NOTES = '\n[Gateway kept the Telegram ', "\n[Gateway kept the app's "
TRIBE_NOTE = "\n\n[This is the paired human's own deliberate @ request"
CHUNK = 1000  # rows of the index in one transaction: the entries write it too
OUT = 'its entry puts it', 'published again'  # the rows that it leaves out
CORES = 'core_originals', 'core_deliveries', 'core_turns'  # what an entry writes
PAGE = 256  # STREAM_PAGE of crates/daimon-client/src/v1.rs
OVER_MATRIX = re.compile(r'[^/]*/[^/]*/matrix:(.+)')  # the obligation of what was sent; of a message that came, its id

Row = collections.namedtuple('Row', 'seq kind source key at links text')
Said = collections.namedtuple('Said', 'words files recorded links')
Place = collections.namedtuple('Place', 'core doc id part', defaults=(None,))


def reading(path):
    db = sqlite3.connect(f'{path.resolve().as_uri()}?mode=ro', uri=True, timeout=30, isolation_level=None)
    return contextlib.closing(db)


def ms(at):
    return round(datetime.datetime.fromisoformat(at).timestamp() * 1000)


def key_of(row):
    return row.source, row.key, row.kind


def moved(row):
    """The id of the document that this writes of it."""
    return f'o-moved-{row.source}-{row.key}-{row.kind}'


def over_matrix(row):
    """The obligation of what the being sent over Matrix with its own hand, or None."""
    return (sent := OVER_MATRIX.fullmatch(row.key)) and sent[1] if (row.source, row.kind) == ('core_deliveries', 'reply') else None


def files_of(row):
    return json.loads(row.links).get('files') or []


def visible(text):
    """`visible_answer` of src/interaction.rs, by which the old engine published an answer without the block that it ends with for the machine."""
    body, found, tail = text.rstrip(SPACES).rpartition(OPENS)
    if not found or not tail.endswith(CLOSES):
        return text
    try:
        said = json.loads(tail.removesuffix(CLOSES), object_pairs_hook=once)
    except ValueError:
        return text
    whole = isinstance(said, dict) and {'requests', 'covered'} <= set(said) <= {'requests', 'covered', 'completed', 'deferred'}
    return body.rstrip(SPACES) if whole and all(isinstance(ids, list) and all(isinstance(id, str) for id in ids) for ids in said.values()) else text


def once(pairs):
    if len(dict(pairs)) != len(pairs):
        raise ValueError('a field twice')
    return dict(pairs)


def again(row, answer):
    """Whether it is that very answer of the same turn, published again."""
    return bool(answer) and row.source == 'topic_publications' and json.loads(row.links).get('kind') == AGAIN and (row.text, files_of(row)) == (answer.text, files_of(answer))


def words_of(row):
    return visible(row.text) if row.source in ANSWERS else row.text


def human(id):
    return {'kind': 'human', 'id': str(id)}


def module(name):
    return {'kind': 'module', 'name': name}


class Docs:
    """What one core has: {id: document} of what it keeps for itself, all the words there, and what this wrote."""

    def __init__(self, db):
        if db.execute("SELECT value FROM meta WHERE key = 'schema'").fetchone() != ('1',):
            raise SystemExit('a core of another schema: nothing of it is read')
        self.all, self.texts, self.batches, parts = {}, set(), [], collections.defaultdict(dict)
        # What an earlier release wrote of a project's conversation stands over what is kept apart.
        for id, kind, body in db.execute("SELECT id, kind, body FROM docs WHERE kind IN ('original', 'delivery', 'project_original', 'project_delivery') ORDER BY kind LIKE 'project%' DESC, id"):
            self.all[id] = doc = json.loads(body)
            self.texts.add(written(doc) if kind.endswith('original') else doc['text'])
            if doc.get('author') == module(BATCH):
                self.batches.append(doc['text'])
            if doc.get('parts', 1) > 1:
                parts[id.rpartition('-')[0]][doc['part']] = doc['text']
        self.texts |= {''.join(text for _, text in sorted(all_.items())) for all_ in parts.values()}
        self.past = {(kind, id): body for id, kind, body in db.execute("SELECT id, kind, body FROM docs WHERE kind LIKE 'past\\_%' ESCAPE '\\'")}

    def has(self, row, words):
        """Whether the core has these words already, in whatever document of its own. It is only counted."""
        return bool(words.strip()) and (words in self.texts or '/matrix:' in row.key and any(json.dumps(words, ensure_ascii=False) in batch for batch in self.batches))


def digest_of(path):
    """None: there is no such file. One that cannot be read is an error."""
    try:
        return hashlib.sha256(path.read_bytes()).hexdigest()
    except FileNotFoundError:
        return None


def there_is(path):
    """Whether it is there. One that cannot be looked at is an error, and not one that is not there."""
    try:
        path.stat()
    except FileNotFoundError:
        return False
    return True


def written(doc):
    """What a person wrote, without the notes that it has for the model (crates/daimon-stream/src/words.rs)."""
    text = doc['text']
    at = max(text.rfind(note) for note in NOTES)
    return text[:at] if at >= 0 and doc.get('attachments') and text.endswith(']') else text.rpartition(TRIBE_NOTE)[0] if doc.get('surface') == 'matrix' and TRIBE_NOTE in text else text


class Seed:
    def __init__(self, store, state, programs=None):
        self.store, self.index, self.cores, self.troubles = store, store.with_name(FILE), {}, []
        self.only, self.recorded, self.left_to = collections.Counter(), collections.Counter(), collections.Counter()
        self.texts, self.programs, self.asleep, self.waits, self.theirs_to_tell = store.with_name(TEXTS), programs, {}, set(), set()
        people, flags = set(), set()
        for path in [state / name / 'entry.json' for name in sorted(os.listdir(state)) if name.startswith('daimon-')]:
            try:
                entry = json.loads(path.read_text())
            except (FileNotFoundError, NotADirectoryError):
                continue  # no entry
            if pathlib.Path((entry.get('app_stream') or {}).get('store', '/')).resolve() != store.resolve():
                continue
            key, core = entry['conversation']['id'], pathlib.Path(entry['dir']) / 'core.sqlite'
            if not there_is(core):
                self.asleep[key] = path.parent, entry, core  # it never served: what it has is in the old store alone
                continue
            if key in self.cores:
                raise SystemExit(f'{key} has two entries: {path.parent.name} and {self.cores[key][0].name}')
            self.cores[key] = path.parent, entry, core
            people.add(str(entry['human']))
            flags.add(entry['flag_store'])
        if len(people) != 1:
            raise SystemExit(f'{len(people)} persons in the entries whose app_stream is {store}: the order is of one')
        if len(flags) != 1:
            raise SystemExit(f'{len(flags)} stores in the entries whose app_stream is {store}: what the person put away is in one')
        [self.person], [self.flags] = people, flags
        self.kept = pathlib.Path(f'{self.flags}.kept')  # `kept_files` of crates/daimon-engine-flag/src/gateway.rs

    def asks(self, program, *args, said=''):
        """Another program of this release. What it does not do ends this, and another run goes on."""
        done = subprocess.run([str(self.programs / program), *map(str, args)], input=said, capture_output=True, text=True, timeout=120)
        if done.returncode:
            raise SystemExit(f'{program}: {done.stderr.strip()[-300:]}')
        return done.stdout

    # ---- the old store ---------------------------------------------------

    def read(self):
        """All that is asked of the old store but the rows: which session is of which conversation, and the files of a row."""
        db = self.old
        self.sessions = {id: f'{chat}:{thread}' for id, chat, thread in db.execute('SELECT id, chat_id, thread_id FROM sessions')}
        # What the index knows of a conversation is of the person's own session, as crates/daimon-entry/src/order.rs reads it.
        self.about = {f'{chat}:{thread}': (id, native, title) for id, chat, thread, native, title in db.execute(
            'SELECT id, chat_id, thread_id, codex_thread_id, session_title FROM sessions WHERE creator_user_id = ?', (self.person,))}
        self.away = []
        if db.execute("SELECT 1 FROM sqlite_schema WHERE name = 'session_archive'").fetchone():
            self.away = db.execute('SELECT chat_id, thread_id, archived, changed_at FROM session_archive WHERE human_id = ? ORDER BY session_id', (self.person,)).fetchall()
        # The files that the source's own tables name.
        self.wrote = {('conversation_inputs', id): json.loads(doc or '{}').get('files') or [] for id, doc in db.execute('SELECT id, doc FROM conversation_inputs')}
        for id, channel, event, doc in db.execute('SELECT id, channel, event_id, doc FROM interaction_sources'):
            theirs = self.wrote.get(('conversation_inputs', event)) if channel == 'conversation' else None
            self.wrote['interaction_sources', id] = theirs or json.loads(doc or '{}').get('telegram_files') or []
        # All that this can have written, in whatever core: of each row that has something to read, its one document.
        self.made = {('past_original', moved(row)) for row in self.select('1') if self.reads(row)}
        # The web showed to a person the rows that are theirs and the conversations that they made, and no other (`integrator_stream` and `bindings` of dashboard/provider.py).
        self.others = collections.Counter()
        for chat, thread, count in db.execute('SELECT s.chat_id, s.thread_id, count(*) FROM integrator_stream i JOIN sessions s ON s.id = i.session_id'
                                              ' WHERE i.human_id != ?1 OR s.creator_user_id != ?1 GROUP BY 1, 2', (int(self.person),)):
            self.others[f'{chat}:{thread}'] += count
        for chat, thread in db.execute('SELECT chat_id, thread_id FROM sessions WHERE creator_user_id != ?', (int(self.person),)):
            self.others[f'{chat}:{thread}'] += 0  # also with no row: its harness's own history
        # Those of a conversation with no core are text, and the index has none of them.
        self.textual = {seq for seq, session in db.execute('SELECT seq, session_id FROM integrator_stream') if self.sessions.get(session) not in self.cores}
        self.held = dict(db.execute('SELECT session_id, count(*) FROM integrator_stream WHERE human_id = ? GROUP BY 1', (self.person,)))

    def rows(self, key):
        return self.of([id for id, of in self.sessions.items() if of == key])

    def of(self, sessions):
        """The rows of these sessions; of [None], those of none."""
        return self.select(f"({' OR '.join(['session_id IS ?'] * len(sessions))})", *sessions)

    def select(self, where, *with_):
        return [Row(*r) for r in self.old.execute("SELECT seq, kind, source, source_key, at, coalesce(doc, '{}'), coalesce(whole, text, '') FROM integrator_stream"
                                                  f' WHERE human_id = ? AND {where} ORDER BY seq', (self.person, *with_))]

    def reads(self, row):
        """Whether it has something to read."""
        return bool(row.text.strip() or files_of(row) or self.of_source(row))

    def said(self, row):
        """What the row has to say, from the row alone: the one value by which it is written and compared. What its links say of who wrote it is in `recorded`."""
        links, words = json.loads(row.links), words_of(row)
        role, name, author = (links.pop(what, None) for what in ('role', 'name', 'author'))
        recorded = {what: value for what, value in (('role', role), ('name', name or author)) if value}
        links |= {'role': 'peer', 'author': UNKNOWN, 'recorded': recorded}
        if words != row.text and links.get('claim') is None:
            links['block'] = OPENS[1:] + row.text.rpartition(OPENS)[2].rstrip(SPACES)
        files = [{'name': f['name'], 'media_type': f['media_type'], 'bytes': f['bytes'], 'digest': f'sha256:{f["sha256"]}'} for f in files_of(row) or self.of_source(row)]
        return Said(words, files, recorded, json.dumps(links, ensure_ascii=False, separators=(',', ':')))

    def of_source(self, row):
        """The files that the source's own table names."""
        of = (row.source, row.key) if row.kind == 'original' else ('conversation_inputs', json.loads(row.links).get('input_id')) if row.source in SPOKEN else None
        files = self.wrote.get(of, [])
        return [{'name': f.get('name') or 'file', 'media_type': f.get('mime') or 'application/octet-stream', 'bytes': f.get('size') or 0, 'sha256': f['sha256']} for f in files if f.get('sha256')]

    # ---- where the words of each row are ---------------------------------

    def look(self, key, rows, docs, there):
        """{row: (what it has to say, where its words are if this says it, how)}."""
        found, answers = {}, {row.key: row for row in rows if (row.source, row.kind) == ('turns', 'reply')}
        for row in rows:
            held, mine, puts = there.get(key_of(row)), Place(key, 'original', moved(row)), self.puts(row, key, docs)
            if held and not held['moved']:
                how = 'its place filled' if held['place'] in (None, mine) and over_matrix(row) and self.reads(row) else 'by its entry'
            elif puts:
                how = 'its entry puts it'
            elif again(row, answers.get(str(json.loads(row.links).get('local_turn')))):
                how = 'published again'
            else:
                how = 'own document' if self.reads(row) else 'nothing to read'
            found[row] = self.said(row), mine if how in ('own document', 'its place filled') else None, how
        return found

    def puts(self, row, key, docs):
        """Whether the entry of this conversation puts it in the index as it starts: it is of its key, and its core has that very event with these words."""
        who, home, id = (*row.key.split('/', 2), '', '')[:3]
        if row.source not in CORES or (who, home) != (self.person, key):
            return False
        if row.kind == 'status':
            return not row.text.strip()
        links = json.loads(row.links)
        if row.kind == 'original' and id.startswith('matrix:'):
            said = json.dumps(row.text, ensure_ascii=False)
            return any(f'{id.removeprefix("matrix")}"' in batch and said in batch for batch in docs.batches)
        its = docs.all.get(links.get('delivery') if over_matrix(row) else id)
        text = its and (written(its) if row.kind == 'original' else its['text'])
        return bool(its) and (text == row.text or bool(links.get('voice') and text.strip()))

    # ---- what a core gets ------------------------------------------------

    def bytes(self, file, but=None):
        """Where the bytes of a file are: where they are kept, where the entries stage them, or in the old engine; or None."""
        folders = self.kept, pathlib.Path(f'{self.flags}.files'), pathlib.Path(f'{self.store}.files'), self.texts / 'files'
        return next((path for folder in folders if folder != but and digest_of(path := folder / file['sha256']) == file['sha256']), None)

    def document(self, key, row, said):
        """What the source recorded of it, for the paired person alone, and of nobody known."""
        at, links = ms(row.at), json.loads(row.links)
        channel = links.get('channel') or ''
        surface = 'telegram' if channel.startswith('telegram:') else 'matrix' if channel == 'matrix' or over_matrix(row) else 'web' if channel == 'conversation' else 'internal'
        return {'id': moved(row), 'conversation': key, 'text': said.words, 'audience': human(self.person), 'author': module(UNKNOWN), 'recorded': said.recorded, 'surface': surface,
                'kind': {'kind': 'voice_transcript' if links.get('voice') else 'file' if said.files else 'text'}, 'attachments': said.files,
                'return_address': {'surface': surface, 'conversation': key, 'message': None}, 'receipts': {'reception': at, 'incorporation': None, 'publication': None},
                'obligation': {'owner': key, 'state': {'state': 'released'}}, 'refers_to': None, 'consultation': None, 'phase': {'phase': 'answered'}, 'attempts': [], 'declined_by': []}

    def writes(self, key, docs, found):
        """[(kind, id, document)] that the core does not have as they are."""
        new = [('past_original', place.id, json.dumps(self.document(key, row, said), ensure_ascii=False, separators=(',', ':'))) for row, (said, place, _) in found.items() if place]
        return [(kind, id, body) for kind, id, body in new if docs.past.get((kind, id)) != body]

    @contextlib.contextmanager
    def closed(self, key):
        """Why it is not proven closed, or None, with what keeps it so held. No other act on the Topic goes on (deploy-topic.sh), its unit is down, and nobody
        has the lock of its one writer, which an entry takes before it reads anything (crates/daimon-entry/src/main.rs)."""
        at, entry, _ = self.cores.get(key) or self.asleep[key]
        writer = f'{pathlib.Path(entry["flag_store"]).resolve()}.writer-{re.sub("[:/]", "_", key)}.lock'
        with open(at / 'switch.lock', 'a') as act, open(writer, 'a') as one:
            try:
                fcntl.flock(act, fcntl.LOCK_EX | fcntl.LOCK_NB)
                if (state := releases.state(at.name)) != 'down':
                    yield f'its entry is {state}'
                    return
                fcntl.flock(one, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                yield 'another has its lock'
                return
            yield None

    def put(self, db, new):
        """All of one core in one transaction, and durable before the index names any of it."""
        db.execute('PRAGMA synchronous = FULL')
        with db:
            db.execute('BEGIN IMMEDIATE')
            db.executemany('INSERT INTO docs(kind, id, body) VALUES(?, ?, ?) ON CONFLICT(kind, id) DO UPDATE SET body = excluded.body', new)

    def keeps(self):
        """The files of all rows have a name of their own before any row names them in another place."""
        for key, seq, links in self.old.execute("SELECT s.chat_id || ':' || s.thread_id, i.seq, i.doc FROM integrator_stream i LEFT JOIN sessions s ON s.id = i.session_id"
                                                " WHERE i.human_id = ? AND json_array_length(i.doc, '$.files') > 0 ORDER BY i.seq", (self.person,)).fetchall():
            for file in json.loads(links)['files']:
                if why := self.keep(file, self.kept):
                    self.troubles.append(f'{key}: the file {file["sha256"]} of its row {seq} is not kept: {why}')

    def keep(self, file, folder):
        """Another name of it in this folder, which is made where it is missing. Why not, or None: it is there, or nobody has it."""
        here = folder / file['sha256']
        if digest_of(here) == file['sha256'] or not (there := self.bytes(file, folder)):
            return None
        folder.mkdir(mode=0o700, exist_ok=True)
        held = os.open(folder, os.O_RDONLY)
        try:
            fcntl.flock(held, fcntl.LOCK_EX)  # as `keep_gateway_file`, which an entry may be doing
            if digest_of(here) != file['sha256']:
                here.unlink(missing_ok=True)
                os.link(there, here)
                here.chmod(0o600)
                os.fsync(held)
        except OSError as why:
            return why.strerror
        finally:
            os.close(held)
        return None if digest_of(here) == file['sha256'] else 'its bytes changed'

    @staticmethod
    def whole(path, said):
        """A file, whole or not at all."""
        new = path.with_name(f'.{path.name}.new')
        new.unlink(missing_ok=True)
        with open(os.open(new, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), 'wb') as out:
            out.write(said)
            out.flush()
            os.fsync(out.fileno())
        new.replace(path)
        folder = os.open(path.parent, os.O_RDONLY)
        os.fsync(folder)
        os.close(folder)

    # ---- the index -------------------------------------------------------

    def there(self, where='1', *of):
        """What the index has, by key."""
        if not there_is(self.index):
            return {}
        with reading(self.index) as db:
            if db.execute('SELECT person FROM being').fetchone() != (self.person,):
                raise SystemExit('the index is of another person: nothing was written')
            return {(source, id, kind): {'seq': seq, 'at': at, 'shown': shown, 'links': links, 'moved': moved, 'place': Place(*place) if place[0] else None}
                    for seq, kind, source, id, at, shown, links, moved, *place in
                    db.execute(f'SELECT seq, kind, source, key, at, shown, links, moved, core, doc, id, part FROM stream WHERE {where}', of)}

    def knows(self, *all):
        """Tells the index of these conversations, and makes it where there is none."""
        self.asks('daimon-stream', 'knows', self.index, self.person, said=''.join(json.dumps(one, ensure_ascii=False) + '\n' for one in all))

    def told(self):
        """{conversation: (what the apps call it, its store)} of those that the index knows."""
        if not there_is(self.index):
            return {}
        with reading(self.index) as db:
            there = db.execute("SELECT 1 FROM sqlite_schema WHERE name = 'conversations'").fetchone()
            return {id: (topic, store) for id, topic, store in db.execute('SELECT id, topic, store FROM conversations')} if there else {}

    def nowhere(self, key):
        """With no entry there is no core: this names one that is not there, which is how a reader knows that."""
        return self.texts / f'{key.replace(":", "_")}.sqlite'

    def one_that_is(self, key):
        """What the index has to know of a conversation."""
        session, native, title = self.about.get(key, (None, None, None))
        _, entry, core = self.cores.get(key) or self.asleep.get(key) or (None, None, None)
        return {'id': key, 'session': session, 'native': native, 'store': str(core or self.nowhere(key)), 'name': title or (entry or {}).get('conversation', {}).get('name') or key}

    def astray(self, key, told):
        """Whether the index still has for it the store that is not there, which this put while it had no entry. What an entry told is never changed."""
        return key in told and told[key][1] == str(self.nowhere(key)) and (key in self.cores or key in self.asleep)

    def tell(self, does):
        """What the index has to know of each conversation that has an entry or history and is not there. One that may run is left to its own entry, which
        tells where it answers; another is held closed meanwhile. {how: how many}."""
        ends, there = collections.Counter(), self.told()
        for key in sorted({*self.cores, *self.asleep, *(self.sessions[id] for id in self.held if id in self.sessions)}):
            if key in there and not self.astray(key, there):
                ends['there'] += 1
                continue
            if not does:
                ends['to tell'] += 1
                continue
            with self.closed(key) if key in self.cores or key in self.asleep else contextlib.nullcontext() as why:
                if why:
                    self.troubles.append(f'{key}: the index does not know it, and {why}: its entry tells it as it starts on this release')
                    ends['left to its entry'] += 1
                    self.theirs_to_tell.add(key)
                elif key in (now := self.told()) and not self.astray(key, now):
                    ends['there'] += 1
                else:
                    self.knows(self.one_that_is(key))
                    ends['told'] += 1
        return ends

    def puts_away(self):
        """As of the last thing that was said there until now: it is away with all that, and what comes later brings it back (`Door::away`)."""
        flags = pathlib.Path(self.flags)
        said = {one['conversation']: one['at'] for one in json.loads(self.asks('daimon-engine-flag', flags, 'put-away'))} if there_is(flags) else {}
        last = dict(self.old.execute("SELECT session_id, max(at) FROM integrator_stream WHERE human_id = ? AND kind != 'status' GROUP BY 1", (self.person,)))
        for chat, thread, away, at in self.away:
            key, at = f'{chat}:{thread}', ms(at)
            if said.get(key, -1) < at:  # else they said it, or something else, since
                at = max([at, *(ms(last[id]) + 1 for id, of in self.sessions.items() if of == key and id in last)]) if away else at
                self.asks('daimon-engine-flag', flags, 'put-away', key, 'yes' if away else 'no', self.person, at)

    def sow(self, key, rows, gone):
        """Fills the holes, and makes as its source what this wrote before. What an entry wrote stays as it is, but for where the words are of what went over Matrix, if it
        does not say it."""
        with contextlib.closing(sqlite3.connect(self.index, timeout=30, isolation_level=None)) as db:
            db.executemany('DELETE FROM stream WHERE seq = ? AND shown = ? AND moved = 1', [(seq, key) for seq in gone])  # text now, or left out
            for n in range(0, len(rows), CHUNK):
                db.execute('BEGIN IMMEDIATE')
                db.executemany('INSERT INTO stream(seq, kind, source, key, at, shown, core, doc, id, part, links, moved) VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1)'
                               ' ON CONFLICT DO NOTHING', [(r.seq, r.kind, r.source, r.key, r.at, key, *(place or (None,) * 4), links) for r, place, links in rows[n:n + CHUNK]])
                db.executemany('UPDATE stream SET at = ?, shown = ?, links = ?, core = ?, doc = ?, id = ?, part = ? WHERE seq = ? AND (source, key, kind) = (?, ?, ?) AND moved = 1',
                               [(r.at, key, links, *(place or (None,) * 4), r.seq, *key_of(r)) for r, place, links in rows[n:n + CHUNK]])
                db.executemany('UPDATE stream SET core = ?, doc = ?, id = ?, part = ? WHERE seq = ? AND (source, key, kind, at) = (?, ?, ?, ?) AND shown IS ? AND core IS NULL AND moved = 0',
                               [(*place, r.seq, *key_of(r), r.at, key) for r, place, _ in rows[n:n + CHUNK] if place and over_matrix(r)])
                db.execute('COMMIT')

    # ---- what stays as text ----------------------------------------------

    def line(self, row):
        said = self.said(row)
        return {'seq': row.seq, 'time': row.at, 'author': UNKNOWN, 'recorded': said.recorded, 'kind': row.kind, 'text': said.words, 'files': files_of(row), 'source': row.source,
                'key': row.key, 'links': json.loads(said.links)}

    def text(self, name, key, title, rows, does):
        """One file, whole or not at all. How it was: `there` and nothing was done, or `written`. One that has rows that the old store does not have any more is
        never made smaller."""
        path = self.texts / f'{name}.jsonl'
        if does and any(files_of(row) for row in rows):
            self.texts.mkdir(mode=0o700, exist_ok=True)
            for row, file in [(row, file) for row in rows for file in files_of(row)]:
                if why := self.keep(file, self.texts / 'files'):
                    self.troubles.append(f'{name}: the file {file["sha256"]} of its row {row.seq} is not kept: {why}')
        said = ''.join(json.dumps(line, ensure_ascii=False) + '\n' for line in ({'conversation': key, 'title': title, 'count': len(rows)}, *map(self.line, rows)))
        if path.exists():
            if path.read_text() == said:
                return 'there'
            if had := {line['seq'] for line in self.lines(path)} - {row.seq for row in rows}:
                self.troubles.append(f'{name}: its file has {len(had)} rows that the old store does not have any more: it stays as it is')
                return 'there'
        if not does:
            return 'to write'
        self.texts.mkdir(mode=0o700, exist_ok=True)
        self.whole(path, said.encode())
        return 'written'

    @staticmethod
    def lines(path):
        """The rows of a file, which has as many as it says."""
        with open(path) as lines:
            first, *rows = map(json.loads, lines)
        if first['count'] != len(rows):
            raise SystemExit(f'{path.name} says {first["count"]} rows and has {len(rows)}')
        return rows

    def as_text(self, lost):
        """{which: (name of its file, conversation, title, rows)} of all that the index does not have."""
        files, by = {}, collections.defaultdict(list)
        for session in self.held:
            if session in self.sessions and self.sessions[session] not in self.cores:
                by[self.sessions[session]].append(session)
        for key, sessions in sorted(by.items()):
            files[key] = key.replace(':', '_'), key, (self.about.get(key) or (0, 0, None))[2], self.of(sessions)
        for key, rows in sorted(lost.items()):
            files[key] = key.replace(':', '_'), key, (self.about.get(key) or (0, 0, None))[2], rows
        for session in sorted(id for id in self.held if id is not None and id not in self.sessions):
            files[f'session {session}'] = f'session-{session}', None, f'session {session}, which is not there any more', self.of([session])
        if None in self.held:
            files['none'] = 'no-conversation', None, 'came to no conversation', self.of([None])
        return files

    # ---- the comparison --------------------------------------------------

    @contextlib.contextmanager
    def config(self):
        with tempfile.NamedTemporaryFile('w', suffix='.json') as config:
            json.dump({'person': self.person, 'index': str(self.index), 'files': self.flags}, config)
            config.flush()
            yield config

    def takes(self):
        """How much the files take that rows name."""
        with self.config() as config:
            return json.loads(self.asks('daimon-reception', 'files', config.name))

    @contextlib.contextmanager
    def door(self):
        """Asks the door of the apps: (its answer, or None and why not)."""
        with self.config() as config:
            with subprocess.Popen([str(self.programs / 'daimon-reception'), 'ask', config.name], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as p:
                def ask(operation, **of):
                    p.stdin.write(json.dumps({'operation': operation, **of}) + '\n')
                    p.stdin.flush()
                    if not (said := p.stdout.readline()):
                        raise SystemExit('the door does not answer')
                    said = json.loads(said)
                    return said.get('answer'), said.get('refused')
                yield ask

    def beside(self, file):
        """Whether the text has this very file beside it, or nobody has it any more."""
        its = digest_of(self.texts / 'files' / file['sha256'])
        return its == file['sha256'] or its is None and not self.bytes(file)

    def compared(self, texts, waits):
        """Each row of the old store against what an app is given of it, or against its line as text. {what: how many}; what begins with `not ` is wrong."""
        ends, topics, shown = collections.Counter(), self.told(), {}
        kept, by = {}, self.there()
        found = self.documents(by)
        for name, _, _, rows in texts.values():
            path = self.texts / f'{name}.jsonl'
            lines = {line['seq']: line for line in self.lines(path)} if path.exists() else {}
            for row in rows:
                kept[row.seq] = lines.get(row.seq) == self.line(row) and all(self.beside(f) for f in files_of(row))
        for (*key, kind), held in by.items():
            shown[held['seq']] = (*key, kind), held
        with self.door() as ask:
            # The newest first, as an app reads back; those that came since have greater numbers.
            until = self.old.execute('SELECT coalesce(max(seq), 0) FROM integrator_stream').fetchone()[0] + 1
            while until > 1:
                page, why = ask('stream.events', before=until)
                if why:
                    raise SystemExit(f'the door gives no page before {until}: {why}')
                items = {item['seq']: item for item in page['items']}
                first = min(items) if page['earlier'] else 1
                for session, *row in self.old.execute("SELECT session_id, seq, kind, source, source_key, at, coalesce(doc, '{}'), coalesce(whole, text, '') FROM integrator_stream"
                                                      ' WHERE human_id = ? AND seq >= ? AND seq < ? ORDER BY seq', (self.person, first, until)):
                    if row[0] in waits or self.sessions.get(session) in self.theirs_to_tell:  # the door knows none of these yet
                        ends.update(('rows', 'waits'))
                    else:
                        self.compare(Row(*row), self.sessions.get(session), items.get(row[0]), shown.get(row[0]), topics, found, kept, ask, ends)
                until = first
        return ends

    def documents(self, by):
        """{number: (what of its document is not as the row, what it has to say, how)}, by the documents that the door reads."""
        found = {}
        for key in sorted(self.cores):
            with Memory.reads(self.cores[key][2]) as db:
                docs = Docs(db) if db else None
                for row, (said, place, how) in self.look(key, self.rows(key), docs, by).items() if docs else ():
                    wrong = set()
                    if place:
                        held, doc = by.get(key_of(row)), json.loads(docs.past.get(('past_original', place.id)) or '{}') if place.id not in docs.all else {}
                        right = {'words': (doc.get('text'), held and held['place']) == (said.words, place), 'author': doc.get('author') == module(UNKNOWN), 'conversation': doc.get('conversation') == key,
                                 'hour': (doc.get('receipts') or {}).get('reception') == ms(row.at), 'recorded': doc.get('recorded') == said.recorded,
                                 'audience': doc.get('audience') == human(self.person), 'files': doc.get('attachments') == said.files}
                        wrong = {what for what, is_ in right.items() if not is_} if doc else {'words'}
                    found[row.seq] = wrong, said, how
        return found

    def compare(self, row, key, item, held, topics, documents, kept, ask, ends):
        ends['rows'] += 1
        if row.seq in kept:
            shown = held and held[0] == key_of(row) and row.seq in self.textual and held[1]['shown'] in self.cores
            ends['not out of where it was' if shown else 'as text' if kept[row.seq] else 'not as text'] += 1
            return
        wrong, said, how = documents.get(row.seq, ({'words'}, self.said(row), None))
        if how in OUT:
            ends['not left out' if item else how] += 1
            return
        if item is None or held is None or held[0] != key_of(row):
            ends['not there'] += 1
            return
        its, held, mine = item.get('doc') or {}, held[1], how in ('own document', 'nothing to read')
        wrong = wrong | {what for what, right in {
            'kind or key': (item['kind'], item['source'], item['key']) == (row.kind, row.source, row.key), 'hour': item['at'] == row.at,
            'conversation': held['shown'] == key and item.get('topic') == topics.get(key, (None, None))[0],
            'author': not mine or (its.get('role'), its.get('author'), 'name' in its) == ('peer', UNKNOWN, False), 'recorded': not mine or its.get('recorded') == said.recorded,
            'links': not mine or held['links'] == said.links, 'words': (item.get('text') or '') == said.words and not its.get('gone')}.items() if not right}
        gone = False
        for file in files_of(row):
            if digest_of(self.kept / file['sha256']) == file['sha256'] and ask('file.read', seq=row.seq, sha256=file['sha256'])[0]:
                ends['files'] += 1
            elif not self.bytes(file):
                ends['files that nobody has any more'] += 1
                gone = True
            else:
                wrong.add('files')
        for what in wrong:
            ends[f'not its {what}'] += 1
        if not wrong:
            ends['in the index, without a file that nobody has any more' if gone else 'in the index'] += 1
            ends['with no words' if not row.text.strip() else 'whole' if said.words == row.text else 'without the block for the machine'] += 1

    # ---- all of it -------------------------------------------------------

    def one(self, key, does):
        """One conversation: (its counts, how each source ended, the rows that the index has no place for)."""
        rows, core = self.rows(key), self.cores[key][2]

        def look(db):
            docs, by, numbers = Docs(db), self.by, self.numbers
            news = self.there('shown IS ?', key)  # its entry may have written since
            by.update(news)
            numbers.update({held['seq']: of for of, held in news.items()})
            lost = {row for row in rows if numbers.get(row.seq, key_of(row)) != key_of(row) or key_of(row) in by and by[key_of(row)]['seq'] != row.seq}
            found = self.look(key, [row for row in rows if row not in lost], docs, by)
            sown = []
            for row, (said, place, how) in found.items():
                held = by.get(key_of(row))
                if how == 'its place filled' and not held['place'] or how in ('own document', 'nothing to read') and (
                        not held or (held['at'], held['shown'], held['links'], held['place']) != (row.at, key, said.links, place)):
                    sown.append((row, place, said.links))
            out = {row.seq for row, (_, _, how) in found.items() if how in OUT}
            gone = [held['seq'] for held in news.values() if held['moved'] and (held['seq'] in self.textual or held['seq'] in out)]
            twice = {row for row, (said, place, _) in found.items() if place and docs.has(row, said.words)}
            return sorted(lost), found, sown, self.writes(key, docs, found), gone, twice
        with Memory.reads(core) as db:
            if db is None:
                self.troubles.append(f'{key}: its core cannot be read now')
                self.waits |= {row.seq for row in rows}
                return {'rows': len(rows), 'waits': len(rows)}, {}, []
            lost, found, sown, new, gone, twice = look(db)
        waits = 0
        if does and (new or sown or gone or self.astray(key, self.told())):
            with self.closed(key) as why:
                if why:
                    self.troubles.append(f'{key}: not written, {why}')
                    waits = len(sown) + len(gone)
                    self.waits |= {row.seq for row, *_ in sown} | set(gone)
                else:
                    if self.astray(key, self.told()):
                        self.knows(self.one_that_is(key))  # before a row of it names its store
                    with contextlib.closing(sqlite3.connect(core, timeout=30, isolation_level=None)) as db:
                        lost, found, sown, new, gone, twice = look(db)  # it may have served since
                        self.put(db, new)
                    self.sow(key, sown, gone)
        ends = collections.defaultdict(collections.Counter)
        for row, (said, place, how) in found.items():
            ends[f'{row.source} {row.kind}'].update([how, 'seen twice'] if row in twice else [how])
            if how == 'its entry puts it':
                self.left_to[f'{row.source} {row.kind}'] += 1
            elif how not in ('by its entry', 'published again'):
                self.tallies(row, said)
        if lost:
            self.troubles.append(f'{key}: the index has {len(lost)} of its rows with another number, or their numbers for others: they are kept as text')
        return {'rows': len(rows), 'waits': waits, 'moved': len(new), 'sown': len(sown), 'number taken': len(lost)}, ends, lost

    def tallies(self, row, said):
        """Counts what the record said of who wrote it, and the files that only the source's own table names."""
        self.recorded[said.recorded.get('role') or ('nothing' if self.reads(row) else 'nothing to read')] += 1
        if said.files and not files_of(row):
            self.only['rows'] += 1
            for file in said.files:
                self.only['files that are there yet' if self.bytes({'sha256': file['digest'].removeprefix('sha256:')}) else 'files that nobody has any more'] += 1

    def left(self, key):
        """What this wrote in a core, and no row of the index names any more: its row is of another conversation since then, or is text. Nothing else is ever taken."""
        with Memory.reads(self.cores[key][2]) as db:
            if db is None:
                raise BlockingIOError
            past = self.made.intersection(db.execute("SELECT kind, id FROM docs WHERE kind = 'past_original'"))
        if not past or not there_is(self.index):
            return past
        with reading(self.index) as db:
            return past - {(f'past_{doc}', id) for doc, id in db.execute('SELECT doc, id FROM stream WHERE core = ?', (key,))}

    def forgets(self, key, does):
        """Takes from a core what `left` says, once the index has where each row is now: who reads the record of a conversation reads all that its core has. How many stay."""
        try:
            if not (left := self.left(key)) or not does:
                return len(left)
            with self.closed(key) as why:
                if not why:
                    with contextlib.closing(sqlite3.connect(self.cores[key][2], timeout=30, isolation_level=None)) as db, db:
                        db.execute('PRAGMA synchronous = FULL')
                        db.execute('BEGIN IMMEDIATE')
                        db.executemany('DELETE FROM docs WHERE kind = ? AND id = ?', sorted(left := self.left(key)))
                    return 0
        except BlockingIOError:
            left, why = (), 'its core cannot be read now'
        self.troubles.append(f'{key}: {len(left) or "what this wrote and"} of its rows that are of another conversation now stay in its history: {why}')
        return 0

    def run(self, action):
        does = action == 'apply'
        with self.alone() if does else contextlib.nullcontext(), reading(self.store) as self.old:
            self.old.execute('BEGIN')  # one moment of it for all that this run asks
            self.read()
            if does and self.others:
                raise SystemExit(f'the old web showed something of these conversations to another person: {json.dumps(self.others)}. Nothing was written: it has to be decided first')
            if does:
                self.knows()  # it is there, of this person and of this release, before anything is written
                self.puts_away()
                self.keeps()
            self.by = self.there()
            self.numbers = {held['seq']: of for of, held in self.by.items()}
            sources, cores, lost = collections.defaultdict(collections.Counter), {}, {}
            for key in sorted(self.cores):
                cores[key], ends, no_place = self.one(key, does)
                if no_place:
                    lost[key] = no_place
                for source, counts in ends.items():
                    sources[source].update(counts)
            stays = sum(self.forgets(key, does) for key in sorted(self.cores))
            conversations, texts = self.tell(does), self.as_text(lost)
            for _, _, _, rows in texts.values():
                for row in rows:
                    self.tallies(row, self.said(row))
            ended = {which: (len(what[3]), self.text(*what, does)) for which, what in texts.items()}
            compared = {} if action == 'plan' else self.compared(texts, self.waits)
            if compared and stays:
                compared['not gone from where they were'] = stays
            files = {'only in their table': self.only, **({} if action == 'plan' else self.takes())}
        total = {what: sum(c.get(what, 0) for c in cores.values()) for what in ('rows', 'waits', 'moved', 'sown', 'number taken')}
        ways = sum(sources.values(), collections.Counter())
        return {'shown to others': self.others, 'recorded': self.recorded, 'left to their entries': self.left_to, 'ways': ways, 'files': files, 'total': {**total, 'as text': sum(n for n, _ in ended.values()), 'put away': len(self.away)}, 'compared': compared,
                'sources': sources, 'cores': cores, 'conversations': conversations, 'texts': ended, 'troubles': self.troubles}

    @contextlib.contextmanager
    def alone(self):
        with open(self.store.with_name(LOCK), 'a') as lock:
            try:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                raise SystemExit(f'another apply runs on {self.store}: nothing was written') from None
            yield


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('action', choices=('plan', 'apply', 'check'))
    p.add_argument('store', type=pathlib.Path)
    p.add_argument('--state', type=pathlib.Path, default=pathlib.Path.home() / '.local/state')
    p.add_argument('--bin', type=pathlib.Path, default=pathlib.Path(__file__).resolve().parents[2] / 'bin')
    a = p.parse_args(argv)
    if a.action != 'plan' and (gone := [name for name in PROGRAMS if not (a.bin / name).exists()]):
        raise SystemExit(f'{a.bin} does not have {", ".join(gone)}: nothing was written')
    try:
        said = Seed(a.store, a.state, a.bin).run(a.action)
    except OSError as why:
        raise SystemExit(f'{why.filename}: it cannot be read or written: {why.strerror}. Nothing more was written') from why
    print(json.dumps(said, indent=1, sort_keys=True))
    if any(what.startswith('not ') for what in said['compared']):
        return 4
    return 3 if a.action != 'plan' and said['troubles'] else 0


if __name__ == '__main__':
    sys.exit(main())
