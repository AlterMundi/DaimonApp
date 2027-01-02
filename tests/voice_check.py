#!/usr/bin/env python3
"""The check of a voice installation, with the real adapter and a provider on localhost."""
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import unittest

ROOT = Path(__file__).resolve().parents[1]
# The configured command: the real adapter, whose provider is the one of this test.
COMMAND = '''import sys
sys.path[:0] = [{root!r}, {root!r} + '/scripts']
import interaction_asr
from dashboard.openai_live_transcription import OriginalTranscription
OriginalTranscription.endpoint = 'http://127.0.0.1:{port}/'
sys.exit(interaction_asr.main())
'''


class Provider(BaseHTTPRequestHandler):
    def do_POST(self):
        self.server.heard.append(self.rfile.read(int(self.headers['content-length'])))
        body = json.dumps({'text': self.server.words}).encode()
        self.send_response(200)
        self.send_header('content-length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


class VoiceCheck(unittest.TestCase):
    def setUp(self):
        self.addCleanup(os.umask, os.umask(0o077))
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.provider = HTTPServer(('127.0.0.1', 0), Provider)
        self.provider.heard, self.provider.words = [], 'One, two, three.'
        threading.Thread(target=self.provider.serve_forever, daemon=True).start()
        self.addCleanup(self.provider.server_close)
        self.addCleanup(self.provider.shutdown)
        (self.root / 'command.py').write_text(COMMAND.format(root=str(ROOT), port=self.provider.server_port))
        (self.root / 'key').write_text('sk-' + 'synthetic' * 3)
        self.binding = {'schema': 'telecodex.interaction-asr/v1', 'provider': 'openai', 'model': 'gpt-transcribe',
                        'key_file': str(self.root / 'key'), 'cache_root': str(self.root / 'cache'), 'languages': ['es']}

    def check(self, *python):
        (self.root / 'binding.json').write_text(json.dumps(self.binding))
        command = [sys.executable, '-B', *python, str(self.root / 'command.py'), '--binding', str(self.root / 'binding.json')]
        said = []
        for name, text in (('entry.json', json.dumps({'voice': {'transcription_command': command}})),
                           ('gateway.toml', '[voice]\ntranscription_command = ' + json.dumps(command))):
            (self.root / name).write_text(text)
            done = subprocess.run([sys.executable, '-B', str(ROOT / 'scripts/voice_check.py'), str(self.root / name)],
                                  capture_output=True, text=True, timeout=60)
            self.assertNotIn(str(self.root), done.stdout + done.stderr)
            said.append((done.returncode, json.loads(done.stdout)))
        self.assertEqual(said[0], said[1], 'the same of an entry and of a Gateway')
        return said[0]

    def test_it_is_good_only_when_the_configured_command_gives_words(self):
        self.assertEqual(self.check(), (0, {'ok': True}))
        self.assertEqual(len(self.provider.heard), 2, 'each check is a call: none is answered by the one before')
        self.assertTrue(all(b'RIFF' in heard and b'languages[]' in heard for heard in self.provider.heard))
        self.provider.words = ''
        code, said = self.check()
        self.assertEqual((code, said['ok']), (1, False))

    def test_only_what_is_taken_as_a_transcript_is_words(self):
        for text, good in (('a' * 16_000, True), ('a' * 16_001, False), (True, False), (' ', False)):
            (self.root / 'command.py').write_text(f"import json; print(json.dumps({{'text': {text!r}}}))")
            self.assertEqual(self.check()[1]['ok'], good, str(text)[:5])

    def test_a_binding_without_languages_is_refused_and_nothing_is_called(self):
        for languages in ([], None):
            self.binding['languages'] = languages
            if languages is None:
                del self.binding['languages']
            code, said = self.check()
            self.assertEqual(code, 1)
            self.assertIn('names no languages', said['why'])
        self.assertEqual(self.provider.heard, [])

    def test_a_python_without_the_modules_is_refused(self):
        code, said = self.check('-S')
        self.assertEqual((code, said['why']), (1, 'the transcription command failed: not_started'))
        self.assertEqual(self.provider.heard, [])


if __name__ == '__main__':
    unittest.main()
