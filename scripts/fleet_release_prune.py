#!/usr/bin/env python3
"""Retire superseded Gateway release directories on one fleet body after a verified roll.

Run on the body as root, only after the roll it follows is verified: the
fleet_body_check report of the new release (--fleet-check) must show the
selected binary carries the live tag and the Gateway unit runs it.

Two roots are considered, nothing else:

- the Gateway releases root (default /opt/daimon-gateway/releases), entries
  named gateway-YYYY.MM.DD.N;
- the Conversation app root (default /var/lib/daimon-app), entries named
  gateway-YYYY.MM.DD.N-conversation.

A tag is kept, with both of its directories, when it is the live tag, the
rollback tag, the target of a symlink in either root, or named by anything
that still depends on it:

- a running process: exe, cwd, root, argv, environment, memory maps, open fds
  and its mount table (/proc/<pid>/mountinfo); and the small regular files
  (<= 1 MiB) a process names in its argv or environment, e.g. --config X.json;
- a systemd unit file or drop-in on disk, system and user, including disabled,
  *.previous and backup copies (every regular file under the unit directories)
  and the small files those name (EnvironmentFile=, --config X);
- the Gateway configuration and every sibling that starts with its name
  (gateway.toml.phase*, *.candidate*, *.before*, backups), and any --scan-file.

This is the rule of the release GC in deploy/daimon-deploy (referenced_paths)
with one difference: here the scan fails closed. When any source cannot be
read completely (permission refused, a file over the size bound, the file
budget exhausted), nothing is removed and the exit status is 3. A process that
ends during the scan is not an error.

Removal is bounded: at most --max-remove tags per run (oldest first), only
real directories (never a symlink), only on the root's own filesystem (a
directory that contains a mount point is skipped), and every removed
directory is logged with its size. --dry-run prints the plan and removes
nothing.

Exit status: 0 done (or planned with --dry-run), 1 a removal failed,
2 refused before scanning (usage, unverified roll, missing live/rollback),
3 the reference scan was incomplete and nothing was removed.
"""
import argparse
import json
import os
import re
import shutil
import stat
import sys
from pathlib import Path

SCHEMA = 'daimon-gateway.fleet-release-prune/v1'
CHECK_SCHEMA = 'daimon-gateway.fleet-body-check/v1'
TAG = re.compile(r'^gateway-(\d{4})\.(\d{2})\.(\d{2})\.(\d+)$')
CONVERSATION_SUFFIX = '-conversation'
SCAN_FILE_MAX = 2**20          # one scanned file: regular, <= 1 MiB
SCAN_FILES_BUDGET = 4000       # files read per run
SCAN_FDS_MAX = 20000           # open fds inspected per process
DEFAULT_MAX_REMOVE = 6
SYSTEM_UNIT_DIRS = ('/etc/systemd/system', '/run/systemd/system', '/run/systemd/transient',
                    '/usr/local/lib/systemd/system', '/usr/lib/systemd/system', '/lib/systemd/system',
                    '/etc/systemd/user', '/usr/lib/systemd/user')
_PATH_TOKEN = re.compile(r"/[^\s\"'\0,;:=()\[\]{}<>|]+")
_NAME = r"([^/\s\"'\0,;:=()\[\]{}<>|]+)"


class Incomplete(Exception):
    """A reference source could not be read completely."""


def tag_key(tag):
    match = TAG.match(tag)
    return tuple(int(part) for part in match.groups()) if match else None


def tag_of(name, conversation):
    """The release tag a directory name under one root carries, or None."""
    if conversation:
        if not name.endswith(CONVERSATION_SUFFIX):
            return None
        name = name[:-len(CONVERSATION_SUFFIX)]
    return name if TAG.match(name) else None


def default_user_unit_dirs():
    dirs = ['/root/.config/systemd/user']
    try:
        dirs += [str(home / '.config/systemd/user') for home in sorted(Path('/home').iterdir())]
    except OSError:
        pass
    try:
        dirs += [str(run / 'systemd/transient') for run in sorted(Path('/run/user').iterdir())]
    except OSError:
        pass
    return dirs


class References:
    """Names under the two roots that a process, unit or configuration still names."""

    def __init__(self, roots):
        self.roots = [Path(r) for r in roots]
        patterns = []
        for root in self.roots:
            for form in sorted({str(root).rstrip('/'), os.path.realpath(root).rstrip('/')}):
                patterns.append(re.escape(form))
        self.pattern = re.compile('(?:' + '|'.join(patterns) + ')/' + _NAME)
        self.names = {}            # directory name -> first source that named it
        self.scanned = set()
        self.budget = SCAN_FILES_BUDGET

    def text(self, value, source):
        if isinstance(value, bytes):
            value = value.decode(errors='replace')
        for name in self.pattern.findall(value):
            self.names.setdefault(name, source)

    def read_file(self, path, source, required):
        """Scan one regular file. required: a failure makes the scan incomplete.

        A named (not required) file is skipped when it is executable or over the
        size bound: programs are not configuration and do not spend the budget.
        """
        path = os.path.realpath(path)
        if path in self.scanned:
            return
        try:
            info = os.stat(path)
        except FileNotFoundError:
            if required:
                raise Incomplete(f'{source}: {path} vanished')
            return
        except OSError as error:
            if required:
                raise Incomplete(f'{source}: {path}: {type(error).__name__}')
            return
        if not stat.S_ISREG(info.st_mode):
            return
        if not required and info.st_mode & 0o111:
            return
        if info.st_size > SCAN_FILE_MAX:
            if required:
                raise Incomplete(f'{source}: {path} is over {SCAN_FILE_MAX} bytes')
            return
        if self.budget <= 0:
            raise Incomplete('file budget exhausted')
        self.budget -= 1
        self.scanned.add(path)
        try:
            with open(path, 'rb') as handle:
                data = handle.read(SCAN_FILE_MAX + 1)
        except OSError as error:
            if required:
                raise Incomplete(f'{source}: {path}: {type(error).__name__}')
            return
        self.text(data, source)
        return data

    def named_file(self, value, source, cwd=None):
        """A small file a process or unit names (e.g. --config X.json): best effort."""
        if isinstance(value, bytes):
            value = value.decode(errors='replace')
        value = value.split('=', 1)[1] if value.startswith('-') and '=' in value else value
        value = value.lstrip('-@')
        if not value or '\n' in value or len(value) > 4096:
            return
        path = os.path.join(cwd, value) if cwd and not value.startswith('/') else value
        if not path.startswith('/') or path.startswith(('/proc/', '/sys/', '/dev/')):
            return
        # The file budget bounds the whole run; when it is spent the scan is incomplete.
        self.read_file(path, source, required=False)

    # ------------------------------------------------------------ processes

    def processes(self, proc):
        try:
            entries = [e for e in Path(proc).iterdir() if e.name.isdigit()]
        except OSError as error:
            raise Incomplete(f'{proc}: {type(error).__name__}')
        namespaces = set()
        for entry in entries:
            self.process(entry, namespaces)

    def process(self, entry, namespaces):
        source = f'process {entry.name}'

        def read(name):
            try:
                return (entry / name).read_bytes()
            except (FileNotFoundError, ProcessLookupError):
                return b''          # the process ended, or a kernel thread
            except OSError as error:
                if not entry.exists():
                    return b''
                raise Incomplete(f'{source} {name}: {type(error).__name__}')

        def link(name):
            try:
                return os.readlink(entry / name)
            except (FileNotFoundError, ProcessLookupError):
                return None
            except OSError as error:
                if not entry.exists():
                    return None
                raise Incomplete(f'{source} {name}: {type(error).__name__}')

        cwd = None
        for name in ('exe', 'cwd', 'root'):
            target = link(name)
            if target is not None:
                self.text(target, source)
                if name == 'cwd':
                    cwd = target
        argv = [a for a in read('cmdline').split(b'\0') if a]
        environ = [e for e in read('environ').split(b'\0') if e]
        for value in argv + environ:
            self.text(value, source)
        self.text(read('maps'), source)
        namespace = link('ns/mnt')
        if namespace is None or namespace not in namespaces:
            if namespace is not None:
                namespaces.add(namespace)
            self.text(read('mountinfo'), source)
        try:
            fds = os.scandir(entry / 'fd')
        except (FileNotFoundError, ProcessLookupError):
            fds = None
        except OSError as error:
            if entry.exists():
                raise Incomplete(f'{source} fd: {type(error).__name__}')
            fds = None
        if fds is not None:
            with fds:
                for count, fd in enumerate(fds):
                    if count >= SCAN_FDS_MAX:
                        raise Incomplete(f'{source}: more than {SCAN_FDS_MAX} open fds')
                    try:
                        self.text(os.readlink(fd.path), source)
                    except (FileNotFoundError, ProcessLookupError):
                        continue
        for value in argv:
            self.named_file(value, source, cwd)
        for value in environ:
            self.named_file(value.split(b'=', 1)[-1], source, cwd)

    # ------------------------------------------------------------ units and configs

    def unit_dirs(self, dirs):
        """Every regular file under the unit directories, enabled or not, and what it names."""
        named = []
        for directory in dirs:
            if not os.path.lexists(directory):
                continue
            errors = []
            for top, subdirs, files in os.walk(directory, onerror=errors.append, followlinks=False):
                for name in sorted(files) + sorted(subdirs):
                    path = os.path.join(top, name)
                    if os.path.islink(path):          # *.wants links, masks, aliases
                        try:
                            self.text(os.readlink(path), f'unit {path}')
                        except OSError as error:
                            raise Incomplete(f'unit {path}: {type(error).__name__}')
                for name in sorted(files):
                    path = os.path.join(top, name)
                    if os.path.islink(path):
                        continue
                    data = self.read_file(path, f'unit {path}', required=True)
                    if data:
                        named += [(token, path) for token in _PATH_TOKEN.findall(data.decode(errors='replace'))]
            if errors:
                raise Incomplete(f'unit directory {directory}: {type(errors[0]).__name__}')
        for token, path in named:           # one level: EnvironmentFile=, --config X
            self.named_file(token, f'file named by unit {path}')

    def configs(self, configs):
        """Each configuration and every sibling that starts with its name."""
        for config in configs:
            config = Path(config)
            try:
                siblings = sorted(p for p in config.parent.iterdir() if p.name.startswith(config.name))
            except OSError as error:
                raise Incomplete(f'config directory {config.parent}: {type(error).__name__}')
            if config not in siblings:
                raise Incomplete(f'config {config} is missing')
            for path in siblings:
                if path.is_dir() and not path.is_symlink():
                    for top, _, files in os.walk(path, followlinks=False):
                        for name in sorted(files):
                            full = os.path.join(top, name)
                            if not os.path.islink(full):
                                self.read_file(full, f'config {full}', required=True)
                elif not path.is_symlink():
                    self.read_file(path, f'config {path}', required=True)

    def files(self, paths):
        for path in paths:
            self.read_file(path, f'file {path}', required=True)


def verified_roll(report_path, live):
    """The fleet_body_check report proves the live tag is selected and running."""
    try:
        report = json.loads(Path(report_path).read_text())
    except (OSError, ValueError) as error:
        return f'fleet check report unreadable: {type(error).__name__}'
    if report.get('schema') != CHECK_SCHEMA:
        return 'fleet check report has another schema'
    checks = {c.get('check'): c for c in report.get('checks', []) if isinstance(c, dict)}
    release = checks.get('gateway_release')
    if not release or not release.get('ok'):
        return 'gateway_release did not pass'
    detail = release.get('detail') or {}
    if detail.get('tag') != live or detail.get('expected') != live:
        return f'gateway_release names {detail.get("tag")!r}, not the live tag'
    running = checks.get('running_gateway')
    if not running or not running.get('ok'):
        return 'running_gateway did not pass (run fleet_body_check with --unit)'
    return None


def entries(root, conversation):
    """(tag, path) of release directories directly under root; symlinks are returned apart."""
    found, links = [], []
    for entry in sorted(os.scandir(root), key=lambda e: e.name):
        if entry.is_symlink():
            links.append(entry.path)
            continue
        tag = tag_of(entry.name, conversation)
        if tag and entry.is_dir(follow_symlinks=False):
            found.append((tag, Path(entry.path)))
    return found, links


def measure(path, device):
    """Bytes on disk of a tree; None when it crosses into another filesystem or cannot be walked."""
    total = 0
    stack = [str(path)]
    while stack:
        current = stack.pop()
        try:
            info = os.lstat(current)
        except OSError:
            return None
        if info.st_dev != device:
            return None
        total += info.st_blocks * 512
        if stat.S_ISDIR(info.st_mode):
            try:
                with os.scandir(current) as it:
                    stack.extend(e.path for e in it)
            except OSError:
                return None
    return total


def plan(args):
    gateway_root, conversation_root = Path(args.gateway_root), Path(args.conversation_root)
    roots = {}
    for root, conversation in ((gateway_root, False), (conversation_root, True)):
        try:
            info = os.lstat(root)
        except FileNotFoundError:
            if conversation:
                continue
            raise
        if not stat.S_ISDIR(info.st_mode):
            raise NotADirectoryError(str(root))
        roots[root] = (conversation, info.st_dev)
    directories, links = [], []
    for root, (conversation, device) in roots.items():
        found, root_links = entries(root, conversation)
        directories += [(tag, path, root, device) for tag, path in found]
        links += root_links
    gateway_tags = {tag for tag, path, root, _ in directories if root == gateway_root}
    for tag, label in ((args.live, 'live'), (args.rollback, 'rollback')):
        if tag not in gateway_tags:
            raise LookupError(f'{label} release {tag} is not under {gateway_root}')

    kept = {args.live: 'live', args.rollback: 'rollback'}
    for link in links:
        target = Path(os.path.realpath(link))
        for root, (conversation, _) in roots.items():
            if target.parent == Path(os.path.realpath(root)):
                tag = tag_of(target.name, conversation)
                if tag:
                    kept.setdefault(tag, f'symlink {link}')

    refs = References(list(roots))
    refs.processes(args.proc)
    refs.unit_dirs(args.unit_dir if args.unit_dir else list(SYSTEM_UNIT_DIRS) + default_user_unit_dirs())
    refs.configs(args.config)
    refs.files(args.scan_file)
    for name, source in refs.names.items():
        tag = tag_of(name, False) or tag_of(name, True)
        if tag:
            kept.setdefault(tag, source)

    retire = sorted({tag for tag, *_ in directories} - set(kept), key=tag_key)
    return kept, retire, directories


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument('--live', required=True, help='the verified live tag, e.g. gateway-2026.12.10.12')
    parser.add_argument('--rollback', required=True, help='the tag kept for rollback (the predecessor)')
    parser.add_argument('--fleet-check', required=True,
                        help="fleet_body_check.py's JSON report for the live tag, run with --unit")
    parser.add_argument('--config', action='append', required=True,
                        help='a Gateway TOML; it and every sibling starting with its name are scanned')
    parser.add_argument('--scan-file', action='append', default=[], help='another file to scan for references')
    parser.add_argument('--unit-dir', action='append', default=[],
                        help='a systemd unit directory (default: the system and every user unit directory)')
    parser.add_argument('--gateway-root', default='/opt/daimon-gateway/releases')
    parser.add_argument('--conversation-root', default='/var/lib/daimon-app')
    parser.add_argument('--proc', default='/proc')
    parser.add_argument('--max-remove', type=int, default=DEFAULT_MAX_REMOVE,
                        help=f'tags removed at most per run (default {DEFAULT_MAX_REMOVE})')
    parser.add_argument('--dry-run', action='store_true', help='print the plan, remove nothing')
    args = parser.parse_args(argv)

    def emit(record):
        print(json.dumps(record, sort_keys=True), flush=True)

    def refuse(code, reason):
        emit({'schema': SCHEMA, 'ok': False, 'removed': [], 'refused': reason})
        return code

    if not tag_key(args.live) or not tag_key(args.rollback) or args.live == args.rollback:
        return refuse(2, 'live and rollback must be two different gateway-YYYY.MM.DD.N tags')
    if args.max_remove < 0:
        return refuse(2, '--max-remove must not be negative')
    problem = verified_roll(args.fleet_check, args.live)
    if problem:
        return refuse(2, problem)
    try:
        kept, retire, directories = plan(args)
    except Incomplete as error:
        return refuse(3, f'reference scan incomplete: {error}')
    except (OSError, LookupError) as error:
        return refuse(2, f'{type(error).__name__}: {error}')

    removed, skipped, failed = [], [], []
    for tag in retire[:args.max_remove]:
        for _, path, root, device in [d for d in directories if d[0] == tag]:
            size = measure(path, device)
            if size is None:
                skipped.append({'path': str(path), 'reason': 'crosses a filesystem or cannot be walked'})
                emit({'event': 'skipped', 'path': str(path), 'tag': tag})
                continue
            record = {'event': 'planned' if args.dry_run else 'removed', 'path': str(path), 'tag': tag, 'bytes': size}
            if args.dry_run:
                emit(record)
                removed.append(record)
                continue
            try:
                info = os.lstat(path)
                if not stat.S_ISDIR(info.st_mode) or info.st_dev != device:
                    raise OSError('changed since the plan')
                shutil.rmtree(path)
            except OSError as error:
                failed.append({'path': str(path), 'error': f'{type(error).__name__}: {error}'})
                emit({'event': 'failed', 'path': str(path), 'tag': tag, 'error': type(error).__name__})
                continue
            emit(record)
            removed.append(record)
    emit({'schema': SCHEMA, 'ok': not failed, 'dry_run': args.dry_run,
          'kept': dict(sorted(kept.items())), 'removed': removed, 'skipped': skipped, 'failed': failed,
          'deferred': retire[args.max_remove:], 'bytes': sum(r['bytes'] for r in removed)})
    return 1 if failed else 0


if __name__ == '__main__':
    sys.exit(main())
