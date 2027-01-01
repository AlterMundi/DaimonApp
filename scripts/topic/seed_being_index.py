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

WHERE THE WORDS OF A ROW ARE. A document that its core already has, only if the source's own id says that it is that row AND the person reads there what the row
says, by the same author, with its files: N of `topic_publications` is d-pubN-P, K of `general_deliveries` is o-general-K, a native message is the publication
whose source names it, a message is that of its update, of its id in the app or of its instruction, and what a core wrote has its own id there. That the words
are equal proves nothing. Every other row with words or files has a document of its own (`its own`), with what the source records: one whose author it does not
record is of nobody known, never of the person. Rows that a key of the source joins (the answer of a turn, the objective of a goal) and say the same share it.

THE PAST IS PAST. Those documents are of kinds of their own (`past_original`, `past_delivery`), which no rule of a core reads, of this release or of an earlier
one: who reads them is the door of the apps (crates/daimon-reception/src/cores.rs) and the record that a conversation reads of itself
(crates/daimon-core/src/history.rs). No other document is written, nor its hour: when it happened is in the index.

What the index does not have is kept as text, a file of `history-as-text/` beside STORE for each conversation: the rows of one with no core, those of a session
that is not there any more, what came to no conversation, and a row whose number the index has for another. The first line says which it is, its title and how
many rows; each other line is a row with all that the source says of it. Each file is written whole beside and renamed, and never made smaller. In `files/` there
are the bytes of every file that a row names, which the old engine and the entries keep for some time only.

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
UNKNOWN = 'author unknown (the old engine recorded none)'
SPOKEN = 'conversation_inputs', 'interaction_voice_inputs'  # their statuses with words have those of who spoke
NATIVE = 'interaction_native_messages'
LABELS = 'Encargo de', 'Request from'  # encargo_text of src/app/topic_publications.rs
RESULT = '<daimon-result>', '</daimon-result>'
EXCHANGES = 'portable_general_exchange', 'portable_topic_exchange', 'portable_entry_exchange'  # the publications that are the answer of their turn
NOTES = '\n[Gateway kept the Telegram ', "\n[Gateway kept the app's "  # crates/daimon-stream/src/words.rs, as the next one
TRIBE_NOTE = "\n\n[This is the paired human's own deliberate @ request"
CHUNK = 1000  # rows of the index in one transaction: the entries write it too
PAGE = 256  # STREAM_PAGE of crates/daimon-client/src/v1.rs
OVER_MATRIX = re.compile(r'[^/]*/[^/]*/matrix:(.+)')  # the obligation of what was sent; of a message that came, its id

Row = collections.namedtuple('Row', 'seq kind source key at links text')
Place = collections.namedtuple('Place', 'core doc id part', defaults=(None,))


def reading(path):
    db = sqlite3.connect(f'{path.resolve().as_uri()}?mode=ro', uri=True, timeout=30, isolation_level=None)
    return contextlib.closing(db)


def ms(at):
    return round(datetime.datetime.fromisoformat(at).timestamp() * 1000)


def key_of(row):
    return row.source, row.key, row.kind


def moved_id(row):
    """What was sent over Matrix has the one that the core gives it (`DeliveryId::over_matrix`), which its entry may write in the row."""
    if sent := over_matrix(row):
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


def alike(row, text):
    """How what the person reads there is what the row says, or None. The old engine shows in another way two things that it says elsewhere too: the heading of a
    handoff has the same name in other words, and the block that a native message ends with for the machine is the `claim` of its links."""
    mine, its = row.text.strip(), text.strip()
    if mine == its:
        return 'whole'
    heading, _, rest = row.text.partition('\n\n')
    if row.source == 'topic_publications' and heading.startswith('Handoff from #') and its in [f'{label} #{heading.removeprefix("Handoff from #")}: {rest}'.strip() for label in LABELS]:
        return 'another heading'
    if row.source == NATIVE and mine.endswith(RESULT[1]) and mine[:mine.rfind(RESULT[0])].strip() == its:
        return 'with no block for the machine'
    return None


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
        self.bytes = {digest for digest, in db.execute('SELECT digest FROM files')}

    def reads(self, id, part=None):
        """What the person reads there, as `Cores::text` of crates/daimon-reception/src/cores.rs, or None."""
        kind, doc = self.all.get(id, (None, {}))
        if kind == 'original':
            return mails(doc['text']).get(part) if part else written(doc)
        if kind != 'delivery' or doc['audience'] not in ({'kind': 'everyone'}, {'kind': 'human', 'id': self.person}):
            return None
        if not (name := PARTS.fullmatch(id)):
            return doc['text']
        rest = [self.reads(f'{name[1]}{n}') for n in range(1, doc['parts'])]
        return None if None in rest else ''.join([doc['text'], *rest])

    def is_of(self, row, id, author):
        """Whether it is of this conversation, and by whom the source says."""
        kind, doc = self.all[id]
        if doc.get('conversation', self.key) != self.key or (kind == 'original') != spoken(row):
            return False
        if kind == 'delivery':
            return True
        by = doc['author']
        return by['kind'] == 'human' if author['kind'] == 'human' else by != {'kind': 'human', 'id': self.person}

    def opens(self, id, file):
        """Whether the person can open this file there."""
        kind, doc = self.all[id]
        named = [f for f in (doc.get('attachments') or [] if kind == 'original' else [doc.get('file') or {}]) if f.get('digest') == f'sha256:{file["sha256"]}']
        return bool(named) and (named[0]['digest'] in self.bytes or digest_of(named[0].get('kept_at')) == file['sha256'])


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
    """{message: its words} of a batch: `mails` of crates/daimon-stream/src/words.rs. One with no words, or no author, is none."""
    found = {}
    for at in re.finditer(r'\n\n(?=\{\n)', text):
        with contextlib.suppress(ValueError):
            batch = json.JSONDecoder().raw_decode(text, at.end())[0]
            if str(batch.get('schema')).startswith('daimon.heartbeat-batch/'):
                for offer in batch.get('offers') or ():
                    source, name = offer.get('source') or {}, re.match(r'matrix(?:-inbox)?:', offer.get('key') or '')
                    words, by = source.get('text'), source.get('author')
                    if name and isinstance(words, str) and words.strip() and isinstance(by, dict) and isinstance(by.get('being_ref'), str):
                        found.setdefault(offer['key'][name.end():], words)
                break
    return found


class Seed:
    def __init__(self, store, state, programs=None):
        self.store, self.index, self.cores, self.troubles = store, store.with_name(FILE), {}, []
        self.texts, self.programs, self.asleep, self.waits = store.with_name(TEXTS), programs, {}, set()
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
        self.held = dict(db.execute('SELECT session_id, count(*) FROM integrator_stream WHERE human_id = ? GROUP BY 1', (self.person,)))

    def rows(self, key):
        return self.of([id for id, of in self.sessions.items() if of == key])

    def of(self, sessions, where='1', *with_):
        """The rows of these sessions; of [None], those of none."""
        return [Row(*r) for r in self.old.execute("SELECT seq, kind, source, source_key, at, coalesce(doc, '{}'), coalesce(whole, text, '') FROM integrator_stream"
                                                  f" WHERE human_id = ? AND ({' OR '.join(['session_id IS ?'] * len(sessions))}) AND {where} ORDER BY seq", (self.person, *sessions, *with_))]

    def author(self, row):
        """Who the source says: the person only where it says so."""
        links = json.loads(row.links)
        if row.kind != 'original':  # of a voice that became words: who wrote the message that it is of
            links = self.said_by.get(links.get('input_id'), {})
        if links.get('role') == 'human':
            return {'kind': 'human', 'id': self.person}
        if links.get('author') or links.get('heard'):
            return {'kind': 'module', 'name': links['author'] if isinstance(links.get('author'), str) else json.dumps(links.get('author') or {'heard': links['heard']}, ensure_ascii=False)}
        by = json.loads(self.authors.get(row.key, '{}'))
        at = by.get('session') or {}
        where = f' from {at["chat_id"]}:{at["thread_id"]}' if 'chat_id' in at and 'thread_id' in at else ''
        if by.get('kind'):
            return {'kind': 'module', 'name': by['kind'] + where}
        return {'kind': 'module', 'name': f'{UNKNOWN}: {links["role"]} by {links.get("channel")}' if links.get('role') else UNKNOWN}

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
            ids = {'topic_publications': [f'd-pub{row.key}-0'], 'general_deliveries': [f'o-general-{row.key}'], NATIVE: self.native.get(row.key, [])}.get(row.source, [])
        return [(id, None) for id in ids]

    def place(self, key, row, docs):
        """(how, where): the document that it has by its id, if the person reads there this row; else its own; none where it has nothing to read."""
        for id, part in self.by_id(key, row, docs):
            if id in docs.all and docs.is_of(row, id, self.author(row)) and (text := docs.reads(id, part)) is not None and alike(row, text):
                lacks = [f for f in files_of(row) if not docs.opens(id, f)]
                if row.source.startswith('core_') or not any(self.bytes(f) for f in lacks):
                    return 'by its id, in parts' if PARTS.fullmatch(id) and docs.all[id][1]['parts'] > 1 else 'by its id', Place(key, docs.all[id][0], id, part)
        if row.text.strip() or files_of(row):
            return 'its own', Place(key, 'original' if spoken(row) else 'delivery', moved_id(row))
        return 'nothing to read', None

    def places(self, key, rows, docs, there):
        """{row: (how, where)}. What an entry wrote of its own rows is as it wrote it."""
        found, facts = {}, {}
        for row in sorted(rows, key=lambda r: r.source == 'turns'):  # the messages that gave the answer of a turn go before the turn
            held = there.get(key_of(row))
            how, place = ('by its entry', held['place']) if held and held['place'] and not held['moved'] else self.place(key, row, docs)
            if place and (of := fact(row)) and (one := facts.setdefault((of, row.text.strip()), place)) != place:
                how, place = 'that of a row with its key', one
            found[row] = how, place
        return found

    # ---- what a core gets ------------------------------------------------

    def bytes(self, file):
        """Where the bytes of a file are for good (the second: and from where they have to be copied), or None."""
        sha256, kept = file['sha256'], self.texts / 'files' / file['sha256']
        for path in (kept, *(pathlib.Path(f'{store}.files') / sha256 for store in (self.store, self.flags))):  # `gateway_files` of crates/daimon-engine-flag/src/gateway.rs
            if digest_of(path) == sha256:
                return kept, path
        return None

    def document(self, key, row):
        """What the source records of it. It is for the person, whose row it is; for all of a group only where it is known that it was written there."""
        at, id, links = ms(row.at), moved_id(row), json.loads(row.links)
        channel = links.get('channel') or ''
        shown = not key.startswith(f'{self.person}:') and (row.source == 'topic_publications' or channel.startswith('telegram:'))
        common = {'id': id, 'conversation': key, 'text': row.text, 'audience': {'kind': 'everyone'} if shown else {'kind': 'human', 'id': self.person}}
        if not spoken(row):
            return {**common, 'turn': None, 'covers': [], 'destination': {'surface': 'matrix' if over_matrix(row) else 'telegram', 'conversation': key, 'message': None},
                    'part': 0, 'parts': 1, 'kind': 'answer' if row.source in ('turns', NATIVE) else 'notice', 'state': {'state': 'published', 'message': None, 'at': at}, 'created_at': at}
        author = self.author(row)
        surface = 'telegram' if channel.startswith('telegram:') else 'matrix' if channel == 'matrix' else 'web' if author['kind'] == 'human' else 'internal'
        files = [{'name': f['name'], 'media_type': f['media_type'], 'bytes': f['bytes'], 'digest': f'sha256:{f["sha256"]}', **({'kept_at': str(kept[0])} if (kept := self.bytes(f)) else {})}
                 for f in files_of(row)]
        return {**common, 'author': author, 'surface': surface, 'kind': {'kind': 'voice_transcript' if links.get('voice') else 'file' if files else 'text'}, 'attachments': files,
                'return_address': {'surface': surface, 'conversation': key, 'message': None}, 'receipts': {'reception': at, 'incorporation': None, 'publication': None},
                'obligation': {'owner': key, 'state': {'state': 'released'}}, 'refers_to': None, 'consultation': None, 'phase': {'phase': 'answered'}, 'attempts': [], 'declined_by': []}

    def writes(self, key, docs, found):
        """[(kind, id, document)] that the core does not have as they are, and the files that they name."""
        new, files = [], []
        for row, (how, place) in found.items():
            if how == 'its own':
                body = json.dumps(self.document(key, row), ensure_ascii=False, separators=(',', ':'))
                if docs.past.get((f'past_{place.doc}', place.id)) != body:
                    new.append((f'past_{place.doc}', place.id, body))
                    files += files_of(row)
        return new, files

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

    def put(self, db, new, files):
        """All of one core in one transaction, and durable before the index names any of it; the bytes that it names before."""
        self.keeps(files)
        db.execute('PRAGMA synchronous = FULL')
        with db:
            db.execute('BEGIN IMMEDIATE')
            db.executemany('INSERT INTO docs(kind, id, body) VALUES(?, ?, ?) ON CONFLICT(kind, id) DO UPDATE SET body = excluded.body', new)

    def keeps(self, files):
        for file in files:
            if (found := self.bytes(file)) and found[0] != found[1]:
                for folder in (self.texts, found[0].parent):
                    folder.mkdir(mode=0o700, exist_ok=True)
                self.whole(found[0], found[1].read_bytes())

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
                               ' ON CONFLICT DO NOTHING', [(r.seq, r.kind, r.source, r.key, r.at, key, *(place or (None,) * 4), r.links) for r, place in rows[n:n + CHUNK]])
                db.executemany('UPDATE stream SET at = ?, shown = ?, links = ?, core = ?, doc = ?, id = ?, part = ? WHERE seq = ? AND (source, key, kind) = (?, ?, ?) AND moved = 1',
                               [(r.at, key, r.links, *(place or (None,) * 4), r.seq, *key_of(r)) for r, place in rows[n:n + CHUNK]])
                db.executemany('UPDATE stream SET core = ?, doc = ?, id = ?, part = ? WHERE seq = ? AND (source, key, kind, at) = (?, ?, ?, ?) AND shown IS ? AND core IS NULL',
                               [(*place, r.seq, *key_of(r), r.at, key) for r, place in rows[n:n + CHUNK] if place])
                db.execute('COMMIT')

    # ---- what stays as text ----------------------------------------------

    def line(self, row):
        by = self.author(row) if spoken(row) else None
        return {'seq': row.seq, 'time': row.at, 'author': ('person' if by['kind'] == 'human' else by['name']) if by else 'daimon' if row.kind == 'reply' else None, 'kind': row.kind,
                'text': row.text, 'files': files_of(row), 'source': row.source, 'key': row.key, 'links': json.loads(row.links)}

    def text(self, name, key, title, rows, does):
        """One file, whole or not at all. How it was: `there` and nothing was done, or `written`. One that has rows that the old store does not have any more is
        never made smaller."""
        path = self.texts / f'{name}.jsonl'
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
        self.keeps([f for row in rows for f in files_of(row)])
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
    def door(self):
        """Asks the door of the apps: (its answer, or None and why not)."""
        with tempfile.NamedTemporaryFile('w', suffix='.json') as config:
            json.dump({'person': self.person, 'index': str(self.index)}, config)
            config.flush()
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
        kept = {}
        by = self.there()
        authors = {}
        for key, (*_, core) in self.cores.items():
            with Memory.reads(core) as db:
                for kind, id, author, audience in db.execute("SELECT kind, id, json_extract(body, '$.author'), json_extract(body, '$.audience') FROM docs WHERE kind IN ('past_original', 'project_original', 'original')"
                                                   " ORDER BY instr('past_original project_original original', kind)") if db else ():
                    authors[key, id] = json.loads(author), json.loads(audience)
        for name, _, _, rows in texts.values():
            path = self.texts / f'{name}.jsonl'
            lines = {line['seq']: line for line in self.lines(path)} if path.exists() else {}
            for row in rows:
                kept[row.seq] = lines.get(row.seq) == self.line(row)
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
                    if row[0] in waits:
                        ends.update(('rows', 'waits'))
                    else:
                        self.compare(Row(*row), self.sessions.get(session), items.get(row[0]), shown.get(row[0]), topics, authors, kept, ask, ends)
                until = first
        return ends

    def compare(self, row, key, item, held, topics, authors, kept, ask, ends):
        ends['rows'] += 1
        if row.seq in kept:
            ends['as text' if kept[row.seq] else 'not as text'] += 1
            return
        if item is None or held is None or held[0] != key_of(row):
            ends['not there'] += 1
            return
        links, its, held = json.loads(row.links), item.get('doc') or {}, held[1]
        wrong = [what for what, same in {
            'kind or key': (item['kind'], item['source'], item['key']) == (row.kind, row.source, row.key), 'hour': item['at'] == row.at,
            'conversation': held['shown'] == key and item.get('topic') == topics.get(key),
            'author': all(its.get(name) == links.get(name) for name in ('role', 'author', 'heard')), 'links': not held['moved'] or held['links'] == row.links}.items() if not same]
        how = alike(row, item.get('text') or '')
        if how is None or its.get('gone'):
            wrong.append('words')
        if (place := held['place']) and place.doc == 'original' and not place.part:
            (by, its), mine = authors.get((place.core, place.id), (None, None)), self.author(row)
            if its not in ({'kind': 'everyone'}, {'kind': 'human', 'id': self.person}):
                wrong.append('audience')  # of what it said, the door looks at it
            if not by or (by['kind'] == 'human') != (mine['kind'] == 'human') and by == {'kind': 'human', 'id': self.person}:
                wrong.append('author')
        for file in files_of(row):
            if ask('file.read', seq=row.seq, sha256=file['sha256'])[0]:
                ends['files'] += 1
            elif row.source.startswith('core_') or not self.bytes(file):
                ends['files that the door does not open, of a core' if row.source.startswith('core_') else 'files that nobody has'] += 1
            else:
                wrong.append('files')
        for what in set(wrong):
            ends[f'not its {what}'] += 1
        if not wrong:
            ends['in the index'] += 1
            ends[how if row.text.strip() else 'with no words'] += 1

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
                if not held or held['moved'] and (held['at'], held['shown'], held['links'], held['place']) != (row.at, key, row.links, place) or place and not held['place']:
                    sown.append((row, place))
            return sorted(lost), found, sown, self.writes(key, docs, found)
        with Memory.reads(core) as db:
            if db is None:
                self.troubles.append(f'{key}: its core cannot be read now')
                self.waits |= {row.seq for row in rows}
                return {'rows': len(rows), 'waits': len(rows)}, {}, []
            lost, found, sown, (new, files) = look(db)
        waits = 0
        if does and (new or sown):
            with self.closed(key) as why:
                if why:
                    self.troubles.append(f'{key}: not written, {why}')
                    waits = len(sown)
                    self.waits |= {row.seq for row, _ in sown}
                else:
                    with contextlib.closing(sqlite3.connect(core, timeout=30, isolation_level=None)) as db:
                        lost, found, sown, (new, files) = look(db)  # it may have served since
                        self.put(db, new, files)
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
            if does:
                self.knows()  # it is there, of this person and of this release, before anything is written
                self.puts_away()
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
            if does:  # also of what the cores sent and got: where they are now they are for some time only, and no document of a core is for the bytes
                self.keeps([f for links, in self.old.execute("SELECT doc FROM integrator_stream WHERE human_id = ? AND json_array_length(doc, '$.files') > 0", (self.person,))
                            for f in json.loads(links)['files']])
            compared = {} if action == 'plan' else self.compared(texts, self.waits)
        total = {what: sum(c.get(what, 0) for c in cores.values()) for what in ('rows', 'waits', 'moved', 'sown', 'number taken')}
        return {'total': {**total, 'as text': sum(n for n, _ in ended.values()), 'put away': len(self.away)}, 'compared': compared,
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
