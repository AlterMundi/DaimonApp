"""Synthetic body for scripts/fleet_body_check.py; no service, provider or network."""
import contextlib
import hashlib
import io
import json
import os
import socket
from pathlib import Path
import sqlite3
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'scripts'))
import fleet_body_check as f

CHAT, ENTRY = 100, 900


class Cases(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        root = self.root = Path(temp.name)
        self.release = root / 'release'
        self.release.mkdir()
        self.binary = self.release / 'daimon-gateway'
        self.binary.write_bytes(b'gateway')
        (self.release / 'release.json').write_text(json.dumps(
            {'tag': 'gateway-2026.12.08.9', 'commit': 'c', 'sha256': hashlib.sha256(b'gateway').hexdigest()}))
        self.claude = root / 'claude'
        self.claude.write_text('#!/bin/sh\necho "2.1.325 (Claude Code)"\n')
        self.claude.chmod(0o755)
        self.pool = root / 'pool.json'
        self.write_pool([{'slot': 'slot-a', 'email': 'a@example.test', 'configurationDirectory': '/p/a'},
                         {'slot': 'slot-b', 'email': 'b@example.test', 'configurationDirectory': '/p/b'}])
        self.profile = root / 'owner.json'
        self.profile.write_text(json.dumps({'binary': str(self.claude), 'cliVersion': '2.1.325',
                                            'accountPoolFile': str(self.pool)}))
        self.console = root / 'console'
        self.console.mkdir()
        (self.console / 'topics.json').write_text('{}')
        (self.console / 'topic-1.json').write_text(json.dumps({'binary': '/c', 'accountPoolFile': str(self.pool)}))
        self.db = root / 'gateway.sqlite3'
        c = sqlite3.connect(self.db)
        c.executescript('''
        CREATE TABLE sessions(id INTEGER PRIMARY KEY,chat_id INTEGER,thread_id INTEGER,session_title TEXT,codex_thread_id TEXT,
          force_fresh_thread INTEGER DEFAULT 0,cwd TEXT,model TEXT,reasoning_effort TEXT,topic_folder TEXT,busy INTEGER DEFAULT 0,
          creator_user_id INTEGER,updated_at TEXT);
        CREATE TABLE turns(id INTEGER PRIMARY KEY,session_id INTEGER,prompt TEXT,assistant_text TEXT,status TEXT,started_at TEXT,
          execution_harness TEXT DEFAULT 'codex',native_thread_id TEXT);
        CREATE TABLE conversation_inputs(id TEXT PRIMARY KEY,session_id INTEGER,phase TEXT,retired INTEGER DEFAULT 0,created_at TEXT);
        ''')
        for sid, topic, folder, cwd in [(1, 7, 'A--100-7', '/t/a'), (2, 8, 'B--100-8', '/t/b'), (3, ENTRY, 'G--100-900', '/t/g')]:
            c.execute('INSERT INTO sessions VALUES(?,?,?,?,NULL,0,?,"opus","medium",?,0,1,"r")',
                      (sid, CHAT, topic, 'T', cwd, folder))
        c.execute('INSERT INTO conversation_inputs VALUES("u1",2,"uncertain",0,"t")')
        c.commit(); c.close()
        self.config = root / 'gateway.toml'
        self.write_config()

    def write_pool(self, accounts, failover=True):
        state = self.root / 'state'
        state.mkdir(mode=0o700, exist_ok=True)
        self.pool.write_text(json.dumps({'binary': str(self.claude), 'stateDirectory': str(state),
                                         'failover': failover, 'accounts': accounts}))
        os.chmod(self.pool, 0o600)

    def write_config(self, fallback='enabled = false', general='general_harness = "claude"\nnew_topic_harness = "claude"',
                     extra=''):
        self.config.write_text(f'''db_path = {json.dumps(str(self.db))}
[telegram]
external_polling = true
[interaction]
human_id = 1
chat_id = {CHAT}
topic_id = {ENTRY}
{general}
[[interaction.targets]]
name = "A"
topic_id = 7
harness = "claude"
[[interaction.targets]]
name = "B"
topic_id = 8
harness = "claude"
{extra}
[interaction.provider_fallback]
{fallback}
[interaction.claude_foreground]
interaction_direct = true
worker_command = ["/usr/bin/node", "w.mjs", "--profile", {json.dumps(str(self.profile))}, "--topic-models-v1", "--session-selection-v1"]
''')

    def check(self, *extra):
        f.systemctl = lambda unit, system, prop: {'ActiveState': 'active'}.get(prop)
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = f.main(['--config', str(self.config), '--gateway-bin', str(self.binary),
                           '--expect-tag', 'gateway-2026.12.08.9', '--expect-claude', '2.1.325',
                           '--console-dir', str(self.console), '--codex-home', str(self.root / 'none'),
                           '--teledaimon-unit', 'teledaimon.service', *extra])
        result = json.loads(out.getvalue())
        return code, {c['check']: c for c in result['checks']}

    def test_conforming_body_passes_and_reports_uncertain_inputs_only_as_info(self):
        code, checks = self.check()
        self.assertEqual(code, 0, {k: v for k, v in checks.items() if not v['ok']})
        self.assertEqual(checks['uncertain_inputs']['level'], 'info')
        self.assertEqual(checks['uncertain_inputs']['detail']['per_session'], {'2': 1})
        self.assertNotIn('example.test', json.dumps(checks))

    def test_cross_provider_fallback_and_codex_general_fail(self):
        self.write_config(fallback='enabled = true', general='')
        code, checks = self.check()
        self.assertEqual(code, 1)
        self.assertFalse(checks['no_provider_fallback']['ok'])
        self.assertFalse(checks['general_harness']['ok'])
        self.assertFalse(checks['new_topic_harness']['ok'])
        self.assertEqual(checks['new_topic_harness']['detail'], {'new_topic_harness': 'codex'})

    def test_pinned_seat_profile_and_thin_pool_fail(self):
        (self.console / 'pinned.json').write_text(json.dumps({'binary': '/c', 'configurationDirectory': '/p/a'}))
        self.write_pool([{'slot': 'slot-c', 'email': 'a@example.test', 'configurationDirectory': '/p/a'},
                         {'slot': 'slot-b', 'email': 'b@example.test', 'configurationDirectory': '/p/b', 'drainingAt': 1}])
        code, checks = self.check()
        self.assertEqual(code, 1)
        self.assertEqual(checks['console_profiles']['detail']['pinned_seat'], ['pinned.json'])
        self.assertEqual(checks['pool']['detail']['usable'], ['slot-c'])
        self.assertFalse(checks['pool']['ok'])

    def test_codex_topic_and_shared_workspace_fail_unless_kept(self):
        self.write_config(extra='')
        with contextlib.closing(sqlite3.connect(self.db)) as c:
            c.execute('INSERT INTO sessions VALUES(4,100,9,"T",NULL,0,"/t/a","x","m",NULL,0,1,"r")')
            c.commit()
        code, checks = self.check()
        self.assertEqual(code, 1)
        self.assertEqual([t['topic'] for t in checks['topics_on_claude']['detail']['not_claude']], [9])
        self.assertEqual(checks['topic_folders']['detail']['without_folder'], [4])
        code, checks = self.check('--keep', '9')
        self.assertTrue(checks['topics_on_claude']['ok'])

    def test_old_schema_and_missing_journal_fail_their_check_without_stopping(self):
        with contextlib.closing(sqlite3.connect(self.db)) as c:
            c.execute('ALTER TABLE sessions RENAME COLUMN topic_folder TO old_folder')
            c.commit()
        code, checks = self.check()
        self.assertEqual(code, 1)
        self.assertEqual(checks['topics_on_claude']['detail'], {'error': 'OperationalError'})
        self.assertTrue(checks['pool']['ok'])
        self.db.unlink()
        code, checks = self.check()
        self.assertFalse(checks['topics_on_claude']['ok'])

    def test_disabled_telegram_and_unreadable_console_profile_fail(self):
        self.config.write_text(self.config.read_text().replace('external_polling = true', 'enabled = false'))
        (self.console / 'broken.json').write_text('{')
        code, checks = self.check('--only', 'teledaimon,console_profiles')
        self.assertEqual(set(checks), {'teledaimon', 'console_profiles'})
        self.assertFalse(checks['teledaimon']['ok'])
        self.assertEqual(checks['console_profiles']['detail']['unreadable'], ['broken.json'])

    def proxied(self):
        body = self.root / 'body-claude'
        body.mkdir(mode=0o700)
        run = self.root / 'run'
        run.mkdir(mode=0o700)
        sock = socket.socket(socket.AF_UNIX)
        sock.bind(str(run / 'claude.sock'))
        self.addCleanup(sock.close)
        os.chmod(run / 'claude.sock', 0o600)
        seat = {'socket': str(run / 'claude.sock'), 'subscriptionType': 'team'}
        self.profile.write_text(json.dumps({'binary': str(self.claude), 'cliVersion': '2.1.325',
                                            'seatProxy': seat, 'configurationDirectory': str(body)}))
        (self.console / 'topic-1.json').write_text(json.dumps({'binary': '/c', 'seatProxy': seat,
                                                               'configurationDirectory': str(body)}))
        return body

    def test_seat_proxied_body_is_isolated_and_names_no_account(self):
        body = self.proxied()
        code, checks = self.check()
        self.assertEqual(code, 0, {k: v for k, v in checks.items() if not v['ok']})
        self.assertTrue(checks['seat_isolation']['ok'])
        self.assertNotIn('pool', checks)
        (body / '.credentials.json').write_text('{}')
        (self.console / 'other.json').write_text(json.dumps({'binary': '/c', 'accountPoolFile': str(self.pool)}))
        code, checks = self.check()
        self.assertTrue(checks['seat_isolation']['detail']['credential_in_directory'])
        self.assertEqual(checks['console_profiles']['detail']['pinned_seat'], ['other.json'])

    def test_reference_drift_lists_differences_except_explicit_options(self):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            f.main(['--config', str(self.config), '--console-dir', str(self.console), '--gateway-bin', str(self.binary),
                    '--codex-home', str(self.root / 'none'), '--teledaimon-unit', 't'])
        reference = json.loads(out.getvalue())
        reference['fingerprint']['claude.model'] = 'sonnet'
        reference['fingerprint']['telegram.human_request_language'] = 'en'
        path = self.root / 'reference.json'
        path.write_text(json.dumps(reference))
        code, checks = self.check('--reference', str(path), '--option', 'telegram.human_request_language')
        self.assertEqual(code, 1)
        self.assertEqual(list(checks['reference_drift']['detail']['differs']), ['claude.model'])

    def test_only_refuses_unknown_names_and_fails_checks_that_did_not_run(self):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = f.main(['--config', str(self.config), '--only', 'poool'])
        self.assertEqual(code, 2)
        code, checks = self.check('--only', 'pool_logins')
        self.assertEqual(code, 1)
        self.assertEqual(checks['pool_logins']['detail'], {'not_run': True})
        self.profile.unlink()
        code, checks = self.check('--only', 'pool')
        self.assertEqual(code, 1)
        self.assertFalse(checks['pool']['ok'])

    def test_missing_provider_fallback_section_fails_because_released_gateways_default_it_on(self):
        self.config.write_text(self.config.read_text().replace('[interaction.provider_fallback]\nenabled = false\n', ''))
        code, checks = self.check()
        self.assertEqual(code, 1)
        self.assertFalse(checks['no_provider_fallback']['ok'])

    def test_seat_proxied_body_with_only_pool_reports_it_not_run(self):
        self.proxied()
        code, checks = self.check('--only', 'pool')
        self.assertEqual(code, 1)
        self.assertEqual(checks['pool']['detail'], {'not_run': True})

    def test_wrong_release_or_claude_version_fail(self):
        self.binary.write_bytes(b'other')
        self.claude.write_text('#!/bin/sh\necho "2.1.332 (Claude Code)"\n')
        code, checks = self.check()
        self.assertFalse(checks['gateway_release']['ok'])
        self.assertFalse(checks['owner_profile']['ok'])


if __name__ == '__main__':
    unittest.main()
