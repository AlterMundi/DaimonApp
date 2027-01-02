"""The release that serves each Topic. `current`, the link beside the releases, is the only place that names the one to serve; what a Topic has
of its own is STATE/release.json: the last release that opened there (`opened`), the last one that ran (`ran`: it wrote the store), one that is being
tried, one that did not open and is not tried again until `current` is set again (`refused`: the one before goes on), when the last starts were
(`starts`), and that nothing could start and why (`silent`), and what was said of that (`said`). Read by start-topic, daimon-release and the scripts that open a Topic."""
import contextlib
import http.client
import json
import os
import pathlib
import re
import shutil
import socket
import sqlite3
import stat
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
# Beside it: of each release that was retired and that the record of a Topic still names, `bin/daimon-entry` alone. It is asked what it left there
# (`entry`), and nobody activates nor goes back to one of these.
RETIRED = RELEASES.parent / f'{RELEASES.name}-retired'
ANSWERS = 60  # seconds for an answer (docs/core-rewrite-entry.md, One pointer, has the measure)
KEPT = 24 * 3600  # seconds that the copy of core/ stays, which a crossing takes, once the release it was taken for serves the Topic
LOOKS = 3  # PROJECTS of crates/daimon-entry/src/rollback.rs: the first number whose `rollback-check` may write, and takes `--look`
WAITS = 10  # seconds between two questions, while only time is in the way
TOLD = {False: 'The person was not told yet', True: 'The person was told', 'unknown': 'It is not known whether the person was told',
        'queued': 'The app tells the person as soon as the Gateway shows it', 'not shown': 'The person was NOT told: the app could not show it',
        'refused': 'The person was NOT told: Telegram refuses it'}  # of a Topic that is down with no release that answers (`silent`)
MARK = '{release}'  # how a file of a Topic names the release that reads it; resolved only by that release's own programs


def current():
    """(the release that `current` names, when it was set)."""
    link = RELEASES / 'current'
    return link.resolve(strict=True).name, int(link.lstat().st_mtime)


def in_app(entry):
    """Whether a Topic, by its configuration (parsed), is of a being that is only in the app: the one place that decides it. As the entry reads it, a
    setting that is null is not there."""
    return entry.get('app_home') is not None


def units(name, entry):
    """The units that a Topic has to have, the entry first: its relay too where there is Telegram."""
    return [f'daimon-{name}', *([] if in_app(entry) else [f'daimon-{name}-relay'])]


def lacks(name, at, staged=False):
    """What a Topic needs to run and is not there: its units, as they are installed or as they are `staged`, and the files of settings that they require."""
    entry, missing = json.loads((at / f'entry.json{".next" if staged else ""}').read_text()), []
    for unit in units(name, entry):
        file = at / f'{unit}.service.next' if staged else UNITS / f'{unit}.service'
        try:
            text = file.read_text()
        except FileNotFoundError:
            missing.append(str(file))
            continue
        needs = (v.strip('"').replace('%h', str(HOME)) for v in re.findall(r'(?m)^EnvironmentFile=([^-\s].*?)\s*$', text))
        missing += [v for v in needs if '%' not in v and not pathlib.Path(v).exists()]
    return missing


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
    """What a Topic keeps of its releases, nothing where it has none yet. An error where there is one that does not say it: also an empty one."""
    try:
        kept = json.loads((at / 'release.json').read_text())
    except (FileNotFoundError, NotADirectoryError):
        return {}
    if type(kept) is not dict or any(type(kept.get(what) or '') is not str for what in ('ran', 'opened')):
        raise ValueError(f'{at / "release.json"} is no record of a Topic')
    return kept


def keep(at, value):
    new = at / 'release.json.new'
    with open(new, 'w') as out:
        out.write(json.dumps(value) + '\n')
        out.flush()
        os.fsync(out.fileno())
    new.replace(at / 'release.json')


def copy_core(at, release):
    """What a release writes of its own, as this one left it, with the entry stopped: core/ without workspace/, which is the work of the Topic and
    has nothing of a release. In STATE/before/RELEASE, the last one alone; the backup-* of before are not of here, and stay."""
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
    for old in before.iterdir():
        if old.name != release:
            shutil.rmtree(old)


def drop_copies(now):
    """The copy of a crossing is its way back, and no more: it goes once the release that it was taken for opened and served the Topic for a day.
    The day counts from the last time the Topic's record was written, which an opening does: never from before it. The names of the Topics whose copies went."""
    gone = []
    for before in sorted(STATE.glob('daimon-*/before')):
        try:
            kept, copies = record(before.parent), list(before.iterdir())
            serves = kept.get('opened') and kept['opened'] == kept.get('ran') and not kept.get('trying') and not kept.get('refused')
            since = (before.parent / 'release.json').stat().st_mtime if serves else now
            if before.is_symlink() or now - since < KEPT or any(p.name == kept['opened'] or now - p.stat().st_mtime < KEPT for p in copies):
                continue
            for copy in copies:
                shutil.rmtree(copy)
            before.rmdir()
            gone.append(before.parent.name.removeprefix('daimon-'))
        except (OSError, ValueError):  # one that cannot be read or removed is looked at again in an hour
            continue
    return gone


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


def there(path):
    """Whether this file is there. That it cannot be looked at is an error, and not that it is missing."""
    try:
        return stat.S_ISREG(path.stat().st_mode)
    except (FileNotFoundError, NotADirectoryError):
        return False


def program(release):
    """Its `daimon-entry`, to ask it something: of one that is retired, the one that is kept."""
    here = RELEASES / release / 'bin/daimon-entry'
    return here if there(here) else RETIRED / release / 'bin/daimon-entry'


def entry(release, *args, tmp=None, seconds=300):
    env = {**os.environ, **({'TMPDIR': str(tmp)} if tmp else {})}
    return subprocess.run([str(program(release)), *map(str, args)], capture_output=True, text=True, timeout=seconds, env=env)


class Silent(Exception):
    """Not known: a release gave no answer in time, could not run or look, or said what is none. It is no refusal, and is asked again."""


APP_HOME = 5  # APP_HOME of crates/daimon-entry/src/rollback.rs: the first number whose release serves a being with no Telegram
IN_APP = 'this being has no Telegram, and {} cannot serve a being without it'


def read(path):
    """What a file says, or None where there is none. An error where that could not be looked at, or is not all text: a name in it could be another."""
    try:
        return path.read_text()
    except (FileNotFoundError, NotADirectoryError):
        return None


def listed(folder):
    """The names in a folder, none where there is none. An error where it could not be looked at, which `glob` calls an empty one."""
    try:
        return sorted(os.listdir(folder))
    except (FileNotFoundError, NotADirectoryError):
        return []


def processes():
    """(name, what it says of where it runs from) of every process but this one. What ended meanwhile is none. Where the program of one cannot be read,
    its command line says it: that of another person, or of something that is not called as a program of a release. Of one that is, it is an error."""
    programs = {name[:15] for release in listed(RELEASES) for name in listed(RELEASES / release / 'bin')}
    for number in os.listdir('/proc'):
        if not number.isdigit() or int(number) == os.getpid():
            continue
        at = pathlib.Path('/proc') / number
        with contextlib.suppress(FileNotFoundError, ProcessLookupError):  # it ended, or is a zombie, which runs nothing
            said, hidden = (at / 'cmdline').read_text(errors='replace'), None
            for what in ('exe', 'cwd'):
                try:
                    said += f'\n{os.readlink(at / what)}/'
                except PermissionError as e:
                    hidden = e
            if hidden:
                whose = int(re.search(r'(?m)^Uid:\s+(\d+)', (at / 'status').read_text(errors='replace'))[1])
                if whose == os.getuid() and (at / 'comm').read_text(errors='replace').strip() in programs:
                    raise hidden
            yield f'process {number}', said


def inventory():
    """({release: what needs it where it is}, {release: the Topics whose record names it as the one that ran there last or that opened there}): the one
    place that says which releases are needed, for whoever deletes something of one. The first are the processes that run from it and the files, of the
    Topics and of the units, that name it. It is whole or an error: where something could not be looked at nobody knows what is not needed."""
    uses, last, texts = {}, {}, list(processes())
    for folder in os.listdir(STATE):
        at = STATE / folder
        if not folder.startswith('daimon-'):
            continue
        if (config := read(at / 'entry.json')) is not None:
            texts += [(str(p), read(p) or '') for p in (at / 'entry.json', *lists(json.loads(config)))]
        kept = record(at)
        for release in {kept[what] for what in ('ran', 'opened') if kept.get(what)}:
            last.setdefault(release, []).append(folder.removeprefix('daimon-'))
    for name in listed(UNITS):
        if name.endswith(('.service', '.timer')):
            texts.append((str(UNITS / name), read(UNITS / name) or ''))
        elif name.endswith('.d'):
            texts += [(str(p), read(p) or '') for p in (UNITS / name / conf for conf in listed(UNITS / name) if conf.endswith('.conf'))]
    named = re.compile('(?:' + '|'.join(re.escape(str(at)) for at in {RELEASES, RELEASES.resolve()}) + r')/([^/\s"\0]+)/')
    for what, text in texts:
        for release in set(named.findall(text)):
            uses.setdefault(release, []).append(what)
    return {release: sorted(what) for release, what in uses.items()}, last


def says(release, what, at, *args, tmp=None):
    """(why not, or None; its answer): one question to a release about a Topic, whose answer is whole or none. That a release
    could not look is not known: only what it proved says no, which is `incompatible` with its error, or the list of what it left there."""
    try:
        done = entry(release, what, at / 'entry.json', *args, tmp=tmp, seconds=ANSWERS)
        said = json.loads(done.stdout)
        problem = said.get('error') or 'what it says is no answer'
        if what == 'takes-over':
            no = said['ok'] is False
            # Its number is its word on such a being, whatever else it says of it.
            if type(said['state']) is int and said['state'] < APP_HOME and in_app(json.loads((at / 'entry.json').read_text())):
                return IN_APP.format(release), said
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


def gone(release, at, wrote=None):
    """Why this Topic is not to go to `release`, nor back to it, whatever that one says of the Topic, or None: it is not installed any more, or it does not
    say that it keeps where a microphone heard something (`heard` of its `takes-over`) while a request made on that is open on this host, which may reach
    any Topic. `Silent` where that is not known."""
    try:
        if not there(RELEASES / release / 'bin/daimon-entry'):
            return f'{release} is not installed'
        store = pathlib.Path(json.loads((at / 'entry.json').read_text()).get('flag_store') or at / 'none')
        if not store.exists():
            return None
        with contextlib.closing(sqlite3.connect(f'{store.as_uri()}?mode=ro', uri=True, timeout=5)) as db:
            asked = db.execute("SELECT id FROM obligations WHERE state = 'open' AND json_extract(author, '$.on_heard') IS NOT NULL").fetchone()
        # Of a configuration that is nowhere it says what it is, and no more.
        if not asked or json.loads(entry(release, 'takes-over', '/dev/null/entry.json', seconds=ANSWERS).stdout).get('heard') is True:
            return None
    except (OSError, ValueError, AttributeError, sqlite3.Error, subprocess.SubprocessError) as e:
        raise Silent(f'whether {release} can serve, by what a microphone heard, is not known: {type(e).__name__}') from e
    return f'request {asked[0]}, made on what a microphone heard, is open, and {release} would lose where it was heard' + (
        # As the entry has it (GOES_BACK_BY_ITSELF of crates/daimon-entry/src/rollback.rs): the one that serves waits for that.
        '; it goes back by itself once nothing of that is open' if wrote else '')


def takes(release, at, wrote=None, tmp=None):
    """(why `release` cannot serve this Topic as it is, or None; which of the two says so). It reads the Topic itself, and starts nothing. `wrote`,
    the release that served it until now, says besides whether it left what the other would read wrong without an error; that is asked with its entry
    stopped, or where only what stays there counts. `Silent` where one of them does not say. Where only time is in the way (`until`: the person paused
    everything), it is waited for: that is no reason to give up a release."""
    if why := gone(release, at, wrote):
        return why, release
    why, said = says(release, 'takes-over', at, tmp=tmp)
    if why:
        return why if why == IN_APP.format(release) else f'{release} does not read this Topic: {why}', release
    if wrote and wrote != release:
        why, left = says(wrote, 'rollback-check', at, '--for', said['state'], tmp=tmp)
        while 'until' in left:  # also one that is over by now: that is another answer
            time.sleep(min(WAITS, max(0.1, left['until'] / 1000 - time.time())))
            why, left = says(wrote, 'rollback-check', at, '--for', said['state'], tmp=tmp)
        if why:
            return f'{wrote} left what {release} cannot take: {why}', wrote
    return None, None


def unserved(release):
    """Why it is not known that `release` serves a being with no Telegram, where this host has one: by any entry of it, also of a Topic that never opened
    yet, or of the model of all, which `topics` does not count. Its number says it (`APP_HOME`), also with an answer that is no to that entry: what the
    answer says besides is no word on it."""
    for path in sorted([*STATE.glob('daimon-*/entry.json'), *STATE.glob('daimon-*/entry.json.next')]):
        try:
            if not in_app(json.loads(path.read_text())):
                continue
        except (OSError, ValueError, AttributeError):
            continue
        try:
            said = json.loads(entry(release, 'takes-over', path, seconds=ANSWERS).stdout)
            if type(said['state']) is not int:
                raise ValueError
            return IN_APP.format(release) if said['state'] < APP_HOME else None
        except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError) as e:
            return f'{release} does not answer whether it serves a being with no Telegram: {type(e).__name__}'
    return None


def not_taken(release, at, tmp=None):
    """Why it is not known that `release` can serve this Topic, for whoever changes nothing then."""
    try:
        return takes(release, at, tmp=tmp)[0]
    except Silent as e:
        return str(e)


def say_in_app(entry, text, id, release=None):
    """Hands this to the Gateway, which shows it in the app, where a being with no Telegram has its person, in the name of the Topic: once for each `id`,
    which whoever says it keeps before, so that a cut, or an answer that was lost, is no reason to lose it nor to say it twice. `queued` once the flag store has
    it, which is not shown yet (`shown`); False: it surely was not taken, or that is to be asked again with the same `id`."""
    key = entry['conversation']['id']
    with contextlib.suppress(OSError, subprocess.SubprocessError):
        done = subprocess.run([str(RELEASES / (release or current()[0]) / 'bin/daimon-engine-flag'), entry['flag_store'], 'say-in-app', key,
                               entry['app_home'], id, text], capture_output=True, text=True, timeout=60)
        if done.returncode == 0:
            return 'queued'
    # One that has other words under this `id` said it already.
    return 'queued' if receipts(entry['flag_store'], key).get(id, False) is not False else False


def receipts(store, key):
    """{id: the receipt of the Gateway, or None while it has not shown it} of what this conversation says in the app. Empty where that cannot be read."""
    try:
        with contextlib.closing(sqlite3.connect(f'{pathlib.Path(store).as_uri()}?mode=ro', uri=True, timeout=5)) as db:
            return dict(db.execute('SELECT id, receipt FROM gateway_answers WHERE conversation = ?', (key,)))
    except (sqlite3.Error, ValueError):
        return {}


def shown(receipt):
    """Whether the Gateway says that the app shows it: True, False once it gave up, None while it is on its way."""
    return receipt and receipt.startswith(('native:', 'notice:'))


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


if __name__ == '__main__':  # for deploy-topic.sh: releases.py state UNIT | units NAME CONFIG | lacks NAME (what is staged)
    if sys.argv[1] == 'units':
        print(*units(sys.argv[2], json.loads(pathlib.Path(sys.argv[3]).read_text())))
    elif sys.argv[1] == 'lacks':
        print(*lacks(sys.argv[2], STATE / f'daimon-{sys.argv[2]}', staged=True))
    else:
        print(state(sys.argv[2]))
