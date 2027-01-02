"""Body-side context for Claude pool breaker incidents: no network, no real session."""
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import types
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from alerts.receiver import Receiver
from alerts.contract import validate
from alerts.notice import load as load_notices
from alerts.brief import Briefs, brief, operation_key

spec = importlib.util.spec_from_file_location("account_pool", ROOT / "adapters/claude/account-pool.py")
pooler = importlib.util.module_from_spec(spec)
spec.loader.exec_module(pooler)
SESSION = "11111111-2222-3333-4444-555555555555"


def write_transcript(config, workspace):
    path = Path(config) / "projects" / "-workspace" / f"{SESSION}.jsonl"
    path.parent.mkdir(parents=True)
    rows = [{"type": "user", "cwd": workspace, "message": {"role": "user", "content": "start"}},
            {"type": "attachment", "attachment": {"type": "goal_status", "met": False, "condition": "ship it"}}]
    for index in range(5):
        rows.append({"type": "assistant", "cwd": workspace, "message": {
            "id": f"m{index}", "role": "assistant", "content": [{"type": "text", "text": f"reply {index} " * 5}]}})
        rows.append({"type": "user", "message": {"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": str(index), "is_error": True, "content": "controller not ready"}]}})
    rows.append({"type": "assistant", "isSidechain": True, "message": {
        "id": "s", "role": "assistant", "content": [{"type": "text", "text": "a subagent"}]}})
    path.write_text("".join(json.dumps(row) + "\n" for row in rows))


class SessionBriefTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        self.config = self.root / "config"
        self.workspace = self.root / "workspace"
        self.workspace.mkdir()
        env = {"PATH": "/usr/bin:/bin", "HOME": str(self.root), "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@t",
               "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@t"}
        for args in (["init", "-q"], ["commit", "-q", "--allow-empty", "-m", "first change"]):
            subprocess.run(["git", "-C", str(self.workspace), *args], check=True, env=env)
        (self.workspace / "edited.txt").write_text("x")
        write_transcript(self.config, str(self.workspace))

    def tearDown(self):
        self.tmp.cleanup()

    def test_brief_has_replies_goal_errors_and_workspace_changes(self):
        found = brief([str(self.config)], SESSION, width=40)
        self.assertEqual(len(found["lastReplies"]), 3)
        self.assertTrue(found["lastReplies"][-1].startswith("reply 4"))
        self.assertLessEqual(max(len(text) for text in found["lastReplies"]), 40)
        self.assertNotIn("a subagent", json.dumps(found))
        self.assertEqual(found["goalCondition"], "ship it")
        self.assertEqual(found["toolErrors"], {"count": 5, "repeated": 5, "last": "controller not ready"})
        self.assertEqual(found["workspace"]["changedFiles"], ["?? edited.txt"])
        self.assertTrue(found["workspace"]["recentCommits"][0].endswith("first change"))
        self.assertEqual(brief([str(self.config)], "missing")["state"], "not_found")
        self.assertEqual(brief([str(self.config)], "../x")["state"], "not_found")

    def test_receiver_attaches_the_brief_to_the_daimon_report_of_its_own_body_only(self):
        slot = self.root / "slot"
        slot.mkdir(mode=0o700)
        # A readable login ending in 30 days: the slot is not near its login end (docs: Login end).
        (slot / ".credentials.json").write_text(json.dumps({"claudeAiOauth": {
            "refreshTokenExpiresAt": (int(time.time()) + 30 * 86400) * 1000}}))
        os.chmod(slot / ".credentials.json", 0o600)
        pool = {"stateDirectory": str(self.root), "binary": "/claude",
                "accounts": [{"email": "a@example.invalid", "configurationDirectory": str(slot)}]}
        os.chmod(self.root, 0o700)
        pool["breaker"] = {"alertRequests": 1}
        pooler.breaker_observe(pool, key=f"body-a:{SESSION}", kind="tool")
        pooler.breaker_observe(pool, key=f"body-b:{SESSION}", kind="tool")
        incidents = [r["incident"] for r in pooler.breaker_alerts(
            pool, producer_id="pool-breaker", receiving_scope="scope-a", resource_ref="claude-pool")
            if r["state"] == "open"]
        self.assertEqual(len(incidents), 2)
        for incident in incidents:
            validate(incident, "IncidentInput")
        self.assertEqual(operation_key(incidents[0]["operation_id"]), ("body-a", SESSION))
        notices = load_notices("en")
        receiver = types.SimpleNamespace(notices=notices, daimon_report=None, scope="scope-a", receiving="a1", interval=15, told_of=lambda _: {}, unknown=lambda _: [], key_of=Receiver.key_of,
                                         daimon_report_path=self.root / "report.json",
                                         briefs=Briefs({"body": "body-a",
                                                        "configuration_directories": [str(self.config)]}))
        receiver.brief_of = types.MethodType(Receiver.brief_of, receiver)
        Receiver.report_to_daimon(receiver, [{"projection": value} for value in incidents], False)
        report = json.loads(receiver.daimon_report_path.read_text())
        by_operation = {item["operation_id"]: item for item in report["incidents"]}
        # Daimon-owned: the human is not notified; only this body's session gets its brief.
        self.assertTrue(all(item["for_the_person"] is False for item in report["incidents"]))
        mine = by_operation[f"claude-pool_body-a_{SESSION}"]
        self.assertEqual(mine["session_brief"]["goalCondition"], "ship it")
        self.assertNotIn("session_brief", by_operation[f"claude-pool_body-b_{SESSION}"])
        with self.assertRaises(ValueError):
            Briefs({"configuration_directories": ["relative"]})


if __name__ == "__main__":
    unittest.main()
