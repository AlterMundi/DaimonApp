#!/usr/bin/env python3
"""Seat proxy against a fake provider: no network, no real credential."""
import http.client
import http.server
import importlib.util
import json
import os
from pathlib import Path
import socket
import tempfile
import sys
import threading
import time
import unittest
from unittest.mock import patch

console_spec = importlib.util.spec_from_file_location("console_worker", Path(__file__).with_name("console-worker.py"))
console = importlib.util.module_from_spec(console_spec)
console_spec.loader.exec_module(console)
spec = importlib.util.spec_from_file_location("seat_proxy", Path(__file__).with_name("seat-proxy.py"))
proxy = importlib.util.module_from_spec(spec)
spec.loader.exec_module(proxy)
pooler = proxy.pooler


class Provider(http.server.BaseHTTPRequestHandler):
    """Refuses token-a with 429 once per request while 'limited'; answers token-b with usage headers."""
    protocol_version = "HTTP/1.1"
    seen = []
    limited = set()
    unauthorized = set()
    transient = set()
    resets = 3600  # how far the reset of a limited token is
    # Five-hour utilization the provider reports per token (default: unreported).
    five_hour = {}

    def log_message(self, *args):
        pass

    def do_POST(self):
        body = self.rfile.read(int(self.headers.get("content-length") or 0))
        token = self.headers.get("authorization", "")
        Provider.seen.append({"auth": token, "session": self.headers.get("x-claude-code-session-id"),
                              "body": body, "path": self.path,
                              "headers": {k.lower() for k in self.headers}})
        if token in Provider.transient:
            Provider.transient.discard(token)
            payload = b'{"type":"error","error":{"type":"overloaded_error"}}'
            self.send_response(429)
            self.send_header("retry-after", "2")
        elif token in Provider.unauthorized:
            payload = b'{"type":"error","error":{"type":"authentication_error"}}'
            self.send_response(401)
        elif token in Provider.limited:
            payload = b'{"type":"error","error":{"type":"rate_limit_error"}}'
            self.send_response(429)
            self.send_header("anthropic-ratelimit-unified-reset", str(int(time.time()) + Provider.resets))
            self.send_header("anthropic-ratelimit-unified-5h-status", "rejected")
            self.send_header("anthropic-ratelimit-unified-5h-reset", str(int(time.time()) + Provider.resets))
        else:
            payload = (b'{"type":"message","content":[{"type":"text","text":"ok"}],'
                       b'"usage":{"input_tokens":100,"output_tokens":5}}')
            self.send_response(200)
            self.send_header("anthropic-ratelimit-unified-7d-status", "allowed")
            self.send_header("anthropic-ratelimit-unified-7d-utilization", "0.25")
            self.send_header("anthropic-ratelimit-unified-7d-reset", str(int(time.time()) + 86400))
            if token in Provider.five_hour:
                self.send_header("anthropic-ratelimit-unified-5h-status", "allowed")
                self.send_header("anthropic-ratelimit-unified-5h-utilization", str(Provider.five_hour[token]))
                self.send_header("anthropic-ratelimit-unified-5h-reset", str(int(time.time()) + 3600))
        self.send_header("Content-Length", str(len(payload)))
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(payload)


class UnixHTTPConnection(http.client.HTTPConnection):
    def __init__(self, path):
        super().__init__("localhost", timeout=10)
        self.unix_path = path

    def connect(self):
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.connect(self.unix_path)


class SeatProxyTest(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        root = self.root = Path(self.temp.name)
        os.chmod(root, 0o700)
        Provider.seen.clear()
        Provider.limited.clear()
        Provider.unauthorized.clear()
        Provider.transient.clear()
        Provider.five_hour.clear()
        self.provider = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Provider)
        threading.Thread(target=self.provider.serve_forever, daemon=True).start()
        accounts = []
        for slot in ("slot-a", "slot-b"):
            config = root / slot / "config"
            config.mkdir(parents=True, mode=0o700)
            os.chmod(root / slot, 0o700)
            self.credential(config, "Bearer-unused", 3600)
            accounts.append({"slot": slot, "email": f"{slot}@example.test", "configurationDirectory": str(config)})
        state = root / "state"
        state.mkdir(mode=0o700)
        self.pool = root / "pool.json"
        self.pool.write_text(json.dumps({"binary": "/bin/false", "stateDirectory": str(state),
                                         "failover": True, "accounts": accounts}))
        os.chmod(self.pool, 0o600)
        for slot, token in (("slot-a", "token-a"), ("slot-b", "token-b")):
            self.credential(root / slot / "config", token, 3600)
        self.socket = root / "bodies" / "body-a.sock"
        self.config = root / "proxy.json"
        self.other = root / "bodies" / "body-b.sock"
        self.config.write_text(json.dumps({
            "pool": str(self.pool), "state": str(root / "proxy-state"), "perSlot": 4,
            "upstream": {"host": "127.0.0.1", "port": self.provider.server_address[1], "tls": False},
            "bodies": {"body-a": {"socket": str(self.socket), "dailyRequests": 5, "humanSignal": "heuristic"},
                       "body-b": {"socket": str(self.other), "dailyRequests": 5}}}))
        os.chmod(self.config, 0o600)
        self.servers = []
        ready = threading.Event()
        threading.Thread(target=proxy.serve, args=(str(self.config),),
                         kwargs={"ready": lambda s: (self.servers.extend(s), ready.set())}, daemon=True).start()
        self.assertTrue(ready.wait(5))

    def tearDown(self):
        for server in self.servers:
            server.shutdown()
            server.server_close()
        self.provider.shutdown()
        self.provider.server_close()
        self.temp.cleanup()

    def credential(self, config, token, seconds):
        path = config / ".credentials.json"
        path.write_text(json.dumps({"claudeAiOauth": {"accessToken": token,
                                                       "expiresAt": int((time.time() + seconds) * 1000)}}))
        os.chmod(path, 0o600)

    def send(self, session="11111111-2222-3333-4444-555555555555", socket_path=None, body=b'{"model":"x"}', **more):
        connection = UnixHTTPConnection(str(socket_path or self.socket))
        connection.request("POST", "/v1/messages?beta=true", body=body,
                           headers={"Authorization": "Bearer placeholder-not-a-secret",
                                    "x-claude-code-session-id": session, "Content-Type": "application/json",
                                    **{k.replace("_", "-"): v for k, v in more.items()}})
        response = connection.getresponse()
        result = response.status, response.read()
        connection.close()
        return result

    def usage(self, slot):
        pool = pooler.load_pool(str(self.pool))
        with pooler.Transaction(pool) as db:
            email = f"{slot}@example.test"
            return db.execute("SELECT window, utilization, status FROM usage WHERE email=?", (email,)).fetchall()

    def test_bearer_is_swapped_and_session_stays_on_its_slot(self):
        first = self.send()
        second = self.send()
        self.assertEqual(first[0], 200)
        self.assertEqual(second[1], first[1])
        auths = [s["auth"] for s in Provider.seen]
        self.assertEqual(len(set(auths)), 1)
        self.assertNotIn("placeholder", auths[0])
        self.assertEqual(Provider.seen[0]["path"], "/v1/messages?beta=true")
        self.assertEqual(Provider.seen[0]["body"], b'{"model":"x"}')

    def test_refused_slot_fails_over_and_usage_is_recorded_centrally(self):
        status, _ = self.send()
        pinned = Provider.seen[-1]["auth"]
        Provider.limited.add(pinned)
        status, _ = self.send()
        self.assertEqual(status, 200)
        self.assertEqual(Provider.seen[-2]["auth"], pinned)
        self.assertNotEqual(Provider.seen[-1]["auth"], pinned)
        limited_slot = "slot-a" if pinned == "Bearer token-a" else "slot-b"
        other = "slot-b" if limited_slot == "slot-a" else "slot-a"
        self.assertIn(("five_hour", None, "rejected"), self.usage(limited_slot))
        self.assertIn(("seven_day", 0.25, "allowed"), self.usage(other))
        self.send()
        self.assertEqual(Provider.seen[-1]["auth"], Provider.seen[-2]["auth"])

    def ask(self, method, path):
        connection = UnixHTTPConnection(str(self.socket))
        connection.request(method, path)
        response = connection.getresponse()
        response.read()
        connection.close()
        return response.status

    def test_a_caller_knows_before_it_sends_whether_it_is_never_moved(self):
        self.assertEqual(self.ask("GET", "/daimon/never-moved"), 204)
        # What a proxy that does not know a path says: it is told apart.
        self.assertEqual(self.ask("GET", "/daimon/never-heard-of"), 403)
        self.assertEqual(self.send(x_daimon_never_moved="yes")[0], 400)
        self.assertEqual(self.send("none", x_daimon_never_moved="1")[0], 400)
        self.assertEqual(Provider.seen, [])

    def test_a_request_never_to_be_moved_reaches_one_seat_alone(self):
        both = {"Bearer token-a", "Bearer token-b"}
        stay = {"x_daimon_never_moved": "1"}
        for number, (kind, first, again) in enumerate((
                (Provider.limited, (429, b"rate_limit_error"), (429, b"never_moved")),
                (Provider.transient, (429, b"overloaded_error"), (200, b"ok")),
                (Provider.unauthorized, (529, b"never_moved"), (529, b"never_moved")))):
            with self.subTest(number=number):
                with pooler.Transaction(pooler.load_pool(str(self.pool))) as db:
                    db.execute("DELETE FROM limits")
                    db.execute("DELETE FROM usage")
                session = f"11111111-2222-3333-4444-00000000000{number}"
                socket_path = self.other if number else self.socket
                kind.update(both)  # whichever it is, it refuses
                count = len(Provider.seen)
                status, said = self.send(session, socket_path, **stay)
                sent = [s["auth"] for s in Provider.seen[count:]]
                self.assertEqual((status, len(sent)), (first[0], 1))
                self.assertIn(first[1], said)
                kind.difference_update(both - set(sent))  # the other one serves
                count = len(Provider.seen)
                status, said = self.send(session, socket_path, **stay)  # Claude Code tries again by itself
                self.assertEqual(status, again[0])
                self.assertIn(again[1], said)
                self.assertLessEqual({s["auth"] for s in Provider.seen[count:]}, set(sent))
                kind.clear()
        pool = pooler.load_pool(str(self.pool))
        self.assertFalse([a for a in pooler.breaker_alerts(pool) if "1111-2222" in a["key"]])  # no alert of a session
        # Without the header the same refusal moves, and the header stays here.
        self.assertFalse([s for s in Provider.seen if "x-daimon-never-moved" in s["headers"]])

    def test_a_session_never_to_be_moved_begins_on_a_seat_that_can_serve(self):
        self.credential(self.root / "slot-a" / "config", "token-a", 10)
        self.assertEqual(self.send(x_daimon_never_moved="1")[0], 200)
        self.assertEqual([s["auth"] for s in Provider.seen], ["Bearer token-b"])
        self.credential(self.root / "slot-a" / "config", "token-a", 3600)
        self.credential(self.root / "slot-b" / "config", "token-b", 10)
        self.assertEqual(self.send(x_daimon_never_moved="1")[0], 529)
        self.assertEqual(len(Provider.seen), 1)
        self.assertEqual(self.send()[0], 200)  # one that does not ask goes elsewhere
        self.assertEqual(Provider.seen[-1]["auth"], "Bearer token-a")

    def breaker(self, **bounds):
        pool = json.loads(self.pool.read_text())
        pool["breaker"] = bounds
        self.pool.write_text(json.dumps(pool))

    @staticmethod
    def turn(count, text, tool=False):
        messages = [{"role": "user" if i % 2 == 0 else "assistant", "content": f"m{i}"} for i in range(count - 1)]
        last = ([{"type": "tool_result", "tool_use_id": "t", "content": text}] if tool
                else [{"type": "text", "text": "<system-reminder>r</system-reminder>"}, {"type": "text", "text": text}])
        return json.dumps({"model": "x", "messages": messages + [{"role": "user", "content": last}]}).encode()

    def test_requests_are_classified_without_keeping_content(self):
        human = proxy.classify_request({}, self.turn(3, "please fix it"))
        self.assertEqual(human[0], "human")
        self.assertEqual(proxy.classify_request({}, self.turn(3, "please fix it"))[1], human[1])
        self.assertNotEqual(proxy.classify_request({}, self.turn(5, "please fix it"))[1], human[1])
        self.assertEqual(proxy.classify_request({}, self.turn(5, "Stop hook feedback:\ngo on"))[0], "continuation")
        self.assertEqual(proxy.classify_request({}, self.turn(5, "boom", tool=True))[0], "tool")
        self.assertEqual(proxy.classify_request({"X-Claude-Code-Agent-Id": "a1"}, self.turn(1, "subtask"))[0], "tool")
        self.assertEqual(proxy.classify_request({"x-claude-code-auxiliary-type": "generate_session_title"},
                                                self.turn(1, "title"))[0], "auxiliary")
        self.assertEqual(proxy.classify_request({}, b'{"model":"x"}')[0], "unknown")
        self.assertEqual(human[3][0], pooler.turn_digest("please fix it"))
        # Claude Code's own system message after the typed prompt is not the last word.
        told = json.loads(self.turn(3, "please fix it"))
        told["messages"].append({"role": "system", "content": [{"type": "text", "text": "# Environment"}]})
        self.assertEqual(proxy.classify_request({}, json.dumps(told).encode()), human)
        told = json.loads(self.turn(3, "boom", tool=True))
        told["messages"].append({"role": "system", "content": "# Environment"})
        self.assertEqual(proxy.classify_request({}, json.dumps(told).encode())[0], "tool")
        self.assertEqual(proxy.classify_request({}, b'{"messages":[{"role":"system","content":"x"}]}')[0], "unknown")
        errors = {"model": "x", "messages": [{"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": str(i), "is_error": True, "content": "same failure"}]}
            for i in range(3)]}
        context = proxy.classify_request({}, json.dumps(errors).encode())[2]
        self.assertEqual((context["toolErrors"], context["repeatedToolError"]), (3, 3))
        self.assertNotIn("same failure", json.dumps(context))
        meter = proxy.UsageMeter("text/event-stream")
        for part in (b'event: message_start\ndata: {"type":"message_start","message":{"usage":{"input_tokens":10,',
                     b'"cache_read_input_tokens":1000,"output_tokens":1}}}\n\nevent: content_block_delta\n',
                     b'data: {"type":"content_block_delta","delta":{"text":"usage"}}\n\n',
                     b'data: {"type":"message_delta","usage":{"output_tokens":40}}\n\n'):
            meter.feed(part)
        self.assertEqual(meter.tokens(), 10 + 100 + 40)

    def declare(self, session, text, origin, socket_path=None):
        connection = UnixHTTPConnection(str(socket_path or self.socket))
        connection.request("POST", "/daimon/turn-origin", body=json.dumps({
            "session": session, "textSha256": pooler.turn_digest(text), "origin": origin}).encode(),
            headers={"Content-Type": "application/json"})
        response = connection.getresponse()
        response.read()
        connection.close()
        return response.status

    def test_the_console_worker_declares_gateway_turn_origins_over_the_body_channel(self):
        profile = {"seatProxy": {"socket": str(self.other), "subscriptionType": "team"}}
        native = "55555555-2222-3333-4444-555555555555"
        self.assertTrue(console.declare_turn_origin(profile, native, "[Gateway original x]\npeer text", False))
        self.assertTrue(console.declare_turn_origin(profile, native, "human text", True))
        pool = pooler.load_pool(str(self.pool))
        key = "body-b:" + native
        self.assertEqual(pooler.declared_origin(pool, key=key, digest=pooler.turn_digest(
            "[Gateway original x]\npeer text")), "automatic")
        self.assertEqual(pooler.declared_origin(pool, key=key, digest=pooler.turn_digest("human text")), "human")
        # Not seat-proxied, or no proxy listening: nothing is declared and nothing fails.
        self.assertFalse(console.declare_turn_origin({}, native, "x", True))
        self.assertFalse(console.declare_turn_origin(
            {"seatProxy": {"socket": str(self.root / "absent.sock"), "subscriptionType": "team"}}, native, "x", True))
        self.assertEqual(Provider.seen, [])

    def verdict(self, session, verdict, decision=None, socket_path=None):
        connection = UnixHTTPConnection(str(socket_path or self.socket))
        connection.request("POST", "/daimon/loop-verdict", body=json.dumps(
            {"session": session, "verdict": verdict, **({"decision": decision} if decision else {})}).encode(),
            headers={"Content-Type": "application/json"})
        response = connection.getresponse()
        response.read()
        connection.close()
        return response.status

    def test_a_valid_loop_moves_and_only_a_session_judged_stuck_keeps_its_seat(self):
        session = "22222222-2222-3333-4444-555555555555"
        # body-a uses the text heuristic explicitly ("humanSignal": "heuristic").
        self.assertEqual(self.send(session, body=self.turn(1, "please work on it"))[0], 200)
        pinned = Provider.seen[-1]["auth"]
        for count in (3, 5):
            self.assertEqual(self.send(session, body=self.turn(count, "Stop hook feedback:\ngo on"))[0], 200)
        self.assertEqual(Provider.seen[-1]["auth"], pinned)  # the current seat keeps serving it
        # The body's loop guard judged the loop stuck: it keeps its seat and is never moved.
        self.assertEqual(self.verdict(session, "stuck", "goal_repeating"), 204)
        Provider.limited.add(pinned)
        seen = len(Provider.seen)
        status, body = self.send(session, body=self.turn(7, "result", tool=True))
        self.assertEqual(status, 429)
        self.assertIn(b"claude_pool_failover_refused", body)
        self.assertIn(b"stuck or repeating", body)
        # The refused seat answered once; the session never reached another seat.
        self.assertEqual([s["auth"] for s in Provider.seen[seen:]], [pinned])
        # The loop guard saw progress: a valid loop moves to the next seat, no human needed.
        self.assertEqual(self.verdict(session, "valid", "decider_progress"), 204)
        status, _ = self.send(session, body=self.turn(9, "result", tool=True))
        self.assertEqual(status, 200)
        self.assertNotEqual(Provider.seen[-1]["auth"], pinned)
        # Verdicts are closed: anything else is refused and never forwarded.
        served = len(Provider.seen)
        for args in ((session, "loop"), ("not a session!", "stuck"), (session, "stuck", "Free text")):
            self.assertEqual(self.verdict(*args), 400)
        self.assertEqual(len(Provider.seen), served)

    def test_an_automatic_session_keeps_its_seat_when_the_owner_turns_loop_awareness_off(self):
        self.breaker(continuations=2, loopAware=False)
        session = "22222222-2222-3333-4444-555555555556"
        self.assertEqual(self.send(session, body=self.turn(1, "please work on it"))[0], 200)
        pinned = Provider.seen[-1]["auth"]
        for count in (3, 5):
            self.assertEqual(self.send(session, body=self.turn(count, "Stop hook feedback:\ngo on"))[0], 200)
        Provider.limited.add(pinned)
        status, body = self.send(session, body=self.turn(7, "result", tool=True))
        self.assertEqual(status, 429)
        self.assertIn(b"claude_pool_failover_refused", body)
        status, _ = self.send(session, body=self.turn(9, "what happened? continue please"))
        self.assertEqual(status, 200)
        self.assertNotEqual(Provider.seen[-1]["auth"], pinned)

    def test_the_loop_guard_tells_the_proxy_its_verdict_over_the_body_channel(self):
        spec = importlib.util.spec_from_file_location("human_waiting_hook", Path(__file__).with_name("human-waiting-hook.py"))
        hook = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(hook)
        native = "66666666-2222-3333-4444-555555555555"
        route = {"ANTHROPIC_UNIX_SOCKET": str(self.other), "ANTHROPIC_BASE_URL": "http://localhost"}
        key = "body-b:" + native
        pool = pooler.load_pool(str(self.pool))
        self.assertEqual(hook.pool_loop_verdict(str(self.root), native, "tool_loop_stop", route), "stuck")
        with pooler.closing(pooler.database(pool)) as db:
            self.assertEqual(pooler.loop_state(db, key), "stuck")
        self.assertEqual(hook.pool_loop_verdict(str(self.root), native, "decider_progress", route), "valid")
        with pooler.closing(pooler.database(pool)) as db:
            self.assertEqual(pooler.loop_state(db, key), "valid")
        # Not a loop judgment, no session, or no proxy listening: nothing is sent and nothing fails.
        self.assertIsNone(hook.pool_loop_verdict(str(self.root), native, "goal_yield", route))
        self.assertIsNone(hook.pool_loop_verdict(str(self.root), None, "goal_loop", route))
        self.assertIsNone(hook.pool_loop_verdict(str(self.root), native, "goal_loop", {
            "ANTHROPIC_UNIX_SOCKET": str(self.root / "absent.sock"), "ANTHROPIC_BASE_URL": "http://localhost"}))
        self.assertEqual(Provider.seen, [])


    def test_a_running_turn_and_its_subagents_float_to_another_seat_between_requests(self):
        session = "33333333-2222-3333-4444-555555555555"
        def send(body, agent=None):
            connection = UnixHTTPConnection(str(self.socket))
            headers = {"Authorization": "Bearer placeholder-not-a-secret", "x-claude-code-session-id": session,
                       "Content-Type": "application/json"}
            if agent:
                headers["x-claude-code-agent-id"] = agent
            connection.request("POST", "/v1/messages", body=body, headers=headers)
            response = connection.getresponse()
            result = response.status, response.read()
            connection.close()
            return result
        # A human turn starts on one seat; the main loop and two subagents work on it.
        self.assertEqual(send(self.turn(1, "please build it"))[0], 200)
        pinned = Provider.seen[-1]["auth"]
        other = "Bearer token-b" if pinned == "Bearer token-a" else "Bearer token-a"
        Provider.five_hour.update({pinned: 0.5, other: 0.1})
        self.assertEqual(send(self.turn(3, "tool output", tool=True), "agent-1")[0], 200)
        # Mid-turn, the seat falls to 15% headroom (below the 20% floor): the
        # next request of the same turn goes to the other seat. Nothing restarts,
        # each request is answered once, and the subagents follow the session.
        # (body-a's daily cap is five requests.)
        Provider.five_hour[pinned] = 0.85
        self.assertEqual(send(self.turn(5, "tool output", tool=True), "agent-2")[0], 200)  # reports 85%
        self.assertEqual({s["auth"] for s in Provider.seen}, {pinned})
        served = len(Provider.seen)
        for agent in (None, "agent-1"):
            self.assertEqual(send(self.turn(7, "tool output", tool=True), agent)[0], 200)
        self.assertEqual([s["auth"] for s in Provider.seen[served:]], [other] * 2)
        self.assertEqual({s["session"] for s in Provider.seen}, {session})
        journal = pooler.report(pooler.load_pool(str(self.pool)))["recentJournal"]
        moves = [e for e in journal if e["kind"] == "floor"]
        self.assertEqual(len(moves), 1)
        self.assertEqual((moves[0]["key"], moves[0]["agents"], moves[0]["originHeadroom"]),
                         ("body-a:" + session, 2, 15.0))

    def test_a_pool_host_console_moves_onto_the_proxy_once_and_only_when_idle(self):
        native = "44444444-2222-3333-4444-555555555555"
        workspace = str(self.root / "workspace")
        slot = self.root / "slot-a" / "config"
        body = self.root / "body" / "config"
        body.mkdir(parents=True, mode=0o700)
        os.chmod(body.parent, 0o700)
        old = Path(console.cmw.workspace_transcript(str(slot), workspace, native))
        old.parent.mkdir(parents=True, mode=0o700)
        old.write_bytes(b'{"turn":1}\n')
        os.chmod(old, 0o600)
        state = self.root / "console-state"
        state.mkdir(mode=0o700)
        (state / "transcript-path").write_text(str(old))
        (state / "forwarder-cursor").write_text(json.dumps({"path": str(old), "offset": 11}))

        class FakeConsole:
            def __init__(self, alive, working):
                self.state, self.alive, self.busy, self.stopped = state, alive, working, False
            name = "fixture-console-unit"
            def server_alive(self):
                return self.alive
            def server_pid(self):
                return 4242 if self.alive else None
            def running_session(self):
                return native if self.alive else None
            def screen(self):
                return "working" if self.busy else "> "
            def working(self):
                return self.busy
            def stop(self):
                self.stopped, self.alive = True, False

        profile = {"seatProxy": {"socket": str(self.socket), "subscriptionType": "team"},
                   "configurationDirectory": str(body), "workspace": workspace}
        # Busy (a turn or subagents running): this turn keeps the former route; nothing stops.
        busy = FakeConsole(alive=True, working=True)
        route = dict(profile)
        self.assertIsNone(console.adopt_proxy_route(busy, route, native))
        self.assertEqual((busy.stopped, route["configurationDirectory"]), (False, str(slot)))
        self.assertFalse(Path(console.cmw.workspace_transcript(str(body), workspace, native)).exists())
        # Idle: stopped once, history adopted, the forwarder continues at its offset in the copy.
        # systemd and the process table show it ended (the worker's observed_stop).
        console.unit_ended = lambda name: True
        console.native_processes = lambda session: False
        old.write_bytes(b'{"turn":1}\n{"turn":2}\n')
        idle = FakeConsole(alive=False, working=False)
        route = dict(profile)
        self.assertIsNone(console.adopt_proxy_route(idle, route, native))
        adopted = Path(console.cmw.workspace_transcript(str(body), workspace, native))
        self.assertEqual(adopted.read_bytes(), old.read_bytes())
        self.assertEqual(route["configurationDirectory"], str(body))
        self.assertEqual(json.loads((state / "forwarder-cursor").read_text()), {"path": str(adopted), "offset": 11})
        self.assertEqual((state / "transcript-path").read_text(), str(adopted))
        # Adopted: later turns find nothing to move.
        self.assertIsNone(console.proxy_route_origin(idle, profile, native))
        # A diverged body copy is never overwritten; the input stays not submitted.
        (state / "transcript-path").write_text(str(old))
        adopted.write_bytes(b'{"turn":"other"}\n{"turn":2}\n{"turn":3}\n')
        self.assertEqual(console.adopt_proxy_route(idle, dict(profile), native),
                         "claude_continuation_history_unverified")
        # Its history is in neither place (a removed copy): held, never begun again as an empty session.
        old.unlink()
        self.assertIsNone(console.adopt_proxy_route(idle, dict(profile), native))
        adopted.unlink()
        self.assertEqual(console.adopt_proxy_route(idle, dict(profile), native),
                         "claude_continuation_history_unverified")

    def test_only_a_declared_human_turn_counts_as_human_for_a_declaring_body(self):
        self.breaker(turns=2, loopAware=False)  # the counters decide here
        session = "44444444-2222-3333-4444-555555555555"
        other = dict(socket_path=self.other)
        # body-b declares turns (the default): undeclared typed text, such as a peer
        # message Gateway typed in, is automatic.
        self.assertEqual(self.declare(session, "a peer says hi", "automatic", self.other), 204)
        self.assertEqual(self.send(session, body=self.turn(1, "a peer says hi"), **other)[0], 200)
        pinned = Provider.seen[-1]["auth"]
        self.assertEqual(self.send(session, body=self.turn(3, "looks typed, never declared"), **other)[0], 200)
        Provider.limited.add(pinned)
        self.assertEqual(self.send(session, body=self.turn(5, "r", tool=True), **other)[0], 429)
        self.assertEqual(self.declare(session, "<system-reminder>x</system-reminder>please continue", "human",
                                      self.other), 204)
        self.assertEqual(self.send(session, body=self.turn(7, "please continue"), **other)[0], 200)
        self.assertNotEqual(Provider.seen[-1]["auth"], pinned)
        self.assertEqual(self.declare(session, "x", "peer", self.other), 400)

    def human_at(self, key):
        db = pooler.database(pooler.load_pool(str(self.pool)))
        try:
            found = db.execute("SELECT human_at, reset_at FROM breaker WHERE key=?", (key,)).fetchone()
        finally:
            db.close()
        return tuple(found) if found else (None, None)

    def test_a_declared_human_turn_counts_with_claude_codes_own_text_next_to_it(self):
        # Claude Code 2.1.325 adds a plain "The date has changed..." block (no
        # system-reminder) after the first prompt of a new day, merged into the
        # prompt's message or as its own message. The typed prompt is still the
        # declared human message, so the pool records it as the last human message.
        session = "66666666-2222-3333-4444-555555555555"
        key = "body-b:" + session
        other = dict(socket_path=self.other)
        notice = "The date has changed. Today's date is now 2026-12-19. No need to announce the new date."
        prompt = "[Gateway original x]\n[paired-human text]\nFrom: Telegram\nsolo tengo el audio"
        history = [{"role": "user" if i % 2 == 0 else "assistant", "content": f"m{i}"} for i in range(2)]
        self.assertEqual(self.declare(session, prompt, "human", self.other), 204)
        merged = history + [{"role": "user", "content": [{"type": "text", "text": prompt},
                                                          {"type": "text", "text": notice}]}]
        self.assertEqual(self.send(session, body=json.dumps({"model": "x", "messages": merged}).encode(),
                                   **other)[0], 200)
        first = self.human_at(key)[0]
        self.assertIsNotNone(first)
        # Separate messages: the notice is the last message, the prompt starts the turn.
        later = "[Gateway original y]\n[paired-human text]\nFrom: Telegram\notra cosa"
        self.assertEqual(self.declare(session, later, "human", self.other), 204)
        with patch("time.time", return_value=time.time() + 120):
            separate = merged + [{"role": "assistant", "content": "ok"}, {"role": "user", "content": later},
                                 {"role": "user", "content": [{"type": "text", "text": notice}]}]
            self.assertEqual(self.send(session, body=json.dumps({"model": "x", "messages": separate}).encode(),
                                       **other)[0], 200)
        self.assertGreater(self.human_at(key)[0], first)
        # Undeclared text with the same notice stays automatic: the human time does not move.
        before = self.human_at(key)
        stray = separate + [{"role": "assistant", "content": "ok"}, {"role": "user", "content": [
            {"type": "text", "text": "a peer typed this"}, {"type": "text", "text": notice}]}]
        with patch("time.time", return_value=time.time() + 240):
            self.assertEqual(self.send(session, body=json.dumps({"model": "x", "messages": stray}).encode(),
                                       **other)[0], 200)
        self.assertEqual(self.human_at(key), before)
        # A tool result ends the turn's start: an earlier declared prompt is not this turn's.
        digests = proxy.classify_request({}, json.dumps({"model": "x", "messages": [
            {"role": "user", "content": prompt},
            {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t", "content": "r"}]},
            {"role": "user", "content": notice}]}).encode())[3]
        self.assertNotIn(pooler.turn_digest(prompt), digests)

    def test_sustained_velocity_holds_the_session_and_volume_never_does(self):
        self.breaker(perMinute=2, tokens=1)
        session = "33333333-2222-3333-4444-555555555555"
        other = dict(socket_path=self.other)
        for index in range(2):
            self.assertEqual(self.send(session, body=self.turn(1 + 2 * index, "x", tool=True), **other)[0], 200)
        seen = len(Provider.seen)
        status, body = self.send(session, body=self.turn(5, "y", tool=True), **other)
        self.assertEqual((status, len(Provider.seen)), (403, seen))
        self.assertIn(b"velocity", body)
        pool = pooler.load_pool(str(self.pool))
        self.assertEqual(pooler.release(pool, "body-b:" + session)["released"], True)
        self.breaker(perMinute=100, tokens=1)
        self.assertEqual(self.send(session, body=self.turn(7, "z", tool=True), **other)[0], 200)
        tiers = [r["tier"] for r in pooler.breaker_alerts(pool)]
        self.assertIn("volume", tiers)

    def test_expiring_slot_token_is_skipped(self):
        self.credential(self.root / "slot-a" / "config", "token-a", 60)
        for index in range(3):
            self.send(session=f"session-{index}")
        self.assertEqual({s["auth"] for s in Provider.seen}, {"Bearer token-b"})

    def test_only_inference_endpoints_cross_the_proxy(self):
        for method, path in (("GET", "/v1/files"), ("GET", "/v1/sessions"), ("POST", "/v1/files"),
                             ("GET", "/api/oauth/profile"), ("GET", "/v1/messages")):
            connection = UnixHTTPConnection(str(self.socket))
            connection.request(method, path, headers={"Authorization": "Bearer placeholder"})
            response = connection.getresponse()
            self.assertEqual(response.status, 403, path)
            response.read()
            connection.close()
        self.assertEqual(Provider.seen, [])

    def test_framing_is_enforced_before_anything_is_forwarded(self):
        for headers, status in (({"Transfer-Encoding": "chunked"}, 411), ({"Content-Length": "-1"}, 400),
                                ({"Content-Length": "abc"}, 400)):
            sock = socket.socket(socket.AF_UNIX)
            sock.connect(str(self.socket))
            lines = "".join(f"{k}: {v}\r\n" for k, v in headers.items())
            sock.sendall(f"POST /v1/messages HTTP/1.1\r\nHost: x\r\n{lines}\r\n".encode())
            reply = sock.recv(4096)
            sock.close()
            self.assertIn(f" {status} ".encode(), reply.split(b"\r\n")[0] + b" ")
        self.assertEqual(Provider.seen, [])

    def test_upstream_failure_answers_overloaded_and_torn_credential_is_skipped(self):
        (self.root / "slot-a" / "config" / ".credentials.json").write_text("{torn")
        os.chmod(self.root / "slot-a" / "config" / ".credentials.json", 0o600)
        self.send(session="torn")
        self.assertEqual({s["auth"] for s in Provider.seen}, {"Bearer token-b"})
        self.provider.shutdown()
        self.provider.server_close()
        status, body = self.send(session="down")
        self.assertEqual(status, 529)
        self.assertIn(b"overloaded_error", body)
        self.provider = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Provider)
        threading.Thread(target=self.provider.serve_forever, daemon=True).start()

    def test_a_token_being_refreshed_detours_one_request_and_keeps_the_pin(self):
        self.send()
        pinned = Provider.seen[-1]["auth"]
        slot = "slot-a" if pinned == "Bearer token-a" else "slot-b"
        token = pinned.split()[1]
        self.credential(self.root / slot / "config", token, 60)
        self.send()
        self.assertNotEqual(Provider.seen[-1]["auth"], pinned)
        self.credential(self.root / slot / "config", token, 3600)
        self.send()
        self.assertEqual(Provider.seen[-1]["auth"], pinned)
        self.assertEqual(self.usage(slot), [("seven_day", 0.25, "allowed")])

    def test_a_transient_429_is_not_recorded_as_a_limit(self):
        self.send()
        pinned = Provider.seen[-1]["auth"]
        slot = "slot-a" if pinned == "Bearer token-a" else "slot-b"
        Provider.transient.add(pinned)
        self.assertEqual(self.send()[0], 200)
        self.assertNotIn("rejected", [row[2] for row in self.usage(slot)])
        self.send()
        self.assertEqual(Provider.seen[-1]["auth"], pinned)

    def test_a_seat_passed_over_for_the_moment_beside_a_quota_refusal_is_asked_again(self):
        """429 makes the body wait for a reset; the other seat may serve within a second."""
        self.send()
        pinned = Provider.seen[-1]["auth"]
        other = ({"Bearer token-a", "Bearer token-b"} - {pinned}).pop()
        slot = "slot-a" if other == "Bearer token-a" else "slot-b"
        config = self.root / slot / "config"
        for reason in ("overload", "refresh"):
            with self.subTest(reason=reason):
                with pooler.Transaction(pooler.load_pool(str(self.pool))) as db:
                    for table in ("limits", "usage"):
                        db.execute(f"DELETE FROM {table}")
                    db.execute("UPDATE leases SET email=?", (("slot-b" if slot == "slot-a" else "slot-a") + "@example.test",))
                Provider.limited.clear()
                Provider.limited.add(pinned)
                if reason == "overload":
                    Provider.transient.add(other)
                else:
                    self.credential(config, other.removeprefix("Bearer "), 5)
                socket_path = self.other if reason == "refresh" else self.socket  # five requests a day each
                status, body = self.send(socket_path=socket_path)
                self.assertEqual((status, json.loads(body)["error"]["type"]), (529, "overloaded_error"))
                self.credential(config, other.removeprefix("Bearer "), 3600)
                self.assertEqual(self.send(socket_path=socket_path)[0], 200)
                self.assertEqual(Provider.seen[-1]["auth"], other)

    def test_provider_401_is_never_passed_through_and_marks_the_slot(self):
        Provider.limited.add("Bearer token-a")
        Provider.unauthorized = {"Bearer token-a"}
        try:
            first = self.send(session="first")
            self.assertEqual(first[0], 200)
            Provider.seen.clear()
            self.send(session="second")
            self.assertEqual([s["auth"] for s in Provider.seen], ["Bearer token-b"])
            self.assertNotIn("rejected", [row[2] for row in self.usage("slot-a")])
        finally:
            Provider.unauthorized = set()

    def test_daily_cap_refuses_before_the_provider(self):
        for _ in range(5):
            self.assertEqual(self.send()[0], 200)
        status, body = self.send()
        self.assertEqual(status, 429)
        self.assertIn(b"daily_request_cap", body)
        self.assertIn(b"not a limit of the Claude plan", body)
        # No window of the plan, or Claude Code says that the plan ran out; the reset, and no asking again.
        said, left = self.refusal(final=True)
        self.assertEqual(set(said), {"status", "reset"})
        self.assertTrue(0 < left <= 86400 and int(said["reset"]) % 86400 == 0, said)
        self.assertEqual(len(Provider.seen), 5)

    def test_all_slots_refused_returns_pool_unavailable(self):
        Provider.limited.update({"Bearer token-a", "Bearer token-b"})
        status, _ = self.send()
        self.assertEqual(status, 429)
        status, body = self.send()
        self.assertEqual(status, 429)
        self.assertIn(b"claude_subscription_pool_unavailable", body)
        self.assertEqual(len(Provider.seen), 2)

    def refusal(self, status=429, final=False):
        """What a refusal says of the plan, and how far its reset is. `final`: not to be asked again."""
        connection = UnixHTTPConnection(str(self.socket))
        connection.request("POST", "/v1/messages", body=b'{"model":"x"}', headers={
            "Authorization": "Bearer placeholder-not-a-secret", "Content-Type": "application/json",
            "x-claude-code-session-id": "11111111-2222-3333-4444-555555555555"})
        response = connection.getresponse()
        response.read()
        connection.close()
        self.assertEqual(response.status, status)
        self.assertEqual(response.getheader("x-should-retry"), "false" if final else None)
        of_plan = {k.lower().removeprefix("anthropic-ratelimit-unified-"): v for k, v in response.getheaders()
                   if k.lower().startswith("anthropic-ratelimit-unified-")}
        return of_plan, int(of_plan.get("reset", 0)) - time.time()

    def test_no_quota_is_said_as_the_plans_with_its_window(self):
        # Claude Code ends a turn by a 429 only where it names the window; else it retries for minutes.
        Provider.limited.update({"Bearer token-a", "Bearer token-b"})
        said, left = self.refusal()
        self.assertEqual((said["status"], said["representative-claim"]), ("rejected", "five_hour"))
        self.assertTrue(3500 < left <= 3600, left)
        pool = pooler.load_pool(str(self.pool))
        for account in pool["accounts"]:
            pooler.record_usage(pool, None, [{"window": "seven_day", "status": "rejected",
                                              "resetsAt": int(time.time()) + 3 * 86400}],
                                directory=account["configurationDirectory"])
        said, left = self.refusal()
        self.assertEqual((said["status"], said["representative-claim"]), ("rejected", "seven_day"))
        self.assertTrue(2 * 86400 < left <= 3 * 86400, left)

    def test_what_is_no_lack_of_quota_names_no_window(self):
        both = {"Bearer token-a", "Bearer token-b"}
        # One seat out, the other overloaded: Claude Code asks again, and is served.
        Provider.limited.add("Bearer token-a")
        Provider.transient.add("Bearer token-b")
        self.assertEqual(self.refusal(529)[0], {})
        self.assertEqual(self.send()[0], 200)
        self.assertEqual(Provider.seen[-1]["auth"], "Bearer token-b")
        # Every login refused: no reset is known, the first time and after it.
        with pooler.Transaction(pooler.load_pool(str(self.pool))) as db:
            db.execute("DELETE FROM limits")
        Provider.limited.clear()
        Provider.unauthorized.update(both)
        self.assertEqual(self.refusal(529)[0], {})
        self.assertEqual(self.refusal()[0], {"status": "rejected"})

    def test_the_reset_is_said_also_where_the_seat_of_the_session_lost_its_login(self):
        self.send()
        mine = Provider.seen[-1]["auth"]
        Provider.unauthorized.add(mine)
        Provider.limited.update({"Bearer token-a", "Bearer token-b"} - {mine})
        for _ in range(2):
            said, left = self.refusal()
            self.assertEqual(said["representative-claim"], "five_hour")
            self.assertTrue(3500 < left <= 3600, left)

    def test_configuration_is_closed(self):
        bad = json.loads(self.config.read_text())
        bad["bodies"]["x"] = {"vsock": {"cid": 1, "port": 5000}, "dailyRequests": 1}
        path = self.root / "bad.json"
        path.write_text(json.dumps(bad))
        os.chmod(path, 0o600)
        with self.assertRaises(ValueError):
            proxy.load_config(str(path))

    def test_bodies_sharing_a_seat_never_share_state(self):
        """Sharing the pool never crosses sessions between bodies."""
        secret = b'{"messages":[{"content":"BODY-A-PRIVATE-MARKER"}]}'
        session = "11111111-2222-3333-4444-555555555555"
        self.send(session=session, body=secret)
        self.send(session=session, socket_path=self.other, body=b'{"messages":[{"content":"BODY-B-MARKER"}]}')
        # (2) stateless: nothing the proxy or the broker stores holds request or response content.
        stored = b""
        for path in self.root.rglob("*"):
            if path.is_file() and "config" not in path.parts:
                try:
                    stored += path.read_bytes()
                except FileNotFoundError:
                    pass  # SQLite removed its journal between the listing and the read.
        self.assertNotIn(b"BODY-A-PRIVATE-MARKER", stored)
        self.assertNotIn(b"BODY-B-MARKER", stored)
        # (3) the same native session ID from two bodies is two leases, never one.
        pool = pooler.load_pool(str(self.pool))
        with pooler.Transaction(pool) as db:
            keys = sorted(row[0] for row in db.execute("SELECT key FROM leases"))
            # (5) usage rows carry slot, window and numbers only.
            columns = [row[1] for row in db.execute("PRAGMA table_info(usage)")]
        self.assertEqual(keys, ["body-a:" + session, "body-b:" + session])
        self.assertEqual(columns, ["email", "window", "utilization", "resets", "status", "observed"])
        # (1) a body's request reaches the provider only as itself: no other body's content rides along.
        self.assertEqual(Provider.seen[0]["body"], secret)
        self.assertNotIn(b"BODY-A", Provider.seen[1]["body"])
        # (4) the proxy has no session storage to move: the only thing that changes on failover is the lease.
        self.assertFalse(any("projects" in p.parts for p in (self.root / "proxy-state").rglob("*")))

    def test_console_profile_keeps_sessions_in_the_body_and_names_no_account(self):
        path = self.root / "console.json"
        profile = {"binary": "/bin/claude", "home": str(self.root), "workspace": str(self.root), "topicId": "7",
                   "model": "opus", "body": {"beingRef": "b"}, "configurationDirectory": str(self.root / "body"),
                   "seatProxy": {"socket": str(self.socket), "subscriptionType": "team"}}
        path.write_text(json.dumps(profile))
        os.chmod(path, 0o600)
        loaded, _ = console.load_profile(str(path))
        environment = console.seat_proxy_environment(loaded)
        self.assertEqual(environment["ANTHROPIC_UNIX_SOCKET"], str(self.socket))
        self.assertEqual(environment["CLAUDE_CODE_OAUTH_TOKEN"], console.SEAT_PROXY_PLACEHOLDER)
        for extra in ({"subscriptionEmail": "seat@example.test"}, {"accountPoolFile": str(self.pool)},
                      {"seatProxy": {"socket": "relative", "subscriptionType": "team"}}):
            path.write_text(json.dumps({**profile, **extra}))
            with self.assertRaises(ValueError):
                console.load_profile(str(path))

    def test_peer_uid_socket_serves_only_its_account(self):
        config = json.loads(self.config.read_text())
        remote = self.root / "remote" / "body.sock"
        config["bodies"] = {"remote-body": {"socket": str(remote), "peerUid": os.getuid() + 1, "dailyRequests": 5}}
        path = self.root / "remote.json"
        path.write_text(json.dumps(config))
        os.chmod(path, 0o600)
        servers, ready = [], threading.Event()
        threading.Thread(target=proxy.serve, args=(str(path),),
                         kwargs={"ready": lambda s: (servers.extend(s), ready.set())}, daemon=True).start()
        self.assertTrue(ready.wait(5))
        try:
            # This test runs as another uid than the body's account: refused before anything is read.
            with self.assertRaises((ConnectionError, http.client.RemoteDisconnected, OSError)):
                connection = UnixHTTPConnection(str(remote))
                connection.request("POST", "/v1/messages", body=b'{"model":"x"}',
                                   headers={"Authorization": "Bearer placeholder"})
                connection.getresponse()
            self.assertEqual(Provider.seen, [])
            self.assertEqual(oct(remote.parent.stat().st_mode & 0o777), "0o711")
            # The same body for this test's own uid is served.
            servers[0].peer_uid = os.getuid()
            self.assertEqual(self.send(socket_path=remote)[0], 200)
        finally:
            for server in servers:
                server.shutdown()
                server.server_close()
        config["bodies"] = {"a": {"socket": str(remote), "peerUid": os.getuid() + 1, "dailyRequests": 5},
                            "b": {"socket": str(remote) + "2", "peerUid": os.getuid() + 1, "dailyRequests": 5}}
        path.write_text(json.dumps(config))
        with self.assertRaises(ValueError):
            proxy.load_config(str(path))
        for bad in (os.getuid(), 0, "1000"):
            config["bodies"] = {"x": {"socket": str(remote), "peerUid": bad, "dailyRequests": 5}}
            path.write_text(json.dumps(config))
            with self.assertRaises(ValueError):
                proxy.load_config(str(path))

    def fake_claude(self, auth):
        path = self.root / "fake-claude"
        path.write_text("#!/bin/sh\nprintf '%s' '" + json.dumps(auth) + "'\n")
        path.chmod(0o755)
        return str(path)

    def test_restarted_resident_console_keeps_its_proxy_route(self):
        """A console started again after a workspace change keeps the seat proxy route (#2052)."""
        native = "11111111-2222-4333-8444-555555555555"

        class Recorder:
            def __init__(self, state):
                self.state, self.env = state, None

            def start(self, launch, workspace, env):
                self.env = env

            def ready(self, code_mode=False):
                pass

            def stop(self):
                pass

            def session_file(self):
                return self.state / "session"

        base = {"binary": "/bin/claude", "home": str(self.root), "workspace": str(self.root),
                "topicId": "7", "configurationDirectory": str(self.root / "body")}
        transcript = self.root / "transcript.jsonl"
        transcript.write_text("")
        proxied = {**base, "seatProxy": {"socket": str(self.socket), "subscriptionType": "team"}}
        for profile, routed in ((proxied, True), (base, False)):
            state = self.root / ("state-proxied" if routed else "state-plain")
            state.mkdir()
            recorder = Recorder(state)
            with patch.object(console, "pinned_slot", return_value=(str(self.root / "body"), "/bin/claude")), \
                    patch.object(console.cmw, "workspace_transcript", return_value=transcript), \
                    patch.object(console, "session_code_mode", return_value=False), \
                    patch.object(console, "trust_workspace"), \
                    patch.object(console, "launch_command", return_value=["claude"]), \
                    patch.object(console, "ensure_forwarder"):
                console.restart_resident(profile, recorder, native, {})
            self.assertEqual(recorder.env["HOME"], str(self.root))
            if routed:
                self.assertEqual({key: recorder.env.get(key) for key in console.seat_proxy_environment(proxied)},
                                 console.seat_proxy_environment(proxied))
                self.assertEqual(recorder.env["ANTHROPIC_UNIX_SOCKET"], str(self.socket))
            else:
                for key in ("ANTHROPIC_UNIX_SOCKET", "ANTHROPIC_BASE_URL", "CLAUDE_CODE_OAUTH_TOKEN",
                            "CLAUDE_CODE_SUBSCRIPTION_TYPE"):
                    self.assertNotIn(key, recorder.env)
            self.assertEqual((state / "session").read_text(), native)

    def test_console_verifies_a_seat_proxied_login_by_its_proxy_route(self):
        cmw = console.cmw
        oauth = {"loggedIn": True, "authMethod": "oauth_token", "apiProvider": "firstParty"}
        claude_ai = {"loggedIn": True, "authMethod": "claude.ai", "apiProvider": "firstParty",
                     "email": "seat@example.test"}
        profile = {"binary": self.fake_claude(oauth), "workspace": str(self.root), "home": str(self.root),
                   "seatProxy": {"socket": str(self.socket), "subscriptionType": "team"}}
        env = console.seat_proxy_environment(profile)
        self.assertTrue(cmw.account_verified(profile, env))
        for broken in ({**env, "ANTHROPIC_UNIX_SOCKET": "/elsewhere.sock"},
                       {k: v for k, v in env.items() if k != "ANTHROPIC_UNIX_SOCKET"},
                       {**env, "ANTHROPIC_BASE_URL": "https://api.anthropic.com"},
                       {**env, "CLAUDE_CODE_OAUTH_TOKEN": "some-real-token"}):
            self.assertFalse(cmw.account_verified(profile, broken))
        self.assertFalse(cmw.account_verified({**profile, "binary": self.fake_claude({**oauth, "apiKeySource": "x"})}, env))
        self.assertFalse(cmw.account_verified({**profile, "binary": self.fake_claude(claude_ai)}, env))
        # An ordinary profile never accepts a token login.
        ordinary = {"binary": self.fake_claude(oauth), "workspace": str(self.root), "subscriptionEmail": "seat@example.test"}
        self.assertFalse(cmw.account_verified(ordinary, env))
        self.assertTrue(cmw.account_verified({**ordinary, "binary": self.fake_claude(claude_ai)}, {}))

    def test_console_check_profile_passes_the_proxy_route(self):
        import subprocess
        oauth = {"loggedIn": True, "authMethod": "oauth_token", "apiProvider": "firstParty"}
        body = self.root / "body"
        body.mkdir(mode=0o700)
        profile = {"binary": self.fake_claude(oauth), "home": str(self.root), "workspace": str(self.root), "topicId": "7",
                   "model": "opus", "body": {"beingRef": "b"}, "configurationDirectory": str(body),
                   "seatProxy": {"socket": str(self.socket), "subscriptionType": "team"}}
        path = self.root / "console.json"
        worker = Path(console.__file__)
        for auth, expected in ((oauth, 0), ({**oauth, "authMethod": "claude.ai"}, 1)):
            profile["binary"] = self.fake_claude(auth)
            path.write_text(json.dumps(profile))
            os.chmod(path, 0o600)
            result = subprocess.run([sys.executable, "-B", str(worker), "--check-profile", str(path)],
                                    capture_output=True, text=True, timeout=30, env={"PATH": "/usr/bin:/bin"})
            self.assertEqual(result.returncode, expected, result.stderr)

if __name__ == "__main__":
    unittest.main()
