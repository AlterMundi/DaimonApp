#!/usr/bin/env python3
"""own_processes.py ends what the test started and nothing that only mentions it."""
import pathlib
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import own_processes  # noqa: E402

SLEEP = 'import time; time.sleep(60)'


class OwnProcesses(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = pathlib.Path(self.tmp.name).resolve()
        self.started = []

    def tearDown(self):
        for p in self.started:
            p.kill()
            p.wait()
        self.tmp.cleanup()

    def run_one(self, *args, cwd='/'):
        p = subprocess.Popen([sys.executable, '-c', SLEEP, *map(str, args)], cwd=cwd)
        self.started.append(p)
        return p

    def test_a_process_that_only_mentions_the_directory_is_left(self):
        mention = self.run_one(f'please look at {self.root}/state and say what is there')
        beside = self.run_one(f'{self.root}-other/state')
        own = [self.run_one(self.root / 'state'), self.run_one(f'--state={self.root}/state'), self.run_one(cwd=self.root)]
        self.assertEqual(sorted(own_processes.end(self.root)), sorted(p.pid for p in own))
        for p in own:
            self.assertEqual(p.wait(10), -15)
        self.assertIsNone(mention.poll())
        self.assertIsNone(beside.poll())

    def test_one_program_alone(self):
        agent, worker = self.run_one('/x/agy', self.root / 's'), self.run_one('agy', 'other', self.root / 's')
        self.assertEqual(own_processes.find(self.root / 's', pair='agy'), [agent.pid])
        self.assertEqual(own_processes.find(self.root, name='daimon-[a-z-]*-adapter'), [])
        self.assertEqual(sorted(own_processes.find(self.root, name=r'python\S*')), sorted([agent.pid, worker.pid]))


if __name__ == '__main__':
    unittest.main()
