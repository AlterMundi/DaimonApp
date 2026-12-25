#!/usr/bin/env python3
"""DELETE THIS once every Topic has crossed: `daimon-release status` then says `files that name a release: 0`. Owner: the Rewrite Topic.

first-crossing.py N...  takes a Topic whose files name a release to `current`, once. From then on it crosses by itself.

Before: `daimon-release use REL`, which changes nothing in a Topic whose files name another. Then ask each Topic, once, with a session request, to end
what it has in the background and to end its turn; its goal stays as it is, and goes on after. Run this with each one that did.

It stops the Topic only if deploy-topic.sh --close finds it idle (exit 3 otherwise: run it again), copies core/, writes its files with no release in
them, and starts it. When it does not open, its files are put back and the release of before is started, unless what the new one wrote cannot be read
by it: then it stays stopped, and this says so. What it had is in STATE/before-current."""
import fcntl
import os
import pathlib
import re
import shutil
import subprocess
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import releases  # noqa: E402

DEPLOY = pathlib.Path(__file__).resolve().parent / 'deploy-topic.sh'


def ctl(*args):
    return subprocess.run(['systemctl', '--user', *args], capture_output=True, text=True, timeout=120)


def cross(name):
    at = releases.STATE / f'daimon-{name}'
    old = at / 'before-current'
    with open(at / 'switch.lock', 'a') as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            return f'{name}: another act on it goes on', 4
        files = releases.files(name, at)
        if not any(releases.pinned(p.read_text()) for p in files):
            return f'{name}: its files name no release', 0
        now = releases.current()[0]
        if why := releases.not_taken(now, at):
            return f'{name}: {why}', 2

        def deploy(what):
            env = {**os.environ, 'DAIMON_CORE_RELEASES': str(releases.RELEASES), 'DAIMON_TOPIC_LOCK_FD': str(lock.fileno())}
            return subprocess.run(['/bin/bash', DEPLOY, what, name], env=env, pass_fds=(lock.fileno(),), timeout=1200).returncode
        if code := deploy('--close'):
            return f'{name}: not stopped', code
        shutil.rmtree(old, ignore_errors=True)
        old.mkdir(mode=0o700)
        for p in files:
            shutil.copy2(p, old / p.name)
        ran = re.search(re.escape(str(releases.RELEASES)) + r'/(?!current/)([^/\s"]+)/', ''.join(p.read_text() for p in files))[1]
        releases.copy_core(at, ran)
        for p in files:
            staged = at / f'{p.name}.next'
            shutil.copy2(p, staged)
            staged.write_text(releases.follows(name, p.read_text()))
        if deploy('--open') == 0:
            return f'{name}: follows `current`, on {now}', 0
        # The state of the release of before (core-3f906962) is of number 1, which it cannot say.
        blocked = releases.entry(now, 'rollback-check', at / 'entry.json', '--for', '1')
        for p in files:
            shutil.copy2(old / p.name, p)
        ctl('daemon-reload')
        if blocked.returncode:
            return f'{name}: did not open, and stays STOPPED: the release of before cannot take what {now} wrote: {blocked.stdout.strip()[-600:]}', 1
        (at / 'release.json').unlink(missing_ok=True)
        for act in ('enable', 'start'):
            ctl(act, f'daimon-{name}-relay', f'daimon-{name}')
        return f'{name}: did not open. Its files are as before, and the release of before was started: look at it', 1


if __name__ == '__main__':
    if not sys.argv[1:]:
        sys.exit(__doc__)
    worst = 0
    for topic in sys.argv[1:]:
        said, code = cross(topic)
        print(said, flush=True)
        worst = max(worst, code)
    sys.exit(worst)
