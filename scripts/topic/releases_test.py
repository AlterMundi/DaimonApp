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


def program(name):
    loader = importlib.machinery.SourceFileLoader(name.replace('-', '_'), str(HERE / name))
    module = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
    loader.exec_module(module)
    return module


start, update = program('start-topic'), program('daimon-release')

REAL = releases.not_taken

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

    def asks(self, release, _, wrote=None, tmp=None, actual=False):  # noqa: ARG002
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
        self.assertEqual([c.args[1] for c in releases.entry.call_args_list].count('not-opened'), 1)

    def projects(self, states, settings):
        """Releases with these STATEs, over an entry.json with these settings: (what it has now, whether `release` takes it)."""
        entry = self.at / 'entry.json'
        entry.write_text(releases.json.dumps({'status': 'x', **settings}))
        entry.chmod(0o600)

        def taken():
            return releases.json.loads(entry.read_text())

        def takes(release, at, wrote=None, tmp=None, actual=False):  # noqa: ARG001
            return self.no.get(release) or (states[release] < 2 and 'projects_registry' in taken() and 'unknown field' or None)

        def asked(release, what, *_, **__):
            if what == 'set-aside':
                self.no.pop('core-old', None)
            return mock.Mock(returncode=0, stdout=releases.json.dumps({'ok': True, 'state': states[release]}))
        releases.entry.side_effect = asked
        patch = mock.patch.object(releases, 'not_taken', takes)
        patch.start()
        self.addCleanup(patch.stop)
        return taken

    def test_settings_that_the_one_before_refuses_leave_no_topic_with_nobody(self):
        new = {'projects_registry': '/r.json', 'project_rest_ms': 5}
        taken = self.projects({'core-old': 1, 'core-third': 1, 'core-new': 2}, new)
        releases.keep(self.at, {'opened': 'core-old'})
        self.points('core-new', 200)
        self.assertEqual([self.chosen() for _ in range(5)], ['core-new'] * 3 + ['core-old'] * 2)
        kept = releases.record(self.at)
        self.assertEqual((taken(), releases.left(self.at), kept['refused']['stopped']), ({'status': 'x'}, new, False))
        self.assertIn('core-old does not know the projects', kept['refused']['why'])
        self.assertEqual((self.at / 'entry.json').stat().st_mode & 0o777, 0o600)
        # Another one that refuses them, a repair of the first, does not get them back; the later one does.
        self.points('core-third', 250)
        self.assertEqual((self.chosen(), taken()), ('core-third', {'status': 'x'}))
        self.points('core-new', 300)
        self.assertEqual((self.chosen(), taken()), ('core-new', {'status': 'x', **new}))
        self.assertFalse((self.at / 'left-out.json').exists())
        # What a hand takes out then stays out.
        releases.settings(self.at, lambda v: v.pop('project_rest_ms'))
        self.points('core-old', 350)
        self.chosen()
        self.points('core-new', 400)
        self.chosen()
        self.assertEqual(taken(), {'status': 'x', 'projects_registry': '/r.json'})

    def test_one_that_knows_the_projects_keeps_them_whatever_its_answer_fails_for(self):
        new = {'projects_registry': '/r.json'}
        taken = self.projects({'core-old': 2, 'core-new': 3}, new)
        releases.keep(self.at, {'opened': 'core-old'})
        self.points('core-new', 200)
        for _ in range(3):
            self.chosen()
        answers = iter(['it cannot be known', None])
        with mock.patch.object(releases, 'not_taken', lambda *_, **__: next(answers)):
            self.assertEqual(self.chosen(), 'core-old')
        self.assertEqual(taken(), {'status': 'x', **new})
        self.assertNotIn('does not know', releases.record(self.at)['refused']['why'])
        self.assertNotIn('set-aside', [c.args[1] for c in releases.entry.call_args_list])
        # One that has opened has them back too, where they were out.
        releases.leave_out(self.at)
        self.points('core-old', 300)
        self.assertEqual((self.chosen(), taken()), ('core-old', {'status': 'x', **new}))

    def test_a_broken_file_is_recorded_as_the_refusal(self):
        (self.at / 'entry.json').write_text('{')
        releases.keep(self.at, {'opened': 'core-old'})
        (self.at / 'left-out.json').write_text('{"project": "a"}')
        self.points('core-new', 200)
        self.no.update({'core-new': 'bad config', 'core-old': 'bad config'})
        releases.entry.return_value = mock.Mock(returncode=0, stdout='{"ok": false, "state": 1, "error": "bad config"}')
        self.assertIsNone(self.chosen())
        kept = releases.record(self.at)
        self.assertTrue(kept['refused']['stopped'] and 'bad config' in kept['refused']['why'], kept)
        self.assertEqual(releases.left(self.at), {'project': 'a'})

    def test_a_cut_between_the_record_and_the_file_loses_no_setting(self):
        entry = self.at / 'entry.json'
        entry.write_text('{"project": "a"}')
        with mock.patch.object(releases, 'settings', side_effect=OSError), self.assertRaises(OSError):
            releases.leave_out(self.at)
        self.assertEqual((entry.read_text(), releases.left(self.at)), ('{"project": "a"}', {'project': 'a'}))
        releases.leave_out(self.at)
        self.assertEqual(entry.read_text(), '{}\n')
        with mock.patch.object(releases, 'settings', side_effect=OSError), self.assertRaises(OSError):
            releases.put_back(self.at)
        self.assertEqual(releases.left(self.at), {'project': 'a'})
        releases.put_back(self.at)
        self.assertEqual(releases.json.loads(entry.read_text()), {'project': 'a'})

    def test_work_begun_for_a_project_is_set_aside_with_nobody_else_to_take_it(self):
        self.projects({'core-old': 1, 'core-new': 2}, {})
        releases.keep(self.at, {'opened': 'core-old'})
        self.points('core-new', 200)
        for _ in range(3):
            self.chosen()
        self.no['core-old'] = 'open work of a project'
        self.assertEqual(self.chosen(), 'core-old')
        self.assertIn(mock.call('core-new', 'set-aside', self.at / 'entry.json', '--all-stopped', tmp=self.at), releases.entry.call_args_list)

    def test_a_release_that_knows_the_projects_never_serves_without_their_settings(self):
        new = {'projects_registry': '/r.json', 'project': 'a', 'project_conversations': 2, 'project_rest_ms': 5}
        states = {'core-old': 1, 'core-new': 2}
        taken = self.projects(states, new)
        releases.leave_out(self.at)
        releases.keep(self.at, {'opened': 'core-old', 'ran': 'core-old'})

        def refused(why):
            kept = releases.record(self.at)
            self.assertEqual((kept['ran'], releases.left(self.at), taken()), ('core-old', new, {'status': 'x'}), kept)
            self.assertFalse(kept['refused']['stopped'], kept)
            self.assertIn(why, kept['refused']['why'])
        # The file cannot be written.
        (self.at / 'entry.json.new').mkdir()
        self.points('core-new', 300)
        self.assertEqual([self.chosen(), self.chosen()], ['core-old'] * 2)
        refused('could not be put back for core-new (IsADirectoryError')
        releases.shutil.rmtree(self.at / 'entry.json.new')
        # It does not say what it knows, and then takes the Topic all the same.
        known = states.pop('core-new')
        with mock.patch.object(releases, 'not_taken', return_value=None):
            self.points('core-new', 350)
            for _ in range(3):
                self.assertRaisesRegex(releases.Silent, 'does not say whether it knows', self.chosen)
            self.assertEqual(self.chosen(), 'core-old')
        refused('no answer')
        # The one that runs is not stopped for an answer that fails.
        states.pop('core-old')
        self.points('core-old', 400)
        with mock.patch.object(releases, 'not_taken', return_value=None):
            self.assertEqual(self.chosen(), 'core-old')
        self.assertNotIn('refused', releases.record(self.at))
        states.update({'core-old': 1, 'core-new': known})
        self.points('core-new', 450)
        self.assertEqual((self.chosen(), taken()), ('core-new', {'status': 'x', **new}))
        self.assertEqual(releases.left(self.at), {})

    def returns(self, fails):
        """core-new, which knows the projects, did not open in its three tries: core-old, which refuses their settings, is to go on. What a release says
        is what the file it is given has; `fails` (release, what) may make one answer time out. Only the programs are stood in for."""
        states = {'core-old': 1, 'core-new': 2}
        (self.at / 'entry.json').write_text('{"status": "x", "project": "a"}')
        releases.keep(self.at, {'opened': 'core-old', 'ran': 'core-new', 'trying': {'release': 'core-new', 'since': 100, 'tries': 3}})
        self.points('core-new', 100)

        def says(release, what, *args, **_):
            if (silence := fails(release, what)) is not None:
                return silence
            if what == 'rollback-check':
                return mock.Mock(returncode=0, stdout='{"ok": true, "blockers": []}')
            if what != 'takes-over':
                return mock.Mock(returncode=0, stdout='')
            refused = states[release] < 2 and 'project' in releases.json.loads(pathlib.Path(args[0]).read_text())
            said = {'ok': not refused, 'state': states[release], **({'error': 'unknown field `project`'} if refused else {})}
            return mock.Mock(returncode=int(refused), stdout=releases.json.dumps(said))
        releases.entry.side_effect = says
        patch = mock.patch.object(releases, 'not_taken', REAL)
        patch.start()
        self.addCleanup(patch.stop)

    def test_one_that_refuses_the_file_it_would_get_does_not_go_on(self):
        self.returns(lambda *_: None)
        (self.at / 'entry.json.new').mkdir()
        self.assertEqual([self.chosen(), self.chosen()], [None, None])
        kept = releases.record(self.at)
        self.assertTrue(kept['refused']['stopped'], kept)
        self.assertIn('core-old does not read this Topic: unknown field `project`', kept['refused']['why'])
        self.assertEqual(kept['ran'], 'core-new')
        told = [c.args[1] for c in releases.entry.call_args_list]
        self.assertEqual((told.count('not-opened'), told.count('set-aside')), (1, 0))
        # Once the file can be written, it is asked for again.
        releases.shutil.rmtree(self.at / 'entry.json.new')
        self.points('core-old', 200)
        self.assertEqual(self.chosen(), 'core-old')
        self.assertEqual(releases.json.loads((self.at / 'entry.json').read_text()), {'status': 'x'})

    def test_the_file_is_made_fit_once_the_answers_come(self):
        left = [2]

        def fails(release, what):
            if (release, what) == ('core-old', 'takes-over') and left[0]:
                left[0] -= 1
                raise releases.subprocess.TimeoutExpired('daimon-entry', 300)
        self.returns(fails)
        self.assertEqual([self.started() for _ in range(3)], ['core-old'] * 3)
        kept = releases.record(self.at)
        self.assertEqual((left[0], kept['refused']['stopped'], kept['ran']), (0, False, 'core-old'))
        self.assertEqual((releases.json.loads((self.at / 'entry.json').read_text()), releases.left(self.at)), ({'status': 'x'}, {'project': 'a'}))
        # Nothing ever starts it on a file that it refuses, also when that came later.
        releases.settings(self.at, lambda v: v.update(project='b'))
        self.assertEqual((self.chosen(), releases.json.loads((self.at / 'entry.json').read_text())), ('core-old', {'status': 'x'}))
        releases.settings(self.at, lambda v: v.update(project='b'))
        (self.at / 'entry.json.new').mkdir()
        self.assertEqual([self.chosen(), self.chosen()], [None, None])
        kept = releases.record(self.at)
        self.assertTrue(kept['refused']['stopped'] and 'unknown field' in kept['refused']['why'], kept)

    def started(self):
        """What a start by the unit comes to: the release that serves, or the code it ends with. systemd starts it again unless that is 0."""
        ran = []
        with mock.patch.object(releases, 'STATE', self.root), mock.patch.object(start, 'relay_runs', lambda *_: True), mock.patch.object(start, 'say'), \
                mock.patch.object(start, 'become', lambda program, *_, **__: ran.append(program.parts[-3])), mock.patch.object(start.time, 'sleep') as slept:
            code = start.main('t60')
        if code:
            slept.assert_called_once_with(start.PAUSE)
        return ran[0] if ran else code

    def alerts(self, kind):
        return [c.args for c in releases.entry.call_args_list if c.args[1] == kind]

    def test_a_silence_is_no_refusal(self):
        def times_out():
            raise releases.subprocess.TimeoutExpired('daimon-entry', 300)

        def does_not_run():
            raise FileNotFoundError('daimon-entry')
        for silence in (times_out, does_not_run, lambda: mock.Mock(returncode=1, stdout='Killed')):
            # The one that is to go on, or the one that says what it left.
            for silent in (('core-old', 'takes-over'), ('core-new', 'rollback-check')):
                with self.subTest(silent=silent):
                    is_silent = [True]
                    self.returns(lambda *asked, now=is_silent, of=silent, does=silence: does() if now[0] and asked == of else None)
                    self.assertEqual([self.started() for _ in range(7)], [1] * 7)
                    self.assertNotIn('refused', releases.record(self.at))
                    self.assertFalse(self.alerts('not-opened'))
                    # It lasts: from the fifth start in an hour that is told, by whoever can.
                    self.assertTrue(self.alerts('keeps-ending'))
                    self.assertIn('no answer', self.alerts('keeps-ending')[0][3])
                    is_silent[0] = False
                    self.assertEqual([self.started() for _ in range(2)], ['core-old'] * 2)
                    kept = releases.record(self.at)
                    self.assertEqual((kept['refused']['stopped'], kept['ran']), (False, 'core-old'))
                    # The same for the one that goes on already.
                    is_silent[0] = True
                    if silent[0] == 'core-old':
                        self.assertEqual([self.started() for _ in range(3)], [1] * 3)
                        self.assertEqual(releases.record(self.at)['refused'], kept['refused'])
                        is_silent[0] = False
                    self.assertEqual(self.started(), 'core-old')
                    releases.entry.reset_mock()

    def test_a_silent_new_release_has_its_tries(self):
        is_silent = [True]

        def fails(release, what):
            if is_silent[0] and release == 'core-new':
                raise releases.subprocess.TimeoutExpired('daimon-entry', 300)
        self.returns(fails)
        served = {'opened': 'core-old', 'ran': 'core-old'}
        releases.keep(self.at, served)
        self.assertEqual(self.started(), 1)
        self.assertEqual(releases.record(self.at)['trying']['tries'], 1)
        is_silent[0] = False
        self.assertEqual(self.started(), 'core-new')
        # Silent in all of them: the one before goes on, and `current` says so until it is set again.
        is_silent[0] = True
        releases.keep(self.at, served)
        self.assertEqual([self.started() for _ in range(5)], [1] * 3 + ['core-old'] * 2)
        self.assertIn('no answer', releases.record(self.at)['refused']['why'])
        # Back by `use` to the one that opened, which is silent: nobody else is to take it, and it is asked until it answers.
        releases.keep(self.at, {'opened': 'core-new', 'ran': 'core-old'})
        self.points('core-new', 300)
        self.assertEqual([self.started() for _ in range(4)], [1] * 4)
        is_silent[0] = False
        self.assertEqual(self.started(), 'core-new')

    def test_the_way_back_by_use_starts_none_that_refuses_the_file(self):
        self.returns(lambda *_: None)
        releases.keep(self.at, {'opened': 'core-new', 'ran': 'core-new'})
        (self.at / 'entry.json.new').mkdir()
        self.points('core-old', 200)
        self.assertEqual([self.chosen(), self.chosen()], ['core-new'] * 2)
        kept = releases.record(self.at)
        self.assertEqual((kept['ran'], kept['refused']['release'], kept['refused']['stopped']), ('core-new', 'core-old', False), kept)

    def test_use_takes_the_settings_out_of_all_or_of_none(self):
        def has():
            return [releases.json.loads((self.root / f'daimon-{n}/entry.json').read_text()) for n in ('t60', 't61')]
        for n in ('t60', 't61'):
            (self.root / f'daimon-{n}').mkdir(exist_ok=True)
            (self.root / f'daimon-{n}/entry.json').write_text(f'{{"project": "{n}"}}')
        both, link = has(), self.root / 'current'
        found = [('t60', self.at)]
        for of, name, value in ((releases, 'STATE', self.root), (releases, 'topics', lambda: found), (releases, 'state', lambda *_: 1),
                                (releases, 'not_taken', lambda release, _, wrote=None, tmp=None: wrote and self.no.get(release)), (update, 'whole', lambda _: None)):
            patch = mock.patch.object(of, name, value)
            patch.start()
            self.addCleanup(patch.stop)
        releases.keep(self.at, {'opened': 'core-new', 'ran': 'core-new'})
        self.points('core-new', 200)
        # One keeps something open, or cannot be written, or the link cannot move.
        self.no['core-old'] = 'open work of a project'
        with self.assertRaisesRegex(SystemExit, '(?s)t60: open work of a project.*--all-stopped.*Nothing changed'):
            update.use('core-old')
        self.no.clear()
        for block in (self.root / 'daimon-t61/entry.json.new', self.root / 'current.new'):
            block.mkdir()
            with self.assertRaisesRegex(SystemExit, 'Nothing changed'):
                update.use('core-old')
            releases.shutil.rmtree(block)
            self.assertEqual((has(), link.resolve().name), (both, 'core-new'))
            self.assertFalse(any((self.root / f'daimon-{n}/left-out.json').exists() for n in ('t60', 't61')))
        with mock.patch('builtins.print'):
            update.use('core-old')
        self.assertEqual((has(), link.resolve().name), ([{}, {}], 'core-old'))
        self.assertEqual(releases.left(self.at), {'project': 't60'})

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
        self.assertNotIn('not-opened', [c.args[1] for c in releases.entry.call_args_list])  # the entry that serves gives the alert

    def test_with_nobody_who_can_take_it_it_stays_stopped_and_is_told_once(self):
        releases.keep(self.at, {'opened': 'core-old'})
        self.points('core-new', 200)
        for _ in range(3):
            self.chosen()
        self.no['core-old'] = 'a store of later'
        self.assertEqual([self.chosen(), self.chosen()], [None, None])
        self.assertEqual([c.args[1] for c in releases.entry.call_args_list if c.args[1] != 'takes-over'], ['not-opened'])
        self.assertIn('a store of later', releases.record(self.at)['refused']['why'])


if __name__ == '__main__':
    unittest.main()
