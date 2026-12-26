#!/usr/bin/env python3
"""DELETE THIS once every Topic has crossed: `daimon-release status` then says `files that name a release: 0`. Owner: the Rewrite Topic.

first-crossing.py N...         takes a Topic whose files name a release to `current`, once. From then on it crosses by itself
first-crossing.py --back N...  the way back of that: its files as they were, on the release that they name, if that one can take its store

Before: `daimon-release use REL`, which changes nothing in a Topic whose files name another. Then ask each Topic, once, with a session request, to end
what it has in the background and to end its turn; its goal stays as it is, and goes on after. Run this with each one that did.

First of all the timer's unit that opens new Topics is made to follow `current`: the opener of before does not read files that name no release.

It stops the Topic only if deploy-topic.sh --close finds it idle (exit 3 otherwise: run it again), copies core/, writes its files with no release in
them, and starts it. When that fails at any step, its files are put back and the release of before is started, unless what the new one wrote cannot be
read by it: then it stays stopped, and this and `daimon-release status` say so. A unit of before that names `current` is put back with the release that
entry.json names in its place: `current` is another one by then. That the release of before runs is looked at, not supposed. What it had is in STATE/before-current. Cut in the middle, run it again: it goes on."""
import fcntl
import os
import pathlib
import re
import shutil
import signal
import subprocess
import sys
import time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import releases  # noqa: E402

DEPLOY = pathlib.Path(__file__).resolve().parent / 'deploy-topic.sh'
OPENER = releases.UNITS / 'daimon-open-topic.service'


def ctl(*args):
    return subprocess.run(['systemctl', '--user', *args], capture_output=True, text=True, timeout=120)


def put(path, text):
    """A file whole or not at all."""
    new = path.with_name(path.name + '.new')
    new.write_text(text)
    if path.exists():
        shutil.copymode(path, new)
    new.replace(path)


def opener():
    """What opens new Topics runs from `current`. A tick at work ends as it began: the next one is of the other."""
    if not OPENER.exists():
        return
    text = OPENER.read_text()
    now = re.sub(re.escape(str(releases.RELEASES)) + r'/[^/\s"]+/scripts/topic/open_topic\.py', f'{releases.RELEASES}/current/scripts/topic/open_topic.py', text)
    if now != text:
        put(OPENER, now)
        print('what opens new Topics follows `current`', flush=True)
    ctl('daemon-reload')


class Topic:
    def __init__(self, name, lock):
        self.name, self.lock = name, lock
        self.at = releases.STATE / f'daimon-{name}'
        self.units = (f'daimon-{name}-relay', f'daimon-{name}')
        self.old = self.at / 'before-current'  # its files before all this, all of them or none

    def files(self):
        return releases.files(self.name, self.at)

    def pinned(self):
        return any(releases.pinned(p.read_text()) for p in self.files())

    def runs(self):
        return ctl('show', '-p', 'MainPID', '--value', self.units[1]).stdout.strip() not in ('', '0')

    def deploy(self, what):
        env = {**os.environ, 'DAIMON_CORE_RELEASES': str(releases.RELEASES), 'DAIMON_TOPIC_LOCK_FD': str(self.lock.fileno())}
        return subprocess.run(['/bin/bash', DEPLOY, what, self.name], env=env, pass_fds=(self.lock.fileno(),), timeout=1200).returncode

    def forward(self):
        now = releases.current()[0]
        if not self.pinned() and (releases.record(self.at).get('opened') or not self.old.exists()):
            return f'{self.name}: its files name no release', 0
        if not self.runs() and not self.old.exists():
            return f'{self.name}: it does not run, and nothing was changed: start it first', 3
        if why := releases.not_taken(now, self.at):
            return self.back(why) if self.old.exists() else (f'{self.name}: {why}', 2)
        if closes := self.runs() and self.pinned():
            self.keep()  # nothing was stopped yet: if it cannot be, the Topic goes on as it is
        try:
            if closes:
                if code := self.deploy('--close'):
                    shutil.rmtree(self.old)
                    return f'{self.name}: not stopped', code
            ctl('enable', *self.units)  # a host that starts again in the middle of this starts it
            if not self.runs():
                if kept := releases.record(self.at):  # one that was left stopped is tried again
                    kept.pop('refused', None)
                    releases.keep(self.at, kept)
                else:  # no other release ran here yet
                    releases.copy_core(self.at, self.before())
                for p in self.old.iterdir():
                    staged = self.at / f'{p.name}.next'
                    shutil.copy2(p, staged)
                    staged.write_text(releases.follows(self.name, p.read_text()))
            if self.deploy('--open') == 0:
                return f'{self.name}: follows `current`, on {now}', 0
            return self.back(f'{now} did not open')
        except BaseException as e:  # whatever it was, the Topic is not left stopped
            done = self.back(f'{type(e).__name__}: {e}'[:300])
            if isinstance(e, Exception):
                return done
            print(done[0], flush=True)
            raise

    def keep(self):
        new = self.at / 'before-current.new'
        shutil.rmtree(new, ignore_errors=True)
        new.mkdir(mode=0o700)
        for p in self.files():
            shutil.copy2(p, new / p.name)
        shutil.rmtree(self.old, ignore_errors=True)
        new.rename(self.old)

    def before(self):
        """The release that its files named: the one of entry.json first."""
        found = sorted(self.old.iterdir(), key=lambda p: (p.name != 'entry.json', p.name))
        return re.search(re.escape(str(releases.RELEASES)) + r'/(?!current/)([^/\s"]+)/', ''.join(p.read_text() for p in found))[1]

    def programs(self, release):
        """Whether its relay and its entry run, and are of this release."""
        for unit, program in zip(self.units, ('scripts/telegram_relay.py', 'bin/daimon-entry'), strict=True):
            pid = ctl('show', '-p', 'MainPID', '--value', unit).stdout.strip()
            try:
                line = pathlib.Path(f'/proc/{pid}/cmdline').read_text().split('\0')
            except OSError:
                return False
            if str(releases.RELEASES / release / program) not in line:
                return False
        return True

    def back(self, why):
        """Its files as they were, and the release of before."""
        ctl('stop', *self.units)
        before = self.before()
        if kept := releases.record(self.at):  # another ran here
            # The state of the release of before (core-3f906962) is of number 1, which it cannot say.
            asked = releases.entry(kept.get('ran') or releases.current()[0], 'rollback-check', self.at / 'entry.json', '--for', '1')
            if asked.returncode:
                now = releases.current()
                releases.keep(self.at, {**kept, 'refused': {'release': now[0], 'since': now[1], 'why': f'{why}. The release of before cannot take it', 'stopped': True}})
                return f'{self.name}: {why}. It stays STOPPED: the release of before cannot take what the other wrote: {asked.stdout.strip()[-600:]}', 1
        for p in (*self.files(), *(releases.UNITS / f'{u}.service' for u in self.units)):
            put(p, (self.old / p.name).read_text().replace(f'{releases.RELEASES}/current/', f'{releases.RELEASES}/{before}/'))
        for p in self.at.glob('*.next'):
            p.unlink()
        ctl('daemon-reload')
        (self.at / 'release.json').unlink(missing_ok=True)
        ctl('reset-failed', *self.units)
        for act in ('enable', 'start'):
            ctl(act, *self.units)
        until, seen = time.monotonic() + 60, 0
        while seen < 5 and time.monotonic() < until:  # one that is started again and again does not run
            time.sleep(1)
            seen = seen + 1 if self.programs(before) else 0
        if seen < 5:
            return f'{self.name}: {why}. Its files are as before, but {before} does NOT run: look at the logs of its units', 1
        shutil.rmtree(self.old)
        return f'{self.name}: {why}. Its files are as before, and {before} runs', 1

    def undo(self):
        if not self.old.exists():
            return f'{self.name}: it did not cross by this: nothing to go back to', 2
        if self.runs() and (code := self.deploy('--close')):
            return f'{self.name}: not stopped', code
        said, _ = self.back('asked to go back')
        return said, int(not said.endswith(' runs'))


def act(name, back):
    if not (releases.STATE / f'daimon-{name}/core/core.sqlite').exists():
        return f'{name}: a model or no Topic: it never ran, and nothing has to cross', 0
    with open(releases.STATE / f'daimon-{name}/switch.lock', 'a') as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            return f'{name}: another act on it goes on', 4
        topic = Topic(name, lock)
        return topic.undo() if back else topic.forward()


def main(names):
    back = names[:1] == ['--back']
    if not (names := names[back:]):
        sys.exit(__doc__)
    signal.signal(signal.SIGTERM, lambda *_: sys.exit('it was told to end'))
    worst = 0
    if not back:
        if not (releases.RELEASES / 'current/scripts/topic/start-topic').is_file():
            sys.exit('`current` is of before all this: daimon-release use REL comes first')
        opener()
    for name in names:
        try:
            said, code = act(name, back)
        except Exception as e:  # noqa: BLE001 - one that breaks does not hold the others
            said, code = f'{name}: {type(e).__name__}: {e}. Run this again with it', 1
        print(said, flush=True)
        worst = max(worst, code)
    return worst


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
