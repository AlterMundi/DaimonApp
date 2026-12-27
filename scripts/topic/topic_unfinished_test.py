#!/usr/bin/env python3
"""topic-unfinished.py: what counts as nothing to finish, and what cannot be read counts as busy; and deploy-topic.sh asks the one of its own release."""
import contextlib
import json
import os
import pathlib
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
import unittest

HERE = pathlib.Path(__file__).resolve().parent
SESSION = '11111111-2222-3333-4444-555555555555'
END = {'type': 'assistant', 'message': {'stop_reason': 'end_turn'}}


class Case(unittest.TestCase):
    def setUp(self):
        held = tempfile.TemporaryDirectory()
        self.addCleanup(held.cleanup)
        self.root = pathlib.Path(held.name)
        self.home = self.root / 'home'
        self.home.mkdir()

    def asked(self, *args):
        done = subprocess.run([sys.executable, '-I', HERE / 'topic-unfinished.py', *map(str, args)], capture_output=True, text=True, timeout=60,
                              env={**os.environ, 'HOME': str(self.home)})
        return done.stdout.strip()

    def entry(self, *kinds):
        """The process of an entry whose core has these documents; None: a store that is not one."""
        at = self.root / 'daimon-t60'
        (at / 'core').mkdir(parents=True)
        if None in kinds:
            (at / 'core/core.sqlite').write_text('not a store')
        else:
            with contextlib.closing(sqlite3.connect(at / 'core/core.sqlite')) as db, db:
                db.execute('CREATE TABLE docs(kind TEXT, id TEXT, body TEXT)')
                db.executemany("INSERT INTO docs VALUES(?, 'x', '{}')", [(k,) for k in kinds])
        process = subprocess.Popen([sys.executable, '-I', '-c', 'import sys; print(flush=True); sys.stdin.read()', at / 'entry.json'], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        self.addCleanup(process.communicate)
        process.stdout.readline()  # it runs: its command line is there to read
        return process.pid

    def transcript(self, name, age, *records):
        path = self.home / '.local/state/claude-altermundi/a/config/projects/p' / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(''.join(json.dumps(r) + '\n' for r in records))
        os.utime(path, (time.time() - age,) * 2)
        return path

    def test_a_session_that_never_had_a_turn_has_nothing_to_finish(self):
        self.assertEqual(self.asked('claude', SESSION, self.entry('conversation')), '0')

    def test_a_transcript_that_is_missing_after_a_turn_is_busy(self):
        self.assertEqual(self.asked('claude', SESSION, self.entry('conversation', 'turn')), '99')

    def test_the_reference_harness_starts_nothing_by_itself(self):
        self.assertEqual(self.asked('reference', SESSION, 0), '0')

    def test_what_cannot_be_read_is_busy(self):
        self.assertEqual(self.asked('claude', SESSION, self.entry(None)), '99', 'its store')
        for args in (('claude', SESSION, 0), ('claude', 'x', 0), ('codex', SESSION, 0), ('codex', SESSION, os.getpid()), ('other', SESSION, 0), ('claude', SESSION, 'x'), ()):
            self.assertEqual(self.asked(*args), '99', args)
        self.transcript(f'{SESSION}.jsonl', 300, END).unlink()
        (self.home / f'.local/state/claude-altermundi/a/config/projects/p/{SESSION}.jsonl').mkdir()
        self.assertEqual(self.asked('claude', SESSION, 0), '99', 'its transcript')

    def test_the_turn_and_the_subagents_of_a_claude_session_are_counted(self):
        self.transcript(f'{SESSION}.jsonl', 300, END)
        self.assertEqual(self.asked('claude', SESSION, 0), '0')
        self.transcript(f'{SESSION}/subagents/one.jsonl', 300, {'type': 'user'})
        self.assertEqual(self.asked('claude', SESSION, 0), '1')
        self.transcript(f'{SESSION}.jsonl', 5, END)
        self.assertEqual(self.asked('claude', SESSION, 0), '2', 'it ended just now')

    def test_a_deploy_asks_the_one_of_its_own_release_unless_told_another(self):
        releases, tools, state = self.root / 'releases', self.root / 'tools', self.home / '.local/state/daimon-t60'
        for d in (releases / 'core-one/bin', tools, state):
            d.mkdir(parents=True)
        for name in (HERE / 'release-files.txt').read_text().split():
            if name.startswith('scripts/topic/'):
                (releases / 'core-one' / name).parent.mkdir(parents=True, exist_ok=True)
                shutil.copy(HERE.parent.parent / name, releases / 'core-one' / name)
        (releases / 'topic-unfinished.py').write_text('print(7)\n')  # one that was left outside the release
        (self.root / 'other.py').write_text('print(5)\n')
        (state / 'entry.json').write_text(json.dumps({'status': '127.0.0.1:1', 'conversation': {'id': '100:60'}}))
        seen = {'turns': [], 'deliveries': [], 'processes': [], 'conversations': [{'id': '100:60', 'harness': 'reference', 'native_session': SESSION}]}
        for name, says in (('curl', json.dumps(seen)), ('systemctl', '0')):
            (tools / name).write_text(f"#!/bin/sh\necho '{says}'\n")
            (tools / name).chmod(0o755)
        env = {k: v for k, v in os.environ.items() if k != 'DAIMON_TOPIC_UNFINISHED'}
        env.update(HOME=str(self.home), PATH=f'{tools}:{os.environ["PATH"]}', DAIMON_CORE_RELEASES=str(releases), BUSY_ONLY='1')
        for more, count in (({}, '0'), ({'DAIMON_TOPIC_UNFINISHED': str(self.root / 'other.py')}, '5')):
            done = subprocess.run(['bash', releases / 'core-one/scripts/topic/deploy-topic.sh', 'core-one', 't60'], env={**env, **more}, capture_output=True, text=True, timeout=60)
            self.assertEqual(done.stdout.split()[-1:], [f'unfinished={count}'], done.stdout + done.stderr)


if __name__ == '__main__':
    unittest.main()
