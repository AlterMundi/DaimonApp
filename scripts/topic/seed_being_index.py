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

WHAT A ROW HAS TO SAY is worked out once, in `said`, and only from what the source recorded: who wrote it, by their identifier (a row, and the source's own tables of
it: the human of an input, what came over Matrix or from the tribe, the kind of a general delivery, the id of a session request; of what a core wrote, its document
there), its words and its files. Where two of them contradict each other, or nothing was recorded, it is not known, and that is what is written. The same says the
role by which an app shows it: a row is of the person only where its author is. The words of an answer are those that the old engine published of it: without the
block that it ends with for the machine, by the very rule of that engine, which takes a whole one and leaves any other as it is. Where the links do not have that
block as `claim`, they have it as it was, as `block`: nothing that was recorded is lost.

WHERE THE WORDS OF A ROW ARE. Every row with words or files has a document of its own, that this writes: none is said to be a document that was there. Where the core
had the same words the being finds them twice in its own record (`seen twice`), and an app shows the row once. A row that an entry wrote in the index is as it wrote it.
Where a row is of another conversation now, what this wrote of it in the earlier one goes, once the index says where it is.

WHO SEES IT. Every document that this writes is for the paired person alone, also of a group: nothing is worked out from where something was written. What a core
already had is not touched. `plan` counts, by conversation, what the old web showed to another person (`shown to others`); where there is any, `apply`
writes nothing until it is decided what becomes of it.

AT THE END each row is compared with what it has to say: its words as the door of the apps gives them, and its author, its files and who sees it as the document that
the door reads has them, never as the index has them.

THE PAST IS PAST. Those documents are of kinds of their own (`past_original`, `past_delivery`), which no rule of a core reads, of this release or of an earlier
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
TRIBE = 'tribe-member'  # TRIBE_MEMBER of the same
UNKNOWN = 'author unknown (the old engine recorded none)'
ANOTHER = 'another person'  # how an app calls one that is not theirs, as crates/daimon-reception/src/cores.rs
SPOKEN = 'conversation_inputs', 'interaction_voice_inputs'  # their statuses with words have those of who spoke
ANSWERS = 'interaction_native_messages', 'interaction_results', 'turns'  # what the harness answered; what was published of it is in `topic_publications`
OPENS, CLOSES = '\n<daimon-result>', '</daimon-result>'
SPACES = '\t\n\x0b\x0c\r \x85\xa0\u1680\u2000\u2001\u2002\u2003\u2004\u2005\u2006\u2007\u2008\u2009\u200a\u2028\u2029\u202f\u205f\u3000'  # what Rust trims
NOTES = '\n[Gateway kept the Telegram ', "\n[Gateway kept the app's "  # crates/daimon-stream/src/words.rs
CHUNK = 1000  # rows of the index in one transaction: the entries write it too
PAGE = 256  # STREAM_PAGE of crates/daimon-client/src/v1.rs
OVER_MATRIX = re.compile(r'[^/]*/[^/]*/matrix:(.+)')  # the obligation of what was sent; of a message that came, its id

Row = collections.namedtuple('Row', 'seq kind source key at links text')
Said = collections.namedtuple('Said', 'author words files about')  # no author: the being; about: what a core has beside its words, of whose they are
Place = collections.namedtuple('Place', 'core doc id part', defaults=(None,))


def reading(path):
    db = sqlite3.connect(f'{path.resolve().as_uri()}?mode=ro', uri=True, timeout=30, isolation_level=None)
    return contextlib.closing(db)


def ms(at):
    return round(datetime.datetime.fromisoformat(at).timestamp() * 1000)


def key_of(row):
    return row.source, row.key, row.kind


def moved_id(row):
    return f'{"o" if spoken(row) else "d"}-moved-{row.source}-{row.key}-{row.kind}'


def over_matrix(row):
    """The obligation of what the being sent over Matrix with its own hand, or None."""
    return (sent := OVER_MATRIX.fullmatch(row.key)) and sent[1] if (row.source, row.kind) == ('core_deliveries', 'reply') else None


def spoken(row):
    """Whether its words came to the conversation: an original there. All others are what it said."""
    return row.kind == 'original' or row.source in SPOKEN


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


def words_of(row):
    return visible(row.text) if row.source in ANSWERS else row.text


def human(id):
    return {'kind': 'human', 'id': str(id)}


def module(name):
    return {'kind': 'module', 'name': name}


def called(author):
    """How an app calls who is not its person: as `Cores::author` of crates/daimon-reception/src/cores.rs."""
    if author['kind'] == 'human':
        return TRIBE if author == human(TRIBE) else ANOTHER
    return UNKNOWN if author['name'].startswith(UNKNOWN) else author['name']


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


def writer(doc):
    """Its author, as the core takes it (`effective_author`): over Matrix a person is a member of the tribe, whatever an earlier entry wrote."""
    return human(TRIBE) if doc['author']['kind'] == 'human' and doc['surface'] == 'matrix' else doc['author']


def has(doc):
    return doc.get('attachments') or ([doc['file']] if doc.get('file') else [])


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
    """What a person wrote, without the notes that it has for the model: as `written` of crates/daimon-stream/src/words.rs."""
    text = doc['text']
    if doc.get('attachments') and text.endswith(']') and (at := max(text.rfind(note) for note in NOTES)) >= 0:
        return text[:at]
    return text


class Seed:
    def __init__(self, store, state, programs=None):
        self.store, self.index, self.cores, self.troubles = store, store.with_name(FILE), {}, []
        self.only = collections.Counter()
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
        """All that is asked of the old store but the rows: which session is of which conversation, and the ids that join a row to a document."""
        db = self.old
        self.sessions = {id: f'{chat}:{thread}' for id, chat, thread in db.execute('SELECT id, chat_id, thread_id FROM sessions')}
        # What the index knows of a conversation is of the person's own session, as crates/daimon-entry/src/order.rs reads it.
        self.about = {f'{chat}:{thread}': (id, native, title) for id, chat, thread, native, title in db.execute(
            'SELECT id, chat_id, thread_id, codex_thread_id, session_title FROM sessions WHERE creator_user_id = ?', (self.person,))}
        self.away = []
        if db.execute("SELECT 1 FROM sqlite_schema WHERE name = 'session_archive'").fetchone():
            self.away = db.execute('SELECT chat_id, thread_id, archived, changed_at FROM session_archive WHERE human_id = ? ORDER BY session_id', (self.person,)).fetchall()
        self.routes = collections.defaultdict(list)
        self.authors, self.wrote, self.peers, humans = collections.defaultdict(list), {}, set(), collections.defaultdict(set)
        # What the source's own tables say of a row: the human of an input, its files, and whether it came over Matrix or from the tribe, which may be told of it
        # later than it was written in the table of the rows (src/store/integrator_stream.rs, by which an app has that one as of a peer).
        for id, one, phase, doc in db.execute('SELECT id, human_id, phase, doc FROM conversation_inputs'):
            doc = json.loads(doc or '{}')
            humans[id] |= {str(one), str(doc.get('human', one))}
            self.wrote['conversation_inputs', id] = doc.get('files') or []
            if phase.startswith('matrix_') or any(isinstance(doc.get(name), dict) for name in ('tribu_source', 'private_matrix_origin')):
                self.peers.add(id)
        self.peers |= {id for id, in db.execute("SELECT doc ->> '$.input_id' FROM integrator_stream WHERE source = 'conversation_inputs' AND doc ->> '$.phase' LIKE 'matrix\\_%' ESCAPE '\\'")}
        authors = dict(db.execute('SELECT input_id, doc FROM interaction_session_authors'))
        for id, one, channel, event, doc in db.execute('SELECT id, human_id, channel, event_id, doc FROM interaction_sources'):
            doc, same = json.loads(doc or '{}'), {id, event} if channel == 'conversation' else {id}  # an input of the app, and what was sent on of it
            for name in same:
                humans[name] |= {str(one), str(doc.get('human_id', one))}
                self.authors[name] += [json.loads(authors[id])] if id in authors else []
            if isinstance(doc.get('tribu_source'), dict) or same & self.peers:
                self.peers |= same
            self.wrote['interaction_sources', id] = (self.wrote.get(('conversation_inputs', event)) if channel == 'conversation' else None) or doc.get('telegram_files') or []
        for id, channel, event, instruction, session in db.execute('SELECT s.id, s.channel, s.event_id, i.id, i.session_id FROM interaction_sources s'
                                                                   ' JOIN interaction_instructions i ON i.input_id = s.id ORDER BY i.sequence, i.id'):
            for name in {id, event} if channel == 'conversation' else {id}:
                self.routes[name].append((self.sessions.get(session), instruction))
        self.theirs = {id for id, of in humans.items() if of == {self.person}}
        self.said_by = {key: json.loads(links) for key, links in db.execute("SELECT source_key, coalesce(doc, '{}') FROM integrator_stream WHERE kind = 'original' AND source = 'conversation_inputs'")}
        self.requests = {instruction: (id, f'{chat}:{thread}') for id, chat, thread, instruction in db.execute('SELECT id, caller_chat, caller_topic, target_instruction FROM interaction_session_requests')}
        self.general = dict(db.execute('SELECT id, kind FROM general_deliveries'))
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

    def of(self, sessions, where='1', *with_):
        """The rows of these sessions; of [None], those of none."""
        return [Row(*r) for r in self.old.execute("SELECT seq, kind, source, source_key, at, coalesce(doc, '{}'), coalesce(whole, text, '') FROM integrator_stream"
                                                  f" WHERE human_id = ? AND ({' OR '.join(['session_id IS ?'] * len(sessions))}) AND {where} ORDER BY seq", (self.person, *sessions, *with_))]

    def author(self, row, key=None, docs=None):
        """Who the source recorded, by their identifier: in the row, and in its own tables of it. What one of them says and another contradicts is not known."""
        links = json.loads(row.links)
        if row.source == 'core_originals':
            return self.by_core(row, links, docs) or module(UNKNOWN)
        id = links.get('input_id') if row.kind != 'original' else row.key
        if row.kind != 'original':  # of a voice that became words: who wrote the message that it is of
            links = self.said_by.get(id, {})
        role, channel = 'peer' if id in self.peers else links.get('role'), links.get('channel')
        nobody = module(f'{UNKNOWN}: {role} by {channel}' if role and role != 'human' else UNKNOWN)
        if row.source == 'general_deliveries':
            kind = self.general.get(row.key)
            return module(kind) if kind and kind == channel else nobody
        by, asked = self.authors.get(id, []), {self.requests[n] for to, n in self.routes.get(id, ()) if n in self.requests and key in (None, to)}
        if role == 'human' and channel != 'matrix':  # of what came over Matrix nobody is the person, as the core takes it
            source = 'conversation_inputs' if row.kind != 'original' else row.source
            return human(self.person) if not by and not asked and (source, id) in self.wrote and id in self.theirs else nobody
        if role != 'authored' or len(asked) > 1 or len(by) > 1:
            return nobody
        [by] = by or [{}]
        at = by.get('session') or {}
        where = f'{at["chat_id"]}:{at["thread_id"]}' if 'chat_id' in at and 'thread_id' in at else None
        if asked:
            [(request, caller)] = asked
            return module(f'session_request {request} from {caller}') if not by or (by.get('kind'), where) == ('session_request', caller) else nobody
        return module(by['kind'] + (f' from {where}' if where else '')) if by.get('kind') else nobody

    def links_of(self, row, said):
        """What an app reads beside its words: its links; the role of who wrote it, where the row says of the person what is not known to be theirs; and the block that
        its words do not have any more, if they have it in no other way."""
        links = json.loads(row.links)
        other = {'role': 'peer', 'author': called(said.author)} if row.kind == 'original' and links.get('role') == 'human' and said.author != human(self.person) else {}
        block = {'block': OPENS[1:] + row.text.rpartition(OPENS)[2].rstrip(SPACES)} if words_of(row) != row.text and links.get('claim') is None else {}
        return json.dumps({**links, **other, **block}, ensure_ascii=False, separators=(',', ':')) if other or block else row.links

    def by_core(self, row, links, docs):
        """Of what came to a core, its own document is the source's table. Of a message of a batch, the being that the row names."""
        its, name, heard = self.of_core(row, docs), links.get('author'), links.get('heard')
        if not its:
            return module(name if isinstance(name, str) else json.dumps({'heard': heard}, ensure_ascii=False)) if links.get('role') != 'human' and (name and name != TRIBE or heard) else None
        by = writer(its)
        if links.get('role') == 'human':
            return by if by['kind'] == 'human' and by != human(TRIBE) and links.get('channel') != 'matrix' and (its.get('envelope') or {}).get('author') != 'presumed' else None
        return by if (its.get('heard') == heard if heard else by == human(TRIBE) and name == TRIBE) else None

    @staticmethod
    def of_core(row, docs):
        """The document that a core wrote this row of, which is the source's own table of it, or {}. `docs`: of the core that its key names."""
        if not row.source.startswith('core_') or not docs:
            return {}
        return docs.all.get(row.key.split('/', 2)[2], {})

    def said(self, row, key=None, docs=None):
        """What the row has to say: the one value by which it is written and compared."""
        files = [{'name': f['name'], 'media_type': f['media_type'], 'bytes': f['bytes'], 'digest': f.get('digest') or f'sha256:{f["sha256"]}'}
                 for f in files_of(row) or has(self.of_core(row, docs)) or self.of_source(row)]
        return Said(self.author(row, key, docs) if spoken(row) else None, words_of(row), files,
                    {k: v for k, v in (self.of_core(row, docs).get('envelope') or {}).items() if k in ('author', 'forwarded', 'quoted', 'heard', 'on_heard') and v})

    def of_source(self, row):
        """The files that the source's own table names."""
        of = (row.source, row.key) if row.kind == 'original' else ('conversation_inputs', json.loads(row.links).get('input_id'))
        files = self.wrote.get(of, []) if spoken(row) else []
        return [{'name': f.get('name') or 'file', 'media_type': f.get('mime') or 'application/octet-stream', 'bytes': f.get('size') or 0, 'sha256': f['sha256']} for f in files if f.get('sha256')]

    # ---- where the words of each row are ---------------------------------

    def look(self, key, rows, docs, there):
        """{row: (what it has to say, where its words are, whether an entry says so)}."""
        found = {}
        for row in rows:
            said, held = self.said(row, key, docs if row.key.split('/', 2)[1:2] == [key] else None), there.get(key_of(row))
            reads = bool(said.words.strip() or said.files)
            # Also one that this put with nothing to read, where its entry says since then which document it is.
            by = bool(held and held['place'] and (not held['moved'] or not reads))
            found[row] = said, held['place'] if by else Place(key, 'original' if spoken(row) else 'delivery', moved_id(row)) if reads else None, by
        return found

    # ---- what a core gets ------------------------------------------------

    def bytes(self, file, but=None):
        """Where the bytes of a file are: where they are kept, where the entries stage them, or in the old engine; or None."""
        folders = self.kept, pathlib.Path(f'{self.flags}.files'), pathlib.Path(f'{self.store}.files'), self.texts / 'files'
        return next((path for folder in folders if folder != but and digest_of(path := folder / file['sha256']) == file['sha256']), None)

    def document(self, key, row, said):
        """What the source recorded of it, for the paired person alone."""
        at, id, links = ms(row.at), moved_id(row), json.loads(row.links)
        channel = links.get('channel') or ''
        common = {'id': id, 'conversation': key, 'text': said.words, 'audience': human(self.person)}
        if not spoken(row):
            notice = row.kind != 'reply' or links.get('kind') in ('notice', 'original_notice')
            return {**common, 'turn': None, 'covers': [], 'destination': {'surface': 'matrix' if over_matrix(row) else 'telegram', 'conversation': key, 'message': None},
                    'part': 0, 'parts': 1, 'kind': 'notice' if notice else 'answer', **({'file': {'path': said.files[0]['name'], **said.files[0]}} if said.files else {}),
                    'state': {'state': 'published', 'message': None, 'at': at}, 'created_at': at}
        surface = 'telegram' if channel.startswith('telegram:') else 'matrix' if channel == 'matrix' else 'web' if said.author['kind'] == 'human' else 'internal'
        return {**common, 'author': said.author, 'surface': surface, 'kind': {'kind': 'voice_transcript' if links.get('voice') else 'file' if said.files else 'text'}, 'attachments': said.files,
                'return_address': {'surface': surface, 'conversation': key, 'message': None}, 'receipts': {'reception': at, 'incorporation': None, 'publication': None},
                'obligation': {'owner': key, 'state': {'state': 'released'}}, 'refers_to': None, 'consultation': None, 'phase': {'phase': 'answered'}, 'attempts': [], 'declined_by': [],
                **({'envelope': {'chat_type': None, 'raw': None, **said.about}} if said.about else {})}

    def writes(self, key, docs, found):
        """[(kind, id, document)] that the core does not have as they are."""
        new = []
        for row, (said, place, by) in found.items():
            if place and not by:
                body = json.dumps(self.document(key, row, said), ensure_ascii=False, separators=(',', ':'))
                if docs.past.get((f'past_{place.doc}', place.id)) != body:
                    new.append((f'past_{place.doc}', place.id, body))
        return new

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
        """Fills the holes, and makes as its source what this wrote before. What an entry wrote stays as it is, but for where its words are if it did not know."""
        with contextlib.closing(sqlite3.connect(self.index, timeout=30, isolation_level=None)) as db:
            db.executemany('DELETE FROM stream WHERE seq = ? AND shown = ? AND moved = 1', [(seq, key) for seq in gone])  # text now
            for n in range(0, len(rows), CHUNK):
                db.execute('BEGIN IMMEDIATE')
                db.executemany('INSERT INTO stream(seq, kind, source, key, at, shown, core, doc, id, part, links, moved) VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1)'
                               ' ON CONFLICT DO NOTHING', [(r.seq, r.kind, r.source, r.key, r.at, key, *(place or (None,) * 4), links) for r, place, links in rows[n:n + CHUNK]])
                db.executemany('UPDATE stream SET at = ?, shown = ?, links = ?, core = ?, doc = ?, id = ?, part = ? WHERE seq = ? AND (source, key, kind) = (?, ?, ?) AND moved = 1',
                               [(r.at, key, links, *(place or (None,) * 4), r.seq, *key_of(r)) for r, place, links in rows[n:n + CHUNK]])
                db.executemany('UPDATE stream SET core = ?, doc = ?, id = ?, part = ? WHERE seq = ? AND (source, key, kind, at) = (?, ?, ?, ?) AND shown IS ? AND core IS NULL',
                               [(*place, r.seq, *key_of(r), r.at, key) for r, place, _ in rows[n:n + CHUNK] if place])
                db.execute('COMMIT')

    # ---- what stays as text ----------------------------------------------

    def line(self, row):
        said = self.said(row)
        by = said.author
        return {'seq': row.seq, 'time': row.at, 'author': ('person' if by == human(self.person) else by.get('name') or called(by)) if by else 'daimon' if row.kind == 'reply' else None, 'kind': row.kind,
                'text': words_of(row), 'files': files_of(row), 'source': row.source, 'key': row.key, 'links': json.loads(self.links_of(row, said))}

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
        wrong = self.documents(by)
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
                        self.compare(Row(*row), self.sessions.get(session), items.get(row[0]), shown.get(row[0]), topics, wrong, kept, ask, ends)
                until = first
        return ends

    def documents(self, by):
        """{number: (what of its document is not what its row has to say, what an app has to read beside its words)}, by the documents that the door reads."""
        found = {}
        for key in sorted(self.cores):
            with Memory.reads(self.cores[key][2]) as db:
                docs = Docs(db) if db else None
                for row, (said, place, by_entry) in self.look(key, self.rows(key), docs, by).items() if docs else ():
                    wrong = set()
                    if place and not by_entry:
                        doc = json.loads(docs.past.get((f'past_{place.doc}', place.id)) or 'null') if place.id not in docs.all else None
                        wrong = {what for what, right in {'author': doc.get('author') == said.author, 'audience': doc['audience'] == human(self.person), 'conversation': doc['conversation'] == key,
                                                          'files': {f['digest'] for f in has(doc)} == {f['digest'] for f in said.files}}.items() if not right} if doc else {'words'}
                        wrong |= {'words'} if (held := by.get(key_of(row))) and held['place'] != place else set()
                    found[row.seq] = wrong, by_entry, self.links_of(row, said)
        return found

    def compare(self, row, key, item, held, topics, documents, kept, ask, ends):
        ends['rows'] += 1
        if row.seq in kept:
            shown = held and held[0] == key_of(row) and row.seq in self.textual and held[1]['shown'] in self.cores
            ends['not out of where it was' if shown else 'as text' if kept[row.seq] else 'not as text'] += 1
            return
        if item is None or held is None or held[0] != key_of(row):
            ends['not there'] += 1
            return
        its, held = item.get('doc') or {}, held[1]
        wrong, by_entry, says = documents.get(row.seq, ({'words'}, False, row.links))
        links = json.loads(says)
        wrong = wrong | {what for what, right in {
            'kind or key': (item['kind'], item['source'], item['key']) == (row.kind, row.source, row.key), 'hour': item['at'] == row.at,
            'conversation': held['shown'] == key and item.get('topic') == topics.get(key, (None, None))[0],
            'author': all(its.get(name) == links.get(name) for name in ('role', 'heard', *(() if by_entry else ('author',)))),
            'links': by_entry or not held['moved'] or held['links'] == says,
            'words': (item.get('text') or '') == words_of(row) and not its.get('gone')}.items() if not right}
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
            ends['with no words' if not row.text.strip() else 'whole' if words_of(row) == row.text else 'without the block for the machine'] += 1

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
            for row, (said, place, by_entry) in found.items():
                held, links = by.get(key_of(row)), self.links_of(row, said)
                if not by_entry and (not held or held['moved'] and (held['at'], held['shown'], held['links'], held['place']) != (row.at, key, links, place) or place and not held['place']):
                    sown.append((row, place, links))
            gone = [held['seq'] for held in news.values() if held['moved'] and held['seq'] in self.textual]
            twice = {row for row, (said, place, by_entry) in found.items() if place and not by_entry and docs.has(row, said.words)}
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
        for row, (said, place, by_entry) in found.items():
            count = ends[f'{row.source} {row.kind}']
            count['by its entry' if by_entry else 'own document' if place else 'nothing to read'] += 1
            count['seen twice'] += row in twice
            self.unnamed(row, said)
        if lost:
            self.troubles.append(f'{key}: the index has {len(lost)} of its rows with another number, or their numbers for others: they are kept as text')
        return {'rows': len(rows), 'waits': waits, 'moved': len(new), 'sown': len(sown), 'number taken': len(lost)}, ends, lost

    def unnamed(self, row, said):
        """Counts the files that only the source's own table names."""
        if said.files and not files_of(row):
            self.only['rows'] += 1
            for file in said.files:
                self.only['files that are there yet' if self.bytes({'sha256': file['digest'].removeprefix('sha256:')}) else 'files that nobody has any more'] += 1

    def left(self, key):
        """What this wrote in a core, and no row of the index names any more: its row is of another conversation since then, or is text."""
        with Memory.reads(self.cores[key][2]) as db:
            if db is None:
                raise BlockingIOError
            past = set(db.execute("SELECT kind, id FROM docs WHERE kind LIKE 'past\\_%' ESCAPE '\\'"))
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
                    self.unnamed(row, self.said(row))
            ended = {which: (len(what[3]), self.text(*what, does)) for which, what in texts.items()}
            compared = {} if action == 'plan' else self.compared(texts, self.waits)
            if compared and stays:
                compared['not gone from where they were'] = stays
            files = {'only in their table': self.only, **({} if action == 'plan' else self.takes())}
        total = {what: sum(c.get(what, 0) for c in cores.values()) for what in ('rows', 'waits', 'moved', 'sown', 'number taken')}
        ways = sum(sources.values(), collections.Counter())
        return {'shown to others': self.others, 'ways': ways, 'files': files, 'total': {**total, 'as text': sum(n for n, _ in ended.values()), 'put away': len(self.away)}, 'compared': compared,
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
