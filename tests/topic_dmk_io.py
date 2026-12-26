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
BEING, BETA, GAMMA = ('dm:being:v1:' + c * 43 for c in 'abc')
POOLS = [{'name': 'main', 'database': '/srv/fixture/library.db'}]


def run(*args):
    return subprocess.run([sys.executable, '-I', '-B', str(TOOL), *map(str, args)],
                          capture_output=True, text=True, timeout=20)


class TopicDmk(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = pathlib.Path(self.tmp.name)
        self.agy = self.private('agy-dmk.json', {'schema': 'dmk.deep-recall.binding/v1', 'being_ref': BEING,
                                                 'body_ref': 'antigravity:host:being', 'pools': POOLS,
                                                 'retrieval': 'hybrid'})
        self.labels = self.private('labels.json', {'schema': 'dm.labels.registry/v1',
                                                   'beings': {BEING: 'alpha', BETA: 'beta'},
                                                   'overrides': {}})
        self.curate_args = ('--script', '/rel/scripts/dmk_curate_mcp.py', '--labels', self.labels)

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
        self.assertEqual(issued, {'schema': 'dmk.deep-recall.binding/v1', 'being_ref': BEING,
                                  'body_ref': 'codex:host:being', 'pools': POOLS, 'retrieval': 'hybrid'})
        self.assertEqual(out.stat().st_mode & 0o777, 0o600)
        self.assertEqual(run('bind', '--from', self.agy, '--harness', 'codex', '--out', out).returncode, 0,
                         'issuing the same binding again changes nothing')
        r = run('bind', '--from', self.agy, '--harness', 'claude', '--out', out)
        self.assertNotEqual(r.returncode, 0)
        self.assertIn('not replaced', r.stderr)
        self.assertEqual(json.loads(out.read_text())['body_ref'], 'codex:host:being')

    def test_a_binding_is_taken_and_no_other_schema(self):
        for schema, taken in (('dmk.deep-recall.binding/v1', True), ('dmk.deep-recall.binding/v2', False)):
            source = self.private(f'{taken}.json', {**json.loads(self.agy.read_text()), 'schema': schema})
            out = self.root / f'out-{taken}.json'
            r = run('bind', '--from', source, '--harness', 'codex', '--out', out)
            self.assertEqual(r.returncode == 0, taken, r.stderr)
            self.assertEqual('needs DMK v4 or later' in r.stderr, not taken, r.stderr)
            if taken:
                self.assertEqual(json.loads(out.read_text())['schema'], schema)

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
               'args': ['DMK_DB_PATH=/srv/fixture/library.db', 'DMK_ENV_FILE=/srv/fixture/.env', '/venv/bin/python',
                        '/dmk/runtime/v3/scripts/dmk_mcp.py']}
        listing = self.private('mcp-servers.json', {'servers': [dmk, {'name': 'other', 'command': '/x'}]})
        r = run('curate', '--list', listing, *self.curate_args)
        self.assertNotEqual(r.returncode, 0, 'the reader must be selected for its harness first')
        self.assertIn('run select first', r.stderr)
        run('select', '--list', listing, '--harness', 'codex', '--binding', codex)
        r = run('curate', '--list', listing, *self.curate_args, '--backup', '.before')
        self.assertEqual(r.returncode, 0, r.stderr)
        servers = json.loads(listing.read_text())['servers']
        self.assertEqual([s['name'] for s in servers], ['dmk', 'dmk_curate', 'other'])
        writer = servers[1]
        self.assertEqual(writer['args'], ['DMK_DB_PATH=/srv/fixture/library.db', 'DMK_ENV_FILE=/srv/fixture/.env',
                                          '/venv/bin/python', '-B', '/rel/scripts/dmk_curate_mcp.py',
                                          '--memoryctl', '/dmk/runtime/v3/scripts/memoryctl.py',
                                          '--labels', str(self.labels)])
        self.assertEqual((writer['harnesses'], writer['custody']), (servers[0]['harnesses'], servers[0]['custody']))
        self.assertEqual(writer['custody']['body_ref'], 'codex:host:being')
        self.assertTrue((self.root / 'mcp-servers.json.before').exists())
        r = run('curate', '--list', listing, *self.curate_args)
        self.assertEqual(r.returncode, 0)
        self.assertIn('already', r.stdout)
        r = run('curate', '--list', listing, '--script', '/elsewhere/dmk_curate_mcp.py', '--labels', self.labels)
        self.assertNotEqual(r.returncode, 0, 'another writer is not replaced')

    def reader_list(self):
        dmk = {'name': 'dmk', 'command': '/usr/bin/env',
               'args': ['DMK_DB_PATH=/srv/fixture/library.db', '/venv/bin/python', '/dmk/runtime/v3/scripts/dmk_mcp.py']}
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
            r = run('curate', '--list', listing, *self.curate_args, *extra)
            self.assertNotEqual(r.returncode, 0)
            self.assertIn(reason, r.stderr)
            self.assertEqual(listing.read_text(), before, 'nothing is added')
        r = run('curate', '--list', listing, *self.curate_args, '--pool', 'main')
        self.assertEqual(r.returncode, 0, r.stderr)
        writer = json.loads(listing.read_text())['servers'][1]
        self.assertEqual(writer['args'][-4:], ['--pool', 'main', '--labels', str(self.labels)])

    def test_curate_needs_a_registry_that_names_the_binding_being(self):
        codex = self.root / 'codex-dmk.json'
        run('bind', '--from', self.agy, '--harness', 'codex', '--out', codex)
        listing = self.reader_list()
        run('select', '--list', listing, '--harness', 'codex', '--binding', codex)
        before = listing.read_text()
        nameless = self.private('nameless.json', {'schema': 'dm.labels.registry/v1', 'beings': {},
                                                  'overrides': {}})
        shared = self.private('shared-labels.json', json.loads(self.labels.read_text()), mode=0o666)
        for registry, reason in ((nameless, 'labels_being_name_missing'), (shared, 'not writable by others')):
            r = run('curate', '--list', listing, '--script', '/rel/scripts/dmk_curate_mcp.py', '--labels', registry)
            self.assertNotEqual(r.returncode, 0)
            self.assertIn(reason, r.stderr)
            self.assertEqual(listing.read_text(), before, 'nothing is added')
        r = run('curate', '--list', listing, '--script', '/rel/scripts/dmk_curate_mcp.py')
        self.assertNotEqual(r.returncode, 0, 'no command-line being name exists any more')
        self.assertEqual(listing.read_text(), before)

    def test_the_label_follows_the_binding_being_across_selects(self):
        """SabioAstra #1874 r2: `--being-name=alpha` (one token) carried Alpha's label into Beta's pool.
        There is no being name in the list now: the writer reads the being from its binding, and a
        select reads the writer's words with the writer's own parser."""
        codex = self.root / 'codex-dmk.json'
        run('bind', '--from', self.agy, '--harness', 'codex', '--out', codex)
        listing = self.reader_list()
        run('select', '--list', listing, '--harness', 'codex', '--binding', codex)
        self.assertEqual(run('curate', '--list', listing, *self.curate_args).returncode, 0)
        beta = self.private('beta.json', {'schema': 'dmk.deep-recall.binding/v1', 'being_ref': BETA,
                                          'body_ref': 'codex:host:beta', 'pools': POOLS})
        r = run('select', '--list', listing, '--harness', 'codex', '--binding', beta)
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn('labelled beta.codex@host', r.stdout)
        reader, writer = json.loads(listing.read_text())['servers']
        self.assertEqual(writer['custody'], reader['custody'])
        self.assertNotIn('alpha', json.dumps(writer))
        # A being the writer's registry does not name: refused, the list unchanged.
        gamma = self.private('gamma.json', {**json.loads(beta.read_text()), 'being_ref': GAMMA})
        before = listing.read_text()
        r = run('select', '--list', listing, '--harness', 'codex', '--binding', gamma)
        self.assertNotEqual(r.returncode, 0)
        self.assertIn('labels_being_name_missing', r.stderr)
        self.assertEqual(listing.read_text(), before)
        # Any old or extra option, in either spelling, is one the writer would refuse: so is the select.
        for words in (['--being-name', 'alpha'], ['--being-name=alpha'], ['--pool=main', '--pool=other'],
                      ['--binding=/x.json'], ['--labels']):
            listing.write_text(before.replace('"' + str(self.labels) + '"', json.dumps(str(self.labels)) + ', '
                                              + ', '.join(json.dumps(w) for w in words), 1))
            listing.chmod(0o600)
            changed = listing.read_text()
            r = run('select', '--list', listing, '--harness', 'codex', '--binding', beta)
            self.assertNotEqual(r.returncode, 0, words)
            self.assertEqual(listing.read_text(), changed, words)

    def test_select_after_curate_moves_the_writer_with_the_reader_or_changes_nothing(self):
        codex, claude = self.root / 'codex-dmk.json', self.root / 'claude-dmk.json'
        run('bind', '--from', self.agy, '--harness', 'codex', '--out', codex)
        run('bind', '--from', self.agy, '--harness', 'claude', '--out', claude)
        listing = self.reader_list()
        run('select', '--list', listing, '--harness', 'codex', '--binding', codex)
        self.assertEqual(run('curate', '--list', listing, *self.curate_args).returncode, 0)
        r = run('select', '--list', listing, '--harness', 'claude', '--binding', claude)
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn('dmk_curate writes as it, labelled alpha.claude@host', r.stdout)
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
