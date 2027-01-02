"""open_topic.py without a host: what a new Topic takes from its model, what is said, and what is not stopped.
The opening itself is tests/core_journeys/j_topic_open.py."""
import contextlib
import fcntl
import io
import json
import os
import pathlib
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
import open_topic
import releases
from owed import owed

UNIT = '''[Unit]
Description=Model on the new core
After=daimon-model-relay.service
[Service]
ExecStart={r}/core-old/bin/daimon-entry {s}/entry.json
'''
RELAY = '''[Unit]
Description=Telegram relay of Model: only its own topic
[Service]
EnvironmentFile={s}/relay.env
ExecStart=/usr/bin/python3 -I {r}/current/scripts/telegram_relay.py --token-file {h}/token --listen 127.0.0.1:18801 --chat 100 --thread ${{THREAD}} --secret-file {s}/relay.secret
'''

NEW = open_topic.new_record
ALERTS = {'command': ['x'], 'producer_id': 'p', 'receiving_scope': 's', 'resource_ref': 'r'}


class Case(unittest.TestCase):
    def setUp(self):
        held = tempfile.TemporaryDirectory()
        self.addCleanup(held.cleanup)
        home = pathlib.Path(held.name)
        self.state, self.units, self.releases = home / 'state', home / 'units', home / 'releases'
        for name, value in (('STATE', self.state), ('UNITS', self.units), ('RELEASES', self.releases)):
            patch = mock.patch.object(open_topic, name, value)
            patch.start()
            self.addCleanup(patch.stop)
        for name, value in (('STATE', self.state), ('UNITS', self.units), ('RELEASES', self.releases)):
            patch = mock.patch.object(releases, name, value)
            patch.start()
            self.addCleanup(patch.stop)
        (self.releases / 'core-new').mkdir(parents=True)
        (self.releases / 'current').symlink_to('core-new')
        model = self.state / 'daimon-model'
        model.mkdir(parents=True)
        self.units.mkdir()
        (home / 'token').write_text('synthetic')
        self.gateway = home / 'gateway.toml'
        self.gateway.write_text('[interaction]\nnew_topic_harness = "claude"\n')
        for name, text in (('daimon-model.service', UNIT), ('daimon-model-relay.service', RELAY)):
            (self.units / name).write_text(text.format(r=self.releases, s=model, h=home))
        (model / 'mcp-servers.codex.json').write_text(json.dumps({'mcpServers': {'dmk': {'args': [f'{model}/dmk']}}}))
        self.entry = {
            'dir': f'{model}/core', 'handover': {'from': 'old'}, 'standing': 'kept', 'only_model': 1,
            'adapter': {'program': f'{self.releases}/core-old/bin/daimon-claude-adapter', 'mcp_servers': f'{model}/mcp-servers.codex.json'},
            'conversation': {'id': '100:77001', 'name': 'Model', 'harness': 'claude', 'seed_file': f'{model}/seed.md'},
            'flag_store': f'{home}/flag.sqlite', 'telegram': 'http://127.0.0.1:18801/bot', 'status': '127.0.0.1:18802',
            'door': f'{model}/door/door.sock'}
        self.model, self.asked, self.on = model, [], True

    def host(self, **conf):
        (self.model / 'entry.json').write_text(json.dumps(self.entry))
        host = open_topic.Host({'model': 'model', 'drop': ['only_model'], 'old_store': 's', 'gateway': str(self.gateway), **conf})
        host.report = lambda *a: self.asked.append(a) or mock.Mock(returncode=1, stdout='', stderr='a row is not shown')
        host.flagged = lambda *a: {'on': self.on} if a == ('new-topics',) else open_topic.Host.flagged(host, *a)
        return host

    def test_one_that_the_app_cannot_show_yet_waits_and_is_told_after_a_minute(self):
        store = self.state / 'old.sqlite'
        with contextlib.closing(sqlite3.connect(store)) as db, db:
            db.execute('CREATE TABLE sessions(chat_id INTEGER, thread_id INTEGER)')
        at, record, host = self.at(), NEW('100:60', 'Garden'), self.host(old_store=str(store))
        self.assertIs(host.unknown(at, record), False, 'its entry shows nothing in the app')
        host.entry['app_stream'] = {'store': 'x'}
        self.assertEqual(host.unknown(at, record), {})
        record['since'] -= 61
        self.assertIn('does not know it yet', host.unknown(at, record)['en'])
        with contextlib.closing(sqlite3.connect(store)) as db, db:
            db.execute('INSERT INTO sessions VALUES(100, 60)')
        self.assertIs(host.unknown(at, record), False)

    def test_the_class_of_a_common_topic_is_judged_again_with_each_release_and_before_it_is_over(self):
        (self.state / 'daimon-open-topic').mkdir()
        host = self.host()
        host.common()
        host.common()
        [(key, entry, _, given_to)] = self.asked
        self.assertEqual((json.loads(entry.read_text())['conversation']['id'], host.release, given_to), (key, 'core-new', 'common'))
        host.release = 'core-later'
        host.common()
        verdict = self.state / 'daimon-open-topic/common.verdict'
        verdict.write_text(json.dumps({**json.loads(verdict.read_text()), 'next': 1}))
        host.common()
        self.assertEqual(len(self.asked), 3)
        # The one of `check`, made while the switch was off, does not stand once it is on.
        self.on = False
        host.common(now=True)
        self.on = True
        host.common()
        host.common()
        self.assertEqual(len(self.asked), 5)

    def at(self, name='t60'):
        at = self.state / f'daimon-{name}'
        at.mkdir(exist_ok=True)
        return at

    def test_one_that_publishes_has_the_folder_of_its_socket_before_it_starts(self):
        """The general of a being: its entry does not make the folder, and does not start without it."""
        at = self.at()
        self.host().stage('t60', at, NEW('100:60', 'Garden'))
        self.assertFalse((at / 'owner').exists(), 'this one publishes nothing')
        self.entry['publication_socket'] = f'{self.model}/owner/publication.sock'
        (self.model / 'owner').mkdir()  # what the model has is its own, never shared
        for _ in range(2):
            self.host().stage('t60', at, NEW('100:60', 'Garden'))
        self.assertEqual(json.loads((at / 'entry.json.next').read_text())['publication_socket'], f'{at}/owner/publication.sock')
        self.assertEqual((at / 'owner').stat().st_mode & 0o777, 0o700)

    def test_a_new_topic_takes_the_settings_of_its_model_and_nothing_that_is_its_own(self):
        at = self.at()
        self.host().stage('t60', at, NEW('100:60', 'Garden'))
        staged = {p.name: p.read_text() for p in at.glob('*.next')}
        self.assertEqual(sorted(staged), sorted(f'{f}.next' for f in (
            'entry.json', 'mcp-servers.json', 'daimon-t60.service', 'daimon-t60-relay.service')))
        entry = json.loads(staged['entry.json.next'])
        self.assertEqual(entry['conversation'], {'id': '100:60', 'name': 'Garden', 'harness': 'claude'})
        self.assertEqual((entry['standing'], 'handover' in entry, 'only_model' in entry), ('kept', False, False))
        self.assertEqual((entry['adapter']['mcp_servers'], entry['door']), (f'{at}/mcp-servers.json', f'{at}/door/door.sock'))
        whole = '\n'.join(staged.values())
        for left in ('daimon-model', '77001', '18801', '18802', 'core-old', 'core-new', 'seed.md'):
            self.assertNotIn(left, whole)
        self.assertEqual(entry['adapter']['program'], '{release}/bin/daimon-claude-adapter')
        start = f'ExecStart=/usr/bin/python3 -I {self.releases}/current/scripts/topic/start-topic t60'
        self.assertIn(f'{start}\n', staged['daimon-t60.service.next'])
        self.assertIn('RestartForceExitStatus=75\n', staged['daimon-t60.service.next'])
        self.assertIn(f'{start} relay --token-file ', staged['daimon-t60-relay.service.next'])
        self.assertIn(entry['telegram'].split('/')[2], staged['daimon-t60-relay.service.next'])
        self.assertEqual((at / 'relay.env').read_text(), 'THREAD=60\n')
        for secret in ('relay.secret', 'control.secret', 'entry.json.next'):
            self.assertEqual((at / secret).stat().st_mode & 0o777, 0o600)

    def in_the_app(self):
        """The model of a being with no Telegram: no relay, and the app as its home."""
        for gone in ('telegram', 'relay_secret'):
            self.entry.pop(gone, None)
        self.entry['app_home'] = '100:77001'  # the general, which may be the model itself
        (self.units / 'daimon-model-relay.service').unlink()
        (self.units / 'daimon-model.service').write_text(UNIT.replace('After=daimon-model-relay.service\n', '').format(r=self.releases, s=self.model))

    def test_a_topic_of_a_being_with_no_telegram_has_no_relay(self):
        self.in_the_app()
        at, host = self.at(), self.host()
        host.stage('t60', at, NEW('100:60', 'Garden'))
        self.assertEqual(sorted(p.name for p in at.glob('*.next')), ['daimon-t60.service.next', 'entry.json.next', 'mcp-servers.json.next'])
        entry = json.loads((at / 'entry.json.next').read_text())
        self.assertEqual((entry['app_home'], entry['conversation']['id'], 'telegram' in entry), ('100:77001', '100:60', False))
        self.assertNotIn('18802', entry['status'])
        self.assertEqual([(at / f).exists() for f in ('relay.env', 'relay.secret', 'control.secret')], [False, False, True])
        # It is whole with its entry alone.
        host.units = lambda: {'daimon-t60'}
        self.assertTrue(host.up('t60'))
        self.assertEqual(host.running(), set())  # not known here: it has no live entry.json yet

    def test_each_topic_is_what_its_own_settings_say(self):
        """The model is of a being with Telegram whose setting of the app is null, and is called as that setting is."""
        self.entry.update(app_home=None, conversation={**self.entry['conversation'], 'name': 'app_home'})
        host, at = self.host(), self.at()
        host.stage('t60', at, NEW('100:60', 'app_home'))
        self.assertTrue((at / 'daimon-t60-relay.service.next').exists() and (at / 'relay.env').exists())
        self.assertNotIn('app_home', json.loads((at / 'entry.json.next').read_text()))
        both = {'daimon-t60', 'daimon-t60-relay'}
        self.assertEqual(host.whole('t60'), both)
        (at / 'entry.json.next').rename(at / 'entry.json')
        (at / 'entry.json.next').write_text('{"app_home": "100:1"}')  # of an attempt that was cut
        self.assertEqual(host.whole('t60'), both)
        (at / 'entry.json').write_text('{"app_home": "100:1", "conversation": {"id": "100:60"}}')
        (at / 'daimon-t60.service.next').write_text('')
        self.assertEqual((host.whole('t60'), host.whole('t61')), ({'daimon-t60'}, {'daimon-t61', 'daimon-t61-relay'}))
        # It opens again with what is its own, which has no relay.
        for f in at.glob('daimon-t60-relay*'):
            f.unlink()
        (at / 'mcp-servers.json').write_text('{}')
        host.stage('t60', at, {**NEW('100:60', 'Garden'), 'opened': [1]})
        self.assertFalse((at / 'daimon-t60-relay.service.next').exists())
        # What cannot be read is told by `entries`, and holds no other.
        (at / 'entry.json').write_text('{')
        (at / 'entry.json.next').write_text('[]')
        self.assertEqual(host.whole('t60'), both)

    def test_what_is_said_of_such_a_topic_goes_to_the_app_once(self):
        self.in_the_app()
        self.entry['alerts'] = ALERTS
        host, at, store = self.host(), self.at(), self.entry['flag_store']
        app_fake.install(self.releases / 'core-new')

        def tells(record):
            record['said']['full']['next'] = 0
            host.tell(at, record, 'full', {'es': 'poco', 'en': 'another cause'})
            return record['said']['full']['end'], record['alert']['value']['summary']
        with mock.patch.object(bot_message.urllib.request, 'urlopen', side_effect=AssertionError('Telegram was asked')), mock.patch.object(open_topic, 'publish', return_value=True):
            for how in ('before', 'after'):
                with self.subTest(cut=how):
                    pathlib.Path(store).unlink(missing_ok=True)
                    run = subprocess.run

                    def dies(argv, *a, how=how, run=run, **k):
                        if how == 'after':
                            run(argv, *a, **k)
                        raise KeyboardInterrupt
                    with mock.patch.object(releases.subprocess, 'run', dies), self.assertRaises(KeyboardInterrupt):
                        host.tell(at, NEW('100:60', 'Garden'), 'full', {'es': 'poco', 'en': 'the limit'})
                    record = json.loads((at / 'opening.json').read_text())
                    app_fake.cut(store, how)  # an answer that is lost, too
                    for _ in range(2):
                        end, words = tells(record)
                    self.assertIn('the app tells the person as soon as', words)
                    [(_, text)] = app_fake.rows(store)
                    self.assertTrue(end == 'queued' and 'the limit' in text and 'another' not in text, (end, text))
                    app_fake.receipt(store, 'native:7' if how == 'before' else 'unshown:gone')
                    self.assertIn('the person was ' + ('told in the app' if how == 'before' else 'NOT told: the app'), tells(record)[1])
                    self.assertEqual(len(app_fake.rows(store)), 1)

    def test_a_new_topic_on_another_harness_than_the_owner_gives_is_said(self):
        host = self.host()
        host.of_the_owner()
        self.assertEqual((host.troubles, host.notes), ([], []))
        self.gateway.write_text('[interaction]\n')  # codex, as the Gateway reads it
        host.of_the_owner()
        self.assertIn('born on claude, the harness of the model model, and the owner gives them codex', host.notes[0])
        self.assertEqual(host.troubles, [], 'it holds nothing back')

    def test_what_waits_is_opened_with_a_gateway_toml_that_cannot_be_read(self):
        for n, damage in enumerate((lambda: self.gateway.write_text('[interaction'), lambda: self.gateway.write_text('interaction = 3\n'), self.gateway.unlink)):
            damage()
            host = self.host()
            self.assertEqual(self.tick(host, [f'100:{70 + n}']), [f't{70 + n}'])
            self.assertEqual(len([t for t in host.troubles if 'the owner gives new Topics cannot be read' in t]), 1)

    def test_a_configuration_that_does_not_agree_is_told_and_hides_no_trouble(self):
        (self.state / 'daimon-open-topic').mkdir()
        self.entry['alerts'] = ALERTS
        (self.model / 'entry.json').write_text(json.dumps(self.entry))
        troubles, notes = [], ['the harness is another']
        with mock.patch.object(open_topic, 'publish', return_value=True) as publish, mock.patch.object(open_topic, 'Host') as made, mock.patch.object(open_topic, 'tick'):
            made.return_value.troubles, made.return_value.notes = troubles, notes
            ends = [open_topic.ticks({'model': 'model'}), open_topic.ticks({'model': 'model'})]
            troubles.append('t61: its directory is broken')
            ends.append(open_topic.ticks({'model': 'model'}))
            troubles.clear()
            notes.clear()
            ends.append(open_topic.ticks({'model': 'model'}))
        self.assertEqual(ends, [0, 0, 1, 0])
        said = [c.args[1] for c in publish.call_args_list]
        self.assertEqual([(v['revision'], v['processing_state']) for v in said], [(1, 'open'), (2, 'open'), (3, 'resolved')])
        self.assertTrue(said[0]['summary'].endswith('the harness is another') and 'could not do' not in said[0]['summary'])
        self.assertLess(said[1]['summary'].index('t61: its directory is broken'), said[1]['summary'].index('the harness is another'))

    def test_what_the_model_has_beside_its_own_files_is_one_for_all(self):
        (self.model / 'login/home').mkdir(parents=True)
        (self.model / 'client.json').write_text('{}')
        (self.model / 'core').mkdir()
        args = ['--state-dir', f'{self.model}/core/adapter', '--option', f'client={self.model}/client.json', '--env', f'HOME={self.model}/login/home', '--env', f'GONE={self.model}/gone']
        self.entry['adapter']['args'] = args
        at = self.at()
        self.host().stage('t60', at, NEW('100:60', 'Garden'))
        entry = json.loads((at / 'entry.json.next').read_text())
        self.assertEqual(entry['adapter']['args'], ['--state-dir', f'{at}/core/adapter', '--option', f'client={self.model}/client.json',
                                                    '--env', f'HOME={self.model}/login/home', '--env', f'GONE={at}/gone'])
        self.assertEqual((entry['dir'], entry['conversation']['id']), (f'{at}/core', '100:60'))

    def test_it_can_be_switched_to_each_harness_of_the_model_with_a_list_of_servers_of_its_own(self):
        listed = self.model / 'mcp-servers.other.json'
        listed.write_text(json.dumps({'servers': [{'name': 'dmk', 'args': [f'{self.model}/dmk.json', f'{self.model}/core/x']}]}))
        (self.model / 'dmk.json').write_text('{}')
        args = ['--state-dir', f'{self.model}/core/adapter']
        self.entry['adapters'] = {'antigravity': {'program': 'y', 'args': args, 'mcp_servers': str(listed)}, 'muse': {'program': 'z', 'args': args},
                                  'codex': {'program': 'x', 'mcp_servers': f'{self.model}/gone.json'}}
        at, host = self.at(), self.host()
        host.stage('t60', at, NEW('100:60', 'Garden'))
        mine = ['--state-dir', f'{at}/core/adapter']
        self.assertEqual(json.loads((at / 'entry.json.next').read_text())['adapters'],
                         {'antigravity': {'program': 'y', 'args': mine, 'mcp_servers': f'{at}/mcp-servers.antigravity.json'}, 'muse': {'program': 'z', 'args': mine}})
        staged = at / 'mcp-servers.antigravity.json.next'
        self.assertEqual(json.loads(staged.read_text())['servers'][0]['args'][:2], [f'{self.model}/dmk.json', f'{at}/core/x'])
        self.assertEqual(staged.stat().st_mode & 0o777, 0o600)
        # An entry does not start with a list that is not there: it cannot be switched to that one, and it is said.
        self.assertIn('cannot be switched to codex', host.notes[-1])

    def test_the_settings_of_projects_go_in_their_own_file_as_the_model_has_them(self):
        theirs, at = self.model / 'projects.json', self.at()
        theirs.write_text('{"projects_registry": "/p.json", "project": "a"}')
        host = self.host()
        host.conf['drop'] = ['project']
        host.stage('t60', at, NEW('100:60', 'Garden'))
        self.assertEqual(json.loads((at / 'projects.json.next').read_text()), {'projects_registry': '/p.json'})
        self.assertNotIn('projects_registry', (at / 'entry.json.next').read_text())
        # It did not open, and the model has none now.
        (at / 'projects.json').write_text('{}')
        theirs.unlink()
        host.stage('t60', at, NEW('100:60', 'Garden'))
        self.assertFalse(list(at.glob('projects.json*')))

    def test_the_door_of_the_model_gives_to_a_new_topic_too_and_never_as_the_general_one(self):
        theirs, at = self.model / 'core/reception.json', self.at()
        theirs.parent.mkdir(exist_ok=True)
        theirs.write_text('{"unit": "door.service", "general": true}')
        host = self.host()
        host.stage('t60', at, NEW('100:60', 'Garden'))
        mine = at / 'core/reception.json'
        self.assertEqual((json.loads(mine.read_text()), mine.stat().st_mode & 0o777), ({'unit': 'door.service'}, 0o600))
        # It did not open, and the model has none now.
        theirs.unlink()
        host.stage('t60', at, NEW('100:60', 'Garden'))
        self.assertFalse(mine.exists())

    def test_a_model_whose_files_name_it_in_another_way_opens_nothing(self):
        (self.model / 'mcp-servers.codex.json').write_text('{"mcpServers": {"x": {"env": {"TOPIC": "77001"}}}}')
        with self.assertRaises(open_topic.Refused):
            self.host().stage('t60', self.at(), NEW('100:60', 'Garden'))
        self.assertFalse(list(self.at().glob('*.next')))

    def test_only_a_pair_that_one_more_topic_could_take_is_free(self):
        """Neither one that an entry has, nor one that something else of this machine uses."""
        host = self.host()
        for first in range(20000, 30000, 10):  # what the host of the test has in use is not of it
            host.conf['ports'] = [first, first + 7]
            if len(free := [int(a) for a, _ in host.pairs()]) == 4:
                break
        with socket.socket() as used:
            used.bind(('127.0.0.1', free[0] + 1))
            self.assertEqual([int(a) for a, _ in host.pairs()], free[1:])
            self.assertEqual(int(host.ports(None)[0]), free[1])

    def test_two_topics_never_share_ports(self):
        host = self.host()
        for name, key in (('t60', '100:60'), ('t61', '100:61')):
            host.stage(name, self.at(name), NEW(key, 'Garden'))
        ports = [json.loads((self.at(n) / 'entry.json.next').read_text())['status'] for n in ('t60', 't61')]
        self.assertEqual(len(set(ports)), 2)

    def refused(self, code, body):
        return urllib.error.HTTPError('u', code, 'm', {}, io.BytesIO(body))

    def test_what_is_said_is_bounded_and_the_alert_says_whether_the_person_was_told(self):
        self.entry['alerts'] = ALERTS
        lost, off = TimeoutError(), urllib.error.URLError(ConnectionRefusedError())
        gone = lambda: self.refused(400, b'{"description": "Bad Request: message thread not found"}')  # noqa: E731
        closed = lambda: self.refused(400, b'{"description": "Bad Request: TOPIC_CLOSED"}')  # noqa: E731
        limit = lambda: self.refused(429, b'{"parameters": {"retry_after": 700}}')  # noqa: E731
        # One day of ticks, one each minute.
        for what, answer, posts, end, words in (
                ('taken', None, 1, 'said', 'the person was told'), ('lost', lambda: lost, 1, 'unknown', 'not known whether the person was told'),
                ('502', lambda: self.refused(502, b'{}'), 1, 'unknown', 'not known whether the person was told'),
                # Telegram itself has not the word of a relay.
                ('not of a relay', lambda: self.refused(502, b'{"relay": "not_sent"}'), 1, 'unknown', 'not known whether the person was told'),
                ('says it otherwise', lambda: self.refused(502, b'{"not_sent": false}'), 1, 'unknown', 'not known whether the person was told'), ('gone', gone, 1, 'gone', None),
                ('closed', closed, open_topic.POSTS, 'refused', 'was NOT told'), ('limited', limit, 24 * 3600 // 720, None, 'not told yet'), ('no net', lambda: off, 1440, None, 'not told yet')):
            host, at, record, clock, flagged = self.host(), self.at(), NEW('100:60', 'Garden'), [1000000.0], []
            record['state'] = 'failed'
            sent = mock.MagicMock() if answer is None else mock.Mock(side_effect=lambda *a, **k: (_ for _ in ()).throw(answer()))
            with mock.patch.object(bot_message.urllib.request, 'urlopen', sent), mock.patch.object(open_topic, 'publish', return_value=True) as publish, \
                    mock.patch.object(host, 'flagged', side_effect=lambda *a: flagged.append(a)), mock.patch.object(open_topic.time, 'time', lambda: clock[0]):
                for _ in range(1440):
                    if record['state'] == 'gone':
                        break
                    host.tell(at, record, 'failed')
                    clock[0] += 60
            self.assertEqual((sent.call_count, record['said']['failed']['end']), (posts, end), what)
            self.assertEqual(('bot-limited', 'telegram', 700) in flagged, what == 'limited')
            if words:
                self.assertIn(words, record['alert']['value']['summary'], what)
                self.assertEqual({c.args[1]['incident_id'] for c in publish.call_args_list}, {record['alert']['value']['incident_id']})
            else:
                self.assertEqual((publish.call_count, record['alert'], record['state']), (0, None, 'gone'))

    def test_what_start_topic_said_of_it_is_not_said_again(self):
        """One that no release can take is neither opened again nor told as one that does not answer: its own start asks again. Also with its relay down."""
        for told, says in ((True, 0), ('unknown', 0), ('queued', 0), (False, 1)):
            host, at, record = self.host(), self.at(), {**NEW('100:60', 'Garden'), 'state': 'served', 'seen': 1}
            (at / 'opening.json').write_text(json.dumps(record))
            (at / 'release.json').write_text(json.dumps({'opened': 'core-old', 'silent': {'no': True, 'told': told}}))
            with mock.patch.object(host, 'units', return_value={'daimon-t60'}), mock.patch.object(host, 'tell') as tell, mock.patch.object(host, 'open') as opens:
                host.care('t60', {'conversation': '100:60', 'name': 'x'})
            self.assertEqual((tell.call_count, opens.call_count), (says, 0), told)

    def test_whoever_asked_one_that_does_not_start_or_is_gone_reads_why_once(self):
        """Its person was told before, or cannot be: that is no word to whoever commissioned something, also later."""
        for no, told, says in ((True, True, 'no release can take it'), (True, 'unknown', 'no release can take it'), (False, 'queued', 'it is not known whether'), (None, None, 'does not exist any more')):
            pathlib.Path(self.entry['flag_store']).unlink(missing_ok=True)
            with contextlib.closing(sqlite3.connect(self.entry['flag_store'])) as db, db:
                db.execute('CREATE TABLE obligations(executor, state)')
            host, at = self.host(), self.at()
            (at / 'opening.json').write_text(json.dumps({**NEW('100:60', 'Garden'), 'state': 'served' if told else 'gone', 'since': 7}))
            (at / 'release.json').write_text(json.dumps({'opened': 'core-old', **({'silent': {'no': no, 'told': told}} if told else {})}))
            given = []

            def asked(state='open'):
                with contextlib.closing(sqlite3.connect(self.entry['flag_store'])) as db, db:
                    db.execute("INSERT INTO obligations VALUES('100:60', ?)", (state,))
            with self.subTest(told=told), mock.patch.object(host, 'units', return_value={'daimon-t60'}), mock.patch.object(host, 'post') as post, mock.patch.object(host, 'open') as opens, \
                    mock.patch.object(host, 'flagged', side_effect=lambda *a: given.append(a)):
                def looks(times=3):
                    for _ in range(times):
                        host.care('t60', {'conversation': '100:60', 'name': 'x'})
                    return len(given)
                asked('withdrawn')
                self.assertEqual(looks(), 0)
                asked()
                self.assertEqual(looks(), 1)
                asked()  # one that comes later: the store tells each commission once for each name
                self.assertEqual(looks(), 2)
                verb, key, name, how, text = given[0]
                self.assertEqual((verb, key, how, says in text, given[1]), ('tell-asked', '100:60', 'blocked', True, given[0]), text)
                self.assertEqual((post.call_count, opens.call_count, host.troubles), (0, 0, []))

    def test_a_configuration_that_is_cut_is_in_the_alert_of_the_opener(self):
        """Its Topic does not start, and whoever would give the alert of that reads where from this file: nothing of it is guessed."""
        self.entry['alerts'] = ALERTS
        host = self.host()
        whole = json.dumps({**self.entry, 'conversation': {'id': '100:60'}})
        (self.state / 'daimon-open-topic').mkdir(exist_ok=True)
        for text in (whole[:-9], '', '{}', '[]'):
            (self.at() / 'entry.json').write_text(text)
            with self.subTest(text=text[-9:]), mock.patch.object(open_topic, 'Host', return_value=host), mock.patch.object(open_topic, 'tick', lambda h: (h.entries(), h.entries())), \
                    mock.patch.object(open_topic, 'publish', return_value=True) as publish:
                host.troubles.clear()
                self.assertEqual(open_topic.ticks({'model': 'model'}), 1)
                self.assertEqual((publish.call_args.args[0], publish.call_args.args[1]['processing_state']), (ALERTS, 'open'))
                self.assertIn('(1). First: entry.json of t60 cannot be read', publish.call_args.args[1]['summary'])
                (self.at() / 'entry.json').write_text(whole)
                host.troubles.clear()
                self.assertEqual((open_topic.ticks({'model': 'model'}), publish.call_args.args[1]['processing_state']), (0, 'resolved'))

    def test_one_that_ends_while_it_says_it_does_not_say_it_twice(self):
        host, at, record = self.host(), self.at(), NEW('100:60', 'Garden')
        with mock.patch.object(host, 'flagged', return_value=None), mock.patch.object(bot_message.urllib.request, 'urlopen', side_effect=KeyboardInterrupt) as sent:
            with self.assertRaises(KeyboardInterrupt):
                host.tell(at, record, 'failed')
            found = json.loads((at / 'opening.json').read_text())
            host.tell(at, found, 'failed')
        self.assertEqual((sent.call_count, found['said']['failed']['end']), (1, 'unknown'))

    def test_who_repairs_reads_whether_the_person_was_told(self):
        host, at = self.host(), self.at()
        for end, words in (('said', 'the person was told'), ('unknown', 'not known whether the person was told')):
            record = {**NEW('100:60', 'Garden'), 'moved': True, 'state': 'failed', 'why': 'x'}
            moves = mock.Mock()
            moves.wakes = lambda _, how: how
            with mock.patch.object(host, 'post', return_value=(end, None)), mock.patch.object(open_topic.move_topic, 'Moves', return_value=moves), \
                    mock.patch.object(host, 'flagged'), mock.patch.object(host, 'wake', return_value=True) as woke:
                host.tell(at, record, 'failed')
            self.assertIn(words, woke.call_args.args[1])

    def test_nothing_is_said_past_the_budget_of_the_bot(self):
        host, record = self.host(), NEW('100:60', 'Garden')
        with mock.patch.object(host, 'flagged', return_value=(time.time() + 30) * 1000), mock.patch.object(bot_message.urllib.request, 'urlopen') as sent:
            host.tell(self.at(), record, 'failed')
        self.assertEqual((sent.call_count, record['said']['failed']['end'], record['said']['failed']['posts']), (0, None, 0))
        self.assertGreater(record['said']['failed']['next'], time.time() + 20)

    def test_the_one_alert_says_how_it_is_now(self):
        """A limit held it first; then it did not open twice: the alert that said that it opens by itself says that it does not."""
        self.entry['alerts'] = ALERTS
        host, record, at = self.host(), NEW('100:60', 'Garden'), self.at()
        with mock.patch.object(host, 'post', return_value=('said', None)), mock.patch.object(open_topic, 'publish', return_value=True) as publish:
            host.tell(at, record, 'full', {'es': 'x', 'en': 'the limit'})
            host.tell(at, record, 'full', {'es': 'x', 'en': 'the limit'})
            host.tell(at, record, 'failed')
            record['alert'] = open_topic.ended(record['alert'], 'taken')
            publish.return_value = False
            host.sends(at, record)  # its answer was lost: it is given again as it was
            publish.return_value = True
            host.sends(at, record)
        self.assertIsNone(record['alert'])
        sent = [c.args[1] for c in publish.call_args_list]
        self.assertEqual([(p['problem_code'], p['revision'], p['processing_state']) for p in sent],
                         [('dispatch_unresolved', 1, 'open'), ('service_unavailable', 2, 'open'), ('service_unavailable', 3, 'resolved'), ('service_unavailable', 3, 'resolved')])
        self.assertEqual(sent[2], sent[3])
        self.assertEqual(len({p['incident_id'] for p in sent}), 1)
        self.assertIn('by itself', sent[0]['action'])
        self.assertIn('retry', sent[1]['action'])

    def tick(self, host, waiting=(), units=(), release=None):
        """One tick, with the queue and the units given; the Topics it opened."""
        opened = []
        (self.state / 'daimon-open-topic').mkdir(exist_ok=True)

        def opens(name, at, record, lock):
            if name == 't60':
                raise OSError('its directory is broken')
            opened.append(name)
            return False
        with mock.patch.object(host, 'waiting', return_value=[{'conversation': k, 'born_here': True, 'since': 1, 'name': 'x'} for k in waiting]), \
                mock.patch.object(host, 'units', return_value=set(units)), mock.patch.object(host, 'open', side_effect=opens), \
                mock.patch.object(host, 'flagged', return_value={'on': True}), mock.patch.object(host, 'unused'), contextlib.redirect_stderr(io.StringIO()):
            open_topic.tick(host)
        return opened

    def test_a_tick_removes_the_old_copies_of_this_state_and_no_other(self):
        at = self.at()
        (at / 'before/core-a').mkdir(parents=True)
        (at / 'release.json').write_text('{"opened": "core-b", "ran": "core-b"}')
        for path in (at / 'before/core-a', at / 'release.json'):
            os.utime(path, (1, 1))
        self.assertEqual(releases.STATE, self.state, 'never the one of who runs the tests')
        self.tick(self.host())
        self.assertFalse((at / 'before').exists())

    def test_what_a_topic_asked_of_itself_is_not_waited_for(self):
        flag, old = self.state / 'flag', self.state / 'old'
        (self.at() / 'opening.json').write_text(json.dumps({**NEW('100:60', 'Garden'), 'moved': 'hv', 'state': 'open'}))
        with contextlib.closing(sqlite3.connect(flag)) as db, db:
            db.executescript('CREATE TABLE conversations(id, name); CREATE TABLE owners(conversation, engine, revision);'
                             'CREATE TABLE obligations(id, requester, executor, instruction, author, state, withdrawn_at); CREATE TABLE obligation_events(obligation, kind)')
        with contextlib.closing(sqlite3.connect(old)) as db, db:
            db.executescript('CREATE TABLE interaction_session_requests(caller_chat, caller_topic, target_instruction, phase); CREATE TABLE interaction_instructions(id, phase, doc)')
        host = self.host(old_store=str(old))
        host.flag = ['flag', str(flag)]
        moved = json.dumps({'target': {'chat_id': 100, 'thread_id': 60}, 'moved': {'as': 'asked'}})
        with mock.patch.object(host, 'flagged', return_value=[]):
            for by, waits in ((60, []), (61, ['100:60'])):
                with contextlib.closing(sqlite3.connect(old)) as db, db:
                    db.execute("INSERT INTO interaction_session_requests VALUES(100, ?, ?, 'requested')", (by, f'i{by}'))
                    db.execute("INSERT INTO interaction_instructions VALUES(?, 'cancelled', ?)", (f'i{by}', moved))
                self.assertEqual([w['conversation'] for w in host.waiting()], waits)
        self.assertEqual(host.troubles, [])

    def test_one_topic_that_breaks_holds_no_other_and_is_told(self):
        (self.at('t61') / 'opening.json').write_text('{damaged')
        host = self.host()
        self.assertEqual(self.tick(host, ['100:60', '100:61', '100:62']), ['t62'])
        self.assertEqual(len([t for t in host.troubles if 't60' in t]), 1)
        self.assertTrue([t for t in host.troubles if 't61' in t])

    def test_when_it_breaks_itself_there_is_one_alert_until_it_works(self):
        (self.state / 'daimon-open-topic').mkdir()
        self.entry['alerts'] = ALERTS
        (self.releases / 'current').unlink()  # nothing says which release serves
        (self.model / 'entry.json').write_text(json.dumps(self.entry))
        with mock.patch.object(open_topic, 'publish', return_value=True) as publish, contextlib.redirect_stderr(io.StringIO()):
            for conf in ({'model': 'model'}, {'model': 'model'}, {'model': 'renamed'}):
                self.assertEqual(open_topic.ticks(conf), 1)
            with mock.patch.object(open_topic, 'Host'), mock.patch.object(open_topic, 'tick'):
                open_topic.Host.return_value.troubles = open_topic.Host.return_value.notes = []
                self.assertEqual((open_topic.ticks({'model': 'model'}), open_topic.ticks({'model': 'model'})), (0, 0))
        self.assertEqual([(c.args[1]['revision'], c.args[1]['processing_state']) for c in publish.call_args_list], [(1, 'open'), (2, 'open'), (3, 'resolved')])

    def core(self, at, *docs):
        (at / 'core').mkdir()
        with contextlib.closing(sqlite3.connect(at / 'core/core.sqlite')) as db:
            db.execute('CREATE TABLE docs(kind, id, body)')
            db.executemany('INSERT INTO docs VALUES(?, ?, ?)', [(k, str(n), json.dumps(b)) for n, (k, b) in enumerate(docs)])
            db.commit()

    def test_one_that_took_a_message_and_did_not_finish_is_opened_again_with_nothing_waiting(self):
        queued, answered = ('original', {'phase': {'phase': 'queued'}}), ('original', {'phase': {'phase': 'answered'}})
        half = ('turn', {'state': {'state': 'running'}})
        for name, state, docs, up in (('t61', 'served', [queued], 'relay'), ('t62', 'served', [answered], ''), ('t63', 'served', [half], ''), ('t64', 'closed', [], ''),
                                      ('t65', 'served', [queued], 'both'), ('t66', 'opening', [], '')):
            at = self.at(name)
            self.core(at, *docs)
            (at / 'opening.json').write_text(json.dumps({**NEW(f'100:{name[1:]}', 'x'), 'state': state, 'opened': [5], 'tries': int(state == 'opening')}))
        # Its unit was stopped by hand while no release could take it, or it fell: neither is written anywhere, and it is the same.
        (self.at('t61') / 'release.json').write_text(json.dumps({'opened': 'core-old', 'silent': {'no': True, 'told': True}}))
        units = {'daimon-t61-relay', 'daimon-t65-relay', 'daimon-t65'}
        self.assertEqual(self.tick(self.host(), units=units), ['t61', 't63', 't66'])
        self.assertEqual(owed(self.at('t61') / 'core/core.sqlite'), {'not_taken': 1, 'turns': 0, 'unpublished': 0, 'creating': 0})

    def test_a_topic_whose_lock_is_held_and_one_set_up_by_hand_are_left(self):
        (self.at('t62') / 'entry.json').write_text('{}')
        with open(self.at('t61') / 'switch.lock', 'a') as lock:
            open_topic.fcntl.flock(lock, open_topic.fcntl.LOCK_EX)
            self.assertEqual(self.tick(self.host(), ['100:61', '100:62', '100:63']), ['t63'])

    def test_the_sweep_has_its_turn_while_something_waits_in_one_set_up_under_another_name_that_runs(self):
        (self.at('garden') / 'entry.json').write_text(json.dumps({'conversation': {'id': '100:61'}}))
        for waits, units, turn in ((['100:61'], ['daimon-garden'], 1), (['100:61'], [], 0), (['100:62'], ['daimon-garden'], 0), ([], [], 1)):
            with self.subTest(waits=waits, units=units), mock.patch.object(open_topic.sweep.Sweep, 'tick') as tick, mock.patch.object(open_topic.Host, 'care', return_value=False):
                host = self.host()
                self.tick(host, waits, units)
                self.assertEqual((tick.call_count, host.troubles), (turn, []))

    def test_one_that_runs_and_does_not_give_what_came_is_told_after_its_time(self):
        host, at, clock = self.host(), self.at(), [1000000.0]
        self.core(at)
        record = {**NEW('100:60', 'x'), 'state': 'served', 'opened': [5]}
        with mock.patch.object(host, 'tell') as tell, mock.patch.object(open_topic.time, 'time', lambda: clock[0]):
            host.look(at, record, {'conversation': '100:60'})
            clock[0] += open_topic.TAKES - 1
            host.look(at, record, {'conversation': '100:60'})
            self.assertEqual(tell.call_count, 0)
            clock[0] += 2
            host.look(at, record, {'conversation': '100:60'})
            self.assertEqual((tell.call_args.args[2], record['state']), ('stuck', 'open'))
            host.look(at, record, None)
        self.assertEqual((record['state'], record['seen']), ('served', 0))

    def test_what_came_days_after_another_look_is_not_late_since_that_look(self):
        """A look may find a message on its way to a Topic that works. Nothing waits at the next one, and its time ends there."""
        host, at, clock = self.host(), self.at(), [1000000.0]
        self.core(at)
        (at / 'entry.json').write_text(json.dumps({'conversation': {'id': '100:60'}}))
        (at / 'opening.json').write_text(json.dumps({**NEW('100:60', 'Garden'), 'state': 'served', 'opened': [5]}))
        units = ['daimon-t60', 'daimon-t60-relay']
        with mock.patch.object(open_topic.Host, 'tell') as tell, mock.patch.object(open_topic.time, 'time', lambda: clock[0]):
            for waits in (['100:60'], [], ['100:60']):
                self.tick(host, waits, units)
                clock[0] += open_topic.TAKES + 1
            self.assertEqual(tell.call_count, 0)

    def test_a_stop_whose_end_nobody_saw_is_gone_on_with_also_in_one_set_up_by_hand(self):
        for name in ('t60', 'by-hand', 't61', 't62', 't63'):
            at = self.at(name)
            if name != 't63':
                (at / 'stopping').touch()
        (self.at('t61') / 'move.json').write_text('{"state": "moving"}')  # its move ends it
        host = self.host()
        with open(self.at('t62') / 'switch.lock', 'a') as lock:  # who asked is still there
            fcntl.flock(lock, fcntl.LOCK_EX)
            with mock.patch.object(host, 'deploy', side_effect=[mock.Mock(returncode=5, stdout='not known'), mock.Mock(returncode=0)]) as deploy:
                host.again()
        self.assertEqual([c.args for c in deploy.call_args_list], [('--again', 'by-hand'), ('--again', 't60')])
        self.assertEqual(host.troubles, ['by-hand: not known'])

    def test_what_it_took_while_it_started_counts(self):
        """The start waits until it stays open, and its harness may take the first message in that time."""
        host, at, clock = self.host(), self.at(), [1000.0]
        for runs in (False, True):  # opened now, and one that an attempt that was cut had started
            record = {**NEW('100:60', 'x'), 'moved': 'hv', 'seen': 7, 'since': 990, **({'began': 1000} if runs else {})}
            clock[0] = 1300.0 if runs else 1000.0

            def deploy(*_, **__):
                clock[0] += 300
                return mock.Mock(returncode=0)
            with mock.patch.object(host, 'units', return_value={'daimon-t60'} if runs else set()), mock.patch.object(host, 'unknown', return_value=None), mock.patch.object(host, 'full', return_value=None), \
                    mock.patch.object(host, 'stage'), mock.patch.object(host, 'deploy', side_effect=deploy), mock.patch.object(open_topic.time, 'time', lambda: clock[0]), \
                    mock.patch.object(host, 'tell') as tell, contextlib.redirect_stdout(io.StringIO()):
                self.assertTrue(host.open('t60', at, record, None))
                if not runs:
                    self.core(at, ('original', {'phase': {'phase': 'queued'}}), ('original', {'phase': {'phase': 'accepted'}, 'receipts': {'incorporation': 1100000}}))
                host.look(at, record, {'conversation': '100:60'})
                self.assertFalse(tell.called, 'its time counts from the first look, not from the start')
                clock[0] += open_topic.TAKES + 1
                host.look(at, record, None)
            self.assertEqual((record['opened'], record['state'], tell.called), ([1000], 'served', False))

    def test_what_waits_behind_a_turn_of_one_that_took_something_is_no_failure(self):
        """Seen when a Topic moved: its harness took the first message, and a turn of ten minutes held the next ones in the queue."""
        host, queued = self.host(), ('original', {'phase': {'phase': 'queued'}})
        for name, taken, state in (('t60', 6000, 'served'), ('t61', 4000, 'open')):  # what it took before it opened last says nothing of now
            at, clock = self.at(name), [1000000.0]
            self.core(at, queued, ('original', {'phase': {'phase': 'accepted'}, 'receipts': {'incorporation': taken}}))
            record = {**NEW(f'100:{name[1:]}', 'x'), 'state': 'open', 'opened': [5]}
            with mock.patch.object(host, 'tell') as tell, mock.patch.object(open_topic.time, 'time', lambda: clock[0]):
                host.look(at, record, None)
                clock[0] += open_topic.TAKES + 1
                host.look(at, record, None)
            self.assertEqual((record['state'], tell.called), (state, state == 'open'))

    def test_one_with_a_goal_or_used_lately_is_not_stopped_and_one_unreadable_does_not_stop_the_rest(self):
        now, long_ago = time.time(), time.time() - 30 * 86400
        for name, turn, goal in (('t60', long_ago, None), ('t61', now, None), ('t62', long_ago, 'active'), ('t63', long_ago, 'done'), ('t64', None, None)):
            at = self.at(name)
            (at / 'opening.json').write_text(json.dumps({**NEW(f'100:{name[1:]}', 'x'), 'state': 'served', 'opened': [long_ago]}))
            (at / 'core').mkdir()
            if turn is None:
                (at / 'core/core.sqlite').write_text('not a store, and long enough to be read as one' * 20)
                continue
            with contextlib.closing(sqlite3.connect(at / 'core/core.sqlite')) as db:
                db.execute('CREATE TABLE docs(kind, id, body)')
                db.execute("INSERT INTO docs VALUES('turn', '1', ?)", (json.dumps({'started_at': int(turn * 1000), 'state': {}}),))
                if goal:
                    db.execute("INSERT INTO docs VALUES('goal', '1', ?)", (json.dumps({'status': goal}),))
                db.commit()
        host = self.host()
        running = {f'daimon-t{n}' for n in range(60, 65)}
        with mock.patch.object(host, 'waiting', return_value=[]), mock.patch.object(host, 'running', return_value=running), \
                mock.patch.object(host, 'deploy', return_value=mock.Mock(returncode=0)) as deploy, contextlib.redirect_stdout(io.StringIO()):
            host.unused()
        self.assertEqual([c.args[1] for c in deploy.call_args_list], ['t60', 't63'])

    def test_one_opens_while_the_machine_has_room_for_it(self):
        """As many as fit: each has the same amount kept for it (topic_gb), and one that uses more takes nothing from the others."""
        GB = open_topic.GB
        host = self.host(memory_gb=10, disk_gb=55, topic_gb=2)
        for available, used, disk, cores, word in (
                (62, [7, *[0.5] * 8], 60, 0, None), (30, [35, *[0.5] * 8], 60, 0, None), (12, [35], 60, 0, None),  # one with a heavy job
                (12, [], 60, 0, None), (11.5, [], 60, 0, 'memory'), (12, [2] * 20, 60, 0, None), (22, [1] * 10, 60, 0, None), (21.5, [1] * 10, 60, 0, 'memory'),
                (23, [35, *[0.5] * 8], 60, 0, 'memory'),  # what it uses pays for none of the others
                (40, [1], 60, 4, None), (40, [1], 58, 4, 'disk')):
            names = {f'daimon-x{n}': int(u * GB) for n, u in enumerate(used)}
            with mock.patch.object(host, 'running', return_value=set(names)), mock.patch.object(host, 'used', side_effect=names.get), \
                    mock.patch.object(host, 'size', return_value=cores * GB), mock.patch.object(open_topic.shutil, 'disk_usage', return_value=mock.Mock(free=disk * GB)), \
                    mock.patch.object(open_topic.pathlib.Path, 'read_text', return_value=f'MemTotal: 1 kB\nMemAvailable: {int(available * 1024 ** 2)} kB\n'), \
                    mock.patch.object(host, 'entries', return_value={'100:1': self.model}):
                why = host.full()
            self.assertEqual(why and word in why['en'], word and True, (available, used, disk, cores, why))
            if word == 'memory' and 35 in used:
                self.assertEqual(why['measured'], '23.0 GB available; 12.0 kept for the 9 that run, 2 for one more, 10 for the rest; the largest uses 35.0')

    def test_one_that_stops_again_and_again_is_not_opened_for_ever(self):
        host, at = self.host(), self.at('t61')
        self.core(at)
        (at / 'opening.json').write_text(json.dumps({**NEW('100:61', 'x'), 'state': 'served', 'opened': [5]}))
        seen = []

        def opens(name, at, record, lock):
            seen.append(len(record['fell']))
            host.keep(at, {**record, 'state': 'served'})
        with mock.patch.object(host, 'units', return_value=set()), mock.patch.object(host, 'open', side_effect=opens), mock.patch.object(host, 'post', return_value=('said', None)):
            for _ in range(6):
                host.care('t61', {'conversation': '100:61', 'name': 'x'})
        self.assertEqual((seen, json.loads((at / 'opening.json').read_text())['state']), ([1, 2, 3], 'failed'))


if __name__ == '__main__':
    unittest.main()
