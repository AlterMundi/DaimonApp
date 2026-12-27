#!/usr/bin/env python3
"""releases.py and start-topic without a host: what a file of a Topic says of a release, and which release start-topic takes.
The crossing itself is tests/core_journeys/j_one_update.py."""
import contextlib
import importlib.machinery
import importlib.util
import io
import os
import pathlib
import signal
import subprocess
import tempfile
import unittest
from unittest import mock

import releases

HERE = pathlib.Path(__file__).resolve().parent
loader = importlib.machinery.SourceFileLoader('start_topic', str(HERE / 'start-topic'))
start = importlib.util.module_from_spec(importlib.util.spec_from_loader('start_topic', loader))
loader.exec_module(start)
loader = importlib.machinery.SourceFileLoader('daimon_release', str(HERE / 'daimon-release'))
serves = importlib.util.module_from_spec(importlib.util.spec_from_loader('daimon_release', loader))
loader.exec_module(serves)
loader = importlib.machinery.SourceFileLoader('first_crossing', str(HERE / 'first-crossing.py'))
crossing = importlib.util.module_from_spec(importlib.util.spec_from_loader('first_crossing', loader))
loader.exec_module(crossing)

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
NOT_TAKEN = releases.not_taken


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

    def test_a_topic_paused_by_the_person_waits_and_is_not_given_up(self):
        releases.keep(self.at, {'opened': 'core-old'})
        self.points('core-new', 200)
        self.assertEqual([self.chosen() for _ in range(3)], ['core-new'] * 3)
        said = releases.json.dumps
        releases.entry.return_value = mock.Mock(returncode=0, stdout=said({'ok': True, 'state': 2}))
        paused = ({'ok': False, 'blockers': ['everything is paused'], 'until': (releases.time.time() + 600) * 1000}, mock.Mock(returncode=1))
        over = ({**paused[0], 'until': (releases.time.time() - 1) * 1000}, paused[1])  # it ended while the answer came
        answers = [paused, over, ({'ok': True, 'blockers': []}, mock.Mock(returncode=0))]
        with mock.patch.object(releases, 'not_taken', NOT_TAKEN), mock.patch.object(releases, 'left_by', side_effect=answers) as left, \
                mock.patch.object(releases.time, 'sleep') as slept:
            self.assertEqual(self.chosen(), 'core-old')
        self.assertEqual((left.call_count, slept.call_count), (3, 2))
        self.assertFalse(releases.record(self.at)['refused']['stopped'])

    def test_until_when_a_topic_stays_for_the_pause_is_said_by_the_one_that_ran(self):
        releases.entry.return_value = mock.Mock(returncode=0, stdout=releases.json.dumps({'ok': True, 'state': 1}))
        paused = ({'ok': False, 'blockers': ['everything is paused'], 'until': 5000}, mock.Mock(returncode=1))
        for kept, says, until in (({'opened': 'core-new', 'ran': 'core-new'}, paused, 5), ({'opened': 'core-new'}, ({'ok': True, 'blockers': []}, None), None),
                                  ({'opened': 'core-old'}, None, None), ({}, None, None), ({'opened': 'core-new'}, OSError(), None)):
            releases.keep(self.at, kept)
            with mock.patch.object(releases, 'left_by', side_effect=[says]) as left:
                self.assertEqual(releases.held_until('core-old', self.at), until, kept)
            if says:
                self.assertEqual(left.call_args.args, ('core-new', self.at, 1, None))

    def test_which_releases_that_could_serve_do_not_read_a_pause(self):
        says = {'core-new': '{"ok": false, "state": 2}', 'core-old': '{"ok": false, "state": 1}', 'core-mute': '', 'core-odd': '{"state": "2"}', 'core-slow': None,
                'core-damaged': '{"state": 1}', 'core-first': '{"state": 1}'}
        for name in says:
            for f in ('bin/daimon-entry', serves.RECORD, *(('scripts/topic/start-topic',) if name != 'core-first' else ())):
                (self.root / name / f).parent.mkdir(parents=True, exist_ok=True)
                (self.root / name / f).write_text('')

        def entry(release, *args, seconds):
            self.assertEqual(args, ('takes-over', '/dev/null/entry.json'))
            if says[release] is None:
                raise subprocess.TimeoutExpired('x', seconds)
            return mock.Mock(stdout=says[release])
        out = io.StringIO()
        with mock.patch.object(releases, 'entry', entry), mock.patch.object(serves, 'whole', lambda r: r == 'core-damaged' and 'not whole' or None), contextlib.redirect_stdout(out):
            serves.reads_pause()
        self.assertEqual(releases.json.loads(out.getvalue()), {'do_not_read': ['core-old'], 'not_known': ['core-mute', 'core-odd', 'core-slow']})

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
        self.no['core-old'] = 'a store of later'
        self.assertEqual([self.chosen(), self.chosen()], [None, None])
        self.assertEqual(releases.entry.call_count, 1)
        self.assertIn('a store of later', releases.record(self.at)['refused']['why'])


class Use(unittest.TestCase):
    """`use`, ended or failing at each step: the units name the release of before unless `current` is what it was, and what it says is what there is."""

    def setUp(self):
        held = tempfile.TemporaryDirectory()
        self.addCleanup(held.cleanup)
        self.root = pathlib.Path(held.name)
        self.unit, self.link = self.root / 'daimon-t60.service', self.root / 'current'
        self.unit.write_text('of current')
        for d in ('core-old', 'core-new'):
            (self.root / d).mkdir()
        self.link.symlink_to('core-old')
        self.steps, self.known = [], 'of current'  # what was done, and what systemd read last
        self.at = {}  # step: what comes with it
        for s in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
            self.addCleanup(signal.signal, s, signal.getsignal(s))
        replace = pathlib.Path.replace

        def reload(*_, **__):
            self.step('reload')
            self.known = self.unit.read_text()

        def renames(path, to):
            if to != self.link:
                return replace(path, to)
            self.step('before')
            replace(path, to)
            self.step('after')
        for of, name, value in ((releases, 'RELEASES', self.root), (releases, 'topics', lambda: [('t60', self.root)]), (releases, 'not_taken', lambda *_, **__: None),
                                (releases, 'half', lambda *_: {self.unit: 'of core-old'}), (serves, 'whole', lambda _: None),
                                (serves.subprocess, 'run', reload), (pathlib.Path, 'replace', renames)):
            patch = mock.patch.object(of, name, value)
            patch.start()
            self.addCleanup(patch.stop)

    def step(self, name):
        self.steps.append(name)
        if does := self.at.get(f'{name} {self.steps.count(name)}'):
            does()

    def use(self, **at):
        self.at = {k.replace('_', ' '): v for k, v in at.items()}
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            try:
                serves.use('core-new')
            except SystemExit as e:
                return 1, f'{out.getvalue()}{e}'
        return 0, out.getvalue()

    def is_there(self, link, unit, known=None):
        self.assertEqual((self.link.readlink().name, self.unit.read_text(), self.known), (link, unit, known or unit))
        log = self.root / 'deploy-log.txt'
        self.assertEqual(log.exists() and log.read_text().count('core-old -> core-new'), link == 'core-new')

    def tell(self, number=signal.SIGINT):
        return lambda: os.kill(os.getpid(), number)

    @staticmethod
    def breaks():
        raise subprocess.CalledProcessError(1, 'daemon-reload')

    def test_told_to_end_before_the_switch_nothing_changes(self):
        for number in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
            with self.subTest(signal=number):
                self.steps.clear()
                code, said = self.use(reload_1=self.tell(number))  # while its units are written
                self.assertEqual((code, 'Nothing changed' in said, 'before' in self.steps), (1, True, False), said)
                self.is_there('core-old', 'of current')

    def test_told_again_while_the_units_are_put_back_they_are(self):
        code, said = self.use(reload_1=self.tell(), reload_2=self.tell(signal.SIGTERM))
        self.assertEqual((code, 'Nothing changed' in said), (1, True), said)
        self.is_there('core-old', 'of current')

    def test_told_to_end_at_the_switch_or_after_it_is_done_whole(self):
        for step in ('before_1', 'after_1'):
            with self.subTest(step=step):
                self.steps.clear()
                self.unit.write_text('of current')
                self.link.unlink()
                self.link.symlink_to('core-old')
                (self.root / 'deploy-log.txt').unlink(missing_ok=True)
                code, said = self.use(**{step: self.tell()})
                self.assertEqual((code, 'Nothing changed' in said, 'core-new serves now' in said), (0, False, True), said)
                self.is_there('core-new', 'of core-old')

    def test_told_to_end_well_after_the_switch_its_line_is_written(self):
        stamp = serves.datetime

        class Now(stamp.datetime):
            @classmethod
            def now(cls, *a):
                os.kill(os.getpid(), signal.SIGTERM)
                return super().now(*a)
        with mock.patch.object(serves, 'datetime', mock.Mock(datetime=Now, UTC=stamp.UTC)):
            code, said = self.use()
        self.assertEqual((code, 'core-new serves now' in said), (0, True), said)
        self.is_there('core-new', 'of core-old')

    def test_what_fails_after_the_switch_does_not_undo_the_units(self):
        code, said = self.use(after_1=self.breaks)
        self.assertEqual((code, 'Nothing changed' in said, 'core-new serves now' in said), (0, False, True), said)
        self.is_there('core-new', 'of core-old')

    def test_with_current_not_known_the_units_stay_and_it_says_so(self):
        def gone():
            self.link.unlink()
            raise OSError('the disk')
        code, said = self.use(after_1=gone)
        self.assertEqual((code, 'Nothing changed' in said, 'It is not known' in said), (1, False, True), said)
        self.assertEqual((self.unit.read_text(), self.known), ('of core-old', 'of core-old'))

    def test_a_reload_that_fails(self):
        code, said = self.use(reload_1=self.breaks)
        self.assertEqual((code, 'Nothing changed' in said), (1, True), said)
        self.is_there('core-old', 'of current')
        self.steps.clear()
        code, said = self.use(before_1=self.breaks, reload_2=self.breaks)  # systemd still has the other text
        self.assertEqual((code, 'Nothing changed' in said, 'systemd was not told' in said), (1, False, True), said)
        self.is_there('core-old', 'of current', known='of core-old')

    def test_a_log_that_cannot_be_written_is_told_and_the_switch_is_done(self):
        (self.root / 'deploy-log.txt').mkdir()
        code, said = self.use()
        self.assertEqual((code, 'does not say this switch' in said, self.link.readlink().name), (0, True, 'core-new'), said)


class Crossing(unittest.TestCase):
    def test_a_stop_that_is_not_known_is_said_and_what_was_kept_stays(self):
        held = tempfile.TemporaryDirectory()
        self.addCleanup(held.cleanup)
        at = pathlib.Path(held.name)
        (at / 'daimon-t60').mkdir()
        entry = at / 'daimon-t60/entry.json'
        entry.write_text(f'{{"program": "{at}/core-old/bin/a"}}')
        with mock.patch.object(releases, 'STATE', at), mock.patch.object(releases, 'RELEASES', at), mock.patch.object(releases, 'current', lambda: ('core-new', 1)), \
                mock.patch.object(releases, 'files', lambda *_: [entry]), mock.patch.object(releases, 'not_taken', lambda *_: None), \
                mock.patch.object(releases, 'state', lambda unit: 'down' if 'closing' in unit else 'up'):
            topic = crossing.Topic('t60', None)
            with mock.patch.object(topic, 'deploy', return_value=5):
                said, code = topic.forward()
                self.assertEqual((code, 'not known' in said, topic.old.exists()), (5, True, True), said)
                said, code = topic.back('x')
                self.assertEqual((code, 'not known' in said, topic.old.exists()), (5, True, True), said)


class State(unittest.TestCase):
    def test_a_manager_that_does_not_answer_says_of_none_that_it_is_down(self):
        with mock.patch.object(releases.subprocess, 'run', side_effect=subprocess.TimeoutExpired('systemctl', 60)):
            self.assertEqual(releases.state('daimon-t60'), 'between')

    def test_only_inactive_or_failed_with_no_job_is_down(self):
        for active, pid, job, code, says in (('inactive', 0, '', 0, 'down'), ('failed', 0, '', 0, 'down'), ('active', 7, '', 0, 'up'), ('activating', 0, '', 0, 'between'),
                                             ('inactive', 0, '12', 0, 'between'), ('failed', 0, '12', 0, 'between'), ('active', 7, '12', 0, 'between'),
                                             ('deactivating', 7, '', 0, 'between'), ('active', 0, '', 0, 'between'), ('inactive', 0, '', 1, 'between')):
            done = mock.Mock(returncode=code, stdout=f'ActiveState={active}\nMainPID={pid}\nJob={job}\n')
            with self.subTest(active=active, pid=pid, job=job, code=code), mock.patch.object(releases.subprocess, 'run', return_value=done):
                self.assertEqual(releases.state('daimon-t60'), says)


if __name__ == '__main__':
    unittest.main()
