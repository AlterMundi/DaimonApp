#!/usr/bin/env python3
"""daimon-deploy: one deploy tool for DaimonApp components (Gateway, TeleDaimon, the core) and for the fleet.

Releases are built only from tags on the default branch into
RELEASES/<tag>/ (never edited after the build). RELEASES/current names the last
one that worked, `previous` the one before it, and `next` the one that a change
goes to until it is at its end. A deploy takes the component+host lock, drains
(bounded wait for a quiet Gateway, then a recorded cut with snapshot and
recovery; with --at-rest it never cuts), selects through the supported selector,
checks serving, watches, brings the one that worked back if the new one does not
serve, rehearses the Claude account switch read-only and removes every release
that none of the three names. A new core with an earlier Gateway is the one state
that never is: the Gateway goes up before the core and down after it, and each
command refuses the other order by itself.

Host configuration (never in the repository): ~/.config/daimon-deploy/daimon-deploy.toml
See docs/daimon-deploy.md. Standard library only.
"""
from __future__ import annotations

import argparse
import contextlib
import datetime as _dt
import fcntl
import hashlib
import io
import itertools
import json
import os
import re
import shutil
import sqlite3
import subprocess
import sys
import tarfile
import time
import tomllib
import uuid
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import core_release  # noqa: E402  (beside this file in every release)

HERE = Path(__file__).resolve().parent
UNITS = Path.home() / ".config/systemd/user"
GATEWAY_DROPIN = "zzzzzzzzzzzzz-daimon-deploy-gateway.conf"
CONFIG = Path(os.environ.get("DAIMON_DEPLOY_CONFIG", "~/.config/daimon-deploy/daimon-deploy.toml")).expanduser()
TAG_RE = re.compile(r"^gateway-(\d{4})\.(\d{2})\.(\d{2})\.(\d+)$")
PLACEHOLDER = "@RELEASE@"
RELEASE_TREES = ("adapters", "scripts", "dashboard", "deploy")
EVIDENCE_SUFFIXES = (".json", ".log", ".md", ".txt", "source-head")
# The admission pause spans the drain plus the selection; the Gateway bounds it too.
PAUSE_SELECT_SECONDS = 300
PAUSE_MAX_SECONDS = 1800

# Exit codes (kept from the 2026-12-05 coordinator so existing readers keep working).
EXIT_OK, EXIT_PRECONDITION = 0, 2
EXIT_BODY = 1                   # fleet check: a body is cut, down or not reached; the result says which
EXIT_IN_GATEWAY_CGROUP = 64
EXIT_SELECTION_FAILED = 70      # selector failed and restored the predecessor itself
EXIT_ROLLED_BACK = 71           # a probe failed after selection; previous is serving
EXIT_ROLLBACK_FAILED = 72       # rollback selection failed: inspect
EXIT_LOCKED = 73                # another deploy holds the component lock
EXIT_LIVE_CHANGED = 74          # serving binary changed while draining
DISK_GUARD = 75                 # of cargo's guard of the disk: no room to build yet
# A rollback selection is retried: the selector restores its predecessor on failure.
ROLLBACK_SELECT_ATTEMPTS = 3
ROLLBACK_RETRY_SECONDS = 20.0


class Refused(Exception):
    def __init__(self, message, code=EXIT_PRECONDITION):
        super().__init__(message)
        self.code = code


def now_iso():
    return _dt.datetime.now(_dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def log(*parts):
    print(now_iso(), *parts, flush=True)


def sha256(path):
    digest = hashlib.sha256()
    with open(path, "rb") as stream:
        for block in iter(lambda: stream.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def write_json(path, value):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.with_name(path.name + ".tmp")
    temporary.write_text(json.dumps(value, indent=1, sort_keys=True) + "\n")
    temporary.chmod(0o600)
    os.replace(temporary, path)


def run(argv, *, check=True, env=None, timeout=None, cwd=None, capture=True, pass_fds=()):
    merged = dict(os.environ, **(env or {}))
    result = subprocess.run([str(a) for a in argv], capture_output=capture, text=True, env=merged,
                            timeout=timeout, cwd=cwd, pass_fds=pass_fds)
    if check and result.returncode:
        tail = ((result.stderr or "") + (result.stdout or ""))[-1500:] if capture else ""
        raise Refused(f"{Path(str(argv[0])).name} {' '.join(map(str, argv[1:3]))} failed ({result.returncode}): {tail}")
    return result


# ---------------------------------------------------------------- configuration

def expand(value):
    if isinstance(value, str):
        return str(Path(value).expanduser()) if value.startswith("~") else value
    if isinstance(value, list):
        return [expand(v) for v in value]
    return value


def load_config(path=CONFIG):
    if not Path(path).exists():
        raise Refused(f"no host configuration at {path}; see docs/daimon-deploy.md")
    data = tomllib.loads(Path(path).read_text())
    return {section: {k: expand(v) for k, v in values.items()} for section, values in data.items()}


# ---------------------------------------------------------------- systemd

def user_env():
    uid = os.getuid()
    return {"XDG_RUNTIME_DIR": os.environ.get("XDG_RUNTIME_DIR", f"/run/user/{uid}"),
            "DBUS_SESSION_BUS_ADDRESS": os.environ.get("DBUS_SESSION_BUS_ADDRESS", f"unix:path=/run/user/{uid}/bus")}


def systemctl(*args, timeout=30, check=True):
    return run(["systemctl", "--user", *args], env=user_env(), timeout=timeout, check=check)


def prop(unit, name):
    return systemctl("show", unit, f"--property={name}", "--value", timeout=8).stdout.strip()


def main_pid(unit):
    try:
        return int(prop(unit, "MainPID") or 0)
    except (ValueError, Refused):
        return 0


def proc_argv(pid):
    return Path(f"/proc/{pid}/cmdline").read_bytes().rstrip(b"\0").decode().split("\0")


def proc_exe(pid):
    return os.path.realpath(f"/proc/{pid}/exe")


def cpu_seconds(pid):
    """What the process PID has used of the processor, or None."""
    try:
        fields = Path(f"/proc/{pid}/stat").read_text().rpartition(")")[2].split()
        return (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")
    except (OSError, IndexError, ValueError):
        return None


@contextlib.contextmanager
def paused(timers, sleep=time.sleep, minutes=15):
    """What these timers of the user start waits until the end: what one started is waited for, and at the end each that is enabled runs again,
    also one that an earlier act left stopped when it was cut."""
    try:
        for timer in timers:
            systemctl("stop", timer)
            service = prop(timer, "Unit") or timer.replace(".timer", ".service")
            for _ in range(30 * minutes):
                if not prop(service, "ActiveState").startswith(("activ", "reload")):
                    break
                sleep(2)
            else:
                raise Refused(f"{service} did not end in {minutes} minutes")
        yield
    finally:
        for timer in timers:
            if prop(timer, "UnitFileState").startswith("enabled"):
                systemctl("start", timer, check=False)


def refuse_inside(unit):
    cgroup = Path("/proc/self/cgroup").read_text()
    if unit in cgroup:
        raise Refused(f"refusing to run inside {unit}'s cgroup; use --launch", EXIT_IN_GATEWAY_CGROUP)


# ---------------------------------------------------------------- lock + operator record

HELD = []  # the numbers of the locks of this act, which the selector gets too: a dead parent does not free what its child can still change


@contextlib.contextmanager
def component_lock(releases, component, action, extra_locks=()):
    """One lock per component and host; legacy coordinator locks are held too."""
    releases = Path(releases)
    releases.mkdir(parents=True, exist_ok=True)
    handles = []
    try:
        of = core_release.topics_of(core_release.TOPIC / "releases.py", releases)
        try:
            before = of.lock_place(releases / ".deploy.lock")
        except of.Busy as error:
            raise Refused(f"{error} (operator record: {read_json(releases / 'operator.json')})", EXIT_LOCKED) from None
        handles += [before] if before else []
        for path in [releases / ".deploy.lock/held", *map(Path, extra_locks)]:
            path.parent.mkdir(parents=True, exist_ok=True)
            handle = open(path, "a")
            try:
                fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                handle.close()
                holder = read_json(releases / "operator.json")
                raise Refused(f"{path} is held (operator record: {holder})", EXIT_LOCKED)
            handles.append(handle)
        record = {"component": component, "action": action, "pid": os.getpid(),
                  "operator": operator_name(),
                  "cgroup": Path("/proc/self/cgroup").read_text().strip().split("::")[-1],
                  "started_at": now_iso()}
        write_json(releases / "operator.json", record)
        HELD.extend(h.fileno() for h in handles)
        yield record
    finally:
        for handle in reversed(handles):
            with contextlib.suppress(ValueError):
                HELD.remove(handle.fileno())
            handle.close()


def operator_name():
    import pwd
    return (os.environ.get("DAIMON_DEPLOY_OPERATOR") or os.environ.get("USER")
            or pwd.getpwuid(os.getuid()).pw_name)


def cargo_build(command, tree, env):
    """COMMAND in TREE, with the very toolchain that the tree names. The guard of the disk is waited for, and never lowered."""
    wanted = tomllib.loads((Path(tree) / "rust-toolchain.toml").read_text())["toolchain"]["channel"]
    rustc = run(["rustc", "--version"], cwd=str(tree), env=env).stdout.strip()
    if rustc.split()[1:2] != [wanted]:
        raise Refused(f"the tree is built with rustc {wanted}, and here is {rustc}")
    while code := run(command, cwd=str(tree), env=env, timeout=7200, capture=False, check=False).returncode:
        if code != DISK_GUARD:
            raise Refused(f"{' '.join(map(str, command[:3]))} failed ({code})")
        log("no room to build yet")
        time.sleep(60)
    return rustc


def git_blob_sha(path):
    data = Path(path).read_bytes()
    return hashlib.sha1(b"blob %d\0" % len(data) + data).hexdigest()


def tree_drift(release, tracked):
    """Files of the release trees that differ from the tag ('tracked': path -> blob sha).

    A release is never edited; a hot-applied adapter shows up here until a new
    tag carries it. Returns {"changed": [...], "added": [...], "missing": [...]}."""
    release = Path(release)
    present = {}
    for tree in RELEASE_TREES:
        root = release / tree
        if root.is_dir():
            for path in root.rglob("*"):
                if path.is_file() and not path.is_symlink() and "__pycache__" not in path.parts:
                    present[str(path.relative_to(release))] = git_blob_sha(path)
    return {"changed": sorted(p for p in present if p in tracked and present[p] != tracked[p]),
            "added": sorted(p for p in present if p not in tracked),
            "missing": sorted(p for p in tracked if p not in present and "__pycache__" not in p)}


def read_json(path, default=None):
    try:
        return json.loads(Path(path).read_text())
    except (OSError, ValueError):
        return default


def history(releases, entry):
    entry = {"at": now_iso(), **entry}
    with open(Path(releases) / "history.jsonl", "a") as stream:
        stream.write(json.dumps(entry, sort_keys=True) + "\n")


# ---------------------------------------------------------------- tags and releases

def next_tag(existing, today):
    """gateway-YYYY.MM.DD.N with N one past the highest of that day."""
    prefix = f"gateway-{today:%Y.%m.%d}."
    taken = [int(t[len(prefix):]) for t in existing if t.startswith(prefix) and t[len(prefix):].isdigit()]
    return prefix + str(max(taken, default=0) + 1)


def git(repo, *args, check=True, timeout=300):
    return run(["git", "-C", repo, *args], check=check, timeout=timeout)


def resolve_tag(repo, branch, tag):
    if not TAG_RE.match(tag):
        raise Refused(f"{tag!r} is not a release tag (gateway-YYYY.MM.DD.N)")
    git(repo, "fetch", "-q", "origin", branch, "--tags", "--force")
    commit = git(repo, "rev-parse", f"refs/tags/{tag}^{{commit}}").stdout.strip()
    on_branch = git(repo, "merge-base", "--is-ancestor", commit, f"origin/{branch}", check=False).returncode == 0
    if not on_branch:
        raise Refused(f"{tag} ({commit[:8]}) is not on origin/{branch}; releases come only from the default branch")
    return commit


def release_dirs(releases):
    root = Path(releases)
    if not root.is_dir():
        return []
    return sorted(p for p in root.iterdir() if p.is_dir() and not p.is_symlink() and TAG_RE.match(p.name))


def link_target(releases, name):
    link = Path(releases) / name
    return Path(os.path.realpath(link)) if link.is_symlink() else None


def set_link(releases, name, target):
    link = Path(releases) / name
    temporary = link.with_name(f".{name}.tmp")
    temporary.unlink(missing_ok=True)
    temporary.symlink_to(Path(target))
    os.replace(temporary, link)


def going(releases):
    """The tags of RELEASES/next: the one that a change goes to until it is at its end, and the others that could still be started then."""
    try:
        return (Path(releases) / "next").read_text().split()
    except FileNotFoundError:
        return []


def render(text, release):
    return text.replace(PLACEHOLDER, str(release))


def rebase_text(text, rebase_from, tree_paths):
    """Replace absolute paths under the given release dirs with @RELEASE@.

    A path whose tail is a repository file (adapters/, scripts/, dashboard/) or a
    carried file becomes @RELEASE@/<tail>; the caller carries the others.
    Returns (template, carried) with carried = {tail: source path}."""
    carried = {}
    for base in sorted({str(Path(b)) for b in rebase_from}, key=len, reverse=True):
        pattern = re.compile(re.escape(base) + r"/([^\"'\s]+)")

        def swap(match):
            tail = match.group(1)
            if tail.split("/", 1)[0] not in tree_paths:
                carried[tail] = f"{base}/{tail}"
            return f"{PLACEHOLDER}/{tail}"
        text = pattern.sub(swap, text)
    return text, carried


def outside_release_copies(text, release_root, final):
    """Paths outside the release that name a file the release itself ships.

    A profile line that runs <somewhere>/scripts/matrix_operator.py while the
    release carries scripts/matrix_operator.py serves that other copy, not the
    tag. Returns [{path, release_file, equal}] with equal = same bytes."""
    found, seen = [], set()
    for path in re.findall(r"/[^\"'\s,\]]+", text):
        if path in seen or path.startswith(str(final) + "/"):
            continue
        seen.add(path)
        for tree in RELEASE_TREES:
            marker = f"/{tree}/"
            if marker not in path:
                continue
            tail = tree + "/" + path.rsplit(marker, 1)[1]
            shipped = Path(release_root) / tail
            if shipped.is_file():
                equal = Path(path).is_file() and sha256(path) == sha256(shipped)
                found.append({"path": path, "release_file": tail, "equal": equal})
                break
    return found


def free_enough(path, percent=15.0, absolute=100 * 2**30):
    usage = shutil.disk_usage(path)
    floor = min(usage.total * percent / 100.0, absolute)
    return usage.free >= floor, usage.free, floor


# ---------------------------------------------------------------- GC

SCAN_FILE_MAX = 2**20          # config files named by a process or unit: regular, <= 1 MiB
SCAN_FILES_BUDGET = 4000       # at most this many named files read per GC plan
SCAN_FDS_MAX = 20000           # open fds inspected per process
UNIT_PROPERTIES = ("Id,FragmentPath,DropInPaths,ExecStart,ExecStartPre,ExecStartPost,ExecReload,"
                   "ExecStop,ExecStopPost,WorkingDirectory,RootDirectory,Environment,EnvironmentFiles")
_PATH_TOKEN = re.compile(r"/[^\s\"'\0,;:=()\[\]{}<>|]+")


class _References:
    """Release names under one releases root that something running still names.

    Every source is read best-effort: a source that cannot be read adds nothing,
    a path that cannot be classified is kept, never removed.
    """

    def __init__(self, root):
        self.root = Path(root)
        roots = {str(self.root), os.path.realpath(self.root)}
        self.pattern = re.compile("(?:" + "|".join(re.escape(r.rstrip("/")) for r in sorted(roots)) +
                                  r")/([^/\s\"'\0,;:=()\[\]{}<>|]+)")
        self.names = set()
        self.scanned = set()
        self.budget = SCAN_FILES_BUDGET
        self.exhausted = False

    def text(self, value):
        if isinstance(value, bytes):
            value = value.decode(errors="replace")
        for name in set(self.pattern.findall(value)) - self.names:
            self.names.add(name)
            link = self.root / name
            if link.is_symlink():          # current/previous or any alias: keep its target
                self.names.add(Path(os.path.realpath(link)).name)

    def named_file(self, value, cwd=None):
        """Scan a small regular file a process or unit names (e.g. --config X.json)."""
        if isinstance(value, bytes):
            value = value.decode(errors="replace")
        value = value.split("=", 1)[1] if value.startswith("-") and "=" in value else value
        value = value.lstrip("-@")
        if not value or "\n" in value or len(value) > 4096:
            return
        path = os.path.join(cwd, value) if cwd and not value.startswith("/") else value
        if not path.startswith("/") or path.startswith(("/proc/", "/sys/", "/dev/")):
            return
        try:
            path = os.path.realpath(path)
            if path in self.scanned:
                return
            if self.budget <= 0:
                self.exhausted = True
                return
            info = os.stat(path)
            if not (os.path.isfile(path) and info.st_size <= SCAN_FILE_MAX):
                return
            self.scanned.add(path)
            self.budget -= 1
            with open(path, "rb") as handle:
                self.text(handle.read(SCAN_FILE_MAX))
        except (OSError, ValueError):
            return

    def process(self, entry):
        def read(name):
            try:
                return (entry / name).read_bytes()
            except OSError:
                return b""
        cwd = None
        for link in ("exe", "cwd", "root"):
            try:
                target = os.readlink(entry / link)
            except OSError:
                continue
            self.text(target)
            if link == "cwd":
                cwd = target
        argv = [a for a in read("cmdline").split(b"\0") if a]
        environ = [e for e in read("environ").split(b"\0") if e]
        for arg in argv:
            self.text(arg)
        for variable in environ:
            self.text(variable)
        self.text(read("maps"))
        try:
            fds = os.scandir(entry / "fd")
        except OSError:
            fds = None
        if fds is not None:
            with fds:
                for count, fd in enumerate(fds):
                    if count >= SCAN_FDS_MAX:
                        break
                    try:
                        self.text(os.readlink(fd.path))
                    except OSError:
                        continue
        # Small files a running process names (argv or environment values): a
        # JSON/TOML config may carry a release path (e.g. a provider_source).
        for arg in argv:
            self.named_file(arg, cwd)
        for variable in environ:
            self.named_file(variable.split(b"=", 1)[-1], cwd)

    def processes(self, proc):
        try:
            entries = [e for e in Path(proc).iterdir() if e.name.isdigit()]
        except OSError:
            return
        for entry in entries:
            self.process(entry)

    def units(self, show_text):
        """Loaded unit properties, their unit files + drop-ins and files those name."""
        self.text(show_text)
        unit_files, named = set(), []
        for line in show_text.splitlines():
            key, _, value = line.partition("=")
            if key in ("FragmentPath", "DropInPaths"):
                unit_files.update(value.split())
            elif key and value:
                named += _PATH_TOKEN.findall(value)
        for path in sorted(unit_files):
            try:
                with open(path, "rb") as handle:
                    text = handle.read(SCAN_FILE_MAX).decode(errors="replace")
            except OSError:
                continue
            self.text(text)
            named += _PATH_TOKEN.findall(text)
        for path in named:   # one level: EnvironmentFile=, --config X in units
            self.named_file(path)


def loaded_unit_properties():
    """`systemctl show` of every loaded unit, system and the user's; '' when unavailable."""
    out = []
    for scope in ([], ["--user"]):
        try:
            result = subprocess.run(["systemctl", *scope, "show", "*", f"--property={UNIT_PROPERTIES}"],
                                    capture_output=True, text=True, timeout=20,
                                    env={**os.environ, **user_env()} if scope else None)
        except (OSError, subprocess.SubprocessError):
            continue
        out.append(result.stdout)
    return "\n".join(out)


def referenced_paths(root, proc="/proc", unit_properties=loaded_unit_properties):
    """Release names under root that a running process or loaded unit still names.

    Sources: each process's exe, cwd, root, argv, environment, memory maps and
    open fds; small regular files (<= 1 MiB) named in a process's argv or
    environment, such as a --config JSON/TOML whose text names a release path;
    every loaded systemd unit (system and the user's): its ExecStart,
    WorkingDirectory and Environment, its unit file and drop-ins and the small
    files those name (EnvironmentFile=, config paths). Anything unreadable adds
    nothing to scan, and every name matched is kept. If the file budget runs
    out before everything named was read, every release is kept.
    """
    refs = _References(root)
    refs.processes(proc)
    if unit_properties is not None:
        refs.units(unit_properties() or "")
    if refs.exhausted:   # could not read everything named: keep every release
        refs.names |= {p.name for p in release_dirs(root)}
    return refs.names


def console_adapter_links(consoles):
    """Each Claude console's adapter link (CONSOLES/<topic>/adapter) and its target."""
    root = Path(consoles).expanduser() if consoles else None
    if root is None or not root.is_dir():
        return []
    found = []
    for entry in sorted(root.iterdir()):
        link = entry / "adapter"
        if entry.name.isdigit() and link.is_symlink():
            try:
                found.append((link, os.readlink(link)))
            except OSError:
                continue
    return found


def release_order(release):
    """Tags are of one branch, in the order of their names."""
    return [int(part) for part in re.findall(r"\d+", Path(release).name)]


def percent(before, after, seconds):
    """Of one processor, or None where it is not known."""
    return round(100 * (after - before) / seconds, 1) if None not in (before, after) and seconds >= 1 else None


def release_of(releases, target):
    """The release directory name a path lies in, or None outside RELEASES."""
    roots = {os.path.realpath(releases), str(Path(releases))}
    for root in roots:
        prefix = root.rstrip("/") + "/"
        if target.startswith(prefix):
            return target[len(prefix):].split("/", 1)[0] or None
    return None


def repoint_console_adapters(consoles, releases, release):
    """Point every console adapter link that names a release at RELEASE.

    A console's settings and MCP config name its stable adapter link, and the
    console worker repoints it at the serving release on each Gateway turn. A
    console with no Gateway turn since an earlier rollout kept that release's
    hooks: Eko consoles 73 and 105 still ran 2026.12.09.6's loop-guard hook
    after 12.10.17 served, and its decider failed with seat_refused (fixed in
    #1506). Retiring such a release would leave the hooks missing; a missing
    PreToolUse script exits 2, which blocks every tool call. Links outside
    RELEASES are left alone."""
    target = Path(releases) / Path(release).name / "adapters" / "claude"
    if not target.is_dir():
        return []
    moved = []
    for link, current in console_adapter_links(consoles):
        name = release_of(releases, current)
        if name is None or name == Path(release).name:
            continue
        staged = link.parent / f".adapter.deploy.{os.getpid()}"
        with contextlib.suppress(FileNotFoundError):
            staged.unlink()
        os.symlink(str(target), staged)
        os.replace(staged, link)
        moved.append({"console": link.parent.name, "from": name})
    return moved


def gc_plan(releases, keep_extra=(), consoles=None):
    keep = {p.name for p in (link_target(releases, name) for name in ("current", "previous")) if p} | set(going(releases))
    keep |= set(keep_extra) | referenced_paths(releases)
    keep |= {p.name for p in sorted(release_dirs(releases), key=release_order)[-1:]}  # its commands are the ones to use, also after a way back
    # A console adapter link still naming a release keeps it: its hooks run from there.
    keep |= {name for _, target in console_adapter_links(consoles)
             if (name := release_of(releases, target))}
    return [p for p in release_dirs(releases) if p.name not in keep], sorted(keep)


def retire(release, retired):
    retired = Path(retired)
    retired.mkdir(parents=True, exist_ok=True)
    archive = retired / f"{release.name}-evidence.tar.gz"
    with tarfile.open(archive, "w:gz") as tar:
        for path in sorted(release.rglob("*")):
            if path.is_file() and not path.is_symlink() and path.name.endswith(EVIDENCE_SUFFIXES) \
                    and path.stat().st_size <= 4 * 2**20 and not path.relative_to(release).parts[0] in RELEASE_TREES:
                tar.add(path, arcname=f"{release.name}/{path.relative_to(release)}")
    shutil.rmtree(release)
    return archive


def gc(releases, apply, keep_extra=(), consoles=None):
    doomed, keep = gc_plan(releases, keep_extra, consoles)
    if apply:
        for release in doomed:
            retire(release, Path(releases) / "retired")
    return {"kept": keep, "removed" if apply else "would_remove": [p.name for p in doomed]}


# ---------------------------------------------------------------- drain

QUIET_CHECKS = {
    "unresident_turns": """SELECT group_concat(t.id) FROM turns t
        WHERE t.status='running' AND coalesce(t.execution_harness,'codex')!='codex'
          AND t.resident_attempt IS NULL AND t.session_id NOT IN (SELECT value FROM json_each(?1))""",
    "codex_turns_without_native_turn": """SELECT group_concat(t.id) FROM turns t
        WHERE t.status='running' AND coalesce(t.execution_harness,'codex')='codex'
          AND NOT EXISTS(SELECT 1 FROM native_collections c WHERE c.local_turn=t.id AND c.first_turn IS NOT NULL)
          AND NOT EXISTS(SELECT 1 FROM interaction_instructions i WHERE json_extract(i.doc,'$.local_turn')=t.id
                         AND json_extract(i.doc,'$.native_turn') IS NOT NULL)
          AND NOT EXISTS(SELECT 1 FROM incoming_updates u JOIN native_input_receipts r ON r.update_id=u.update_id
                         WHERE u.turn_id=t.id AND r.native_turn IS NOT NULL)""",
    "goal_dispatch": "SELECT nullif(count(*),0) FROM gateway_goals WHERE pending_dispatch!=0",
    "queued_telegram": """SELECT group_concat(substr(i.id,1,8)) FROM interaction_instructions i
        JOIN interaction_sources s ON s.id=i.input_id WHERE i.phase='queued' AND s.channel LIKE 'telegram:%'""",
}


def paused_count(journal):
    """Originals the Gateway deferred under the rollout fence (count only)."""
    try:
        with contextlib.closing(sqlite3.connect(f"file:{journal}?mode=ro", uri=True, timeout=4)) as db:
            return db.execute("SELECT count(*) FROM bot_state WHERE key GLOB 'portable_rollout_deferred:*'").fetchone()[0]
    except sqlite3.Error:
        return None


def console_sessions(root):
    root = Path(root)
    if not root.is_dir():
        return []
    return sorted(int(p.name) for p in root.iterdir()
                  if p.is_dir() and p.name.isdigit() and (p / "turn-active").exists())


# With --at-rest also what a cut would leave to be taken up again: every turn, of a console or a resident too.
EVERY_TURN = {"running_turns": "SELECT group_concat(id) FROM turns WHERE status IN ('running','observing')"}


def quiet_sample(journal, consoles, every=False):
    held = json.dumps(console_sessions(consoles))
    with contextlib.closing(sqlite3.connect(f"file:{journal}?mode=ro", uri=True, timeout=4)) as db:
        return {name: db.execute(sql, (held,) if "?1" in sql else ()).fetchone()[0]
                for name, sql in {**QUIET_CHECKS, **(EVERY_TURN if every else {})}.items()}


def drain(sample, minutes, settle=5.0, interval=20.0, clock=time.monotonic, sleep=time.sleep):
    """Bounded wait for a quiet Gateway. Returns ("quiet"|"cut", last sample).

    After 'minutes' with work still running the deploy goes ahead as a cut: the
    snapshot and recovery keep every interrupted turn recoverable (Nicolás,
    2026-12-05: deploy promptly, with a cut and recovery when needed)."""
    deadline = clock() + 60 * minutes
    last = {}
    while True:
        last = sample()
        if not any(last.values()):
            sleep(settle)
            last = sample()
            if not any(last.values()):
                return "quiet", last
        if clock() >= deadline:
            return "cut", last
        log("draining; busy:", {k: v for k, v in last.items() if v})
        sleep(interval)


# ---------------------------------------------------------------- probes

FAILURE_LINES = ("Resident worker exited without a native outcome", "console_start_failed",
                 "console_unit_start_failed", "panicked")


OWNER_CONTROL_ATTEMPTS = 3
OWNER_CONTROL_PAUSE = 2.0


def owner_control_ok(binary, profile, attempts=OWNER_CONTROL_ATTEMPTS, pause=OWNER_CONTROL_PAUSE, sleep=time.sleep):
    """One read-only owner-control reply, retried a few times.

    The owner socket serves four connections at a time and drops an extra one;
    a busy moment is not an unhealthy Gateway. On 2026-12-08 a single refused
    probe at minute 8 of the watch rolled back a healthy release."""
    for attempt in range(attempts):
        if attempt:
            sleep(pause)
        try:
            reply = run([binary, "--control", profile, "coordination", "graph", '{"limit":1}'], timeout=15,
                        check=False)
            if json.loads(reply.stdout).get("ok") is True:
                return True
        except (ValueError, AttributeError, OSError, subprocess.SubprocessError):
            pass
        log(f"owner control did not answer (attempt {attempt + 1} of {attempts})")
    return False


def journal_failures(unit, since):
    text = run(["journalctl", "--user", "-u", unit, "--since", since, "--no-pager", "-o", "cat"],
               env=user_env(), timeout=20, check=False).stdout
    return [line for line in text.splitlines() if any(f in line for f in FAILURE_LINES)]


def watch(unit, binary, profile, others, minutes, interval=10.0, extra=None):
    """Probe every interval for 'minutes'. Returns None when healthy, else the reason."""
    pid = main_pid(unit)
    since = time.strftime("%Y-%m-%d %H:%M:%S", time.localtime(time.time() - 5))
    deadline = time.monotonic() + 60 * minutes
    while True:
        try:
            assert prop(unit, "ActiveState") == "active", f"{unit} inactive"
            assert main_pid(unit) == pid, f"{unit} PID changed (restart loop?)"
            assert proc_exe(pid) == os.path.realpath(binary), "unexpected binary serving"
            assert owner_control_ok(binary, profile), "owner control refused"
            for other, before in others.items():
                assert main_pid(other) == before, f"{other} PID changed"
            bad = journal_failures(unit, since)
            assert len(bad) < 2, "repeated failures: " + " | ".join(bad[-3:])
            if extra:
                extra()
        except (AssertionError, OSError, Refused, subprocess.SubprocessError) as error:
            return str(error) or type(error).__name__
        log("watch ok")
        if time.monotonic() >= deadline:
            return None
        time.sleep(interval)



# ---------------------------------------------------------------- canary: one original and its visible reply

CANARY_SCHEMA = "daimon-deploy.canary/v1"
CANARY_CONTROL_ATTEMPTS = 5
# What the Gateway's own client prints for a request over the capacity of the control socket. A later
# release keeps the words of an earlier one: an installed copy of this tool reads them too.
CANARY_CONTROL_BUSY = re.compile(r"Broken pipe|Connection reset|early eof|unexpected ?end of file|UnexpectedEof|control busy",
                                 re.IGNORECASE)
CANARY_TARGET_RE = re.compile(r"^[A-Za-z0-9_-]{1,64}$")
NEWEST = str(2**63 - 1)


def canary(binary, profile, cfg, clock=time.monotonic, sleep=time.sleep):
    """Send ONE synthetic original through the serving Gateway and wait for its visible reply.

    cfg is the host's [gateway.canary] table: 'target' names an owner-configured
    Interaction target whose worker costs no model quota (for example the
    release's deploy/daimon-deploy/canary_worker.py, which echoes the nonce).
    The original enters through owner control ('input submit' with the explicit
    '#target' selector, so no integrating model turn is needed) and is verified
    by the Gateway's own delivery status ('input delivery') plus the reply
    item in the conversation presentation. Without a target the result is
    'not_configured', never a success. A target the new core owns is verified
    by its production entry's answer, shown in the same presentation: it needs
    no turn of the old engine. PID, socket and login checks stay
    diagnostics; this is the end-to-end proof."""
    receipt = {"schema": CANARY_SCHEMA, "at": now_iso()}
    target = (cfg or {}).get("target")
    if not target:
        return {**receipt, "state": "not_configured"}
    if not isinstance(target, str) or not CANARY_TARGET_RE.match(target):
        return {**receipt, "state": "failed", "reason": "invalid canary target name"}
    timeout = float(cfg.get("timeout_seconds", 120))
    require_publication = bool(cfg.get("require_publication", False))
    nonce = "canary-" + uuid.uuid4().hex
    original = str(uuid.uuid4())
    receipt.update(target=target, original=original, nonce=nonce, require_publication=require_publication)
    started = clock()

    def control(*args):
        # The owner socket serves four requests at a time; one over its bounds is
        # refused unread or as busy (a broken pipe, a reset or an early end). That is capacity, not a verdict: retry briefly. Every call here is a read or the
        # submit of one fixed original ID, which the Gateway captures only once.
        for attempt in range(CANARY_CONTROL_ATTEMPTS):
            reply = run([binary, "--control", profile, *args], check=False, timeout=20)
            try:
                value = json.loads(reply.stdout)
            except ValueError:
                value = None
            if not reply.returncode and isinstance(value, dict) and value.get("ok") is True:
                return value.get("result") or {}
            # The Gateway's own refusal is the JSON error on stdout; stderr only
            # says that control did not confirm success.
            detail = (value.get("error") if isinstance(value, dict) and value.get("error")
                      else (reply.stderr or reply.stdout))[-300:]
            if attempt + 1 < CANARY_CONTROL_ATTEMPTS and CANARY_CONTROL_BUSY.search(detail):
                receipt["control_retries"] = receipt.get("control_retries", 0) + 1
                sleep(1.0)
                continue
            raise Refused(f"owner control {' '.join(args[:2])} refused: {detail}")

    last = {}
    try:
        # Marks the synthetic original: recorded, never echoed to Telegram.
        client = {"surface": "deploy-canary"}
        while True:
            # Right after a selection the conversation binding or admission can
            # still be settling, so a refused submit is retried with a fresh
            # binding until the timeout. The original ID stays the same and the
            # Gateway captures it once, so a retry never makes a second original.
            binding = control("presentation", "list", "0", "0")["binding"]
            request = {"id": original, "binding": binding, "text": f"#{target} {nonce}",
                       **({"client": client} if client else {})}
            try:
                submitted = control("input", "submit", json.dumps(request))
                break
            except Refused as error:
                receipt["submit_refusals"] = receipt.get("submit_refusals", 0) + 1
                receipt["last_refusal"] = str(error)[-300:]
                if client and "deploy-canary" in str(error):
                    # A release before the deploy-canary surface (for example a
                    # rollback target) refuses the field before capture: submit plainly.
                    client = None
                    receipt["client_surface"] = "unsupported"
                    continue
                if clock() - started >= timeout:
                    raise
                sleep(2.0)
        routing = submitted.get("routing") or {}
        instruction = routing.get("instruction")
        if not instruction or routing.get("label") != target:
            return {**receipt, "state": "failed", "phase": submitted.get("phase"),
                    "reason": f"the original was not routed to the canary target {target}"}
        receipt["instruction"] = instruction
        while True:
            delivery = control("input", "delivery", instruction)
            # The newest page of the conversation presentation (the human-visible conversation surface).
            items = control("presentation", "before", NEWEST, NEWEST).get("items") or []
            replies = {item.get("kind") for item in items if nonce in (item.get("preview") or "")}
            if "integrator_answer" in replies and not require_publication:
                # The new core owns the target: the Gateway journaled the original for its entry
                # and shows the entry's answer here. The old engine's delivery never settles it.
                return {**receipt, "state": "verified", "served_by": "new_core", "reply_visible": True,
                        "seconds": round(clock() - started, 2)}
            visible = "worker_result" in replies
            last = {"incorporation": (delivery.get("incorporation") or {}).get("state"),
                    "publication": (delivery.get("publication") or {}).get("state"),
                    "next_action": delivery.get("next_action"), "reply_visible": visible}
            if last["incorporation"] == "verified" and visible and \
                    (last["publication"] == "published" or not require_publication):
                return {**receipt, **last, "state": "verified", "seconds": round(clock() - started, 2)}
            if clock() - started >= timeout:
                break
            sleep(2.0)
    except (Refused, KeyError, TypeError, subprocess.SubprocessError) as error:
        return {**receipt, **last, "state": "failed", "reason": str(error)[:300],
                "seconds": round(clock() - started, 2)}
    return {**receipt, **last, "state": "failed", "seconds": round(clock() - started, 2),
            "reason": f"no verified original with a visible reply within {timeout:g}s"}


def canary_probe(binary, profile, cfg, receipts, phase):
    """Run the canary and keep its receipt (receipts/canary-PHASE.json)."""
    result = canary(binary, profile, cfg)
    result["phase"] = phase
    if receipts:
        write_json(Path(receipts) / f"canary-{phase}.json", result)
    log(f"canary ({phase}):", result["state"], result.get("reason", ""))
    return result


def canary_reason(result):
    """A failed canary is a rollback reason; not_configured is recorded, never a pass or a failure."""
    return f"canary {result['phase']}: {result.get('reason')}" if result["state"] == "failed" else None

# ---------------------------------------------------------------- account switch rehearsal

def account_switch_rehearsal(release):
    """Read-only: the release's own pool code reads the live pool, verifies every
    slot's login and says whether a switch has a target. Moves no session."""
    profile = read_json(Path(release) / "claude-owner-profile.json", {}) or {}
    pool = profile.get("accountPoolFile")
    tool = Path(release) / "adapters/claude/account-pool.py"
    if not pool or not tool.exists():
        return {"state": "not_configured"}
    result = run([sys.executable, "-B", tool, "report", pool, "--verify"], check=False, timeout=180)
    if result.returncode:
        return {"state": "pool_code_failed", "error": (result.stderr or result.stdout)[-400:]}
    report = json.loads(result.stdout)
    slots = [{"slot": s["slot"], "state": s["state"], "login": s.get("login")} for s in report["slots"]]
    ready = [s["slot"] for s in slots if s["state"] == "available" and s["login"] == "valid"]
    return {"state": "switch_ready" if report.get("failover") and len(ready) >= 2 else
            "no_switch_target" if report.get("failover") else "failover_off",
            "failover": report.get("failover"), "slots": slots, "switch_targets": ready}


# ---------------------------------------------------------------- components

WORKER_COMMANDS = ("worker_command", "worker_preflight_command")
# The schema of a DMK binding before DMK v4 converts it: every release so far reads it.
OLD_BINDING = "hmk.deep-recall.binding/v1"


def serving_profiles(value):
    """The profile that each worker command of a Gateway configuration names, where it names one."""
    for key, item in value.items() if isinstance(value, dict) else enumerate(value) if isinstance(value, list) else ():
        if key in WORKER_COMMANDS and isinstance(item, list) and all(isinstance(word, str) for word in item):
            for flag in ("--profile", "--check-profile"):
                if flag in item[1:-1]:
                    yield item[item.index(flag) + 1]
        else:
            yield from serving_profiles(item)


def binding_files(value):
    if isinstance(value, dict):
        if "bindingFile" in value:
            yield value["bindingFile"]
        value = list(value.values())
    if isinstance(value, list):
        for item in value:
            yield from binding_files(item)


def bindings_in_the_way(release):
    """Why a release's Gateway may not be able to serve the DMK bindings of its profiles: [reason], each with its file.

    Every binding of a profile that a worker command of `gateway.toml` names has to have been read and to have the
    schema from before DMK v4. Which releases read the new one is not asked: whoever goes back knows, and forces it. A
    configuration, a profile or a binding that is there and cannot be read is a reason too. A binding that is *not there*
    is none: no release serves it, the one that serves now neither. Only the system's word that there is no such file
    says so. This looks at the schema and at nothing else of a binding. No reason has a value of a file in it."""
    class Unknown(Exception):
        pass

    def read(path, parse, what):
        try:
            return parse(Path(path).read_text())
        except (OSError, ValueError, RecursionError) as e:
            why = e.strerror if isinstance(e, OSError) else "it is not what it should be: " + type(e).__name__
            raise Unknown(f"{what} {path} cannot be read ({why})") from None

    def an_object(text):
        value = json.loads(text)
        if not isinstance(value, dict):
            raise ValueError
        return value

    def look(profile):
        for binding in binding_files(read(profile, an_object, "the profile")):
            if not isinstance(binding, str) or not os.path.isabs(binding):
                raise Unknown(f"the profile {profile} names a DMK binding by no absolute path")
            try:
                os.lstat(binding)
            except FileNotFoundError:
                log(f"the DMK binding {binding} of {profile} is not there: no release serves it")
                continue
            except (OSError, ValueError) as e:
                raise Unknown(f"the DMK binding {binding} of {profile} cannot be looked at ({getattr(e, 'strerror', None) or type(e).__name__})") from None
            if read(binding, an_object, "the DMK binding").get("schema") != OLD_BINDING:
                raise Unknown(f"the DMK binding {binding} of {profile} does not have the schema from before DMK v4")

    try:
        config = read(Path(release) / "gateway.toml", tomllib.loads, "the configuration")
    except Unknown as e:
        return [str(e)]
    out = set()
    for profile in set(serving_profiles(config)):
        try:
            look(profile)
        except Unknown as e:
            out.add(str(e))
    return sorted(out)


class Gateway:
    name = "gateway"

    def __init__(self, cfg, core=None):
        self.cfg = cfg
        self.core = core or {}  # [core], where a change of the Gateway looks before it goes down
        self.releases = Path(cfg["releases"])
        self.unit = cfg.get("unit", "compaii-telegram.service")
        self.repo = cfg["repo"]
        self.branch = cfg.get("default_branch", "master")
        self.config_dir = Path(cfg.get("config_dir", str(CONFIG.parent / "gateway")))
        # The rolling selector ships beside this tool in every release; a host
        # override exists only for testing a selector before it is tagged.
        # The key differs from the retired host 'selector' so an old entry is ignored.
        self.selector = Path(cfg.get("selector_override") or HERE / "select.py")

        self.dropin = UNITS / f"{self.unit}.d" / cfg.get("selector_dropin", GATEWAY_DROPIN)

    # -- live
    def running(self, sleep=time.sleep):
        """`live`, or None where nothing runs for some seconds: that is what systemd says, and never that it did not answer."""
        for _ in range(5):
            if int(prop(self.unit, "MainPID")):
                with contextlib.suppress(FileNotFoundError, ProcessLookupError):  # it ended meanwhile
                    return self.live()
            sleep(1)
        return None

    def selected(self):
        """The releases here that the unit would start: by the drop-in of the selector, and by what systemd has read."""
        written = self.dropin.read_text() if self.dropin.exists() else ""
        found = re.findall(rf"(?:{re.escape(str(self.releases))}|{re.escape(str(self.releases.resolve()))})/([^/\s;]+)/daimon-gateway(?![\w.-])",
                           f"{written}\n{prop(self.unit, 'ExecStart')}")
        return [(self.releases / name).resolve() for name in dict.fromkeys(found)]

    def going(self):
        return [(self.releases / tag).resolve() for tag in going(self.releases)]

    def live(self):
        pid = main_pid(self.unit)
        if not pid:
            raise Refused(f"{self.unit} is not running")
        argv = proc_argv(pid)
        return {"pid": pid, "binary": argv[0], "profile": argv[1] if len(argv) > 1 else None,
                "exe": proc_exe(pid)}

    # -- tag
    def tag(self, push):
        git(self.repo, "fetch", "-q", "origin", self.branch, "--tags")
        existing = git(self.repo, "tag", "--list", "gateway-*").stdout.split()
        tag = next_tag(existing, _dt.datetime.now(_dt.timezone.utc).date())
        commit = git(self.repo, "rev-parse", f"origin/{self.branch}").stdout.strip()
        git(self.repo, "tag", "-a", tag, commit, "-m", f"Gateway release {tag} from {self.branch} {commit[:8]}")
        if push:
            git(self.repo, "push", "origin", f"refs/tags/{tag}")
        return {"tag": tag, "commit": commit, "pushed": push}

    # -- adopt: host templates from the serving profile
    def adopt(self, rebase_from, apply):
        live = self.live()
        rebase_from = [str(Path(p)) for p in (rebase_from or [str(Path(live["binary"]).parent)])]
        text = Path(live["profile"]).read_text()
        template, carried = rebase_text(text, rebase_from, RELEASE_TREES)
        td = main_pid(self.cfg.get("teledaimon_unit", "compaii-teledaimon.service"))
        td_profile = proc_argv(td)[1] if td else None
        plan = {"profile_template": str(self.config_dir / "gateway.toml.in"), "carried": carried,
                "teledaimon_profile": td_profile,
                "remaining_outside_releases": sorted(set(re.findall(r"/[^\"'\s]*/qualifications/[^\"'\s]+", template)))}
        if apply:
            self.config_dir.mkdir(parents=True, exist_ok=True)
            (self.config_dir / "gateway.toml.in").write_text(template)
            (self.config_dir / "gateway.toml.in").chmod(0o600)
            carry = self.config_dir / "carry"
            carry.mkdir(exist_ok=True)
            for tail, source in carried.items():
                target = carry / tail
                target.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(source, target)
            if td_profile:
                shutil.copy2(td_profile, carry / "teledaimon.toml")
        return plan

    # -- build
    def build(self, tag):
        commit = resolve_tag(self.repo, self.branch, tag)
        release = self.releases / tag
        if (release / "release.json").exists():
            meta = read_json(release / "release.json")
            if meta.get("commit") != commit or sha256(release / "daimon-gateway") != meta.get("sha256"):
                raise Refused(f"{release} exists but does not match {tag}; releases are never edited")
            self.holds(tag)
            return meta
        if release.exists():
            raise Refused(f"{release} exists without release.json (interrupted build); remove it first")
        target_dir = Path(self.cfg["cargo_target"])
        ok, free, floor = free_enough(target_dir.parent if target_dir.parent.exists() else "/")
        if not ok:
            raise Refused(f"free space {free >> 30} GiB is under the floor {floor >> 30} GiB; free space first")
        tree = Path(self.cfg["build_worktree"])
        if not tree.exists():
            git(self.repo, "worktree", "add", "--detach", str(tree), commit)
        else:
            if git(str(tree), "status", "--porcelain").stdout.strip():
                raise Refused(f"build worktree {tree} has local changes")
            git(str(tree), "checkout", "-q", "--detach", commit)
        # A keep row that fails on master stops the release here: the commit
        # needs a whole passing run (docs/ecosystem-capability-catalog.md).
        run([sys.executable, "-B", str(tree / "scripts" / "v1_acceptance.py"), "--release", commit], cwd=str(tree),
            timeout=600)
        log(f"building {tag} ({commit[:8]}) in {tree}")
        build_env = {"CARGO_TARGET_DIR": str(target_dir)}
        if self.cfg.get("toolchain_bin"):  # the pinned rust-toolchain.toml channel, when rustup is not on PATH
            build_env["PATH"] = self.cfg["toolchain_bin"] + os.pathsep + os.environ.get("PATH", "")
        rustc = cargo_build([self.cfg.get("cargo", "cargo"), "build", "--locked", "--release"], tree, build_env)
        staging = self.releases / f".{tag}.staging"
        shutil.rmtree(staging, ignore_errors=True)
        staging.mkdir(parents=True)
        shutil.copy2(target_dir / "release" / "telecodex", staging / "daimon-gateway")
        (staging / "teledaimon").symlink_to("daimon-gateway")
        tar_bytes = subprocess.run(["git", "-C", self.repo, "archive", "--format=tar", commit, *RELEASE_TREES],
                                   capture_output=True, check=True).stdout
        with tarfile.open(fileobj=io.BytesIO(tar_bytes)) as tar:
            tar.extractall(staging, filter="data")
        outside = self.render_into(staging, release)
        for item in outside:
            log(f"warning: profile serves {item['path']} instead of the release's {item['release_file']}"
                f" ({'same bytes' if item['equal'] else 'DIFFERENT bytes'})")
        meta = {"component": "daimon-gateway", "tag": tag, "commit": commit, "branch": self.branch,
                "sha256": sha256(staging / "daimon-gateway"), "built_at": now_iso(), "rustc": rustc,
                "profile_sha256": sha256(staging / "gateway.toml"),
                "outside_release_copies": outside}
        write_json(staging / "release.json", meta)
        (staging / "source-head").write_text(commit + "\n")
        (staging / "holds").write_text(self.carries(commit))
        (staging / "receipts").mkdir()
        os.replace(staging, release)
        self.preflight(release)
        shutil.rmtree(target_dir / "release" / "incremental", ignore_errors=True)
        return meta

    def carries(self, commit):
        """The cores that a release of COMMIT carries (scripts/topic/releases.py `carried`): of its commit, which is first, and of every one before."""
        return "".join(f"{c[:8]}\n" for c in git(self.repo, "rev-list", commit).stdout.split())

    def holds(self, tag):
        """What the release TAG carries. One that was built before it had the file gets it: its commit is that of its tag, and the rest is of git."""
        release = self.releases / tag
        if (release / "holds").exists():
            return (release / "holds").read_text()
        commit = git(self.repo, "rev-parse", f"refs/tags/{tag}^{{commit}}").stdout.strip()
        meta = read_json(release / "release.json")
        if meta and meta.get("commit") != commit:
            raise Refused(f"{release} is of {meta.get('commit')}, and its tag is of {commit}")
        text = self.carries(commit)
        if meta:
            part = release / ".holds.new"
            part.write_text(text)
            part.replace(release / "holds")
        return text

    def what_it_carries(self, tag):
        """`holds`, or None where it is not known here."""
        try:
            return self.holds(tag)
        except (Refused, OSError, subprocess.SubprocessError) as error:
            log(f"what {tag} carries is not known here: {error}")

    def render_into(self, staging, final):
        template = self.config_dir / "gateway.toml.in"
        if not template.exists():
            raise Refused(f"no profile template at {template}; run 'daimon-deploy gateway adopt' first")
        (staging / "gateway.toml").write_text(render(template.read_text(), final))
        carry = self.config_dir / "carry"
        if carry.is_dir():
            for source in sorted(p for p in carry.rglob("*") if p.is_file()):
                target = staging / source.relative_to(carry)
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_text(render(source.read_text(), final))
        for path in staging.rglob("*"):
            if path.is_file() and not path.is_symlink() and path.suffix in (".toml", ".json"):
                path.chmod(0o600)
        missing = [p for p in re.findall(re.escape(str(final)) + r"/[^\"'\s]+", (staging / "gateway.toml").read_text())
                   if not (staging / Path(p).relative_to(final)).exists()]
        if missing:
            raise Refused(f"profile names release files that the tag does not contain: {missing[:5]}")
        outside = []
        for path in [staging / "gateway.toml", *sorted(p for p in staging.rglob("*") if p.is_file() and not p.is_symlink()
                                                       and p.suffix in (".toml", ".json") and p.name != "gateway.toml"
                                                       and p.relative_to(staging).parts[0] not in RELEASE_TREES)]:
            outside.extend(outside_release_copies(path.read_text(), staging, final))
        return outside

    def preflight(self, release):
        run([release / "daimon-gateway", "--preflight", release / "gateway.toml"], timeout=30)

    def rollout(self, binary, profile, *operation, sleep=time.sleep):
        """One rollout operation, asked again while the control socket is busy.

        Repeating is safe: each names its own fence, and a 'begin' or 'cancel'
        whose answer was lost is the same operation again."""
        for attempt in range(CANARY_CONTROL_ATTEMPTS):
            result = run([binary, "--control", profile, "rollout", *operation], check=False, timeout=12)
            try:
                reply = json.loads(result.stdout or "{}")
            except ValueError:
                reply = {}
            reply = reply if isinstance(reply, dict) else {}
            said = str(reply.get("error") or result.stderr or "")
            if not result.returncode or attempt + 1 == CANARY_CONTROL_ATTEMPTS or not CANARY_CONTROL_BUSY.search(said):
                return result, reply
            sleep(1.0)

    # -- admission pause: new turns wait (deferred, never rejected) while the roll drains
    def admission_pause(self, binary, profile, seconds):
        """Arm the Gateway rollout fence for the drain and the selection.

        New work is deferred by the Gateway and admitted again by the successor
        (or by the same Gateway when the fence is cancelled or expires). A binary
        without the timed fence refuses the request; the deploy then drains
        without a pause, as before."""
        fence = str(uuid.uuid4())
        seconds = int(max(60, min(PAUSE_MAX_SECONDS, seconds)))
        result, reply = self.rollout(binary, profile, "begin", fence, str(seconds))
        accepted = reply.get("result") if isinstance(reply, dict) else None
        if result.returncode or reply.get("ok") is not True or not isinstance(accepted, dict) \
                or accepted.get("armed") is not True or accepted.get("rollout") != fence:
            log("admission pause unavailable on the serving Gateway; draining without it")
            return None
        log(f"admission paused for at most {seconds}s (fence {fence[:8]})")
        return fence

    def admission_resume(self, binary, profile, fence):
        """Cancel our own fence on the same Gateway; deferred work is admitted again."""
        result, _ = self.rollout(binary, profile, "cancel", fence)
        log("admission resumed" if result.returncode == 0 else
            "admission pause already ended (restart or expiry); the Gateway admits deferred work itself")

    # -- select through the supported selector
    def select_rollback(self, release, sha, attempts=ROLLBACK_SELECT_ATTEMPTS, pause=ROLLBACK_RETRY_SECONDS,
                        sleep=time.sleep):
        """Select a rollback target, retrying a refused selection.

        The selector restores the exact predecessor itself when an attempt
        fails, so another attempt starts from the same state. Returns the
        attempt that succeeded, or None."""
        for attempt in range(1, attempts + 1):
            if self.select(release, sha):
                return attempt
            if attempt < attempts:
                log(f"rollback selection attempt {attempt} of {attempts} failed; retrying in {int(pause)}s")
                sleep(pause)
        return None

    def select(self, release, sha, fence=None):
        receipt = Path(release) / "rolling-selection-receipt.json"
        if receipt.exists():  # the selector refuses a dir that already has a receipt
            stamp = time.strftime("%Y%m%dT%H%M%SZ", time.gmtime())
            archive = Path(release) / "receipts" if (Path(release) / "receipts").is_dir() else Path(release)
            os.replace(receipt, archive / f"{stamp}-rolling-selection-receipt.json")
        live, binary, profile = self.running(), Path(release) / "daimon-gateway", Path(release) / "gateway.toml"
        if not live:
            return self.selector_does(release, "--settle", binary, profile, sha)
        self.settle(live)
        return self.selector_does(release, "--roll", binary, profile, sha, *(["--fence", fence] if fence else []))

    def settle(self, live):
        """The unit starts what runs now: a change that was cut may have left another there."""
        binary = Path(live["binary"])
        if self.selected() != [Path(live["exe"]).parent] and not self.selector_does(binary.parent, "--settle", binary, live["profile"], sha256(binary)):
            raise Refused(f"{self.unit} would not start {binary} again, which is what it runs", EXIT_SELECTION_FAILED)

    def selector_does(self, release, *how):
        return run([sys.executable, "-B", self.selector, *how], env={"PYTHONPATH": str(release)}, timeout=600, check=False, capture=False,
                   pass_fds=tuple(HELD)).returncode == 0

    def status(self):
        links = {"would_start": [str(r) for r in self.selected()], "current": str(link_target(self.releases, "current") or ""),
                 "previous": str(link_target(self.releases, "previous") or ""), "next": going(self.releases),
                 "operator": read_json(self.releases / "operator.json")}
        if not (live := self.running()):
            return {"unit": self.unit, "pid": None, **links}
        managed = live["exe"].startswith(str(self.releases) + "/")
        meta = read_json(Path(live["exe"]).parent / "release.json") if managed else None
        drift = None
        if meta and meta.get("commit"):
            listing = git(self.repo, "ls-tree", "-r", meta["commit"], "--", *RELEASE_TREES, check=False).stdout
            tracked = {line.split("\t", 1)[1]: line.split()[2] for line in listing.splitlines()
                       if line.split()[1] == "blob"}
            drift = tree_drift(Path(live["exe"]).parent, tracked)
        outside = None
        if managed:
            root = Path(live["exe"]).parent
            profiles = [Path(live["profile"]), *sorted(p for p in root.iterdir() if p.is_file()
                                                       and p.suffix == ".json" and p.name != "release.json")]
            outside = [item for path in profiles if path.is_file()
                       for item in outside_release_copies(path.read_text(), root, root)]
        return {"unit": self.unit, "pid": live["pid"], "exe": live["exe"], "profile": live["profile"],
                "serving_sha256": sha256(live["exe"]), "managed": managed,
                "binary_matches_release": bool(meta) and sha256(live["exe"]) == meta.get("sha256"),
                "drift_from_tag": drift,
                "outside_release_copies": outside,
                "tag": meta and meta.get("tag"), "commit": meta and meta.get("commit"), **links}

    # -- one change, up or down
    def deploy(self, tag, drain_minutes, watch_minutes, dry_run=False, at_rest=False, force=False):
        """TAG serves and is verified, from whatever there is. Asked again after a cut, it goes on; where it is done, it says so."""
        refuse_inside(self.unit)
        release = self.releases / str(tag)
        # A dry run looks at what is built: it fetches, builds and writes nothing.
        meta = read_json(release / "release.json") if dry_run else self.build(tag)
        if not meta:
            raise Refused(f"{tag} is not built, and a dry run does not build it: daimon-deploy gateway build --tag {tag}")
        if sha256(release / "daimon-gateway") != meta["sha256"]:
            raise Refused("release binary differs from its release.json")
        with contextlib.nullcontext() if dry_run else self.alone(f"deploy {tag}"):
            now = Path(live["exe"]).parent if (live := self.running()) else None
            worked = link_target(self.releases, "current") or now
            if now == link_target(self.releases, "current") == release.resolve() and self.selected() == [now] and not going(self.releases):
                return {"serving": tag, "commit": meta["commit"], "already": True}
            if not worked:
                raise Refused(f"{self.unit} is not running, and no release that worked is known here")
            if release_order(release) < release_order(worked):
                self.refuse_bindings(release, force)
            self.preflight(release)
            self.preflight(worked)
            readiness = run([sys.executable, "-B", self.selector, "--resident-readiness"],
                            env={"PYTHONPATH": str(release)}, timeout=60, check=False)
            log("resident readiness:", readiness.stdout.strip() or readiness.stderr.strip()[-300:])
            if dry_run:
                return {"dry_run": True, "release": str(release), "sha256": meta["sha256"], "serving": str(now), "worked": str(worked),
                        "quiet_now": quiet_sample(self.cfg["journal_db"], self.cfg["consoles"], at_rest),
                        "canary": "configured" if (self.cfg.get("canary") or {}).get("target") else "not_configured"}
            return self.change("deploy", release, drain_minutes, watch_minutes, at_rest)

    def way_back(self):
        """The release that `rollback` goes to: where a change going down was cut, the one that it goes to; where one going up was, the one that
        worked; or the one before that."""
        to, worked = self.going()[:1], link_target(self.releases, "current")
        if to and worked and to != [worked]:
            return min(*to, worked, key=release_order)
        before = link_target(self.releases, "previous")
        return before if before and before != worked else worked if to else None

    def rollback(self, watch_minutes, force=False, at_rest=False, drain_minutes=0):
        """To the last one that worked. It waits for nothing unless it is asked for rest: a Gateway that answers nothing never records that its turns ended."""
        refuse_inside(self.unit)
        with self.alone("rollback"):
            back = self.way_back()
            if not back:
                raise Refused("no previous release recorded")
            live, current = self.running(), link_target(self.releases, "current")
            if live and Path(live["exe"]).parent != current and not going(self.releases):
                raise Refused(f"serving {live['exe']} is not current ({current}); refusing a blind rollback")
            self.refuse_bindings(back, force)
            return self.change("rollback", back, drain_minutes, watch_minutes, at_rest)

    @staticmethod
    def refuse_bindings(release, force):
        if found := [] if force else bindings_in_the_way(release):
            raise Refused(f"{release.name} may not read the DMK bindings of its profiles: {'; '.join(found)}. With a release "
                          "that does not, their turns end with no answer. If DMK v4 converted them: to a release that reads both "
                          "names, going back is safe with --force. To an earlier one, in this order, with the host script of "
                          "the DMK change: `step3 --back` (the bindings), this rollback, `gateway --back` (the profiles)")

    def under(self, release, worked):
        """Refuses while there is a core here that RELEASE does not carry."""
        if folder := self.core.get("releases"):
            core_release.under(folder, self.releases, release.name)
        elif release_order(release) < release_order(worked) and self.core.get("none") is not True:
            raise Refused("the Gateway goes down after the core, and where the core of this host is, is not known: [core] releases in the "
                          "host configuration, or [core] none = true where there is none")

    def link(self, name, release):
        if release:
            set_link(self.releases, name, release)
        else:
            (self.releases / name).unlink(missing_ok=True)

    def go_to(self, releases):
        """RELEASES/next has the tags of these, or is not there."""
        if not releases:
            (self.releases / "next").unlink(missing_ok=True)
            return
        with open(part := self.releases / ".next.new", "w") as out:
            out.write("".join(f"{r.name}\n" for r in releases))
            out.flush()
            os.fsync(out.fileno())
        part.replace(self.releases / "next")

    @contextlib.contextmanager
    def alone(self, action):
        """One act at a time chooses the Gateway or the core of this host, from its first look to its last effect. What the selector does is of it, also
        when this process has ended: it has the locks too."""
        with component_lock(self.releases, self.name, action, self.cfg.get("legacy_locks", [])):
            if not (cores := self.core.get("releases")):
                yield
                return
            Path(cores).mkdir(mode=0o700, parents=True, exist_ok=True)
            with core_release.choosing(cores) as lock:
                HELD.append(lock)
                try:
                    yield
                finally:
                    HELD.remove(lock)

    def could_start(self):
        """[the release that runs and those that the unit would start], as this is now."""
        live = self.running()
        return list(dict.fromkeys([*([Path(live["exe"]).parent] if live else []), *self.selected()]))

    def change(self, action, release, drain_minutes, watch_minutes, at_rest):
        """Within `alone`: RELEASE serves, from whatever serves now, or from nothing. Nothing is undone. If RELEASE does not serve, the one that worked comes back, in
        both directions; it carries every core here, as none was chosen past `current`, which it still is."""
        release = Path(release).resolve()
        with contextlib.ExitStack() as held:
            live, was, can = self.running(), self.going(), self.could_start()
            now = Path(live["exe"]).parent if live else None
            if not link_target(self.releases, "current"):
                if not can:
                    raise Refused(f"which release {self.unit} starts is not known, and it runs none")
                self.link("current", can[0])
            worked = link_target(self.releases, "current")
            meta = read_json(release / "release.json") or {}
            entry = {"component": self.name, "tag": release.name, "commit": meta.get("commit"), "sha256": sha256(release / "daimon-gateway"),
                     "from": str(now), "worked": str(worked)}
            # A core is chosen while `current` and all of these carry it (daimon-release use).
            others = [r for r in dict.fromkeys([*was, *can]) if r not in (release, worked)]
            self.go_to([release, *others])
            timers, receipts = self.cfg.get("paused_timers", []), release / "receipts"
            receipts.mkdir(exist_ok=True)
            try:
                for one in {release, worked, *others}:
                    self.what_it_carries(one.name)
                self.under(release, worked)
                if now == release:  # cut after it was chosen
                    self.settle(live)
                    held.enter_context(paused(timers))
                else:
                    self.choose(action, release, entry, drain_minutes, at_rest, timers, held)
            except (Refused, core_release.Refused, subprocess.SubprocessError, OSError, sqlite3.Error):
                with contextlib.suppress(Refused, OSError, subprocess.SubprocessError):
                    if release in was or release not in self.could_start():  # nothing was chosen, and nothing changed
                        self.go_to([*was, *(r for r in others if r not in was)])
                raise
            if action == "deploy":
                self.recover_cut(release, receipts / "cut-recovery.json", receipts)
            beside = {u: main_pid(u) for u in self.cfg.get("protected_units", [])}
            pid, since = main_pid(self.unit), time.monotonic()
            used = cpu_seconds(pid)
            reason, entry["canary"] = self.verify_serving(release, receipts, beside, watch_minutes)
            if not reason and (can := self.could_start()) != [release]:
                reason = f"{self.unit} runs or would start {', '.join(r.name for r in can)}"
            entry["cpu_after"] = percent(used, cpu_seconds(pid), time.monotonic() - since)
            if reason:
                self.come_back(action, release, worked, reason, entry, receipts)
            if release_order(worked) < release_order(release):
                self.link("previous", worked)
            self.link("current", release)
            before = link_target(self.releases, "previous")
            if before and release_order(before) >= release_order(release):  # after `current`: a cut before it does not forget the way back
                self.link("previous", None)
            self.go_to([])
            adapters = repoint_console_adapters(self.cfg.get("consoles"), self.releases, release)
            log("console adapters repointed:", adapters)
            entry.update(console_adapters=adapters, previous=str(link_target(self.releases, "previous") or ""))
            if action == "rollback":
                history(self.releases, {**entry, "outcome": "manual_rollback", "to": str(release)})
                return {"serving": release.name, **entry}
            rehearsal = account_switch_rehearsal(release)
            write_json(receipts / "account-switch-rehearsal.json", rehearsal)
            log("account switch rehearsal:", rehearsal.get("state"), rehearsal.get("switch_targets"))
            entry["account_switch"] = rehearsal.get("state")
            entry["gc"] = gc(self.releases, apply=True, consoles=self.cfg.get("consoles")) if release_order(release) >= release_order(worked) else None
            history(self.releases, {**entry, "outcome": "serving"})
            if (receipts / "cut-recovery.json").exists():
                subprocess.Popen([sys.executable, "-B", HERE / "cut_recovery.py", "verify", receipts / "cut-snapshot.json",
                                  receipts / "cut-recovery.json", receipts / "cut-verify.json", "120"],
                                 env=dict(os.environ, DAIMON_DEPLOY_JOURNAL=self.cfg["journal_db"]), stdout=subprocess.DEVNULL,
                                 stderr=subprocess.DEVNULL, start_new_session=True)
            return {"serving": release.name, **entry}

    def choose(self, action, release, entry, drain_minutes, at_rest, timers, held):
        """RELEASE chosen by the selector at a moment that allows it. With AT_REST nothing is ever cut: what does not come to rest in the time of one
        pause of the admission goes on, and is waited for again. Where nothing runs there is nothing to wait for."""
        def sample():
            return quiet_sample(self.cfg["journal_db"], self.cfg["consoles"], at_rest)

        def rested():
            try:
                return not any(sample().values())
            except sqlite3.Error:  # what cannot be read counts as busy
                return False

        live, receipts = self.running(), release / "receipts"
        for _ in itertools.count():
            if not live:
                held.enter_context(paused(timers))
                systemctl("stop", self.unit, timeout=120, check=False)  # one that starts and ends again and again
                for old in ("cut-snapshot.json", "cut-recovery.json", "cut-recovery-after-rollback.json"):
                    (receipts / old).unlink(missing_ok=True)
                if not self.select_rollback(release, entry["sha256"]):
                    history(self.releases, {**entry, "outcome": "selection_failed"})
                    raise Refused(f"{release.name} was not started, and nothing ran before; see the output of the selector", EXIT_SELECTION_FAILED)
                self.ask_the_new(release)
                return
            calm = 0
            while at_rest and calm < 2:
                calm = calm + 1 if rested() else 0
                time.sleep(3)
            with contextlib.ExitStack() as trying:
                trying.enter_context(paused(timers))
                used, since = cpu_seconds(live["pid"]), time.monotonic()
                fence, mode, chosen, asked = None, "none", False, live
                try:
                    if action == "deploy" or at_rest:
                        fence = self.admission_pause(live["binary"], live["profile"], 60 * drain_minutes + PAUSE_SELECT_SECONDS)
                        mode, busy = drain(sample, drain_minutes)
                        entry["held"] = paused_count(self.cfg["journal_db"]) if fence else 0
                        log("drain:", mode, busy, f"; new work held by the pause: {entry['held']}")
                        if at_rest and mode != "quiet":
                            log("still busy, and nothing is cut: it is waited for again")
                            continue
                    entry.update(drain=mode, admission_pause=bool(fence),
                                 cpu_before=percent(used, cpu_seconds(live["pid"]), time.monotonic() - since))
                    if not (there := self.running()):
                        live = None
                        continue
                    if there["exe"] != live["exe"] or there["profile"] != live["profile"]:
                        raise Refused("serving binary changed while draining; nothing selected", EXIT_LIVE_CHANGED)
                    if action == "deploy":
                        run([sys.executable, "-B", HERE / "cut_recovery.py", "snapshot", receipts / "cut-snapshot.json"],
                            env={"DAIMON_DEPLOY_JOURNAL": self.cfg["journal_db"]}, timeout=60)
                        for old in ("cut-recovery.json", "cut-recovery-after-rollback.json"):
                            (receipts / old).unlink(missing_ok=True)
                        chosen = self.select(release, entry["sha256"], fence)
                    else:
                        chosen = bool(self.select_rollback(release, entry["sha256"]))
                    if not chosen:
                        history(self.releases, {**entry, "outcome": "selection_failed"})
                        raise Refused("selector failed and restored the predecessor; see rolling-selection-receipt.json", EXIT_SELECTION_FAILED)
                finally:
                    if fence and not chosen:
                        self.admission_resume(asked["binary"], asked["profile"], fence)
                if proc_exe(main_pid(self.unit)) != os.path.realpath(release / "daimon-gateway"):
                    raise Refused("selector reported success but another binary serves", EXIT_SELECTION_FAILED)
                log("serving", release.name)
                self.ask_the_new(release)
                held.push(trying.pop_all())
                return

    def ask_the_new(self, release, seconds=45, sleep=time.sleep, clock=time.monotonic):
        """The time in which a new Gateway takes up what it finds, used to ask it. One that leaves two questions in a row without answer goes to the
        canary at once, which decides."""
        end, silent = clock() + seconds, 0
        while silent < 2 and clock() < end:
            try:
                answered = not run([release / "daimon-gateway", "--control", release / "gateway.toml", "coordination", "graph", '{"limit":1}'],
                                   check=False, timeout=5).returncode
            except (OSError, subprocess.SubprocessError):
                answered = False
            silent = 0 if answered else silent + 1
            sleep(2)
        log("the new Gateway does not answer: to the canary at once" if silent == 2 else f"the new Gateway answered for {seconds} s")

    def recover_cut(self, release, into, receipts):
        """What the change cut is taken up again, once: `ask_the_new` was the wait before it."""
        if (receipts / "cut-snapshot.json").exists() and not into.exists():
            run([sys.executable, "-B", HERE / "cut_recovery.py", "recover", receipts / "cut-snapshot.json", release / "daimon-gateway",
                 release / "gateway.toml", into], timeout=600, check=False,
                env={"DAIMON_DEPLOY_JOURNAL": self.cfg["journal_db"], "DAIMON_DEPLOY_RECOVER_SETTLE_SECONDS": "0"})

    def come_back(self, action, release, worked, reason, entry, receipts):
        """RELEASE does not serve: the one that worked does again, and this always ends in a refusal. `next` stays until it serves."""
        if worked == release:
            history(self.releases, {**entry, "outcome": "down", "reason": reason})
            raise Refused(f"{release.name} does not serve well ({reason}), and it is the last one that worked: nothing is chosen in its place", EXIT_ROLLBACK_FAILED)
        log("probe failed:", reason, "; back to", worked)
        attempt = self.select_rollback(worked, sha256(worked / "daimon-gateway"))
        if not attempt:
            serving = proc_exe(main_pid(self.unit))
            history(self.releases, {**entry, "outcome": "rollback_failed", "reason": reason, "rollback_attempts": ROLLBACK_SELECT_ATTEMPTS, "serving": serving})
            raise Refused(f"ROLLBACK SELECTION FAILED after {ROLLBACK_SELECT_ATTEMPTS} attempts; {serving} serves; retry with "
                          f"'daimon-deploy gateway deploy --tag {worked.name} --launch' and inspect the selector receipt", EXIT_ROLLBACK_FAILED)
        if action == "deploy":
            self.recover_cut(worked, receipts / "cut-recovery-after-rollback.json", receipts)
        # Recorded for the operator; that it comes back is already decided.
        canary_probe(worked / "daimon-gateway", worked / "gateway.toml", self.cfg.get("canary"), receipts, "after_rollback")
        self.go_to([r for r in self.could_start() if r != worked])
        history(self.releases, {**entry, "outcome": "rolled_back", "reason": reason, "rollback_attempts": attempt})
        raise Refused(f"rolled back: {reason}", EXIT_ROLLED_BACK)

    def verify_serving(self, release, receipts, others, watch_minutes):
        """After selection: the canary, the watch, then the canary again at the end of the watch.

        Returns (rollback reason or None, canary state). PID, socket, owner
        control and journal checks in the watch remain diagnostics; the canary
        is the proof that an original reaches a visible reply."""
        binary, profile = Path(release) / "daimon-gateway", Path(release) / "gateway.toml"
        cfg = self.cfg.get("canary")
        first = canary_probe(binary, profile, cfg, receipts, "after_selection")
        reason = canary_reason(first) or watch(self.unit, binary, profile, others, watch_minutes)
        if reason:
            return reason, first["state"]
        last = canary_probe(binary, profile, cfg, receipts, "end_of_watch")
        return canary_reason(last), last["state"]


class TeleDaimon:
    """TeleDaimon runs the Gateway release's own binary (argv0 'teledaimon').

    Selection is one owned drop-in, sorted last, written compare-and-swap; only
    TeleDaimon restarts. The Gateway PID and the owner socket must not change."""
    name = "teledaimon"

    def __init__(self, cfg, gateway_cfg):
        self.cfg = cfg
        self.gateway = Gateway(gateway_cfg)
        self.timers = gateway_cfg.get("paused_timers", [])
        self.unit = cfg.get("unit", "compaii-teledaimon.service")
        self.dropin = Path(cfg.get("dropin_dir", f"~/.config/systemd/user/{self.unit}.d")).expanduser() / \
            cfg.get("dropin", "zzzzzzzzzzzzzzzz-daimon-deploy.conf")

    @staticmethod
    def selection(wrapper, profile):
        return f"[Service]\nExecStart=\nExecStart={wrapper} {profile}\n"

    def live(self):
        pid = main_pid(self.unit)
        if not pid:
            raise Refused(f"{self.unit} is not running")
        argv = proc_argv(pid)
        return {"pid": pid, "wrapper": argv[0], "profile": argv[1], "exe": proc_exe(pid)}

    def write_dropin(self, expected, proposed):
        current = self.dropin.read_text() if self.dropin.exists() else None
        if current != expected:
            raise Refused(f"{self.dropin} changed underneath this deploy")
        if proposed is None:
            self.dropin.unlink()
        else:
            self.dropin.parent.mkdir(parents=True, exist_ok=True)
            temporary = self.dropin.with_name(self.dropin.name + ".tmp")
            temporary.write_text(proposed)
            temporary.chmod(0o600)
            os.replace(temporary, self.dropin)
        systemctl("daemon-reload")

    def restart_to(self, wrapper, expected_exe, gateway_pid, timeout=60):
        systemctl("restart", self.unit, timeout=40)
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            pid = main_pid(self.unit)
            if pid and proc_exe(pid) == os.path.realpath(expected_exe) and proc_argv(pid)[0] == str(wrapper):
                break
            time.sleep(0.5)
        else:
            raise Refused(f"{self.unit} did not start {wrapper}")
        if main_pid(self.gateway.unit) != gateway_pid:
            raise Refused("the Gateway restarted during a TeleDaimon-only selection")
        return pid

    def status(self):
        live = self.live()
        managed = live["exe"].startswith(str(self.gateway.releases) + "/")
        meta = read_json(Path(live["wrapper"]).parent / "release.json") if managed else None
        return {"unit": self.unit, "pid": live["pid"], "wrapper": live["wrapper"], "profile": live["profile"],
                "managed": managed, "tag": meta and meta.get("tag"), "selector": str(self.dropin)}

    def deploy(self, tag, watch_minutes, dry_run=False):
        releases = self.gateway.releases
        release = releases / tag if tag else link_target(releases, "current")
        if not release or not (release / "release.json").exists():
            raise Refused("no built release to select (build/deploy the Gateway first)")
        wrapper, profile = release / "teledaimon", release / "teledaimon.toml"
        if not profile.exists():
            raise Refused(f"{profile} missing: the release carries no teledaimon.toml (run adopt)")
        live = self.live()
        gateway_pid = main_pid(self.gateway.unit)
        if live["wrapper"] == str(wrapper):
            return {"serving": release.name, "already": True}
        before = self.dropin.read_text() if self.dropin.exists() else None
        proposed = self.selection(wrapper, profile)
        previous_selection = self.selection(live["wrapper"], live["profile"])
        if dry_run:
            return {"dry_run": True, "from": live["wrapper"], "to": str(wrapper), "dropin": str(self.dropin)}
        receipt = {"phase": "prepared", "from": live, "to": str(wrapper), "gateway_pid": gateway_pid,
                   "dropin_before": before}
        path = release / "receipts" / f"teledaimon-{time.strftime('%Y%m%dT%H%M%SZ', time.gmtime())}.json"
        with component_lock(releases, self.name, f"deploy {release.name}"), paused(self.timers):
            write_json(path, receipt)
            self.write_dropin(before, proposed)
            try:
                if str(wrapper) not in prop(self.unit, "ExecStart"):
                    raise Refused("the owned drop-in is not the effective ExecStart")
                receipt["pid"] = self.restart_to(wrapper, release / "daimon-gateway", gateway_pid)
                reason = watch(self.unit, release / "daimon-gateway", release / "gateway.toml",
                               {self.gateway.unit: gateway_pid}, watch_minutes)
                if reason:
                    raise Refused(reason)
                # The Gateway serves the canary; TeleDaimon's restart must not break it.
                live_gateway = self.gateway.live()
                checked = canary_probe(live_gateway["binary"], live_gateway["profile"],
                                       self.gateway.cfg.get("canary"), release / "receipts", "teledaimon")
                receipt["canary"] = checked["state"]
                if canary_reason(checked):
                    raise Refused(canary_reason(checked))
            except Exception as error:  # every fault after selection is a rollback reason
                receipt.update(phase="rolling-back", failure=str(error))
                write_json(path, receipt)
                self.write_dropin(proposed, previous_selection if before is None else before)
                receipt["rollback_pid"] = self.restart_to(live["wrapper"], live["exe"], gateway_pid)
                receipt["phase"] = "predecessor-restored"
                write_json(path, receipt)
                history(releases, {"component": self.name, "tag": release.name, "outcome": "rolled_back",
                                   "reason": str(error)})
                raise Refused(f"TeleDaimon rolled back: {error}", EXIT_ROLLED_BACK)
            receipt["phase"] = "serving"
            write_json(path, receipt)
            history(releases, {"component": self.name, "tag": release.name, "outcome": "serving",
                               "from": live["wrapper"]})
            return {"serving": release.name, "pid": receipt["pid"], "receipt": str(path)}


# ---------------------------------------------------------------- drop-in tidy

# ---------------------------------------------------------------- the core

CORE_BUILDS = (("daimon-entry", "daimon-engine-flag", "daimon-adapter-claude", "daimon-adapter-codex", "daimon-adapter-acp",
                "daimon-adapter-agy-sdk"),
               ("daimon-adapter-reference",))  # apart: its features are not to reach the others


class Core:
    """The package of the core of a commit of the default branch, and the releases of the core on this host (core_release.py).

    build makes PACKAGES/core-COMMIT8.tgz with its digest beside it, once the commit's whole run passed; install puts that very file beside
    the releases that serve; use is `daimon-release use`, and the way back is the same act with the one before, or with none. The three last
    are the same here and in any body."""

    def __init__(self, cfg, gateway_cfg):
        if not cfg or not cfg.get("releases") or not cfg.get("packages"):
            raise Refused("no [core] with releases and packages in the host configuration")
        self.cfg = cfg
        self.releases, self.packages = Path(cfg["releases"]), Path(cfg["packages"])
        self.gateway = Gateway(gateway_cfg, cfg)
        self.repo, self.branch = gateway_cfg["repo"], gateway_cfg.get("default_branch", "master")
        self.toolchain = cfg.get("toolchain_bin", gateway_cfg.get("toolchain_bin"))

    def commit(self, value):
        git(self.repo, "fetch", "-q", "origin", self.branch, "--tags", "--force")
        commit = git(self.repo, "rev-parse", "--verify", f"{value}^{{commit}}").stdout.strip()
        if git(self.repo, "merge-base", "--is-ancestor", commit, f"origin/{self.branch}", check=False).returncode:
            raise Refused(f"{commit[:8]} is not on origin/{self.branch}; releases come only from the default branch")
        return commit

    def served(self):
        """The commit of the release that serves here, or None."""
        name = core_release.serving(self.releases)
        return (read_json(self.releases / name / core_release.RECORD) or {}).get("commit") if name else None

    def build(self, value, reviewed=None, force=False, only_build=False):
        commit = self.commit(value)
        name = core_release.name_of(commit)
        archive, meta = self.packages / f"{name}.tgz", self.packages / f"{name}.json"
        if reviewed:
            if git(self.repo, "merge-base", "--is-ancestor", reviewed, commit, check=False).returncode:
                raise Refused(f"{commit[:8]} does not hold the reviewed {reviewed[:8]}")
            if differs := git(self.repo, "diff", "--stat", reviewed, commit).stdout.strip():
                if not force:
                    raise Refused(f"{commit[:8]} is not the tree that was reviewed; read the difference, then --force:\n{differs[-3000:]}")
        before = self.served()
        if before and git(self.repo, "merge-base", "--is-ancestor", before, commit, check=False).returncode:
            raise Refused(f"{commit[:8]} does not hold what serves ({before[:8]})")
        if (done := read_json(meta)) and not only_build:  # what was asked holds of this commit: only now one from before does
            if done.get("commit") != commit or not archive.is_file() or sha256(archive) != done.get("sha256"):
                raise Refused(f"{archive} is not what {meta} says; packages are never edited")
            return done
        tree, target = Path(self.cfg["build_worktree"]), Path(self.cfg["cargo_target"])
        ok, free, floor = free_enough(target.parent if target.parent.exists() else "/")
        if not ok:
            raise Refused(f"free space {free >> 30} GiB is under the floor {floor >> 30} GiB; free space first")
        if not tree.exists():
            git(self.repo, "worktree", "add", "-q", "--detach", str(tree), commit)
        if git(str(tree), "status", "--porcelain").stdout.strip():
            raise Refused(f"build worktree {tree} has local changes")
        git(str(tree), "checkout", "-q", "--detach", commit)
        gate = [sys.executable, "-B", str(tree / "scripts/v1_acceptance.py"), "--release", commit]
        # The record of a whole green run comes first; a build ahead of it packs nothing.
        record = None if only_build else json.loads(run(gate, cwd=str(tree), timeout=600).stdout)
        # The programs go to other bodies: no folder of this host stays in them, and pack refuses one that has any.
        private = {Path.home(): "/builder", target: "/target", tree: "/source"}  # the last one that fits is used
        env = {"CARGO_TARGET_DIR": str(target), "CARGO_INCREMENTAL": "0",
               "RUSTFLAGS": " ".join(f"--remap-path-prefix={at}={name}" for at, name in private.items()),
               **{flags: " ".join(f"-ffile-prefix-map={at}={name}" for at, name in private.items()) for flags in ("CFLAGS", "CXXFLAGS")}}
        if self.toolchain:
            env["PATH"] = self.toolchain + os.pathsep + os.environ.get("PATH", "")
        if self.cfg.get("jobs"):
            env["CARGO_BUILD_JOBS"] = str(self.cfg["jobs"])
        cargo = self.cfg.get("cargo", ["cargo"])
        os.umask(0o022)
        for packages in CORE_BUILDS:
            argv = [*cargo, "build", "--release", "--locked", *(a for p in packages for a in ("-p", p))]
            rustc = cargo_build(argv, tree, env)
        if git(str(tree), "status", "--porcelain").stdout.strip():
            raise Refused(f"the build changed {tree}")
        if only_build:
            return {"built": commit, "packed": False}
        run([*gate, "--bin", str(target / "release")], cwd=str(tree), timeout=600)  # its programs say this commit
        when = int(git(self.repo, "show", "-s", "--format=%ct", commit).stdout)
        version = (f"{name}\n\nSource: {commit}, tree {git(self.repo, 'rev-parse', commit + '^{tree}').stdout.strip()}\n"
                   f"{rustc}, cargo build --release --locked\nTopics follow `current`: scripts/topic/daimon-release\n")
        try:
            digest = core_release.pack(self.repo, commit, target / "release", record, version, archive, when, private)
        except core_release.Refused as error:
            raise Refused(str(error)) from None
        out = {"name": name, "commit": commit, "sha256": digest, "size": archive.stat().st_size, "built_at": now_iso(), "rustc": rustc}
        if before:  # a script or an adapter may need one of these
            packed = {of for of, _ in core_release.tree_files(self.repo, commit).values()}
            added = git(self.repo, "diff", "--name-only", "--diff-filter=A", before, commit, "--", "adapters", "scripts").stdout.split()
            out["new_and_not_packed"] = [f for f in added if f not in packed and not re.search(r"(^|/)tests?/|test|\.rs$", f)]
        write_json(meta, out)
        return out

    def locked_build(self, *args):
        with component_lock(self.packages, "core", f"build {args[0]}"):
            return self.build(*args)

    def package(self, value):
        """(name, digest, file) of the package of a commit, which was built here."""
        meta = package_of(self.packages, self.commit(value))
        return meta["name"], meta["sha256"], self.packages / f"{meta['name']}.tgz"

    def name(self, value):
        """The name of the release of a commit; `none` for None."""
        return core_release.name_of(self.commit(value)) if value else core_release.NONE

    def install(self, value):
        """One that is here already needs no package: it is checked, with what is of this host in its one place."""
        name = self.name(value)
        of = (name, None, None) if (self.releases / name).is_dir() else self.package(value)
        return core_release.install(self.releases, self.gateway.releases, *of)

    def ready(self, value):
        return core_release.ready(self.releases, self.name(value))

    def use(self, value):
        """The rule of the core reads which Gateway worked last: nothing else is to serve or to start."""
        name = self.name(value)
        with core_release.choosing(self.releases), paused(self.gateway.cfg.get("paused_timers", [])):
            worked = link_target(self.gateway.releases, "current")
            if others := [r.name for r in self.gateway.could_start() if r != worked]:
                raise Refused(f"{others[0]} serves or would start, and the last Gateway that worked is {worked and worked.name}: `gateway deploy` first")
            for one in filter(None, [worked, *self.gateway.going()]):
                self.gateway.what_it_carries(one.name)
            return core_release.use(self.releases, self.gateway.releases, name)

    def status(self):
        return {**core_release.status(self.releases), "packages": sorted(p.stem for p in self.packages.glob("core-*.tgz"))}


def package_of(packages, commit):
    meta = read_json(Path(packages) / f"{core_release.name_of(commit)}.json") or {}
    if meta.get("commit") != commit:
        raise Refused(f"no package of the core of {commit[:8]} in {packages}: daimon-deploy core build --commit {commit}")
    return meta


def parse_dropin(text):
    """Directives of a drop-in as (section, key, value) triples, comments dropped."""
    section, out = None, []
    for raw in text.splitlines():
        line = raw.strip()
        if not line or line.startswith(("#", ";")):
            continue
        if line.startswith("[") and line.endswith("]"):
            section = line[1:-1]
            continue
        key, _, value = line.partition("=")
        out.append((section, key.strip(), value.strip()))
    return out


def tidy_plan(files):
    """Drop-ins that only set ExecStart and are overridden by a later loaded one.

    'files' maps name -> text. Non-.conf files are never loaded by systemd; the
    ones that only hold an ExecStart are inert leftovers and also retire."""
    loaded = sorted(n for n in files if n.endswith(".conf"))
    setters = [n for n in loaded if any(k == "ExecStart" and v for _, k, v in parse_dropin(files[n]))]
    last = setters[-1] if setters else None
    retire_names = []
    for name, text in files.items():
        directives = parse_dropin(text)
        only_exec = directives and all(s == "Service" and k == "ExecStart" for s, k, _ in directives)
        if not only_exec or name == last:
            continue
        if not name.endswith(".conf") or (last and name < last):
            retire_names.append(name)
    return sorted(retire_names), last


def tidy(unit, apply):
    directory = Path(f"~/.config/systemd/user/{unit}.d").expanduser()
    files = {p.name: p.read_text() for p in directory.iterdir() if p.is_file()} if directory.is_dir() else {}
    names, last = tidy_plan(files)
    result = {"unit": unit, "effective_selector": last, "retire" if apply else "would_retire": names}
    if apply and names:
        before = prop(unit, "ExecStart")
        archive = CONFIG.parent / "retired-dropins" / unit / time.strftime("%Y%m%dT%H%M%SZ", time.gmtime())
        archive.mkdir(parents=True, exist_ok=True)
        for name in names:
            shutil.move(str(directory / name), archive / name)
        systemctl("daemon-reload")
        if prop(unit, "ExecStart") != before:
            for name in names:
                shutil.move(str(archive / name), directory / name)
            systemctl("daemon-reload")
            raise Refused("effective ExecStart changed; drop-ins restored")
        result["archive"] = str(archive)
    return result


# ---------------------------------------------------------------- CLI

def locked_build(gateway, tag):
    if not tag:
        raise Refused("--tag is required")
    with component_lock(gateway.releases, gateway.name, f"build {tag}"):
        return gateway.build(tag)


def launch(argv, unit_name):
    """Re-run this command as its own transient user unit, outside the Gateway cgroup."""
    inner = [a for a in argv if a != "--launch"]
    command = ["systemd-run", "--user", f"--unit={unit_name}", "--collect", "--property=Type=exec",
               "--property=TimeoutStartSec=infinity",
               f"--setenv=DAIMON_DEPLOY_OPERATOR={operator_name()}",
               f"--setenv=DAIMON_DEPLOY_CONFIG={CONFIG}", sys.executable, "-B", str(Path(__file__).resolve()), *inner]
    run(command, env=user_env(), timeout=30)
    return {"launched": unit_name, "follow": f"journalctl --user -u {unit_name} -f"}


def fleet_of(cfg, gateway, publish=None):
    import fleet as fleet_module  # beside this file in every release
    section = cfg.get("fleet")
    if not section or not section.get("bodies"):
        raise Refused("no [[fleet.bodies]] in the host configuration")
    return fleet_module.Fleet(section, gateway.releases, publish=publish, history=lambda entry: history(gateway.releases, entry),
                              holds=gateway.what_it_carries)


def fleet_command(cfg, gateway, args):
    """fleet status | check: every body read, and with check the alerts. (result, exit code)."""
    import fleet as fleet_module
    if args.action == "status":
        return fleet_of(cfg, gateway).status(), EXIT_OK
    publish = None
    if (cfg.get("fleet") or {}).get("alerts"):
        try:
            publish = fleet_module.alerts_publisher(cfg["fleet"]["alerts"], HERE.parent.parent)
        except Exception as error:  # noqa: BLE001 - the bodies are read all the same; the missing alert route is reported
            log("fleet alerts unavailable:", type(error).__name__)
    fleet = fleet_of(cfg, gateway, publish)
    try:
        with fleet_module.fleet_lock(fleet.state_dir):
            out = fleet.check()
    except RuntimeError as error:
        raise Refused(str(error), EXIT_LOCKED) from None
    wrong = [name for name, body in out["bodies"].items() if body["outcome"] in ("cut", "down", "unreachable")]
    return out, EXIT_BODY if wrong or "error" in out else EXIT_OK


def in_body(cfg, gateway, args):
    """The act of `gateway` or `core` in the body that --body names. (result, exit code)."""
    fleet = fleet_of(cfg, gateway)
    try:
        if args.component == "gateway":
            return fleet.gateway(args.body, args.action, args.tag, args.dry_run, args.force)
        core = Core(cfg.get("core"), cfg["gateway"])
        if args.action == "status":
            return fleet.core(args.body, "status")
        if args.action == "install":
            name, digest, package = core.package(args.commit)
            return fleet.core(args.body, "install", name, digest, package=package)
        return fleet.core(args.body, args.action, core.name(args.commit))
    except ValueError as error:
        raise Refused(str(error)) from None


# What each act takes, beside its name. Any other option is refused: one that is typed and not used says what does not happen.
ACTS = {
    "status": {"status": ""},
    "gateway": {"status": "", "tag": "push", "adopt": "rebase_from apply", "build": "tag", "gc": "apply", "tidy": "apply", "rehearse": "", "canary": "",
                "deploy": "tag body drain_minutes watch_minutes at_rest force dry_run launch",
                "rollback": "body drain_minutes watch_minutes at_rest force dry_run launch"},
    "teledaimon": {"status": "", "tidy": "apply", "deploy": "tag watch_minutes dry_run launch"},
    "core": {"status": "body", "build": "commit reviewed force only_build", "install": "commit body", "ready": "commit none body", "use": "commit none body"},
    "fleet": {"status": "", "check": ""},
}


def refuse_unused(parser, args):
    if args.action not in ACTS[args.component]:
        raise Refused(f"{args.component} has no {args.action}")
    takes = ACTS[args.component][args.action].split()
    given = [k for k, v in vars(args).items() if k not in ("component", "action") and v != parser.get_default(k)]
    if unused := [f"--{k.replace('_', '-')}" for k in given if k not in takes]:
        raise Refused(f"{args.component} {args.action} has no {', '.join(unused)}")
    if here := [k for k in ("drain_minutes", "watch_minutes", "at_rest") if args.body and getattr(args, k)]:
        raise Refused(f"--{here[0].replace('_', '-')} is of this host: a body waits and watches as its own entry says (gate_minutes, watch_seconds), and never cuts")
    if args.component == "gateway" and args.action == "rollback" and args.dry_run and not args.body:
        raise Refused("gateway rollback has no --dry-run here: `gateway status` says what it goes to")
    if args.component == "gateway" and args.action == "deploy" and not args.tag:
        raise Refused("--tag is required")
    if args.component == "core" and args.action not in ("status",) and bool(args.commit) == args.none:
        raise Refused("--commit is required" + (", or --none" if "none" in takes else ""))
    if args.dry_run and getattr(args, "launch", False):
        raise Refused("a --dry-run restarts nothing: it needs no --launch")


def main(argv=None):
    argv = sys.argv[1:] if argv is None else argv
    parser = argparse.ArgumentParser(prog="daimon-deploy", description=__doc__.splitlines()[0])
    parser.add_argument("component", choices=("gateway", "teledaimon", "core", "fleet", "status"))
    parser.add_argument("action", nargs="?", default="status",
                        choices=("status", "tag", "adopt", "build", "deploy", "rollback", "gc", "tidy", "rehearse",
                                 "canary", "check", "install", "ready", "use"))
    parser.add_argument("--tag")
    parser.add_argument("--push", action="store_true", help="tag: push the new tag to origin")
    parser.add_argument("--apply", action="store_true", help="adopt/gc/tidy: change files (default: plan only)")
    parser.add_argument("--rebase-from", action="append", default=[], metavar="DIR")
    parser.add_argument("--drain-minutes", type=float)
    parser.add_argument("--watch-minutes", type=float)
    parser.add_argument("--dry-run", action="store_true",
                        help="say what would be done and change nothing; refused where that is not possible")
    parser.add_argument("--launch", action="store_true", help="deploy/rollback as a transient user unit")
    parser.add_argument("--body", metavar="NAME", help="gateway deploy, rollback; core install, ready, use, status: in this fleet body, and not here")
    parser.add_argument("--at-rest", action="store_true",
                        help="gateway deploy, rollback: never cut a turn; wait for rest, however long. In a body that is always so")
    parser.add_argument("--none", action="store_true", help="core use, ready: that no core serves")
    parser.add_argument("--commit", help="core: the commit, or a tag")
    parser.add_argument("--reviewed", help="core build: the reviewed head, whose tree the commit must have")
    parser.add_argument("--only-build", action="store_true", help="core build: ahead of the commit's run; it packs nothing")
    parser.add_argument("--force", action="store_true",
                        help="gateway deploy, rollback --body: also a body with a hold, or a release whose canary did not pass here; "
                             "core build --reviewed: also with another tree; "
                             "gateway rollback, or deploy of an earlier one: also with DMK bindings that DMK v4 converted, or that could not be read")
    args = parser.parse_args(argv)
    os.umask(0o077)
    code = EXIT_OK
    try:
        refuse_unused(parser, args)
        cfg = load_config()
        gateway = Gateway(cfg["gateway"], cfg.get("core"))
        if args.component == "status":
            out = {"gateway": gateway.status()}
            if "teledaimon" in cfg:
                out["teledaimon"] = TeleDaimon(cfg["teledaimon"], cfg["gateway"]).status()
        elif args.component == "fleet":
            out, code = fleet_command(cfg, gateway, args)
        elif args.launch and args.action in ("deploy", "rollback"):
            out = launch(argv, f"daimon-deploy-{args.component}-{args.action}-{int(time.time())}")
        elif args.body:
            out, code = in_body(cfg, gateway, args)
        elif args.component == "core":
            core = Core(cfg.get("core"), cfg["gateway"])
            out = {"status": core.status, "install": lambda: core.install(args.commit),
                   "ready": lambda: core.ready(args.commit), "use": lambda: core.use(args.commit),
                   "build": lambda: core.locked_build(args.commit, args.reviewed, args.force, args.only_build),
                   }[args.action]()
        elif args.component == "gateway":
            drain_m = args.drain_minutes if args.drain_minutes is not None else cfg["gateway"].get("drain_minutes", 10)
            watch_m = args.watch_minutes if args.watch_minutes is not None else cfg["gateway"].get("watch_minutes", 10)
            out = {"status": gateway.status, "tag": lambda: gateway.tag(args.push),
                   "adopt": lambda: gateway.adopt(args.rebase_from, args.apply),
                   "build": lambda: locked_build(gateway, args.tag),
                   "deploy": lambda: gateway.deploy(args.tag, drain_m, watch_m, args.dry_run, args.at_rest, args.force),
                   "rollback": lambda: gateway.rollback(watch_m, args.force, args.at_rest, drain_m),
                   "gc": lambda: gc(gateway.releases, args.apply, consoles=gateway.cfg.get("consoles")),
                   "tidy": lambda: tidy(gateway.unit, args.apply),
                   "rehearse": lambda: account_switch_rehearsal(link_target(gateway.releases, "current")
                                                                or Path(gateway.live()["binary"]).parent),
                   "canary": lambda: canary(gateway.live()["binary"], gateway.live()["profile"],
                                            cfg["gateway"].get("canary")),
                   }[args.action]()
        else:
            td = TeleDaimon(cfg.get("teledaimon", {}), cfg["gateway"])
            watch_m = args.watch_minutes if args.watch_minutes is not None else cfg.get("teledaimon", {}).get("watch_minutes", 3)
            out = {"status": td.status, "deploy": lambda: td.deploy(args.tag, watch_m, args.dry_run),
                   "tidy": lambda: tidy(td.unit, args.apply)}[args.action]()
    except (Refused, core_release.Refused) as refusal:
        log("REFUSED:", refusal)
        return getattr(refusal, "code", EXIT_PRECONDITION)
    print(json.dumps(out, indent=1, sort_keys=True, default=str))
    return code


if __name__ == "__main__":
    raise SystemExit(main())
