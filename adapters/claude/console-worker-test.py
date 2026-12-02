#!/usr/bin/env python3
"""Exercise the console's process, command and native transcript boundaries."""
import importlib.util
import json
import socket
import tempfile
import unittest
import uuid
from pathlib import Path
from unittest.mock import Mock, patch

spec = importlib.util.spec_from_file_location("console_worker", Path(__file__).with_name("console-worker.py"))
worker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(worker)


class ConsoleTests(unittest.TestCase):

    def test_console_paste_specifies_only_its_current_topic_output(self):
        workspace = "/workspace"
        selected = f"{workspace}/.telecodex/topic-turns/71/9005-current/out"
        frame = {"inputId": str(uuid.uuid4()), "humanOriginal": True, "workspace": workspace,
                 "topicId": "71", "outputDirectory": selected}
        packet = worker.cmw.contextual_packet(frame, "Make a file")
        self.assertIn("[Gateway output directory for this turn]\n" + selected, packet)
        self.assertIn("Never look for the latest output directory", packet)
        self.assertIn("[paired-human text]\nMake a file\n[end paired-human text]", packet)
        with self.assertRaises(ValueError):
            worker.cmw.contextual_packet(dict(frame, topicId="63"), "Make a file")
        frame.pop("outputDirectory")
        self.assertIn("No artifact directory was assigned", worker.cmw.contextual_packet(frame, "Make a file"))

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

    def test_native_quota_is_terminal_evidence_not_an_assistant_answer(self):
        native, original, attempt = [str(uuid.uuid4()) for _ in range(3)]
        coord = dict(schema=worker.SCHEMA, inputId=original, sessionId=attempt)
        prompt = dict(sessionId=native, type="user", message={"content": ""})
        notice = "You've hit your 5-hour limit · resets 8:40pm (UTC)"
        cutoff = dict(sessionId=native, type="assistant", error="rate_limit", isSidechain=False,
                      timestamp="2026-12-02T20:33:46.024Z",
                      message={"model": "<synthetic>", "stop_reason": "stop_sequence",
                               "content": [{"type": "text", "text": notice}]})
        self.assertIsNone(worker.subscription_limit(dict(cutoff, error=None), native))
        self.assertIsNone(worker.subscription_limit(dict(cutoff, isSidechain=True), native))
        self.assertIsNone(worker.subscription_limit(cutoff, attempt))
        decisions = [dict(coord, type="submission_decision", committed=True, observeAcceptance=True)]
        clock = iter(range(100))
        frames = []
        with tempfile.TemporaryDirectory() as directory:
            console = Mock(state=Path(directory))
            console.running_session.return_value = native
            console.owned_server.return_value = True
            console.screen.return_value = ""
            console.paste.side_effect = lambda packet: prompt["message"].update(content=packet)
            transcript = worker.cmw.workspace_transcript(directory, directory, native)
            transcript.parent.mkdir(parents=True)
            transcript.touch()
            journal = Mock(offset=0, rows=[])
            batches = iter([[prompt, cutoff]])
            journal.poll.side_effect = lambda: next(batches, [])
            start = dict(coord, text="Say hello", humanOriginal=True, freshNativeSessionId=native,
                         workspace=directory, resume={"sessionId": native, "scope": "a" * 64})
            with (
                patch.object(worker, "Journal", return_value=journal),
                patch.object(worker, "events_since", return_value=([], 0)),
                patch.object(worker.cmw, "account_verified", return_value=True),
                patch.object(worker.cmw, "send"),
                patch.object(worker.cmw, "frame", side_effect=lambda _: decisions.pop(0)),
                patch.object(worker.select, "select", return_value=([], [], [])),
                patch.object(worker.time, "monotonic", side_effect=lambda: next(clock)),
                patch.object(worker, "ensure_forwarder"),
                patch.object(worker, "idle_now", return_value=True),
            ):
                worker.run_turn({"workspace": directory}, "a" * 64, directory, {}, start,
                                coord, frames.append, console)
        self.assertEqual(frames, [{
            "phase": "subscription_limited", "sessionId": native,
            "limit": {"window": "five_hour", "resets_at": 1796244000},
            "workObserved": False, "terminalObserved": True,
            "quotaResumeBound": True, "steerSubmitted": [],
        }])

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

    def test_console_goal_emits_the_live_reply_and_one_terminal_outcome(self):
        native, original, attempt, correction = [str(uuid.uuid4()) for _ in range(4)]
        coord = dict(schema=worker.SCHEMA, inputId=original, sessionId=attempt)
        goal = "Finish the isolated fixture"

        def row(kind, parent=None, **fields):
            return dict(sessionId=native, uuid=str(uuid.uuid4()), parentUuid=parent,
                        type=kind, **fields)

        def assistant(parent, text):
            return row("assistant", parent, requestId=str(uuid.uuid4()),
                       message={"stop_reason": "end_turn", "content": [{"type": "text", "text": text}]})

        def goal_status(parent, met, **fields):
            return row("attachment", parent, attachment=dict(
                type="goal_status", condition=goal, met=met, **fields))

        def summary(parent):
            return row("system", parent, subtype="stop_hook_summary", preventedContinuation=False)

        opened = goal_status(None, False, sentinel=True)
        ingested = row("attachment", opened["uuid"], attachment={"type": "queued_command"})
        answer = assistant(ingested["uuid"], f"[Gateway reply {correction}]\nStill working."
                                           f"\n[Gateway end reply {correction}]")
        feedback = row("user", answer["uuid"], isMeta=True, message={"content": "Stop hook feedback"})
        continued = goal_status(feedback["uuid"], False)
        checkpoint = summary(continued["uuid"])
        intermediate = assistant(checkpoint["uuid"], "This iteration is done. The goal remains open.")
        intermediate_stop = summary(intermediate["uuid"])
        intermediate_duration = row("system", intermediate_stop["uuid"], subtype="turn_duration")
        final = assistant(intermediate_duration["uuid"], "Goal complete.")
        completed = goal_status(final["uuid"], True)
        stop = summary(completed["uuid"])
        duration = row("system", stop["uuid"], subtype="turn_duration")
        batches = [[opened], [ingested, answer, feedback, continued, checkpoint],
                   [intermediate, intermediate_stop, intermediate_duration], [], [], [], [],
                   [final, completed, stop, duration]]
        decisions = [dict(coord, type="submission_decision", committed=True, steering=True,
                          liveCorrectionReplies=True, observeAcceptance=True)]
        frames = []

        def emitted(_coord, kind, **payload):
            frames.append((kind, payload))
            if kind == "input_accepted":
                decisions.append(dict(coord, type="steer", id=correction, text="How is it going?"))

        def poll():
            return batches.pop(0) if batches else []

        with tempfile.TemporaryDirectory() as directory:
            console = Mock(state=Path(directory))
            console.running_session.return_value = native
            console.owned_server.return_value = True
            console.screen.return_value = ""
            console.paste.side_effect = lambda packet: ingested["attachment"].update(prompt=packet)
            journal = Mock(offset=0, rows=[])
            journal.poll.side_effect = poll
            start = dict(coord, text="/goal " + goal, nativeGoalCommand=True,
                         humanOriginal=True, freshNativeSessionId=native)
            profile = {"workspace": directory}
            start["workspace"] = directory
            clock = iter(range(100))
            with (
                patch.object(worker, "Journal", return_value=journal),
                patch.object(worker, "events_since", return_value=([], 0)),
                patch.object(worker.cmw, "account_verified", return_value=True),
                patch.object(worker.cmw, "send", side_effect=emitted),
                patch.object(worker.cmw, "frame", side_effect=lambda _: decisions.pop(0)),
                patch.object(worker.select, "select",
                             side_effect=lambda *_: ([worker.sys.stdin] if decisions else [], [], [])),
                patch.object(worker.time, "monotonic", side_effect=lambda: next(clock)),
                patch.object(worker, "ensure_forwarder"),
            ):
                worker.run_turn(profile, "a" * 64, directory, {}, start, coord,
                                lambda value: frames.append(("outcome", value)), console)

        self.assertEqual([kind for kind, _ in frames], [
            "prepare_submission", "steer_ready", "input_accepted", "steer_accepted",
            "steer_reply", "outcome",
        ])
        self.assertEqual(frames[-2][1], {
            "id": correction, "replyId": answer["uuid"], "text": "Still working.",
        })
        self.assertEqual(frames[-1][1], {
            "phase": "completed", "sessionId": native, "text": "Goal complete.",
            "steerSubmitted": [correction],
        })

    def test_live_goal_clear_uses_the_owning_writer_and_exact_native_receipt(self):
        native, original, attempt, wrong_operation, operation = [str(uuid.uuid4()) for _ in range(5)]
        coord = dict(schema=worker.SCHEMA, inputId=original, sessionId=attempt)
        condition = "Finish the selected work"

        def row(kind, parent=None, **fields):
            return dict(type=kind, uuid=str(uuid.uuid4()), parentUuid=parent, sessionId=native, **fields)

        opened = row("attachment", attachment=dict(type="goal_status", condition=condition,
                                                    sentinel=True, met=False))
        cleared = row("attachment", attachment=dict(type="goal_status", condition=condition,
                                                     sentinel=True, met=True))
        answer = row("assistant", cleared["uuid"], message=dict(stop_reason="end_turn",
                                                               content="The current reply finished."))
        snapshot = row("attachment", answer["uuid"], attachment=dict(type="prompt_snapshot"))
        summary = row("system", snapshot["uuid"], subtype="stop_hook_summary", preventedContinuation=False)
        finished = row("system", summary["uuid"], subtype="turn_duration")
        decisions = [dict(coord, type="submission_decision", committed=True, steering=True,
                          liveGoalClear=True, observeAcceptance=True)]
        frames = []
        batches = [[opened]]
        request = dict(coord, type="goal_clear", operationId=operation,
                       condition=condition, nativeSessionId=native)

        def emitted(_coord, kind, **payload):
            frames.append((kind, payload))
            if kind == "input_accepted":
                decisions.extend([dict(request, operationId=wrong_operation, nativeSessionId=attempt), request])

        def command(text):
            if text == "/goal clear":
                decisions.append(request)
                batches.append([dict(cleared, sessionId=attempt), cleared, answer, snapshot, summary, finished])

        with tempfile.TemporaryDirectory() as directory:
            console = Mock(state=Path(directory))
            console.running_session.return_value = native
            console.owned_server.return_value = True
            console.screen.return_value = ""
            console.command.side_effect = command
            journal = Mock(offset=0, rows=[])
            journal.poll.side_effect = lambda: batches.pop(0) if batches else []
            clock = iter(range(100))
            with (
                patch.object(worker, "Journal", return_value=journal),
                patch.object(worker, "events_since", return_value=([], 0)),
                patch.object(worker.cmw, "account_verified", return_value=True),
                patch.object(worker.cmw, "send", side_effect=emitted),
                patch.object(worker.cmw, "frame", side_effect=lambda _: decisions.pop(0)),
                patch.object(worker.select, "select",
                             side_effect=lambda *_: ([worker.sys.stdin] if decisions else [], [], [])),
                patch.object(worker.time, "monotonic", side_effect=lambda: next(clock)),
                patch.object(worker, "ensure_forwarder"),
            ):
                start = dict(coord, text="/goal " + condition, nativeGoalCommand=True,
                             humanOriginal=True, freshNativeSessionId=native)
                worker.run_turn({"workspace": directory}, "a" * 64, directory, {}, start, coord,
                                lambda value: frames.append(("outcome", value)), console)

        self.assertEqual([call.args[0] for call in console.command.call_args_list],
                         ["/goal " + condition, "/goal clear"])
        self.assertEqual([payload for kind, payload in frames if kind == "goal_control_result"], [
            {"operationId": wrong_operation, "phase": "known_unsent"},
            {"operationId": operation, "phase": "applied", "nativeReceiptId": cleared["uuid"]},
        ])
        self.assertEqual(frames[-1][1]["text"], "The current reply finished.")
        self.assertEqual(frames[-1][1]["phase"], "completed")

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
        self.assertEqual(worker.full_reply(short, {}), {"text": short})
        text = "🧪ñ" * 12000
        self.assertLess(len(text), worker.REPLY_LIMIT)
        self.assertGreater(len(text.encode()), worker.REPLY_LIMIT)
        preview = worker.full_reply(text, {})
        self.assertLessEqual(len(preview["text"].encode()), worker.REPLY_LIMIT)
        self.assertIn("Respuesta parcial", preview["text"])
        self.assertEqual(preview["completeText"], text)
        self.assertNotIn("completeText", worker.full_reply("\x01" * 90000, {}))
        with tempfile.TemporaryDirectory() as directory:
            reply = worker.full_reply(text, {"outputDirectory": directory})
            self.assertLessEqual(len(reply["text"].encode()), worker.REPLY_LIMIT)
            self.assertIn(worker.FULL_REPLY_NAME, reply["text"])
            self.assertNotIn("completeText", reply)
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

    def test_gateway_pause_and_resume_never_reach_the_native_console_as_conditions(self):
        with tempfile.TemporaryDirectory() as directory:
            profile = {"workspace": directory}
            start = {"nativeGoalCommand": True, "freshNativeSessionId": str(uuid.uuid4())}
            with patch.object(worker.cmw, "account_verified", return_value=True):
                for action in ("pause", "RESUME", "  pause  "):
                    with self.subTest(action=action):
                        outcome, console = Mock(), Mock()
                        worker.run_turn(
                            profile, "scope", Path(directory), {},
                            dict(start, text=f"/goal {action}"), {}, outcome, console,
                        )
                        outcome.assert_called_once_with({
                            "phase": "not_submitted", "reason": "claude_goal_control_unavailable",
                        })
                        self.assertEqual(console.mock_calls, [])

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
