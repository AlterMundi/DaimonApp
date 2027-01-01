#!/usr/bin/env python3
"""The voice that is tried first, and the one of always when it does not read."""
import io
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import unittest
import wave

PROGRAM = Path(__file__).resolve().parents[1] / 'scripts/speech_first.py'


def wav(rate=48000, frames=480, cut=0):
    with io.BytesIO() as out:
        with wave.open(out, 'wb') as to:
            to.setparams((1, 2, rate, 0, 'NONE', None))
            to.writeframes(bytes(2 * frames))
        return out.getvalue()[:-cut or None]


def voice(code):
    return [sys.executable, '-I', '-c', 'import sys,time,subprocess;t=sys.stdin.buffer.read();' + code]


def reads(frames, rate=48000, cut=0):
    """One whose sound is known by how long it is, and that gets the whole request."""
    return voice(f"assert t==b'{{\"text\":\"palabras\"}}';sys.stdout.buffer.write({wav(rate, frames, cut)!r})")


NEW, ALWAYS = 480, 960


class SpeechFirst(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)
        self.journal = Path(self.dir.name) / 'kept/voice.jsonl'

    def says(self, first, then=None, seconds=20, request=b'{"text":"palabras"}'):
        config = Path(self.dir.name) / 'config.json'
        config.write_text(json.dumps({'first': first, 'then': then or reads(ALWAYS), 'seconds': seconds, 'journal': str(self.journal)}))
        return subprocess.run([sys.executable, '-I', str(PROGRAM), str(config)], input=request, capture_output=True, timeout=40)

    def lines(self):
        return [json.loads(line) for line in self.journal.read_text().splitlines()] if self.journal.exists() else []

    def test_the_new_one_reads_and_nothing_is_written_down(self):
        done = self.says(reads(NEW))
        self.assertEqual((done.returncode, done.stdout), (0, wav(frames=NEW)))
        self.assertEqual(self.lines(), [])

    def test_the_one_of_always_reads_when_it_fails_and_it_is_written_without_the_words(self):
        for first in (voice('sys.exit(3)'), voice("print('no sound')"), ['/there/is/none'], voice(f'sys.stdout.buffer.write({wav()!r});sys.stdout.flush();sys.exit(1)')):
            done = self.says(first)
            self.assertEqual((done.returncode, done.stdout), (0, wav(frames=ALWAYS)), first)
        lines = self.lines()
        self.assertEqual([line['then'] for line in lines], ['read'] * 4)
        self.assertEqual(lines[0]['why'], 'it ended with 3')
        self.assertNotIn('palabras', self.journal.read_text())
        self.assertEqual(self.journal.stat().st_mode & 0o777, 0o600)

    def test_a_sound_that_who_asks_would_refuse_is_none(self):
        endless = voice('import os\nwhile 1: os.write(1,bytes(1<<20))')
        for first, why in ((reads(NEW, rate=16000), 'its sound: unexpected-synthesized-format'),
                           (reads(NEW, cut=4), 'its sound: incomplete-synthesized-audio'),
                           (reads(NEW, cut=440), 'its sound: incomplete-synthesized-audio'),
                           (endless, 'it says more than a sound')):
            began = time.monotonic()
            done = self.says(first)
            self.assertEqual((done.returncode, done.stdout), (0, wav(frames=ALWAYS)), why)
            self.assertLess(time.monotonic() - began, 10)
            self.assertEqual((self.lines()[-1]['why'], self.lines()[-1]['then']), (why, 'read'))
        # one of them as the other: it is not given either
        self.assertEqual(self.says(voice('sys.exit(3)'), reads(NEW, rate=16000)).returncode, 1)

    def test_one_that_does_not_end_is_ended_with_what_it_began(self):
        mark = Path(self.dir.name) / 'mark'
        child = f'import time;time.sleep(3);open({str(mark)!r},"w")'
        late = f'subprocess.Popen([sys.executable,"-c",{child!r}]);time.sleep(30)'
        began = time.monotonic()
        done = self.says(voice(late), seconds=1)
        self.assertEqual((done.returncode, done.stdout), (0, wav(frames=ALWAYS)))
        self.assertLess(time.monotonic() - began, 10)
        self.assertEqual(self.lines()[0]['why'], 'it took more than 1 s')
        time.sleep(3)
        self.assertFalse(mark.exists())

    def test_if_neither_reads_it_is_a_failure(self):
        done = self.says(voice('sys.exit(3)'), voice('sys.exit(4)'))
        self.assertEqual((done.returncode, done.stdout), (1, b''))
        self.assertEqual(self.lines()[0]['then'], 'it ended with 4')
        self.assertEqual(self.says(reads(NEW), request=b'x' * 40000).returncode, 2)
        self.assertEqual(self.says([]).returncode, 2)

    def test_the_journal_has_a_bound(self):
        self.journal.parent.mkdir()
        self.journal.write_text('x' * 300_000)
        self.says(voice('sys.exit(3)'))
        self.assertEqual(len(self.lines()), 1)
        self.assertTrue(self.journal.with_name('voice.jsonl.before').exists())


if __name__ == '__main__':
    unittest.main()
