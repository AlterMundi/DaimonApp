#!/usr/bin/env python3
"""A systemd user manager for the tests that start, stop or signal units: never the one of the host, which holds whatever runs there.

A test calls `own()` before anything else: it runs again whole under a manager of its own, in a scope that the host's delegates, with its own home, runtime
directory and bus; the host's is asked for that scope and for nothing more. `guard()` refuses any manager that is not such a one, or that has a Topic.

own_manager.py COMMAND...   the same for a command"""
import os
import pathlib
import signal
import subprocess
import sys
import tempfile
import time

HERE = pathlib.Path(__file__).resolve()


def ctl(*args):
    return subprocess.run(['systemctl', '--user', *args], capture_output=True, text=True, timeout=30)


def guard():
    at = os.environ.get('OWN_MANAGER')
    if not at or os.environ.get('XDG_RUNTIME_DIR') != f'{at}/run':
        sys.exit('refused: this test needs a systemd manager of its own (tests/own_manager.py)')
    if f'XDG_RUNTIME_DIR={at}/run' not in ctl('show-environment').stdout.splitlines():
        sys.exit('refused: the units of this manager would speak with another one')
    group, said = ctl('show', '-p', 'ControlGroup', '--value'), ctl('list-units', '--all', '--plain', '--no-legend', '*daimon-*')
    if group.returncode or said.returncode or not group.stdout.strip().endswith('/manager') or said.stdout.strip():
        sys.exit(f'refused: the systemd manager here is not one of the tests, or has units of Topics: {group.stdout}{said.stdout}{said.stderr}')


def own():
    if 'OWN_MANAGER' not in os.environ:
        sys.exit(under([sys.executable, *sys.orig_argv[1:]]))
    guard()


def under(command):
    env = {**os.environ, 'XDG_RUNTIME_DIR': os.environ.get('XDG_RUNTIME_DIR', f'/run/user/{os.getuid()}')}
    return subprocess.call(['systemd-run', '--user', '--scope', '--collect', '--quiet', f'--unit=own-manager-{os.getpid()}', '-p', 'Delegate=yes',
                            sys.executable, '-B', str(HERE), '--inside', *command], env=env)


def inside(command):
    scope = pathlib.Path('/sys/fs/cgroup' + pathlib.Path('/proc/self/cgroup').read_text().strip().split(':', 2)[2])
    if not scope.name.startswith('own-manager-'):
        sys.exit(f'refused: {scope} is not the scope of this test')
    for name in ('tests', 'manager'):
        (scope / name).mkdir()
    (scope / 'tests/cgroup.procs').write_text(str(os.getpid()))
    # Killed hard, this process cleans nothing: its end of the pipe closes then, and the whole scope goes, units and what the test left alike.
    watch = subprocess.Popen(['/bin/sh', '-c', f'read -r over || echo 1 >{scope}/cgroup.kill'], stdin=subprocess.PIPE, start_new_session=True)
    with tempfile.TemporaryDirectory(prefix='own-') as at:
        run, home = pathlib.Path(at, 'run'), pathlib.Path(at, 'home')
        (run / 'systemd/user').mkdir(parents=True)
        run.chmod(0o700)
        home.mkdir()
        (run / 'systemd/user/basic.target').write_text('[Unit]\nDescription=Its bus, and nothing else of the host\nRequires=dbus.socket\nAfter=dbus.socket\n')
        env = {**{k: v for k, v in os.environ.items() if not k.startswith(('XDG_', 'SYSTEMD_', 'NOTIFY_', 'LISTEN_', 'MEMORY_PRESSURE_'))},
               # Without the systemd-run of a Topic's harness (scripts/units): it names the units of the tests as the Topic's own, and it and one that a test puts
               # in front of it, each of which runs the next one of the PATH, would run each other for ever.
               'PATH': ':'.join(d for d in os.environ['PATH'].split(':') if not os.path.exists(f'{d}/daimon-lease')),
               # Its units get this environment and not the one of the host (/etc/environment), whose XDG_RUNTIME_DIR takes them to its manager.
               'SYSTEMD_ENVIRONMENT_GENERATOR_PATH': f'{at}/none',
               'OWN_MANAGER': at, 'HOME': str(home), 'XDG_RUNTIME_DIR': str(run), 'DBUS_SESSION_BUS_ADDRESS': f'unix:path={run}/bus'}
        with open(pathlib.Path(at, 'manager.log'), 'w+') as log:
            manager = subprocess.Popen(['/bin/sh', '-c', f'echo $$ >{scope}/manager/cgroup.procs && exec /usr/lib/systemd/systemd --user --unit=basic.target'],
                                       env=env, stdout=log, stderr=log, start_new_session=True)
            try:
                for _ in range(200):
                    if subprocess.run(['systemctl', '--user', 'show', '-p', 'Version'], env=env, capture_output=True, timeout=30).returncode == 0:
                        break
                    time.sleep(0.1)
                else:
                    log.seek(0)
                    sys.exit(f'the manager of the tests did not start: {log.read()[-2000:]}')
                return subprocess.call(command, env=env)
            finally:
                (scope / 'manager/cgroup.kill').write_text('1')
                manager.wait()
                watch.communicate(b'over\n')


if __name__ == '__main__':
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(1))
    sys.exit(inside(sys.argv[2:]) if sys.argv[1] == '--inside' else under(sys.argv[1:]))
