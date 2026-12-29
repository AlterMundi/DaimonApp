"""The release that serves each Topic. `current`, the link beside the releases, is the only place that names the one to serve; what a Topic has
of its own is STATE/release.json: the last release that opened there (`opened`), the last one that ran (`ran`: it wrote the store), one that is being
tried, one that did not open and is not tried again until `current` is set again (`refused`: the one before goes on), when the last starts were
(`starts`), and that nothing could start and why (`silent`), and what was said of that (`said`). Read by start-topic, daimon-release and the scripts that open a Topic."""
import fcntl
import http.client
import json
import os
import pathlib
import re
import shutil
import socket
import subprocess
import sys
import time
import urllib.error
import urllib.request

HOME = pathlib.Path.home()
STATE = HOME / '.local/state'
UNITS = HOME / '.config/systemd/user'
# This file is RELEASES/REL/scripts/topic/releases.py, whatever link it was read by.
RELEASES = pathlib.Path(os.environ.get('DAIMON_CORE_RELEASES') or pathlib.Path(__file__).resolve().parents[3])
ANSWERS = 60  # seconds for an answer (docs/core-rewrite-entry.md, One pointer, has the measure)
COPIES = 3  # of core/ in a Topic: as the last releases that opened there left it
LOOKS = 3  # PROJECTS of crates/daimon-entry/src/rollback.rs: the first number whose `rollback-check` may write, and takes `--look`
WAITS = 10  # seconds between two questions, while only time is in the way
TOLD = {False: 'The person was not told yet', True: 'The person was told', 'unknown': 'It is not known whether the person was told',
        'refused': 'The person was NOT told: Telegram refuses it'}  # of a Topic that is down with no release that answers (`silent`)
MARK = '{release}'  # how a file of a Topic names the release that reads it; resolved only by that release's own programs


def carried(gateway):
    """The releases that a Gateway release carries, by name: of its own commit and of those before it. One built before it had the file `holds` is
    known to carry only its own."""
    commits = [json.loads((gateway / 'release.json').read_text())['commit']]
    try:
        commits += (gateway / 'holds').read_text().split()
    except FileNotFoundError:
        pass
    return {f'core-{c[:8]}' for c in commits}


def past_the_gateway(release):
    """Why the Gateway here does not carry `release`, or None: a new core with an earlier Gateway is the one state that never is. RELEASES/gateway is the
    folder of its releases: `current` is the one that worked last, and `next` lists every other that could still be started, while there is one: that
    of a change that goes on or was cut, first, and what the running process and its unit name. All of them have to. Whoever changes the Gateway
    writes `next` before anything else, and `current` before it takes `next` away: read in this order, one that goes on is seen without a lock."""
    at = RELEASES / 'gateway'
    if not at.is_symlink():
        return None  # no Gateway of this tool here
    try:
        going = (at / 'next').read_text().split()
    except FileNotFoundError:
        going = []
    if not (at / 'current').is_symlink():
        return f'no Gateway is known to work here ({at}/current)'
    for gateway in (at / 'current', *(at / tag for tag in going)):
        if release not in carried(gateway):
            return (f'the Gateway {gateway.resolve().name}{"" if gateway.is_symlink() else ", which can still be started here,"} is of before {release} '
                    'or not known to carry it: the Gateway goes up first')
    return None


LOCK_FD = 'DAIMON_CORE_LOCK_FD'


class Busy(OSError):
    """Another act that chooses a core or a Gateway goes on."""


def alone():
    """RELEASES/use.lock/held, open and locked: one act at a time chooses a core or the Gateway of this body, from its first look to its last effect.
    Whoever asks this program within such an act gives it that very file (LOCK_FD): then it is held until the last of them has ended."""
    path, given = RELEASES / 'use.lock/held', os.environ.get(LOCK_FD)
    before = None if given else lock_place(RELEASES / 'use.lock', command)
    lock = os.fdopen(int(given), 'a', closefd=False) if given else open(path, 'a')  # noqa: SIM115 - whoever asks holds it
    if given and not os.path.samestat(os.fstat(lock.fileno()), path.stat()):
        raise Busy(f'{LOCK_FD} is not {path}')
    locked(lock)
    lock.before = before  # as long as this one
    return lock


def locked(lock):
    try:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        lock.close()
        raise Busy(f'another change of the core or of the Gateway goes on ({lock.name} is held)') from None


def command(at):
    """This `daimon-release`, with its rule, in AT/scripts/topic: beside the releases, so that there is one to choose with whatever `current` is."""
    to = at / 'scripts/topic'
    to.mkdir(parents=True, exist_ok=True)
    for name in ('daimon-release', 'releases.py'):
        shutil.copy2(pathlib.Path(__file__).resolve().parent / name, to)


def lock_place(at, fill=lambda _: None):
    """AT is a folder, with what FILL puts there. In releases from before past_the_gateway it was the lock itself, a file: their `daimon-release use`
    (use.lock) asks nothing of the Gateway, nor their daimon_deploy.py (.deploy.lock) of the core. With a folder there they end as they take it, with
    nothing changed, also where `current` is one of them: in that same moment use.lock has the `command` to go on with. The file of before, held,
    where there was one."""
    before = None
    while not at.is_dir():
        if at.exists():
            before = open(at, 'a')  # noqa: SIM115 - whoever asks holds it: one of these goes on, or none does until this act has ended
            locked(before)
            at.unlink()
        new = at.with_name(f'.{at.name.strip(".")}.{os.getpid()}')
        new.mkdir(mode=0o700, exist_ok=True)
        (new / 'held').touch()
        fill(new)
        try:
            new.rename(at)
        except OSError:  # another one came first
            shutil.rmtree(new)
    return before


def current():
    """(the release that `current` names, when it was set)."""
    link = RELEASES / 'current'
    return link.resolve(strict=True).name, int(link.lstat().st_mtime)


def topics():
    """[(name, directory)] of every Topic that has served: one that runs, was closed or is down. A model, which is files that others are made from,
    never did, nor did one that did not open yet, which is of whoever opens it. One that no release could take before any opened here is one."""
    found = []
    for path in sorted(STATE.glob('daimon-*/entry.json')):
        at, name = path.parent, path.parent.name.removeprefix('daimon-')
        try:
            here = (UNITS / f'{at.name}.service').exists() or json.loads((at / 'opening.json').read_text())['state'] != 'gone'
            kept = record(at)
        except (OSError, ValueError, KeyError):
            here, kept = (UNITS / f'{at.name}.service').exists(), None
        if here and (at / 'core/core.sqlite').exists() and (not kept or kept.get('opened') or kept.get('refused') or kept.get('silent')):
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


class Silent(Exception):
    """Not known: a release gave no answer in time, could not run or look, or said what is none. It is no refusal, and is asked again."""


def says(release, what, at, *args, tmp=None):
    """(why not, or None; its answer): one question to a release about a Topic, whose answer is whole or none. That a release
    could not look is not known: only what it proved says no, which is `incompatible` with its error, or the list of what it left there."""
    try:
        done = entry(release, what, at / 'entry.json', *args, tmp=tmp, seconds=ANSWERS)
        said = json.loads(done.stdout)
        problem = said.get('error') or 'what it says is no answer'
        if what == 'takes-over':
            no = said['ok'] is False
            left, known = [said['error']] if no else [], type(said['state']) is int and (said.get('incompatible') is True if no else not said.get('error'))
            if no and 'incompatible' not in said:
                # A bridge: releases from before that field give a busy store and a real no alike. It goes away when none that is installed is older
                # than the one that writes the field; without it such an answer is malformed, which is not known either.
                problem = f'{problem}. It is of before a release said whether that is for good'
        else:
            left, known = said.get('blockers'), not said.get('error') and type(said.get('until', 0)) is int
        if known and type(left) is list and all(type(w) is str and w.strip() for w in left) and said['ok'] is (done.returncode == 0) is (not left):
            return '; '.join(left) or None, said
    except (OSError, ValueError, KeyError, TypeError, AttributeError, subprocess.SubprocessError) as e:
        problem = type(e).__name__
    raise Silent(f'{release} does not answer whether this Topic can go to another release ({what}: {problem})')


def takes(release, at, wrote=None, tmp=None):
    """(why `release` cannot serve this Topic as it is, or None; which of the two says so). It reads the Topic itself, and starts nothing. `wrote`,
    the release that served it until now, says besides whether it left what the other would read wrong without an error; that is asked with its entry
    stopped, or where only what stays there counts. `Silent` where one of them does not say. Where only time is in the way (`until`: the person paused
    everything), it is waited for: that is no reason to give up a release."""
    why, said = says(release, 'takes-over', at, tmp=tmp)
    if why:
        return f'{release} does not read this Topic: {why}', release
    if wrote and wrote != release:
        why, left = says(wrote, 'rollback-check', at, '--for', said['state'], tmp=tmp)
        while 'until' in left:  # also one that is over by now: that is another answer
            time.sleep(min(WAITS, max(0.1, left['until'] / 1000 - time.time())))
            why, left = says(wrote, 'rollback-check', at, '--for', said['state'], tmp=tmp)
        if why:
            return f'{wrote} left what {release} cannot take: {why}', wrote
    return None, None


def not_taken(release, at, tmp=None):
    """Why it is not known that `release` can serve this Topic, for whoever changes nothing then."""
    try:
        return takes(release, at, tmp=tmp)[0]
    except Silent as e:
        return str(e)


def not_begun(code, body):
    """Whether the relay of an entry says that nothing of it was sent (telegram_relay.py). Only its own word for it, as the entry reads it (telegram.rs,
    `refused`): any other 502 may have arrived."""
    try:
        return code == 502 and json.loads(body)['relay'] == 'not_sent'
    except (ValueError, KeyError, TypeError):
        return False


def send(ask, relay=False):
    """(whether it was sent, the code of the answer, its text) of one message for a Topic. `None` for the first where the answer was lost or is of one
    that cannot know: it may have arrived, and nobody sends it again. Only what surely was not sent, or was refused, is `False`. `relay`: it goes by the
    relay of an entry, and not to Telegram itself, which has no such word."""
    try:
        with urllib.request.urlopen(ask, timeout=20):
            return True, 200, b''
    except urllib.error.HTTPError as e:
        try:
            body = e.read()
        except (OSError, http.client.HTTPException):
            body = b''
        return (None if e.code >= 500 and not (relay and not_begun(e.code, body)) else False), e.code, body
    except urllib.error.URLError as e:
        return (False if isinstance(e.reason, (ConnectionRefusedError, socket.gaierror)) else None), None, b''
    except (OSError, http.client.HTTPException):
        return None, None, b''


def held_until(release, at, tmp=None):
    """Until when, in seconds, this Topic does not cross to `release` because the person paused everything and that one would go on; or None.
    `Silent` where that is not known."""
    try:
        kept = record(at)
        ran = kept.get('ran') or kept.get('opened')
        if ran in (None, release):
            return None
        state = says(release, 'takes-over', at, tmp=tmp)[1]['state']
        # Only to tell it. One that would leave there what `release` needs is asked to look and no more; one from before that writes nothing.
        looks = ['--look'] if says(ran, 'takes-over', at, tmp=tmp)[1]['state'] >= LOOKS else []
        left = says(ran, 'rollback-check', at, '--for', state, *looks, tmp=tmp)[1]
        return left['until'] / 1000 if 'until' in left else None
    except (OSError, ValueError) as e:
        raise Silent(f'what the Topic waits for is not known: {type(e).__name__}') from e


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
