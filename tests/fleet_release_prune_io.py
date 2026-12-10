"""Synthetic body for scripts/fleet_release_prune.py: temporary roots, fake /proc and unit directories."""
import contextlib
import io
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'scripts'))
import fleet_release_prune as f

LIVE, ROLLBACK = 'gateway-2026.12.10.12', 'gateway-2026.12.10.11'
TAGS = ['gateway-2026.12.10.1', 'gateway-2026.12.10.4', 'gateway-2026.12.10.5', 'gateway-2026.12.10.7',
        'gateway-2026.12.10.8', 'gateway-2026.12.10.9', ROLLBACK, LIVE]


class Cases(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        root = self.root = Path(temp.name)
        self.gw = root / 'opt/releases'
        self.conv = root / 'var/app'
        for tag in TAGS:
            (self.gw / tag / 'scripts').mkdir(parents=True)
            (self.gw / tag / 'daimon-gateway').write_bytes(b'x' * 5000)
            (self.gw / tag / 'release.json').write_text(json.dumps({'tag': tag}))
            os.symlink('daimon-gateway', self.gw / tag / 'teledaimon')
            (self.conv / (tag + '-conversation') / 'dashboard').mkdir(parents=True)
            (self.conv / (tag + '-conversation') / 'dashboard/app.py').write_text('app')
        (self.conv / 'state').mkdir()             # not a release: never touched
        (self.gw / 'notes').mkdir()
        os.symlink(self.gw / LIVE, self.gw / 'current')
        # gateway.toml names the live release; an older phase backup names 10.1.
        self.etc = root / 'etc/gateway'
        self.etc.mkdir(parents=True)
        self.config = self.etc / 'gateway.toml'
        self.config.write_text(f'binary = "{self.gw}/{LIVE}/daimon-gateway"\n')
        (self.etc / 'gateway.toml.phase3').write_text(f'binary = "{self.gw}/gateway-2026.12.10.1/daimon-gateway"\n')
        (self.etc / 'other.toml').write_text(f'binary = "{self.gw}/gateway-2026.12.10.4/daimon-gateway"\n')
        # A disabled *.previous unit copy names 10.5.
        self.units = root / 'units'
        (self.units / 'gateway.service.d').mkdir(parents=True)
        (self.units / 'gateway.service').write_text(f'[Service]\nExecStart={self.gw}/{LIVE}/daimon-gateway\n')
        (self.units / 'gateway.service.previous').write_text(f'[Service]\nExecStart={self.gw}/gateway-2026.12.10.5/x\n')
        (self.units / 'gateway.service.d/10-env.conf').write_text(f'[Service]\nEnvironmentFile={root}/env/gw.env\n')
        (root / 'env').mkdir()
        (root / 'env/gw.env').write_text('PATH=/usr/bin\n')
        # Processes: a console forwarder runs from 10.8; a bridge's JSON config names 10.9's app.
        self.proc = root / 'proc'
        self.process(100, exe=f'{self.gw}/gateway-2026.12.10.8/daimon-gateway', argv=['console-forwarder'])
        bridge = root / 'bridge.json'
        bridge.write_text(json.dumps({'provider_source': f'{self.conv}/gateway-2026.12.10.9-conversation/dashboard'}))
        self.process(101, exe='/usr/bin/python3', argv=['python3', 'bridge.py', f'--config={bridge}'])
        (self.proc / '102').mkdir(parents=True)     # ended while scanned: nothing readable
        (self.proc / 'self').mkdir()
        self.report = root / 'fbc.json'
        self.write_report(LIVE)

    def process(self, pid, exe, argv, environ=(), maps='', mountinfo='', fds=()):
        entry = self.proc / str(pid)
        (entry / 'fd').mkdir(parents=True)
        os.symlink(exe, entry / 'exe')
        os.symlink(str(self.root), entry / 'cwd')
        os.symlink('/', entry / 'root')
        (entry / 'cmdline').write_bytes(b'\0'.join(a.encode() for a in argv) + b'\0')
        (entry / 'environ').write_bytes(b'\0'.join(e.encode() for e in environ))
        (entry / 'maps').write_text(maps)
        (entry / 'mountinfo').write_text(mountinfo)
        for n, target in enumerate(fds):
            os.symlink(target, entry / 'fd' / str(n))
        return entry

    def write_report(self, tag, running=True):
        checks = [{'check': 'gateway_release', 'ok': True, 'level': 'fail',
                   'detail': {'tag': tag, 'expected': tag, 'sha256_matches': True}}]
        if running:
            checks.append({'check': 'running_gateway', 'ok': True, 'level': 'fail', 'detail': {}})
        self.report.write_text(json.dumps({'schema': f.CHECK_SCHEMA, 'ok': True, 'checks': checks}))

    def run_prune(self, *extra):
        argv = ['--live', LIVE, '--rollback', ROLLBACK, '--fleet-check', str(self.report),
                '--config', str(self.config), '--unit-dir', str(self.units), '--gateway-root', str(self.gw),
                '--conversation-root', str(self.conv), '--proc', str(self.proc), *extra]
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = f.main(argv)
        lines = [json.loads(line) for line in out.getvalue().splitlines()]
        return code, lines[-1], lines[:-1]

    def present(self):
        return sorted(p.name for p in self.gw.iterdir()), sorted(p.name for p in self.conv.iterdir())

    def test_keeps_live_rollback_and_every_referenced_release(self):
        code, summary, events = self.run_prune()
        self.assertEqual(code, 0, summary)
        gone = {'gateway-2026.12.10.4', 'gateway-2026.12.10.7'}
        self.assertEqual(set(summary['kept']), set(TAGS) - gone)
        self.assertEqual(summary['kept'][LIVE], 'live')
        self.assertEqual(summary['kept'][ROLLBACK], 'rollback')
        self.assertIn('process 100', summary['kept']['gateway-2026.12.10.8'])
        self.assertIn('process 101', summary['kept']['gateway-2026.12.10.9'])
        self.assertIn('gateway.toml.phase3', summary['kept']['gateway-2026.12.10.1'])
        self.assertIn('gateway.service.previous', summary['kept']['gateway-2026.12.10.5'])
        gw, conv = self.present()
        for tag in gone:
            self.assertNotIn(tag, gw)
            self.assertNotIn(tag + '-conversation', conv)
        for tag in set(TAGS) - gone:
            self.assertIn(tag, gw)
            self.assertIn(tag + '-conversation', conv)
        self.assertIn('state', conv)
        self.assertIn('notes', gw)
        removed = [e for e in events if e.get('event') == 'removed']
        self.assertEqual(len(removed), 4)
        self.assertTrue(all(e['bytes'] > 0 for e in removed))
        self.assertEqual(summary['bytes'], sum(e['bytes'] for e in removed))

    def test_dry_run_removes_nothing(self):
        before = self.present()
        code, summary, events = self.run_prune('--dry-run')
        self.assertEqual(code, 0)
        self.assertTrue(summary['dry_run'])
        self.assertEqual({e['tag'] for e in events if e['event'] == 'planned'},
                         {'gateway-2026.12.10.4', 'gateway-2026.12.10.7'})
        self.assertEqual(self.present(), before)

    def test_cap_removes_oldest_first_and_defers_the_rest(self):
        code, summary, _ = self.run_prune('--max-remove', '1')
        self.assertEqual(code, 0)
        self.assertEqual({r['tag'] for r in summary['removed']}, {'gateway-2026.12.10.4'})
        self.assertEqual(summary['deferred'], ['gateway-2026.12.10.7'])
        self.assertIn('gateway-2026.12.10.7', self.present()[0])

    def test_environment_maps_fds_and_mountinfo_keep_a_release(self):
        self.process(110, exe='/usr/bin/x', argv=['x'], environ=[f'PATH={self.gw}/gateway-2026.12.10.4/bin:/usr/bin'])
        self.process(111, exe='/usr/bin/x', argv=['x'],
                     maps=f'7f00-7f01 r-xp 0 08:01 1 {self.conv}/gateway-2026.12.10.7-conversation/lib.so\n')
        code, summary, _ = self.run_prune('--dry-run')
        self.assertEqual(summary['removed'], [])
        self.assertIn('process 110', summary['kept']['gateway-2026.12.10.4'])
        self.assertIn('process 111', summary['kept']['gateway-2026.12.10.7'])
        (self.proc / '110').rename(self.root / 'gone110')
        (self.proc / '111').rename(self.root / 'gone111')
        self.process(112, exe='/usr/bin/x', argv=['x'], fds=[f'{self.gw}/gateway-2026.12.10.4/log'],
                     mountinfo=f'40 30 0:5 {self.gw}/gateway-2026.12.10.7 /srv rw - ext4 /dev/x rw\n')
        code, summary, _ = self.run_prune('--dry-run')
        self.assertIn('process 112', summary['kept']['gateway-2026.12.10.4'])
        self.assertIn('process 112', summary['kept']['gateway-2026.12.10.7'])

    def test_a_symlink_alias_keeps_its_target(self):
        os.symlink(self.conv / 'gateway-2026.12.10.7-conversation', self.conv / 'previous')
        code, summary, _ = self.run_prune('--dry-run')
        self.assertIn('symlink', summary['kept']['gateway-2026.12.10.7'])

    def test_never_follows_a_symlink_named_like_a_release(self):
        outside = self.root / 'outside'
        outside.mkdir()
        (outside / 'keep').write_text('k')
        os.symlink(outside, self.gw / 'gateway-2026.12.10.2')
        code, summary, _ = self.run_prune()
        self.assertEqual(code, 0)
        self.assertTrue((outside / 'keep').exists())
        self.assertTrue((self.gw / 'gateway-2026.12.10.2').is_symlink())
        self.assertNotIn('gateway-2026.12.10.2', [r['tag'] for r in summary['removed']])

    def test_a_tree_on_another_filesystem_is_skipped(self):
        path = self.gw / 'gateway-2026.12.10.4'
        device = os.lstat(path).st_dev
        self.assertIsNone(f.measure(path, device + 1))
        real = f.measure
        with mock.patch.object(f, 'measure', lambda p, d: None if p.name.startswith('gateway-2026.12.10.4') else real(p, d)):
            code, summary, _ = self.run_prune()
        self.assertEqual(code, 0)
        self.assertEqual(len(summary['skipped']), 2)
        self.assertIn('gateway-2026.12.10.4', self.present()[0])
        self.assertNotIn('gateway-2026.12.10.7', self.present()[0])

    def assert_refused(self, code, summary, expected_code):
        self.assertEqual(code, expected_code, summary)
        self.assertFalse(summary['ok'])
        self.assertEqual(summary['removed'], [])
        self.assertEqual(len(self.present()[0]), len(TAGS) + 2)
        self.assertEqual(len(self.present()[1]), len(TAGS) + 1)

    def test_an_unreadable_process_source_fails_closed(self):
        entry = self.process(120, exe='/usr/bin/x', argv=['x'])
        (entry / 'environ').unlink()
        (entry / 'environ').mkdir()                 # read fails while the process still exists
        code, summary, _ = self.run_prune()
        self.assert_refused(code, summary, 3)
        self.assertIn('process 120', summary['refused'])

    def test_an_oversized_unit_file_fails_closed(self):
        (self.units / 'big.service').write_bytes(b'#' * (f.SCAN_FILE_MAX + 1))
        code, summary, _ = self.run_prune()
        self.assert_refused(code, summary, 3)

    def test_an_exhausted_file_budget_fails_closed(self):
        with mock.patch.object(f, 'SCAN_FILES_BUDGET', 2):
            code, summary, _ = self.run_prune()
        self.assert_refused(code, summary, 3)
        self.assertIn('budget', summary['refused'])

    def test_a_missing_proc_root_fails_closed(self):
        code, summary, _ = self.run_prune('--proc', str(self.root / 'no-proc'))
        self.assert_refused(code, summary, 3)

    def test_a_missing_config_fails_closed(self):
        self.config.unlink()
        code, summary, _ = self.run_prune()
        self.assert_refused(code, summary, 3)

    def test_an_unverified_roll_is_refused(self):
        self.write_report('gateway-2026.12.10.11')
        self.assert_refused(*self.run_prune()[:2], 2)
        self.write_report(LIVE, running=False)
        self.assert_refused(*self.run_prune()[:2], 2)
        self.report.write_text('{}')
        self.assert_refused(*self.run_prune()[:2], 2)

    def test_a_missing_live_or_rollback_is_refused(self):
        import shutil
        shutil.rmtree(self.gw / ROLLBACK)
        code, summary, _ = self.run_prune()
        self.assertEqual(code, 2)
        self.assertEqual(summary['removed'], [])
        self.assertIn('rollback', summary['refused'])

    def test_malformed_tags_are_refused(self):
        argv_code = None
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            argv_code = f.main(['--live', 'current', '--rollback', ROLLBACK, '--fleet-check', str(self.report),
                                '--config', str(self.config)])
        self.assertEqual(argv_code, 2)


if __name__ == '__main__':
    unittest.main()
