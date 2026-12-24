"""open_topic.py without a host: what a new Topic takes from its model, what is said, and what is not stopped.
The opening itself is tests/core_journeys/j_topic_open.py."""
import contextlib
import io
import json
import pathlib
import sqlite3
import tempfile
import time
import unittest
import urllib.error
from unittest import mock

import open_topic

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
        model = self.state / 'daimon-model'
        model.mkdir(parents=True)
        self.units.mkdir()
        (home / 'token').write_text('synthetic')
        for name, text in (('daimon-model.service', UNIT), ('daimon-model-relay.service', RELAY)):
            (self.units / name).write_text(text.format(r=self.releases, s=model, h=home))
        (model / 'mcp-servers.codex.json').write_text(json.dumps({'mcpServers': {'dmk': {'args': [f'{model}/dmk']}}}))
        self.entry = {
            'dir': f'{model}/core', 'handover': {'from': 'old'}, 'standing': 'kept', 'only_model': 1,
            'adapter': {'program': f'{self.releases}/core-new/bin/daimon-claude-adapter', 'mcp_servers': f'{model}/mcp-servers.codex.json'},
            'conversation': {'id': '100:77001', 'name': 'Model', 'harness': 'claude', 'seed_file': f'{model}/seed.md'},
            'flag_store': f'{home}/flag.sqlite', 'telegram': 'http://127.0.0.1:18801/bot', 'status': '127.0.0.1:18802',
            'door': f'{model}/door/door.sock'}
        self.model = model

    def host(self, **conf):
        (self.model / 'entry.json').write_text(json.dumps(self.entry))
        return open_topic.Host({'model': 'model', 'drop': ['only_model'], **conf})

    def at(self, name='t60'):
        at = self.state / f'daimon-{name}'
        at.mkdir(exist_ok=True)
        return at

    def test_a_new_topic_takes_the_settings_of_its_model_and_nothing_that_is_its_own(self):
        at = self.at()
        self.host().stage('t60', at, '100:60', 'Garden')
        staged = {p.name: p.read_text() for p in at.glob('*.next-core-new')}
        self.assertEqual(sorted(staged), sorted(f'{f}.next-core-new' for f in (
            'entry.json', 'mcp-servers.json', 'daimon-t60.service', 'daimon-t60-relay.service')))
        entry = json.loads(staged['entry.json.next-core-new'])
        self.assertEqual(entry['conversation'], {'id': '100:60', 'name': 'Garden', 'harness': 'claude'})
        self.assertEqual((entry['standing'], 'handover' in entry, 'only_model' in entry), ('kept', False, False))
        self.assertEqual((entry['adapter']['mcp_servers'], entry['door']), (f'{at}/mcp-servers.json', f'{at}/door/door.sock'))
        whole = '\n'.join(staged.values())
        for left in ('daimon-model', '77001', '18801', '18802', 'core-old', '/current/', 'seed.md'):
            self.assertNotIn(left, whole)
        self.assertIn(entry['telegram'].split('/')[2], staged['daimon-t60-relay.service.next-core-new'])
        self.assertEqual((at / 'relay.env').read_text(), 'THREAD=60\n')
        for secret in ('relay.secret', 'control.secret', 'entry.json.next-core-new'):
            self.assertEqual((at / secret).stat().st_mode & 0o777, 0o600)

    def test_a_model_whose_files_name_it_in_another_way_opens_nothing(self):
        (self.model / 'mcp-servers.codex.json').write_text('{"mcpServers": {"x": {"env": {"TOPIC": "77001"}}}}')
        with self.assertRaises(open_topic.Refused):
            self.host().stage('t60', self.at(), '100:60', 'Garden')
        self.assertFalse(list(self.at().glob('*.next-*')))

    def test_two_topics_never_share_ports(self):
        host = self.host()
        for name, key in (('t60', '100:60'), ('t61', '100:61')):
            host.stage(name, self.at(name), key, 'Garden')
        ports = [json.loads((self.at(n) / 'entry.json.next-core-new').read_text())['status'] for n in ('t60', 't61')]
        self.assertEqual(len(set(ports)), 2)

    def test_what_is_said_is_said_once_and_a_topic_that_is_gone_raises_no_alert(self):
        self.entry['alerts'] = {'command': ['x'], 'producer_id': 'p', 'receiving_scope': 's', 'resource_ref': 'r'}
        gone = urllib.error.HTTPError('u', 400, 'm', {}, io.BytesIO(b'Bad Request: message thread not found'))
        refused = urllib.error.URLError(ConnectionRefusedError())
        for answer, posts, told, alert in ((None, 1, ['failed'], True), (gone, 1, ['failed'], False), (refused, 2, [], True), (TimeoutError(), 1, ['failed'], True)):
            host, at = self.host(), self.at()
            record = {'told': [], 'alert': None}
            sent = mock.MagicMock() if answer is None else mock.Mock(side_effect=answer)
            with mock.patch.object(open_topic.urllib.request, 'urlopen', sent), mock.patch.object(host, 'publish', return_value=True) as publish:
                host.tell(at, '100:60', record, 'failed')
                host.tell(at, '100:60', record, 'failed')
            self.assertEqual((sent.call_count, record['told'], publish.call_count), (posts, told, int(alert)), answer)

    def test_one_with_a_goal_or_used_lately_is_not_stopped_and_one_unreadable_does_not_stop_the_rest(self):
        now, long_ago = time.time(), time.time() - 30 * 86400
        for name, turn, goal in (('t60', long_ago, None), ('t61', now, None), ('t62', long_ago, 'active'), ('t63', long_ago, 'done'), ('t64', None, None)):
            at = self.at(name)
            (at / 'opening.json').write_text(json.dumps({'conversation': f'100:{name[1:]}', 'opened': [long_ago]}))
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
        self.assertEqual([c.args[2] for c in deploy.call_args_list], ['t60', 't63'])

    def test_each_limit_says_which_it_is(self):
        for conf, word in (({'running': 1}, '1 Topics run already'), ({'per_day': 0}, 'limit for a day'),
                           ({'memory_gb': 10 ** 6}, 'memory'), ({'disk_gb': 10 ** 6}, 'disk'), ({}, None)):
            self.releases.mkdir(exist_ok=True)
            host = self.host(**{'memory_gb': 0, 'disk_gb': 0, **conf})
            with mock.patch.object(host, 'running', return_value={'daimon-x'}):
                why = host.full()
            self.assertEqual(why and word in why['en'], word and True)


if __name__ == '__main__':
    unittest.main()
