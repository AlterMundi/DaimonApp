#!/usr/bin/env python3
"""way-back-ok.py: which settings keep the earlier entry from taking a conversation over, and which go away with the release."""
import json
import pathlib
import subprocess
import sys
import tempfile
import unittest

SCRIPT = pathlib.Path(__file__).resolve().with_name('way-back-ok.py')
OTHER = 'a file is still being read'


class Case(unittest.TestCase):
    def asked(self, blockers, before, staged=None):
        """(it may go back, what it said)"""
        with tempfile.TemporaryDirectory() as held:
            files = []
            for name, value in (('checked', {'blockers': blockers, 'notes': []}), ('before', before), ('staged', staged)):
                if value is not None:
                    files.append(pathlib.Path(held) / name)
                    files[-1].write_text(json.dumps(value))
            done = subprocess.run([sys.executable, '-I', SCRIPT, *files], capture_output=True, text=True, timeout=20)
        return done.returncode == 0, done.stdout + done.stderr

    def remove(self, *names):
        return [f'remove `{n}` from the configuration' for n in names]

    def test_what_ran_before_or_came_with_the_release_does_not_block(self):
        before, staged = {'alerts': {}, 'core': {'a_ms': 1}}, {'alerts': {}, 'direction': {}, 'core': {'a_ms': 1, 'b_ms': 2}}
        self.assertEqual(self.asked(self.remove('alerts', 'core.a_ms'), before), (True, ''))
        self.assertEqual(self.asked(self.remove('alerts', 'direction', 'core.a_ms', 'core.b_ms'), before, staged), (True, ''))

    def test_one_set_by_hand_since_blocks_and_is_named(self):
        for blockers, staged in ((self.remove('direction'), None), (self.remove('direction', 'max_file_bytes'), {'direction': {}})):
            ok, said = self.asked(blockers, {}, staged)
            self.assertFalse(ok)
            self.assertEqual(said, blockers[-1] + '\n')

    def test_what_is_no_setting_blocks_whatever_was_staged(self):
        self.assertEqual(self.asked([*self.remove('direction'), OTHER], {}, {'direction': {}}), (False, OTHER + '\n'))

    def test_what_cannot_be_read_blocks(self):
        with tempfile.TemporaryDirectory() as held:
            at = pathlib.Path(held)
            (at / 'checked').write_text('{"blockers": []}')
            (at / 'before').write_text('{}')
            (at / 'staged').write_text('not json')
            for files in (('checked', 'gone'), ('staged', 'before'), ('checked', 'before', 'staged')):
                done = subprocess.run([sys.executable, '-I', SCRIPT, *(at / f for f in files)], capture_output=True, text=True, timeout=20)
                self.assertNotEqual(done.returncode, 0, files)


if __name__ == '__main__':
    unittest.main()
