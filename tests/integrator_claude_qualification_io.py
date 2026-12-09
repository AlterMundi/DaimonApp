"""Run the integrating-conversation Claude qualification on its disposable fixture."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / 'scripts' / 'integrator_claude_qualification.py'


class Qualification(unittest.TestCase):
    def test_exercised_duties_and_recorded_gaps(self):
        with tempfile.TemporaryDirectory() as temp:
            fixture = Path(temp) / 'fixture'
            run = subprocess.run([sys.executable, '-B', str(SCRIPT), '--keep', str(fixture)],
                                 capture_output=True, text=True, timeout=120)
            self.assertEqual(run.returncode, 0, run.stderr)
            result = json.loads(run.stdout)
            self.assertEqual(result['unexpected'], [])
            status = {d['duty']: (d['status'], d['exercised']) for d in result['duties']}
            for duty in ('matrix_tools_mcp_skills', 'standing_identity', 'goal_state_preservation',
                         'account_pool_assignment', 'console_attachment_references', 'quiescence_before_move'):
                self.assertEqual(status[duty], ('ok', True), duty)
            self.assertEqual(status['continuity_seed_long_history'], ('gap', True))
            seed = next(d for d in result['duties'] if d['duty'] == 'continuity_seed_long_history')['evidence']
            self.assertLessEqual(seed['seed_bytes'], seed['bound'])
            self.assertTrue(seed['ok_with_observer_card'] and seed['placed_before_original'])
            for duty in ('entry_routing', 'fresh_binding_anchor', 'mailbox_intake', 'mandatory_echo',
                         'heartbeat_attention', 'controller', 'returns_to_general', 'tribu_originals',
                         'voice_and_files', 'steer_interrupt'):
                self.assertEqual(status[duty], ('implemented', False), duty)
            for duty in ('goal_controls',):
                self.assertEqual(status[duty], ('gap', False), duty)
            self.assertEqual(status['observer_card_for_entry'], ('not_required', False))
            tests = {d['duty']: d['evidence']['tests'] for d in result['duties'] if d['duty'] in status
                     and isinstance(d['evidence'], dict) and 'tests' in d['evidence']}
            self.assertTrue(all(tests[d] for d in ('entry_routing', 'returns_to_general', 'mandatory_echo',
                                                   'heartbeat_attention', 'mailbox_intake', 'steer_interrupt')))
            self.assertIn('switching_the_general_back_to_codex_keeps_heartbeat_on_codex',
                          tests['heartbeat_attention'])
            self.assertFalse(result['ready'])
            # Everything it wrote stays in the fixture.
            self.assertTrue((fixture / 'long-history' / 'console-state' / 'mcp.json').is_file())


class FixtureNames(unittest.TestCase):
    def test_every_named_fixture_has_its_exact_libtest_path(self):
        sys.path.insert(0, str(SCRIPT.parent))
        import importlib.util
        spec = importlib.util.spec_from_file_location('integrator_claude_qualification', SCRIPT)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        root = SCRIPT.parents[1] / 'src'
        for duty in module.GATEWAY_DUTIES.values():
            for name in duty['tests']:
                path = module.full_name(name).split('::')[:-1]
                source = root.joinpath(*path[:-1], path[-1] + '.rs')
                if not source.is_file():  # an inline `mod tests` of its parent module
                    source = root.joinpath(*path[:-2], path[-2] + '.rs')
                self.assertIn(f'fn {name}(', source.read_text(), name)


if __name__ == '__main__':
    unittest.main()
