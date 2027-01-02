"""memory.py without a host: the enrolment in the memory kit's harvest."""
import contextlib
import json
import pathlib
import sqlite3
import subprocess
import tempfile
import unittest
from unittest import mock

import memory
from memory import Memory, Out

KEY = '100:60'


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

    def test_it_is_put_in_both_files_once_and_taken_out_of_the_profile(self):
        self.assertEqual(self.enrol(), ['profile', 'roots:codex', 'watch'])
        self.assertEqual(self.m.facts(KEY, self.entry), {'in_profile': True, 'watched': True, 'initial_lookback_days': 30, 'written_by': 'somebody'})
        self.assertEqual(self.enrol(), [], 'twice adds nothing')
        self.m.stops(KEY, self.entry)
        self.assertEqual([self.m.facts(KEY, self.entry)[f] for f in ('in_profile', 'watched')], [False, True])

    def test_what_the_row_asks_and_is_not_so_enrols_nothing(self):
        with self.assertRaisesRegex(Out, 'does not take'):
            self.enrol(code=1)
        with self.assertRaisesRegex(Out, 'transcripts'):
            self.enrol(roots=None)
        self.assertTrue(self.same())
        self.m.writes = ''
        with self.assertRaisesRegex(Out, 'nobody is named'):
            self.enrol()
        self.m.writes = 'somebody'
        self.before[0]['budget']['initial_lookback_days'] = 2
        self.profile.write_text(json.dumps(self.before[0]))
        with self.assertRaisesRegex(Out, 'looks back 2 days'):
            self.enrol()
        self.assertTrue(self.same())

    def test_one_that_somebody_enrolled_with_another_entry_is_theirs(self):
        with self.assertRaisesRegex(Out, 'another entry'):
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
            flagged = staticmethod(lambda what: [[{'id': k}, {'engine': 'old' if k == '100:64' else 'new'}] for k in case.there])
        self.host = Asked
        patch = mock.patch.object(memory.releases, 'STATE', self.at)
        patch.start()
        self.addCleanup(patch.stop)
        self.conf = {'sueno': str(self.sueno), 'writes': 'somebody', 'transcripts': {'codex': ['/t'], 'claude': ['/c']}, 'not_harvested': {'100:63': 'no model answers there'}}

    def store(self, at, sql='CREATE TABLE docs(kind, id, body)'):
        with contextlib.closing(sqlite3.connect(at / 'core/core.sqlite')) as db, db:
            db.execute(sql)

    def learns(self):
        self.host.troubles = []
        with contextlib.redirect_stdout(None):
            self.host.conf = {'moves': self.conf}
            memory.learns(self.host, lambda *a, **k: (self.asked.append(a), done(self.code, err='no'))[1])
        profile, sueno = (json.loads(p.read_text()) for p in (self.profile, self.sueno))
        return [e['conversation'] for e in profile['inventory'][0]['entries']], [pathlib.Path(e).parent.name for e in sueno['watch']['entries']]

    def test_every_one_is_enrolled_once_and_the_ones_left_out_are_watched(self):
        want = ['100:1', '100:60', '100:62'], ['', 'daimon-t60', 'daimon-t62', 'daimon-t63']
        self.assertEqual(self.learns(), want)
        self.assertEqual((self.host.troubles, len(self.asked)), ([], 2))
        self.assertEqual(self.learns(), want)
        self.assertEqual(len(self.asked), 2, 'with nothing new the kit is not asked')

    def swept(self, **more):
        """What is kept of one that came asleep."""
        r = {'id': 'm', 'conversation': '100:60', 'name': 'x', 'by': 'sweep', 'state': 'moved', 'began': 4000, 'steps': [['report', 5], ['entry', 7]], 'ended': 9, 'scenario': 'asleep', **more}
        (self.at / 'daimon-t60/move.json').write_text(json.dumps(r))

    def listed(self):
        return json.loads(self.sueno.read_text())['asleep']

    def turn(self, state='finished', at=7000):
        """The only one of its core."""
        with contextlib.closing(sqlite3.connect(self.at / 'daimon-t60/core/core.sqlite')) as db, db:
            db.execute("DELETE FROM docs")
            db.execute("INSERT INTO docs VALUES('turn', 't', ?)", (json.dumps({'started_at': at, 'state': {'state': state}}),))

    def test_one_that_moved_asleep_is_enrolled_once_it_had_a_turn_whatever_opened_it(self):
        watch = ['', 'daimon-t60', 'daimon-t62', 'daimon-t63']
        # What its record says of what came decides nothing.
        for record in ({}, {'scenario': 'runs'}):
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
        for look in ('it woke', 'a second look'):
            self.assertEqual((self.learns()[0], self.listed()), (['100:1', '100:62', '100:60'], {'100:60': 7}), look)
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
            self.assertEqual((self.listed(), self.host.troubles), ({'100:60': 7}, []))
            self.assertIn('daimon-t60', self.learns()[1])

    def test_only_one_that_came_asleep_has_a_key(self):
        for how in ({'state': 'moving', 'scenario': None, 'steps': [['report', 5]]}, {'state': 'aborted', 'scenario': None}, {'by': 'message', 'scenario': 'passed'}):
            self.swept(**how)
            self.learns()
            self.assertEqual(self.listed() if 'asleep' in json.loads(self.sueno.read_text()) else {}, {}, how)

    def test_one_that_is_left_out_later_is_not_asked_any_more(self):
        self.learns()
        self.conf['not_harvested']['100:62'] = 'its person said so'
        self.assertEqual(self.learns(), (['100:1', '100:60'], ['', 'daimon-t60', 'daimon-t62', 'daimon-t63']))

    def test_one_that_cannot_be_enrolled_is_told_and_holds_no_other(self):
        del self.conf['transcripts']['codex']
        self.conf['not_harvested'] = {'100:63': ' '}
        self.assertEqual(self.learns()[0], ['100:1', '100:62'])
        self.assertEqual([t.split(' ')[0] for t in self.host.troubles], ['t60', 't63'])
        self.assertIn('does not say why', self.host.troubles[1])

    def test_one_whose_store_is_still_empty_waits_until_a_sleep_can_read_it(self):
        core = self.at / 'daimon-t60/core/core.sqlite'
        core.unlink()
        core.touch()
        self.assertEqual(self.learns(), (['100:1', '100:62'], ['', 'daimon-t62', 'daimon-t63']))
        self.assertEqual(self.host.troubles, [])
        self.store(self.at / 'daimon-t60')
        self.assertEqual(self.learns()[0], ['100:1', '100:62', '100:60'])

    def test_one_whose_store_is_broken_is_told_and_does_not_hold_the_sleeps(self):
        (self.at / 'daimon-t60/core/core.sqlite').write_text('this is no database, and it is long enough to be seen as a file of another kind ' * 20)
        self.assertEqual(self.learns()[1], ['', 'daimon-t62', 'daimon-t63'])
        self.assertEqual([t.split(' ')[0] for t in self.host.troubles], ['t60'])

    def test_one_that_its_person_deleted_is_not_enrolled(self):
        (self.at / 'daimon-t60/opening.json').write_text('{"state": "gone"}')
        (self.at / 'daimon-t62/opening.json').write_text('{"state": "open"}')
        self.assertEqual(self.learns()[0], ['100:1', '100:62'])

    def test_the_kit_knows_from_its_own_file_which_ones_are_not_to_be_read(self):
        self.learns()
        self.assertEqual(json.loads(self.sueno.read_text())['not_harvested'], {'100:63': 'no model answers there'})
        self.conf['not_harvested'] = {}
        self.learns()
        self.assertEqual(json.loads(self.sueno.read_text())['not_harvested'], {})

    def test_a_kit_that_does_not_take_it_leaves_both_files_as_they_were(self):
        self.code, self.conf['not_harvested'] = 1, {}
        self.learns()
        self.assertTrue(self.same())
        self.assertEqual(len(self.host.troubles), 3)


if __name__ == '__main__':
    unittest.main()
