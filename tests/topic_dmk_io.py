#!/usr/bin/env python3
"""DMK for a new-core topic (scripts/core/topic_dmk.py): a harness's body
binding is issued from the being's existing one, never over another, and a
topic's DMK server reads only as the body of the harness that serves it. The
curation server writes one named pool and moves with its reader, or nothing
changes."""
import json
import pathlib
import subprocess
import sys
import tempfile
import unittest

TOOL = pathlib.Path(__file__).resolve().parents[1] / 'scripts' / 'core' / 'topic_dmk.py'
BEING = 'dm:being:v1:fixture'
POOLS = [{'name': 'main', 'database': '/srv/fixture/library.db'}]


def run(*args):
    return subprocess.run([sys.executable, '-I', '-B', str(TOOL), *map(str, args)],
                          capture_output=True, text=True, timeout=20)


class TopicDmk(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = pathlib.Path(self.tmp.name)
        self.agy = self.private('agy-dmk.json', {'schema': 'hmk.deep-recall.binding/v1', 'being_ref': BEING,
                                                 'body_ref': 'antigravity:host:being', 'pools': POOLS,
                                                 'retrieval': 'hybrid'})

    def tearDown(self):
        self.tmp.cleanup()

    def private(self, name, value, mode=0o600):
        path = self.root / name
        path.write_text(json.dumps(value))
        path.chmod(mode)
        return path

    def test_bind_issues_the_harness_body_of_the_same_being(self):
        out = self.root / 'codex-dmk.json'
        r = run('bind', '--from', self.agy, '--harness', 'codex', '--out', out)
        self.assertEqual(r.returncode, 0, r.stderr)
        issued = json.loads(out.read_text())
        self.assertEqual(issued, {'schema': 'hmk.deep-recall.binding/v1', 'being_ref': BEING,
                                  'body_ref': 'codex:host:being', 'pools': POOLS, 'retrieval': 'hybrid'})
        self.assertEqual(out.stat().st_mode & 0o777, 0o600)
        self.assertEqual(run('bind', '--from', self.agy, '--harness', 'codex', '--out', out).returncode, 0,
                         'issuing the same binding again changes nothing')
        r = run('bind', '--from', self.agy, '--harness', 'claude', '--out', out)
        self.assertNotEqual(r.returncode, 0)
        self.assertIn('not replaced', r.stderr)
        self.assertEqual(json.loads(out.read_text())['body_ref'], 'codex:host:being')

    def test_bind_refuses_what_is_not_a_private_binding_of_a_harness_body(self):
        shared = self.private('shared.json', json.loads(self.agy.read_text()), mode=0o644)
        other = self.private('other.json', {**json.loads(self.agy.read_text()), 'body_ref': 'cluster:host:being'})
        for source, reason in ((shared, 'not a private file'), (other, 'does not start with a harness')):
            r = run('bind', '--from', source, '--harness', 'codex', '--out', self.root / 'x.json')
            self.assertNotEqual(r.returncode, 0)
            self.assertIn(reason, r.stderr)
            self.assertFalse((self.root / 'x.json').exists())

    def test_select_points_the_copied_entry_at_its_own_harness(self):
        codex = self.root / 'codex-dmk.json'
        run('bind', '--from', self.agy, '--harness', 'codex', '--out', codex)
        # The entry as it was copied from an Antigravity topic.
        dmk = {'name': 'dmk', 'command': '/usr/bin/env', 'args': ['/x/dmk_mcp.py'], 'harnesses': ['antigravity'],
               'custody': {'kind': 'dmk_recall', 'binding': str(self.agy), 'being_ref': BEING,
                           'body_ref': 'antigravity:host:being'}}
        drive = {'name': 'daimon_drive', 'command': '/usr/bin/env', 'harnesses': ['codex']}
        listing = self.private('mcp-servers.json', {'servers': [drive, dmk]})
        r = run('select', '--list', listing, '--harness', 'codex', '--binding', codex, '--backup', '.before')
        self.assertEqual(r.returncode, 0, r.stderr)
        got = json.loads(listing.read_text())['servers']
        self.assertEqual(got[0], drive)
        self.assertEqual(got[1]['harnesses'], ['codex'])
        self.assertEqual(got[1]['custody'], {'kind': 'dmk_recall', 'binding': str(codex), 'being_ref': BEING,
                                             'body_ref': 'codex:host:being'})
        self.assertEqual(got[1]['args'], ['/x/dmk_mcp.py'])
        self.assertEqual(listing.stat().st_mode & 0o777, 0o600)
        before = self.root / 'mcp-servers.json.before'
        self.assertEqual(json.loads(before.read_text())['servers'][1], dmk)
        self.assertEqual(before.stat().st_mode & 0o777, 0o600)
        r = run('select', '--list', listing, '--harness', 'codex', '--binding', codex, '--backup', '.before')
        self.assertEqual(r.returncode, 0, 'already selected: nothing to back up or change')
        self.assertIn('already', r.stdout)

    def test_curate_adds_the_writer_beside_the_selected_reader(self):
        codex = self.root / 'codex-dmk.json'
        run('bind', '--from', self.agy, '--harness', 'codex', '--out', codex)
        dmk = {'name': 'dmk', 'command': '/usr/bin/env',
               'args': ['HMK_DB_PATH=/srv/fixture/library.db', 'HMK_ENV_FILE=/srv/fixture/.env', '/venv/bin/python',
                        '/dmk/runtime/v3/scripts/dmk_mcp.py']}
        listing = self.private('mcp-servers.json', {'servers': [dmk, {'name': 'other', 'command': '/x'}]})
        r = run('curate', '--list', listing, '--script', '/rel/scripts/dmk_curate_mcp.py')
        self.assertNotEqual(r.returncode, 0, 'the reader must be selected for its harness first')
        self.assertIn('run select first', r.stderr)
        run('select', '--list', listing, '--harness', 'codex', '--binding', codex)
        r = run('curate', '--list', listing, '--script', '/rel/scripts/dmk_curate_mcp.py', '--backup', '.before')
        self.assertEqual(r.returncode, 0, r.stderr)
        servers = json.loads(listing.read_text())['servers']
        self.assertEqual([s['name'] for s in servers], ['dmk', 'dmk_curate', 'other'])
        writer = servers[1]
        self.assertEqual(writer['args'], ['HMK_DB_PATH=/srv/fixture/library.db', 'HMK_ENV_FILE=/srv/fixture/.env',
                                          '/venv/bin/python', '-B', '/rel/scripts/dmk_curate_mcp.py',
                                          '--memoryctl', '/dmk/runtime/v3/scripts/memoryctl.py'])
        self.assertEqual((writer['harnesses'], writer['custody']), (servers[0]['harnesses'], servers[0]['custody']))
        self.assertEqual(writer['custody']['body_ref'], 'codex:host:being')
        self.assertTrue((self.root / 'mcp-servers.json.before').exists())
        r = run('curate', '--list', listing, '--script', '/rel/scripts/dmk_curate_mcp.py')
        self.assertEqual(r.returncode, 0)
        self.assertIn('already', r.stdout)
        r = run('curate', '--list', listing, '--script', '/elsewhere/dmk_curate_mcp.py')
        self.assertNotEqual(r.returncode, 0, 'another writer is not replaced')

    def reader_list(self):
        dmk = {'name': 'dmk', 'command': '/usr/bin/env',
               'args': ['HMK_DB_PATH=/srv/fixture/library.db', '/venv/bin/python', '/dmk/runtime/v3/scripts/dmk_mcp.py']}
        return self.private('mcp-servers.json', {'servers': [dmk]})

    def test_curate_of_a_binding_with_several_pools_names_the_pool(self):
        two = POOLS + [{'name': 'shared', 'database': '/srv/fixture/shared.db'}]
        source = self.private('two.json', {**json.loads(self.agy.read_text()), 'pools': two})
        codex = self.root / 'codex-dmk.json'
        run('bind', '--from', source, '--harness', 'codex', '--out', codex)
        listing = self.reader_list()
        self.assertEqual(run('select', '--list', listing, '--harness', 'codex', '--binding', codex).returncode, 0)
        before = listing.read_text()
        for extra, reason in (((), '2 pools'), (('--pool', 'absent'), "no single pool named 'absent'")):
            r = run('curate', '--list', listing, '--script', '/rel/scripts/dmk_curate_mcp.py', *extra)
            self.assertNotEqual(r.returncode, 0)
            self.assertIn(reason, r.stderr)
            self.assertEqual(listing.read_text(), before, 'nothing is added')
        r = run('curate', '--list', listing, '--script', '/rel/scripts/dmk_curate_mcp.py', '--pool', 'main')
        self.assertEqual(r.returncode, 0, r.stderr)
        writer = json.loads(listing.read_text())['servers'][1]
        self.assertEqual(writer['args'][-2:], ['--pool', 'main'])

    def test_curate_with_a_being_name_stamps_the_body_label(self):
        codex = self.root / 'codex-dmk.json'
        run('bind', '--from', self.agy, '--harness', 'codex', '--out', codex)
        listing = self.reader_list()
        run('select', '--list', listing, '--harness', 'codex', '--binding', codex)
        before = listing.read_text()
        r = run('curate', '--list', listing, '--script', '/rel/scripts/dmk_curate_mcp.py', '--being-name', 'Comp AII')
        self.assertNotEqual(r.returncode, 0)
        self.assertIn('--being-name', r.stderr)
        self.assertEqual(listing.read_text(), before, 'nothing is added')
        r = run('curate', '--list', listing, '--script', '/rel/scripts/dmk_curate_mcp.py', '--being-name', 'compaii')
        self.assertEqual(r.returncode, 0, r.stderr)
        writer = json.loads(listing.read_text())['servers'][1]
        self.assertEqual(writer['args'][-2:], ['--being-name', 'compaii'])
        self.assertNotIn('--binding', writer['args'], 'custody still gives the binding')

    def test_a_labelled_writer_never_carries_its_being_name_to_another_being(self):
        """SabioAstra on #1874: select Beta after Alpha kept --being-name alpha in Beta's pool."""
        codex, claude = self.root / 'codex-dmk.json', self.root / 'claude-dmk.json'
        run('bind', '--from', self.agy, '--harness', 'codex', '--out', codex)
        run('bind', '--from', self.agy, '--harness', 'claude', '--out', claude)
        listing = self.reader_list()
        run('select', '--list', listing, '--harness', 'codex', '--binding', codex)
        self.assertEqual(run('curate', '--list', listing, '--script', '/rel/scripts/dmk_curate_mcp.py',
                             '--being-name', 'alpha').returncode, 0)
        # The same being on another harness keeps its name.
        r = run('select', '--list', listing, '--harness', 'claude', '--binding', claude)
        self.assertEqual(r.returncode, 0, r.stderr)
        writer = json.loads(listing.read_text())['servers'][1]
        self.assertEqual((writer['args'][-1], writer['custody']['body_ref']), ('alpha', 'claude:host:being'))
        # Another being: refused, the list unchanged.
        beta = self.private('beta.json', {'schema': 'hmk.deep-recall.binding/v1', 'being_ref': 'dm:being:v1:beta',
                                          'body_ref': 'codex:host:beta', 'pools': POOLS})
        before = listing.read_text()
        r = run('select', '--list', listing, '--harness', 'codex', '--binding', beta)
        self.assertNotEqual(r.returncode, 0)
        self.assertIn('another being', r.stderr)
        self.assertEqual(listing.read_text(), before)
        for bad in ('Beta', 'beta\n'):
            r = run('select', '--list', listing, '--harness', 'codex', '--binding', beta, '--being-name', bad)
            self.assertNotEqual(r.returncode, 0)
            self.assertEqual(listing.read_text(), before)
        # An explicit remap in the same call relabels the writer with the move.
        r = run('select', '--list', listing, '--harness', 'codex', '--binding', beta, '--being-name', 'beta')
        self.assertEqual(r.returncode, 0, r.stderr)
        reader, writer = json.loads(listing.read_text())['servers']
        self.assertEqual(writer['args'][-2:], ['--being-name', 'beta'])
        self.assertEqual(writer['custody'], reader['custody'])
        self.assertEqual(writer['custody']['being_ref'], 'dm:being:v1:beta')

    def test_select_after_curate_moves_the_writer_with_the_reader_or_changes_nothing(self):
        codex, claude = self.root / 'codex-dmk.json', self.root / 'claude-dmk.json'
        run('bind', '--from', self.agy, '--harness', 'codex', '--out', codex)
        run('bind', '--from', self.agy, '--harness', 'claude', '--out', claude)
        listing = self.reader_list()
        run('select', '--list', listing, '--harness', 'codex', '--binding', codex)
        self.assertEqual(run('curate', '--list', listing, '--script', '/rel/scripts/dmk_curate_mcp.py').returncode, 0)
        r = run('select', '--list', listing, '--harness', 'claude', '--binding', claude)
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn('dmk_curate writes as it', r.stdout)
        reader, writer = json.loads(listing.read_text())['servers']
        self.assertEqual(reader['custody']['body_ref'], 'claude:host:being')
        self.assertEqual((writer['harnesses'], writer['custody']), (['claude'], reader['custody']))
        # A binding with several pools leaves a writer without --pool with no
        # pool to write: refused before the reader changes.
        two = self.private('two.json', {**json.loads(self.agy.read_text()), 'body_ref': 'codex:host:being',
                                        'pools': POOLS + [{'name': 'shared', 'database': '/srv/fixture/s.db'}]})
        before = listing.read_text()
        r = run('select', '--list', listing, '--harness', 'codex', '--binding', two)
        self.assertNotEqual(r.returncode, 0)
        self.assertIn('2 pools', r.stderr)
        self.assertEqual(listing.read_text(), before)

    def test_select_refuses_another_harness_body(self):
        dmk = {'name': 'dmk', 'command': '/usr/bin/env'}
        listing = self.private('mcp-servers.json', {'servers': [dmk]})
        r = run('select', '--list', listing, '--harness', 'codex', '--binding', self.agy)
        self.assertNotEqual(r.returncode, 0)
        self.assertIn('not one of codex', r.stderr)
        self.assertEqual(json.loads(listing.read_text()), {'servers': [dmk]})
        r = run('select', '--list', listing, '--harness', 'antigravity', '--binding', self.agy, '--name', 'absent')
        self.assertNotEqual(r.returncode, 0)
        self.assertIn('add its command first', r.stderr)


if __name__ == '__main__':
    unittest.main()
