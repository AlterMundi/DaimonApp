#!/usr/bin/env python3
"""DELETE THIS once every Topic has crossed: `daimon-release status` then says `files that name a release: 0`. Owner: the Rewrite Topic.

first-crossing.py N...         takes a Topic whose files name a release to `current`, once. From then on it crosses by itself
first-crossing.py --back N...  the way back of that: its files as they were, on the release that they name, if that one can take its store

Before: `daimon-release use REL`, which changes nothing in a Topic whose files name another. Then ask each Topic, once, with a session request, to end
what it has in the background and to end its turn; its goal stays as it is, and goes on after. Run this with each one that did.

First of all the timer's unit that opens new Topics is made to follow `current`: the opener of before does not read files that name no release.

It stops the Topic only if deploy-topic.sh --close finds it idle (exit 3 otherwise: run it again), copies core/, writes its files with no release in
them, and starts it. When that fails at any step, its files are put back and the release of before is started, unless what the new one wrote cannot be
read by it: then it stays stopped, and this and `daimon-release status` say so. The new one may have taken work by then: it is stopped only with nothing
in its hands (deploy-topic.sh --halt), and otherwise left as it is, exit 3: run it again, which looks at it anew. Exit 5: it is not known
whether it stopped; run it again too. No file is written before both units
are down. Told to end (TERM), it comes to the end of the stop or of the way back that goes on: before the Topic was stopped nothing is, after it the
Topic is put back. A unit of before that names `current` is put back with the release that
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


TOLD = []  # to end, by a signal: looked at where nothing is left in the middle


def ctl(*args):
    return subprocess.run(['systemctl', '--user', *args], capture_output=True, text=True, timeout=120)


def show(what, unit):
    done = ctl('show', '-p', what, '--value', unit)
    if done.returncode:
        raise OSError(f'systemctl does not say the {what} of {unit}')
    return done.stdout.strip()


def opener():
    """What opens new Topics runs from `current`. A tick at work ends as it began: the next one is of the other."""
    if not OPENER.exists():
        return
    text = OPENER.read_text()
    now = re.sub(re.escape(str(releases.RELEASES)) + r'/[^/\s"]+/scripts/topic/open_topic\.py', f'{releases.RELEASES}/current/scripts/topic/open_topic.py', text)
    if now != text:
        releases.put(OPENER, now)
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

    def closes(self):
        """A stop that was asked and whose asker ended (deploy-topic.sh) comes to its end first: whether it did not, in its time."""
        until = time.monotonic() + 200
        while (closes := releases.state(f'closing-daimon-{self.name}') != 'down') and time.monotonic() < until:
            time.sleep(1)
        return closes

    def runs(self):
        """Or is about to: only what is down is written under."""
        return self.closes() or releases.state(self.units[1]) != 'down'

    def deploy(self, what):
        env = {**os.environ, 'DAIMON_CORE_RELEASES': str(releases.RELEASES), 'DAIMON_TOPIC_LOCK_FD': str(self.lock.fileno())}
        with subprocess.Popen(['/bin/bash', DEPLOY, what, self.name], env=env, pass_fds=(self.lock.fileno(),)) as p:
            until = time.monotonic() + 1200
            while p.poll() is None:  # an opening is only looked at: that ends at once
                if time.monotonic() > until or (TOLD and what == '--open'):
                    p.kill()
                time.sleep(0.2)
        return p.returncode if p.returncode >= 0 else 1  # one that a signal ended says nothing

    def forward(self):
        now = releases.current()[0]
        if not self.pinned() and (releases.record(self.at).get('opened') or not self.old.exists()):
            return f'{self.name}: its files name no release', 0
        if not self.runs() and not self.old.exists():
            return f'{self.name}: it does not run, and nothing was changed: start it first', 3
        if why := releases.not_taken(now, self.at):
            return self.back(why) if self.old.exists() else (f'{self.name}: {why}', 2)
        try:
            if self.runs() and self.pinned():
                self.keep()
                code = self.deploy('--close')
                if code == 5 or self.closes():  # what was kept stays: the next run goes on from what it finds
                    return f'{self.name}: it is not known whether it stopped, and no file was changed. Run this again with it', 5
                if self.runs():  # whatever it says or became of it: nothing was stopped, and there is nothing to undo
                    shutil.rmtree(self.old)
                    return f'{self.name}: not stopped' + (', and nothing was changed: it was told to end' if TOLD else ''), code or 1
                if code:
                    return self.back(f'its stop was cut ({code})')
            if TOLD:
                return self.back('it was told to end')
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
            return self.back('it was told to end' if TOLD else f'{now} did not open')
        except Exception as e:  # noqa: BLE001 - whatever it was, the Topic is not left stopped
            if self.runs() and self.pinned():
                raise  # as it was
            return self.back(f'{type(e).__name__}: {e}'[:300])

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
        return releases.pinned(''.join(p.read_text() for p in found))

    def programs(self, release):
        """The processes of its relay and its entry, where both are of this release."""
        found = []
        for unit, program in zip(self.units, ('scripts/telegram_relay.py', 'bin/daimon-entry'), strict=True):
            found.append(show('MainPID', unit))
            try:
                line = pathlib.Path(f'/proc/{found[-1]}/cmdline').read_text().split('\0')
            except OSError:
                return None
            if str(releases.RELEASES / release / program) not in line:
                return None
        return found

    def back(self, why):
        """Its files as they were, and the release of before: once both units are down, with nothing cut."""
        if code := self.deploy('--halt'):
            return f'{self.name}: {why}. NOT put back, and no file was changed: ' + ('it has work in hand, which is not cut. Run this again with it' if code == 3
                                                                                      else 'it is not known whether it stopped. Run this again with it' if code == 5 else 'it could not be stopped'), code
        before = self.before()
        if kept := releases.record(self.at):  # another ran here
            # The state of the release of before (core-3f906962) is of number 1, which it cannot say.
            asked = releases.entry(kept.get('ran') or releases.current()[0], 'rollback-check', self.at / 'entry.json', '--for', '1')
            if asked.returncode:
                now = releases.current()
                releases.keep(self.at, {**kept, 'refused': {'release': now[0], 'since': now[1], 'why': f'{why}. The release of before cannot take it', 'stopped': True}})
                return f'{self.name}: {why}. It stays STOPPED: the release of before cannot take what the other wrote: {asked.stdout.strip()[-600:]}', 1
        for p in (*self.files(), *(releases.UNITS / f'{u}.service' for u in self.units)):
            releases.put(p, (self.old / p.name).read_text().replace(f'{releases.RELEASES}/current/', f'{releases.RELEASES}/{before}/'))
        for p in self.at.glob('*.next'):
            p.unlink()
        ctl('daemon-reload')
        (self.at / 'release.json').unlink(missing_ok=True)
        ctl('reset-failed', *self.units)
        ctl('enable', *self.units)
        ctl('start', *self.units)
        until, seen, last = time.monotonic() + 60, 0, None
        while seen < 5 and time.monotonic() < until:  # the same two processes for 5 s: one that is started again and again does not run
            time.sleep(1)
            now = self.programs(before)
            seen, last = seen + 1 if now and now == last else 0, now
        if seen < 5:
            return f'{self.name}: {why}. Its files are as before, but {before} does NOT run: look at the logs of its units', 1
        shutil.rmtree(self.old)
        return f'{self.name}: {why}. Its files are as before, and {before} runs', 1

    def undo(self):
        if not self.old.exists():
            return f'{self.name}: it did not cross by this: nothing to go back to', 2
        said, code = self.back('asked to go back')
        return said, 0 if said.endswith(' runs') else code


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
    for s in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
        signal.signal(s, lambda *_: TOLD.append(True))
    worst = 0
    if not back:
        if not (releases.RELEASES / 'current/scripts/topic/start-topic').is_file():
            sys.exit('`current` is of before all this: daimon-release use REL comes first')
        opener()
    for name in names:
        if TOLD:
            print(f'{name}: not begun: it was told to end', flush=True)
            worst = max(worst, 1)
            continue
        try:
            said, code = act(name, back)
        except Exception as e:  # noqa: BLE001 - one that breaks does not hold the others
            said, code = f'{name}: {type(e).__name__}: {e}. Run this again with it', 1
        print(said, flush=True)
        worst = max(worst, code)
    return worst


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
