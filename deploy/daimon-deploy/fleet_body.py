#!/usr/bin/env python3
"""Update one fleet body to a Gateway release, inside the body, as root.

  fleet_body.py status SPEC_JSON          read-only: serving tags, units, disk, the last operation
  fleet_body.py update KIT_DIR            stage, back up, select, restart, verify;
                                          roll back this body on a failed verification
  fleet_body.py rollback SPEC_JSON        back to what the body served before its last update, by the same steps from 2 on
  fleet_body.py resume SPEC_JSON          the operation that was cut, to its end
  fleet_body.py verify SPEC_JSON          read-only verification of the serving release

daimon-deploy (fleet.py) builds KIT_DIR on the pool host from the release that
host serves (rel.tgz, conv.tgz, their manifests and body.json, the per-body
specification) and streams it through the body's maintenance route. This is
the procedure of the 2026-12-10 fleet updates (up17.sh) made release-agnostic:

1. stage /opt/daimon-gateway/releases/TAG and /var/lib/daimon-app/TAG-conversation
   (immutable; manifests verified in the body);
2. wait for zero non-terminal turns (bounded); busy is a deferral, nothing changed;
3. back up every live file naming the serving release, the Gateway and console
   configuration, the console adapter links and the journal (SQLite backup);
4. rewrite the serving tag to TAG in those live files only and repoint the
   console adapter links (profile and identity otherwise untouched), reload
   systemd, run the candidate's --preflight, worker and console profile checks;
   any failure restores the backup before anything restarts;
5. one Gateway restart (gated again on zero non-terminal turns), the App follows;
6. verify: the unit serves TAG's binary (sha256 = release.json), the App serves
   TAG-conversation, health 200, owner control reads (heartbeat status, input
   workspace) and the per-body checks of body.json; the Gateway stays up for a
   short watch. A failure restores the backup and restarts the previous release.

The core of the same commit (core.tgz, for a body with core_releases) is put beside the
releases of the core by the body's own user before step 2, and serves from after step 6
by `daimon-release use` (core_release.py of the staged release).

An update and a rollback are one operation between two ends, each a Gateway and a core (or
that none serves). OPERATION says both ends before anything changes. It is done when both
halves are seen at the new end. If one half refuses, the other is put back; if that cannot
be, the operation stays pending, and so it does when it is cut. The next act goes on from
what OPERATION says, whatever serves by then. Going back changes programs: the journal and
what the Topics wrote stay (SCOPE).

Never sends input, replays work, pauses goals or triggers a global Stop.
Standard library only.
"""
from __future__ import annotations

import contextlib
import datetime as _dt
import fcntl
import hashlib
import json
import os
import pwd
import re
import shutil
import signal
import subprocess
import sys
import time
import tomllib
import urllib.request
from pathlib import Path

SCHEMA = "daimon-deploy.fleet-body/v1"
REL_ROOT = Path("/opt/daimon-gateway/releases")
CONV_ROOT = Path("/var/lib/daimon-app")
KIT = "/root/fleet-{tag}"  # REMOTE_KIT of fleet.py
OPERATION = Path("/root/fleet-operation.json")  # the last operation of this body, or the one that is not at its end
DONE = ("serving", "went_back")  # outcomes of an operation that reached its new end
SCOPE = ("This changes programs. What was written stays as it is: the journal of the Gateway and what the Topics wrote. "
         "That the older version reads it is not guaranteed.")
TAG_RE = re.compile(r"^gateway-\d{4}\.\d{2}\.\d{2}\.\d+$")
TERMINAL = {"completed", "failed", "cancelled", "canceled", "interrupted", "aborted", "superseded", "rejected",
            "expired", "abandoned", "not_submitted", "refused"}
EXIT_OK, EXIT_RESTORED, EXIT_USAGE = 0, 1, 2
EXIT_ROLLED_BACK, EXIT_PENDING, EXIT_BUSY = 71, 72, 75
MAX_SCAN_BYTES = 4 << 20

GATE_CODE = """
import sqlite3,sys,json
c=sqlite3.connect('file:'+sys.argv[1]+'?mode=ro',uri=True,timeout=10)
s=dict(c.execute('select status,count(*) from turns group by 1').fetchall())
print(json.dumps({'status':s,'turns':sum(s.values())}))
"""
BACKUP_CODE = """
import sqlite3,sys
s=sqlite3.connect('file:'+sys.argv[1]+'?mode=ro',uri=True,timeout=30);d=sqlite3.connect(sys.argv[2]);s.backup(d)
print(d.execute('select count(*) from turns').fetchone()[0],d.execute('pragma integrity_check').fetchone()[0])
"""


class Failed(Exception):
    pass


class Running(Failed):
    pass


def now_iso():
    return _dt.datetime.now(_dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def sha256(path):
    digest = hashlib.sha256()
    with open(path, "rb") as stream:
        for block in iter(lambda: stream.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def tag_pattern(tag):
    # gateway-2026.12.10.1 must not match inside gateway-2026.12.10.17
    return re.compile(re.escape(tag) + r"(?![0-9])")


# ---------------------------------------------------------------- specification

def load_spec(value):
    spec = json.loads(Path(value).read_text()) if not value.lstrip().startswith("{") else json.loads(value)
    user = spec.setdefault("service_user", "agent")
    home = Path(spec.setdefault("home", pwd.getpwnam(user).pw_dir))
    spec.setdefault("config", str(home / ".config/daimon-gateway/gateway.toml"))
    spec.setdefault("search", [ "/etc/systemd/system", str(home / ".config"), str(home / ".local/libexec"),
                                str(home / ".local/state/daimon-conversation/dashboard.toml"),
                                str(home / ".claude-body/settings.json")])
    spec.setdefault("console_state", str(home / ".local/state/dm-claude-console"))
    spec.setdefault("console_profiles", str(home / ".config/dm-claude-console"))
    spec.setdefault("owner_profile", str(home / ".config/daimon-gateway/claude-owner-profile.json"))
    spec.setdefault("stop_units", [spec["gateway_unit"]])
    spec.setdefault("watch_units", [])
    spec.setdefault("consoles", [])
    spec.setdefault("user_units", False)
    spec.setdefault("gate_minutes", 15)
    spec.setdefault("watch_seconds", 60)
    spec.setdefault("min_free_gb", 2)
    spec.setdefault("verify", {})
    for key in ("gateway_unit", "journal_db", "backups"):
        if not spec.get(key):
            raise Failed(f"body specification lacks {key}")
    return spec


# ---------------------------------------------------------------- processes

def run(argv, *, input=None, timeout=120, env=None):
    merged = dict(os.environ, **(env or {}))
    return subprocess.run([str(a) for a in argv], input=input, capture_output=True, text=True, timeout=timeout,
                          env=merged)


def as_user(spec, argv):
    entry = pwd.getpwnam(spec["service_user"])
    return ["runuser", "-u", spec["service_user"], "--", "env", f"HOME={entry.pw_dir}",
            f"XDG_RUNTIME_DIR=/run/user/{entry.pw_uid}",
            f"DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/{entry.pw_uid}/bus", *argv]


def show(unit, prop):
    return run(["systemctl", "show", "-p", prop, "--value", unit], timeout=20).stdout.strip()


def main_pid(unit):
    try:
        return int(show(unit, "MainPID") or 0)
    except ValueError:
        return 0


def proc_link(pid, name):
    try:
        return os.readlink(f"/proc/{pid}/{name}") if pid else ""
    except OSError:
        return ""


def serving(spec):
    """Tag of the Gateway binary the unit runs, and of the App's working directory."""
    exe = proc_link(main_pid(spec["gateway_unit"]), "exe")
    match = re.fullmatch(re.escape(str(REL_ROOT)) + r"/([^/]+)/daimon-gateway", exe)
    out = {"exe": exe, "tag": match.group(1) if match else None}
    if spec.get("app_unit"):
        cwd = proc_link(main_pid(spec["app_unit"]), "cwd")
        app = re.fullmatch(re.escape(str(CONV_ROOT)) + r"/(.+)-conversation", cwd)
        out.update(app_cwd=cwd, app_tag=app.group(1) if app else None)
    return out


def gate(spec):
    result = run(as_user(spec, ["python3", "-I", "-c", GATE_CODE, spec["journal_db"]]), timeout=60)
    if result.returncode:
        raise Failed(f"journal unreadable: {result.stderr.strip()[-300:]}")
    value = json.loads(result.stdout)
    value["nonterminal"] = sum(v for k, v in value["status"].items() if k not in TERMINAL)
    return value


def wait_quiet(spec, minutes, sleep=time.sleep, clock=time.monotonic):
    deadline = clock() + 60 * minutes
    while True:
        observed = gate(spec)
        if observed["nonterminal"] == 0 or clock() >= deadline:
            return observed
        sleep(20)


# ---------------------------------------------------------------- files

def live_files(spec, tag):
    """Every live text file under the search roots naming TAG (not backups or retained preimages)."""
    pattern = tag_pattern(tag).pattern.encode()
    regex = re.compile(pattern)
    found = []

    def skip(name):
        return ".before" in name or ".candidate" in name or "daimon-seat-proxy-bridge" in name

    def consider(path):
        try:
            if path.is_symlink() or not path.is_file() or path.stat().st_size > MAX_SCAN_BYTES:
                return
            data = path.read_bytes()
        except OSError:
            return
        if b"\0" not in data[:8192] and regex.search(data):
            found.append(str(path))

    for root in spec["search"]:
        root = Path(root)
        if root.is_file():
            consider(root)
            continue
        for directory, dirs, files in os.walk(root):
            dirs[:] = [d for d in dirs if d != "backups" and not skip(d) and not d.startswith(".cache")]
            for name in files:
                if not skip(name):
                    consider(Path(directory) / name)
    return sorted(found)


def adapter_links(spec):
    """Console adapter links naming any release (CONSOLE_STATE/<topic>/adapter)."""
    root = Path(spec["console_state"])
    links = {}
    if root.is_dir():
        for entry in sorted(root.iterdir()):
            link = entry / "adapter"
            if link.is_symlink():
                target = os.readlink(link)
                if target.startswith(str(REL_ROOT) + "/"):
                    links[str(link)] = target
    return links


def set_link(path, target):
    path = Path(path)
    owner = path.lstat()
    staged = path.with_name(f".adapter.fleet.{os.getpid()}")
    if staged.is_symlink() or staged.exists():
        staged.unlink()
    staged.symlink_to(target)
    os.lchown(staged, owner.st_uid, owner.st_gid)
    os.replace(staged, path)


def rewrite(files, old, new):
    pattern = tag_pattern(old)
    for name in files:
        path = Path(name)
        before = path.stat()
        text = path.read_text()
        with open(path, "w") as stream:  # same inode: owner and mode stay
            stream.write(pattern.sub(new, text))
        after = path.stat()
        if (before.st_uid, before.st_gid, before.st_mode) != (after.st_uid, after.st_gid, after.st_mode):
            raise Failed(f"owner/mode changed on {name}")


def verify_manifest(root, manifest):
    bad = []
    for line in Path(manifest).read_text().splitlines():
        if not line.strip():
            continue
        digest, name = line.split(None, 1)
        path = Path(root) / name.strip()
        if not path.is_file() or sha256(path) != digest:
            bad.append(name.strip())
    if bad:
        raise Failed(f"{root} differs from its manifest: {bad[:5]}")


def stage(kit, spec, new):
    """Immutable release directories; an existing one must match its manifest."""
    steps = []
    for archive, dest, manifest in ((kit / "rel.tgz", REL_ROOT / new, kit / "rel.manifest"),
                                    (kit / "conv.tgz", CONV_ROOT / f"{new}-conversation", kit / "conv.manifest")):
        if dest.exists():
            verify_manifest(dest, manifest)
            steps.append({"path": str(dest), "staged": "already"})
            continue
        partial = dest.with_name(dest.name + ".partial")
        if partial.exists():
            shutil.rmtree(partial)
        partial.mkdir(parents=True, mode=0o755)
        result = run(["tar", "-xzf", archive, "-C", partial, "--no-same-owner"], timeout=300)
        if result.returncode:
            shutil.rmtree(partial, ignore_errors=True)
            raise Failed(f"extract {archive.name}: {result.stderr.strip()[-300:]}")
        run(["chown", "-R", "root:root", partial])
        run(["chmod", "-R", "go+rX", partial])
        verify_manifest(partial, manifest)
        os.rename(partial, dest)
        steps.append({"path": str(dest), "staged": "new",
                      "files": sum(1 for _ in Path(dest).rglob("*") if _.is_file())})
    return steps


# ---------------------------------------------------------------- the core

def core_serving(spec):
    """The release of the core that serves in this body, or None."""
    link = Path(spec["core_releases"]) / "current"
    return link.resolve().name if link.exists() else None


def core_act(spec, tag, act, *args, archive=None):
    """core_release.py of the staged TAG, as the body's user and never as root."""
    script = REL_ROOT / tag / "deploy/daimon-deploy/core_release.py"
    with open(archive or os.devnull, "rb") as stdin:
        result = subprocess.run([str(a) for a in as_user(spec, ["python3", "-I", "-B", script, act, spec["core_releases"], *args])],
                                stdin=stdin, capture_output=True, text=True, timeout=1200, cwd="/")
    try:
        value = json.loads(result.stdout.strip().splitlines()[-1])
    except (ValueError, IndexError):
        value = {"error": (result.stderr or result.stdout).strip()[-500:] or f"exit {result.returncode}"}
    if result.returncode or "error" in value:
        raise Failed(f"core {act}: {value.get('error')}")
    return value


# ---------------------------------------------------------------- the operation

@contextlib.contextmanager
def one_at_a_time(wait=5.0):
    """One operation at a time in this body: the one of a connection that was lost can still go on."""
    with open(OPERATION.with_suffix(".lock"), "a") as lock:
        until = time.monotonic() + wait
        while True:
            try:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                break
            except BlockingIOError:
                if time.monotonic() > until:
                    raise Running("another operation goes on in this body") from None
            time.sleep(0.2)
        yield


def goes_on():
    try:
        with open(OPERATION.with_suffix(".lock")) as lock:
            fcntl.flock(lock, fcntl.LOCK_SH | fcntl.LOCK_NB)
    except FileNotFoundError:
        return False
    except BlockingIOError:
        return True
    return False


def read_operation():
    try:
        return json.loads(OPERATION.read_text())
    except FileNotFoundError:
        return None
    except (OSError, ValueError) as error:
        raise Failed(f"{OPERATION} cannot be read, and says what was going on here: {type(error).__name__}") from error


def write_operation(op):
    new = OPERATION.with_suffix(".new")
    with open(new, "w") as out:
        os.fchmod(out.fileno(), 0o600)
        json.dump(op, out, indent=1)
        out.flush()
        os.fsync(out.fileno())
    os.replace(new, OPERATION)
    directory = os.open(OPERATION.parent, os.O_RDONLY)
    try:
        os.fsync(directory)
    finally:
        os.close(directory)


def pending(op):
    return bool(op) and not op.get("outcome")


def observed(spec):
    """What serves now: the Gateway and, in a body that takes it, the core (None: none is selected)."""
    return {"gateway": serving(spec)["tag"], **({"core": core_serving(spec)} if spec.get("core_releases") else {})}


def reached(op):
    """The last operation that got to its new end: OP, or the one before when OP changed nothing."""
    return op if op and op.get("outcome") in DONE else (op or {}).get("previous")


def way_back(op, now):
    """(the end that a rollback goes to, None), or (None, why there is none)."""
    if pending(op):
        return (op["from"] if op["direction"] == "update" else op["to"]), None
    last = reached(op)
    if not last:  # the last update was by a tool from before OPERATION, and only of the Gateway
        try:
            kit = json.loads((Path(KIT.format(tag=now["gateway"])) / "receipt.json").read_text())
            old = (kit.get("before") or {}).get("tag") if kit.get("outcome") == "serving" else None
        except (OSError, ValueError):
            old = None
        return ({**now, "gateway": old}, None) if old and old != now["gateway"] else (None, "its last update left no way back")
    if last["direction"] == "rollback":
        return None, f"it went back already, from {ends(last['from'])}"
    if any(now.get(half) != name for half, name in last["to"].items()):
        return None, f"it serves {ends(now)}, and not what its last update left, {ends(last['to'])}"
    return {**now, **last["from"]}, None


def ends(end):
    return f"{end['gateway']}" + (f" with {end['core'] or 'no core'}" if "core" in end else "")


def free_gb(path="/"):
    usage = shutil.disk_usage(path)
    return round(usage.free / 2**30, 1)


# ---------------------------------------------------------------- backup / restore

def backup(spec, files, new, links):
    stamp = _dt.datetime.now(_dt.timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    root = Path(spec["backups"]) / f"pre-{new}-{stamp}"
    owner = pwd.getpwnam(spec["service_user"])
    for directory in (root.parent, root):
        directory.mkdir(mode=0o700, exist_ok=True)
        os.chown(directory, owner.pw_uid, owner.pw_gid)
    if files:
        result = run(["tar", "-cpf", root / "files.tar", *files], timeout=300)
        if result.returncode:
            raise Failed(f"backup tar: {result.stderr.strip()[-300:]}")
    (root / "files.json").write_text(json.dumps(files))
    (root / "links.json").write_text(json.dumps(links))
    config_dir = Path(spec["config"]).parent
    # cp -a keeps owners: a root-owned copy restored over the profile locks the service user out
    copies = [(config_dir, root / "config-daimon-gateway")]
    if Path(spec["console_profiles"]).is_dir():
        copies.append((Path(spec["console_profiles"]), root / "dm-claude-console"))
    for source, target in copies:
        result = run(["cp", "-a", source, target], timeout=300)
        if result.returncode:
            raise Failed(f"backup copy {source}: {result.stderr.strip()[-300:]}")
    config_stat = Path(spec["config"]).stat()
    (root / "config-owner.json").write_text(json.dumps([config_stat.st_uid, config_stat.st_gid, config_stat.st_mode]))
    journal = root / "journal.sqlite3"
    os.chown(root, owner.pw_uid, owner.pw_gid)
    result = run(as_user(spec, ["python3", "-I", "-c", BACKUP_CODE, spec["journal_db"], journal]), timeout=300)
    if result.returncode or not result.stdout.strip().endswith("ok"):
        raise Failed(f"journal backup: {(result.stdout + result.stderr).strip()[-300:]}")
    stats = {name: [os.stat(name).st_mode, os.stat(name).st_uid, os.stat(name).st_gid] for name in files}
    (root / "stat-before.json").write_text(json.dumps(stats))
    return root, result.stdout.strip()


def restore_files(spec, root):
    root = Path(root)
    if (root / "files.tar").exists():
        result = run(["tar", "-xpf", root / "files.tar", "-C", "/"], timeout=300)
        if result.returncode:
            raise Failed(f"restore tar: {result.stderr.strip()[-300:]}")
    config = Path(spec["config"])
    saved = root / "config-daimon-gateway" / config.name
    if saved.exists():
        shutil.copy2(saved, config)
        owner = root / "config-owner.json"
        uid, gid, mode = json.loads(owner.read_text()) if owner.exists() else (
            pwd.getpwnam(spec["service_user"]).pw_uid, pwd.getpwnam(spec["service_user"]).pw_gid, 0o100600)
        os.chown(config, uid, gid)
        os.chmod(config, mode & 0o7777)
    for link, target in json.loads((root / "links.json").read_text()).items():
        if Path(link).is_symlink():
            set_link(link, target)


def daemon_reload(spec):
    out = [run(["systemctl", "daemon-reload"]).returncode]
    if spec["user_units"]:
        out.append(run(as_user(spec, ["systemctl", "--user", "daemon-reload"])).returncode)
    return out


# ---------------------------------------------------------------- checks

def control(spec, binary, *args, attempts=12, sleep=time.sleep):
    last = None
    for _ in range(attempts):
        result = run(as_user(spec, [binary, "--control", spec["config"], *args]), timeout=30)
        try:
            value = json.loads(result.stdout)
        except ValueError:
            value = None
        if result.returncode == 0 and isinstance(value, dict) and value.get("ok") is True:
            return value.get("result") or {}
        last = (value or {}).get("error") if isinstance(value, dict) else (result.stderr or result.stdout)
        sleep(5)
    raise Failed(f"owner control {' '.join(args)}: {str(last)[-300:]}")


def candidate_checks(spec, release, sleep=time.sleep):
    """Preflight of the candidate with the rewritten profile, worker and console profile checks."""
    checks = []
    result = run(as_user(spec, [release / "daimon-gateway", "--preflight", spec["config"]]), timeout=120)
    checks.append({"check": "preflight", "ok": result.returncode == 0,
                   "detail": (result.stdout + result.stderr).strip()[-300:]})
    worker = release / "adapters/claude/gateway-worker.mjs"
    if spec.get("node") and Path(spec["owner_profile"]).exists() and worker.exists():
        result = run(as_user(spec, [spec["node"], worker, "--check-profile", spec["owner_profile"]]), timeout=120)
        checks.append({"check": "worker_profile", "ok": result.returncode == 0,
                       "detail": (result.stderr or result.stdout).strip()[-300:]})
    for console in spec["consoles"]:
        profile = Path(spec["console_profiles"]) / console
        argv = as_user(spec, ["python3", release / "adapters/claude/console-worker.py", "--check-profile", profile])
        result = run(argv, timeout=120)
        attempts = 1
        if result.returncode != 0:
            # The check verifies the console's subscription live; one failed
            # verification (Eko default-46, 2026-12-16) is retried once before
            # it fails the whole update. A real profile fault fails twice.
            sleep(10)
            result = run(argv, timeout=120)
            attempts = 2
        checks.append({"check": f"console {console}", "ok": result.returncode == 0, "attempts": attempts,
                       "detail": (result.stderr or result.stdout).strip()[-300:]})
    return checks


def matrix_members(spec):
    """The same live membership read the Gateway's capabilities use (transport command + --members)."""
    config = tomllib.loads(Path(spec["config"]).read_text())
    transport = (config.get("interaction") or {}).get("matrix_transport")
    if not transport:
        raise Failed("no [interaction.matrix_transport]")
    source = transport["source"]
    deadline = int(time.time() * 1000) + 1000 * int(transport.get("timeout_seconds", 30))
    result = run(as_user(spec, [*transport["command"], "--members"]), timeout=int(transport.get("timeout_seconds", 30)) + 15,
                 input=json.dumps({"source": {"being_ref": source["being_ref"],
                                              "embodiment_id": source["embodiment_id"]}}),
                 env={"DAIMON_MATRIX_HOST_DEADLINE_MS": str(deadline)})
    try:
        page = json.loads(result.stdout)
    except ValueError:
        raise Failed(f"members read failed ({result.returncode}): {result.stderr.strip()[-200:]}") from None
    if page.get("schema") != "daimon-gateway.matrix-members/v1":
        raise Failed(f"unsupported members answer: {str(page)[:200]}")
    own = source["being_ref"]
    return sorted(m["home"] for m in page.get("members", []) if m.get("being_ref") != own)


def create_harnesses(spec):
    """Config-equivalent of capabilities.create.empty_profile_harnesses for claude (creation.rs):
    a configured claude_foreground worker whose --profile is readable JSON authenticated by
    subscriptionEmail or seatProxy (as the worker accepts), with a topic workspace root."""
    config = tomllib.loads(Path(spec["config"]).read_text())
    interaction = config.get("interaction") or {}
    found = []
    worker = (interaction.get("claude_foreground") or {}).get("worker_command") or []
    if "--profile" in worker:
        try:
            profile = json.loads(Path(worker[worker.index("--profile") + 1]).read_text())
        except (OSError, ValueError, IndexError):
            profile = None
        if isinstance(profile, dict) and bool(profile.get("subscriptionEmail")) != (profile.get("seatProxy") is not None):
            found.append("claude")
    return found


def http_ok(url, attempts=12, sleep=time.sleep):
    for _ in range(attempts):
        try:
            with urllib.request.urlopen(url, timeout=10) as response:
                if response.status == 200:
                    return True
        except OSError:
            pass
        sleep(5)
    return False


def verify(spec, tag, sleep=time.sleep):
    """Checks of the serving TAG. Returns (ok, checks)."""
    release = REL_ROOT / tag
    binary = release / "daimon-gateway"
    checks = []

    def add(name, ok, detail=None):
        checks.append({"check": name, "ok": bool(ok), **({"detail": detail} if detail is not None else {})})

    for _ in range(18):
        state = serving(spec)
        if show(spec["gateway_unit"], "ActiveState") == "active" and state["tag"] == tag:
            break
        sleep(5)
    meta = json.loads((release / "release.json").read_text())
    add("serves_tag", state["tag"] == tag, state["exe"])
    add("binary_sha256", sha256(binary) == meta.get("sha256"), meta.get("sha256", "")[:12])
    if spec.get("app_unit"):
        if state.get("app_tag") != tag:
            run(["systemctl", "reset-failed", spec["app_unit"]])
            run(["systemctl", "restart", spec["app_unit"]], timeout=120)
            for _ in range(12):
                state = serving(spec)
                if state.get("app_tag") == tag:
                    break
                sleep(5)
        add("app_serves_tag", state.get("app_tag") == tag, state.get("app_cwd"))
    for unit in [spec["gateway_unit"], *spec["watch_units"]]:
        add(f"active {unit}", show(unit, "ActiveState") == "active")
    if spec.get("health"):
        add("health", http_ok(spec["health"], sleep=sleep), spec["health"])
    try:
        heartbeat = control(spec, binary, "heartbeat", "status", sleep=sleep)
        add("status_read", True, f"heartbeat generation {heartbeat.get('generation')}")
    except Failed as error:
        add("status_read", False, str(error))
    try:
        workspace = control(spec, binary, "input", "workspace", sleep=sleep)
        harness = (workspace.get("entry_runtime") or {}).get("harness")
        expected = spec["verify"].get("workspace_harness")
        add("workspace_read", not expected or harness == expected, f"header harness {harness}")
    except Failed as error:
        add("workspace_read", False, str(error))
    if spec["verify"].get("matrix_members"):
        try:
            members = matrix_members(spec)
            add("matrix_targets", len(members) >= int(spec["verify"]["matrix_members"]),
                f"{len(members)} members: {', '.join(members)}")
        except (Failed, OSError, KeyError, subprocess.SubprocessError) as error:
            add("matrix_targets", False, str(error)[:300])
    if spec["verify"].get("create_harness"):
        harnesses = create_harnesses(spec)
        add("create_offers", spec["verify"]["create_harness"] in harnesses, f"config-equivalent: {harnesses}")
    check = release / "scripts/fleet_body_check.py"
    if check.exists():
        result = run(as_user(spec, ["python3", "-I", check, "--config", spec["config"], "--gateway-bin", binary,
                                    "--expect-tag", tag, "--unit", spec["gateway_unit"], "--system",
                                    "--only", "gateway_release,running_gateway"]), timeout=120)
        try:
            failing = [c["check"] for c in json.loads(result.stdout)["checks"] if not c["ok"]]
        except (ValueError, KeyError):
            failing = ["unreadable"]
        add("fleet_body_check", not failing, f"failing {failing}" if failing else "gateway_release, running_gateway")
    pid = main_pid(spec["gateway_unit"])
    sleep(spec["watch_seconds"])
    add("watch", main_pid(spec["gateway_unit"]) == pid and show(spec["gateway_unit"], "ActiveState") == "active",
        f"{spec['watch_seconds']}s, pid {pid}")
    return all(c["ok"] for c in checks), checks


# ---------------------------------------------------------------- drift

CODE_REF = re.compile(r"(?<![A-Za-z0-9_.~@+-])(/(?:[A-Za-z0-9_.@+-]+/)+[A-Za-z0-9_.@+-]+\.(?:py|mjs|sh))(?![A-Za-z0-9_])")
RETAINED = (".before", "candidate", ".pre-", ".as-activated", ".phase", "-as-run", ".bak", ".orig", ".previous",
            ".staged")


def retained(name):
    return any(marker in name for marker in RETAINED) or name.endswith((".md", ".pyc", ".log", ".jsonl"))


def overridden_exec(path):
    """A unit whose drop-ins reset ExecStart= does not run the base file's command."""
    path = Path(path)
    if not path.name.endswith(".service") or not path.parent.name.startswith("system"):
        return False
    dropins = path.parent / (path.name + ".d")
    return dropins.is_dir() and any(re.search(r"^ExecStart=\s*$", p.read_text(errors="ignore"), re.M)
                                    for p in dropins.glob("*.conf") if not retained(p.name))
RELEASE_REF = re.compile(re.escape(str(REL_ROOT)) + r"/(gateway-[0-9.]+?)(?=/)")


def drift(spec, tag):
    """What the fleet update does not carry: live configuration naming another release,
    hand-installed copies of files the serving release ships, and stale console adapter
    links. Read-only. These come from hand installs no update route touches (Oliva,
    2026-12-13: a Nov 11 matrix_operator.py copy and a Nov 3 SDK connection)."""
    if not tag:
        return {}
    release = REL_ROOT / tag
    owned = {p.name for tree in ("adapters", "scripts") if (release / tree).is_dir()
             for p in (release / tree).rglob("*") if p.is_file() and p.suffix in (".py", ".mjs", ".sh")}
    other_releases, copies = {}, {}
    ignore = spec.get("drift_ignore", [])
    for name in live_files_matching(spec, re.compile(rb"\.(?:py|mjs|sh)")):
        if retained(Path(name).name) or overridden_exec(name) or any(item in name for item in ignore):
            continue
        try:
            text = Path(name).read_text(errors="ignore")
        except OSError:
            continue
        short = name.replace(str(Path(spec["home"])), "~")
        for match in RELEASE_REF.finditer(text):
            if match.group(1) != tag:
                other_releases.setdefault(match.group(1), set()).add(short)
        for ref in CODE_REF.findall(text):
            if not ref.startswith(str(REL_ROOT) + "/") and Path(ref).name in owned:
                copies.setdefault(ref, set()).add(short)
    links = {link: target for link, target in adapter_links(spec).items()
             if not target.startswith(str(release) + "/")}
    return {"other_releases": {k: sorted(v) for k, v in sorted(other_releases.items())},
            "release_owned_copies": {k: sorted(v) for k, v in sorted(copies.items())},
            "stale_adapter_links": links}


def walk_files(root):
    for directory, dirs, files in os.walk(root):
        dirs[:] = [d for d in dirs if d != "backups" and ".before" not in d and ".candidate" not in d
                   and not d.startswith(".cache") and d != "__pycache__"]
        for name in files:
            yield Path(directory) / name


def live_files_matching(spec, regex):
    found = []
    for root in spec["search"]:
        root = Path(root)
        for path in ([root] if root.is_file() else walk_files(root)):
            if retained(path.name) or "__pycache__" in path.parts or path.is_symlink():
                continue
            try:
                if path.stat().st_size > MAX_SCAN_BYTES:
                    continue
                data = path.read_bytes()
            except OSError:
                continue
            if b"\0" not in data[:8192] and regex.search(data):
                found.append(str(path))
    return sorted(found)


# ---------------------------------------------------------------- commands

def last_operation(spec, tag):
    try:
        op = read_operation()
    except Failed as error:
        return {"operation": {"error": str(error)}, "before": None, "running": goes_on()}
    before, why = way_back(op, {**observed(spec), "gateway": tag})
    return {"operation": {k: v for k, v in op.items() if k not in ("receipt", "previous")} if op else None,
            "before": before, **({"no_way_back": why} if why else {}), "running": goes_on()}


def status(spec):
    state = serving(spec)
    return {"schema": SCHEMA, "at": now_iso(), **state, "drift": drift(spec, state["tag"]),
            "units": {u: show(u, "ActiveState") for u in [spec["gateway_unit"], *spec["watch_units"]]},
            **({"core": {"serving": core_serving(spec)}} if spec.get("core_releases") else {}),
            **last_operation(spec, state["tag"]),
            "free_gb": free_gb(), "staged": sorted(p.name for p in REL_ROOT.iterdir() if TAG_RE.match(p.name))
            if REL_ROOT.is_dir() else []}


def rollback(spec, backup_root, old):
    for unit in spec["stop_units"]:
        run(["systemctl", "stop", unit], timeout=180)
    restore_files(spec, backup_root)
    daemon_reload(spec)
    for unit in reversed(spec["stop_units"]):
        run(["systemctl", "start", unit], timeout=180)
    if spec.get("app_unit"):
        run(["systemctl", "reset-failed", spec["app_unit"]])
        run(["systemctl", "restart", spec["app_unit"]], timeout=180)
    for _ in range(18):
        if serving(spec)["tag"] == old and show(spec["gateway_unit"], "ActiveState") == "active":
            break
        time.sleep(5)
    state = serving(spec)
    healthy = http_ok(spec["health"]) if spec.get("health") else True
    readable = run(as_user(spec, ["test", "-r", spec["config"]])).returncode == 0
    return state["tag"] == old and healthy and readable, {**state, "config_readable": readable}


def say(receipt, outcome, reason=None):
    receipt.update(outcome=outcome, finished_at=now_iso(), **({"reason": reason} if reason else {}))
    print(json.dumps(receipt, indent=1))


def receipt_of(spec, op=None):
    return {"schema": SCHEMA, "body": spec.get("name"), "started_at": now_iso(), **({"before": serving(spec)} if not op else {})}


def update(kit):
    """The release of KIT, with its core; or, first of all, the end of an operation that was cut."""
    kit = Path(kit)
    spec = load_spec(str(kit / "body.json"))
    new, core = spec["tag"], spec.get("core")
    if not TAG_RE.match(new):
        raise Failed(f"invalid tag {new}")
    if pending(op := read_operation()):
        return carry_out(spec, op)
    receipt, before = {**receipt_of(spec), "tag": new}, observed(spec)
    if not before["gateway"]:
        say(receipt, "refused", f"the Gateway does not run from {REL_ROOT}: {receipt['before']['exe']}")
        return EXIT_USAGE
    if free_gb() < spec["min_free_gb"]:
        say(receipt, "refused", f"only {free_gb()} GB free")
        return EXIT_USAGE
    try:
        receipt["stage"] = stage(kit, spec, new)
        if core:
            receipt["core_install"] = core_act(spec, new, "install", core["name"], core["sha256"], archive=kit / "core.tgz")
    except (Failed, OSError, subprocess.SubprocessError) as error:
        receipt.update(after=serving(spec), observed=observed(spec))
        say(receipt, "prep_failed", str(error)[:500])
        return EXIT_RESTORED
    to = {**before, "gateway": new, **({"core": core["name"]} if core else {})}
    if to == before:
        ok, checks = verify(spec, new)
        receipt.update(checks=checks, note="already serving; verified only", after=serving(spec), observed=observed(spec))
        say(receipt, "serving" if ok else "verify_failed")
        return EXIT_OK if ok else EXIT_RESTORED
    code = carry_out(spec, begin("update", spec, before, to, new, op), receipt)
    if code == EXIT_OK:
        (kit / "core.tgz").unlink(missing_ok=True)
    return code


def go_back(spec):
    """To what the body served before its last update; or, where that update did not get to its end, before it."""
    op, now = read_operation(), observed(spec)
    to, why = way_back(op, now)
    if not to:
        receipt = {**receipt_of(spec), "scope": SCOPE, "observed": now}
        say(receipt, "refused", why)
        return EXIT_USAGE
    if pending(op):
        if op["direction"] == "update":  # its ends the other way around; what it left half done is still told
            op.update(direction="rollback", to=op["from"], **{"from": op["to"]})
        op.update(id=spec.get("request"), goal="to")
        op.pop("failed", None)
    else:
        op = begin("rollback", spec, now, to, now["gateway"], op)
    return carry_out(spec, op)


def resume(spec):
    if not pending(op := read_operation()):
        say({**receipt_of(spec), "observed": observed(spec)}, "refused", "no operation is pending in this body")
        return EXIT_USAGE
    return carry_out(spec, op)


def begin(direction, spec, before, to, tool, last):
    """An operation that changed nothing yet. TOOL is the Gateway release whose core_release.py acts, staged here."""
    was = reached(last)
    return {"schema": SCHEMA, "id": spec.get("request"), "direction": direction, "from": before, "to": to, "goal": "to", "step": "begun",
            "tool": tool, "at": now_iso(), "previous": {k: v for k, v in was.items() if k not in ("receipt", "previous")} if was else None}


def carry_out(spec, op, receipt=None):
    """OP as far as it goes, and what is said of it, here and to whoever asked."""
    if "core" in op["to"] and not spec.get("core_releases"):
        raise Failed(f"{OPERATION} has a core, and core_releases of this body does not say where")
    receipt = receipt or receipt_of(spec, op)
    if op["step"] != "begun":
        receipt["resumed"] = {k: op.get(k) for k in ("direction", "at", "step", "goal")}
    outcome, code, reason = operate(spec, op, receipt)
    if outcome == "pending":
        op["last_try"] = {"at": now_iso(), "reason": reason}
    else:
        op.update(outcome=outcome, reason=reason, step="done")
    receipt.update(after=serving(spec), observed=observed(spec), operation={k: op[k] for k in ("id", "direction", "from", "to")},
                   **({"scope": SCOPE} if op["direction"] == "rollback" else {}))
    op["receipt"] = {**receipt, "outcome": outcome, "reason": reason}
    write_operation(op)
    say(receipt, outcome, reason)
    return code


def operate(spec, op, receipt):
    """Both halves at the new end of OP, or both back at the old one: (outcome, exit code, reason), by what is seen."""
    if op["goal"] == "to":
        write_operation(op)
        failed = reach(spec, op, "from", "to", receipt)
        if not failed:
            return ("serving" if op["direction"] == "update" else "went_back"), EXIT_OK, None
        if op["direction"] == "rollback" and failed[0] != "deferred_busy":
            failed = ("stayed", *failed[1:])
        now = observed(spec)
        if "backup" not in op and all(now.get(half) == name for half, name in op["from"].items()):
            return failed
        op.update(goal="from", failed=failed)
        write_operation(op)
    undone = reach(spec, op, "to", "from", receipt)
    if not undone:
        return tuple(op["failed"])
    return "pending", EXIT_PENDING, f"{op['failed'][2]}; and it serves {ends(observed(spec))}, which could not be put back: {undone[2]}"[:1000]


def reach(spec, op, old, new, receipt):
    """From the end OLD of OP to its end NEW, whatever part of it is there: None when both halves are seen there, and the Gateway
    verified; or (outcome, exit code, why)."""
    old, new = op[old], op[new]
    try:
        settle(spec, op)
        now = observed(spec)
        if now["gateway"] not in (old["gateway"], new["gateway"]):
            raise Failed(f"the Gateway serves {now['gateway']}, which is neither end of this operation")
        core = "core" in new and now["core"] != new["core"]
        if core:  # known before the Gateway changes
            try:
                core_act(spec, op["tool"], "ready", new["core"] or "none")
            except (Failed, OSError, subprocess.SubprocessError) as error:
                return "core_failed", EXIT_RESTORED, str(error)[:500]
        failed = switch(spec, op, now["gateway"], new["gateway"], receipt) if now["gateway"] != new["gateway"] else confirm(spec, op, new["gateway"], receipt)
        if failed:
            return failed
        op.pop("backup", None)
        op["step"] = "core"
        write_operation(op)
        if core:
            said = None
            try:
                receipt["core"] = core_act(spec, op["tool"], "use", new["core"] or "none")
            except (Failed, OSError, subprocess.SubprocessError) as error:
                said = str(error)[:500]
            if core_serving(spec) != new["core"]:  # what serves says it, and not the answer
                return "core_failed", EXIT_RESTORED, said or "the core did not change"
        now = observed(spec)
        if any(now.get(half) != name for half, name in new.items()):
            raise Failed(f"it serves {ends(now)}, and not {ends(new)}")
    except (Failed, OSError, subprocess.SubprocessError) as error:
        return "prep_failed", EXIT_RESTORED, str(error)[:500]
    return None


def settle(spec, op):
    """A change of the Gateway that was cut half way: its files and its release as before it, unless the new one already runs with all of its own."""
    if not (left := op.get("backup")):
        return
    now = serving(spec)["tag"]
    if left["state"] == "restarting" and now == left["to"]:
        return
    if left["state"] != "restoring" and now == left["from"]:
        restore_files(spec, left["root"])
        daemon_reload(spec)
    else:
        put_back(spec, op)
    op.pop("backup", None)
    write_operation(op)


def put_back(spec, op):
    left = op["backup"]
    left["state"] = "restoring"
    write_operation(op)
    restored, state = rollback(spec, left["root"], left["from"])
    if not restored:
        raise Failed(f"{left['from']} was put back and does not serve as it did: {json.dumps(state)}"[:500])


def switch(spec, op, old, new, receipt):
    """The Gateway from OLD to NEW, both staged: None when NEW serves, or (outcome, exit code, reason), with OLD back. While op["backup"] is there
    the files are of one, of the other or of both."""
    if gone := [str(p) for p in (REL_ROOT / new, CONV_ROOT / f"{new}-conversation") if not p.is_dir()]:
        raise Failed(f"not in the body: {', '.join(gone)}")
    quiet = wait_quiet(spec, spec["gate_minutes"])
    receipt["gate_before"] = quiet
    if quiet["nonterminal"]:
        return "deferred_busy", EXIT_BUSY, f"{quiet['nonterminal']} non-terminal turns"
    files = live_files(spec, old)
    links = adapter_links(spec)
    root, journal = backup(spec, files, new, links)
    receipt.update(backup=str(root), journal_backup=journal, files=len(files), links=len(links))
    op.update(step="gateway", backup={"root": str(root), "from": old, "to": new, "state": "rewriting"})
    write_operation(op)
    release = REL_ROOT / new
    try:
        rewrite(files, old, new)
        for link in links:
            set_link(link, str(release / "adapters/claude"))
        receipt["left_old"] = live_files(spec, old)
        receipt["daemon_reload"] = daemon_reload(spec)
        checks = candidate_checks(spec, release)
        receipt["candidate_checks"] = checks
        if not all(c["ok"] for c in checks):
            raise Failed("candidate checks failed: " + ", ".join(c["check"] for c in checks if not c["ok"]))
        quiet = wait_quiet(spec, 5)
        receipt["gate_restart"] = quiet
        if quiet["nonterminal"]:
            raise Failed(f"busy at restart: {quiet['nonterminal']} non-terminal turns")
    except (Failed, OSError, subprocess.SubprocessError) as error:
        settle(spec, op)
        busy = str(error).startswith("busy")
        return ("deferred_busy" if busy else "prep_failed", EXIT_BUSY if busy else EXIT_RESTORED, str(error)[:500])
    op["backup"]["state"] = "restarting"
    write_operation(op)
    receipt["restart_at"] = now_iso()
    run(["systemctl", "restart", spec["gateway_unit"]], timeout=300)
    time.sleep(8)
    return confirm(spec, op, new, receipt)


def confirm(spec, op, tag, receipt):
    """None when the Gateway serves TAG and passes its checks; or why not, with what was there before the change put back."""
    ok, checks = verify(spec, tag)
    receipt["checks"] = checks
    if ok:
        return None
    reason = ", ".join(f"{c['check']} ({c.get('detail', '')})" for c in checks if not c["ok"])[:500]
    if "backup" not in op:
        return "verify_failed", EXIT_RESTORED, reason
    try:
        put_back(spec, op)
        op.pop("backup")
        write_operation(op)
    except Failed as error:  # op["backup"] stays, and with it this is not at an end
        reason = f"{reason}; {error}"[:900]
    return "rolled_back", EXIT_ROLLED_BACK, reason


def main(argv=None):
    argv = sys.argv[1:] if argv is None else argv
    os.umask(0o022)
    if len(argv) != 2 or argv[0] not in ("status", "update", "rollback", "resume", "verify"):
        print(__doc__, file=sys.stderr)
        return EXIT_USAGE
    try:
        if argv[0] in ("update", "rollback", "resume"):
            signal.signal(signal.SIGHUP, signal.SIG_IGN)  # a lost connection does not cut it
            with one_at_a_time():
                return update(argv[1]) if argv[0] == "update" else {"rollback": go_back, "resume": resume}[argv[0]](load_spec(argv[1]))
        spec = load_spec(argv[1])
        if argv[0] == "status":
            print(json.dumps(status(spec)))
            return EXIT_OK
        tag = spec.get("tag") or serving(spec)["tag"]
        ok, checks = verify(spec, tag)
        print(json.dumps({"schema": SCHEMA, "tag": tag, "ok": ok, "checks": checks}))
        return EXIT_OK if ok else EXIT_RESTORED
    except Running as error:
        print(json.dumps({"schema": SCHEMA, "outcome": "in_progress", "reason": str(error)}))
        return EXIT_BUSY
    except Failed as error:
        print(json.dumps({"schema": SCHEMA, "outcome": "refused", "reason": str(error)[:500]}))
        return EXIT_USAGE


if __name__ == "__main__":
    raise SystemExit(main())
