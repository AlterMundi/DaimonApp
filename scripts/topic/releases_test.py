#!/usr/bin/env python3
"""releases.py and start-topic without a host: what a file of a Topic says of a release, and which release start-topic takes.
The crossing itself is tests/core_journeys/j_one_update.py."""
import contextlib
import http.client
import importlib.machinery
import importlib.util
import io
import json
import os
import pathlib
import shutil
import signal
import socket
import sqlite3
import subprocess
import tempfile
import time
import unittest
import urllib.error
from unittest import mock

import app_fake
import bot_message
import releases

HERE = pathlib.Path(__file__).resolve().parent
loader = importlib.machinery.SourceFileLoader('start_topic', str(HERE / 'start-topic'))
start = importlib.util.module_from_spec(importlib.util.spec_from_loader('start_topic', loader))
loader.exec_module(start)
loader = importlib.machinery.SourceFileLoader('daimon_release', str(HERE / 'daimon-release'))
serves = importlib.util.module_from_spec(importlib.util.spec_from_loader('daimon_release', loader))
loader.exec_module(serves)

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
ENTRY = releases.entry


def runs_as(program):
    """A process of this copy of a shell, until it is killed. Not one of `sleep`: where one program is many, as in uutils, a copy by another name ends at once."""
    return subprocess.Popen(['x', '-c', 'read -r _'], executable=str(program), stdin=subprocess.PIPE)


FLAG = '''#!/usr/bin/env python3
import json, pathlib, sys
me = {me!r}
if len(sys.argv) == 2:
    print(json.dumps({{'schema': 's', 'commit': me, 'catalogue_sha256': me}}))
    sys.exit()
r = json.load(open(sys.argv[3]))
assert not [d for d in pathlib.Path(__file__).parents[2].iterdir() if d.name.startswith('.')]
assert (r['commit'], r['accepted_commit'], r['catalogue_sha256'], r['conversation']) == (me, me, me, sys.argv[2])
if me in r['refused']:
    print(json.dumps({{'error': r['refused'][me]}}), file=sys.stderr)
    sys.exit(1)
print('{{}}')
'''


class Case(unittest.TestCase):
    def setUp(self):
        held = tempfile.TemporaryDirectory()
        self.addCleanup(held.cleanup)
        self.root = pathlib.Path(held.name)
        self.at = self.root / 'daimon-t60'
        for d in ('core-old', 'core-new', 'core-third', 'daimon-t60/core'):
            (self.root / d).mkdir(parents=True)
        for release in ('core-old', 'core-new', 'core-third'):
            self.installed(release)
        (self.at / 'entry.json').write_text('{}')
        (self.at / 'core/core.sqlite').write_text('x')
        self.points('core-old', 100)
        self.no, self.asked = {}, []  # release: why it does not take the Topic; who was asked, and of whose store
        for of, name, value in ((releases, 'RELEASES', self.root), (releases, 'takes', self.asks),
                                (releases, 'entry', mock.Mock(return_value=mock.Mock(returncode=0)))):
            patch = mock.patch.object(of, name, value)
            patch.start()
            self.addCleanup(patch.stop)

    def installed(self, release):
        (self.root / release / 'bin').mkdir()
        (self.root / release / 'bin/daimon-entry').write_text('')

    def asks(self, release, _, wrote=None, tmp=None):  # noqa: ARG002
        self.asked.append((release, wrote))
        return self.no.get(release), release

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
        self.assertNotIn('=75', relay)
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
        for _ in range(2):
            with self.assertRaisesRegex(start.Nobody, 'a store of later'):
                self.chosen()
        del self.no['core-old']  # it is repaired: the same question opens it
        self.assertEqual(self.chosen(), 'core-old')

    def package(self, name, state, **instead):
        """A release as it is installed, whose entry says this number of itself. A file that is None is not there."""
        at = self.root / name
        files = {'bin/daimon-entry': f'#!/bin/sh\necho \'{{"ok": false, "state": {state}}}\'; exit 1\n', 'bin/daimon-engine-flag': '#!/bin/sh\necho \'{"commit": "abc"}\'\n',
                 serves.RECORD: '{"complete": true, "commit": "abc"}', 'scripts/topic/start-topic': ''}
        for file, text in files.items():
            (at / file).parent.mkdir(parents=True, exist_ok=True)
            (at / file).write_text(text)
            (at / file).chmod(0o755)
        sums = subprocess.run(['sha256sum', 'bin/daimon-entry', 'bin/daimon-engine-flag'], cwd=at, capture_output=True, text=True, check=True).stdout
        for file, text in {'release.sha256': sums, **instead}.items():
            (at / file).unlink(missing_ok=True)
            if text is not None:
                (at / file).write_text(text)
                (at / file).chmod(0o755)
        return at

    def all_say(self):
        """What `reads-pause` says of each release of the folder."""
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            serves.reads_pause()
        said = releases.json.loads(out.getvalue())
        why = said['cannot_serve']
        self.assertTrue(all(why.values()))
        by = {name: what for what, names in said.items() for name in names}
        self.assertEqual(sorted(by), sorted(p.name for p in self.root.iterdir() if p.is_dir() and not p.is_symlink()), 'each one has its answer, and one')
        self.assertEqual(len(by), sum(map(len, said.values())))
        return by

    def asks_the_releases(self):
        patch = mock.patch.object(releases, 'entry', ENTRY)
        patch.start()
        self.addCleanup(patch.stop)

    def test_each_release_has_an_answer_on_the_pause_and_only_what_is_proved_leaves_one_out(self):
        self.asks_the_releases()
        self.package('core-new', 2)
        self.package('core-old', 1)
        self.package('core-odd', '"2"')
        self.package('core-mute', 1, **{'bin/daimon-entry': '#!/bin/sh\nexit 1\n', 'release.sha256': None})
        self.package('core-changed', 1, **{'bin/daimon-engine-flag': '#!/bin/sh\necho \'{"commit": "of another"}\'\n'})
        self.package('core-lost', 1).joinpath('release.sha256').open('a').write('0' * 64 + '  bin/lost\n')
        self.package('core-refused', 1, **{serves.RECORD: '{"complete": false, "commit": "abc"}'})
        self.package('core-another', 1, **{serves.RECORD: '{"complete": true, "commit": "abd"}'})
        self.package('core-first', 1, **{'scripts/topic/start-topic': None})
        self.package('core-never', 1, **{serves.RECORD: None})
        said = self.all_say()
        self.assertEqual({n for n in said if said[n] == 'cannot_serve'},
                         {'core-changed', 'core-lost', 'core-refused', 'core-another', 'core-first', 'core-never', 'core-mute', 'core-third', 'daimon-t60'})
        self.assertEqual((said['core-new'], said['core-old'], said['core-odd']), ('read', 'do_not_read', 'not_known'))

    def test_a_check_that_could_not_be_made_leaves_the_name_of_the_release(self):
        """The finding: an old release that could serve, and for a moment the reader of its acceptance does not run."""
        self.asks_the_releases()
        run, there = subprocess.run, releases.there

        def fails(what, how):
            def runs(argv, *args, **more):
                if pathlib.Path(argv[0]).name != what:
                    return run(argv, *args, **more)
                if isinstance(how, Exception):
                    raise how
                return how
            return mock.patch.object(subprocess, 'run', runs)

        def cannot_look(path):
            if path.name == 'start-topic':
                raise PermissionError(13, 'no')
            return there(path)
        busy, late = BlockingIOError(11, 'Resource temporarily unavailable'), subprocess.TimeoutExpired('x', 1)

        def ended(code, out='', err=''):
            return subprocess.CompletedProcess([], code, out, err)
        ways = [fails(program, how) for program in ('daimon-engine-flag', 'sha256sum', 'daimon-entry') for how in (busy, late, ended(-9), ended(1))]
        ways += [fails('daimon-entry', ended(0, 'x')), fails('daimon-engine-flag', ended(0, 'x')), fails('daimon-engine-flag', ended(1, '{"commit": "abc"}')), fails('daimon-engine-flag', ended(0, '{"commit": null}')), fails('daimon-engine-flag', ended(0, '[]')),
                 fails('sha256sum', ended(1, 'bin/daimon-entry: FAILED open or read\n', 'Input/output error')), mock.patch.object(releases, 'there', cannot_look)]
        self.package('core-old', 1)
        for n, way in enumerate(ways):
            with self.subTest(n=n):
                self.assertEqual(self.all_say()['core-old'], 'do_not_read')
                with way:
                    self.assertEqual(self.all_say()['core-old'], 'not_known')
        # A record that is cut proves nothing either.
        self.package('core-old', 1, **{serves.RECORD: '{"complete": true, "comm'})
        self.assertEqual(self.all_say()['core-old'], 'not_known')
        # Whoever would serve it still refuses, and changes nothing.
        self.package('core-old', 1)
        with fails('daimon-engine-flag', busy), self.assertRaisesRegex(SystemExit, 'core-old is whole and accepted is not known: BlockingIOError. Nothing changed'):
            serves.use('core-old')

    def test_a_release_says_which_sleeping_topics_it_no_longer_opens(self):
        for name in ('core-old', 'core-new'):
            flag = self.root / name / 'bin/daimon-engine-flag'
            flag.write_text(FLAG.format(me=name))
            flag.chmod(0o755)
        row = '1:2 would lose 1:\n- a-row (used: always): open: x\nClear a row'
        for thread, refused in (('70', {}), ('71', {'core-new': row}), ('72', {'core-old': row, 'core-new': row}), ('73', {'core-new': 'does not say how much x is used'}),
                                ('60', {'core-new': row}), ('74', {'core-old': row})):
            at = self.root / 'daimon-open-topic/moves' / thread
            at.mkdir(parents=True)
            (at / 'acceptance.json').write_text(json.dumps({'conversation': f'1:{thread}', 'commit': 'older', 'refused': refused}))
        (self.root / 'daimon-open-topic/moves/75').mkdir()  # it could not be measured
        with mock.patch.object(releases, 'STATE', self.root), mock.patch.object(releases, 'topics', lambda: [('t60', self.at)]):
            self.assertEqual(serves.no_longer_move('core-old', 'core-new'), [
                'By their last reports, core-new no longer opens 1 sleeping Topics that core-old does, for the row a-row: 71',
                'Whether core-new opens 1 more is known when the opener measures them again'])
            self.assertEqual(serves.no_longer_move('core-new', 'core-old'), ['By their last reports, core-old no longer opens 1 sleeping Topics that core-new does, for the row a-row: 74'])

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

    def test_what_a_topic_needs_is_by_its_settings_and_not_by_what_is_there(self):
        at, unit = self.root / 'daimon-t60', self.root / 'units'
        at.mkdir(exist_ok=True)
        unit.mkdir()
        (at / 'entry.json').write_text('{"conversation": {"name": "app_home"}, "app_home": null}')
        (at / 'entry.json.next').write_text('{"app_home": "100:1"}')
        with mock.patch.object(releases, 'UNITS', unit):
            self.assertEqual(releases.lacks('t60', at), [f'{unit}/daimon-t60.service', f'{unit}/daimon-t60-relay.service'])
            self.assertEqual(releases.lacks('t60', at, staged=True), [f'{at}/daimon-t60.service.next'])
            (unit / 'daimon-t60.service').write_text('[Service]\nEnvironmentFile=-/not/needed\n')
            (unit / 'daimon-t60-relay.service').write_text(f'[Service]\nEnvironmentFile={at}/relay.env\n')
            self.assertEqual(releases.lacks('t60', at), [f'{at}/relay.env'])
            (at / 'relay.env').write_text('')
            self.assertEqual(releases.lacks('t60', at), [])

    def test_the_copy_is_what_a_release_writes_and_of_the_last_one(self):
        for d in ('core/adapter', 'core/workspace', 'backup-1-core-x'):
            (self.at / d).mkdir()
        for n, release in enumerate(('a', 'b', 'c', 'a', 'd')):
            releases.copy_core(self.at, release)
            os.utime(self.at / 'before' / release, (n, n))
        self.assertEqual(sorted(p.name for p in self.at.glob('before/*')), ['d'])
        self.assertEqual(sorted(p.name for p in self.at.glob('before/d/*')), ['adapter', 'core.sqlite'])
        self.assertTrue((self.at / 'backup-1-core-x').is_dir() and (self.at / 'core/workspace').is_dir())

    def test_the_copy_goes_a_day_after_the_release_it_was_taken_for_opened(self):
        def dropped(record, *, copy='a', later=releases.KEPT):
            releases.copy_core(self.at, copy)
            releases.keep(self.at, record)
            return releases.drop_copies((self.at / 'release.json').stat().st_mtime + later)
        name = self.at.name.removeprefix('daimon-')
        with mock.patch.object(releases, 'STATE', self.at.parent):
            serves = {'opened': 'b', 'ran': 'b'}
            for why, record, more in (('too soon', serves, {'later': releases.KEPT - 1}), ('it did not open yet', {'opened': 'a', 'ran': 'b', 'trying': {}}, {}),
                                      ('a try goes on', {**serves, 'trying': {'release': 'c'}}, {}), ('it was refused', {**serves, 'refused': {'release': 'c'}}, {}),
                                      ('it went back to the one of the copy', {'opened': 'a', 'ran': 'a'}, {}), ('no record', {}, {})):
                with self.subTest(why):
                    self.assertEqual(dropped(record, **more), [])
                    self.assertTrue((self.at / 'before/a/core.sqlite').exists())
            releases.copy_core(self.at, 'a')
            long_ago = time.time() - 2 * releases.KEPT
            os.utime(self.at / 'before/a', (long_ago,) * 2)
            releases.keep(self.at, serves)  # it opened now, two days after the copy
            self.assertEqual(releases.drop_copies(time.time() + 1), [], 'the day counts from the opening')
            self.assertEqual(dropped(serves), [name])
            self.assertFalse((self.at / 'before').exists())
            self.assertTrue((self.at / 'core/core.sqlite').exists())
            self.assertEqual(releases.drop_copies(9e9), [])

    def test_one_that_does_not_read_the_topic_writes_nothing_there(self):
        releases.keep(self.at, {'opened': 'core-old'})
        self.points('core-new', 200)
        self.no['core-new'] = 'it does not read it'
        self.assertEqual([self.chosen(), self.chosen()], ['core-old'] * 2)
        self.assertFalse((self.at / 'before').exists())
        releases.entry.assert_not_called()  # the entry that serves gives the alert

    def test_with_nobody_who_can_take_it_it_is_asked_again_until_somebody_can(self):
        releases.keep(self.at, {'opened': 'core-old'})
        self.points('core-new', 200)
        for _ in range(3):
            self.chosen()
        self.no['core-old'] = 'a store of later'
        for _ in range(2):
            with self.assertRaisesRegex(start.Nobody, 'a store of later.*3 tries'):
                self.chosen()
        self.assertNotIn('refused', releases.record(self.at))
        del self.no['core-old']
        self.assertEqual([self.chosen(), self.chosen()], ['core-old'] * 2)

    def test_what_a_launcher_of_before_left_stopped_is_asked_as_any_other(self):
        for no in ({}, {'core-old': 'x', 'core-new': 'y'}):
            with self.subTest(no=no):
                self.points('core-new', 200)
                releases.keep(self.at, {'opened': 'core-old', 'ran': 'core-old', 'refused': {'release': 'core-new', 'since': 200, 'why': 'w', 'stopped': True}})
                self.no = no
                self.assertEqual(self.chosen(), 'core-old' if no else 'core-new')
                self.assertFalse(releases.record(self.at).get('refused', {}).get('stopped'))
        # Down, `status` names it with its reason, whatever `current` is since.
        releases.keep(self.at, {'opened': 'core-old', 'refused': {'release': 'core-third', 'since': 5, 'why': 'a file was cut', 'stopped': True}})
        with mock.patch.object(serves, 'ctl', lambda *_: 'inactive'), mock.patch.object(releases, 'files', lambda *_: []):
            said = serves.look(('t60', self.at))
        self.assertEqual((said['state'], said['why']), ('down: it did not open', 'a file was cut'))

    def test_a_refusal_where_none_opened_is_asked_again(self):
        self.points('core-new', 200)
        releases.keep(self.at, {'ran': 'core-old', 'refused': {'release': 'core-new', 'since': 200, 'why': 'w'}})
        self.assertEqual(self.chosen(), 'core-new')


def reads(_, what, file, **__):
    """How an entry from before `app_home` reads its configuration: field by field, as they come, and it ends at the first that it cannot take."""
    assert what == 'takes-over'
    for name, value in json.loads(pathlib.Path(file).read_text(), object_pairs_hook=list):
        if name not in ('conversation', 'telegram'):
            return mock.Mock(returncode=1, stdout=json.dumps({'ok': False, 'state': 4, 'incompatible': True, 'error': f'bad config: unknown field `{name}`, expected one of `dir`'}))
        if name == 'telegram' and value is None:
            return mock.Mock(returncode=1, stdout=json.dumps({'ok': False, 'state': 4, 'incompatible': True, 'error': 'bad config: invalid type: null, expected a string'}))
    return mock.Mock(returncode=0, stdout=json.dumps({'ok': True, 'state': 4, 'error': None}))


BEFORE = os.environ.get('DAIMON_RELEASE_BEFORE_APP_HOME')  # the folder of an installed release that does not know `app_home`


class Answers(unittest.TestCase):
    """What the releases say is yes, no, or not known. `core-old` is from before something that `core-new` keeps open. Only their programs are stood in for."""

    def setUp(self):
        held = tempfile.TemporaryDirectory()
        self.addCleanup(held.cleanup)
        self.root = pathlib.Path(held.name)
        self.at = self.root / 'daimon-t60'
        self.at.mkdir()
        (self.at / 'entry.json').write_text('{"conversation": {"id": "100:60"}, "telegram": "http://127.0.0.1:9/bot"}')
        for d in ('core-old', 'core-new'):
            (self.root / d).mkdir()
            self.installed(d)
            (self.root / d / 'bin/daimon-entry').chmod(0o755)
        self.points('core-new', 100)
        self.relays = start.relay_runs
        self.states = {'core-old': 1, 'core-new': 2}
        self.keep = set()  # the releases that say that they keep where something was heard
        self.instead, self.open, self.asked = {}, False, []  # what one says in place of its answer; whether something is open; what was asked
        self.posts = mock.MagicMock()
        for of, name, value in ((releases, 'RELEASES', self.root), (releases, 'RETIRED', self.root / 'retired'), (releases, 'STATE', self.root),
                                (releases, 'UNITS', self.root / 'units'), (releases, 'topics', lambda: [('t60', self.at)]), (releases, 'entry', self.entry), (start, 'relay_runs', lambda *_: True), (start, 'say', mock.Mock()),
                                (start.time, 'sleep', mock.Mock()), (bot_message.urllib.request, 'urlopen', self.posts), (serves, 'whole', lambda _: None)):
            patch = mock.patch.object(of, name, value)
            patch.start()
            self.addCleanup(patch.stop)

    points, installed = Case.points, Case.installed

    def entry(self, release, what, _, *args, **__):
        self.asked.append((release, what, *args))
        if not releases.program(release).exists():
            raise FileNotFoundError(release)
        if instead := self.instead.get((release, what)):
            return instead()
        said = {'takes-over': {'ok': True, 'state': self.states[release], 'error': None, **({'heard': True} if release in self.keep else {})},
                'rollback-check': {'ok': not self.open, 'blockers': ['open work'] * self.open}}.get(what, {'ok': True})
        return mock.Mock(returncode=int(not said['ok']), stdout=releases.json.dumps(said), stderr='')

    def started(self, times=1):
        """What starts by the unit come to: the release that serves, or the code it ends with. systemd starts it again unless that is 0."""
        ends = []
        for _ in range(times):
            ran = []
            with mock.patch.object(start, 'become', lambda program, *_, ran=ran, **__: ran.append(program.parts[-3])):
                code = start.main('t60')
            ends.append(ran[0] if ran else code)
        return ends

    def count(self, what):
        return sum(a[1] == what for a in self.asked)

    @staticmethod
    def times_out():
        raise subprocess.TimeoutExpired('daimon-entry', releases.ANSWERS)

    def test_only_a_whole_answer_is_one(self):
        def cannot_run():
            raise FileNotFoundError('daimon-entry')

        def said(code, text):
            return lambda: mock.Mock(returncode=code, stdout=text, stderr='')
        none = [self.times_out, cannot_run, *(said(c, t) for c in (0, 1) for t in ('', 'Killed', '{}', '[]', 'null', '"x"', '{"ok": null}', '{"ok": 1}', '{"ok": "yes"}')),
                said(0, '{"ok": false, "state": 1, "error": "x"}'), said(1, '{"ok": true, "state": 1}'), said(1, '{"ok": false, "state": 1}'), said(0, '{"ok": true}'),
                said(0, '{"ok": true, "state": "2"}'), said(-9, '{"ok": true, "state": 1}'),
                # It could not look, or is of before a release said which of the two it is.
                *(said(1, '{"ok": false, "state": 1, "error": "database is locked"%s}' % f) for f in ('', ', "incompatible": false', ', "incompatible": null', ', "incompatible": "true"')),
                said(1, '{"ok": false, "state": 1, "error": null, "incompatible": true}'), said(1, '{"ok": false, "error": "x", "incompatible": true}')]
        for n, instead in enumerate(none):
            self.instead = {('core-old', 'takes-over'): instead}
            with self.subTest(n=n), self.assertRaises(releases.Silent):
                releases.takes('core-old', self.at)
            self.assertIn('does not answer', releases.not_taken('core-old', self.at))
        self.instead = {('core-old', 'takes-over'): said(1, '{"ok": false, "state": 1, "error": "bad config", "incompatible": true}')}
        self.assertEqual(releases.takes('core-old', self.at), ('core-old does not read this Topic: bad config', 'core-old'))
        self.instead.clear()
        self.assertEqual(releases.takes('core-old', self.at, 'core-new'), (None, None))
        self.open = True
        self.assertEqual(releases.takes('core-old', self.at, 'core-new'), ('core-new left what core-old cannot take: open work', 'core-new'))
        self.assertEqual(self.asked[-1], ('core-new', 'rollback-check', '--for', 1))
        # Of what was left there only a list of it says no: neither an error, nor what is no list.
        for n, instead in enumerate([self.times_out, cannot_run, *(said(c, t) for c in (0, 1) for t in (
                '', '{"ok": false, "error": "cannot inspect"}', '{"ok": false, "blockers": "open work"}', '{"ok": false, "blockers": []}', '{"ok": false, "blockers": [""]}',
                '{"ok": false, "blockers": [1]}', '{"ok": false, "blockers": {"a": 1}}', '{"ok": false, "blockers": null}', '{"ok": true}', '{"ok": true, "blockers": ["open work"]}',
                '{"ok": true, "blockers": [], "error": "x"}', '{"ok": 0, "blockers": ["open work"]}')), said(0, '{"ok": false, "blockers": ["open work"]}')]):
            self.instead = {('core-new', 'rollback-check'): instead}
            with self.subTest(left=n), self.assertRaises(releases.Silent):
                releases.takes('core-old', self.at, 'core-new')

    def test_one_that_cannot_serve_a_being_with_no_telegram_says_so_in_one_sentence(self):
        """By its number, also where it is of before a release said whether a no is for good."""
        (self.at / 'entry.json').write_text(json.dumps({'conversation': {'id': '100:60'}, 'app_home': '100:1'}))
        want = 'this being has no Telegram, and core-old cannot serve a being without it'
        for more in ({}, {'incompatible': True}):
            no = json.dumps({'ok': False, 'state': 1, 'error': 'bad config: unknown field `app_home`, expected one of `dir`', **more})
            self.instead = {('core-old', 'takes-over'): lambda no=no: mock.Mock(returncode=1, stdout=no, stderr='')}
            self.assertEqual(releases.takes('core-old', self.at), (want, 'core-old'))
            topics = [('t60', self.at), ('t61', self.at)]
            with mock.patch.object(releases, 'topics', lambda topics=topics: topics), self.assertRaises(SystemExit) as end:
                serves.use('core-old')
            self.assertEqual(end.exception.code, f'{want[0].upper()}{want[1:]}\nNothing changed')

    def test_a_topic_that_did_not_open_yet_holds_back_a_release_that_cannot_serve_its_being(self):
        """Nothing opened, so it is no Topic of `topics`: its entry ran once, or is only staged."""
        no = json.dumps({'ok': False, 'state': 1, 'error': 'bad config: unknown field `app_home`, expected one of `dir`'})
        entry = json.dumps({'conversation': {'id': '100:60', 'name': 'app_home'}, 'app_home': '100:1'})
        for file in ('entry.json', 'entry.json.next'):
            with self.subTest(file), mock.patch.object(releases, 'topics', list):
                (self.at / 'entry.json').unlink(missing_ok=True)
                (self.at / file).write_text(entry)
                releases.keep(self.at, {'ran': 'core-new'})
                self.instead = {('core-old', 'takes-over'): lambda: mock.Mock(returncode=1, stdout=no, stderr='')}
                self.assertRegex(self.use('core-old'), 'core-old cannot serve a being without it\nNothing changed$')
                self.instead = {('core-old', 'takes-over'): self.times_out}
                self.assertRegex(self.use('core-old'), 'does not answer(.|\n)*Nothing changed$')
                self.assertEqual((self.root / 'current').resolve().name, 'core-new')
                # Its number is its word on it: one that is less, or no number, is no yes, whatever it says besides, or does not.
                for said in ('{"ok": false, "state": 4, "error": "no store"}', '{"ok": true, "state": 4, "error": null}', '{"ok": true, "error": null}', '{"ok": true, "state": "5"}',
                             '{"ok": true, "state": true}', '[]', ''):
                    self.instead = {('core-old', 'takes-over'): lambda said=said: mock.Mock(returncode=1, stdout=said, stderr='')}
                    self.assertRegex(self.use('core-old'), '(cannot serve|does not answer)(.|\n)*Nothing changed$')
                    self.assertEqual((self.root / 'current').resolve().name, 'core-new')
                # One that serves such a being may have another reason not to take what is no Topic yet.
                self.instead = {('core-old', 'takes-over'): lambda: mock.Mock(returncode=1, stdout='{"ok": false, "state": 5, "error": "no store"}', stderr='')}
                self.assertIn('core-old serves now', self.use('core-old'))
                # Where there is Telegram nobody is asked, whatever its name is.
                (self.at / file).write_text(json.dumps({'conversation': {'id': '100:60', 'name': 'app_home'}, 'app_home': None}))
                self.asked.clear()
                self.assertIn('core-new serves now', self.use('core-new'))
                self.assertEqual(self.asked, [])
            (self.at / file).unlink()

    ORDERS = ({'app_home': '100:1', 'telegram': None}, {'telegram': None, 'app_home': '100:1'}, {'app_home': '100:1'})

    def test_what_holds_a_release_back_is_not_the_order_of_the_fields(self):
        """An older one ends at a null `telegram`, and says nothing of the setting after it. Its number is the same in every order."""
        for topics in ([], [('t60', self.at)]):
            for more in self.ORDERS:
                for file in ('entry.json', 'entry.json.next'):
                    with self.subTest(more=more, file=file, topics=len(topics)), mock.patch.object(releases, 'topics', lambda topics=topics: topics), mock.patch.object(releases, 'entry', reads):
                        for f in self.at.glob('entry.json*'):
                            f.unlink()
                        (self.at / 'entry.json').write_text(json.dumps({'conversation': {'id': '100:60'}, 'telegram': 'http://127.0.0.1:9/bot'}))
                        (self.at / file).write_text(json.dumps({'conversation': {'id': '100:60'}, **more}))
                        self.assertRegex(self.use('core-old'), 'core-old cannot serve a being without it\n(.|\n)*Nothing changed$')
                        self.assertEqual((self.root / 'current').resolve().name, 'core-new')

    @unittest.skipUnless(BEFORE, 'no release from before `app_home` is given')
    def test_a_real_release_from_before_is_held_back(self):
        old = pathlib.Path(BEFORE)
        for more in self.ORDERS:
            with self.subTest(more=more), mock.patch.object(releases, 'topics', list), mock.patch.object(releases, 'entry', ENTRY):
                (self.root / old.name).unlink(missing_ok=True)
                (self.root / old.name).symlink_to(old)
                (self.at / 'entry.json').unlink(missing_ok=True)
                (self.at / 'entry.json.next').write_text(json.dumps({'conversation': {'id': '100:60'}, **more}))
                self.assertRegex(self.use(old.name), 'cannot serve a being without it\nNothing changed$')
                self.assertEqual((self.root / 'current').readlink().name, 'core-new')

    def in_the_app(self):
        """Its being has no Telegram: the store of what the Gateway shows."""
        store = str(self.root / 'flag')
        (self.at / 'entry.json').write_text(json.dumps({'conversation': {'id': '100:60'}, 'app_home': '100:1', 'flag_store': store}))
        app_fake.install(self.root / 'core-new')
        self.states['core-new'] = releases.APP_HOME
        return store

    def test_what_a_start_says_of_a_being_with_no_telegram_goes_to_the_app_once(self):
        store = self.in_the_app()
        self.instead = {('core-new', 'takes-over'): self.times_out}
        for how in ('before', 'after'):
            with self.subTest(cut=how):
                pathlib.Path(store).unlink(missing_ok=True)
                releases.keep(self.at, {'opened': 'core-new', 'ran': 'core-old'})
                self.started(4)
                run = subprocess.run

                def dies(argv, *a, how=how, run=run, **k):
                    if how == 'after' and 'say-in-app' in argv:
                        run(argv, *a, **k)
                    raise KeyboardInterrupt if 'say-in-app' in argv else AssertionError(argv)
                with mock.patch.object(releases.subprocess, 'run', dies), self.assertRaises(KeyboardInterrupt):
                    self.started()
                self.started(2)
                self.assertEqual([t for _, t in app_fake.rows(store)], [start.DOWN])
                self.assertEqual(releases.record(self.at)['silent']['told'], 'queued')
                self.assertNotIn('was told', releases.TOLD['queued'])
                # A receipt says how it ended.
                app_fake.receipt(store, 'unshown:gone' if how == 'before' else 'notice:9')
                self.started()
                self.assertEqual((releases.record(self.at)['silent']['told'], len(app_fake.rows(store))), ('not shown' if how == 'before' else True, 1))
        self.posts.assert_not_called()

    def test_a_relay_that_lacks_what_it_needs_opens_no_release_and_leaves_a_topic_that_opened_to_serve(self):
        unit, relays, name = self.root / 'units', self.relays, 't60'
        unit.mkdir()
        (unit / 'daimon-t60.service').write_text('')
        (self.at / 'entry.json').write_text('{"conversation": {"id": "100:60"}}')
        with mock.patch.object(releases, 'UNITS', unit), mock.patch.object(start, 'relay_runs', relays), \
                mock.patch.object(start.subprocess, 'run', side_effect=AssertionError('nothing to start')):
            for lacks in ('daimon-t60-relay.service', 'relay.env'):
                releases.keep(self.at, {'ran': 'core-new'})
                self.assertEqual(self.started(), [1])
                self.assertIn(lacks, str(start.say.call_args_list[-2]))
                releases.keep(self.at, {'opened': 'core-new', 'ran': 'core-new'})
                self.assertEqual(self.started(), ['core-new'])
                (unit / f'daimon-{name}-relay.service').write_text(f'[Service]\nEnvironmentFile={self.at}/relay.env\n')
            # A being with no Telegram has none.
            self.in_the_app()
            releases.keep(self.at, {'ran': 'core-new'})
            self.assertEqual(self.started(), ['core-new'])

    def test_what_was_said_under_an_id_is_not_said_again_with_the_words_of_another_release(self):
        store = self.in_the_app()
        entry = json.loads((self.at / 'entry.json').read_text())
        app_fake.cut(store, 'before')
        self.assertIs(releases.say_in_app(entry, 'It waits', 'one'), False)
        app_fake.cut(store, 'after')
        self.assertEqual([releases.say_in_app(entry, words, 'one') for words in ('It waits', 'It is waiting')], ['queued'] * 2)
        self.assertEqual(app_fake.rows(store), [('one', 'It waits')])

    def test_a_silence_that_comes_again_after_it_opened_is_said_again(self):
        store = self.in_the_app()
        for n in (1, 2):
            releases.keep(self.at, {'opened': 'core-new', 'ran': 'core-old'})  # its entry, once open, takes away what was said
            self.instead = {('core-new', 'takes-over'): self.says('no adapter of a')}
            self.started(2)
            self.assertEqual(len(app_fake.rows(store)), n)

    def paused(self, *ends):
        """core-new says that everything is paused, to each question until one of `ends` (seconds from now), and then no more."""
        left = [int((releases.time.time() + s) * 1000) for s in ends]

        def answer():
            said = {'ok': False, 'blockers': ['everything is paused'], 'until': left.pop(0)} if left else {'ok': True, 'blockers': []}
            return mock.Mock(returncode=int(not said['ok']), stdout=releases.json.dumps(said), stderr='')
        return answer

    def test_a_topic_paused_by_the_person_waits_and_is_not_given_up(self):
        releases.keep(self.at, {'opened': 'core-new', 'ran': 'core-new'})
        self.points('core-old', 200)
        self.instead = {('core-new', 'rollback-check'): self.paused(600, -1)}  # the second is over while its answer comes
        self.assertEqual(self.started(), ['core-old'])
        self.assertEqual((self.count('rollback-check'), [a.args[0] for a in start.time.sleep.call_args_list]), (3, [releases.WAITS, 0.1]))
        record = releases.record(self.at)
        self.assertEqual((record['trying']['tries'], 'refused' in record, 'silent' in record, self.posts.call_count), (1, False, False, 0))
        # Nor does the release that is tried go back in it, to one that would go on.
        releases.keep(self.at, {'opened': 'core-old', 'ran': 'core-new', 'trying': {'release': 'core-new', 'since': 300, 'tries': 3}})
        self.points('core-new', 300)
        self.asked.clear()
        self.instead = {('core-new', 'rollback-check'): self.paused(5)}
        self.assertEqual((self.started(), self.count('rollback-check')), (['core-old'], 2))
        # A date that is none is no answer.
        self.instead = {('core-new', 'rollback-check'): lambda: mock.Mock(returncode=1, stdout='{"ok": false, "blockers": ["x"], "until": "soon"}')}
        with self.assertRaises(releases.Silent):
            releases.takes('core-old', self.at, 'core-new')

    def test_until_when_a_topic_stays_for_the_pause_is_said_by_the_one_that_ran(self):
        for kept, instead, until in (({'opened': 'core-new', 'ran': 'core-new'}, self.paused(600), True), ({'opened': 'core-new'}, None, False),
                                     ({'opened': 'core-old'}, None, False), ({}, None, False), ({'opened': 'core-new'}, self.times_out, None)):
            releases.keep(self.at, kept)
            self.asked.clear()
            self.instead = {('core-new', 'rollback-check'): instead}
            with self.subTest(kept=kept):
                with self.assertRaises(releases.Silent) if until is None else contextlib.nullcontext():
                    self.assertEqual(bool(releases.held_until('core-old', self.at)), until)
                self.assertEqual(self.asked[-1:], [('core-new', 'rollback-check', '--for', 1)] if kept.get('opened') == 'core-new' else [])

    def test_what_is_asked_only_to_tell_it_is_never_asked_to_leave_anything(self):
        # From 3 on `rollback-check` leaves in the store what the other one needs, if it is not told to look and no more.
        releases.keep(self.at, {'opened': 'core-new', 'ran': 'core-new'})
        self.instead = {('core-new', 'takes-over'): lambda: mock.Mock(returncode=0, stdout='{"ok": true, "state": 3, "error": null}')}
        self.assertIsNone(releases.held_until('core-old', self.at))
        with mock.patch.object(serves, 'ctl', lambda *_: 'inactive'), mock.patch.object(releases, 'files', lambda *_: []):
            serves.look(('t60', self.at))
        self.assertEqual([a for a in self.asked if a[1] == 'rollback-check'], [('core-new', 'rollback-check', '--for', 1, '--look')])
        # What opens the other one does ask for it.
        releases.takes('core-old', self.at, 'core-new')
        self.assertEqual(self.asked[-1], ('core-new', 'rollback-check', '--for', 1))

    def asked_on_heard(self, *open_):
        """The shared ledger: one request of a person, and one on something heard for each of these states."""
        store = self.root / 'flag.sqlite'
        store.unlink(missing_ok=True)
        with contextlib.closing(sqlite3.connect(store)) as db, db:
            db.execute('CREATE TABLE obligations(id TEXT, author TEXT, state TEXT)')
            db.execute("INSERT INTO obligations VALUES('of a person', '{}', 'open')")
            db.executemany('INSERT INTO obligations VALUES(?, ?, ?)', [(f'direct:{s}', '{"on_heard": {"place": "kitchen"}}', s) for s in open_])
        (self.at / 'entry.json').write_text(json.dumps({'conversation': {'id': '100:60'}, 'telegram': 'http://127.0.0.1:9/bot', 'flag_store': str(store)}))
        return store

    def test_a_topic_does_not_go_on_in_one_that_would_lose_where_something_was_heard(self):
        before = {'opened': 'core-old', 'ran': 'core-old'}
        self.instead = {('core-new', 'takes-over'): self.says('no adapter of a')}
        self.asked_on_heard('returned')
        releases.keep(self.at, before)
        self.assertEqual(self.started(), ['core-old'])
        # It went back before that: nor does it go on there now. Nor if it is not known what is open.
        store = self.asked_on_heard('open')
        for record, seen in ((releases.record(self.at), 'request direct:open, made on'), (before, 'request direct:open, made on'), (before, 'is not known')):
            if 'known' in seen:
                store.write_text('no store')
            releases.keep(self.at, record)
            self.assertEqual(self.started(), [1], seen)
            self.assertIn(seen, releases.record(self.at)['silent']['why'])
        self.assertTrue(self.texts())
        # One that keeps it, and once nothing is open.
        self.asked_on_heard('open')
        self.keep = {'core-old'}
        self.assertEqual(self.started(), ['core-old'])
        self.keep = set()
        self.asked_on_heard()
        releases.keep(self.at, before)
        self.assertEqual(self.started(), ['core-old'])

    def test_a_topic_does_not_go_on_in_one_that_was_retired(self):
        self.instead = {('core-new', 'takes-over'): self.says('no adapter of a')}
        releases.keep(self.at, {'opened': 'core-old', 'ran': 'core-old'})
        self.assertEqual(self.started(), ['core-old'])
        self.assertIn('core-old is retired, and its daimon-entry is kept', self.retire('core-old'))
        self.assertEqual(self.started(2), [1] * 2)
        self.assertIn('core-old is not installed', releases.record(self.at)['silent']['why'])
        self.assertEqual(len(self.texts()), 1)
        self.assertIn('core-old is not installed', self.use('core-old'))
        # It is asked what it left, as if it were there: its no counts, and so does its silence.
        self.instead.clear()
        for self.open, self.instead in ((True, {}), (False, {('core-old', 'rollback-check'): self.times_out})):
            self.assertEqual(self.started(), [1])
        self.instead = {}
        self.assertEqual(self.started(), ['core-new'])
        self.assertEqual(self.asked[-1], ('core-old', 'rollback-check', '--for', 2))

    def retire(self, release):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            try:
                serves.retire(release)
            except SystemExit as e:
                return str(e)
        return out.getvalue()

    def test_only_what_nothing_needs_is_retired_and_what_no_topic_needs_is_deleted(self):
        releases.keep(self.at, {'opened': 'core-old', 'ran': 'core-old'})
        old, unit, kept = self.root / 'core-old', self.root / 'units/a.service', self.root / 'retired/core-old/bin'
        for name, why in (('core-new', 'the one of `current`'), ('core-none', 'is no release'), ('..', 'is no release'), ('current', 'is no release')):
            self.assertRegex(self.retire(name), f'{why}.*Nothing changed')
        unit.parent.mkdir()
        unit.write_text(f'ExecStart={old}/bin/daimon-engine-flag\n')
        self.assertRegex(self.retire('core-old'), 'still needed: .*a.service. Nothing changed')
        unit.write_text(f'ExecStart={self.root}/core-older/bin/daimon-engine-flag\n')
        shutil.copy2('/bin/sh', old / 'bin/daimon-entry')
        with runs_as(old / 'bin/daimon-entry') as runs:
            self.assertIsNone(runs.poll())
            self.assertRegex(self.retire('core-old'), f'still needed: process {runs.pid}. Nothing changed')
            # One that starts just then: it is put back.
            last = {'core-old': ['t60']}
            with mock.patch.object(releases, 'inventory', mock.Mock(side_effect=[({}, last), ({'core-old': ['process 1']}, last)])):
                self.assertIn('was started meanwhile: process 1', self.retire('core-old'))
            self.assertEqual(((old / 'bin/daimon-entry').exists(), kept.exists()), (True, False))
            runs.kill()
        (self.root / 'daimon-t61').mkdir()
        (self.root / 'daimon-t61/release.json').write_text('{')
        self.assertRegex(self.retire('core-old'), 'is not known: .*Nothing changed')
        (self.root / 'daimon-t61/release.json').unlink()
        self.assertIn('is kept to say what it left', self.retire('core-old'))
        self.assertEqual((old.exists(), [p.name for p in kept.iterdir()]), (False, ['daimon-entry']))
        # One that no Topic names goes whole, and with it what none names any more.
        (self.root / 'core-third').mkdir()
        self.assertEqual(self.retire('core-third'), 'core-third is retired\n')
        self.assertTrue(kept.exists())
        releases.keep(self.at, {'opened': 'core-new', 'ran': 'core-new'})
        (self.root / 'core-third').mkdir()
        self.assertRegex(self.retire('core-third'), 'core-third is retired. Deleted, .*: core-old')
        self.assertFalse(kept.exists())

    def unseen(self, path):
        """That nobody can look into this, for a moment."""
        mode = path.stat().st_mode
        path.chmod(0)
        self.addCleanup(lambda: path.exists() and path.chmod(mode))
        return lambda: path.chmod(mode)

    def test_nothing_is_retired_nor_deleted_while_something_cannot_be_looked_at(self):
        """The finding: the only reader of a Topic that sleeps was deleted, as its folder could not be looked into."""
        releases.keep(self.at, {'opened': 'core-old', 'ran': 'core-old'})
        third, kept, units = self.root / 'core-third', self.root / 'retired/core-old/bin/daimon-entry', self.root / 'units'
        third.mkdir()
        (units / 'a.service.d').mkdir(parents=True)
        for name in ('a.service', 'a.service.d/b.conf'):
            (units / name).write_text('[Service]\n')
        hidden = (self.at, self.at / 'release.json', self.at / 'entry.json', units, units / 'a.service', units / 'a.service.d', units / 'a.service.d/b.conf')
        for what in hidden:
            with self.subTest(what=what.name, when='its program is installed'):
                seen = self.unseen(what)
                self.assertRegex(self.retire('core-old'), 'is not known: PermissionError.*Nothing changed')
                seen()
                self.assertEqual(((self.root / 'core-old/bin/daimon-entry').exists(), kept.exists()), (True, False))
                self.assertEqual(releases.takes('core-new', self.at, 'core-old'), (None, None))
        self.assertIn('is kept to say what it left', self.retire('core-old'))
        for what in hidden:
            with self.subTest(what=what.name, when='its program alone is kept'):
                seen = self.unseen(what)
                self.assertRegex(self.retire('core-third'), 'is not known: PermissionError.*Nothing changed')
                seen()
                self.assertEqual((third.exists(), kept.exists()), (True, True))
                self.assertEqual(releases.takes('core-new', self.at, 'core-old'), (None, None))

    def test_a_record_that_does_not_say_its_releases_is_not_one_that_names_none(self):
        """The finding: with an empty one, or a byte of a name that was lost, the only reader of a Topic that sleeps was deleted."""
        third, kept, path = self.root / 'core-third', self.root / 'retired/core-old/bin/daimon-entry', self.at / 'release.json'
        third.mkdir()
        releases.keep(self.at, {'opened': 'core-old', 'ran': 'core-old'})
        whole = path.read_bytes()
        hurt = (b'', b'{', b'[]', b'null', whole.replace(b'core', b'c\xffre'), b'{"opened": ["core-old"], "ran": "core-old"}', b'{"ran": 5}',
                *(f'{{"ran": {ran}, "opened": {opened}}}'.encode() for ran, opened in (('0', '""'), ('false', '""'), ('""', '[]'), ('""', '{}'), ('null', '""'))))
        for name, there in (('core-old', False), ('core-third', True)):
            if there:
                self.assertIn('is kept to say what it left', self.retire('core-old'))
            for what in hurt:
                with self.subTest(retired=name, what=what):
                    path.write_bytes(what)
                    self.assertRegex(self.retire(name), 'is not known: .*Nothing changed')
                    path.write_bytes(whole)
                    self.assertEqual(((self.root / name).exists(), kept.exists()), (True, there))
                    self.assertEqual(releases.takes('core-new', self.at, 'core-old'), (None, None))
        # A file that is not all text may name another release than it seems.
        entry = self.at / 'entry.json'
        entry.write_bytes(entry.read_bytes() + b'\xff')
        self.assertRegex(self.retire('core-third'), 'is not known: UnicodeDecodeError.*Nothing changed')

    def test_the_reader_that_is_kept_is_not_changed_for_one_that_is_not_it(self):
        """The finding: a package that came back without its program took the place of the reader, and only then was retiring it refused."""
        releases.keep(self.at, {'opened': 'core-old', 'ran': 'core-old'})
        program, reader = self.root / 'core-old/bin/daimon-entry', self.root / 'retired/core-old/bin/daimon-entry'
        program.write_bytes(was := b'what reads it')
        self.assertIn('is kept to say what it left', self.retire('core-old'))
        for what, mode in ((was + b'\n', 0o755), (was + b'\n', 0o644), (b'', 0o644)):
            with self.subTest(size=len(what), mode=mode):
                program.parent.mkdir(parents=True, exist_ok=True)
                program.write_bytes(what)
                program.chmod(mode)
                self.assertRegex(self.retire('core-old'), 'is not the one that is kept in .*Nothing changed')
                self.assertEqual((program.read_bytes(), reader.read_bytes(), os.access(reader, os.X_OK)), (what, was, True))
        # The same one again, also where it lost that it runs: what is kept serves.
        for mode in (0o644, 0o755):
            program.parent.mkdir(parents=True, exist_ok=True)
            program.write_bytes(was)
            program.chmod(mode)
            self.assertIn('is kept to say what it left', self.retire('core-old'))
            self.assertEqual((program.exists(), reader.read_bytes(), os.access(reader, os.X_OK)), (False, was, True))
        # One that is kept and does not run is none: it is put right.
        reader.chmod(0o644)
        program.parent.mkdir(parents=True)
        program.write_bytes(was)
        program.chmod(0o644)
        self.assertRegex(self.retire('core-old'), 'does not run. Put it back first. Nothing changed')
        self.assertEqual((program.exists(), sorted(p.name for p in (self.root / 'retired').iterdir())), (True, ['core-old']))
        program.chmod(0o755)
        self.assertIn('is kept to say what it left', self.retire('core-old'))
        self.assertTrue(os.access(reader, os.X_OK))

    def test_one_that_a_topic_needs_is_not_retired_where_its_program_is_nowhere(self):
        releases.keep(self.at, {'opened': 'core-old', 'ran': 'core-old'})
        (self.root / 'core-old/bin/daimon-entry').unlink()
        self.assertRegex(self.retire('core-old'), 'the last one of t60, .* Put it back first. Nothing changed')
        self.assertTrue((self.root / 'core-old').exists())
        # What cannot be run is no reader either.
        (self.root / 'core-old/bin/daimon-entry').write_text('')
        self.assertRegex(self.retire('core-old'), 'Put it back first. Nothing changed')
        self.assertEqual([p.name for p in (self.root / 'core-old').rglob('daimon-entry*')], ['daimon-entry'])
        self.assertFalse((self.root / 'retired/core-old').exists())

    def test_a_second_look_that_fails_leaves_the_program_where_it_was(self):
        """The finding: it was left as `daimon-entry.retired`."""
        releases.keep(self.at, {'opened': 'core-old', 'ran': 'core-old'})
        unit, rename = self.root / 'units/a.service', pathlib.Path.rename
        unit.parent.mkdir()
        unit.write_text('[Service]\n')

        def renames(path, to):
            if to.name == 'daimon-entry.retired':
                unit.chmod(0)
            return rename(path, to)
        with mock.patch.object(pathlib.Path, 'rename', renames), contextlib.suppress(PermissionError):
            self.assertRegex(self.retire('core-old'), 'is not known: PermissionError.*Nothing changed')
        unit.chmod(0o644)
        self.assertEqual(sorted(str(p.relative_to(self.root / 'core-old')) for p in (self.root / 'core-old').rglob('*')), ['bin', 'bin/daimon-entry'])
        self.assertFalse((self.root / 'retired/core-old').exists())
        self.assertIn('is kept to say what it left', self.retire('core-old'))

    def test_a_process_that_cannot_be_looked_at_holds_only_where_it_may_be_of_a_release(self):
        releases.keep(self.at, {'opened': 'core-new', 'ran': 'core-new'})
        shutil.copy2('/bin/sh', self.root / 'core-old/bin/daimon-entry')
        other, readlink = shutil.copy2('/bin/sh', self.root / 'another'), os.readlink
        for program, how, holds in ((self.root / 'core-old/bin/daimon-entry', PermissionError, True), (other, PermissionError, False), (other, FileNotFoundError, False),
                                    (other, OSError, True)):
            # Called by another name, as by a link: what it runs says only its program.
            with self.subTest(program=program, how=how), runs_as(program) as runs:
                def cannot(path, *more, runs=runs, how=how, **named):
                    if str(path).startswith(f'/proc/{runs.pid}/'):
                        raise how(5, 'no')
                    return readlink(path, *more, **named)
                (self.root / 'core-old').mkdir(exist_ok=True)
                with mock.patch.object(os, 'readlink', cannot):
                    said = self.retire('core-old')
                runs.kill()
                self.assertRegex(said, 'is not known: .*Nothing changed' if holds else '^core-old is retired\n')

    def test_nobody_uses_one_that_would_lose_where_something_was_heard(self):
        releases.keep(self.at, {'opened': 'core-new', 'ran': 'core-new'})
        self.asked_on_heard('open')
        self.assertRegex(self.use('core-old'), '(?s)^t60: request direct:open, made on .*core-old would lose where it was heard\nNothing changed')
        self.keep = {'core-old'}
        self.assertIn('core-old serves now', self.use('core-old'))

    def test_a_silence_stops_nothing_however_long_it_is(self):
        # core-new did not open in its tries: core-old is to go on.
        for silent in (('core-old', 'takes-over'), ('core-new', 'rollback-check')):
            with self.subTest(silent=silent):
                releases.keep(self.at, {'opened': 'core-old', 'ran': 'core-new', 'trying': {'release': 'core-new', 'since': 100, 'tries': 3}})
                self.instead = {silent: self.times_out}
                self.asked.clear()
                self.posts.reset_mock()
                self.assertEqual(self.started(4), [1] * 4)
                self.assertEqual((self.count('keeps-ending'), self.posts.call_count), (0, 0))
                self.assertEqual(self.started(3), [1] * 3)
                self.assertEqual((self.count('not-opened'), self.posts.call_count), (0, 1))
                told = next(a[2] for a in self.asked if a[1] == 'keeps-ending')
                for words in ('5 times in a row', 'The person was told', 'daimon-release use'):
                    self.assertIn(words, told)
                self.assertIn('cannot start', releases.json.loads(self.posts.call_args.args[0].data)['text'])
                self.assertNotIn('refused', releases.record(self.at))
                start.time.sleep.assert_called_with(start.PAUSE)
                # An answer, and the count is over.
                self.instead.clear()
                self.assertEqual(self.started(2), ['core-old'] * 2)
                kept = releases.record(self.at)
                self.assertEqual((kept['refused']['release'], kept['ran'], 'silent' in kept), ('core-new', 'core-old', False))
                self.assertEqual(self.posts.call_count, 1)

    def test_what_is_open_keeps_the_topic_where_it_opened_and_a_silence_of_that_does_not_stop_it(self):
        releases.keep(self.at, {'opened': 'core-new', 'ran': 'core-new'})
        self.points('core-old', 200)
        self.open = True
        self.instead = {('core-new', 'rollback-check'): self.times_out}
        # Not known: the tries of core-old, and then the one that opened here goes on. It is asked nothing of what it wrote itself.
        self.assertEqual(self.started(5), [1] * 3 + ['core-new'] * 2)
        self.assertEqual((releases.record(self.at)['refused']['release'], self.count('not-opened')), ('core-old', 0))
        self.instead.clear()
        self.points('core-old', 300)  # set again
        self.assertEqual(self.started(2), ['core-new'] * 2)
        self.assertIn('open work', releases.record(self.at)['refused']['why'])
        self.open = False
        self.points('core-old', 400)
        self.assertEqual(self.started(), ['core-old'])

    def test_the_last_reader_that_could_not_look_leaves_the_topic_open_to_its_answer(self):
        # As the releases that are installed say it, and as this one does.
        for field in ({}, {'incompatible': False}):
            with self.subTest(field=field):
                releases.keep(self.at, {'opened': 'core-old', 'ran': 'core-new', 'trying': {'release': 'core-new', 'since': 100, 'tries': 3}})
                busy = releases.json.dumps({'ok': False, 'state': 1, 'error': 'database is locked', **field})
                self.instead = {('core-old', 'takes-over'): lambda busy=busy: mock.Mock(returncode=1, stdout=busy, stderr='')}
                self.asked.clear()
                self.assertEqual(self.started(8), [1] * 8)
                kept = releases.record(self.at)
                self.assertEqual(('refused' in kept, kept['silent']['times'], self.count('not-opened')), (False, 8, 0))
                self.assertIn('database is locked', kept['silent']['why'])
                self.instead.clear()
                self.assertEqual(self.started(2), ['core-old'] * 2)
                self.assertNotIn('silent', releases.record(self.at))

    def says(self, error, field=True):
        text = releases.json.dumps({'ok': False, 'state': 1, 'error': error, 'incompatible': field})
        return lambda: mock.Mock(returncode=1, stdout=text, stderr='')

    def texts(self):
        return [releases.json.loads(c.args[0].data)['text'] for c in self.posts.call_args_list]

    def test_a_certain_no_is_said_once_and_opens_once_it_is_over(self):
        releases.keep(self.at, {'opened': 'core-new', 'ran': 'core-old'})
        asked = ('core-new', 'takes-over')
        self.instead = {asked: self.says('no adapter of a')}
        self.assertEqual(self.started(3), [1] * 3)
        self.assertEqual(sum(c.args[0] for c in start.time.sleep.call_args_list), 3 * 600)
        self.assertEqual((self.count('not-opened'), self.count('takes-over'), self.count('keeps-ending')), (3, 3, 0))
        [first] = self.texts()
        self.assertTrue('cannot attend' in first and 'whoever repairs it' in first and 'adapter' not in first and 'core-' not in first, first)
        with mock.patch.object(serves, 'ctl', lambda *_: 'active'):
            said = serves.look(('t60', self.at))
        self.assertTrue(said['state'].startswith('down: no release can take it') and 'The person was told' in said['why'], said)
        # Another cause is for the alert alone, and what is not known in between is not told at once.
        for error, field in (('b is not configured', True), ('database is locked', False), ('no adapter of a', True)):
            self.instead = {asked: self.says(error, field)}
            self.assertEqual((self.started(2), len(self.texts())), ([1] * 2, 1), error)
            if field:
                self.assertIn(error, [a[2] for a in self.asked if a[1] == 'not-opened'][-1])
        self.assertNotIn('refused', releases.record(self.at))
        self.instead.clear()
        self.assertEqual(self.started(2), ['core-new'] * 2)
        self.assertNotIn('silent', releases.record(self.at))
        # That it starts is not that it opened: only its entry, which sees that, has it said again.
        for texts in (1, 2):
            releases.keep(self.at, {**releases.record(self.at), 'ran': 'core-old'})
            self.instead = {asked: self.says('no adapter of a')}
            self.assertEqual((self.started(2), len(self.texts())), ([1] * 2, texts))
            self.instead.clear()
            self.assertEqual(self.started(), ['core-new'])
            releases.keep(self.at, {k: v for k, v in releases.record(self.at).items() if k != 'said'})

    def test_with_nobody_who_serves_the_new_release_has_its_tries_again_after_the_longest_pause(self):
        """What the reviewer did: it does not open in its tries, the one before cannot take what it wrote, and it is the new one that is repaired."""
        for field, pauses in ((True, 1), (False, 10)):  # a no, and what is not known for as long
            with self.subTest(no=field):
                releases.keep(self.at, {'opened': 'core-old', 'ran': 'core-old'})
                self.instead = {('core-old', 'takes-over'): self.says('a store of later', field)}
                self.posts.reset_mock()
                self.assertEqual(self.started(3 + pauses), ['core-new'] * 3 + [1] * pauses)
                self.assertEqual(self.started(4), ['core-new'] * 3 + [1])
                self.assertEqual(self.started(), ['core-new'])
                self.assertEqual(len(self.texts()), 1)
                self.assertTrue(releases.record(self.at)['silent']['told'])
                # The one before, repaired first, goes on after those tries, as ever.
                self.instead.clear()
                self.assertEqual(self.started(4), ['core-new'] * 2 + ['core-old'] * 2)
                self.assertEqual((len(self.texts()), releases.record(self.at)['refused']['release']), (1, 'core-new'))

    def test_a_file_that_is_cut_and_put_back_opens_by_itself(self):
        """What the reviewer did: the list of servers is cut, which nobody can judge, and then it is whole."""
        releases.keep(self.at, {'opened': 'core-new', 'ran': 'core-old'})
        for field in (False, True):  # also if a release took the cut for a no
            with self.subTest(field=field):
                self.instead = {('core-new', 'takes-over'): self.says('EOF while parsing a string', field)}
                for _ in range(2):
                    with self.assertRaises((releases.Silent, start.Nobody)):
                        start.choose(self.at, releases.current())
                self.assertEqual(self.started(2), [1, 1])
                self.instead.clear()
                kept = releases.record(self.at)
                self.assertEqual(start.choose(self.at, releases.current()), 'core-new')
                releases.keep(self.at, kept)

    def test_the_pause_grows_to_its_longest_and_ends_with_use_and_with_an_answer(self):
        releases.keep(self.at, {'opened': 'core-new', 'ran': 'core-old'})
        self.instead = {('core-new', 'takes-over'): self.times_out}

        def pauses(times):
            found = []
            for _ in range(times):
                start.time.sleep.reset_mock()
                self.started()
                found.append(sum(c.args[0] for c in start.time.sleep.call_args_list))
            return found
        self.assertEqual(pauses(11), [30] * 5 + [60, 120, 240, 480, 600, 600])
        start.time.sleep.reset_mock()
        start.time.sleep.side_effect = lambda _: self.points('core-new', 300)
        self.assertEqual(pauses(1), [30])
        start.time.sleep.side_effect = None
        self.instead.clear()
        self.assertEqual(self.started(), ['core-new'])
        releases.keep(self.at, {**releases.record(self.at), 'ran': 'core-old'})
        self.instead = {('core-new', 'takes-over'): self.times_out}
        self.assertEqual(pauses(2), [30, 30])

    def test_silences_are_counted_in_a_row(self):
        # The way back by `use` to the one that opened: nobody else is to take it.
        releases.keep(self.at, {'opened': 'core-new', 'ran': 'core-old'})
        for _ in range(3):
            self.instead = {('core-new', 'takes-over'): self.times_out}
            self.assertEqual(self.started(4), [1] * 4)
            self.instead.clear()
            self.assertEqual(self.started(), ['core-new'])
            releases.keep(self.at, {**releases.record(self.at), 'ran': 'core-old'})
        self.assertEqual((self.count('keeps-ending'), self.posts.call_count), (0, 0))

    def test_only_a_message_that_surely_was_not_sent_is_sent_again(self):
        def says(code, body=b'{}'):
            return lambda *_, **__: (_ for _ in ()).throw(urllib.error.HTTPError('x', code, '', {}, io.BytesIO(body)))
        self.instead = {('core-new', 'takes-over'): self.times_out}
        off = urllib.error.URLError
        for n, (answer, posts, told) in enumerate((
                (None, 1, True), *((a, 4, False) for a in (off(ConnectionRefusedError()), off(socket.gaierror()), says(429), says(502, b'{"ok": false, "relay": "not_sent"}'))),
                *((says(*a), 1, 'unknown') for a in ((502, b'{"not_sent": false}'), (502, b'{"relay": "other", "why": "not_sent"}'), (502, b'["not_sent"]'), (502, b'"not_sent"'),
                                                     (500, b'{"relay": "not_sent"}'), (502, b'{"relay": "not_sent"'))),
                *((a, 1, 'unknown') for a in (says(502), says(500), http.client.RemoteDisconnected('x'), http.client.BadStatusLine('x'), ConnectionResetError(), TimeoutError(),
                                              off(TimeoutError()))), (says(403), 1, 'refused'), (says(400), 1, 'refused'))):
            with self.subTest(n=n):
                releases.keep(self.at, {'opened': 'core-new', 'ran': 'core-old'})
                self.posts.reset_mock()
                self.posts.side_effect = answer
                self.started(8)
                self.assertEqual((self.posts.call_count, releases.record(self.at)['silent']['told']), (posts, told))
                self.assertIn(releases.TOLD[told], [a[2] for a in self.asked if a[1] == 'keeps-ending'][-1])
                with mock.patch.object(serves, 'ctl', lambda *_: 'activating'):
                    why = serves.look(('t60', self.at))['why']
                self.assertIn(releases.TOLD[told], why)
                self.assertEqual('The person was told' in why, told is True)

    def test_what_ends_it_while_it_is_told_does_not_make_it_told_twice(self):
        releases.keep(self.at, {'opened': 'core-new', 'ran': 'core-old'})
        self.instead = {('core-new', 'takes-over'): self.times_out}
        self.posts.side_effect = lambda *_, **__: self.assertTrue(releases.record(self.at)['silent']['told']) or (_ for _ in ()).throw(KeyboardInterrupt)
        self.started(4)
        with self.assertRaises(KeyboardInterrupt):
            self.started()
        self.started(3)
        self.assertEqual((self.posts.call_count, releases.record(self.at)['silent']['told']), (1, 'unknown'))

    def test_a_silent_new_release_has_its_tries(self):
        releases.keep(self.at, {'opened': 'core-old', 'ran': 'core-old'})
        self.instead = {('core-new', 'takes-over'): self.times_out}
        self.assertEqual(self.started(5), [1] * 3 + ['core-old'] * 2)
        self.assertIn('no answer', releases.record(self.at)['refused']['why'])
        self.assertEqual([p.name for p in self.at.iterdir() if p.name != 'release.json'], ['entry.json'])

    def test_no_release_is_asked_of_what_it_wrote_itself(self):
        releases.keep(self.at, {'opened': 'core-new', 'ran': 'core-new'})
        self.instead = {(r, w): self.times_out for r in ('core-old', 'core-new') for w in ('takes-over', 'rollback-check')}
        self.assertEqual((self.started(3), self.asked), (['core-new'] * 3, []))

    def use(self, release):
        out = io.StringIO()
        for s in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
            self.addCleanup(signal.signal, s, signal.getsignal(s))
        with contextlib.redirect_stdout(out), mock.patch.object(releases, 'half', lambda *_: {}):
            try:
                serves.use(release)
            except SystemExit as e:
                return f'{out.getvalue()}{e}'
        return out.getvalue()

    def test_the_way_back_by_use_asks_what_the_way_on_asks(self):
        releases.keep(self.at, {'opened': 'core-new', 'ran': 'core-new'})
        self.open = True
        self.assertIn('core-old serves now', self.use('core-old'))
        # The first decides. The others are asked once it serves, for what `use` says of a pause.
        self.assertEqual(self.asked, [('core-old', 'takes-over'), ('core-old', 'takes-over'), ('core-new', 'takes-over'), ('core-new', 'rollback-check', '--for', 1)])
        self.instead = {('core-new', 'takes-over'): self.times_out}
        self.assertRegex(self.use('core-new'), '(?s)does not answer.*Nothing changed')


class CloseProjects(unittest.TestCase):
    """`close-projects`: the entry is down first and asked nothing, and what is stopped is started again unless who asked would not be told."""

    def setUp(self):
        held = tempfile.TemporaryDirectory()
        self.addCleanup(held.cleanup)
        self.root = pathlib.Path(held.name)
        self.at = self.root / 'daimon-t60'
        (self.at / 'core').mkdir(parents=True)
        (self.at / 'core/core.sqlite').write_text('')
        self.refused = {'opened': 'core-new', 'ran': 'core-new', 'refused': {'release': 'core-old', 'since': 1, 'why': 'open'}}
        releases.keep(self.at, self.refused)
        self.again = 0
        self.did, self.enabled, self.state, self.ends, self.stops, self.let_go = [], 'enabled', 'down', 0, lambda: None, lambda: 0
        for of, name, value in ((releases, 'STATE', self.root), (releases, 'state', lambda unit: self.state.get(unit, 'down') if type(self.state) is dict else 'down' if unit.startswith('closing-') else self.state), (releases, 'entry', self.entry), (serves.subprocess, 'run', self.run_)):
            patch = mock.patch.object(of, name, value)
            patch.start()
            self.addCleanup(patch.stop)

    def entry(self, release, what, _, *args, **__):
        self.did.append((release, what, *args))
        return mock.Mock(returncode=self.ends, stdout='{"closed": {}}', stderr='why not')

    def run_(self, argv, **_):
        what = next((a for a in argv if a in ('--again', '--let-go')), argv[2])
        self.did.append(what)
        if what == 'stop':
            self.stops()
        said = {'is-enabled': self.enabled}.get(what, '')
        return mock.Mock(returncode=self.let_go() if what == '--let-go' else self.again if what == '--again' else int(not said and what == 'is-enabled'), stdout=said, stderr='' if said else 'Failed to connect to bus')

    def close(self, why='it hangs'):
        self.did.clear()
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            try:
                serves.close_projects('t60', why)
            except SystemExit as e:
                return f'{out.getvalue()}{e}'
        return ''

    def test_it_closes_with_the_entry_down_and_starts_it_again(self):
        self.assertEqual(self.close(), '')
        self.assertEqual(self.did, ['is-enabled', '--let-go', 'stop', ('core-new', 'close-projects', '--reason', 'it hangs'), '--again'])
        self.assertEqual(releases.record(self.at), {'opened': 'core-new', 'ran': 'core-new'})
        self.assertEqual((self.at / 'stopping').read_text(), 'restart\n')  # until it runs: deploy-topic.sh takes it away

    def test_one_that_did_not_close_is_started_as_it_was(self):
        self.ends = 1
        self.assertIn('why not', self.close())
        self.assertEqual((self.did[-1], releases.record(self.at)), ('--again', self.refused))

    def test_one_whose_asker_was_not_told_waits_for_that(self):
        self.ends = serves.NOT_TOLD
        self.assertIn('run this again', self.close())
        self.assertEqual((self.did[-1][1], (self.at / 'stopping').exists()), ('close-projects', False))
        self.ends = 0
        self.assertEqual((self.close(), self.did[-1]), ('', '--again'))

    def test_nothing_is_written_under_an_entry_that_is_not_down(self):
        self.state = 'between'
        self.assertIn('not down', self.close())
        self.assertEqual(self.did, ['is-enabled', '--let-go', 'stop', '--again'])

    def test_one_not_seen_to_run_yet_is_said_to_be_closed_and_what_was_said_of_it_stays(self):
        said = {'silent': {'times': 1, 'no': True, 'why': 'open work', 'told': True}, 'said': {'no': True}}
        releases.keep(self.at, {**self.refused, **said})
        self.again = 5
        self.assertRegex(self.close(), 'its projects were closed.*not seen to run')
        self.assertEqual(releases.record(self.at), {'opened': 'core-new', 'ran': 'core-new', **said})  # until it is seen open

    def test_a_topic_that_was_closed_stays_so(self):
        self.enabled = 'disabled'
        self.assertEqual((self.close(), self.did[-1][1], (self.at / 'stopping').exists()), ('', 'close-projects', False))

    def test_a_setting_that_is_not_known_is_not_disabled(self):
        for said in ('', 'Failed to get unit file state', 'something-new'):
            self.enabled = said
            with self.subTest(said=said):
                self.assertRegex(self.close(), 'not known.*not stopped')
                self.assertEqual((self.did, releases.record(self.at), (self.at / 'stopping').exists()), (['is-enabled'], self.refused, False))

    def test_what_a_stop_of_before_left_is_settled_first_or_nothing_is_done(self):
        owed = self.at / 'stopping'
        # Its recovery cannot let go of a process: its line stays, byte for byte.
        owed.write_text('4242 777\nrestart\n')
        self.let_go = lambda: 1
        self.assertRegex(self.close(), 'could not be taken away.*not stopped')
        self.assertEqual((self.did, owed.read_text()), (['is-enabled', '--let-go'], '4242 777\nrestart\n'))
        # It did not do it and says that it did.
        self.let_go = lambda: 0
        self.assertIn('could not be taken away', self.close())
        self.assertEqual(owed.read_text(), '4242 777\nrestart\n')
        # What closed it goes on.
        self.state = {'closing-daimon-t60': 'up'}
        self.assertIn('has not ended', self.close())
        self.assertEqual((self.did, owed.read_text()), (['is-enabled'], '4242 777\nrestart\n'))
        # Settled, and the start that it owed is owed still, whatever its setting is.
        self.state, self.enabled = 'down', 'disabled'
        self.let_go = lambda: owed.write_text('restart\n') and 0
        self.assertEqual((self.close(), self.did[-1], owed.read_text()), ('', '--again', 'restart\n'))

    def test_what_the_entry_wrote_until_it_was_down_counts(self):
        trying = {'opened': 'core-old', 'ran': 'core-new', 'trying': {'release': 'core-new', 'since': 1, 'tries': 1}}
        # It opened while it was told to end; or it went back to the one before, which wrote last.
        for wrote in ({'opened': 'core-new', 'ran': 'core-new'}, {'opened': 'core-old', 'ran': 'core-old', 'refused': {'release': 'core-new', 'since': 1, 'why': 'x'}}):
            releases.keep(self.at, trying)
            self.stops = lambda wrote=wrote: releases.keep(self.at, wrote)
            with self.subTest(wrote=wrote):
                self.assertEqual(self.close(), '')
                self.assertEqual([d[0] for d in self.did if type(d) is tuple], [wrote['ran']])
                self.assertEqual(releases.record(self.at), {'opened': wrote['opened'], 'ran': wrote['ran']})

    def test_it_needs_a_reason_and_the_topic_for_itself(self):
        self.assertIn('Nothing changed', self.close(' '))
        with open(self.at / 'switch.lock', 'a') as lock:
            serves.fcntl.flock(lock, serves.fcntl.LOCK_EX)
            self.assertIn('Nothing changed', self.close())
        self.assertEqual(self.did, [])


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
        for of, name, value in ((releases, 'RELEASES', self.root), (releases, 'STATE', self.root / 'state'), (releases, 'topics', lambda: [('t60', self.root)]), (releases, 'not_taken', lambda *_, **__: None),
                                (releases, 'half', lambda *_: {self.unit: 'of core-old'}), (serves, 'whole', lambda _: None), (serves, 'no_longer_move', self.sleeping),
                                (serves.subprocess, 'run', reload), (pathlib.Path, 'replace', renames)):
            patch = mock.patch.object(of, name, value)
            patch.start()
            self.addCleanup(patch.stop)

    def sleeping(self, *releases):
        self.assertEqual(releases, ('core-old', 'core-new'))
        if self.at.get('sleeping'):
            raise self.at['sleeping']
        return ['core-new no longer opens 2 sleeping Topics']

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

    def test_what_the_release_no_longer_opens_is_said_and_holds_nothing(self):
        code, said = self.use()
        self.assertEqual((code, 'no longer opens 2' in said), (0, True))
        self.is_there('core-new', 'of core-old')

    def test_that_it_is_not_known_what_it_opens_is_said_and_holds_nothing(self):
        code, said = self.use(sleeping=RecursionError('x'))
        self.assertEqual((code, 'is not known: RecursionError' in said), (0, True))
        self.is_there('core-new', 'of core-old')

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
