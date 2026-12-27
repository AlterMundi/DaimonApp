"""The release that serves each Topic. `current`, the link beside the releases, is the only place that names the one to serve; what a Topic has
of its own is STATE/release.json: the last release that opened there (`opened`), the last one that ran (`ran`: it wrote the store), one that is being
tried, one that did not open and is not tried again until `current` is set again, and when the last starts were (`starts`). Read by start-topic, daimon-release and the scripts that open a Topic."""
import contextlib
import fcntl
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile
import time

HOME = pathlib.Path.home()
STATE = HOME / '.local/state'
UNITS = HOME / '.config/systemd/user'
# This file is RELEASES/REL/scripts/topic/releases.py, whatever link it was read by.
RELEASES = pathlib.Path(os.environ.get('DAIMON_CORE_RELEASES') or pathlib.Path(__file__).resolve().parents[3])
COPIES = 3  # of core/ in a Topic: as the last releases that opened there left it
# Settings that a release from before the conversations of projects refuses (rollback.rs has them too), and the first STATE that knows them.
KNOWS = 2
LATER = ('projects_registry', 'project', 'project_conversations', 'project_rest_ms')
LEFT = 'left-out.json'  # those that are out of entry.json while such a release serves
MARK = '{release}'  # how a file of a Topic names the release that reads it; resolved only by that release's own programs


def current():
    """(the release that `current` names, when it was set)."""
    link = RELEASES / 'current'
    return link.resolve(strict=True).name, int(link.lstat().st_mtime)


def topics():
    """[(name, directory)] of every Topic that has served: one that runs, was closed or is down. A model, which is files that others are made from,
    never did, nor did one that did not open yet, which is of whoever opens it. One that was left stopped before any release opened here is one."""
    found = []
    for path in sorted(STATE.glob('daimon-*/entry.json')):
        at, name = path.parent, path.parent.name.removeprefix('daimon-')
        try:
            here = (UNITS / f'{at.name}.service').exists() or json.loads((at / 'opening.json').read_text())['state'] != 'gone'
            kept = record(at)
        except (OSError, ValueError, KeyError):
            here, kept = (UNITS / f'{at.name}.service').exists(), None
        if here and (at / 'core/core.sqlite').exists() and (not kept or kept.get('opened') or kept.get('refused') or (at / 'before-current').exists()):
            found.append((name, at))
    return found


def record(at):
    try:
        return json.loads((at / 'release.json').read_text())
    except FileNotFoundError:
        return {}


def keep(at, value):
    new = at / 'release.json.new'
    with open(new, 'w') as out:
        out.write(json.dumps(value) + '\n')
        out.flush()
        os.fsync(out.fileno())
    new.replace(at / 'release.json')


def copy_core(at, release):
    """What a release writes of its own, as this one left it, with the entry stopped: core/ without workspace/, which is the work of the Topic and
    has nothing of a release. In STATE/before/RELEASE, one of each and the last ones; the backup-* of before are not of here, and stay."""
    core, before, part = at / 'core', at / 'before', at / 'copying-core'
    if not core.is_dir():
        return
    for _ in range(3):
        shutil.rmtree(part, ignore_errors=True)  # one that was cut is no copy
        part.mkdir(mode=0o700)
        done = subprocess.run(['cp', '-a', *(str(p) for p in sorted(core.iterdir()) if p.name != 'workspace'), str(part)], capture_output=True, text=True)
        if not done.returncode:
            break
        time.sleep(1)  # an adapter that still ends takes its own file away
    else:
        shutil.rmtree(part, ignore_errors=True)
        raise OSError(done.stderr.strip()[-200:])
    before.mkdir(mode=0o700, exist_ok=True)
    shutil.rmtree(before / release, ignore_errors=True)
    part.rename(before / release)
    os.utime(before / release)
    for old in sorted(before.iterdir(), key=lambda p: p.stat().st_mtime)[:-COPIES]:
        shutil.rmtree(old)


def settings(at, change):
    """Changes entry.json in one step, with its mode as it is."""
    path, new = at / 'entry.json', at / 'entry.json.new'
    value = json.loads(path.read_text())
    change(value)
    shutil.copy2(path, new)
    with open(new, 'w') as out:
        out.write(json.dumps(value, ensure_ascii=False, indent=2) + '\n')
        out.flush()
        os.fsync(out.fileno())
    new.replace(path)


def left(at):
    """The LATER settings that are out of entry.json. In a file of their own, which only the two that follow write, one at a time: the record is
    written by whoever starts, by the entry and by earlier releases."""
    try:
        return json.loads((at / LEFT).read_text())
    except FileNotFoundError:
        return {}


@contextlib.contextmanager
def alone(at):
    with open(at / 'settings.lock', 'a') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        yield


def leave_out(at):
    """Takes the LATER settings out of entry.json for a release that refuses them, and says which. Their values are kept first."""
    with alone(at):
        value = json.loads((at / 'entry.json').read_text())
        if found := {k: value[k] for k in LATER if k in value}:
            new = at / f'{LEFT}.new'
            with open(os.open(new, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600), 'w') as out:
                out.write(json.dumps({**left(at), **found}) + '\n')
                out.flush()
                os.fsync(out.fileno())
            new.replace(at / LEFT)
            settings(at, lambda v: [v.pop(k) for k in found])
    return sorted(found)


def put_back(at):
    """What `leave_out` took is there again, save what somebody wrote since. It is forgotten once the file is seen to have it."""
    with alone(at):
        out = left(at)
        if out.keys() - json.loads((at / 'entry.json').read_text()).keys():
            settings(at, lambda v: v.update({k: x for k, x in out.items() if k not in v}))
            if lost := sorted(out.keys() - json.loads((at / 'entry.json').read_text()).keys()):
                raise ValueError(f'entry.json has no {", ".join(lost)}')
        (at / LEFT).unlink(missing_ok=True)


class Silent(Exception):
    """A release gave no answer: it timed out, could not run, or said what is none. That is no refusal: it is asked again."""


def state(release, at):
    """The STATE that a release says of itself, or None. Asked twice, as an answer may fail once."""
    for _ in range(2):
        try:
            return json.loads(entry(release, 'takes-over', at / 'entry.json', tmp=at).stdout)['state']
        except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError):
            pass
    return None


def fit(at, ran, release):
    """entry.json has the LATER settings where `release`, which is to serve, knows them, and not where it does not. (Whether it is one that does not,
    why it is not to serve so): one that may know them would serve without an error where they could not be put back, with the work of a project and
    not its binding. One that refuses settings that are there says so itself when it is asked with that file
    (`ready`), and the one that `ran` last is not stopped for want of an answer."""
    known, why = state(release, at), ''
    try:
        if known is not None:
            (leave_out if known < KNOWS else put_back)(at)
        out = sorted(left(at))
    except (OSError, ValueError, TypeError) as e:
        why, out = f' ({type(e).__name__}: {e})'[:200], LATER
        print(f'entry.json is left as it is{why}', file=sys.stderr)
    if known is not None and known < KNOWS:
        return True, None
    if not out or known is None and ran == release:
        return False, None
    if known is None:
        raise Silent(f'{release} does not say whether it knows the settings of projects')
    return False, f'the settings of projects ({", ".join(out)}) could not be put back for {release}{why}'


def concerns(at):
    """Whether there are any of the LATER settings, here or left out."""
    return (at / LEFT).exists() or holds(at)


def holds(at):
    """Whether any of the LATER settings are in entry.json."""
    try:
        return any(k in json.loads((at / 'entry.json').read_text()) for k in LATER)
    except (OSError, ValueError, TypeError):
        return False


def names(what, now):
    """Whether this part of a record is of the `current` of `now`: the same release, set at the same moment."""
    return bool(what) and (what['release'], what['since']) == now


def entry(release, *args, tmp=None, seconds=300):
    env = {**os.environ, **({'TMPDIR': str(tmp)} if tmp else {})}
    return subprocess.run([str(RELEASES / release / 'bin/daimon-entry'), *map(str, args)], capture_output=True, text=True, timeout=seconds, env=env)


@contextlib.contextmanager
def as_for(known, at, tmp):
    """The configuration of this Topic as a release that says `known` of itself is to have it (`fit`, once it is to serve): nothing changes now."""
    value = json.loads((at / 'entry.json').read_text())
    then = {k: v for k, v in value.items() if k not in LATER} if known < KNOWS else {**left(at), **value}
    if then == value:
        yield at / 'entry.json'
        return
    with tempfile.TemporaryDirectory(dir=tmp) as private:
        path = pathlib.Path(private) / 'entry.json'
        path.write_text(json.dumps(then))
        yield path


def left_by(wrote, path, state, tmp):
    """What `wrote` says that it left. One that refuses the LATER settings, which are there for the release after it, is asked without them: they say
    nothing of the store."""
    def ask(path):
        done = entry(wrote, 'rollback-check', path, '--for', state, tmp=tmp)
        return json.loads(done.stdout), done
    said, done = ask(path)
    value = json.loads(path.read_text()) if said.get('error') else {}
    if not any(k in value for k in LATER):
        return said, done
    with tempfile.TemporaryDirectory(dir=tmp) as private:
        path = pathlib.Path(private) / 'entry.json'
        path.write_text(json.dumps({k: v for k, v in value.items() if k not in LATER}))
        return ask(path)


def not_taken(release, at, wrote=None, tmp=None, actual=False):
    """Why `release` cannot serve this Topic, or None. It reads the Topic itself, and starts nothing. `wrote`, the release that served it
    until now, says besides whether it left what the other would read wrong without an error; that is asked with its entry stopped, or where only
    what stays there counts. `actual`: of the configuration that is there, which is what it starts with, and not as it could be made (`ready`); no
    answer is then `Silent`, unless one of them said no."""
    why = []
    try:
        done = entry(release, 'takes-over', at / 'entry.json', tmp=tmp)
        said = json.loads(done.stdout)
        with contextlib.nullcontext(at / 'entry.json') if actual else as_for(said['state'], at, tmp) as path:
            if path != at / 'entry.json':
                done = entry(release, 'takes-over', path, tmp=tmp)
                said = json.loads(done.stdout)
            if done.returncode or not said['ok']:
                why.append(f'{release} does not read this Topic: {said["error"]}')
            if wrote and wrote != release:
                said, done = left_by(wrote, path, said['state'], tmp)
                if done.returncode or not said['ok']:
                    named = '; '.join(said.get('blockers') or ()).replace(str(path), str(at / 'entry.json'))
                    why.append(f'{wrote} left what {release} cannot take: ' + (said.get('error') or named))
    except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError) as e:
        unknown = f'whether {release} takes this Topic cannot be known: {type(e).__name__}'
        if actual and not why:
            raise Silent(unknown) from e
        why.append(unknown)
    return '. '.join(why) or None


def ready(release, at, ran):
    """entry.json is made fit for `release` (`fit`), and that release then reads the Topic with that very file: (whether it is one from before the
    LATER settings, why it is not to start). A no is asked for twice. No answer is `Silent`, at once: whoever starts it asks again later."""
    for _ in range(2):
        old, why = fit(at, ran, release)
        why = why or not_taken(release, at, wrote=ran, tmp=at, actual=True)
        if not why:
            break
    return old, why


def lists(value):
    """The lists of MCP servers that a configuration names."""
    adapters = [value.get('adapter'), *(value.get('adapters') or {}).values()]
    return [pathlib.Path(a['mcp_servers']) for a in adapters if isinstance(a, dict) and a.get('mcp_servers')]


def files(name, at):
    """The files of a Topic that could name a release."""
    found = [at / 'entry.json', *(UNITS / f'daimon-{name}{u}.service' for u in ('', '-relay'))]
    return [p for p in (*found, *lists(json.loads(found[0].read_text()))) if p.exists()]


def pinned(text):
    """Whether a file names a release: one that `current` does not reach."""
    return bool(re.search(re.escape(str(RELEASES)) + r'/(?!current/)[^/\s"]+/', text))


def follows(name, text):
    """A file of Topic `name` with no release in it. A unit starts by start-topic; any other file has the mark."""
    here = re.escape(str(RELEASES)) + r'/[^/\s"]+/'
    if '[Service]' not in text:
        return re.sub(here, f'{MARK}/', text)
    start = f'{RELEASES}/current/scripts/topic/start-topic {name}'
    text = re.sub(re.escape(start.removesuffix(name)) + r'\S+', start, text)
    text = re.sub(here + r'scripts/telegram_relay\.py', f'{start} relay', text)
    text = re.sub(r'(?m)^ExecStart=' + here + r'bin/daimon-entry .*$', f'ExecStart=/usr/bin/python3 -I {start}', text)
    if f'{start} relay' not in text and 'RestartForceExitStatus' not in text:
        # The entry ends with 75 to be started again by `current`.
        text = re.sub(r'(?m)^Restart=.*\n', '', text)
        text = text.replace('[Service]\n', '[Service]\nRestart=on-failure\nRestartSec=2\nRestartForceExitStatus=75\nSuccessExitStatus=75\n')
    return text


if __name__ == '__main__':
    # `releases.py put-back DIRECTORY`: the entry of a release that knows the LATER settings, before it reads them (crossing.rs).
    if sys.argv[1:2] != ['put-back'] or len(sys.argv) != 3:
        sys.exit('usage: releases.py put-back DIRECTORY')
    put_back(pathlib.Path(sys.argv[2]))
