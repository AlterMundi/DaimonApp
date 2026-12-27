#!/usr/bin/env python3
"""Tests for scripts/model_registry.py: resolution, the daily update routine,
pins, fleet propagation, alerts and the one-time migration. No harness, network
or model call: catalogs, routes and the alerts producer are fixtures."""
import json
import sqlite3
import subprocess
import sys
import tempfile
import tomllib
import unittest
from pathlib import Path
from types import SimpleNamespace

sys.path.insert(0, str(Path(__file__).resolve().parent))
import model_registry as mr  # noqa: E402

CODEX = {"models": [
    {"slug": "gpt-6.3-astra", "visibility": "list", "supported_reasoning_levels": [{"effort": e} for e in ("low", "medium", "high", "xhigh")]},
    {"slug": "gpt-6.2-astra", "visibility": "list", "supported_reasoning_levels": [{"effort": e} for e in ("low", "medium", "high")]},
    {"slug": "gpt-6.2-sol", "visibility": "list", "supported_reasoning_levels": [{"effort": e} for e in ("low", "medium", "high", "xhigh")]},
    {"slug": "gpt-6.1-terra", "visibility": "list", "supported_reasoning_levels": [{"effort": "medium"}]},
    {"slug": "gpt-6-luna", "visibility": "list", "supported_reasoning_levels": [{"effort": "low"}]},
    {"slug": "gpt-6.4-sol", "visibility": "hide", "supported_reasoning_levels": []},
    {"slug": "gpt-5.6-sol", "visibility": "hide", "upgrade": {"model": "gpt-6.2-sol"}},
    {"slug": "gpt-6.1-sol", "visibility": "list", "upgrade": {"model": "gpt-6.5-sol"}},
]}
CLAUDE = [{"value": "opus", "resolved": "claude-opus-5-6", "efforts": ["low", "high"]},
          {"value": "sonnet", "resolved": "claude-sonnet-5-5", "efforts": ["low"]},
          {"value": "haiku", "resolved": "claude-haiku-5-5", "efforts": ["low"]},
          {"value": "claude-fable-5-3[1m]", "resolved": "claude-fable-5-3", "efforts": ["low"]}]


def runner(command, timeout):
    if command[-2:] == ["debug", "models"]:
        return json.dumps(CODEX)
    if "--observe-models" in command:
        return json.dumps(CLAUDE)
    raise RuntimeError("unknown harness")


class Fixture(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.release = self.tmp / "release"
        (self.release / "deploy/models").mkdir(parents=True)
        (self.release / "deploy/models/registry.toml").write_text(mr.SHIPPED.read_text())
        self.codex_config = self.tmp / "codex-config.toml"
        self.codex_config.write_text('web_search = "live"\n"model" = "gpt-6.1-sol"\n["projects"]\nmodel = "keep"\n')
        self.claude_profile = self.tmp / "claude.json"
        self.claude_profile.write_text(json.dumps({"model": "opus", "topicModels": [
            {"topicId": "63", "model": "opus"}, {"topicId": "78", "model": "claude-fable-5-2"}]}))
        self.config = {
            "registry": str(self.tmp / "host/registry.toml"), "state_dir": str(self.tmp / "state"),
            "release": str(self.release),
            "observe": {"codex": {"command": ["codex", "debug", "models"]},
                        "claude": {"command": ["node", "@RELEASE@/w.mjs", "--observe-models", "p.json"]},
                        "qwen": {"file": str(self.tmp / "missing-qwen.json")}},
            "pins": [{"path": str(self.codex_config), "key": "model", "family": "openai:sol"},
                     {"path": str(self.claude_profile), "pointer": "/topicModels/1/model", "family": "anthropic:fable"},
                     {"path": str(self.claude_profile), "pointer": "/model", "family": "anthropic:opus", "form": "alias"}],
        }


class Resolution(unittest.TestCase):
    def setUp(self):
        self.registry = mr.load_registry(None)

    def test_families_resolve_and_unknown_families_fail(self):
        self.assertEqual(mr.resolve(self.registry, "openai:sol"), self.registry["families"]["openai:sol"]["model"])
        with self.assertRaises(KeyError):
            mr.resolve(self.registry, "openai:nova")

    def test_lineage_pins_follow_newer_registry_models_only(self):
        registry = json.loads(json.dumps(self.registry))
        registry["families"]["openai:sol"]["model"] = "gpt-6.3-sol"
        self.assertEqual(mr.resolve(registry, "gpt-6.2-sol"), "gpt-6.3-sol")
        self.assertEqual(mr.resolve(registry, "gpt-6.10-sol"), "gpt-6.10-sol")
        self.assertEqual(mr.resolve(registry, "pin:gpt-6.1-sol"), "gpt-6.1-sol")
        self.assertEqual(mr.resolve(registry, "opus"), "opus")
        self.assertEqual(mr.family_of(registry, "gpt-6.2-astra"), "openai:astra")
        self.assertIsNone(mr.family_of(registry, "fixture-model"))

    def test_shipped_registry_matches_the_gateway_contract(self):
        self.assertEqual(self.registry["schema"], "daimon.model-registry/v1")
        for name in ("openai:sol", "openai:astra", "openai:terra", "anthropic:opus", "anthropic:sonnet"):
            self.assertIn(name, self.registry["families"])
        self.assertEqual(tomllib.loads(mr.dump_registry(self.registry))["families"], self.registry["families"])

    def test_host_registry_overrides_per_family(self):
        with tempfile.TemporaryDirectory() as tmp:
            host = Path(tmp) / "registry.toml"
            registry = json.loads(json.dumps(self.registry))
            registry["families"] = {"openai:sol": dict(registry["families"]["openai:sol"], model="gpt-6.9-sol")}
            host.write_text(mr.dump_registry(registry))
            merged = mr.load_registry(host)
            self.assertEqual(merged["families"]["openai:sol"]["model"], "gpt-6.9-sol")
            self.assertEqual(merged["families"]["openai:astra"], self.registry["families"]["openai:astra"])

    def test_invalid_registry_refused(self):
        bad = dict(self.registry, families={"openai:sol": {"model": "gpt-6.2-astra", "match": "^gpt-(\\d+)-sol$"}})
        with self.assertRaises(ValueError):
            mr.validate(bad)


class Plan(unittest.TestCase):
    def test_moves_to_newest_listed_model_and_reports_problems(self):
        registry = mr.load_registry(None)
        registry["families"]["openai:astra"]["model"] = "gpt-6.2-astra"   # a family one version behind the catalog
        catalogs = {"codex": {"state": "observed", **mr.parse_codex(json.dumps(CODEX))},
                    "claude": {"state": "observed", **mr.parse_claude(json.dumps(CLAUDE))},
                    "qwen": {"state": "unavailable", "reason": "missing"}}
        updated, moves, problems, unobserved = mr.plan(registry, catalogs,
                                                       {"behind": {"codex": {"installed": "0.167.0", "latest": "0.177.4"}}})
        moved = {m["family"]: m["to"] for m in moves}
        self.assertEqual(moved["openai:astra"], "gpt-6.3-astra")          # newer, efforts superset
        self.assertNotIn("openai:sol", moved)                              # hidden 6.4 is not usable
        self.assertEqual(moved["anthropic:opus"], "claude-opus-5-6")
        self.assertEqual(moved["anthropic:fable"], "claude-fable-5-3")
        self.assertEqual(updated["families"]["openai:astra"]["previous"], "gpt-6.2-astra")
        self.assertIn("qwen:max", unobserved)
        keys = {p["key"] for p in problems}
        self.assertIn("unusable:codex", keys)                              # upgrade hint to unlisted gpt-6.5-sol
        self.assertIn("client:codex:0.177.4", keys)
        self.assertIn("catalog:qwen", keys)
        self.assertNotIn("unresolved:openai:sol", keys)

    def test_effort_regression_holds_the_family(self):
        registry = mr.load_registry(None)
        catalog = {"state": "observed", "models": ["gpt-6.2-sol", "gpt-6.3-sol"], "hints": [],
                   "efforts": {"gpt-6.2-sol": ["low", "xhigh"], "gpt-6.3-sol": ["low"]}}
        updated, moves, problems, _ = mr.plan(registry, {"codex": catalog})
        self.assertEqual(updated["families"]["openai:sol"]["model"], registry["families"]["openai:sol"]["model"])
        self.assertIn("efforts:openai:sol", {p["key"] for p in problems})

    def test_family_without_any_model_alerts(self):
        registry = mr.load_registry(None)
        catalog = {"state": "observed", "models": ["gpt-6.2-sol"], "hints": [], "efforts": {}}
        _, _, problems, _ = mr.plan(registry, {"codex": catalog})
        unresolved = {p["key"]: p for p in problems if p["key"].startswith("unresolved:")}
        self.assertIn("unresolved:openai:astra", unresolved)
        self.assertEqual(unresolved["unresolved:openai:astra"]["code"], "dispatch_unresolved")

    def test_missing_current_model_falls_back_with_an_alert(self):
        registry = mr.load_registry(None)
        registry["families"]["openai:sol"]["model"] = "gpt-6.3-sol"
        catalog = {"state": "observed", "models": ["gpt-6.2-sol"], "hints": [], "efforts": {}}
        updated, _, problems, _ = mr.plan(registry, {"codex": catalog})
        self.assertEqual(updated["families"]["openai:sol"]["model"], "gpt-6.2-sol")
        self.assertIn("regressed:openai:sol", {p["key"] for p in problems})

    def test_an_alias_pointing_older_keeps_the_family(self):
        registry = mr.load_registry(None)
        registry["families"]["anthropic:opus"]["model"] = "claude-opus-5-6"
        catalog = mr.parse_claude(json.dumps([{"value": "opus", "resolved": "claude-opus-5-5", "efforts": ["low"]}]))
        catalog["state"] = "observed"
        updated, moves, problems, _ = mr.plan(registry, {"claude": catalog})
        self.assertEqual(updated["families"]["anthropic:opus"]["model"], "claude-opus-5-6")
        self.assertNotIn("anthropic:opus", {m["family"] for m in moves})
        self.assertNotIn("regressed:anthropic:opus", {p["key"] for p in problems})

    def test_an_alias_pointing_newer_still_moves_the_family(self):
        registry = mr.load_registry(None)
        registry["families"]["anthropic:opus"]["model"] = "claude-opus-5-5"
        catalog = mr.parse_claude(json.dumps([{"value": "opus", "resolved": "claude-opus-5-6", "efforts": ["low"]}]))
        catalog["state"] = "observed"
        updated, _, _, _ = mr.plan(registry, {"claude": catalog})
        self.assertEqual(updated["families"]["anthropic:opus"]["model"], "claude-opus-5-6")


class Pins(unittest.TestCase):
    def test_toml_and_json_pins(self):
        text = 'a = 1\n"model" = "gpt-6.1-sol" # keep\n[agents]\ndefault_subagent_model = "gpt-6-terra"\n[x]\nmodel = "z"\n'
        self.assertEqual(mr.read_pin(text, {"key": "model"}), "gpt-6.1-sol")
        self.assertEqual(mr.read_pin(text, {"key": "default_subagent_model", "table": "agents"}), "gpt-6-terra")
        out = mr.write_pin(text, {"key": "model"}, "gpt-6.2-sol")
        self.assertIn('"model" = "gpt-6.2-sol" # keep', out)
        self.assertIn('model = "z"', out)
        data = json.dumps({"topicModels": [{"model": "a"}, {"model": "b"}]})
        self.assertEqual(mr.read_pin(data, {"pointer": "/topicModels/1/model"}), "b")
        self.assertEqual(json.loads(mr.write_pin(data, {"pointer": "/topicModels/1/model"}, "c"))["topicModels"][1]["model"], "c")
        with self.assertRaises(KeyError):
            mr.write_pin(text, {"key": "absent"}, "x")


class Update(Fixture):
    def test_update_writes_registry_pins_backups_fleet_and_alerts(self):
        routed, published = [], []

        def route(body, argv, stdin):
            routed.append((body["name"], json.loads(stdin)))
            return SimpleNamespace(returncode=0, stdout=json.dumps({"registry": "updated", "pins": []}), stderr="")

        deploy = self.tmp / "daimon-deploy.toml"
        deploy.write_text('[fleet]\n[[fleet.bodies]]\nname = "oliva"\ncommand = ["true"]\n'
                          '[[fleet.bodies]]\nname = "held"\nhold = true\n')
        self.config.update(deploy_config=str(deploy), alerts="unused",
                           fleet={"pins": [{"path": "/home/agent/.codex/config.toml", "key": "model",
                                            "family": "openai:sol"}]})
        report = mr.update(self.config, runner=runner, route=route, publish=published.append)
        host = mr.load_registry(self.config["registry"])
        self.assertEqual(host["families"]["openai:astra"]["model"], "gpt-6.3-astra")
        self.assertEqual(json.loads(self.claude_profile.read_text())["topicModels"][1]["model"], "claude-fable-5-3")
        self.assertEqual(json.loads(self.claude_profile.read_text())["model"], "opus")
        self.assertIn('"model" = "gpt-6.2-sol"', self.codex_config.read_text())
        self.assertIn('model = "keep"', self.codex_config.read_text())
        self.assertTrue(all(Path(p["backup"]).is_file() for p in report["pins"] if p["state"] == "updated"))
        self.assertEqual([name for name, _ in routed], ["oliva"])
        self.assertEqual(routed[0][1]["pins"][0]["value"], "gpt-6.2-sol")
        self.assertEqual(report["bodies"]["held"]["state"], "held")
        self.assertTrue(any(v["phase"] == "model_registry" and v["processing_state"] == "open" for v in published))
        # A second pass with the same observations publishes nothing new and changes nothing.
        before = len(published)
        again = mr.update(self.config, runner=runner, route=route, publish=published.append)
        self.assertEqual(again["moves"], [])
        self.assertEqual(again["registry"]["state"], "current")
        self.assertEqual(len(published), before)
        # When the qwen catalog becomes readable, its incident is resolved.
        qwen = self.tmp / "missing-qwen.json"
        qwen.write_text(json.dumps({"modelProviders": {"openai": [{"id": "qwen4-max"}]}}))
        mr.update(self.config, runner=runner, route=route, publish=published.append)
        self.assertTrue(any(v["processing_state"] == "resolved" for v in published[before:]))

    def test_identity_first_appendix_gap_alerts(self):
        directory = self.release / "adapters/codex/identity-first"
        directory.mkdir(parents=True)
        (directory / "codex-0.167.0-gpt-6.2-sol.md").write_text("appendix")
        self.config["identity_first"] = {"directory": "@RELEASE@/adapters/codex/identity-first",
                                         "families": ["openai:sol", "openai:astra"]}
        report = mr.update(self.config, dry_run=True, fleet=False, runner=runner)
        keys = {p["key"] for p in report["problems"]}
        self.assertIn("identity:openai:astra:gpt-6.3-astra", keys)
        self.assertFalse(any(k.startswith("identity:openai:sol") for k in keys))

    def test_dry_run_changes_nothing(self):
        before = self.codex_config.read_text()
        report = mr.update(self.config, dry_run=True, fleet=False, runner=runner)
        self.assertEqual(report["registry"]["state"], "would_write")
        self.assertFalse(Path(self.config["registry"]).exists())
        self.assertEqual(self.codex_config.read_text(), before)

    def test_body_apply_script_rewrites_only_concrete_pins(self):
        body = self.tmp / "body"
        body.mkdir()
        config = body / "config.toml"
        config.write_text('"model" = "gpt-6.1-sol"\n[profiles.x]\nmodel = "other"\n')
        exact = body / "exact.toml"
        exact.write_text('model = "pin:gpt-6.1-sol"\n')
        import getpass
        request = {"user": getpass.getuser(), "registry": "schema = 'x'\n", "stamp": "T",
                   "pins": [{"path": str(config), "key": "model", "table": None, "value": "gpt-6.2-sol"},
                            {"path": str(exact), "key": "model", "table": None, "value": "gpt-6.2-sol"},
                            {"path": str(body / "absent.toml"), "key": "model", "table": None, "value": "v"}]}
        import os
        env = dict(os.environ, HOME=str(body))
        script = mr.BODY_APPLY.replace('os.path.join(user.pw_dir', 'os.path.join(os.environ["HOME"]')
        out = subprocess.run([sys.executable, "-c", script], input=json.dumps(request), capture_output=True,
                             text=True, env=env, check=True)
        result = json.loads(out.stdout)
        self.assertEqual([p["state"] for p in result["pins"]], ["updated", "current", "absent"])
        self.assertIn('"model" = "gpt-6.2-sol"', config.read_text())
        self.assertIn('model = "other"', config.read_text())
        self.assertEqual(exact.read_text(), 'model = "pin:gpt-6.1-sol"\n')
        self.assertTrue((body / ".config/daimon-models/registry.toml").is_file())


class Migrate(Fixture):
    def test_migrate_requires_a_family_resolving_release(self):
        self.config["release"] = str(self.tmp / "old-release")
        (self.tmp / "old-release").mkdir()
        self.assertEqual(mr.migrate(self.config, apply=True)["state"], "refused")

    def test_migrate_rewrites_templates_profiles_and_idle_rows_once(self):
        template = self.tmp / "gateway.toml.in"
        template.write_text('[codex]\ndefault_model = "gpt-6.2-sol"\n[interaction]\nobserver_model = "gpt-6.2-sol"\n')
        profile = self.tmp / "sabio-astra.config.toml"
        profile.write_text('model = "gpt-6.2-astra"\nmodel_provider = "openai"\n[agents]\n'
                           'default_subagent_model = "gpt-6.1-terra"\n')
        journal = self.tmp / "telegram.sqlite3"
        db = sqlite3.connect(journal)
        db.execute("CREATE TABLE sessions (id INTEGER PRIMARY KEY, model TEXT, busy INTEGER NOT NULL DEFAULT 0)")
        db.executemany("INSERT INTO sessions VALUES (?,?,?)", [(1, "gpt-6.2-sol", 0), (2, "gpt-6.2-astra", 0),
                                                               (3, None, 0), (4, "gpt-6.2-sol", 1),
                                                               (5, "pin:gpt-6.1-sol", 0), (6, "fixture", 0)])
        db.commit()
        db.close()
        Path(self.config["state_dir"]).mkdir(parents=True)
        self.config["migrate"] = {"journal": str(journal), "codex_profiles": [str(profile)],
                                  "templates": [{"path": str(template), "table": "codex", "key": "default_model"},
                                                {"path": str(template), "table": "interaction", "key": "observer_model"}]}
        planned = mr.migrate(self.config)
        self.assertEqual(planned["state"], "planned")
        self.assertIn('"gpt-6.2-sol"', template.read_text())
        applied = mr.migrate(self.config, apply=True)
        self.assertEqual(len(applied["journal_rows"]), 2)
        self.assertIn('default_model = "openai:sol"', template.read_text())
        self.assertIn('observer_model = "openai:sol"', template.read_text())
        self.assertIn('model = "openai:astra"', profile.read_text())
        self.assertIn('default_subagent_model = "openai:terra"', profile.read_text())
        rows = dict(sqlite3.connect(journal).execute("SELECT id, model FROM sessions"))
        self.assertEqual(rows, {1: "openai:sol", 2: "openai:astra", 3: None, 4: "gpt-6.2-sol",
                                5: "pin:gpt-6.1-sol", 6: "fixture"})
        again = mr.migrate(self.config, apply=True)
        self.assertEqual((again["files"], again["journal_rows"]), ([], []))
        # Before a rollback to a release without families, revert writes concrete models back.
        self.config["release"] = str(self.tmp / "old-release")
        reverted = mr.migrate(self.config, apply=True, revert=True)
        self.assertEqual(reverted["state"], "reverted")
        self.assertIn('default_model = "gpt-6.2-sol"', template.read_text())
        self.assertIn('model = "gpt-6.3-astra"', profile.read_text())   # the family's current model
        rows = dict(sqlite3.connect(journal).execute("SELECT id, model FROM sessions"))
        self.assertEqual(rows[1], "gpt-6.2-sol")
        self.assertEqual(rows[5], "pin:gpt-6.1-sol")


if __name__ == "__main__":
    unittest.main()
