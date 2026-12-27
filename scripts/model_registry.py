#!/usr/bin/env python3
"""Model registry: one source of truth for the latest model of each family.

    model_registry.py resolve VALUE [--registry PATH]
    model_registry.py update  --config ROUTINE.toml [--dry-run] [--no-fleet] [--no-alerts]
    model_registry.py migrate --config ROUTINE.toml [--apply] [--revert]

'update' is the daily SysOps routine (daimon-model-registry.timer): it reads each
installed harness's model catalog, moves every family to the newest model that
harness offers, writes the host registry the Gateway resolves at turn start,
rewrites the native pins that harnesses read themselves (with backups),
propagates the registry and pins to every fleet body through its maintenance
route, and raises daimon-alerts incidents when a family cannot resolve or a
harness advertises a model it cannot use. 'migrate' rewrites existing pinned
values to their family once, after the serving release resolves families.
See docs/model-registry.md.
"""
from __future__ import annotations

import argparse
import datetime
import hashlib
import json
import os
import re
import shlex
import shutil
import sqlite3
import subprocess
import sys
import time
import tomllib
from pathlib import Path

SCHEMA = "daimon.model-registry/v1"
REPO = Path(__file__).resolve().parent.parent
SHIPPED = REPO / "deploy/models/registry.toml"
PROVIDERS = ("openai", "anthropic", "google", "qwen", "minimax", "meta", "deepseek")
FAMILY_RE = re.compile(r"^(?:%s):[a-z0-9.-]{1,64}$" % "|".join(PROVIDERS))
MODEL_RE = re.compile(r"^[A-Za-z0-9._\[\]-]{1,160}$")
PRODUCER_PHASE = "model_registry"


# ---------------------------------------------------------------- registry

def is_family(value):
    return isinstance(value, str) and bool(FAMILY_RE.fullmatch(value))


def version(pattern, model):
    match = re.fullmatch(pattern, model or "")
    if not match:
        return None
    parts = [int(p) for p in re.split(r"\D+", match.group(1) if match.groups() else "") if p]
    return tuple(parts) or None


def validate(registry):
    if registry.get("schema") != SCHEMA:
        raise ValueError("unsupported_registry_schema")
    for name, family in registry.get("families", {}).items():
        if not is_family(name) or not MODEL_RE.fullmatch(family.get("model", "")):
            raise ValueError(f"invalid_family:{name}")
        pattern = family.get("match")
        if pattern is not None:
            if not (pattern.startswith("^") and pattern.endswith("$")) or version(pattern, family["model"]) is None:
                raise ValueError(f"invalid_lineage:{name}")
    return registry


def load_registry(path=None):
    """Shipped registry, overlaid per family by the host registry when present."""
    shipped = validate(tomllib.loads(SHIPPED.read_text()))
    if path and Path(path).is_file():
        host = validate(tomllib.loads(Path(path).read_text()))
        merged = dict(shipped)
        merged["families"] = {**shipped["families"], **host["families"]}
        merged["updated_at"] = host.get("updated_at", shipped.get("updated_at"))
        return merged
    return shipped


def resolve(registry, value):
    """The Gateway's resolution (src/model_registry.rs), for tools and tests."""
    if value.startswith("pin:"):
        if not MODEL_RE.fullmatch(value[4:]):
            raise ValueError("invalid_pinned_model")
        return value[4:]
    families = registry["families"]
    if is_family(value):
        if value not in families:
            raise KeyError(f"Model family {value} has no entry in the model registry")
        return families[value]["model"]
    for family in families.values():
        pattern = family.get("match")
        if not pattern:
            continue
        current, latest = version(pattern, value), version(pattern, family["model"])
        if current and latest:
            return family["model"] if latest > current else value
    return value


def family_of(registry, model):
    """The family whose lineage MODEL belongs to, or None."""
    for name, family in registry["families"].items():
        if family.get("match") and version(family["match"], model):
            return name
    return None


def _toml_string(value):
    return json.dumps(value, ensure_ascii=True)


def dump_registry(registry):
    lines = [
        "# Daimon model registry (host copy). Written by scripts/model_registry.py update;",
        "# the release's deploy/models/registry.toml is the fallback. See docs/model-registry.md.",
        f"schema = {_toml_string(SCHEMA)}",
        f"updated_at = {_toml_string(registry.get('updated_at', ''))}",
    ]
    for name in sorted(registry["families"]):
        family = registry["families"][name]
        lines += ["", f"[families.{_toml_string(name)}]"]
        for key in ("harness", "alias", "model", "match", "previous", "moved_at"):
            if family.get(key) is not None:
                lines.append(f"{key} = {_toml_string(family[key])}")
    text = "\n".join(lines) + "\n"
    validate(tomllib.loads(text))
    return text


def _now():
    return datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def _expand(path, release=None):
    text = str(path)
    if release is not None:
        text = text.replace("@RELEASE@", str(release))
    return Path(os.path.expanduser(text))


def backup(path, state_dir, stamp):
    """A private copy of PATH under STATE_DIR/backups before any edit."""
    path = Path(path)
    target = Path(state_dir) / "backups" / stamp / path.as_posix().lstrip("/")
    target.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
    shutil.copy2(path, target)
    return str(target)


def atomic_write(path, text):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.with_name(path.name + ".tmp")
    mode = path.stat().st_mode & 0o777 if path.exists() else 0o644
    temporary.write_text(text)
    temporary.chmod(mode)
    os.replace(temporary, path)


# ---------------------------------------------------------------- catalogs

def _run(command, timeout=60):
    result = subprocess.run(command, capture_output=True, text=True, timeout=timeout, cwd="/",
                            env={**os.environ, "DISABLE_AUTOUPDATER": "1", "MUSE_NO_AUTO_UPDATE": "1"})
    if result.returncode != 0:
        raise RuntimeError(f"exit {result.returncode}: {result.stderr.strip()[:200]}")
    return result.stdout


def parse_codex(text):
    """codex debug models: listed models are usable; upgrade hints may name others."""
    data = json.loads(text)
    models, efforts, hints = [], {}, []
    for item in data.get("models", []):
        slug = item.get("slug")
        if not isinstance(slug, str) or not MODEL_RE.fullmatch(slug):
            continue
        if item.get("visibility") == "list":
            models.append(slug)
            efforts[slug] = sorted(level.get("effort") for level in item.get("supported_reasoning_levels") or []
                                   if isinstance(level, dict) and level.get("effort"))
        upgrade = item.get("upgrade") or {}
        if isinstance(upgrade, dict) and isinstance(upgrade.get("model"), str):
            hints.append({"from": slug, "to": upgrade["model"]})
    return {"models": models, "efforts": efforts, "hints": hints}


def parse_claude(text):
    """gateway-worker.mjs --observe-models: aliases with the concrete model they resolve to."""
    rows = json.loads(text)
    models, efforts, aliases = [], {}, {}
    for row in rows if isinstance(rows, list) else []:
        value, resolved = row.get("value"), row.get("resolved") or row.get("value")
        if not isinstance(resolved, str):
            continue
        concrete = re.sub(r"\[[^\]]*\]$", "", resolved)
        if not MODEL_RE.fullmatch(concrete):
            continue
        if concrete not in models:
            models.append(concrete)
        efforts[concrete] = sorted(row.get("efforts") or [])
        if isinstance(value, str) and value != resolved and re.fullmatch(r"[a-z]+", value):
            aliases[value] = concrete
    return {"models": models, "efforts": efforts, "hints": [], "aliases": aliases}


def parse_qwen(text):
    """Qwen Code settings: the configured provider catalog."""
    data = json.loads(text)
    models = []
    for entries in (data.get("modelProviders") or {}).values():
        for entry in entries if isinstance(entries, list) else []:
            if isinstance(entry, dict) and isinstance(entry.get("id"), str) and MODEL_RE.fullmatch(entry["id"]):
                models.append(entry["id"])
    return {"models": models, "efforts": {}, "hints": []}


PARSERS = {"codex": parse_codex, "claude": parse_claude, "qwen": parse_qwen}


def observe(config, release, runner=_run):
    catalogs = {}
    for harness, spec in (config.get("observe") or {}).items():
        try:
            if harness not in PARSERS:
                raise ValueError("no catalog reader for this harness")
            if spec.get("command"):
                text = runner([str(_expand(a, release)) if "@RELEASE@" in str(a) or str(a).startswith("~")
                               else str(a) for a in spec["command"]], spec.get("timeout", 60))
            else:
                text = _expand(spec["file"], release).read_text()
            catalogs[harness] = {"state": "observed", **PARSERS[harness](text)}
        except Exception as error:  # noqa: BLE001 - reported per harness
            catalogs[harness] = {"state": "unavailable", "reason": f"{type(error).__name__}: {error}"[:300]}
    return catalogs


# ---------------------------------------------------------------- decisions

def plan(registry, catalogs, currency=None):
    """Move each observed family to its newest usable model; collect problems."""
    families = {name: dict(family) for name, family in registry["families"].items()}
    moves, problems, unobserved = [], [], []
    for name, family in sorted(families.items()):
        catalog = catalogs.get(family.get("harness"))
        if not catalog or catalog.get("state") != "observed":
            unobserved.append(name)
            continue
        pattern, current = family.get("match"), family["model"]
        usable = [m for m in catalog["models"] if pattern and version(pattern, m)]
        if not usable:
            if current not in catalog["models"]:
                problems.append({"key": f"unresolved:{name}", "severity": "error",
                                 "code": "dispatch_unresolved",
                                 "summary": f"Model family {name} has no model in the {family['harness']} catalog "
                                            f"(registry still says {current}).",
                                 "action": "Check the harness login and version, then the family's lineage in the "
                                           "model registry; turns using this family may fail until it resolves."})
            continue
        best = max(usable, key=lambda m: version(pattern, m))
        if best == current:
            continue
        old, new = catalog.get("efforts", {}).get(current), catalog.get("efforts", {}).get(best)
        if version(pattern, best) > version(pattern, current) and old and new and not set(old) <= set(new):
            problems.append({"key": f"efforts:{name}", "severity": "warning", "code": "invalid_request",
                             "summary": f"{name}: {best} is newer than {current} but lacks efforts "
                                        f"{', '.join(sorted(set(old) - set(new)))}; the family stays on {current}.",
                             "action": "Move the topics using those efforts, then let the next pass move the family, "
                                       "or set the family by hand in the host registry (with a backup)."})
            continue
        if version(pattern, best) < version(pattern, current) and "aliases" in catalog:
            # An alias catalog (Claude) lists what its aliases resolve to, not every
            # model the account may use: the alias pointing older is no proof that
            # the current model is gone, so the family stays.
            continue
        if version(pattern, best) < version(pattern, current):
            problems.append({"key": f"regressed:{name}", "severity": "warning", "code": "provider_error",
                             "summary": f"{name}: {current} is no longer offered by {family['harness']}; "
                                        f"the family falls back to {best}.",
                             "action": "Check the harness login and version; the next pass moves the family "
                                       "forward again when the newer model returns."})
        moves.append({"family": name, "from": current, "to": best})
        family.update(model=best, previous=current, moved_at=_now())
    for harness, catalog in sorted(catalogs.items()):
        if catalog.get("state") != "observed":
            problems.append({"key": f"catalog:{harness}", "severity": "warning", "code": "observation_unreadable",
                             "summary": f"The {harness} model catalog could not be read: {catalog.get('reason', '?')}"[:280],
                             "action": "Families served by this harness keep their registry model until the next "
                                       "readable pass; check the harness binary and its login."})
            continue
        unusable = sorted({h["to"] for h in catalog.get("hints", []) if h["to"] not in catalog["models"]})
        if unusable:
            problems.append({"key": f"unusable:{harness}", "severity": "warning", "code": "invalid_request",
                             "summary": f"{harness} points to {', '.join(unusable)}, which this client cannot use.",
                             "action": "Upgrade the harness client (harness currency) so the newer model is "
                                       "listed; the next pass then moves the family."})
    for harness, row in sorted(((currency or {}).get("behind") or {}).items()):
        if any(f.get("harness") == harness for f in families.values()):
            problems.append({"key": f"client:{harness}:{row['latest']}", "severity": "warning",
                             "code": "observation_stale",
                             "summary": f"{harness} {row['installed']} is behind release {row['latest']}; newer "
                                        f"models may need the newer client.",
                             "action": "Qualify and upgrade the harness client; the daily model pass then moves "
                                       "its families to any newly listed model."})
    updated = dict(registry, families=families)
    if moves:
        updated["updated_at"] = _now()
    return updated, moves, problems, unobserved


def currency_behind(path):
    """Harnesses the preventive SysOps currency pass observed behind their release, on this host."""
    try:
        data = json.loads(Path(path).expanduser().read_text())
    except (OSError, ValueError):
        return {}
    behind = {}
    for target in (data.get("targets") or {}).values():
        for name, row in (target.get("tools") or {}).items():
            latest = (data.get("releases") or {}).get(name, {}).get("version")
            if row.get("comparison") in ("qualification-required", "patched-candidate") and latest:
                behind.setdefault(name, {"installed": row.get("version"), "latest": latest})
    return {"behind": behind}


# ---------------------------------------------------------------- pins

def _toml_key_line(key):
    return re.compile(r'^(\s*"?%s"?\s*=\s*)"([^"]*)"(.*)$' % re.escape(key))


def read_pin(text, pin):
    if "pointer" in pin:
        node = json.loads(text)
        for part in pin["pointer"].strip("/").split("/"):
            node = node[int(part)] if isinstance(node, list) else node[part]
        return node
    table, matcher, current = pin.get("table"), _toml_key_line(pin["key"]), None
    for line in text.splitlines():
        header = re.match(r"^\s*\[+\s*\"?([^\]\"]+)\"?\s*\]+", line)
        if header:
            current = header.group(1)
            continue
        if current == table and (match := matcher.match(line)):
            return match.group(2)
    return None


def write_pin(text, pin, value):
    if "pointer" in pin:
        data = json.loads(text)
        node, parts = data, pin["pointer"].strip("/").split("/")
        for part in parts[:-1]:
            node = node[int(part)] if isinstance(node, list) else node[part]
        last = parts[-1]
        node[int(last) if isinstance(node, list) else last] = value
        return json.dumps(data, indent=2) + "\n"
    table, matcher, current, out, done = pin.get("table"), _toml_key_line(pin["key"]), None, [], False
    for line in text.splitlines(keepends=True):
        header = re.match(r"^\s*\[+\s*\"?([^\]\"]+)\"?\s*\]+", line)
        if header:
            current = header.group(1)
        elif not done and current == table and (match := matcher.match(line.rstrip("\n"))):
            line = f'{match.group(1)}"{value}"{match.group(3)}' + ("\n" if line.endswith("\n") else "")
            done = True
        out.append(line)
    if not done:
        raise KeyError(f"pin key {pin['key']} not found")
    return "".join(out)


def pin_value(registry, pin):
    family = registry["families"][pin["family"]]
    if pin.get("form") == "family":
        return pin["family"]
    if pin.get("form") == "alias" and family.get("alias"):
        return family["alias"]
    return family["model"]


def apply_pins(registry, pins, state_dir, stamp, dry_run=False, release=None):
    results = []
    for pin in pins:
        path = _expand(pin["path"], release)
        try:
            text = path.read_text()
            current, wanted = read_pin(text, pin), pin_value(registry, pin)
            if current == wanted:
                results.append({"path": str(path), "state": "current", "value": current})
                continue
            if current and current.startswith("pin:"):
                results.append({"path": str(path), "state": "exact_pin_kept", "value": current})
                continue
            row = {"path": str(path), "state": "would_update" if dry_run else "updated",
                   "from": current, "to": wanted}
            if not dry_run:
                row["backup"] = backup(path, state_dir, stamp)
                atomic_write(path, write_pin(text, pin, wanted))
            results.append(row)
        except Exception as error:  # noqa: BLE001 - reported per pin
            results.append({"path": str(path), "state": "failed", "reason": f"{type(error).__name__}: {error}"[:200]})
    return results


# ---------------------------------------------------------------- fleet

BODY_APPLY = r"""
import json, os, pwd, re, shutil, sys, time
request = json.loads(sys.stdin.read())
user = pwd.getpwnam(request["user"])
def own(path):
    os.chown(path, user.pw_uid, user.pw_gid)
out = {"registry": None, "pins": []}
target = os.path.join(user.pw_dir, ".config/daimon-models/registry.toml")
os.makedirs(os.path.dirname(target), exist_ok=True)
own(os.path.dirname(target))
previous = open(target).read() if os.path.exists(target) else None
if previous != request["registry"]:
    if previous is not None:
        shutil.copy2(target, target + ".before-" + request["stamp"])
    tmp = target + ".tmp"
    open(tmp, "w").write(request["registry"]); os.chmod(tmp, 0o644); own(tmp); os.replace(tmp, target)
    out["registry"] = "updated"
else:
    out["registry"] = "current"
for pin in request["pins"]:
    path = pin["path"]
    try:
        text = open(path).read()
    except OSError as error:
        out["pins"].append({"path": path, "state": "absent" if isinstance(error, FileNotFoundError) else "failed"}); continue
    matcher = re.compile(r'^(\s*"?%s"?\s*=\s*)"([^"]*)"(.*)$' % re.escape(pin["key"]))
    lines, table, done, old = text.splitlines(keepends=True), None, False, None
    for i, line in enumerate(lines):
        header = re.match(r'^\s*\[+\s*"?([^\]"]+)"?\s*\]+', line)
        if header:
            table = header.group(1); continue
        m = matcher.match(line.rstrip("\n"))
        if table == pin.get("table") and m and not done:
            old = m.group(2); done = True
            if old != pin["value"] and not old.startswith("pin:"):
                lines[i] = m.group(1) + '"' + pin["value"] + '"' + m.group(3) + ("\n" if line.endswith("\n") else "")
    if not done or old == pin["value"] or (old or "").startswith("pin:"):
        out["pins"].append({"path": path, "state": "current" if done else "key_absent", "value": old}); continue
    stat = os.stat(path)
    shutil.copy2(path, path + ".before-model-" + request["stamp"])
    tmp = path + ".tmp"
    open(tmp, "w").write("".join(lines)); os.chmod(tmp, stat.st_mode & 0o777)
    os.chown(tmp, stat.st_uid, stat.st_gid); os.replace(tmp, path)
    out["pins"].append({"path": path, "state": "updated", "from": old, "to": pin["value"]})
print(json.dumps(out))
"""


def fleet_bodies(deploy_config):
    if not deploy_config:
        return []
    path = Path(deploy_config).expanduser()
    if not path.is_file():
        return []
    return (tomllib.loads(path.read_text()).get("fleet") or {}).get("bodies") or []


def route_argv(body, argv):
    inner = [*body.get("command", []), *map(str, argv)]
    if body.get("ssh"):
        return ["ssh", *body["ssh"], shlex.join(inner)]
    return inner


def propagate(registry_text, registry, bodies, fleet_pins, stamp, dry_run=False, route=None):
    route = route or (lambda body, argv, stdin: subprocess.run(
        route_argv(body, argv), input=stdin, capture_output=True, text=True, timeout=120))
    results = {}
    for body in bodies:
        if body.get("hold"):
            results[body["name"]] = {"state": "held"}
            continue
        pins = [{"path": p["path"], "key": p["key"], "table": p.get("table"), "value": pin_value(registry, p)}
                for p in fleet_pins if p.get("bodies", ["*"]) == ["*"] or body["name"] in p.get("bodies", [])]
        if dry_run:
            results[body["name"]] = {"state": "would_propagate", "pins": pins}
            continue
        request = json.dumps({"user": body.get("service_user", "agent"), "registry": registry_text,
                              "pins": pins, "stamp": stamp})
        try:
            done = route(body, ["/usr/bin/python3", "-c", BODY_APPLY], request)
            if done.returncode != 0:
                raise RuntimeError(done.stderr.strip()[-200:] or f"exit {done.returncode}")
            results[body["name"]] = {"state": "propagated", **json.loads(done.stdout.strip().splitlines()[-1])}
        except Exception as error:  # noqa: BLE001 - reported per body
            results[body["name"]] = {"state": "failed", "reason": f"{type(error).__name__}: {error}"[:200]}
    return results


# ---------------------------------------------------------------- alerts

def alerts_publisher(config_path, release):
    """The existing daimon-alerts producer binding, as the fleet pass uses it."""
    sys.path.insert(0, str(release))
    from dashboard.alerts import Client, identifier
    from dashboard.alerts_contract import validate as validate_incident
    from dashboard.private_state import read_json as private_json
    config = private_json(Path(config_path).expanduser())

    def publish(value):
        value = {**value, "producer_id": config["producer_id"], "receiving_scope": config["receiving_scope"],
                 "resource_ref": config["resource_ref"]}
        validate_incident(value, "IncidentInput")
        for key in ("producer_id", "receiving_scope", "resource_ref"):
            if identifier(value[key]) != identifier(config[key]):
                raise ValueError("projection_binding_changed")
        return Client(config).call("PUT", "/v1/incidents/" + value["producer_id"] + "/" + value["incident_id"],
                                   "Acceptance", value)
    return publish


def _incident_id(key):
    return "model-registry-" + hashlib.sha256(key.encode()).hexdigest()[:16]


def reconcile_alerts(problems, state, publish, clock=lambda: int(time.time())):
    """Open or update an incident per problem; resolve the ones no longer observed."""
    incidents, published, failures = state.setdefault("incidents", {}), [], []
    seen = {p["key"] for p in problems}
    for problem in problems:
        open_ = incidents.get(problem["key"])
        if open_ and open_["summary"] == problem["summary"]:
            continue
        incident = open_["incident_id"] if open_ else _incident_id(problem["key"])
        revision = open_["revision"] + 1 if open_ else 1
        value = {"schema": "daimon-alerts/v1", "incident_id": incident, "operation_id": incident,
                 "revision": revision, "phase": PRODUCER_PHASE, "severity": problem["severity"],
                 "problem_code": problem["code"], "summary": problem["summary"][:280],
                 "action": problem["action"][:500], "source_at": open_["source_at"] if open_ else clock(),
                 "updated_at": clock(), "processing_state": "open", "work_preserved": True}
        try:
            publish(value)
            incidents[problem["key"]] = {"incident_id": incident, "revision": revision,
                                         "summary": problem["summary"], "source_at": value["source_at"],
                                         "payload": value}
            published.append(f"{problem['key']}:open")
        except Exception as error:  # noqa: BLE001 - retried next run
            failures.append(f"{problem['key']}: {type(error).__name__}")
    for key in sorted(set(incidents) - seen):
        open_ = incidents[key]
        value = dict(open_["payload"], revision=open_["revision"] + 1, updated_at=clock(),
                     processing_state="resolved", severity="info",
                     summary=f"Resolved: {open_['summary']}"[:280])
        try:
            publish(value)
            incidents.pop(key)
            published.append(f"{key}:resolved")
        except Exception as error:  # noqa: BLE001
            failures.append(f"{key}: {type(error).__name__}")
    return published, failures


# ---------------------------------------------------------------- commands

def load_config(path):
    config = tomllib.loads(Path(path).expanduser().read_text())
    config["registry"] = str(_expand(config.get("registry", "~/.config/daimon-models/registry.toml")))
    config["state_dir"] = str(_expand(config.get("state_dir", "~/.local/state/daimon-models")))
    return config


def _read_state(state_dir):
    try:
        return json.loads((Path(state_dir) / "state.json").read_text())
    except (OSError, ValueError):
        return {}


def _write_state(state_dir, state):
    path = Path(state_dir) / "state.json"
    path.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
    temporary = path.with_name("state.json.tmp")
    temporary.write_text(json.dumps(state, indent=1, sort_keys=True) + "\n")
    temporary.chmod(0o600)
    os.replace(temporary, path)


def update(config, *, dry_run=False, fleet=True, alerts=True, runner=_run, route=None, publish=None):
    release = Path(config["release"]).resolve() if config.get("release") else None
    stamp = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    registry = load_registry(config["registry"])
    catalogs = observe(config, release, runner)
    currency = currency_behind(config["harness_currency"]) if config.get("harness_currency") else None
    updated, moves, problems, unobserved = plan(registry, catalogs, currency)
    text = dump_registry(updated)
    host = Path(config["registry"])
    registry_state = "current"
    if not host.is_file() or host.read_text() != text:
        registry_state = "would_write" if dry_run else "written"
        if not dry_run:
            if host.is_file():
                backup(host, config["state_dir"], stamp)
            atomic_write(host, text)
    identity = config.get("identity_first") or {}
    if identity.get("directory"):
        directory = _expand(identity["directory"], release)
        reviewed = {re.sub(r"^codex-[^-]+-", "", p.stem) for p in directory.glob("codex-*.md")}
        for name in identity.get("families", []):
            model = updated["families"].get(name, {}).get("model")
            if model and model not in reviewed:
                problems.append({"key": f"identity:{name}:{model}", "severity": "warning", "code": "invalid_request",
                                 "summary": f"{name} now resolves to {model}, which has no reviewed identity-first "
                                            f"Codex appendix; those topics get the identity appended instead.",
                                 "action": "Add adapters/codex/identity-first/codex-<version>-" + model +
                                           ".md (and its source.json) in a Gateway release."})
    pins = apply_pins(updated, config.get("pins", []), config["state_dir"], stamp, dry_run, release)
    for row in pins:
        if row["state"] == "failed":
            problems.append({"key": f"pin:{row['path']}", "severity": "warning", "code": "invalid_request",
                             "summary": f"Model pin {row['path']} could not be updated: {row['reason']}"[:280],
                             "action": "Check the file and its pin entry in the model routine configuration."})
    bodies = {}
    if fleet:
        bodies = propagate(text, updated, fleet_bodies(config.get("deploy_config")),
                           (config.get("fleet") or {}).get("pins", []), stamp, dry_run, route)
        for name, row in bodies.items():
            if row["state"] == "failed":
                problems.append({"key": f"body:{name}", "severity": "warning", "code": "transport_error",
                                 "summary": f"Fleet body {name} did not receive the model registry: {row['reason']}"[:280],
                                 "action": "Check the body's maintenance route; the next daily pass retries it."})
    state = _read_state(config["state_dir"])
    published, failures = [], []
    if alerts and not dry_run and config.get("alerts"):
        try:
            publish = publish or alerts_publisher(config["alerts"], release)
            published, failures = reconcile_alerts(problems, state, publish)
        except Exception as error:  # noqa: BLE001 - reported in the receipt
            failures.append(f"publisher: {type(error).__name__}: {error}"[:200])
    report = {"schema": "daimon.model-registry.run/v1", "at": _now(), "dry_run": dry_run,
              "registry": {"path": str(host), "state": registry_state},
              "families": {n: f["model"] for n, f in sorted(updated["families"].items())},
              "moves": moves, "unobserved": unobserved,
              "catalogs": {h: {k: v for k, v in c.items() if k in ("state", "reason", "models", "hints")}
                           for h, c in catalogs.items()},
              "pins": pins, "bodies": bodies, "problems": problems,
              "alerts": {"published": published, "failures": failures}}
    if not dry_run:
        state["last_run"] = report
        _write_state(config["state_dir"], state)
    return report


def migrate(config, *, apply=False, revert=False):
    """Rewrite existing pinned values to their family once (gateway template,
    native Codex profiles, idle journal rows). Requires a serving release that
    resolves families (it ships deploy/models/registry.toml). REVERT writes the
    families' current concrete models back, before rolling back to a release
    that cannot resolve families."""
    release = Path(config["release"]).resolve() if config.get("release") else None
    if not revert and (not release or not (release / "deploy/models/registry.toml").is_file()):
        return {"state": "refused", "reason": "serving release does not resolve model families yet"}
    registry = load_registry(config["registry"])

    def target(value, family=None):
        if not value or value.startswith("pin:"):
            return None
        if revert:
            return registry["families"][value]["model"] if value in registry["families"] else None
        family = family or family_of(registry, value)
        return family if family and family != value and not is_family(value) else None
    stamp = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%dT%H%M%SZ") + "-migrate"
    spec = config.get("migrate") or {}
    changes = []
    for pin in spec.get("templates", []):
        path = _expand(pin["path"])
        text = path.read_text()
        current = read_pin(text, pin)
        family = target(current, pin.get("family"))
        if not family:
            continue
        changes.append({"path": str(path), "key": pin["key"], "from": current, "to": family})
        if apply:
            backup(path, config["state_dir"], stamp)
            atomic_write(path, write_pin(text, {**pin}, family))
    for profile in spec.get("codex_profiles", []):
        path = _expand(profile)
        text = path.read_text()
        for pin in ({"key": "model"}, {"key": "default_subagent_model", "table": "agents"}):
            current = read_pin(text, pin)
            family = target(current)
            if not family:
                continue
            changes.append({"path": str(path), "key": pin["key"], "from": current, "to": family})
            text = write_pin(text, pin, family)
        if apply and any(c["path"] == str(path) for c in changes):
            backup(path, config["state_dir"], stamp)
            atomic_write(path, text)
    rows = []
    if spec.get("journal"):
        journal = _expand(spec["journal"])
        db = sqlite3.connect(f"file:{journal}?mode={'rw' if apply else 'ro'}", uri=True, timeout=10)
        try:
            for row_id, model in db.execute(
                    "SELECT id, model FROM sessions WHERE model IS NOT NULL AND busy = 0 ORDER BY id").fetchall():
                family = target(model)
                if family:
                    rows.append({"id": row_id, "from": model, "to": family})
            if apply and rows:
                shutil.copy2(journal, Path(config["state_dir"]) / f"journal-{stamp}.sqlite3")
                with db:
                    for row in rows:
                        db.execute("UPDATE sessions SET model = ? WHERE id = ? AND model = ? AND busy = 0",
                                   (row["to"], row["id"], row["from"]))
        finally:
            db.close()
    return {"state": ("reverted" if revert else "applied") if apply else "planned",
            "files": changes, "journal_rows": rows}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    sub = parser.add_subparsers(dest="command", required=True)
    one = sub.add_parser("resolve")
    one.add_argument("value")
    one.add_argument("--registry", default=os.environ.get("DAIMON_MODEL_REGISTRY",
                                                          "~/.config/daimon-models/registry.toml"))
    run = sub.add_parser("update")
    run.add_argument("--config", required=True)
    run.add_argument("--dry-run", action="store_true")
    run.add_argument("--no-fleet", action="store_true")
    run.add_argument("--no-alerts", action="store_true")
    mig = sub.add_parser("migrate")
    mig.add_argument("--config", required=True)
    mig.add_argument("--apply", action="store_true")
    mig.add_argument("--revert", action="store_true")
    args = parser.parse_args(argv)
    if args.command == "resolve":
        print(resolve(load_registry(os.path.expanduser(args.registry)), args.value))
        return 0
    config = load_config(args.config)
    if args.command == "update":
        report = update(config, dry_run=args.dry_run, fleet=not args.no_fleet, alerts=not args.no_alerts)
        summary = {k: report[k] for k in ("registry", "families", "moves", "unobserved", "problems", "alerts")}
        summary["pins"] = {p["path"]: p["state"] for p in report["pins"]}
        summary["bodies"] = {n: b["state"] for n, b in report["bodies"].items()}
        print(json.dumps(summary, indent=1))
        return 0
    print(json.dumps(migrate(config, apply=args.apply, revert=args.revert), indent=1))
    return 0


if __name__ == "__main__":
    sys.exit(main())
