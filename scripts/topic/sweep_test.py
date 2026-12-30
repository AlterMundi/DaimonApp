"""sweep.py without a host: which old commission may be closed and which holds its Topic, how each Topic ends, and which failure stops a class.
The sweep itself is tests/core_journeys/j_topic_moves.py, from V46 on."""
import contextlib
import json
import pathlib
import sqlite3
import tempfile
import types
import unittest

import move_topic
import sweep

KEY, ASKER = '100:60', '100:7'
OLD = '''CREATE TABLE sessions(chat_id, thread_id, session_title);
CREATE TABLE turns(id, status);
CREATE TABLE interaction_session_requests(id, caller_chat, caller_topic, target_instruction, phase, doc);
CREATE TABLE interaction_instructions(id, input_id, doc);
CREATE TABLE interaction_sources(id, channel, event_id, created_at);
CREATE TABLE interaction_deliveries(request_id, doc);'''
FLAG = '''CREATE TABLE obligations(id, requester, executor, created_at, content, instruction, author, state);
CREATE TABLE obligation_events(event_id, obligation, kind, body, receipt, emitted_at);
CREATE TABLE conversations(id, name);
CREATE TABLE meta(key, value);'''


class Case(unittest.TestCase):
    def setUp(self):
        d = tempfile.TemporaryDirectory()
        self.addCleanup(d.cleanup)
        self.at = pathlib.Path(d.name)
        self.old, self.flag, self.core = self.at / 'old.sqlite', self.at / 'flag.sqlite', self.at / 'daimon-t7/core/core.sqlite'
        self.core.parent.mkdir(parents=True)
        for path, text in ((self.old, OLD), (self.flag, FLAG), (self.core, 'CREATE TABLE docs(kind, id, body);')):
            with contextlib.closing(sqlite3.connect(path)) as db:
                db.executescript(text)
        self.owner, self.woken, self.verdicts, self.moved = {'engine': 'old'}, [], {}, []
        case = self

        class Host:
            conf, troubles = {'old_store': case.old, 'ports': [1, 9]}, []
            flag = (None, case.flag)
            read = staticmethod(lambda path, text, *args: case.rows(path, text, *args))
            entries = staticmethod(lambda: {})
            pairs = staticmethod(lambda: 4)
            wake = staticmethod(lambda *a: case.woken.append(a))

            @staticmethod
            def flagged(what, *args):
                assert what in ('owner', 'classes'), what
                return case.owner if what == 'owner' else []
        tools = types.SimpleNamespace(STATE=self.at, private=lambda p, text: (p.parent.mkdir(parents=True, exist_ok=True), p.write_text(text)))
        moves = types.SimpleNamespace(chat='100', conf={'allow': [], 'stay': []}, known={'repairs': '100:8'}, named={'100:1'}, off=True, held={}, classes=[], verdict=lambda k: case.verdicts.get(k, {}),
                                      fresh=lambda k, v: bool(v) and not v.get('stale'), plain=move_topic.Moves.plain, topics=lambda: [(k, k) for k in case.verdicts], records=lambda: case.moved, last=lambda k: {})
        self.s = sweep.Sweep(Host, tools, moves)
        self.s.kept['started'] = 1000

    def rows(self, path, text, *args):
        with contextlib.closing(sqlite3.connect(path)) as db, db:
            return db.execute(text, args).fetchall()

    def asked(self, id, by=ASKER, author=None, at=5, **doc):
        """One that both stores have, never started unless `doc` says more."""
        self.rows(self.flag, "INSERT INTO obligations VALUES(?, ?, ?, ?, ?, ?, ?, 'open')", id, by, KEY, at, json.dumps({'text': f'do {id}'}), f'i-{id}', json.dumps(author or {'kind': 'session_request'}))
        caller = by.split(':') if by.startswith('100:') else ['100', '7']
        self.rows(self.old, "INSERT INTO interaction_session_requests VALUES(?, ?, ?, ?, 'requested', '{}')", id, *map(int, caller), f'i-{id}')
        self.rows(self.old, 'INSERT INTO interaction_instructions VALUES(?, ?, ?)', f'i-{id}', f's-{id}',
                  json.dumps({'text': f'do {id}', 'phase': 'retained_unsent', 'target': {'chat_id': 100, 'thread_id': 60}, **doc}))

    def judged(self):
        return {one['id']: one['as'] or one['holds'] for one in self.s.commissions(KEY)}


class Judge(Case):
    def test_one_of_our_own_that_nobody_finished_is_not_done(self):
        self.asked('never')
        self.asked('cut', local_turn=3, phase='accepted')
        self.rows(self.old, "INSERT INTO turns VALUES(3, 'failed')")
        self.assertEqual(self.judged(), {'never': 'undone', 'cut': 'undone'})
        self.assertEqual({one['id']: one['started'] for one in self.s.commissions(KEY)}, {'never': False, 'cut': True})

    def test_one_of_another_being_is_never_closed(self):
        for id, how in (('matrix', {'by': 'matrix:somebody'}), ('other_human', {'by': '200:7'}), ('module', {'author': {'kind': 'module'}})):
            self.asked(id, **how)
        self.assertEqual(self.judged(), dict.fromkeys(('matrix', 'other_human', 'module'), 'another being asked it'))

    def test_what_is_not_known_authorizes_nothing(self):
        self.asked('untold')
        self.rows(self.flag, "INSERT INTO obligation_events VALUES('e', 'untold', 'progress', '{}', NULL, 1)")
        self.asked('runs', local_turn=4, phase='accepted')
        self.rows(self.old, "INSERT INTO turns VALUES(4, 'running')")
        self.asked('unreceived')
        self.rows(self.old, 'INSERT INTO interaction_deliveries VALUES(?, ?)', 'i-unreceived', json.dumps({'completed': True}))
        self.rows(self.flag, "INSERT INTO obligations VALUES('ledger_only', ?, ?, 5, '{}', NULL, '{\"kind\": \"session_request\"}', 'open')", ASKER, KEY)
        got = self.judged()
        self.assertEqual({k for k, v in got.items() if v in ('done', 'undone')}, set(), got)
        self.assertEqual(len(got), 4)

    def test_done_is_done_only_when_its_asker_has_it(self):
        self.asked('a')
        self.rows(self.old, 'INSERT INTO interaction_deliveries VALUES(?, ?)', 'i-a', json.dumps({'completed': True}))
        self.rows(self.old, "INSERT INTO interaction_sources VALUES('s', 'local-session-result', 'a', '2026-01-01T00:00:00Z')")
        self.assertEqual(self.judged(), {'a': 'done'})

    def test_one_whose_asker_waits_in_the_new_core_holds(self):
        self.asked('a', author={'kind': 'session_request', 'consultation': 'c1'})
        self.assertEqual(self.judged(), {'a': 'undone'}, 'its asker is in the old engine')
        self.owner = {'engine': 'new'}
        self.assertNotIn(self.judged()['a'], ('done', 'undone'), 'its core cannot be asked')
        self.s.host.entries = lambda: {ASKER: self.core.parent.parent}
        self.assertEqual(self.judged(), {'a': 'undone'})
        self.rows(self.core, "INSERT INTO docs VALUES('consultation', 'c1', ?)", json.dumps({'state': {'state': 'open'}}))
        self.assertNotIn(self.judged()['a'], ('done', 'undone'))

    def test_what_was_asked_after_the_sweep_began_is_not_of_before(self):
        self.asked('today', at=1000)
        self.assertEqual(self.judged(), {})


class How(Case):
    def test_each_ends_with_a_reason_of_a_closed_list(self):
        self.asked('matrix', by='matrix:somebody')
        self.s.moves.conf.update(text={'100:61': 'a decision', '100:2': 'the general, said by name'}, only=[KEY, *(f'100:{t}' for t in (1, 2, 3, 61, 62, 63, 64, 65, 66, 67))])
        self.s.moves.named |= {'100:2', '100:3'}
        self.s.moves.conf['allow'] = ['100:3']
        self.s.kept.update(halted={'broken': {'why': 'x'}}, refused={'100:65': {'at': 0, 'why': 'a move goes on'}}, waits=['100:67'])
        self.verdicts = {'100:62': {'moves': False, 'why': 'its history cannot be handed over whole: 3 pages'}, '100:63': {'moves': True, 'class': 'broken'}, '100:64': {'moves': True, 'class': 'fine'}, '100:65': {'moves': True, 'class': 'fine'}}
        for key, want in ((KEY, ('not_yet', 'commission')), ('100:1', ('not_yet', 'by_word')), ('100:2', ('text', 'by_word')), ('100:3', ('not_yet', 'by_its_step')), ('100:61', ('text', 'by_word')), ('100:62', ('text', 'history')),
                          ('100:63', ('not_yet', 'class')), ('100:64', ('not_yet', 'turn')), ('100:65', ('not_yet', 'failed')), ('100:66', ('not_yet', 'measure')), ('100:67', ('not_yet', 'opens')), ('100:68', ('not_yet', 'only'))):
            got = self.s.how(key)
            self.assertEqual(got[:2], want, key)
            self.assertIn(got[1], sweep.TEXT if got[0] == 'text' else sweep.WAITS)

    def test_it_is_not_over_while_something_of_before_is_open(self):
        self.s.looks = lambda: None
        self.verdicts = {KEY: {'moves': False, 'why': 'its history cannot be handed over whole'}}
        self.assertTrue(self.s.status()['over'])
        self.asked('a')
        status = self.s.status()
        self.assertEqual((status['text'], status['old_commissions']['open'], status['over']), ({'history': 1}, 1, False))

    def test_with_no_ports_for_all_and_twenty_more_it_does_not_start(self):
        self.verdicts = {'100:64': {'moves': True}}
        self.s.looks = lambda: None
        self.assertIn('4 pairs of ports are free, and it takes 1 and 20 more', self.s.start())
        self.assertFalse(self.s.kept['on'])
        self.s.host.pairs = lambda: 21
        self.assertIsNone(self.s.start())
        self.assertTrue(self.s.kept['on'])


class Failed(Case):
    def record(self, **more):
        return {'id': 'm1', 'by': 'sweep', 'state': 'aborted', 'conversation': KEY, 'class': 'c', 'why': 'broken', 'tries': 1, **more}

    def test_a_failure_stops_its_class_and_wakes_somebody_once(self):
        self.moved = [self.record()]
        self.s.failed()
        self.s.failed()
        self.assertEqual((list(self.s.kept['halted']), len(self.woken)), (['c'], 1))

    def test_no_room_a_stop_and_a_first_cut_are_not_failures(self):
        for more in ({'passes': True}, {'why': 'human stop'}, {'why': 'cut'}, {'state': 'moved', 'up': True}, {'state': 'moved', 'why': None}, {'by': 'message'}):
            self.moved = [self.record(id=str(more), **more)]
            self.s.failed()
            self.assertEqual((self.s.kept['halted'], self.woken), ({}, []), more)
        for more in ({'why': 'cut', 'tries': 2}, {'state': 'moved', 'up': False}):
            self.s.kept['halted'] = {}
            self.moved = [self.record(id=str(more), **more)]
            self.s.failed()
            self.assertEqual(list(self.s.kept['halted']), ['c'], more)


if __name__ == '__main__':
    unittest.main()
