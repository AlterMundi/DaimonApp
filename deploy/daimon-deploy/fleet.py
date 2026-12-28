"""Fleet propagation for daimon-deploy: every Gateway release the pool host serves, with
the core of the same commit where the body takes it, reaches every fleet body through that body's own maintenance route, with a
per-body verification and an alert while a body is behind or failing.

Host configuration ([fleet] in daimon-deploy.toml, never in the repository):

    [fleet]
    auto = true                     # gateway deploy starts the fleet unit after "serving"
    unit = "daimon-deploy-fleet.service"
    state_dir = "~/.local/state/daimon-deploy/fleet"
    alerts = "~/.config/compaii-telegram/goal-recovery-alerts.json"   # existing producer binding
    behind_grace_minutes = 30
    route_timeout_seconds = 1800

    [[fleet.bodies]]
    name = "oliva"
    command = ["sudo", "-n", "incus", "exec", "dm-oliva", "--"]   # run as root in the body
    # ssh = ["-o", "BatchMode=yes", ..., "root@host"]            # optional: through ssh first
    gateway_unit = "daimon-onboarding-telegram"
    core_releases = "/home/agent/releases/daimon-core"            # optional: this body takes the core too
    ...                                                           # see fleet_body.py load_spec

'fleet check' (the timer and the post-deploy trigger) reads every body, updates
each body behind the serving tag in configuration order, verifies it and
publishes or resolves its alert. A body whose update failed for a tag (rolled
back, rollback failed, preparation failed) halts automatic updates of that tag
for the rest of the fleet until an operator runs 'fleet update --body NAME';
a busy body (non-terminal turns) is deferred to the next run.

A body with core_releases gets the Gateway and the core of one commit, or neither: it
waits while the package of that core ([core] packages, 'daimon-deploy core build') is
not there. Without core_releases nothing of the core is sent.

'fleet rollback --body NAME' puts back the Gateway and the core that the body served
before its last update (outcome went_back; "stayed" when that did not serve). Automatic
updates of that tag halt, as after a failure.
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
FAILED = {"rolled_back", "rollback_failed", "prep_failed", "verify_failed", "core_failed", "went_back"}
REMOTE_KIT = "/root/fleet-{tag}"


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


def body_spec(body, tag=None, core=None):
    spec = {k: v for k, v in body.items() if k not in ("command", "ssh", "hold")}
    if tag:
        spec["tag"] = tag
    if core:
        spec["core"] = {k: core[k] for k in ("name", "sha256")}
    return spec


class Route:
    """Runs commands in a body. Injected in tests."""

    def __init__(self, timeout=1800):
        self.timeout = timeout

    def __call__(self, body, argv, stdin=None, timeout=None):
        result = subprocess.run(route_argv(body, argv), input=stdin, capture_output=True,
                                timeout=timeout or self.timeout)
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
    if (meta := _read_json(done)) and meta.get("release") == str(release):
        return meta
    out_dir.mkdir(parents=True, exist_ok=True)
    staging = out_dir / "meta"
    staging.mkdir(exist_ok=True)
    info = _read_json(release / "release.json", {})
    info.pop("outside_release_copies", None)
    (staging / "release.json").write_text(json.dumps(info, indent=1, sort_keys=True) + "\n")
    (staging / "source-head").write_text((release / "source-head").read_text())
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
    meta = {"release": str(release), "tag": info.get("tag"), "commit": info.get("commit"),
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
        for name in ("release.json", "source-head"):
            path = staging / name
            info = tarfile.TarInfo(name)
            body = path.read_bytes()
            info.size, info.mode, info.mtime = len(body), 0o644, int(path.stat().st_mtime)
            info.uname = info.gname = "root"
            out.addfile(info, io.BytesIO(body))
            lines.append(f"{hashlib.sha256(body).hexdigest()}  ./{name}")
    return buffer.getvalue()


def kit_tar(package_dir, body, tag, core=None):
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w") as archive:
        for name in ("rel.tgz", "conv.tgz", "rel.manifest", "conv.manifest"):
            archive.add(str(Path(package_dir) / name), name)
        archive.add(str(BODY_SCRIPT), "fleet_body.py")
        if core:
            archive.add(core["archive"], "core.tgz")
        spec = json.dumps(body_spec(body, tag, core), indent=1).encode()
        info = tarfile.TarInfo("body.json")
        info.size, info.mode = len(spec), 0o600
        archive.addfile(info, io.BytesIO(spec))
    return buffer.getvalue()


# ---------------------------------------------------------------- the fleet

class Fleet:
    def __init__(self, cfg, releases, route=None, publish=None, history=None, clock=_now,
                 core_packages=None):
        # A body with hold = "reason" (or true) is observed and alerted but never updated
        # automatically; 'fleet update --body NAME --force' still reaches it explicitly.
        self.cfg = cfg
        self.bodies = cfg.get("bodies", [])
        names = [b.get("name") for b in self.bodies]
        if len(set(names)) != len(names) or not all(names):
            raise ValueError("fleet bodies need unique names")
        self.releases = Path(releases)
        self.state_dir = Path(cfg.get("state_dir", "~/.local/state/daimon-deploy/fleet")).expanduser()
        self.route = route or Route(int(cfg.get("route_timeout_seconds", 1800)))
        self.publish = publish
        self.history = history or (lambda entry: None)
        self.clock = clock
        self.core_packages = core_packages

    # -- target
    def target(self):
        """The tag the pool host serves, with the time it became serving and its canary."""
        current = (self.releases / "current").resolve()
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

    def core(self, body, target):
        """The package of the core of the target's commit for a body that takes it: (package or None, why there is none)."""
        if not body.get("core_releases"):
            return None, None
        name = f"core-{(target['commit'] or '')[:8]}"
        meta = _read_json(Path(self.core_packages or "/nonexistent") / f"{name}.json") or {}
        archive = Path(self.core_packages or "/nonexistent") / f"{name}.tgz"
        if meta.get("commit") != target["commit"] or meta.get("name") != name or not archive.is_file():
            return None, f"no package of the core of {target['tag']} on the pool host: daimon-deploy core build --commit {target['tag']}"
        return {**meta, "archive": str(archive)}, None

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
        return {"reachable": code == 0 and bool(value.get("tag")), **value}

    def status(self):
        target = self.target()
        state = self.state()
        out = {"target": target, "bodies": {}}
        for body in self.bodies:
            seen = self.observe(body)
            last = state["bodies"].get(body["name"], {})
            out["bodies"][body["name"]] = {"serving": seen.get("tag"), "app": seen.get("app_tag"),
                                           **({"core": seen["core"]} if "core" in seen else {}),
                                           "drift": seen.get("drift") or {},
                                           "reachable": seen["reachable"], "current": not self.behind(body, seen, target),
                                           "last": last, **({"error": seen["error"]} if "error" in seen else {})}
        return out

    def behind(self, body, seen, target):
        core = (seen.get("core") or {}).get("serving")
        return seen.get("tag") != target["tag"] or \
            bool(body.get("core_releases")) and core != f"core-{(target['commit'] or '')[:8]}"

    # -- updates
    def update_body(self, body, target):
        tag = target["tag"]
        package_dir = self.state_dir / "packages" / tag
        meta = package(target["release"], package_dir)
        if meta.get("tag") != tag:
            raise ValueError(f"package of {target['release']} is {meta.get('tag')}, not {tag}")
        remote = REMOTE_KIT.format(tag=tag)
        core, why = self.core(body, target)
        if why:
            raise ValueError(why)
        kit = kit_tar(package_dir, body, tag, core)
        steps = [(["mkdir", "-p", "-m", "700", remote], None), (["dd", f"of={remote}/kit.tar", "status=none"], kit),
                 (["tar", "-xf", f"{remote}/kit.tar", "-C", remote], None), (["rm", "-f", f"{remote}/kit.tar"], None)]
        for argv, data in steps:
            code, out, err = self.route(body, argv, stdin=data, timeout=600)
            if code:
                return {"outcome": "unreachable", "reason": f"{argv[0]}: {(err or '').strip()[-300:]}"}
        return self.in_body(body, "update", tag, f"{body['name']}.json")

    def in_body(self, body, act, tag, receipt_name):
        remote = REMOTE_KIT.format(tag=tag)
        # by this release's own script, also over a kit that an earlier one left
        code, out, err = self.route(body, ["python3", "-I", "-", act, remote], stdin=BODY_SCRIPT.read_bytes())
        try:
            receipt = json.loads(out[out.index("{"):])
        except ValueError:
            receipt = {"outcome": "unknown", "reason": f"exit {code}: {(err or out).strip()[-400:]}"}
        receipt["exit"] = code
        _write_json(self.state_dir / "receipts" / tag / receipt_name, receipt)
        return receipt

    def rollback(self, only):
        """Each body of ONLY back to what it served before its last update, by the kit of that update, which stays in the body."""
        state, result = self.state(), {"bodies": {}}
        for body in self.bodies:
            name = body["name"]
            if name not in only:
                continue
            seen = self.observe(body)
            tag = seen.get("tag")
            if not seen["reachable"] or not tag:
                result["bodies"][name] = {"outcome": "unreachable", "reason": seen.get("error")}
                continue
            receipt = self.in_body(body, "rollback", tag, f"{name}.rollback.json")
            entry = {k: receipt.get(k) for k in ("outcome", "reason", "core", "checks")}
            result["bodies"][name] = {**entry, "from": tag, "serving": (receipt.get("after") or {}).get("tag")}
            if receipt.get("outcome") in FAILED:  # any other changed nothing
                state["bodies"][name] = {"tag": tag, "outcome": receipt.get("outcome"), "at": self.clock(), "from": tag,
                                         "reason": receipt.get("reason") or "by the operator"}
            self.history({"component": "fleet", "body": name, "tag": result["bodies"][name]["serving"], "from": tag,
                          "outcome": receipt.get("outcome"), "reason": receipt.get("reason") or "by the operator"})
        self.save(state)
        return result

    def plan(self, action, only=None, force=False):
        """What `run` or `rollback` would do now. It reads the bodies; it writes, sends and publishes nothing."""
        target, state = self.target(), self.state()
        result = {"dry_run": True, "target": target, "bodies": {}}
        for body in self.bodies:
            if only and body["name"] not in only:
                continue
            seen = self.observe(body)
            entry = {"serving": seen.get("tag"), "reachable": seen["reachable"], **({"core": seen["core"]} if "core" in seen else {})}
            if action == "rollback":
                before = seen.get("before")
                entry.update({"outcome": "would_go_back", "to": before} if before else
                             {"outcome": "refused", "reason": seen.get("error") or "its last update left no way back"})
            else:
                outcome, why = self.decide(body, seen, target, state, only, force)
                if outcome is None:
                    core = self.core(body, target)[0]
                    entry["to"] = {"tag": target["tag"], **({"core": core["name"]} if core else {})}
                entry.update(outcome=outcome or "would_update", reason=why)
            result["bodies"][body["name"]] = entry
        return result

    def held(self, target):
        """Why no body is updated now, or None."""
        if self.cfg.get("require_canary", True) and target["canary"] != "verified":
            return f"canary of {target['tag']} on the pool host is {target['canary']}, not verified"
        return None

    def decide(self, body, seen, target, state, only, force):
        """(outcome, reason) of a body that is not updated now; (None, None) of one that is."""
        last = state["bodies"].get(body["name"], {})
        halted = next((name for name, was in state["bodies"].items()
                       if was.get("tag") == target["tag"] and was.get("outcome") in FAILED), None)
        if not seen["reachable"]:
            return "unreachable", seen.get("error")
        if not self.behind(body, seen, target):
            return "current", None
        if self.held(target):
            return "behind", None
        if body.get("hold") and not (force and only):
            # Operator hold: never updated automatically; its lag stays alerted.
            return "held", "hold: " + (body["hold"] if isinstance(body["hold"], str) else "set in [fleet.bodies]")
        if last.get("tag") == target["tag"] and last.get("outcome") in FAILED and not force:
            return last["outcome"], last.get("reason")  # needs an operator
        if halted and not (force and only):
            return "halted", f"automatic updates of {target['tag']} halted after {halted} failed"
        if lacks := self.core(body, target)[1]:
            return "core_missing", lacks
        return None, None

    def run(self, only=None, force=False):
        """One pass: update behind bodies in order, then alerts. Returns the per-body result."""
        target = self.target()
        state = self.state()
        result = {"target": target, "bodies": {}}
        if not target["tag"]:
            return {**result, "error": "the pool host serves no release"}
        if why := self.held(target):
            result["held"] = why
        for body in self.bodies:
            name = body["name"]
            if only and name not in only:
                continue
            seen = self.observe(body)
            entry = {"serving": seen.get("tag"), "reachable": seen["reachable"]}
            if any((seen.get("drift") or {}).values()):
                entry["drift"] = seen["drift"]
            outcome, why = self.decide(body, seen, target, state, only, force)
            if outcome:
                entry["outcome"] = outcome
                if why or outcome == "unreachable":
                    entry["reason"] = why
            else:
                receipt = self.update_body(body, target)
                entry.update(outcome=receipt.get("outcome"), reason=receipt.get("reason"),
                             serving=(receipt.get("after") or {}).get("tag") or seen.get("tag"),
                             checks=receipt.get("checks"), **({"core": receipt["core"]} if "core" in receipt else {}))
                state["bodies"][name] = {"tag": target["tag"], "outcome": receipt.get("outcome"), "at": self.clock(),
                                         "from": seen.get("tag"), "reason": receipt.get("reason")}
                self.history({"component": "fleet", "body": name, "tag": target["tag"], "from": seen.get("tag"),
                              "outcome": receipt.get("outcome"), "reason": receipt.get("reason")})
                after = self.observe(body)
                entry.pop("drift", None)
                if any((after.get("drift") or {}).values()):
                    entry["drift"] = after["drift"]
            result["bodies"][name] = entry
        self.save(state)
        result["alerts"] = self.alerts(target, result["bodies"])
        return result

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
            if outcome in ("current", "serving") and entry.get("serving") == target["tag"]:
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
            failed = outcome in FAILED or outcome == "unknown"
            if not failed and outcome != "unreachable" and self.clock() - serving_since < grace:
                continue
            severity, code = (("critical", "worker_stopped") if outcome == "rollback_failed" else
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
                     "action": ("Inspect the body's fleet receipt (daimon-deploy fleet status) and its maintenance "
                                "route. A rolled-back body keeps its previous release, profile and work; update it "
                                "again with 'daimon-deploy fleet update --body NAME' once the cause is fixed."),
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
def fleet_lock(state_dir):
    """One fleet pass at a time; separate from the pool host's deploy lock."""
    path = Path(state_dir) / ".fleet.lock"
    path.parent.mkdir(parents=True, exist_ok=True)
    handle = open(path, "a")
    try:
        try:
            fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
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
