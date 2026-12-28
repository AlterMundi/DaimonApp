"""Fleet propagation for daimon-deploy: the Gateway release that the pool host serves, with
the core of the same commit where the body takes it, to a fleet body through that body's own maintenance route, with a
per-body verification and an alert while a body is behind or failing.

Host configuration ([fleet] in daimon-deploy.toml, never in the repository):

    [fleet]
    state_dir = "~/.local/state/daimon-deploy/fleet"
    alerts = "~/.config/compaii-telegram/goal-recovery-alerts.json"   # existing producer binding
    behind_grace_minutes = 30
    route_timeout_seconds = 1800

    [[fleet.bodies]]
    name = "oliva"
    command = ["sudo", "-n", "incus", "exec", "dm-oliva", "--"]   # run as root in the body
    # ssh = ["-o", "BatchMode=yes", ..., "root@host"]            # optional: through ssh first
    gateway_unit = "daimon-onboarding-telegram"
    automatic = true                                              # optional: updated without being named. Absent: no
    core_releases = "/home/agent/releases/daimon-core"            # optional: this body takes the core too
    ...                                                           # see fleet_body.py load_spec

'fleet check' (the timer) reads every body and publishes or resolves its alert. It updates
none. 'fleet update' updates the bodies that are behind, in configuration order, and
verifies each: those named with --body, every one with --all, or with --automatic those
whose own entry has automatic = true. A body whose update failed for a tag, that went back
from it, or that did not answer halts the updates of that tag until an operator runs
'fleet update --body NAME --force'; a busy body (non-terminal turns) is left for later.

What is asked of a body is written in state.json before it is sent. While the answer is
not known the body is not asked for anything new: the next reading of the body, which
keeps the operation itself (fleet_body.py OPERATION), says how it ended.

A body with core_releases gets the Gateway and the core of one commit, or neither: it
waits while the package of that core ([core] packages, 'daimon-deploy core build') is
not there. Without core_releases nothing of the core is sent. An operation that did not get
to its end is 'pending': the next update or rollback of that body goes on with it.

'fleet rollback --body NAME' puts back the Gateway and the core that the body served
before its last update (outcome went_back; "stayed" when that did not serve).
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
import uuid
from pathlib import Path

from fleet_body import SCOPE  # noqa: E402  (beside this file in every release)

HERE = Path(__file__).resolve().parent
BODY_SCRIPT = HERE / "fleet_body.py"
PACKAGE_TREES = ("adapters", "dashboard", "deploy", "scripts")
CONVERSATION_TREES = ("dashboard", "scripts")
# No new update of that tag by itself after one of these: it failed, or somebody asked to go back,
FAILED = {"rolled_back", "rollback_failed", "prep_failed", "verify_failed", "core_failed", "went_back", "pending", "back_not_begun"}
UNCERTAIN = {"sent", "unknown"}  # or what was asked has no answer yet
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


def body_spec(body, tag=None, core=None, request=None):
    spec = {k: v for k, v in body.items() if k not in ("command", "ssh", "hold", "automatic")}
    if tag:
        spec["tag"] = tag
    if request:
        spec["request"] = request
    if core:
        spec["core"] = {k: core[k] for k in ("name", "sha256")}
    return spec


def unfinished(seen):
    """Whether the body keeps an operation that did not get to its end."""
    op = seen.get("operation")
    return bool(op) and not op.get("outcome")


def halves(seen):
    """Both components as they were seen."""
    return {"serving": seen.get("tag"), **({"core": seen["core"].get("serving")} if seen.get("core") else {})}


def newer(seen):
    """The Gateway tag that a body leaves by going back: of its operation while that is not at its end, or the one it serves."""
    op = seen.get("operation") or {}
    if unfinished(seen) and "to" in op:
        return op["to" if op["direction"] == "update" else "from"]["gateway"]
    return seen.get("tag")


class Route:
    """Runs commands in a body. Injected in tests."""

    def __init__(self, timeout=1800):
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


def kit_tar(package_dir, body, tag, core=None, request=None):
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w") as archive:
        for name in ("rel.tgz", "conv.tgz", "rel.manifest", "conv.manifest"):
            archive.add(str(Path(package_dir) / name), name)
        archive.add(str(BODY_SCRIPT), "fleet_body.py")
        if core:
            archive.add(core["archive"], "core.tgz")
        spec = json.dumps(body_spec(body, tag, core, request), indent=1).encode()
        info = tarfile.TarInfo("body.json")
        info.size, info.mode = len(spec), 0o600
        archive.addfile(info, io.BytesIO(spec))
    return buffer.getvalue()


# ---------------------------------------------------------------- the fleet

class Fleet:
    def __init__(self, cfg, releases, route=None, publish=None, history=None, clock=_now,
                 core_packages=None):
        # A body with hold = "reason" (or true) is observed and alerted but not updated;
        # 'fleet update --body NAME --force' still reaches it explicitly.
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
        return {"reachable": code == 0 and bool(value.get("tag") or unfinished(value)), **value}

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
                                           **({"operation": seen["operation"]} if unfinished(seen) else {}), "last": last, **({"error": seen["error"]} if "error" in seen else {})}
        return out

    def behind(self, body, seen, target):
        core = (seen.get("core") or {}).get("serving")
        return unfinished(seen) or seen.get("tag") != target["tag"] or \
            bool(body.get("core_releases")) and core != f"core-{(target['commit'] or '')[:8]}"

    # -- what is asked of a body
    def ask(self, state, body, act, tag, send, request=None):
        """SEND(request) with what is asked kept before it goes, and what is known of it after."""
        name = body["name"]
        was = state["bodies"].get(name) or {}
        request = request or uuid.uuid4().hex
        state["bodies"][name] = {"tag": tag, "act": act, "id": request, "outcome": "sent", "at": self.clock(),
                                 "was": {k: v for k, v in was.items() if k != "was"}}
        self.save(state)
        receipt = send(request)
        self.settle(state, name, receipt.get("outcome") or "unknown", receipt.get("reason"))
        self.history({"component": "fleet", "body": name, "tag": tag, "act": act, "outcome": receipt.get("outcome"),
                      "reason": receipt.get("reason")})
        return receipt

    def settle(self, state, name, outcome, reason):
        """How what was asked of a body ended. A going back that changed nothing, and an act that was not taken up, leave what was known before."""
        last = state["bodies"][name]
        was = last.get("was") or {}
        if outcome == "in_progress" or last["act"] == "rollback" and outcome not in FAILED | UNCERTAIN:
            state["bodies"].pop(name)
            if was:
                state["bodies"][name] = was
        else:
            last.update(outcome=outcome, reason=reason, at=self.clock())
            if outcome not in UNCERTAIN:
                last.pop("was", None)
        self.save(state)

    def reconcile(self, state, body, seen):
        """What was asked with no answer, by what the body itself keeps of it."""
        name = body["name"]
        last, op = state["bodies"].get(name) or {}, seen.get("operation") or {}
        if last.get("outcome") not in UNCERTAIN or not last.get("id") or not seen["reachable"] or seen.get("running") or op.get("error"):
            return
        if op.get("id") == last["id"]:
            self.settle(state, name, op.get("outcome") or "pending", op.get("reason") or (op.get("last_try") or {}).get("reason"))
        elif last["act"] == "rollback":
            self.settle(state, name, "back_not_begun", "it was asked to go back, and the body did not begin")
        else:
            self.settle(state, name, "not_begun", "the body did not begin what was asked")

    def update_body(self, body, target, request=None):
        tag = target["tag"]
        package_dir = self.state_dir / "packages" / tag
        meta = package(target["release"], package_dir)
        if meta.get("tag") != tag:
            raise ValueError(f"package of {target['release']} is {meta.get('tag')}, not {tag}")
        remote = REMOTE_KIT.format(tag=tag)
        core, why = self.core(body, target)
        if why:
            raise ValueError(why)
        kit = kit_tar(package_dir, body, tag, core, request)
        steps = [(["mkdir", "-p", "-m", "700", remote], None), (["dd", f"of={remote}/kit.tar", "status=none"], kit),
                 (["tar", "-xf", f"{remote}/kit.tar", "-C", remote], None), (["rm", "-f", f"{remote}/kit.tar"], None)]
        for argv, data in steps:
            code, out, err = self.route(body, argv, stdin=data, timeout=600)
            if code:
                return {"outcome": "unreachable", "reason": f"{argv[0]}: {(err or '').strip()[-300:]}"}
        return self.in_body(body, "update", remote, tag)

    def in_body(self, body, act, what, tag):
        # by this release's own script, also over what an earlier one left
        code, out, err = self.route(body, ["python3", "-I", "-", act, what], stdin=BODY_SCRIPT.read_bytes())
        try:
            receipt = json.loads(out[out.index("{"):])
        except ValueError:
            receipt = {"outcome": "unknown", "reason": f"exit {code}: {(err or out).strip()[-400:]}"}
        receipt["exit"] = code
        _write_json(self.state_dir / "receipts" / str(tag) / f"{body['name']}{'' if act == 'update' else '.' + act}.json", receipt)
        return receipt

    def act_on(self, state, body, act, seen):
        """rollback or resume, which need nothing sent but the word."""
        tag = newer(seen)
        request = (seen["operation"].get("id") if act == "resume" else None) or uuid.uuid4().hex
        kind = seen["operation"].get("direction") if act == "resume" else act
        return self.ask(state, body, kind, tag, lambda request: self.in_body(body, act, json.dumps(body_spec(body, request=request)), tag), request)

    def after(self, body, receipt):
        """What the body serves once it was asked, seen again and not told: the fields of its result."""
        seen = self.observe(body)
        return seen, {"outcome": receipt.get("outcome"), "reason": receipt.get("reason"), **halves(seen),
                      **{k: receipt[k] for k in ("checks", "resumed") if receipt.get(k)}}

    def rollback(self, only):
        """Each body of ONLY back to what it served before its last update, which the body itself knows."""
        state, result = self.state(), {"scope": SCOPE, "bodies": {}}
        for body in self.bodies:
            name = body["name"]
            if name not in only:
                continue
            seen = self.observe(body)
            self.reconcile(state, body, seen)
            if not seen["reachable"] or seen.get("running"):
                result["bodies"][name] = {**halves(seen), "outcome": "in_progress" if seen["reachable"] else "unreachable", "reason": seen.get("error")}
                continue
            receipt = self.act_on(state, body, "rollback", seen)
            result["bodies"][name] = {"from": halves(seen), **self.after(body, receipt)[1]}
        return result

    def plan(self, action, only, force=False):
        """What `update` or `rollback` would do now. It reads the bodies; it writes, sends and publishes nothing."""
        target, state = self.target(), self.state()
        result = {"dry_run": True, "target": target, **({"scope": SCOPE} if action == "rollback" else {}), "bodies": {}}
        for body in self.bodies:
            if body["name"] not in only:
                continue
            seen = self.observe(body)
            entry = halves(seen)
            if action == "rollback":
                before = seen.get("before")
                entry.update({"outcome": "would_go_back", "to": before} if before else
                             {"outcome": "refused", "reason": seen.get("error") or seen.get("no_way_back")})
            else:
                outcome, why = self.decide(body, seen, target, state, force)
                if outcome is None and unfinished(seen):
                    outcome, entry["operation"] = "would_resume", seen["operation"]
                elif outcome is None:
                    core = self.core(body, target)[0]
                    entry["to"] = {"gateway": target["tag"], **({"core": core["name"]} if core else {})}
                entry.update(outcome=outcome or "would_update", reason=why)
            result["bodies"][body["name"]] = entry
        return result

    def held(self, target):
        """Why no body is updated now, or None."""
        if self.cfg.get("require_canary", True) and target["canary"] != "verified":
            return f"canary of {target['tag']} on the pool host is {target['canary']}, not verified"
        return None

    def decide(self, body, seen, target, state, force):
        """(outcome, reason) of a body that is not updated now; (None, None) of one that is. FORCE is of an operator, who named it."""
        last = state["bodies"].get(body["name"], {})
        halted = next((name for name, was in state["bodies"].items()
                       if was.get("tag") == target["tag"] and was.get("outcome") in FAILED | UNCERTAIN), None)
        if not seen["reachable"]:
            return "unreachable", seen.get("error")
        if seen.get("running"):
            return "in_progress", "an operation goes on in the body"
        if not self.behind(body, seen, target):
            return "current", None
        if body.get("hold") and not force:
            # Operator hold: its lag stays alerted.
            return "held", "hold: " + (body["hold"] if isinstance(body["hold"], str) else "set in [fleet.bodies]")
        if unfinished(seen):
            return None, None  # it goes on to its end, whatever serves by now
        if self.held(target):
            return "behind", None
        if last.get("tag") == target["tag"] and last.get("outcome") in FAILED | UNCERTAIN and not force:
            return last["outcome"], last.get("reason")  # needs an operator
        if halted and not force:
            return "halted", f"updates of {target['tag']} halted after {halted}: {state['bodies'][halted]['outcome']}"
        if lacks := self.core(body, target)[1]:
            return "core_missing", lacks
        return None, None

    def automatic(self):
        """The bodies whose own entry says that they are updated without being named."""
        return [b["name"] for b in self.bodies if b.get("automatic") is True]

    def check(self):
        """Every body read, and the alerts. No body is asked for anything."""
        return self._pass([b["name"] for b in self.bodies], False, False)

    def run(self, only, force=False):
        """The bodies of ONLY that are behind updated in order, then the alerts. Returns the per-body result."""
        return self._pass(only, True, force)

    def _pass(self, only, act, force):
        target = self.target()
        state = self.state()
        result = {"target": target, "bodies": {}}
        if not target["tag"]:
            return {**result, "error": "the pool host serves no release"}
        if why := self.held(target):
            result["held"] = why
        for body in self.bodies:
            name = body["name"]
            if name not in only:
                continue
            seen = self.observe(body)
            self.reconcile(state, body, seen)
            entry = {**halves(seen), "reachable": seen["reachable"]}
            outcome, why = self.decide(body, seen, target, state, force)
            if outcome:
                entry["outcome"] = outcome
                if why or outcome == "unreachable":
                    entry["reason"] = why
            elif not act:
                entry["outcome"] = "pending" if unfinished(seen) else "behind"
                if unfinished(seen):
                    entry["reason"] = (seen["operation"].get("last_try") or {}).get("reason") or seen["operation"].get("error") or "it was cut"
            else:
                if resumed := unfinished(seen):
                    receipt = self.act_on(state, body, "resume", seen)
                else:
                    receipt = self.ask(state, body, "update", target["tag"], lambda request: self.update_body(body, target, request))
                seen, more = self.after(body, receipt)
                entry.update(more)
                if resumed and entry["outcome"] == "serving" and self.behind(body, seen, target):
                    entry.update(outcome="behind", reason="the update that was pending got to its end; this one was not begun")
            if any((seen.get("drift") or {}).values()):
                entry["drift"] = seen["drift"]
            result["bodies"][name] = entry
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
            failed = outcome in FAILED | UNCERTAIN
            if not failed and outcome != "unreachable" and self.clock() - serving_since < grace:
                continue
            severity, code = (("critical", "worker_stopped") if outcome == "pending" and not entry.get("serving") else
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
                                "again with 'daimon-deploy fleet update --body NAME --force' once the cause is fixed. "
                                "A pending one goes on with 'fleet update --body NAME', or back with 'fleet rollback'."),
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
