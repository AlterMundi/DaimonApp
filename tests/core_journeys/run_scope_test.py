#!/usr/bin/env python3
"""run_scope: a harness run leaves no process and no temp dir behind, and
signals nothing that is not its own.

usage: run_scope_test.py   (Linux; uses tmux when it is installed)
"""
import os
import pathlib
import shutil
import subprocess
import sys
import tempfile
import textwrap
import time
import unittest

HERE = pathlib.Path(__file__).resolve().parent

SCRIPT = textwrap.dedent('''
    import os, subprocess, sys, tempfile, time
    sys.path.insert(0, {here!r})
    import run_scope
    run_scope.isolate('scope-test')
    run_dir = os.environ['DAIMON_TEST_RUN_DIR']
    assert tempfile.gettempdir() == run_dir, (tempfile.gettempdir(), run_dir)
    work = tempfile.mkdtemp(prefix='kit-k58-')
    # A child in the run's group, and one that leaves it as daemons do.
    subprocess.Popen(['sleep', '1000'])
    subprocess.Popen(['setsid', 'sleep', '1001'], cwd=work)
    if {tmux!r}:
        subprocess.run(['tmux', '-S', os.path.join(work, 'b.sock'), 'new-session', '-d', 'sleep 1002'], check=True)
    print(run_dir, flush=True)
    sys.exit({code})
''')


def alive(marker):
    out = subprocess.run(['pgrep', '-u', str(os.getuid()), '-f', marker], capture_output=True, text=True).stdout
    return [int(p) for p in out.split()]


@unittest.skipUnless(sys.platform.startswith('linux'), 'Linux only')
class RunScope(unittest.TestCase):
    def run_script(self, code):
        tmux = bool(shutil.which('tmux'))
        with tempfile.NamedTemporaryFile('w', suffix='.py', delete=False) as f:
            f.write(SCRIPT.format(here=str(HERE), tmux=tmux, code=code))
        try:
            env = {k: v for k, v in os.environ.items() if k != 'DAIMON_TEST_RUN_DIR'}
            r = subprocess.run([sys.executable, '-B', f.name], capture_output=True, text=True, env=env, timeout=60)
        finally:
            os.unlink(f.name)
        return r

    def test_exit_code_kept_and_nothing_left(self):
        for code in (0, 3):
            r = self.run_script(code)
            self.assertEqual(r.returncode, code, r.stderr)
            run_dir = r.stdout.split()[0]
            self.assertTrue(run_dir.startswith(tempfile.gettempdir()))
            time.sleep(0.5)
            self.assertFalse(os.path.exists(run_dir))
            for marker in ('sleep 1000', 'sleep 1001', 'sleep 1002'):
                self.assertEqual(alive(f'^{marker}$'), [], marker)

    def test_unrelated_process_naming_the_run_dir_survives(self):
        """An observer in another session that only names the run dir (argument, cwd,
        an open file) is not the run's and is never signalled."""
        script = textwrap.dedent(f'''
            import os, sys, time
            sys.path.insert(0, {str(HERE)!r})
            import run_scope
            run_scope.isolate('scope-test')
            run_dir = os.environ['DAIMON_TEST_RUN_DIR']
            open(os.path.join(run_dir, 'log'), 'w').close()
            print(run_dir, flush=True)
            while not os.path.exists(os.path.join(run_dir, 'go')):
                time.sleep(0.05)
        ''')
        env = {k: v for k, v in os.environ.items() if k != 'DAIMON_TEST_RUN_DIR'}
        run = subprocess.Popen([sys.executable, '-B', '-c', script], stdout=subprocess.PIPE, text=True, env=env)
        observer = None
        try:
            run_dir = run.stdout.readline().strip()
            self.assertTrue(os.path.isdir(run_dir))
            observer = subprocess.Popen(['setsid', 'tail', '-f', os.path.join(run_dir, 'log'), run_dir],
                                        cwd=run_dir, env=env, stdout=subprocess.DEVNULL,
                                        stderr=subprocess.DEVNULL)
            time.sleep(0.3)
            open(os.path.join(run_dir, 'go'), 'w').close()
            self.assertEqual(run.wait(timeout=30), 0)
            time.sleep(0.5)
            self.assertIsNone(observer.poll(), 'an unrelated observer was signalled')
            self.assertFalse(os.path.exists(run_dir))
        finally:
            run.kill()
            run.wait()
            run.stdout.close()
            if observer:
                observer.kill()
                observer.wait()

    def test_nested_run_joins_outer(self):
        env = dict(os.environ, DAIMON_TEST_RUN_DIR='/nonexistent/outer')
        r = subprocess.run([sys.executable, '-B', '-c',
                            f'import sys; sys.path.insert(0, {str(HERE)!r}); import os, run_scope; '
                            'run_scope.isolate("x"); print(os.getpid() == os.getpgrp())'],
                           capture_output=True, text=True, env=env, timeout=30)
        self.assertEqual(r.stdout.strip(), 'False', r.stderr)


if __name__ == '__main__':
    unittest.main()
