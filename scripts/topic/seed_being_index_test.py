"""seed_being_index.py on stores with the real tables and words made up, and with the real programs (target/debug, or those of DAIMON_PROGRAMS). Deleted with it."""
import contextlib
import fcntl
import hashlib
import importlib.util
import io
import json
import os
import pathlib
import re
import shutil
import signal
import sqlite3
import subprocess
import sys
import tempfile
import time
import unittest
from unittest import mock

HERE = pathlib.Path(__file__).resolve().parent
REPO = HERE.parents[1]
PROGRAMS = pathlib.Path(os.environ.get('DAIMON_PROGRAMS') or REPO / 'target/debug')
SOURCE = (HERE / 'seed_being_index.py').read_text()
BLOCK = '<daimon-result>{"requests":[],"covered":["i"]}</daimon-result>'
ME, TOPIC, OTHER, TEXT = '100', '100:8', '100:9', '-7:3'
AT = '2026-11-02T10:00:{:02}.500Z'


def program(*changes):
    """The program, with some of its lines changed: to see that a test fails without what it is about."""
    source = SOURCE
    for old, new in changes:
        if source.count(old) != 1:
            raise ValueError(f'not in the program once: {old}')
        source = source.replace(old, new)
    module = importlib.util.module_from_spec(importlib.util.spec_from_loader('seeded', None))
    module.__file__ = str(HERE / 'seed_being_index.py')
    exec(compile(source, module.__file__, 'exec'), module.__dict__)  # noqa: S102
    return module


def table(path, name):
    """How the real code makes a table."""
    text = (REPO / path).read_text()
    at = text.index(f'CREATE TABLE IF NOT EXISTS {name}(')
    depth = 0
    for end in range(at, len(text)):
        depth += {'(': 1, ')': -1}.get(text[end], 0)
        if text[end] == ')' and not depth:
            return re.sub(r'\\\n\s*', '', text[at:end + 1])


OLD = [('src/store.rs', 'sessions'), ('src/store.rs', 'turns'), ('src/store/interaction.rs', 'interaction_native_messages'),
       ('src/store/routing.rs', 'interaction_results'), ('src/store/topic_publications.rs', 'topic_publications'), ('src/store/session_requests.rs', 'interaction_session_authors'),
       ('src/store/integrator_stream.rs', 'integrator_stream'), ('src/store/interaction.rs', 'interaction_sources'), ('src/store/interaction.rs', 'interaction_instructions'),
       ('src/store/session_archive.rs', 'session_archive'), ('src/store/conversation_inputs.rs', 'conversation_inputs'), ('src/store/general_deliveries.rs', 'general_deliveries'),
       ('src/store/session_requests.rs', 'interaction_session_requests'), ('src/store.rs', 'audit_log'),
       ('src/store/topic_publications.rs', 'topic_publication_parts'), ('src/store/routing.rs', 'interaction_delivery_parts')]
VISIBLE = '9b9f821221b7f3cb'  # the digest of that function
CORE = [('crates/daimon-core/src/store.rs', name) for name in ('docs', 'outbox', 'meta', 'files')]


def fields(name):
    """{field: whether a document without it is read} of a record of the core."""
    body = re.search(rf'pub struct {name} \{{\n(.*?)\n\}}', (REPO / 'crates/daimon-core/src/model.rs').read_text(), re.S)[1]
    return {field: 'serde(default' in before or kind.startswith('Option<') for before, field, kind in re.findall(r'((?:    (?:///|#).*\n)*)    pub (\w+): (.+),', body)}


class Sown(unittest.TestCase):
    maxDiff = None

    def setUp(self):
        d = tempfile.TemporaryDirectory()
        self.addCleanup(d.cleanup)
        self.at, self.seq, self.order = pathlib.Path(d.name), 10, 0
        self.old, self.index = self.at / 'telegram.sqlite3', self.at / 'being-stream.sqlite3'
        with self.db(self.old) as db:
            db.execute('PRAGMA journal_mode = WAL')
            for made in OLD:
                db.execute(table(*made))
            db.execute('ALTER TABLE integrator_stream ADD COLUMN whole TEXT')
        for n, key in enumerate((TOPIC, OTHER, TEXT), 1):
            self.insert('sessions', id=n, chat_id=key.split(':')[0], thread_id=key.split(':')[1], cwd='', sandbox_mode='', approval_policy='', search_mode='',
                        add_dirs_json='', creator_user_id=ME, created_at='', updated_at='')
        for name, key in (('t8', TOPIC), ('t9', OTHER)):
            at = self.at / f'daimon-{name}'
            (at / 'core').mkdir(parents=True)
            (at / 'entry.json').write_text(json.dumps({'conversation': {'id': key}, 'human': ME, 'dir': str(at / 'core'), 'flag_store': str(self.at / 'flag.sqlite'),
                                                       'app_stream': {'store': str(self.old)}}))
            with self.db(self.core(key)) as db:
                db.execute('PRAGMA journal_mode = WAL')
                for made in CORE:
                    db.execute(table(*made))
                db.execute("INSERT INTO meta VALUES('schema', '1')")

    @contextlib.contextmanager
    def db(self, path):
        with contextlib.closing(sqlite3.connect(path)) as db, db:
            yield db

    def core(self, key):
        return self.at / f'daimon-t{key.split(":")[1]}' / 'core/core.sqlite'

    def insert(self, name, **row):
        with self.db(self.old) as db:
            return db.execute(f"INSERT INTO {name}({','.join(row)}) VALUES({','.join('?' * len(row))})", tuple(row.values())).lastrowid

    def row(self, kind, source, key, text=None, /, at=TOPIC, **doc):
        """One row of the stream, and its number: also the second in which it was."""
        self.seq += 1
        session = {TOPIC: 1, OTHER: 2, TEXT: 3, None: None}[at]
        self.insert('integrator_stream', seq=self.seq, human_id=ME, session_id=session, kind=kind, source=source, source_key=key, at=AT.format(self.seq), text=text,
                    whole=None, doc=json.dumps(doc))
        return self.seq

    def source(self, name, id, **doc):
        """What the source's own table has of a row."""
        its = {'session_id': 1} if name == 'conversation_inputs' else {'channel': 'telegram:100', 'event_id': id, 'origin_chat': 0, 'origin_thread': 0}
        with self.db(self.old) as db:
            row = {column: '' for _, column, _, must, default, _ in db.execute(f'PRAGMA table_info({name})') if must and default is None} | {'id': id, 'human_id': ME, 'doc': json.dumps(doc), **its}
        self.insert(name, **row)

    def files(self, *files):
        return [{'name': f['name'], 'mime': f['media_type'], 'size': f['bytes'], 'sha256': f['sha256']} for f in files]

    def doc(self, id, text, at=0, key=TOPIC, **more):
        """One that a move brought: with no hour."""
        with self.db(self.core(key)) as db:
            kind = 'original' if id.startswith('o') else 'delivery'
            body = {'id': id, 'conversation': key, 'text': text, 'audience': {'kind': 'everyone'}, **({'attachments': [], 'surface': 'telegram', 'kind': {'kind': 'text'}, 'author': {'kind': 'human', 'id': ME}, 'receipts': {'reception': at, 'incorporation': None, 'publication': None}, 'return_address': {'surface': 'telegram',
                    'conversation': key, 'message': '5'},
                    'refers_to': None, 'consultation': None, 'phase': {'phase': 'answered'}, 'attempts': [], 'obligation': {'owner': key, 'state': {'state': 'released'}}} if kind == 'original' else {'turn': None, 'covers': [], 'part': 0, 'parts': 1, 'kind': 'notice', 'destination': {'surface': 'telegram', 'conversation': key, 'message': None},
                    'created_at': at, 'state': {'state': 'published', 'message': '1', 'at': at}}), **more}
            db.execute('INSERT INTO docs VALUES(?, ?, ?)', (kind, id, json.dumps(body)))

    def run_(self, module=None, action='apply', down=True, code=None):
        """What it says. Each unit is down, or only those of `down`. Whatever it does, nothing that a rule of a core reads is other than it was."""
        module, said, before = module or program(), io.StringIO(), self.live()
        with mock.patch.object(module.releases, 'state', lambda unit: 'down' if down is True or unit in down else 'up'), contextlib.redirect_stdout(said):
            ended = module.main([action, str(self.old), '--state', str(self.at), '--bin', str(PROGRAMS)])
        said = json.loads(said.getvalue())
        self.assertEqual(ended, code if code is not None else 3 if action != 'plan' and said['troubles'] else 0, said)
        self.assertEqual(self.live(), before)
        return said

    def live(self):
        """All that the cores have but what this writes."""
        ends = []
        for key in filter(lambda key: self.core(key).exists(), (TOPIC, OTHER)):
            with self.db(self.core(key)) as db:
                ends += [db.execute(f'SELECT * FROM {name}{more} ORDER BY 1, 2').fetchall() for name, more in (('docs', " WHERE kind NOT IN ('past_original', 'past_delivery') OR id NOT GLOB 'o-moved-*'"), ('outbox', ''), ('meta', ''), ('files', ''))]
        return ends

    def door(self, *asked, **config):
        """What the door of the apps answers."""
        (at := self.at / 'door.json').write_text(json.dumps({'person': ME, 'index': str(self.index), **config}))
        said = subprocess.run([PROGRAMS / 'daimon-reception', 'ask', at], input='\n'.join(map(json.dumps, asked)), capture_output=True, text=True, check=True).stdout
        at.unlink()
        return [json.loads(line) for line in said.splitlines()]

    def read(self):
        """{number: what an app reads}."""
        [page] = self.door({'operation': 'stream.events', 'before': 0})
        return {item['seq']: item.get('text') for item in page['answer']['items']}

    def killed(self, where, module):
        """A run that the kernel ends as it is about to do that."""
        if not (child := os.fork()):
            setattr(module.Seed, where, lambda *_: os.kill(os.getpid(), signal.SIGKILL))
            self.run_(module)
            os._exit(0)
        self.assertEqual(os.waitpid(child, 0)[1], signal.SIGKILL)

    def made(self, *lines):
        """The index, as an entry makes it."""
        subprocess.run([PROGRAMS / 'daimon-stream', 'knows', self.index, ME], input='\n'.join(map(json.dumps, lines)), text=True, check=True, capture_output=True)

    def docs(self, key=TOPIC):
        with self.db(self.core(key)) as db:
            return {id: json.loads(body) for id, body in db.execute('SELECT id, body FROM docs ORDER BY kind, id')}

    def past(self, key=TOPIC):
        with self.db(self.core(key)) as db:
            return {id: json.loads(body) for id, body in db.execute("SELECT id, body FROM docs WHERE kind LIKE 'past%' AND body != '{}' ORDER BY id")}

    def sown(self, *what):
        if not self.index.exists():
            return {}
        with self.db(self.index) as db:
            return {seq: row[0] if len(row) == 1 else tuple(row) for seq, *row in db.execute(f'SELECT seq, {", ".join(what or ("id",))} FROM stream ORDER BY seq')}

    def all(self):
        return self.sown('kind', 'source', 'key', 'at', 'shown', 'core', 'doc', 'id', 'part', 'links', 'moved'), self.docs(), self.docs(OTHER), self.known(), self.texts(), self.away()

    def known(self):
        if not self.index.exists():
            return {}
        with self.db(self.index) as db:
            return {id: rest for id, *rest in db.execute(f"SELECT id, topic, session, replace(store, '{self.at}', ''), name, status FROM conversations ORDER BY id")}

    def texts(self):
        return {p.name: p.read_text() for p in (self.at / 'history-as-text').glob('*.jsonl')}

    def away(self):
        if not (self.at / 'flag.sqlite').exists():
            return []
        said = subprocess.run([PROGRAMS / 'daimon-engine-flag', self.at / 'flag.sqlite', 'put-away'], capture_output=True, text=True, check=True).stdout
        return [(one['conversation'], one['away'], one['at'], one['who']) for one in json.loads(said)]

    def holds(self):
        """What is so after any run: each row names a document that is there."""
        docs = {TOPIC: self.docs(), OTHER: self.docs(OTHER)}
        for core, id in self.sown('core', 'id').values():
            self.assertTrue(not id or id in docs[core], 'a row with no document')

    def needs(self, name):
        with self.db(self.old) as db:
            return {column: '' for _, column, _, must, default, key in db.execute(f'PRAGMA table_info({name})')
                    if must and default is None and not key and column not in ('local_turn', 'session_id', 'human_id', 'kind', 'source', 'from_user_id', 'prompt')}

    def turn(self, id, prompt):
        self.insert('turns', id=id, session_id=1, from_user_id=ME, prompt=prompt, **self.needs('turns'))

    def sent(self, id, *to, channel='conversation', event=None, update=None):
        """A source of the old engine and its instruction in each of those conversations."""
        self.insert('interaction_sources', id=id, human_id=ME, update_id=update, channel=channel, event_id=event or id, origin_chat=0, origin_thread=0, doc='{}', created_at='')
        for key in to:
            self.order += 1
            self.insert('interaction_instructions', id=f'{id}-{key}', input_id=id, session_id={TOPIC: 1, OTHER: 2, TEXT: 3}[key], sequence=self.order, phase='', doc='{}',
                        instance_id='')

    def staged(self, body, kept=True):
        """A file that came with a message, as its row names it; its bytes are where the old engine or the entries keep them for some time."""
        sha256 = hashlib.sha256(body).hexdigest()
        if kept:
            at = self.at / ('telegram.sqlite3.files' if body == b'3' else 'flag.sqlite.files')
            at.mkdir(mode=0o700, exist_ok=True)
            (at / sha256).write_bytes(body)
            (at / sha256).chmod(0o600)
        return {'name': 'a.png', 'media_type': 'image/png', 'bytes': len(body), 'sha256': sha256}

    def attached(self, file, **more):
        return [{'name': file['name'], 'media_type': file['media_type'], 'bytes': file['bytes'], 'digest': f'sha256:{file["sha256"]}', **more}]

    def published(self, id, source='x'):
        self.insert('topic_publications', **{**self.needs('topic_publications'), 'id': id, 'local_turn': 1, 'session_id': 1, 'human_id': ME, 'kind': 'notice', 'source': source})

    def notice(self, delivery, key=TOPIC):
        return self.insert('audit_log', action='canonical_routing_notice', created_at='', details_json=json.dumps({'conversation': key, 'new_core_delivery': delivery}))

    def batch(self, *offers, id='o-e0000000001'):
        batch = {'schema': 'daimon.heartbeat-batch/v1', 'offers': [{'key': key, 'source': source} for key, source in offers]}
        self.doc(id, f'Heading\n\n{json.dumps(batch, indent=1)}\n', 5, author={'kind': 'module', 'name': 'heartbeat messages'})

    # ---- each row has a document of its own ------------------------------------

    def test_no_row_is_said_to_be_a_document_that_was_there(self):
        """Not with the same words: nothing that was there is touched, and the being has the words twice."""
        for id, text, more in (('d-pub7-0', 'one', {'parts': 2}), ('d-pub7-1', ' two', {'parts': 2, 'part': 1}), ('o-general-g1', 'mail', {'author': {'kind': 'module', 'name': 'goal'}}), ('o-web-w', 'by the app', {})):
            self.doc(id, text, 5, **more)
        rows = [self.row('reply', 'topic_publications', '7', 'one two'), self.row('original', 'general_deliveries', 'g1', 'mail', role='authored', channel='goal'),
                self.row('original', 'conversation_inputs', 'w', 'by the app', role='human'), self.row('reply', 'turns', '1', 'of nobody else')]
        status = self.row('status', 'general_deliveries', 'g1:queued')
        said, sown = self.run_(), self.sown()
        self.assertIsNone(sown.pop(status))
        self.assertEqual((list(sown), len(set(sown.values())), {id[:8] for id in sown.values()}), (rows, 4, {'o-moved-'}))
        self.assertEqual(said['ways'], {'own document': 4, 'seen twice': 3, 'nothing to read': 1})
        self.assertEqual(said['compared'], {'rows': 5, 'in the index': 5, 'whole': 4, 'with no words': 1})
        with self.db(self.index) as db:  # as a pass of before joined one
            db.execute("UPDATE stream SET id = 'o-web-w' WHERE seq = ?", (rows[2],))
        self.assertEqual(self.run_(action='check', code=4)['compared']['not its words'], 1)
        self.run_()
        self.assertEqual(self.sown()[rows[2]], 'o-moved-conversation_inputs-w-original')

    # ---- what is left out ------------------------------------------------------

    def entrys(self, seq, links='{}', core=None, doc=None, id=None, key=TOPIC, at=None):
        """A row of the index that an entry wrote, of one of the old store."""
        self.made()
        [(kind, source, of)] = self.ask(f'SELECT kind, source, source_key FROM integrator_stream WHERE seq = {seq}')
        with self.db(self.index) as db:
            db.execute('INSERT INTO stream(seq, kind, source, key, at, shown, core, doc, id, links) VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?)', (seq, kind, source, of, at or AT.format(seq), key, core, doc, id, links))

    def ask(self, sql):
        with self.db(self.old) as db:
            return db.execute(sql).fetchall()

    def test_what_its_entry_puts_is_left_to_it_by_the_key_of_the_event_and_its_words(self):
        mine = f'{ME}/{TOPIC}/'
        for id, text, more in (('o-e0000000001', 'to it', {}), ('d-e0000000002', 'mine', {}), ('o-e0000000003', 'as the core wrote it down', {'kind': {'kind': 'voice_transcript'}}), ('d-e0000000004', 'an echo', {}),
                               ('o-e0000000005', 'others', {}), ('o-e0000000006', '', {})):
            self.doc(id, text, 5, **more)
        self.batch(('matrix-inbox:m1', {'text': 'a "b"', 'author': {'being_ref': 'b'}}), id='o-e0000000009')
        left = [('original', 'o-e0000000001', 'to it', {'role': 'human'}), ('reply', 'd-e0000000002', 'mine', {}), ('original', 'o-e0000000003', 'another transcript', {'role': 'human', 'voice': True}),
                ('reply', 'matrix:sent', 'an echo', {'delivery': 'd-e0000000004'}), ('original', 'matrix:m1', 'a "b"', {'role': 'peer', 'author': 'b', 'channel': 'matrix'}), ('status', 'o-e0000000001:answered:t', None, {})]
        goes = [('original', 'o-e0000000005', 'other words', {'role': 'human'}), ('reply', 'd-e0000000008', 'mine', {}), ('original', 'o-e0000000006', 'a voice with no words there', {'voice': True}),
                ('original', 'matrix:m2', 'a "b"', {'role': 'peer'}), ('original', 'matrix:m1x', 'a "b"', {'role': 'peer'})]
        source = {'original': 'core_originals', 'reply': 'core_deliveries', 'status': 'core_originals'}
        for kind, id, text, links in left:
            self.row(kind, source[kind], mine + id, text, **links)
        rows = [self.row(kind, source[kind], mine + id, text, **links) for kind, id, text, links in goes]
        rows.append(self.row('original', 'core_originals', f'{ME}/{OTHER}/o-e0000000001', 'to it', role='human'))  # of the core of another conversation
        rows.append(self.row('reply', 'turns', 'd-e0000000002', 'mine'))  # only the words
        for _ in range(2):
            said = self.run_()
            self.assertEqual(said['left to their entries'], {'core_originals original': 3, 'core_deliveries reply': 2, 'core_originals status': 1})
            self.assertEqual((list(self.sown()), said['compared']['its entry puts it'], said['compared']['in the index']), (rows, 6, 7))
        self.assertEqual(len(self.past()), 7)
        self.entrys(rows[0] - 6, '{"role":"human"}', TOPIC, 'original', 'o-e0000000001')  # it starts
        said = self.run_()
        self.assertEqual((sum(said['left to their entries'].values()), said['ways']['by its entry'], len(self.past())), (5, 1, 7))

    def test_an_answer_published_again_is_left_out_by_its_turn_and_its_words(self):
        file, again = self.staged(b'1'), 'portable_general_exchange'
        for n in range(1, 7):
            self.row('reply', 'turns', str(n), 'the answer', at=OTHER if n == 5 else TOPIC, local_turn=n)
        publish = lambda id, turn, text='the answer', kind=again, **more: self.row('reply', 'topic_publications', id, text, kind=kind, local_turn=turn, **more)  # noqa: E731
        out = publish('10', 1)
        stay = [publish('11', 2, 'the answer.'), publish('12', 77), publish('13', 3, kind='portable_report'), publish('14', 4, files=[file]), publish('15', 5), publish('16', None)]
        text = self.row('reply', 'turns', '8', 'the answer', at=TEXT, local_turn=8), self.row('reply', 'topic_publications', '18', 'the answer', at=TEXT, kind=again, local_turn=8)
        for _ in range(2):
            said, sown = self.run_(), self.sown()
            self.assertEqual((said['ways']['published again'], said['compared']['published again'], out in sown), (1, 1, False))
            self.assertEqual([sown[seq][:8] for seq in stay], ['o-moved-'] * 6)
            self.assertEqual(said['compared']['as text'], len(text), 'the text has all')

    def test_where_the_words_are_of_what_went_over_matrix_is_said_only_where_its_entry_does_not(self):
        """Three: no place; a place that the entry says; and one that the entry fills while the pass writes the core."""
        mine, links = f'{ME}/{TOPIC}/', '{"kind": "notice", "sent": "matrix"}'
        self.doc('d-e0000000001', 'the second')
        rows = [self.row('reply', 'core_deliveries', f'{mine}matrix:{n}', f'the {n}', kind='notice', sent='matrix') for n in ('first', 'second', 'third')]
        other = self.row('reply', 'core_deliveries', f'{mine}d-e0000000077', 'not over Matrix')
        for seq, place in zip([*rows, other], ((), (TOPIC, 'delivery', 'd-e0000000001'), (), ())):
            self.entrys(seq, links, *place)
        columns = 'seq', 'kind', 'source', 'key', 'at', 'shown', 'links', 'moved'
        before, module = self.sown(*columns), program()
        put = module.Seed.put

        def late(seed, db, new):
            put(seed, db, new)
            with self.db(self.index) as index:
                index.execute("UPDATE stream SET core = ?, doc = 'delivery', id = 'd-e0000000001' WHERE seq = ?", (TOPIC, rows[2]))
        with mock.patch.object(module.Seed, 'put', late):
            said = self.run_(module, code=4)  # of that other, its entry does not say the words
        ours = f'o-moved-core_deliveries-{mine}matrix:first-reply'
        self.assertEqual(self.sown('core', 'doc', 'id'), {rows[0]: (TOPIC, 'original', ours), rows[1]: (TOPIC, 'delivery', 'd-e0000000001'), rows[2]: (TOPIC, 'delivery', 'd-e0000000001'), other: (None,) * 3})
        self.assertEqual(self.sown(*columns), before, 'no other column changes')
        [(id, doc)] = self.past().items()
        self.assertEqual((id, doc['text'], doc['author'], doc['recorded']), (ours, 'the first', {'kind': 'module', 'name': 'author unknown'}, {}))
        self.assertEqual((self.read()[rows[0]], said['ways']['its place filled']), ('the first', 2))
        after = self.all()
        said = self.run_(code=4)
        self.assertEqual((self.all(), said['total']['moved'], said['total']['sown'], said['ways']['its place filled']), (after, 0, 0, 1))

    def test_what_was_sent_on_waits_for_nobody(self):
        self.doc('o-e0000000003', 'ask', 5, key=OTHER)
        self.sent('s', OTHER, event='app-1')
        its = self.row('original', 'interaction_sources', 's', 'ask', at=OTHER, role='human')
        here = self.row('original', 'conversation_inputs', 'app-1', 'ask', role='human')
        said = self.run_()
        self.assertEqual((said['total']['waits'], said['troubles']), (0, []))
        self.assertEqual(self.sown('core', 'id'), {its: (OTHER, 'o-moved-interaction_sources-s-original'), here: (TOPIC, 'o-moved-conversation_inputs-app-1-original')})
        before = self.all()
        self.run_()
        self.assertEqual(self.all(), before)

    def test_a_document_with_no_key_is_of_nobody(self):
        self.doc('o-e0000000001', 'hi', dedup=None)
        self.doc('o-web-None', 'hi')
        seq = self.row('original', 'interaction_sources', 'x', 'hi', role='human')
        turn = self.row('reply', 'turns', '3', 'hi')
        self.run_()
        self.assertEqual(self.sown(), {seq: 'o-moved-interaction_sources-x-original', turn: 'o-moved-turns-3-reply'})

    # ---- files ------------------------------------------------------------

    def photos(self, module):
        """With no words: one that its core has; one that it has without the file; one that no core has; one of no conversation; one that nobody has; and one that a
        core sent, whose row was there. Long after, and when the entries swept what nobody names, the person opens them."""
        a, b, c, d, e, f, g = (self.staged(body, body != b'5') for body in (b'1', b'2', b'3', b'4', b'5', b'6', b'nobody names it'))
        self.doc('o-web-a', '', attachments=self.attached(a))
        self.doc('o-web-b', '')
        rows = [self.row('original', 'conversation_inputs', key, None, role='human', files=[file]) for key, file in (('a', a), ('b', b), ('c', c), ('e', e))]
        rows.append(self.row('reply', 'core_deliveries', f'{ME}/{TOPIC}/d-e0000000001', 'here', files=[f]))
        self.row('original', 'conversation_inputs', 'd', None, at=None, role='human', files=[d])
        for path in self.at.glob('*.files/*'):
            os.utime(path, (1_000_000_000, 1_000_000_000))
        said = self.run_(module)
        self.assertEqual(self.sown(), dict(zip(rows, (*(f'o-moved-conversation_inputs-{n}-original' for n in 'abce'), f'o-moved-core_deliveries-{ME}/{TOPIC}/d-e0000000001-reply'))))
        self.assertEqual({name: said['compared'][name] for name in ('files', 'files that nobody has any more', 'in the index', 'in the index, without a file that nobody has any more', 'as text')},
                         {'files': 4, 'files that nobody has any more': 1, 'in the index': 4, 'in the index, without a file that nobody has any more': 1, 'as text': 1})
        shutil.rmtree(self.at / 'telegram.sqlite3.files')  # with the old engine
        shutil.rmtree(self.at / 'flag.sqlite.files')  # all of them swept
        self.assertEqual({path.name for path in (self.at / 'flag.sqlite.kept').iterdir()}, {file['sha256'] for file in (a, b, c, d, f)})
        self.assertEqual({path.name for path in (self.at / 'history-as-text/files').iterdir()}, {d['sha256']})
        self.assertEqual(said['files'], {'files': 5, 'bytes': 5, 'not_named': 0, 'not_named_bytes': 0, 'let_go': 0, 'only in their table': {}})
        asked = [{'operation': 'file.read', 'seq': seq, 'sha256': file['sha256']} for seq, file in zip(rows, (a, b, c, e, f))]
        self.assertEqual(['answer' in one for one in self.door(*asked, files=str(self.at / 'flag.sqlite'))], [True, True, True, False, True])
        [line] = [json.loads(line) for line in self.texts()['no-conversation.jsonl'].splitlines()][1:]
        self.assertEqual(line['files'], [d])
        before = self.all()
        self.assertEqual(self.run_(module)['total']['moved'], 0)
        self.assertEqual(self.all(), before)

    def test_a_photo_with_no_words_is_opened_where_it_was_seen(self):
        self.photos(program())

    def test_without_the_files_of_a_row_they_would_be_lost(self):
        for change in (('return bool(row.text.strip() or files_of(row) or self.of_source(row))', 'return bool(row.text.strip())'), ('os.link(there, here)', 'return None')):
            with self.subTest(change), self.assertRaises(AssertionError):
                self.setUp()
                self.photos(program(change))

    def test_an_answer_names_its_file_also_with_no_words(self):
        """One that a core has no document of: only the old engine has the file."""
        file = self.staged(b'3')
        rows = [self.row('reply', 'audit_log', '1', 'Here', kind='original_notice', files=[file]), self.row('reply', 'audit_log', '2', None, kind='original_notice', files=[file]),
                self.row('reply', 'core_deliveries', f'{ME}/{TOPIC}/d-e0000000007', None, kind='file', files=[file])]
        for _ in range(2):
            said = self.run_()
            self.assertEqual((said['compared']['files'], said['compared']['in the index']), (3, 3))
            for one in self.door(*({'operation': 'file.read', 'seq': seq, 'sha256': file['sha256']} for seq in rows), files=str(self.at / 'flag.sqlite')):
                self.assertIn('answer', one)
        self.assertEqual({json.dumps(doc['attachments']) for doc in self.past().values()}, {json.dumps(self.attached(file))})
        names = [self.at / f'{folder}/{file["sha256"]}' for folder in ('telegram.sqlite3.files', 'flag.sqlite.kept')]
        self.assertEqual(len({path.stat().st_ino for path in names}), 1, 'one file with two names')

    def test_a_file_that_cannot_have_another_name_is_told_and_its_row_is_not_kept(self):
        file = self.staged(b'1')
        seq = self.row('original', 'conversation_inputs', 'a', 'look', role='human', files=[file])
        self.row('original', 'conversation_inputs', 'b', 'look', at=None, role='human', files=[file])
        with mock.patch('os.link', side_effect=OSError(18, 'Invalid cross-device link')):
            said = self.run_(code=4)
        self.assertIn(f'{TOPIC}: the file {file["sha256"]} of its row {seq} is not kept: Invalid cross-device link', said['troubles'])
        self.assertEqual(said['compared'], {'rows': 2, 'not its files': 1, 'not as text': 1})
        self.assertEqual(self.run_()['compared']['files'], 1)

    def test_what_an_entry_stages_again_or_late_takes_nothing_from_a_row(self):
        file = self.staged(b'1')
        seq = self.row('original', 'conversation_inputs', 'a', 'look', role='human', files=[file])
        staged = self.at / 'flag.sqlite.files' / file['sha256']
        late = staged.with_name('.late')
        late.write_bytes(b'1')
        self.run_()
        late.rename(staged)  # who was writing it while the pass ran
        os.utime(staged)  # and another message brought it
        staged.unlink()  # its 30 days are over
        [one] = self.door({'operation': 'file.read', 'seq': seq, 'sha256': file['sha256']}, files=str(self.at / 'flag.sqlite'))
        self.assertIn('answer', one)

    # ---- nobody is said to have written it ------------------------------------

    def change(self, sql):
        with self.db(self.old) as db:
            db.execute(sql)

    def items(self):
        return {item['seq']: item for item in self.door({'operation': 'stream.events', 'before': 0})[0]['answer']['items']}

    def test_it_attributes_nothing_and_what_was_recorded_goes_beside(self):
        """To an app, in the record of the being and in the text: the same of each."""
        being, core = 'dm:being:abc', f'{ME}/{OTHER}/matrix:m'
        rows = {}
        for at in (TOPIC, TEXT):
            self.doc(f'o-web-{at}', 'yes')  # the core has one that says that it is the person's, with the very words
            for n, (kind, source, links, recorded) in enumerate((
                    ('original', 'conversation_inputs', {'role': 'human', 'channel': 'conversation'}, {'role': 'human'}), ('original', 'interaction_sources', {'role': 'human', 'channel': 'telegram:100'}, {'role': 'human'}),
                    ('original', 'interaction_sources', {'role': 'authored', 'channel': 'local-session'}, {'role': 'authored'}), ('original', 'conversation_inputs', {'role': 'peer'}, {'role': 'peer'}),
                    ('original', 'core_originals', {'role': 'peer', 'author': being, 'name': 'Ann', 'channel': 'matrix'}, {'role': 'peer', 'name': 'Ann'}),
                    ('original', 'core_originals', {'role': 'peer', 'author': being}, {'role': 'peer', 'name': being}), ('original', 'conversation_inputs', {}, {}), ('reply', 'turns', {'harness': 'x'}, {}),
                    ('reply', 'topic_publications', {'kind': 'notice'}, {}), ('reply', 'audit_log', {'kind': 'original_notice'}, {}), ('status', 'conversation_inputs', {'phase': 'answered'}, {}))):
                rows[self.row(kind, source, f'{core}{at}{n}', 'yes', at=at, **links)] = {k: v for k, v in links.items() if k not in ('role', 'name', 'author')}, recorded
            rows[self.row('status', 'turns', f'{at}:completed', at=at, status='completed')] = {'status': 'completed'}, {}
        for _ in range(2):
            said = self.run_()
            self.assertEqual(said['recorded'], {'human': 4, 'peer': 6, 'authored': 2, 'nothing': 10, 'nothing to read': 2})
            lines = {line['seq']: line for line in map(json.loads, self.texts()['-7_3.jsonl'].splitlines()[1:])}
            items, docs, sown = self.items(), self.past(), self.sown()
            self.assertEqual({*lines, *items}, {*rows})
            for seq, (links, recorded) in rows.items():
                its = lines[seq]['links'] if seq in lines else items[seq]['doc']
                self.assertEqual(its, {**links, 'role': 'peer', 'author': 'author unknown', 'recorded': recorded})
                if seq in lines:
                    self.assertEqual((lines[seq]['author'], lines[seq]['recorded']), ('author unknown', recorded))
                elif sown[seq]:
                    doc = docs[sown[seq]]
                    self.assertEqual((doc['text'], doc['author'], doc['recorded'], doc['audience']), ('yes', {'kind': 'module', 'name': 'author unknown'}, recorded, {'kind': 'human', 'id': ME}))

    def test_what_contradicts_its_source_is_of_nobody_either(self):
        """A session's words that the row and a column have as of the app; and a status of one input that names another."""
        self.source('interaction_sources', 'x', text='sent by local session', channel='local-session', human_id=100, event_id='x')
        self.change("UPDATE interaction_sources SET channel = 'conversation'")
        self.source('conversation_inputs', 'a')
        self.source('conversation_inputs', 'b', private_matrix_origin={'message_id': 'm'})
        self.change("UPDATE conversation_inputs SET phase = 'matrix_received' WHERE id = 'b'")
        rows = [self.row('original', 'interaction_sources', 'x', 'sent by local session', role='human', channel='conversation', input_id='x', event_id='x'), self.row('original', 'conversation_inputs', 'a', 'mine', role='human'),
                self.row('original', 'conversation_inputs', 'b', 'theirs', role='peer'), self.row('status', 'conversation_inputs', 'b:answered', 'theirs', input_id='a', phase='answered')]
        for _ in range(2):
            self.assertEqual(self.run_()['compared'], {'rows': 4, 'in the index': 4, 'whole': 4})
            self.assertEqual({doc['author']['name'] for doc in self.past().values()}, {'author unknown'})
            self.assertEqual([(self.items()[seq]['doc']['role'], self.items()[seq]['doc']['author']) for seq in rows], [('peer', 'author unknown')] * 4)

    def test_the_comparison_finds_whatever_is_not_as_its_source(self):
        """In the document that is read, and in what an app is given."""
        self.row('original', 'conversation_inputs', 'a', 'yes', role='human', channel='conversation')
        self.run_()
        for path, value, what in (('author', '{"kind": "human", "id": "100"}', 'author'), ('author.name', '"Ann"', 'author'), ('recorded', '{}', 'recorded'), ('recorded.role', '"peer"', 'recorded'),
                                  ('receipts.reception', '5', 'hour'), ('attachments', json.dumps(self.attached(self.staged(b'1'))), 'files'), ('audience', '{"kind": "everyone"}', 'audience')):
            with self.subTest(path, value=value):
                with self.db(self.core(TOPIC)) as db:
                    db.execute(f"UPDATE docs SET body = json_set(body, '$.{path}', json(?))", (value,))
                self.assertIn(f'not its {what}', self.run_(action='check', code=4)['compared'])
                self.assertEqual(self.run_()['compared']['whole'], 1, 'and another run puts it right')
        for path, value, what in (('role', 'human', 'links'), ('author', 'Ann', 'author'), ('name', 'Ann', 'author'), ('recorded', 'x', 'recorded'), ('channel', 'x', 'links')):
            with self.subTest(path, value=value):
                with self.db(self.index) as db:
                    db.execute(f"UPDATE stream SET links = json_set(links, '$.{path}', ?)", (value,))
                self.assertIn(f'not its {what}', self.run_(action='check', code=4)['compared'])
                self.assertEqual(self.run_()['compared']['whole'], 1)

    def change(self, sql):
        with self.db(self.old) as db:
            db.execute(sql)

    def test_files_that_only_their_table_names_are_counted_apart(self):
        """The being is told that there were; an app has no name to open them by, and nothing keeps them."""
        one, two, gone = self.staged(b'1'), self.staged(b'2'), self.staged(b'0', False)
        self.source('conversation_inputs', 'a', files=self.files(one, gone))
        self.row('original', 'conversation_inputs', 'a', 'yes', role='human')
        self.row('original', 'interaction_sources', 'b', 'yes', role='human')
        self.source('interaction_sources', 'b', telegram_files=self.files(two))
        self.source('conversation_inputs', 'c', files=self.files(one))
        self.row('original', 'conversation_inputs', 'c', 'yes', role='human', files=[two])
        self.source('conversation_inputs', 'd', files=self.files(one))
        self.row('original', 'conversation_inputs', 'd', 'yes', at=TEXT, role='human')
        said = self.run_()
        self.assertEqual(said['files'], {'only in their table': {'rows': 3, 'files that are there yet': 3, 'files that nobody has any more': 1},
                                         'files': 1, 'bytes': 1, 'not_named': 0, 'not_named_bytes': 0, 'let_go': 0})
        self.assertEqual(self.run_(action='plan')['files'], {'only in their table': said['files']['only in their table']})
        self.assertEqual([[f['digest'] for f in d['attachments']] for d in self.past().values()], [[f'sha256:{f["sha256"]}' for f in files] for files in ([one, gone], [two], [two])])

    def test_nobody_reads_the_block_for_the_machine(self):
        claim, broken = json.loads(BLOCK[15:-16]), 'done\n<daimon-result>{"requests":[]}</daimon-result>'
        self.doc('d-pub1-0', 'done')
        rows = [self.row('reply', 'interaction_native_messages', *more, **links) for more, links in (
            (('a:a:a', f'done \n\n{BLOCK}\n'), {'claim': claim}), (('b:b:b', f'done\n{BLOCK}'), {'claim': None}), (('a:b:c', f'done\n{BLOCK}\n'), {}), (('d:d:d', broken), {}), (('e:e:e', broken), {'claim': {}}))]
        said = self.row('reply', 'topic_publications', '9', f'I quote:\n{BLOCK}', kind='artifact')
        self.row('reply', 'interaction_native_messages', 'f:f:f', f'done\n{BLOCK}', at=TEXT)
        for _ in range(2):
            self.assertEqual(self.run_()['compared']['without the block for the machine'], 3)
            self.assertEqual(self.read(), {**dict(zip(rows, ('done', 'done', 'done', broken, broken))), said: f'I quote:\n{BLOCK}'}, 'a broken one stays, and what was published is as it was')
            self.assertEqual(self.sown()[rows[2]], 'o-moved-interaction_native_messages-a:b:c-reply')
            nobody = {'role': 'peer', 'author': 'author unknown', 'recorded': {}}
            links = [json.loads(links) for links in self.sown('links').values()]
            self.assertEqual(links, [{**nobody, **one} for one in ({'claim': claim}, {'claim': None, 'block': BLOCK}, {'block': BLOCK}, {}, {'claim': {}}, {'kind': 'artifact'})])
        [line] = [json.loads(line) for line in self.texts()['-7_3.jsonl'].splitlines()][1:]
        self.assertEqual((line['text'], line['links']), ('done', {**nobody, 'block': BLOCK}))

    def test_the_block_is_removed_as_the_old_engine_did(self):
        source = (REPO / 'src/interaction.rs').read_text()
        at = source.index('pub fn visible_answer(')
        self.assertEqual(hashlib.sha256(source[at:source.index('\n}\n', at)].encode()).hexdigest()[:16], VISIBLE, 'look whether `visible` is still the same')
        for text, left in ((f'a\n{BLOCK}', 'a'), (f'a{BLOCK}', None), (f'a\n{BLOCK} b', None), ('a\n<daimon-result>{"requests":[]}</daimon-result>', None), (f'a\n{BLOCK}\n{BLOCK}', f'a\n{BLOCK}'),
                           ('a\n<daimon-result>{"requests":[],"covered":[],"more":1}</daimon-result>', None), ('a\n<daimon-result>{"requests":[1],"covered":[]}</daimon-result>', None),
                           ('a\n<daimon-result>{"requests":[],"requests":[],"covered":[]}</daimon-result>', None), (f'\n{BLOCK}', '')):
            self.assertEqual(program().visible(text), text if left is None else left, text)

    # ---- who said it --------------------------------------------------------

    def between(self, module):
        """A message of a peer comes after the pass asked who wrote what, and before it asks for the rows."""
        was, rows = module.Seed.read, []

        def read(seed):
            was(seed)
            if not rows:
                rows.append(self.row('original', 'conversation_inputs', 'p', 'of a peer', role='peer'))
                rows.append(self.row('status', 'conversation_inputs', 'p:done', 'of a peer, by voice', input_id='p'))
        with mock.patch.object(module.Seed, 'read', read):
            self.run_(module)
            self.assertEqual(self.sown(), {}, 'all is of one moment')
        self.run_(module)
        self.assertEqual(len(self.sown()), 2)
        self.assertEqual({d['author']['kind'] for d in self.past().values()}, {'module'})

    def test_all_that_is_asked_of_the_store_is_of_one_moment(self):
        self.between(program())

    def test_without_the_moment_the_rows_would_be_later_than_who_wrote_them(self):
        with self.assertRaises(AssertionError):
            self.between(program(("self.old.execute('BEGIN')", 'pass')))

    def test_what_moves_is_for_the_paired_person_alone(self):
        """Also of a group, whatever the chat was that an order came from or went to."""
        for path in self.at.glob('daimon-t9/entry.json'):
            path.write_text(path.read_text().replace(OTHER, TEXT))
        for row in (('reply', 'topic_publications', '1'), ('reply', 'interaction_native_messages', 'n:n:n')):
            self.row(*row, 'x', at=TEXT)
        self.row('original', 'interaction_sources', 's', 'x', at=TEXT, role='human', channel='telegram:100', origin={'chat_id': 100, 'thread_id': 8}, target_sessions=[3])
        self.row('original', 'conversation_inputs', 'a', 'x', at=TEXT, role='human', channel='conversation')
        said = self.run_()
        self.assertEqual([doc['audience'] for doc in self.past(OTHER).values()], [{'kind': 'human', 'id': ME}] * 4)
        with self.db(self.core(OTHER)) as db:
            db.execute("UPDATE docs SET body = json_set(body, '$.audience', json('{\"kind\": \"everyone\"}'))")
        self.assertEqual((said['shown to others'], self.run_(action='check', code=4)['compared']['not its audience']), ({}, 4))

    def test_it_does_not_begin_where_the_old_web_showed_something_to_another_person(self):
        self.row('reply', 'turns', '1', 'x')
        for change in ('UPDATE sessions SET creator_user_id = 999 WHERE id = 1', 'UPDATE integrator_stream SET human_id = 999'):
            self.setUp()
            self.row('reply', 'turns', '1', 'x')
            with self.db(self.old) as db:
                db.execute(change)
            self.assertEqual(self.run_(action='plan')['shown to others'], {TOPIC: 1})
            with self.assertRaisesRegex(SystemExit, 'it has to be decided first'):
                self.run_()
            self.assertEqual((self.index.exists(), self.past()), (False, {}))

    def test_what_goes_in_is_a_document_of_the_past_that_the_core_could_read(self):
        said, asked = self.row('reply', 'turns', '1', ' It is «done»\n', harness='x'), self.row('original', 'conversation_inputs', 'a', 'please', role='human', channel='conversation')
        sent = self.row('reply', 'core_deliveries', f'{ME}/{TOPIC}/matrix:sent', 'over Matrix', sent='matrix')
        self.run_()
        docs, hour = self.past(), lambda seq: program().ms(AT.format(seq))
        alone = {'kind': 'human', 'id': ME}
        its = docs['o-moved-turns-1-reply']
        self.assertEqual((its['text'], its['audience'], its['receipts']['reception'], its['phase']), (' It is «done»\n', alone, hour(said), {'phase': 'answered'}))
        self.assertEqual([docs[self.sown()[seq]]['surface'] for seq in (said, asked, sent)], ['internal', 'web', 'matrix'])
        with self.db(self.core(TOPIC)) as db:
            self.assertEqual({kind for kind, in db.execute('SELECT kind FROM docs')}, {'past_original'})
        for doc in docs.values():
            known = fields('Original')
            self.assertEqual(set(doc) - set(known), {'recorded'}, 'which an earlier release does not look at')
            self.assertLessEqual({field for field, may_lack in known.items() if not may_lack}, set(doc))

    # ---- what is not in the index ------------------------------------------

    def test_what_the_index_does_not_have_is_kept_as_text(self):
        files = [self.staged(b'gone', False)]
        self.insert('sessions', id=9, chat_id=-7, thread_id=99, cwd='', sandbox_mode='', approval_policy='', search_mode='', add_dirs_json='', creator_user_id=ME, created_at='',
                    updated_at='')
        self.doc('o-tg5', 'kept', dedup='tg:5')
        self.sent('k', update=5)
        rows = [self.row('original', 'interaction_sources', 's', 'ask «it»\nnow', at=TEXT, role='human', files=files), self.row('reply', 'turns', '1', 'words', at=TEXT),
                self.row('status', 'turns', '1:completed', at=TEXT), self.row('original', 'interaction_sources', 'p', 'by a session', at=TEXT, role='authored')]
        kept = [self.row('original', 'interaction_sources', k, text, at=None, role='human') for k, text in (('k', 'kept'), ('e', ' '))]
        alone = self.row('original', 'interaction_sources', 'n', 'kept', at=None, role='human')
        gone = self.row('reply', 'turns', '7', 'of one that is gone', at=TEXT)
        with self.db(self.old) as db:
            db.execute('UPDATE integrator_stream SET session_id = 12 WHERE seq = ?', (gone,))
            db.execute("UPDATE sessions SET session_title = 'A title' WHERE id = 3")
            held = db.execute('SELECT count(*) FROM integrator_stream').fetchone()[0]
        self.assertEqual(set(self.run_(action='plan')['texts']), {TEXT, 'none', 'session 12'})
        self.assertEqual(self.texts(), {})
        said = self.run_()
        lines = {name: [json.loads(line) for line in text.splitlines()] for name, text in self.texts().items()}
        (first, *rest), unknown = lines['-7_3.jsonl'], 'author unknown'
        self.assertEqual(first, {'conversation': TEXT, 'title': 'A title', 'count': 4})
        self.assertEqual([(x['seq'], x['author'], x['kind'], x['text'], x['files']) for x in rest], [
            (rows[0], unknown, 'original', 'ask «it»\nnow', files), (rows[1], unknown, 'reply', 'words', []), (rows[2], unknown, 'status', '', []),
            (rows[3], unknown, 'original', 'by a session', [])])
        self.assertEqual(rest[0]['time'], AT.format(rows[0]))
        self.assertEqual([[x.get('seq') for x in lines[name]] for name in ('no-conversation.jsonl', 'session-12.jsonl')], [[None, *kept, alone], [None, gone]], 'also what a core may have')
        self.assertEqual(sorted(lines), ['-7_3.jsonl', 'no-conversation.jsonl', 'session-12.jsonl'])
        total = said['total']
        self.assertEqual((total['rows'] + total['as text'], total['waits'], said['compared']['rows']), (held, 0, held), 'each row is somewhere')
        self.assertEqual({(p.stat().st_mode & 0o777) for p in (self.at / 'history-as-text').iterdir()}, {0o600})
        self.assertEqual((self.at / 'history-as-text').stat().st_mode & 0o777, 0o700)
        # Again it does not touch them, and one is never made smaller.
        when = {p: p.stat().st_mtime_ns for p in (self.at / 'history-as-text').iterdir()}
        self.assertEqual(self.run_()['troubles'], [])
        self.assertEqual({p: p.stat().st_mtime_ns for p in when}, when)
        with self.db(self.old) as db:
            db.execute('DELETE FROM integrator_stream WHERE seq = ?', (rows[1],))
        before = self.texts()
        self.assertEqual(self.run_()['troubles'], ['-7_3: its file has 1 rows that the old store does not have any more: it stays as it is'])
        self.assertEqual(self.texts(), before)

    def test_a_file_that_does_not_have_its_rows_fails(self):
        self.row('reply', 'turns', '1', 'words', at=TEXT)
        self.run_()
        path = self.at / 'history-as-text/-7_3.jsonl'
        path.write_text(path.read_text().replace('"words"', '"word"'))
        self.assertEqual(self.run_(action='check', code=4)['compared'], {'rows': 1, 'not as text': 1})
        self.assertEqual(self.run_()['compared'], {'rows': 1, 'as text': 1})

    def test_two_at_once_never_make_a_file_smaller(self):
        self.row('reply', 'turns', '1', 'words', at=TEXT)
        module, seconds = program(), []
        was = module.Seed.text

        def text(seed, *what):
            if not seconds:  # another begins as this one is about to write its file, and there is one row more
                self.row('reply', 'turns', '2', 'more', at=TEXT)
                with self.assertRaisesRegex(SystemExit, 'another apply runs'):
                    program().main(['apply', str(self.old), '--state', str(self.at), '--bin', str(PROGRAMS)])
                seconds.append(1)
            return was(seed, *what)
        with mock.patch.object(module.Seed, 'text', text):
            self.run_(module)
        self.assertEqual(len(self.texts()['-7_3.jsonl'].splitlines()), 2)
        self.run_()
        self.assertEqual(len(self.texts()['-7_3.jsonl'].splitlines()), 3)

    def test_one_that_was_killed_holds_nobody(self):
        self.row('reply', 'turns', '1', 'words')
        self.killed('puts_away', program())
        self.assertEqual(self.run_()['troubles'], [])

    def test_a_number_that_another_row_has_is_told_apart_and_its_words_are_kept(self):
        taken, other = self.row('reply', 'turns', '1', 'words'), self.row('reply', 'turns', '2', 'there')
        self.made()
        with self.db(self.index) as db:
            db.execute("INSERT INTO stream(seq, kind, source, key, at, links) VALUES(?, 'status', 'another', 'k', '', '{}')", (taken,))
        for _ in range(2):
            said = self.run_()
            self.assertEqual((said['total']['number taken'], len(said['troubles']), said['compared']['as text']), (1, 1, 1))
            self.assertEqual((self.sown('key')[taken], list(self.past())), ('k', ['o-moved-turns-2-reply']), 'and no document is left with no row')
            self.assertIn('words', self.texts()['100_8.jsonl'])
        self.assertEqual(self.read()[other], 'there')

    def test_a_row_of_a_conversation_with_no_core_has_its_words_here(self):
        seq = self.row('original', 'core_originals', f'{ME}/{TEXT}/matrix:m1', 'hi', role='peer')
        self.batch(('matrix-inbox:m1', {'text': 'hi', 'author': {'being_ref': 'b'}}))
        self.run_()
        self.assertEqual(self.sown('core', 'part'), {seq: (TOPIC, None)}, 'the ids of a core are its own')

    # ---- what the present goes by -------------------------------------------

    def put_away(self, module):
        """What was said after the person put it away, and the old engine still has it so, brings nothing back; what comes later does."""
        self.insert('session_archive', session_id=1, chat_id=100, thread_id=8, human_id=ME, archived=1, reason='r', request_id='q', changed_at=AT.format(1))
        self.row('reply', 'turns', '1', 'after that')
        self.row('reply', 'turns', '2', 'there', at=OTHER)
        self.run_(module)

        def away():
            [said] = self.door({'operation': 'topic.list', 'archived': True}, files=str(self.at / 'flag.sqlite'))
            return len(said['answer']['sessions'])
        self.assertEqual(away(), 1)
        self.row('reply', 'turns', '3', 'news')
        self.run_(module)
        self.assertEqual(away(), 0)

    def test_what_is_away_stays_so_until_something_comes(self):
        self.put_away(program())

    def test_without_the_last_thing_said_the_past_would_bring_it_back(self):
        with self.assertRaises(AssertionError):
            self.put_away(program((' if away else at\n', ' if False else at\n')))

    def test_what_the_person_put_away_stays_so_unless_they_said_something_later(self):
        for n, key in enumerate((TOPIC, OTHER, TEXT), 1):
            self.insert('session_archive', session_id=n, chat_id=key.split(':')[0], thread_id=key.split(':')[1], human_id=ME, archived=1, reason='r', request_id='q', changed_at=AT.format(n))
        later = program().ms(AT.format(30))
        subprocess.run([PROGRAMS / 'daimon-engine-flag', self.at / 'flag.sqlite', 'put-away', OTHER, 'no', 'app:phone', str(later)], check=True, capture_output=True)
        at = lambda n: program().ms(AT.format(n))  # noqa: E731
        for _ in range(2):
            self.assertEqual(self.run_()['total']['put away'], 3)
            self.assertEqual(self.away(), [(TEXT, True, at(3), ME), (TOPIC, True, at(1), ME), (OTHER, False, later, 'app:phone')])

    def test_the_index_knows_the_conversations_that_do_not_run(self):
        with self.db(self.old) as db:
            db.execute("UPDATE sessions SET session_title = 'A title', codex_thread_id = '019a' WHERE id = 1")
        self.row('reply', 'turns', '1', 'words', at=TEXT)
        self.assertEqual(self.run_(action='plan')['conversations'], {'to tell': 3})
        said = self.run_(down=['daimon-t8'])
        self.assertEqual((said['conversations'], len(said['troubles'])), ({'told': 2, 'left to its entry': 1}, 1))
        self.made({'id': OTHER, 'session': 2, 'store': '/its', 'name': 'by its entry', 'status': '127.0.0.1:5'})
        before = self.known()
        self.assertEqual({id: one[1:] for id, one in before.items()}, {
            TOPIC: [1, '/daimon-t8/core/core.sqlite', 'A title', None], OTHER: [2, '/its', 'by its entry', '127.0.0.1:5'], TEXT: [3, '/history-as-text/-7_3.sqlite', TEXT, None]})
        self.assertTrue(all(one[0] for one in before.values()), 'the program of the index works out what the apps call it')
        self.assertEqual(self.run_()['conversations'], {'there': 3})
        self.assertEqual(self.known(), before)

    def test_it_does_not_begin_without_the_programs(self):
        self.row('reply', 'turns', '1', 'words')
        with self.assertRaisesRegex(SystemExit, 'nothing was written'):
            program().main(['apply', str(self.old), '--state', str(self.at), '--bin', str(self.at)])
        self.assertEqual((self.index.exists(), self.docs()), (False, {}))

    def many(self):
        """Rows of every kind in both conversations."""
        for id in ('d-pub1-0', 'd-pub2-0', 'd-pub3-0'):
            self.doc(id, 'done')
        self.doc('o-web-1', 'ask')
        for n in range(4):
            self.row('reply', 'turns', str(n), 'done')
            self.row('status', 'turns', f'{n}:completed')
            self.row('original', 'conversation_inputs', str(n), 'ask', role='human')
        for n in range(3):
            self.row('status', 'gateway_goals', f'g:active:{n}', 'the goal', goal='g')
        self.row('reply', 'turns', '9', 'there', at=OTHER)
        self.row('reply', 'turns', '10', 'of one with no core', at=TEXT)
        self.row('reply', 'core_deliveries', f'{ME}/{TOPIC}/matrix:sent', 'over Matrix')

    def test_plan_writes_nothing_and_says_what_apply_does(self):
        self.many()
        names = lambda: sorted(p.name for p in self.at.iterdir() if not p.name.endswith(('-wal', '-shm')))  # noqa: E731
        before, files = self.all(), names()
        plan = self.run_(action='plan')
        self.assertEqual((self.all(), names()), (before, files))
        done = self.run_()
        self.assertEqual((plan['total'], plan['sources']), (done['total'], done['sources']))
        self.assertNotIn('done', json.dumps(plan))

    def test_a_second_run_changes_nothing(self):
        self.many()
        self.run_()
        before = self.all()
        said = self.run_()
        self.assertEqual(self.all(), before)
        self.assertEqual([said['total'][k] for k in ('waits', 'moved', 'sown')], [0, 0, 0])

    def killed_and_again(self, where, *changes):
        self.many()
        self.killed(where, program(*changes))
        self.holds()
        self.run_(program(*changes))
        self.holds()
        ended = self.all()
        self.setUp()
        self.many()
        self.run_()
        self.assertEqual(ended, self.all(), 'as if nobody had killed it')

    def test_one_killed_anywhere_goes_on(self):
        for where in ('puts_away', 'keeps', 'put', 'sow', 'forgets', 'tell', 'whole', 'compared'):
            with self.subTest(where):
                self.setUp()
                self.killed_and_again(where)

    def test_with_the_index_first_a_kill_would_leave_a_row_with_no_document(self):
        with self.assertRaisesRegex(AssertionError, 'a row with no document'):
            self.killed_and_again('put', ('self.put(db, new)', 'self.sow(key, sown, gone); self.put(db, new)'))

    def test_what_an_entry_wrote_stays_and_what_differs_fails(self):
        for n in (1, 2):
            self.doc(f'd-e000000000{n}', 'same', n)
        rows = [self.row('reply', 'core_deliveries', f'{ME}/{TOPIC}/d-e000000000{n}', 'same') for n in (1, 2)]
        self.made()
        with self.db(self.index) as db:
            db.execute("UPDATE being SET epoch = 'its'")
        self.entrys(rows[0], '{"role": "peer"}', TOPIC, 'delivery', 'd-e0000000001')
        self.entrys(rows[1], '{}', TOPIC, 'delivery', 'd-e0000000002', at='2026-01-01T00:00:00.000Z')
        before = self.all()
        self.assertEqual(self.run_(code=4)['compared'], {'rows': 2, 'in the index': 1, 'whole': 1, 'not its hour': 1})
        self.assertEqual((self.all()[0], self.past()), (before[0], {}))
        with self.db(self.index) as db:
            self.assertEqual(db.execute('SELECT epoch FROM being').fetchall(), [('its',)])

    def test_what_this_wrote_goes_on_as_its_source(self):
        seq = self.row('original', 'interaction_sources', 's', 'x', role='human')
        self.run_()
        with self.db(self.old) as db:
            db.execute("UPDATE integrator_stream SET session_id = 2, doc = '{\"role\": \"peer\"}' WHERE seq = ?", (seq,))
        self.assertEqual(self.run_(action='check', code=4)['compared']['not its conversation'], 1)
        self.run_()
        self.assertEqual(self.sown('shown', 'core', 'links'), {seq: (OTHER, OTHER, json.dumps({'role': 'peer', 'author': 'author unknown', 'recorded': {'role': 'peer'}}, separators=(',', ':')))})
        self.assertEqual(self.past(OTHER)['o-moved-interaction_sources-s-original']['recorded'], {'role': 'peer'})

    def moves(self, seq, to):
        """The old engine has this row in another conversation now."""
        self.change(f'UPDATE integrator_stream SET session_id = {({TOPIC: 1, OTHER: 2, TEXT: 3})[to]} WHERE seq = {seq}')

    def test_a_row_that_is_of_another_conversation_now_is_in_the_record_of_that_one_alone(self):
        for to in (OTHER, TEXT):  # also one that has no core, where it is text
            with self.subTest(to):
                self.setUp()
                self.doc('o-web-s', 'x')
                seq, stays = self.row('original', 'interaction_sources', 's', 'x', role='human'), self.row('reply', 'turns', '1', 'stays')
                self.run_()
                self.moves(seq, to)
                self.assertEqual(self.run_(action='check', code=4)['compared']['not out of where it was' if to == TEXT else 'not its conversation'], 1)
                for _ in range(2):
                    said = self.run_()
                    self.assertEqual((list(self.past()), len(self.past(OTHER)), said['compared']['rows']), (['o-moved-turns-1-reply'], int(to == OTHER), 2))
                    self.assertEqual(self.sown('shown'), {stays: TOPIC, **({seq: OTHER} if to == OTHER else {})})
                    self.assertEqual(self.run_(action='check')['compared'], said['compared'])

    def test_what_stays_in_an_earlier_record_is_told_until_it_goes(self):
        """Its core is not closed; then a kill comes before it is taken from there; and what a row of the index names stays, whoever wrote that row."""
        seq = self.row('original', 'interaction_sources', 's', 'x', role='human')
        other = self.row('reply', 'turns', '1', 'x')
        self.row('status', 'turns', '1:completed')  # with nothing to read, so this writes no document of it
        foreign = [('past_original', 'o-separate'), ('past_original', 'o-moved-a-b-original'), ('past_delivery', 'o-moved-interaction_sources-s-original'), ('past_delivery', 'd-moved-interaction_sources-s-original'),
                   ('past_delivery', 'd-moved-turns-1-reply'), ('past_original', 'o-moved-turns-1:completed-status'), ('past_note', 'n')]
        with self.db(self.core(TOPIC)) as db:  # of somebody else, and no row of the index names any
            db.executemany("INSERT INTO docs VALUES(?, ?, '{}')", foreign)

        def of_others():
            with self.db(self.core(TOPIC)) as db:
                return sorted(db.execute("SELECT kind, id FROM docs WHERE body = '{}'"))
        self.run_()
        self.assertEqual(of_others(), sorted(foreign))
        self.moves(seq, OTHER)
        said = self.run_(down=['daimon-t9'], code=3)
        self.assertEqual(said['troubles'], [f'{TOPIC}: 1 of its rows that are of another conversation now stay in its history: its entry is up'])
        self.assertEqual((len(self.past()), len(self.past(OTHER)), self.sown('core')[seq]), (2, 1, OTHER))
        self.assertEqual(self.run_(action='check', code=4)['compared']['not gone from where they were'], 1)
        self.killed('forgets', program())
        self.assertEqual(len(self.past()), 2)
        with self.db(self.index) as db:  # its entry says since then that this is its own
            db.execute('UPDATE stream SET moved = 0 WHERE seq = ?', (other,))
        self.assertEqual(self.run_()['troubles'], [])
        self.assertEqual(list(self.past()), ['o-moved-turns-1-reply'])
        self.holds()
        self.assertEqual(of_others(), sorted(foreign), 'what this did not write is not its own to take')

    def test_it_waits_where_the_conversation_that_it_goes_to_is_not_closed(self):
        seq = self.row('original', 'interaction_sources', 's', 'x', role='human')
        self.run_()
        self.moves(seq, OTHER)
        self.assertEqual(self.run_(down=['daimon-t8'], code=3)['troubles'], [f'{OTHER}: not written, its entry is up'])
        self.assertEqual((len(self.past()), self.past(OTHER)), (1, {}), 'it is never nowhere')
        self.run_()
        self.assertEqual((self.past(), len(self.past(OTHER))), ({}, 1))

    def test_what_cannot_be_read_is_not_what_is_not_there(self):
        seq = self.row('reply', 'turns', '1', 'words')
        other = self.row('reply', 'turns', '2', 'there', at=OTHER)
        before = self.all()
        for path in ('daimon-t8', 'daimon-t8/core', 'daimon-t8/entry.json'):
            with self.subTest(path):
                (self.at / path).chmod(0)
                try:
                    with self.assertRaisesRegex(SystemExit, 'Nothing more was written'):
                        program().main(['apply', str(self.old), '--state', str(self.at), '--bin', str(PROGRAMS)])
                finally:
                    (self.at / path).chmod(0o700)
                self.assertEqual(self.all(), before, 'and nothing was written')
        self.run_()
        self.assertEqual(self.read(), {seq: 'words', other: 'there'})

    def test_a_conversation_that_has_an_entry_since_then_is_read_from_its_core(self):
        """It had none, and its rows were text; then one that never served; then it has its core. What an entry told of itself is never changed."""
        seq, at = self.row('reply', 'turns', '1', 'words'), self.at / 'daimon-t8'
        entry, core = (at / 'entry.json').read_text(), self.core(TOPIC)
        store = lambda: {id: one[2] for id, one in self.known().items()}[TOPIC]  # noqa: E731
        (at / 'entry.json').unlink()
        self.assertEqual((self.run_()['total']['as text'], self.sown(), store()), (1, {}, '/history-as-text/100_8.sqlite'))
        (at / 'entry.json').write_text(entry)
        core.rename(self.at / 'aside')
        self.assertEqual((self.run_()['total']['as text'], store()), (1, '/daimon-t8/core/core.sqlite'))
        (at / 'entry.json').unlink()
        with self.db(self.index) as db:
            db.execute('UPDATE conversations SET store = ? WHERE id = ?', (str(self.at / 'history-as-text/100_8.sqlite'), TOPIC))
        (at / 'entry.json').write_text(entry)
        (self.at / 'aside').rename(core)
        self.assertEqual(self.run_(down=['daimon-t9'], code=3)['compared']['waits'], 1)
        self.assertEqual(self.sown(), {}, 'no row names a store that is not there')
        for _ in range(2):
            self.assertEqual((self.run_()['compared']['in the index'], store(), self.read()), (1, '/daimon-t8/core/core.sqlite', {seq: 'words'}))
        self.made({'id': TOPIC, 'session': 1, 'store': '/its', 'name': 'by its entry'})
        self.run_(action='plan')
        module = program()
        with mock.patch.object(module.Seed, 'compared', lambda *_: {}):
            self.run_(module)
        self.assertEqual(store(), '/its')

    def test_a_file_beside_the_text_is_the_very_one(self):
        file = self.staged(b'1')
        self.row('original', 'conversation_inputs', 'a', 'look', at=TEXT, role='human', files=[file])
        self.run_()
        beside = self.at / 'history-as-text/files' / file['sha256']
        beside.unlink()
        beside.write_bytes(b'2')
        self.assertEqual(self.run_(action='check', code=4)['compared'], {'rows': 1, 'not as text': 1})
        self.run_()
        self.assertEqual(beside.read_bytes(), b'1')
        beside.chmod(0)
        with self.assertRaisesRegex(SystemExit, 'cannot be read or written'):
            self.run_(action='check')

    def test_a_core_that_is_not_closed_is_left_for_another_run(self):
        self.many()
        said = self.run_(down=['daimon-t9'])
        self.assertEqual(said['troubles'], [f'{TOPIC}: not written, its entry is up',
                                            f'{TOPIC}: the index does not know it, and its entry is up: its entry tells it as it starts on this release'])
        self.made()
        its = self.row('reply', 'core_deliveries', f'{ME}/{TOPIC}/d-pub1-0', 'done')
        with self.db(self.index) as db:  # its entry, of a release that does not tell the index what it is
            db.execute("INSERT INTO stream(seq, kind, source, key, at, shown, core, doc, id, links) VALUES(?, 'reply', 'core_deliveries', ?, ?, ?, ?, 'delivery', 'd-pub1-0', '{}')",
                       (its, f'{ME}/{TOPIC}/d-pub1-0', AT.format(its), TOPIC, TOPIC))
        self.assertEqual(self.run_(down=['daimon-t9'])['compared']['waits'], said['total']['waits'] + 1)
        with self.db(self.index) as db:
            db.execute('DELETE FROM stream WHERE seq = ?', (its,))
        self.assertEqual((self.past(), {at for at in self.sown('shown').values()}, said['compared']['waits']), ({}, {OTHER}, said['total']['waits']))
        for lock in ('daimon-t8/switch.lock', 'flag.sqlite.writer-100_8.lock'):
            with open(self.at / lock, 'a') as held:
                fcntl.flock(held, fcntl.LOCK_EX)
                self.assertEqual(self.run_()['troubles'][0], f'{TOPIC}: not written, another has its lock')
        self.assertEqual(self.run_()['troubles'], [])
        self.holds()

    def test_it_runs_alone(self):
        self.row('status', 'turns', '1:completed')
        done = subprocess.run([sys.executable, '-B', HERE / 'seed_being_index.py', 'plan', self.old, '--state', self.at], capture_output=True, text=True)
        self.assertEqual((done.returncode, json.loads(done.stdout)['total']['rows']), (0, 1), done.stderr)


if __name__ == '__main__':
    unittest.main()
