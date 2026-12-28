#!/usr/bin/env python3
"""work-scope puts itself in a scope and becomes the command: one start, its own PID, status, signals and terminal; and what it reports is the group that it is
in. On a real systemd, which is one of its own (tests/own_manager.py), from a unit named as that of a Topic. Its bus is one in the middle, which loses, keeps
or delays the call that asks for the scope."""
import json
import os
import pathlib
import pty
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent.parent / 'tests'))
import own_manager  # noqa: E402

UNIT = 'daimon-w-1'  # a dash of its own is no slice inside another


def group(pid='self'):
    return pathlib.Path(f'/proc/{pid}/cgroup').read_text().strip()[3:]


if __name__ == '__main__' and not group().endswith(f'/{UNIT}.service'):
    own_manager.own()
    sys.exit(subprocess.call(['systemd-run', '--user', '--quiet', f'--unit={UNIT}', '--wait', '--pipe', '--collect', '-p', 'KillMode=process',
                              *(f'--setenv={n}={os.environ[n]}' for n in ('OWN_MANAGER', 'HOME', 'PATH', 'XDG_RUNTIME_DIR', 'DBUS_SESSION_BUS_ADDRESS')), sys.executable, '-B', str(HERE / 'work_scope_test.py'), *sys.argv[1:]]))
SCOPE = str(HERE / 'work-scope')
OWN = r'/work\.slice/run-daimon-w-1\.[0-9a-f-]+\.scope$'


class Scope(unittest.TestCase):
    def setUp(self):
        held = tempfile.TemporaryDirectory()
        self.addCleanup(held.cleanup)
        self.at = pathlib.Path(held.name)
        self.left = self.at / 'commands-not-made.json'
        self.report, self.env = self.at / 'commands.json', {**os.environ, 'DAIMON_COMMANDS_REPORT': f'h={self.at}/commands.json'}

    def run_(self, *command, **more):
        return subprocess.run([SCOPE, *command], capture_output=True, text=True, **{'env': self.env, **more})

    def said(self):
        return json.loads(self.report.read_text())

    def bus(self, does, seconds=0):
        """The address of a bus that `does` this with the call for the scope."""
        path = self.at / 'bus'
        server = socket.socket(socket.AF_UNIX)
        self.addCleanup(server.close)
        server.bind(str(path))
        server.listen(5)

        def serve(client):
            real, lost = socket.socket(socket.AF_UNIX), []
            real.connect(f'{os.environ["XDG_RUNTIME_DIR"]}/bus')

            def back():
                while data := real.recv(65536):
                    if not lost:
                        client.sendall(data)

            def there():
                while data := client.recv(65536):
                    if b'StartTransientUnit' in data:
                        if does == 'lost before':
                            client.shutdown(2)
                            return
                        time.sleep(seconds)
                        if does == 'lost after':
                            lost.append(1)
                            real.sendall(data)
                            time.sleep(0.3)
                            client.shutdown(2)
                            time.sleep(1)
                            return
                    real.sendall(data)
                time.sleep(3)  # what was asked is done though nobody waits for it

            def quiet(does_):
                try:
                    does_()
                except OSError:
                    pass
            threading.Thread(target=quiet, args=(back,), daemon=True).start()
            quiet(there)

        def loop():
            try:
                while True:
                    threading.Thread(target=serve, args=(server.accept()[0],), daemon=True).start()
            except OSError:
                pass
        threading.Thread(target=loop, daemon=True).start()
        self.env['DBUS_SESSION_BUS_ADDRESS'] = f'unix:path={path}'

    def counted(self):
        """A command with an effect, that ends with 3: (how many times it had it, the group it was in)."""
        done = self.run_(f'echo x >>{self.at}/effect; cat /proc/self/cgroup; exit 3')
        self.assertEqual(done.returncode, 3, done.stderr)
        self.assertEqual(done.stderr, '')
        return (self.at / 'effect').read_text().count('x'), done.stdout.splitlines()[0][3:]

    def test_it_becomes_the_command(self):
        self.assertRegex(self.counted()[1], OWN)
        self.assertEqual(self.said(), {'harness': 'h', 'state': 'own_group'})
        for line, status in (('exit 137', 137), ('kill -KILL $$', -9), ('kill -TERM $$', -15), ('exit 0', 0)):
            done = self.run_(line)
            self.assertEqual((done.returncode, done.stdout, done.stderr), (status, '', ''), line)
        self.assertEqual(self.run_('/bin/echo', 'a  b', '$HOME').stdout, 'a  b $HOME\n')
        self.assertEqual(self.run_('cat', input='in').stdout, 'in')
        self.assertEqual(self.run_('cat /proc/$$/oom_score_adj; env | grep -c -e DAIMON_COMMANDS -e _ws_').stdout, '900\n0\n')
        self.assertEqual(self.run_('--check').returncode, 0)

    def test_a_signal_to_it_or_to_its_group_ends_the_command(self):
        for ends in (os.kill, os.killpg):
            command = subprocess.Popen([SCOPE, 'echo $$; exec sleep 60'], stdout=subprocess.PIPE, text=True, env=self.env, start_new_session=True)
            self.assertEqual(int(command.stdout.readline()), command.pid)
            self.assertRegex(group(command.pid), OWN)
            ends(command.pid, signal.SIGTERM)
            self.assertEqual(command.wait(5), -signal.SIGTERM)
            self.assertEqual(command.stdout.read(), '')
            command.stdout.close()

    def test_it_keeps_its_terminal(self):
        pid, terminal = pty.fork()
        if not pid:
            os.execve(SCOPE, [SCOPE, 'tty; read x; echo "$x"; ps -o pgid=,tpgid=,sid= -p $$; kill -STOP $$; exit 4'], self.env)
        os.write(terminal, b'typed\n')
        self.assertTrue(os.WIFSTOPPED(os.waitpid(pid, os.WUNTRACED)[1]))
        said = os.read(terminal, 9999).decode()
        self.assertRegex(said, '/dev/pts/')
        self.assertEqual(said.split()[-3:], [str(pid)] * 3)
        os.kill(pid, signal.SIGCONT)
        self.assertEqual(os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1]), 4)
        os.close(terminal)

    def test_what_it_reports_is_where_it_is(self):
        for does, seconds, state in (('lost before', 0, 'not_made'), ('lost after', 0, 'own_group'), ('slow', 7, 'own_group')):
            with self.subTest(does=does):
                for left in ('bus', 'effect', 'commands.json', 'commands-not-made.json'):
                    (self.at / left).unlink(missing_ok=True)
                self.bus(does, seconds)
                times, at = self.counted()
                self.assertEqual((times, self.said()['state'], self.left.exists()), (1, state, state == 'not_made'))
                self.assertRegex(at, OWN if state == 'own_group' else f'/{UNIT}.service$')
        # The next one that gets its group says so.
        self.report.write_text('{"harness":"h","state":"not_made","reason":"x"}\n')
        self.env['DBUS_SESSION_BUS_ADDRESS'] = os.environ['DBUS_SESSION_BUS_ADDRESS']
        self.counted()
        self.assertEqual(self.said()['state'], 'own_group')

    def test_the_first_that_has_no_group_stays_told(self):
        there = self.env['DBUS_SESSION_BUS_ADDRESS']
        self.env['DBUS_SESSION_BUS_ADDRESS'] = f'unix:path={self.at}/none'
        self.assertEqual((self.run_('--check').returncode, self.left.exists()), (1, False))  # no command ran
        self.assertEqual(self.run_(f'cat {self.left}').stdout, self.left.read_text())  # before it runs
        first = self.left.read_text()
        self.assertIn('no scope: ', json.loads(first)['reason'])
        self.env['XDG_RUNTIME_DIR'], self.env['DBUS_SESSION_BUS_ADDRESS'] = str(self.at), f'unix:path={self.at}/bus'
        self.run_('true')  # for another reason
        self.env['XDG_RUNTIME_DIR'], self.env['DBUS_SESSION_BUS_ADDRESS'] = os.environ['XDG_RUNTIME_DIR'], there
        self.run_('true')
        self.assertEqual((self.said()['state'], self.left.read_text()), ('own_group', first))
        self.assertEqual(sorted(p.name for p in self.at.iterdir()), ['commands-not-made.json', 'commands.json'])

    def test_one_that_comes_late_goes_on_and_is_not_said_to_have_been_apart(self):
        """Its shell goes to the scope while it runs, and what that had started does not: `not_made` is what it was."""
        self.bus('late', 27)
        done = self.run_(f'echo x >>{self.at}/effect; cat /proc/$$/cgroup; sleep 7; cat /proc/$$/cgroup; exit 3')
        before, after = (line[3:] for line in done.stdout.splitlines())
        self.assertTrue(before.endswith(f'/{UNIT}.service'), before)
        self.assertRegex(after, OWN)
        self.assertEqual((done.returncode, (self.at / 'effect').read_text(), self.said()['state']), (3, 'x\n', 'not_made'))

    def test_a_server_that_is_marked_stays(self):
        self.assertTrue(self.run_('cat /proc/$$/cgroup; exit 0', env={**self.env, 'DAIMON_NO_WORK_SCOPE': '1'}).stdout.endswith(f'/{UNIT}.service\n'))
        self.assertFalse(self.report.exists())


if __name__ == '__main__':
    unittest.main(verbosity=2)
