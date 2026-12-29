#!/usr/bin/env python3
"""The Gateway of one fleet body, inside the body, as root.

  fleet_body.py status SPEC_JSON       read-only: what serves, what was cut, and why an act would be refused
  fleet_body.py install KIT_DIR        stage the release of KIT_DIR; what serves stays
  fleet_body.py serve SPEC_JSON TAG    TAG, which is staged, serves and is verified
  fleet_body.py back SPEC_JSON         the same, to the one before that worked, or out of a change that was cut
  fleet_body.py core SPEC_JSON ACT ... core_release.py of the release that serves, as the body's user
  fleet_body.py verify SPEC_JSON       read-only verification of the serving release

daimon-deploy (fleet.py) builds KIT_DIR on the pool host from a release that host built and streams it through the body's maintenance route.

One state is forbidden: a core that is later than the Gateway. This works only where every release that is installed knows that rule, by a mark
in its own data (`knows`). With one that has none, or a live file that does not name the link of 2, every act is refused, says which, and
changes nothing (`refusals`). It converts nothing.

`serve` goes to TAG from whatever there is, and asked again it goes on; it undoes nothing:

1. Zero non-terminal turns are waited for (bounded; busy: nothing changed). TAG's own checks pass on copies of the profiles. The journal is copied.
2. The unit and the profiles name the link REL_ROOT/serving (and CONV_ROOT/serving-conversation), and no release: whoever runs the machine
   writes that once. Only this link changes, then one Gateway restart, and the App.
3. Verify: the unit serves TAG's binary (sha256 = release.json), the App serves TAG-conversation, health 200, owner control reads and the checks
   of the specification; the Gateway stays up for a short watch. REL_ROOT/current names TAG, and `previous` the one before when it is earlier.

REL_ROOT/lowest is never later than a Gateway that runs or can start here: going down it goes first, and only then is it looked whether a core
here is later (core_release.py under); going up it goes last. No core past it is chosen or started (scripts/topic/releases.py): so it holds
wherever an act is cut, however many times.

If TAG does not serve, the one that worked comes back, as it is the door of the person. That is the only way back that is taken without being asked.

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
SERVING = "serving"  # REL_ROOT/serving and CONV_ROOT/serving-conversation
RULE = "scripts/topic/core-rule"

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


# ---------------------------------------------------------------- specification

def load_spec(value):
    spec = json.loads(Path(value).read_text()) if not value.lstrip().startswith("{") else json.loads(value)
    user = spec.setdefault("service_user", "agent")
    home = Path(spec.setdefault("home", pwd.getpwnam(user).pw_dir))
    spec.setdefault("config", str(home / ".config/daimon-gateway/gateway.toml"))
    spec.setdefault("search", ["/etc/systemd/system", str(home / ".config"), str(home / ".local/libexec"),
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


def ask(unit, prop):
    """`show`, whose answer is known to be one."""
    done = run(["systemctl", "show", "-p", prop, "--value", unit], timeout=20)
    if done.returncode:
        raise Failed(f"systemctl show {unit}: {done.stderr.strip()[-200:]}")
    return done.stdout.strip()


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


def is_down(spec):
    """Whether the Gateway has no process, for some seconds: that is what systemd says, and never that it did not answer."""
    for _ in range(5):
        done = run(["systemctl", "show", "-p", "MainPID", spec["gateway_unit"]], timeout=20)
        if done.returncode or done.stdout.strip() != "MainPID=0":
            return False
        time.sleep(1)
    return True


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
    staged = path.with_name(f".{path.name}.new")
    staged.unlink(missing_ok=True)
    staged.symlink_to(target)
    os.replace(staged, path)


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


def candidate_checks(spec, tag, sleep=time.sleep):
    """TAG's preflight, worker and console profile checks, on copies of the profiles that name it where they name the link."""
    checks, release, user = [], REL_ROOT / tag, pwd.getpwnam(spec["service_user"])

    def check(name, argv, profile, attempts=1):
        for attempt in range(1, attempts + 1):
            with tempfile.TemporaryDirectory(prefix="fleet-candidate-") as into:
                copy = Path(into) / Path(profile).name
                copy.write_text(Path(profile).read_text().replace(f"{REL_ROOT}/{SERVING}/", f"{REL_ROOT}/{tag}/")
                                .replace(f"{CONV_ROOT}/{SERVING}-conversation", f"{CONV_ROOT}/{tag}-conversation"))
                shutil.copymode(profile, copy)
                for path in (into, copy):
                    os.chown(path, user.pw_uid, user.pw_gid)
                result = run(as_user(spec, [*argv, copy]), timeout=120)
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
             if not target.startswith((f"{release}/", f"{REL_ROOT}/{SERVING}/"))}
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


# ---------------------------------------------------------------- the rule

def link(name):
    """The tag that REL_ROOT/NAME names, or None: `serving`, what the unit starts; `current`, the last one that worked; `previous`, the one before
    it; `lowest`, by which the cores are judged."""
    at = REL_ROOT / name
    return os.readlink(at) if at.is_symlink() else None


def name_as(name, tag):
    if tag:
        set_link(REL_ROOT / name, tag)
    else:
        (REL_ROOT / name).unlink(missing_ok=True)


def serve_link(tag):
    set_link(CONV_ROOT / f"{SERVING}-conversation", f"{tag}-conversation")
    name_as(SERVING, tag)


def tag_key(tag):
    """Tags are of one branch, in the order of their names."""
    return tuple(int(part) for part in re.findall(r"\d+", tag or ""))


def knows(release, *files):
    """Whether RELEASE has the mark that its programs keep the rule of the core, and FILES, which that needs."""
    try:
        return (release / RULE).read_text().strip() == "1" and all((release / name).read_text().strip() for name in files)
    except (OSError, ValueError):
        return False


def cores(spec):
    """Every release of the core here, whatever its name."""
    at = Path(spec.get("core_releases") or "/nonexistent")
    return sorted(p for p in at.iterdir() if p.is_dir() and not p.is_symlink() and p.name != "own" and not p.name.startswith(".")) if at.is_dir() else []


def lines(spec):
    """What whoever runs this machine writes here once, as it is to be written: each line that names the release that serves, with the link in its place."""
    unit, out = spec["gateway_unit"], []
    start = ask(unit, "ExecStart")
    tags = {tag for tag in (serving(spec)["tag"], *(m[1] for m in RELEASE_REF.finditer(start))) if tag}
    for tag in sorted(tags):
        concrete = re.compile(rf"(?<![\w.-])(?:({re.escape(str(REL_ROOT))}/){re.escape(tag)}|({re.escape(str(CONV_ROOT))}/){re.escape(tag)}(-conversation))(?![\w.-])")
        for name in live_files_matching(spec, re.compile(re.escape(tag).encode())):
            if overridden_exec(name) or any(item in name for item in spec.get("drift_ignore", [])):
                continue
            for n, line in enumerate(Path(name).read_text(errors="replace").splitlines(), 1):
                if (to := concrete.sub(lambda m: (m[1] or m[2]) + SERVING + (m[3] or ""), line)) != line:
                    out.append(f"{name}:{n}: {to}")
        out += [f"ln -sfn {REL_ROOT}/{SERVING}{target[len(f'{REL_ROOT}/{tag}'):]} {name}   # as its owner"
                for name, target in adapter_links(spec).items() if target.startswith(f"{REL_ROOT}/{tag}/")]
    if (out or not link(SERVING)) and tags:
        missing = [f"ln -s {t}{end} {root}/{SERVING}{end}" for root, end in ((REL_ROOT, ""), (CONV_ROOT, "-conversation"))
                   if not (root / f"{SERVING}{end}").is_symlink() for t in sorted(tags)[-1:]]
        out = [*missing, *out]  # first: a unit that names a link that is not there does not start
    if not out and f"{REL_ROOT}/{SERVING}/" not in start and not any(
            f"{REL_ROOT}/{SERVING}/daimon-gateway" in Path(name).read_text(errors="replace") for name in live_files_matching(spec, re.compile(SERVING.encode()))):
        out.append(f"{unit}: ExecStart={REL_ROOT}/{SERVING}/daimon-gateway ...")
    if any(re.match(r"/[^:]+\.(?:service|conf):", line) for line in out) or not out and (RELEASE_REF.search(start) or ask(unit, "NeedDaemonReload") == "yes"):
        out.append("systemctl daemon-reload")
    return out


def refusals(spec, tag=None):
    """Why nothing is done here, or []. Read only."""
    out, there, held = [], cores(spec), Path(spec.get("core_releases") or "/nonexistent") / "gateway"
    if there and not (held.is_symlink() and os.readlink(held) == str(REL_ROOT)):
        out.append(f"{held} is not a link to {REL_ROOT}: these cores were not put here by this installer: {', '.join(p.name for p in there)}")
    if there and not link("lowest"):
        out.append(f"{REL_ROOT}/lowest is not there: by which Gateway the cores here are judged is not known")
    out += [f"{at} has no readable mark that it knows the rule of the core ({RULE})" for at in there if not knows(at)]
    names = [tag, link("current"), link("lowest")]
    if there or link("current"):  # the one from before the first act here, where there is no core, is only what comes back if that act fails
        names += [link(SERVING), serving(spec)["tag"]]
    out += [f"{REL_ROOT / name} is not installed here" if not (REL_ROOT / name).is_dir() else
            f"{REL_ROOT / name} has no readable mark that it knows the rule of the core ({RULE}, holds)"
            for name in dict.fromkeys(filter(None, names)) if not knows(REL_ROOT / name, "holds", "release.json")]
    if once := lines(spec):
        out.append("the live files do not name the link of the installer. Whoever runs this machine writes this once:\n  " + "\n  ".join(once))
    return out


def refuse(spec, tag=None):
    if why := refusals(spec, tag):
        raise Failed("; ".join(why) + "; nothing changed")


@contextlib.contextmanager
def alone(spec=None):
    """One act at a time in this body; and while it goes on no core is chosen: it has the lock of `daimon-release use`."""
    with contextlib.ExitStack() as locks:
        own = [(REL_ROOT / ".serve.lock", os.O_CREAT)]
        for path, more in own + ([(cores(spec)[0].parent / "use.lock", 0)] if spec and cores(spec) else []):
            lock = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC | more, 0o600)
            locks.callback(os.close, lock)
            try:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                raise Failed(f"another change of the Gateway or of the core goes on in this body ({path} is held)") from None
        yield


def changing():
    try:
        with open(REL_ROOT / ".serve.lock") as lock:
            fcntl.flock(lock, fcntl.LOCK_SH | fcntl.LOCK_NB)
    except BlockingIOError:
        return True
    except OSError:
        pass
    return False


def core_act(spec, act, *args, archive=None):
    """core_release.py of the last Gateway that worked, as the body's user and never as root."""
    if not link("current"):
        raise Failed("no Gateway of this installer worked here yet: it goes up first")
    script = [str(a) for a in as_user(spec, ["python3", "-I", "-B", REL_ROOT / link("current") / CORE_TOOL, act, spec["core_releases"], REL_ROOT, *args])]
    with contextlib.nullcontext(archive) if archive else open(os.devnull, "rb") as stdin:
        result = subprocess.run(script, stdin=stdin, capture_output=True, text=True, timeout=1500, cwd="/")
    try:
        value = json.loads(result.stdout.strip().splitlines()[-1])
    except (ValueError, IndexError):
        value = {"error": (result.stderr or result.stdout).strip()[-500:] or f"exit {result.returncode}"}
    if result.returncode or "error" in value:
        raise Failed(f"core {act}: {value.get('error')}")
    return value


# ---------------------------------------------------------------- commands

def status(spec):
    state, core = serving(spec), Path(spec.get("core_releases") or "/nonexistent") / "current"
    return {"schema": SCHEMA, "at": now_iso(), **state, "drift": drift(spec, state["tag"]),
            "units": {u: show(u, "ActiveState") for u in [spec["gateway_unit"], *spec["watch_units"]]},
            **({"core": {"serving": core.resolve().name if core.exists() else None}} if spec.get("core_releases") else {}),
            "worked": link("current"), "back": way_back(), "cut": link(SERVING) if (link("current") or link("previous")) and len({link(n) for n in (SERVING, "current", "lowest")}) > 1 else None,
            "changing": changing(), "refuses": refusals(spec), "free_gb": free_gb(),
            "staged": sorted(p.name for p in REL_ROOT.iterdir() if TAG_RE.match(p.name) and (CONV_ROOT / f"{p.name}-conversation").is_dir())
            if REL_ROOT.is_dir() else []}


def install(kit):
    kit = Path(kit)
    spec = load_spec(str(kit / "body.json"))
    tag = spec["tag"]
    if not TAG_RE.match(tag):
        raise Failed(f"invalid tag {tag}")
    refuse(spec)
    if free_gb() < spec["min_free_gb"]:
        raise Failed(f"only {free_gb()} GB free")
    with alone():
        return {"outcome": "installed", "tag": tag, "stage": stage(kit, spec, tag)}, EXIT_OK


def way_back():
    """The tag that `back` goes to: where a change going down was cut, the one that it goes to; where one going up was, the one that worked; or
    the one before that."""
    to, worked, before = link(SERVING), link("current"), link("previous")
    if to and worked and to != worked:
        return min(to, worked, key=tag_key)
    return before if worked and before and tag_key(before) < tag_key(worked) else None


def serve(spec, tag):
    """Within `alone`: TAG serves and is verified. (what is said of it, exit code)."""
    if not TAG_RE.match(tag) or not (CONV_ROOT / f"{tag}-conversation").is_dir():
        raise Failed(f"{tag} is not installed here")
    refuse(spec, tag)
    receipt = {"tag": tag, "before": serving(spec)}
    now, worked, was = receipt["before"]["tag"], link("current"), link("lowest")
    if receipt["before"]["exe"] and not now:
        raise Failed(f"the Gateway does not run from {REL_ROOT}: {receipt['before']['exe']}")
    down = not now and is_down(spec)
    floor = min(filter(None, (tag, now, link(SERVING), was)), key=tag_key) if was else None

    def end(outcome, code, reason=None):
        receipt.update(outcome=outcome, after=serving(spec), worked=link("current"), **({"reason": reason} if reason else {}))
        return receipt, code

    def rest(minutes):
        """None at rest; or the end of this act, with nothing changed. A Gateway that is down has no turns to wait for."""
        quiet = {"nonterminal": 0} if down or now == tag else wait_quiet(spec, minutes)
        return end("deferred_busy", EXIT_BUSY, f"{quiet['nonterminal']} non-terminal turns; nothing changed") if quiet["nonterminal"] else None

    def under():  # also where a cut left `lowest` there already
        if cores(spec) and (floor != was or tag_key(tag) < max(tag_key(now), tag_key(worked))):
            core_act(spec, "under", floor)

    under()  # first with nothing written: it can take long to be at rest
    if busy := rest(spec["gate_minutes"]):
        return busy
    if now != tag:
        checks = receipt["candidate_checks"] = candidate_checks(spec, tag)
        if bad := [c for c in checks if not c["ok"]]:
            raise Failed("candidate checks failed: " + ", ".join(f"{c['check']} ({c['detail']})" for c in bad) + "; nothing changed")
        receipt["journal_copy"] = copy_journal(spec, tag)
        if busy := rest(5):  # the checks can take minutes
            return busy
    if floor != was:
        name_as("lowest", floor)
        try:
            under()  # again, now that no Topic starts one past it
        except Failed:
            name_as("lowest", was)
            raise
    if not worked and link(SERVING) != tag:
        name_as("previous", link(SERVING))  # of before the first act here
    if not (why := go(spec, tag, receipt)):
        if worked and tag_key(worked) < tag_key(tag):
            name_as("previous", worked)
        name_as("current", tag)
        before = link("previous")
        if before and tag_key(before) >= tag_key(tag):  # after `current`: a cut before it does not forget the way back
            name_as("previous", None)
        name_as("lowest", tag)
        return end("serving", EXIT_OK)
    back = worked or link("previous")
    if back in (None, tag):
        return end("down", EXIT_DOWN, why)
    # The door of the person: the one that worked comes back. No core here is past `lowest`, which is not later than it.
    if again := go(spec, back, receipt):
        return end("down", EXIT_DOWN, f"{why}; and {back}, which came back: {again}"[:900])
    if worked:
        name_as("lowest", worked)
    return end("restored", EXIT_ROLLED_BACK, why)


def go(spec, tag, receipt):
    """The link goes to TAG and its Gateway serves: None, or why it does not."""
    try:
        serve_link(tag)
        unit = spec["gateway_unit"]
        if serving(spec)["tag"] != tag or ask(unit, "Job") not in ("", "0"):  # one that never went on is as it was
            run(["systemctl", "reset-failed", unit])
            restarted = run(["systemctl", "restart", unit], timeout=300)
            time.sleep(8)
            if restarted.returncode:
                return f"systemctl restart: {restarted.stderr.strip()[-300:]}"
        ok, receipt["checks"] = verify(spec, tag)
    except (Failed, OSError, subprocess.SubprocessError) as error:
        return str(error)[:500]
    return None if ok else ", ".join(f"{c['check']} ({c.get('detail', '')})" for c in receipt["checks"] if not c["ok"])[:500]


def core(spec, act, args):
    """What is asked of the core in this body."""
    if not spec.get("core_releases"):
        raise Failed("this body has no core_releases in its entry")
    if act not in ("install", "use", "status"):
        raise Failed(f"the core has no {act} here")
    if act == "status":
        return {"outcome": "done", **core_act(spec, act)}, EXIT_OK
    refuse(spec)
    with alone():
        if not (lowest := link("lowest")):
            raise Failed("no Gateway of this installer worked here yet, or the act of the first one was cut: `gateway deploy` first")
        if past := [t for t in (serving(spec)["tag"], link(SERVING)) if t and tag_key(t) < tag_key(lowest)]:
            raise Failed(f"{past[0]} serves or would start, and the cores are judged by {lowest}: `gateway deploy` first")
        if act == "install":
            name, digest, package = args
            with open(package, "rb") as archive:
                value = core_act(spec, act, name, digest, archive=archive)
            Path(package).unlink()
        else:
            value = core_act(spec, act, *args)
    return {"outcome": "done", **value}, EXIT_OK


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
            case ["serve", spec, *tag] | ["back", spec, *tag] if len(tag) == (argv[0] == "serve"):
                spec = load_spec(spec)
                refuse(spec, *tag)  # before there is a lock: where it is refused nothing is made
                with alone(spec):
                    if not (to := tag[0] if tag else way_back()):
                        raise Failed("no earlier release that worked is known here")
                    said, code = serve(spec, to)
            case ["core", spec, act, *args]:
                said, code = core(load_spec(spec), act, args)
            case _:
                print(__doc__, file=sys.stderr)
                return EXIT_USAGE
    except (Failed, OSError, ValueError, KeyError, subprocess.SubprocessError) as error:
        said, code = {"outcome": "refused", "reason": str(error)[:4000]}, EXIT_USAGE
    print(json.dumps({"schema": SCHEMA, "body": json.loads(argv[1]).get("name") if argv[1:2] and argv[1].lstrip().startswith("{") else None, "at": now_iso(), **said}))
    return code


if __name__ == "__main__":
    raise SystemExit(main())
