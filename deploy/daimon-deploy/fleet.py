"""The other bodies, for daimon-deploy: a release of the Gateway that this host built and a package of the core go to
one body through that body's own maintenance route, where fleet_body.py does what is asked; and an alert while a body is behind.

Host configuration ([fleet] in daimon-deploy.toml, never in the repository):

    [fleet]
    state_dir = "~/.local/state/daimon-deploy/fleet"
    alerts = "~/.config/compaii-telegram/goal-recovery-alerts.json"   # existing producer binding
    behind_grace_minutes = 30
    route_timeout_seconds = 5400

    [[fleet.bodies]]
    name = "oliva"
    command = ["sudo", "-n", "incus", "exec", "dm-oliva", "--"]   # run as root in the body
    # ssh = ["-o", "BatchMode=yes", ..., "root@host"]            # optional: through ssh first
    gateway_unit = "daimon-onboarding-telegram"
    core_releases = "/home/agent/releases/daimon-core"            # optional: this body takes the core too
    # hold = "reason"                                             # its Gateway is not changed without --force
    ...                                                           # see fleet_body.py load_spec

One act is for one body that is named: `gateway deploy|rollback --body NAME`, `core install|ready|use|status --body NAME`. What it
did is what the body has, and nothing of it is kept here: a lost answer is known by reading the body again. `fleet check` (the
timer) reads every body and publishes or resolves its alert; it changes no body.
"""
from __future__ import annotations

import calendar
import contextlib
import fcntl
import hashlib
import io
import json
import os
import shlex
import subprocess
import sys
import tarfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
BODY_SCRIPT = HERE / "fleet_body.py"
PACKAGE_TREES = ("adapters", "dashboard", "deploy", "scripts")
CONVERSATION_TREES = ("dashboard", "scripts")
FAILED = {"cut", "down"}  # with no time of grace
REMOTE = "/root/fleet-{}"


def _now():
    return int(time.time())


def _read_json(path, default=None):
    try:
        return json.loads(Path(path).read_text())
    except (OSError, ValueError):
        return default


def _write_json(path, value):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.with_name(path.name + ".tmp")
    temporary.write_text(json.dumps(value, indent=1, sort_keys=True) + "\n")
    temporary.chmod(0o600)
    os.replace(temporary, path)


# ---------------------------------------------------------------- routes

def route_argv(body, argv):
    """argv run as root inside BODY: its configured command prefix, through ssh when given."""
    inner = [*body.get("command", []), *map(str, argv)]
    if body.get("ssh"):
        return ["ssh", *body["ssh"], shlex.join(inner)]
    return inner


def body_spec(body, tag=None):
    return {**{k: v for k, v in body.items() if k not in ("command", "ssh", "hold", "automatic")}, **({"tag": tag} if tag else {})}


class Route:
    """Runs commands in a body. Injected in tests."""

    def __init__(self, timeout=5400):
        self.timeout = timeout

    def __call__(self, body, argv, stdin=None, timeout=None):
        timeout = timeout or self.timeout
        try:
            result = subprocess.run(route_argv(body, argv), input=stdin, capture_output=True, timeout=timeout)
        except subprocess.TimeoutExpired:
            return 255, "", f"no answer in {timeout} s"
        return result.returncode, result.stdout.decode(errors="replace"), result.stderr.decode(errors="replace")


# ---------------------------------------------------------------- packages

def _tar_tree(root, names, manifest_lines):
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w:gz", format=tarfile.PAX_FORMAT) as archive:
        def add(path, arcname):
            info = archive.gettarinfo(str(path), arcname)
            info.uid = info.gid = 0
            info.uname = info.gname = "root"
            info.mtime = int(path.lstat().st_mtime)
            if info.isreg():
                info.mode = 0o755 if os.access(path, os.X_OK) else 0o644
                with open(path, "rb") as stream:
                    archive.addfile(info, stream)
                digest = hashlib.sha256(path.read_bytes()).hexdigest()
                manifest_lines.append(f"{digest}  ./{arcname}")
            else:
                info.mode = 0o755 if info.isdir() else info.mode
                archive.addfile(info)

        for name in names:
            top = root / name
            if not top.exists() and not top.is_symlink():
                continue
            if top.is_dir() and not top.is_symlink():
                for path in sorted(top.rglob("*")):
                    if "__pycache__" in path.parts or path.suffix == ".pyc" \
                            or ".before" in path.name or ".candidate" in path.name:
                        continue
                    add(path, str(path.relative_to(root)))
            else:
                add(top, name)
    return buffer.getvalue()


def package(release, out_dir):
    """rel.tgz + conv.tgz of RELEASE (public trees, binary, release.json without
    host evidence) with sha256 manifests; never the host's profiles or receipts."""
    release, out_dir = Path(release), Path(out_dir)
    done = out_dir / "package.json"
    holds = (release / "holds").exists()  # a release from before it had that file gets it later
    if (meta := _read_json(done)) and (meta.get("release"), meta.get("holds")) == (str(release), holds):
        return meta
    out_dir.mkdir(parents=True, exist_ok=True)
    staging = out_dir / "meta"
    staging.mkdir(exist_ok=True)
    info = _read_json(release / "release.json", {})
    info.pop("outside_release_copies", None)
    (staging / "release.json").write_text(json.dumps(info, indent=1, sort_keys=True) + "\n")
    for name in ("source-head", "holds"):
        if (release / name).exists():
            (staging / name).write_text((release / name).read_text())
    rel_lines, conv_lines = [], []
    rel = _tar_tree(release, [*PACKAGE_TREES, "daimon-gateway", "teledaimon"], rel_lines)
    conv = _tar_tree(release, CONVERSATION_TREES, conv_lines)
    # release.json/source-head come from the sanitized copies
    rel = _append(rel, staging, rel_lines)
    conv = _append(conv, staging, conv_lines)
    for name, data in (("rel.tgz", rel), ("conv.tgz", conv)):
        (out_dir / name).write_bytes(data)
    (out_dir / "rel.manifest").write_text("\n".join(sorted(rel_lines)) + "\n")
    (out_dir / "conv.manifest").write_text("\n".join(sorted(conv_lines)) + "\n")
    meta = {"release": str(release), "holds": holds, "tag": info.get("tag"), "commit": info.get("commit"),
            "sha256": info.get("sha256"), "files": {"rel": len(rel_lines), "conv": len(conv_lines)},
            "digests": {n: hashlib.sha256((out_dir / n).read_bytes()).hexdigest() for n in ("rel.tgz", "conv.tgz")}}
    _write_json(done, meta)
    return meta


def _append(data, staging, lines):
    """Re-pack DATA with the sanitized release.json and source-head added."""
    source = tarfile.open(fileobj=io.BytesIO(data), mode="r:gz")
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w:gz", format=tarfile.PAX_FORMAT) as out:
        for member in source.getmembers():
            out.addfile(member, source.extractfile(member) if member.isreg() else None)
        for path in sorted(staging.iterdir()):
            name = path.name
            info = tarfile.TarInfo(name)
            body = path.read_bytes()
            info.size, info.mode, info.mtime = len(body), 0o644, int(path.stat().st_mtime)
            info.uname = info.gname = "root"
            out.addfile(info, io.BytesIO(body))
            lines.append(f"{hashlib.sha256(body).hexdigest()}  ./{name}")
    return buffer.getvalue()


def kit_tar(package_dir, body, tag):
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w") as archive:
        for name in ("rel.tgz", "conv.tgz", "rel.manifest", "conv.manifest"):
            archive.add(str(Path(package_dir) / name), name)
        spec = json.dumps(body_spec(body, tag), indent=1).encode()
        info = tarfile.TarInfo("body.json")
        info.size, info.mode = len(spec), 0o600
        archive.addfile(info, io.BytesIO(spec))
    return buffer.getvalue()


# ---------------------------------------------------------------- the fleet

class Fleet:
    def __init__(self, cfg, releases, route=None, publish=None, history=None, clock=_now, holds=None):
        self.cfg = cfg
        self.bodies = cfg.get("bodies", [])
        names = [b.get("name") for b in self.bodies]
        if len(set(names)) != len(names) or not all(names):
            raise ValueError("fleet bodies need unique names")
        self.releases = Path(releases)
        self.state_dir = Path(cfg.get("state_dir", "~/.local/state/daimon-deploy/fleet")).expanduser()
        self.route = route or Route(int(cfg.get("route_timeout_seconds", 5400)))
        self.publish = publish
        self.history = history or (lambda entry: None)
        self.clock = clock
        self.holds = holds or (lambda tag: None)  # what a release of the Gateway carries (daimon_deploy.py), or None

    # -- target
    def target(self, tag="current"):
        """The release TAG of this host, or the one that serves here, with the time when it last began to serve and its canary."""
        current = (self.releases / tag).resolve()
        meta = _read_json(current / "release.json", {}) or {}
        tag = meta.get("tag")
        served = None
        try:
            for line in (self.releases / "history.jsonl").read_text().splitlines():
                entry = json.loads(line)
                if entry.get("component", "gateway") == "gateway" and entry.get("tag") == tag \
                        and entry.get("outcome") == "serving":
                    served = entry
        except (OSError, ValueError):
            pass
        return {"tag": tag, "release": str(current), "commit": meta.get("commit"),
                "canary": (served or {}).get("canary"), "serving_at": (served or {}).get("at")}

    def state(self):
        return _read_json(self.state_dir / "state.json", {"bodies": {}, "incidents": {}})

    def save(self, state):
        _write_json(self.state_dir / "state.json", state)

    # -- reads
    def observe(self, body):
        code, out, err = self.route(body, ["python3", "-I", "-", "status", json.dumps(body_spec(body))],
                                    stdin=BODY_SCRIPT.read_bytes(), timeout=120)
        try:
            value = json.loads(out.strip().splitlines()[-1])
        except (ValueError, IndexError):
            return {"reachable": False, "error": (err or out).strip()[-300:] or f"exit {code}"}
        return {"reachable": code == 0 and "tag" in value, **value}

    def status(self):
        target = self.target()
        out = {"target": target, "bodies": {}}
        for body in self.bodies:
            seen = self.observe(body)
            keys = ("core", "worked", "previous", "next", "could_start", "changing", "error")
            out["bodies"][body["name"]] = {"serving": seen.get("tag"), "app": seen.get("app_tag"), "drift": seen.get("drift") or {},
                                           "reachable": seen["reachable"], "state": self.how(body, seen, target)[0],
                                           **{k: seen[k] for k in keys if k in seen}}
        return out

    def how(self, body, seen, target):
        """(what a body is in, why): current, behind, changing, cut, down or unreachable."""
        core = (seen.get("core") or {}).get("serving")
        if not seen["reachable"]:
            return "unreachable", seen.get("error")
        if seen.get("changing"):
            return "changing", f"it goes to {seen.get('next')}"
        if not seen.get("tag"):
            return "down", "no Gateway of a release runs"
        if seen.get("next"):
            return "cut", f"a change to {seen['next']} did not get to its end: the same act again goes on with it"
        if seen["tag"] != target["tag"]:
            return "behind", "hold: " + str(body["hold"]) if body.get("hold") else None
        if body.get("core_releases") and core != f"core-{(target['commit'] or '')[:8]}":
            return "behind", f"its core is {core or 'none'}"
        return "current", None

    def check(self):
        """Every body read, and the alerts. No body is asked for anything."""
        target = self.target()
        result = {"target": target, "bodies": {}}
        if not target["tag"]:
            return {**result, "error": "this host serves no release"}
        for body in self.bodies:
            seen = self.observe(body)
            outcome, why = self.how(body, seen, target)
            result["bodies"][body["name"]] = {"serving": seen.get("tag"), "reachable": seen["reachable"], "outcome": outcome,
                                              **({"core": seen["core"].get("serving")} if seen.get("core") else {}),
                                              **({"reason": why} if why else {}),
                                              **({"drift": seen["drift"]} if any((seen.get("drift") or {}).values()) else {})}
        result["alerts"] = self.alerts(target, result["bodies"])
        return result

    # -- one act in one body
    def named(self, name):
        found = [b for b in self.bodies if b["name"] == name]
        if not found:
            raise ValueError(f"no fleet body {name}: there are {', '.join(b['name'] for b in self.bodies)}")
        return found[0]

    def send(self, body, folder, data, unpack=False):
        """DATA in a folder of root in the body. The path there."""
        remote = REMOTE.format(folder)
        steps = [(["mkdir", "-p", "-m", "700", remote], None), (["dd", f"of={remote}/sent", "status=none"], data)]
        if unpack:
            steps += [(["tar", "-xf", f"{remote}/sent", "-C", remote], None), (["rm", "-f", f"{remote}/sent"], None)]
        for argv, sent in steps:
            code, out, err = self.route(body, argv, stdin=sent, timeout=600)
            if code:
                raise ValueError(f"{body['name']} does not take what is sent: {argv[0]}: {(err or '').strip()[-300:]}")
        return remote if unpack else f"{remote}/sent"

    def ask(self, body, *act):
        """(what the body says that it did, exit code) of one act of fleet_body.py, which is of this release of the tool. With no answer, what the
        body has now is what is known."""
        code, out, err = self.route(body, ["python3", "-I", "-", *act], stdin=BODY_SCRIPT.read_bytes())
        try:
            return json.loads(out.strip().splitlines()[-1]), code
        except (ValueError, IndexError):
            return {"outcome": "unknown", "reason": f"exit {code}: {(err or out).strip()[-400:]}", "now": self.observe(body)}, code or 1

    def tell_what_it_carries(self, body, seen, *tags):
        """Of each release that counts in BODY for the rule of the core and is from before it had the file `holds`: that file."""
        for tag in {*tags, *(seen.get("could_start") or []), *(seen.get(k) for k in ("tag", "worked", "previous", "next", "back"))} & set(seen.get("unheld") or []):
            if text := self.holds(tag):
                said, code = self.ask(body, "holds", tag, self.send(body, f"holds-{tag}", text.encode()))
                if code:
                    raise ValueError(f"{body['name']} was not told what {tag} carries: {said.get('reason')}")

    def gateway(self, name, act, tag=None, dry_run=False, force=False):
        """`deploy` of TAG, which this host built and served well, or `rollback`, in the body NAME. (what it says, exit code)."""
        body = self.named(name)
        if body.get("hold") and not force:
            raise ValueError(f"{name} has a hold: {body['hold']}. --force is for whoever knows of it")
        built = self.target(tag) if act == "deploy" else None
        if built and built["tag"] != tag:
            raise ValueError(f"{tag} is not built here")
        if built and self.cfg.get("require_canary", True) and built["canary"] != "verified" and not force:
            raise ValueError(f"the canary of {tag} on this host is {built['canary']}, not verified")
        seen = self.observe(body)
        if not seen["reachable"]:
            raise ValueError(f"{name} does not answer: {seen.get('error')}")
        if dry_run:
            to = tag or seen.get("back")
            return {"dry_run": True, "body": name, "from": seen.get("tag"), "to": to, "core": seen.get("core"),
                    "asked_in_the_body_then": "its rest, the checks of the release, and that it carries every core there"}, 0
        self.tell_what_it_carries(body, seen, tag)
        if act == "deploy" and tag not in seen.get("staged", []):
            with fleet_lock(self.state_dir / "packages", wait=True):
                package(built["release"], self.state_dir / "packages" / tag)
            kit = self.send(body, tag, kit_tar(self.state_dir / "packages" / tag, body, tag), unpack=True)
            said, code = self.ask(body, "install", kit)
            if code:
                return {"body": name, **said}, code
            self.route(body, ["rm", "-rf", kit], timeout=120)
        spec = json.dumps(body_spec(body))
        said, code = self.ask(body, *(("serve", spec, tag) if act == "deploy" else ("back", spec)))
        stamp = time.strftime("%Y%m%dT%H%M%SZ", time.gmtime(self.clock()))
        _write_json(self.state_dir / "receipts" / name / f"{stamp}-gateway-{act}.json", said)
        self.history({"component": "fleet", "body": name, "tag": said.get("tag") or tag, "act": f"gateway {act}", "outcome": said.get("outcome"),
                      "reason": said.get("reason")})
        return {"body": name, **said}, code

    def core(self, name, act, *args, package=None):
        """An act of core_release.py in the body NAME. PACKAGE goes with `install`. (what it says, exit code)."""
        body = self.named(name)
        if act in ("ready", "use"):
            self.tell_what_it_carries(body, self.observe(body))
        if package:
            args = (*args, self.send(body, args[0], Path(package).read_bytes()))
        said, code = self.ask(body, "core", json.dumps(body_spec(body)), act, *args)
        if act in ("install", "use"):
            self.history({"component": "fleet", "body": name, "core": args[0], "act": f"core {act}", "outcome": said.get("outcome"),
                          "reason": said.get("reason")})
        return {"body": name, **said}, code

    # -- alerts
    def alerts(self, target, bodies):
        """One incident per body while it is behind or failing; resolved once it serves the target."""
        if not self.publish:
            return {"state": "not_configured"}
        state = self.state()
        incidents = state.setdefault("incidents", {})
        grace = 60 * float(self.cfg.get("behind_grace_minutes", 30))
        serving_since = _parse_iso(target.get("serving_at")) or self.clock()
        published, failures = [], []
        for name, entry in bodies.items():
            open_ = incidents.get(name)
            outcome = entry.get("outcome")
            if outcome == "current":
                if open_:
                    value = dict(open_["payload"], revision=open_["revision"] + 1, updated_at=self.clock(),
                                 processing_state="resolved", severity="info",
                                 summary=_summary(f"Fleet body {name} serves {target['tag']} again."))
                    try:
                        self.publish(value)
                        incidents.pop(name)
                        published.append(f"{name}:resolved")
                    except Exception as error:  # noqa: BLE001 - retried next run
                        failures.append(f"{name}: {type(error).__name__}")
                continue
            failed = outcome in FAILED
            if not failed and outcome != "unreachable" and self.clock() - serving_since < grace:
                continue
            severity, code = (("critical", "worker_stopped") if outcome == "down" else
                              ("error", "service_unavailable") if failed else
                              ("warning", "observation_unreadable") if outcome == "unreachable" else
                              ("warning", "observation_stale"))
            summary = _summary(f"Fleet body {name} is not on {target['tag']}: serves {entry.get('serving') or '?'}, "
                               f"{outcome}" + (f" ({entry['reason']})" if entry.get("reason") else ""))
            key = (severity, summary)
            if open_ and tuple(open_.get("key", ())) == key:
                continue
            incident = open_["payload"]["incident_id"] if open_ else _incident_id(name, self.clock())
            revision = open_["revision"] + 1 if open_ else 1
            value = {"schema": "daimon-alerts/v1", "incident_id": incident, "operation_id": incident,
                     "revision": revision, "phase": "fleet_update", "severity": severity, "problem_code": code,
                     "summary": summary,
                     "action": ("Read it with 'daimon-deploy fleet status'. A body goes to a release by 'daimon-deploy gateway "
                                "deploy --tag TAG --body NAME' and then 'core install' and 'core use' of its commit; one whose "
                                "change was cut goes on with the same act again, or back with 'gateway rollback --body NAME'."),
                     "source_at": open_["payload"]["source_at"] if open_ else self.clock(),
                     "updated_at": self.clock(), "processing_state": "open", "work_preserved": True}
            try:
                self.publish(value)
                incidents[name] = {"revision": revision, "payload": value, "key": list(key)}
                published.append(f"{name}:{outcome}")
            except Exception as error:  # noqa: BLE001 - retried next run
                failures.append(f"{name}: {type(error).__name__}")
        for name, entry in bodies.items():
            key = f"{name}:drift"
            open_ = incidents.get(key)
            found = entry.get("drift") or {}
            counts = {k: len(v) for k, v in found.items() if v}
            if not entry.get("reachable", True):
                continue
            if not counts:
                if open_:
                    value = dict(open_["payload"], revision=open_["revision"] + 1, updated_at=self.clock(),
                                 processing_state="resolved", severity="info",
                                 summary=_summary(f"Fleet body {name}: no drift from its serving release."))
                    try:
                        self.publish(value)
                        incidents.pop(key)
                        published.append(f"{key}:resolved")
                    except Exception as error:  # noqa: BLE001
                        failures.append(f"{key}: {type(error).__name__}")
                continue
            detail = "; ".join(f"{k.replace('_', ' ')}: " + ", ".join(sorted(found[k])[:3]) for k in counts)
            summary = _summary(f"Fleet body {name} drifts from its serving release {entry.get('serving')}: {detail}")
            if open_ and open_.get("summary") == summary:
                continue
            incident = open_["payload"]["incident_id"] if open_ else _incident_id(key, self.clock())
            revision = open_["revision"] + 1 if open_ else 1
            value = {"schema": "daimon-alerts/v1", "incident_id": incident, "operation_id": incident,
                     "revision": revision, "phase": "fleet_drift", "severity": "warning",
                     "problem_code": "observation_stale", "summary": summary,
                     "action": ("Hand-installed or older copies are not carried by fleet updates. Point each one at "
                                "the serving release (or its owning route's current release), with a backup; "
                                "'daimon-deploy fleet status' lists them."),
                     "source_at": open_["payload"]["source_at"] if open_ else self.clock(),
                     "updated_at": self.clock(), "processing_state": "open", "work_preserved": True}
            try:
                self.publish(value)
                incidents[key] = {"revision": revision, "payload": value, "summary": summary}
                published.append(f"{key}:open")
            except Exception as error:  # noqa: BLE001
                failures.append(f"{key}: {type(error).__name__}")
        self.save(state)
        return {"published": published, "failures": failures, "open": sorted(incidents)}


@contextlib.contextmanager
def fleet_lock(state_dir, wait=False):
    """One at a time in this folder; separate from the deploy lock of this host."""
    path = Path(state_dir) / ".fleet.lock"
    path.parent.mkdir(parents=True, exist_ok=True)
    handle = open(path, "a")
    try:
        try:
            fcntl.flock(handle, fcntl.LOCK_EX | (0 if wait else fcntl.LOCK_NB))
        except BlockingIOError:
            raise RuntimeError("another fleet pass holds the fleet lock") from None
        yield
    finally:
        handle.close()


def _summary(text):
    return " ".join(text.split())[:280]


def _incident_id(name, at):
    digest = hashlib.sha256(f"{name}:{at}".encode()).hexdigest()[:12]
    return f"fleet-gateway-{''.join(c if c.isalnum() or c in '-_' else '-' for c in name)[:40]}-{digest}"


def _parse_iso(value):
    if not value:
        return None
    try:
        return calendar.timegm(time.strptime(value, "%Y-%m-%dT%H:%M:%SZ"))
    except ValueError:
        return None


def alerts_publisher(config_path, release):
    """The existing daimon-alerts producer binding (as loop-guard-alerts.py): validated PUT."""
    sys.path.insert(0, str(release))
    from dashboard.alerts import Client, identifier
    from dashboard.alerts_contract import validate
    from dashboard.private_state import read_json as private_json
    config = private_json(Path(config_path))

    def publish(value):
        value = {**value, "producer_id": config["producer_id"], "receiving_scope": config["receiving_scope"],
                 "resource_ref": config["resource_ref"]}
        validate(value, "IncidentInput")
        for key in ("producer_id", "receiving_scope", "resource_ref"):
            if identifier(value[key]) != identifier(config[key]):
                raise ValueError("projection_binding_changed")
        return Client(config).call("PUT", "/v1/incidents/" + value["producer_id"] + "/" + value["incident_id"],
                                   "Acceptance", value)
    return publish
