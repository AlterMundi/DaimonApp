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
                         'voice_and_files', 'steer_interrupt', 'goal_controls', 'session_goal_self'):
                self.assertEqual(status[duty], ('implemented', False), duty)
            self.assertEqual(status['claude_quota_hold'], ('implemented', False))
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


CONFIG = '''[identity_prompt]
file = "identity.md"
[interaction]
human_id = 7
chat_id = 100
topic_id = 900
general_harness = "claude"
claude_quota_resume_topics = "all"
[interaction.claude_foreground]
worker_command = ["/usr/bin/node", "gateway-worker.mjs", "--profile", "p.json", "--topic-models-v1"]
worker_preflight_command = ["/usr/bin/node", "gateway-worker.mjs", "--check-profile", "p.json"]
interaction_direct = true
[interaction.claude_foreground.transport]
command = ["/usr/bin/true"]
source = {kind = "body", being_ref = "dm:being:v1:fixture", embodiment_id = "embodiment:fixture"}
'''


class ConfigPreflight(unittest.TestCase):
    def run_config(self, text):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / 'gateway.toml'
            path.write_text(text)
            run = subprocess.run([sys.executable, '-B', str(SCRIPT), '--config', str(path)],
                                 capture_output=True, text=True, timeout=60)
            return run.returncode, json.loads(run.stdout)

    def test_a_claude_served_general_passes_with_booleans_only(self):
        code, result = self.run_config(CONFIG)
        self.assertEqual(code, 0)
        self.assertTrue(result['ok'])
        self.assertTrue(all(value is True for value in result['checks'].values()))
        self.assertNotIn('fixture', json.dumps(result))

    def test_a_topic_list_for_quota_resume_does_not_cover_the_general(self):
        code, result = self.run_config(CONFIG.replace('claude_quota_resume_topics = "all"',
                                                      'claude_quota_resume_topics = [900]'))
        self.assertEqual(code, 1)
        self.assertFalse(result['checks']['general_quota_hold'])

    def test_a_codex_general_is_reported(self):
        code, result = self.run_config(CONFIG.replace('general_harness = "claude"\n', ''))
        self.assertEqual(code, 1)
        self.assertFalse(result['checks']['general_harness_claude'])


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
