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

WHAT A ROW HAS TO SAY is worked out once, in `said`, and only from what the source recorded: who wrote it, by their identifier (a row, and the source's own table of
it: the human of an input, the kind of a general delivery, the id of a session request), its words and its files. Where the two contradict each other, or nothing was
recorded, it is not known, and that is what is written. The words of an answer are those that the old engine published of it: without the block that it ends with for
the machine, by the very rule of that engine, which takes a whole one and leaves any other as it is. Where the links do not have that block as `claim`, they have it as
it was, as `block`: nothing that was recorded is lost.

WHERE THE WORDS OF A ROW ARE. A document that its core already has, only if the source's own id says that it is that row AND it has the same author, by the same
identifier, the same words and the same files: N of `topic_publications` is d-pubN-P, K of `general_deliveries` is o-general-K, a native message is the publication
whose source names it, a message is that of its update, of its id in the app or of its instruction, a notice that the new core handed over is that delivery, and what
a core wrote has its own id there. One whose author is not known is no other. Every other row with words or files has a document of its own (`its own`; where the core
has one with its id too, `its words are seen twice`). Rows that a key of the source joins (the answer of a turn, the objective of a goal) and say the same share it.

WHO SEES IT. Every document that this writes is for the paired person alone, also of a group: nothing is worked out from where something was written. What a core
already had keeps the audience that it has. `plan` counts, by conversation, what the old web showed to another person (`shown to others`); where there is any, `apply`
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
its row is not counted as kept; one that nobody has any more is counted apart.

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
PARTS = re.compile(r'((?:d-pub\d+|d-int-.+)-)0')  # crates/daimon-continuity-bridge/src/lib.rs, and `said` of crates/daimon-reception/src/cores.rs
BATCH = 'heartbeat messages'  # PEER_MESSAGES of crates/daimon-core/src/model.rs
TRIBE = 'tribe-member'  # TRIBE_MEMBER of the same
UNKNOWN = 'author unknown (the old engine recorded none)'
SPOKEN = 'conversation_inputs', 'interaction_voice_inputs'  # their statuses with words have those of who spoke
PEOPLE = 'interaction_sources', 'conversation_inputs'  # where the old engine has who wrote each
NATIVE = 'interaction_native_messages'
ANSWERS = NATIVE, 'interaction_results', 'turns'  # what the harness answered; what was published of it is in `topic_publications`
OPENS, CLOSES = '\n<daimon-result>', '</daimon-result>'
SPACES = '\t\n\x0b\x0c\r \x85\xa0\u1680\u2000\u2001\u2002\u2003\u2004\u2005\u2006\u2007\u2008\u2009\u200a\u2028\u2029\u202f\u205f\u3000'  # what Rust trims
EXCHANGES = 'portable_general_exchange', 'portable_topic_exchange', 'portable_entry_exchange'  # the publications that are the answer of their turn
NOTES = '\n[Gateway kept the Telegram ', "\n[Gateway kept the app's "  # crates/daimon-stream/src/words.rs, as the next one
TRIBE_NOTE = "\n\n[This is the paired human's own deliberate @ request"
CHUNK = 1000  # rows of the index in one transaction: the entries write it too
PAGE = 256  # STREAM_PAGE of crates/daimon-client/src/v1.rs
OVER_MATRIX = re.compile(r'[^/]*/[^/]*/matrix:(.+)')  # the obligation of what was sent; of a message that came, its id

Row = collections.namedtuple('Row', 'seq kind source key at links text')
Said = collections.namedtuple('Said', 'author words files')  # no author: the being; no files: what was recorded contradicts itself
Place = collections.namedtuple('Place', 'core doc id part', defaults=(None,))


def reading(path):
    db = sqlite3.connect(f'{path.resolve().as_uri()}?mode=ro', uri=True, timeout=30, isolation_level=None)
    return contextlib.closing(db)


def ms(at):
    return round(datetime.datetime.fromisoformat(at).timestamp() * 1000)


def key_of(row):
    return row.source, row.key, row.kind


def moved_id(row, docs=None):
    """What was sent over Matrix has the one that the core gives it (`DeliveryId::over_matrix`), which its entry may write in the row; but where the core has
    another document of that name."""
    if (sent := over_matrix(row)) and not (docs and f'm-{sent}' in docs.all):
        return f'm-{sent}'
    return f'{"o" if spoken(row) else "d"}-moved-{row.source}-{row.key}-{row.kind}'


def over_matrix(row):
    """The obligation of what the being sent over Matrix with its own hand, or None."""
    return (sent := OVER_MATRIX.fullmatch(row.key)) and sent[1] if (row.source, row.kind) == ('core_deliveries', 'reply') else None


def fact(row):
    """What the old store says with a key that it is, where another row may say the same."""
    links = json.loads(row.links)
    if row.source == 'turns' and row.kind == 'reply':
        return 'turn', row.key
    if row.kind == 'reply' and links.get('local_turn') is not None and (row.source == NATIVE or links.get('kind') in EXCHANGES):
        return 'turn', str(links['local_turn'])
    return ('goal', links['goal']) if row.source == 'gateway_goals' and links.get('goal') else None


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


def known(author):
    return author is None or not (author['kind'] == 'module' and author['name'].startswith(UNKNOWN))


def same(author, its):
    """Whether two records name the same author. A core that took a request of a session itself has its id and who asked apart."""
    if its and its['kind'] == 'session':
        its = module(f'session_request {its["request"]} from {its["id"]}')
    return author == its


class Docs:
    """What one core has: {id: (kind, document)} of what it keeps for itself, and of the past."""

    def __init__(self, db, person, key):
        if db.execute("SELECT value FROM meta WHERE key = 'schema'").fetchone() != ('1',):
            raise SystemExit('a core of another schema: nothing of it is read')
        self.person, self.key = person, key
        self.all, self.past, self.batch, self.came = {}, {}, {}, {}
        # What an earlier release wrote of a project's conversation stands over what is kept apart.
        for id, kind, body in db.execute("SELECT id, kind, body FROM docs WHERE kind IN ('original', 'delivery', 'project_original', 'project_delivery') ORDER BY kind LIKE 'project%' DESC, id"):
            self.all[id] = kind, body = kind.removeprefix('project_'), json.loads(body)
            if kind == 'original':
                if body.get('dedup'):
                    self.came[body['dedup']] = id
                if body['author'] == {'kind': 'module', 'name': BATCH}:
                    for message in mails(body['text']):
                        self.batch.setdefault(message, id)
        for id, kind, body in db.execute("SELECT id, kind, body FROM docs WHERE kind LIKE 'past\\_%' ESCAPE '\\'"):
            self.past[kind, id] = body

    def reads(self, id, part=None):
        """What the person reads there, as `Cores::text` of crates/daimon-reception/src/cores.rs, or None."""
        kind, doc = self.all.get(id, (None, {}))
        if kind == 'original':
            return mails(doc['text']).get(part, (None, None))[1] if part else written(doc)
        if kind != 'delivery' or not self.shows(doc):
            return None
        if not (name := PARTS.fullmatch(id)):
            return doc['text']
        rest = [self.reads(f'{name[1]}{n}') for n in range(1, doc['parts'])]
        return None if None in rest else ''.join([doc['text'], *rest])

    def shows(self, doc):
        return doc['audience'] in ({'kind': 'everyone'}, human(self.person))

    def wrong(self, id, part, said, row):
        """What of this document is not what the row has to say. Its words are apart: this does not look at them."""
        kind, doc = self.all[id]
        return {what for what, right in {
            'words': (kind == 'original') == spoken(row), 'conversation': doc.get('conversation') in (None, self.key), 'audience': self.shows(doc),
            'author': not spoken(row) or same(said.author, module(mails(doc['text']).get(part, (None, None))[0]) if part else writer(doc)),
            'files': said.files == (frozenset() if part else has(doc))}.items() if not right}

    def of_past(self, place):
        """One that this wrote, as the door finds it: only where the core has none of that name."""
        body = self.past.get((f'past_{place.doc}', place.id)) if place.id not in self.all else None
        return body and json.loads(body)


def writer(doc):
    """Its author, as the core takes it (`effective_author`): over Matrix a person is a member of the tribe, whatever an earlier entry wrote."""
    return human(TRIBE) if doc['author']['kind'] == 'human' and doc['surface'] == 'matrix' else doc['author']


def has(doc):
    return digests(doc.get('attachments') or ([doc['file']] if doc.get('file') else []))


def digests(files):
    return frozenset((f.get('digest') or f'sha256:{f.get("sha256")}') for f in files)


def digest_of(path):
    try:
        return hashlib.sha256(pathlib.Path(path).read_bytes()).hexdigest() if path else None
    except OSError:
        return None


def written(doc):
    """What a person wrote, without the notes that it has for the model: `written` of crates/daimon-stream/src/words.rs."""
    text = doc['text']
    if doc.get('attachments') and text.endswith(']') and (at := max(text.rfind(note) for note in NOTES)) >= 0:
        text = text[:at]
    return text.rpartition(TRIBE_NOTE)[0] or text if doc.get('surface') == 'matrix' else text


def mails(text):
    """{message: (who wrote it, its words)} of a batch: `mails` of crates/daimon-stream/src/words.rs. One with no words, or no author, is none."""
    found = {}
    for at in re.finditer(r'\n\n(?=\{\n)', text):
        with contextlib.suppress(ValueError):
            batch = json.JSONDecoder().raw_decode(text, at.end())[0]
            if str(batch.get('schema')).startswith('daimon.heartbeat-batch/'):
                for offer in batch.get('offers') or ():
                    source, name = offer.get('source') or {}, re.match(r'matrix(?:-inbox)?:', offer.get('key') or '')
                    words, by = source.get('text'), source.get('author')
                    if name and isinstance(words, str) and words.strip() and isinstance(by, dict) and isinstance(by.get('being_ref'), str):
                        found.setdefault(offer['key'][name.end():], (by['being_ref'], words))
                break
    return found


class Seed:
    def __init__(self, store, state, programs=None):
        self.store, self.index, self.cores, self.troubles = store, store.with_name(FILE), {}, []
        self.texts, self.programs, self.asleep, self.waits, self.left = store.with_name(TEXTS), programs, {}, set(), set()
        people, flags = set(), set()
        for path in sorted(state.glob('daimon-*/entry.json')):
            entry = json.loads(path.read_text())
            if pathlib.Path((entry.get('app_stream') or {}).get('store', '/')).resolve() != store.resolve():
                continue
            key, core = entry['conversation']['id'], pathlib.Path(entry['dir']) / 'core.sqlite'
            if not core.exists():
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
        self.native = collections.defaultdict(list)
        for id, source in db.execute("SELECT id, source FROM topic_publications WHERE source LIKE '[%' ORDER BY id"):
            with contextlib.suppress(ValueError, TypeError):
                self.native[':'.join(json.loads(source))].append(f'd-pub{id}-0')
        self.routes, self.updates = collections.defaultdict(list), {}
        for id, channel, event, update, instruction, session in db.execute('SELECT s.id, s.channel, s.event_id, s.update_id, i.id, i.session_id FROM interaction_sources s'
                                                                           ' LEFT JOIN interaction_instructions i ON i.input_id = s.id ORDER BY i.sequence, i.id'):
            self.updates[id] = update
            for name in (id, event) if channel == 'conversation' else (id,):
                self.routes[name] += [(self.sessions.get(session), instruction)] if instruction else []
        self.authors = dict(db.execute('SELECT input_id, doc FROM interaction_session_authors'))
        self.said_by = {key: json.loads(links) for key, links in db.execute("SELECT source_key, coalesce(doc, '{}') FROM integrator_stream WHERE kind = 'original' AND source = 'conversation_inputs'")}
        # What the source's own tables say of a row: the human of an input, and its files; who asked; of which kind it is; which delivery of a core a notice is.
        self.wrote = {('conversation_inputs', id): (str(human), event or '{}') for id, human, event in db.execute('SELECT id, human_id, doc FROM conversation_inputs')}
        inputs = {id: doc for (_, id), (_, doc) in self.wrote.items()}
        self.wrote |= {('interaction_sources', id): (str(human), inputs.get(event, '{}') if channel == 'conversation' else '{}')
                       for id, human, channel, event in db.execute('SELECT id, human_id, channel, event_id FROM interaction_sources')}
        self.requests = {instruction: (id, f'{chat}:{thread}') for id, chat, thread, instruction in db.execute('SELECT id, caller_chat, caller_topic, target_instruction FROM interaction_session_requests')}
        self.general = dict(db.execute('SELECT id, kind FROM general_deliveries'))
        self.handed = {str(id): tuple(of) for id, *of in db.execute("SELECT id, json_extract(details_json, '$.conversation'), json_extract(details_json, '$.new_core_delivery') FROM audit_log"
                                                                   " WHERE action = 'canonical_routing_notice' AND json_valid(details_json)")}
        # The web showed to a person the rows that are theirs and the conversations that they made, and no other (`integrator_stream` and `bindings` of dashboard/provider.py).
        self.others = collections.Counter()
        for chat, thread, count in db.execute('SELECT s.chat_id, s.thread_id, count(*) FROM integrator_stream i JOIN sessions s ON s.id = i.session_id'
                                              ' WHERE i.human_id != ?1 OR s.creator_user_id != ?1 GROUP BY 1, 2', (int(self.person),)):
            self.others[f'{chat}:{thread}'] += count
        for chat, thread in db.execute('SELECT chat_id, thread_id FROM sessions WHERE creator_user_id != ?', (int(self.person),)):
            self.others[f'{chat}:{thread}'] += 0  # also with no row: its harness's own history
        self.held = dict(db.execute('SELECT session_id, count(*) FROM integrator_stream WHERE human_id = ? GROUP BY 1', (self.person,)))

    def rows(self, key):
        return self.of([id for id, of in self.sessions.items() if of == key])

    def of(self, sessions, where='1', *with_):
        """The rows of these sessions; of [None], those of none."""
        return [Row(*r) for r in self.old.execute("SELECT seq, kind, source, source_key, at, coalesce(doc, '{}'), coalesce(whole, text, '') FROM integrator_stream"
                                                  f" WHERE human_id = ? AND ({' OR '.join(['session_id IS ?'] * len(sessions))}) AND {where} ORDER BY seq", (self.person, *sessions, *with_))]

    def author(self, row, key=None, docs=None):
        """Who the source recorded, by their identifier: in the row, and in its own table of it. What one of them says and the other contradicts is not known."""
        links = json.loads(row.links)
        id = links.get('input_id') if row.kind != 'original' else row.key
        if row.kind != 'original':  # of a voice that became words: who wrote the message that it is of
            links = self.said_by.get(id, {})
        role, channel = links.get('role'), links.get('channel')
        nobody = module(f'{UNKNOWN}: {role} by {channel}' if role else UNKNOWN)
        by, asked = json.loads(self.authors.get(id, '{}')), {self.requests[n] for to, n in self.routes.get(id, ()) if n in self.requests and key in (None, to)}
        if row.source == 'core_originals':
            return self.by_core(row, links, docs) or nobody
        if row.source == 'general_deliveries':
            kind = self.general.get(row.key, channel)
            return module(kind) if kind and kind == channel else nobody
        if role == 'human':
            source = 'conversation_inputs' if row.kind != 'original' else row.source
            return human(self.person) if not by and not asked and self.wrote.get((source, id), (None,))[0] == self.person else nobody
        at = by.get('session') or {}
        where = f'{at["chat_id"]}:{at["thread_id"]}' if 'chat_id' in at and 'thread_id' in at else None
        if role != 'authored' or len(asked) > 1:
            return nobody
        if asked:
            [(request, caller)] = asked
            return module(f'session_request {request} from {caller}') if not by or (by.get('kind'), where) == ('session_request', caller) else nobody
        return module(by['kind'] + (f' from {where}' if where else '')) if by.get('kind') else nobody

    def links_of(self, row, key=None):
        """Its links; where the source's own table does not say that the person wrote it, not as what they wrote; and the block that its words do not have any more,
        if they have it in no other way."""
        links = json.loads(row.links)
        other = {'role': 'peer', 'author': UNKNOWN} if row.source in PEOPLE and links.get('role') == 'human' and self.author(row, key) != human(self.person) else {}
        block = {'block': OPENS[1:] + row.text.rpartition(OPENS)[2].rstrip(SPACES)} if words_of(row) != row.text and links.get('claim') is None else {}
        return json.dumps({**links, **other, **block}, ensure_ascii=False, separators=(',', ':')) if other or block else row.links

    def by_core(self, row, links, docs):
        """Of what came to a core, its own document is the source's table: the row says of it that it is of a person, of a member of the tribe, of what was heard, or
        of the being that it names."""
        core, its = row.key.split('/', 2)[1], self.of_core(row, docs)
        by, name, heard = writer(its) if its else {}, links.get('author'), links.get('heard')
        if links.get('role') == 'human':
            return by if by.get('kind') == 'human' and by != human(TRIBE) else human(self.person) if not its and links.get('channel') == f'telegram:{core}' and core.startswith(f'{self.person}:') else None
        if its and not (its.get('heard') == heard if heard else by == human(TRIBE) and name == TRIBE):
            return None
        return by if its else module(name if isinstance(name, str) else json.dumps({'heard': heard}, ensure_ascii=False)) if name and name != TRIBE or heard else None

    @staticmethod
    def of_core(row, docs):
        """The document that a core wrote this row of, which is the source's own table of it, or {}."""
        if not row.source.startswith('core_') or not docs:
            return {}
        _, core, local = row.key.split('/', 2)
        return docs.all.get(local, (None, {}))[1] if core == docs.key else {}

    def said(self, row, key=None, docs=None):
        """What the row has to say: the one value by which it is joined, written and compared."""
        mine, its = digests(files_of(row)), has(self.of_core(row, docs)) or digests(self.of_source(row))
        return Said(self.author(row, key, docs) if spoken(row) else None, words_of(row), None if mine and its and mine != its else mine or its)

    def of_source(self, row):
        """The files that the source's own table names."""
        of = (row.source, row.key) if row.kind == 'original' else ('conversation_inputs', json.loads(row.links).get('input_id'))
        files = json.loads(self.wrote.get(of, (None, '{}'))[1]).get('files') or [] if spoken(row) else []
        return [{'name': f.get('name') or 'file', 'media_type': f.get('mime') or 'application/octet-stream', 'bytes': f.get('size') or 0, 'sha256': f['sha256']} for f in files if f.get('sha256')]

    # ---- where the words of each row are ---------------------------------

    def by_id(self, key, row, docs):
        """[(document of this core, which message of it)] that the source's own id names."""
        if row.source.startswith('core_'):
            _, core, local = row.key.split('/', 2)
            if row.kind == 'status' or core != key:
                return []  # the ids of a core are its own: here they would name something else
            if over_matrix(row):
                return [(moved_id(row), None)]
            message = local.removeprefix('matrix:')
            return [(docs.batch.get(message), message)] if message != local else [(local, None)]
        if row.source in ('interaction_sources', 'conversation_inputs'):
            id, update = json.loads(row.links).get('input_id') or row.key, self.updates.get(row.key)
            ids = [f'o-web-{id}', docs.came.get(f'web:{id}')] if row.source == 'conversation_inputs' else [f'o-tg{update}', docs.came.get(f'tg:{update}')] if update is not None else []
            for to, n in self.routes[id]:
                ids += [f'o-instr-{n}', docs.came.get(f'instruction:{n}')] if to == key else []
        else:
            ids = {'audit_log': [id for to, id in [self.handed.get(row.key, (None, None))] if to == key and id], 'topic_publications': [f'd-pub{row.key}-0'], 'general_deliveries': [f'o-general-{row.key}'], NATIVE: self.native.get(row.key, [])}.get(row.source, [])
        return [(id, None) for id in ids]

    def place(self, key, row, docs):
        """(how, where): the document that it has by its id, if it is what the row has to say; else its own; none where it has nothing to read."""
        said, twice = self.said(row, key, docs), False
        for id, part in self.by_id(key, row, docs):
            if id in docs.all and (text := docs.reads(id, part)) is not None:
                if known(said.author) and text == said.words and not docs.wrong(id, part, said, row):
                    return 'by its id, in parts' if PARTS.fullmatch(id) and docs.all[id][1]['parts'] > 1 else 'by its id', Place(key, docs.all[id][0], id, part)
                twice = True
        if said.words.strip() or said.files != frozenset():
            return 'its own, and its words are seen twice' if twice else 'its own', Place(key, 'original' if spoken(row) else 'delivery', moved_id(row, docs))
        return 'nothing to read', None

    def places(self, key, rows, docs, there):
        """{row: (how, where)}. What an entry wrote of its own rows is as it wrote it."""
        found, facts = {}, {}
        for row in sorted(rows, key=lambda r: r.source == 'turns'):  # the messages that gave the answer of a turn go before the turn
            held = there.get(key_of(row))
            how, place = ('by its entry', held['place']) if held and held['place'] and not held['moved'] else self.place(key, row, docs)
            if place and (of := fact(row)) and (one := facts.setdefault((of, self.said(row, key, docs)), place)) != place:
                how, place = 'that of a row with its key', one
            found[row] = how, place
        return found

    # ---- what a core gets ------------------------------------------------

    def bytes(self, file, but=None):
        """Where the bytes of a file are: where they are kept, where the entries stage them, or in the old engine; or None."""
        folders = self.kept, pathlib.Path(f'{self.flags}.files'), pathlib.Path(f'{self.store}.files'), self.texts / 'files'
        return next((path for folder in folders if folder != but and digest_of(path := folder / file['sha256']) == file['sha256']), None)

    def document(self, key, row, docs):
        """What the source recorded of it, for the paired person alone."""
        at, id, links, said = ms(row.at), moved_id(row, docs), json.loads(row.links), self.said(row, key, docs)
        channel = links.get('channel') or ''
        common = {'id': id, 'conversation': key, 'text': said.words, 'audience': human(self.person)}
        files = [{'name': f['name'], 'media_type': f['media_type'], 'bytes': f['bytes'], 'digest': f'sha256:{f["sha256"]}'} for f in files_of(row) or self.of_source(row)]
        if not spoken(row):
            notice = row.kind != 'reply' or links.get('kind') in ('notice', 'original_notice')
            return {**common, 'turn': None, 'covers': [], 'destination': {'surface': 'matrix' if over_matrix(row) else 'telegram', 'conversation': key, 'message': None},
                    'part': 0, 'parts': 1, 'kind': 'notice' if notice else 'answer', **({'file': {'path': files[0]['name'], **files[0]}} if files else {}),
                    'state': {'state': 'published', 'message': None, 'at': at}, 'created_at': at}
        surface = 'telegram' if channel.startswith('telegram:') else 'matrix' if channel == 'matrix' else 'web' if said.author['kind'] == 'human' else 'internal'
        return {**common, 'author': said.author, 'surface': surface, 'kind': {'kind': 'voice_transcript' if links.get('voice') else 'file' if files else 'text'}, 'attachments': files,
                'return_address': {'surface': surface, 'conversation': key, 'message': None}, 'receipts': {'reception': at, 'incorporation': None, 'publication': None},
                'obligation': {'owner': key, 'state': {'state': 'released'}}, 'refers_to': None, 'consultation': None, 'phase': {'phase': 'answered'}, 'attempts': [], 'declined_by': []}

    def writes(self, key, docs, found):
        """[(kind, id, document)] that the core does not have as they are."""
        new = []
        for row, (how, place) in found.items():
            if how.startswith('its own'):
                body = json.dumps(self.document(key, row, docs), ensure_ascii=False, separators=(',', ':'))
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
        if not self.index.exists():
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
        """{conversation: what the apps call it} of those that the index knows."""
        if not self.index.exists():
            return {}
        with reading(self.index) as db:
            there = db.execute("SELECT 1 FROM sqlite_schema WHERE name = 'conversations'").fetchone()
            return dict(db.execute('SELECT id, topic FROM conversations')) if there else {}

    def tell(self, does):
        """What the index has to know of each conversation that has an entry or history and is not there. One that may run is left to its own entry, which
        tells where it answers; another is held closed meanwhile. {how: how many}."""
        ends, there = collections.Counter(), self.told()
        for key in sorted({*self.cores, *self.asleep, *(self.sessions[id] for id in self.held if id in self.sessions)}):
            session, native, title = self.about.get(key, (None, None, None))
            _, entry, core = self.cores.get(key) or self.asleep.get(key) or (None, None, None)
            # With no entry there is no core: this names one that is not there, which is how a reader knows that.
            core = core or self.texts / f'{key.replace(":", "_")}.sqlite'
            one = {'id': key, 'session': session, 'native': native, 'store': str(core), 'name': title or (entry or {}).get('conversation', {}).get('name') or key}
            if key in there:
                ends['there'] += 1
                continue
            if not does:
                ends['to tell'] += 1
                continue
            with self.closed(key) if entry else contextlib.nullcontext() as why:
                if why:
                    self.troubles.append(f'{key}: the index does not know it, and {why}: its entry tells it as it starts on this release')
                    ends['left to its entry'] += 1
                    self.left.add(key)
                elif key in self.told():
                    ends['there'] += 1
                else:
                    self.knows(one)
                    ends['told'] += 1
        return ends

    def puts_away(self):
        """As of the last thing that was said there until now: it is away with all that, and what comes later brings it back (`Door::away`)."""
        flags = pathlib.Path(self.flags)
        said = {one['conversation']: one['at'] for one in json.loads(self.asks('daimon-engine-flag', flags, 'put-away'))} if flags.exists() else {}
        last = dict(self.old.execute("SELECT session_id, max(at) FROM integrator_stream WHERE human_id = ? AND kind != 'status' GROUP BY 1", (self.person,)))
        for chat, thread, away, at in self.away:
            key, at = f'{chat}:{thread}', ms(at)
            if said.get(key, -1) < at:  # else they said it, or something else, since
                at = max([at, *(ms(last[id]) + 1 for id, of in self.sessions.items() if of == key and id in last)]) if away else at
                self.asks('daimon-engine-flag', flags, 'put-away', key, 'yes' if away else 'no', self.person, at)

    def sow(self, key, rows):
        """Fills the holes, and makes as its source what this wrote before. What an entry wrote stays as it is, but for where its words are if it did not know."""
        with contextlib.closing(sqlite3.connect(self.index, timeout=30, isolation_level=None)) as db:
            for n in range(0, len(rows), CHUNK):
                db.execute('BEGIN IMMEDIATE')
                db.executemany('INSERT INTO stream(seq, kind, source, key, at, shown, core, doc, id, part, links, moved) VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1)'
                               ' ON CONFLICT DO NOTHING', [(r.seq, r.kind, r.source, r.key, r.at, key, *(place or (None,) * 4), self.links_of(r, key)) for r, place in rows[n:n + CHUNK]])
                db.executemany('UPDATE stream SET at = ?, shown = ?, links = ?, core = ?, doc = ?, id = ?, part = ? WHERE seq = ? AND (source, key, kind) = (?, ?, ?) AND moved = 1',
                               [(r.at, key, self.links_of(r, key), *(place or (None,) * 4), r.seq, *key_of(r)) for r, place in rows[n:n + CHUNK]])
                db.executemany('UPDATE stream SET core = ?, doc = ?, id = ?, part = ? WHERE seq = ? AND (source, key, kind, at) = (?, ?, ?, ?) AND shown IS ? AND core IS NULL',
                               [(*place, r.seq, *key_of(r), r.at, key) for r, place in rows[n:n + CHUNK] if place])
                db.execute('COMMIT')

    # ---- what stays as text ----------------------------------------------

    def line(self, row):
        by = self.said(row).author
        return {'seq': row.seq, 'time': row.at, 'author': ('person' if by['kind'] == 'human' else by['name']) if by else 'daimon' if row.kind == 'reply' else None, 'kind': row.kind,
                'text': words_of(row), 'files': files_of(row), 'source': row.source, 'key': row.key, 'links': json.loads(self.links_of(row))}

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

    def compared(self, texts, waits):
        """Each row of the old store against what an app is given of it, or against its line as text. {what: how many}; what begins with `not ` is wrong."""
        ends, topics, shown = collections.Counter(), self.told(), {}
        kept, by = {}, self.there()
        wrong = self.documents(by)
        for name, _, _, rows in texts.values():
            path = self.texts / f'{name}.jsonl'
            lines = {line['seq']: line for line in self.lines(path)} if path.exists() else {}
            for row in rows:
                kept[row.seq] = lines.get(row.seq) == self.line(row) and all(digest_of(self.texts / 'files' / f['sha256']) or not self.bytes(f) for f in files_of(row))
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
                    if row[0] in waits or self.sessions.get(session) in self.left:  # the door knows none of these yet
                        ends.update(('rows', 'waits'))
                    else:
                        self.compare(Row(*row), self.sessions.get(session), items.get(row[0]), shown.get(row[0]), topics, wrong, kept, ask, ends)
                until = first
        return ends

    def documents(self, by):
        """{number: what of its document is not what its row has to say}, by the documents that the door reads: also of those that were joined, and of what an entry wrote."""
        wrong, beside = {}, collections.defaultdict(list)

        def look(docs, key, row, place):
            said = self.said(row, key, docs)
            if place.id in docs.all:
                wrong[row.seq] = docs.wrong(place.id, place.part, said, row) - {'conversation'}
            elif not (doc := docs.of_past(place)):
                wrong[row.seq] = {'words'}
            else:
                wrong[row.seq] = {what for what, right in {
                    'author': doc.get('author') == said.author, 'audience': doc['audience'] == human(self.person),
                    'files': has(doc) == digests(files_of(row) or self.of_source(row))}.items() if not right}
        for key in [*sorted(self.cores), None]:
            if key is None:  # of another core than that of the conversation where they are seen
                for of, rows in beside.items():
                    with Memory.reads(self.cores[of][2]) as db:
                        docs = Docs(db, self.person, of) if db else None
                        for at, row, place in rows if docs else ():
                            look(docs, at, row, place)
                break
            with Memory.reads(self.cores[key][2]) as db:
                docs = Docs(db, self.person, key) if db else None
                for row in self.rows(key) if docs else ():
                    if (held := by.get(key_of(row))) and (place := held['place']):
                        if place.core == key:
                            look(docs, key, row, place)
                        elif place.core in self.cores:
                            beside[place.core].append((key, row, place))
        return wrong

    def compare(self, row, key, item, held, topics, documents, kept, ask, ends):
        ends['rows'] += 1
        if row.seq in kept:
            ends['as text' if kept[row.seq] else 'not as text'] += 1
            return
        if item is None or held is None or held[0] != key_of(row):
            ends['not there'] += 1
            return
        its, held = item.get('doc') or {}, held[1]
        says = self.links_of(row, key) if held['moved'] else row.links
        links = json.loads(says)
        wrong = {what for what, right in {
            'kind or key': (item['kind'], item['source'], item['key']) == (row.kind, row.source, row.key), 'hour': item['at'] == row.at,
            'conversation': held['shown'] == key and item.get('topic') == topics.get(key),
            'author': all(its.get(name) == links.get(name) for name in ('role', 'author', 'heard')), 'links': not held['moved'] or held['links'] == says,
            'words': (item.get('text') or '') == words_of(row) and not its.get('gone')}.items() if not right}
        wrong |= documents.get(row.seq, {'words'} if held['place'] else set())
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
            docs, by, numbers = Docs(db, self.person, key), self.by, self.numbers
            news = self.there('shown IS ?', key)  # its entry may have written since
            by.update(news)
            numbers.update({held['seq']: of for of, held in news.items()})
            lost = {row for row in rows if numbers.get(row.seq, key_of(row)) != key_of(row) or key_of(row) in by and by[key_of(row)]['seq'] != row.seq}
            found = self.places(key, [row for row in rows if row not in lost], docs, by)
            sown = []
            for row, (_, place) in found.items():
                held = by.get(key_of(row))
                if not held or held['moved'] and (held['at'], held['shown'], held['links'], held['place']) != (row.at, key, self.links_of(row, key), place) or place and not held['place']:
                    sown.append((row, place))
            return sorted(lost), found, sown, self.writes(key, docs, found)
        with Memory.reads(core) as db:
            if db is None:
                self.troubles.append(f'{key}: its core cannot be read now')
                self.waits |= {row.seq for row in rows}
                return {'rows': len(rows), 'waits': len(rows)}, {}, []
            lost, found, sown, new = look(db)
        waits = 0
        if does and (new or sown):
            with self.closed(key) as why:
                if why:
                    self.troubles.append(f'{key}: not written, {why}')
                    waits = len(sown)
                    self.waits |= {row.seq for row, _ in sown}
                else:
                    with contextlib.closing(sqlite3.connect(core, timeout=30, isolation_level=None)) as db:
                        lost, found, sown, new = look(db)  # it may have served since
                        self.put(db, new)
                    self.sow(key, sown)
        ends = collections.defaultdict(collections.Counter)
        for row, (how, _) in found.items():
            ends[f'{row.source} {row.kind}'][how] += 1
        if lost:
            self.troubles.append(f'{key}: the index has {len(lost)} of its rows with another number, or their numbers for others: they are kept as text')
        return {'rows': len(rows), 'waits': waits, 'moved': len(new), 'sown': len(sown), 'number taken': len(lost)}, ends, lost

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
            conversations, texts = self.tell(does), self.as_text(lost)
            ended = {which: (len(what[3]), self.text(*what, does)) for which, what in texts.items()}
            compared = {} if action == 'plan' else self.compared(texts, self.waits)
            files = {} if action == 'plan' else self.takes()
        total = {what: sum(c.get(what, 0) for c in cores.values()) for what in ('rows', 'waits', 'moved', 'sown', 'number taken')}
        ways = collections.Counter()
        for counts in sources.values():
            for how, count in counts.items():
                ways['joined' if how.startswith('by its id') else 'own document' if how.startswith('its own') else how] += count
                ways['seen twice'] += count if how.endswith('seen twice') else 0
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
    said = Seed(a.store, a.state, a.bin).run(a.action)
    print(json.dumps(said, indent=1, sort_keys=True))
    if any(what.startswith('not ') for what in said['compared']):
        return 4
    return 3 if a.action != 'plan' and said['troubles'] else 0


if __name__ == '__main__':
    sys.exit(main())
