#!/usr/bin/env python3
"""releases.py and start-topic without a host: what a file of a Topic says of a release, and which release start-topic takes.
The crossing itself is tests/core_journeys/j_one_update.py."""
import importlib.machinery
import importlib.util
import os
import pathlib
import tempfile
import unittest
from unittest import mock

import releases

HERE = pathlib.Path(__file__).resolve().parent
loader = importlib.machinery.SourceFileLoader('start_topic', str(HERE / 'start-topic'))
start = importlib.util.module_from_spec(importlib.util.spec_from_loader('start_topic', loader))
loader.exec_module(start)

UNIT = '''[Service]
ExecStart={r}/core-old/bin/daimon-entry /s/entry.json
Restart=on-failure
KillMode=process
'''
RELAY = '''[Service]
ExecStart=/usr/bin/python3 -I {r}/core-old/scripts/telegram_relay.py --token-file /t --listen 127.0.0.1:1
Restart=on-failure
RestartSec=2
'''


class Case(unittest.TestCase):
    def setUp(self):
        held = tempfile.TemporaryDirectory()
        self.addCleanup(held.cleanup)
        self.root = pathlib.Path(held.name)
        self.at = self.root / 'daimon-t60'
        for d in ('core-old', 'core-new', 'core-third', 'daimon-t60/core'):
            (self.root / d).mkdir(parents=True)
        (self.at / 'core/core.sqlite').write_text('x')
        self.points('core-old', 100)
        self.no, self.asked = {}, []  # release: why it does not take the Topic; who was asked, and of whose store
        for of, name, value in ((releases, 'RELEASES', self.root), (releases, 'not_taken', self.asks),
                                (releases, 'entry', mock.Mock(return_value=mock.Mock(returncode=0)))):
            patch = mock.patch.object(of, name, value)
            patch.start()
            self.addCleanup(patch.stop)

    def asks(self, release, _, wrote=None, tmp=None):  # noqa: ARG002
        self.asked.append((release, wrote))
        return self.no.get(release)

    def points(self, release, since):
        (self.root / 'current').unlink(missing_ok=True)
        (self.root / 'current').symlink_to(release)
        os.utime(self.root / 'current', (since, since), follow_symlinks=False)

    def chosen(self):
        with mock.patch.object(start, 'say'):
            return start.choose(self.at, releases.current())

    def test_a_file_names_no_release_and_is_not_changed_twice(self):
        entry = f'{{"adapter": {{"program": "{self.root}/core-old/bin/a", "args": ["{self.root}/current/x"]}}, "dir": "/s/core"}}'
        for text in (UNIT.format(r=self.root), RELAY.format(r=self.root), entry):
            self.assertTrue(releases.pinned(text))
            now = releases.follows('t60', text)
            self.assertFalse(releases.pinned(now), now)
            self.assertEqual(releases.follows('t60', now), now)
        self.assertEqual(releases.follows('t60', entry), '{"adapter": {"program": "{release}/bin/a", "args": ["{release}/x"]}, "dir": "/s/core"}')
        unit, relay = (releases.follows('t60', t.format(r=self.root)) for t in (UNIT, RELAY))
        self.assertIn(f'ExecStart=/usr/bin/python3 -I {self.root}/current/scripts/topic/start-topic t60\n', unit)
        self.assertEqual((unit.count('Restart='), unit.count('RestartForceExitStatus=75\n'), unit.count('KillMode=process')), (1, 1, 1))
        self.assertIn('start-topic t60 relay --token-file /t --listen 127.0.0.1:1\n', relay)
        self.assertNotIn('75', relay)
        self.assertIn('start-topic t61\n', releases.follows('t61', unit))

    def test_one_that_never_opened_has_nobody_to_go_back_to(self):
        self.no['core-old'] = 'x'
        self.assertEqual([self.chosen() for _ in range(5)], ['core-old'] * 5)
        self.assertEqual((releases.record(self.at), self.asked), ({'ran': 'core-old'}, []))

    def test_another_release_is_tried_three_times_with_one_copy(self):
        releases.keep(self.at, {'opened': 'core-old'})
        self.points('core-new', 200)
        now = releases.current()
        self.assertEqual([self.chosen() for _ in range(3)], ['core-new'] * 3)
        self.assertEqual(start.serving(releases.record(self.at), now), 'core-new', 'its relay goes with it')
        self.assertEqual([p.name for p in self.at.glob('before/*')], ['core-old'])
        self.assertEqual([self.chosen() for _ in range(3)], ['core-old'] * 3)
        self.assertEqual(start.serving(releases.record(self.at), now), 'core-old')
        self.assertIn('3 tries', releases.record(self.at)['refused']['why'])
        self.points('core-new', 300)  # set again: tried again
        self.assertEqual(self.chosen(), 'core-new')

    def test_the_way_back_is_asked_of_whoever_ran_last(self):
        releases.keep(self.at, {'opened': 'core-old'})
        self.points('core-new', 200)
        self.assertEqual(self.chosen(), 'core-new')
        # A third one, while that one was tried: the store is not of the one that opened, and is not copied as if it were.
        (self.at / 'core/core.sqlite').write_text('of core-new')
        self.points('core-third', 250)
        self.assertEqual((self.chosen(), self.asked[-1]), ('core-third', ('core-third', 'core-new')))
        self.assertEqual({p.name: (p / 'core.sqlite').read_text() for p in self.at.glob('before/*')}, {'core-old': 'x'})
        # And the one before, by `use`: it is asked, and taken back only so.
        self.points('core-old', 300)
        self.assertEqual((self.chosen(), self.asked[-1]), ('core-old', ('core-old', 'core-third')))
        self.assertEqual(releases.record(self.at), {'opened': 'core-old', 'ran': 'core-old'})
        self.points('core-new', 400)
        self.chosen()
        self.no['core-old'] = 'a store of later'
        self.points('core-old', 500)
        self.assertEqual([self.chosen(), self.chosen()], [None, None])
        self.assertEqual(releases.entry.call_count, 1)

    def test_settings_that_the_one_before_refuses_leave_no_topic_with_nobody(self):
        entry, new = self.at / 'entry.json', {'projects_registry': '/r.json', 'project_rest_ms': 5}
        entry.write_text(releases.json.dumps({'status': 'x', **new}))
        entry.chmod(0o600)
        taken = lambda: releases.json.loads(entry.read_text())  # noqa: E731
        refuses = lambda release, at, wrote=None, tmp=None: release == 'core-old' and 'projects_registry' in taken() and 'unknown field' or None  # noqa: ARG005, E731
        releases.keep(self.at, {'opened': 'core-old'})
        self.points('core-new', 200)
        with mock.patch.object(releases, 'not_taken', refuses):
            self.assertEqual([self.chosen() for _ in range(5)], ['core-new'] * 3 + ['core-old'] * 2)
            kept = releases.record(self.at)
            self.assertEqual((taken(), kept['left_out'], kept['refused']['stopped']), ({'status': 'x'}, new, False))
            self.assertIn('projects_registry', kept['refused']['why'])
            self.assertEqual(entry.stat().st_mode & 0o777, 0o600)
            # Its own again: nothing comes back, and with the later one it does.
            self.points('core-old', 250)
            self.assertEqual((self.chosen(), taken()), ('core-old', {'status': 'x'}))
            self.points('core-new', 300)
            self.assertEqual((self.chosen(), taken()), ('core-new', {'status': 'x', **new}))
            self.assertNotIn('left_out', releases.record(self.at))

    def test_a_cut_between_the_record_and_the_file_loses_no_setting(self):
        entry = self.at / 'entry.json'
        entry.write_text('{"project": "a"}')
        kept = {'opened': 'core-old'}
        with mock.patch.object(releases, 'settings', side_effect=OSError), self.assertRaises(OSError):
            releases.leave_out(self.at, kept)
        kept = releases.record(self.at)
        releases.leave_out(self.at, kept)
        self.assertEqual(entry.read_text(), '{}\n')
        releases.put_back(self.at, releases.record(self.at))
        self.assertEqual(releases.json.loads(entry.read_text()), {'project': 'a'})

    def test_work_begun_for_a_project_is_set_aside_with_nobody_else_to_take_it(self):
        (self.at / 'entry.json').write_text('{}')
        releases.keep(self.at, {'opened': 'core-old'})
        self.points('core-new', 200)
        for _ in range(3):
            self.chosen()
        self.no['core-old'] = 'open work of a project'
        releases.entry.side_effect = lambda release, what, *a, **k: self.no.clear()  # noqa: ARG005
        self.assertEqual(self.chosen(), 'core-old')
        self.assertEqual(releases.entry.call_args.args, ('core-new', 'set-aside', self.at / 'entry.json', '--all-stopped'))

    def test_a_topic_is_one_that_served(self):
        with mock.patch.object(releases, 'STATE', self.root), mock.patch.object(releases, 'UNITS', self.root):
            for name, store, unit, record in (('model', 0, 1, None), ('t60', 1, 1, None), ('t61', 1, 0, None), ('t62', 1, 1, '{"ran": "core-old"}'), ('t63', 1, 1, '{"opened": "core-old"}')):
                at = self.root / f'daimon-{name}'
                (at / 'core').mkdir(parents=True, exist_ok=True)
                (at / 'entry.json').write_text('{}')
                if store:
                    (at / 'core/core.sqlite').write_text('')
                if unit:
                    (self.root / f'{at.name}.service').write_text('')
                if record:
                    (at / 'release.json').write_text(record)
            self.assertEqual([n for n, _ in releases.topics()], ['t60', 't63'])
            (self.root / 'daimon-t61/opening.json').write_text('{"state": "failed"}')  # its opener took its units away
            self.assertEqual([n for n, _ in releases.topics()], ['t60', 't61', 't63'])

    def test_the_copies_are_what_a_release_writes_and_of_the_last_ones(self):
        for d in ('core/adapter', 'core/workspace', 'backup-1-core-x'):
            (self.at / d).mkdir()
        for n, release in enumerate(('a', 'b', 'c', 'a', 'd')):
            releases.copy_core(self.at, release)
            os.utime(self.at / 'before' / release, (n, n))
        self.assertEqual(sorted(p.name for p in self.at.glob('before/*')), ['a', 'c', 'd'])
        self.assertEqual(sorted(p.name for p in self.at.glob('before/d/*')), ['adapter', 'core.sqlite'])
        self.assertTrue((self.at / 'backup-1-core-x').is_dir() and (self.at / 'core/workspace').is_dir())

    def test_one_that_does_not_read_the_topic_writes_nothing_there(self):
        releases.keep(self.at, {'opened': 'core-old'})
        self.points('core-new', 200)
        self.no['core-new'] = 'it does not read it'
        self.assertEqual([self.chosen(), self.chosen()], ['core-old'] * 2)
        self.assertFalse((self.at / 'before').exists())
        releases.entry.assert_not_called()  # the entry that serves gives the alert

    def test_with_nobody_who_can_take_it_it_stays_stopped_and_is_told_once(self):
        releases.keep(self.at, {'opened': 'core-old'})
        self.points('core-new', 200)
        for _ in range(3):
            self.chosen()
        (self.at / 'entry.json').write_text('{"project": "a"}')
        self.no['core-old'] = 'a store of later'
        self.assertEqual([self.chosen(), self.chosen()], [None, None])
        self.assertEqual([c.args[1] for c in releases.entry.call_args_list], ['set-aside', 'not-opened'])
        self.assertEqual(releases.json.loads((self.at / 'entry.json').read_text()), {'project': 'a'}, 'as it was')
        self.assertIn('a store of later', releases.record(self.at)['refused']['why'])


if __name__ == '__main__':
    unittest.main()
