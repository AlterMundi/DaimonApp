#!/usr/bin/env python3
"""Tests of the forward-port gate (scripts/core_forward_port.py) on throwaway repositories."""
import pathlib
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import core_forward_port as gate  # noqa: E402

HEADER = '# Ledger doc\n\n## Ledger\n\n| Commit | PR | Change | Status | Reason | Core PR / issue |\n|---|---|---|---|---|---|\n'
ROW = '| `abc1234` | #10 | Old change | covered | The core already does this by design. | |\n'


class Gate(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = pathlib.Path(self.tmp.name)
        self.git('init', '-q', '-b', 'master')
        self.git('config', 'user.email', 't@example.invalid')
        self.git('config', 'user.name', 't')
        self.write('docs/core-forward-port.md', HEADER + ROW)
        self.write('src/app.rs', 'fn main() {}\n')
        self.base = self.commit('base')
        self.saved = gate.ROOT
        gate.ROOT = self.root

    def tearDown(self):
        gate.ROOT = self.saved
        self.tmp.cleanup()

    def git(self, *args):
        return subprocess.run(['git', '-C', str(self.root), *args], check=True, text=True,
                              capture_output=True).stdout.strip()

    def write(self, path, text):
        p = self.root / path
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text)

    def commit(self, message):
        self.git('add', '-A')
        self.git('commit', '-q', '-m', message)
        return self.git('rev-parse', 'HEAD')

    def run_gate(self, labels=()):
        return gate.gate(self.base, self.commit('change'), set(labels))

    def test_a_change_outside_the_old_engine_passes(self):
        self.write('crates/daimon-core/src/lib.rs', '//! core\n')
        self.write('adapters/kit/src/lib.rs', '//! kit\n')
        self.write('modules/attention/src/lib.rs', '//! attention\n')
        self.write('docs/other.md', 'x\n')
        ok, message = self.run_gate()
        self.assertTrue(ok, message)

    def test_an_old_engine_change_without_a_row_fails(self):
        self.write('src/app.rs', 'fn main() { changed() }\n')
        ok, message = self.run_gate()
        self.assertFalse(ok)
        self.assertIn('src/app.rs', message)
        self.assertIn('no-core-forward-port', message)

    def test_old_engine_paths(self):
        for path in ('src/x.rs', 'adapters/claude/console-worker.py', 'adapters/acp/frames.mjs',
                     'adapters/session-goal.mjs', 'modules/other/src/lib.rs', 'identity/conversation-style.md',
                     'templates/brief.txt', 'telecodex.toml.example', 'build.rs'):
            self.assertTrue(gate.is_old_engine(path), path)
        for path in ('crates/daimon-core/src/lib.rs', 'adapters/claude-contract/src/console.rs',
                     'adapters/kit/src/child.rs', 'adapters/reference/src/main.rs', 'modules/attention/src/lib.rs',
                     'docs/core-forward-port.md', 'scripts/m5/telegram_relay.py', 'tests/attention_io.py', 'Cargo.lock'):
            self.assertFalse(gate.is_old_engine(path), path)

    def test_an_added_row_passes(self):
        self.write('adapters/acp/frames.mjs', '// changed\n')
        self.write('docs/core-forward-port.md', HEADER + ROW +
                   '| `def5678` | #11 | ACP frames | issue | Large: needs the media ingress. | #99 |\n')
        ok, message = self.run_gate()
        self.assertTrue(ok, message)

    def test_an_updated_row_passes(self):
        self.write('src/app.rs', 'fn main() { changed() }\n')
        self.write('docs/core-forward-port.md', HEADER + ROW.replace('| covered |', '| n/a |'))
        ok, message = self.run_gate()
        self.assertTrue(ok, message)

    def test_the_label_passes(self):
        self.write('src/app.rs', 'fn main() { changed() }\n')
        ok, message = self.run_gate(labels=['no-core-forward-port'])
        self.assertTrue(ok, message)
        self.write('src/app.rs', 'fn main() { again() }\n')
        ok, _ = self.run_gate(labels=['bug'])
        self.assertFalse(ok)

    def test_malformed_rows_fail_even_with_the_label(self):
        bad = {
            'ported without its core PR': '| `def5678` | #11 | Change | ported | Done. | |\n',
            'issue without its issue': '| `def5678` | #11 | Change | issue | Large. | soon |\n',
            'n/a without a reason': '| `def5678` | #11 | Change | n/a | | |\n',
            'unknown status': '| `def5678` | #11 | Change | later | Some reason here. | |\n',
            'no PR': '| `def5678` | none | Change | covered | Some reason here. | |\n',
            'missing cells': '| `def5678` | #11 | Change | covered |\n',
        }
        for label, row in bad.items():
            with self.subTest(label):
                self.write('src/app.rs', f'// {label}\n')
                self.write('docs/core-forward-port.md', HEADER + ROW + row)
                ok, message = self.run_gate(labels=['no-core-forward-port'])
                self.assertFalse(ok, label)
                self.assertIn('malformed', message)
                self.base = self.git('rev-parse', 'HEAD')
                self.write('docs/core-forward-port.md', HEADER + ROW)
                self.base = self.commit('restore')

    def test_a_ported_row_with_a_link_passes(self):
        self.write('src/app.rs', 'fn main() { changed() }\n')
        self.write('docs/core-forward-port.md', HEADER + ROW +
                   '| `def5678` | #11 | Change | ported | Same rule in the core. | https://github.com/o/r/pull/12 |\n')
        ok, message = self.run_gate()
        self.assertTrue(ok, message)

    def test_the_repository_ledger_is_well_formed(self):
        gate.ROOT = self.saved
        self.assertEqual(gate.ledger_problems((self.saved / gate.LEDGER).read_text()), [])


if __name__ == '__main__':
    unittest.main()
