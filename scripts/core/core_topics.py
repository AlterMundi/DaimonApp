#!/usr/bin/env python3
"""Every Topic of the new core on one release: the one that ROOT/current names.

  core_topics.py status         per Topic: the release it runs, why it has not crossed yet and since when
  core_topics.py check REL      whether every Topic can run REL, and go back; changes nothing
  core_topics.py update REL     the same check, and then `current` names REL
  core_topics.py rollback       `update` to the release before the last update

An update is that one change of `current`. Each entry sees it and leaves by itself at rest, and its unit starts it
again through `current`; this command restarts nobody. The Topics are the user's units that start ROOT/*/bin/daimon-entry,
as systemd has them loaded. Exit status: 0 done (`status`: every Topic runs `current`), 3 (`status`) some do not yet,
1 refused, nothing was changed. See docs/core-topics-update.md.
"""
import argparse
import datetime
import fcntl
import hashlib
import json
import os
import pathlib
import re
import subprocess
import sys
import urllib.request

ENTRY = 'bin/daimon-entry'
PROPERTIES = ('Id', 'ActiveState', 'SubState', 'MainPID', 'KillMode', 'Restart', 'NeedDaemonReload', 'ExecStart')
KEPT = 50  # updates on record


class Refused(Exception):
    """What was asked cannot be done; nothing was changed."""


def systemctl(*args):
    env = {'XDG_RUNTIME_DIR': f'/run/user/{os.getuid()}', **os.environ}
    ran = subprocess.run(['systemctl', '--user', *args], capture_output=True, text=True, env=env, timeout=60)
    if ran.returncode:
        raise Refused(f'systemctl {args[0]}: {ran.stderr.strip() or ran.returncode}')
    return ran.stdout


class Topic:
    def __init__(self, root, shown, start):
        self.unit = shown['Id']
        self.name = self.unit.removesuffix('.service').removeprefix('daimon-')
        self.shown, self.pid = shown, int(shown['MainPID'])
        self.program, *args = start.split()
        self.config = pathlib.Path(args[0]) if len(args) == 1 else None
        self.root = root

    def answer(self):
        """What its running entry says of its release: only the process of this unit counts."""
        try:
            ready = json.loads(pathlib.Path(json.loads(self.config.read_text())['ready_file']).read_text())
            if ready['pid'] != self.pid:
                return None, 'its entry is starting, or its ready file is of another process'
            with urllib.request.urlopen(f"http://{ready['status']}/v1/release", timeout=10) as r:
                return json.loads(r.read()), None
        except (OSError, ValueError, KeyError, TypeError) as e:
            return None, f'its entry does not say which release it runs ({e})'

    def files(self):
        """What a check is of: its configuration and the MCP lists that names."""
        config = json.loads(self.config.read_text())
        adapters = [config['adapter'], *config.get('adapters', {}).values()]
        lists = [pathlib.Path(a['mcp_servers']) for a in adapters if a.get('mcp_servers')]
        return {str(p): hashlib.sha256(p.read_bytes()).hexdigest() for p in [self.config, *lists]}

    def runs(self):
        """The release its process runs from, and whether it was started through `current`; none with no process."""
        try:
            exe = pathlib.Path(os.readlink(f'/proc/{self.pid}/exe'))
            started = pathlib.Path(f'/proc/{self.pid}/cmdline').read_bytes().split(b'\0')[0].decode()
        except OSError:
            return None, False
        return exe.parent.parent.name, started == str(self.root / 'current' / ENTRY)

    def unfit(self, now):
        """Why its unit would not follow `current`, or could cut its work."""
        want, says = str(self.root / 'current' / ENTRY), self.shown
        if self.program != want or self.config is None:
            return [f'its unit does not start {want} CONFIG']
        found = []
        if says['KillMode'] != 'process':
            found.append(f"KillMode={says['KillMode']}: a restart would kill the turns that run")
        if says['Restart'] not in ('on-failure', 'always'):
            found.append(f"Restart={says['Restart']}: nothing starts it again when it leaves")
        if says['NeedDaemonReload'] != 'no':
            found.append('its unit file changed and systemd has not read it (daemon-reload)')
        # One on `now` through `current` may be starting, or failing again and again: a rollback must be possible then.
        if self.pid and self.runs() != (now, True):
            said, why = self.answer()
            if why or not said['follows']:
                found.append(why or 'its running entry was not started through `current`: restart it once, at rest')
        return found


def topics(root):
    listed = [line.split()[0] for line in systemctl('list-unit-files', '--no-legend', '--plain', 'daimon-*.service').splitlines()]
    units = [u for u in listed if '@.' not in u]
    found = []
    if units:
        for block in systemctl('show', *(f'-p{p}' for p in PROPERTIES), *units).strip().split('\n\n'):
            shown = dict(line.split('=', 1) for line in block.splitlines() if '=' in line)
            start = re.search(r'argv\[\]=(.*?) ;', shown.get('ExecStart', ''))
            if start and start[1].split(' ')[0].endswith('/daimon-entry'):
                if missing := set(PROPERTIES) - set(shown):
                    raise Refused(f"systemd does not say {', '.join(sorted(missing))} of {shown.get('Id')}")
                found.append(Topic(root, shown, start[1]))
    if not found:
        raise Refused('no unit of this user starts an entry')
    return found


def current(root):
    link = root / 'current'
    if not link.is_symlink() or link.resolve().parent != root:
        raise Refused(f'{link} names no release of {root}')
    return link.resolve().name


def damaged(root, release):
    """Whether a release is whole: what its release.sha256 names, by content."""
    base, problems = root / release, []
    try:
        listed = [line.split(maxsplit=1) for line in (base / 'release.sha256').read_text().splitlines()]
        listed = {name.lstrip('*').removeprefix('./'): digest for digest, name in listed}
    except (OSError, ValueError) as e:
        return [f'{release}: no readable release.sha256 ({e})']
    if ENTRY not in listed:
        problems.append(f'{release}: release.sha256 does not name {ENTRY}')
    for name, digest in listed.items():
        try:
            with open(base / name, 'rb') as f:
                if hashlib.file_digest(f, 'sha256').hexdigest() != digest:
                    problems.append(f'{release}: {name} is not the file release.sha256 names')
        except OSError as e:
            problems.append(f'{release}: {name}: {e.strerror}')
    return problems


def cannot(root, release, topic):
    """Why this release cannot serve this Topic, in its own words."""
    try:
        ran = subprocess.run([root / release / ENTRY, 'check', topic.config], capture_output=True, text=True,
                             stdin=subprocess.DEVNULL, timeout=120)
        said = json.loads(ran.stdout)
    except (OSError, ValueError, subprocess.SubprocessError):
        return [f'{release} cannot check it (a release from before `daimon-entry check`?)']
    if ran.returncode == 0 and said.get('ok') is True:
        return []
    return [f'{release}: {p}' for p in said.get('problems') or ['refused, without a reason']]


def check(root, release, now):
    """Raises unless every Topic can go to `release` and come back to `now`. Returns what was checked."""
    if pathlib.PurePath(release).name != release or (root / release).is_symlink() or not (root / release).is_dir():
        raise Refused(f'{release} is not a release of {root}')
    both = dict.fromkeys((release, now))
    problems = [p for r in both for p in damaged(root, r)]
    checked, found = {}, [] if problems else topics(root)
    for t in found:
        bad = t.unfit(now)
        if not bad:
            try:
                checked[t.name] = t.files()
                bad = [p for r in both for p in cannot(root, r, t)]
            except (OSError, ValueError, KeyError, TypeError) as e:
                bad = [f'its configuration: {e}']
        print(f"  {t.name}: {'FAILS' if bad else 'ok'}", flush=True)
        problems += [f'{t.name}: {b}' for b in bad]
    if problems:
        raise Refused('\n'.join(['nothing was changed; the check failed:', *problems]))
    return checked


def flip(root, release):
    new = root / '.current.new'
    new.unlink(missing_ok=True)
    new.symlink_to(release)
    os.replace(new, root / 'current')
    at = os.open(root, os.O_RDONLY)
    os.fsync(at)
    os.close(at)


def records(root):
    path = root / 'updates.json'
    return path, json.loads(path.read_text()) if path.exists() else []


def update(root, release):
    with open(root / '.update.lock', 'w') as held:
        fcntl.flock(held, fcntl.LOCK_EX)
        now = current(root)
        if release is None:
            last = next((r for r in reversed(records(root)[1]) if r['to'] == now), None)
            if last is None:
                raise Refused(f'no update to {now} is on record; name the release: update REL')
            release = last['from']
        print(f'{now} -> {release}', flush=True)
        checked = check(root, release, now)
        if release != now:
            after = {t.name: t.files() for t in topics(root)}
            if after != checked:
                raise Refused('nothing was changed: a Topic changed while it was checked; run it again')
            path, kept = records(root)
            kept.append({'at': datetime.datetime.now(datetime.UTC).isoformat(timespec='seconds'), 'from': now, 'to': release})
            new = path.with_suffix('.new')
            new.write_text(json.dumps(kept[-KEPT:], indent=1) + '\n')
            os.replace(new, path)
            flip(root, release)
            print(f'current is {release}; each Topic crosses at rest', flush=True)
        # Nobody runs there, so nothing is cut: one that could not start gets another chance.
        for t in topics(root):
            if t.shown['ActiveState'] == 'failed':
                systemctl('reset-failed', t.unit)
                systemctl('start', '--no-block', t.unit)
                print(f'{t.name}: had failed; started again', flush=True)


def ago(ms):
    if ms is None:
        return ''
    s = max(0, int(datetime.datetime.now().timestamp() - ms / 1000))
    return f' (for {s // 3600}h{s % 3600 // 60:02}m{s % 60:02}s)'


def status(root):
    now, behind = current(root), False
    print(f'current: {now}')
    for t in topics(root):
        said, why = t.answer() if t.pid else (None, f"not running: {t.shown['ActiveState']} ({t.shown['SubState']})")
        if said:
            runs, since = said['release'], ago(said.get('why_since') or said.get('since'))
            why = said['why'] or (None if runs == now else 'about to cross')
            why = why and why + since
            if said.get('mcp_servers'):
                print(f"  {t.name}: its MCP server list was edited and is not used: {said['mcp_servers']}")
        else:
            runs = t.runs()[0] or '-'
        behind |= runs != now
        print(f"  {t.name}: {runs}" + (f'  {why}' if why else ''))
    return 3 if behind else 0


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument('--root', type=pathlib.Path, default=pathlib.Path(__file__).resolve().parents[2],
                    help='the directory of the releases (default: the one this release is in)')
    ap.add_argument('command', choices=('status', 'check', 'update', 'rollback'))
    ap.add_argument('release', nargs='?')
    a = ap.parse_args()
    if (a.command in ('check', 'update')) != (a.release is not None):
        ap.error(f"{a.command} takes {'a release' if a.release is None else 'no release'}")
    root = a.root.resolve()
    try:
        if a.command == 'status':
            return status(root)
        if a.command == 'check':
            check(root, a.release, current(root))
        else:
            update(root, a.release)
    except (Refused, subprocess.SubprocessError, OSError) as e:
        print(e, file=sys.stderr)
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())
