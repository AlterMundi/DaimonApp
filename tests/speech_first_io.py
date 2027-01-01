#!/usr/bin/env python3
"""The voice that is tried first, and the one of always when it does not read."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import unittest

PROGRAM = Path(__file__).resolve().parents[1] / 'scripts/speech_first.py'
WAV = "b'RIFF'+bytes(4)+b'WAVE'+bytes(40)"


def voice(code):
    return [sys.executable, '-I', '-c', 'import sys,time,subprocess;t=sys.stdin.buffer.read();' + code]


def reads(name):
    return voice(f"sys.stdout.buffer.write({WAV}+{name!r}.encode()+t)")


class SpeechFirst(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)
        self.journal = Path(self.dir.name) / 'kept/voice.jsonl'

    def says(self, first, then=None, seconds=20, request=b'{"text":"palabras"}'):
        config = Path(self.dir.name) / 'config.json'
        config.write_text(json.dumps({'first': first, 'then': then or reads('always'), 'seconds': seconds, 'journal': str(self.journal)}))
        return subprocess.run([sys.executable, '-I', str(PROGRAM), str(config)], input=request, capture_output=True, timeout=40)

    def lines(self):
        return [json.loads(line) for line in self.journal.read_text().splitlines()] if self.journal.exists() else []

    def test_the_new_one_reads_and_nothing_is_written_down(self):
        done = self.says(reads('new'))
        self.assertEqual((done.returncode, done.stdout[52:]), (0, b'new{"text":"palabras"}'))
        self.assertEqual(self.lines(), [])

    def test_the_one_of_always_reads_when_it_fails_and_it_is_written_without_the_words(self):
        for first in (voice('sys.exit(3)'), voice("print('no sound')"), ['/there/is/none'], voice(f'sys.stdout.buffer.write({WAV});sys.stdout.flush();sys.exit(1)')):
            done = self.says(first)
            self.assertEqual((done.returncode, done.stdout[52:]), (0, b'always{"text":"palabras"}'), first)
        lines = self.lines()
        self.assertEqual([line['then'] for line in lines], ['read'] * 4)
        self.assertEqual(lines[0]['why'], 'it ended with 3')
        self.assertNotIn('palabras', self.journal.read_text())
        self.assertEqual(self.journal.stat().st_mode & 0o777, 0o600)

    def test_one_that_does_not_end_is_ended_with_what_it_began(self):
        mark = Path(self.dir.name) / 'mark'
        child = f'import time;time.sleep(3);open({str(mark)!r},"w")'
        late = f'subprocess.Popen([sys.executable,"-c",{child!r}]);time.sleep(30)'
        began = time.monotonic()
        done = self.says(voice(late), seconds=1)
        self.assertEqual((done.returncode, done.stdout[52:58]), (0, b'always'))
        self.assertLess(time.monotonic() - began, 10)
        self.assertEqual(self.lines()[0]['why'], 'it took more than 1 s')
        time.sleep(3)
        self.assertFalse(mark.exists())

    def test_if_neither_reads_it_is_a_failure(self):
        done = self.says(voice('sys.exit(3)'), voice('sys.exit(4)'))
        self.assertEqual((done.returncode, done.stdout), (1, b''))
        self.assertEqual(self.lines()[0]['then'], 'it ended with 4')
        self.assertEqual(self.says(reads('new'), request=b'x' * 40000).returncode, 2)
        self.assertEqual(self.says([]).returncode, 2)

    def test_the_journal_has_a_bound(self):
        self.journal.parent.mkdir()
        self.journal.write_text('x' * 300_000)
        self.says(voice('sys.exit(3)'))
        self.assertEqual(len(self.lines()), 1)
        self.assertTrue(self.journal.with_name('voice.jsonl.before').exists())


if __name__ == '__main__':
    unittest.main()
