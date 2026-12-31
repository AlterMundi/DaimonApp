"""sweep.py without a host: which old commission may be closed and which holds its Topic, how each Topic ends, and which failure stops a class.
The sweep itself is tests/core_journeys/j_topic_moves.py, from V46 on."""
import contextlib
import json
import pathlib
import sqlite3
import tempfile
import types
import unittest
import unittest.mock

import move_topic
import sweep

KEY, ASKER = '100:60', '100:7'
OLD = '''CREATE TABLE sessions(chat_id, thread_id, session_title);
CREATE TABLE turns(id, status);
CREATE TABLE interaction_session_requests(id, caller_chat, caller_topic, target_instruction, phase, doc, human_id);
CREATE TABLE bot_state(key, value);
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
        self.told, self.kit = False, True
        self.room, self.free, self.refuses, self.cut, self.did = None, 4, None, None, []  # what the ledger refuses to close, and after which write this dies
        case = self

        class Host:
            conf, troubles = {'old_store': case.old, 'ports': [1, 9]}, []
            flag = (None, case.flag)
            read = staticmethod(lambda path, text, *args: case.rows(path, text, *args))
            entries = staticmethod(lambda: {})
            pairs = staticmethod(lambda: iter([("1", "2")] * case.free))
            full = staticmethod(lambda: case.room)
            rests = staticmethod(lambda at, record: False)
            wake = staticmethod(lambda *a: case.woken.append(a))

            @staticmethod
            def flagged(what, *args):
                case.did.append(what)
                if what == 'close-old':
                    return case.close_old(*args)
                if what == 'held':
                    return {'off': True, 'held': []}
                assert what in ('owner', 'classes', 'begin-asleep'), what
                return case.owner if what == 'owner' else []
        tools = types.SimpleNamespace(STATE=self.at, run=None, private=lambda p, text: (p.parent.mkdir(parents=True, exist_ok=True), p.write_text(text)))
        moves = types.SimpleNamespace(chat='100', human=7, conf={'allow': [], 'stay': []}, known={'repairs': '100:8'}, named={'100:1'}, off=True, held={}, classes=[], verdict=lambda k: case.verdicts.get(k, {}),
                                      fresh=lambda k, v: bool(v) and not v.get('stale'), plain=move_topic.Moves.plain, topics=lambda: [(k, k) for k in case.verdicts], records=lambda: case.moved, last=lambda k: {}, as_text=lambda k: move_topic.Moves.as_text(moves, k), goes_on_in={}, opening=lambda r: 'closed', tick=lambda: True, goal_told=lambda r: case.told, memory=types.SimpleNamespace(reads_asleep=lambda run: case.kit))
        self.s = sweep.Sweep(Host, tools, moves)
        self.s.kept['started'] = 1000

    def rows(self, path, text, *args):
        with contextlib.closing(sqlite3.connect(path)) as db, db:
            return db.execute(text, args).fetchall()

    def asked(self, id, by=ASKER, author=None, at=5, **doc):
        """One that both stores have, never started unless `doc` says more."""
        self.rows(self.flag, "INSERT INTO obligations VALUES(?, ?, ?, ?, ?, ?, ?, 'open')", id, by, KEY, at, json.dumps({'text': f'do {id}'}), f'i-{id}', json.dumps(author or {'kind': 'session_request'}))
        caller = by.split(':') if by.startswith('100:') else ['100', '7']
        self.rows(self.old, "INSERT INTO interaction_session_requests VALUES(?, ?, ?, ?, 'requested', '{}', 7)", id, *map(int, caller), f'i-{id}')
        self.rows(self.old, 'INSERT INTO interaction_instructions VALUES(?, ?, ?)', f'i-{id}', f's-{id}',
                  json.dumps({'text': f'do {id}', 'phase': 'retained_unsent', 'target': {'chat_id': 100, 'thread_id': 60}, **doc}))

    def close_old(self, key, id, before, text=None):
        """The ledger's side of it (FlagStore::close_old, which tests/asleep.rs of its crate proves)."""
        if id == self.refuses:
            return {'held': 'it does not sleep any more'}
        if self.rows(self.flag, "SELECT 1 FROM obligations WHERE id = ? AND state = 'open'", id):
            self.rows(self.flag, "UPDATE obligations SET state = 'returned' WHERE id = ?", id)
            if text:
                self.rows(self.flag, "INSERT INTO obligation_events VALUES(? || ':swept', ?, 'completed', '{}', 'swept', 1)", id, id)
        if self.cut == 'between':
            raise KeyboardInterrupt
        return {'held': None}

    def state(self, id):
        return self.rows(self.flag, 'SELECT state FROM obligations WHERE id = ?', id)[0][0], self.rows(self.old, 'SELECT phase FROM interaction_session_requests WHERE id = ?', id)[0][0]

    def said(self):
        """What the counts, the seed and the report say was closed."""
        self.s.looks = lambda: None
        old = self.s.status()['old_commissions']
        return old['not_done'] + old['done_before'], old['open'], 'do a' in self.s.seeds(KEY, self.at), 'do a' in self.s.report().read_text().split('## Old commissions')[1].split('## Asked')[0]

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

    def test_a_reminder_is_of_the_commission_that_it_is_about(self):
        self.s.host.entries = lambda: {ASKER: self.core.parent.parent}
        self.rows(self.core, "INSERT INTO docs VALUES('consultation', 'c1', ?)", json.dumps({'state': {'state': 'open'}}))
        for id, number in (('a', 'c1'), ('b', 'c1~1'), ('c', 'c1~2')):
            self.asked(id, author={'kind': 'session_request', 'consultation': number})
        self.assertEqual(set(self.judged().values()), {'whoever asked still waits for it in the new core'})
        self.verdicts = {KEY: {}}
        self.assertEqual(self.s.count([(KEY, '', 'not_yet')]), 1, 'one commission, with two reminders')
        # Only the reminder is left, and its asker still waits: closed here, that core would ask again.
        self.rows(self.flag, "UPDATE obligations SET state = 'returned' WHERE id IN ('a', 'c')")
        self.rows(self.old, "UPDATE interaction_session_requests SET phase = 'returned' WHERE id IN ('a', 'c')")
        self.assertEqual(self.s.settle(KEY), 'whoever asked still waits for it in the new core')
        self.assertEqual(self.state('b'), ('open', 'requested'))
        # Its asker does not wait any more: both stores have it closed, and nothing is left of it.
        self.rows(self.core, "UPDATE docs SET body = ?", json.dumps({'state': {'state': 'expired'}}))
        self.assertIsNone(self.s.settle(KEY))
        self.assertEqual((self.state('b'), self.said()[:2]), (('returned', 'returned'), (1, 0)))

    def test_what_was_done_is_not_declined_for_its_reminder(self):
        for id, number in (('a', 'c1'), ('b', 'c1~1'), ('other', 'c11')):
            self.asked(id, author={'kind': 'session_request', 'consultation': number})
        self.rows(self.flag, "INSERT INTO obligation_events VALUES('e', 'a', 'completed', '{}', 'o-1', 1)")
        self.assertEqual(self.judged(), {'a': 'done', 'b': 'done', 'other': 'undone'})

    def test_one_that_the_new_core_completed_is_never_a_decline(self):
        """The old engine still has it as requested, and whoever asked received the word of the new core: the two stores as they are after that."""
        self.asked('a')
        self.rows(self.flag, "UPDATE obligations SET state = 'returned'")
        self.rows(self.flag, "INSERT INTO obligation_events VALUES('e', 'a', 'completed', '{}', 'o-1', 1)")
        self.assertEqual(self.judged(), {'a': 'done'})
        self.assertIsNone(self.s.settle(KEY))
        self.assertEqual(self.rows(self.flag, 'SELECT receipt FROM obligation_events'), [('o-1',)], 'no other word on it')
        self.assertEqual((self.state('a'), self.s.count([(KEY, '', 'not_yet')])), (('returned', 'returned'), 0))
        self.asked('unread')
        self.rows(self.flag, "UPDATE obligations SET state = 'returned' WHERE id = 'unread'")
        self.rows(self.flag, "INSERT INTO obligation_events VALUES('u', 'unread', 'completed', '{}', NULL, 1)")
        self.assertNotIn(self.judged()['unread'], ('done', 'undone'))

    def test_what_was_asked_after_the_sweep_began_is_not_of_before(self):
        self.asked('today', at=1000)
        self.assertEqual(self.judged(), {})


class How(Case):
    def test_each_ends_with_a_reason_of_a_closed_list(self):
        self.asked('matrix', by='matrix:somebody')
        self.s.moves.conf.update(text={'100:61': 'a decision', '100:2': 'the general, said by name'}, only=[KEY, *(f'100:{t}' for t in (1, 2, 3, 61, 62, 63, 64, 65, 66, 67))])
        self.s.moves.named |= {'100:2', '100:3'}
        self.s.moves.conf['allow'] = ['100:3']
        self.s.moves.goes_on_in['100:69'] = '100:70'
        self.s.kept.update(halted={'broken': {'why': 'x'}}, refused={'100:65': {'at': 0, 'why': 'a move goes on'}}, waits=['100:67'])
        self.verdicts = {'100:62': {'moves': False, 'why': 'its history cannot be handed over whole: 3 pages'}, '100:63': {'moves': True, 'class': 'broken'}, '100:64': {'moves': True, 'class': 'fine'}, '100:65': {'moves': True, 'class': 'fine'}}
        for key, want in ((KEY, ('not_yet', 'commission')), ('100:1', ('not_yet', 'by_word')), ('100:2', ('text', 'by_word')), ('100:3', ('not_yet', 'by_its_step')), ('100:61', ('text', 'by_word')), ('100:62', ('text', 'history')),
                          ('100:63', ('not_yet', 'class')), ('100:64', ('not_yet', 'turn')), ('100:65', ('not_yet', 'failed')), ('100:66', ('not_yet', 'measure')), ('100:67', ('not_yet', 'opens')), ('100:68', ('not_yet', 'only')), ('100:69', ('text', 'goes_on'))):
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

    def test_one_half_way_is_not_done_until_its_move_ends(self):
        """Cut before the flip or after it: whoever has it by then, it is counted once, and its goal is told."""
        self.s.looks = lambda: None
        r = {'id': 'hv', 'by': 'sweep', 'conversation': '100:7', 'name': 'Garden', 'state': 'moving', 'scenario': None, 'class': 'a', 'cleared': True, 'began': 5000, 'steps': [],
             'goals': [{'status': 'active', 'objective': 'Plant every tree'}]}
        self.s.moves.last, self.s.moves.moment, self.moved[:] = lambda k: r, lambda r: 5, [r]
        for self.verdicts in ({'100:7': {'moves': True, 'class': 'a'}}, {}):  # still of the old engine, and flipped
            status, words = self.s.status(), self.s.report().read_text()
            self.assertEqual((status.get('not_yet'), status.get('asleep'), status['over']), ({'moves': 1}, None, False))
            self.assertIn('## Not done yet (1)', words)
            self.assertIn('### #Garden (100:7): its move is half way\n\nA goal that was taken off (active), not told yet:\n\nPlant every tree', words)
        r.update(state='moved', scenario='asleep')  # the next tick ended it
        status, words = self.s.status(), self.s.report().read_text()
        self.assertEqual((status.get('not_yet'), status.get('asleep'), status['over']), (None, {'asleep': 1}, True))
        self.assertEqual((words.count('Plant every tree'), 'half way' in words), (1, False))
        self.assertIn('(active), not told yet:', words)
        r['earlier'] = {'goals': [{'whose': 'claude', 'session': 's', 'status': 'active', 'objective': 'Paint the gate'}], 'unread': []}
        self.assertIn('A goal of an earlier claude session, with no end (active). The move did not take it off, and it is not set; not told yet:\n\nPaint the gate', self.s.report().read_text())
        self.told = True
        self.assertIn('it is not set; and its person was told:\n\nPaint the gate', self.s.report().read_text())
        self.assertIn('(active), and its person was told:', self.s.report().read_text())
        r['state'], self.verdicts = 'aborted', {'100:7': {'moves': True, 'class': 'a'}}  # or it did not move
        status = self.s.status()
        self.assertEqual((status.get('not_yet'), status['over'], 'Plant every tree' in self.s.report().read_text()), ({'turn': 1}, False, False))

    def test_with_no_ports_for_all_and_twenty_more_it_does_not_start(self):
        self.verdicts = {'100:64': {'moves': True}}
        self.s.looks = lambda: None
        self.kit = False
        self.assertIn('the memory kit that is installed', self.s.start())
        self.assertFalse(self.s.kept['on'])
        self.kit = True
        self.assertIn('4 pairs of ports are free, and it takes 1 and 20 more', self.s.start())
        self.assertFalse(self.s.kept['on'])
        self.free, self.room = 21, {'es': 'x', 'en': 'the machine has no disk left'}
        self.assertEqual(self.s.start(), 'the machine has no disk left')
        self.assertFalse(self.s.kept['on'])
        self.room = None
        self.assertIsNone(self.s.start())
        self.assertTrue(self.s.kept['on'])


class Closes(Case):
    """What is written of a closure says that it happened only once it did, on both sides."""

    def test_one_that_the_ledger_refuses_is_open_and_nothing_else(self):
        self.asked('a')
        self.verdicts, self.refuses = {KEY: {}}, 'a'
        self.assertEqual(self.s.settle(KEY), 'it does not sleep any more')
        self.assertEqual((self.state('a'), self.said()), (('open', 'requested'), (0, 1, False, False)))
        self.assertEqual([one['state'] for one in self.s.settled(KEY)['commissions']], ['intended'], 'its words are kept')
        self.refuses = None
        self.assertIsNone(self.s.settle(KEY))
        self.assertEqual((self.state('a'), self.said()), (('returned', 'returned'), (1, 0, True, True)))

    def cuts(self, where):
        """Dies after its first write, or after the ledger's."""
        self.asked('a')
        self.verdicts, self.cut = {KEY: {}}, where
        with self.assertRaises(KeyboardInterrupt), unittest.mock.patch.object(self.s, 'closes', side_effect=KeyboardInterrupt):
            self.s.settle(KEY)
        self.cut = None

    def test_a_cut_before_the_ledger_closes_it_and_an_ordinary_opening_that_wins(self):
        self.cut = 'before'
        self.s.host.flagged, flagged = mock_cut, self.s.host.flagged
        self.cuts('before')
        self.s.host.flagged = flagged
        self.assertEqual((self.state('a'), self.said()), (('open', 'requested'), (0, 1, False, False)))
        # A message opens it, and the new core does what was asked: nobody ever says that it was declined.
        self.verdicts = {}
        self.rows(self.flag, "UPDATE obligations SET state = 'returned'")
        self.rows(self.flag, "INSERT INTO obligation_events VALUES('e', 'a', 'completed', '{}', 'o-1', 1)")
        self.rows(self.old, "UPDATE interaction_session_requests SET phase = 'returned'")
        self.s.tick()
        self.assertEqual((self.said(), self.s.settled(KEY)['commissions'][0]['state']), ((0, 0, False, False), 'intended'))

    def test_a_cut_between_both_stores_is_ended_whoever_has_it_then(self):
        self.cuts('between')
        self.assertEqual((self.state('a'), self.s.settled(KEY)['commissions'][0]['state']), (('returned', 'requested'), 'intended'))
        self.verdicts = {}  # a message opened it meanwhile, and the sweep was stopped
        self.assertFalse(self.s.tick())
        self.assertEqual((self.state('a'), self.said()), (('returned', 'returned'), (1, 0, True, True)))

    def test_one_that_only_the_old_engine_has_is_known_by_its_mark(self):
        self.asked('a')
        self.rows(self.flag, 'DELETE FROM obligations')
        self.verdicts, self.refuses = {KEY: {}}, 'a'
        self.assertEqual(self.s.settle(KEY), 'it does not sleep any more')
        self.assertEqual(self.said(), (0, 1, False, False))
        self.rows(self.old, "UPDATE interaction_session_requests SET phase = 'returned'")  # by whoever opened it
        self.assertEqual(self.said(), (0, 0, False, False))
        self.rows(self.old, "UPDATE interaction_session_requests SET phase = 'requested'")
        self.refuses = None
        self.assertIsNone(self.s.settle(KEY))
        self.assertEqual(self.said(), (1, 0, True, True))

    def test_with_no_room_nothing_is_closed(self):
        self.asked('a')
        self.verdicts = {KEY: {'moves': True, 'class': 'c'}}
        self.s.kept['on'] = True
        for self.room, self.free in (({'en': 'the machine has no disk left'}, 4), (None, 0)):
            self.assertFalse(self.s.tick())
            self.assertEqual((self.state('a'), self.s.settled(KEY)['commissions'], 'close-old' in self.did), (('open', 'requested'), [], False))
        self.free = 4
        self.assertTrue(self.s.tick())
        self.assertEqual((self.state('a'), self.did[-1]), (('returned', 'returned'), 'begin-asleep'))

    def test_what_it_took_back_is_what_its_own_store_says(self):
        """Withdrawn there, or of before the last Stop of its person; the new core's are of neither."""
        for id, phase, doc in (('gone', 'withdrawn', {'epoch': 'e2'}), ('before', 'requested', {'epoch': 'e1'}), ('waits', 'requested', {'epoch': 'e2'}), ('core', 'requested', {'epoch': 'e1', 'caller_native': 'engine:new'})):
            self.rows(self.flag, "INSERT INTO obligations VALUES(?, ?, ?, 5, '{}', NULL, '{}', 'open')", id, KEY, ASKER)
            self.rows(self.old, 'INSERT INTO interaction_session_requests VALUES(?, 100, 60, NULL, ?, ?, 7)', id, phase, json.dumps({'caller_native': 'n', **doc}))
        self.rows(self.old, "INSERT INTO bot_state VALUES('stop_admission_epoch:7', 'e2')")
        self.assertEqual(self.s.back(KEY), ['gone', 'before'])

    def test_its_seed_has_the_answers_that_its_move_carries_and_no_other(self):
        for id in ('one', 'two'):
            self.rows(self.flag, "INSERT INTO obligations VALUES(?, ?, ?, 5, '{}', NULL, '{}', 'open')", id, KEY, ASKER)
            self.rows(self.flag, "INSERT INTO obligation_events VALUES(? || ':1', ?, 'completed', ?, NULL, 1)", id, id, json.dumps({'text': f'answer {id}'}))
        seed = self.s.seeds(KEY, self.at, ['one:1'])
        self.assertEqual(('answer one' in seed, 'answer two' in seed, self.s.seeds(KEY, self.at)), (True, False, ''))


def mock_cut(*_):
    raise KeyboardInterrupt


class Failed(Case):
    def record(self, **more):
        return {'id': 'm1', 'name': 'Garden', 'by': 'sweep', 'state': 'aborted', 'conversation': KEY, 'class': 'c', 'why': 'broken', 'tries': 1, **more}

    def test_a_failure_stops_its_class_and_is_in_the_report_and_wakes_nobody(self):
        self.moved = [self.record()]
        self.s.failed()
        self.s.failed()
        self.assertEqual((list(self.s.kept['halted']), self.woken), (['c'], []))
        self.moved, self.s.looks = [], lambda: None
        self.assertIn('#Garden (100:60) did not move, and is as it was (m1): broken', self.s.report().read_text())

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
