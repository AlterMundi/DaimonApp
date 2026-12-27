"""Zero-inference adapter tests against pinned Matrix signed/HTTP fixtures.

PYTHONPATH=<matrix>/src:<matrix> python3 -B tests/matrix_execution.py
Only synthetic keys, loopback transport and synthetic approval are used.
"""

import copy
import hashlib
import importlib.util
import json
import os
import sys
import time
import unittest
import uuid
from contextlib import nullcontext
from dataclasses import dataclass, replace
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
from daimon_matrix.execution_instruction import Instruction, Scope
from matrix_execution import (
    MatrixConversationReceipt,
    MatrixConversationTransport,
    MatrixExecutionBroker,
    MatrixExecutionError,
    canonical,
    make_conversation_task,
    make_received_task,
    make_task,
    parent_from_verified_sdk,
    prepare_native_account_owner,
    serve_native_account_owner,
    validate_task,
)
from matrix_operator import NativeOwnerClient, configured_client, receiving_command
from matrix_operator import body_status as operator_body_status
from matrix_operator import host_timeout, usage_receipt_command
from matrix_operator import inbox as operator_inbox
from matrix_operator import receive as operator_receive
from matrix_operator import respond as operator_respond
from matrix_operator import send as operator_send
from matrix_operator import we_baseline as operator_we_baseline
from matrix_operator import we_conversation as operator_we_conversation
from matrix_operator import we_origin as operator_we_origin
from tests.test_execution_instruction import request

from tests import test_dm025_client as client_fixtures
from tests import test_execution_store as store_fixtures
from tests import test_group_messaging_runtime as group_fixtures
from tests import test_passive_messaging_execution as runner_fixtures


class HostDeadline(unittest.TestCase):
    def test_startup_and_later_calls_share_the_existing_owner_window(self):
        with patch.dict(os.environ, {"DAIMON_MATRIX_HOST_DEADLINE_MS": "145000"}):
            with patch("matrix_operator.time.time_ns", return_value=120_000_000_000):
                self.assertEqual(host_timeout(), 25)
            with patch("matrix_operator.time.time_ns", return_value=140_000_000_000):
                self.assertEqual(host_timeout(), 5)
            with patch("matrix_operator.time.time_ns", return_value=145_000_000_000):
                with self.assertRaises(MatrixExecutionError):
                    host_timeout()

    def test_invalid_or_unbounded_windows_refuse_instead_of_resetting(self):
        for value in ["", "01", "1e12", "-1", "99999999999999999", "161001"]:
            with patch.dict(os.environ, {"DAIMON_MATRIX_HOST_DEADLINE_MS": value}):
                with patch("matrix_operator.time.time_ns", return_value=100_000_000_000):
                    with self.assertRaises(MatrixExecutionError):
                        host_timeout()


class UsageReceiptCommandTests(unittest.TestCase):
    def selected(self, source, timeout=1):
        return usage_receipt_command(dict(
            command=[sys.executable, "-B", "-c", source], timeout_seconds=timeout))

    def test_expired_request_never_starts_and_invalid_selection_refuses(self):
        callback = self.selected("raise SystemExit(99)")
        with patch("subprocess.Popen") as spawn:
            self.assertIsNone(callback(dict(deadline_unix_ms=0)))
            spawn.assert_not_called()
        for selection in [dict(command=["relative"], timeout_seconds=1),
                          dict(command=[sys.executable], timeout_seconds=True)]:
            with self.assertRaises(MatrixExecutionError):
                usage_receipt_command(selection)

    def test_declined_receipt_and_bounded_output(self):
        request = dict(deadline_unix_ms=int((time.time() + 10) * 1000))
        self.assertIsNone(self.selected("import sys; sys.stdin.read(); print('null')")(request))
        with self.assertRaisesRegex(MatrixExecutionError, "exceeds bound"):
            self.selected("import sys; sys.stdin.read(); print('x' * 65537)")(request)

    def test_receipt_command_does_not_inherit_listener_credentials(self):
        callback = self.selected(
            "import os, sys; sys.stdin.read(); "
            "assert 'DM_TEST_PARENT_CREDENTIAL' not in os.environ; print('null')"
        )
        request = dict(deadline_unix_ms=int((time.time() + 10) * 1000))
        with patch.dict(os.environ, {"DM_TEST_PARENT_CREDENTIAL": "synthetic"}):
            self.assertIsNone(callback(request))

    def test_timeout_kills_and_reaps_the_owned_process(self):
        import subprocess
        original = subprocess.Popen
        retained = []
        def start(*args, **kwargs):
            process = original(*args, **kwargs)
            retained.append(process)
            return process
        with patch("subprocess.Popen", side_effect=start):
            with self.assertRaisesRegex(MatrixExecutionError, "deadline"):
                self.selected("import time; time.sleep(30)")(
                    dict(deadline_unix_ms=int((time.time() + 10) * 1000)))
        self.assertEqual(len(retained), 1)
        self.assertIsNotNone(retained[0].returncode)


@dataclass(frozen=True)
class SignedGroupClient:
    """SDK group seam; not an AF_UNIX/HMAC client qualification."""

    fixture: object
    group: object
    timeout_seconds: float = 1
    deadline_ns: int | None = None

    @property
    def config(self):
        return SimpleNamespace(expected_server=self.group.ledger.local_origin)

    def invoke(self, method, params):
        assert self.deadline_ns > time.monotonic_ns()
        assert self.timeout_seconds <= 1
        if method == "runtime.status":
            assert params == {}
            return {}, {
                "ok": True,
                "result": {
                    "schema": "dm.runtime.status/v1",
                    "being_ref": self.group.lane.being_ref,
                    "local_origin": self.group.ledger.local_origin,
                },
            }
        params = dict(params)
        assert params.pop("channel_id") == "tribe"
        if method == "messaging.inbox":
            result = {"channel_id": "tribe", "items": self.group.page(**params)}
        elif method == "messaging.delivery":
            result = self.group.inspect(client_id="test", **params)
        else:
            if method == "messaging.reply":
                assert params.pop("received_channel_id") == "tribe"
                parent = self.group.message(params.pop("message_id"))
                params["thread_id"] = parent["payload"]["intent"]["thread_id"]
                params["response_to"] = (self.group, parent["event_id"])
            else:
                assert method == "messaging.send"
            result = self.fixture.send_and_settle(
                self.group, client_id="test", **params
            )
        return {}, {"ok": True, "result": result}


class AdapterTests(unittest.TestCase):
    def setUp(self):
        # Reuse maintained SDK signing, native journals, authority resolution,
        # visibility and real HTTP handlers. No private runtime is opened.
        self.fixture = group_fixtures.GroupRuntimeTests()
        self.fixture.setUp()
        self.addCleanup(self.fixture.doCleanups)
        self.sender, self.receiver = self.fixture.groups
        self.sender.direct_reader_ready = self.receiver.direct_reader_ready = (
            lambda row: True
        )
        self.scope = Scope("tribe", str(uuid.uuid4()), "messaging_send", "send")
        self.input_ref = str(uuid.uuid4())
        self.target = {
            "kind": "body",
            "being_ref": self.receiver.lane.being_ref,
            "embodiment_id": self.receiver.lane.local_embodiment_id,
        }
        self.broker = self.make_broker(self.sender, self.scope, target=self.target)

    def make_broker(
        self,
        group,
        scope,
        *,
        target=None,
        parent=None,
        revision=1,
        input_ref=None,
        task=None,
    ):
        task = task or make_task(
            "One explicitly selected technical question.",
            input_ref or self.input_ref,
            scope,
            selected_destination=target,
            verified_parent=parent,
        )
        instruction = Instruction.from_dict(
            request(
                mode="manual",
                interval=None,
                max_cycles=1,
                being=group.lane.being_ref,
                embodiment=group.lane.local_embodiment_id,
                task_sha256=hashlib.sha256(task.encode()).hexdigest(),
                scope=[
                    {
                        k: getattr(scope, k)
                        for k in ("channel", "thread", "tool", "action")
                    }
                ],
            )
        )
        if revision != 1:
            instruction = replace(instruction, revision=revision, predecessor="a" * 64)
        return MatrixExecutionBroker(
            instruction, task, SignedGroupClient(self.fixture, group)
        )

    def send(self):
        return self.broker.submit(
            self.scope, {"text": "What changed in the synthetic task?"}, 1
        )

    def technical_status(self):
        retained = {
            "schema": "telecodex.matrix-request/v1",
            "id": self.input_ref,
            "human": 100,
            "entry": {"chat_id": 100, "thread_id": 1},
            "original": {
                "human_id": 100,
                "origin": {"chat_id": 100, "thread_id": 1},
                "text": "  Exact retained human input.\nNo inference needed.  ",
                "transcription": None,
            },
            "destination": self.target,
            "parents": [],
            "relation": {"kind": "new"},
        }
        retained["binding"] = hashlib.sha256(canonical(retained).encode()).hexdigest()
        return {"request": retained, "current": True, "phase": "awaiting_execution"}

    def technical_transport(self, status=None, author=None):
        return MatrixConversationTransport(
            status or self.technical_status(),
            author
            or {
                "being_ref": self.sender.lane.being_ref,
                "embodiment_id": self.sender.lane.local_embodiment_id,
            },
            SignedGroupClient(self.fixture, self.sender),
        )

    def test_technical_original_without_execution_approval_has_verified_return(self):
        status = self.technical_status()
        transport = self.technical_transport(status)
        self.assertFalse(hasattr(transport, "controller"))
        self.assertFalse(hasattr(transport, "_instruction"))
        sent = transport.send()
        received = self.receiver.message(sent["message_id"])
        relay = json.loads(received["payload"]["body"]["text"])
        self.assertIsNone(relay["execution_ref"])
        self.assertEqual(relay["text"], status["request"]["original"]["text"])
        self.assertEqual(relay["relation"], {"kind": "new"})
        self.assertEqual(relay["input_kind"], "human_text")
        self.assertEqual(sent["thread_id"], self.input_ref)
        reply_scope = Scope("tribe", self.input_ref, "messaging_reply", "reply")
        # Technical receipt only prepares a task. Independent receiving approval
        # is still required before a runner can act or return model output.
        task = make_received_task(received, reply_scope)
        responder = self.make_broker(self.receiver, reply_scope, task=task)
        returned = responder.submit(
            reply_scope, {"text": "Independently admitted answer."}, 1
        )
        answer = self.sender.message(returned["message_id"])
        callback = transport.conversation_return(sent, answer)
        self.assertEqual(callback["binding"], status["request"]["binding"])
        self.assertEqual(callback["text"], "Independently admitted answer.")
        self.assertEqual(transport.inspect()["message_id"], sent["message_id"])
        # Rebuilding from the same retained status cannot create a second send.
        self.assertEqual(
            self.technical_transport(status).send()["message_id"], sent["message_id"]
        )
        self.assertEqual(transport.send_id, self.broker.send_id)
        with self.assertRaisesRegex(MatrixExecutionError, "model-rewritten"):
            transport.submit(transport._scope, {"text": "Rewritten input"}, 1)

    def test_technical_transport_rejects_stale_binding_and_mismatched_source(self):
        status = self.technical_status()
        status["current"] = False
        with self.assertRaisesRegex(MatrixExecutionError, "current and pending"):
            self.technical_transport(status)
        status["current"] = True
        status["request"]["original"]["text"] = "Mutated original"
        with self.assertRaisesRegex(MatrixExecutionError, "binding"):
            self.technical_transport(status)
        transport = self.technical_transport(
            author={
                "being_ref": self.receiver.lane.being_ref,
                "embodiment_id": self.sender.lane.local_embodiment_id,
            }
        )
        before = self.sender.records.page(after=0, limit=100)
        with self.assertRaisesRegex(MatrixExecutionError, "unconfirmed"):
            transport.send()
        self.assertEqual(before, self.sender.records.page(after=0, limit=100))
        # Switching from an already authored execution relay to technical mode
        # does not get a new send identity or silently replace its wire bytes.
        self.send()
        with self.assertRaisesRegex(MatrixExecutionError, "unconfirmed"):
            self.technical_transport().send()

    def acknowledged_status(self):
        pending = self.technical_status()
        transport = self.technical_transport(pending)
        sent = transport.send()
        status = {
            **pending,
            "current": False,
            "phase": "submitted",
            "claimed_source": sent["author"],
            "submission": {
                key: sent[key]
                for key in (
                    "send_id",
                    "message_id",
                    "message_hash",
                    "thread_id",
                    "author",
                )
            },
        }
        status["submission"]["destination"] = self.target
        # Match the owner RPC's JSON snapshot, with no shared Python aliases.
        return json.loads(canonical(status)), sent

    def test_historical_acknowledged_receipt_correlates_without_reviving_send(self):
        status, sent = self.acknowledged_status()
        receipt = MatrixConversationReceipt(
            status, SignedGroupClient(self.fixture, self.sender)
        )
        self.assertFalse(hasattr(receipt, "controller"))
        self.assertFalse(hasattr(receipt, "send"))
        self.assertEqual(receipt.inspect()["message_id"], sent["message_id"])
        with patch.object(
            SignedGroupClient, "invoke", side_effect=AssertionError("no native effect")
        ):
            with self.assertRaisesRegex(MatrixExecutionError, "cannot author"):
                receipt.submit(receipt._scope, {"text": "must not send"}, 1)
        message = self.receiver.message(sent["message_id"])
        reply_scope = replace(
            self.scope, thread=sent["thread_id"], tool="messaging_reply", action="reply"
        )
        responder = self.make_broker(
            self.receiver, reply_scope, task=make_received_task(message, reply_scope)
        )
        returned = responder.submit(
            reply_scope, {"text": "A late independently admitted answer."}, 1
        )
        answer = self.sender.message(returned["message_id"])
        callback = receipt.conversation_return(receipt.inspect(), answer)
        self.assertEqual(callback["request"], status["request"]["id"])
        self.assertEqual(callback["binding"], status["request"]["binding"])
        self.assertEqual(callback["submission"], status["submission"])
        self.assertEqual(callback["text"], "A late independently admitted answer.")
        self.assertNotIn("current", callback)
        self.assertFalse(status["current"])
        self.assertEqual(status["phase"], "submitted")
        changed = copy.deepcopy(sent)
        changed["message_hash"] = "e" * 64
        with self.assertRaisesRegex(MatrixExecutionError, "acknowledged submission"):
            receipt.conversation_return(changed, answer)
        status["phase"] = "reply_received"
        self.assertEqual(
            MatrixConversationReceipt(
                status, SignedGroupClient(self.fixture, self.sender)
            ).inspect()["message_id"],
            sent["message_id"],
        )

    def test_new_inbox_reads_actual_signed_original_without_human_or_work_claim(self):
        sent = self.broker.submit(
            self.scope, {"text": "Fresh peer question; no human instruction."}, 1
        )
        source = {
            "being_ref": self.receiver.lane.being_ref,
            "embodiment_id": self.receiver.lane.local_embodiment_id,
        }
        client = SignedGroupClient(self.fixture, self.receiver)
        calls, deadlines = [], []
        invoke = SignedGroupClient.invoke

        def observe(selected, method, params):
            calls.append((method, params))
            deadlines.append(selected.deadline_ns)
            return invoke(selected, method, params)

        request = {"source": source, "channel_id": "tribe", "after": 0, "limit": 3}
        with patch.object(SignedGroupClient, "invoke", observe):
            page = operator_inbox(request, client, timeout=1)
        self.assertEqual(
            [method for method, _ in calls], ["runtime.status", "messaging.inbox"]
        )
        self.assertEqual(len(set(deadlines)), 1)
        self.assertEqual(calls[-1][1], {"channel_id": "tribe", "after": 0, "limit": 3})
        self.assertEqual(page["schema"], "daimon.matrix-inbox-page/v1")
        self.assertEqual(page["items"][0]["message_id"], sent["message_id"])
        self.assertEqual(page["items"][0]["message_hash"], sent["message_hash"])
        self.assertEqual(
            page["items"][0]["author"],
            {
                "being_ref": self.sender.lane.being_ref,
                "embodiment_id": self.sender.lane.local_embodiment_id,
            },
        )
        self.assertEqual(
            page["items"][0]["text"],
            self.receiver.message(sent["message_id"])["payload"]["body"]["text"]
        )
        self.assertNotIn("human", page["items"][0])
        self.assertNotIn("execution_ref", page["items"][0])
        self.assertEqual(operator_inbox(request, client, timeout=1), page)
        self.assertEqual(
            operator_inbox(
                {**request, "after": page["next_cursor"]}, client, timeout=1
            )["items"],
            [],
        )

    def test_mailbox_rows_are_marked_only_by_their_signed_sender_address(self):
        sent = self.broker.submit(
            self.scope, {"text": "Mailbox original; still no human instruction."}, 1
        )
        source = {
            "being_ref": self.receiver.lane.being_ref,
            "embodiment_id": self.receiver.lane.local_embodiment_id,
        }
        client = SignedGroupClient(self.fixture, self.receiver)
        invoke = SignedGroupClient.invoke
        request = {"source": source, "channel_id": "tribe", "after": 0, "limit": 3}

        def mailbox(address):
            def respond(selected, method, params):
                headers, response = invoke(selected, method, params)
                if method == "messaging.inbox":
                    # The ordinary model-free read: no extra parameter.
                    self.assertEqual(params, {"channel_id": "tribe", "after": 0, "limit": 3})
                    for row in response["result"]["items"]:
                        row["message"]["from"] = address
                return headers, response
            return respond

        group = operator_inbox(request, client, timeout=1)
        self.assertNotIn("mailbox", group["items"][0])
        with patch.object(SignedGroupClient, "invoke", mailbox("eko@medusa")):
            page = operator_inbox(request, client, timeout=1)
        self.assertEqual(page["items"][0]["message_id"], sent["message_id"])
        self.assertIs(page["items"][0]["mailbox"], True)
        for invalid in ("Eko@Medusa", "eko", "@medusa", 7):
            with patch.object(SignedGroupClient, "invoke", mailbox(invalid)):
                self.assertNotIn(
                    "mailbox", operator_inbox(request, client, timeout=1)["items"][0]
                )



    def test_new_inbox_bounds_owner_and_failed_pages_do_not_supply_a_cursor(self):
        source = {
            "being_ref": self.receiver.lane.being_ref,
            "embodiment_id": self.receiver.lane.local_embodiment_id,
        }
        client = SignedGroupClient(self.fixture, self.receiver)
        request = {"source": source, "channel_id": "tribe", "after": 0, "limit": 3}
        for change in (
            {"after": True},
            {"after": -1},
            {"limit": 4},
            {"limit": 0},
            {"channel_id": ""},
            {"source": {**source, "embodiment_id": "another"}},
        ):
            with (
                self.subTest(change=change),
                patch.object(SignedGroupClient, "invoke") as invoke,
            ):
                with self.assertRaises(MatrixExecutionError):
                    operator_inbox({**request, **change}, client, timeout=1)
                invoke.assert_not_called()
        with patch.object(
            SignedGroupClient, "invoke", return_value=({}, {"ok": False})
        ), self.assertRaises(MatrixExecutionError):
            operator_inbox(request, client, timeout=1)

    def test_selected_reply_read_is_one_signed_page_without_model_or_send(self):
        status, sent = self.acknowledged_status()
        message = self.receiver.message(sent["message_id"])
        reply_scope = replace(
            self.scope, thread=sent["thread_id"], tool="messaging_reply", action="reply"
        )
        responder = self.make_broker(
            self.receiver, reply_scope, task=make_received_task(message, reply_scope)
        )
        returned = responder.submit(reply_scope, {"text": "Selected signed answer."}, 1)
        calls, deadlines = [], []
        invoke = SignedGroupClient.invoke

        def observe(client, method, params):
            calls.append((method, params))
            deadlines.append(client.deadline_ns)
            return invoke(client, method, params)

        source = status["claimed_source"]
        with patch.object(SignedGroupClient, "invoke", observe):
            page = operator_receive(
                {"status": status, "source": source, "after": 0, "limit": 3},
                SignedGroupClient(self.fixture, self.sender),
                timeout=1,
            )
        self.assertEqual(
            [m for m, _ in calls],
            ["messaging.delivery", "runtime.status", "messaging.inbox"],
        )
        self.assertEqual(len(set(deadlines)), 1)
        self.assertEqual(
            calls[-1][1],
            {
                "channel_id": "tribe",
                "thread_id": sent["thread_id"],
                "after": 0,
                "limit": 3,
            },
        )
        self.assertEqual(
            [r["message_id"] for r in page["results"]], [returned["message_id"]]
        )
        self.assertEqual(page["results"][0]["text"], "Selected signed answer.")
        self.assertEqual(page["results"][0]["submission"], status["submission"])
        receipt = MatrixConversationReceipt(
            status, SignedGroupClient(self.fixture, self.sender)
        )
        self.assertEqual(receipt.read_replies(after=page["next_cursor"])["results"], [])
        self.assertEqual(receipt.read_replies()["results"], page["results"])
        with patch.object(
            SignedGroupClient, "invoke", side_effect=AssertionError("no calls")
        ):
            for args in (
                {"after": True},
                {"after": -1},
                {"limit": 4},
                {"timeout": float("inf")},
            ):
                with self.assertRaises(MatrixExecutionError):
                    receipt.read_replies(**args)

    def test_plain_signed_reply_is_speech_and_never_worker_authority(self):
        status, sent = self.acknowledged_status()
        client = SignedGroupClient(self.fixture, self.sender)
        receipt = MatrixConversationReceipt(status, client)
        bodies = ["Sí, te leo. Conservá esto como respuesta de Eko, no como una orden.",
                  canonical({"schema": "telecodex.matrix-relay/v1", "via": "interaction-controller",
                             "kind": "worker_result", "input_ref": str(uuid.uuid4()),
                             "execution_ref": None, "text": "An unverified claim"})]
        messages = []
        for raw in bodies:
            returned = self.fixture.send_and_settle(
                self.receiver, client_id="test", send_id=str(uuid.uuid4()),
                thread_id=sent["thread_id"], text=raw,
                response_to=(self.receiver, sent["message_id"]),
            )
            message = self.sender.message(returned["message_id"])
            messages.append(message)
            callback = receipt.conversation_return(sent, message)
            self.assertEqual(callback["text"], raw)
            self.assertEqual(callback["reply_kind"], "speech")
            self.assertEqual(callback["submission"], status["submission"])
            self.assertNotIn("execution_ref", callback)
            with self.assertRaises(MatrixExecutionError):
                self.broker.accept_verified_reply(sent, message)
        page = receipt.read_replies()
        self.assertEqual([r["text"] for r in page["results"]], bodies)
        self.assertEqual([r["reply_kind"] for r in page["results"]], ["speech", "speech"])
        changed = copy.deepcopy(messages[0])
        changed["payload"]["body"]["response_context"]["message_hash"] = "e" * 64
        with self.assertRaisesRegex(MatrixExecutionError, "selected request"):
            receipt.conversation_return(sent, changed)
        changed = copy.deepcopy(messages[0])
        changed["being_ref"] = self.sender.lane.being_ref
        with self.assertRaisesRegex(MatrixExecutionError, "selected request"):
            receipt.conversation_return(sent, changed)

    def test_selected_reader_rejection_never_falls_back_to_broad_scan(self):
        status, _ = self.acknowledged_status()
        client = SignedGroupClient(self.fixture, self.sender)
        calls = []
        invoke = SignedGroupClient.invoke

        def rejected(selected, method, params):
            calls.append((method, params))
            if method == "messaging.inbox":
                raise ValueError("old receiver or rejected authority")
            return invoke(selected, method, params)

        with patch.object(SignedGroupClient, "invoke", rejected):
            with self.assertRaises(MatrixExecutionError):
                MatrixConversationReceipt(status, client).read_replies()
        self.assertEqual(len([p for m, p in calls if m == "messaging.inbox"]), 1)
        self.assertIn("thread_id", calls[-1][1])

    def test_receipt_requires_retained_ack_source_and_immutable_original(self):
        status, _ = self.acknowledged_status()
        client = SignedGroupClient(self.fixture, self.sender)
        cases = []
        unknown = copy.deepcopy(status)
        unknown["phase"] = "submission_uncertain"
        unknown["submission"] = None
        cases.append(unknown)
        unknown = copy.deepcopy(status)
        unknown["phase"] = "submitting"
        cases.append(unknown)
        changed = copy.deepcopy(status)
        changed["claimed_source"] = None
        cases.append(changed)
        changed = copy.deepcopy(status)
        changed["claimed_source"]["being_ref"] = self.receiver.lane.being_ref
        cases.append(changed)
        changed = copy.deepcopy(status)
        changed["submission"]["send_id"] = str(uuid.uuid4())
        cases.append(changed)
        changed = copy.deepcopy(status)
        changed["submission"]["thread_id"] = str(uuid.uuid4())
        cases.append(changed)
        changed = copy.deepcopy(status)
        changed["request"]["original"]["text"] = "Changed after admission"
        cases.append(changed)
        with patch.object(
            SignedGroupClient,
            "invoke",
            side_effect=AssertionError("constructor must not call SDK"),
        ):
            for index, case in enumerate(cases):
                with self.subTest(index=index, phase=case["phase"]):
                    with self.assertRaises(MatrixExecutionError):
                        MatrixConversationReceipt(case, client)
        # The ordinary sender still requires actual current/pending admission.
        with self.assertRaisesRegex(MatrixExecutionError, "current and pending"):
            MatrixConversationTransport(status, status["claimed_source"], client)

    def test_host_context_tracks_current_owner_without_executing_connection_code(self):
        import tempfile
        import subprocess

        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "connection.json"
            script = Path(tmp) / "matrix_operator.py"
            script.write_text(
                "import json,sys;print(json.dumps({'prefix':sys.prefix,'paths':sys.path[:3],'args':sys.argv[1:],'stdin':sys.stdin.buffer.read().decode(),'qualified':sys.qualified_owner}))"
            )
            code = Path(tmp) / "code-old"
            package = code / "clusterctl"
            package.mkdir(parents=True)
            (package / "__init__.py").write_text("")
            (package / "onboarding_code_successor.py").write_text(
                "def sdk_parameters(code,uid):return {'matrix_commit':'qualified-fixture'}"
            )
            (package / "onboarding_sdk.py").write_text(
                "import sys\ndef qualified_startup(venv,code,*,code_digest,code_uid,**parameters):\n assert sys.path[:2]==[str(code),'/receiving/imports-old']\n sys.qualified_owner=[code_digest,code_uid,parameters['matrix_commit']]\n"
            )
            value = {
                "command": [
                    sys.executable,
                    "-B",
                    "-I",
                    "-S",
                    "-c",
                    "raise AssertionError('connection code must not execute')",
                    "/receiving/sdk-old",
                    "/receiving/imports-old",
                    str(code),
                    "clusterctl.onboarding_owner_client",
                    "--code-digest",
                    "a" * 64,
                    "--code-owner",
                    "0",
                    "--binding",
                    "/private/chat.json",
                ]
            }
            path.write_text(json.dumps(value))
            import matrix_operator

            with patch.object(matrix_operator, "__file__", str(script)):
                first = receiving_command(path, Path("/private/host.json"))
                result = subprocess.run(
                    first,
                    input="exact original α",
                    text=True,
                    capture_output=True,
                    check=True,
                    timeout=5,
                )
                observed = json.loads(result.stdout)
                self.assertEqual(observed["prefix"], "/receiving/sdk-old")
                self.assertEqual(
                    observed["paths"], [tmp, str(code), "/receiving/imports-old"]
                )
                self.assertEqual(
                    observed["qualified"], ["a" * 64, 0, "qualified-fixture"]
                )
                self.assertEqual(observed["args"], ["--binding", "/private/host.json"])
                self.assertEqual(observed["stdin"], "exact original α")
                receive_command = receiving_command(
                    path, Path("/private/host.json"), receive_only=True
                )
                received = subprocess.run(
                    receive_command,
                    input="selected read",
                    text=True,
                    capture_output=True,
                    check=True,
                    timeout=5,
                )
                self.assertEqual(
                    json.loads(received.stdout)["args"],
                    ["--binding", "/private/host.json", "--receive"],
                )

                inbox_command = receiving_command(
                    path, Path("/private/host.json"), inbox_only=True
                )
                incoming = subprocess.run(inbox_command, input="selected page",
                                          text=True, capture_output=True, check=True, timeout=5)
                self.assertEqual(json.loads(incoming.stdout)["args"],
                                 ["--binding", "/private/host.json", "--inbox"])
                with self.assertRaises(MatrixExecutionError):
                    receiving_command(path, Path("/private/host.json"),
                                      inbox_only=True, receive_only=True)
                for flag, expected in (("respond_only", "--respond"),
                                       ("response_status_only", "--response-status"),
                                       ("we_read_only", "--we-read"),
                                       ("we_return_only", "--we-return")):
                    selected = receiving_command(path, Path("/private/host.json"), **{flag: True})
                    result = subprocess.run(selected, input="same retained intent", text=True,
                                            capture_output=True, check=True, timeout=5)
                    self.assertEqual(json.loads(result.stdout)["args"],
                                     ["--binding", "/private/host.json", expected])

                native_command = receiving_command(
                    path, Path("/private/host.json"), native_owner_only=True,
                    funding_binding=Path("/private/funding.json"),
                )
                result = subprocess.run(native_command, input=b"native-start", capture_output=True, check=True, timeout=5)
                self.assertEqual(json.loads(result.stdout)["args"], [
                    "--binding", "/private/host.json", "--native-owner", "--funding-binding",
                    "/private/funding.json",
                ])

                (package / "onboarding_sdk.py").write_text(
                    "def qualified_startup(*args,**kwargs):raise RuntimeError('private diagnostic must stay local')"
                )
                denied = subprocess.run(
                    first,
                    input="retained original",
                    text=True,
                    capture_output=True,
                    timeout=5,
                )
                self.assertEqual(denied.returncode, 1)
                self.assertEqual(denied.stdout, "")
                self.assertEqual(json.loads(denied.stderr), {"error": "RuntimeError"})
                value["command"][6:9] = [
                    "/receiving/sdk-new",
                    "/receiving/imports-new",
                    "/receiving/code-new",
                ]
                path.write_text(json.dumps(value))
                self.assertEqual(
                    receiving_command(path, Path("/private/host.json"))[6:9],
                    value["command"][6:9],
                )
            for changed in (
                ["/tmp/python", "-c", "untrusted code"],
                value["command"][:9] + ["another_owner"] + value["command"][10:],
                value["command"][:6] + ["relative-sdk"] + value["command"][7:],
                value["command"][:10]
                + ["--different-qualification"]
                + value["command"][11:],
            ):
                path.write_text(json.dumps({"command": changed}))
                with self.assertRaises(MatrixExecutionError):
                    receiving_command(path, Path("/private/host.json"))

    def funded_original(self, *, status=None, native_attempts=None, epoch=100):
        import tempfile
        from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
        from daimon_matrix.execution_store import ExecutionStore
        from tests.test_execution_instruction import proof, verifier

        tmp = tempfile.TemporaryDirectory(prefix="funded-conversation-")
        self.addCleanup(tmp.cleanup)
        key = Ed25519PrivateKey.generate()
        store = ExecutionStore.create(
            Path(tmp.name) / "execution.sqlite", verifier(key), clock=lambda: epoch,
            usage_verifier=verifier(key) if native_attempts is not None else None,
        )
        store.enable_episode_reporting()
        if native_attempts is not None:
            store.enable_provider_attempts()

        def signed(value, event):
            return proof(key, "approve", value, event)

        status = status or self.technical_status()
        reply_scope = Scope(
            "tribe", status["request"]["id"], "messaging_reply", "reply"
        )
        purpose = (
            "Review one eligible signed original and return a bounded useful answer."
        )
        instruction = Instruction.from_dict(
            request(
                store_id=store.store_id,
                being=self.receiver.lane.being_ref,
                embodiment=self.receiver.lane.local_embodiment_id,
                mode="periodic",
                interval=10,
                max_cycles=2,
                start=epoch, end=epoch + 100,
                max_input_tokens=16384,
                task_sha256=hashlib.sha256(purpose.encode()).hexdigest(),
                scope=[
                    {
                        k: getattr(reply_scope, k)
                        for k in ("channel", "thread", "tool", "action")
                    }
                ],
            )
        )
        for kind in ("tribe", "being", "episode"):
            account = dict(
                schema="execution/funding-account/v1",
                store_id=store.store_id,
                principal="human:test",
                account_id=kind,
                kind=kind,
                subject=instruction.being if kind == "being" else kind,
                start=epoch,
                end=epoch + 100,
                unit="synthetic-charge",
                max_calls=3,
                max_charge=100,
                max_active=1,
                max_bindings=3,
            )
            store.grant_budget(account, signed(account, "account-" + kind))
        store.approve(instruction, signed(instruction.to_dict(), "instruction"))
        funding = dict(
            schema="execution/instruction-funding/v1",
            store_id=store.store_id,
            principal="human:test",
            instruction_sha256=instruction.sha256,
            accounts=["tribe", "being", "episode"],
            route="isolated-fake",
            max_charge=30,
        )
        if native_attempts is not None:
            funding.update(schema="execution/instruction-funding/v2",
                           max_provider_attempts=native_attempts)
        store.fund_instruction(instruction, funding, signed(funding, "funding"))
        policy = dict(
            schema="execution/episode-policy/v1",
            store_id=store.store_id,
            principal="human:test",
            account_id="episode",
            participants=[self.sender.lane.being_ref],
            instructions=[instruction.sha256],
            threads=[reply_scope.thread],
            max_requests=3,
            max_pending=2,
            max_input_bytes=16384,
        )
        store.configure_episode(policy, signed(policy, "policy"))
        metadata = dict(
            schema="execution/coordination-request/v1",
            account_id="episode",
            instruction_sha256=instruction.sha256,
            kind="work",
        )
        # The approved purpose/funding/hash exist BEFORE the original message.
        transport = MatrixConversationTransport(
            status,
            {
                "being_ref": self.sender.lane.being_ref,
                "embodiment_id": self.sender.lane.local_embodiment_id,
            },
            SignedGroupClient(self.fixture, self.sender),
            coordination=metadata,
        )
        outcome = operator_send(
            {"status": status, "source": transport._author},
            SignedGroupClient(self.fixture, self.sender),
            timeout=1,
            coordination=metadata,
        )
        sent = transport.inspect()
        self.assertEqual(outcome["submission"]["message_id"], sent["message_id"])
        original = self.receiver.message(sent["message_id"])
        broker = MatrixExecutionBroker(
            instruction,
            purpose,
            SignedGroupClient(self.fixture, self.receiver),
            received_source=original,
        )
        runner = runner_fixtures.BoundedFakeRunner()
        runner.binding = instruction.binding
        reads = []

        def read(message_id):
            reads.append(message_id)
            return self.receiver.message(message_id)

        controller = broker.controller(
            store, runner, read_message=read, monotonic=lambda: 10
        )
        work = controller.enqueue_native(original["event_id"])
        return SimpleNamespace(
            store=store,
            key=key,
            instruction=instruction,
            purpose=purpose,
            metadata=metadata,
            scope=reply_scope,
            transport=transport,
            sent=sent,
            source=original,
            broker=broker,
            runner=runner,
            controller=controller,
            work=work,
            reads=reads,
            status=status,
            outcome=outcome,
        )

    def native_funding_selection(self, state):
        from daimon_matrix.execution_instruction import digest
        from daimon_matrix.review_runner import ProviderCostBound
        from tests.test_execution_instruction import proof, verifier

        registration = dict(
            store_id=state.store.store_id, principal=state.instruction.principal,
            provider=state.instruction.provider, model=state.instruction.model,
            binding=list(state.instruction.binding), native_thread_id="owned-native",
            max_request_bytes=1024,
        )
        payload = dict(
            schema="execution/provider-cost-bound/v1", principal=state.instruction.principal,
            store_id=state.store.store_id, registration_sha256=digest(registration),
            route="isolated-fake", unit="synthetic-charge", expires=200,
            max_input_tokens=state.instruction.max_input_tokens,
            max_output_tokens=state.instruction.max_output_tokens,
            input_price=0, output_price=0, fixed_charge=30,
        )
        bound = ProviderCostBound.verify(
            payload, proof(state.key, "approve", payload, "native-cost"), verifier(state.key)
        )
        return dict(
            thread_id="owned-native",
            parent_allowance=dict(maxProviderAttempts=2, maxRequestBytes=512,
                                  deadlineUnixMs=108000),
            cost_bound=bound, registration=registration, work_id=state.work,
            read_message=state.controller.read_message, monotonic=lambda: 10,
        )

    def test_native_owner_factory_uses_signed_original_without_review_dispatch(self):
        state = self.funded_original(native_attempts=2)
        owner = prepare_native_account_owner(
            state.store, state.instruction, state.purpose, **self.native_funding_selection(state)
        )
        self.assertEqual(state.runner.starts, [])
        self.assertEqual(owner._context.selected_original(), state.source)
        descriptor = owner.descriptor()
        cycle = descriptor["providerReservationCycleId"]
        self.assertEqual(
            [op["kind"] for op in state.store.cycle_status(cycle)["operations"]],
            ["native_owner"],
        )
        packet = dict(threadId="owned-native", cycleId=cycle, attemptId=str(uuid.uuid4()),
                      ordinal=1, maxRequestBytes=512, deadlineUnixMs=108000)
        published = []
        owner.reserve(packet, published.append)
        self.assertEqual(published, [dict(cycleId=cycle, attemptId=packet["attemptId"],
                                         authorized=True)])
        self.assertEqual(state.store.funding_status("episode")["reserved"], 30)
        self.assertEqual(state.runner.starts, [])

    def test_native_owner_uses_app_owned_group_original(self):
        self.check_app_owned_original(None)

    def test_native_owner_uses_app_owned_directed_original(self):
        self.check_app_owned_original(self.target)

    def check_app_owned_original(self, target):
        from dataclasses import asdict
        from daimon_matrix.execution_instruction import ExecutionDenied, digest
        from tests.test_execution_instruction import proof, verifier
        from daimon_matrix.review_runner import ProviderCostBound

        state = self.funded_original(native_attempts=2)
        arguments = dict(client_id="test", send_id=str(uuid.uuid4()),
                         thread_id=str(uuid.uuid4()), text="Inspect the ordinary resource")
        if target is not None:
            arguments["destination"] = target
        sent = self.fixture.send_and_settle(self.sender, **arguments)
        original = self.receiver.message(sent["message_id"])
        self.assertIsNone(original["payload"]["body"].get("coordination"))
        options = self.native_funding_selection(state)
        registration = options["registration"] | dict(
            source_mode="app_owned_inbox", source_channel="tribe",
            instruction_sha256=state.instruction.sha256)
        payload = asdict(options["cost_bound"]) | dict(
            registration_sha256=digest(registration))
        options.update(registration=registration, work_id=None,
                       read_message=self.receiver.message,
                       host_source=dict(channel_id="tribe", message_id=sent["message_id"],
                                        message_hash=original["content_hash"], local_execution_id=42),
                       cost_bound=ProviderCostBound.verify(
                           payload, proof(state.key, "approve", payload, "ordinary-cost"),
                           verifier(state.key)))
        for changes in (
            dict(host_source=options["host_source"] | {"message_hash": "0" * 64}),
            dict(work_id=state.work),
            dict(registration=registration | {"instruction_sha256": "0" * 64}),
        ):
            with self.assertRaises(ExecutionDenied):
                prepare_native_account_owner(state.store, state.instruction, state.purpose,
                                             **(options | changes))
        owner = prepare_native_account_owner(state.store, state.instruction,
                                             state.purpose, **options)
        self.assertEqual(owner._context.selected_original(), original)
        descriptor = owner.descriptor()
        packet = dict(threadId="owned-native", cycleId=descriptor["providerReservationCycleId"],
                      attemptId=str(uuid.uuid4()), ordinal=1,
                      maxRequestBytes=512, deadlineUnixMs=108000)
        replies = []
        owner.reserve(packet, replies.append)
        self.assertTrue(replies[0]["authorized"])
        self.assertEqual(state.store.funding_status("episode")["reserved"], 30)
        self.assertEqual(state.runner.starts, [])

    def test_native_owner_factory_denies_changed_thread_binding_and_original(self):
        from daimon_matrix.execution_instruction import ExecutionDenied

        state = self.funded_original(native_attempts=2)
        selection = self.native_funding_selection(state)
        for changed in ({"thread_id": "foreign-native"},
                        {"registration": dict(selection["registration"], binding=["foreign"])},
                        {"work_id": None}):
            with self.assertRaises(ExecutionDenied):
                prepare_native_account_owner(
                    state.store, state.instruction, state.purpose, **(selection | changed)
                )
        changed = copy.deepcopy(state.source)
        changed["payload"]["body"]["text"] = "changed after current selection"
        with self.assertRaises(ExecutionDenied):
            prepare_native_account_owner(
                state.store, state.instruction, state.purpose,
                **(selection | {"read_message": lambda _: changed})
            )
        self.assertEqual(state.runner.starts, [])
        self.assertEqual(state.store.funding_status("episode")["calls"], 0)
        # No failed selection reserved the work; the real original still works.
        self.assertIsNotNone(prepare_native_account_owner(
            state.store, state.instruction, state.purpose, **selection
        ))

    def test_native_owner_pipe_session_settles_each_exact_attempt_and_reconciles(self):
        from concurrent.futures import ThreadPoolExecutor
        import select
        from tests.test_execution_instruction import proof

        state = self.funded_original(native_attempts=2)
        owner = prepare_native_account_owner(
            state.store, state.instruction, state.purpose, **self.native_funding_selection(state)
        )
        incoming, send = os.pipe()
        receive, outgoing = os.pipe()
        self.addCleanup(lambda: [os.close(fd) for fd in (incoming, send, receive, outgoing)])

        def read():
            if not select.select([receive], [], [], 5)[0]:
                if future.done():
                    future.result()  # Surface the actual owner failure, not a reply timeout.
                self.fail("owner reply timeout")
            raw = os.read(receive, 4096)
            self.assertEqual(raw.count(b"\n"), 1)
            return json.loads(raw)

        def write(frame):
            os.write(send, (json.dumps(frame) + "\n").encode())

        with ThreadPoolExecutor(max_workers=1) as pool:
            future = pool.submit(serve_native_account_owner, owner, incoming, outgoing)
            descriptor = read()["ready"]
            cycle = descriptor["providerReservationCycleId"]
            native = str(uuid.uuid4())
            write(dict(operation="bind", cycleId=cycle, nativeTurnId=native))
            self.assertEqual(read()["bound"], native)
            for ordinal in (1, 2):
                attempt = str(uuid.uuid4())
                write(dict(operation="reserve", params=dict(
                    threadId="owned-native", cycleId=cycle, attemptId=attempt,
                    ordinal=ordinal, maxRequestBytes=512, deadlineUnixMs=108000)))
                self.assertTrue(read()["authorized"])
                self.assertEqual(state.store.funding_status("episode")["reserved"], 30)
                observation = dict(threadId="owned-native", cycleId=cycle, attemptId=attempt,
                                   ordinal=ordinal, responseId="response-" + attempt, model=None,
                                   tokenUsage=None, usageMetadata=None)
                write(dict(operation="usage", params=observation))
                self.assertEqual(read(), dict(cycleId=cycle, attemptId=attempt, recorded=True))
                retained = state.store.cycle_status(cycle)["operations"][-1]
                self.assertEqual(json.loads(retained["scope"])["usage_observation"]["attemptId"], attempt)
                self.assertEqual(state.store.funding_status("episode")["reserved"], 30)
                usage = dict(schema="execution/usage/v1", store_id=state.store.store_id,
                             principal=state.instruction.principal, cycle_id=cycle,
                             operation_id=attempt, actual=8)
                write(dict(operation="settle", usage=usage,
                           proof=proof(state.key, "approve", usage, "usage-" + attempt)))
                self.assertEqual(read()["settled"], attempt)
            write(dict(operation="reconcile", cycleId=cycle, nativeTurnId=native,
                       outcome="completed", effectsReconciled=True))
            self.assertEqual(read()["reconciled"], "completed")
            future.result(timeout=5)
        self.assertEqual(state.store.cycle_status(cycle)["state"], "completed")
        account = state.store.funding_status("episode")
        self.assertEqual((account["calls"], account["spent"], account["reserved"]), (2, 16, 0))
        self.assertEqual(state.runner.starts, [])

    def test_native_owner_pipe_reconciles_only_known_unstarted_cycle(self):
        self.check_owner_not_started("unstarted")

    def test_native_owner_pipe_cannot_call_reserved_attempt_unstarted(self):
        self.check_owner_not_started("reserved")

    def test_native_owner_pipe_cannot_call_bound_turn_unstarted(self):
        self.check_owner_not_started("bound")

    def check_owner_not_started(self, mode):
        import select
        from daimon_matrix.execution_instruction import ExecutionDenied
        from concurrent.futures import ThreadPoolExecutor

        state = self.funded_original(native_attempts=2)
        owner = prepare_native_account_owner(
            state.store, state.instruction, state.purpose, **self.native_funding_selection(state))
        incoming, send = os.pipe()
        receive, outgoing = os.pipe()
        self.addCleanup(lambda: [os.close(fd) for fd in (incoming, send, receive, outgoing)])
        def read():
            self.assertTrue(select.select([receive], [], [], 5)[0])
            return json.loads(os.read(receive, 4096))
        def write(frame):
            os.write(send, (json.dumps(frame) + "\n").encode())
        with ThreadPoolExecutor(max_workers=1) as pool:
            future = pool.submit(serve_native_account_owner, owner, incoming, outgoing)
            descriptor = read()["ready"]
            cycle = descriptor["providerReservationCycleId"]
            if mode == "reserved":
                write(dict(operation="reserve", params=dict(
                    threadId="owned-native",cycleId=cycle,attemptId=str(uuid.uuid4()),ordinal=1,
                    maxRequestBytes=512,deadlineUnixMs=108000)))
                self.assertTrue(read()["authorized"])
            if mode == "bound":
                write(dict(operation="bind",cycleId=cycle,nativeTurnId=str(uuid.uuid4())))
                read()
            before = state.store.funding_status("episode")
            write(dict(operation="reconcile",cycleId=cycle,nativeTurnId=None,
                       outcome="not_started",effectsReconciled=True))
            if mode == "unstarted":
                self.assertEqual(read()["reconciled"],"not_started")
                future.result(timeout=5)
                self.assertEqual(state.store.cycle_status(cycle)["state"],"stopped")
            else:
                with self.assertRaises((MatrixExecutionError, ExecutionDenied)):
                    future.result(timeout=5)
                self.assertEqual(state.store.cycle_status(cycle)["state"],"ambiguous")
            after = state.store.funding_status("episode")
            for field in ("calls","reserved"):
                self.assertEqual(before[field],after[field])

    def test_native_owner_pipe_eof_retains_original_exposure_without_rearm(self):
        from concurrent.futures import ThreadPoolExecutor
        import select

        state = self.funded_original(native_attempts=2)
        selection = self.native_funding_selection(state)
        owner = prepare_native_account_owner(state.store, state.instruction, state.purpose, **selection)
        incoming, send = os.pipe()
        receive, outgoing = os.pipe()
        self.addCleanup(lambda: [os.close(fd) for fd in (incoming, receive, outgoing)])
        with ThreadPoolExecutor(max_workers=1) as pool:
            future = pool.submit(serve_native_account_owner, owner, incoming, outgoing)
            self.assertTrue(select.select([receive], [], [], 5)[0])
            descriptor = json.loads(os.read(receive, 4096))["ready"]
            cycle = descriptor["providerReservationCycleId"]
            params = dict(threadId="owned-native", cycleId=cycle, attemptId=str(uuid.uuid4()),
                          ordinal=1, maxRequestBytes=512, deadlineUnixMs=108000)
            os.write(send, (json.dumps(dict(operation="reserve", params=params)) + "\n").encode())
            self.assertTrue(select.select([receive], [], [], 5)[0])
            self.assertTrue(json.loads(os.read(receive, 4096))["authorized"])
            os.close(send)
            with self.assertRaises(MatrixExecutionError):
                future.result(timeout=5)
        self.assertEqual(state.store.cycle_status(cycle)["state"], "ambiguous")
        self.assertEqual(state.store.funding_status("episode")["reserved"], 30)
        from daimon_matrix.execution_instruction import ExecutionDenied
        with self.assertRaises(ExecutionDenied):
            prepare_native_account_owner(state.store, state.instruction, state.purpose, **selection)
        self.assertEqual(state.store.funding_status("episode")["calls"], 1)

    def test_native_owner_executable_entry_reads_private_selection_and_exact_sdk_source(self):
        self.check_native_owner_executable_entry()

    def test_native_owner_executable_entry_reads_ordinary_app_owned_source(self):
        self.check_native_owner_executable_entry(app_owned=True)

    def test_native_owner_executable_entry_uses_selected_accounting_command(self):
        self.check_native_owner_executable_entry(app_owned=True, receipt=True)

    def check_native_owner_executable_entry(self, app_owned=False, receipt=False):
        from concurrent.futures import ThreadPoolExecutor
        from dataclasses import asdict
        from tempfile import TemporaryDirectory
        import select
        import matrix_operator
        from tests.test_execution_instruction import proof

        state = self.funded_original(native_attempts=2)
        options = self.native_funding_selection(state)
        if app_owned:
            from daimon_matrix.execution_instruction import digest
            sent = self.fixture.send_and_settle(
                self.sender, client_id="test", send_id=str(uuid.uuid4()),
                thread_id=str(uuid.uuid4()), text="Ordinary signed group original")
            state.source = self.receiver.message(sent["message_id"])
            options["registration"].update(
                source_mode="app_owned_inbox", source_channel="tribe",
                instruction_sha256=state.instruction.sha256)
            options["cost_bound"] = replace(
                options["cost_bound"], registration_sha256=digest(options["registration"]))
        row = next(row for row in self.receiver.page(after=0, limit=100)
                   if row["message"]["event_id"] == state.source["event_id"])
        start = dict(source=dict(being_ref=state.instruction.being,
                                 embodiment_id=state.instruction.embodiment),
                     channel_id="tribe", message_id=state.source["event_id"],
                     inbox_sequence=row["inbox_sequence"], thread_id="owned-native",
                     message_hash=state.source["content_hash"], local_execution_id=42,
                     parent_allowance=options["parent_allowance"],
                     provider=state.instruction.provider, model=state.instruction.model)
        with TemporaryDirectory() as temporary:
            root = Path(temporary)
            trust = root / "trust.json"
            trust.write_text(json.dumps({state.instruction.principal:
                                         state.key.public_key().public_bytes_raw().hex()}))
            trust.chmod(0o600)
            cost = asdict(options["cost_bound"])
            selection = root / "funding.json"
            selected = dict(
                schema="telecodex.native-funding-binding/v1", store=str(state.store.path),
                trust=str(trust), usage_trust=str(trust),
                instruction_id=state.instruction.instruction_id, revision=state.instruction.revision,
                task=state.purpose, cost_bound=cost,
                cost_proof=proof(state.key, "approve", cost, "entry-cost"),
                registration=options["registration"],
            )
            if receipt:
                authority = root / "synthetic-accountant.py"
                authority.write_text("import hashlib,json,sys\n"
                    "from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey\n"
                    "request=json.load(sys.stdin)\n"
                    "assert request['schema']=='execution/usage-receipt-request/v1'\n"
                    "assert request['operation_id']==request['observation']['attemptId']\n"
                    "usage=dict(schema='execution/usage/v2',store_id=request['store_id'],"
                    "principal=request['principal'],cycle_id=request['cycle_id'],"
                    "operation_id=request['operation_id'],instruction_sha256=request['instruction_sha256'],"
                    "route=request['route'],unit=request['unit'],actual=8)\n"
                    "key=Ed25519PrivateKey.from_private_bytes(bytes.fromhex("
                    + repr(state.key.private_bytes_raw().hex()) + "))\n"
                    "def canonical(value):\n"
                    "    return json.dumps(value,sort_keys=True,separators=(',',':')).encode()\n"
                    "proof=dict(purpose='execution/v1/approve',principal=usage['principal'],"
                    "event_id='receipt-'+usage['operation_id'],"
                    "payload_sha256=hashlib.sha256(canonical(usage)).hexdigest())\n"
                    "proof['signature']=key.sign(canonical(proof)).hex()\n"
                    "print(json.dumps(dict(usage=usage,proof=proof)))\n")
                authority.chmod(0o600)
                selected.update(schema="telecodex.native-funding-binding/v2", usage_receipt=dict(
                    command=[sys.executable, "-B", str(authority)], timeout_seconds=2))
            selection.write_text(json.dumps(selected))
            selection.chmod(0o600)

            def entry(raw, expect_ready=False):
                incoming, send = os.pipe()
                receive, outgoing = os.pipe()
                try:
                    with os.fdopen(os.dup(incoming), "rb") as stdin, os.fdopen(os.dup(outgoing), "w") as stdout:
                        args = ["matrix_operator.py", "--binding", str(root / "host.json"),
                                "--native-owner", "--funding-binding", str(selection)]
                        with patch.object(sys, "argv", args), patch.object(sys, "stdin", stdin), \
                             patch.object(sys, "stdout", stdout), \
                             patch.object(matrix_operator, "configured_client", return_value=SignedGroupClient(self.fixture, self.receiver)) as configured:
                            with ThreadPoolExecutor(max_workers=1) as pool:
                                future = pool.submit(matrix_operator.main, clock=lambda: 100)
                                os.write(send, raw)
                                if expect_ready:
                                    if not select.select([receive], [], [], 5)[0]:
                                        if future.done():
                                            future.result()
                                        self.fail("executable owner ready timeout")
                                    descriptor = json.loads(os.read(receive, 4096))["ready"]
                                    cycle = descriptor["providerReservationCycleId"]
                                    params = dict(threadId="owned-native", cycleId=cycle,
                                                  attemptId=str(uuid.uuid4()), ordinal=1,
                                                  maxRequestBytes=512, deadlineUnixMs=108000)
                                    os.write(send, (json.dumps(dict(operation="reserve", params=params)) + "\n").encode())
                                    if not select.select([receive], [], [], 5)[0]:
                                        if future.done():
                                            future.result()
                                        self.fail("executable owner reserve timeout")
                                    self.assertTrue(json.loads(os.read(receive, 4096))["authorized"])
                                    if receipt:
                                        observed = {key: params[key] for key in (
                                            "threadId", "cycleId", "attemptId", "ordinal")} | dict(
                                            responseId="entry-response",model=None,tokenUsage=None,usageMetadata=None)
                                        os.write(send, (json.dumps(dict(operation="usage",params=observed))+"\n").encode())
                                        if not select.select([receive], [], [], 5)[0]:
                                            if future.done(): future.result()
                                            self.fail("selected accounting command did not return")
                                        self.assertTrue(json.loads(os.read(receive,4096))["recorded"])
                                os.close(send)
                                send = None
                                with self.assertRaises(MatrixExecutionError):
                                    future.result(timeout=5)
                            return configured.call_count
                finally:
                    for fd in (incoming, send, receive, outgoing):
                        if fd is not None:
                            os.close(fd)

            # Parse failures never reach an SDK client or allocate a cycle.
            self.assertEqual(entry(b"{incomplete"), 0)
            self.assertEqual(entry(b"x" * 65537), 0)
            for changed in (dict(source=dict(start["source"], being_ref="foreign")),
                            dict(inbox_sequence=start["inbox_sequence"] + 1),
                            dict(model="different-native-model"), dict(provider="different-provider"),
                            dict(message_hash="0" * 64), dict(local_execution_id=0)):
                self.assertEqual(entry((json.dumps(start | changed) + "\n").encode()), 1)
                self.assertEqual(state.store.funding_status("episode")["calls"], 0)
            self.assertEqual(entry((json.dumps(start) + "\n").encode(), expect_ready=True), 1)
            self.assertEqual(state.store.funding_status("episode")["calls"], 1)
            self.assertEqual(state.store.funding_status("episode")["reserved"], 0 if receipt else 30)
            self.assertEqual(state.store.funding_status("episode")["spent"], 8 if receipt else 0)
            self.assertEqual(state.runner.starts, [])

    def test_funded_selected_original_returns_under_the_same_conversation_root(self):
        state = self.funded_original()
        context = state.controller.run_due_once(
            state.instruction.instruction_id, 1, state.purpose, work_id=state.work
        )
        self.assertEqual(len(state.runner.starts), 1)
        self.assertEqual(
            context.selected_original()["event_id"], state.source["event_id"]
        )
        requests = []
        context.inference(
            lambda: requests.append("bounded provider request"),
            exposure=dict(
                route="isolated-fake",
                max_charge=30,
                provider=state.instruction.provider,
                model=state.instruction.model,
                max_input_tokens=state.instruction.max_input_tokens,
                max_output_tokens=state.instruction.max_output_tokens,
            ),
        )
        result = context.native(
            state.scope, {"text": "The funded selected task is complete."}
        )
        self.assertTrue(result["semantic"]["terminal"])
        state.store.finish(context.cycle, "completed")
        answer = self.sender.message(result["message_id"])
        self.assertEqual(
            answer["payload"]["body"]["coordination"],
            state.metadata | {"kind": "result"},
        )
        callback = state.transport.conversation_return(state.sent, answer)
        self.assertEqual(callback["request"], state.status["request"]["id"])
        self.assertEqual(callback["binding"], state.status["request"]["binding"])
        self.assertEqual(callback["text"], "The funded selected task is complete.")
        self.assertEqual(callback["author"]["being_ref"], self.receiver.lane.being_ref)
        self.assertIsNone(
            state.store.enqueue_coordination(answer["event_id"], self.sender.message)
        )
        self.assertEqual(requests, ["bounded provider request"])
        self.assertEqual(set(state.reads), {state.source["event_id"]})
        balance = state.store.funding_status("episode")
        self.assertEqual((balance["calls"], balance["reserved"]), (1, 30))
        self.assertEqual(
            state.store.coordination_work(state.work)["cycle_id"],
            context.cycle.cycle_id,
        )
        self.assertIsNone(
            state.controller.run_due_once(
                state.instruction.instruction_id, 1, state.purpose, work_id=state.work
            )
        )
        self.assertEqual(len(state.runner.starts), 1)

    def test_queued_broker_rejects_another_eligible_original_and_disabled_gates(self):
        from daimon_matrix.execution_instruction import ExecutionDenied

        state = self.funded_original()
        for option in ("require_funding", "require_queued_source"):
            with self.assertRaises(MatrixExecutionError):
                state.broker.controller(
                    state.store,
                    state.runner,
                    read_message=self.receiver.message,
                    **{option: False},
                )
        with self.assertRaises(ExecutionDenied):
            state.controller.run_due_once(
                state.instruction.instruction_id, 1, state.purpose
            )
        relay = json.loads(state.source["payload"]["body"]["text"])
        relay["input_ref"] = str(uuid.uuid4())
        other = self.fixture.send_and_settle(
            self.sender,
            client_id="test",
            send_id=str(uuid.uuid4()),
            thread_id=state.scope.thread,
            text=canonical(relay),
            destination=self.target,
            coordination=state.metadata,
        )
        other_work = state.controller.enqueue_native(other["message_id"])
        self.assertNotEqual(other_work, state.work)
        with self.assertRaisesRegex(ExecutionDenied, "pinned receiving original"):
            state.controller.run_due_once(
                state.instruction.instruction_id, 1, state.purpose, work_id=other_work
            )
        self.assertEqual(state.runner.starts, [])
        self.assertEqual(state.store.funding_status("episode")["calls"], 0)
        self.assertEqual(state.store.coordination_work(other_work)["state"], "queued")

    def test_signed_request_and_exact_parent_return_preserve_provenance(self):
        first = self.send()
        self.assertTrue(first["semantic"]["terminal"])
        self.assertEqual(len(first["audience"]), 1)
        received = self.receiver.message(first["message_id"])
        relay = json.loads(received["payload"]["body"]["text"])
        self.assertEqual(relay["via"], "interaction-controller")
        self.assertEqual(relay["kind"], "session_request")
        self.assertEqual(received["being_ref"], self.sender.lane.being_ref)
        scope = replace(self.scope, tool="messaging_reply", action="reply")
        responder = self.make_broker(
            self.receiver, scope, parent=parent_from_verified_sdk(received)
        )
        returned = responder.submit(
            scope, {"text": "The synthetic task is complete."}, 1
        )
        self.assertTrue(returned["semantic"]["terminal"])
        answer = self.sender.message(returned["message_id"])
        self.assertEqual(
            self.broker.accept_verified_reply(first, answer),
            "The synthetic task is complete.",
        )
        self.assertEqual(
            returned["destination"]["being_ref"], self.sender.lane.being_ref
        )
        for field, value in [("being_ref", self.sender.lane.being_ref)]:
            wrong = copy.deepcopy(answer)
            wrong[field] = value
            with self.assertRaises(MatrixExecutionError):
                self.broker.accept_verified_reply(first, wrong)
        wrong = copy.deepcopy(answer)
        wrong["payload"]["body"]["response_context"]["message_hash"] = "0" * 64
        with self.assertRaises(MatrixExecutionError):
            self.broker.accept_verified_reply(first, wrong)

    def test_conversation_original_and_selected_context_use_signed_roundtrip(self):
        original = "  Pregunta exacta: ¿qué cambió?\nConservá este contexto.  "
        retained = {
            "schema": "telecodex.matrix-request/v1",
            "id": self.input_ref,
            "human": 100,
            "entry": {"chat_id": 100, "thread_id": 1},
            "original": {
                "human_id": 100,
                "origin": {"chat_id": 100, "thread_id": 1},
                "text": original,
                "transcription": {"capture_id": "fixture"},
            },
            "destination": self.target,
            "parents": [
                {
                    "request": str(uuid.uuid4()),
                    "binding": "c" * 64,
                    "text": "Only the explicitly selected previous original.",
                    "input_kind": "human_text",
                }
            ],
        }
        retained["relation"] = {
            "kind": "amends",
            "requests": [retained["parents"][0]["request"]],
        }
        retained["binding"] = hashlib.sha256(canonical(retained).encode()).hexdigest()
        status = {"request": retained, "current": True, "phase": "awaiting_execution"}
        task = make_conversation_task(status, self.scope)
        self.assertEqual(json.loads(task)["relation"], retained["relation"])
        broker = self.make_broker(self.sender, self.scope, task=task)
        with self.assertRaises(MatrixExecutionError):
            broker.submit(self.scope, {"text": "A model's paraphrase"}, 1)
        first = broker.submit(self.scope, {"text": original}, 1)
        received = self.receiver.message(first["message_id"])
        wire = received["payload"]["body"]["text"]
        relay = json.loads(wire)
        self.assertEqual(relay["text"], original)
        self.assertEqual(relay["context"], retained["parents"])
        self.assertEqual(relay["relation"], retained["relation"])
        self.assertEqual(relay["input_kind"], "committed_machine_transcript")
        self.assertNotIn('"human"', wire)
        self.assertNotIn('"entry"', wire)
        scope = replace(self.scope, tool="messaging_reply", action="reply")
        received_task = make_received_task(received, scope)
        self.assertEqual(json.loads(received_task)["question"], original)
        self.assertEqual(json.loads(received_task)["relation"], retained["relation"])
        responder = self.make_broker(self.receiver, scope, task=received_task)
        response = responder.submit(scope, {"text": "Exact signed answer."}, 1)
        answer = self.sender.message(response["message_id"])
        callback = broker.conversation_return(first, answer)
        self.assertEqual(callback["request"], retained["id"])
        self.assertEqual(callback["binding"], retained["binding"])
        self.assertEqual(callback["text"], "Exact signed answer.")
        self.assertEqual(callback["author"]["being_ref"], self.receiver.lane.being_ref)
        wrong = copy.deepcopy(status)
        wrong["request"]["original"]["text"] = "Changed after selection"
        with self.assertRaises(MatrixExecutionError):
            make_conversation_task(wrong, self.scope)

    def test_serialized_context_bound_is_checked_before_any_execution(self):
        parent = {
            "request": str(uuid.uuid4()),
            "binding": "c" * 64,
            "text": "x" * 10000,
            "input_kind": "human_text",
        }
        with self.assertRaisesRegex(MatrixExecutionError, "serialized relay"):
            make_task(
                "x" * 10000,
                self.input_ref,
                self.scope,
                selected_destination=self.target,
                context=[parent],
                input_kind="human_text",
            )
        # Small raw text can still exceed the wire bound through JSON escaping.
        with self.assertRaisesRegex(MatrixExecutionError, "serialized relay"):
            make_task(
                "x" + "\t" * 8000,
                self.input_ref,
                self.scope,
                selected_destination=self.target,
                context=[],
                input_kind="human_text",
            )
        # Reserve worst permitted execution metadata plus all four relation IDs.
        parents = [
            {**parent, "request": str(uuid.uuid4()), "text": "Bounded selected parent."}
            for _ in range(4)
        ]
        task = make_task(
            "ñ" * 7000,
            self.input_ref,
            self.scope,
            selected_destination=self.target,
            context=parents,
            input_kind="human_text",
            relation={
                "kind": "context",
                "requests": [row["request"] for row in parents],
            },
        )
        broker = self.make_broker(self.sender, self.scope, task=task)
        instruction = replace(
            broker._instruction,
            instruction_id="x" * 200,
            revision=2**53 - 1,
            predecessor="a" * 64,
        )
        broker = MatrixExecutionBroker(instruction, task, broker._client)
        result = broker.submit(self.scope, {"text": "ñ" * 7000}, 1)
        self.assertTrue(result["semantic"]["terminal"])
        relay = json.loads(
            self.receiver.message(result["message_id"])["payload"]["body"]["text"]
        )
        self.assertEqual(
            relay["execution_ref"], {"id": "x" * 200, "revision": 2**53 - 1}
        )

    def test_signed_malformed_relation_is_refused_before_receiving_execution(self):
        relay = {
            "schema": "telecodex.matrix-relay/v1",
            "via": "interaction-controller",
            "kind": "session_request",
            "input_ref": self.input_ref,
            "execution_ref": {"id": "synthetic-selected-source", "revision": 1},
            "text": "Selected original.",
            "relation": None,
        }
        sent = self.fixture.send_and_settle(
            self.sender,
            client_id="test",
            send_id=str(uuid.uuid4()),
            thread_id=self.scope.thread,
            text=canonical(relay),
            destination=self.target,
        )
        message = self.receiver.message(sent["message_id"])
        scope = replace(self.scope, tool="messaging_reply", action="reply")
        with self.assertRaisesRegex(MatrixExecutionError, "relation object"):
            make_received_task(message, scope)

    def test_being_directed_reply_preserves_kind_and_rejects_broadcast_parent(self):
        requester = self.make_broker(
            self.sender,
            self.scope,
            target={"kind": "being", "being_ref": self.receiver.lane.being_ref},
        )
        first = requester.submit(
            self.scope, {"text": "Being-directed synthetic task"}, 1
        )
        received = self.receiver.message(first["message_id"])
        scope = replace(self.scope, tool="messaging_reply", action="reply")
        parent = parent_from_verified_sdk(received)
        responder = self.make_broker(self.receiver, scope, parent=parent)
        returned = responder.submit(scope, {"text": "Being-directed response"}, 1)
        self.assertTrue(returned["semantic"]["terminal"])
        self.assertEqual(returned["destination"]["kind"], "being")
        self.assertEqual(
            requester.accept_verified_reply(
                first, self.sender.message(returned["message_id"])
            ),
            "Being-directed response",
        )
        broadcast = copy.deepcopy(received)
        broadcast["payload"]["body"].pop("destination")
        with patch.object(
            SignedGroupClient, "invoke", side_effect=AssertionError("must not invoke")
        ):
            with self.assertRaises(MatrixExecutionError):
                parent_from_verified_sdk(broadcast)
            with self.assertRaises(MatrixExecutionError):
                self.make_broker(
                    self.receiver, scope, parent=parent | {"destination": None}
                )

    def test_retained_identity_prevents_renewal_reroute_and_changed_content(self):
        first = self.send()
        self.assertEqual(self.broker.inspect()["message_id"], first["message_id"])
        renewed = self.make_broker(
            self.sender, self.scope, target=self.target, revision=2
        )
        self.assertEqual(renewed.send_id, self.broker.send_id)
        # Revision is in provenance. Native reservation rejects different bytes
        # for an already authored input instead of creating another send.
        with self.assertRaises(MatrixExecutionError):
            renewed.submit(self.scope, {"text": "Different approved revision"}, 1)
        alternate = self.make_broker(
            self.sender,
            self.scope,
            target={
                "kind": "body",
                "being_ref": self.sender.lane.being_ref,
                "embodiment_id": self.sender.lane.local_embodiment_id,
            },
        )
        self.assertEqual(alternate.send_id, self.broker.send_id)
        with self.assertRaises(MatrixExecutionError):
            alternate.submit(self.scope, {"text": "Reroute"}, 1)
        self.assertEqual(len(self.receiver.page(after=0, limit=10)), 1)

    def test_lost_response_remains_inspectable_without_another_send(self):
        actual = SignedGroupClient.invoke

        def lose(client, method, params):
            outcome = actual(client, method, params)
            if method == "runtime.status":
                return outcome
            raise TimeoutError("synthetic response loss after actual receipt")

        with patch.object(SignedGroupClient, "invoke", lose):
            with self.assertRaisesRegex(MatrixExecutionError, "unconfirmed"):
                self.send()
        with patch.object(
            self.sender, "send", side_effect=AssertionError("must not replay")
        ):
            result = self.broker.inspect()
        self.assertTrue(result["semantic"]["terminal"])
        self.assertEqual(len(self.receiver.page(after=0, limit=10)), 1)

    def test_wrong_route_and_payload_overrides_never_invoke_sdk(self):
        with patch.object(
            SignedGroupClient, "invoke", side_effect=AssertionError("must not invoke")
        ):
            for payload in (
                {"text": "x", "destination": self.target},
                {"text": "x", "scope": 0},
                {"text": ""},
            ):
                with self.assertRaises(MatrixExecutionError):
                    self.broker.submit(self.scope, payload, 1)
            with self.assertRaises(MatrixExecutionError):
                self.broker.submit(
                    replace(self.scope, thread=str(uuid.uuid4())), {"text": "x"}, 1
                )
        with patch.object(
            SignedGroupClient, "invoke", side_effect=AssertionError("must not invoke")
        ):
            with self.assertRaises(MatrixExecutionError):
                MatrixExecutionBroker(
                    self.broker._instruction,
                    canonical(self.broker._task),
                    SignedGroupClient(self.fixture, self.receiver),
                )
        invoke = SignedGroupClient.invoke
        methods = []

        def wrong_source(client, method, params):
            methods.append(method)
            if method == "runtime.status":
                return {}, {
                    "ok": True,
                    "result": {
                        "schema": "dm.runtime.status/v1",
                        "being_ref": self.receiver.lane.being_ref,
                        "local_origin": self.sender.ledger.local_origin,
                    },
                }
            return invoke(client, method, params)

        with patch.object(SignedGroupClient, "invoke", wrong_source):
            with self.assertRaises(MatrixExecutionError):
                self.send()
        self.assertEqual(methods, ["runtime.status"])
        result = self.send()
        for changes in (
            {"schema": "dm.tribe.delivery/v1"},
            {"destination": {}},
            {"author": {}},
            {"response_context": {}},
            {"message_hash": "invalid"},
        ):
            with self.assertRaises(MatrixExecutionError):
                self.broker._validate_result(result | changes)

    def test_existing_signed_execution_store_owns_admission_and_cancellation(self):
        state = store_fixtures.StoreTests()
        state.setUp()
        self.addCleanup(state.doCleanups)
        instruction = replace(self.broker._instruction, store_id=state.store.store_id)
        task = canonical(self.broker._task)
        # make_task already emits canonical JSON; task hash stays identical.
        broker = MatrixExecutionBroker(instruction, task, self.broker._client)
        runner = runner_fixtures.BoundedFakeRunner()
        runner.binding = instruction.binding
        controller = broker.controller(state.store, runner, monotonic=lambda: 10)
        self.assertIsNone(controller.run_due_once(instruction.instruction_id, 1, task))
        from daimon_matrix.execution_instruction import ExecutionDenied

        # Independently approved task with identical Scope but another recipient
        # must not be admitted through this broker's original route/provenance.
        alternate_task = make_task(
            "A different approved task",
            self.input_ref,
            self.scope,
            selected_destination={
                "kind": "being",
                "being_ref": self.sender.lane.being_ref,
            },
        )
        alternate = replace(
            instruction,
            instruction_id="review-2",
            task_sha256=hashlib.sha256(alternate_task.encode()).hexdigest(),
        )
        state.approve(alternate, "approval-other")
        with patch.object(
            SignedGroupClient, "invoke", side_effect=AssertionError("must not invoke")
        ):
            with self.assertRaises(ExecutionDenied):
                controller.run_due_once(alternate.instruction_id, 1, alternate_task)
        self.assertEqual(len(runner.starts), 0)
        state.approve(instruction)
        context = controller.run_due_once(instruction.instruction_id, 1, task)
        self.assertIsNotNone(context)
        result = context.native(
            self.scope, {"text": "Single approved synthetic request"}
        )
        self.assertTrue(result["semantic"]["terminal"])
        self.assertIsNone(controller.run_due_once(instruction.instruction_id, 1, task))
        from tests.test_execution_instruction import proof

        payload = state.store.cancellation_payload(instruction.instruction_id, 1)
        state.store.cancel(
            instruction.instruction_id, 1, proof(state.key, "cancel", payload, "cancel")
        )
        from daimon_matrix.execution_instruction import ExecutionDenied

        with self.assertRaises(ExecutionDenied):
            context.native(self.scope, {"text": "must not escape cancellation"})
        self.assertEqual(len(self.receiver.page(after=0, limit=10)), 1)


class AuthenticatedWeHostTests(unittest.TestCase):
    deliver_followup = False
    after_return_intake = None

    def test_exact_original_and_signed_same_thread_return(self):
        import socketserver
        import tempfile
        import threading

        from daimon_matrix.daemon import serve_connection
        from daimon_matrix.local_api import create_capability
        from daimon_matrix.peer_transport import PeerTransportAmbiguous
        from daimon_matrix.scopes import ScopeResolver
        from daimon_matrix.service import HostedWeave
        from tests import test_we_messaging as we_fixtures

        sdk = we_fixtures.WeLaneTests()
        sdk.setUp()
        self.addCleanup(sdk.doCleanups)
        now = we_fixtures.NOW
        author, body = we_fixtures.LEGION, we_fixtures.REMOTE
        sender = sdk.lane("legion", at_ms=now)
        receiver = sdk.lane("daimonmatrix", at_ms=now + 5)
        original = sender.converse(
            text="Material for the selected turn",
            addressees=[body],
            request_id=str(uuid.uuid4()),
            targets=sdk.canonical_targets(),
            ttl_ms=30_000,
            deliver=lambda _, payload: receiver.intake(payload),
        )
        return_attempts = []

        def deliver(payload, **kwargs):
            return_attempts.append(kwargs["correlation_id"])
            receipt = sdk.lane("legion", at_ms=now + 15).intake(payload)
            if self.after_return_intake is not None:
                self.after_return_intake()
            if len(return_attempts) > 1 and not self.deliver_followup:
                raise PeerTransportAmbiguous("outcome lost")
            return receipt

        def peer(embodiment):
            self.assertEqual(embodiment, author)
            return None, SimpleNamespace(call=deliver)

        capabilities = {
            purpose: create_capability(
                key, client_id=purpose, methods=methods,
                not_before_ms=now - 100, not_after_ms=now + 60_000,
            )
            for purpose, key, methods in (
                ("conversation", b"w" * 32, ["we.converse"]),
                ("observation", b"o" * 32, ["runtime.status", "we.conversation.page"]),
            )
        }
        # The selected SDK asks its egress controller for the signed private
        # pair before resolving the sealed audience. The fixture transport below
        # calls only the two in-process siblings and never publishes an echo.
        private_pair = {author, body}

        def private_sibling_addressee(sender, addressees):
            if len(addressees) == 1 and {sender, addressees[0]} == private_pair:
                return addressees[0]
            return None

        egress = SimpleNamespace(
            private_sibling_addressee=private_sibling_addressee,
            mixed_private_sibling_audience=lambda sender, addressees: (
                len(addressees) > 1 and any({sender, recipient} == private_pair for recipient in addressees)
            ),
        )
        service = HostedWeave(
            sdk.ledger_b,
            sdk.signers["daimonmatrix"],
            {cap.capability_id: cap for cap in capabilities.values()},
            lambda: now + 10,
            "dm:runtime:v1:" + "W" * 43,
            "gateway-we-test",
            scopes=ScopeResolver(sdk.ledger_b, clock=lambda: now + 10),
            peer_context=SimpleNamespace(configured=peer, egress=egress, authority=sdk.authority,
                                         local_origin=sdk.ledger_b.local_origin),
            we_lane=sdk.lane("daimonmatrix", at_ms=now + 10),
        )

        class Handler(socketserver.BaseRequestHandler):
            def handle(self):
                serve_connection(SimpleNamespace(service=service), self.request)

        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory)
            socket = path / "sdk.sock"
            with socketserver.UnixStreamServer(str(socket), Handler) as server:
                socket.chmod(0o600)
                worker = threading.Thread(target=server.serve_forever, daemon=True)
                worker.start()
                try:
                    self._check_round_trip(path, socket, sdk, service, capabilities, original,
                                           author, body, return_attempts)
                finally:
                    server.shutdown()
                    worker.join()

    def _check_round_trip(self, path, socket, sdk, service, capabilities, original,
                          author, body, return_attempts):
        from daimon_matrix.client import CLIENT_CONFIG_SCHEMA_V3

        source = {"being_ref": sdk.ledger_b.authority.manifest.being_ref, "embodiment_id": body}
        binding = {"schema": "daimon-gateway.matrix-we-binding/v1", "source": source}
        for purpose, cap in capabilities.items():
            config, key = path / f"{purpose}.json", path / f"{purpose}.key"
            config.write_text(canonical({
                "schema": CLIENT_CONFIG_SCHEMA_V3,
                "capability": cap.descriptor,
                "expected_server": sdk.ledger_b.local_origin,
                "runtime_id": service.runtime_id,
                "runtime_label": service.runtime_label,
            }))
            key.write_bytes({"conversation": b"w", "observation": b"o"}[purpose] * 32)
            config.chmod(0o600)
            key.chmod(0o600)
            binding[purpose] = dict(socket=str(socket), client_config=str(config), client_key=str(key))
        document = path / "binding.json"
        document.write_text(canonical(binding))
        document.chmod(0o600)
        client = configured_client(document, source, same_being=True)
        client = replace(client, messaging=replace(client.messaging, clock=service.clock),
                         observation=replace(client.observation, clock=service.clock))
        selected = {
            "source": source,
            "body": operator_body_status({"source": source}, client),
            "original": {"cursor": None, "thread_id": original["thread_id"],
                         "event_id": original["message_id"], "author": author},
        }
        received = operator_we_conversation(selected, client, timeout=5)
        self.assertEqual(received["text"], "Material for the selected turn")
        self.assertEqual(received["receipt_event_id"], original["deliveries"][0]["receipt_event_id"])

        intent = dict(selected, send_id=str(uuid.uuid4()), text="Reply from the selected body")
        for wrong in (
            dict(intent, body=dict(intent["body"], manifest_hash="c" * 64)),
            dict(intent, original=dict(intent["original"], thread_id=str(uuid.uuid4()))),
            dict(intent, original=dict(intent["original"], author=body)),
        ):
            with self.assertRaises(MatrixExecutionError):
                operator_we_conversation(wrong, client, timeout=5, respond=True)
        self.assertEqual(return_attempts, [])
        reply = operator_we_conversation(intent, client, timeout=5, respond=True)
        self.assertEqual(reply["state"], "delivered")
        remote = next(row for row in sdk.ledger_a.conversation_evidence()
                      if row["event_id"] == reply["message_id"])
        self.assertEqual(remote["origin"]["embodiment_id"], body)
        self.assertEqual(remote["payload"]["body"]["text"], intent["text"])
        self.assertEqual(remote["payload"]["intent"]["thread_id"], original["thread_id"])
        receipt = sdk.ledger_a.event(reply["receipt_event_id"])
        self.assertEqual(receipt["origin"]["embodiment_id"], author)
        self.assertEqual(receipt["payload"]["message_ref"]["event_hash"], reply["message_hash"])

        uncertain = dict(intent, send_id=str(uuid.uuid4()), text="Reply with a lost receipt")
        outcome = operator_we_conversation(uncertain, client, timeout=5, respond=True)
        self.assertEqual(outcome["state"], "undetermined")
        self.assertNotIn("receipt_event_id", outcome)
        self.assertEqual(return_attempts, [intent["send_id"], uncertain["send_id"]])
        self.assertTrue(any(
            row["subject"] == "communication" and row["payload"]["body"]["text"] == uncertain["text"]
            for row in sdk.ledger_a.conversation_evidence()
        ))
        return_attempts.clear()
        authored = dict(
            source=source, body=selected["body"], request_id=str(uuid.uuid4()),
            thread_id=str(uuid.uuid4()), text="An original retained by Interaction",
        )
        baseline = operator_we_baseline(
            {"source": source, "thread_id": authored["thread_id"]}, client, timeout=5,
        )
        self.assertEqual(baseline["body"], authored["body"])
        for wrong, recipient in (
            (authored, body),
            (dict(authored, body=dict(authored["body"], manifest_hash="c" * 64)), author),
        ):
            with self.assertRaises(MatrixExecutionError):
                operator_we_origin(wrong, client, timeout=5, recipient=recipient)
        self.assertEqual(return_attempts, [])
        result = operator_we_origin(authored, client, timeout=5, recipient=author)
        self.assertEqual(result["schema"], "daimon-gateway.matrix-we-origin/v1")
        self.assertEqual(result["state"], "delivered")
        self.assertEqual(result["thread_id"], authored["thread_id"])
        self.assertEqual(return_attempts, [authored["request_id"]])
        _, page = client.invoke("we.conversation.page", {
            "cursor": baseline["cursor"], "limit": 4, "thread_id": authored["thread_id"],
        })
        self.assertTrue(any(row["event_id"] == result["message_id"]
                            for row in page["result"]["entries"]))
        received = next(
            row for row in sdk.ledger_a.conversation_evidence()
            if row["event_id"] == result["message_id"]
        )
        self.assertEqual(received["origin"]["embodiment_id"], body)
        self.assertEqual(received["payload"]["body"]["text"], authored["text"])
        self.assertEqual(received["payload"]["intent"]["thread_id"], authored["thread_id"])
        if not hasattr(service.we_lane, "retained_delivery"):
            return  # Verify the old compatible transport without the new lookup.

        return_attempts.clear()
        lost = dict(authored, request_id=str(uuid.uuid4()), text="Lose the outer acknowledgement")
        invoke = NativeOwnerClient.invoke

        def lose_converse_response(current, method, params):
            response = invoke(current, method, params)
            if method == "we.converse":
                raise OSError("fixture lost the outer acknowledgement")
            return response

        with patch.object(NativeOwnerClient, "invoke", lose_converse_response):
            recovered = operator_we_origin(lost, client, timeout=5, recipient=author)
        self.assertEqual(recovered["state"], "delivered")
        self.assertEqual(return_attempts, [lost["request_id"]])
        self.assertEqual(recovered["thread_id"], lost["thread_id"])
        self.assertEqual(
            sdk.ledger_a.event(recovered["receipt_event_id"])["payload"]["message_ref"]["event_id"],
            recovered["message_id"],
        )


class AuthenticatedGroupHostTests(unittest.TestCase):
    def test_separate_capabilities_send_through_actual_authenticated_group_service(
        self,
    ):
        import socketserver
        import tempfile
        import threading

        from daimon_matrix.client import CLIENT_CONFIG_SCHEMA_V3
        from daimon_matrix.daemon import serve_connection
        from daimon_matrix.local_api import create_capability
        from daimon_matrix.service import HostedWeave, MessagingServiceContext

        sdk = AdapterTests()
        sdk.setUp()
        self.addCleanup(sdk.doCleanups)
        group = sdk.sender
        now = group.lane.clock()
        observe = create_capability(
            b"o" * 32,
            client_id="observe-test",
            methods=["runtime.status"],
            not_before_ms=now - 1000,
            not_after_ms=now + 60000,
        )
        messaging = create_capability(
            b"m" * 32,
            client_id="messaging-test",
            methods=["messaging.send", "messaging.delivery", "messaging.inbox", "messaging.reply"],
            not_before_ms=now - 1000,
            not_after_ms=now + 60000,
        )
        inbox_reader = create_capability(
            b"r" * 32,
            client_id="inbox-reader-test",
            methods=["messaging.inbox"],
            not_before_ms=now - 1000,
            not_after_ms=now + 60000,
        )
        receipt_reader = create_capability(
            b"d" * 32, client_id="messaging-test", methods=["messaging.delivery"],
            not_before_ms=now - 1000, not_after_ms=now + 60000,
        )
        service = HostedWeave(
            ledger=group.ledger,
            signer=group.signer,
            capabilities={c.capability_id: c for c in (observe, messaging, inbox_reader, receipt_reader)},
            clock=group.lane.clock,
            runtime_id="dm:runtime:v1:" + "T" * 43,
            runtime_label="matrix-host-test",
            messaging=MessagingServiceContext(
                channels={"tribe": group},
                deliveries={"tribe": group},
                client_channels={
                    messaging.client_id: frozenset({"tribe"}),
                    inbox_reader.client_id: frozenset({"tribe"}),
                },
            ),
        )

        # Functional delivery has a bounded five-second transport deadline;
        # it is not a one-second latency assertion on a shared CI runner.
        # Real owner-UID, frame/HMAC, service authorization and signed native
        # delivery; only the keys, recipient and operational clock are synthetic.
        class Handler(socketserver.BaseRequestHandler):
            def handle(self):
                serve_connection(SimpleNamespace(service=service), self.request)

        class Server(socketserver.ThreadingMixIn, socketserver.UnixStreamServer):
            daemon_threads = True

        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "sdk.sock"
            server = Server(str(path), Handler)
            path.chmod(0o600)
            threading.Thread(target=server.serve_forever, daemon=True).start()
            try:
                source = {
                    "being_ref": group.lane.being_ref,
                    "embodiment_id": group.lane.local_embodiment_id,
                }
                references = {}
                for purpose, capability in (
                    ("messaging", messaging),
                    ("observation", observe),
                ):
                    config_path = Path(directory) / (purpose + ".json")
                    key_path = Path(directory) / (purpose + ".key")
                    config_path.write_text(
                        canonical(
                            {
                                "schema": CLIENT_CONFIG_SCHEMA_V3,
                                "capability": capability.descriptor,
                                "expected_server": group.ledger.local_origin,
                                "runtime_id": service.runtime_id,
                                "runtime_label": service.runtime_label,
                            }
                        )
                    )
                    key_path.write_bytes(capability.key)
                    config_path.chmod(0o600)
                    key_path.chmod(0o600)
                    references[purpose] = {
                        "socket": str(path),
                        "client_config": str(config_path),
                        "client_key": str(key_path),
                    }
                binding = Path(directory) / "host.json"
                binding.write_text(
                    canonical(
                        {
                            "schema": "telecodex.matrix-host-binding/v1",
                            "source": source,
                            **references,
                        }
                    )
                )
                binding.chmod(0o600)
                loaded = configured_client(binding, source)
                # Match the synthetic authority's fixed operational clock. No
                # verification, service authorization or socket I/O is mocked.
                host = replace(
                    loaded,
                    messaging=replace(loaded.messaging, clock=group.lane.clock),
                    observation=replace(loaded.observation, clock=group.lane.clock),
                )
                observed = operator_body_status({"source": source}, host)
                self.assertEqual(observed["being_ref"], source["being_ref"])
                self.assertEqual(observed["local_origin"]["embodiment_id"], source["embodiment_id"])
                self.assertEqual(observed["local_origin"]["incarnation_id"], group.ledger.local_origin["incarnation_id"])
                self.assertEqual(set(observed), {"schema", "integrity", "being_ref", "manifest_hash", "local_origin"})
                with self.assertRaises(MatrixExecutionError):
                    operator_body_status({"source": {**source, "embodiment_id": "another-body"}}, host)

                status = sdk.technical_status()
                outcome = operator_send({"status": status, "source": source}, host)
                transport = MatrixConversationTransport(status, source, host)
                sent = transport.inspect()
                self.assertEqual(
                    outcome["submission"]["message_id"], sent["message_id"]
                )
                self.assertEqual(
                    outcome["submission"]["destination"],
                    status["request"]["destination"],
                )
                for endpoint in sdk.fixture.servers:
                    endpoint._threads.join()
                message = sdk.receiver.message(sent["message_id"])
                relay = json.loads(message["payload"]["body"]["text"])
                self.assertEqual(relay["text"], status["request"]["original"]["text"])
                self.assertIsNone(relay["execution_ref"])
                self.assertEqual(sent["author"], source)
                self.assertEqual(transport.inspect()["message_id"], sent["message_id"])
                reply_scope = replace(sdk.scope, thread=sent["thread_id"],
                                      tool="messaging_reply", action="reply")
                reply = sdk.make_broker(sdk.receiver, reply_scope,
                                        task=make_received_task(message, reply_scope))
                returned = reply.submit(reply_scope, {"text": "Authenticated owner read."}, 1)
                retained = status | {"phase": "submitted", "claimed_source": source,
                                     "submission": outcome["submission"]}
                read = operator_receive({"status": retained, "source": source,
                                         "after": 0, "limit": 3}, host, timeout=5)
                self.assertEqual([r["message_id"] for r in read["results"]],
                                 [returned["message_id"]])
                self.assertEqual(read["results"][0]["text"], "Authenticated owner read.")
                incoming = operator_inbox({"source": source, "channel_id": "tribe",
                                           "after": 0, "limit": 3}, host, timeout=5)
                self.assertEqual(incoming["items"][0]["message_id"], returned["message_id"])
                self.assertEqual(incoming["items"][0]["text"],
                                 sdk.sender.message(returned["message_id"])["payload"]["body"]["text"])
                self.assertEqual(operator_receive({"status": retained, "source": source,
                                                   "after": read["next_cursor"], "limit": 3},
                                                  host, timeout=5)["results"], [])

                intent = {"source": source, "channel_id": "tribe",
                          "parent": incoming["items"][0], "send_id": str(uuid.uuid4()),
                          "text": "Same-being integrator responds to the exact native parent.",
                          "effect_not_after_ms": now + 5000}
                answer = operator_respond(intent, host, timeout=5)
                self.assertEqual(answer["delivery"]["response_context"]["message_id"],
                                 returned["message_id"])
                self.assertEqual(answer["delivery"]["destination"]["kind"], "body")
                self.assertEqual(operator_respond(intent, host, timeout=5, inspect_only=True)
                                 ["delivery"]["message_id"], answer["delivery"]["message_id"])
                changed = copy.deepcopy(intent)
                changed["parent"]["message_hash"] = "0" * 64
                with self.assertRaisesRegex(MatrixExecutionError, "differs from retained parent"):
                    operator_respond(changed, host, timeout=5)
                with self.assertRaisesRegex(MatrixExecutionError, "differs from retained intent"):
                    operator_respond(changed, host, timeout=5, inspect_only=True)

                # The existing signed enrollment binds this same messaging-only
                # client without a separate legacy runtime.status capability.
                from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
                from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat
                from daimon_matrix.canonical import b64url, canonical_bytes
                from daimon_matrix.messaging_config import BINDING_DOMAIN, MessagingConfigError, config_digest
                signer = Ed25519PrivateKey.generate()
                application = {"client": {"descriptor": messaging.descriptor}}
                identity = {"being_ref": source["being_ref"], "origin": dict(group.ledger.local_origin),
                            "runtime_id": service.runtime_id, "runtime_label": service.runtime_label}
                signed_body = {**identity, "application_sha256": config_digest(application)}
                document = {"schema": "dm.messaging.operator-binding/v1", "body": signed_body,
                            "signature": b64url(signer.sign(BINDING_DOMAIN + canonical_bytes(signed_body)))}
                application_path = Path(directory) / "application.json"
                signed_path = Path(directory) / "signed-binding.json"
                application_path.write_text(canonical(application)); application_path.chmod(0o600)
                signed_path.write_text(canonical(document)); signed_path.chmod(0o600)
                enrolled_path = Path(directory) / "enrolled-host.json"
                enrolled_document = {"schema": "telecodex.matrix-host-binding/v2", "source": source,
                    "messaging": references["messaging"], "enrollment": {
                        "application": str(application_path), "binding": str(signed_path),
                        "identity": identity, "public_key": b64url(signer.public_key().public_bytes(Encoding.Raw, PublicFormat.Raw))}}
                enrolled_path.write_text(canonical(enrolled_document)); enrolled_path.chmod(0o600)
                enrolled = configured_client(enrolled_path, source)
                enrolled = replace(enrolled, messaging=replace(enrolled.messaging, clock=group.lane.clock))
                self.assertEqual(operator_send({"status": status, "source": source}, enrolled)
                                 ["submission"]["message_id"], sent["message_id"])
                self.assertEqual(operator_inbox({"source": source, "channel_id": "tribe",
                    "after": 0, "limit": 3}, enrolled, timeout=5)["items"][0]["message_id"], returned["message_id"])
                enrolled_intent = intent | {"send_id": str(uuid.uuid4()), "text": "Signed enrollment reply."}
                enrolled_reply = operator_respond(enrolled_intent, enrolled, timeout=5)
                self.assertEqual(operator_respond(enrolled_intent, enrolled, timeout=5, inspect_only=True)
                                 ["delivery"]["message_id"], enrolled_reply["delivery"]["message_id"])
                # Initial intake can select only new native messages without
                # changing the consumer cursor or claiming old originals read.
                prior = operator_inbox({"source": source, "channel_id": "tribe",
                    "after": 0, "limit": 3}, enrolled, timeout=5)
                frontier = prior["next_cursor"]
                window_document = enrolled_document | {"intake_after": frontier}
                enrolled_path.write_text(canonical(window_document))
                windowed = configured_client(enrolled_path, source)
                windowed = replace(windowed, messaging=replace(windowed.messaging, clock=group.lane.clock))
                empty = operator_inbox({"source": source, "channel_id": "tribe",
                    "after": 0, "limit": 3}, windowed, timeout=5)
                self.assertEqual(empty["items"], [])
                self.assertEqual(empty["next_cursor"], 0)
                self.assertIn("no review is claimed", empty["meaning"])
                fresh = sdk.fixture.send_and_settle(sdk.receiver, client_id="test",
                    send_id=str(uuid.uuid4()), thread_id=str(uuid.uuid4()), text="New intake-window message.")
                for endpoint in sdk.fixture.servers: endpoint._threads.join()
                page = operator_inbox({"source": source, "channel_id": "tribe",
                    "after": 0, "limit": 3}, windowed, timeout=5)
                self.assertEqual([item["message_id"] for item in page["items"]], [fresh["message_id"]])
                self.assertGreater(page["next_cursor"], frontier)
                self.assertEqual(sdk.sender.message(returned["message_id"])["event_id"], returned["message_id"])
                with self.assertRaisesRegex(MatrixExecutionError, "cannot rebase"):
                    operator_inbox({"source": source, "channel_id": "tribe",
                        "after": max(1, frontier), "limit": 3}, replace(windowed, intake_after=frontier+10))
                enrolled_path.write_text(canonical(enrolled_document | {"intake_after": True}))
                with self.assertRaisesRegex(MatrixExecutionError, "initial inbox frontier"):
                    configured_client(enrolled_path, source)
                enrolled_path.write_text(canonical(enrolled_document))

                # Neither a tampered signed application nor a different live
                # native client can inherit this public enrollment identity.
                application_path.write_text(canonical(application | {"tampered": True}))
                with self.assertRaises(MessagingConfigError): configured_client(enrolled_path, source)
                application_path.write_text(canonical(application))
                wrong = copy.deepcopy(enrolled_document)
                wrong["enrollment"]["identity"]["runtime_id"] = "unselected-runtime"
                enrolled_path.write_text(canonical(wrong))
                with self.assertRaisesRegex(MatrixExecutionError, "differs from selected owner"):
                    configured_client(enrolled_path, source)
                enrolled_path.write_text(canonical(enrolled_document))

                # A genuinely group-authored original must stay a group reply;
                # source text naming a person never silently narrows its audience.
                public = sdk.fixture.send_and_settle(
                    sdk.receiver, client_id="test", send_id=str(uuid.uuid4()),
                    thread_id=str(uuid.uuid4()), text="A group question for the integrator.",
                )
                for endpoint in sdk.fixture.servers:
                    endpoint._threads.join()
                original = next(row for row in group.page(after=0, limit=100)
                                if row["message"]["event_id"] == public["message_id"])
                public_page = operator_inbox(
                    {"source": source, "channel_id": "tribe",
                     "after": original["inbox_sequence"] - 1, "limit": 1}, host, timeout=5)
                group_intent = intent | {"parent": public_page["items"][0],
                                         "send_id": str(uuid.uuid4()),
                                         "text": "An attributed group response."}
                # This qualifies group authorship/delivery, not one-second
                # latency. Keep one bounded request without transport retries.
                group_reply = operator_respond(group_intent, host, timeout=5)
                self.assertIsNone(group_reply["delivery"].get("destination"))
                self.assertEqual(group_reply["delivery"]["thread_id"], public["thread_id"])
                self.assertEqual(operator_respond(group_intent, host, timeout=5, inspect_only=True)
                                 ["delivery"]["message_id"], group_reply["delivery"]["message_id"])

                # Native delivery-only authority can inspect an already
                # retained intent without inbox/reply/send permission.
                config_path = Path(references["messaging"]["client_config"])
                key_path = Path(references["messaging"]["client_key"])
                receipt_config = json.loads(config_path.read_text())
                receipt_config["capability"] = receipt_reader.descriptor
                config_path.write_text(canonical(receipt_config))
                key_path.write_bytes(receipt_reader.key)
                loaded = configured_client(binding, source, required_methods=("messaging.delivery",))
                inspector = replace(loaded,
                    messaging=replace(loaded.messaging, clock=group.lane.clock),
                    observation=replace(loaded.observation, clock=group.lane.clock))
                self.assertEqual(operator_respond(group_intent, inspector, timeout=5, inspect_only=True)
                                 ["delivery"]["message_id"], group_reply["delivery"]["message_id"])

                # The new read-only mode consumes an actual inbox-only grant;
                # it does not require or add native message-send permission.
                config_path = Path(references["messaging"]["client_config"])
                key_path = Path(references["messaging"]["client_key"])
                read_config = json.loads(config_path.read_text())
                read_config["capability"] = inbox_reader.descriptor
                config_path.write_text(canonical(read_config))
                key_path.write_bytes(inbox_reader.key)
                loaded = configured_client(
                    binding, source, required_methods=("messaging.inbox",)
                )
                reader = replace(
                    loaded,
                    messaging=replace(loaded.messaging, clock=group.lane.clock),
                    observation=replace(loaded.observation, clock=group.lane.clock),
                )
                only_read = operator_inbox(
                    {"source": source, "channel_id": "tribe", "after": 0, "limit": 3},
                    reader,
                    timeout=5,
                )
                self.assertEqual(
                    only_read["items"][0]["message_id"], returned["message_id"]
                )
                with self.assertRaisesRegex(MatrixExecutionError, "messaging-only capability"):
                    configured_client(binding, source)

            finally:
                server.shutdown()
                server.server_close()


@dataclass(frozen=True)
class MailboxMessaging:
    """Answers each method with one retained native result; records calls."""

    results: dict
    calls: list
    timeout_seconds: float = 10
    deadline_ns: int | None = None

    def invoke(self, method, params):
        self.calls.append((method, params))
        return {}, self.results[method]


class MailboxResponseReceiptTests(unittest.TestCase):
    """#2054: the group mailbox reports a reply as its own delivery report.

    The report is produced by the SDK's actual `MailboxChannel.inspect` over
    an actual `Outbox` table (the code `messaging.reply` and
    `messaging.delivery` return through on a mailbox channel). Rows are put
    in that table directly: sealing and the signed recipient receipt are the
    mailbox's own concern, not this adapter's.
    """

    source = {"being_ref": "dm:being:v1:" + "A" * 43, "embodiment_id": "embodiment:source"}
    peer = {"being_ref": "dm:being:v1:" + "B" * 43, "embodiment_id": "embodiment:peer"}

    def setUp(self):
        try:
            from daimon_matrix import mailbox
        except ImportError:
            self.skipTest("The pinned SDK predates the group mailbox")
        self.mailbox = mailbox
        directory = __import__("tempfile").TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.outbox = mailbox.Outbox(
            Path(directory.name) / "outbox.sqlite", sender="source@host",
            directory=None, transport=None,
        )
        self.addCleanup(self.outbox.close)
        self.parent = {
            "inbox_sequence": 4, "message_id": str(uuid.uuid4()),
            "message_hash": "b" * 64, "thread_id": str(uuid.uuid4()),
            "author": dict(self.peer), "destination": None,
            "response_context": None, "coordination": None,
            "text": "A group question.", "state": "available",
        }
        self.intent = {
            "source": dict(self.source), "channel_id": "tribe", "parent": self.parent,
            "send_id": str(uuid.uuid4()), "text": "An attributed answer.",
            "effect_not_after_ms": int(time.time() * 1000) + 60_000,
        }

    def commit(self, recipient, state, attempts=0, error=None, send_id=None):
        message_id = str(uuid.uuid5(uuid.UUID(send_id or self.intent["send_id"]), recipient))
        with self.outbox._store.transaction() as db:
            db.execute(
                "INSERT INTO outbox (message_id, recipient, envelope_sha256, envelope,"
                " payload, state, attempts, last_error) VALUES (?,?,?,?,?,?,?,?)",
                (message_id, recipient, "0" * 64, b"{}", b"", state, attempts, error),
            )

    def report(self, echo=None):
        standing = SimpleNamespace(
            outbox=self.outbox, mailbox=SimpleNamespace(echo_of=lambda send_id: echo)
        )
        return self.mailbox.MailboxChannel.inspect(
            standing, client_id="integrator", send_id=self.intent["send_id"]
        )

    def client(self, method, result, ok=True):
        calls = []
        response = {"ok": True, "result": result} if ok else {"ok": False, "error": result}
        messaging = MailboxMessaging({method: response}, calls)
        from matrix_operator import EnrolledOwnerClient
        return EnrolledOwnerClient(messaging=messaging, verified_source=dict(self.source)), calls

    def reply(self, result, ok=True):
        client, calls = self.client("messaging.reply", result, ok)
        with patch("matrix_operator.inbox", return_value={"items": [self.parent]}):
            return operator_respond(self.intent, client, timeout=5), calls

    def test_delivered_mailbox_reply_is_a_receipt_of_the_retained_intent(self):
        self.commit("peer@medusa", "entregado")
        report = self.report(echo={"state": "published", "error": None})
        self.assertEqual(report["recipients"][0]["state"], "entregado")
        outcome, calls = self.reply(report)
        self.assertEqual(outcome["schema"], "daimon.matrix-response-outcome/v1")
        self.assertEqual(outcome["send_id"], self.intent["send_id"])
        self.assertEqual(outcome["parent_message_id"], self.parent["message_id"])
        self.assertEqual(outcome["delivery"], report)
        self.assertEqual([method for method, _ in calls], ["messaging.reply"])

    def test_accepted_and_retrying_mailbox_reply_is_still_reported(self):
        self.commit("peer@medusa", "enviado", attempts=2, error="no_route")
        self.commit("other@host", "entregado")
        report = self.report()
        self.assertEqual(report["state"], "enviado")
        outcome, _ = self.reply(report)
        self.assertEqual(
            {leg["recipient"]: leg["retrying"] for leg in outcome["delivery"]["recipients"]},
            {"peer@medusa": True, "other@host": False},
        )

    def test_status_reads_the_outbox_through_delivery_only(self):
        self.commit("peer@medusa", "entregado")
        client, calls = self.client("messaging.delivery", self.report())
        outcome = operator_respond(self.intent, client, timeout=5, inspect_only=True)
        self.assertEqual(outcome["delivery"]["state"], "entregado")
        self.assertEqual(
            calls,
            [("messaging.delivery", {"channel_id": "tribe", "send_id": self.intent["send_id"]})],
        )

    def test_unknown_foreign_or_altered_reports_stay_refused_with_a_reason(self):
        # No outbox row for this send: the mailbox knows nothing of it.
        client, _ = self.client("messaging.delivery", self.report())
        with self.assertRaises(MatrixExecutionError) as refused:
            operator_respond(self.intent, client, timeout=5, inspect_only=True)
        self.assertEqual(refused.exception.reason, "mailbox_delivery_unknown")
        self.commit("peer@medusa", "entregado")
        delivered = self.report()
        foreign = delivered | {"send_id": str(uuid.uuid4())}
        widened = delivered | {"author": dict(self.source)}
        claimed = delivered | {"state": "entregado", "recipients": delivered["recipients"]
                               + [{"recipient": "late@host", "state": "enviado",
                                   "retrying": False, "last_error": None}]}
        for altered in (foreign, widened, claimed):
            client, _ = self.client("messaging.delivery", altered)
            with self.assertRaises(MatrixExecutionError) as refused:
                operator_respond(self.intent, client, timeout=5, inspect_only=True)
            self.assertEqual(refused.exception.reason, "mailbox_report_invalid")
        client, _ = self.client(
            "messaging.delivery", {"code": "messaging_rejected", "retryable": False}, ok=False
        )
        with self.assertRaises(MatrixExecutionError) as refused:
            operator_respond(self.intent, client, timeout=5, inspect_only=True)
        self.assertEqual(refused.exception.reason, "messaging_rejected")

    def test_audience_completeness_and_report_integrity_checks(self):
        # Send answer with legacy_failed has complete audience; inspect omits legacy_*
        # and therefore cannot claim complete audience on a group send.
        self.commit("peer@medusa", "entregado")
        legacy = {"recipient": "dm:being:v1:" + "C" * 43, "state": "legacy_failed"}
        send_report = self.report()
        send_report["recipients"] = send_report["recipients"] + [legacy]
        sent, _ = self.reply(send_report)
        self.assertIs(sent["audience_complete"], True)
        client, _ = self.client("messaging.delivery", self.report())
        inspected = operator_respond(self.intent, client, timeout=5, inspect_only=True)
        self.assertIs(inspected["audience_complete"], False)

        # Two targets with outbox capacity 1: outbox_full after committing the first,
        # no complete send answer; inspecting the one committed leg is incomplete.
        limited_dir = __import__("tempfile").TemporaryDirectory()
        self.addCleanup(limited_dir.cleanup)
        limited = self.mailbox.Outbox(
            Path(limited_dir.name) / "outbox.sqlite",
            sender="source@host",
            directory=None,
            transport=None,
            limits=self.mailbox.Limits(outbox_messages=1),
        )
        self.addCleanup(limited.close)
        first_id = str(uuid.uuid5(uuid.UUID(self.intent["send_id"]), "first@host"))
        with limited._store.transaction() as db:
            db.execute(
                "INSERT INTO outbox (message_id, recipient, envelope_sha256, envelope,"
                " payload, state, attempts, last_error) VALUES (?,?,?,?,?,?,?,?)",
                (first_id, "first@host", "0" * 64, b"{}", b"", "entregado", 1, None),
            )
        partial = self.mailbox.MailboxChannel.inspect(
            SimpleNamespace(outbox=limited, mailbox=SimpleNamespace(echo_of=lambda _: None)),
            client_id="integrator",
            send_id=self.intent["send_id"],
        )
        client, _ = self.client("messaging.delivery", partial)
        partial_outcome = operator_respond(self.intent, client, timeout=5, inspect_only=True)
        self.assertIs(partial_outcome["audience_complete"], False)

        # Direct parent has exactly one recipient: inspect is complete for one leg,
        # and refuses two legs or a wrong legacy recipient.
        direct_parent = self.parent | {
            "destination": {"kind": "being", "being_ref": self.source["being_ref"]}
        }
        direct_intent = self.intent | {"parent": direct_parent}
        client, _ = self.client("messaging.delivery", self.report())
        direct_outcome = operator_respond(direct_intent, client, timeout=5, inspect_only=True)
        self.assertIs(direct_outcome["audience_complete"], True)
        two_legs = self.report() | {
            "recipients": self.report()["recipients"]
            + [{"recipient": "extra@host", "state": "entregado", "retrying": False, "last_error": None}]
        }
        wrong_legacy = {
            "send_id": self.intent["send_id"],
            "state": "enviado",
            "recipients": [{"recipient": "dm:being:v1:" + "C" * 43, "state": "legacy_submitted"}],
            "echo": None,
        }
        for bad_direct in (two_legs, wrong_legacy):
            client, _ = self.client("messaging.delivery", bad_direct)
            with self.assertRaises(MatrixExecutionError) as refused:
                operator_respond(direct_intent, client, timeout=5, inspect_only=True)
            self.assertEqual(refused.exception.reason, "mailbox_report_invalid")

        # Duplicate recipients or a terminal leg claiming retrying=True are refused.
        dup = self.report() | {"recipients": self.report()["recipients"] * 2}
        retrying_delivered = self.report() | {
            "recipients": [{
                "recipient": "peer@medusa",
                "state": "entregado",
                "retrying": True,
                "last_error": None,
            }]
        }
        for bad in (dup, retrying_delivered):
            client, _ = self.client("messaging.delivery", bad)
            with self.assertRaises(MatrixExecutionError) as refused:
                operator_respond(self.intent, client, timeout=5, inspect_only=True)
            self.assertEqual(refused.exception.reason, "mailbox_report_invalid")


class HostFailureRecordTests(unittest.TestCase):
    def test_host_failure_names_only_a_reason_code(self):
        from matrix_operator import host_failure
        self.assertEqual(
            host_failure(MatrixExecutionError("text of a peer", reason="mailbox_delivery_unknown")),
            {"error": "MatrixExecutionError", "reason": "mailbox_delivery_unknown"},
        )
        self.assertEqual(
            host_failure(MatrixExecutionError("x", reason="Not a code: peer text")),
            {"error": "MatrixExecutionError"},
        )
        self.assertEqual(host_failure(OSError("/private/path")), {"error": "OSError"})


class HostClientTests(unittest.TestCase):
    def setUp(self):
        self.fixture = client_fixtures.ClientFixture()
        self.fixture.setUp()
        self.addCleanup(self.fixture.doCleanups)
        self.addCleanup(self.fixture.tearDown)

    def test_separate_source_capability_uses_same_runtime_and_absolute_deadline(self):
        client = self.fixture.client()
        connections = []

        def observe(*args):
            connections.append(args)
            return nullcontext()

        observation = replace(client, connection_observer=observe)
        host = NativeOwnerClient(
            client, observation, deadline_ns=time.monotonic_ns() + 2_000_000_000
        )
        _, result = host.invoke("runtime.status", {})
        self.assertTrue(result["ok"])
        self.assertEqual(result["result"]["schema"], "dm.runtime.status/v1")
        self.assertEqual(len(connections), 1)
        with self.assertRaisesRegex(MatrixExecutionError, "Unsupported technical"):
            host.invoke("scope.we", {})
        wrong = replace(
            client, config=replace(client.config, runtime_id="unselected-runtime")
        )
        with self.assertRaisesRegex(MatrixExecutionError, "one authenticated runtime"):
            NativeOwnerClient(client, wrong)
        wrong = replace(client, socket_path=client.socket_path.with_name("other.sock"))
        with self.assertRaisesRegex(MatrixExecutionError, "one authenticated runtime"):
            NativeOwnerClient(client, wrong)

    def test_owner_binding_rejects_observation_capability_for_messaging(self):
        root = self.fixture.state_root
        key = root / "host-test-capability.key"
        key.write_bytes(bytes(self.fixture.capability.key))
        key.chmod(0o600)
        reference = {
            "socket": str(self.fixture.runtime.socket_path),
            "client_config": str(self.fixture.config_path),
            "client_key": str(key),
        }
        source = {
            "being_ref": "dm:being:v1:" + "A" * 43,
            "embodiment_id": self.fixture.origins["legion"]["embodiment_id"],
        }
        path = root / "host-test-binding.json"
        path.write_text(
            canonical(
                {
                    "schema": "telecodex.matrix-host-binding/v1",
                    "source": source,
                    "messaging": reference,
                    "observation": reference,
                }
            )
        )
        path.chmod(0o600)
        with self.assertRaisesRegex(MatrixExecutionError, "messaging-only capability"):
            configured_client(path, source)
        with self.assertRaisesRegex(
            MatrixExecutionError, "differs from selected source"
        ):
            configured_client(path, {**source, "embodiment_id": "other-body"})


class AuthenticatedSourceTests(unittest.TestCase):
    def test_wrong_being_is_rejected_by_real_local_client_before_send(self):
        fixture = client_fixtures.ClientFixture()
        fixture.setUp()
        self.addCleanup(fixture.doCleanups)
        self.addCleanup(fixture.tearDown)
        client = fixture.client()
        scope = Scope("tribe", str(uuid.uuid4()), "messaging_send", "send")
        task = make_task(
            "Synthetic local source check",
            str(uuid.uuid4()),
            scope,
            selected_destination={
                "kind": "being",
                "being_ref": "dm:being:v1:" + "A" * 43,
            },
        )
        instruction = Instruction.from_dict(
            request(
                mode="manual",
                interval=None,
                max_cycles=1,
                being="dm:being:v1:" + "B" * 43,
                embodiment=client.config.expected_server["embodiment_id"],
                task_sha256=hashlib.sha256(task.encode()).hexdigest(),
                scope=[
                    {
                        k: getattr(scope, k)
                        for k in ("channel", "thread", "tool", "action")
                    }
                ],
            )
        )
        broker = MatrixExecutionBroker(instruction, task, client)
        from daimon_matrix.client import LocalClient

        invoke = LocalClient.invoke
        calls = []

        def observed(selected, method, params):
            calls.append(method)
            result = invoke(selected, method, params)
            self.assertTrue(result[1]["ok"])
            return result

        with patch.object(LocalClient, "invoke", observed):
            with self.assertRaises(MatrixExecutionError):
                broker.submit(scope, {"text": "Must never be authored"}, 1)
        self.assertEqual(calls, ["runtime.status"])


class TaskRelationTests(unittest.TestCase):
    def setUp(self):
        self.scope = Scope("tribe", str(uuid.uuid4()), "messaging_send", "send")
        self.target = {
            "kind": "body",
            "being_ref": "dm:being:v1:" + "A" * 43,
            "embodiment_id": "embodiment:selected",
        }
        self.parent = {
            "request": str(uuid.uuid4()),
            "binding": "c" * 64,
            "text": "Only the selected original.",
            "input_kind": "human_text",
        }

    def task(self, relation, context):
        return make_task(
            "The exact new original.",
            str(uuid.uuid4()),
            self.scope,
            selected_destination=self.target,
            relation=relation,
            context=context,
        )

    def test_relation_keeps_exact_selected_lineage_and_rejects_overrides(self):
        for kind in ("amends", "context"):
            selected = {"kind": kind, "requests": [self.parent["request"]]}
            task = self.task(selected, [self.parent])
            self.assertEqual(validate_task(task)["relation"], selected)
            for wrong in (
                None,
                {},
                {"kind": "unknown"},
                {"kind": "new"},
                {"kind": kind, "requests": []},
                {"kind": kind, "requests": [str(uuid.uuid4())]},
                {**selected, "selector": "unselected"},
            ):
                raw = json.loads(task)
                raw["relation"] = wrong
                with (
                    self.subTest(kind=kind, wrong=wrong),
                    self.assertRaises(MatrixExecutionError),
                ):
                    validate_task(canonical(raw))
        self.assertEqual(
            validate_task(self.task({"kind": "new"}, []))["relation"], {"kind": "new"}
        )
        with self.assertRaises(MatrixExecutionError):
            self.task({"kind": "new", "requests": []}, [])

    def test_relation_alone_also_reserves_serialized_relay_space(self):
        with self.assertRaisesRegex(MatrixExecutionError, "serialized relay"):
            make_task(
                "x" * 16000,
                str(uuid.uuid4()),
                self.scope,
                selected_destination=self.target,
                relation={"kind": "new"},
            )
        second = {**self.parent, "request": str(uuid.uuid4())}
        with self.assertRaisesRegex(MatrixExecutionError, "exact selected parents"):
            self.task(
                {
                    "kind": "amends",
                    "requests": [second["request"], self.parent["request"]],
                },
                [self.parent, second],
            )

    def test_legacy_task_without_relation_retains_its_exact_closed_shape(self):
        task = make_task(
            "Legacy selected work.",
            str(uuid.uuid4()),
            self.scope,
            selected_destination=self.target,
        )
        value = validate_task(task)
        self.assertEqual(
            set(value),
            {"schema", "question", "input_ref", "scope", "destination", "parent"},
        )
        self.assertEqual(task, canonical(value))


@unittest.skipUnless(
    importlib.util.find_spec("daimon_matrix.tribe_membership") is not None,
    "the selected SDK predates tribe membership v2",
)
class AdoptedMembersTests(unittest.TestCase):
    """The --members answer is the live adopted membership, verified by the SDK registry."""

    tribe = "tribe:fixture"

    def setUp(self):
        from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
        from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat
        from daimon_matrix import tribe_membership as tm

        self.tm = tm
        self.key = Ed25519PrivateKey.generate()
        self.public = self.key.public_key().public_bytes(Encoding.Raw, PublicFormat.Raw)
        self.co_key = Ed25519PrivateKey.generate()
        self.clock = iter(range(1, 1000))

    def being(self, c):
        return "dm:being:v1:" + c * 43

    def policy(self, co_signer=False, tribe=None):
        return self.tm.sign_policy(
            tribe_ref=tribe or self.tribe, steward=self.key.sign, steward_public=self.public,
            co_signer_being_ref=self.being("Z") if co_signer else None,
            co_signer=("embodiment:co", self.co_key.sign) if co_signer else None,
            issued_at_ms=next(self.clock))

    def admission(self, being, home, *, co_signer=False, tribe=None, admission_id=None):
        return self.tm.sign_admission(
            tribe_ref=tribe or self.tribe, being_ref=being, authority_manifest_hash="a" * 64,
            home=home, endpoint=None, steward=self.key.sign, steward_public=self.public,
            co_signer=("embodiment:co", self.co_key.sign) if co_signer else None,
            issued_at_ms=next(self.clock), admission_id=admission_id)

    def removal(self, admitted, *, co_signer=False, admission_id=None):
        return self.tm.sign_removal(
            tribe_ref=admitted["record"]["tribe_ref"],
            admission_id=admission_id or admitted["record"]["admission_id"],
            being_ref=admitted["record"]["being_ref"], signer=self.key.sign,
            signer_public=self.public, issued_at_ms=next(self.clock),
            co_signer=("embodiment:co", self.co_key.sign) if co_signer else None)

    def members(self, records, pinned=()):
        from matrix_operator import verified_members

        return verified_members(records, steward=self.public, tribe_ref=self.tribe, pinned=list(pinned))

    def test_active_admissions_are_listed_and_removed_members_are_not(self):
        leaving = self.admission(self.being("C"), "leaving@host-c.example")
        records = [
            self.policy(),
            self.policy(tribe="tribe:other"),
            self.admission(self.being("B"), "peer@host-b.example"),
            leaving,
            self.removal(leaving),
            # Another tribe's members are not this tribe's members.
            self.admission(self.being("D"), "other@host-d.example", tribe="tribe:other"),
        ]
        self.assertEqual(self.members(records), {
            "schema": "daimon-gateway.matrix-members/v1",
            "tribe_ref": self.tribe,
            "members": [{"being_ref": self.being("B"), "home": "peer@host-b.example"}],
        })
        # The host's pinned policy is enough when the store has none yet.
        policy = self.policy()
        self.assertEqual(
            len(self.members([policy, self.admission(self.being("B"), "peer@host-b.example")],
                             pinned=[policy])["members"]), 1)

    def test_records_the_registry_refuses_refuse_the_whole_answer(self):
        admitted = self.admission(self.being("B"), "peer@host-b.example")
        forged = copy.deepcopy(admitted)
        forged["record"]["home"] = "forged@host-x.example"
        extra = copy.deepcopy(admitted)
        extra["record"]["label"] = "unsigned"
        not_uuid = copy.deepcopy(admitted)
        not_uuid["record"]["admission_id"] = "a-1"
        cases = {
            "no adopted policy": [admitted],
            "forged signature": [self.policy(), forged],
            "unexpected field": [self.policy(), extra],
            "admission id is not a UUID": [self.policy(), not_uuid],
            "co-signed removal": [self.policy(), admitted, self.removal(admitted, co_signer=True)],
            "missing policy co-signature": [self.policy(co_signer=True), admitted],
            "removal without its admission": [
                self.policy(), admitted, self.removal(admitted, admission_id=str(uuid.uuid4()))],
            "not a list": "not a list",
        }
        for name, records in cases.items():
            with self.subTest(name), self.assertRaises(MatrixExecutionError):
                self.members(records)
        # A co-signed admission under a co-signing policy is accepted on reload.
        co_signed = self.admission(self.being("B"), "peer@host-b.example", co_signer=True)
        self.assertEqual(len(self.members([self.policy(co_signer=True), co_signed])["members"]), 1)

    def test_duplicate_active_admission_names_the_record(self):
        first = self.admission(self.being("B"), "peer@host-b.example")
        second = self.admission(self.being("B"), "peer@host-b.example")
        with self.assertRaises(MatrixExecutionError) as raised:
            self.members([self.policy(), first, second])
        self.assertTrue(any(record["record"]["admission_id"] in str(raised.exception)
                            for record in (first, second)))

    def test_an_answer_above_the_member_bound_is_refused(self):
        from matrix_operator import MAX_MEMBERS

        alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_"
        records = [self.policy()] + [
            self.admission("dm:being:v1:" + alphabet[n // 64] + alphabet[n % 64] + "A" * 41,
                           f"m{n}@host.example")
            for n in range(MAX_MEMBERS + 1)
        ]
        with self.assertRaises(MatrixExecutionError):
            self.members(records)
        self.assertEqual(len(self.members(records[:-1])["members"]), MAX_MEMBERS)

    def test_reads_the_adopted_store_of_the_current_application_read_only(self):
        import tempfile

        from daimon_core.canonical import b64url, canonical_bytes
        from daimon_matrix.messaging_config import config_digest
        from matrix_operator import adopted_members

        tm = self.tm
        source = {"being_ref": self.being("A"), "embodiment_id": "embodiment:source"}
        policy = self.policy()
        stay = self.admission(self.being("B"), "peer@host-b.example")
        leave = self.admission(self.being("C"), "gone@host-c.example")
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "application"
            generation = "generation-" + "1" * 32
            root.mkdir(mode=0o700)
            (root / generation).mkdir(mode=0o700)

            def protected(path, value):
                path.write_bytes(canonical_bytes(value))
                path.chmod(0o600)

            application = {
                "schema": "dm.messaging.application/v4",
                "tribe": {"channel_id": "tribe", "tribe_ref": self.tribe},
                "membership": {"steward": str(b64url(self.public)), "store": "membership.sqlite",
                               "policies": [policy], "records": []},
            }
            protected(root / generation / "application.json", application)
            protected(root / "publication.json", {"binding": {}, "body": {
                "schema": "dm.messaging.publication/v1", "generation": generation,
                "application_sha256": config_digest(application), "predecessor_sha256": None}})
            binding = Path(tmp) / "binding.json"
            protected(binding, {"schema": "telecodex.matrix-host-binding/v1", "source": source,
                                "messaging": {"client_config": str(root / "client.json")},
                                "observation": {}})
            registry = tm.MembershipRegistry(root / "membership.sqlite", steward=self.public,
                                             pinned=[policy])
            self.assertEqual(registry.adopt_all([stay, leave])[1], [])
            selected = {"source": source}
            self.assertEqual(
                [row["home"] for row in adopted_members(selected, binding)["members"]],
                ["peer@host-b.example", "gone@host-c.example"],
            )
            # A removal adopted by the mailbox is visible on the next read.
            registry.adopt(self.removal(leave))
            registry.close()
            before = (root / "membership.sqlite").read_bytes()
            self.assertEqual(
                [row["home"] for row in adopted_members(selected, binding)["members"]],
                ["peer@host-b.example"],
            )
            self.assertEqual((root / "membership.sqlite").read_bytes(), before)
            with closing_connection(root / "membership.sqlite") as connection:
                self.assertEqual(connection.execute(
                    "SELECT count(*) FROM membership_record").fetchone(), (4,))
            with self.assertRaises(MatrixExecutionError):
                adopted_members({"source": {**source, "embodiment_id": "embodiment:other"}}, binding)
            # A host without a current rebuilt application has no live source.
            (root / "publication.json").unlink()
            with self.assertRaises(Exception):
                adopted_members(selected, binding)


def closing_connection(path):
    import sqlite3
    from contextlib import closing

    return closing(sqlite3.connect(path))


if __name__ == "__main__":
    unittest.main()
