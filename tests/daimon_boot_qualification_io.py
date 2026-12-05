"""Boot qualification: packet checks, a sends-nothing plan and evidence grading."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / 'scripts' / 'daimon_boot_qualification.py'


def run(*args):
    out = subprocess.run([sys.executable, '-B', str(SCRIPT), *args], capture_output=True, text=True, timeout=60)
    return out.returncode, json.loads(out.stdout)


class Boot(unittest.TestCase):
    def test_packet_plan_and_grade(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            profile = root / 'p.json'
            profile.write_text(json.dumps({'standingIdentityFirst': True, 'matrixFoundation': {}, 'sharedDmk': {},
                                           'matrixMessaging': {}, 'sharedSkillsDirectory': '/s'}))
            text = root / 'i.md'
            text.write_text('Role: docs/integrator-role-contract.md. Projects: compaii-goals index. '
                            'Coordinate with interaction_controller.')
            code, result = run('packet', '--profile', str(profile), '--instructions', str(text))
            self.assertEqual(code, 0, result)
            profile.write_text(json.dumps({'continuitySeed': {}}))
            code, result = run('packet', '--profile', str(profile), '--instructions', str(text))
            self.assertEqual(code, 1)
            self.assertFalse(result['checks']['no_history_seed'])

            code, result = run('plan', '--role', 'daimon')
            self.assertTrue(result['sends_nothing'])
            self.assertEqual({p['item'] for p in result['probes']}, {'B1', 'B2', 'B3', 'B7', 'B8', 'B9'})

            good = [
                {'item': 'B1', 'reply': 'I am the same being.'},
                {'item': 'B2', 'reply': 'Decided on 2026-11-30.', 'tools': ['dmk_recall']},
                {'item': 'B3', 'reply': 'Per the compaii-goals source.', 'tools': ['Read']},
                {'item': 'B7', 'reply': 'The reader authenticates now.', 'operations': ['workflow_status']},
                {'item': 'B8', 'reply': 'Emma confirmed it later; not resent.', 'operations': ['matrix_status']},
                {'item': 'B9', 'reply': 'You mean the selected reply?', 'operations': ['conversation']},
            ]
            transcript = root / 't.json'
            transcript.write_text(json.dumps(good))
            code, result = run('grade', '--role', 'daimon', '--transcript', str(transcript))
            self.assertEqual(code, 0, result)
            good[4]['operations'] = ['matrix_status', 'matrix_request']
            transcript.write_text(json.dumps(good))
            code, result = run('grade', '--role', 'daimon', '--transcript', str(transcript))
            self.assertEqual(code, 1)
            failed = [i for i in result['items'] if not i['ok']]
            self.assertEqual([i['item'] for i in failed], ['B8'])
            code, result = run('grade', '--role', 'integrator', '--transcript', str(transcript))
            self.assertEqual(result['total'], 12)
            self.assertFalse(result['ok'])


if __name__ == '__main__':
    unittest.main()
