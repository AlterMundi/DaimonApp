"""Sows the order of the being ONCE from the old store (#1787), and passes to the cores the words that none of them has. Deleted together with the old engine.

  seed_being_index.py plan STORE [--state DIR]                 reads, and prints what `apply` would do: counts as JSON, with no text and no id of a message
  seed_being_index.py apply STORE [--state DIR] [--bin DIR]    does it. Again, also after a kill at any point: what is done stays, and it does the rest.
                                                               It ends with 3 where something waits for another run, and says what (`troubles`)

STORE is the old store (telegram.sqlite3). The index is `being-stream.sqlite3` beside it, which `daimon-stream` makes (--bin: the programs
of this release, which are beside this file in a release), and the cores are those of the entries of
DIR (~/.local/state/daimon-*/entry.json) whose `app_stream` names STORE. Only while both are read: each row of `integrator_stream` keeps its number, its
hour and its links, and in place of its words it says which document has them. The entries write the same rows, in whatever order: a hole is filled, and a
row that is there is never changed; one that says something else is counted (`differs`).

Where the words of a row are, the first of these that holds. ONE FACT, ONE DOCUMENT: two rows have the same one only where a key of the old store says that
they are the same fact, and nothing goes by likeness:
  key     `topic_publications` N is d-pubN-P, `general_deliveries` K is o-general-K, a native message is the publication whose source names it, and what a
          core wrote has its id there: of a batch of mail, the batch and which message of it. What went out in parts is named by its first, and who reads
          it joins the others (crates/daimon-reception/src/cores.rs)
          A message that came by Telegram, by the app or from a session is the original of its update, of its id there or of its instruction
  routed  the app's message that went on to another conversation: the original in THAT core, which has a row of its own too
  copy    an answer of another core that the old engine showed: that delivery, in THAT core, which has a row of its own too
  fact    the answer of a turn is its native message or the publication that gave it, by their `local_turn`, and what each row of a goal says is its objective: with the key AND the same words, the same document.
          With the key and other words each has its own, counted (`unlike`)
  same    the WHOLE text is the same, in the same conversation. Equal ones pair in the order of their numbers
  moved   no core has it: it goes into the core of its conversation as a document of the past, published or answered, with its hour and author.
          What the being sent over Matrix goes in as `Core::sent_over_matrix` keeps it, with the same id, so the core never makes it again

What is not in the index is kept as text (`texts`), a file of `history-as-text/` beside STORE for each conversation: the rows of one with no core, those of a
session that is not there any more, what came to no conversation and no core has by its key, and what could not be placed. The first line says which it is,
its title and how many rows; each other line is a row, in the order of their numbers. Each file is written whole or not at all, and read again.

`no store` counts the rows of the index whose words are in a conversation with no core on this host, which nobody could read: this never writes one.
`parts` counts what the old engine sent in parts, by the old store: how many are their publication once joined, how many but for the heading that the
Topic shows in another way, and how many are neither; and of those that the cores have, how many are read there `as sent`.

What the person put away goes to the store of the entries (`daimon-engine-flag put-away`, where the latest that they said stands), and what is known of a
conversation that does not run to the index (`daimon-stream knows`). One that runs tells its own, and none that is there is told again.

A document that came with no hour gets that of its row, but not an original that its core still has as asked (`asked`): it would be among the newest of
those, in what a session is given after a compaction.
A core is written only while its entry is closed, as the release scripts know it: the lock of the Topic, its unit down, and the lock of its one writer,
which are held meanwhile. One that is not closed is told, its rows with words to move wait, and another run ends it."""
import argparse
import collections
import contextlib
import datetime
import fcntl
import json
import os
import pathlib
import re
import sqlite3
import subprocess
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import releases  # noqa: E402
from move_topic import Memory  # noqa: E402

FILE = 'being-stream.sqlite3'
TEXTS = 'history-as-text'  # beside the store
COPY = re.compile(r"\[answer of the new core's (.+)\]")  # src/store/new_core.rs
PARTS = re.compile(r'(d-pub\d+|d-int-.+)-(\d+)')  # crates/daimon-continuity-bridge/src/lib.rs
BATCH = 'heartbeat messages'  # PEER_MESSAGES of crates/daimon-core/src/model.rs
UNKNOWN = 'author unknown (the old engine recorded none)'
SPOKEN = ('conversation_inputs', 'interaction_voice_inputs')  # their statuses with words have those of a person
LATER, NOWHERE = 'of a core that does not have it yet', 'routed to where there is no core'
NATIVE = 'interaction_native_messages'
LABELS = 'Encargo de', 'Request from'  # encargo_text of src/app/topic_publications.rs
EXCHANGES = 'portable_general_exchange', 'portable_topic_exchange', 'portable_entry_exchange'  # the publications that are the answer of their turn
CHUNK = 1000  # rows of the index in one transaction: the entries write it too
OVER_MATRIX = re.compile(r'[^/]*/[^/]*/matrix:(.+)')  # the obligation of what was sent; of a message that came, its id

Row = collections.namedtuple('Row', 'seq kind source key at links text')
Place = collections.namedtuple('Place', 'core doc id part', defaults=(None,))


def reading(path):
    db = sqlite3.connect(f'{path.resolve().as_uri()}?mode=ro', uri=True, timeout=30)
    return contextlib.closing(db)


def ms(at):
    return round(datetime.datetime.fromisoformat(at).timestamp() * 1000)


def moved_id(row):
    """Ends in a word: what ends in a number is an id of the core's own, which its surfaces look at. What was sent over Matrix has the one that the core gives
    it (`DeliveryId::over_matrix`)."""
    if sent := over_matrix(row):
        return f'm-{sent}'
    return f'{"o" if spoken(row) else "d"}-moved-{row.source}-{row.key}-{row.kind}'


def over_matrix(row):
    """The obligation of what the being sent over Matrix with its own hand, or None."""
    return (sent := OVER_MATRIX.fullmatch(row.key)) and sent[1] if (row.source, row.kind) == ('core_deliveries', 'reply') else None


def fact(row):
    """What the old store says with a key that it is, where another row may say the same."""
    if row.source == 'turns' and row.kind == 'reply':
        return 'turn', row.key
    links = json.loads(row.links)
    if row.kind == 'reply' and links.get('local_turn') is not None and (row.source == NATIVE or links.get('kind') in EXCHANGES):
        return 'turn', str(links['local_turn'])
    return ('goal', links['goal']) if row.source == 'gateway_goals' and links.get('goal') else None


def spoken(row):
    """Whether its words came to the conversation: an original there. All others are what it said."""
    return row.kind == 'original' or row.source in SPOKEN


def still_asked(doc):
    """Whether the block after a compaction lists it as asked, if no answer covers it: `still_asked` of crates/daimon-core/src/engine/continuity.rs. Many that
    the old engine answered came with no link to their answer, some of them twice (o-tgN and o-instr-K): without an hour they stay out of the newest."""
    phase, obligation = doc['phase']['phase'], ((doc.get('obligation') or {}).get('state') or {}).get('state')
    return doc['author']['kind'] == 'human' and phase != 'resolved' and (obligation != 'released' or phase == 'interrupted')


class Docs:
    """The originals and deliveries of one core."""

    def __init__(self, db):
        self.all, self.of, self.batch = {}, collections.defaultdict(list), {}
        if db.execute("SELECT value FROM meta WHERE key = 'schema'").fetchone() != ('1',):
            raise SystemExit('a core of another schema: nothing of it is read')
        for id, kind, body in db.execute("SELECT id, kind, body FROM docs WHERE kind IN ('original', 'delivery') ORDER BY id"):
            self.all[id] = kind, (body := json.loads(body))
            part = PARTS.fullmatch(id)
            self.of[part[1] if part else id].append((int(part[2]) if part else 0, id))
            if kind == 'original' and body['author'] == {'kind': 'module', 'name': BATCH}:
                for message in mail(body['text']):
                    self.batch.setdefault(message, id)
        self.of = {name: [id for _, id in sorted(parts)] for name, parts in self.of.items()}

    def same(self):
        """What has each whole text, in the order of their numbers; the parts of one count as one text. That order has to be the same again when some of
        them have got their hour."""
        found = collections.defaultdict(list)
        number = {name: (bool(re.match(r'[od]-e\d', name)), int(re.search(r'\d*$', name)[0] or 0), name) for name in self.of}
        for name in sorted(self.of, key=number.get):
            if '-moved-' in name or name.startswith('m-'):
                continue  # it is of the row that it was made for
            kind, texts = self.all[self.of[name][0]][0], [self.all[id][1]['text'] for id in self.of[name]]
            for whole in {between.join(texts).strip() for between in ('', '\n', '\n\n')}:
                found[kind, whole].append(name)
        return found


def mail(text):
    """The messages of a batch, as crates/daimon-entry/src/stream.rs (`peers`) reads them."""
    for at in re.finditer(r'\n\n(?=\{\n)', text):
        with contextlib.suppress(ValueError):
            batch = json.JSONDecoder().raw_decode(text, at.end())[0]
            if str(batch.get('schema')).startswith('daimon.heartbeat-batch/'):
                keys = [offer.get('key') or '' for offer in batch.get('offers') or ()]
                return [key.split(':', 1)[1] for key in keys if key.startswith(('matrix-inbox:', 'matrix:'))]
    return []


class Seed:
    def __init__(self, store, state, programs=None):
        self.store, self.index, self.cores, self.troubles = store, store.with_name(FILE), {}, []
        self.texts, self.programs, self.asleep = store.with_name(TEXTS), programs, {}
        self.planned, self.sent = [], collections.Counter({'as sent': 0, 'otherwise': 0})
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
        self.known = {}

    def asks(self, program, *args, said=''):
        """Another program of this release. What it does not do ends this, and another run goes on."""
        done = subprocess.run([str(self.programs / program), *map(str, args)], input=said, capture_output=True, text=True, timeout=120)
        if done.returncode:
            raise SystemExit(f'{program}: {done.stderr.strip()[-300:]}')

    def has(self, core, *names):
        """The document of a core that has one of these ids, or came by one of these keys (`dedup`)."""
        if core not in self.known:
            self.known[core] = {}  # empty: it cannot be read now
            if core in self.cores:
                with Memory.reads(self.cores[core][2]) as db:
                    of = "SELECT id, json_extract(body, '$.dedup') FROM docs WHERE kind IN ('original', 'delivery')"
                    self.known[core] = {name: id for id, dedup in (db.execute(of) if db else ()) for name in (dedup, id)}
        return next((self.known[core][name] for name in names if name in self.known[core]), None)

    # ---- the old store ---------------------------------------------------

    def read(self):
        """All that is asked of the old store but the rows: which session is of which conversation, and its links from a row to what has its words."""
        with reading(self.store) as db:
            self.sessions = {id: f'{chat}:{thread}' for id, chat, thread in db.execute('SELECT id, chat_id, thread_id FROM sessions')}
            # What the index knows of a conversation is of the person's own session, as crates/daimon-entry/src/order.rs reads it.
            self.about = {f'{chat}:{thread}': (id, native, title) for id, chat, thread, native, title in db.execute(
                'SELECT id, chat_id, thread_id, codex_thread_id, session_title FROM sessions WHERE creator_user_id = ?', (self.person,))}
            self.away = []
            if db.execute("SELECT 1 FROM sqlite_schema WHERE name = 'session_archive'").fetchone():
                self.away = db.execute('SELECT chat_id, thread_id, archived, changed_at FROM session_archive WHERE human_id = ? ORDER BY session_id', (self.person,)).fetchall()
            self.private = {f'{chat}:{thread}' for chat, thread in db.execute('SELECT chat_id, thread_id FROM sessions') if str(chat) == self.person}
            self.native, self.copies = collections.defaultdict(list), {}
            for id, source in db.execute("SELECT id, source FROM topic_publications WHERE source LIKE '[%' ORDER BY id"):
                with contextlib.suppress(ValueError, TypeError):
                    self.native[':'.join(json.loads(source))].append(f'd-pub{id}')
            for id, prompt in db.execute("SELECT id, prompt FROM turns WHERE prompt LIKE '[answer of the new core''s %]'"):
                if of := COPY.fullmatch(prompt):
                    self.copies[str(id)] = of[1], None
            for turn, item in db.execute("SELECT local_turn, item_id FROM interaction_native_messages WHERE item_id LIKE 'newcore:%'"):
                core = self.copies.get(str(turn), ('',))[0]
                if item.startswith(f'newcore:{core}:'):
                    self.copies[str(turn)] = core, item.removeprefix(f'newcore:{core}:')
            # A message that the old engine sent on: where, as which source, and as which instruction there.
            self.routes, self.updates = collections.defaultdict(list), {}
            for id, channel, event, update, instruction, session in db.execute('SELECT s.id, s.channel, s.event_id, s.update_id, i.id, i.session_id FROM interaction_sources s'
                                                                               ' LEFT JOIN interaction_instructions i ON i.input_id = s.id ORDER BY i.sequence, i.id'):
                self.updates[id] = update
                for name in (id, event) if channel == 'conversation' else (id,):
                    self.routes[name] += [(self.sessions.get(session), id, instruction)] if instruction else []
            self.authors = dict(db.execute('SELECT input_id, doc FROM interaction_session_authors'))
            self.peers = {key for key, in db.execute("SELECT source_key FROM integrator_stream WHERE kind = 'original' AND json_extract(doc, '$.role') = 'peer'")}
            # What went out in parts, by the name that it has in a core; and, of a publication, its words before that.
            self.parts = collections.defaultdict(list)
            for id, text in db.execute('SELECT publication, body FROM topic_publication_parts ORDER BY publication, part'):
                self.parts[f'd-pub{id}'].append(text)
            self.published = {name: body for id, body in db.execute('SELECT id, body FROM topic_publications') if len(self.parts.get(name := f'd-pub{id}', ())) > 1}
            for id, text in db.execute('SELECT delivery_id, text FROM interaction_delivery_parts ORDER BY delivery_id, part'):
                self.parts[f'd-int-{id}'].append(text)
            self.held = dict(db.execute('SELECT session_id, count(*) FROM integrator_stream WHERE human_id = ? GROUP BY 1', (self.person,)))

    def rows(self, key):
        return self.of([id for id, of in self.sessions.items() if of == key])

    def of(self, sessions):
        """The rows of these sessions; of [None], those of none."""
        with reading(self.store) as db:
            return [Row(*r) for r in db.execute("SELECT seq, kind, source, source_key, at, coalesce(doc, '{}'), coalesce(whole, text, '') FROM integrator_stream"
                                                f" WHERE human_id = ? AND ({' OR '.join(['session_id IS ?'] * len(sessions))}) ORDER BY seq", (self.person, *sessions))]

    # ---- where the words of each row are ---------------------------------

    def by_key(self, key, row, docs, taken):
        """(how, where) by a link that is exact, or None where the row has none."""
        def whole(name, how='key'):
            return (how, Place(key, docs.all[docs.of[name][0]][0], docs.of[name][0])) if name in docs.of and (key, name) not in taken else None
        if row.source.startswith('core_'):
            _, core, local = row.key.split('/', 2)
            if row.kind == 'status':
                return 'no words', None
            if core != key:
                return 'lost', None  # the ids of a core are its own: here they would name something else, or a store that is not there
            if over_matrix(row):
                return whole(moved_id(row), 'over Matrix') or (('to move', Place(key, 'delivery', moved_id(row))) if row.text.strip() else ('lost', None))
            if local.startswith('matrix:') and local not in docs.all:
                message = local.removeprefix('matrix:')
                return ('key', Place(core, 'original', docs.batch[message], message)) if message in docs.batch else ('lost', None)
            return whole(local) or ('lost', None)
        if row.source == 'turns' and row.kind == 'reply' and row.key in self.copies:
            core, delivery = self.copies[row.key]
            if self.has(core, delivery):
                return 'copy', Place(core, 'delivery', delivery)
            if core in self.cores and not self.known[core]:
                return LATER, None
            # Not every answer that was shown so is a delivery there: what was spoken aloud is not. Then its words are this row's alone.
        if row.source in ('interaction_sources', 'conversation_inputs'):
            return ('no words', None) if not row.text.strip() else self.came(key, row, whole, taken)
        names = {'topic_publications': [f'd-pub{row.key}'], 'general_deliveries': [f'o-general-{row.key}'] if row.kind == 'original' else [],
                 NATIVE: self.native.get(row.key, [])}.get(row.source, [])
        return next(filter(None, map(whole, names)), None) or whole(moved_id(row), 'moved') or (None if row.text.strip() else ('no words', None))

    def came(self, key, row, whole, taken):
        """The same of a message that came by Telegram, by the app or from a session. Where the app's went on to another conversation, that one has it."""
        id, update = json.loads(row.links).get('input_id') or row.key, self.updates.get(row.key)
        names = [f'o-web-{id}', f'web:{id}'] if row.source == 'conversation_inputs' else [f'o-tg{update}', f'tg:{update}'] if update is not None else []
        if here := whole(self.has(key, *names, *(name for to, _, n in self.routes[id] if to == key for name in (f'o-instr-{n}', f'instruction:{n}')))):
            return here
        if row.source == 'conversation_inputs' and (sent := [route for route in self.routes[id] if route[0] != key]):
            there = [(to, doc) for to, source, n in sent if (doc := self.has(to, f'o-instr-{n}', f'instruction:{n}', f'o-moved-interaction_sources-{source}-original'))]
            if free := next((place for place in there if place not in taken), None):
                return 'routed', Place(free[0], 'original', free[1])
            if not there:
                return LATER if any(to in self.cores for to, *_ in sent) else NOWHERE, None
        return whole(moved_id(row), 'moved')

    def places(self, key, rows, docs, there):
        """{row: (how, where)}: what the index has of it already goes first, then what is exact, and only then the same words."""
        found, taken, same = {}, set(), docs.same()

        def put(row, how, place):
            found[row] = how, place
            if place and how != 'copy':
                part = PARTS.fullmatch(place.id)
                taken.add((place.core, part[1] if part else place.id))
        for row in rows:
            if (held := there.get((row.source, row.key, row.kind))) and held['place']:
                put(row, 'copy' if row.source == 'turns' and row.key in self.copies else 'there', held['place'])
        for row in rows:
            if row not in found and (exact := self.by_key(key, row, docs, taken)):
                put(row, *exact)
        # First what was said, then what says something of it; and the messages that gave the answer of a turn before the turn's own row.
        facts, self.unlike = collections.defaultdict(dict), 0
        for row in sorted(rows, key=lambda r: (r.kind == 'status', r.source == 'turns')):
            words, said = row.text.strip(), facts[of] if (of := fact(row)) and row.text.strip() else None
            if said and row.source in ('turns', 'gateway_goals') and found.get(row, ('',))[0] != 'copy':
                self.unlike += words not in said
                if row not in found and words in said:
                    put(row, 'fact', said[words])
            if row not in found:
                kind = 'original' if spoken(row) else 'delivery'
                name = next((n for n in same[kind, words] if (key, n) not in taken), None)
                put(row, *(('same', Place(key, kind, docs.of[name][0])) if name else ('to move', Place(key, kind, moved_id(row)))))
            if said is not None and found[row][1]:
                said.setdefault(words, found[row][1])
        return found

    def as_sent(self, docs):
        """Of what this core has in parts, how many are as they were sent when they are joined as their reader does: from the first, as many as it says."""
        ends = collections.Counter()
        for name, ids in docs.of.items():
            if docs.all[ids[0]][0] == 'delivery' and name in self.parts and len(self.parts[name]) > 1:
                first = docs.all.get(f'{name}-0', (None, {}))[1]
                there = [docs.all.get(f'{name}-{n}', (None, {}))[1].get('text') for n in range(first.get('parts', 1))]
                ends['as sent' if there == self.parts[name] else 'otherwise'] += 1
        return ends

    def joined(self):
        ends = collections.Counter({'sent in parts': len(self.published), 'their publication': 0, 'but for the heading': 0, 'neither': 0})
        for name, body in self.published.items():
            whole, (heading, _, rest) = ''.join(self.parts[name]), body.partition('\n\n')
            caller = heading.removeprefix('Handoff from #')
            ends['their publication' if whole == body else 'but for the heading' if caller != heading and whole in [f'{label} #{caller}: {rest}' for label in LABELS] else 'neither'] += 1
        return ends

    # ---- what a core gets ------------------------------------------------

    def author(self, row):
        if row.key in self.peers or json.loads(row.links).get('input_id') in self.peers:
            return {'kind': 'module', 'name': BATCH}
        if row.source in SPOKEN or json.loads(row.links).get('role') == 'human':
            return {'kind': 'human', 'id': self.person}
        by = json.loads(self.authors.get(row.key, '{}'))
        at = by.get('session') or {}
        where = f' from {at["chat_id"]}:{at["thread_id"]}' if 'chat_id' in at and 'thread_id' in at else ''
        return {'kind': 'module', 'name': by['kind'] + where if by.get('kind') else UNKNOWN}

    def document(self, key, row, home):
        """Of the past: nothing waits for it, and nothing of the core goes on with it. In a private chat it is for its person alone, as what they wrote there."""
        at, id = ms(row.at), moved_id(row)
        common = {'audience': {'kind': 'human', 'id': self.person} if key in self.private else {'kind': 'everyone'}, 'text': row.text}
        if over_matrix(row):  # field by field as `Core::sent_over_matrix` of crates/daimon-core/src/engine/control.rs
            return {'id': id, 'conversation': key, 'turn': None, 'covers': [], 'destination': {'surface': 'matrix', 'conversation': key, 'message': None},
                    'audience': {'kind': 'everyone'}, 'part': 0, 'parts': 1, 'kind': 'notice', 'text': row.text,
                    'state': {'state': 'published', 'message': None, 'at': at}, 'created_at': at, 'quiet': True, 'speaks_to': 'another'}
        if not spoken(row):
            return {'id': id, 'conversation': key, 'turn': None, 'covers': [], 'destination': {'surface': 'telegram', 'conversation': key, 'message': None},
                    'part': 0, 'parts': 1, 'kind': 'answer' if row.source in ('turns', NATIVE) else 'notice', **common,
                    'state': {'state': 'published', 'message': None, 'at': at}, 'created_at': at}
        author, channel = self.author(row), json.loads(row.links).get('channel') or ''
        person = author['kind'] == 'human'
        surface = 'internal' if not person else 'telegram' if channel.startswith('telegram:') or row.source == 'interaction_voice_inputs' else 'web'
        # The place of the last thing that a person wrote is where the core speaks by itself: this does not change it.
        address = (home if person else None) or {'surface': surface, 'conversation': key}
        return {'id': id, 'conversation': key, 'author': author, 'surface': surface, 'kind': {'kind': 'voice_transcript' if json.loads(row.links).get('voice') else 'text'},
                'attachments': [], 'return_address': {**address, 'message': None}, **common,
                'receipts': {'reception': at, 'incorporation': None, 'publication': None}, 'obligation': {'owner': key, 'state': {'state': 'released'}},
                'refers_to': None, 'consultation': None, 'phase': {'phase': 'answered'}, 'attempts': [], 'declined_by': [], 'dedup': f'moved:{row.source}:{row.key}'}

    def writes(self, key, docs, found):
        """([documents to put], [documents that get their hour], how many stay without one because their core still has them as asked)."""
        answered = {id for kind, d in docs.all.values() if kind == 'delivery' and d.get('kind') == 'answer' and d['state']['state'] == 'published' for id in d.get('covers', ())}
        people = [d for kind, d in docs.all.values() if kind == 'original' and d['author']['kind'] == 'human']
        home = max(people, key=lambda d: (d['receipts']['reception'], d['id']))['return_address'] if people else None
        new = [(place.doc, place.id, self.document(key, row, home)) for row, (how, place) in found.items() if how == 'to move']
        dated, asked = [], 0
        for row, (how, place) in found.items():
            if how in ('copy', 'to move') or not place or place.core != key or place.id not in docs.all:
                continue
            part = PARTS.fullmatch(place.id)
            for id in docs.of[part[1] if part else place.id]:
                kind, doc = docs.all[id]
                was = json.dumps(doc)
                if kind == 'original' and doc['receipts']['reception'] == 0:
                    if still_asked(doc) and id not in answered:
                        asked += 1
                        continue
                    doc = {**doc, 'receipts': {**doc['receipts'], 'reception': ms(row.at)}}
                if kind == 'delivery' and doc['created_at'] == 0:
                    doc = {**doc, 'created_at': ms(row.at)}
                if kind == 'delivery' and doc['state'].get('at') == 0:
                    doc = {**doc, 'state': {**doc['state'], 'at': ms(row.at)}}
                if json.dumps(doc) != was:
                    dated.append((kind, id, doc))
        return new, dated, asked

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

    @staticmethod
    def put(db, new, dated):
        """All of one core in one transaction, and durable before the index names any of it."""
        db.execute('PRAGMA synchronous = FULL')
        with db:
            db.execute('BEGIN IMMEDIATE')
            write = [(json.dumps(doc, ensure_ascii=False, separators=(',', ':')), kind, id) for kind, id, doc in new + dated]
            db.executemany('INSERT INTO docs(body, kind, id) VALUES(?, ?, ?)', write[:len(new)])
            db.executemany('UPDATE docs SET body = ? WHERE kind = ? AND id = ?', write[len(new):])

    # ---- the index -------------------------------------------------------

    def there(self, key=None):
        """What the index has of a conversation."""
        if not self.index.exists():
            return {}
        with reading(self.index) as db:
            if db.execute('SELECT person FROM being').fetchone() != (self.person,):
                raise SystemExit('the index is of another person: nothing was written')
            return {(source, id, kind): {'seq': seq, 'at': at, 'shown': shown, 'links': links, 'place': Place(*place) if place[0] else None}
                    for seq, kind, source, id, at, shown, links, *place in
                    db.execute('SELECT seq, kind, source, key, at, shown, links, core, doc, id, part FROM stream WHERE shown IS ?', (key,))}

    def knows(self, *all):
        """Tells the index of these conversations, and makes it where there is none."""
        self.asks('daimon-stream', 'knows', self.index, self.person, said=''.join(json.dumps(one, ensure_ascii=False) + '\n' for one in all))

    def told(self):
        """The conversations that the index knows."""
        if not self.index.exists():
            return set()
        with reading(self.index) as db:
            there = db.execute("SELECT 1 FROM sqlite_schema WHERE name = 'conversations'").fetchone()
            return {id for id, in db.execute('SELECT id FROM conversations')} if there else set()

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

    def sow(self, key, rows):
        """Fills the holes. A row that is there stays as it is, but for where its words are if it did not know: an entry wrote it before they had a document."""
        with contextlib.closing(sqlite3.connect(self.index, timeout=30, isolation_level=None)) as db:
            for n in range(0, len(rows), CHUNK):
                db.execute('BEGIN IMMEDIATE')
                db.executemany('INSERT INTO stream(seq, kind, source, key, at, shown, core, doc, id, part, links, moved) VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1)'
                               ' ON CONFLICT DO NOTHING', [(r.seq, r.kind, r.source, r.key, r.at, key, *(place or (None,) * 4), r.links) for r, place in rows[n:n + CHUNK]])
                db.executemany('UPDATE stream SET core = ?, doc = ?, id = ?, part = ? WHERE seq = ? AND (source, key, kind, at) = (?, ?, ?, ?) AND shown IS ? AND core IS NULL',
                               [(*place, r.seq, r.source, r.key, r.kind, r.at, key) for r, place in rows[n:n + CHUNK] if place])
                db.execute('COMMIT')

    def no_store(self, planned):
        """Of the rows that the index has and of those that would go in, {source and kind: how many} have their words where there is no store."""
        stores, ends = {key: core for key, (*_, core) in self.cores.items()}, collections.Counter()
        rows = {(seq, source, kind): core for source, kind, seq, core in planned}
        if self.index.exists():
            with reading(self.index) as db:
                rows.update({(seq, source, kind): core for seq, source, kind, core in db.execute('SELECT seq, source, kind, core FROM stream WHERE core IS NOT NULL')})
                if db.execute("SELECT 1 FROM sqlite_schema WHERE name = 'conversations'").fetchone():
                    stores.update({id: pathlib.Path(store) for id, store in db.execute('SELECT id, store FROM conversations')})
        there = {key for key, store in stores.items() if store.exists()}
        for (_, source, kind), core in rows.items():
            if core not in there:
                ends[f'{source} {kind}'] += 1
        return ends

    def differs(self, key, rows, docs):
        """How many rows have something else in their place in the index, by their number or by their key."""
        if not self.index.exists():
            return 0
        there, n = self.there(key), 0
        with reading(self.index) as db:
            for row in rows:
                if held := there.get((row.source, row.key, row.kind)):
                    _, exact = self.by_key(key, row, docs, ()) or (None, None)
                    n += (held['seq'], held['at'], held['links']) != (row.seq, row.at, row.links) or bool(exact and held['place']) and held['place'] != exact
                else:
                    n += db.execute('SELECT 1 FROM stream WHERE seq = ? OR (source, key, kind) = (?, ?, ?)', (row.seq, row.source, row.key, row.kind)).fetchone() is not None
        return n

    # ---- what stays as text ----------------------------------------------

    def line(self, row):
        links, by = json.loads(row.links), None
        if spoken(row):
            author = self.author(row)
            by = 'person' if author['kind'] == 'human' else author['name']
        return {'seq': row.seq, 'time': row.at, 'author': by or ('daimon' if row.kind == 'reply' else None), 'kind': row.kind, 'text': row.text,
                'files': links.get('files') or [], 'source': row.source, 'key': row.key}

    def text(self, name, key, title, rows, does):
        """One file, whole or not at all. How it was: `there` and nothing was done, or `written`, and then read again. One that has rows that the old store does
        not have any more is never made smaller."""
        path = self.texts / f'{name}.jsonl'
        lines = [{'conversation': key, 'title': title, 'count': len(rows)}, *map(self.line, rows)]
        said = ''.join(json.dumps(line, ensure_ascii=False) + '\n' for line in lines)
        now = {row.seq for row in rows}
        if path.exists():
            if path.read_text() == said:
                return 'there'
            if had := {seq for seq, _ in self.numbers(path)} - now:
                self.troubles.append(f'{name}: its file has {len(had)} rows that the old store does not have any more: it stays as it is')
                return 'there'
        if not does:
            return 'to write'
        self.texts.mkdir(mode=0o700, exist_ok=True)
        new = self.texts / f'.{name}.new'
        new.unlink(missing_ok=True)
        with open(os.open(new, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), 'w') as out:
            out.write(said)
            out.flush()
            os.fsync(out.fileno())
        new.replace(path)
        folder = os.open(self.texts, os.O_RDONLY)
        os.fsync(folder)
        os.close(folder)
        if self.numbers(path) != [(row.seq, row.text) for row in rows]:
            raise SystemExit(f'{name}: its file does not have the {len(rows)} rows that were written')
        return 'written'

    @staticmethod
    def numbers(path):
        """The number and the words of each row of a file, which has as many as it says."""
        with open(path) as lines:
            first, *rows = map(json.loads, lines)
        if first['count'] != len(rows):
            raise SystemExit(f'{path.name} says {first["count"]} rows and has {len(rows)}')
        return [(row['seq'], row['text']) for row in rows]

    def nowhere(self, rows):
        """Of what came to no conversation, what no core has by its key."""
        def named(row):
            id, update = json.loads(row.links).get('input_id') or row.key, self.updates.get(row.key)
            names = [f'o-web-{id}', f'web:{id}', *(f'{way}{n}' for _, _, n in self.routes[id] for way in ('o-instr-', 'instruction:'))]
            return names if update is None else [*names, f'o-tg{update}', f'tg:{update}']
        return [row for row in rows if row.text.strip() and not any(self.has(core, *named(row)) for core in self.cores)]

    def as_text(self, lost, does):
        """Writes what the index does not have. {which file: (how many rows, how it ended)}, and how many rows of no conversation need none."""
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
        none = self.of([None]) if None in self.held else []
        if kept := self.nowhere(none):
            files['none'] = 'no-conversation', None, 'came to no conversation', kept
        return {which: (len(what[3]), self.text(*what, does)) for which, what in files.items()}, len(none) - len(kept)

    # ---- all of it -------------------------------------------------------

    def one(self, key, does):
        """One conversation: (its counts, how each source ended)."""
        rows, core = self.rows(key), self.cores[key][2]

        def look(db):
            docs = Docs(db)
            found = self.places(key, rows, docs, self.there(key))
            return docs, found, *self.writes(key, docs, found)
        with Memory.reads(core) as db:
            if db is None:
                self.troubles.append(f'{key}: its core cannot be read now')
                return {'rows': len(rows), 'waits': len(rows)}, {}, []
            docs, found, new, dated, asked = look(db)
        why = None
        if does and (new or dated):
            with self.closed(key) as why:
                if not why:
                    with contextlib.closing(sqlite3.connect(core, timeout=30, isolation_level=None)) as db:
                        docs, found, new, dated, asked = look(db)  # it may have served since
                        self.put(db, new, dated)
                    self.known.pop(key, None)
            if why:
                self.troubles.append(f'{key}: not written, {why}')
        self.sent.update(self.as_sent(docs))
        late = {id for _, id, _ in new} if why else ()
        sown = [(row, place) for row, (how, place) in found.items() if how not in ('lost', LATER, NOWHERE) and not (place and place.id in late)]
        self.planned += [(row.source, row.kind, row.seq, place.core) for row, place in sown if place]
        if does:
            self.sow(key, sown)
            if later := sum(how == LATER for how, _ in found.values()):
                self.troubles.append(f'{key}: {later} wait for the core that has to have their words')
        ends = collections.defaultdict(collections.Counter)
        for row, (how, _) in found.items():
            ends[f'{row.source} {row.kind}'][how] += 1
        return {'rows': len(rows), 'waits': len(rows) - len(sown), 'moved': len(new), 'dated': len(dated), 'asked': asked, 'unlike': self.unlike, 'differs': self.differs(key, rows, docs),
                'written': bool(does and (new or dated) and not why)}, ends, [row for row, (how, _) in found.items() if how in ('lost', NOWHERE) and row.text.strip()]

    def run(self, does):
        self.read()
        if does:
            self.knows()  # it is there, of this person and of this release, before anything is written
            for chat, thread, away, at in self.away:
                self.asks('daimon-engine-flag', self.flags, 'put-away', f'{chat}:{thread}', 'yes' if away else 'no', self.person, ms(at))
        sources, cores, lost = collections.defaultdict(collections.Counter), {}, {}
        for key in sorted(self.cores):
            cores[key], ends, words = self.one(key, does)
            if words:
                lost[key] = words
            for source, counts in ends.items():
                sources[source].update(counts)
        conversations = self.tell(does)
        texts, in_a_core = self.as_text(lost, does)
        no_store = self.no_store(self.planned)
        total = {what: sum(c.get(what, 0) for c in cores.values()) for what in ('rows', 'waits', 'moved', 'dated', 'asked', 'unlike', 'differs')}
        return {'total': {**total, 'as text': sum(n for n, _ in texts.values()), 'of no conversation, in a core or with no words': in_a_core, 'put away': len(self.away), 'no store': sum(no_store.values())},
                'parts': {**self.joined(), 'in the cores': self.sent}, 'no store': no_store,
                'sources': sources, 'cores': cores, 'conversations': conversations, 'texts': texts, 'troubles': self.troubles}


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('action', choices=('plan', 'apply'))
    p.add_argument('store', type=pathlib.Path)
    p.add_argument('--state', type=pathlib.Path, default=pathlib.Path.home() / '.local/state')
    p.add_argument('--bin', type=pathlib.Path, default=pathlib.Path(__file__).resolve().parents[2] / 'bin')
    a = p.parse_args(argv)
    if a.action == 'apply' and (gone := [name for name in ('daimon-stream', 'daimon-engine-flag') if not (a.bin / name).exists()]):
        raise SystemExit(f'{a.bin} does not have {", ".join(gone)}: nothing was written')
    said = Seed(a.store, a.state, a.bin).run(a.action == 'apply')
    print(json.dumps(said, indent=1, sort_keys=True))
    return 3 if a.action == 'apply' and said['troubles'] else 0


if __name__ == '__main__':
    sys.exit(main())
