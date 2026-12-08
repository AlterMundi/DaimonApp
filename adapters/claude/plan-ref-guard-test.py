#!/usr/bin/env python3
import importlib.util
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("plan_ref_guard", HERE / "plan-ref-guard.py")
guard = importlib.util.module_from_spec(spec)
spec.loader.exec_module(guard)


def launch(prompt, tool="Agent", **extra):
    return {"hook_event_name": "PreToolUse", "tool_name": tool, "tool_input": {"prompt": prompt, **extra}}


class PlanRefGuardTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.fake = Path(self.tmp.name) / "fake_record.py"
        # Mimics work_record.py ref exit codes: open 0, closed 3, conflict 4, unknown 2, unavailable 5.
        self.fake.write_text("import sys\ncodes={'cg-00000000':0,'cg-33333333':3,'cg-44444444':4,'cg-55555555':5}\n"
                             "sys.exit(codes.get(sys.argv[2],2))\n")
        self.record = ("/record", [sys.executable, str(self.fake)])

    def tearDown(self):
        self.tmp.cleanup()

    def reason(self, verdict):
        return verdict["hookSpecificOutput"]["permissionDecisionReason"]

    def test_launch_without_reference_is_denied_with_fix(self):
        verdict = guard.decide(launch("Fix the bug"))
        self.assertEqual(verdict["hookSpecificOutput"]["permissionDecision"], "deny")
        self.assertIn("Plan-Ref: <item>", self.reason(verdict))
        self.assertIsNotNone(guard.decide(launch("x", tool="Workflow")))
        self.assertIsNotNone(guard.decide(launch("x", tool="Task")))

    def test_reference_line_allows_and_other_tools_pass(self):
        self.assertIsNone(guard.decide(launch("Plan-Ref: cg-841fa0af\n\nDo it")))
        self.assertIsNone(guard.decide(launch("Do it", subagent_type="Explore")))
        self.assertIsNone(guard.decide({"tool_name": "Bash", "tool_input": {"command": "ls"}}))
        self.assertIsNotNone(guard.decide(launch("Plan-Ref: please")))

    def test_record_check_names_the_reason(self):
        self.assertIsNone(guard.decide(launch("Plan-Ref: cg-00000000"), self.record))
        self.assertIn("is closed", self.reason(guard.decide(launch("Plan-Ref: cg-33333333"), self.record)))
        self.assertIn("conflict", self.reason(guard.decide(launch("Plan-Ref: cg-44444444"), self.record)))
        self.assertIn("not in the work record", self.reason(guard.decide(launch("Plan-Ref: cg-12345678"), self.record)))

    def test_broken_guard_allows_and_logs(self):
        events = Path(self.tmp.name) / "events.jsonl"
        run = subprocess.run([sys.executable, "-B", str(HERE / "plan-ref-guard.py"), str(events), "/record",
                              sys.executable, str(self.fake)], input=json.dumps(launch("Plan-Ref: cg-55555555")),
                             capture_output=True, text=True)
        self.assertEqual((run.returncode, run.stdout), (0, ""))
        self.assertIn("error", events.read_text())
        denied = subprocess.run([sys.executable, "-B", str(HERE / "plan-ref-guard.py"), str(events)],
                                input=json.dumps(launch("no ref")), capture_output=True, text=True)
        self.assertEqual(json.loads(denied.stdout)["hookSpecificOutput"]["permissionDecision"], "deny")


if __name__ == "__main__":
    unittest.main()
