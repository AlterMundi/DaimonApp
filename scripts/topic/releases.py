"""The release that serves each Topic. `current`, the link beside the releases, is the only place that names the one to serve; what a Topic has
of its own is STATE/release.json: the last release that opened there (`opened`), the last one that ran (`ran`: it wrote the store), one that is being
tried, one that did not open and is not tried again until `current` is set again, and when the last starts were (`starts`). Read by start-topic, daimon-release and the scripts that open a Topic."""
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys
import time

HOME = pathlib.Path.home()
STATE = HOME / '.local/state'
UNITS = HOME / '.config/systemd/user'
# This file is RELEASES/REL/scripts/topic/releases.py, whatever link it was read by.
RELEASES = pathlib.Path(os.environ.get('DAIMON_CORE_RELEASES') or pathlib.Path(__file__).resolve().parents[3])
COPIES = 3  # of core/ in a Topic: as the last releases that opened there left it
WAITS = 10  # seconds between two questions, while only time is in the way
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


def state(unit):
    """`up`, `down` or `between`: the one place that says of a unit that it is down. A main process of 0 does not: it is so too between two starts,
    and the next one takes work at once. Down is inactive or failed with no job in the queue; what cannot be read is not down."""
    try:
        done = subprocess.run(['systemctl', '--user', 'show', '-p', 'ActiveState', '-p', 'MainPID', '-p', 'Job', unit], capture_output=True, text=True, timeout=60)
    except subprocess.TimeoutExpired:
        return 'between'
    said = dict(line.split('=', 1) for line in done.stdout.splitlines() if '=' in line)
    runs, job = said.get('MainPID', '0') != '0', said.get('Job', '') not in ('', '0')
    if done.returncode or job:
        return 'between'
    if said.get('ActiveState') in ('inactive', 'failed') and not runs:
        return 'down'
    return 'up' if said.get('ActiveState') == 'active' and runs else 'between'


def names(what, now):
    """Whether this part of a record is of the `current` of `now`: the same release, set at the same moment."""
    return bool(what) and (what['release'], what['since']) == now


def entry(release, *args, tmp=None, seconds=300):
    env = {**os.environ, **({'TMPDIR': str(tmp)} if tmp else {})}
    return subprocess.run([str(RELEASES / release / 'bin/daimon-entry'), *map(str, args)], capture_output=True, text=True, timeout=seconds, env=env)


def left_by(wrote, at, state, tmp):
    """What `wrote` says that it left."""
    done = entry(wrote, 'rollback-check', at / 'entry.json', '--for', state, tmp=tmp)
    return json.loads(done.stdout), done


def not_taken(release, at, wrote=None, tmp=None):
    """Why `release` cannot serve this Topic as it is, or None. It reads the Topic itself, and starts nothing. `wrote`, the release that served it
    until now, says besides whether it left what the other would read wrong without an error; that is asked with its entry stopped. Where only time
    is in the way (`until`: the person paused everything), it is waited for: that is no reason to give up a release."""
    try:
        done = entry(release, 'takes-over', at / 'entry.json', tmp=tmp)
        said = json.loads(done.stdout)
        if done.returncode or not said['ok']:
            return f'{release} does not read this Topic: {said["error"]}'
        if wrote and wrote != release:
            state = said['state']
            said, done = left_by(wrote, at, state, tmp)
            while 'until' in said:  # also one that is over by now: that is another answer
                time.sleep(min(WAITS, max(0.1, said['until'] / 1000 - time.time())))
                said, done = left_by(wrote, at, state, tmp)
            if done.returncode or not said['ok']:
                return f'{wrote} left what {release} cannot take: ' + (said.get('error') or '; '.join(said['blockers']))
    except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError) as e:
        return f'whether {release} takes this Topic cannot be known: {type(e).__name__}'
    return None


def held_until(release, at, tmp=None):
    """Until when, in seconds, this Topic does not cross to `release` because the person paused everything and that one would go on; or None."""
    try:
        kept = record(at)
        ran = kept.get('ran') or kept.get('opened')
        if ran in (None, release):
            return None
        said, _ = left_by(ran, at, json.loads(entry(release, 'takes-over', at / 'entry.json', tmp=tmp).stdout)['state'], tmp)
        return said['until'] / 1000 if 'until' in said else None
    except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError):
        return None  # `status` says what each one waits for


def lists(value):
    """The lists of MCP servers that a configuration names."""
    adapters = [value.get('adapter'), *(value.get('adapters') or {}).values()]
    return [pathlib.Path(a['mcp_servers']) for a in adapters if isinstance(a, dict) and a.get('mcp_servers')]


def files(name, at):
    """The files of a Topic that could name a release."""
    found = [at / 'entry.json', *(UNITS / f'daimon-{name}{u}.service' for u in ('', '-relay'))]
    return [p for p in (*found, *lists(json.loads(found[0].read_text()))) if p.exists()]


def pinned(text):
    """The release that a file names, or None: one that `current` does not reach."""
    found = re.search(re.escape(str(RELEASES)) + r'/(?!current/)([^/\s"]+)/', text)
    return found and found[1]


def half(name, at):
    """{unit: its text} of the units of a Topic that name `current` themselves while its configuration names a release, with that one in its place:
    started again they would run the next release on the files of this one. A unit of start-topic is not of these."""
    release, found = pinned((at / 'entry.json').read_text()), {}
    for unit in (UNITS / f'daimon-{name}{u}.service' for u in ('', '-relay')) if release else ():
        text = unit.read_text() if unit.exists() else ''
        if f'{RELEASES}/current/' in text and 'scripts/topic/start-topic' not in text:
            found[unit] = text.replace(f'{RELEASES}/current/', f'{RELEASES}/{release}/')
    return found


def put(path, text):
    """A file whole or not at all."""
    new = path.with_name(path.name + '.new')
    new.write_text(text)
    if path.exists():
        shutil.copymode(path, new)
    new.replace(path)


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


if __name__ == '__main__':  # releases.py state UNIT, for deploy-topic.sh
    print(state(sys.argv[2]))
