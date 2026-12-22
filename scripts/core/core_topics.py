#!/usr/bin/env python3
"""Every Topic of the new core on one release, moved in one operation.

  core_topics.py check REL [--common FILE]    say whether every Topic can run REL; changes nothing
  core_topics.py update REL [--common FILE]   move every Topic to REL
  core_topics.py rollback                     move every Topic back to what it ran before the last update
  core_topics.py status                       which release each Topic runs, and what it waits for
  core_topics.py resume                       start again the crossings that are due and that nobody runs

Run it from a release: `python3 -I RELEASES/REL/scripts/core_topics.py ...`. The releases it serves are the
directories beside its own; `RELEASES/current` alone says which one runs. The Topics are the installed units
`~/.config/systemd/user/daimon-NAME.service` that start an entry. See docs/core-topics-update.md.

Two more commands are for systemd, not for people:

  core_topics.py start CONFIG    the ExecStart of a Topic: renders CONFIG for the release of this very file
                                 (`current`, resolved once) and becomes its daimon-entry
  core_topics.py cross NAME      waits, in a unit of its own, until Topic NAME has no work, then restarts it
"""
import argparse
import contextlib
import datetime
import fcntl
import hashlib
import http.client
import json
import mmap
import os
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile
import time
import tomllib
import urllib.request

HERE = pathlib.Path(os.path.realpath(__file__)).parent.parent
ROOT = HERE.parent
CURRENT = ROOT / 'current'
HOME = pathlib.Path.home()
UNITS = HOME / '.config/systemd/user'
STATE = HOME / '.local/state/daimon-core-topics'
COMMON = HOME / '.config/daimon-core/topics.json'
SCRIPT = 'scripts/core_topics.py'
NEEDED = ('bin/daimon-entry', SCRIPT, 'scripts/telegram_relay.py')

DIRECT = re.compile(rf'^ExecStart={re.escape(str(ROOT))}/([^/\s]+)/bin/daimon-entry (\S+)$', re.M)
LAUNCHED = re.compile(rf'^ExecStart=/usr/bin/python3 -I {re.escape(str(ROOT))}/current/{SCRIPT} start (\S+)$', re.M)
ENTRY_UNIT = re.compile(r'^ExecStart=.*(?:/daimon-entry |core_topics\.py start )', re.M)
IN_RELEASE = re.compile(rf'{re.escape(str(ROOT))}/([^/\s"]+)(/[^\s"]*)?')

# How long a goal rests without being asked again: a crossing that dies holds nothing.
REST_SECONDS = 30
IDLE_READINGS, IDLE_SECONDS, OPEN_SECONDS = 2, 3, 90
# A Claude turn or subagent with no message for this long counts as cut without a word, and holds nothing more. Its
# longest waits are shorter: a consultation 2 h, a command is a process and counts by itself.
CUT_SECONDS = 6 * 3600
OVER = ('completed', 'failed', 'killed', 'stopped', 'cancelled')


class Refused(Exception):
    """What was asked cannot be done; nothing was changed."""


# ---------------------------------------------------------------- the host

def systemctl(*args, check=False):
    env = {'XDG_RUNTIME_DIR': f'/run/user/{os.getuid()}', **os.environ}
    return subprocess.run(['systemctl', '--user', *args], capture_output=True, text=True, env=env, check=check)


def show(unit, prop):
    return systemctl('show', '-p', prop, '--value', unit).stdout.strip()


def log(text):
    line = f'{time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())} topics: {text}'
    print(line, flush=True)
    with open(ROOT / 'deploy-log.txt', 'a') as out:
        out.write(line + '\n')


def write(path, text, mode=None):
    """Replaces a file whole, with the mode it had (or `mode`)."""
    path.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
    if mode is None:
        mode = path.stat().st_mode & 0o777 if path.exists() else 0o600
    fd, tmp = tempfile.mkstemp(dir=path.parent, prefix=f'.{path.name}.')
    with os.fdopen(fd, 'w') as out:
        os.fchmod(fd, mode)
        out.write(text)
        out.flush()
        os.fsync(fd)
    os.replace(tmp, path)


@contextlib.contextmanager
def lock(name):
    STATE.mkdir(parents=True, exist_ok=True, mode=0o700)
    with open(STATE / f'{name}.lock', 'w') as held:
        fcntl.flock(held, fcntl.LOCK_EX)
        yield


def current():
    return os.readlink(CURRENT).rstrip('/').rsplit('/', 1)[-1]


def flip(release):
    tmp = ROOT / '.current.tmp'
    tmp.unlink(missing_ok=True)
    tmp.symlink_to(release)
    os.replace(tmp, CURRENT)


# ---------------------------------------------------------------- the Topics

class Topic:
    """One installed Topic, as its unit (`text`) starts it."""

    def __init__(self, unit, text):
        self.name, self.unit = unit.stem.removeprefix('daimon-'), unit
        direct, launched = DIRECT.search(text), LAUNCHED.search(text)
        found = launched or direct
        if not found or len(re.findall(r'^ExecStart=', text, re.M)) != 1:
            raise Refused(f'{unit}: starts an entry in a way this command does not know; '
                          'write it as docs/core-topics-update.md says')
        for extra in pathlib.Path(f'{unit}.d').glob('*.conf'):
            if 'ExecStart' in extra.read_text():
                raise Refused(f'{extra}: changes how the Topic starts; put it in the unit')
        self.release = None if launched else direct[1]
        self.config = pathlib.Path(found[found.lastindex].replace('%h', str(HOME)))
        self.dir = self.config.parent
        self.runs = self.config if direct else self.dir / 'run/entry.json'
        self.relay = unit.with_name(f'daimon-{self.name}-relay.service')
        self.marker = self.dir / '.crossing'

    @property
    def services(self):
        return [self.unit.name] + ([self.relay.name] if self.relay.exists() else [])

    def target(self, now=None):
        """The release a start gives it, with `current` naming `now`."""
        return self.release if self.release not in (None, 'current') else now or current()


def topics(files=None):
    """The installed Topics; `files` are texts about to be written."""
    found = []
    for unit in sorted(UNITS.glob('daimon-*.service')):
        text = (files or {}).get(unit) or unit.read_text()
        if ENTRY_UNIT.search(text):
            found.append(Topic(unit, text))
    return found


def topic(name):
    for t in topics():
        if t.name == name:
            return t
    raise Refused(f'no installed Topic {name}')


def read(path, files=None):
    text = (files or {}).get(path)
    return path.read_text() if text is None else text


def adapters(config):
    """Its adapters by the harness each serves."""
    return {config['conversation']['harness']: config['adapter'], **config.get('adapters', {})}


# ---------------------------------------------------------------- one configuration for all

def once(what, own, shared):
    """A setting is in the common file or in a Topic's, never different in both."""
    if own != shared:
        raise Refused(f'{what} is in {COMMON} and, different, in the Topic: keep it in one place')


def render(t, release, out, files=None):
    """What Topic `t` runs with on `release`: its entry.json with the common settings, and its MCP lists, every
    path of `current` resolved. An entry reads its adapters' programs once and starts them for as long as it lives,
    so a path through `current` would give an old entry the new release's adapters and MCP servers."""
    config = json.loads(read(t.config, files))
    raw = files.get(COMMON) if files and COMMON in files else COMMON.read_text() if COMMON.exists() else '{}'
    common = json.loads(raw)
    if set(common) - {'entry', 'mcp_servers'}:
        raise Refused(f'{COMMON}: only `entry` and `mcp_servers` are known')
    for key, value in common.get('entry', {}).items():
        once(f'{t.name}: `{key}`', config.setdefault(key, value), value)
    done = {}
    for harness, adapter in adapters(config).items():
        shared = [s for s in common.get('mcp_servers', []) if harness in s.get('harnesses', [harness])]
        source = adapter.get('mcp_servers')
        if not source and not shared:
            continue
        servers = json.loads(read(pathlib.Path(source), files)) if source else {'servers': []}
        for server in shared:
            own = [s for s in servers['servers']
                   if s['name'] == server['name'] and harness in s.get('harnesses', [harness])]
            for s in own:
                once(f'{t.name}: MCP server `{server["name"]}`', s, server)
            if not own:
                servers['servers'].append(server)
        adapter['mcp_servers'] = str(out / f'mcp-{harness}.json')
        done[out / f'mcp-{harness}.json'] = servers
    done[out / 'entry.json'] = config
    prefix = re.compile(rf'{re.escape(str(CURRENT))}(?=/|$)')

    def pin(value):
        if isinstance(value, dict):
            return {k: pin(v) for k, v in value.items()}
        if isinstance(value, list):
            return [pin(v) for v in value]
        return prefix.sub(str(ROOT / release), value) if isinstance(value, str) else value

    return {path: json.dumps(pin(value), ensure_ascii=False, indent=1) + '\n' for path, value in done.items()}


def start(config):
    """The ExecStart of a Topic. This file was opened through `current`, once: its own release is the entry's."""
    config = pathlib.Path(config)
    t = next((t for t in topics() if t.config == config), None)
    if t is None:
        raise Refused(f'no installed Topic starts with {config}')
    for path, text in render(t, HERE.name, t.dir / 'run').items():
        write(path, text, 0o600)
    entry = str(HERE / 'bin/daimon-entry')
    os.execv(entry, [entry, str(t.dir / 'run/entry.json')])


def migrated(text):
    """A file of a Topic with every path of a named release through `current`."""
    text = DIRECT.sub(lambda m: f'ExecStart=/usr/bin/python3 -I {CURRENT}/{SCRIPT} start {m[2]}', text)
    return re.sub(rf'{re.escape(str(ROOT))}/(?!current/)[^/\s"]+/', f'{CURRENT}/', text)


def plan(common=None):
    """What an update writes, path -> text: every Topic's files naming `current`, and the common settings."""
    files = {}
    for t in topics():
        config = json.loads(t.config.read_text())
        lists = [pathlib.Path(a['mcp_servers']) for a in adapters(config).values() if a.get('mcp_servers')]
        for path in [t.unit, t.config, *lists, *([t.relay] if t.relay.exists() else [])]:
            text = path.read_text()
            if migrated(text) != text:
                files[path] = migrated(text)
    if common is not None and (not COMMON.exists() or COMMON.read_text() != common):
        files[COMMON] = common
    return files


# ---------------------------------------------------------------- check

def release_problems(release, needed):
    """Whether a release is whole: every file its release.sha256 names, and that it names the needed ones."""
    base, listed = ROOT / release, {}
    try:
        for line in (base / 'release.sha256').read_text().splitlines():
            digest, name = line.split(maxsplit=1)
            listed[name.lstrip('*').removeprefix('./')] = digest
    except (OSError, ValueError) as e:
        return [f'{release}: no readable release.sha256 ({e})']
    problems = [f'{release}: release.sha256 does not name {n}' for n in needed if n not in listed]
    for name, digest in listed.items():
        try:
            with open(base / name, 'rb') as f:
                if hashlib.file_digest(f, 'sha256').hexdigest() != digest:
                    problems.append(f'{release}: {name} is not the file release.sha256 names')
        except OSError as e:
            problems.append(f'{release}: {name}: {e.strerror}')
    return problems


def topic_problems(t, now, files, scratch):
    """Asks the binaries that would run whether they take the configuration and the store. Nothing live is written:
    the entry's own `rollback-check` parses the configuration and opens private copies of the stores."""
    release = t.target(now)
    base = ROOT / release
    if t.release is None and not (base / SCRIPT).exists():
        return [f'{release} cannot start it: it has no {SCRIPT}']
    if t.release is None:
        rendered = render(t, release, scratch, files)
        for path, text in rendered.items():
            write(path, text, 0o600)
        config = scratch / 'entry.json'
        texts = list(rendered.values())
    else:
        config = scratch / 'entry.json'
        texts = [read(t.config, files).replace(f'{CURRENT}/', f'{ROOT / release}/')]
        write(config, texts[0], 0o600)
    problems = []
    for path in {(m[1], m[0]) for text in texts for m in IN_RELEASE.finditer(text)}:
        if path[0] != release:
            problems.append(f'names another release: {path[1]}')
        elif not os.path.exists(path[1]):
            problems.append(f'names a file {release} does not have: {path[1]}')
    if problems:
        return sorted(problems)
    parsed = json.loads(config.read_text())
    for harness, a in adapters(parsed).items():
        command = [a['program'], '--harness', harness, '--profile', a['profile'], '--state-dir', str(scratch),
                   *a.get('args', []), '--check-config']
        command += ['--mcp-servers', a['mcp_servers']] if a.get('mcp_servers') else []
        for plugin in a.get('plugins', []):
            command += ['--plugin-dir', plugin]
        ran = subprocess.run(command, capture_output=True, text=True, env={}, stdin=subprocess.DEVNULL, timeout=60)
        if ran.returncode:
            problems.append(f'the {harness} adapter refuses its configuration: {ran.stderr.strip()[-400:]}')
    ran = subprocess.run([str(base / 'bin/daimon-entry'), 'rollback-check', str(config)], capture_output=True,
                         text=True, timeout=300, env={'TMPDIR': str(scratch), 'HOME': str(HOME)})
    # `blockers` are for a release before #1844 and say nothing of this one; an `error` is this binary's own.
    try:
        error = json.loads(ran.stdout).get('error')
    except ValueError:
        error = (ran.stderr or ran.stdout).strip()[-400:] or f'exit {ran.returncode}'
    if error:
        problems.append(f'the entry refuses its configuration or its store: {error}')
    return problems


def problems_on(now, files, needed=()):
    """Everything that keeps the Topics from running with `current` naming `now` and `files` written."""
    problems = release_problems(now, needed)
    if problems:
        return problems
    found = topics(files)
    if not found:
        return [f'no Topic is installed in {UNITS}']
    STATE.mkdir(parents=True, exist_ok=True, mode=0o700)
    for t in found:
        with tempfile.TemporaryDirectory(dir=STATE, prefix='check-') as scratch:
            try:
                known(t)
                bad = topic_problems(t, now, files, pathlib.Path(scratch))
            except (OSError, ValueError, KeyError, TypeError, Refused, subprocess.SubprocessError) as e:
                bad = [str(e) or type(e).__name__]
        print(f'  {t.name}: ' + ('ok' if not bad else 'FAILS'), flush=True)
        problems += [f'{t.name}: {b}' for b in bad]
    return problems


def loose(release):
    """Topics whose running entry was started with paths through `current`: once it moves, that old entry would
    start the new release's adapters. A Topic started by `start` never is one."""
    found = []
    for t in topics():
        ran = running(t)
        if ran and ran[0] != release and t.release is not None and ran[1] == t.config:
            config = json.loads(t.config.read_text())
            texts = [t.config.read_text(), *(pathlib.Path(a['mcp_servers']).read_text()
                                             for a in adapters(config).values() if a.get('mcp_servers'))]
            if any(f'{CURRENT}/' in text for text in texts):
                found.append(f'{t.name}: its running entry ({ran[0]}) starts its adapters through `current`, and would '
                             f'mix releases until it restarts; name {ran[0]} in its entry.json and MCP lists and '
                             'restart it once, at rest')
    return found


def check(release, common):
    files = plan(common)
    print(f'checking {release} for every Topic', flush=True)
    problems = problems_on(release, files, NEEDED) or loose(release)
    if problems:
        raise Refused('\n'.join(['nothing was changed; the check failed:', *problems]))
    return files


# ---------------------------------------------------------------- update and rollback

def state():
    try:
        return json.loads((STATE / 'state.json').read_text())
    except FileNotFoundError:
        return {'updates': [], 'auto_return': None}


def record_of(update):
    return json.loads((STATE / 'updates' / update / 'record.json').read_text())


def save(update, record):
    write(STATE / 'updates' / update / 'record.json', json.dumps(record, indent=1) + '\n', 0o600)


def undo(update):
    """Puts back what an update replaced, then `current`. Every step can be done again, so one that was cut is
    finished by the next command (`recover`)."""
    record = record_of(update)
    save(update, {**record, 'done': False})
    kept = STATE / 'updates' / update
    for n, (path, had, wrote) in enumerate(record['files']):
        path = pathlib.Path(path)
        now = path.read_text() if path.exists() else None
        before = (kept / f'{n}.before').read_text() if had else None
        if now is not None and now != before and hashlib.sha256(now.encode()).hexdigest() != wrote:
            write(kept / f'{n}.edited', now, 0o600)
            log(f'{path} was edited after the update; that text is kept in {kept}/{n}.edited')
        if had:
            write(path, before)
        else:
            path.unlink(missing_ok=True)
    flip(record['from'])
    systemctl('daemon-reload', check=True)
    s = state()
    s['updates'] = [u for u in s['updates'] if u != update]
    s.pop('returned', None)
    write(STATE / 'state.json', json.dumps({**s, 'auto_return': None}) + '\n')


def recover():
    """An update or a rollback that was cut half way is undone before anything else."""
    updates = state()['updates']
    if updates and not record_of(updates[-1])['done']:
        log(f'update {updates[-1]} was cut half way; putting back what it replaced')
        undo(updates[-1])


def update(release, common):
    with lock('all'):
        recover()
        files = check(release, common)
        before = current()
        if before != release or files:
            name = time.strftime('%Y%m%dT%H%M%SZ', time.gmtime()) + f'-{time.time_ns() % 10**6:06d}-{release}'
            kept = STATE / 'updates' / name
            kept.mkdir(parents=True, mode=0o700)
            record = {'from': before, 'to': release, 'done': False, 'files': []}
            for n, (path, text) in enumerate(files.items()):
                if path.exists():
                    write(kept / f'{n}.before', path.read_text(), 0o600)
                record['files'].append([str(path), path.exists(), hashlib.sha256(text.encode()).hexdigest()])
            save(name, record)
            s = state()
            write(STATE / 'state.json', json.dumps({'updates': [*s['updates'], name], 'auto_return': name}) + '\n')
            # `current` first: a Topic file that names `current` needs a release that has this script.
            flip(release)
            for path, text in files.items():
                write(path, text)
            systemctl('daemon-reload', check=True)
            save(name, {**record, 'done': True})
            log(f'update: current {before} -> {release}; {len(files)} file(s) written; undo with `rollback`')
        elif state()['auto_return']:
            # Only configuration edited by hand: its failure is no reason to leave the release.
            write(STATE / 'state.json', json.dumps({**state(), 'auto_return': None}) + '\n')
        launch()


def rollback():
    with lock('all'):
        recover()
        updates = state()['updates']
        if not updates:
            raise Refused('there is no update to go back from')
        back(updates[-1])
        launch()


def back(name):
    """Returns every Topic to what it ran before update `name`, once all of them can run it."""
    record = record_of(name)
    files = {pathlib.Path(p): (STATE / 'updates' / name / f'{n}.before').read_text() if had else '{}'
             for n, (p, had, _) in enumerate(record['files'])}
    print(f'checking {record["from"]} for every Topic', flush=True)
    problems = problems_on(record['from'], files)
    if problems:
        raise Refused('\n'.join([f'nothing was changed; the Topics cannot go back to {record["from"]}:', *problems]))
    undo(name)
    log(f'rollback: current {record["to"]} -> {record["from"]}; {len(files)} file(s) put back')


def launch(but=None):
    """A crossing for every Topic that needs one, each in its own transient unit: it outlives the command, the
    turn it was typed in and that Topic's own restart."""
    env = {'XDG_RUNTIME_DIR': f'/run/user/{os.getuid()}', **os.environ}
    for t in topics():
        if t.name == but or not due(t):
            continue
        subprocess.run(['systemd-run', '--user', '--quiet', f'--unit=daimon-core-cross:{t.name}:{time.time_ns()}',
                        f'--description=Topic {t.name} crosses to {t.target()} when it has no work',
                        f'--setenv=XDG_RUNTIME_DIR={env["XDG_RUNTIME_DIR"]}', '--property=Restart=on-abnormal',
                        '/usr/bin/python3', '-I', str(HERE / SCRIPT), 'cross', t.name], check=True, env=env)
        print(f'  {t.name}: crosses to {t.target()} as soon as its own work ends', flush=True)


# ---------------------------------------------------------------- what a Topic runs and what it is doing

def proc(pid, name):
    try:
        with open(f'/proc/{pid}/{name}', 'rb') as f:
            return f.read()
    except OSError:
        return b''


def argv(pid):
    return [a.decode(errors='replace') for a in proc(pid, 'cmdline').split(b'\0')[:-1]]


def exe(pid):
    try:
        return os.readlink(f'/proc/{pid}/exe').removesuffix(' (deleted)')
    except OSError:
        return ''


def environ(pid):
    return dict(e.decode(errors='replace').split('=', 1) for e in proc(pid, 'environ').split(b'\0') if b'=' in e)


def main_pid(t):
    return int(show(t.unit.name, 'MainPID') or 0)


def running(t):
    """The release and the configuration of its running entry; none when none runs."""
    pid = main_pid(t)
    found = IN_RELEASE.fullmatch(exe(pid)) if pid else None
    args = argv(pid) if pid else []
    if not found or not found[2].endswith('/daimon-entry') or len(args) < 2:
        return None
    return found[1], pathlib.Path(args[1])


def stale(t):
    """Why its running entry is not what a start would give now; none when it is."""
    ran = running(t)
    if ran is None:
        return 'no entry runs'
    if ran[0] != t.target():
        return f'runs {ran[0]}, not {t.target()}'
    if ran[1] != t.runs:
        return f'runs with {ran[1]}, not {t.runs}'
    if t.release is None:
        for path, text in render(t, t.target(), t.dir / 'run').items():
            if not path.exists() or path.read_text() != text:
                return f'its configuration changed ({path.name})'
    return None


def known(t):
    """A manager that does not have the unit would call it inactive: stopped, with nothing to do."""
    if show(t.unit.name, 'LoadState') != 'loaded':
        raise Refused(f'this user manager does not have {t.unit.name}: systemctl --user status {t.unit.name}')


def due(t):
    """Whether a crossing has something to do: a Topic stopped by its owner starts on `current` when started."""
    known(t)
    return t.marker.exists() or (show(t.unit.name, 'ActiveState') != 'inactive' and stale(t) is not None)


def ask(t, path):
    config = json.loads(t.config.read_text())
    try:
        with urllib.request.urlopen(f'http://{config["status"]}{path}', timeout=5) as answer:
            return json.load(answer)
    except http.client.HTTPException as e:
        raise OSError(f'{path}: {e!r}') from e


def condition(t):
    """Whether its session is open, and its entry healthy with a valid identity."""
    home = json.loads(t.config.read_text())['conversation']['id']
    try:
        health, seen = ask(t, '/v1/health'), ask(t, '/v1/observe')
    except (OSError, ValueError):
        return {'open': False, 'healthy': False}
    return {'open': any(c['id'] == home and c.get('session_state') == 'open' for c in seen['conversations']),
            'healthy': health.get('ok') is True and health.get('standing_identity', 'valid') == 'valid'}


TURN = 'turn(s) in flight'
CHAINS = 'goal chains turns'
OWN = 'a turn its harness opened by itself'


def rest(t, on):
    """Asks the Topic's goal to take no next continuation while its crossing waits: an active goal chains turns, and
    the idle moment would never come. Nothing running is cut and messages are served. An entry from before this file
    ignores it."""
    file = pathlib.Path(json.loads(t.config.read_text())['dir']) / 'goal-rest.json'
    if on:
        until = int((time.time() + REST_SECONDS) * 1000)
        write(file, json.dumps({'until_ms': until, 'why': f'an update to {t.target()} waits to restart it'}), 0o600)
    else:
        file.unlink(missing_ok=True)


SILENT = 'its status port does not answer'


def waiting(t):
    """What a restart now would cut, in words; empty when nothing. What cannot be read counts as work."""
    pid = main_pid(t)
    if not pid:
        return []
    try:
        seen = ask(t, '/v1/observe')
        turns = sum(turn.get('state') != 'finished' for turn in seen['turns'])
        unsent = sum(d['state'].get('state') not in ('published', 'uncertain') for d in seen['deliveries'])
        sessions = [c['native_session'] for c in seen['conversations'] if c.get('native_session')]
    except (OSError, ValueError, KeyError):
        return [SILENT]
    found = [f'{turns} {TURN}'] if turns else []
    if turns and any(g.get('status') == 'active' and not g.get('waiting') for g in seen.get('goals', [])):
        found.append(CHAINS)
    found += [f'{unsent} delivery(ies) not published'] if unsent else []
    try:
        work, natives = processes(pid)
        for native in natives:
            work += claude_work(native, sessions, turns) + codex_threads(native)
    except (OSError, ValueError) as e:  # a process or a file that went meanwhile: the next reading says
        work = [f'its native work could not be read ({e})']
    return found + work


def processes(entry):
    """The work under an entry that is a process, and its native harnesses.

    By place in the tree, not by a word in a command line: entry -> adapter(s) -> (Claude's bridge ->) harness.
    Below a harness, the MCP servers (which our adapter runs, `--mcp`/`--mcp-exec`, or the harness's own
    configuration names) and Codex's code-mode host serve it; anything else is a command it runs.
    Detached work (tmux, setsid) that left the tree survives: the units are KillMode=process."""
    children = {}
    for stat in pathlib.Path('/proc').glob('[0-9]*/stat'):
        fields = proc(stat.parent.name, 'stat').rpartition(b')')[2].split()
        if fields and fields[0] != b'Z':
            children.setdefault(int(fields[1]), []).append(int(stat.parent.name))
    work, natives = [], []

    def ours(pid):
        name = os.path.basename(exe(pid))
        return name.startswith('daimon-') and name.endswith('-adapter')

    def describe(pid):
        said = ' '.join(' '.join(argv(pid)).split())
        return f'process {pid}: {re.sub(r"^.*?shell-snapshots.*? eval ", "", said)[:80]}'

    def below_harness(pid, own):
        for c in children.get(pid, []):
            if ours(c) and {'--mcp', '--mcp-exec'} & set(argv(c)) or argv(c) in own:
                continue
            if os.path.basename(exe(c)) == 'codex-code-mode-host':
                below_harness(c, own)
            elif argv(c):
                work.append(describe(c))

    def below_adapter(pid):
        # A supervisor adopts what its harness detaches, and ends it when it ends: that is work too.
        program = argv(pid)[2:] if argv(pid)[1:2] == ['--supervise'] else None
        for c in children.get(pid, []):
            if program and argv(c) != program:
                if argv(c) and os.path.basename(exe(c)) != 'sccache':
                    work.append(describe(c))
            elif ours(c) or any(a.endswith('/agent-sdk-bridge.mjs') for a in argv(c)[1:4]):
                below_adapter(c)
            else:
                natives.append(c)
                below_harness(c, codex_servers(c))

    for c in children.get(entry, []):
        if ours(c):
            below_adapter(c)
        elif argv(c):
            work.append(describe(c))
    return work, natives


def codex_servers(pid):
    """The command lines of the MCP servers Codex's own configuration names."""
    if os.path.basename(exe(pid)) != 'codex':
        return []
    env = environ(pid)
    home = pathlib.Path(env.get('CODEX_HOME') or pathlib.Path(env.get('HOME', HOME)) / '.codex')
    try:
        servers = tomllib.loads((home / 'config.toml').read_text()).get('mcp_servers', {})
    except (OSError, ValueError):
        return []
    return [[s['command'], *s.get('args', [])] for s in servers.values() if s.get('command')]


def codex_threads(pid):
    """Codex's threads, the session's own and its subagents', are in its own process: each keeps its rollout open,
    whose last task event says whether it works, whoever began that turn."""
    work = []
    for fd in pathlib.Path(f'/proc/{pid}/fd').glob('*'):
        try:
            path = os.readlink(fd)
            if not re.search(r'/rollout-[^/]+\.jsonl$', path):
                continue
            with open(path, 'rb') as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as text:
                start, over = (max(text.rfind(b'"payload":{"type":"%s"' % e) for e in events)
                               for events in ((b'task_started',), (b'task_complete', b'turn_aborted')))
                at = re.search(rb'"timestamp":"([^"]+)"', text[text.rfind(b'\n', 0, max(start, 0)) + 1:max(start, 0)])
        except (OSError, ValueError):
            continue
        # One of an earlier process ended with it.
        if start > over and not (at and seconds(at[1].decode()) < began(pid)):
            work.append(f'Codex thread {path[-42:-6]} works')
    return work


def began(pid):
    """When a process started, in Unix seconds."""
    ticks = int((proc(pid, 'stat').rpartition(b')')[2].split() + [0] * 20)[19])
    boot = int(re.search(r'^btime (\d+)$', pathlib.Path('/proc/stat').read_text(), re.M)[1])
    return boot + ticks / os.sysconf('SC_CLK_TCK')


def seconds(stamp):
    return datetime.datetime.fromisoformat(stamp).timestamp()


def claude_work(pid, sessions, turns):
    """Claude's own turns and subagents are not processes, and a turn Claude opens by itself (background work ended)
    is no turn of the core. Each has a transcript, whose last message says whether it ended; a subagent that was cut
    has its end in the session's own transcript, as a task notification."""
    env = environ(pid)
    config = env.get('CLAUDE_CONFIG_DIR') or pathlib.Path(env.get('HOME', HOME)) / '.claude'
    born, work = began(pid), []
    for session in sessions:
        for file in pathlib.Path(config).glob(f'projects/*/{session}.jsonl'):
            last = last_message(file)
            silent = time.time() - (seconds(last['timestamp']) if 'timestamp' in last else file.stat().st_mtime)
            # A turn of the core's is in the same transcript, and counted already.
            if not turns and not final(last) and silent < min(CUT_SECONDS, time.time() - born):
                work.append(f'{OWN} (last message {silent / 60:.0f} min ago)')
        for folder in pathlib.Path(config).glob(f'projects/*/{session}/subagents'):
            for file in folder.rglob('agent-*.jsonl'):
                with contextlib.suppress(FileNotFoundError):
                    if file.stat().st_mtime < max(born, time.time() - CUT_SECONDS):
                        continue
                    last = last_message(file)
                    if not final(last) and not told_over(folder.parent.with_suffix('.jsonl'), file.stem[6:], last):
                        work.append(f'subagent {file.stem[6:]} works')
    return work


def tail(path, size):
    with open(path, 'rb') as f:
        f.seek(0, os.SEEK_END)
        f.seek(max(0, f.tell() - size))
        return f.read()


def last_message(file):
    for line in reversed(tail(file, 4 << 20).split(b'\n')):
        try:
            row = json.loads(line)
        except ValueError:
            continue
        if isinstance(row, dict) and row.get('type') in ('user', 'assistant'):
            return row
    return {}


def final(row):
    message = row.get('message') or {}
    if row.get('type') == 'assistant':
        # Claude also writes a tool call as a message of its own, with a stop reason that would be final.
        if any(isinstance(c, dict) and c.get('type') == 'tool_use' for c in message.get('content') or []):
            return False
        return message.get('stop_reason') not in (None, 'tool_use', 'pause_turn')
    return '[Request interrupted by user' in json.dumps(message.get('content'))


def told_over(transcript, agent, last):
    try:
        text = tail(transcript, 32 << 20)
    except OSError:
        return False
    at = text.rfind(b'<task-id>%s</task-id>' % agent.encode())
    if at < 0:
        return False
    line = text[text.rfind(b'\n', 0, at) + 1:text.find(b'\n', at) if text.find(b'\n', at) >= 0 else None]
    try:
        told = json.loads(line).get('timestamp', '')
    except ValueError:
        return False
    status = re.search(rb'<status>\s*(\w+)', text[at:at + 4000])
    return bool(status) and status[1].decode() in OVER and told > last.get('timestamp', '~')


# ---------------------------------------------------------------- one Topic's crossing

def cross(name):
    with lock(f'topic-{name}'):
        idle, said, forced, before = 0, None, False, None
        while True:
            t = topic(name)
            if not due(t):
                rest(t, False)
                log(f'{name}: ' + (f'on {t.target()}' if running(t) else 'stopped; it starts on `current`'))
                systemctl('reset-failed', f'daimon-core-cross:{name}:*')
                return
            if not t.marker.exists():
                before = before if forced else condition(t)
                waits = [w for w in waiting(t) if not (forced and w == SILENT)]
                if waits != said and waits:
                    print(f'{name} waits: ' + '; '.join(waits), flush=True)
                said, idle = waits, 0 if waits else idle + 1
                # With only other work left the goal goes on: that work may be long, and the goal its reason.
                rest(t, not waits or any(w.endswith(TURN) or w.startswith(OWN) for w in waits))
                if idle < IDLE_READINGS:
                    time.sleep(IDLE_SECONDS)
                    continue
                write(t.marker, json.dumps(before) + '\n', 0o600)
            before = json.loads(t.marker.read_text())
            idle, reason = 0, stale(t) or 'its restart was cut'
            systemctl('stop', *t.services, check=True)
            rest(t, False)
            keep_store(t)
            systemctl('reset-failed', *t.services)
            systemctl('start', *reversed(t.services))
            seen = opened(t, before)
            t.marker.unlink()
            if seen is None:
                log(f'{name}: crossed to {t.target()} ({reason})')
                forced = False
                continue
            forced = failed(t, before, seen)
            if not forced:
                sys.exit(1)


def opened(t, before):
    """Waits until the Topic is as good on what it starts now as it was before; none, or what is wrong."""
    good, deadline, pid = 0, time.monotonic() + OPEN_SECONDS, 0
    while time.monotonic() < deadline:
        time.sleep(IDLE_SECONDS)
        now, was = condition(t), pid
        pid = main_pid(t)
        wrong = stale(t) or next((f'it is not {k}' for k in before if before[k] and not now[k]), None)
        if wrong is None and ask_ok(t):
            good += pid == was
            if good:
                return None
        elif show(t.unit.name, 'ActiveState') == 'failed':
            return f'its unit failed ({show(t.unit.name, "Result")}): journalctl --user -u {t.unit.name}'
        wrong = wrong or SILENT
    return wrong


def ask_ok(t):
    try:
        return ask(t, '/v1/health').get('ok') is True
    except (OSError, ValueError):
        return False


def keep_store(t):
    """The store as it is at rest, before another release writes it: the last crossing's only."""
    core = pathlib.Path(json.loads(t.config.read_text())['dir'])
    kept = STATE / 'stores' / t.name
    shutil.rmtree(kept, ignore_errors=True)
    for path in [*core.glob('*.sqlite*'), *core.glob('adapter*/*.json')]:
        to = kept / path.relative_to(core)
        to.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
        shutil.copy2(path, to)


def failed(t, before, seen):
    """A Topic that worked does not on the new release: every Topic goes back (one release for all, or `current`
    would say one thing and a Topic run another). True when this one is to be restarted on what came back."""
    release = t.target()
    log(f'{t.name}: FAILED on {release}: {seen}')
    with lock('all'):
        name = state()['auto_return']
        if before['open'] and name and record_of(name)['to'] == release == current():
            try:
                back(name)
                why = f'the update to {release} was returned: {t.name} did not open on it ({seen})'
                write(STATE / 'state.json', json.dumps({**state(), 'returned': why}) + '\n')
                launch(but=t.name)
                tell(t, f'{t.name} did not open on {release} ({seen}). Every Topic goes back to {current()}, '
                        'each as its own work ends.')
                return True
            except Refused as e:
                log(f'{t.name}: the Topics stay on {release}: {e}')
    tell(t, f'{t.name} does not open on {release} ({seen}). It needs a person: core_topics.py status')
    return False


def tell(t, text):
    """Said in the Topic itself, through its own relay; the log and the failed unit say it too."""
    try:
        config = json.loads(t.config.read_text())
        chat, thread = map(int, config['conversation']['id'].split(':'))
        body = json.dumps({'chat_id': chat, 'message_thread_id': thread, 'text': text}).encode()
        request = urllib.request.Request(config['telegram'] + '/sendMessage', body,
                                         {'Content-Type': 'application/json'})
        urllib.request.urlopen(request, timeout=30).close()
    except (OSError, ValueError, KeyError, http.client.HTTPException) as e:
        log(f'{t.name}: could not say it in the Topic: {e}')


# ---------------------------------------------------------------- status

def status():
    """0: every Topic runs `current`. 3: some still cross. 1: something needs a person."""
    updates, code = state()['updates'], 0
    print(f'current: {current()}' + (f'; rollback returns to {record_of(updates[-1])["from"]}' if updates else ''))
    if updates and not record_of(updates[-1])['done']:
        print('an update was cut half way: `resume` puts back what it replaced')
        code = 1
    if state().get('returned'):
        print(state()['returned'] + '; `update` with a fixed release clears this')
        code = 1
    units = systemctl('list-units', '--all', '--plain', '--no-legend', 'daimon-core-cross:*').stdout.split('\n')
    for t in topics():
        crossing = any(f'cross:{t.name}:' in u and ' active ' in u for u in units)
        active, why = show(t.unit.name, 'ActiveState'), stale(t)
        if not due(t) and active == 'inactive':
            print(f'  {t.name}: stopped; it starts on {t.target()}')
        elif why is None and not t.marker.exists():
            now = condition(t)
            said = 'on ' + t.target() + ('' if now['open'] and now['healthy'] else '; NOT open and healthy')
            code = code if now['open'] and now['healthy'] else 1
            print(f'  {t.name}: {said}')
        elif crossing:
            print(f'  {t.name}: {why or "restarting"}; waits for: ' + ('; '.join(waiting(t)) or 'its restart'))
            code = code or 3
        else:
            print(f'  {t.name}: {why or "its restart was cut"} (unit {active}); NO crossing runs: `resume` starts it')
            code = 1
    return code


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest='command', required=True)
    for name in ('check', 'update'):
        c = commands.add_parser(name)
        c.add_argument('release')
        c.add_argument('--common', type=pathlib.Path, help='the new common settings of every Topic')
    for name in ('rollback', 'status', 'resume'):
        commands.add_parser(name)
    commands.add_parser('start').add_argument('config')
    commands.add_parser('cross').add_argument('name')
    a = parser.parse_args()
    try:
        common = a.common.read_text() if getattr(a, 'common', None) else None
        if a.command == 'check':
            for path in check(a.release, common):
                print(f'  update writes {path}')
            print('every Topic can run it')
        elif a.command == 'update':
            update(a.release, common)
        elif a.command == 'rollback':
            rollback()
        elif a.command == 'resume':
            with lock('all'):
                recover()
                launch()
        elif a.command == 'status':
            return status()
        elif a.command == 'start':
            start(a.config)
        else:
            cross(a.name)
    except Refused as e:
        print(e, file=sys.stderr)
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())
