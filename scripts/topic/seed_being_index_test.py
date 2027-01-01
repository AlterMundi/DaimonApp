"""seed_being_index.py on stores with the real tables and words made up, and with the real programs (target/debug, or those of DAIMON_PROGRAMS). Deleted with it."""
import contextlib
import fcntl
import importlib.util
import io
import json
import os
import pathlib
import re
import signal
import sqlite3
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

HERE = pathlib.Path(__file__).resolve().parent
REPO = HERE.parents[1]
PROGRAMS = pathlib.Path(os.environ.get('DAIMON_PROGRAMS') or REPO / 'target/debug')
SOURCE = (HERE / 'seed_being_index.py').read_text()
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
       ('src/store/session_archive.rs', 'session_archive'),
       ('src/store/topic_publications.rs', 'topic_publication_parts'), ('src/store/routing.rs', 'interaction_delivery_parts')]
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

    def doc(self, id, text, at=0, key=TOPIC, **more):
        """One that a move brought: with no hour."""
        with self.db(self.core(key)) as db:
            kind = 'original' if id.startswith('o') else 'delivery'
            body = {'id': id, 'text': text, **({'author': {'kind': 'human', 'id': ME}, 'receipts': {'reception': at}, 'return_address': {'surface': 'telegram',
                    'conversation': key, 'message': '5'},
                    'phase': {'phase': 'answered'}, 'obligation': {'state': {'state': 'released'}}} if kind == 'original' else {'created_at': at, 'state': {'state': 'published', 'message': '1', 'at': at}}), **more}
            db.execute('INSERT INTO docs VALUES(?, ?, ?)', (kind, id, json.dumps(body)))

    def run_(self, module=None, action='apply', down=True):
        """What it says. Each unit is down, or only those of `down`."""
        module, said = module or program(), io.StringIO()
        with mock.patch.object(module.releases, 'state', lambda unit: 'down' if down is True or unit in down else 'up'), contextlib.redirect_stdout(said):
            code = module.main([action, str(self.old), '--state', str(self.at), '--bin', str(PROGRAMS)])
        self.assertEqual(code, 3 if action == 'apply' and json.loads(said.getvalue())['troubles'] else 0)
        return json.loads(said.getvalue())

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
            return {id: json.loads(body) for id, body in db.execute('SELECT id, body FROM docs ORDER BY id')}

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
        return {p.name: p.read_text() for p in (self.at / 'history-as-text').glob('*')}

    def away(self):
        if not (self.at / 'flag.sqlite').exists():
            return []
        said = subprocess.run([PROGRAMS / 'daimon-engine-flag', self.at / 'flag.sqlite', 'put-away'], capture_output=True, text=True, check=True).stdout
        return [(one['conversation'], one['away'], one['at'], one['who']) for one in json.loads(said)]

    def holds(self):
        """What is so after any run: each row names a document that is there, and no two the same but those of one fact."""
        facts, names, docs = set(), [], {TOPIC: self.docs(), OTHER: self.docs(OTHER)}
        for seq, (kind, source, key, links, core, id, part) in self.sown('kind', 'source', 'key', 'links', 'core', 'id', 'part').items():
            if id:
                self.assertIn(id, docs[core], 'a row with no document')
                its = program().fact(program().Row(seq, kind, source, key, '', links, '')) or seq
                if (its, core, id, part) not in facts:
                    facts.add((its, core, id, part))
                    names.append((core, id, part))
        self.assertEqual(len(names), len(set(names)), 'two rows share one')

    # ---- where the words are ---------------------------------------------

    def test_what_has_an_exact_link_goes_by_it_whatever_the_words_say(self):
        self.doc('d-pub7-0', 'one')
        self.doc('d-pub7-1', 'two')
        self.doc('d-pub9-0', 'native')
        self.doc('o-general-g1', 'mail')
        self.doc('d-e0000000004', 'mine', 5)
        batch = {'schema': 'daimon.heartbeat-batch/v1', 'offers': [{'key': 'matrix-inbox:m1'}, {'key': 'matrix:m2'}]}
        self.doc('o-e0000000001', f'Heading\n\n{json.dumps(batch, indent=1)}\n', 5, author={'kind': 'module', 'name': 'heartbeat messages'})
        for id, source in ((7, 'x'), (9, json.dumps(['th', 'tu', 'it']))):
            self.insert('topic_publications', **{'id': id, 'local_turn': 1, 'session_id': 1, 'human_id': ME, 'kind': 'notice', 'source': source, **self.needs('topic_publications')})
        mine = f'{ME}/{TOPIC}/'
        rows = {self.row('reply', 'topic_publications', '7', 'other words'): ('d-pub7-0', None), self.row('reply', 'interaction_native_messages', 'th:tu:it', 'x'): ('d-pub9-0', None),
                self.row('original', 'general_deliveries', 'g1', 'y'): ('o-general-g1', None), self.row('status', 'general_deliveries', 'g1:queued'): (None, None),
                self.row('reply', 'core_deliveries', mine + 'd-e0000000004', 'z'): ('d-e0000000004', None),
                self.row('original', 'core_originals', mine + 'matrix:m1', 'a'): ('o-e0000000001', 'm1'),
                self.row('original', 'core_originals', mine + 'matrix:m2', 'b'): ('o-e0000000001', 'm2'),
                self.row('reply', 'core_deliveries', mine + 'matrix:sent', 'an echo'): ('m-sent', None)}
        said = self.run_()
        self.assertEqual(self.sown('id', 'part'), rows)
        self.assertEqual(said['sources']['core_deliveries reply'], {'key': 1, 'to move': 1})
        self.assertEqual({k: v for k, v in said['total'].items() if v}, {'rows': 8, 'moved': 1, 'dated': 4})
        seq, *_ = rows
        self.assertEqual(self.sown('kind', 'source', 'key', 'at', 'shown', 'links', 'moved')[seq], ('reply', 'topic_publications', '7', AT.format(seq), TOPIC, '{}', 1))
        hour = program().ms(AT.format(seq))
        self.assertEqual([self.docs()[f'd-pub7-{n}']['state']['at'] for n in (0, 1)], [hour, hour], 'every part of it gets its hour')

    def needs(self, name):
        with self.db(self.old) as db:
            return {column: '' for _, column, _, must, default, key in db.execute(f'PRAGMA table_info({name})')
                    if must and default is None and not key and column not in ('local_turn', 'session_id', 'human_id', 'kind', 'source', 'from_user_id', 'prompt')}

    def turn(self, id, prompt):
        self.insert('turns', id=id, session_id=1, from_user_id=ME, prompt=prompt, **self.needs('turns'))

    def test_a_copy_names_the_delivery_of_the_core_that_gave_it_or_has_its_own_words(self):
        self.doc('d-e0000000007', 'an answer', 5, key=OTHER)
        self.doc('d-pub3-0', 'an answer')
        for turn, core in ((3, OTHER), (4, TEXT)):
            self.turn(turn, f"[answer of the new core's {core}]")
            self.insert('interaction_native_messages', **{'local_turn': turn, 'native_thread': 't', 'native_turn': str(turn), 'item_id': f'newcore:{core}:d-e0000000007', 'text': '',
                                                          **{k: v for k, v in self.needs('interaction_native_messages').items() if k not in ('native_thread', 'native_turn', 'item_id', 'text')}})
        its = self.row('reply', 'core_deliveries', f'{ME}/{OTHER}/d-e0000000007', 'an answer', at=OTHER)
        copy, alone = self.row('reply', 'turns', '3', 'an answer'), self.row('reply', 'turns', '4', 'of a core that is not there')
        said = self.run_()
        self.assertEqual(self.sown('shown', 'core', 'id'), {its: (OTHER, OTHER, 'd-e0000000007'), copy: (TOPIC, OTHER, 'd-e0000000007'), alone: (TOPIC, TOPIC, 'd-moved-turns-4-reply')})
        self.assertEqual((said['sources']['turns reply'], said['total']['waits'], said['total']['moved']), ({'copy': 1, 'to move': 1}, 0, 1))

    def sent(self, id, *to, channel='conversation', event=None, update=None):
        """A source of the old engine and its instruction in each of those conversations."""
        self.insert('interaction_sources', id=id, human_id=ME, update_id=update, channel=channel, event_id=event or id, origin_chat=0, origin_thread=0, doc='{}', created_at='')
        for key in to:
            self.order += 1
            self.insert('interaction_instructions', id=f'{id}-{key}', input_id=id, session_id={TOPIC: 1, OTHER: 2, TEXT: 3}[key], sequence=self.order, phase='', doc='{}',
                        instance_id='')

    def test_what_came_goes_by_its_link_and_not_by_its_words(self):
        for id, dedup in (('o-tg5', 'tg:5'), ('o-e0000000006', 'tg:6'), ('o-web-w', 'web:w'), (f'o-instr-s-{TOPIC}', 'event:x'), ('o-e0000000007', f'instruction:r-{TOPIC}')):
            self.doc(id, 'other words', dedup=dedup)
        self.doc('o-tg1', 'words')
        self.sent('t', TOPIC, channel='telegram:1', update=5)
        self.sent('u', channel='telegram:1', update=6)
        self.sent('s', OTHER, TOPIC)
        self.sent('r', TOPIC, channel='local-session')
        rows = {self.row('original', source, key, 'words'): id for source, key, id in (
            ('interaction_sources', 't', 'o-tg5'), ('interaction_sources', 'u', 'o-e0000000006'), ('interaction_sources', 's', f'o-instr-s-{TOPIC}'),
            ('interaction_sources', 'r', 'o-e0000000007'), ('conversation_inputs', 'w', 'o-web-w'))}
        self.assertEqual(self.run_()['total']['moved'], 0)
        self.assertEqual(self.sown(), rows)

    def test_what_was_sent_on_names_the_original_of_the_core_that_received_it(self):
        self.doc('o-e0000000003', 'ask', 5, key=OTHER, dedup=f'instruction:s-{OTHER}')
        self.doc('o-e0000000004', 'by voice', 6, key=OTHER, dedup=f'instruction:v-{OTHER}')
        self.sent('s', OTHER, event='app-1')
        self.sent('v', OTHER, event='app-2')
        its = self.row('original', 'interaction_sources', 's', 'ask', at=OTHER, role='human')
        here = self.row('original', 'conversation_inputs', 'app-1', 'ask', role='human')
        silent = self.row('original', 'conversation_inputs', 'app-2', '', role='human')
        spoken = self.row('status', 'conversation_inputs', 'app-2:done', 'by voice', input_id='app-2')
        said = self.run_()
        self.assertEqual(self.sown('shown', 'core', 'id'), {its: (OTHER, OTHER, 'o-e0000000003'), here: (TOPIC, OTHER, 'o-e0000000003'), silent: (TOPIC, None, None),
                                                            spoken: (TOPIC, OTHER, 'o-e0000000004')})
        self.assertEqual((self.docs(), said['total']['moved'], said['sources']['conversation_inputs original']), ({}, 0, {'routed': 1, 'no words': 1}))

    def test_what_was_sent_on_and_no_core_has_goes_into_the_core_that_received_it(self):
        self.sent('s', OTHER, event='app-1')
        self.sent('n', TEXT, event='app-2')
        its = self.row('original', 'interaction_sources', 's', 'ask', at=OTHER, role='human')
        here = self.row('original', 'conversation_inputs', 'app-1', 'ask', role='human')
        self.row('original', 'conversation_inputs', 'app-2', 'ask', role='human')
        self.assertEqual(self.run_()['troubles'], [f'{TOPIC}: 1 wait for the core that has to have their words'])
        self.assertEqual(self.sown(), {its: 'o-moved-interaction_sources-s-original'})
        said = self.run_()
        self.assertEqual(self.sown('core', 'id'), dict.fromkeys((its, here), (OTHER, 'o-moved-interaction_sources-s-original')))
        self.assertEqual((self.docs(), said['troubles'], said['sources']['conversation_inputs original']), ({}, [], {'routed': 1, 'routed to where there is no core': 1}))

    def test_a_turn_is_never_taken_for_the_publication_of_its_number(self):
        self.turn(7, 'hello')
        self.doc('d-pub7-0', 'of another turn')
        seq = self.row('reply', 'turns', '7', 'what it said')
        self.run_()
        self.assertEqual(self.sown(), {seq: 'd-moved-turns-7-reply'})

    def test_the_same_words_have_to_be_whole_and_of_the_same_conversation(self):
        self.doc('d-pub1-0', 'first')
        self.doc('d-pub1-1', 'second')
        self.doc('d-pub2-0', 'a long answer, whole')
        self.doc('o-tg5', 'said')
        self.doc('d-pub3-0', 'elsewhere', key=OTHER)
        rows = {self.row('reply', 'turns', '1', ' first\n\nsecond\n'): 'd-pub1-0', self.row('reply', 'turns', '2', 'a long answer'): 'd-moved-turns-2-reply',
                self.row('reply', 'turns', '3', 'elsewhere'): 'd-moved-turns-3-reply', self.row('reply', 'turns', '4', 'said'): 'd-moved-turns-4-reply',
                self.row('reply', 'turns', '5', 'first'): 'd-moved-turns-5-reply', self.row('original', 'interaction_sources', 's', 'said', role='human'): 'o-tg5'}
        self.run_()
        self.assertEqual(self.sown(), rows)

    def equal(self, module):
        for id in ('d-pub10-0', 'd-pub9-0', 'd-pub11-0'):
            self.doc(id, 'done')
        rows = [self.row('reply', 'turns', str(n), 'done') for n in range(4)]
        self.run_(module)
        self.holds()
        self.assertEqual(self.sown(), dict(zip(rows, ('d-pub9-0', 'd-pub10-0', 'd-pub11-0', 'd-moved-turns-3-reply'))))

    def test_equal_texts_pair_in_the_order_of_their_numbers_and_never_share(self):
        self.equal(program())

    def test_without_what_is_taken_they_would_share(self):
        with self.assertRaisesRegex(AssertionError, 'two rows share one'):
            self.equal(program(('taken.add((place.core, part[1] if part else place.id))', 'pass')))

    def facts(self):
        """[(row, its document)]: a turn with its native message, one with its publication, one with two that say something else, a goal told three times, and the same words of nobody's."""
        self.doc('d-pub1-0', 'bridged')
        turn, native = (lambda n, text: self.row('reply', 'turns', n, text)), (lambda n, text, turn: self.row('reply', 'interaction_native_messages', n, text, local_turn=turn))
        self.doc('d-pub20-0', 'given')
        self.doc('d-pub21-0', 'a notice')
        publication = lambda n, text, turn, kind: self.row('reply', 'topic_publications', n, text, local_turn=turn, kind=kind)  # noqa: E731
        goal = lambda n, text, id: self.row('status', 'gateway_goals', f'{id}:{n}', text, goal=id)  # noqa: E731
        return dict([
            (turn('5', 'done\n'), 'd-moved-interaction_native_messages-a-reply'), (native('a', 'done', 5), 'd-moved-interaction_native_messages-a-reply'),
            (turn('9', 'given'), 'd-pub20-0'), (publication('20', 'given', 9, 'portable_general_exchange'), 'd-pub20-0'),
            (turn('10', 'a notice'), 'd-moved-turns-10-reply'), (publication('21', 'a notice', 10, 'notice'), 'd-pub21-0'), (native('b', 'bridged', 6), 'd-pub1-0'), (turn('6', 'bridged'), 'd-pub1-0'),
            (native('c', 'one', 7), 'd-moved-interaction_native_messages-c-reply'), (native('d', 'one', 7), 'd-moved-interaction_native_messages-d-reply'),
            (turn('7', 'one and two'), 'd-moved-turns-7-reply'), (turn('8', 'done'), 'd-moved-turns-8-reply'),
            *((goal(n, 'do it', 'g'), 'd-moved-gateway_goals-g:0-status') for n in range(3)), (goal(3, 'do it better', 'g'), 'd-moved-gateway_goals-g:3-status'),
            (goal(0, 'do it', 'h'), 'd-moved-gateway_goals-h:0-status'), (self.row('status', 'gateway_goals', 'g:cleared', goal='g'), None)])

    def test_rows_of_one_fact_have_one_document_and_the_same_words_alone_do_not(self):
        rows = self.facts()
        total = self.run_()['total']
        self.assertEqual(self.sown(), rows)
        self.holds()
        self.assertEqual((total['moved'], total['unlike']), (9, 2), 'the turn and the goal that say something else with the same key')
        self.assertEqual(sum(d['text'] == 'do it' for d in self.docs().values()), 2, 'one for each goal')
        before = self.all()
        self.assertEqual({k: v for k, v in self.run_()['total'].items() if v}, {'rows': len(rows), 'unlike': 2})
        self.assertEqual(self.all(), before)

    def test_without_the_key_they_would_be_written_twice(self):
        rows = self.facts()
        self.run_(program(("if row not in found and words in said:", "if False:")))
        self.assertEqual(sum(d['text'] == 'do it' for d in self.docs().values()), 4)
        self.assertNotEqual(self.sown(), rows)

    def test_without_the_words_they_would_be_lost(self):
        self.facts()
        self.run_(program(("if row not in found and words in said:\n                    put(row, 'fact', said[words])", "if row not in found:\n                    put(row, 'fact', next(iter(said.values())))")))
        self.assertNotIn('one and two', [d['text'] for d in self.docs().values()])

    def test_what_says_something_of_a_message_does_not_take_its_document(self):
        self.doc('o-tg5', 'by voice')
        status = self.row('status', 'interaction_voice_inputs', '5:committed', 'by voice')
        original = self.row('original', 'interaction_sources', 's', 'by voice', role='human', channel='telegram:1')
        self.run_()
        self.assertEqual(self.sown(), {status: 'o-moved-interaction_voice_inputs-5:committed-status', original: 'o-tg5'})

    def test_what_no_core_has_goes_in_as_something_of_the_past(self):
        self.doc('o-tg1', 'the last one', 99, return_address={'surface': 'telegram', 'conversation': TOPIC, 'message': '5'})
        self.insert('interaction_session_authors', input_id='b', doc=json.dumps({'kind': 'session_request', 'session': {'chat_id': 100, 'thread_id': 9}}))
        said, asked = self.row('reply', 'turns', '1', ' It is «done»\n'), self.row('original', 'conversation_inputs', 'a', 'please', role='human', channel='conversation')
        by, peer = self.row('original', 'interaction_sources', 'b', 'from a session', role='authored'), self.row('original', 'conversation_inputs', 'c', 'hi', role='peer')
        told = self.row('reply', 'audit_log', '9', 'a notice')
        self.run_()
        sown, docs, hour = self.sown(), self.docs(), lambda seq: program().ms(AT.format(seq))
        alone = {'kind': 'human', 'id': ME}
        self.assertEqual(docs[sown[said]], {
            'id': 'd-moved-turns-1-reply', 'conversation': TOPIC, 'turn': None, 'covers': [], 'destination': {'surface': 'telegram', 'conversation': TOPIC, 'message': None}, 'part': 0,
            'parts': 1, 'kind': 'answer', 'audience': alone, 'text': ' It is «done»\n', 'state': {'state': 'published', 'message': None, 'at': hour(said)}, 'created_at': hour(said)})
        self.assertEqual(docs[sown[told]]['kind'], 'notice')
        one = docs[sown[asked]]
        self.assertEqual((one['author'], one['surface'], one['receipts']['reception'], one['dedup']), (alone, 'web', hour(asked), 'moved:conversation_inputs:a'))
        self.assertEqual((one['phase'], one['obligation'], one['attempts']), ({'phase': 'answered'}, {'owner': TOPIC, 'state': {'state': 'released'}}, []))
        self.assertEqual(one['return_address'], {'surface': 'telegram', 'conversation': TOPIC, 'message': None}, 'the home of the conversation does not change')
        self.assertEqual([docs[sown[n]]['author']['name'] for n in (by, peer)], ['session_request from 100:9', 'heartbeat messages'])
        for id in set(docs) - {'o-tg1'}:
            self.assertRegex(id, r'[a-z]$', 'never taken for an id that the core numbered')
            known = fields('Original' if id.startswith('o') else 'Delivery')
            self.assertLessEqual(set(docs[id]), set(known))
            self.assertLessEqual({field for field, may_lack in known.items() if not may_lack}, set(docs[id]))

    # ---- what is not touched ---------------------------------------------

    def test_an_hour_is_written_only_where_there_was_none(self):
        self.doc('d-pub1-0', 'a')
        self.doc('d-pub2-0', 'b', 7)
        self.doc('d-pub3-0', 'c', state={'state': 'uncertain', 'since': 0})
        self.doc('o-web-1', 'd')
        self.doc('o-tg2', 'e', 8)
        self.doc('d-pub4-0', 'nobody names it')
        seq = [self.row('reply', 'topic_publications', str(n)) for n in (1, 2, 3)] + [self.row('original', 'conversation_inputs', k, t) for k, t in (('1', 'd'), ('2', 'e'))]
        self.assertEqual(self.run_()['total']['dated'], 3)
        docs, hour = self.docs(), [program().ms(AT.format(n)) for n in seq]
        self.assertEqual([(d['created_at'], d['state'].get('at')) for d in (docs[f'd-pub{n}-0'] for n in (1, 2, 3, 4))], [(hour[0], hour[0]), (7, 7), (hour[2], None), (0, 0)])
        self.assertEqual(docs['d-pub3-0']['state']['since'], 0, 'it names the attempt')
        self.assertEqual([docs[id]['receipts']['reception'] for id in ('o-web-1', 'o-tg2')], [hour[3], 8])

    def test_what_the_core_still_has_as_asked_stays_without_its_hour(self):
        answered = {'state': {'state': 'answered', 'turn': 't'}}
        for id, more in (('o-web-1', {}), ('o-web-2', {}), ('o-web-3', {'obligation': {'state': {'state': 'released'}}}), ('o-web-4', {'phase': {'phase': 'resolved'}}),
                         ('o-web-5', {'phase': {'phase': 'interrupted'}, 'obligation': {'state': {'state': 'released'}}}), ('o-web-6', {'author': {'kind': 'module', 'name': 'x'}})):
            self.doc(id, id, **{'obligation': answered, **more})
        self.doc('d-e0000000001', 'done', 5, kind='answer', covers=['o-web-2'])
        self.doc('d-e0000000002', 'wait', 5, kind='notice', covers=['o-web-1'])
        for n in range(1, 7):
            self.row('original', 'conversation_inputs', str(n), f'o-web-{n}', role='human')
        lost = self.row('original', 'conversation_inputs', '7', 'of no core', role='human')
        total = self.run_()['total']
        self.assertEqual((total['dated'], total['asked'], total['moved']), (4, 2, 1))
        docs = self.docs()
        self.assertEqual([id for id in docs if id.startswith('o') and not docs[id]['receipts']['reception']], ['o-web-1', 'o-web-5'])
        self.assertFalse(program().still_asked(docs[self.sown()[lost]]))
        self.assertEqual(self.run_()['total']['asked'], 2)

    def test_what_the_index_does_not_have_is_kept_as_text(self):
        files = [{'name': 'a.png', 'sha256': 'f' * 64}]
        self.insert('sessions', id=9, chat_id=-7, thread_id=99, cwd='', sandbox_mode='', approval_policy='', search_mode='', add_dirs_json='', creator_user_id=ME, created_at='',
                    updated_at='')
        self.doc('o-tg5', 'kept', dedup='tg:5')
        self.sent('k', update=5)
        rows = [self.row('original', 'interaction_sources', 's', 'ask «it»\nnow', at=TEXT, role='human', files=files), self.row('reply', 'turns', '1', 'words', at=TEXT),
                self.row('status', 'turns', '1:completed', at=TEXT), self.row('original', 'interaction_sources', 'p', 'by a session', at=TEXT, role='authored')]
        self.row('original', 'interaction_sources', 'k', 'kept', at=None, role='human')
        self.row('original', 'interaction_sources', 'e', ' ', at=None, role='human')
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
            (rows[3], program().UNKNOWN, 'original', 'by a session', [])])
        self.assertEqual(rest[0]['time'], AT.format(rows[0]))
        self.assertEqual([[x.get('seq') for x in lines[name]] for name in ('no-conversation.jsonl', 'session-12.jsonl')], [[None, alone], [None, gone]], 'with the words of another is not in a core')
        self.assertEqual(sorted(lines), ['-7_3.jsonl', 'no-conversation.jsonl', 'session-12.jsonl'])
        total = said['total']
        self.assertEqual((total['rows'] + total['as text'] + total['of no conversation, in a core or with no words'], total['waits']), (held, 0), 'each row is somewhere')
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

    def test_a_file_that_does_not_have_what_was_written_ends_it(self):
        self.row('reply', 'turns', '1', 'words', at=TEXT)
        with self.assertRaisesRegex(SystemExit, '-7_3: its file does not have the 1 rows'):
            self.run_(program(("{'seq': row.seq, 'time'", "{'seq': row.seq + 1, 'time'")))

    def test_what_was_sent_over_matrix_gets_the_document_that_the_core_would_make(self):
        mine, sent, two = f'{ME}/{TOPIC}/matrix:', 'a' * 64, 'b' * 64
        self.doc(f'm-{two}', 'the tide', 7)
        self.doc('d-pub1-0', 'the tide')
        rows = [self.row('reply', 'core_deliveries', mine + one, 'the tide', kind='notice', sent='matrix') for one in (sent, two)]
        self.made()
        with self.db(self.index) as db:  # as an entry wrote it when no core had them
            db.execute("INSERT INTO stream(seq, kind, source, key, at, shown, links) VALUES(?, 'reply', 'core_deliveries', ?, ?, ?, ?)",
                       (rows[0], mine + sent, AT.format(rows[0]), TOPIC, json.dumps({'kind': 'notice', 'sent': 'matrix'})))
        self.assertEqual(self.run_()['total']['differs'], 0)
        self.assertEqual(self.sown(), {rows[0]: f'm-{sent}', rows[1]: f'm-{two}'}, 'by its name, and not by its words')
        hour = program().ms(AT.format(rows[0]))
        its = self.docs()[f'm-{sent}']
        self.assertEqual((its['state'], its['created_at'], its['text']), ({'state': 'published', 'message': None, 'at': hour}, hour, 'the tide'))
        # Its fields are those of the one place where the core makes it, but for those that it leaves out.
        made = re.search(r'pub fn sent_over_matrix\(.*?put_delivery\(Delivery \{\n(.*?)\n            \}\);', (REPO / 'crates/daimon-core/src/engine/control.rs').read_text(), re.S)[1]
        self.assertEqual(set(its), set(re.findall(r'(?m)^                (\w+)[:,]', re.sub(r'(?m)^.*: None,$', lambda m: m[0] if 'turn' in m[0] else '', made))))
        before = self.all()
        self.run_()
        self.assertEqual(self.all(), before)

    def test_what_was_sent_in_parts_is_counted_against_its_publication_and_as_it_is_read(self):
        sent = {1: ('one two', ['one', ' two']), 2: ('Handoff from #A: b\n\ndo this', ['Encargo de #A: b: do', ' this']), 3: ('Handoff from #A\n\ndo this', ['Request from #A: do', ' this']),
                4: ('Handoff from #A\n\ndo this', ['Encargo de #B: do', ' this']), 5: ('one two', ['one', 'two']), 6: ('of one', ['another'])}
        for id, (body, parts) in sent.items():
            self.insert('topic_publications', **{**self.needs('topic_publications'), 'id': id, 'local_turn': 1, 'session_id': 1, 'human_id': ME, 'kind': 'k', 'source': str(id), 'body': body})
            for n, text in enumerate(parts):
                self.insert('topic_publication_parts', publication=id, part=n, body=text, phase='sent')
        for n, text in enumerate(('a', 'b')):
            self.insert('interaction_delivery_parts', delivery_id='x-1', part=n, text=text)
        for id, text, parts in (('d-pub1-0', 'one', 2), ('d-pub1-1', ' two', 2), ('d-pub2-0', 'Encargo de #A: b: do', 1), ('d-pub2-1', ' this', 1), ('d-pub3-1', ' this', 2), ('d-int-x-1-0', 'a', 2),
                                ('d-int-x-1-1', 'b', 2), ('d-pub6-0', 'another', 1)):
            self.doc(id, text, parts=parts)
        self.row('status', 'turns', '1:completed')
        said = self.run_(action='plan')
        self.assertEqual(said['parts'], {'sent in parts': 5, 'their publication': 1, 'but for the heading': 2, 'neither': 2,
                                         'in the cores': {'as sent': 2, 'otherwise': 2}}, 'one that does not say its parts is read cut, and so is one with no first')
        self.assertNotIn('do this', json.dumps(said))

    def elsewhere(self, module):
        """A row that names the core of a conversation that has none, where the documents of its own have that name too."""
        batch = {'schema': 'daimon.heartbeat-batch/v1', 'offers': [{'key': 'matrix-inbox:m1'}]}
        self.doc('o-e0000000001', f'Heading\n\n{json.dumps(batch, indent=1)}\n', 5, author={'kind': 'module', 'name': 'heartbeat messages'})
        self.row('original', 'core_originals', f'{ME}/{TEXT}/matrix:m1', 'hi', role='peer')
        self.row('reply', 'turns', '1', 'words')
        said = self.run_(module, action='plan')
        self.assertEqual((said['total']['no store'], said['no store']), (0, {}))
        said = self.run_(module)
        self.assertEqual((said['total']['no store'], said['total']['waits'], said['texts']), (0, 1, {TOPIC: [1, 'written']}))
        self.assertEqual(self.sown('core'), {12: TOPIC})

    def test_no_row_names_a_store_that_is_not_there(self):
        self.elsewhere(program())
        # One that somebody else wrote is counted and stays.
        with self.db(self.index) as db:
            db.execute("INSERT INTO stream(seq, kind, source, key, at, shown, core, doc, id, links) VALUES(50, 'reply', 'x', 'k', '', ?, ?, 'delivery', 'd-1', '{}')", (TEXT, TEXT))
        for action in ('plan', 'apply'):
            self.assertEqual(self.run_(action=action)['no store'], {'x reply': 1})
        self.assertEqual(self.sown('core')[50], TEXT)
        self.core(TOPIC).rename(self.at / 'away')
        said = self.run_(action='plan')
        self.assertEqual(said['no store'], {'x reply': 1, 'turns reply': 1}, 'also where the store that it had is gone')

    def test_a_row_that_names_another_core_would_name_a_store_that_is_not_there(self):
        with self.assertRaises(AssertionError):
            self.elsewhere(program(('if core != key:', 'if False:')))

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
        before, files = self.all(), sorted(p.name for p in self.at.iterdir())
        plan = self.run_(action='plan')
        self.assertEqual((self.all(), sorted(p.name for p in self.at.iterdir())), (before, files))
        done = self.run_()
        self.assertEqual((plan['total'], plan['sources']), (done['total'], done['sources']))
        self.assertNotIn('done', json.dumps(plan))

    def test_a_second_run_changes_nothing(self):
        self.many()
        self.run_()
        before = self.all()
        said = self.run_()
        self.assertEqual(self.all(), before)
        self.assertEqual([said['total'][k] for k in ('waits', 'moved', 'dated', 'differs')], [0, 0, 0, 0])

    def killed_and_again(self, where, *changes):
        self.many()
        self.killed(where, program(*changes))
        self.holds()
        self.run_(program(*changes))
        self.holds()
        ended = self.all()
        self.assertEqual({id for id in {**ended[1], **ended[2]} if '-moved-' in id}, {id for id in self.sown().values() if id and '-moved-' in id}, 'moved twice')
        self.setUp()
        self.many()
        self.run_()
        self.assertEqual(ended, self.all(), 'as if nobody had killed it')

    def test_one_killed_between_the_core_and_the_index_goes_on(self):
        self.killed_and_again('sow')

    def test_one_killed_before_the_index_knows_the_conversations_goes_on(self):
        self.killed_and_again('tell')

    def test_one_killed_as_it_reads_a_file_that_it_wrote_goes_on(self):
        self.killed_and_again('numbers')

    def test_one_killed_before_a_file_is_whole_goes_on(self):
        self.killed_and_again('text')

    def test_one_killed_before_the_core_was_written_goes_on(self):
        self.killed_and_again('put')

    def test_with_the_index_first_a_kill_would_leave_a_row_with_no_document(self):
        with self.assertRaisesRegex(AssertionError, 'a row with no document'):
            self.killed_and_again('put', ('self.put(db, new, dated)', "self.sow(key, [(row, place) for row, (how, place) in found.items()]); self.put(db, new, dated)"))

    def test_with_other_ids_each_time_a_kill_would_move_the_words_twice(self):
        with self.assertRaisesRegex(AssertionError, 'moved twice'):
            self.killed_and_again('sow', ("-{row.key}-{row.kind}'", "-{row.key}-{__import__('uuid').uuid4()}-{row.kind}'"))

    def test_what_an_entry_wrote_stays_and_what_differs_is_counted(self):
        for n in (1, 2, 3):
            self.doc(f'd-e000000000{n}', 'same', n)
        rows = [self.row('reply', 'core_deliveries', f'{ME}/{TOPIC}/d-e000000000{n}', 'same') for n in (1, 2, 3)]
        taken = self.row('status', 'turns', '1:completed')
        self.made()
        with self.db(self.index) as db:
            db.execute("UPDATE being SET epoch = 'its'")
            for seq, n, links in ((rows[0], 1, '{}'), (rows[1], 2, '{"other": 1}')):
                db.execute("INSERT INTO stream(seq, kind, source, key, at, shown, core, doc, id, links) VALUES(?, 'reply', 'core_deliveries', ?, ?, ?, ?, 'delivery', ?, ?)",
                           (seq, f'{ME}/{TOPIC}/d-e000000000{n}', AT.format(seq), TOPIC, TOPIC, f'd-e000000000{n}', links))
            db.execute("INSERT INTO stream(seq, kind, source, key, at, links) VALUES(?, 'status', 'another', 'k', '', '{}')", (taken,))
        before = self.sown('source', 'links', 'moved')
        self.assertEqual(self.run_()['total']['differs'], 2)
        self.assertEqual(self.sown('source', 'links', 'moved'), {**before, rows[2]: ('core_deliveries', '{}', 1)})
        with self.db(self.index) as db:
            self.assertEqual(db.execute('SELECT epoch FROM being').fetchall(), [('its',)])

    def test_words_that_an_entry_placed_are_not_given_to_another_row(self):
        self.doc('d-pub1-0', 'same')
        first, second = self.row('reply', 'turns', '1', 'same'), self.row('reply', 'turns', '2', 'same')
        self.made()
        with self.db(self.index) as db:
            db.execute("UPDATE being SET epoch = 'its'")
            db.execute("INSERT INTO stream(seq, kind, source, key, at, shown, core, doc, id, links) VALUES(?, 'reply', 'turns', '2', ?, ?, ?, 'delivery', 'd-pub1-0', '{}')",
                       (second, AT.format(second), TOPIC, TOPIC))
        self.run_()
        self.assertEqual(self.sown(), {first: 'd-moved-turns-1-reply', second: 'd-pub1-0'})

    def test_a_core_that_is_not_closed_is_left_for_another_run(self):
        self.many()
        before = self.docs()
        there = sorted(seq for seq, id in self.planned().items() if not id or not re.search('-moved-|^m-', id))
        said = self.run_(down=['daimon-t9'])
        self.assertEqual(said['troubles'], [f'{TOPIC}: not written, its entry is up',
                                            f'{TOPIC}: the index does not know it, and its entry is up: its entry tells it as it starts on this release'])
        self.assertEqual((self.docs(), [seq for seq, at in self.sown('shown').items() if at == TOPIC]), (before, there), 'only what is in the core already')
        self.assertEqual(len(self.docs(OTHER)), 1)
        for lock in ('daimon-t8/switch.lock', 'flag.sqlite.writer-100_8.lock'):
            with open(self.at / lock, 'a') as held:
                fcntl.flock(held, fcntl.LOCK_EX)
                self.assertEqual(self.run_()['troubles'][0], f'{TOPIC}: not written, another has its lock')
        self.assertEqual(self.docs(), before)
        self.assertEqual(self.run_()['troubles'], [])
        self.assertEqual(self.sown(), self.planned())
        self.holds()

    def planned(self):
        module = program()
        seed = module.Seed(self.old, self.at)
        seed.read()
        with module.Memory.reads(self.core(TOPIC)) as db:
            docs = module.Docs(db)
        other = {row.seq: 'd-moved-turns-9-reply' for row in seed.rows(OTHER)}
        return {**{row.seq: place and place.id for row, (_, place) in seed.places(TOPIC, seed.rows(TOPIC), docs, {}).items()}, **other}

    def test_it_runs_alone(self):
        self.row('status', 'turns', '1:completed')
        done = subprocess.run([sys.executable, '-B', HERE / 'seed_being_index.py', 'plan', self.old, '--state', self.at], capture_output=True, text=True)
        self.assertEqual((done.returncode, json.loads(done.stdout)['total']['rows']), (0, 1), done.stderr)


if __name__ == '__main__':
    unittest.main()
