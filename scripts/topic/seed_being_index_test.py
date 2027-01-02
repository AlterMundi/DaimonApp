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
        """One row of the stream, and its number: also the second in which it was. Its source's own table has it, where the test did not say it before: each is written by it."""
        self.seq += 1
        session = {TOPIC: 1, OTHER: 2, TEXT: 3, None: None}[at]
        if kind == 'original' and doc.get('role') in ('human', 'authored'):
            doc.setdefault('channel', {'human': 'conversation', 'authored': 'local-session'}[doc['role']])
        if kind == 'original' and source in ('conversation_inputs', 'interaction_sources', 'general_deliveries'):
            self.source(source, key, kind_=doc.get('channel'), text=text)
        elif kind != 'original' and text is not None:
            self.out(source, key, text, doc.get('kind') or 'control')
        self.insert('integrator_stream', seq=self.seq, human_id=ME, session_id=session, kind=kind, source=source, source_key=key, at=AT.format(self.seq), text=text,
                    whole=None, doc=json.dumps(doc))
        return self.seq

    def out(self, source, key, text, kind):
        """What the being or the Gateway said, in the table of it."""
        now = {'topic_publications': 'id', 'turns': 'id', 'audit_log': 'id'}.get(source)
        with self.db(self.old) as db:
            if now and db.execute(f'SELECT 1 FROM {source} WHERE {now} = ?', (key,)).fetchone():
                return
        if source == 'topic_publications':
            self.insert(source, **{**self.needs(source), 'id': key, 'local_turn': 0, 'session_id': 1, 'human_id': ME, 'kind': kind, 'source': key, 'body': text})
        elif source == 'turns':
            self.insert(source, **{**self.needs(source), 'id': key, 'session_id': 1, 'from_user_id': ME, 'prompt': '', 'status': 'completed', 'assistant_text': text})
        elif source == 'audit_log':
            self.insert(source, id=key, action='canonical_routing_notice', created_at='', details_json=json.dumps({'text': text}))
        elif source in ('interaction_native_messages', 'interaction_results'):
            thread, turn, item = key.split(':')
            self.insert(source, native_thread=thread, native_turn=turn, item_id=item, local_turn=0, **({'phase': 'final_answer', 'text': text, 'observed_at': ''} if source.endswith('messages') else {'id': key, 'body': text}))

    def source(self, name, key, human=ME, kind_=None, files=(), text=None):
        """What the source's own table has of a row, where the test did not say it before."""
        more = {'conversation_inputs': {'session_id': 1, 'doc': json.dumps({'files': [{'name': f['name'], 'mime': f['media_type'], 'size': f['bytes'], 'sha256': f['sha256']} for f in files]})},
                'interaction_sources': {'channel': kind_ or '', 'event_id': key, 'origin_chat': 0, 'origin_thread': 0, 'doc': json.dumps({'text': text or ''})},
                'general_deliveries': {'session_id': 1, 'kind': kind_ or '', 'body': text or ''}}[name]
        with self.db(self.old) as db:
            if name == 'interaction_sources' and text:
                db.execute("UPDATE interaction_sources SET doc = json_set(doc, '$.text', ?) WHERE id = ? AND doc ->> '$.text' IS NULL", (text, key))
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
        """All that the cores have but what this writes."""
        ends = []
        for key in filter(lambda key: self.core(key).exists(), (TOPIC, OTHER)):
            with self.db(self.core(key)) as db:
                ends += [db.execute(f'SELECT * FROM {name}{more} ORDER BY 1, 2').fetchall() for name, more in (('docs', " WHERE kind NOT IN ('past_original', 'past_delivery') OR id NOT GLOB '[od]-moved-*'"), ('outbox', ''), ('meta', ''), ('files', ''))]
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
        """Not with the same id, author, words and files: nothing that was there is touched, and the words are seen twice."""
        file = self.staged(b'1')
        for id, text, more in (('d-pub7-0', 'one', {'parts': 2}), ('d-pub7-1', ' two', {'parts': 2, 'part': 1}), ('o-general-g1', 'mail', {'author': {'kind': 'module', 'name': 'goal'}}),
                               ('d-e0000000004', 'mine', {}), ('o-e0000000005', 'to it', {}), ('o-web-w', 'by the app', {'attachments': self.attached(file)}), ('m-sent', 'an echo', {})):
            self.doc(id, text, 5, **more)
        self.batch(('matrix-inbox:m1', {'text': 'a "b"', 'author': {'being_ref': 'b'}}))
        mine = f'{ME}/{TOPIC}/'
        rows = [self.row('reply', 'topic_publications', '7', 'one two'), self.row('original', 'general_deliveries', 'g1', 'mail', role='authored', channel='goal'),
                self.row('reply', 'core_deliveries', mine + 'd-e0000000004', 'mine'), self.row('reply', 'core_deliveries', mine + 'matrix:sent', 'an echo'),
                self.row('original', 'core_originals', mine + 'o-e0000000005', 'to it', role='human', channel=f'telegram:{TOPIC}'),
                self.row('original', 'core_originals', mine + 'matrix:m1', 'a "b"', role='peer', author='b', channel='matrix'),
                self.row('original', 'conversation_inputs', 'w', 'by the app', role='human', files=[file]), self.row('reply', 'turns', '1', 'of nobody else')]
        status = self.row('status', 'general_deliveries', 'g1:queued')
        said, sown = self.run_(), self.sown()
        self.assertIsNone(sown.pop(status))
        self.assertEqual((list(sown), len(set(sown.values())), {id[1:8] for id in sown.values()}), (rows, 8, {'-moved-'}))
        self.assertEqual(said['ways'], {'own document': 8, 'seen twice': 7, 'nothing to read': 1})
        self.assertEqual(said['compared'], {'rows': 9, 'in the index': 9, 'whole': 8, 'with no words': 1, 'files': 1})
        self.assertEqual(self.sown('kind', 'source', 'key', 'at', 'shown', 'links', 'moved')[rows[7]], ('reply', 'turns', '1', AT.format(rows[7]), TOPIC, '{}', 1))

    def test_what_a_pass_of_before_joined_is_not_any_more(self):
        self.doc('o-web-a', 'yes')
        seq = self.row('original', 'conversation_inputs', 'a', 'yes', role='human', channel='conversation')
        self.run_()
        with self.db(self.index) as db:
            db.execute("UPDATE stream SET id = 'o-web-a'")
        self.assertEqual(self.run_(action='check', code=4)['compared'], {'rows': 1, 'not its words': 1, 'not gone from where they were': 1})
        self.run_()
        self.assertEqual(self.sown(), {seq: 'o-moved-conversation_inputs-a-original'})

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
        self.assertEqual(self.sown(), dict(zip(rows, (*(f'o-moved-conversation_inputs-{n}-original' for n in 'abce'), f'd-moved-core_deliveries-{ME}/{TOPIC}/d-e0000000001-reply'))))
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
        for change in (('reads = bool(said.words.strip() or said.files)', 'reads = bool(said.words.strip())'), ('os.link(there, here)', 'return None')):
            with self.subTest(change), self.assertRaises(AssertionError):
                self.setUp()
                self.photos(program(change))

    def test_an_answer_names_its_file_also_with_no_words(self):
        """One that a core has no document of: only the old engine has the file."""
        file = self.staged(b'3')
        self.doc('d-e0000000007', '', kind='file', file=self.attached(file, path='a.png')[0])
        self.insert('audit_log', id=2, action='canonical_routing_notice', created_at='', details_json=json.dumps({'text': ''}))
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

    def who(self, made, source, key, links, module=None):
        """(author in the record of the being, role and author in the app) of one row of these."""
        self.setUp()
        seq = self.row('original', source, key, 'yes', **links)  # its trigger wrote it, and what follows came later
        made()
        said = self.run_(module)
        self.assertEqual({what for what in said['compared'] if what.startswith('not ')}, set())
        [own] = self.past().values()
        [page] = self.door({'operation': 'stream.events', 'before': 0})
        item = page['answer']['items'][0]
        self.assertEqual((item['seq'], item['text']), (seq, 'yes'))
        by = own['author']
        return 'person' if by == {'kind': 'human', 'id': ME} else by.get('name') or by['id'], item['doc'].get('role'), item['doc'].get('author')

    def says(self, name, where='a', phase=None, **doc):
        """What the source's own table is told of a row later."""
        with self.db(self.old) as db:
            was = json.loads(db.execute(f'SELECT doc FROM {name} WHERE id = ?', (where,)).fetchone()[0] or '{}')
            db.execute(f'UPDATE {name} SET doc = ? WHERE id = ?', (json.dumps({**was, **doc}), where))
            if phase:
                db.execute(f'UPDATE {name} SET phase = ? WHERE id = ?', (phase, where))

    def test_who_wrote_is_what_the_source_recorded(self):
        unknown, person = program().UNKNOWN, ('person', 'human', None)
        mine, authored = {'role': 'human', 'channel': 'conversation'}, {'role': 'authored', 'channel': 'local-session'}
        origin = {'message_id': 'm', 'message_hash': 'h', 'receipt_event_id': 'e'}
        nothing, asks = (lambda: None), {'human_id': ME, 'caller_chat': 100, 'caller_topic': 9, 'phase': '', 'doc': '{}'}
        author = lambda by: self.insert('interaction_session_authors', input_id='a', doc=json.dumps(by))  # noqa: E731
        instruction = lambda n: self.insert('interaction_instructions', id=f'i{n}', input_id='a', session_id=1, sequence=n, phase='', doc='{}', instance_id='')  # noqa: E731
        request = lambda n: (instruction(n), self.insert('interaction_session_requests', id=f'r{n}', parent_instruction=f'p{n}', target_instruction=f'i{n}', **asks))  # noqa: E731
        sent_on = lambda: self.insert('interaction_sources', id='b', human_id=ME, channel='conversation', event_id='a', origin_chat=0, origin_thread=0, doc='{}', created_at='')  # noqa: E731
        human = lambda name, one: lambda: self.change(f'UPDATE {name} SET human_id = {one}')  # noqa: E731
        session = {'kind': 'session_request', 'session': {'chat_id': 100, 'thread_id': 9}}
        for what, source, links, made, ends in (
                ('their own', 'conversation_inputs', mine, nothing, person), ('their own, by Telegram', 'interaction_sources', {**mine, 'channel': 'telegram:100'}, nothing, person),
                ('received over Matrix', 'conversation_inputs', mine, lambda: self.says('conversation_inputs', phase='matrix_received', private_matrix_origin=origin), None),
                ('over Matrix, by the row alone', 'conversation_inputs', {'role': 'human', 'channel': 'matrix'}, nothing, None),
                ('only its phase', 'conversation_inputs', mine, lambda: self.says('conversation_inputs', phase='matrix_replied'), None),
                ('only its origin, the phase went on', 'conversation_inputs', mine, lambda: self.says('conversation_inputs', phase='answered', private_matrix_origin=origin), None),
                ('a phase that only its status has', 'conversation_inputs', mine, lambda: self.row('status', 'conversation_inputs', 'a:matrix_received', at=None, input_id='a', phase='matrix_received'), None),
                ('of the tribe', 'conversation_inputs', mine, lambda: self.says('conversation_inputs', tribu_source={'record': {}}), None),
                ('of the tribe, by Telegram', 'interaction_sources', {**mine, 'channel': 'telegram:100'}, lambda: self.says('interaction_sources', tribu_source={'record': {}}), None),
                ('sent on, and the tribe there', 'conversation_inputs', mine, lambda: (sent_on(), self.says('interaction_sources', 'b', tribu_source={'record': {}})), None),
                ('another human', 'conversation_inputs', mine, human('conversation_inputs', 999), None), ('another human inside', 'conversation_inputs', mine, lambda: self.says('conversation_inputs', human=999), None),
                ('another human by Telegram', 'interaction_sources', mine, human('interaction_sources', 999), None),
                ('its table does not have it', 'conversation_inputs', mine, lambda: self.change('DELETE FROM conversation_inputs'), None),
                ('a session, and a role that says human', 'interaction_sources', mine, lambda: author(session), None), ('asked by a session, and the same', 'interaction_sources', mine, lambda: request(1), None),
                ('a session', 'interaction_sources', authored, lambda: author(session), (f'session_request from {OTHER}', 'authored', None)),
                ('a request', 'interaction_sources', authored, lambda: request(1), (f'session_request r1 from {OTHER}', 'authored', None)),
                ('a request of a session', 'interaction_sources', authored, lambda: (author(session), request(1)), (f'session_request r1 from {OTHER}', 'authored', None)),
                ('a request of another session', 'interaction_sources', authored, lambda: (author({**session, 'session': {'chat_id': 1, 'thread_id': 1}}), request(1)), None),
                ('which one nobody says', 'interaction_sources', authored, nothing, ('local-session', 'authored', None)), ('no role', 'conversation_inputs', {}, nothing, None),
                ('a goal', 'general_deliveries', {'role': 'authored', 'channel': 'goal'}, nothing, ('goal', 'authored', None)),
                ('a goal, and its table says another', 'general_deliveries', {'role': 'authored', 'channel': 'goal'}, lambda: self.change("UPDATE general_deliveries SET kind = 'x'"), None),
                ('a goal, and its table has other words', 'general_deliveries', {'role': 'authored', 'channel': 'goal'}, lambda: self.change("UPDATE general_deliveries SET body = 'x'"), None),
                ('a part of the Gateway, called as the app', 'general_deliveries', mine, nothing, None),
                ('a session, and its row as by the app', 'interaction_sources', mine, lambda: self.change("UPDATE interaction_sources SET channel = 'local-session'"), None),
                ('of another chat', 'interaction_sources', {**mine, 'channel': 'telegram:100'}, lambda: self.change("UPDATE interaction_sources SET channel = 'telegram:7'"), None),
                ('by the app, and its table has other words', 'interaction_sources', mine, lambda: self.says('interaction_sources', text='other'), None),
                ('the person, and its row as by a session', 'interaction_sources', authored, lambda: self.change("UPDATE interaction_sources SET channel = 'conversation'"), None)):
            for there in (False, True):  # also where the core has one that says that it is the person's, under the very id
                with self.subTest(what, there=there):
                    by, role, name = self.who(lambda: (made(), there and self.doc({'conversation_inputs': 'o-web-a'}.get(source, 'o-general-a'), 'yes')), source, 'a', links)  # noqa: B023
                    if ends:
                        self.assertEqual((by, role, name), ends)
                    else:
                        self.assertTrue(by.startswith(unknown), by)
                        self.assertEqual((role, name), ('peer', unknown))

    def change(self, sql):
        with self.db(self.old) as db:
            db.execute(sql)

    def test_without_what_its_table_says_another_would_be_the_person(self):
        origin = lambda: self.says('conversation_inputs', phase='matrix_received', private_matrix_origin={'message_id': 'm'})  # noqa: E731
        with self.assertRaises(AssertionError):
            self.assertNotEqual(self.who(origin, 'conversation_inputs', 'a', {'role': 'human'}, program(('or self.input.get(id, id) in self.another', '')))[0], 'person')

    def test_what_a_core_wrote_is_of_who_its_document_says(self):
        """In its record, where this brings it, and in the app, also where its entry wrote the row, which says `human` of whoever wrote in a group."""
        core, mine, unknown = f'{ME}/{TOPIC}/o-e0000000001', {'role': 'human', 'channel': f'telegram:{TOPIC}'}, program().UNKNOWN
        for what, doc, links, by, role, name in (
                ('the person', {}, mine, 'person', 'human', None), ('no document', None, {'role': 'human', 'channel': 'conversation'}, unknown, 'peer', 'author unknown'),
                ('no document, in a chat of theirs', None, mine, unknown, 'peer', 'author unknown'),
                ('a module', {'author': {'kind': 'module', 'name': 'x'}}, mine, unknown, 'peer', 'x'), ('another person', {'author': {'kind': 'human', 'id': '999'}}, mine, unknown, 'peer', 'another person'),
                ('one of the tribe', {'author': {'kind': 'human', 'id': 'tribe-member'}}, mine, unknown, 'peer', 'tribe-member'),
                ('one of the tribe under their id', {'surface': 'matrix', 'dedup': 'tribu:1'}, mine, unknown, 'peer', 'tribe-member'),
                ('nobody told who', {'envelope': {'chat_type': None, 'raw': None, 'author': 'presumed'}}, mine, unknown, 'peer', 'author unknown')):
            for by_entry in (False, True):
                with self.subTest(what, by_entry=by_entry):
                    self.setUp()
                    if doc is not None:
                        self.doc('o-e0000000001', 'yes', 5, **doc)
                    seq = self.row('original', 'core_originals', core, 'yes', **links)
                    if by_entry:
                        self.made({'id': TOPIC, 'session': 1, 'store': str(self.core(TOPIC)), 'name': 'x'})
                        with self.db(self.index) as db:
                            db.execute("INSERT INTO stream(seq, kind, source, key, at, shown, core, doc, id, links) VALUES(?, 'original', 'core_originals', ?, ?, ?, ?, 'original', 'o-e0000000001', ?)",
                                       (seq, core, AT.format(seq), TOPIC, TOPIC, json.dumps(links)))
                    said = self.run_(code=4 if by_entry and doc is None else None)
                    [page] = self.door({'operation': 'stream.events', 'before': 0})
                    its = page['answer']['items'][0]['doc']
                    if by_entry:
                        self.assertEqual((self.past(), its['role'], its.get('author')), ({}, role, name))
                        self.assertEqual(self.sown('links', 'moved'), {seq: (json.dumps(links), 0)}, 'and the row is as its entry wrote it')
                    else:
                        [own] = self.past().values()
                        self.assertEqual('person' if own['author'] == {'kind': 'human', 'id': ME} else own['author'].get('name') or own['author']['id'], by)
                        self.assertEqual((its['role'], said['compared']['whole']), (role, 1))
                        self.assertNotIn(ME, str(its.get('author')))

    def whose(self, seq):
        """Of whom one row is, in the record of the being and in the app."""
        doc, item = self.past()[self.sown()[seq]], {item['seq']: item for item in self.door({'operation': 'stream.events', 'before': 0})[0]['answer']['items']}[seq]
        by = ('the person' if doc['author'] == {'kind': 'human', 'id': ME} else 'unknown' if doc['author'].get('name', '').startswith(program().UNKNOWN) else 'another') if 'author' in doc else (
            'the Gateway' if doc['kind'] == 'notice' and doc['destination']['surface'] != 'matrix' else 'the daimon')
        role = item['doc'].get('role')
        return doc['text'], by, {'human': 'the person', 'gateway': 'the Gateway', 'peer': 'unknown', None: 'the daimon'}.get(role, 'another')

    def test_what_the_source_contradicts_is_of_nobody_known(self):
        """A session's words that the row has as of the app; and words that are not those of the document that the row names."""
        self.sent('x', channel='local-session')
        self.says('interaction_sources', 'x', text='sent by local session')
        session = self.row('original', 'interaction_sources', 'x', 'sent by local session', role='human', channel='conversation')
        self.doc('o-e0000000001', 'these are my words')
        other = self.row('original', 'core_originals', f'{ME}/{TOPIC}/o-e0000000001', 'different original', role='human', channel='conversation')
        for _ in range(2):
            said = self.run_()
            self.assertEqual((self.whose(session), self.whose(other)), (('sent by local session', 'unknown', 'unknown'), ('different original', 'unknown', 'unknown')))
            self.assertEqual(said['authors'], {'not known': 2})
            self.assertEqual(said['unknown'], {'the person: interaction_sources original: its table has another channel': 1,
                                               'the person: core_originals original: its document has other words or files': 1})

    def test_what_a_row_and_its_document_have_in_common_is_what_a_person_wrote(self):
        """The note of a file for the model and a cut are not of the words; a note that is of no file of it is."""
        file, n = self.staged(b'1'), 0
        its = self.attached(file, kept_at='/kept/a')
        note = lambda digest: (f'\n[Gateway kept the Telegram file of this message for you at /kept/a: name "a.png", type "image/png", 1 bytes, {digest}. It is not given to you as is: too large. '  # noqa: E731
                               + program().OPEN_IT)
        for text, row, more, by in ((f'look{note(its[0]["digest"])}', 'look', {'files': [file]}, 'the person'), (f'look{note("sha256:0")}', 'look', {'files': [file]}, 'unknown'),
                                    ('a long one', 'a lo', {'cut': True, 'chars': 10}, 'the person'), ('a long one', 'a lo', {'cut': True, 'chars': 9}, 'unknown'), ('a long one', 'a lo', {}, 'unknown'),
                                    ('look', 'look', {'files': [self.staged(b'2')]}, 'unknown')):
            n += 1
            with self.subTest(n):
                self.doc(f'o-e000000000{n}', text, attachments=its)
                seq = self.row('original', 'core_originals', f'{ME}/{TOPIC}/o-e000000000{n}', row, role='human', channel=f'telegram:{TOPIC}', **more)
                self.run_()
                self.assertEqual(self.whose(seq), (row, by, by))

    def test_the_daimon_said_only_what_the_source_says(self):
        self.insert('turns', **{**self.needs('turns'), 'id': 50, 'session_id': 1, 'from_user_id': ME, 'prompt': '', 'status': 'completed', 'assistant_text': f'the answer\n{BLOCK}'})
        key, n = f'{ME}/{TOPIC}/', 100
        for what, source, text, before, after, by in (
                ('an answer', 'turns', 'x', {}, None, 'the daimon'), ('an answer, and its row says the person', 'turns', 'x', {}, "UPDATE integrator_stream SET doc = '{{\"role\": \"human\"}}' WHERE source_key = '{n}'", 'unknown'),
                ('another answer', 'turns', 'x', {}, "UPDATE turns SET assistant_text = 'y' WHERE id = {n}", 'unknown'),
                ('no turn', 'turns', 'x', {}, 'DELETE FROM turns WHERE id = {n}', 'unknown'), ('one that did not end', 'turns', 'x', {}, "UPDATE turns SET status = 'failed' WHERE id = {n}", 'unknown'),
                ('not the last one', 'interaction_native_messages', 'x', {}, "UPDATE interaction_native_messages SET phase = 'commentary'", 'unknown'),
                ('a result', 'interaction_results', 'x', {}, None, 'the daimon'), ('its console', 'topic_publications', 'x', {'kind': 'notice', 'source': 'console:1'}, None, 'the daimon'),
                ('a collector', 'topic_publications', 'x', {'kind': 'notice', 'source': 'collector:1'}, None, 'the Gateway'),
                ('the answer again', 'topic_publications', 'the answer', {'kind': 'portable_report', 'source': '1', 'local_turn': 50}, None, 'the daimon'),
                ('not the answer', 'topic_publications', 'x', {'kind': 'portable_report', 'source': '2', 'local_turn': 50}, None, 'unknown'),
                ('what the person wrote, shown again', 'topic_publications', 'Ana\n\nplease', {'kind': 'portable_general_original', 'source': '3'}, None, 'the Gateway'),
                ('a kind that nobody knows', 'topic_publications', 'x', {'kind': 'new', 'source': '4'}, None, 'unknown'), ('a notice of the app', 'audit_log', 'x', {}, None, 'the Gateway'),
                ('of its core', 'core_deliveries', 'x', {'kind': 'answer', 'text': 'x'}, None, 'the daimon'), ('a notice of its core', 'core_deliveries', 'x', {'kind': 'notice', 'text': 'x'}, None, 'the Gateway'),
                ('other words in its core', 'core_deliveries', 'x', {'kind': 'answer', 'text': 'y'}, None, 'unknown'), ('no document', 'core_deliveries', 'x', {}, None, 'unknown')):
            n += 1
            id = f'{n}:{n}:{n}' if source in ('interaction_native_messages', 'interaction_results') else str(n)
            with self.subTest(what):
                if source == 'topic_publications':
                    self.insert(source, **{**self.needs(source), 'local_turn': 0, 'id': n, 'session_id': 1, 'human_id': ME, 'body': text, **before})
                elif source == 'core_deliveries':
                    id = f'{key}d-e{n}'
                    if before:
                        self.doc(f'd-e{n}', **before)
                seq = self.row('reply', source, id, text)
                if after:
                    self.change(after.format(n=n))
                for _ in range(2):
                    said = self.run_()
                    self.assertEqual(self.whose(seq), (text, by, by))
                self.assertEqual(sum(said['unknown'].values()), said['authors'].get('not known', 0))

    def test_the_comparison_does_not_take_the_word_of_who_wrote_it(self):
        """Whatever the one place that decides says, the source is asked again."""
        everybody = program(("        links = json.loads(row.links)\n        if not spoken(row):", "        if True:\n            return (human(self.person) if spoken(row) else BEING), None\n        if not spoken(row):"))
        nobody = program(("        links = json.loads(row.links)\n        if not spoken(row):", "        if True:\n            return module(UNKNOWN), 'x'\n        if not spoken(row):"))
        self.sent('x', channel='local-session')
        self.says('interaction_sources', 'x', text='x')
        self.doc('o-e0000000001', 'mine')
        for at in (TOPIC, TEXT):
            n = at == TEXT and 10 or 0
            self.row('original', 'interaction_sources', 'x' if not n else 'z', 'x', at=at, role='human', channel='conversation')
            self.row('reply', 'topic_publications', str(5 + n), 'x', at=at, kind='control')
            self.row('reply', 'turns', str(5 + n), 'x', at=at)
            self.row('original', 'conversation_inputs', f'a{n}', 'x', at=at, role='human')
        self.change("UPDATE interaction_sources SET channel = 'local-session'")
        self.row('original', 'core_originals', f'{ME}/{TOPIC}/o-e0000000001', 'not mine', role='human', channel='conversation')
        self.assertEqual(self.run_(everybody, code=4)['compared'], {'rows': 9, 'as text': 2, 'not as text': 2, 'in the index': 2, 'whole': 2, 'not its author': 3})
        self.assertEqual(self.run_(nobody, code=4)['compared'], {'rows': 9, 'as text': 1, 'not as text': 3, 'in the index': 2, 'whole': 2, 'not its author': 3})
        self.assertEqual(self.run_()['compared'], {'rows': 9, 'as text': 4, 'in the index': 5, 'whole': 5})

    def test_what_a_core_has_as_of_the_person_and_its_row_as_over_matrix_is_of_nobody_known(self):
        by, *app = self.who(lambda: self.doc('o-e0000000001', 'yes'), 'core_originals', f'{ME}/{TOPIC}/o-e0000000001', {'role': 'human', 'channel': 'matrix'})
        self.assertEqual((by, *app), (program().UNKNOWN, 'peer', program().UNKNOWN))

    def test_a_forwarded_message_is_still_of_another(self):
        """What a core has beside the words of whose they are comes with them."""
        about = {'author': 'carried', 'forwarded': 'Alice'}
        self.doc('o-e0000000001', 'yes', 5, envelope={'chat_type': 'private', 'raw': {'a': 1}, **about})
        self.row('original', 'core_originals', f'{ME}/{TOPIC}/o-e0000000001', 'yes', role='human', channel=f'telegram:{TOPIC}')
        self.run_()
        [own] = self.past().values()
        self.assertEqual(own['envelope'], {'chat_type': None, 'raw': None, **about})

    def test_the_last_comparison_is_of_the_document_that_is_read(self):
        """And not of the index, which says the right one."""
        self.row('original', 'conversation_inputs', 'a', 'yes', role='human', channel='conversation')
        self.row('original', 'core_originals', f'{ME}/{TOPIC}/matrix:m1', 'hi', role='peer', author='Alice')
        self.run_()
        with self.db(self.core(TOPIC)) as db:
            db.execute("UPDATE docs SET body = json_set(body, '$.author', json('{\"kind\": \"human\", \"id\": \"999\"}'))")
        self.assertEqual(self.run_(action='check', code=4)['compared'], {'rows': 2, 'not its author': 2})
        self.assertEqual(self.run_()['compared']['whole'], 2, 'and another run puts it right')

    def test_files_that_only_their_table_names_are_counted_apart(self):
        """The being is told that there were; an app has no name to open them by, and nothing keeps them."""
        one, two, gone = self.staged(b'1'), self.staged(b'2'), self.staged(b'0', False)
        self.source('conversation_inputs', 'a', files=[one, gone])
        self.row('original', 'conversation_inputs', 'a', 'yes', role='human')
        self.row('original', 'interaction_sources', 'b', 'yes', role='human')
        self.says('interaction_sources', 'b', telegram_files=[{'name': 'a.png', 'mime': 'image/png', 'size': 1, 'sha256': two['sha256']}])
        self.source('conversation_inputs', 'c', files=[one])
        self.row('original', 'conversation_inputs', 'c', 'yes', role='human', files=[two])
        self.source('conversation_inputs', 'd', files=[one])
        self.row('original', 'conversation_inputs', 'd', 'yes', at=TEXT, role='human')
        said = self.run_()
        self.assertEqual(said['files'], {'only in their table': {'rows': 3, 'files that are there yet': 3, 'files that nobody has any more': 1},
                                         'files': 1, 'bytes': 1, 'not_named': 0, 'not_named_bytes': 0, 'let_go': 0})
        self.assertEqual(self.run_(action='plan')['files'], {'only in their table': said['files']['only in their table']})
        self.assertEqual([[f['digest'] for f in d['attachments']] for d in self.past().values()], [[f'sha256:{f["sha256"]}' for f in files] for files in ([one, gone], [two], [two])])

    def test_nobody_reads_the_block_for_the_machine(self):
        claim, broken = json.loads(BLOCK[15:-16]), 'done\n<daimon-result>{"requests":[]}</daimon-result>'
        self.doc('d-pub1-0', 'done')
        self.published(1, json.dumps(['a', 'b', 'c']))
        rows = [self.row('reply', 'interaction_native_messages', *more, **links) for more, links in (
            (('a:a:a', f'done \n\n{BLOCK}\n'), {'claim': claim}), (('b:b:b', f'done\n{BLOCK}'), {'claim': None}), (('a:b:c', f'done\n{BLOCK}\n'), {}), (('d:d:d', broken), {}), (('e:e:e', broken), {'claim': {}}))]
        said = self.row('reply', 'topic_publications', '9', f'I quote:\n{BLOCK}', kind='artifact')
        self.row('reply', 'interaction_native_messages', 'f:f:f', f'done\n{BLOCK}', at=TEXT)
        for _ in range(2):
            self.assertEqual(self.run_()['compared']['without the block for the machine'], 3)
            self.assertEqual(self.read(), {**dict(zip(rows, ('done', 'done', 'done', broken, broken))), said: f'I quote:\n{BLOCK}'}, 'a broken one stays, and what was published is as it was')
            self.assertEqual(self.sown()[rows[2]], 'd-moved-interaction_native_messages-a:b:c-reply')
            links = [json.loads(links) for links in self.sown('links').values()]
            self.assertEqual(links, [{'claim': claim}, {'claim': None, 'block': BLOCK}, {'block': BLOCK}, {}, {'claim': {}}, {'kind': 'artifact'}])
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
            (('conversation_inputs', f'c{at}', 'x'), {}, program().UNKNOWN), (('core_originals', f'{mine}{at}/matrix:m', 'x'), {'role': 'peer', 'author': 'a being', 'channel': 'matrix'}, f'{program().UNKNOWN}: peer by matrix'),
            (('core_originals', f'{mine}{at}/o-1', 'x'), {'role': 'peer', 'heard': heard}, f'{program().UNKNOWN}: peer by None'))}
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
        said, asked = self.row('reply', 'turns', '1', ' It is «done»\n'), self.row('original', 'conversation_inputs', 'a', 'please', role='human', channel='conversation')
        sent = self.row('reply', 'core_deliveries', f'{ME}/{TOPIC}/matrix:sent', 'over Matrix', sent='matrix', delivery='d-sent')
        self.doc('d-sent', 'over Matrix', destination={'surface': 'matrix', 'conversation': TOPIC, 'message': None})
        self.run_()
        docs, hour = self.past(), lambda seq: program().ms(AT.format(seq))
        alone = {'kind': 'human', 'id': ME}
        self.assertEqual(docs['d-moved-turns-1-reply'], {
            'id': 'd-moved-turns-1-reply', 'conversation': TOPIC, 'turn': None, 'covers': [], 'destination': {'surface': 'telegram', 'conversation': TOPIC, 'message': None}, 'part': 0,
            'parts': 1, 'kind': 'answer', 'audience': alone, 'text': ' It is «done»\n', 'state': {'state': 'published', 'message': None, 'at': hour(said)}, 'created_at': hour(said)})
        one = docs['o-moved-conversation_inputs-a-original']
        self.assertEqual((one['author'], one['surface'], one['receipts']['reception'], one['phase']), (alone, 'web', hour(asked), {'phase': 'answered'}))
        self.assertEqual(docs[self.sown()[sent]]['destination']['surface'], 'matrix')
        with self.db(self.core(TOPIC)) as db:
            self.assertEqual({kind for kind, in db.execute('SELECT kind FROM docs')}, {'past_original', 'past_delivery', 'delivery'})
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
            (rows[3], 'local-session', 'original', 'by a session', [])])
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
        for where in ('puts_away', 'keeps', 'put', 'sow', 'forgets', 'tell', 'whole', 'compared'):
            with self.subTest(where):
                self.setUp()
                self.killed_and_again(where)

    def test_with_the_index_first_a_kill_would_leave_a_row_with_no_document(self):
        with self.assertRaisesRegex(AssertionError, 'a row with no document'):
            self.killed_and_again('put', ('self.put(db, new)', 'self.sow(key, sown, gone); self.put(db, new)'))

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
        self.assertEqual(self.sown()[rows[2]], f'd-moved-core_deliveries-{ME}/{TOPIC}/d-e0000000003-reply', 'it did not know where its words are')
        with self.db(self.index) as db:
            self.assertEqual(db.execute('SELECT epoch FROM being').fetchall(), [('its',)])

    def test_what_this_wrote_goes_on_as_its_source(self):
        seq = self.row('original', 'interaction_sources', 's', 'x', role='human')
        self.run_()
        with self.db(self.old) as db:
            db.execute("UPDATE integrator_stream SET session_id = 2, doc = '{\"role\": \"peer\"}' WHERE seq = ?", (seq,))
        self.assertEqual(self.run_(action='check', code=4)['compared']['not its conversation'], 1)
        self.run_()
        self.assertEqual(self.sown('shown', 'core', 'links'), {seq: (OTHER, OTHER, json.dumps({'role': 'peer', 'author': program().UNKNOWN}, separators=(',', ':')))})
        self.assertEqual(self.past(OTHER)['o-moved-interaction_sources-s-original']['author']['kind'], 'module')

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
                    self.assertEqual((list(self.past()), len(self.past(OTHER)), said['compared']['rows']), (['d-moved-turns-1-reply'], int(to == OTHER), 2))
                    self.assertEqual(self.sown('shown'), {stays: TOPIC, **({seq: OTHER} if to == OTHER else {})})
                    self.assertEqual(self.run_(action='check')['compared'], said['compared'])

    def test_what_stays_in_an_earlier_record_is_told_until_it_goes(self):
        """Its core is not closed; then a kill comes before it is taken from there; and what a row of the index names stays, whoever wrote that row."""
        seq = self.row('original', 'interaction_sources', 's', 'x', role='human')
        other = self.row('reply', 'turns', '1', 'x')
        foreign = [('past_original', 'o-separate'), ('past_original', 'o-moved-a-b-original'), ('past_delivery', 'o-moved-interaction_sources-s-original'), ('past_note', 'n')]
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
        self.assertEqual(list(self.past()), ['d-moved-turns-1-reply'])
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
