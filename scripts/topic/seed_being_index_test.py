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
       ('src/store/topic_publications.rs', 'topic_publications'), ('src/store/session_requests.rs', 'interaction_session_authors'),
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
        if kind == 'original' and source in ('conversation_inputs', 'interaction_sources', 'general_deliveries'):
            self.source(source, key, kind_=doc.get('channel'))
        self.insert('integrator_stream', seq=self.seq, human_id=ME, session_id=session, kind=kind, source=source, source_key=key, at=AT.format(self.seq), text=text,
                    whole=None, doc=json.dumps(doc))
        return self.seq

    def source(self, name, key, human=ME, kind_=None, files=()):
        """What the source's own table has of a row, where the test did not say it before."""
        more = {'conversation_inputs': {'session_id': 1, 'doc': json.dumps({'files': [{'name': f['name'], 'mime': f['media_type'], 'size': f['bytes'], 'sha256': f['sha256']} for f in files]})},
                'interaction_sources': {'channel': kind_ or '', 'event_id': key, 'origin_chat': 0, 'origin_thread': 0, 'doc': '{}'}, 'general_deliveries': {'session_id': 1, 'kind': kind_ or ''}}[name]
        with self.db(self.old) as db:
            if not db.execute(f'SELECT 1 FROM {name} WHERE id = ?', (key,)).fetchone():
                row = {column: '' for _, column, _, must, default, _ in db.execute(f'PRAGMA table_info({name})') if must and default is None} | {'id': key, 'human_id': human, **more}
                db.execute(f"INSERT INTO {name}({','.join(row)}) VALUES({','.join('?' * len(row))})", tuple(row.values()))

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
        """All that the cores have but the past."""
        ends = []
        for key in (TOPIC, OTHER):
            with self.db(self.core(key)) as db:
                ends += [db.execute(f'SELECT * FROM {name}{more} ORDER BY 1, 2').fetchall() for name, more in (('docs', " WHERE kind NOT LIKE 'past%'"), ('outbox', ''), ('meta', ''), ('files', ''))]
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
            return {id: json.loads(body) for id, body in db.execute("SELECT id, body FROM docs WHERE kind LIKE 'past%' ORDER BY id")}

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

    # ---- a row is a document only by the id of its source, and as it is read ------

    def test_what_has_an_id_there_and_is_read_as_its_row_is_that_document(self):
        for id, text, more in (('d-pub7-0', 'one', {'parts': 2}), ('d-pub7-1', ' two', {'parts': 2}), ('d-pub9-0', 'native', {}), ('o-general-g1', 'mail', {'author': {'kind': 'module', 'name': 'goal'}}),
                               ('d-e0000000004', 'mine', {}), ('o-tg5', 'by Telegram', {}), ('o-web-w', 'by the app', {}), ('o-e0000000007', 'sent on', {'dedup': f'instruction:s-{TOPIC}'}),
                               ('o-e0000000008', 'later', {'dedup': 'tg:6'}), ('d-pub8-0', 'Encargo de #A: do this', {}), ('m-sent', 'an echo', {}),
                               ('d-e0000000009', 'handed over', {})):
            self.doc(id, text, 5, **more)
        self.batch(('matrix-inbox:m1', {'text': 'a', 'author': {'being_ref': 'b'}}), ('matrix:m2', {'text': 'b', 'author': {'being_ref': 'c'}}))
        for id, source in ((7, 'x'), (8, 'y'), (9, json.dumps(['th', 'tu', 'it']))):
            self.published(id, source)
        self.sent('t', channel='telegram:1', update=5)
        self.sent('u', channel='telegram:1', update=6)
        self.sent('s', OTHER, TOPIC, channel='local-session')
        mine = f'{ME}/{TOPIC}/'
        rows = {self.row('reply', 'topic_publications', '7', 'one two'): ('d-pub7-0', None), self.row('reply', 'topic_publications', '8', 'Handoff from #A\n\ndo this'): ('d-moved-topic_publications-8-reply', None),
                self.row('reply', 'interaction_native_messages', 'th:tu:it', 'native\n' + BLOCK, claim=json.loads(BLOCK[15:-16])): ('d-pub9-0', None),
                self.row('reply', 'audit_log', str(self.notice('d-e0000000009')), 'handed over', kind='original_notice'): ('d-e0000000009', None),
                self.row('original', 'general_deliveries', 'g1', 'mail', role='authored', channel='goal'): ('o-general-g1', None), self.row('status', 'general_deliveries', 'g1:queued'): (None, None),
                self.row('reply', 'core_deliveries', mine + 'd-e0000000004', 'mine'): ('d-e0000000004', None),
                self.row('original', 'core_originals', mine + 'matrix:m1', 'a', role='peer', author='b'): ('o-e0000000001', 'm1'),
                self.row('original', 'core_originals', mine + 'matrix:m2', 'b', role='peer', author='c'): ('o-e0000000001', 'm2'),
                self.row('reply', 'core_deliveries', mine + 'matrix:sent', 'an echo'): ('m-sent', None),
                self.row('original', 'interaction_sources', 't', 'by Telegram', role='human'): ('o-tg5', None), self.row('original', 'interaction_sources', 'u', 'later', role='human'): ('o-e0000000008', None),
                self.row('original', 'conversation_inputs', 'w', 'by the app', role='human'): ('o-web-w', None), self.row('original', 'interaction_sources', 's', 'sent on', role='human'): ('o-e0000000007', None)}
        said = self.run_()
        self.assertEqual(self.sown('id', 'part'), rows)
        self.assertEqual(list(self.past()), ['d-moved-topic_publications-8-reply'], 'its heading is written in another way')
        self.assertEqual(said['ways'], {'joined': 12, 'own document': 1, 'seen twice': 1, 'nothing to read': 1})
        self.assertEqual(said['compared'], {'rows': 14, 'in the index': 14, 'whole': 12, 'without the block for the machine': 1, 'with no words': 1})
        seq, *_ = rows
        self.assertEqual(self.sown('kind', 'source', 'key', 'at', 'shown', 'links', 'moved')[seq], ('reply', 'topic_publications', '7', AT.format(seq), TOPIC, '{}', 1))

    def alike(self, module):
        """Equal words of others, and ids whose document is not for the person, is of somebody else, or says something else."""
        self.doc('d-e0000000001', 'yes', 5, audience={'kind': 'conversation', 'id': TOPIC})
        self.doc('d-e0000000002', 'yes', 5)
        self.doc('o-e0000000003', 'ok', 5, author={'kind': 'module', 'name': 'x'})
        self.doc('o-web-2', 'ok', 5, author={'kind': 'module', 'name': 'x'})
        self.doc('o-web-3', 'ok', 5)
        self.doc('o-web-4', 'another', 5)
        self.doc('d-pub5-0', 'yes', 5, audience={'kind': 'conversation', 'id': TOPIC})
        self.doc('d-pub6-0', 'yes', 5, conversation=OTHER)
        rows = [self.row('reply', 'turns', '1', 'yes'), self.row('reply', 'topic_publications', '5', 'yes'), self.row('reply', 'topic_publications', '6', 'yes'),
                *(self.row('original', 'conversation_inputs', n, 'ok', role=role) for n, role in (('1', 'human'), ('2', 'human'), ('3', 'peer'), ('4', 'human')))]
        self.run_(module)
        self.assertEqual(self.sown(), {n: id for n, id in zip(rows, ('d-moved-turns-1-reply', 'd-moved-topic_publications-5-reply', 'd-moved-topic_publications-6-reply',
                                                                     *(f'o-moved-conversation_inputs-{n}-original' for n in (1, 2, 3, 4))))})
        self.assertEqual(self.read(), dict(zip(rows, ['yes'] * 3 + ['ok'] * 4)))
        docs = self.past()
        self.assertEqual([docs[f'o-moved-conversation_inputs-{n}-original']['author']['kind'] for n in (1, 2, 3, 4)], ['human', 'human', 'module', 'human'])

    def test_equal_words_prove_nothing_and_neither_does_an_id_that_is_not_read_so(self):
        self.alike(program())

    def test_without_any_of_these_it_would_be_the_document_of_another(self):
        for change in (('in self.by_id(key, row, docs):', 'in [*self.by_id(key, row, docs), *((id, None) for id in docs.all)]:'),
                       ("return doc['audience'] in ({'kind': 'everyone'}, human(self.person))", 'return True'), ("doc.get('conversation') in (None, self.key)", 'True'), ('not spoken(row) or same(', 'True or same(')):
            with self.subTest(change), self.assertRaises(AssertionError):
                self.setUp()
                self.alike(program(change))

    def parts(self, module):
        for id, text, parts in (('d-pub1-0', 'one', 1), ('d-pub1-1', 'two', 1), ('d-pub2-0', 'first', 2), ('d-pub2-1', 'second', 2), ('d-pub3-0', 'of', 3), ('d-pub3-1', ' three', 3)):
            self.doc(id, text, parts=parts)
        rows = {self.row('reply', 'topic_publications', str(n), text): text for n, text in ((1, 'onetwo'), (2, 'first\n\nsecond'), (3, 'of three and more'))}
        self.run_(module)
        self.assertEqual(self.read(), rows)
        self.assertEqual(list(self.past()), [f'd-moved-topic_publications-{n}-reply' for n in (1, 2, 3)])

    def test_what_is_read_cut_or_joined_in_another_way_has_its_own_words(self):
        self.parts(program())

    def test_the_last_comparison_sees_what_is_read_cut(self):
        with self.assertRaisesRegex(AssertionError, "'not its words': 3"):
            self.parts(program(('known(said.author) and text == said.words and', 'known(said.author) and'), ('(text := docs.reads(id, part)) is not None', 'True')))

    def test_a_message_of_a_batch_that_the_door_does_not_read_has_its_own_words(self):
        self.batch(('matrix-inbox:m1', {}), ('matrix:m2', {'text': 'b'}), ('matrix:m3', {'text': ' ', 'author': {'being_ref': 'c'}}))
        rows = {self.row('original', 'core_originals', f'{ME}/{TOPIC}/matrix:m{n}', f'mail {n}', role='peer', author='a being', channel='matrix'): f'mail {n}' for n in (1, 2, 3)}
        self.assertEqual(self.run_()['total']['moved'], 3)
        self.assertEqual(self.read(), rows)
        self.assertEqual({d['author']['name'] for d in self.past().values()}, {'a being'})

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
        self.turn(3, "[answer of the new core's 100:9]")
        turn = self.row('reply', 'turns', '3', 'hi')
        self.run_()
        self.assertEqual(self.sown(), {seq: 'o-moved-interaction_sources-x-original', turn: 'd-moved-turns-3-reply'})

    # ---- files ------------------------------------------------------------

    def photos(self, module):
        """With no words: one that its core has; one that it has without the file; one that no core has; one of no conversation; one that nobody has; and one that a
        core sent, whose row was there. Long after, and when the entries swept what nobody names, the person opens them."""
        a, b, c, d, e, f, g = (self.staged(body, body != b'5') for body in (b'1', b'2', b'3', b'4', b'5', b'6', b'nobody names it'))
        self.doc('o-web-a', '', attachments=self.attached(a))
        self.doc('o-web-b', '')
        self.doc('d-e0000000001', 'here', 5, file=self.attached(f, path='a.png')[0])
        rows = [self.row('original', 'conversation_inputs', key, None, role='human', files=[file]) for key, file in (('a', a), ('b', b), ('c', c), ('e', e))]
        rows.append(self.row('reply', 'core_deliveries', f'{ME}/{TOPIC}/d-e0000000001', 'here', files=[f]))
        self.row('original', 'conversation_inputs', 'd', None, at=None, role='human', files=[d])
        for path in self.at.glob('*.files/*'):
            os.utime(path, (1_000_000_000, 1_000_000_000))
        said = self.run_(module)
        self.assertEqual(self.sown(), dict(zip(rows, ('o-web-a', *(f'o-moved-conversation_inputs-{n}-original' for n in 'bce'), 'd-e0000000001'))))
        self.assertEqual({name: said['compared'][name] for name in ('files', 'files that nobody has any more', 'in the index', 'in the index, without a file that nobody has any more', 'as text')},
                         {'files': 4, 'files that nobody has any more': 1, 'in the index': 4, 'in the index, without a file that nobody has any more': 1, 'as text': 1})
        shutil.rmtree(self.at / 'telegram.sqlite3.files')  # with the old engine
        shutil.rmtree(self.at / 'flag.sqlite.files')  # all of them swept
        self.assertEqual({path.name for path in (self.at / 'flag.sqlite.kept').iterdir()}, {file['sha256'] for file in (a, b, c, d, f)})
        self.assertEqual({path.name for path in (self.at / 'history-as-text/files').iterdir()}, {d['sha256']})
        self.assertEqual(said['files'], {'files': 5, 'bytes': 5, 'not_named': 0, 'not_named_bytes': 0, 'let_go': 0})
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
        for change in (("if said.words.strip() or said.files != frozenset():", "if said.words.strip():"), ("'files': said.files == (frozenset() if part else has(doc))", "'files': True"),
                       ('os.link(there, here)', 'return None')):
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
        self.assertEqual({json.dumps(doc['file']) for doc in self.past().values()}, {json.dumps({'path': 'a.png', **self.attached(file)[0]})})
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

    # ---- what the source recorded, and no more --------------------------------

    def joined(self, its, text='yes'):
        """Whether the one row there is the document that its id names. Its words are never given to another, and the last comparison is right either way."""
        said = self.run_()
        self.assertEqual((said['compared']['rows'], said['compared']['in the index']), (1, 1))
        self.assertEqual(list(self.read().values()), [text])
        [id] = self.sown().values()
        return id == its

    def test_the_same_author_is_the_same_identifier(self):
        someone = {'kind': 'human', 'id': '999'}
        mine, peer = {'role': 'human', 'channel': 'conversation'}, {'role': 'peer', 'channel': 'matrix', 'author': 'Alice'}
        offer = lambda who: lambda: self.batch(('matrix:m1', {'text': 'yes', 'author': {'being_ref': who}}))  # noqa: E731
        request = lambda by: lambda: (self.sent('s', TOPIC), self.insert('interaction_session_requests', id='r', human_id=ME, caller_chat=100, caller_topic=9, parent_instruction='p',  # noqa: E731
                                                                       target_instruction=f's-{TOPIC}', phase='', doc='{}'), self.doc(f'o-instr-s-{TOPIC}', 'yes', author=by))
        session = lambda request: {'kind': 'session', 'id': OTHER, 'name': 'x', 'request': request, 'parent': None}  # noqa: E731
        for joins, source, key, links, made in (
                (True, 'conversation_inputs', 'a', mine, lambda: self.doc('o-web-a', 'yes')), (False, 'conversation_inputs', 'a', mine, lambda: self.doc('o-web-a', 'yes', author=someone)),
                (False, 'conversation_inputs', 'a', mine, lambda: (self.source('conversation_inputs', 'a', human=999), self.doc('o-web-a', 'yes'))),
                (True, 'core_originals', f'{ME}/{TOPIC}/matrix:m1', peer, offer('Alice')), (False, 'core_originals', f'{ME}/{TOPIC}/matrix:m1', peer, offer('Other')),
                (True, 'general_deliveries', 'g', {'role': 'authored', 'channel': 'goal'}, lambda: self.doc('o-general-g', 'yes', author={'kind': 'module', 'name': 'goal'})),
                (False, 'general_deliveries', 'g', {'role': 'authored', 'channel': 'goal'}, lambda: self.doc('o-general-g', 'yes', author={'kind': 'module', 'name': 'session_return'})),
                (False, 'general_deliveries', 'g', {'role': 'authored', 'channel': 'goal'},
                 lambda: (self.source('general_deliveries', 'g', kind_='other'), self.doc('o-general-g', 'yes', author={'kind': 'module', 'name': 'other'}))),
                (True, 'interaction_sources', 's', {'role': 'authored'}, request({'kind': 'module', 'name': f'session_request r from {OTHER}'})),
                (True, 'interaction_sources', 's', {'role': 'authored'}, request(session('r'))), (False, 'interaction_sources', 's', {'role': 'authored'}, request(session('q'))),
                (False, 'interaction_sources', 's', {'role': 'human'}, request({'kind': 'human', 'id': ME})),
                (False, 'interaction_sources', 's', {'role': 'authored'}, lambda: (self.sent('s', TOPIC), self.doc(f'o-instr-s-{TOPIC}', 'yes', author={'kind': 'module', 'name': 'x'})))):
            with self.subTest(source=source, joins=joins, links=links):
                self.setUp()
                made()
                self.row('original', source, key, 'yes', **links)
                its = {'conversation_inputs': 'o-web-a', 'general_deliveries': 'o-general-g', 'core_originals': 'o-e0000000001'}.get(source, f'o-instr-s-{TOPIC}')
                self.assertEqual(self.joined(its), joins)
                if not joins:
                    [own] = self.past().values()
                    self.assertNotIn(own['author'], [someone, {'kind': 'module', 'name': 'Other'}])

    def test_what_the_source_says_that_another_wrote_is_not_shown_as_of_the_person(self):
        """The door gives the role of a row by its links."""
        for human, role in ((ME, 'human'), (999, 'peer')):
            with self.subTest(human=human):
                self.setUp()
                self.source('conversation_inputs', 'a', human=human)
                self.row('original', 'conversation_inputs', 'a', 'yes', role='human', channel='conversation')
                self.assertEqual(self.run_()['compared']['whole'], 1)
                with self.db(self.index) as db:
                    [(links,)] = db.execute('SELECT links FROM stream')
                links = json.loads(links)
                self.assertEqual((links['role'], links.get('author')), (role, None if role == 'human' else program().UNKNOWN))
                [own] = self.past().values()
                self.assertEqual(own['author'] == {'kind': 'human', 'id': str(ME)}, role == 'human')

    def test_what_was_sent_over_matrix_is_not_hidden_by_another_document_of_its_name(self):
        """The door reads the document that the core has before one that this wrote: that one has another name, and another run has nothing to do."""
        for text, more in (('another', {}), ('yes', {'audience': {'kind': 'human', 'id': '999'}})):
            with self.subTest(text=text):
                self.setUp()
                self.doc('m-sent', text, **more)
                self.row('reply', 'core_deliveries', f'{ME}/{TOPIC}/matrix:sent', 'yes')
                self.assertFalse(self.joined('m-sent'))
                before = self.all()
                self.assertEqual(self.run_()['compared']['whole'], 1)
                self.assertEqual(self.all(), before)

    def test_the_last_comparison_is_of_the_author_of_the_document(self):
        """Also where a row is joined already, by this pass as it was before, and where the index says the right one."""
        seq = self.row('original', 'conversation_inputs', 'a', 'yes', role='human', channel='conversation')
        peer = self.row('original', 'core_originals', f'{ME}/{TOPIC}/matrix:m1', 'hi', role='peer', author='Alice')
        self.run_()
        self.doc('o-web-a', 'yes', author={'kind': 'human', 'id': '999'})
        self.batch(('matrix:m1', {'text': 'hi', 'author': {'being_ref': 'Other'}}))
        with self.db(self.index) as db:
            db.execute("UPDATE stream SET id = 'o-web-a' WHERE seq = ?", (seq,))
            db.execute("UPDATE stream SET id = 'o-e0000000001', part = 'm1' WHERE seq = ?", (peer,))
        self.assertEqual(self.run_(action='check', code=4)['compared'], {'rows': 2, 'not its author': 2})
        self.run_()
        self.assertEqual(self.sown()[seq], 'o-moved-conversation_inputs-a-original', 'and another run puts it right')

    def test_files_that_the_source_names_are_part_of_what_it_says(self):
        one, two = self.staged(b'1'), self.staged(b'2')
        for table, row, document, joins in (([one], [], [one], True), ([one], [one], [one], True), ([one], [two], [one], False), ([one], [two], [two], False), ([], [], [one], False), ([one], [one], [], False)):
            with self.subTest(table=len(table), row=len(row), document=len(document)):
                self.setUp()
                self.staged(b'1')
                self.staged(b'2')
                self.source('conversation_inputs', 'a', files=table)
                self.doc('o-web-a', 'yes', attachments=[more for file in document for more in self.attached(file)])
                self.row('original', 'conversation_inputs', 'a', 'yes', role='human', **({'files': row} if row else {}))
                self.assertEqual(self.joined('o-web-a'), joins)

    def test_a_core_is_the_source_of_what_it_wrote(self):
        """An entry of before did not name the file of its document in its row: the row stays as it is, and is that document."""
        file = self.staged(b'1')
        self.doc('d-e0000000001', 'here', 5, file=self.attached(file, path='a.png')[0])
        seq = self.row('reply', 'core_deliveries', f'{ME}/{TOPIC}/d-e0000000001', 'here')
        self.assertEqual((self.run_()['compared']['in the index'], self.sown()), (1, {seq: 'd-e0000000001'}))

    def test_nobody_reads_the_block_for_the_machine(self):
        claim, broken = json.loads(BLOCK[15:-16]), 'done\n<daimon-result>{"requests":[]}</daimon-result>'
        self.doc('d-pub1-0', 'done')
        self.published(1, json.dumps(['a', 'b', 'c']))
        rows = [self.row('reply', 'interaction_native_messages', *more, **links) for more, links in (
            (('a', f'done \n\n{BLOCK}\n'), {'claim': claim}), (('b', f'done\n{BLOCK}'), {'claim': None}), (('a:b:c', f'done\n{BLOCK}\n'), {}), (('d', broken), {}), (('e', broken), {'claim': {}}))]
        said = self.row('reply', 'topic_publications', '9', f'I quote:\n{BLOCK}')
        self.row('reply', 'interaction_native_messages', 'f', f'done\n{BLOCK}', at=TEXT)
        for _ in range(2):
            self.assertEqual(self.run_()['compared']['without the block for the machine'], 3)
            self.assertEqual(self.read(), {**dict(zip(rows, ('done', 'done', 'done', broken, broken))), said: f'I quote:\n{BLOCK}'}, 'a broken one stays, and what was published is as it was')
            self.assertEqual(self.sown()[rows[2]], 'd-pub1-0')
            links = [json.loads(links) for links in self.sown('links').values()]
            self.assertEqual(links, [{'claim': claim}, {'claim': None, 'block': BLOCK}, {'block': BLOCK}, {}, {'claim': {}}, {}])
        [line] = [json.loads(line) for line in self.texts()['-7_3.jsonl'].splitlines()][1:]
        self.assertEqual((line['text'], line['links']), ('done', {'block': BLOCK}))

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

    def test_the_person_wrote_only_what_the_source_says(self):
        self.insert('interaction_session_authors', input_id='s', doc=json.dumps({'kind': 'session_request', 'session': {'chat_id': 100, 'thread_id': 9}}))
        heard = {'speaker': 'somebody', 'place': 'a room'}
        mine = f'{ME}/{TEXT}/'
        rows = {self.row('original', *row, at=at, **links): by for at in (TOPIC, TEXT) for row, links, by in (
            (('conversation_inputs', f'a{at}', 'x'), {'role': 'human'}, 'person'), (('conversation_inputs', f'b{at}', 'x'), {'role': 'peer'}, f'{program().UNKNOWN}: peer by None'),
            (('conversation_inputs', f'c{at}', 'x'), {}, program().UNKNOWN), (('core_originals', f'{mine}{at}/matrix:m', 'x'), {'role': 'peer', 'author': 'a being', 'channel': 'matrix'}, 'a being'),
            (('core_originals', f'{mine}{at}/o-1', 'x'), {'role': 'peer', 'heard': heard}, json.dumps({'heard': heard})))}
        rows[self.row('original', 'interaction_sources', 's', 'x', role='authored')] = 'session_request from 100:9'
        rows[self.row('status', 'conversation_inputs', f'a{TOPIC}:done', 'x', input_id=f'a{TOPIC}')] = 'person'
        rows[self.row('status', 'interaction_voice_inputs', '5:committed', 'x')] = program().UNKNOWN
        self.run_()
        docs, said = self.past(), {}
        for seq, id in self.sown().items():
            said[seq] = 'person' if docs[id]['author'] == {'kind': 'human', 'id': ME} else docs[id]['author']['name']
        lines = [json.loads(line) for line in self.texts()['-7_3.jsonl'].splitlines()][1:]
        self.assertEqual({**said, **{line['seq']: line['author'] for line in lines}}, rows)
        self.assertEqual(lines[-1]['links']['heard'], heard, 'and all that the source says of it')

    def test_what_moves_is_for_the_paired_person_alone(self):
        """Also of a group, whatever the chat was that an order came from or went to."""
        for path in self.at.glob('daimon-t9/entry.json'):
            path.write_text(path.read_text().replace(OTHER, TEXT))
        for row in (('reply', 'topic_publications', '1'), ('reply', 'interaction_native_messages', 'n')):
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

    def facts(self):
        """[(row, its document)]: a turn with its native message, one with its publication, one with two that say something else, a goal told three times, and the same words of nobody's."""
        self.doc('d-pub20-0', 'given')
        turn, native = (lambda n, text: self.row('reply', 'turns', n, text)), (lambda n, text, turn: self.row('reply', 'interaction_native_messages', n, text, local_turn=turn))
        publication = lambda n, text, turn, kind: self.row('reply', 'topic_publications', n, text, local_turn=turn, kind=kind)  # noqa: E731
        goal = lambda n, text, id: self.row('status', 'gateway_goals', f'{id}:{n}', text, goal=id)  # noqa: E731
        return dict([
            (turn('5', 'done'), 'd-moved-interaction_native_messages-a-reply'), (native('a', 'done', 5), 'd-moved-interaction_native_messages-a-reply'),
            (turn('9', 'given'), 'd-pub20-0'), (publication('20', 'given', 9, 'portable_general_exchange'), 'd-pub20-0'),
            (turn('10', 'a notice'), 'd-moved-turns-10-reply'), (publication('21', 'a notice', 10, 'notice'), 'd-moved-topic_publications-21-reply'),
            (native('c', 'one', 7), 'd-moved-interaction_native_messages-c-reply'), (turn('7', 'one and two'), 'd-moved-turns-7-reply'), (turn('8', 'done'), 'd-moved-turns-8-reply'),
            *((goal(n, 'do it', 'g'), 'd-moved-gateway_goals-g:0-status') for n in range(3)), (goal(3, 'do it better', 'g'), 'd-moved-gateway_goals-g:3-status'),
            (goal(0, 'do it', 'h'), 'd-moved-gateway_goals-h:0-status'), (self.row('status', 'gateway_goals', 'g:cleared', goal='g'), None)])

    def test_rows_that_a_key_joins_and_say_the_same_have_one_document(self):
        rows = self.facts()
        self.run_()
        self.assertEqual(self.sown(), rows)
        before = self.all()
        self.run_()
        self.assertEqual(self.all(), before)

    def test_what_goes_in_is_a_document_of_the_past_that_the_core_could_read(self):
        said, asked = self.row('reply', 'turns', '1', ' It is «done»\n'), self.row('original', 'conversation_inputs', 'a', 'please', role='human', channel='conversation')
        sent = self.row('reply', 'core_deliveries', f'{ME}/{TOPIC}/matrix:sent', 'over Matrix', sent='matrix')
        self.run_()
        docs, hour = self.past(), lambda seq: program().ms(AT.format(seq))
        alone = {'kind': 'human', 'id': ME}
        self.assertEqual(docs['d-moved-turns-1-reply'], {
            'id': 'd-moved-turns-1-reply', 'conversation': TOPIC, 'turn': None, 'covers': [], 'destination': {'surface': 'telegram', 'conversation': TOPIC, 'message': None}, 'part': 0,
            'parts': 1, 'kind': 'answer', 'audience': alone, 'text': ' It is «done»\n', 'state': {'state': 'published', 'message': None, 'at': hour(said)}, 'created_at': hour(said)})
        one = docs['o-moved-conversation_inputs-a-original']
        self.assertEqual((one['author'], one['surface'], one['receipts']['reception'], one['phase']), (alone, 'web', hour(asked), {'phase': 'answered'}))
        self.assertEqual(self.sown()[sent], 'm-sent', 'as an entry would name it')
        with self.db(self.core(TOPIC)) as db:
            self.assertEqual({kind for kind, in db.execute('SELECT kind FROM docs')}, {'past_original', 'past_delivery'})
        for id, doc in docs.items():
            known = fields('Original' if id.startswith('o') else 'Delivery')
            self.assertLessEqual(set(doc), set(known))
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
        first, *rest = lines['-7_3.jsonl']
        self.assertEqual(first, {'conversation': TEXT, 'title': 'A title', 'count': 4})
        self.assertEqual([(x['seq'], x['author'], x['kind'], x['text'], x['files']) for x in rest], [
            (rows[0], 'person', 'original', 'ask «it»\nnow', files), (rows[1], 'daimon', 'reply', 'words', []), (rows[2], None, 'status', '', []),
            (rows[3], f'{program().UNKNOWN}: authored by None', 'original', 'by a session', [])])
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
            self.assertEqual((self.sown('key')[taken], list(self.past())), ('k', ['d-moved-turns-2-reply']), 'and no document is left with no row')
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
        for where in ('puts_away', 'keeps', 'put', 'sow', 'tell', 'whole', 'compared'):
            with self.subTest(where):
                self.setUp()
                self.killed_and_again(where)

    def test_with_the_index_first_a_kill_would_leave_a_row_with_no_document(self):
        with self.assertRaisesRegex(AssertionError, 'a row with no document'):
            self.killed_and_again('put', ('self.put(db, new)', 'self.sow(key, sown); self.put(db, new)'))

    def test_what_an_entry_wrote_stays_and_what_differs_fails(self):
        for n in (1, 2, 3):
            self.doc(f'd-e000000000{n}', 'same', n)
        rows = [self.row('reply', 'core_deliveries', f'{ME}/{TOPIC}/d-e000000000{n}', 'same') for n in (1, 2, 3)]
        self.made()
        with self.db(self.index) as db:
            db.execute("UPDATE being SET epoch = 'its'")
            for seq, at, core, id, links in ((rows[0], AT.format(rows[0]), TOPIC, 'd-e0000000001', '{}'), (rows[1], '2026-01-01T00:00:00.000Z', TOPIC, 'd-e0000000002', '{"role": "peer"}'),
                                             (rows[2], AT.format(rows[2]), None, None, '{}')):
                db.execute("INSERT INTO stream(seq, kind, source, key, at, shown, core, doc, id, links) VALUES(?, 'reply', 'core_deliveries', ?, ?, ?, ?, ?, ?, ?)",
                           (seq, f'{ME}/{TOPIC}/d-e000000000{rows.index(seq) + 1}', at, TOPIC, core, core and 'delivery', id, links))
        before = self.sown('links', 'moved', 'at')
        self.assertEqual(self.run_(code=4)['compared'], {'rows': 3, 'in the index': 2, 'whole': 2, 'not its author': 1, 'not its hour': 1})
        self.assertEqual(self.sown('links', 'moved', 'at'), before)
        self.assertEqual(self.sown()[rows[2]], 'd-e0000000003', 'it did not know where its words are')
        with self.db(self.index) as db:
            self.assertEqual(db.execute('SELECT epoch FROM being').fetchall(), [('its',)])

    def test_what_this_wrote_goes_on_as_its_source(self):
        seq = self.row('original', 'interaction_sources', 's', 'x', role='human')
        self.run_()
        with self.db(self.old) as db:
            db.execute("UPDATE integrator_stream SET session_id = 2, doc = '{\"role\": \"peer\"}' WHERE seq = ?", (seq,))
        self.assertEqual(self.run_(action='check', code=4)['compared']['not its conversation'], 1)
        self.run_()
        self.assertEqual(self.sown('shown', 'core', 'links'), {seq: (OTHER, OTHER, '{"role": "peer"}')})
        self.assertEqual(self.past(OTHER)['o-moved-interaction_sources-s-original']['author']['kind'], 'module')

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
