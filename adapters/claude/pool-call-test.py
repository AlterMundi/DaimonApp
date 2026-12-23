#!/usr/bin/env python3
import importlib.util
import json
import os
from pathlib import Path
import sqlite3
import tempfile
import threading
import time
import unittest

spec = importlib.util.spec_from_file_location("pool_call", Path(__file__).with_name("pool-call.py"))
caller = importlib.util.module_from_spec(spec)
spec.loader.exec_module(caller)
pooler = caller.pooler

FAKE = r'''#!/usr/bin/env python3
import json, os, sys, time
args = sys.argv
schema = json.loads(args[args.index("--json-schema") + 1])
is_summary = "summary" in schema["properties"]
names = [] if is_summary else schema["properties"]["answers"]["items"]["properties"]["name"]["enum"]
mode = open(os.path.join(os.environ["CLAUDE_CONFIG_DIR"], "mode")).read().strip()
prompt = sys.stdin.read()
with open(os.path.join(os.environ["CLAUDE_CONFIG_DIR"], "calls"), "a") as log:
    log.write(json.dumps({"model": args[args.index("--model") + 1], "tools": args[args.index("--tools") + 1],
                          "evidence": "Evidence (JSON" in prompt, "home": os.environ["HOME"],
                          "system": args[args.index("--system-prompt") + 1]}) + "\n")
def emit(event): print(json.dumps(event), flush=True)
emit({"type": "system", "subtype": "init"})
if mode == "nologin":
    emit({"type": "result", "subtype": "success", "is_error": True, "result": "Not logged in · Please run /login"})
elif mode == "limited":
    emit({"type": "rate_limit_event", "rate_limit_info": {"status": "rejected", "rateLimitType": "five_hour",
          "resetsAt": int(time.time()) + 3600, "utilization": 1.0}})
    emit({"type": "result", "subtype": "success", "is_error": True, "result": "You've hit your limit"})
elif mode == "broken":
    emit({"type": "result", "subtype": "success", "is_error": False, "structured_output": {"answers": []},
          "modelUsage": {"claude-haiku-5-5": {"inputTokens": 3}}})
elif is_summary and mode == "ok":
    entries = json.loads(prompt)["source_entries"]
    emit({"type": "result", "subtype": "success", "is_error": False,
          "structured_output": {"summary": "summary of " + str(len(entries)), "recent_indices": [0, len(entries) - 1]},
          "modelUsage": {"claude-sonnet-5-5": {"inputTokens": 40, "outputTokens": 9}}})
elif is_summary and mode == "outside":
    emit({"type": "result", "subtype": "success", "is_error": False,
          "structured_output": {"summary": "x", "recent_indices": [99]},
          "modelUsage": {"claude-sonnet-5-5": {"inputTokens": 40}}})
elif mode == "error":
    emit({"type": "result", "subtype": "error_during_execution", "is_error": True, "result": "API Error: 500"})
else:
    emit({"type": "rate_limit_event", "rate_limit_info": {"status": "allowed", "rateLimitType": "seven_day",
          "resetsAt": int(time.time()) + 86400, "utilization": 0.25}})
    answers = [{"name": n, "probability": 0.9 if n.startswith("memory") else 0.1, "refused": n == "refuse_0"}
               for n in names]
    emit({"type": "result", "subtype": "success", "is_error": False, "structured_output": {"answers": answers},
          "modelUsage": {"claude-haiku-5-5": {"inputTokens": 10, "outputTokens": 20,
                                              "cacheReadInputTokens": 0, "cacheCreationInputTokens": 5}}})
'''


def request(*names):
    return {"schema": caller.SCHEMA, "model": "claude-haiku-5-5", "data": {"items": [{"item": 0, "text": "hi"}]},
            "questions": [{"name": n, "instructions": f"Does item 0 satisfy {n}?"} for n in names]}


def summary_request(entries=("first", "second", "third")):
    return {"schema": caller.SUMMARY_SCHEMA, "model": "claude-sonnet-5-5", "instructions": "Summarize for a card.",
            "title": "Observer #t1", "entries": list(entries)}


class PoolCallTest(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        root = Path(self.temp.name)
        os.chmod(root, 0o700)
        binary = root / "claude"
        binary.write_text(FAKE)
        binary.chmod(0o700)
        state = root / "pool-state"
        state.mkdir(mode=0o700)
        self.slots = {}
        accounts = []
        for name in ("a", "b"):
            directory = root / f"slot-{name}"
            directory.mkdir(mode=0o700)
            (directory / "mode").write_text("ok")
            self.slots[name] = directory
            accounts.append({"email": f"{name}@example.invalid", "configurationDirectory": str(directory),
                             "slot": f"slot-{name}"})
        self.pool = {"binary": str(binary), "stateDirectory": str(state), "accounts": accounts}
        self.work = root / "work"
        self.work.mkdir(mode=0o700)
        self.root = root

    def tearDown(self):
        self.temp.cleanup()

    def calls(self, name):
        path = self.slots[name] / "calls"
        return [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []

    def test_complete_call_maps_answers_and_records_slot_usage(self):
        result = caller.call(self.pool, request("memory_0", "work_map_0", "refuse_0"), work=self.work)
        self.assertEqual(result["state"], "complete")
        self.assertEqual(result["answers"], [
            {"name": "memory_0", "type": "predicate", "probability": 0.9},
            {"name": "work_map_0", "type": "predicate", "probability": 0.1},
            {"name": "refuse_0", "type": "refusal"}])
        self.assertEqual(result["model"], "claude-haiku-5-5")
        self.assertEqual(result["usage"]["output_tokens"], 20)
        used = [c for name in self.slots for c in self.calls(name)]
        self.assertEqual(len(used), 1)
        self.assertEqual(used[0]["model"], "claude-haiku-5-5")
        self.assertEqual(used[0]["tools"], "")
        self.assertTrue(used[0]["evidence"])
        self.assertTrue(used[0]["home"].startswith(str(self.work)))
        self.assertEqual(list(self.work.iterdir()), [])  # the per-call home is removed
        with sqlite3.connect(Path(self.pool["stateDirectory"]) / "rotation.sqlite3") as db:
            self.assertEqual(db.execute("SELECT window,utilization,status FROM usage").fetchall(),
                             [("seven_day", 0.25, "allowed")])

    def test_rate_limited_slot_moves_to_the_next_once_and_is_recorded(self):
        (self.slots["a"] / "mode").write_text("limited")
        result = caller.call(self.pool, request("memory_0"), work=self.work)
        self.assertEqual((result["state"], result["slot"]), ("complete", "slot-b"))
        self.assertEqual((len(self.calls("a")), len(self.calls("b"))), (1, 1))
        # The refused slot stays out until its reset: the next call goes straight to b.
        caller.call(self.pool, request("memory_0"), work=self.work)
        self.assertEqual((len(self.calls("a")), len(self.calls("b"))), (1, 2))
        (self.slots["b"] / "mode").write_text("limited")
        with self.assertRaises(caller.Rejected) as raised:
            caller.call(self.pool, request("memory_0"), work=self.work)
        self.assertEqual(raised.exception.code, "rate_limited")
        self.assertGreater(raised.exception.resets, time.time())
        # Both slots are now known to be limited: nothing more reaches the provider.
        with self.assertRaises(caller.Rejected) as raised:
            caller.call(self.pool, request("memory_0"), work=self.work)
        self.assertEqual(raised.exception.code, "pool_unavailable")
        self.assertGreater(raised.exception.resets, time.time())
        self.assertEqual((len(self.calls("a")), len(self.calls("b"))), (1, 3))

    def test_logged_out_slot_is_skipped_without_reaching_the_provider(self):
        (self.slots["a"] / "mode").write_text("nologin")
        (self.slots["b"] / "mode").write_text("nologin")
        with self.assertRaises(caller.Rejected):
            caller.call(self.pool, request("memory_0"), work=self.work)
        (self.slots["a"] / "mode").write_text("ok")
        self.assertEqual(caller.call(self.pool, request("memory_0"), work=self.work)["state"], "complete")

    def test_invalid_output_or_provider_error_is_never_sent_again(self):
        for mode in ("broken", "error"):
            for slot in self.slots.values():
                (slot / "mode").write_text(mode)
                (slot / "calls").unlink(missing_ok=True)
            result = caller.call(self.pool, request("memory_0"), work=self.work)
            self.assertEqual((result["state"], result["code"], result["remote_completion"]),
                             ("failed", "provider_error", "unknown"))
            self.assertEqual(len(self.calls("a")) + len(self.calls("b")), 1)

    def test_requests_outside_the_predicate_shape_are_rejected_before_any_call(self):
        bad = [request("memory_0") | {"model": "claude-opus-5-5"},
               request("memory_0") | {"extra": 1},
               request("Memory"),
               request("memory_0", "memory_0"),
               {**request("memory_0"), "questions": []},
               {**request("memory_0"), "questions": [{"name": "x", "instructions": "y" * 2001}]}]
        for item in bad:
            with self.assertRaises(caller.Rejected) as raised:
                caller.call(self.pool, item, work=self.work)
            self.assertEqual(raised.exception.code, "invalid_request")
        self.assertEqual(self.calls("a") + self.calls("b"), [])

    def test_select_call_prefers_headroom_and_never_names_accounts_over_cli(self):
        pooler.record_usage(self.pool, None, [{"window": "five_hour", "status": "allowed", "utilization": 0.7}],
                            directory=str(self.slots["a"]))
        self.assertEqual(pooler.select_call(self.pool)["slot"], "slot-b")
        self.assertEqual(pooler.select_call(self.pool, exclude=["slot-b"])["slot"], "slot-a")
        pooler.record_usage(self.pool, None, [{"window": "five_hour", "status": "rejected",
                            "resetsAt": int(time.time()) + 60}], directory=str(self.slots["b"]))
        self.assertEqual(pooler.select_call(self.pool, exclude=["slot-a"])["reason"],
                         "claude_subscription_pool_unavailable")

    def test_sockets_identify_callers_and_enforce_daily_caps(self):
        pool_path = self.root / "pool.json"
        pool_path.write_text(json.dumps(self.pool))
        pool_path.chmod(0o600)
        sockets = self.root / "sockets"
        config = {"pool": str(pool_path), "state": str(self.root / "call-state"), "callers": {
            "alpha": {"socket": str(sockets / "alpha.sock"), "dailyCap": 1},
            "beta": {"socket": str(sockets / "beta.sock"), "dailyCap": 2}}}
        config_path = self.root / "config.json"
        config_path.write_text(json.dumps(config))
        servers = caller.serve(config_path, ready=lambda s: None)
        try:
            self.assertEqual(oct((sockets / "alpha.sock").stat().st_mode & 0o777), "0o600")
            first = caller.client(sockets / "alpha.sock", request("memory_0"))
            self.assertEqual(first["state"], "complete")
            self.assertEqual(caller.client(sockets / "alpha.sock", request("memory_0")),
                             {"state": "rejected", "code": "daily_cap"})
            self.assertEqual(caller.client(sockets / "beta.sock", request("memory_0"))["state"], "complete")
            self.assertEqual(caller.client(sockets / "beta.sock", {"schema": "other"}),
                             {"state": "rejected", "code": "invalid_request"})
        finally:
            for server in servers:
                server.shutdown()
                server.server_close()

    def test_vsock_callers_are_validated_and_bound_to_their_context_id(self):
        base = {"pool": "/p.json", "state": "/s"}
        def config(caller):
            path = self.root / "vsock-config.json"
            path.write_text(json.dumps({**base, "callers": {"guest": {**caller, "dailyCap": 5}}}))
            return path
        self.assertIn("vsock", caller.load_config(config({"vsock": {"cid": 3120302192, "port": 41271}}))["callers"]["guest"])
        for bad in ({"vsock": {"cid": 2, "port": 41271}}, {"vsock": {"cid": 9, "port": 80}},
                    {"vsock": {"cid": 9, "port": 41271, "x": 1}}, {"vsock": {"cid": 9, "port": 41271}, "socket": "/a"}):
            with self.assertRaises(ValueError):
                caller.load_config(config(bad))
        server = caller.VsockServer.__new__(caller.VsockServer)
        server.expected_cid = 77
        self.assertTrue(server.verify_request(None, (77, 5000)))
        self.assertFalse(server.verify_request(None, (78, 5000)))
        self.assertFalse(server.verify_request(None, None))

    def test_vsock_listener_serves_only_its_context_id(self):
        if caller.VsockServer.address_family is None:
            self.skipTest("no AF_VSOCK")
        import socket
        LOCAL_CID = 1  # VMADDR_CID_LOCAL; not every Python names it
        def serve(cid):
            class Handler(caller.socketserver.StreamRequestHandler):
                def handle(self):
                    self.wfile.write(b"served\n")
            try:
                server = caller.VsockServer(getattr(socket, "VMADDR_PORT_ANY", 0xFFFFFFFF), cid, Handler)
            except OSError:
                self.skipTest("vsock unavailable")
            threading.Thread(target=server.serve_forever, daemon=True).start()
            return server
        def ask(server):
            with socket.socket(socket.AF_VSOCK, socket.SOCK_STREAM) as conn:
                conn.settimeout(5)
                try:
                    conn.connect((LOCAL_CID, server.server_address[1]))
                except OSError:
                    self.skipTest("vsock loopback unavailable")
                return conn.recv(16)
        for cid, expected in ((LOCAL_CID, b"served\n"), (99, b"")):
            server = serve(cid)
            try:
                self.assertEqual(ask(server), expected)
            finally:
                server.shutdown()
                server.server_close()



class SummaryCallTest(unittest.TestCase):
    setUp = PoolCallTest.setUp
    tearDown = PoolCallTest.tearDown

    def test_summary_call_returns_bounded_supports_on_the_requested_model(self):
        result = caller.call(self.pool, summary_request(), work=self.work)
        self.assertEqual(result["state"], "complete")
        self.assertEqual(result["summary"], "summary of 3")
        self.assertEqual(result["recent_indices"], [0, 2])
        self.assertEqual(result["model"], "claude-sonnet-5-5")
        self.assertNotIn("answers", result)
        calls = [json.loads(line) for line in (self.slots["a"] / "calls").read_text().splitlines()]
        self.assertEqual(calls[0]["model"], "claude-sonnet-5-5")
        self.assertEqual(calls[0]["tools"], "")
        self.assertTrue(calls[0]["system"].startswith(caller.SUMMARY_SYSTEM))
        self.assertTrue(calls[0]["system"].endswith("Summarize for a card."))

    def test_summary_supports_outside_the_source_fail_without_a_second_call(self):
        for slot in self.slots.values():
            (slot / "mode").write_text("outside")
        result = caller.call(self.pool, summary_request(), work=self.work)
        self.assertEqual((result["state"], result["code"]), ("failed", "provider_error"))
        calls = sum(len((s / "calls").read_text().splitlines()) for s in self.slots.values() if (s / "calls").exists())
        self.assertEqual(calls, 1)

    def test_summary_rate_limit_moves_to_another_pool_slot_only(self):
        (self.slots["a"] / "mode").write_text("limited")
        (self.slots["b"] / "mode").write_text("ok")
        result = caller.call(self.pool, summary_request(), work=self.work)
        self.assertEqual(result["state"], "complete")
        self.assertEqual(result["slot"], "slot-b")

    def test_summary_shapes_outside_bounds_are_rejected_before_any_call(self):
        bad = [dict(summary_request(), model="claude-opus-5-5"), dict(summary_request(), entries=[]),
               dict(summary_request(), entries=["x"] * (caller.MAX_ENTRIES + 1)), dict(summary_request(), entries=[1]),
               dict(summary_request(), instructions=""), dict(summary_request(), extra=1),
               dict(summary_request(), title="t" * (caller.MAX_TITLE + 1))]
        for value in bad:
            with self.assertRaises(caller.Rejected):
                caller.call(self.pool, value, work=self.work)
        self.assertFalse((self.slots["a"] / "calls").exists())

    def test_callers_send_only_their_configured_schemas(self):
        allowance = caller.Allowance(self.root / "state")
        lock = threading.Lock()
        pool_path = self.root / "pool.json"
        pool_path.write_text(json.dumps(self.pool))
        os.chmod(pool_path, 0o600)
        line = json.dumps(summary_request()).encode()
        refused = caller.handle(line, "dmk", 5, pool_path=pool_path, allowance=allowance, work=self.work, lock=lock)
        self.assertEqual(refused, {"state": "rejected", "code": "invalid_request"})
        served = caller.handle(line, "gw", 5, pool_path=pool_path, allowance=allowance, work=self.work, lock=lock,
                               schemas=(caller.SUMMARY_SCHEMA,))
        self.assertEqual(served["state"], "complete")
        predicates = caller.handle(json.dumps(request("memory_0")).encode(), "gw", 5, pool_path=pool_path,
                                   allowance=allowance, work=self.work, lock=lock, schemas=(caller.SUMMARY_SCHEMA,))
        self.assertEqual(predicates, {"state": "rejected", "code": "invalid_request"})

    def test_summary_bound_counts_bytes_not_characters(self):
        with self.assertRaises(ValueError):
            caller.summary(2, {"summary": "ñ" * 9000, "recent_indices": []})
        self.assertEqual(caller.summary(2, {"summary": "ñ" * 8000, "recent_indices": [1]})[1], [1])

    def test_summary_waits_a_bounded_time_for_the_lock_and_is_not_counted_when_busy(self):
        allowance = caller.Allowance(self.root / "state")
        lock = threading.Lock()
        pool_path = self.root / "pool.json"
        pool_path.write_text(json.dumps(self.pool))
        os.chmod(pool_path, 0o600)
        original, caller.SUMMARY_LOCK_WAIT = caller.SUMMARY_LOCK_WAIT, 0.05
        try:
            with lock:
                busy = caller.handle(json.dumps(summary_request()).encode(), "gw", 1, pool_path=pool_path,
                                     allowance=allowance, work=self.work, lock=lock, schemas=(caller.SUMMARY_SCHEMA,))
            self.assertEqual(busy, {"state": "rejected", "code": "busy"})
            served = caller.handle(json.dumps(summary_request()).encode(), "gw", 1, pool_path=pool_path,
                                   allowance=allowance, work=self.work, lock=lock, schemas=(caller.SUMMARY_SCHEMA,))
            self.assertEqual(served["state"], "complete")
        finally:
            caller.SUMMARY_LOCK_WAIT = original

    def test_duplicate_supports_are_deduplicated_and_non_string_models_rejected(self):
        self.assertEqual(caller.summary(3, {"summary": "x", "recent_indices": [2, 0, 2]})[1], [0, 2])
        for value in (dict(summary_request(), model=["claude-sonnet-5-5"]), dict(request("memory_0"), model=["x"])):
            with self.assertRaises(caller.Rejected):
                caller.validate(value)

    def test_predicates_never_wait_behind_a_summary_and_exhausted_caps_refuse_before_waiting(self):
        allowance = caller.Allowance(self.root / "state")
        lock, summary_lock = threading.Lock(), threading.Lock()
        pool_path = self.root / "pool.json"
        pool_path.write_text(json.dumps(self.pool))
        os.chmod(pool_path, 0o600)
        with summary_lock:  # a summary in flight
            served = caller.handle(json.dumps(request("memory_0")).encode(), "dmk", 5, pool_path=pool_path,
                                   allowance=allowance, work=self.work, lock=lock, summary_lock=summary_lock)
            self.assertEqual(served["state"], "complete")
            self.assertTrue(allowance.admit("gw", 1))
            started = time.monotonic()
            capped = caller.handle(json.dumps(summary_request()).encode(), "gw", 1, pool_path=pool_path,
                                   allowance=allowance, work=self.work, lock=lock, summary_lock=summary_lock,
                                   schemas=(caller.SUMMARY_SCHEMA,))
            self.assertEqual(capped, {"state": "rejected", "code": "daily_cap"})
            self.assertLess(time.monotonic() - started, 5)
        self.assertFalse(caller.Allowance(self.root / "state").exhausted("dmk", 5))

    def test_caller_schema_lists_are_validated(self):
        base = {"pool": "/p", "state": "/s"}
        def config(extra):
            path = self.root / "config.json"
            path.write_text(json.dumps(dict(base, callers={"gw": dict({"socket": "/run/x.sock", "dailyCap": 5}, **extra)})))
            return path
        caller.load_config(config({"schemas": [caller.SUMMARY_SCHEMA]}))
        caller.load_config(config({}))
        for bad in ([], ["other/v1"], [caller.SCHEMA, caller.SCHEMA], "x"):
            with self.assertRaises(ValueError):
                caller.load_config(config({"schemas": bad}))


if __name__ == "__main__":
    unittest.main()
