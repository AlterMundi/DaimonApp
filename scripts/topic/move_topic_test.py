"""move_topic.py without a host: the enrolment in the memory, the goals, which ones get leave, and when one that moved is well.
The move itself is tests/core_journeys/j_topic_moves.py."""
import contextlib
import importlib.util
import io
import itertools
import json
import os
import pathlib
import shutil
import signal
import sqlite3
import subprocess
import sys
import tempfile
import time
import unittest
from unittest import mock

import app_fake
import move_topic
import open_topic
from move_topic import Last, Memory, Moves, Passes, Stays

sys.path.insert(0, str(move_topic.TRANSCRIPT.parent))
import core_native_transcript  # noqa: E402

KEY = '100:60'
REPO = pathlib.Path(__file__).resolve().parents[2]
NATIVE = f'a-session-that-no-process-names-{os.getpid()}'  # `lives` looks for it in those of this host, where this may run twice at once


def done(code=0, out='', err=''):
    return subprocess.CompletedProcess([], code, out, err)


class Kit(unittest.TestCase):
    def setUp(self):
        d = tempfile.TemporaryDirectory()
        self.addCleanup(d.cleanup)
        self.at = pathlib.Path(d.name)
        self.profile, self.sueno, self.entry = self.at / 'profile.json', self.at / 'sueno.json', self.at / 'daimon-t60/entry.json'
        self.profile.write_text(json.dumps({'inventory': [{'kind': 'core-entries', 'owner': 'b', 'entries': [{'entry': '/x', 'name': 'x', 'conversation': '100:1'}]}],
                                            'budget': {'initial_lookback_days': 30}}))
        self.sueno.write_text(json.dumps({'runtime': '/kit', 'profile': str(self.profile), 'watch': {'entries': ['/x']}}))
        self.before = [json.loads(p.read_text()) for p in (self.profile, self.sueno)]
        self.m = Memory(self.sueno, 'somebody')

    def enrol(self, code=0, roots=('/t',), key=KEY):
        return self.m.enrol(key, 't60', self.entry, 'B', 'codex', roots, lambda *a, **k: done(code, err='no'))

    def same(self):
        return [json.loads(p.read_text()) for p in (self.profile, self.sueno)] == self.before

    def test_it_is_put_in_both_files_and_taken_out_whole(self):
        facts, added = self.enrol()
        self.assertEqual(facts, {'in_profile': True, 'watched': True, 'initial_lookback_days': 30, 'written_by': 'somebody'})
        self.assertEqual(added, ['profile', 'roots:codex', 'watch'])
        self.assertEqual(self.enrol()[1], [], 'twice adds nothing')
        self.m.leave(KEY, self.entry, added)
        self.assertTrue(self.same())

    def test_what_somebody_enrolled_by_hand_is_not_taken_out(self):
        """What is taken out after a cut is what was written down before it was put."""
        by_hand = json.loads(self.profile.read_text())
        by_hand['inventory'][0]['entries'].append({'entry': str(self.entry), 'name': 'mine', 'conversation': KEY})
        self.profile.write_text(json.dumps(by_hand))
        self.before[0] = by_hand
        adds = self.m.adds(KEY, self.entry, 'B', 'codex', ('/t',))
        self.assertEqual(adds, ['roots:codex', 'watch'])
        self.m.leave(KEY, self.entry, adds)  # cut before it put anything
        self.assertTrue(self.same())
        self.assertEqual(self.enrol()[1], adds)
        self.m.leave(KEY, self.entry, adds)
        self.assertTrue(self.same())

    def test_what_the_row_asks_and_is_not_so_enrols_nothing(self):
        with self.assertRaisesRegex(Stays, 'does not take'):
            self.enrol(code=1)
        with self.assertRaisesRegex(Stays, 'transcripts'):
            self.enrol(roots=None)
        self.assertTrue(self.same())
        self.m.writes = ''
        with self.assertRaisesRegex(Stays, 'nobody is named'):
            self.enrol()
        self.m.writes = 'somebody'
        self.before[0]['budget']['initial_lookback_days'] = 2
        self.profile.write_text(json.dumps(self.before[0]))
        with self.assertRaisesRegex(Stays, 'looks back 2 days'):
            self.enrol()
        self.assertTrue(self.same())

    def test_one_that_somebody_enrolled_with_another_entry_is_theirs(self):
        with self.assertRaisesRegex(Stays, 'another entry'):
            self.enrol(key='100:1')


class Learns(Kit):
    """Every Topic of the new core, however it was opened."""

    def setUp(self):
        super().setUp()
        self.there, self.asked, self.code = {}, [], 0
        for thread, harness in ((60, 'codex'), (61, 'claude'), (62, 'claude'), (63, 'reference'), (64, 'claude'), (65, 'claude')):
            at = self.at / f'daimon-t{thread}'
            (at / 'core').mkdir(parents=True)
            self.store(at)
            (at / 'entry.json').write_text(json.dumps({'being': 'b' if thread != 65 else 'other', 'conversation': {'id': f'100:{thread}', 'harness': harness}}))
            self.there[f'100:{thread}'] = at
        (self.at / 'daimon-t61/core/core.sqlite').unlink()  # it never opened
        case = self

        class Asked:
            entry, troubles = {'being': 'B'}, []
            entries = staticmethod(lambda: case.there)
            rests = staticmethod(lambda at, record: False)
            flagged = staticmethod(lambda what: [[{'id': k}, {'engine': 'old' if k == '100:64' else 'new'}] for k in case.there])
        self.moves = Moves.__new__(Moves)
        self.moves.human = 7
        self.moves.host, self.moves.memory, self.moves.state = Asked, self.m, self.at
        self.moves.t = type('T', (), {'run': staticmethod(lambda *a, **k: (case.asked.append(a), done(case.code, err='no'))[1])})
        self.moves.conf = {'transcripts': {'codex': ['/t'], 'claude': ['/c']}, 'not_harvested': {'100:63': 'no model answers there'}}

    def store(self, at, sql='CREATE TABLE docs(kind, id, body)'):
        with contextlib.closing(sqlite3.connect(at / 'core/core.sqlite')) as db, db:
            db.execute(sql)

    def learns(self):
        self.moves.host.troubles = []
        with contextlib.redirect_stdout(None):
            self.moves.learns()
        profile, sueno = (json.loads(p.read_text()) for p in (self.profile, self.sueno))
        return [e['conversation'] for e in profile['inventory'][0]['entries']], [pathlib.Path(e).parent.name for e in sueno['watch']['entries']]

    def test_every_one_is_enrolled_once_and_the_ones_left_out_are_watched(self):
        want = ['100:1', '100:60', '100:62'], ['', 'daimon-t60', 'daimon-t62', 'daimon-t63']
        self.assertEqual(self.learns(), want)
        self.assertEqual((self.moves.host.troubles, len(self.asked)), ([], 2))
        self.assertEqual(self.learns(), want)
        self.assertEqual(len(self.asked), 2, 'with nothing new the kit is not asked')

    def swept(self, **more):
        """What the mover keeps of one that the sweep moved; None: what a mover started again finds."""
        if more:
            r = {'id': 'm', 'conversation': '100:60', 'name': 'x', 'by': 'sweep', 'state': 'moved', 'began': 4000, 'steps': [['report', 5], ['entry', 7]], 'ended': 9, 'scenario': 'asleep', **more}
            (self.at / 'daimon-t60/move.json').write_text(json.dumps(r))
        self.moves.memory = Memory(self.sueno, 'somebody')
        [r] = self.moves.records()
        return r

    def listed(self):
        return json.loads(self.sueno.read_text())['asleep']

    def turn(self, state='finished', at=7000):
        """The only one of its core."""
        with contextlib.closing(sqlite3.connect(self.at / 'daimon-t60/core/core.sqlite')) as db, db:
            db.execute("DELETE FROM docs")
            db.execute("INSERT INTO docs VALUES('turn', 't', ?)", (json.dumps({'started_at': at, 'state': {'state': state}}),))

    def test_one_that_moved_asleep_is_enrolled_once_it_had_a_turn_whatever_opened_it(self):
        watch = ['', 'daimon-t60', 'daimon-t62', 'daimon-t63']
        # Whatever its record says: its move may be half way, and what it says of what came decides nothing.
        for record in ({'state': 'moving', 'scenario': None}, {}, {'scenario': 'runs'}):
            self.swept(**record)
            for state, at in ((None, 0), ('preparing', 7000), ('withdrawn', 7000), ('finished', 6999)):
                if state:
                    self.turn(state, at)
                self.assertEqual((self.learns(), self.listed()), ((['100:1', '100:62'], watch), {'100:60': 7}), (record, state))
        self.assertEqual(len(self.asked), 1)
        for state in ('running', 'recovering', 'finished'):
            self.turn(state)
            self.assertTrue(self.m.woke(self.at / 'daimon-t60/core/core.sqlite', 7), state)
        # A result that came late opened it, and nobody wrote: its record goes on as it was. A look that is cut, or that the kit refuses, is done again.
        self.swept()
        self.code = 1
        self.assertEqual(self.learns()[0], ['100:1', '100:62'])
        self.code = 0
        for look in ('it woke', 'a second look', 'the mover started again'):
            self.assertEqual((self.learns()[0], self.listed()), (['100:1', '100:62', '100:60'], {'100:60': 7}), look)
            self.swept()
        self.assertEqual(len(self.asked), 3)
        self.swept(scenario='passed', ended=99)
        self.learns()
        self.assertEqual(self.listed(), {'100:60': 7})

    def test_one_that_an_opener_of_before_enrolled_sleeps_on(self):
        """It is in the profile, and that says nothing: its date is there, and where its core is."""
        self.swept(closed=False)
        self.learns()
        self.m.enrol('100:60', 't60', self.at / 'daimon-t60/entry.json', 'B', 'codex', ['/t'], lambda *_, **__: done())
        self.learns()
        self.assertEqual(self.listed(), {'100:60': 7})
        self.assertFalse(self.m.woke(self.at / 'daimon-t60/core/core.sqlite', 7))

    def test_what_sleeps_is_an_object_and_its_entry_is_watched_whatever_was_there(self):
        self.swept(closed=False)
        for wrong in (None, [], 'x'):
            self.sueno.write_text(json.dumps(json.loads(self.sueno.read_text()) | {'asleep': wrong, 'watch': {'entries': ['/x']}}))
            self.learns()
            self.assertEqual((self.listed(), self.moves.host.troubles), ({'100:60': 7}, []))
            self.assertIn('daimon-t60', self.learns()[1])
            self.sueno.write_text(json.dumps(json.loads(self.sueno.read_text()) | {'asleep': wrong}))
            self.m.slept('100:61', 5, '/y/entry.json')
            self.assertEqual(self.listed(), {'100:61': 5})

    def test_the_kit_reads_who_sleeps_only_by_its_own_word(self):
        word = json.dumps({'asleep': 'woke-by-turn/v1', 'more': 1})
        for said, reads in ((done(out=word), True), (done(out=word.replace('v1', 'v2')), False), (done(2), False), (done(2, word), False), (done(out='x'), False), (done(out='[]'), False), (OSError(), False), (subprocess.TimeoutExpired('x', 1), False)):
            run = mock.Mock(side_effect=[said])
            self.assertEqual(self.m.reads_asleep(run), reads, said)
            self.assertEqual([str(a) for a in run.call_args.args[1:]], ['-I', '/kit/sueno_watch.py', 'rules'])
        with tempfile.TemporaryDirectory() as kit:  # `runtime` may be what its programs are in
            (pathlib.Path(kit) / 'scripts').mkdir()
            (pathlib.Path(kit) / 'scripts/sueno_watch.py').touch()
            self.sueno.write_text(json.dumps({**json.loads(self.sueno.read_text()), 'runtime': kit}))
            run = mock.Mock(side_effect=[done(out=word)])
            self.assertTrue(self.m.reads_asleep(run))
            self.assertEqual(str(run.call_args.args[2]), f'{kit}/scripts/sueno_watch.py')

    def test_a_move_of_the_sweep_that_is_undone_leaves_no_key(self):
        for how in ({'state': 'moving', 'scenario': None, 'steps': [['report', 5]]}, {'state': 'aborted', 'scenario': None}, {'by': 'message', 'scenario': 'passed'}):
            self.swept(**how)
            self.learns()
            self.assertEqual(self.listed() if 'asleep' in json.loads(self.sueno.read_text()) else {}, {}, how)

    def test_one_half_way_has_its_key_from_before_its_start(self):
        """A look while it moves neither takes it out nor changes its moment, and one that is left out too stays so."""
        self.swept(state='moving', scenario=None)
        self.moves.conf['not_harvested']['100:60'] = 'its person said so'
        self.learns()
        self.assertEqual(self.listed(), {'100:60': 7})
        self.assertIn('100:60', json.loads(self.sueno.read_text())['not_harvested'])

    def test_one_that_is_left_out_later_is_not_asked_any_more(self):
        self.learns()
        self.moves.conf['not_harvested']['100:62'] = 'its person said so'
        self.assertEqual(self.learns(), (['100:1', '100:60'], ['', 'daimon-t60', 'daimon-t62', 'daimon-t63']))

    def test_one_that_cannot_be_enrolled_is_told_and_holds_no_other(self):
        del self.moves.conf['transcripts']['codex']
        self.moves.conf['not_harvested'] = {'100:63': ' '}
        self.assertEqual(self.learns()[0], ['100:1', '100:62'])
        self.assertEqual([t.split(' ')[0] for t in self.moves.host.troubles], ['t60', 't63'])
        self.assertIn('does not say why', self.moves.host.troubles[1])

    def test_one_whose_store_is_still_empty_waits_until_a_sleep_can_read_it(self):
        core = self.at / 'daimon-t60/core/core.sqlite'
        core.unlink()
        core.touch()
        self.assertEqual(self.learns(), (['100:1', '100:62'], ['', 'daimon-t62', 'daimon-t63']))
        self.assertEqual(self.moves.host.troubles, [])
        self.store(self.at / 'daimon-t60')
        self.assertEqual(self.learns()[0], ['100:1', '100:62', '100:60'])

    def test_one_whose_store_is_broken_is_told_and_does_not_hold_the_sleeps(self):
        (self.at / 'daimon-t60/core/core.sqlite').write_text('this is no database, and it is long enough to be seen as a file of another kind ' * 20)
        self.assertEqual(self.learns()[1], ['', 'daimon-t62', 'daimon-t63'])
        self.assertEqual([t.split(' ')[0] for t in self.moves.host.troubles], ['t60'])

    def test_one_that_its_person_deleted_is_not_enrolled(self):
        (self.at / 'daimon-t60/opening.json').write_text('{"state": "gone"}')
        (self.at / 'daimon-t62/opening.json').write_text('{"state": "open"}')
        self.assertEqual(self.learns()[0], ['100:1', '100:62'])

    def test_the_kit_knows_from_its_own_file_which_ones_are_not_to_be_read(self):
        self.learns()
        self.assertEqual(json.loads(self.sueno.read_text())['not_harvested'], {'100:63': 'no model answers there'})
        self.moves.conf['not_harvested'] = {}
        self.learns()
        self.assertEqual(json.loads(self.sueno.read_text())['not_harvested'], {})

    def test_a_kit_that_does_not_take_it_leaves_both_files_as_they_were(self):
        self.code, self.moves.conf['not_harvested'] = 1, {}
        self.learns()
        self.assertTrue(self.same())
        self.assertEqual(len(self.moves.host.troubles), 3)


class Host:
    """What Moves asks of open_topic.py's Host."""
    release = 'core-one'

    def __init__(self, at, conf):
        self.at, self.conf, self.troubles, self.given, self.stops = at, conf, [], None, []
        self.classes, self.gateway_on, self.no_room = [], True, None
        self.off, self.held, self.begun = True, [], {'id': 'hv', 'state': 'at_rest'}
        self.flag, self.entry, self.journal, self.woken, self.posted, self.told = ['flag', str(at / 'flag')], {}, [], [], [], []

    def wake(self, dedup, text, to=None):
        self.woken.append((dedup, text))
        return True

    def post(self, key, text, leaves, id):  # noqa: ARG002
        self.posted.append(text)
        return 'said', None

    def home(self, _):
        return self.entry

    first = {'dedup': 'tg:5', 'at': 1000, 'kind': 'human'}

    def flagged(self, what, *args):
        if what == 'owner':
            return {'engine': 'new' if args[0] == '100:9' else 'old'}
        if what == 'new-topics':
            return {'gateway': self.gateway_on}
        if what == 'held':
            return {'off': self.off, 'held': self.held}
        if what == 'tell-asked':
            self.told.append(args)
            return 1
        if what == 'may-move':
            self.given = list(args[1:])
        if what == 'class-stop':
            self.stops.append(args)
        return {'owners': [[{'id': '100:9'}, {'engine': 'new'}]], 'classes': self.classes, 'journal': [self.first, *self.journal],
                'moves': [self.begun], 'obligations': getattr(self, 'obligations', [])}.get(what)

    def full(self):
        return self.no_room

    read = staticmethod(open_topic.Host.read)
    rests = open_topic.Host.rests


class Which(unittest.TestCase):
    def setUp(self):
        d = tempfile.TemporaryDirectory()
        self.addCleanup(d.cleanup)
        at = pathlib.Path(d.name)
        state, open_topic.STATE = open_topic.STATE, at
        self.addCleanup(setattr, open_topic, 'STATE', state)
        (at / 'gateway.toml').write_text('[interaction]\nhuman_id = 7\nchat_id = 100\ntopic_id = 1\n[[interaction.arbiter_topics]]\ntopic_id = 2\n')
        with contextlib.closing(sqlite3.connect(at / 'old')) as db, db:
            db.executescript('CREATE TABLE sessions(id INTEGER, chat_id INTEGER, thread_id INTEGER, session_title TEXT, creator_user_id INTEGER, updated_at TEXT, codex_thread_id TEXT, last_assistant_text TEXT); CREATE TABLE turns(id, session_id, status, prompt, assistant_text, started_at, completed_at, native_thread_id, execution_harness)')
            db.executemany("INSERT INTO sessions VALUES(?, 100, ?, 'T' || ?, 7, printf('%03d', ?), NULL, NULL)", [(t, t, t, t) for t in (1, 2, 9, 60, 61, 62)])
        self.at, moves = at, {'allow': [], 'stay': ['100:62'], 'models': {}, 'transcripts': {'claude': [str(at / 'claude')]}, 'sueno': '/s', 'writes': 'w', 'repairs': '100:9'}
        self.host = Host(at, {'moves': moves, 'gateway': str(at / 'gateway.toml'), 'old_store': str(at / 'old'), 'disk_gb': 0})
        self.moves = Moves(self.host, open_topic)
        self.measured = []
        self.moves.measure = lambda key, name: (self.measured.append(key), self.verdict(key))

    def verdict(self, key, **more):
        at = self.moves.work / key.split(':')[1]
        at.mkdir(parents=True, exist_ok=True)
        (at / 'verdict.json').write_text(json.dumps({'release': 'core-one', 'conf': self.moves.conf, 'at': time.time(), 'turn': None, 'moves': True, 'class': 'class:a', **more}))

    def record(self, thread, **more):
        at = self.at / f'daimon-t{thread}'
        at.mkdir(exist_ok=True)
        r = {'id': 'hv', 'conversation': f'100:{thread}', 'name': 'T', 'release': 'core-one', 'state': 'moved', 'scenario': 'runs', 'class': 'class:a', 'ended': time.time(), 'cleared': False, 'goals': [], 'said': {}, **more}
        (at / 'move.json').write_text(json.dumps(r))
        return r

    def test_a_model_under_the_name_of_one_topic_is_for_that_one_alone(self):
        model, open_topic.Model = open_topic.Model, lambda name: type('M', (), {'name': name, 'entry': {'adapter': {'program': '/r/core-one/bin/x'}}})
        self.addCleanup(setattr, open_topic, 'Model', model)
        self.moves.conf['models'].update({'codex': 'theirs', '100:60': 'hers'})
        self.assertEqual([self.moves.like(h, k).name for h, k in (('codex', '100:60'), ('claude', '100:60'), ('codex', '100:61'))], ['hers', 'hers', 'theirs'])

    def test_one_is_measured_at_a_time_and_only_the_ones_that_can_get_leave(self):
        for _ in range(3):
            self.moves.leave()
        self.assertEqual(self.measured, ['100:61', '100:60'], 'never the general, the arbiter, one that stays or one that is of the new core')
        self.assertEqual(self.host.given, ['100:61', '100:60'])
        with contextlib.closing(sqlite3.connect(self.at / 'old')) as db, db:
            db.execute("INSERT INTO turns(id, session_id, status) VALUES(5, 61, 'completed')")
        self.moves.measure = lambda *_: None
        self.moves.leave()
        self.assertEqual(self.host.given, ['100:60'], 'a turn since then: it has to be measured again')

    def test_a_class_stopped_in_another_release_goes_on_with_its_first_measure_in_this_one(self):
        self.verdict('100:60', release='core-before')
        self.verdict('100:61')
        self.host.classes = [{'class': 'class:a', 'stopped': 'its scenario failed'}]
        self.host.off = True
        self.sleeps(t60=5)

        def measure(key, _):  # the store keeps the class of the release that judged it last, and so drops the stop
            self.verdict(key, seq=5)
            self.host.classes = [{'class': 'class:a', 'stopped': None}]
        self.moves.measure = measure
        self.moves.leave()
        self.assertEqual(sorted(self.host.given), ['100:60', '100:61'])
        self.assertEqual(self.host.posted, [], 'nobody is told that another one is being looked at')

    def test_what_may_pass_by_itself_is_looked_at_again_soon_and_then_less_often(self):
        key, now = '100:60', time.time()
        for n, ago, fresh in ((1, 10, True), (1, 16, False), (2, 16, True), (2, 31, False), (40, 1700, True), (40, 1801, False), (None, 3600, True)):
            v = {'release': 'core-one', 'conf': self.moves.conf, 'at': now - ago, 'turn': None, 'moves': False, 'passes': n}
            self.assertEqual(self.moves.fresh(key, v), fresh, (n, ago))
        # Measured for real: a refusal that may pass counts, one that does not is as before, and a turn begins the count again.
        why, moves = [move_topic.Passes('PENDING'), move_topic.Passes('PENDING'), OSError('busy'), Stays('its report'), move_topic.Passes('PENDING'), subprocess.TimeoutExpired('report', 300)], Moves(self.host, open_topic)
        moves.goals = lambda _: (_ for _ in ()).throw(why.pop(0))
        self.host.entries = dict
        said = []
        while why:
            moves.measure(key, 'T')
            said.append(self.moves.verdict(key).get('passes'))
        self.assertEqual(said, [1, 2, 3, None, 1, None], 'one that took too long would take as long again')
        # A turn of it at work refuses it at once, before what takes long; one of another Topic does not.
        with contextlib.closing(sqlite3.connect(self.at / 'old')) as db, db:
            db.execute("INSERT INTO turns(id, session_id, status) VALUES(5, 60, 'running'), (4, 60, 'completed')")
        moves.goals = lambda key: self.fail(f'{key} was looked into')
        moves.measure(key, 'T')
        self.assertEqual(self.moves.verdict(key)['why'], 'PENDING: a turn of it has not ended in the old engine')
        self.assertFalse(moves.runs('100:61'))
        # It is not measured again while it runs, and is at once when it ends, however many times it was refused.
        self.assertTrue(moves.fresh(key, self.moves.verdict(key)))
        for _ in range(9):
            moves.measure(key, 'T')
        with contextlib.closing(sqlite3.connect(self.at / 'old')) as db, db:
            db.execute("UPDATE turns SET status = 'completed'")
        self.assertFalse(moves.fresh(key, self.moves.verdict(key)))

    def test_one_with_a_turn_at_work_takes_the_leave_of_no_other(self):
        self.verdict('100:61')
        self.moves.leave()  # it measures 60
        self.assertEqual(self.host.given, ['100:61', '100:60'])
        with contextlib.closing(sqlite3.connect(self.at / 'old')) as db, db:
            db.execute("INSERT INTO turns(id, session_id, status) VALUES(5, 60, 'running')")
        said, flagged = [], self.host.flagged
        self.host.flagged = lambda what, *args: (said.append(args) if what == 'may-move' else None, flagged(what, *args))[1]
        self.host.entries = dict
        del self.moves.measure  # the real one
        self.moves.leave()
        self.assertTrue(self.moves.verdict('100:60')['runs'])
        self.assertEqual((said, self.host.given), ([(move_topic.LEAVE, '100:61')], ['100:61']), 'never none, not for a moment')
        self.moves.leave()
        self.assertEqual(len(said), 1)
        # It ended: now it is measured, and nobody moves meanwhile.
        with contextlib.closing(sqlite3.connect(self.at / 'old')) as db, db:
            db.execute("UPDATE turns SET status = 'completed'")
        self.moves.measure = lambda key, name: (self.measured.append(key), self.verdict(key, turn=5))
        self.moves.leave()
        self.assertEqual((said[1:], self.measured), ([(0,), (move_topic.LEAVE, '100:61', '100:60')], ['100:60', '100:60']))

    def test_with_only_no_other_moves(self):
        self.moves.conf = {**self.moves.conf, 'only': ['100:60', '100:62', '100:1']}
        for _ in range(3):
            self.moves.leave()
        self.assertEqual((self.measured, self.host.given), (['100:60'], ['100:60']), 'nor one of `only` that stays, nor the general without its name in allow')
        self.assertIn('moves.only', self.moves.excluded('100:61'))
        # With the old engine off, one that never had a turn there is no move: it opens for who opened it. The others still wait.
        self.moves.off = True
        self.assertIsNone(self.moves.excluded('100:61'))
        self.assertIn('moves.stay', self.moves.excluded('100:62'))
        with contextlib.closing(sqlite3.connect(self.at / 'old')) as db, db:
            db.execute("INSERT INTO turns(id, session_id, status) VALUES(5, 61, 'completed')")
        self.assertIn('moves.only', self.moves.excluded('100:61'))
        self.moves.off = False
        self.moves.conf['only'] = []
        self.moves.leave()
        self.assertEqual(self.host.given, [], 'an empty one lets none')

    def test_an_export_is_told_where_the_old_voices_are(self):
        self.assertEqual(self.moves.media(), [])
        self.moves.conf = {**self.moves.conf, 'media_archive': '/a', 'missing': '/m'}
        self.assertEqual(self.moves.media(), ['--media-archive', '/a', '--already-missing', '/m'])

    def test_the_report_is_told_where_the_kept_logs_are_and_it_stays_of_its_class(self):
        asked, out = [], self.at / 'report.json'
        out.write_text('{}')
        self.host.release = 'core-one'
        self.host.report = lambda *a: asked.append(a[4:]) or subprocess.CompletedProcess([], 0, '{"class": "class:own"}', '')
        self.host.flagged = lambda what, *_: {'class': f'asked:{what}'}
        self.moves.one_door = lambda *_: None
        self.assertEqual(self.moves.report('100:60', '/e', out, None, []), {'class': 'asked:class'})
        self.moves.conf = {**self.moves.conf, 'mcp_logs': ['/a', '/b']}
        self.assertEqual(self.moves.report('100:60', '/e', out, None, []), {'class': 'asked:class'})
        self.moves.conf['own'] = {'100:60': ['--own']}
        self.assertEqual(self.moves.report('100:60', '/e', out, None, []), {'class': 'class:own'})
        self.assertEqual(asked, [(), ('--mcp-logs', '/a', '--mcp-logs', '/b'), ('--own', '--mcp-logs', '/a', '--mcp-logs', '/b')])

    def test_one_half_way_is_undone_with_the_switch_off_and_each_part_by_itself(self):
        r = self.record(60, state='moving', scenario=None, cleared=True, added=['watch'], steps=[], why=None, sueno=['/s', 'w'], **{'with': self.host.conf['moves']})
        del self.host.conf['moves']
        off = Moves(self.host, open_topic)
        self.assertIsNone(off.conf)
        self.assertEqual(off.known, self.moves.conf)
        self.assertNotIn('program', vars(off), 'nothing of a move that ends needs the Gateway')
        flagged = self.host.flagged
        self.host.flagged = lambda what, *a: [{'id': 'hv', 'state': 'aborted', 'reason': 'cut'}] if what == 'moves' else flagged(what, *a)
        undone, fails = [], [True]

        def goal(*_):
            raise AttributeError('anything')

        def forget(r, _at):
            if fails:
                raise OSError(fails.pop())
            r['added'] = []
            undone.append('memory')
        off.restore, off.forget, off.reopen = goal, forget, lambda *_: undone.append('rows')
        off.ends(r, 't60', self.at / 'daimon-t60', None)
        self.assertEqual(undone, ['rows', 'memory'], 'one that fails holds none of the others, and the enrolment is tried again')
        self.assertEqual(len(self.host.troubles), 2)
        self.assertEqual(json.loads((self.at / 'daimon-t60/move.json').read_text())['state'], 'aborted')

    def test_what_an_aborted_move_opened_is_undone_only_once_it_stopped(self):
        """A stop that asks nothing would cut what it has in hand; and its store is not taken from under one that runs."""
        r = self.record(60, state='moving', scenario=None, cleared=False, added=[], steps=['opened'], why=None, sueno=['/s', 'w'], **{'with': self.host.conf['moves']})
        flagged, at = self.host.flagged, self.at / 'daimon-t60'
        self.host.flagged = lambda what, *a: [{'id': 'hv', 'state': 'aborted', 'reason': 'cut'}] if what == 'moves' else flagged(what, *a)
        self.moves.reopen = lambda *_: None
        (at / 'core').mkdir()
        unit, did = self.at / 'daimon-t60.service', []
        unit.write_text('')
        answers = [3, 0]
        self.host.deploy = lambda *a, lock: (did.append((*a, lock)), subprocess.CompletedProcess(a, answers.pop(0), 'x', ''))[1]
        with mock.patch.object(open_topic, 'UNITS', self.at), mock.patch.object(open_topic, 'systemctl', lambda *a: did.append(a[0])):
            with self.assertRaisesRegex(open_topic.Broken, 'did not stop'):
                self.moves.ends(r, 't60', at, 9)
            self.assertEqual((did, unit.exists(), (at / 'core').exists()), ([('--halt', 't60', 9)], True, True))
            self.moves.ends(r, 't60', at, 9)
        self.assertEqual((did[1:], unit.exists(), (at / 'core').exists()), ([('--halt', 't60', 9), 'disable', 'daemon-reload'], False, False))

    def test_what_a_topic_took_while_it_moved_counts_for_who_looks_at_it_after(self):
        """The whole way: the move, whose time the store has in milliseconds, and then open_topic.py on what it wrote."""
        self.verdict(KEY)
        at, clock, state, flagged = self.at / 'daimon-t60', [1700000005.0], ['begun'], self.host.flagged
        self.host.flagged = lambda what, *a: [{'id': 'hv', 'conversation': KEY, 'at': 1700000000000, 'state': state[0], 'reason': None, 'cause': self.cause(person=True)}] if what == 'moves' else flagged(what, *a)
        self.host.keep = open_topic.Host.keep

        def move(r, *_):
            self.moves.step(r, 'entry', sueno=['/s', 'w'])
            (at / 'core').mkdir()
            with contextlib.closing(sqlite3.connect(at / 'core/core.sqlite')) as db, db:
                db.execute('CREATE TABLE docs(kind, id, body)')
                db.executemany("INSERT INTO docs VALUES('original', ?, ?)", [
                    ('o1', json.dumps({'dedup': 'tg:5', 'phase': {'phase': 'accepted'}, 'receipts': {'incorporation': 1700000006000}})), ('o2', json.dumps({'phase': {'phase': 'queued'}}))])
            clock[0] += 300
            self.moves.step(r, 'deployed', up=True)
            state[0] = 'released'
        self.moves.move, self.moves.after = move, lambda *_: None
        looks = open_topic.Host.__new__(open_topic.Host)
        looks.tell, looks.sends = mock.Mock(), mock.Mock()
        with mock.patch.object(time, 'time', lambda: clock[0]), mock.patch.object(Memory, 'facts', lambda *_: {}), mock.patch.object(Memory, 'good', return_value=True), \
                contextlib.redirect_stdout(io.StringIO()):
            self.assertTrue(self.moves.tick())
            record = json.loads((at / 'opening.json').read_text())
            looks.look(at, record, None)
            clock[0] += open_topic.TAKES + 1
            looks.look(at, record, None)
        self.assertEqual((record['opened'], record['since'], looks.tell.called), ([1700000005], 1700000005, False))

    def test_none_gets_leave_while_one_that_moved_is_not_known_to_be_well(self):
        self.verdict('100:60')
        self.verdict('100:61', **{'class': 'class:b'})
        self.record(63)
        self.moves.leave()
        self.assertEqual(self.host.given, [])
        self.record(63, scenario='failed')
        self.host.classes = [{'class': 'class:a', 'stopped': 'why'}]
        self.moves.leave()
        self.assertEqual(self.host.given, ['100:61'], 'only its class is stopped')
        self.record(61, state='aborted', scenario=None)
        self.moves.leave()
        self.assertEqual(self.host.given, [], 'one that did not go well waits a day')

    def test_no_room_and_no_door_give_no_leave(self):
        self.verdict('100:60')
        self.verdict('100:61')
        self.host.no_room = {'es': '', 'en': 'no memory'}
        self.moves.leave()
        self.assertEqual(self.host.given, [])
        self.host.gateway_on = False
        self.moves.leave()
        self.assertIn('new_topic_door', self.host.troubles[0])
        self.host.gateway_on, self.host.no_room, self.host.given = True, None, None
        self.moves.conf = {**self.moves.conf, 'repairs': '100:60'}
        self.moves.leave()
        self.assertEqual(self.host.given, [], 'who repairs would not be woken')

    def test_no_room_is_written_once_for_each_change_with_why_and_the_list_stays_short(self):
        self.verdict('100:60')
        self.verdict('100:61')
        self.verdict('100:62')
        leave = self.moves.work / 'leave.json'

        def looks(room):
            self.host.no_room = room
            if leave.exists():  # the next time that the room is measured
                leave.write_text(json.dumps({**json.loads(leave.read_text()), 'at': 0}))
            self.moves.leave()
            return [(r['why'], r.get('measured'), 'until' in r) for r in json.loads(leave.read_text())['no_room']]
        memory, disk = {'es': '', 'en': 'no memory', 'measured': '23 GB'}, {'es': '', 'en': 'no disk'}
        self.assertEqual(looks(None), [])
        self.assertEqual(looks(memory), [('no memory', '23 GB', False)])
        self.assertEqual(looks({**memory, 'measured': '22 GB'}), [('no memory', '23 GB', False)], 'the same goes on')
        # A measure of a Topic, and a time with none to give leave to, are no change.
        (self.moves.work / '61/verdict.json').unlink()
        self.assertEqual(looks(memory), [('no memory', '23 GB', False)])
        self.assertEqual(self.measured, ['100:61'])
        self.record(63)
        self.assertEqual(looks(memory), [('no memory', '23 GB', False)])
        (self.at / 'daimon-t63/move.json').unlink()
        self.assertEqual(looks(disk), [('no memory', '23 GB', True), ('no disk', None, False)])
        self.assertEqual(looks(None)[-1], ('no disk', None, True))
        for _ in range(move_topic.KEPT):
            looks(memory)
            looks(None)
        self.assertEqual(len(looks(memory)), move_topic.KEPT)

    def sleeps(self, **last):
        """The old engine is off, and the person wrote in these."""
        self.moves.off = True
        self.moves.held = {f'100:{t[1:]}': {'since': n, 'seq': n, 'at': n, 'dedup': f'tg:{n}'} for t, n in last.items()}

    def test_where_somebody_waits_is_measured_first_and_one_ready_waits_for_no_other_measure(self):
        self.sleeps(t60=5)
        self.moves.leave()
        self.assertEqual((self.measured, self.host.given), (['100:60'], ['100:60']))
        self.moves.leave()
        self.assertEqual((self.measured, self.host.given), (['100:60'], ['100:60']), 'its leave is not taken to measure the rest')
        self.assertEqual(self.host.posted, [])

    def test_one_that_sleeps_and_does_not_open_says_why_once_for_each_message(self):
        self.verdict('100:60', moves=False, why='its acceptance report did not pass: ...', seq=5)
        self.verdict('100:61', moves=False, why='GOAL: x', seq=1)
        self.moves.measure = lambda key, _: self.verdict(key, moves=False, why='its acceptance report did not pass: ...', seq=self.moves.held[key]['seq'])
        self.sleeps(t60=5, t62=6)
        for _ in range(3):
            self.moves.leave()
        self.assertEqual([('uses something' in p, 'by hand' in p) for p in self.host.posted], [(True, False), (False, True)])
        self.assertEqual(len({d for d, _ in self.host.woken}), 2)
        self.sleeps(t60=7, t62=6)
        for _ in range(3):
            self.moves.leave()
        self.assertEqual(len(self.host.posted), 3, 'measured again at the next message, and said')
        self.assertEqual(len({d for d, _ in self.host.woken}), 2, 'whoever repairs is woken once for the same')
        self.host.classes = [{'class': 'class:a', 'went': (time.time() + 1) * 1000}]
        self.verdict('100:60', moves=False, why='x', seq=7)
        self.assertFalse(self.moves.classes and self.moves.fresh('100:60', self.moves.verdict('100:60')))

    def leave_since(self, seconds):
        path = self.moves.work / 'leave.json'
        gave = json.loads(path.read_text())
        path.write_text(json.dumps({**gave, 'since': {k: at - seconds for k, at in gave['since'].items()}}))

    def test_one_that_never_comes_to_rest_does_not_hold_back_the_measure_of_the_others(self):
        self.verdict('100:60')
        self.sleeps(t60=5, t61=6)
        self.moves.leave()
        self.assertEqual((self.measured, self.host.given), ([], ['100:60']))
        self.leave_since(91)
        self.moves.leave()
        self.assertEqual((self.measured, sorted(self.host.given)), (['100:61'], ['100:60', '100:61']))
        self.moves.leave()
        self.assertEqual(['still runs' in p for p in self.host.posted], [False, True], 'the other was told that others go first')
        # The time of a move, or with no room, is no time with leave.
        self.host.posted.clear()
        self.sleeps(t60=7)
        self.record(63, scenario='passed', ended=time.time() + 1)
        self.moves.leave()
        self.assertEqual(self.host.posted, [])

    def test_with_the_old_engine_off_a_turn_at_work_holds_nobody_and_who_waits_is_told_once(self):
        self.verdict('100:60')
        self.record(63)
        self.sleeps(t60=5)
        for _ in range(3):
            self.moves.leave()
        self.assertEqual((self.host.given, len(self.host.posted), 'others open before it' in self.host.posted[0], self.host.woken), ([], 1, True, []))
        self.record(63, ran=1)
        self.moves.leave()
        self.assertIn('100:60', self.host.given)
        self.host.no_room = {'es': '', 'en': 'no memory'}
        self.record(63, ran=1, ended=time.time() + 1)
        self.moves.leave()
        self.assertEqual((self.host.given, 'no room' in self.host.posted[-1]), ([], True), 'the machine is the limit')
        self.host.no_room, self.moves.off, self.moves.held = None, False, {}
        self.record(63, ran=1, ended=time.time() + 2)
        self.moves.leave()
        self.assertEqual(self.host.given, [], 'with it on, the last one has to be well first')

    def test_the_store_knows_which_ones_stay_and_nothing_is_said_from_here(self):
        (self.at / 'gateway.toml').write_text((self.at / 'gateway.toml').read_text().replace('[interaction]', '[engine_flag.goes_on]\n"100:61" = "100:9"\n[interaction]'))
        conf = {**self.moves.conf, 'stay': ['100:9'], 'text': {'100:60': 'a decision', '100:62': 'a decision', '100:1': 'the general, by name'}}
        self.host.conf['moves'], published, flagged = conf, [], self.host.flagged

        def flags(what, *args):
            if what == 'stays':
                published.append(args)
            said = flagged(what, *args)
            return {**said, 'stays': list(published[-1]) if published else []} if what == 'held' else [] if what == 'moves' else said
        self.host.flagged = flags
        self.moves = Moves(self.host, open_topic)
        self.moves.measure = lambda key, _: self.fail(f'{key} was measured')
        self.host.off, all_ = True, ['100:60', '100:61', '100:62']
        for _ in range(2):
            self.moves.tick()
        self.assertEqual(published, [tuple(all_)], 'once, and never the general')
        for asleep in (False, True):
            self.assertIn('goes_on', self.moves.excluded('100:61', asleep))
        # A commission there: whoever asked is told at once that nobody answers. Nobody is woken, and the person reads it from the Gateway.
        self.asked(t61=6, t62=7)
        self.moves.held['100:60'] = {'since': 1, 'seq': 1, 'at': 1, 'dedup': 'tg:1'}
        for _ in range(2):
            self.moves.leave()
        self.assertEqual((self.host.posted, self.host.woken), ([], []))
        self.assertEqual([(key, how) for key, _, how, _ in sorted(self.host.told)], [('100:61', 'blocked'), ('100:62', 'blocked')])
        for *_, text in self.host.told:
            self.assertIn('nobody answers there any more', text)
            self.assertIn('is not delivered', text)
            self.assertNotIn('opens later', text)
        # Also when nothing of this host can open.
        self.asked(t62=8)
        self.moves.shut({'100:62': ('host', 'x')})
        self.assertEqual((self.host.told[-1][1], self.host.woken), ('stays', []))
        # The mover is switched off: nobody says which ones stay any more.
        del self.host.conf['moves']
        (self.moves.work / 'leave.json').write_text('{}')
        Moves(self.host, open_topic).tick()
        self.assertEqual(published[1:], [()])

    def test_a_commission_names_no_other_conversation(self):
        # Also while the new engine has it and it moves back: nothing is asked of it.
        (self.at / 'gateway.toml').write_text((self.at / 'gateway.toml').read_text().replace('[interaction]', '[engine_flag.goes_on]\n"100:61" = "100:9"\n[interaction]'))
        self.moves, self.host.off, flagged = Moves(self.host, open_topic), True, self.host.flagged
        self.moves.measure = lambda *_: None
        self.asked(t61=6)
        for moves in ([], [{'conversation': '100:9', 'id': 'back', 'to': 'old'}]):
            self.host.flagged = lambda what, *a, moves=moves: moves if what == 'moves' else flagged(what, *a)
            self.host.told = []
            self.moves.shut({'100:61': ('by_hand', 'x')})
            (self.moves.work / '61/shut.json').unlink()
            [(key, _, how, text)] = self.host.told
            self.assertEqual((key, how, '100:9' in text, 'T9' in text), ('100:61', 'blocked', False, False), text)

    def test_whoever_operates_is_told_of_a_person_who_could_not_be_told(self):
        said, flagged = {'off': True, 'held': [], 'stays': ['100:60']}, self.host.flagged
        self.host.flagged = lambda what, *a: said if what == 'held' else [] if what == 'moves' else flagged(what, *a)
        self.host.conf['moves'] = {**self.moves.conf, 'text': {'100:60': 'a decision'}}
        for ago, person, told in ((10, True, 0), (1900, True, 1), (1900, False, 0)):
            said['held'] = [{'conversation': '100:60', 'person': person, 'since': (time.time() - ago) * 1000, 'seq': 1, 'at': 1, 'dedup': 'tg:1'}]
            self.moves, self.host.troubles = Moves(self.host, open_topic), []
            self.moves.measure = lambda *_: None
            self.moves.tick()
            self.assertEqual(sum('they were not told yet' in t for t in self.host.troubles), told, (ago, person))

    def test_two_causes_that_take_turns_are_each_said_once(self):
        self.sleeps(t60=5)
        for name in ('host', 'room', 'host', 'room'):
            self.moves.shut({'100:60': (name, 'x')})
        self.assertEqual((len(self.host.posted), len(self.host.woken)), (2, 2))

    def test_what_is_promised_is_what_happens(self):
        self.sleeps(t62=5)
        self.moves.leave()
        self.assertIn('writing again does not open it', self.host.posted[0])
        self.assertNotIn('If you write again', self.host.posted[0])
        self.assertIn('Nobody but you opens it', self.host.woken[0][1])
        # Switched on again since the tick began: the old engine answers.
        self.host.off, self.moves.off = False, True
        self.moves.shut({'100:60': ('room', 'x')})
        self.assertEqual(len(self.host.posted), 1)
        self.moves.after(self.record(60, state='aborted', scenario=None, slept=True, tries=1, why='x', seq=5), {'id': 'hv'})
        self.assertIn('I tried to move this Topic', self.host.posted[-1])
        self.assertEqual(len(self.host.woken), 1)

    def test_one_that_slept_and_failed_is_tried_again_so_many_times_and_at_a_message_or_class_go(self):
        self.verdict('100:60')
        ago = lambda seconds, **more: self.record(60, state='aborted', scenario=None, slept=True, seq=5, ended=time.time() - seconds, **more)  # noqa: E731
        self.sleeps(t60=5)
        for seconds, tries, now in ((10, 1, False), (301, 1, True), (301, 2, False), (1801, 2, True), (80000, 3, False)):
            ago(seconds, tries=tries)
            self.assertEqual(self.moves.again('100:60'), now, (seconds, tries))
        self.moves.classes = [{'class': 'class:a', 'went': (time.time() - 100) * 1000}]
        self.assertTrue(self.moves.again('100:60'), 'somebody let its class go on since')
        self.moves.classes = []
        self.sleeps(t60=6)
        self.assertTrue(self.moves.again('100:60'), 'another message')
        self.moves.held = {}
        self.assertTrue(self.moves.again('100:60'), 'nobody waits: its next message tries')
        # The old engine is on: a day, or the next release, which may have repaired what did not let it move.
        self.moves.off = False
        self.assertFalse(self.moves.again('100:60'))
        for before in ({'release': 'core-before'}, {'release': None}):
            ago(10, tries=1, **before)
            self.assertTrue(self.moves.again('100:60'), before)

    def asked(self, **last):
        """Another conversation commissioned something to these, and the person wrote nothing there."""
        self.moves.off = True
        now = int(time.time() * 1000)
        self.moves.held.update({f'100:{t[1:]}': {'since': n, 'seq': n, 'at': n, 'dedup': f'instruction:i{n}', 'person': False, 'stopped': False,
                                                 'asked': [{'id': f'o{n}', 'name': 'Integradora', 'requester': '100:9', 'at': now}]} for t, n in last.items()})

    def test_a_commission_opens_one_after_the_ones_where_the_person_waits(self):
        self.asked(t60=1)
        waits = {'100:61': {'since': 5, 'seq': 5, 'at': 5, 'dedup': 'tg:5', 'person': True, 'asked': []}}
        self.moves.held.update(waits)
        self.moves.leave()
        self.assertEqual((self.measured, self.host.given), (['100:61'], ['100:61']), 'the person, though they wrote later')
        # One that has leave for a commission does not hold back the measure of one where the person waits.
        self.measured.clear()
        (self.moves.work / '61/verdict.json').unlink()
        self.verdict('100:60')
        self.moves.leave()
        self.assertEqual(self.measured, ['100:61'])
        # And one that was measured before goes before one of a commission that never was.
        self.verdict('100:61', moves=False, why='x', at=1)
        (self.moves.work / '60/verdict.json').unlink()
        self.measured.clear()
        self.moves.leave()
        self.assertEqual(self.measured, ['100:61'])

    def test_whoever_asked_reads_why_it_does_not_open_and_the_person_nothing(self):
        self.moves.measure = lambda key, _: self.verdict(key, moves=False, why='its acceptance report did not pass: ...', seq=self.moves.held[key]['seq'], person=False)
        self.asked(t60=5, t61=6, t62=7)
        self.moves.held['100:61']['stopped'] = True
        for _ in range(4):
            self.moves.leave()
        self.assertEqual(self.host.posted, [], 'nobody wrote there')
        self.assertEqual(sorted((key, name, how) for key, name, how, _ in self.host.told), [('100:60', 'lacks', 'blocked'), ('100:61', 'stopped', 'blocked'), ('100:62', 'by_hand', 'blocked')])
        self.assertEqual([part in text for (_, _, _, text), part in zip(sorted(self.host.told), ('does not have ready yet', 'only their /resume', 'moved by hand'))], [True] * 3)
        self.assertEqual(len(self.host.woken), 2, 'a Stop has nothing to repair')
        self.assertNotIn('the person wrote in', ''.join(text for _, text in self.host.woken))
        # Another commission is told too, and measured again; the same one is not.
        self.asked(t60=9)
        for _ in range(3):
            self.moves.leave()
        self.assertEqual(len(self.host.told), 4)

    def test_one_that_was_stopped_is_never_measured_nor_given_leave_for_a_commission(self):
        self.asked(t60=5)
        self.moves.held['100:60']['stopped'] = True
        self.verdict('100:60')
        self.verdict('100:61')
        self.moves.leave()
        self.assertEqual((self.host.given, self.measured), (['100:61'], []))

    def test_what_may_end_by_itself_does_not_block_a_commission_at_once(self):
        self.asked(t60=5)
        self.moves.shut({'100:60': ('room', 'no memory')})
        self.moves.held['100:60']['asked'][0]['at'] -= 1000 * (move_topic.LOOKS + 1)
        for _ in range(2):
            self.moves.shut({'100:60': ('room', 'no memory')})
        self.assertEqual([(name, how) for _, name, how, _ in self.host.told], [('room:waits', 'waits'), ('room', 'blocked')])

    def test_a_commission_whose_move_failed_is_tried_as_often_as_a_message(self):
        self.verdict('100:60')
        self.asked(t60=5)
        ago = lambda seconds, **more: self.record(60, state='aborted', scenario=None, slept=True, seq=5, person=False, asked=self.moves.held['100:60']['asked'], ended=time.time() - seconds, why='x', **more)  # noqa: E731
        for seconds, tries, now in ((10, 1, False), (301, 1, True), (301, 2, False), (1801, 2, True), (80000, 3, False)):
            r = ago(seconds, tries=tries)
            self.assertEqual(self.moves.again('100:60'), now, (seconds, tries))
            for _ in range(2):
                self.moves.after(r, {'id': 'hv'})
        self.assertEqual([(name, how) for _, name, how, _ in self.host.told][-1], ('hv', 'blocked'))
        self.assertEqual({(name, how) for _, name, how, _ in self.host.told}, {('hv:waits', 'waits'), ('hv', 'blocked')})
        self.assertEqual(self.host.posted, [])
        self.asked(t60=6)
        self.assertTrue(self.moves.again('100:60'), 'another commission')
        self.asked(t60=5)
        self.moves.held['100:60'].update(person=True, seq=2)
        self.assertTrue(self.moves.again('100:60'), 'a message, though it is counted apart')

    def test_one_that_a_commission_opened_says_so_and_is_well_with_the_first_word_on_it(self):
        with contextlib.closing(sqlite3.connect(self.at / 'flag')) as db, db:
            db.executescript("CREATE TABLE obligations(id, state); CREATE TABLE obligation_events(obligation, kind); INSERT INTO obligations VALUES('o5', 'open')")
        self.asked(t60=5)
        more = {'person': False, 'asked': self.moves.held['100:60']['asked'], 'dedup': 'instruction:i5'}
        self.assertEqual(self.proved(1, **more), 'runs', 'an answer to something else')
        self.assertEqual(self.proved(0, ended=1, **more), 'failed')
        self.host.stops.clear()
        with contextlib.closing(sqlite3.connect(self.at / 'flag')) as db, db:
            db.execute("UPDATE obligations SET state = 'withdrawn'")
        self.assertEqual((self.proved(0, turn='finished', **more), self.host.stops), ('untested', []), 'withdrawn meanwhile: no failure of its class')
        self.host.obligations = [{'emitted_by': 'new', 'obligation': {'id': 'o5', 'executor': '100:60'}}]
        self.assertEqual(self.proved(0, **more), 'passed')
        for _ in range(2):
            self.moves.after(json.loads((self.at / 'daimon-t60/move.json').read_text()), {'at': 1000})
        self.assertEqual(self.host.posted, ['This Topic was asleep; a commission of #Integradora opened it.'])
        self.assertIn('a commission of #Integradora', self.moves.seed({**more, 'goals': []}, Last(None)))

    def begins(self, cause, waits=None):
        """One tick on a move that the Gateway began by `cause`, with `waits` in the queue by then. What it did: the record, and whether it moved.
        The store ends a move, at its first step, when nothing of what began it waits any more."""
        self.host.off, self.host.held = True, [waits] if waits else []
        self.host.begun, moved = {'id': 'hv', 'conversation': KEY, 'state': 'begun', 'at': time.time() * 1000, 'cause': cause}, []
        flagged, waiting = self.host.flagged, {a['id'] for a in (waits or {}).get('asked', ())}

        def asks(what, *args):
            if what == 'renew' and not cause['person'] and not waiting & {a['id'] for a in cause['asked']}:
                self.host.begun.update(state='aborted', reason='withdrawn')
                raise open_topic.Broken('flag renew: no handover hv is in progress')
            if what == 'renew':
                moved.append(args)
                raise Stays('far enough')
            return flagged(what, *args)

        def run(*args, **_):  # the abort of the store
            self.host.begun.update(state='aborted', reason=args[-1])
            return done()
        with mock.patch.object(self.host, 'flagged', asks), mock.patch.object(open_topic, 'run', run), contextlib.redirect_stdout(None):
            self.assertTrue(self.moves.tick())
        return json.loads((self.at / 'daimon-t60/move.json').read_text()), bool(moved)

    def cause(self, *ids, person=False):
        return {'conversation': KEY, 'person': person, 'asked': [{'id': i, 'name': 'Integradora', 'requester': '100:9', 'at': 5} for i in ids], 'seq': 5, 'at': 5,
                'since': 5, 'stopped': False, 'dedup': 'tg:5' if person else f'instruction:{ids[-1]}'}

    def test_what_began_a_move_is_what_began_it_and_not_what_waits_later(self):
        for began, waits in ((self.cause('o5'), self.cause('o5', 'o9')), (self.cause('o5', 'o6'), self.cause('o6')), (self.cause('o5'), {**self.cause('o5'), 'person': True, 'dedup': 'tg:9', 'seq': 9}),
                             (self.cause(person=True), {**self.cause(person=True), 'dedup': 'tg:9', 'seq': 9}), (self.cause('o5', person=True), None)):
            r, moved = self.begins(began, waits)
            self.assertTrue(moved)
            self.assertEqual({k: r[k] for k in ('person', 'asked', 'dedup', 'seq')}, {k: began[k] for k in ('person', 'asked', 'dedup', 'seq')})
            (self.at / 'daimon-t60/move.json').unlink()

    def test_a_commission_withdrawn_before_it_opens_moves_nothing_and_is_nobodys_failure(self):
        # With nothing else there, or with what came since, that will open it by itself.
        for waits in (None, self.cause('o9'), {**self.cause(person=True), 'dedup': 'tg:9'}):
            r, moved = self.begins(self.cause('o5'), waits)
            self.assertEqual((moved, r['state'], r['person'], [a['id'] for a in r['asked']], r['why']), (False, 'aborted', False, ['o5'], 'withdrawn'))
            self.moves.after(r, self.host.begun)
            self.assertEqual((self.host.posted, self.host.told, self.host.woken, self.host.stops, r['cleared']), ([], [], [], [], False))
            if waits:
                self.moves.held = {KEY: {**waits, 'seq': 9}}
                self.assertTrue(self.moves.again(KEY), 'what came since is tried now')
            (self.at / 'daimon-t60/move.json').unlink()

    def test_a_move_that_nothing_is_known_to_have_begun_does_not_go_on_as_the_persons(self):
        """One that a Gateway began before it kept what began it: only words of the person moved a Topic then, and they are still there."""
        r, moved = self.legacy(None)
        self.assertEqual((moved, r['state'], r['person'], self.host.posted, self.host.woken, self.host.stops), (False, 'aborted', False, [], [], []))
        r, moved = self.legacy({**self.cause(person=True)})
        self.assertEqual((moved, r['person'], r['dedup']), (True, True, 'tg:5'))

    def legacy(self, waits):
        with contextlib.suppress(FileNotFoundError):
            (self.at / 'daimon-t60/move.json').unlink()
        self.host.off, self.host.held = True, [waits] if waits else []
        self.host.begun, moved = {'id': 'hv', 'conversation': KEY, 'state': 'begun', 'at': time.time() * 1000}, []
        with mock.patch.object(open_topic, 'run', lambda *a, **_: (self.host.begun.update(state='aborted', reason=a[-1]), done())[1]), \
                mock.patch.object(self.moves, 'move', lambda *a: moved.append(a)), contextlib.redirect_stdout(None):
            self.moves.tick()
        return json.loads((self.at / 'daimon-t60/move.json').read_text()), bool(moved)

    def ledger(self, **states):
        """The ledger of the store: {obligation: its state}."""
        (self.at / 'flag').unlink(missing_ok=True)
        with contextlib.closing(sqlite3.connect(self.at / 'flag')) as db, db:
            db.executescript('CREATE TABLE obligations(id, state); CREATE TABLE obligation_events(obligation, kind)')
            db.executemany('INSERT INTO obligations VALUES(?, ?)', states.items())

    def test_only_the_word_on_what_opened_it_proves_it(self):
        word = lambda id, by='new': {'emitted_by': by, 'obligation': {'id': id, 'executor': KEY}}  # noqa: E731
        one, two = ({'person': False, 'asked': self.cause(*ids)['asked'], 'dedup': 'instruction:x'} for ids in (('o5',), ('o5', 'o6')))
        self.ledger(o5='open', o6='open', o7='open')
        # The word on another obligation of the same Topic, or of whoever opens the Topics on this one, says nothing of it.
        for said in ([word('o7')], [word('o5', 'old')], [word('o7'), word('o5', 'old')]):
            self.host.obligations = said
            self.assertEqual((self.proved(0, **one), self.host.stops), ('runs', []))
            self.assertEqual(self.proved(0, ended=1, **one), 'failed')
            self.host.stops.clear()
        # Several opened it: the word on one is enough, also with the other withdrawn, and one that is left is still owed one.
        for states, said, want in (({'o5': 'open', 'o6': 'open'}, ['o6'], 'passed'), ({'o5': 'withdrawn', 'o6': 'open'}, ['o6'], 'passed'), ({'o5': 'withdrawn', 'o6': 'open'}, [], 'failed'),
                                   ({'o5': 'withdrawn', 'o6': 'withdrawn'}, [], 'untested'), ({'o5': 'withdrawn', 'o6': 'withdrawn'}, ['o7'], 'untested')):
            self.ledger(o7='open', **states)
            self.host.obligations = [word(o) for o in said]
            self.assertEqual(self.proved(0, ended=1, **two), want, (states, said))
            self.assertEqual(bool(self.host.stops), want == 'failed')
            self.host.stops.clear()

    def test_an_opening_that_fails_with_its_commission_withdrawn_stops_no_class(self):
        more = {'person': False, 'asked': self.cause('o5')['asked'], 'dedup': 'instruction:o5'}
        self.ledger(o5='withdrawn')
        self.assertEqual((self.proved(0, state='failed', **more), self.host.stops), ('untested', []))
        # Not even its core is there.
        (self.at / 'daimon-t60/core/core.sqlite').unlink()
        r = self.record(60, **more)
        self.moves.prove(r, {'at': 1000})
        self.assertEqual((r['scenario'], self.host.stops), ('untested', []))
        # While it is owed an answer, it is a failure like any other.
        self.ledger(o5='open')
        self.assertEqual(self.proved(0, state='failed', **more), 'failed')
        self.assertIn('commission that opened it', self.host.stops[0][1])

    def gateway(self, release='release'):
        """The Gateway that runs, whose release is not where gateway.toml is."""
        reader = self.at / release / move_topic.READER
        reader.parent.mkdir(parents=True, exist_ok=True)
        reader.touch()
        (self.at / release / 'daimon-gateway').touch()
        self.host.conf['gateway_program'] = str(self.at / release / 'daimon-gateway')
        self.moves = Moves(self.host, open_topic)
        return reader

    def test_what_belongs_to_the_release_of_the_gateway_is_looked_for_beside_its_program(self):
        reader = self.gateway()
        self.assertEqual(self.moves.reader(), reader)
        (self.at / 'bin').mkdir()
        (self.at / 'bin/gateway').symlink_to(self.at / 'release/daimon-gateway')
        self.host.conf['gateway_program'] = str(self.at / 'bin/gateway')
        self.assertEqual(Moves(self.host, open_topic).reader().resolve(), reader.resolve(), 'also through a link to the program alone')
        reader.unlink()
        # One beside gateway.toml is of who knows which release.
        beside = self.at / move_topic.READER
        beside.parent.mkdir(parents=True)
        beside.touch()
        with self.assertRaises(Stays) as said:
            self.moves.reader()
        self.assertIn(str(reader), str(said.exception))
        self.assertEqual(Moves.plain(str(said.exception)), 'host')

    def test_without_its_name_the_program_is_the_one_that_runs_with_this_gateway_toml(self):
        with self.assertRaises(move_topic.Passes) as said:
            _ = self.moves.program
        self.assertIn(str(self.at / 'gateway.toml'), str(said.exception))
        waits = self.at / 'waits'
        waits.mkdir()
        os.mkfifo(waits / 'gateway.toml')
        self.moves.gateway = waits / 'gateway.toml'
        p = subprocess.Popen(['/bin/cat', str(waits / 'gateway.toml')])
        self.addCleanup(lambda: (p.kill(), p.wait()))
        for _ in range(100):
            with contextlib.suppress(move_topic.Passes):
                return self.assertEqual(self.moves.program.resolve(), pathlib.Path('/bin/cat').resolve())
            time.sleep(0.05)
        self.fail('it is not found')

    def crossing(self, last='codex', session='s1', **more):
        n = {'harness': 'claude', 'model': 'opus', 'effort': None, 'temporary': None, 'seed': None, 'unread': None, **more}
        self.moves.next = lambda _: n
        return self.moves.opens(KEY, Last(last and 5, last, session))

    def test_it_opens_on_what_the_gateway_would_use_next_and_what_was_said_crosses(self):
        entry = {'conversation': {'harness': 'claude'}, 'adapter': {'program': 'p', 'args': ['--option', 'model=theirs']}}
        models = {'theirs': entry, 'codexs': {**entry, 'conversation': {'harness': 'codex'}}}
        self.host.entry = {'conversation': {'harness': 'antigravity'}}
        patched = mock.patch.object(open_topic, 'Model', lambda name: type('M', (), {'name': name, 'entry': models[name]})())
        patched.start()
        self.addCleanup(patched.stop)
        self.moves.conf['models'].update({'claude': 'theirs', 'codex': 'codexs'})
        # The same one: its settings are those of its model, as they were, and its transcript is looked for later.
        harness, model, crosses = self.crossing('claude')
        self.assertEqual((harness, model.entry, crosses), ('claude', entry, {'last': 'claude', 'session': 's1', 'source': None, 'seed': None, 'same': True}))
        # One that never had a turn: what the Gateway has for it, and with no model of that one, like a new one, if that opens there.
        self.assertEqual(self.crossing(None, None)[::2], ('claude', None))
        self.moves.off, self.host.conf['model'] = True, 'theirs'
        with self.assertRaisesRegex(Stays, 'has it go on in muse.*a new one opens on claude'):
            self.crossing(None, None, harness='muse')
        self.moves.off = False
        # Another one, both ways.
        rollouts = self.at / 'sessions'
        self.moves.known['transcripts']['codex'] = [str(rollouts)]
        with contextlib.closing(sqlite3.connect(self.at / 'old')) as db, db:
            db.execute("INSERT INTO turns(id, session_id, status, native_thread_id) VALUES(5, 60, 'completed', 's1')")
        with self.assertRaisesRegex(Stays, 'last turn was on codex.*go on in claude.*handed over whole.*moves.transcripts of codex'):
            self.crossing()
        at = rollouts / '2026/12/28/rollout-x-s1.jsonl'
        at.parent.mkdir(parents=True)
        at.touch()
        harness, model, crosses = self.crossing(seed='prepared')
        self.assertEqual((harness, model.entry['adapter']['args']), ('claude', ['--option', 'model=opus']))
        self.assertEqual(crosses, {'last': 'codex', 'session': 's1', 'source': str(at), 'seed': 'prepared'})
        self.assertEqual(entry['adapter']['args'], ['--option', 'model=theirs'], 'the model itself is not touched')
        project = self.at / 'claude/project'
        project.mkdir(parents=True)
        (project / 's1.jsonl').touch()
        harness, model, crosses = self.crossing('claude', harness='codex', model=None)
        self.assertEqual((harness, model.name, crosses['source']), ('codex', 'codexs', str(project / 's1.jsonl')))
        # What is refused, and why.
        for why, last, more in (('nothing here reads the transcripts of muse', 'muse', {}), ('some turns only .4 are left', 'codex', {'temporary': 4}),
                                ('no Topic is named as the model of one of goose', 'codex', {'harness': 'goose'})):
            with self.assertRaisesRegex(Stays, why):
                self.crossing(last, **more)
        self.moves.conf['models']['claude'] = 'codexs'
        with self.assertRaisesRegex(Stays, 'codexs, which is named as the model of it .moves.models., runs on codex'):
            self.crossing()

    def named(self, *models, off=False):
        """Topics that others are made like: (its name, its harness, the arguments of its adapter)."""
        made = {name: {'being': 'b', 'conversation': {'harness': harness}, 'adapter': {'program': 'p', 'args': list(args)}} for name, harness, *args in models}
        patched = mock.patch.object(open_topic, 'Model', lambda name: type('M', (), {'name': name, 'entry': made[name]})())
        patched.start()
        self.addCleanup(patched.stop)
        self.moves.off = off
        return made

    def test_of_several_copies_the_one_that_has_the_others_whole_is_taken_and_never_the_newest_for_that(self):
        """The goal and the history are of the same one."""
        row = lambda n, **more: json.dumps({'sessionId': 's1', 'n': n, **more}) + '\n'  # noqa: E731
        whole, start, other = ''.join(map(row, range(4))), ''.join(map(row, range(2))), row(0) + row(9)
        asked = []
        for last, name in (('claude', 'project/s1.jsonl'), ('codex', '2026/12/28/rollout-x-s1.jsonl')):
            roots = [self.at / f'{last}-{n}' for n in 'abc']
            self.moves.known['transcripts'][last] = [str(root) for root in roots]

            def put(*texts, roots=roots, name=name):
                for n, (root, text) in enumerate(zip(roots, texts, strict=False)):
                    path = root / name
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_text(text)
                    os.utime(path, (1000 + n, 1000 + n))  # the last one is the newest
                return [root / name for root in roots]
            for texts, at in (((whole, start), 0), ((start, whole), 1), ((whole, start + '{"sess'), 0), ((whole, row(0) + row(2)), 0)):
                paths = put(*texts)
                self.assertEqual(self.moves.source('turned', last, 's1'), paths[at], (last, texts))
            self.assertEqual(self.moves.source('turned', last, 's1').read_text(), put(whole, whole)[0].read_text(), 'the same twice is one')
            for texts in ((whole, other), (other, whole), (whole, start, other)):
                put(*texts)
                with self.assertRaisesRegex(Stays, 'copies of the transcript.*neither has the other whole'):
                    self.moves.source('turned', last, 's1')
        # The goal: read where the history is, and not at all where nobody knows which one that is.
        self.gateway()
        self.moves.known['transcripts']['claude'] = [str(self.at / f'claude-{n}') for n in 'ab']
        self.moves.continuity = lambda *_: {'gateway': None, 'native': {'harness': 'claude', 'session': 's1'}, 'reads': {}, 'unread': 'x', 'sessions': ['s1']}
        self.moves.t = type('T', (), {'run': staticmethod(lambda *a, **k: asked.append(a[4]) or done(0, json.dumps({'s1': {'goal': None}})))})
        for n, text in (('a', whole), ('b', start)):
            (self.at / f'claude-{n}/project/s1.jsonl').write_text(text)
        os.utime(self.at / 'claude-b/project/s1.jsonl')
        os.utime(self.at / 'claude-a/project/s1.jsonl', (1, 1))
        self.moves.goals(KEY)
        self.assertEqual(asked, [self.at / 'claude-a'])
        (self.at / 'claude-b/project/s1.jsonl').write_text(other)
        with self.assertRaisesRegex(Stays, 'neither has the other whole'):
            self.moves.goals(KEY)
        self.assertEqual(len(asked), 1)

    GIVEN = ('--option', 'model=theirs', '--option', 'effort=high', '--option', 'pool=x', '--plugin', 'y')

    def two(self):
        made = self.named(('of-claude', 'claude', *self.GIVEN), ('of-codex', 'codex', *self.GIVEN), off=True)
        self.host.entry, self.host.conf['model'] = {'conversation': {'harness': 'claude'}}, 'of-claude'
        self.moves.conf['models'].update({'claude': 'of-claude', 'codex': 'of-codex'})
        return made, self.moves.conf['models']

    def test_it_opens_on_no_other_harness_than_the_one_the_memory_is_told(self):
        made, models = self.two()
        models[KEY] = 'of-codex'
        # Its own template runs on another harness: it would open there, and be looked for by the memory here.
        for last in (None, 'claude'):
            with self.assertRaisesRegex(Stays, 'of-codex, which is named as the model of it .moves.models., runs on codex'):
                self.crossing(last, None if last is None else 's1')
        del models[KEY]
        harness, model, crosses = self.crossing(None, None, effort='medium')
        self.assertEqual((harness, model.entry['conversation']['harness'], crosses), ('claude', 'claude', None))

    def test_the_model_and_the_effort_are_what_the_gateway_says_and_nothing_where_it_says_nothing(self):
        made, _ = self.two()
        rollout = self.at / 'sessions/rollout-x-s1.jsonl'
        rollout.parent.mkdir()
        rollout.touch()
        self.moves.known['transcripts']['codex'] = [str(rollout.parent)]
        self.assertEqual(self.crossing()[1].entry['adapter']['args'], ['--option', 'pool=x', '--plugin', 'y', '--option', 'model=opus'], 'also of one that crosses')
        model = self.crossing(None, None, effort='medium')[1]
        self.assertEqual(model.entry['adapter']['args'], ['--option', 'pool=x', '--plugin', 'y', '--option', 'model=opus', '--option', 'effort=medium'])
        # What the Gateway does not set is not set, and what it could not read is not taken for that.
        self.assertEqual(self.crossing(None, None, model=None)[1].entry['adapter']['args'], ['--option', 'pool=x', '--plugin', 'y'])
        with self.assertRaisesRegex(Stays, 'the profile of its worker'):
            self.crossing(None, None, unread='the profile of its worker cannot be read')
        with self.assertRaisesRegex(Stays, 'some turns only'):
            self.crossing(None, None, temporary=3)
        self.assertEqual(made['of-claude']['adapter']['args'], list(self.GIVEN), 'the model itself is not touched')
        # The same harness as its last turn: nothing of that is asked, and its settings are those of its model.
        self.assertEqual(self.crossing('claude', unread='x', temporary=3)[1].entry, made['of-claude'])

    def test_without_a_model_named_only_one_that_never_had_a_turn_opens_like_a_new_one(self):
        made, models = self.two()
        models.clear()
        self.host.entry, self.host.conf['model'] = {'conversation': {'harness': 'codex'}}, 'of-codex'
        harness, model, _ = self.crossing(None, None, harness='codex')
        self.assertEqual((harness, model.entry), ('codex', made['of-codex']))
        with self.assertRaisesRegex(Stays, 'has it go on in claude: no Topic is named as the model of one of claude .moves.models., and a new one opens on codex'):
            self.crossing(None, None)
        with self.assertRaisesRegex(Stays, 'no Topic is named as the model of one of codex'):
            self.crossing('claude', harness='codex')

    def cell(self, turn, last, to, named, off):
        """What a measure of KEY says: (it moves, on which harness, like which Topic, with which model, what its last turn was on if that crosses) or why not.
        `turn`: None | (status, left a native session); `last`: the harness of it; `to`: the one the Gateway has for the next."""
        release = self.at / 'release'
        if not release.exists():
            (release / 'adapters').mkdir(parents=True)
            (release / 'adapters/claude').symlink_to(REPO / 'adapters/claude')
            (release / 'daimon-gateway').touch()
        self.host.conf['gateway_program'] = str(release / 'daimon-gateway')
        self.moves = moves = Moves(self.host, open_topic)
        moves.off = off
        moves.conf['models'] = {to: f'of-{to}'} if named else {}
        moves.known['transcripts'].update({h: [str(self.at / f'native-{h}')] for h in ('claude', 'codex')})
        status, receipt = turn or (None, False)
        with contextlib.closing(sqlite3.connect(self.at / 'old')) as db, db:
            db.execute('DELETE FROM turns')
            if turn:
                db.execute("INSERT INTO turns VALUES(5, 60, ?, 'Where is the well?', ?, '2026-12-28T10:00:00+00:00', '2026-12-28T10:01:00+00:00', ?, ?)",
                           (status, 'Behind the barn.' if status == 'completed' else None, NATIVE if receipt else None, last))
        said = [('user', 'Where is the well?'), ('assistant', 'Behind the barn.')][:2 if status == 'completed' else 1]
        for harness, name, line in (('claude', f'project/{NATIVE}.jsonl', lambda role, text: {'type': role, 'sessionId': NATIVE, 'timestamp': '2026-12-28T10:00:30Z', 'message': {'role': role, 'content': text}}),
                                    ('codex', f'rollout-x-{NATIVE}.jsonl', lambda role, text: {'type': 'response_item', 'timestamp': '2026-12-28T10:00:30Z', 'payload': {'type': 'message', 'role': role, 'content': [{'text': text}]}})):
            path = self.at / f'native-{harness}' / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(''.join(json.dumps(line(*x)) + '\n' for x in said))
        moves.continuity = lambda *_: {'gateway': None, 'native': {'harness': last, 'session': NATIVE} if receipt else None, 'reads': {} if last == 'claude' or not receipt else {NATIVE: {'goal': None}}, 'unread': None,
                                       'sessions': [NATIVE] if last == 'claude' and receipt else []}
        moves.next = lambda _: {'harness': to, 'model': 'chosen', 'effort': None, 'temporary': None, 'seed': None, 'unread': None}
        staged = []
        self.host.entries, self.host.stage = dict, lambda name, at, record, model, _: staged.append(model)
        moves.memory = mock.MagicMock()
        moves.report, moves.bundle, moves.closes = lambda *_: {'class': 'class:a'}, lambda *_: {}, lambda *_: {}
        moves.measure(KEY, 'T')
        v = moves.verdict(KEY)
        if not v['moves']:
            return v['why']
        args = staged[0].entry['adapter']['args']
        self.assertEqual({c.args[4] for c in moves.memory.takes.call_args_list}, {v['harness']}, 'the memory looks where it opens')
        self.assertEqual(staged[0].entry['conversation']['harness'], v['harness'])
        return v['harness'], staged[0].name, args[1], v.get('last_harness')

    def test_every_kind_of_last_turn_with_every_next_harness_and_template_and_the_old_engine_on_and_off(self):
        self.named(*((f'of-{h}', h, '--option', 'model=theirs') for h in ('claude', 'codex')), ('general', 'antigravity', '--option', 'model=general'))
        self.host.entry, self.host.conf['model'] = {'being': 'b', 'conversation': {'harness': 'antigravity'}}, 'general'
        none, lacks = 'it has no native session in the old engine', 'no Topic is named as the model of one of {} (moves.models)'
        for last, other in (('codex', 'claude'), ('claude', 'codex')):
            for turn, same, named, off in itertools.product((None, ('failed', False), ('cancelled', False), ('failed', True), ('completed', True)), (True, False), (True, False), (True, False)):
                to = last if same else other
                if turn and turn[1]:  # it left a session: the old engine on or off is the same
                    want = (lacks.format(to) if not named else (to, f'of-{to}', 'model=theirs', None) if same else (to, f'of-{to}', 'model=chosen', last) if turn[0] == 'completed'
                            else (to, f'of-{to}', 'model=chosen', last))
                elif not off:  # the old engine goes on with it
                    want = none
                elif named:
                    want = (to, f'of-{to}', 'model=chosen', None)
                elif turn is None:
                    want = f'the Gateway has it go on in {to}: {lacks.format(to)}, and a new one opens on antigravity'
                else:
                    want = f'it has turns in the old engine and none left a native session, and the Gateway has it go on in {to}: {lacks.format(to)}'
                with self.subTest(turn=turn, last=last, to=to, named=named, off=off):
                    self.assertEqual(self.cell(turn, last, to, named, off), want)

    def test_a_session_that_does_not_say_its_harness_is_not_taken_for_none(self):
        self.moves.off, self.moves.continuity = True, lambda *_: {'gateway': None, 'native': {'harness': None, 'session': NATIVE}, 'reads': {}, 'unread': 'the session does not say its harness', 'sessions': []}
        with self.assertRaisesRegex(Stays, 'does not say its harness'):
            self.moves.goals(KEY)

    def crossed(self, turn, last='codex', to='claude', named_by=None, transcript=True, last_answer=None, before=(), after=()):
        """(its seed, the files that it names) of KEY after `cell`. `named_by`: what names its session, if not its turn."""
        self.named(*((f'of-{h}', h, '--option', 'model=theirs') for h in ('claude', 'codex')))
        self.cell(turn, last, to, True, True)
        with contextlib.closing(sqlite3.connect(self.at / 'old')) as db, db:
            db.execute('UPDATE sessions SET last_assistant_text = ? WHERE id = 60', (last_answer,))
            for n, (status, said) in [*enumerate(before, -9), *enumerate(after, 900)]:
                db.execute("INSERT INTO turns(id, session_id, status, prompt, assistant_text, started_at) VALUES(?, 60, ?, 'And?', ?, '')", (n, status, said))
            if named_by:
                db.execute('UPDATE turns SET native_thread_id = NULL')
                db.executemany('UPDATE sessions SET codex_thread_id = ? WHERE id = ?', [(NATIVE, s) for s in named_by])
        if transcript is not True:
            path = self.at / f'native-codex/rollout-x-{NATIVE}.jsonl'
            path.unlink() if transcript is None else path.write_text(transcript)
        for f in self.at.glob('handover-hv.*'):
            f.unlink()
        read, _, _, _ = self.moves.goals(KEY)
        harness, _, crosses = self.moves.opens(KEY, read)
        crosses = self.moves.history(KEY, read, crosses, self.at / 'handover-hv')
        seed = Moves.seed({'goals': []}, read, crosses and {**crosses, 'harness': harness})
        files = {p.name.removeprefix('handover-hv.'): p.read_text() for p in self.at.glob('handover-hv.*')}
        for name in files:
            self.assertIn(f'handover-hv.{name}', seed, 'nothing is left that nobody is told of')
        return seed, files

    def test_a_history_with_no_answer_crosses_with_what_there_is_and_says_so(self):
        """One that failed in its last session has what it was given there, and what the Gateway kept, also from before."""
        for status in ('failed', 'cancelled'):
            seed, files = self.crossed((status, True))
            self.assertIn('its transcript has no answer', seed)
            self.assertIn('What has no answer there got none from you', seed)
            self.assertNotIn('the last things that were said', seed)
            self.assertEqual([name for name in sorted(files) if 'Where is the well?' in files[name]], ['previous.md', 'turns.md'])
            self.assertIn('It has no answer.', files['turns.md'])
            self.assertTrue(self.moves.verdict(KEY)['moves'])
        # One that the Gateway has as completed was answered: that transcript is not whole.
        with self.assertRaisesRegex(Stays, 'its transcript has 1 messages and 0 answers'):
            self.crossed(('completed', True), transcript=(self.at / f'native-codex/rollout-x-{NATIVE}.jsonl').read_text())
        # One with an answer is as before.
        seed, files = self.crossed(('completed', True))
        self.assertIn('word for word (1 and 1)', seed)
        self.assertEqual(list(files), ['previous.md'])

    ONLY = 'In the barn.'
    NEUTRAL = ('It may also be in the history that you have, and then it is the same one. Whether its person received it is not known: '
               'do not say that they did, nor that they did not, and give it to them if it turns out that they do not know it.')

    @staticmethod
    def rollout(*said):
        return ''.join(json.dumps({'type': 'response_item', 'timestamp': 'T', 'payload': {'type': 'message', 'role': role, 'content': [{'text': text}]}}) + '\n' for role, text in said)

    def apart(self, seed, files, *beside):
        """That the answer that no turn has is in a file of its own, once, and what the Topic is told of it."""
        self.assertEqual(sorted(files), sorted(['answer.md', *beside]))
        self.assertEqual(files['answer.md'], f'### The last answer that the Gateway has for this conversation\n\n{self.ONLY}\n')
        self.assertEqual((seed.count('.answer.md'), seed.count(self.NEUTRAL)), (1, 1))
        self.assertNotRegex(seed, 'delivery|never have received|when you next talk|got none from you')

    def test_the_last_answer_that_no_turn_has_crosses_alone_whatever_its_transcript_has(self):
        """Of SabioAstra: a turn completed with its answer and the next one failed, on a session whose transcript ends before that answer, or has it as it writes it."""
        asked = [('user', 'Where is the well?'), ('assistant', 'Behind the barn.'), ('user', 'And the rake?')]
        for to, (name, transcript, beside) in itertools.product(('claude', 'codex'), (
                ('without it', self.rollout(*asked), ['previous.md']), ('with it', self.rollout(*asked, ('assistant', self.ONLY)), ['previous.md']),
                ('with a part of it', self.rollout(*asked, ('assistant', 'In the')), ['previous.md']))):
            with self.subTest(name, to=to):
                self.apart(*self.crossed(('failed', True), to=to, before=[('completed', 'Behind the barn.')], last_answer=self.ONLY, transcript=transcript), *beside)
                self.assertTrue(self.moves.verdict(KEY)['moves'])
        # Without a whole transcript there is no history on the same harness, and it crosses all the same.
        for name, transcript in (('no answer', self.rollout(('user', 'And the rake?'))), ('no input', self.rollout(('assistant', 'Behind the barn.'))), ('empty', ''), ('cut', self.rollout(*asked) + '{"cut'), ('absent', None)):
            with self.subTest(name, to='codex'):
                seed, files = self.crossed(('failed', True), to='codex', last_answer=self.ONLY, transcript=transcript)
                self.assertIn('was not found whole', seed)
                self.apart(seed, files)
        # The same on another one, of a session that no turn names: its turns are there.
        with self.subTest('discarded', to='claude'):
            seed, files = self.crossed(('failed', True), named_by=[60], last_answer=self.ONLY, transcript=None)
            self.apart(seed, files, 'turns.md')
            self.assertNotIn(self.ONLY, files['turns.md'])

    def test_the_last_answer_crosses_whole_where_claude_wrote_it_in_parts(self):
        """Of SabioAstra: one part of a message has the words of the last answer, and is no answer; and one answer is in several rows."""
        first, second = self.said('user', '10:00:00', 'Where is the well?'), self.said('user', '10:01:00', 'And the rake?')
        whole = f'{self.ONLY} Only there.'
        for name, text, before in (('a part of an earlier one has the same words', first + self.said('assistant', '10:00:30', self.ONLY, ' Only there.') + second, [('completed', whole)]),
                                   ('a row of an earlier one has', first + self.said('assistant', '10:00:30', self.ONLY, uuid='a') + self.said('assistant', '10:00:30', ' Only there.', uuid='b') + second, [('completed', whole)]),
                                   ('it is there in parts', second + self.said('assistant', '10:01:30', 'In ', 'the barn.'), ())):
            for to in ('claude', 'codex'):
                with self.subTest(name, to=to):
                    path, write = self.at / f'native-claude/project/{NATIVE}.jsonl', self.cell
                    with mock.patch.object(self, 'cell', lambda *a: (write(*a), path.write_text(text))):
                        seed, files = self.crossed(('failed', True), last='claude', to=to, last_answer=self.ONLY, before=before)
                    self.apart(seed, files, 'previous.md')
                    self.assertIn('And the rake?', files['previous.md'])

    def test_an_answer_that_no_turn_has_is_told_the_same_whatever_is_known_of_its_turn(self):
        with contextlib.closing(sqlite3.connect(self.at / 'old')) as db, db:
            db.execute('CREATE TABLE telegram_turn_answers(turn_id)')
        for name, before, after, receipt in (('failed', (), (), False), ('failed with its receipt', (), (), True), ('one before is without its answer', [('completed', None)], (), False),
                                             ('one completed after it', (), [('completed', 'Yes.')], False)):
            with self.subTest(name):
                with contextlib.closing(sqlite3.connect(self.at / 'old')) as db, db:
                    db.execute('DELETE FROM telegram_turn_answers')
                    db.executemany('INSERT INTO telegram_turn_answers VALUES(?)', [(5,)] * receipt)
                seed, files = self.crossed(('failed', True), last_answer=self.ONLY, before=before, after=after)
                self.apart(seed, files, 'previous.md', 'turns.md')
                self.assertIn('which does not say that it got none', seed)
                self.assertEqual([said in files['turns.md'] for said in ('No answer is recorded in this row.', 'It has no answer.', self.ONLY)], [True, False, False])
        # A turn has it, or there is none.
        for before, last, there in (([('completed', self.ONLY)], self.ONLY, 1), ([('completed', self.ONLY + ' \n')], self.ONLY, 1), ([('completed', self.ONLY)], self.ONLY + '\n', 1), ((), '  ', 0)):
            with self.subTest(before=before, last=last):
                seed, files = self.crossed(('failed', True), last_answer=last, before=before)
                self.assertEqual((sorted(files), files['turns.md'].count(self.ONLY), 'Whether its person' in seed, 'got none from you' in seed), (['previous.md', 'turns.md'], there, False, True))
        seed, files = self.crossed(('completed', True), last_answer='Behind the barn.')
        self.assertEqual((list(files), 'Whether its person' in seed), (['previous.md'], False))

    def test_a_move_that_is_tried_again_leaves_one_copy_of_the_last_answer_and_names_that_one(self):
        self.crossed(('failed', True), last_answer=self.ONLY)
        r = self.record(60, state='moving', scenario=None, cleared=False, added=[], steps=[], why=None, sueno=['/s', 'w'], **{'with': self.host.conf['moves']})
        at, read = self.at / 'daimon-t60', self.moves.goals(KEY)[0]
        self.moves.after = lambda *_: None
        self.host.flagged = lambda what, *_: [{'id': 'hv', 'state': 'aborted', 'reason': 'cut'}] if what == 'moves' else []

        def tried(id):
            harness, _, crosses = self.moves.opens(KEY, read)
            return Moves.seed({'goals': []}, read, {**self.moves.history(KEY, read, crosses, at / f'handover-{id}'), 'harness': harness})
        there = lambda: {str(p.relative_to(at)): p.read_text().count(self.ONLY) for p in at.rglob('*.md') if self.ONLY in p.read_text()}  # noqa: E731
        tried('hv')
        self.assertEqual((tried('hv').count('.answer.md'), there()), (1, {'handover-hv.answer.md': 1}), 'the same one again writes over it')
        self.moves.ends(r, 't60', at, None)
        self.assertEqual(there(), {'aborted/handover-hv.answer.md': 1}, 'put away with the rest of what did not move')
        seed = tried('hw')
        self.assertEqual((seed.count('.answer.md'), seed.count(str(at / 'handover-hw.answer.md')), 'aborted' in seed), (1, 1, False))
        self.assertEqual([name for name in there() if not name.startswith('aborted/')], ['handover-hw.answer.md'])

    def test_a_transcript_where_nothing_was_said_is_no_history_and_the_turns_are(self):
        meta = json.dumps({'type': 'session_meta', 'payload': {'id': NATIVE}}) + '\n'
        seed, files = self.crossed(('failed', True), transcript=meta)
        self.assertIn('nothing was said in it', seed)
        self.assertEqual(list(files), ['turns.md'])
        self.assertIn('Where is the well?', files['turns.md'])
        # Not there, or not readable: nobody knows what it had.
        for broken, why in ((None, 'is not in moves.transcripts of codex'), (meta + '{"cut', 'cannot be handed over whole')):
            with self.assertRaisesRegex(Stays, why):
                self.crossed(('failed', True), transcript=broken)

    def test_the_session_that_only_the_conversation_names_is_its_last_one(self):
        """No turn names one, and the Gateway goes on with the one of `codex_thread_id`: `continuity goals` says it, and it crosses like any other."""
        seed, files = self.crossed(('completed', True), named_by=[60])
        self.assertIn('word for word (1 and 1)', seed)
        self.assertEqual(list(files), ['previous.md'])
        # What cannot be used of it is said, and does not hold it: the Gateway's own turns are there.
        for transcript, named_by, to, why in (('{"payload": {}}\n{"cut', [60], 'claude', 'cannot be handed over whole'), (None, [60], 'claude', 'the transcript of its session is not in moves.transcripts of codex'),
                                              (True, [60, 61], 'claude', 'the Gateway has that session for 100:61 too'), (True, [60, 61], 'codex', 'the Gateway has that session for 100:61 too')):
            with self.subTest(why=why, to=to):
                seed, files = self.crossed(('completed', True), to=to, named_by=named_by, transcript=transcript)
                self.assertIn(why, seed)
                self.assertIn('what the Gateway keeps of those turns (1)', seed)
                self.assertEqual(list(files), ['turns.md'])
                self.assertIn('Behind the barn.', files['turns.md'])

    def test_a_crossing_says_when_the_last_exchange_was_here_and_there(self):
        self.named(('of-claude', 'claude', '--option', 'model=theirs'))
        self.cell(('completed', True), 'codex', 'claude', True, True)
        self.assertEqual(self.moves.verdict(KEY)['last_exchange'], {'transcript': {'at': '2026-12-28T10:00:30Z', 'kind': 'answer'},
                                                                    'gateway': {'started_at': '2026-12-28T10:00:00+00:00', 'completed_at': '2026-12-28T10:01:00+00:00'}})
        # One that goes on in the same harness says it too, and is no crossing.
        self.assertIsNone(self.cell(('completed', True), 'claude', 'claude', True, True)[3])
        self.assertEqual(self.moves.verdict(KEY)['last_exchange']['transcript'], {'at': '2026-12-28T10:00:30Z', 'kind': 'answer'})

    def test_two_copies_of_a_session_under_one_root_are_read_as_one(self):
        """By the reader of the Gateway's release itself."""
        self.named(('of-claude', 'claude', '--option', 'model=theirs'))
        cell = lambda: self.cell(('completed', True), 'claude', 'claude', True, True)  # noqa: E731
        cell()
        path = self.at / 'native-claude/project' / f'{NATIVE}.jsonl'
        copy = path.parent.with_name('another') / path.name
        copy.parent.mkdir()
        whole = path.read_text()
        for text in (whole, whole.splitlines(keepends=True)[0]):
            copy.write_text(text)
            self.assertEqual(cell(), ('claude', 'of-claude', 'model=theirs', None))
        # A goal that only the whole one has holds it, and copies that say different things do.
        goal = json.dumps({'type': 'attachment', 'uuid': 'g', 'sessionId': NATIVE, 'attachment': {'type': 'goal_status', 'sentinel': False, 'met': True, 'condition': 'private'}}) + '\n'
        copy.write_text(whole + goal)
        self.assertRegex(cell(), '^GOAL: .*complete')
        copy.write_text(whole.splitlines(keepends=True)[0] + goal)
        self.assertIn('neither has the other whole', cell())

    def test_what_a_move_exported_is_there_after_an_end_that_was_cut_and_after_another_move_fails(self):
        r = self.record(60, state='moving', scenario=None, cleared=False, added=[], steps=[], why=None, sueno=['/s', 'w'], **{'with': self.host.conf['moves']})
        at, reasons = self.at / 'daimon-t60', {'hv': 'cut', 'hw': 'cut'}
        self.moves.after = lambda *_: None
        flagged = self.host.flagged
        self.host.flagged = lambda what, *a: [{'id': i, 'state': 'aborted', 'reason': w} for i, w in reasons.items()] if what == 'moves' else flagged(what, *a)

        def left(id):
            (at / f'handover-{id}.previous.md').write_text(f'said before {id}')
            (at / f'handover-{id}.goals').write_text(f'goals {id}')
            (at / 'core').mkdir()
            (at / 'core/core.sqlite').write_text(id)
            (at / 'entry.json').write_text(id)
            (at / 'seed').mkdir(exist_ok=True)
            (at / 'seed/move.md').write_text(f'told {id}')
        left('hv')
        keep, self.moves.keep = self.moves.keep, mock.Mock(side_effect=KeyboardInterrupt)
        with self.assertRaises(KeyboardInterrupt):
            self.moves.ends(dict(r), 't60', at, None)
        self.moves.keep = keep
        self.moves.ends(json.loads((at / 'move.json').read_text()), 't60', at, None)
        self.assertEqual(json.loads((at / 'move.json').read_text())['state'], 'aborted')
        self.assertEqual((at / 'aborted/handover-hv.previous.md').read_text(), 'said before hv')
        self.assertEqual((at / 'aborted/core/core.sqlite').read_text(), 'hv')
        self.assertEqual(((at / 'seed/move.md').exists(), (at / 'aborted/move.md').read_text()), (False, 'told hv'))
        # Another one fails: its entry takes the place of that one's, and no export is lost.
        left('hw')
        self.moves.ends({**r, 'id': 'hw'}, 't60', at, None)
        self.assertEqual({p.name: p.read_text() for p in (at / 'aborted').glob('handover-*')},
                         {f'handover-{i}.{k}': v.format(i) for i in reasons for k, v in (('previous.md', 'said before {}'), ('goals', 'goals {}'))})
        self.assertEqual([(at / f'aborted/{n}').read_text() for n in ('core/core.sqlite', 'entry.json')], ['hw', 'hw'])
        # The same name again, of an end cut half way, is no reason to write over what is there.
        (at / 'handover-hw.previous.md').write_text('something else')
        self.moves.ends({**r, 'id': 'hw'}, 't60', at, None)
        self.assertEqual({p.read_text() for p in (at / 'aborted').glob('handover-hw.previous.md*')}, {'said before hw', 'something else'})

    def test_a_history_that_does_not_come_out_whole_holds_it_and_the_words_name_where_it_is(self):
        source, out = self.at / 'rollout.jsonl', self.at / 'previous.md'
        said = lambda role, text: {'type': 'response_item', 'payload': {'type': 'message', 'role': role, 'content': [{'text': text}]}}  # noqa: E731
        crosses = {'last': 'codex', 'session': 's1', 'source': str(source), 'seed': 'What it was doing'}
        with contextlib.closing(sqlite3.connect(self.at / 'old')) as db, db:
            db.execute("INSERT INTO turns(id, session_id, status, native_thread_id) VALUES(5, 60, 'completed', 's1')")
        for lines in ('', json.dumps(said('user', 'a')), json.dumps(said('user', 'a')) + '\n{"cut'):
            source.write_text(lines)
            with self.assertRaisesRegex(Stays, 'last turn was on codex.*handed over whole'):
                self.moves.hands_over(crosses, out)
        source.write_text(''.join(json.dumps(said(*s)) + '\n' for s in (('user', 'Where is the well?'), ('assistant', 'Behind the barn'))))
        crosses = {**self.moves.hands_over(crosses, out), 'harness': 'claude'}
        self.assertIn('Behind the barn', out.read_text())
        seed = Moves.seed({'goals': []}, Last(5, 'codex', 's1'), crosses)
        for part in ('native codex session s1', 'go on in claude', f'(1 and 1), is in {out}', 'What it was doing'):
            self.assertIn(part, seed)
        self.assertNotIn('go on in', Moves.seed({'goals': []}, Last(5, 'codex', 's1')))

    @staticmethod
    def said(role, at, *parts, stop='end_turn', **more):
        message = {'role': role, 'content': [{'type': 'text', 'text': p} for p in parts], **({'id': f'm{at}', 'model': 'fixture-model', 'stop_reason': stop} if role == 'assistant' else {})}
        return json.dumps({'type': role, 'sessionId': NATIVE, 'timestamp': f'2026-12-28T{at}Z', 'message': message, **more}) + '\n'

    def goes_on(self, text, session=NATIVE, last='claude', name='project/{}.jsonl'):
        """What the seed of one that goes on in the same harness says, with that transcript."""
        source = self.at / f'native-{last}' / name.format(session)
        source.parent.mkdir(parents=True, exist_ok=True)
        source.write_text(text)
        self.moves.known['transcripts'][last] = [str(self.at / f'native-{last}')]
        self.out = self.at / 'previous.md'
        crosses = self.moves.hands_over({'last': last, 'session': session, 'source': None, 'seed': None, 'same': True}, self.out)
        return Moves.seed({'goals': []}, Last(6, last, session), {**crosses, 'harness': last}), crosses

    KNOWN = ('10:00:30', 'Behind the barn.\nDone.')

    def answered(self):
        """A turn that the Gateway has, in the transcript."""
        with contextlib.closing(sqlite3.connect(self.at / 'old')) as db, db:
            db.execute("INSERT INTO turns(id, session_id, status, native_thread_id, completed_at, assistant_text) VALUES(5, 60, 'completed', ?, '2026-12-28T10:00:31+00:00', ?)", (NATIVE, self.KNOWN[1]))
        return self.said('user', '10:00:00', 'Where is the well?') + self.said('assistant', '10:00:20', 'I look.', stop='tool_use') + self.said('assistant', *self.KNOWN)

    @staticmethod
    def quote(*all):
        head = "\nThe last things that session's own transcript has, with their times (your complete answers); some may also be among the turns told further down:\n\n"
        return head + '\n'.join(f'- at 2026-12-28T{at}Z:\n`````\n{text}\n`````\n' for at, text in all)

    def test_the_last_answers_of_the_transcript_are_quoted_also_when_they_repeat_within_the_minute_what_the_gateway_has(self):
        turn, said, quote, known = self.answered(), self.said, self.quote, self.KNOWN
        seed, crosses = self.goes_on(turn)
        self.assertTrue(seed.endswith(quote(known)), seed)
        self.assertIn(f'(1 and 2), is in {self.out}', seed)
        # It woke by itself within the minute, and ends with words that a turn of the Gateway has.
        woke = turn + said('user', '10:00:35', '<task-notification>') + said('assistant', '10:00:36', 'The pump `````works.') + said('assistant', '10:00:37', 'Done.')
        seed, crosses = self.goes_on(woke)
        self.assertTrue(seed.endswith(quote(known, ('10:00:36', "The pump '''''works."), ('10:00:37', 'Done.'))), seed)
        self.assertEqual(crosses['last_exchange'], {'transcript': {'at': '2026-12-28T10:00:37Z', 'kind': 'answer'}, 'gateway': {'started_at': None, 'completed_at': '2026-12-28T10:00:31+00:00'}})

    def test_one_message_is_one_answer_in_as_many_parts_and_rows_as_it_has(self):
        turn, said, quote, known = self.answered(), self.said, self.quote, self.KNOWN
        # Also when a row is there twice. A row that does not say itself that it ends the turn is none of it, as in CompleteReplies.
        rows = said('assistant', '11:00:00', 'I think', stop=None, uuid='c') + said('assistant', '11:00:00', 'In ', uuid='a') * 2 + said('assistant', '11:00:00', 'two ', 'parts.', uuid='b')
        self.assertTrue(self.goes_on(turn + rows)[0].endswith(quote(known, ('11:00:00', 'In two parts.'))))

    def test_an_error_of_the_api_a_subagent_a_summary_and_progress_are_not_quoted(self):
        turn, said, quote, known = self.answered(), self.said, self.quote, self.KNOWN
        # What is no answer of its own, or is not said to end a turn.
        other = (said('assistant', '11:00:01', 'API Error: limit', isApiErrorMessage=True, error='rate_limit') + said('assistant', '11:00:02', 'of a subagent', isSidechain=True)
                 + said('assistant', '11:00:03', 'meta', isMeta=True) + said('assistant', '11:00:04', 'a summary', isCompactSummary=True) + said('assistant', '11:00:05', 'half', stop=None))
        self.assertTrue(self.goes_on(turn + other)[0].endswith(quote(known)))

    def test_what_claude_code_wrote_itself_with_no_flag_takes_no_place_among_the_answers_on_either_way(self):
        genuine = [(f'12:00:0{n}', f'word {n}') for n in range(6)]
        text = self.answered() + ''.join(self.said('assistant', *a) for a in genuine)
        row = json.loads(self.said('assistant', '12:00:09', 'API Error: overloaded'))
        row['message']['model'] = '<synthetic>'
        _, same = self.goes_on(text + json.dumps(row) + '\n')
        source = self.at / f'native-claude/project/{NATIVE}.jsonl'
        for way in ('same', 'another'):
            with self.subTest(way):
                crosses = same if way == 'same' else self.moves.hands_over({'last': 'claude', 'session': NATIVE, 'source': str(source), 'seed': None}, self.out)
                self.assertIn('API Error: overloaded', self.out.read_text())
                self.assertEqual([a['text'] for a in crosses['quoted']], [t for _, t in genuine])
                self.out.unlink()

    def test_what_the_row_does_not_say_is_not_a_yes(self):
        turn = self.answered()
        for at, lacks in (('12:00:01', 'model'), ('12:00:02', 'stop_reason')):
            row = json.loads(self.said('assistant', at, f'no {lacks}'))
            del row['message'][lacks]
            turn += json.dumps(row) + '\n'
        self.assertTrue(self.goes_on(turn)[0].endswith(self.quote(self.KNOWN)))

    def test_the_cases_of_the_adapter_for_its_complete_replies_have_the_same_yes_or_no_here(self):
        """The tests of the adapter are run as they are, and every row that they show to CompleteReplies is shown to `finals`, also of a case that is added.
        Its rows leave the model out, which none in a transcript does: they get a name, and without it are a no here."""
        path = REPO / 'adapters/claude/code-mode-worker-test.py'
        spec = importlib.util.spec_from_file_location('adapter_tests', path)
        theirs = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(theirs)
        load, shown = theirs.load_console, []

        def console():
            module = load()

            class Shown(module.CompleteReplies):
                def observe(self, row, native):
                    before = self.candidate
                    out = super().observe(row, native)
                    shown.append((row, native, self.candidate is not before and self.candidate == (row['uuid'], module.text_of(row).strip())))
                    return out
            module.CompleteReplies = Shown
            return module
        theirs.load_console = console
        for test in unittest.TestLoader().loadTestsFromTestCase(theirs.CompleteRepliesInsideATurn):
            result, before = unittest.TestResult(), len(shown)
            test.run(result)
            self.assertTrue(result.wasSuccessful() or len(shown) == before, result.failures + result.errors)  # one that shows it nothing is not of this
        self.assertEqual({yes for *_, yes in shown}, {True, False}, 'it has both, or this says nothing')
        for row, native, yes in shown:
            with self.subTest(row=row['message'], more=sorted(row)):
                self.assertEqual(row['sessionId'], native, 'of another session: a transcript is of one, and nothing here can tell; say it if the adapter has such a case')
                named = {**row, 'message': {'model': 'fixture-model', **row['message']}}
                self.assertEqual(bool([t for _, t in core_native_transcript.finals([named]) if t.strip()]), yes)
                if 'model' not in row['message']:
                    self.assertEqual(core_native_transcript.finals([row]), [])

    def test_what_is_quoted_is_bounded_and_is_what_a_seed_file_may_have(self):
        turn, said, quote, known = self.answered(), self.said, self.quote, self.KNOWN
        # Bounded: so many, and of one that is too long its two ends; and what a seed file cannot have is told as unknown.
        seed, _ = self.goes_on(turn + ''.join(said('assistant', f'12:00:0{n}', f'word {n}') for n in range(8)))
        self.assertTrue(seed.endswith(quote(*((f'12:00:0{n}', f'word {n}') for n in range(2, 8)))))
        seed, _ = self.goes_on(turn + said('assistant', '12:00:00', 'It begins' + 'ñ' * 9000 + 'it ends'))
        self.assertEqual([part in seed for part in ('barn', 'It begins', 'it ends', 'the middle is only in the file')], [False, True, True, True])
        self.assertLess(len(seed.encode()), 14 * 1024)
        self.assertTrue(self.goes_on(turn + said('assistant', '12:00:00', 'a\0b'))[0].endswith(quote(known, ('12:00:00', 'a\ufffdb'))))

    def test_of_codex_the_final_answers_are_quoted_and_what_cannot_be_quoted_holds_no_crossing(self):
        said = lambda role, text, **more: json.dumps({'type': 'response_item', 'timestamp': 'T', 'payload': {'type': 'message', 'role': role, 'content': [{'text': text}], **more}}) + '\n'  # noqa: E731
        text = said('user', 'a') + said('assistant', 'I look', phase='commentary') + said('assistant', 'Behind the barn', phase='final_answer') + said('assistant', 'of an old one')
        seed, crosses = self.goes_on(text, last='codex', name='2026/12/28/rollout-x-{}.jsonl')
        self.assertEqual(crosses['quoted'], [{'at': 'T', 'text': 'Behind the barn'}])
        crossing = {'last': 'codex', 'session': NATIVE, 'source': str(next((self.at / 'native-codex').rglob('*.jsonl'))), 'seed': None}
        self.assertEqual(self.moves.hands_over(crossing, self.out)['quoted'], crosses['quoted'])
        run = self.moves.t.run
        late = lambda *a, **k: run('sleep', 5, timeout=0.1) if 'last' in a else run(*a, **k)  # noqa: E731
        with mock.patch.object(self.moves, 't', type('T', (), {'run': staticmethod(late)})):
            crosses = self.moves.hands_over(crossing, self.out)
        self.assertEqual((crosses['quoted'], crosses['to']), (None, str(self.out)))
        self.assertIn(f'is in {self.out}', Moves.seed({'goals': []}, Last(6, 'codex', NATIVE), {**crosses, 'harness': 'claude'}))

    def test_one_that_goes_on_where_it_was_never_stays_for_its_transcript(self):
        turn = self.said('user', '10:00:00', 'Where is the well?') + self.said('assistant', '10:00:20', 'Behind the barn.')
        for text, why in (('', '0 messages'), (turn.splitlines(keepends=True)[0], '1 messages and 0 answers'), (turn + '{"cut', 'its reader failed: JSONDecodeError')):
            seed, crosses = self.goes_on(text)
            self.assertEqual((crosses.get('to'), self.out.exists(), crosses['last_exchange']['transcript']), (None, False, None))
            self.assertRegex(seed, f'was not found whole \\(.*{why}')
            self.assertNotIn(str(self.out), seed)
        for last, why in (('claude', 'neither has the other whole'), ('muse', 'nothing here reads')):
            (self.at / 'native-claude/another').mkdir(exist_ok=True)
            (self.at / f'native-claude/another/{NATIVE}.jsonl').write_text(self.said('user', '09:00:00', 'Another'))
            self.assertIn(why, self.goes_on(turn, last=last)[0])

    def test_a_copy_that_does_not_come_to_an_end_is_given_up_with_all_the_rest_and_the_measure_goes_on(self):
        self.named(('of-codex', 'codex', '--option', 'model=theirs'))
        slow = self.at / f'native-codex/another/rollout-y-{NATIVE}.jsonl'
        slow.parent.mkdir(parents=True)
        os.mkfifo(slow)  # nobody writes: whoever compares it waits for ever
        signal.signal(signal.SIGALRM, lambda *_: self.fail('it waits for the copy'))
        signal.alarm(20)
        self.addCleanup(signal.alarm, 0)
        with mock.patch.object(move_topic, 'READS', 2), mock.patch.object(move_topic, 'MEASURES', 2):
            self.assertEqual(self.cell(('completed', True), 'codex', 'codex', True, True), ('codex', 'of-codex', 'model=theirs', None))
        self.assertEqual(self.moves.verdict(KEY)['last_exchange']['why'], 'it was not read in 2 s')

    def claude(self, goal, code=0):
        root = self.at / 'claude/project'
        root.mkdir(parents=True, exist_ok=True)
        (root / 's1.jsonl').write_text('{}\n')
        self.gateway()
        self.moves.continuity = lambda *_: {'gateway': None, 'native': {'harness': 'claude', 'session': 's1'}, 'reads': {}, 'unread': 'x', 'sessions': ['s1']}
        self.moves.t = type('T', (), {'run': staticmethod(lambda *a, **k: done(code, json.dumps({'s1': {'goal': goal}})))})

    def test_a_claude_session_with_a_goal_does_not_move_and_one_unread_is_no_none(self):
        self.claude({'status': 'active', 'objective': 'private'})
        with self.assertRaises(Stays) as said:
            self.moves.goals(KEY)
        self.assertTrue(str(said.exception).startswith('GOAL: ') and 'private' not in str(said.exception))
        self.claude(None, code=1)
        with self.assertRaisesRegex(Stays, 'cannot be read'):
            self.moves.goals(KEY)
        self.claude(None)
        self.assertEqual(self.moves.goals(KEY), (Last(None, 'claude', 's1'), {'s1': {'goal': None}}, [], ['s1']))
        (self.at / 'claude/project/s1.jsonl').unlink()
        with self.assertRaisesRegex(Stays, 'not there'):
            self.moves.goals(KEY)

    def test_the_clear_of_the_gateways_goal_does_not_lose_what_was_read_of_claudes(self):
        """Seen live: the Gateway kept its note of a goal that Claude had ended long before; the export had no read of Claude's and refused."""
        self.claude({'status': 'cleared', 'objective': 'Plant'})
        asked, plain = [], self.moves.continuity
        self.moves.continuity = lambda what, key: asked.append(what) or ({'reads': {}} if what == 'goal-clear' else plain(what, key))
        self.assertEqual(self.moves.clear(KEY), {'s1': {'goal': {'status': 'cleared', 'objective': 'Plant'}}})
        self.assertEqual(asked, ['goal-clear', 'goals'])

    stop = None

    phase, result, alone, surface, opener = None, 'completed', True, 'telegram', 'tg:5'

    def proved(self, answers, state='open', turn='finished', delivery='published', **more):
        r = self.record(60, **more)
        at = self.at / 'daimon-t60'
        (at / 'opening.json').write_text(json.dumps({'state': state}))
        (at / 'core').mkdir(exist_ok=True)
        with contextlib.closing(sqlite3.connect(at / 'core/core.sqlite')) as db, db:
            db.execute('DROP TABLE IF EXISTS docs')
            db.execute('CREATE TABLE docs(kind, id, body)')
            db.execute("INSERT INTO docs VALUES('original', 'o1', ?)", (json.dumps({'dedup': self.opener, 'phase': self.phase}),))
            for t in ('t0', 't1'):
                db.execute("INSERT INTO docs VALUES('turn', ?, ?)", (t, json.dumps({'state': {'state': turn, **({'result': {'result': self.result}} if turn == 'finished' else {})}})))
            db.execute("INSERT INTO docs VALUES('conversation', '100:60', ?)", (json.dumps({'stop': self.stop}),))
            for n in range(answers):
                for part, state in enumerate(('published', delivery)):  # an answer in two parts is one
                    if delivery == 'uncertain' and self.alone and not part:
                        continue
                    db.execute("INSERT INTO docs VALUES('delivery', ?, ?)", (f'd{n}{part}', json.dumps({'kind': 'answer', 'turn': f't{n}', 'covers': ['o1'], 'destination': {'surface': self.surface, 'conversation': '100:60'}, 'state': {'state': state}})))
        self.moves.prove(r, {'at': 1000})
        return json.loads((at / 'move.json').read_text())['scenario']

    def part(self, state, part='d01'):
        """How a part of the answer, the second one, stands now."""
        with contextlib.closing(sqlite3.connect(self.at / 'daimon-t60/core/core.sqlite')) as db, db:
            db.execute("UPDATE docs SET body = json_set(body, '$.state', json(?)) WHERE id = ?", (json.dumps(state), part))

    def again(self, **more):
        r = self.record(60, **more)
        self.moves.prove(r, {'at': 1000})
        return r['scenario']

    def test_what_the_person_wrote_in_the_app_is_answered_as_any_message_of_theirs(self):
        self.host.first = {'dedup': 'tg:5', 'at': 1000, 'kind': 'return', 'payload': {'return': {'surface': 'web'}}}
        self.surface = 'web'
        # That the Gateway has it is not that the app shows it: each part by its receipt, and by its own.
        self.assertEqual((self.proved(1), self.proved(1, ended=1)), ('unconfirmed',) * 2, 'the Gateway does not have it')
        for id in ('d00', 'd01'):
            self.receipt(id, None)
        self.assertEqual((self.proved(1), self.proved(1, ended=1)), ('runs', 'unconfirmed'), 'it waits to be shown')
        self.receipt('d00', 'native:1')
        self.assertEqual(self.proved(1), 'runs', 'a part of it waits')
        self.receipt('d01', 'native:2', '100:61')
        self.assertEqual(self.proved(1), 'runs', 'of another Topic')
        self.receipt('d01', 'unshown:gone')
        self.assertEqual(self.proved(1), 'unconfirmed', 'the Gateway gave up')
        self.receipt('d01', 'notice:2')
        r = json.loads((self.at / 'daimon-t60/move.json').read_text())
        self.moves.after(r, {'at': 1000})
        self.assertEqual((r['scenario'], self.proved(1)), ('passed', 'passed'))
        self.assertEqual(self.host.stops, [])

    def receipt(self, id, value, key=KEY):
        with contextlib.closing(sqlite3.connect(self.at / 'flag')) as db, db:
            db.execute(app_fake.TABLE)
            db.execute("INSERT OR REPLACE INTO gateway_answers VALUES(?, ?, '', '', ?)", (id, key, value))

    def test_one_that_moved_is_well_with_one_answer_and_else_its_class_stops(self):
        self.assertEqual(self.proved(1), 'passed')
        self.assertEqual(self.proved(0), 'runs')
        self.assertEqual(self.proved(0, turn='running', ended=1), 'runs', 'a long turn is no failure')
        self.assertEqual(self.host.stops, [])
        self.assertEqual(self.proved(0, ended=1), 'failed')
        self.assertEqual(self.proved(2), 'failed')
        self.assertEqual(self.proved(0, state='failed'), 'failed')
        self.assertEqual({s[0] for s in self.host.stops}, {'class:a'})

    def test_what_was_asked_from_the_app_is_answered_there(self):
        """No Telegram in it: the answer to that original, wherever it goes."""
        self.surface, app = 'web', {'dedup': 'instruction:i', 'at': 1500, 'kind': 'return', 'payload': {'text': 'Which word?'}}
        self.opener, self.host.journal = 'instruction:i', [app]
        for id in ('d00', 'd01'):
            self.receipt(id, 'native:1')
        self.assertEqual(self.proved(1, dedup='instruction:i'), 'passed')
        self.assertEqual(self.proved(0, dedup='instruction:i', ended=1), 'failed')
        self.host.journal = [{**app, 'payload': {'text': '/status'}}]
        self.assertEqual(self.proved(0, dedup='instruction:i', ended=1), 'untested', 'a command has no turn')

    def test_an_answer_whose_delivery_is_not_confirmed_holds_no_class_and_is_not_passed(self):
        for self.alone in (True, False):  # the whole answer, or a part of it
            self.assertEqual(self.proved(1, delivery='uncertain', ended=1), 'unconfirmed')
        self.moves.host.troubles = []
        r = json.loads((self.at / 'daimon-t60/move.json').read_text()) | {'ended': time.time(), 'goals': [], 'tries': 1}
        self.moves.after(r, {'at': 1000})
        self.assertEqual((self.host.stops, self.host.troubles, r['scenario'], r.get('woke')), ([], [], 'unconfirmed', None))
        said = io.StringIO()
        self.moves.keep(r | {'steps': [], 'memory': None})
        with contextlib.redirect_stdout(said):
            self.moves.list()
        self.assertIn('answered, delivery not confirmed', said.getvalue())
        # Somebody saw that it arrived, or had it sent again: it passed.
        for state in ({'state': 'resolved', 'action': 'settled'}, {'state': 'published'}):
            with contextlib.closing(sqlite3.connect(self.at / 'daimon-t60/core/core.sqlite')) as db, db:
                db.execute("UPDATE docs SET body = json_set(body, '$.state', json(?)) WHERE kind = 'delivery'", (json.dumps(state),))
            self.moves.after(r, {'at': 1000})
            self.assertEqual(r['scenario'], 'passed')
            r['scenario'] = 'unconfirmed'
        # A part that is sent again, or that nobody will send, is not confirmed: neither at first nor when it is looked at again.
        self.alone = False
        for state in ('pending', 'sending', 'dismissed'):
            self.assertEqual(self.proved(1, delivery='uncertain', ended=1), 'unconfirmed')
            self.part({'state': 'resolved', 'action': 'dismissed'} if state == 'dismissed' else {'state': state})
            self.moves.after(r, {'at': 1000})
            self.assertEqual(r['scenario'], 'unconfirmed', state)
            soon, late = (self.again(ended=e) for e in (time.time(), 1))
            self.assertEqual((soon, late), ('unconfirmed' if state == 'dismissed' else 'runs', 'unconfirmed'), state)
            self.part({'state': 'published'})
            self.moves.after(r, {'at': 1000})
            self.assertEqual(r['scenario'], 'passed', state)
            r['scenario'] = 'unconfirmed'
        # The same with no part known to have arrived: it is one answer, not none, also while every part is sent again.
        for state in ('pending', 'sending', 'dismissed'):
            self.proved(1, delivery='uncertain', ended=1)
            self.part({'state': 'resolved', 'action': 'dismissed'} if state == 'dismissed' else {'state': state}, 'd00')
            self.assertEqual(self.again(ended=1), 'unconfirmed', state)
            self.part({'state': 'pending'})
            soon, late = (self.again(ended=e) for e in (time.time(), 1))
            self.assertEqual((soon, late), ('runs', 'unconfirmed'), state)
        self.assertEqual(self.host.stops, [])
        # No answer, two, or one of a turn that did not complete: as before.
        self.alone = True
        self.assertEqual(self.proved(2, delivery='uncertain', ended=1), 'failed')
        self.result = 'interrupted'
        self.assertEqual(self.proved(1, delivery='uncertain', ended=1), 'failed')
        self.assertEqual(self.proved(0, ended=1), 'failed')
        self.assertEqual({s[0] for s in self.host.stops}, {'class:a'})

    def test_who_repairs_reads_that_the_class_is_stopped_only_when_it_is(self):
        r = self.record(60)
        said = self.moves.wakes(r, 'It is up.')
        self.assertNotIn('No other Topic of its class', said)
        self.assertIn('(class:a) is not stopped', said)
        self.host.classes = [{'class': 'class:b', 'stopped': 'x'}, {'class': 'class:a', 'stopped': None}]
        self.assertNotIn('No other Topic of its class', self.moves.wakes(r, 'It is up.'))
        self.host.classes[1]['stopped'] = 'its scenario failed'
        self.assertIn('No other Topic of its class (class:a) moves until you give class-go', self.moves.wakes(r, 'It is up.'))
        self.assertNotIn('class', self.moves.wakes({**r, 'class': None}, 'It is up.').split('is answered then')[1])

    def test_the_door_that_the_gateway_uses_is_the_one_that_its_entry_opens(self):
        entry, own, other = self.at / 'entry.json', self.at / 'daimon-t60/door/door.sock', self.at / 'by-hand/door/door.sock'
        entry.write_text(json.dumps({'door': str(own)}))

        def door(flag):
            (self.at / 'gateway.toml').write_text(f'[engine_flag]\n{flag}')
            self.moves.one_door('100:60', entry)
        door(born := f'new_topic_door = "{self.at}/daimon-t{{thread}}/door/door.sock"\n')
        door(born + f'doors = {{ "100:61" = "{other}" }}\n')
        by_hand = born + f'doors = {{ "100:60" = "{other}" }}\n'
        with self.assertRaisesRegex(Stays, 'by-hand/door/door.sock'):
            door(by_hand)
        other.parent.parent.mkdir()
        other.parent.symlink_to(own.parent)
        door(by_hand)  # a link to it
        with self.assertRaisesRegex(Stays, 'no place'):
            door('')

    def test_one_that_a_stop_of_before_holds_is_no_failure_however_late(self):
        self.stop = {'by': {'kind': 'human', 'id': '7'}, 'at': 500}
        self.assertEqual((self.proved(0, ended=1), self.host.stops), ('runs', []))
        self.assertTrue(json.loads((self.at / 'daimon-t60/move.json').read_text())['ran'], 'the others go on')
        self.stop = None
        self.assertEqual(self.proved(0, ended=1), 'failed', 'its person opened it, and it does not answer')

    def launch(self, launches, goals=(), **more):
        """The move of one that sleeps, from its first step to its end; `launches` is its start."""
        kit = self.at / 'kit'
        kit.mkdir(exist_ok=True)
        (kit / 'profile.json').write_text(json.dumps({'inventory': []}))
        (kit / 'sueno.json').write_text(json.dumps({'runtime': '/kit', 'profile': str(kit / 'profile.json'), 'watch': {'entries': []}, 'asleep': {'100:61': 5}}))
        self.verdict('100:60')
        m, at, moves, staged = self.moves, self.at / 'daimon-t60', {'id': 'hv', 'conversation': '100:60', 'at': 1000, 'by': 'sweep', 'state': 'begun', 'reason': None, **more}, []
        m.memory = Memory(kit / 'sueno.json', 'w')
        flagged = self.host.flagged

        def flags(what, *a):
            if what == 'abort':
                moves.update(state='aborted', reason='cut')
            return {'moves': [moves], 'exported': {}}.get(what, flagged(what, *a))
        self.host.flagged, self.host.keep = flags, lambda at, r: (at / 'opening.json').write_text(json.dumps(r))
        self.host.stage, self.host.stop = lambda *a: staged.append(a[-1]), lambda *a: done()
        self.host.deploy = lambda what, name, lock: (launches(json.loads((kit / 'sueno.json').read_text())['asleep']), moves.update(state='released'), done())[2]
        m.goals, m.found, m.clear = lambda key: (Last(None, None, None), [], list(goals), []), {}, lambda key: []
        m.next = lambda key: {'harness': 'codex'}
        self.watched = lambda: json.loads((kit / 'sueno.json').read_text())['watch']['entries']
        m.opens = lambda key, last: ('codex', type('M', (), {'entry': {'being': 'b'}}), None)
        m.report, m.continuity, m.bundle, m.closes = lambda *a: {'class': 'class:a'}, lambda *a: {'crosses': True}, lambda *a: {}, lambda *a: {}
        m.movable = lambda b: mock.Mock(stdout=json.dumps({'pending': 0, 'goal': None, 'sha256': 'x'}))
        m.roused, run = lambda *a: False, done()
        with mock.patch.object(open_topic, 'run', lambda *a, **k: (moves.update(state='aborted', reason='cut') if 'abort' in a else None, run)[1]), contextlib.redirect_stdout(io.StringIO()):
            self.assertTrue(m.tick())
        r = json.loads((at / 'move.json').read_text())
        return r, json.loads((kit / 'sueno.json').read_text())['asleep'], staged

    def test_the_memory_knows_when_it_moved_before_its_entry_starts(self):
        seen = []
        r, after, staged = self.launch(lambda there: seen.append(there) or self.assertEqual(self.watched(), [str(self.at / 'daimon-t60/entry.json')]))
        moment = next(t for s, t in r['steps'] if s == 'entry')
        self.assertTrue(r.get('person', True), 'nobody commissioned it: what an opener of before reads must not say so')
        self.assertEqual((r['state'], seen, after), ('moved', [{'100:61': 5, '100:60': moment}], {'100:61': 5, '100:60': moment}), r['why'])
        # What an earlier release reads after the move has nothing that it does not know.
        self.assertEqual([set(s) for s in staged], [{'bundle', 'seed_file', 'left'}])
        self.assertEqual(json.loads((self.at / 'daimon-t60/handover-hv.asleep.json').read_text()), {})

    def test_with_no_date_in_the_memory_it_does_not_start(self):
        """One that cannot be written, one that is not there when it is read again, and a start that fails."""
        seen = []
        with mock.patch.object(move_topic, 'whole', side_effect=OSError('no space')):
            r, after, _ = self.launch(seen.append)
        self.assertEqual((r['state'], seen, after), ('aborted', [], {'100:61': 5}))
        with mock.patch.object(Memory, 'put', lambda *_: None):
            r, after, _ = self.launch(seen.append, id='hv2')
        self.assertEqual((r['state'], seen, after), ('aborted', [], {'100:61': 5}))

        def fails(there):
            seen.append(there)
            raise OSError('it does not start')
        r, after, _ = self.launch(fails, id='hv3')
        self.assertEqual((r['state'], [set(s) for s in seen], after, self.watched()), ('aborted', [{'100:60', '100:61'}], {'100:61': 5}, []))

    def test_its_core_is_given_what_its_person_is_told_and_nobody_else_tells_it(self):
        goals = [{'whose': 'codex', 'status': 'paused', 'objective': GOAL_}, {'whose': 'gateway', 'status': 'complete', 'objective': 'an old one'}]
        told = self.at / 'daimon-t60/handover-hv.taken-off.txt'
        for language, words in (('es', 0), ('en', 1)):
            self.moves.language, there = language, []
            r, *_ = self.launch(lambda _: there.append(told.read_text()), goals)
            self.assertEqual((r['state'], there), ('moved', [f'{move_topic.GOAL[words]}\n\n{GOAL_}']), r['why'])
            shutil.rmtree(self.at / 'daimon-t60')
        # Neither this opener nor one of before says it, once it was answered: `cleared` is what each of them looks at.
        self.assertEqual((r['cleared'], [g['objective'] for g in r['goals']][0]), (False, GOAL_))
        r, *_ = self.launch(lambda _: None, goals[1:])
        self.assertFalse(told.exists(), 'nothing of it is told')

    def test_the_goals_that_earlier_sessions_left_are_told_apart_and_take_nothing_off(self):
        left = {'goals': [{'whose': 'codex', 'session': 's2', 'status': 'active', 'objective': 'Prune the vine'}, {'whose': 'claude', 'session': 's1', 'status': 'active', 'objective': 'Paint the gate'}],
                'unread': [{'whose': 'claude', 'session': 's0', 'why': 'its transcript is not there'}]}
        one, told = {'goals': left['goals'][:1], 'unread': []}, self.at / 'daimon-t60/handover-hv.taken-off.txt'
        mine = [{'whose': 'codex', 'status': 'paused', 'objective': GOAL_}]
        for language, n in (('es', 0), ('en', 1)):
            for earlier, goals, want in ((one, [], f'{move_topic.BEFORE[n]}\n\nPrune the vine'), (left, mine, f'{move_topic.GOAL[n]}\n\n{GOAL_}\n\n{move_topic.SEVERAL[n].format(n=2)}\n\nPrune the vine\n\nPaint the gate')):
                self.moves.language, there, self.moves.earlier = language, [], lambda *_, said=earlier: said
                r, *_ = self.launch(lambda _, there=there: there.append(told.read_text()), goals)
                self.assertEqual((r['state'], there, r['cleared']), ('moved', [want], False), r['why'])
                seed = (self.at / 'daimon-t60/seed/move.md').read_text()
                self.assertIn('the move took nothing off, and they are NOT set', seed)
                self.assertIn('A goal of an earlier session (codex, active), word for word:\n\nPrune the vine', seed)
                self.assertEqual(('It had a goal, which was taken off' in seed, 'claude s0: its transcript is not there' in seed), (bool(goals), earlier is left))
                shutil.rmtree(self.at / 'daimon-t60')

    def test_the_goals_that_earlier_sessions_left_are_read_where_each_harness_keeps_them(self):
        codex, claude = self.at / 'home/sessions', self.at / 'claude'
        codex.mkdir(parents=True)
        self.moves.known['transcripts']['codex'] = [str(codex)]
        self.host.conf['gateway_program'] = str(REPO / 'daimon-gateway')
        for n, rows in ((1, [('c1', 'active', 'of a store of before')]), (12, [('c1', 'blocked', 'Prune the vine'), ('c2', 'complete', 'Done'), ('c3', 'usage_limited', 'Taken off now'), ('c9', 'active', 'The last one'), ('cx', 'paused', 'Of the conversation')])):
            with contextlib.closing(sqlite3.connect(codex.parent / f'goals_{n}.sqlite')) as db, db:
                db.execute('CREATE TABLE thread_goals(thread_id, status, objective)')
                db.executemany('INSERT INTO thread_goals VALUES(?, ?, ?)', rows)
        with contextlib.closing(sqlite3.connect(self.at / 'old')) as db, db:
            db.executemany("INSERT INTO turns(id, session_id, status, native_thread_id, execution_harness) VALUES(?, 60, 'completed', ?, ?)",
                           [(1, 'c1', None), (2, 'k1', 'claude'), (3, 'c2', 'codex'), (4, 'k2', 'claude'), (5, 'k3', 'claude'), (6, 'c3', 'codex'), (7, 'c9', 'codex')])
            db.execute("UPDATE sessions SET codex_thread_id = 'cx' WHERE id = 60")

        def says(session, *states):
            path = claude / 'p' / f'{session}.jsonl'
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(''.join(json.dumps({'type': 'attachment', 'uuid': f'u{n}', 'sessionId': session, 'isSidechain': False, 'attachment': {'type': 'goal_status', 'condition': 'Paint the gate', **s}}) + '\n' for n, s in enumerate(states)))
        says('k1', {'met': False, 'sentinel': True})
        says('k2', {'met': False, 'sentinel': True}, {'met': True, 'sentinel': True})
        read = lambda: self.moves.earlier(KEY, Last(7, 'codex', 'c9'), [{'objective': 'Taken off now'}])  # noqa: E731
        said = read()
        self.assertEqual([(g['whose'], g['session'], g['status'], g['objective']) for g in said['goals']], [('claude', 'k1', 'active', 'Paint the gate'), ('codex', 'c1', 'blocked', 'Prune the vine'), ('codex', 'cx', 'paused', 'Of the conversation')])
        self.assertEqual([(u['whose'], u['session']) for u in said['unread']], [('claude', 'k3')])
        self.assertIn('not in moves.transcripts', said['unread'][0]['why'])
        # What cannot be read is said, and holds nothing.
        for path in codex.parent.glob('goals_*'):
            path.unlink()
        with mock.patch.object(move_topic, 'READS', 0):
            said = read()
        self.assertEqual((said['goals'], {u['session'] for u in said['unread']}), ([], {'c1', 'c2', 'c3', 'cx', 'k1', 'k2', 'k3'}))

    def shown(self, *states, surface='telegram'):
        at = self.at / 'daimon-t60/core'
        shutil.rmtree(at, ignore_errors=True)
        at.mkdir(parents=True)
        with contextlib.closing(sqlite3.connect(at / 'core.sqlite')) as db, db:
            db.execute('CREATE TABLE docs(kind, id, body)')
            db.execute("INSERT INTO docs VALUES('delivery', 'd-moved-other', ?)", (json.dumps({'destination': {'surface': 'telegram'}, 'state': {'state': 'published'}}),))
            for n, state in enumerate(states):
                db.execute("INSERT INTO docs VALUES('delivery', ?, ?)", (f'd-moved-hv{f"-p{n + 1:06}" if n else ""}', json.dumps({'destination': {'surface': surface}, 'state': state})))
        return self.moves.goal_told(self.record(60))

    def test_that_its_person_was_told_is_what_became_of_the_notice(self):
        here, away = {'state': 'published'}, {'state': 'uncertain'}
        self.assertEqual([self.shown(), self.shown(here), self.shown(here, here), self.shown(here, away), self.shown({'state': 'pending'}), self.shown({'state': 'resolved', 'action': 'settled'}), self.shown({'state': 'resolved', 'action': 'dismissed'})],
                         [False, True, True, False, False, True, False])
        self.assertFalse(self.shown(here, surface='web'), 'the Gateway has it')
        self.receipt('d-moved-hv', None)
        self.assertFalse(self.shown(here, surface='web'), 'it waits to be shown')
        self.receipt('d-moved-hv', 'notice:1')
        self.assertTrue(self.shown(here, surface='web'))

    def test_one_that_an_opener_of_before_ended_is_told_by_the_openers(self):
        goals = [{'whose': 'codex', 'status': 'paused', 'objective': GOAL_}]
        self.assertEqual([self.moves.goal_told(self.record(60, cleared=True, goals=goals, said=said)) for said in ({}, {'goal': {'n': 1}}, {'goal': {'n': 2}})], [False, False, True])

    def test_no_answer_is_read_to_know_what_its_person_was_told(self):
        """One that moved before its core told it: whoever moved it says it, once, whatever the answer says. Their words are told so too, but not of one of the sweep."""
        for by in (None, 'sweep'):
            at = self.at / 'daimon-t60/core'
            shutil.rmtree(at, ignore_errors=True)
            (at / 'handover').mkdir(parents=True)
            (at / f'handover/hv.left-{"owed" if by else "person"}.txt').write_text('Water the roses')
            with contextlib.closing(sqlite3.connect(at / 'core.sqlite')) as db, db:
                db.execute('CREATE TABLE docs(kind, id, body)')
                db.execute("INSERT INTO docs VALUES('delivery', 'd', ?)", (json.dumps({'kind': 'answer', 'turn': 't', 'text': f'{move_topic.GOAL[1]}\n\n{GOAL_}\n\nWater the roses', 'state': {'state': 'published'}, 'destination': {'surface': 'telegram', 'conversation': KEY}}),))
            for cleared in (True, False):
                r = self.record(60, by=by, cleared=cleared, scenario='passed', goals=[{'whose': 'codex', 'status': 'paused', 'objective': GOAL_}])
                self.host.posted = []
                for _ in range(2):
                    self.moves.after(r, {'at': 1000})
                self.assertEqual([''.join(self.host.posted).count(t) for t in (GOAL_, 'Water the roses')], [int(cleared), int(not by)], (by, cleared))

    def test_the_seed_has_the_goal_and_says_who_tells_it(self):
        goal = {'whose': 'codex', 'status': 'paused', 'objective': GOAL_}
        for by in ('sweep', None):
            seed = Moves.seed({'by': by, 'person': True, 'goals': [goal]}, Last(5, 'codex', 's1'))
            self.assertIn(GOAL_, seed)
            self.assertIn('told so with its text, once, by the system and not by you', seed)
            self.assertNotIn('told so', Moves.seed({'by': by, 'person': True, 'goals': [goal | {'status': 'complete'}]}, Last(5, 'codex', 's1')))

    def test_a_wait_for_quota_is_work(self):
        self.phase = {'phase': 'retained_unsent', 'retry_at': 9, 'reason': 'quota'}
        self.assertEqual(self.proved(0, ended=1), 'runs')
        self.assertTrue(json.loads((self.at / 'daimon-t60/move.json').read_text())['ran'])
        self.phase = {'phase': 'retained_unsent', 'retry_at': 9, 'reason': 'unavailable'}
        self.assertEqual(self.proved(0, ended=1), 'failed')
        self.host.stops.clear()
        self.phase = {'phase': 'reconciliation', 'cause': {'cause': 'quota_after_work', 'observed_spend': 1}}
        self.assertEqual((self.proved(0, ended=1), self.host.stops), ('untested', []))

    def test_a_stop_of_the_person_is_no_failure_and_no_proof(self):
        self.stop = {'by': {'kind': 'human', 'id': '7'}, 'at': 2000}
        self.assertEqual(self.proved(0), 'untested')
        self.assertEqual(self.proved(0, turn='running'), 'runs', 'until the turn ended')
        self.assertEqual(self.proved(0, turn='withdrawn'), 'untested', 'one that a Stop took back before it began is over')
        self.assertEqual(self.proved(1), 'passed', 'it was answered all the same')
        self.assertEqual((self.proved(2), self.proved(0, state='failed')), ('failed', 'failed'))
        self.host.stops.clear()
        self.stop['at'] = 500
        self.assertEqual(self.proved(0), 'runs', 'one from before the move')
        self.stop = {'by': {'kind': 'module', 'name': 'brake'}, 'at': 2000}
        self.assertEqual(self.proved(0), 'runs', 'not of a person')
        self.stop, self.host.journal = None, [{'dedup': 'tg:6', 'at': 1500, 'kind': 'control', 'payload': {'x_control': {'command': '/stop', 'args': ''}}}]
        self.assertEqual(self.proved(0), 'untested', 'one that was resumed since')
        self.assertEqual(self.host.stops, [])
        self.verdict('100:61')
        self.record(60, scenario='untested', ended=time.time())
        self.moves.measure = lambda *_: None
        self.moves.leave()
        self.assertIn('100:61', self.host.given, 'the next one of its class is the test')

    def test_who_repairs_is_woken_once_for_one_that_is_up_and_did_not_answer(self):
        self.proved(0, ended=1)
        for _ in range(2):
            self.moves.after(json.loads((self.at / 'daimon-t60/move.json').read_text()), {'at': 1000})
        [(dedup, text)] = self.host.woken
        self.assertEqual(dedup, 'move:hv')
        self.assertIn('class-go class:a', text)

    def in_the_app(self):
        store = str(self.at / 'flag')
        self.host.entry.update(app_home='100:1', flag_store=store)
        app_fake.install(self.at / 'core-one')
        self.host.post = lambda *a: open_topic.Host.post(self.host, *a)
        patch = mock.patch.object(open_topic.releases, 'RELEASES', self.at)
        patch.start()
        self.addCleanup(patch.stop)
        return store

    def test_what_is_told_in_the_app_is_there_once_whatever_was_cut(self):
        store = self.in_the_app()
        for how in ('before', 'after'):
            pathlib.Path(store).unlink(missing_ok=True)
            self.record(60)
            path, run, kept = self.at / 'daimon-t60/move.json', subprocess.run, self.moves.keep
            for n in range(2):  # each part is cut once
                def dies(argv, *a, **k):
                    if how == 'after':
                        run(argv, *a, **k)
                    raise KeyboardInterrupt
                with mock.patch.object(open_topic.releases.subprocess, 'run', dies), self.assertRaises(KeyboardInterrupt):
                    self.moves.say(json.loads(path.read_text()), 'left', ['one', 'two', 'three'])
                # And again right before what it did is written.
                r, times = json.loads(path.read_text()), []
                with mock.patch.object(self.moves, 'keep', lambda r, times=times: kept(r) if 'gives' in r['said']['left'] and not times else times.append(1) or (_ for _ in ()).throw(KeyboardInterrupt)), \
                        self.assertRaises(KeyboardInterrupt):
                    self.moves.say(r, 'left', ['one', 'two', 'three'])
                app_fake.cut(store, how)
                self.moves.say(json.loads(path.read_text()), 'left', ['one', 'two', 'three'][:n + 1])
                r = json.loads(path.read_text())
                r['said']['left']['next'] = 0
                self.moves.say(r, 'left', ['one', 'two', 'three'][:n + 1])
            self.moves.say(r, 'left', ['one', 'two', 'three'])
            self.assertEqual([t for _, t in app_fake.rows(store)], ['one', 'two', 'three'], how)
        at = self.at / 'daimon-t60'
        for _ in range(2):  # also the one of the wait
            with self.moves.slow({'id': 'hv', 'state': 'begun', 'conversation': KEY, 'at': (time.time() - 60) * 1000}, at):
                time.sleep(0.3)
        self.assertEqual([t for _, t in app_fake.rows(store)][3:], [move_topic.MOVING['en']])

    def test_an_abort_takes_away_the_secret_that_its_move_made_and_no_other(self):
        self.host.entry['app_home'] = '100:1'
        at = self.at / 'daimon-t60'
        at.mkdir()
        model = type('M', (), {'entry': self.host.entry})
        for before in (False, True):
            if before:
                (at / 'control.secret').write_text('of before')

            def stage(name, at, *_):
                if not (at / 'control.secret').exists():
                    (at / 'control.secret').write_text('made')
                raise KeyboardInterrupt
            r = self.record(60, state='moving', scenario=None, added=[], steps=[], why=None, tries=1, slept=False, sueno=['/s', 'w'], **{'with': self.host.conf['moves']})
            (at / 'entry.json').unlink(missing_ok=True)
            self.host.stage, self.host.full = stage, lambda: None
            with mock.patch.object(self.host, 'flagged', lambda *_: None), mock.patch.object(self.moves, 'goals', lambda _: (Last(None), None, [], [])), \
                    mock.patch.object(self.moves, 'excluded', lambda *_, **__: None), mock.patch.object(self.moves, 'opens', lambda *_: ('codex', model, None)), self.assertRaises(KeyboardInterrupt):
                self.moves.move(r, 't60', at, None)
            self.assertTrue((at / 'control.secret').exists())
            self.host.begun = {'id': 'hv', 'state': 'aborted', 'reason': 'cut'}
            with mock.patch.object(self.moves, 'after', lambda *_: None), contextlib.redirect_stdout(None):
                self.moves.ends(json.loads((at / 'move.json').read_text()), 't60', at, None)
            self.assertEqual((at / 'control.secret').exists() and (at / 'control.secret').read_text(), before and 'of before')

    def test_it_moves_only_if_the_gateway_still_says_the_harness_its_entry_was_prepared_for(self):
        at = self.at / 'daimon-t60'
        at.mkdir()
        entry = {'being': 'b', 'conversation': {'harness': 'claude'}, 'adapter': {}}
        self.moves.conf['models'].update({'claude': 'theirs'})
        self.host.full, self.host.stage = lambda: None, lambda *_: None
        self.host.deploy = lambda *_, **__: (opened.append(1), done(0))[1]
        self.moves.memory = mock.Mock(adds=lambda *_: [], enrol=lambda *_: ({}, []), sueno='/s', writes='w')
        said = {'harness': 'claude', 'model': None, 'effort': None, 'temporary': None, 'seed': None, 'unread': None}
        silent = Passes('the Gateway that runs does not say what its next turn would run on')
        for last, why in ((said, None), ({**said, 'harness': 'codex'}, 'was prepared for claude, and the Gateway has it go on in codex'), (silent, 'does not say'),
                          (subprocess.TimeoutExpired('next', 60), 'TimeoutExpired'), ({}, 'KeyError')):
            opened, seen, flagged = [], [], self.host.flagged
            r = self.record(60, state='moving', scenario=None, added=[], steps=[], why=None, tries=1, slept=False, **{'with': self.host.conf['moves']})
            with mock.patch.object(open_topic, 'Model', lambda name: type('M', (), {'name': name, 'entry': entry})()), \
                    mock.patch.multiple(self.moves, goals=lambda _: (Last(5, 'claude', 's1'), None, [], []), excluded=lambda *_: None, lives=lambda _: False, report=lambda *_: {'class': 'c'},
                                        continuity=lambda *_: {'crosses': True}, bundle=lambda *_: None, closes=lambda *_: {}, hands_over=lambda c, _: c, seed=lambda *_: 'seed',
                                        movable=lambda _: done(0, '{"pending": 0, "goal": null, "sha256": "s"}'), next=mock.Mock(side_effect=[said, last])), \
                    mock.patch.object(self.host, 'flagged', lambda what, *a: (seen.append(what), flagged(what, *a))[1]):
                self.moves.move(r, 't60', at, None)
            if why is None:
                self.assertEqual((r['why'], opened, seen[-3:]), (None, [1], ['writer', 'exported', 'positioned']))
            else:
                self.assertIn(why, r['why'])
                self.assertEqual((opened, {'writer', 'exported', 'positioned'} & set(seen)), ([], set()), why)

    def test_one_with_no_turns_moves_only_where_a_new_one_opens_on_what_the_gateway_says(self):
        """No turn and no model named for it: the host's own model, on Claude, is the only entry that there is."""
        at = self.at / 'daimon-t60'
        at.mkdir()
        self.named(('general', 'claude'))
        self.host.conf['model'], self.moves.conf['models'], self.moves.off = 'general', {}, True
        self.host.entry = open_topic.Model('general').entry
        self.moves.memory = mock.Mock(adds=lambda *_: [], enrol=lambda *_: ({}, []), sueno='/s', writes='w')
        says = lambda harness: {'harness': harness, 'model': None, 'effort': None, 'temporary': None, 'seed': None, 'unread': None}  # noqa: E731
        silent = Passes('the Gateway that runs does not say what its next turn would run on')
        for first, last, why in ((says('claude'), says('claude'), None), (says('codex'), says('codex'), 'a new one opens on claude'), (says('claude'), says('codex'), 'was prepared for claude, and the Gateway has it go on in codex'),
                                 (says('claude'), silent, 'does not say'), (silent, silent, 'does not say')):
            staged, opened, seen, flagged = [], [], [], self.host.flagged
            self.host.full, self.host.stage = lambda: None, lambda name, at, record, model, _, staged=staged: staged.append(model.entry['conversation']['harness'])
            self.host.deploy = lambda *_, opened=opened, **__: (opened.append(1), done(0))[1]
            r = self.record(60, state='moving', scenario=None, added=[], steps=[], why=None, tries=1, slept=False, **{'with': self.host.conf['moves']})
            with mock.patch.multiple(self.moves, goals=lambda _: (Last(None), None, [], []), excluded=lambda *_: None, lives=lambda _: False, report=lambda *_: {'class': 'c'}, continuity=lambda *_: {'crosses': True},
                                     bundle=lambda *_: None, closes=lambda *_: {}, seed=lambda *_: 'seed', movable=lambda _: done(0, '{"pending": 0, "goal": null, "sha256": "s"}'), next=mock.Mock(side_effect=[first, last])), \
                    mock.patch.object(self.host, 'flagged', lambda what, *a: (seen.append(what), flagged(what, *a))[1]):
                self.moves.move(r, 't60', at, None)
            with self.subTest(first=first, last=last):
                if why is None:
                    self.assertEqual((r['why'], staged, opened, seen[-3:]), (None, ['claude'], [1], ['writer', 'exported', 'positioned']))
                else:
                    self.assertEqual((opened, {'writer', 'exported', 'positioned'} & set(seen)), ([], set()))
                    self.assertIn(why, r['why'])

    def test_the_wait_is_said_once_and_only_while_it_moves(self):
        at = self.at / 'daimon-t60'
        at.mkdir()
        m = {'id': 'hv', 'state': 'begun', 'conversation': KEY, 'at': (time.time() - 60) * 1000}
        for _ in range(2):
            with self.moves.slow(m, at):
                time.sleep(0.2)
        self.assertEqual(self.host.posted, [move_topic.MOVING['en']])
        with self.moves.slow({**m, 'id': 'other', 'at': time.time() * 1000}, at):
            pass
        self.assertEqual(len(self.host.posted), 1, 'a quick one says nothing')

    def test_a_process_with_its_native_session_is_seen(self):
        name = f'session-{os.getpid()}-{time.time_ns()}'
        self.assertFalse(Moves.lives(name))
        p = subprocess.Popen(['sh', '-c', 'sleep 30; :', name])
        try:
            self.assertTrue(Moves.lives(name))
        finally:
            p.kill()
            p.wait()

    def test_its_lists_have_to_be_written(self):
        del self.host.conf['moves']['stay']
        with self.assertRaisesRegex(open_topic.Broken, 'moves needs stay'):
            Moves(self.host, open_topic)

    def test_the_words_have_no_goal_and_no_text_of_the_topic_but_its_goal(self):
        seed = Moves.seed({'goals': [{'whose': 'codex', 'status': 'paused', 'objective': 'Plant'}]}, Last(5, 'codex', 's1'))
        self.assertIn('Plant', seed)
        self.assertIn('NOT set', seed)
        self.assertNotIn('goal', Moves.seed({'goals': []}, Last(5, 'codex', 's1')))
        self.assertEqual(len(move_topic.STAYS), 2)


GOAL_ = 'Plant every tree of the garden along the wall and behind the house, in the order of the list, and water each one twice, but never on a Sunday'


WORDS = {'text': 'x', 'forum_topic_edited': None}


APP = ('session_request', {'instruction': 'i', 'text': 'Which word?', 'author': 7, 'files': [], 'return': {'surface': 'web', 'conversation': KEY, 'message': 'm'}})  # src/app/routing.rs


class Roused(unittest.TestCase):
    """One that moved asleep, at the next look."""

    def look(self, *commissions, wrote=(), stopped_=False, moved=(), queued=0, returns=(), code=0):
        d = tempfile.TemporaryDirectory()
        self.addCleanup(d.cleanup)
        at, stopped = pathlib.Path(d.name), []
        with contextlib.closing(sqlite3.connect(at / 'flag')) as db, db:
            db.executescript('CREATE TABLE journal(seq, dedup, payload, conversation, kind, at, taken_by, entry); CREATE TABLE conversations(id, name); CREATE TABLE obligations(id, requester, executor, state, created_at);')
            db.executemany("INSERT INTO obligations VALUES(?, '100:8', ?, ?, ?)", [(i, KEY, *c) for i, c in enumerate(commissions)])
            db.executemany("INSERT INTO journal VALUES(1, 'd', ?, ?, 'human', ?, ?, 'telegram')", [(json.dumps({'message': {'forum_topic_edited': None}}), KEY, w, 'new' if w >= 100 else None) for w in wrote])
            db.executemany("INSERT INTO journal VALUES(1, 'd', ?, ?, 'human', 50, 'new', 'telegram')", [(json.dumps({'message': m}), KEY) for m in moved])
            db.executemany("INSERT INTO journal VALUES(?, ?, ?, ?, 'return', 200, NULL, ?)", [(2 + n, f'instruction:{n}', json.dumps(p), KEY, entry) for n, (entry, p) in enumerate(returns)])
        (at / 'daimon-t60/core').mkdir(parents=True)
        with contextlib.closing(sqlite3.connect(at / 'daimon-t60/core/core.sqlite')) as db, db:
            db.execute('CREATE TABLE docs(kind, id, body)')
            db.executemany("INSERT INTO docs VALUES('original', 'o', ?)", [(json.dumps({'phase': {'phase': 'queued'}}),)] * queued)

        def read(path, text, *args):
            with contextlib.closing(sqlite3.connect(path)) as db:
                return db.execute(text, args).fetchall()
        m = Moves.__new__(Moves)
        m.human, m.state, m.keep, m.opening = 7, at, lambda r: None, lambda r: 'open'
        m.host = mock.Mock(read=read, flag=(None, at / 'flag'), troubles=[], stop=lambda *a: stopped.append(a) or mock.Mock(returncode=code, stdout='why', stderr=''), rests=lambda at, record: stopped_)
        r = {'conversation': KEY, 'name': 'x', 'scenario': 'asleep', 'closed': False}
        out = m.roused(r, {'at': 100}), r['scenario'], len(stopped)
        self.assertEqual(r.get('waits', False), bool(stopped_ and (wrote or commissions or WORDS in moved or queued or APP in returns)))
        self.record, self.troubles = r, m.host.troubles
        return out

    def test_one_that_never_closes_by_itself_is_a_trouble_and_one_that_is_busy_now_is_not(self):
        for code, told in ((3, []), (4, []), (6, ['x moved asleep and its entry is not closed: why'])):
            self.assertEqual((self.look(code=code), self.troubles), ((False, 'asleep', 1), told))

    def test_one_that_is_stopped_is_silent_whatever_comes(self):
        """By its person, long before, or closed by whoever moved it: `closed` of the record is not asked."""
        self.assertEqual(self.look(wrote=[200], stopped_=True), (False, 'asleep', 0))
        self.assertEqual(self.look(('open', 200), stopped_=True), (False, 'asleep', 0))
        self.assertEqual(self.look(stopped_=True), (False, 'asleep', 1), 'with nothing that waits its entry is closed')
        self.assertEqual(self.look(stopped_=True, moved=[WORDS]), (False, 'asleep', 0), 'nobody closes one with words, which came along')
        self.assertEqual(self.look(stopped_=True, queued=1), (False, 'asleep', 0), 'nor with a return that waits')

    def test_what_went_along_with_it_opens_it_once_it_is_not_stopped(self):
        self.assertEqual(self.look(moved=[WORDS]), (True, 'runs', 0))
        for name in ({'forum_topic_edited': {'name': 'x'}}, {'forum_topic_created': {'name': 'x'}}):
            self.assertEqual(self.look(moved=[name]), (False, 'asleep', 1), 'a name is answered by nobody')

    def test_a_commission_that_was_done_before_the_look_opened_it(self):
        for state in ('open', 'returned'):
            self.assertEqual(self.look((state, 200)), (True, 'runs', 0), state)
        self.assertEqual(self.look(wrote=[200]), (True, 'runs', 0))

    def test_what_is_of_before_or_withdrawn_does_not(self):
        self.assertEqual(self.look(('returned', 50), ('withdrawn', 200), wrote=[50]), (False, 'asleep', 1))

    def test_what_its_person_said_from_the_app_opens_it_and_no_other_return_does(self):
        entry, p = APP
        for one in (p, {**p, 'text': '', 'files': [{'path': '/f'}]}):
            self.assertEqual(self.look(returns=[(entry, one)]), (True, 'runs', 0))
            self.assertEqual((self.record['person'], self.record['dedup'], self.record['seq']), (True, 'instruction:0', 2))
        for other in ({**p, 'obligation': 'o', 'from': '100:8'}, {**p, 'author': 8}, {**p, 'author': None}, {**p, 'op': 'stop'}, {**p, 'text': '  '}):
            self.assertEqual(self.look(returns=[(entry, other)]), (False, 'asleep', 1), other)
        self.assertEqual(self.look(returns=[('alert', p)]), (False, 'asleep', 1))
        self.assertEqual(self.look(returns=[(entry, {**p, 'text': ' /status'}), (entry, {**p, 'text': '/f', 'files': [{'path': '/f'}]}), APP])[0], True)
        self.assertEqual(self.record['dedup'], 'instruction:1', 'words, or a file, go before a command')

    def test_what_its_person_said_from_the_app_waits_for_the_end_of_a_stop(self):
        self.assertEqual(self.look(returns=[APP], stopped_=True), (False, 'asleep', 0))
        self.assertEqual(self.look(returns=[(APP[0], {**APP[1], 'text': '/resume'}), APP]), (True, 'runs', 0))
        self.assertEqual(self.record['dedup'], 'instruction:1')


if __name__ == '__main__':
    unittest.main()
