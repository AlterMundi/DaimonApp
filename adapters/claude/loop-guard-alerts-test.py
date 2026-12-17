#!/usr/bin/env python3
"""Fixture tests of the stalled-topic rule of loop-guard-alerts.py.

Run: python3 -B adapters/claude/loop-guard-alerts-test.py
"""
import importlib.util
import json
import os
import sqlite3
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("loop_guard_alerts", HERE / "loop-guard-alerts.py")
drain = importlib.util.module_from_spec(spec)
spec.loader.exec_module(drain)

CONFIG = {"producer_id": "p", "receiving_scope": "s", "resource_ref": "r"}
NOW = 1_797_200_000
MINUTE = 60


def topic(*ages, completed=None, running=False, failure=None, title="DMK"):
    return {"title": title, "pending": [("request", NOW - age * MINUTE) for age in ages],
            "completed_at": completed, "running": running, "failure": failure}


class StalledTopic(unittest.TestCase):
    def setUp(self):
        self.tmp = TemporaryDirectory()
        self.console = Path(self.tmp.name) / "4"
        self.console.mkdir()
        (self.console / "settings.json").write_text("{}")
        self.sent = []

    def tearDown(self):
        self.tmp.cleanup()

    def publish(self, config, value):
        self.sent.append(value)

    def run_rule(self, view, now=NOW, **kwargs):
        return drain.evaluate_stalled(self.console, CONFIG, self.publish, view, now=now, **kwargs)

    def loop_guard_stop(self):
        (self.console / drain.STATE).write_text(json.dumps({"offset": 0, "tracks": {"stop": {"revision": 1}}}))

    def test_paused_console_with_old_pending_requests_opens_an_error(self):
        self.loop_guard_stop()
        (self.console / "events.jsonl").write_text(json.dumps({"hook_event_name": "UserPromptSubmit"}) + "\n")
        published = self.run_rule(topic(45, 40, 10))
        self.assertEqual(len(published), 1)
        value = published[0]
        self.assertEqual((value["severity"], value["processing_state"], value["revision"]), ("error", "open", 1))
        self.assertEqual(value["problem_code"], "worker_stalled")
        self.assertEqual(value["operation_id"], "topic-stalled-4")
        self.assertEqual(value["incident_id"], f"topic-stalled-4-{NOW - 45 * MINUTE}")
        self.assertEqual(value["source_at"], NOW - 45 * MINUTE)
        self.assertIn("DMK (Claude console 4) stopped by the loop guard with 3 pending requests since", value["summary"])
        self.assertIn("Resume the console of DMK", value["action"])
        self.assertTrue(value["work_preserved"])
        self.assertLessEqual(len(value["summary"]), 280)

    def test_pending_younger_than_threshold_reports_nothing(self):
        self.loop_guard_stop()
        self.assertEqual(self.run_rule(topic(29, 5)), [])
        self.assertFalse((self.console / drain.STALLED_STATE).exists())
        # Configurable threshold.
        self.assertEqual(len(self.run_rule(topic(29, 5), minutes=20)), 1)

    def test_same_state_publishes_no_new_revision(self):
        self.run_rule(topic(45, 40))
        for step in range(1, 6):
            self.assertEqual(self.run_rule(topic(45, 40), now=NOW + step * 15 * MINUTE), [])
        self.assertEqual(len(self.sent), 1)

    def test_count_change_bumps_revision_bounded_by_interval(self):
        self.run_rule(topic(45, 40))
        # A change within the interval waits; the same incident follows once due.
        self.assertEqual(self.run_rule(topic(45, 40, 1), now=NOW + 60), [])
        later = NOW + drain.STALLED_REVISION_SECONDS
        published = self.run_rule(topic(45, 40, 1), now=later)
        self.assertEqual([(v["revision"], v["processing_state"]) for v in published], [(2, "open")])
        self.assertEqual(published[0]["incident_id"], self.sent[0]["incident_id"])
        self.assertEqual(published[0]["source_at"], self.sent[0]["source_at"])
        self.assertIn("3 pending requests", published[0]["summary"])
        self.assertEqual(self.run_rule(topic(45, 40, 1), now=later + 30 * MINUTE), [])

    def test_completed_turn_after_oldest_resolves(self):
        self.run_rule(topic(45, 40))
        # Gateway completes a turn after the oldest pending item.
        published = self.run_rule(topic(45, 40, completed=NOW + 30), now=NOW + 60)
        self.assertEqual([(v["revision"], v["processing_state"], v["severity"]) for v in published],
                         [(2, "resolved", "info")])
        self.assertEqual(self.run_rule(topic(completed=NOW + 30), now=NOW + 120), [])

    def test_console_stop_event_or_drained_queue_resolves(self):
        self.run_rule(topic(45))
        events = self.console / "events.jsonl"
        events.write_text(json.dumps({"hook_event_name": "Stop"}) + "\n")
        os.utime(events, (NOW + 30, NOW + 30))
        self.assertEqual(self.run_rule(topic(45), now=NOW + 60)[0]["processing_state"], "resolved")
        # A new stall is a new incident (the service never reopens a resolved one).
        events.unlink()
        self.run_rule(topic(50, 40), now=NOW + 120)
        self.assertEqual(self.sent[-1]["processing_state"], "open")
        self.assertNotEqual(self.sent[-1]["incident_id"], self.sent[0]["incident_id"])
        self.assertEqual(self.run_rule(topic(), now=NOW + 180)[0]["processing_state"], "resolved")

    def test_idle_console_without_loop_guard_opens_with_queue_action(self):
        failure = {"reason": "topic_native_session_unavailable", "at": NOW - MINUTE}
        value = self.run_rule(topic(90, 60, failure=failure, title="Diseño"))[0]
        self.assertIn("Diseño (Claude console 4) idle (no turn running) with 2 pending requests", value["summary"])
        self.assertIn("Last turn failed: topic_native_session_unavailable", value["summary"])
        self.assertIn("Process the queue of Diseño", value["action"])

    def test_running_turn_or_items_before_last_completion_report_nothing(self):
        self.assertEqual(self.run_rule(topic(45, running=True)), [])
        (self.console / "turn-active").write_text("input")
        self.assertEqual(self.run_rule(topic(45)), [])
        (self.console / "turn-active").unlink()
        self.assertEqual(self.run_rule(topic(90, 60, completed=NOW - 30 * MINUTE)), [])

    def test_publish_failure_keeps_state_for_the_next_run(self):
        def failing(config, value):
            raise OSError("unavailable")
        with self.assertRaises(OSError):
            drain.evaluate_stalled(self.console, CONFIG, failing, topic(45), now=NOW)
        self.assertFalse((self.console / drain.STALLED_STATE).exists())
        self.assertEqual(len(self.run_rule(topic(45))), 1)

    def test_dry_run_writes_no_state(self):
        self.assertEqual(len(self.run_rule(topic(45), write=False)), 1)
        self.assertFalse((self.console / drain.STALLED_STATE).exists())


class GatewaySnapshot(unittest.TestCase):
    def test_reads_pending_items_and_turns_read_only(self):
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "gateway.sqlite3"
            db = sqlite3.connect(path)
            db.executescript("""
                CREATE TABLE sessions(id INTEGER PRIMARY KEY, chat_id INTEGER, thread_id INTEGER, session_title TEXT);
                CREATE TABLE interaction_sources(id TEXT PRIMARY KEY, created_at TEXT);
                CREATE TABLE interaction_instructions(id TEXT, input_id TEXT, session_id INTEGER, phase TEXT, doc TEXT);
                CREATE TABLE conversation_inputs(session_id INTEGER, phase TEXT, retired INTEGER, created_at TEXT);
                CREATE TABLE incoming_updates(update_id INTEGER, payload_json TEXT, status TEXT, turn_id INTEGER,
                                              updated_at TEXT);
                CREATE TABLE turns(id INTEGER PRIMARY KEY, session_id INTEGER, status TEXT, started_at TEXT,
                                   completed_at TEXT);
                CREATE TABLE turn_failure_reasons(turn_id INTEGER, reason TEXT);
                INSERT INTO sessions VALUES (4, 10, 20, 'DMK'), (5, 10, 21, 'Other');
                INSERT INTO interaction_sources VALUES ('a', '2026-12-13T03:58:48.642990658+00:00'),
                    ('b', '2026-12-13T05:00:00+00:00'), ('c', '2026-12-13T06:00:00+00:00');
                INSERT INTO interaction_instructions VALUES ('1', 'a', 4, 'retained_unsent', '{}'),
                    ('2', 'b', 4, 'retained_unsent', '{"late_context": {"state": "delivered_as_late_context"}}'),
                    ('3', 'c', 4, 'accepted', '{}');
                INSERT INTO incoming_updates VALUES
                    (1, '{"message": {"chat": {"id": 10}, "message_thread_id": 20, "date": 1797100000}}',
                     'stop_held', NULL, '2026-12-13T00:00:00+00:00');
                INSERT INTO turns VALUES (1, 4, 'completed', '2026-12-06T16:37:00+00:00', '2026-12-06T16:37:30+00:00'),
                    (2, 4, 'failed', '2026-12-14T07:52:15+00:00', '2026-12-14T07:52:19+00:00'),
                    (3, 5, 'running', '2026-12-14T07:00:00+00:00', NULL);
                INSERT INTO turn_failure_reasons VALUES (2, 'topic_native_session_unavailable');
            """)
            db.commit()
            db.close()
            before = path.read_bytes()
            snap = drain.gateway_snapshot(path, ["4", "5", "6"])
            self.assertEqual(path.read_bytes(), before)
        self.assertEqual(set(snap), {4, 5})
        self.assertEqual(sorted(snap[4]["pending"]),
                         [("original", 1797100000), ("request", drain.instant("2026-12-13T03:58:48+00:00"))])
        self.assertEqual(snap[4]["completed_at"], drain.instant("2026-12-06T16:37:30+00:00"))
        self.assertEqual(snap[4]["failure"]["reason"], "topic_native_session_unavailable")
        self.assertFalse(snap[4]["running"])
        self.assertTrue(snap[5]["running"])

    def test_instant_parses_store_times(self):
        self.assertEqual(drain.instant("@1797085806"), 1797085806)
        self.assertEqual(drain.instant("1970-01-01T00:01:00.123456789+00:00"), 60)
        self.assertIsNone(drain.instant(None))


if __name__ == "__main__":
    unittest.main()
