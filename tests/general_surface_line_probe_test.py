"""scripts/general_surface_line_probe.py on a fixture transcript and journal."""
import json
import pathlib
import sqlite3
import subprocess
import sys
import tempfile
import unittest

PROBE = pathlib.Path(__file__).resolve().parents[1] / 'scripts/general_surface_line_probe.py'


def user(at, text):
    return json.dumps({'type': 'user', 'timestamp': at, 'message': {'role': 'user', 'content': text}})


class Probe(unittest.TestCase):
    def run_probe(self, messages, inputs):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = pathlib.Path(tmp)
            transcript = tmp / 't.jsonl'
            transcript.write_text('\n'.join(messages) + '\n')
            (tmp / 'transcript-path').write_text(str(transcript))
            db = tmp / 'db.sqlite3'
            conn = sqlite3.connect(db)
            conn.execute('CREATE TABLE conversation_inputs(id TEXT, doc TEXT)')
            conn.executemany('INSERT INTO conversation_inputs VALUES(?,?)',
                             [(i, json.dumps(doc)) for i, doc in inputs.items()])
            conn.commit()
            conn.close()
            out = subprocess.run([sys.executable, '-B', str(PROBE), '--console-dir', str(tmp), '--db', str(db)],
                                 capture_output=True, text=True)
            return out.returncode, json.loads(out.stdout)

    def test_missing_line_fails_and_present_line_passes(self):
        inputs = {'a': {}, 'b': {}, 'c': {}, 'tribu': {'tribu_source': 'x'}}
        code, report = self.run_probe([
            user('2026-12-13T10:00:00Z', '[Gateway original a]\nFrom: Telegram\nhola'),
            user('2026-12-13T10:01:00Z', '[Gateway original b]\nsin línea'),
            user('2026-12-13T10:02:00Z', '[Gateway original tribu]\npeer text'),
            user('2026-12-13T10:03:00Z', '[Gateway original c]\n/goal ship it'),
            user('2026-12-13T10:04:00Z', 'not an original'),
        ], inputs)
        self.assertEqual(code, 1)
        self.assertEqual([(i['input_id'], i['from_line']) for i in report['checked']], [('a', True), ('b', False)])
        code, report = self.run_probe([
            user('2026-12-13T10:00:00Z', '[Gateway original a]\nFrom: DaimonApp web (phone)\nhola'),
            user('2026-12-13T10:01:00Z',
                 "[Gateway original b]\n[Machine transcription of the human's clip]\nFrom: Telegram\nSource: x"),
        ], inputs)
        self.assertEqual(code, 0)
        self.assertTrue(report['ok'])
        self.assertEqual(self.run_probe([], inputs)[0], 2)


if __name__ == '__main__':
    unittest.main()
