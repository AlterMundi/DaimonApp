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
names = json.loads(args[args.index("--json-schema") + 1])["properties"]["answers"]["items"]["properties"]["name"]["enum"]
mode = open(os.path.join(os.environ["CLAUDE_CONFIG_DIR"], "mode")).read().strip()
prompt = sys.stdin.read()
with open(os.path.join(os.environ["CLAUDE_CONFIG_DIR"], "calls"), "a") as log:
    log.write(json.dumps({"model": args[args.index("--model") + 1], "tools": args[args.index("--tools") + 1],
                          "evidence": "Evidence (JSON" in prompt, "home": os.environ["HOME"]}) + "\n")
def emit(event): print(json.dumps(event), flush=True)
emit({"type": "system", "subtype": "init"})
if mode == "nologin":
    emit({"type": "result", "subtype": "success", "is_error": True, "result": "Not logged in · Please run /login"})
elif mode.startswith("worked"):
    _, kind, sign, *end = mode.split()
    if sign in ("text", "both"):
        emit({"type": "assistant", "message": {"model": "claude-haiku-5-5", "content": [{"type": "text", "text": "par"}],
              "usage": {"input_tokens": 9, "output_tokens": 3}}})
    if kind != "unsaid":
        emit({"type": "rate_limit_event", "rate_limit_info": {"status": "rejected", "resetsAt": int(time.time()) + 3600,
              **({} if kind == "none" else {"rateLimitType": kind})}})
    said = "Not logged in · Please run /login" if end == ["login"] else ""
    if said:
        emit({"type": "assistant", "error": "authentication_failed",
              "message": {"model": "<synthetic>", "content": [{"type": "text", "text": said}]}})
    if sign != "cut":
        emit({"type": "result", "subtype": "success" if said else "error_during_execution", "is_error": True,
              "result": said,
              "modelUsage": {"claude-haiku-5-5": {"inputTokens": 9, "outputTokens": 3}} if sign in ("usage", "both") else {},
              "usage": {"input_tokens": 9 if sign == "counted" else 0, "output_tokens": 0}})
elif mode == "limited":
    emit({"type": "rate_limit_event", "rate_limit_info": {"status": "rejected", "rateLimitType": "five_hour",
          "resetsAt": int(time.time()) + 3600, "utilization": 1.0}})
    emit({"type": "assistant", "message": {"model": "<synthetic>", "content": [{"type": "text", "text": "limit"}]}})
    emit({"type": "result", "subtype": "success", "is_error": True, "result": "You've hit your limit"})
elif mode == "broken":
    emit({"type": "result", "subtype": "success", "is_error": False, "structured_output": {"answers": []},
          "modelUsage": {"claude-haiku-5-5": {"inputTokens": 3}}})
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
        self.assertEqual((len(self.calls("a")), len(self.calls("b"))), (1, 1))
        (self.slots["b"] / "mode").write_text("ok")
        for mode in ("nologin", "worked unsaid none login"):
            (self.slots["a"] / "mode").write_text(mode)
            with pooler.Transaction(self.pool) as db:
                db.execute("DELETE FROM cursor")
            before = len(self.calls("a")), len(self.calls("b"))
            result = caller.call(self.pool, request("memory_0"), work=self.work)
            self.assertEqual((result["state"], result["slot"]), ("complete", "slot-b"))
            self.assertEqual((len(self.calls("a")), len(self.calls("b"))), (before[0] + 1, before[1] + 1))

    def test_invalid_output_or_provider_error_is_never_sent_again(self):
        for mode in ("broken", "error"):
            for slot in self.slots.values():
                (slot / "mode").write_text(mode)
                (slot / "calls").unlink(missing_ok=True)
            result = caller.call(self.pool, request("memory_0"), work=self.work)
            self.assertEqual((result["state"], result["code"], result["remote_completion"]),
                             ("failed", "provider_error", "unknown"))
            self.assertEqual(len(self.calls("a")) + len(self.calls("b")), 1)

    def test_a_refusal_after_work_or_not_of_the_plans_quota_is_never_sent_again(self):
        for mode in ("overage text", "none text", "overage none", "none none",
                     "five_hour text", "five_hour usage", "five_hour counted", "five_hour cut",
                     # A login that fails at the end does not undo the work before it.
                     *(f"{kind} {sign} login" for kind in ("five_hour", "unsaid")
                       for sign in ("both", "text", "usage", "counted"))):
            with self.subTest(mode=mode):
                (self.slots["a"] / "mode").write_text("worked " + mode)
                (self.slots["a"] / "calls").unlink(missing_ok=True)
                with pooler.Transaction(self.pool) as db:
                    for table in ("limits", "usage", "cursor"):
                        db.execute(f"DELETE FROM {table}")
                result = caller.call(self.pool, request("memory_0"), work=self.work)
                self.assertEqual((result["state"], result["code"], result["remote_completion"]),
                                 ("failed", "provider_error", "unknown"))
                self.assertEqual((len(self.calls("a")), len(self.calls("b"))), (1, 0))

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


if __name__ == "__main__":
    unittest.main()
