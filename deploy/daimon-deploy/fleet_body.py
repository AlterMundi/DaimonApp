#!/usr/bin/env python3
"""The Gateway of one fleet body, inside the body, as root.

  fleet_body.py status SPEC_JSON       read-only: serving tags, units, disk
  fleet_body.py install KIT_DIR        stage the release of KIT_DIR; what serves stays
  fleet_body.py serve SPEC_JSON TAG    TAG, which is staged, serves and is verified
  fleet_body.py back SPEC_JSON         the same, to the last one that worked
  fleet_body.py core SPEC_JSON ACT ... core_release.py of a staged release, as the body's user
  fleet_body.py verify SPEC_JSON       read-only verification of the serving release

daimon-deploy (fleet.py) builds KIT_DIR on the pool host from the release that host built (rel.tgz, conv.tgz and their manifests)
and streams it through the body's maintenance route.

`serve` goes to TAG from whatever there is, and asked again it goes on; it undoes nothing:

1. REL_ROOT/next names TAG. No core that TAG does not carry can be chosen from here on, and while a Topic still has one the act is
   refused (core_release.py under): a new core with an earlier Gateway is the one state that never is.
2. Zero non-terminal turns are waited for (bounded; busy: nothing changed). The journal is copied beside the others. TAG's own checks
   pass on copies of the profiles that name it.
3. In every live file that names another release of this change, that name and nothing else is changed to TAG, on what the file has at that
   moment; so are the console adapter links. Then one Gateway restart, and the App.
4. Verify: the unit serves TAG's binary (sha256 = release.json), the App serves TAG-conversation, health 200, owner control reads and
   the checks of the specification; the Gateway stays up for a short watch. REL_ROOT/current names TAG, and `previous` the one before
   when that is an earlier one.

If TAG does not serve, the one that worked comes back by step 3, as it is the door of the person. That is the only way back that is taken
without being asked.

Never sends input, replays work, pauses goals or triggers a global Stop. Standard library only.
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
import tempfile
import time
import tomllib
import urllib.request
from pathlib import Path

SCHEMA = "daimon-deploy.fleet-body/v1"
REL_ROOT = Path("/opt/daimon-gateway/releases")
CONV_ROOT = Path("/var/lib/daimon-app")
TAG_RE = re.compile(r"^gateway-\d{4}\.\d{2}\.\d{2}\.\d+$")
TERMINAL = {"completed", "failed", "cancelled", "canceled", "interrupted", "aborted", "superseded", "rejected",
            "expired", "abandoned", "not_submitted", "refused"}
EXIT_OK, EXIT_RESTORED, EXIT_USAGE = 0, 1, 2
EXIT_ROLLED_BACK, EXIT_DOWN, EXIT_BUSY = 71, 72, 75
MAX_SCAN_BYTES = 4 << 20
CORE_TOOL = "deploy/daimon-deploy/core_release.py"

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


def set_link(path, target, staged=".adapter.fleet"):
    path = Path(path)
    owner = path.lstat() if path.is_symlink() else None
    staged = path.with_name(f"{staged}.{os.getpid()}")
    staged.unlink(missing_ok=True)
    staged.symlink_to(target)
    if owner:
        os.lchown(staged, owner.st_uid, owner.st_gid)
    os.replace(staged, path)


def renamed(name, olds, new, into=None):
    """The file NAME with NEW where it names one of the tags OLDS, whole in one act and with its owner and mode; what somebody writes meanwhile is
    read again. INTO: a copy with that name in this folder, and NAME stays."""
    path = Path(name)
    for _ in range(20):
        before, data = path.stat(), path.read_bytes()
        text = data
        for old in olds:
            text = re.sub(tag_pattern(old).pattern.encode(), new.encode(), text)
        if text == data and not into:
            return path
        handle, part = tempfile.mkstemp(prefix=".fleet.candidate-", dir=into or path.parent)
        try:
            with open(handle, "wb") as out:
                out.write(text)
                out.flush()
                os.fsync(out.fileno())
            shutil.copystat(path, part)
            os.chown(part, before.st_uid, before.st_gid)
            now = path.stat()
            if into or (now.st_ino, now.st_mtime_ns, now.st_size) == (before.st_ino, before.st_mtime_ns, before.st_size):
                os.replace(part, to := Path(into) / path.name if into else path)
                return to
        finally:
            Path(part).unlink(missing_ok=True)
    raise Failed(f"{name} is written all the time")


def point(spec, olds, new):
    """Every live file and adapter link of this body that names one of OLDS names NEW. How many it changed."""
    files = sorted({f for old in olds for f in live_files(spec, old)})
    for name in files:
        renamed(name, olds, new)
    links = [link for link, target in adapter_links(spec).items() if any(tag_pattern(old).search(target) for old in olds)]
    for link in links:
        set_link(link, str(REL_ROOT / new / "adapters/claude"))
    if bad := [code for code in daemon_reload(spec) if code]:
        raise Failed(f"systemctl daemon-reload ended with {bad}")
    return len(files) + len(links)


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


def tag_key(tag):
    return tuple(int(part) for part in re.findall(r"\d+", tag or ""))


def core_act(spec, act, *args, archive=None):
    """core_release.py of the newest release staged here, as the body's user and never as root: an earlier one can be from before a rule of now."""
    staged = sorted((p for p in REL_ROOT.iterdir() if TAG_RE.match(p.name) and (p / CORE_TOOL).is_file()), key=lambda p: tag_key(p.name))
    if not staged:
        raise Failed("no release here has the tool of the core: the Gateway goes up first")
    script = [str(a) for a in as_user(spec, ["python3", "-I", "-B", staged[-1] / CORE_TOOL, act, spec["core_releases"], REL_ROOT, *args])]
    with contextlib.nullcontext(archive) if archive else open(os.devnull, "rb") as stdin:
        result = subprocess.run(script, stdin=stdin, capture_output=True, text=True, timeout=1500, cwd="/")
    try:
        value = json.loads(result.stdout.strip().splitlines()[-1])
    except (ValueError, IndexError):
        value = {"error": (result.stderr or result.stdout).strip()[-500:] or f"exit {result.returncode}"}
    if result.returncode or "error" in value:
        raise Failed(f"core {act}: {value.get('error')}")
    return value


# ---------------------------------------------------------------- the releases that worked

def link(name):
    """The tag that REL_ROOT/NAME names, or None: `current`, the last one that worked; `previous`, the one before it; `next`, the one that a
    change goes to until it is at its end."""
    at = REL_ROOT / name
    return os.readlink(at) if at.is_symlink() else None


def name_as(name, tag):
    if tag:
        set_link(REL_ROOT / name, tag, f".{name}.new")
    else:
        (REL_ROOT / name).unlink(missing_ok=True)


@contextlib.contextmanager
def one_at_a_time():
    with open(REL_ROOT / ".serve.lock", "a") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            raise Failed("another change of the Gateway goes on in this body") from None
        yield


def changing():
    """Whether a change goes on now. `next` with none that goes on is of one that was cut."""
    try:
        with open(REL_ROOT / ".serve.lock") as lock:
            fcntl.flock(lock, fcntl.LOCK_SH | fcntl.LOCK_NB)
    except BlockingIOError:
        return True
    except OSError:
        pass
    return False


def free_gb(path="/"):
    usage = shutil.disk_usage(path)
    return round(usage.free / 2**30, 1)


def copy_journal(spec, tag):
    """A copy of the journal for a person: the release that is coming writes in it from its start. Nothing here puts it back."""
    stamp = _dt.datetime.now(_dt.timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    root = Path(spec["backups"]) / f"pre-{tag}-{stamp}"
    owner = pwd.getpwnam(spec["service_user"])
    for directory in (root.parent, root):
        directory.mkdir(mode=0o700, exist_ok=True)
        os.chown(directory, owner.pw_uid, owner.pw_gid)
    journal = root / "journal.sqlite3"
    result = run(as_user(spec, ["python3", "-I", "-c", BACKUP_CODE, spec["journal_db"], journal]), timeout=300)
    if result.returncode or not result.stdout.strip().endswith("ok"):
        raise Failed(f"journal copy: {(result.stdout + result.stderr).strip()[-300:]}")
    return str(journal)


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


def candidate_checks(spec, olds, tag, sleep=time.sleep):
    """TAG's preflight, worker and console profile checks, on copies of the profiles that name it: the live ones are not touched."""
    checks, release = [], REL_ROOT / tag

    @contextlib.contextmanager
    def copy(name):
        path = Path(name)
        into = Path(tempfile.mkdtemp(prefix=".fleet.candidate-", dir=path.parent))
        try:
            os.chown(into, path.stat().st_uid, path.stat().st_gid)
            yield renamed(path, olds, tag, into)
        finally:
            shutil.rmtree(into, ignore_errors=True)

    def check(name, argv, profile, attempts=1):
        for attempt in range(1, attempts + 1):
            with copy(profile) as candidate:
                result = run(as_user(spec, [*argv, candidate]), timeout=120)
            if not result.returncode:
                break
            if attempt < attempts:
                sleep(10)
        checks.append({"check": name, "ok": result.returncode == 0, "attempts": attempt,
                       "detail": (result.stderr or result.stdout).strip()[-300:]})

    check("preflight", [release / "daimon-gateway", "--preflight"], spec["config"])
    worker = release / "adapters/claude/gateway-worker.mjs"
    if spec.get("node") and Path(spec["owner_profile"]).exists() and worker.exists():
        check("worker_profile", [spec["node"], worker, "--check-profile"], spec["owner_profile"])
    for console in spec["consoles"]:
        # It verifies the console's subscription live; one failed verification (Eko default-46, 2026-12-16) is retried
        # once before it fails the whole update. A real profile fault fails twice.
        check(f"console {console}", ["python3", release / "adapters/claude/console-worker.py", "--check-profile"],
              Path(spec["console_profiles"]) / console, 2)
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

def status(spec):
    state = serving(spec)
    return {"schema": SCHEMA, "at": now_iso(), **state, "drift": drift(spec, state["tag"]),
            "units": {u: show(u, "ActiveState") for u in [spec["gateway_unit"], *spec["watch_units"]]},
            **({"core": {"serving": core_serving(spec)}} if spec.get("core_releases") else {}),
            "worked": link("current"), "previous": link("previous"), "next": link("next"), "back": way_back(), "changing": changing(),
            "free_gb": free_gb(), "staged": sorted(p.name for p in REL_ROOT.iterdir() if TAG_RE.match(p.name) and (CONV_ROOT / f"{p.name}-conversation").is_dir())
            if REL_ROOT.is_dir() else []}


def install(kit):
    kit = Path(kit)
    spec = load_spec(str(kit / "body.json"))
    tag = spec["tag"]
    if not TAG_RE.match(tag):
        raise Failed(f"invalid tag {tag}")
    if free_gb() < spec["min_free_gb"]:
        raise Failed(f"only {free_gb()} GB free")
    with one_at_a_time():
        return {"outcome": "installed", "tag": tag, "stage": stage(kit, spec, tag)}, EXIT_OK


def way_back():
    """The tag that `back` goes to: where a change going down was cut, the one that it goes to; where one going up was, the one that worked; or
    the one before that."""
    going, worked = link("next"), link("current")
    if going and worked and going != worked:
        return min(going, worked, key=tag_key)
    return link("previous") or (going and worked)


def serve(spec, tag):
    """TAG serves and is verified. (what is said of it, exit code)."""
    receipt = {"tag": tag, "before": serving(spec)}
    now, going = receipt["before"]["tag"], link("next")
    if not TAG_RE.match(tag) or (gone := [str(p) for p in (REL_ROOT / tag, CONV_ROOT / f"{tag}-conversation") if not p.is_dir()]):
        raise Failed(f"{tag} is not installed here" + (f": there is no {', '.join(gone)}" if TAG_RE.match(tag) else ""))
    if not link("current"):  # of a tool from before these links: what serves is what works
        if not now:
            raise Failed(f"the Gateway does not run from {REL_ROOT}: {receipt['before']['exe']}")
        name_as("current", now)
    worked = link("current")
    olds = {worked, now, going} - {tag, None}

    def end(outcome, code, reason=None):
        receipt.update(outcome=outcome, after=serving(spec), worked=link("current"), **({"reason": reason} if reason else {}))
        return receipt, code

    def rest(minutes):
        """None at rest; or the end of this act, with nothing changed. A Gateway that is down has no turns to wait for."""
        quiet = wait_quiet(spec, minutes) if now else {"nonterminal": 0}
        if quiet["nonterminal"]:
            name_as("next", going)
            return end("deferred_busy", EXIT_BUSY, f"{quiet['nonterminal']} non-terminal turns; nothing changed")
        return None

    # A core is chosen while both links carry it (daimon-release use). One below them that serves, of a change that was cut, stays named.
    below = now or going
    name_as("next", below if below and below != worked and tag_key(below) < tag_key(tag) else tag)
    try:
        under(spec, tag)
        if now != tag or any(live_files(spec, old) for old in olds):
            if busy := rest(spec["gate_minutes"]):
                return busy
            checks = receipt["candidate_checks"] = candidate_checks(spec, olds, tag)
            if bad := [c for c in checks if not c["ok"]]:
                raise Failed("candidate checks failed: " + ", ".join(f"{c['check']} ({c['detail']})" for c in bad))
            receipt["journal_copy"] = copy_journal(spec, tag)
            if busy := rest(5):  # the checks can take minutes
                return busy
    except (Failed, OSError, subprocess.SubprocessError) as error:
        name_as("next", going)
        return end("refused", EXIT_USAGE, f"{error}; nothing changed"[:900])
    why = go(spec, olds, tag, receipt)
    if not why:
        if tag != worked:
            name_as("previous", worked if tag_key(worked) < tag_key(tag) else None)
        name_as("current", tag)
        name_as("next", None)
        return end("serving", EXIT_OK)
    if worked == tag:
        return end("down", EXIT_DOWN, why)
    # The door of the person: the one that worked comes back. It carries every core here: none was chosen past `current`, which it still is.
    if again := go(spec, olds | {tag} - {worked}, worked, receipt):
        return end("down", EXIT_DOWN, f"{why}; and {worked}, which came back: {again}"[:900])
    name_as("next", None)
    return end("restored", EXIT_ROLLED_BACK, why)


def under(spec, tag):
    """Refused while there is a core here that TAG does not carry. In a body that takes no core yet there is nothing to ask."""
    if spec.get("core_releases") and Path(spec["core_releases"]).is_dir():
        core_act(spec, "under", tag)


def go(spec, olds, tag, receipt):
    """The live files name TAG and its Gateway serves: None, or why it does not."""
    try:
        changed = point(spec, olds, tag)
        # One that comes back without having been left goes on as it is: its files are what they were.
        if serving(spec)["tag"] != tag or (changed if tag == receipt["tag"] else receipt.get("restarted")):
            receipt["restarted"] = True
            run(["systemctl", "reset-failed", spec["gateway_unit"]])
            restarted = run(["systemctl", "restart", spec["gateway_unit"]], timeout=300)
            time.sleep(8)
            if restarted.returncode:
                return f"systemctl restart: {restarted.stderr.strip()[-300:]}"
        ok, receipt["checks"] = verify(spec, tag)
    except (Failed, OSError, subprocess.SubprocessError) as error:
        return str(error)[:500]
    return None if ok else ", ".join(f"{c['check']} ({c.get('detail', '')})" for c in receipt["checks"] if not c["ok"])[:500]


def core(spec, act, args):
    """What is asked of the core in this body. The Gateway that serves has to be the one that worked: the rule of the core reads its link."""
    if not spec.get("core_releases"):
        raise Failed("this body has no core_releases in its entry")
    if act not in ("install", "ready", "use", "status"):
        raise Failed(f"the core has no {act} here")
    if act in ("ready", "use") and serving(spec)["tag"] != link("current"):
        raise Failed(f"the Gateway serves {serving(spec)['tag']}, and the last one that worked is {link('current') or 'not known'}: `gateway deploy` first")
    if act == "install":
        name, digest, package = args
        with open(package, "rb") as archive:
            value = core_act(spec, act, name, digest, archive=archive)
        Path(package).unlink()
    else:
        value = core_act(spec, act, *args)
    return {"outcome": "done", **value, "gateway": serving(spec)["tag"], "core": core_serving(spec)}, EXIT_OK


def main(argv=None):
    argv = sys.argv[1:] if argv is None else argv
    os.umask(0o022)
    signal.signal(signal.SIGHUP, signal.SIG_IGN)  # a lost connection does not cut it
    try:
        match argv:
            case ["status", spec]:
                print(json.dumps(status(load_spec(spec))))
                return EXIT_OK
            case ["verify", spec]:
                spec = load_spec(spec)
                tag = spec.get("tag") or serving(spec)["tag"]
                ok, checks = verify(spec, tag)
                said, code = {"tag": tag, "ok": ok, "checks": checks}, EXIT_OK if ok else EXIT_RESTORED
            case ["install", kit]:
                said, code = install(kit)
            case ["serve", spec, tag]:
                with one_at_a_time():
                    said, code = serve(load_spec(spec), tag)
            case ["back", spec]:
                with one_at_a_time():
                    if not (tag := way_back()):
                        raise Failed("no earlier release that worked is known here")
                    said, code = serve(load_spec(spec), tag)
            case ["core", spec, act, *args]:
                said, code = core(load_spec(spec), act, args)
            case _:
                print(__doc__, file=sys.stderr)
                return EXIT_USAGE
    except (Failed, OSError, subprocess.SubprocessError) as error:
        said, code = {"outcome": "refused", "reason": str(error)[:900]}, EXIT_USAGE
    print(json.dumps({"schema": SCHEMA, "at": now_iso(), **said}))
    return code


if __name__ == "__main__":
    raise SystemExit(main())
