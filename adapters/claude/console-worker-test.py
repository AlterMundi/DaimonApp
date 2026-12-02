#!/usr/bin/env python3
"""Exercise the console's process, command and native transcript boundaries."""
import importlib.util
import json
import socket
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

spec = importlib.util.spec_from_file_location("console_worker", Path(__file__).with_name("console-worker.py"))
worker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(worker)


class ConsoleTests(unittest.TestCase):

    def test_console_settings_deny_terminal_dialog_tools(self):
        settings = worker.hooks_settings(Path("/state"))
        self.assertEqual(settings["permissions"]["deny"], ["AskUserQuestion", "EnterPlanMode", "ExitPlanMode"])
        self.assertTrue(settings["skipDangerousModePermissionPrompt"])

    def test_interruption_keeps_accepted_corrections_without_claiming_an_answer(self):
        interrupted = {"phase": "interrupted", "sessionId": "native", "cancelled": []}
        self.assertEqual(worker.correction_outcome(interrupted, ["received"], {"received"}),
                         dict(interrupted, steerSubmitted=["received"]))
        unconfirmed = worker.correction_outcome(interrupted, ["received", "queued"], {"received"})
        self.assertEqual(unconfirmed["phase"], "uncertain")
        self.assertEqual(unconfirmed["steerSubmitted"], ["received", "queued"])

    def test_live_goal_reply_follows_the_human_and_the_continuing_goal(self):
        import uuid
        native, correction, first, tool, answer, feedback, goal, stop = [
            str(uuid.uuid4()) for _ in range(8)
        ]
        packet = f"[Gateway original {correction}]\nIs this still running?"
        def frame(id, parent, kind, **values):
            return dict(sessionId=native, uuid=id, parentUuid=parent, type=kind, **values)

        rows = [
            frame(first, None, "attachment", attachment={"type": "queued_command", "prompt": packet}),
            frame(tool, first, "assistant", requestId="req_tool",
                  message={"stop_reason": "tool_use", "content": []}),
            frame(answer, tool, "assistant", requestId="req_answer",
                  message={"stop_reason": "end_turn", "content": [{"type": "text", "text": f"[Gateway reply {correction}]\nYes.\n[Gateway end reply {correction}]"}]}),
            frame(feedback, answer, "user", isMeta=True, message={"content": "Stop hook feedback"}),
            frame(goal, feedback, "attachment",
                  attachment={"type": "goal_status", "met": False, "condition": "Keep working"}),
            frame(stop, goal, "system", subtype="stop_hook_summary", preventedContinuation=False),
        ]
        for variant in ("valid", "wrong_session", "wrong_goal", "completed"):
            tracked = worker.GoalCorrectionReply()
            prefix = rows[:-2]
            if variant == "wrong_session":
                prefix = [dict(rows[0], sessionId=str(uuid.uuid4())), *rows[1:-2]]
            for row in prefix:
                self.assertIsNone(tracked.observe(row, native, "Keep working", {packet: correction}))
            goal_row = rows[-2]
            if variant != "valid":
                goal_row = dict(goal_row, attachment=dict(goal_row["attachment"],
                    condition="Other goal" if variant == "wrong_goal" else "Keep working",
                    met=variant == "completed"))
            self.assertIsNone(tracked.observe(goal_row, native, "Keep working", {packet: correction}))
            result = tracked.observe(rows[-1], native, "Keep working", {packet: correction})
            self.assertEqual(result, (correction, answer, "Yes.") if variant == "valid" else None)
            self.assertIsNone(tracked.observe(rows[-1], native, "Keep working", {packet: correction}))

    def test_correction_text_followed_by_a_tool_requires_its_result(self):
        import uuid
        native, correction, first, answer, call, result = [str(uuid.uuid4()) for _ in range(6)]
        packet = f"[Gateway original {correction}]\nIs this still running?"
        def frame(id, parent, kind, **values):
            return dict(sessionId=native, uuid=id, parentUuid=parent, type=kind, **values)

        original = frame(first, None, "attachment", attachment={"type": "queued_command", "prompt": packet})
        answer_row = frame(answer, first, "assistant", requestId="req",
            message={"stop_reason": "tool_use", "content": [{"type": "text", "text": f"[Gateway reply {correction}]\nYes.\n[Gateway end reply {correction}]"}]})
        tool = frame(call, answer, "assistant", requestId="req", message={
            "stop_reason": "tool_use", "content": [{"type": "tool_use", "id": "continuation"}]})
        for same_request, result_id, failed in [(True, "continuation", False),
                (True, "other", False), (True, "continuation", True), (False, "continuation", False)]:
            tracker = worker.GoalCorrectionReply()
            def observe(row):
                return tracker.observe(row, native, "Keep working", {packet: correction})
            self.assertIsNone(observe(original))
            self.assertIsNone(observe(answer_row))
            self.assertIsNone(observe(tool if same_request else dict(tool, requestId="other")))
            value = observe(frame(result, call, "user", message={"content": [{
                "type": "tool_result", "tool_use_id": result_id, "is_error": failed}]}))
            expected = (correction, answer, "Yes.") if same_request and result_id == "continuation" and not failed else None
            self.assertEqual(value, expected)

    def test_accepted_goal_end_can_link_the_answer_to_the_stop_summary(self):
        status = {"type": "goal_status", "condition": "Finish the fixture", "met": True}
        result = {"type": "attachment", "attachment": status}
        self.assertTrue(worker.completed_goal_status(result, status["condition"]))
        self.assertFalse(worker.completed_goal_status(result, "Different goal"))
        for change in ({"met": False}, {"sentinel": True}, {"failed": True}):
            self.assertFalse(worker.completed_goal_status(
                dict(result, attachment=dict(status, **change)), status["condition"]))

    def test_goal_reply_marker_does_not_treat_progress_as_an_answer(self):
        self.assertIsNone(worker.goal_reply_body("Still checking.", "correction"))
        self.assertIsNone(worker.goal_reply_body("[Gateway reply other]\nHello", "correction"))
        self.assertIsNone(worker.goal_reply_body("[Gateway reply correction]\nHello", "correction"))
        self.assertEqual(worker.goal_reply_body(
            "[Gateway reply correction]\nHello\n[Gateway end reply correction]\nSeparate progress",
            "correction"), "Hello")
        self.assertEqual(worker.goal_reply_body(
            '[Gateway reply correction]\nHello\n<daimon-result>{"requests":[]}</daimon-result>\nProgress',
            "correction"), "Hello")

    def test_turn_usage_counts_each_native_request_once(self):
        native = "11111111-1111-4111-8111-111111111111"
        usage = {"input_tokens": 3, "output_tokens": 5, "cache_read_input_tokens": 7,
                 "cache_creation_input_tokens": 11}
        rows = [
            {"type": "assistant", "sessionId": native, "requestId": "req_a",
             "uuid": "22222222-2222-4222-8222-222222222222", "message": {"usage": dict(usage, output_tokens=1)}},
            {"type": "assistant", "sessionId": native, "requestId": "req_a",
             "uuid": "33333333-3333-4333-8333-333333333333", "message": {"usage": usage}},
            {"type": "assistant", "sessionId": native, "requestId": "req_b",
             "uuid": "44444444-4444-4444-8444-444444444444", "message": {"usage": usage}},
            {"type": "assistant", "sessionId": "other", "requestId": "req_c",
             "uuid": "55555555-5555-4555-8555-555555555555", "message": {"usage": usage}},
            {"type": "user", "sessionId": native, "message": {"content": "hi"}},
        ]
        self.assertEqual(worker.turn_usage(rows, native), {
            "resultId": "44444444-4444-4444-8444-444444444444",
            "inputTokens": 6, "outputTokens": 10, "cacheReadInputTokens": 14, "cacheCreationInputTokens": 22})
        self.assertIsNone(worker.turn_usage(rows[3:], native))
        bad = [dict(rows[2], message={"usage": dict(usage, input_tokens=-1)})]
        self.assertIsNone(worker.turn_usage(bad, native))

    def test_long_reply_is_kept_whole_in_the_turn_output_directory(self):
        short = "ok"
        self.assertEqual(worker.full_reply(short, {}), short)
        text = "x" * (worker.REPLY_LIMIT + 10)
        self.assertEqual(worker.full_reply(text, {}), text[:worker.REPLY_LIMIT])
        with tempfile.TemporaryDirectory() as directory:
            reply = worker.full_reply(text, {"outputDirectory": directory})
            self.assertLessEqual(len(reply), worker.REPLY_LIMIT)
            self.assertIn(worker.FULL_REPLY_NAME, reply)
            self.assertEqual((Path(directory) / worker.FULL_REPLY_NAME).read_text(), text)
    def test_stale_socket_is_removed_but_a_live_socket_is_preserved(self):
        with tempfile.TemporaryDirectory() as directory, patch.object(worker, "STATE_ROOT", Path(directory)):
            console = worker.Console("fixture")
            console.socket = Path(directory) / "tmux"
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as listener:
                listener.bind(str(console.socket))
                listener.listen()
                with self.assertRaisesRegex(ValueError, "still served"):
                    console.clear_stale_socket()
                self.assertTrue(console.socket.exists())
            console.clear_stale_socket()
            self.assertFalse(console.socket.exists())

    def test_start_waits_for_the_unit_and_checks_ownership_again_after_new_session(self):
        with tempfile.TemporaryDirectory() as directory, patch.object(worker, "STATE_ROOT", Path(directory)):
            console = worker.Console("fixture")
            console.server_pid = Mock(return_value=None)
            console.stop = Mock()
            console.clear_stale_socket = Mock()
            console.owned_server = Mock(side_effect=[False, True, False])
            console.tmux = Mock()
            with patch.object(worker.subprocess, "run"), patch.object(worker.time, "sleep"):
                with self.assertRaisesRegex(ValueError, "outside its systemd unit|did not start inside"):
                    console.start(["/bin/true"], directory, {})
            console.clear_stale_socket.assert_called_once()
            self.assertEqual(console.owned_server.call_count, 3)
            self.assertEqual(console.tmux.call_args.args[0], "new-session")

    def test_goal_uses_literal_single_line_and_requires_exact_native_set_sentinel(self):
        condition = "Keep going with the project and preserve its existing work."
        command = worker.command_input("/goal Keep going with the project\n and preserve its existing work.", True)
        self.assertEqual(command, "/goal " + condition)
        self.assertIsNone(worker.command_input("/goal Unsafe\x1bcontrol", True))
        with tempfile.TemporaryDirectory() as directory, patch.object(worker, "STATE_ROOT", Path(directory)):
            console = worker.Console("fixture")
            console.tmux = Mock()
            with patch.object(worker.time, "sleep") as settle:
                console.command(command)
            writes = [call.args for call in console.tmux.call_args_list]
            self.assertEqual("".join(write[-1] for write in writes[:-1]), command)
            self.assertTrue(all(write[:-1] == ("send-keys", "-l", "-t", "main", "--")
                                and len(write[-1]) <= 40 for write in writes[:-1]))
            self.assertGreater(settle.call_count, 1)
            self.assertEqual(writes[-1], ("send-keys", "-t", "main", "Enter"))
        receipt = {"type": "attachment", "sessionId": "same", "attachment": {
            "type": "goal_status", "met": False, "sentinel": True, "condition": condition}}
        self.assertTrue(worker.native_goal_set(receipt, "same", condition))
        self.assertFalse(worker.native_goal_set(receipt, "same", "Another condition"))
        self.assertFalse(worker.native_goal_set(receipt, "other", condition))
        receipt["attachment"]["sentinel"] = False
        self.assertFalse(worker.native_goal_set(receipt, "same", condition))

    def test_previous_terminal_cannot_finish_a_later_correction(self):
        self.assertFalse(worker.settled_console_reply(10, 14, ["first", "late"], ["first"]))
        self.assertFalse(worker.settled_console_reply(None, 24, ["first", "late"], ["first", "late"]))
        self.assertFalse(worker.settled_console_reply(24, 26, ["first", "late"], ["first", "late"]))
        self.assertTrue(worker.settled_console_reply(24, 27, ["first", "late"], ["first", "late"]))

    def test_unanswered_correction_requires_native_ingestion_and_no_later_reply(self):
        correction = "13f6b559-a332-4cc4-8221-16dadae8f300"
        message = "23f6b559-a332-4cc4-8221-16dadae8f300"
        user = {"type": "user", "sessionId": "same", "uuid": message,
                "message": {"content": f"[Gateway original {correction}]"}}
        request = {"type": "api-request", "sessionId": "same"}
        assistant = {"type": "assistant", "sessionId": "same"}
        with tempfile.TemporaryDirectory() as directory:
            transcript = Path(directory) / "session.jsonl"
            def write(*events):
                transcript.write_text("".join(json.dumps(event) + "\n" for event in events))
            write(user)
            with self.assertRaisesRegex(ValueError, "different native outcome"):
                worker.retained_unanswered_receipt(transcript, "same", correction)
            write(user, request, {**assistant, "sessionId": "other"})
            self.assertEqual(worker.retained_unanswered_receipt(transcript, "same", correction),
                             {"inputId": correction, "sessionId": "same", "rootId": message})
            write(user, request, assistant)
            with self.assertRaisesRegex(ValueError, "different native outcome"):
                worker.retained_unanswered_receipt(transcript, "same", correction)

    def test_mode_requires_the_selected_transcript_receipt(self):
        with tempfile.TemporaryDirectory() as directory:
            transcript = Path(directory) / "session.jsonl"
            events = [{"type": "repl-mode", "sessionId": "another", "replMode": True}]
            def write():
                transcript.write_text("".join(json.dumps(event) + "\n" for event in events))
            write()
            self.assertEqual(worker.native_code_mode(transcript, "same"), "unobserved")
            events.append({"type": "system", "subtype": "informational", "sessionId": "same",
                           "content": "Code Mode is on, but this session isn't using it."})
            write()
            self.assertEqual(worker.native_code_mode(transcript, "same"), "ordinary")
            events.append({"type": "repl-mode", "sessionId": "same", "replMode": True})
            write()
            self.assertEqual(worker.native_code_mode(transcript, "same"), "code_mode")


if __name__ == "__main__":
    unittest.main()
