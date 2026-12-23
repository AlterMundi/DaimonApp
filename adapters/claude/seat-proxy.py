#!/usr/bin/env python3
"""Seat proxy: one Claude account pool for bodies outside the pool host.

A daimon body runs Claude Code in its own machine (workspace, tools, MCP
servers and transcripts stay there) but holds no seat credential. Its Claude
Code sends API requests to this proxy with a placeholder bearer. For each
request the proxy asks the broker (account-pool.py `lease`) for the slot
serving that body's native session, reads that slot's current access token in
place on the pool host, replaces the bearer and forwards the request to the
Anthropic API. The response streams back unchanged.

- Identity: each configured body has its own listener, which is its identity:
  a unix socket, or a vsock port whose peer context ID must be the body's VM.
- Round robin and failover come from the broker: a session stays on its slot
  while it is usable and above the pool's headroom floor (20%); a 429 or 401
  from the provider (the request was refused before any work) records the
  refusal for the slot and the same request is sent once more on the next
  slot. A slot projected at or below the floor gives the session to a slot
  above it at its next request, also inside a running turn; the session's
  running subagents (x-claude-code-agent-id, last ten minutes) raise that
  projection. A session moves only between requests, never inside one.
- Usage: the provider's unified rate-limit headers are recorded for the slot in
  the broker's usage table, so every body's use counts in one ranking.
- Each slot is tried at most once per request. A provider 401 marks the slot
  unusable for ten minutes; a 429 records its reset. When no slot can serve,
  the body gets 529 overloaded_error, which Claude Code retries; a provider
  401 is never passed through (a placeholder login cannot sign in again).
- Idle slots: nothing on the body refreshes a seat token. Each slot's token is
  refreshed by Claude Code running in that slot on the pool host; keep the
  pool host's periodic slot use (or report --verify) so idle seats stay live.
- A slot whose token expires within a minute is skipped for that request;
  Claude Code in the slot (or refresh-idle) renews it from five minutes out. The proxy never refreshes a token itself,
  so it never races a slot's own refresh.
- Inference only: POST /v1/messages and /v1/messages/count_tokens. Every
  other endpoint is refused, so no body can reach account state (files,
  remote sessions, connectors) that other bodies on the same seat created.
- Never logged: credentials, request or response bodies. Logged: body, slot,
  method, path, status and whether the request was retried.
- Pool breaker (docs/claude-credential-pool.md#pool-breaker): each request of
  a native session is classified in memory (a fresh human prompt, an automatic
  continuation, or work inside the running turn) and counted with the tokens
  its answer used. Spend and volume without a human message raise alerts and
  never stop a session. A session its body's loop guard judged stuck or
  repeating (POST /daimon/loop-verdict) keeps its slot but is never moved:
  when its slot runs out it gets a 429 that says so and waits. A valid loop
  floats and moves like any session. Sustained request velocity holds it with a 403. A typed turn is
  human only when its body declared it so (POST /daimon/turn-origin, the
  console worker's Gateway marker, by text hash), or, for a body configured
  with "humanSignal": "heuristic", when the text looks typed. Only counts,
  flags and hashes reach the broker, never content.

  seat-proxy.py serve CONFIG
  seat-proxy.py bridge --listen UNIX_SOCKET --vsock-port PORT [--cid 2]

A body on another host reaches a unix socket body with "peerUid" through an
SSH unix-socket forward made as a dedicated per-body account (uid U) on the
pool host. The proxy reads the connecting process's uid (SO_PEERCRED) and
serves only U: the OS account is the body's identity. The socket's directory
is created 0711 and owned by the proxy's user, so no other user can take its
place. Required sshd block for that account (never the pool owner's):
  Match User seat-<body>
      ChrootDirectory /srv/seat-chroot/<body>
      AllowStreamLocalForwarding local
      AllowTcpForwarding no
      PermitOpen none
      PermitTTY no
      X11Forwarding no
      AllowAgentForwarding no
      PermitListen none
      ForceCommand /bin/false
The chroot (root-owned, not writable by the account) holds only the proxy
socket's directory, bind-mounted read-only, so stream-local forwarding can
reach no other socket on the host (X displays, D-Bus, journal, ssh). The
account has no supplementary groups and a nologin shell.
Body side: ssh -N -L /run/seat-proxy/claude.sock:<socket path inside the chroot> seat-<body>@<pool host>.

`bridge` runs inside a VM guest: Claude Code there uses
ANTHROPIC_UNIX_SOCKET=UNIX_SOCKET, and each connection is relayed to the host.

CONFIG (private, 0600):
  {"pool": "<pool file>", "state": "<private dir>",
   "bodies": {"<name>": {"vsock": {"cid": N, "port": P} | "socket": "<path>" [, "peerUid": U],
                         "dailyRequests": N [, "humanSignal": "declared" | "heuristic"]}},
   "perSlot": 4}
"""
from contextlib import closing
from datetime import datetime, timezone
import argparse
import hashlib
import http.client
import http.server
import importlib.util
import json
import os
from pathlib import Path
import re
import socket
import socketserver
import sqlite3
import ssl
import struct
import sys
import threading
import time

pooler_spec = importlib.util.spec_from_file_location("account_pool", Path(__file__).with_name("account-pool.py"))
pooler = importlib.util.module_from_spec(pooler_spec)
pooler_spec.loader.exec_module(pooler)

NAME = re.compile(r"[a-z0-9][a-z0-9-]{0,31}")
SESSION = re.compile(r"[A-Za-z0-9_-]{1,64}")
HOP = {"connection", "keep-alive", "proxy-authenticate", "proxy-authorization", "te", "trailers",
       "transfer-encoding", "upgrade", "host", "authorization", "x-api-key", "content-length",
       "accept-encoding"}
WINDOW_PREFIX = {"5h": "five_hour", "7d": "seven_day", "7d_opus": "seven_day_opus", "7d_sonnet": "seven_day_sonnet"}
# Skip a token only in its last minute; refresh-idle renews it from five minutes out.
EXPIRY_MARGIN = 60
LOGIN_BACKOFF = 600
LENGTH = re.compile(r"[0-9]{1,10}")
# Only model inference crosses the proxy. A seat's credential has account
# scopes too (files, remote sessions, connectors); those endpoints would mix
# the data of every body sharing the seat, so they are refused here.
ALLOWED = {("POST", "/v1/messages"), ("POST", "/v1/messages/count_tokens")}
# The body's declaration of who started a typed turn (pool breaker); never forwarded.
TURN_ORIGIN = ("POST", "/daimon/turn-origin")
# The body's loop guard verdict on one session (pool breaker); never forwarded.
LOOP_VERDICT = ("POST", "/daimon/loop-verdict")
MAX_BODY = 64 * 1024 * 1024
UPSTREAM = {"host": "api.anthropic.com", "port": 443, "tls": True}
# Claude Code marks requests that are not the main conversation's own turns.
AUXILIARY_CLASSES = {"compaction", "auxiliary"}
USAGE_LIMIT = 8 * 1024 * 1024
# A subagent that sent a request within this many seconds counts as running
# in its session's burn projection (account-pool.py projected).
AGENT_SECONDS = 600


class RunningAgents:
    """Subagents (x-claude-code-agent-id) seen recently per session; ids are hashed, nothing else kept."""

    def __init__(self):
        self.seen, self.lock = {}, threading.Lock()

    def note(self, key, agent, now=None):
        now = time.time() if now is None else now
        with self.lock:
            sessions = self.seen.setdefault(key, {})
            if agent:
                sessions[hashlib.sha256(agent.encode()).hexdigest()[:16]] = now
            for name in [n for n, at in sessions.items() if at <= now - AGENT_SECONDS]:
                del sessions[name]
            count = len(sessions)
            if not sessions:
                del self.seen[key]
            return count


def classify_request(headers, payload):
    """(kind, fingerprint, context, digest) of one /v1/messages request for the pool breaker.

    Heuristic over what Claude Code sends (see account-pool.py classify_text):
    a subagent's request (x-claude-code-agent-id) continues its parent's turn;
    compaction and auxiliary requests (titles, memory passes) are not counted;
    otherwise the last message decides. The fingerprint (message count and
    text, hashed) makes a retried request the same turn and a human repeating
    the same words a new one. `digests` (account-pool.py turn_digest) are the
    candidates for what a body declared for a typed turn: the whole last message
    first, then each typed message and text block of the user messages that
    start the turn. Claude Code adds its own plain text next to the typed
    prompt (2.1.325: "The date has changed..." after a day boundary), so the
    whole message alone no longer equals what the body typed and declared.
    The context has counts and flags only.
    """
    lowered = {key.lower(): value for key, value in headers.items()}
    if (lowered.get("x-claude-code-auxiliary-type") or lowered.get("x-claude-code-compaction")
            or lowered.get("x-claude-code-request-class", "").lower() in AUXILIARY_CLASSES):
        return "auxiliary", None, None, None
    try:
        body = json.loads(payload or b"{}")
    except ValueError:
        return "unknown", None, None, None
    messages = body.get("messages") if isinstance(body, dict) else None
    if not isinstance(messages, list) or not messages or not isinstance(messages[-1], dict):
        return "unknown", None, None, None
    errors, kinds = {}, []
    for message in messages[-40:]:
        content = message.get("content") if isinstance(message, dict) else None
        for block in content if isinstance(content, list) else ():
            if isinstance(block, dict) and block.get("type") == "tool_result" and block.get("is_error") is True:
                digest = hashlib.sha256(json.dumps(block.get("content"), sort_keys=True).encode()).hexdigest()
                errors[digest] = errors.get(digest, 0) + 1
        if isinstance(message, dict) and message.get("role") == "user":
            kinds.append(pooler.message_kind(message))
    context = {"harness": "claude-code", "toolErrors": sum(errors.values()),
               "repeatedToolError": max(errors.values(), default=0),
               "continuationTurns": kinds.count("continuation")}
    if lowered.get("x-claude-code-agent-id"):
        return "tool", None, context, None
    last = messages[-1]
    if last.get("role") != "user":
        return "unknown", None, context, None
    kind = pooler.message_kind(last)
    if kind not in ("human", "continuation", "automatic"):
        return ("tool" if kind == "tool" else "unknown"), None, context, None
    content = last.get("content")
    text = json.dumps(content, sort_keys=True)
    return (kind, hashlib.sha256(f"{len(messages)}:{text}".encode()).hexdigest(), context,
            typed_digests(messages))


def typed_texts(content):
    """The typed text blocks of one message's content (a string is one block)."""
    if isinstance(content, str):
        return [content]
    return [block["text"] for block in content if isinstance(block, dict) and block.get("type") == "text"
            and isinstance(block.get("text"), str)] if isinstance(content, list) else []


def typed_digests(messages):
    """Candidate turn digests, whole last message first, then each typed message and block of the turn's start.

    The turn's start is the run of user messages after the last assistant
    message (Claude Code may send its own notices as separate or merged user
    messages); a message carrying a tool result ends the run.
    """
    found = [pooler.turn_digest("".join(typed_texts(messages[-1].get("content"))))]
    for message in reversed(messages):
        if not isinstance(message, dict) or message.get("role") != "user":
            break
        content = message.get("content")
        if isinstance(content, list) and any(isinstance(block, dict) and block.get("type") == "tool_result"
                                             for block in content):
            break
        blocks = typed_texts(content)
        for text in ["".join(blocks), *blocks]:
            digest = pooler.turn_digest(text)
            if text.strip() and digest not in found:
                found.append(digest)
    return tuple(found)


class UsageMeter:
    """Weighted tokens of one answer, read from its usage fields as it streams; nothing else is kept."""

    def __init__(self, content_type):
        self.stream = "text/event-stream" in (content_type or "")
        self.pending, self.body, self.usage = b"", b"", {}

    def feed(self, chunk):
        if not self.stream:
            if len(self.body) + len(chunk) <= USAGE_LIMIT:
                self.body += chunk
            return
        lines = (self.pending + chunk).split(b"\n")
        self.pending = lines.pop()
        if len(self.pending) > USAGE_LIMIT:
            self.pending = b""
        for line in lines:
            if line.startswith(b"data:") and b'"usage"' in line:
                try:
                    event = json.loads(line[5:])
                except ValueError:
                    continue
                usage = (event.get("message") or {}).get("usage") if event.get("type") == "message_start" \
                    else event.get("usage")
                if isinstance(usage, dict):
                    self.usage.update({k: v for k, v in usage.items() if type(v) is int})

    def tokens(self):
        if not self.stream:
            try:
                self.usage = json.loads(self.body).get("usage") or {}
            except (ValueError, AttributeError):
                return 0
        return pooler.weighted_tokens(self.usage)


def private_state(path):
    path = Path(path)
    path.mkdir(mode=0o700, parents=True, exist_ok=True)
    info = path.stat()
    if info.st_uid != os.getuid() or info.st_mode & 0o077:
        raise ValueError("seat proxy state must be private")
    return path


def load_config(path):
    config = json.loads(pooler.private_file(path, limit=65536))
    bodies = config.get("bodies") if isinstance(config, dict) else None
    if (not isinstance(config, dict) or not {"pool", "state", "bodies"} <= set(config)
            or not set(config) <= {"pool", "state", "bodies", "perSlot", "upstream"}
            or not isinstance(bodies, dict) or not 1 <= len(bodies) <= 32):
        raise ValueError("invalid seat proxy configuration")
    upstream = config.get("upstream", UPSTREAM)
    if (not isinstance(upstream, dict) or set(upstream) != {"host", "port", "tls"}
            or not isinstance(upstream["host"], str) or type(upstream["port"]) is not int
            or not isinstance(upstream["tls"], bool)):
        raise ValueError("invalid seat proxy upstream")
    per_slot = config.get("perSlot", 4)
    if type(per_slot) is not int or not 1 <= per_slot <= 32:
        raise ValueError("invalid seat proxy configuration")
    listeners, peers = set(), set()
    for name, body in bodies.items():
        if (not NAME.fullmatch(name) or not isinstance(body, dict)
                or body.get("humanSignal", "declared") not in ("declared", "heuristic")
                or set(body) - {"humanSignal"} not in ({"socket", "dailyRequests"},
                                                       {"socket", "dailyRequests", "peerUid"},
                                                       {"vsock", "dailyRequests"})
                or ("peerUid" in body and (type(body["peerUid"]) is not int or body["peerUid"] < 1
                                           or body["peerUid"] == os.getuid()))
                or type(body["dailyRequests"]) is not int or not 1 <= body["dailyRequests"] <= 1_000_000):
            raise ValueError("invalid seat proxy body")
        if "socket" in body:
            listener = body["socket"]
            valid = isinstance(listener, str) and Path(listener).is_absolute()
        else:
            vsock = body["vsock"]
            valid = (isinstance(vsock, dict) and set(vsock) == {"cid", "port"}
                     and type(vsock["cid"]) is int and 3 <= vsock["cid"] < 2 ** 32 - 1
                     and type(vsock["port"]) is int and 1024 <= vsock["port"] < 2 ** 32 - 1)
            listener = ("vsock", vsock.get("port")) if valid else None
        if not valid or listener in listeners or body.get("peerUid") in peers:
            raise ValueError("invalid seat proxy body")
        listeners.add(listener)
        if "peerUid" in body:
            peers.add(body["peerUid"])
    return config


class Allowance:
    """Requests per body and UTC day."""

    def __init__(self, state):
        self.path = Path(state) / "seat-proxy.sqlite3"
        with closing(sqlite3.connect(self.path)) as db:
            db.execute("CREATE TABLE IF NOT EXISTS requests(body TEXT, day TEXT, count INTEGER,"
                       " PRIMARY KEY(body, day))")
            db.commit()
        os.chmod(self.path, 0o600)

    def admit(self, body, cap, at=None):
        day = datetime.fromtimestamp(time.time() if at is None else at, timezone.utc).strftime("%Y-%m-%d")
        with closing(sqlite3.connect(self.path, timeout=10, isolation_level=None)) as db:
            db.execute("BEGIN IMMEDIATE")
            row = db.execute("SELECT count FROM requests WHERE body=? AND day=?", (body, day)).fetchone()
            if row and row[0] >= cap:
                db.execute("ROLLBACK")
                return False
            db.execute("INSERT INTO requests VALUES(?,?,1) ON CONFLICT(body, day) DO UPDATE SET count=count+1",
                       (body, day))
            db.execute("COMMIT")
            return True


def slot_token(directory, now=None):
    """The slot's current access token, or None when it expires within the margin. Never logged."""
    now = time.time() if now is None else now
    try:
        data = json.loads(pooler.private_file(Path(directory) / ".credentials.json", limit=65536))
    except (OSError, ValueError):
        return None  # Missing, or being rewritten by the slot's own refresh: skip it for this request.
    oauth = data.get("claudeAiOauth") if isinstance(data, dict) else None
    if not isinstance(oauth, dict) or not isinstance(oauth.get("accessToken"), str):
        return None
    expires = oauth.get("expiresAt")
    if type(expires) is int and expires / 1000 - now < EXPIRY_MARGIN:
        return None
    return oauth["accessToken"]


def observations(headers):
    """Unified rate-limit headers as broker observations (window, status, utilization, resetsAt)."""
    found = {}
    for key, value in headers:
        match = re.fullmatch(r"anthropic-ratelimit-unified-([a-z0-9_]+)-(status|utilization|reset)", key.lower())
        if not match or match.group(1) not in WINDOW_PREFIX:
            continue
        entry = found.setdefault(WINDOW_PREFIX[match.group(1)], {"window": WINDOW_PREFIX[match.group(1)]})
        if match.group(2) == "status":
            entry["status"] = value
        elif match.group(2) == "utilization":
            try:
                entry["utilization"] = float(value)
            except ValueError:
                pass
        else:
            try:
                entry["resetsAt"] = int(value)
            except ValueError:
                pass
    return [entry for entry in found.values() if "status" in entry]


def refusal_reset(headers):
    for key, value in headers:
        if key.lower() in ("anthropic-ratelimit-unified-reset", "retry-after"):
            try:
                number = int(value)
            except ValueError:
                continue
            return number if number > 10 ** 9 else int(time.time()) + number
    return None


class LoginBackoff:
    """Slots whose login the provider refused (401): skipped briefly, never recorded as a limit."""

    def __init__(self):
        self.until, self.lock = {}, threading.Lock()

    def mark(self, slot, seconds=LOGIN_BACKOFF):
        with self.lock:
            self.until[slot] = time.time() + seconds

    def active(self):
        now = time.time()
        with self.lock:
            return [slot for slot, until in self.until.items() if until > now]


def quota_refusal(headers):
    """A 429 is a quota limit only when the provider says the unified limit was rejected."""
    for key, value in headers:
        name = key.lower()
        if name.startswith("anthropic-ratelimit-unified") and name.endswith("status") and value == "rejected":
            return True
    return False


def make_handler(body_name, cap, pool_path, allowance, per_slot, upstream, log, backoff=None, human_signal="declared",
                 running=None):
    backoff = backoff or LoginBackoff()
    running = running or RunningAgents()
    class Handler(http.server.BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *args):
            pass

        def refuse(self, status, code, resets=None, close=False):
            if close:
                self.close_connection = True
            kind = {429: "rate_limit_error", 403: "permission_error", 413: "request_too_large",
                    529: "overloaded_error"}.get(status, "invalid_request_error")
            payload = json.dumps({"type": "error", "error": {"type": kind, "message": code}}).encode()
            self.send_response(status)
            if status == 429:
                self.send_header("anthropic-ratelimit-unified-status", "rejected")
                if resets:
                    self.send_header("anthropic-ratelimit-unified-reset", str(resets))
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

        def forward(self):
            # Body framing first: anything not read exactly would be parsed as the next request.
            if self.headers.get("transfer-encoding"):
                return self.refuse(411, "content_length_required", close=True)
            raw_length = self.headers.get("content-length") or "0"
            if not LENGTH.fullmatch(raw_length):
                return self.refuse(400, "invalid_content_length", close=True)
            length = int(raw_length)
            if length > MAX_BODY:
                return self.refuse(413, "request_too_large", close=True)
            if (self.command, self.path.split("?")[0]) == TURN_ORIGIN:
                return self.turn_origin(length)
            if (self.command, self.path.split("?")[0]) == LOOP_VERDICT:
                return self.loop_verdict(length)
            if (self.command, self.path.split("?")[0]) not in ALLOWED:
                log({"body": body_name, "method": self.command, "path": "refused", "status": 403})
                return self.refuse(403, "seat_proxy_inference_only", close=True)
            payload = self.rfile.read(length) if length else None
            if not allowance.admit(body_name, cap):
                midnight = (int(time.time()) // 86400 + 1) * 86400
                return self.refuse(429, "daily_request_cap", midnight)
            self.headers_sent = False
            try:
                return self.relay(payload)
            except Exception as error:  # broker or upstream failure: an answer Claude Code retries
                log({"body": body_name, "method": self.command, "path": self.path.split("?")[0],
                     "status": 529, "error": type(error).__name__, "midstream": self.headers_sent})
                if self.headers_sent:
                    self.close_connection = True  # never write a second response into a started stream
                elif not self.wfile.closed:
                    try:
                        self.refuse(529, "seat_proxy_upstream_unavailable", close=True)
                    except OSError:
                        pass

        def turn_origin(self, length):
            """Record the body's declaration for one typed turn: session, text hash and origin only."""
            if length > 4096:
                return self.refuse(413, "request_too_large", close=True)
            try:
                value = json.loads(self.rfile.read(length) or b"{}")
                session = value["session"]
                # A typed turn's origin, the proof of the person's message it
                # answers (its Gateway input id, for the pool's brake), or both.
                declared = set(value) - {"session", "proof"}
                if not isinstance(session, str) or not SESSION.fullmatch(session) or declared not in (
                        set(), {"textSha256", "origin"}) or not (declared or "proof" in value) or (
                        "proof" in value and value.get("origin", "human") != "human"):
                    raise ValueError
                pool = pooler.load_pool(pool_path)
                if declared:
                    pooler.declare_origin(pool, key=body_name + ":" + session,
                                          digest=value["textSha256"], origin=value["origin"])
                if "proof" in value:
                    pooler.declare_proof(pool, key=body_name + ":" + session, proof=value["proof"])
            except (ValueError, KeyError, TypeError):
                return self.refuse(400, "invalid_turn_origin")
            self.send_response(204)
            self.send_header("Content-Length", "0")
            self.end_headers()

        def loop_verdict(self, length):
            """Record the body's loop guard verdict on one session: session and verdict only."""
            if length > 4096:
                return self.refuse(413, "request_too_large", close=True)
            try:
                value = json.loads(self.rfile.read(length) or b"{}")
                session = value["session"]
                if (not isinstance(session, str) or not SESSION.fullmatch(session)
                        or not set(value) <= {"session", "verdict", "decision"}):
                    raise ValueError
                pooler.loop_verdict(pooler.load_pool(pool_path), key=body_name + ":" + session,
                                    verdict=value["verdict"], decision=value.get("decision"))
            except (ValueError, KeyError, TypeError):
                return self.refuse(400, "invalid_loop_verdict")
            log({"body": body_name, "event": "loop_verdict", "verdict": value["verdict"]})
            self.send_response(204)
            self.send_header("Content-Length", "0")
            self.end_headers()

        def failover_refused(self, refusal):
            log({"body": body_name, "event": "breaker_failover_refused", "reason": refusal.get("refused"),
                 "status": 429})
            return self.refuse(429, f"{pooler.FAILOVER_REFUSED}: {refusal.get('refused')}. The loop guard "
                               "judged this session's loop stuck or repeating, so the Claude pool does not move "
                               "it to another seat. It waits for its own seat, a human message in this "
                               "session, a progress verdict, or the owner's release.", refusal.get("resetsAt"))

        def depleted(self, refusal):
            log({"body": body_name, "event": "depleted_held", "status": 429})
            return self.refuse(429, f"{pooler.DEPLETED_HELD}: {refusal.get('exhausted')} of the pool's Claude "
                               "accounts are exhausted, so only a turn that answers a person's message gets "
                               "another account. This session keeps its own account and waits for its quota, "
                               "a person's message, or the owner's pass.", refusal.get("resetsAt"))

        def held(self, refusal):
            log({"body": body_name, "event": "breaker_held", "reason": refusal.get("held"), "status": 403})
            return self.refuse(403, f"{pooler.BREAKER_HELD}: {refusal.get('held')}. This session sent model "
                               "requests faster than the Claude pool breaker allows and is held, not moved "
                               "to another seat. A human message in this session, or the owner's release, "
                               "resumes it.")

        def relay(self, payload):
            session = self.headers.get("x-claude-code-session-id") or "none"
            if not SESSION.fullmatch(session):
                session = "none"
            key = body_name + ":" + session
            headers = {k: v for k, v in self.headers.items() if k.lower() not in HOP}
            headers["Accept-Encoding"] = "identity"
            tried, skipped, limited = [], [], False
            pool = pooler.load_pool(pool_path)
            # The breaker guards native sessions' inference; token counting is free work.
            guard = session != "none" and self.path.split("?")[0] == "/v1/messages"
            if guard:
                kind, fingerprint, context, digests = classify_request(self.headers, payload)
                if kind == "human":
                    # Human only when the body declared it (Gateway's marker), or by the
                    # text heuristic for a body explicitly configured with it.
                    declared = pooler.declared_origin(pool, key=key, digests=digests)
                    if declared != "human" and (declared == "automatic" or human_signal != "heuristic"):
                        kind = "automatic"
                observed = pooler.breaker_observe(pool, key=key, kind=kind, fingerprint=fingerprint,
                                                  context=context and {**context, "body": body_name})
                if observed.get("reason") == pooler.BREAKER_HELD:
                    return self.held(observed)
            # The session's running subagents raise its burn projection: they spend on the same seat.
            agents = running.note(key, self.headers.get("x-claude-code-agent-id")) if session != "none" else 0
            while True:
                lease = pooler.lease(pool, key=key, exclude=tried, skip=skipped + backoff.active(),
                                     per_slot=per_slot, guard=guard, agents=agents)
                if lease.get("reason") == pooler.BREAKER_HELD:
                    return self.held(lease)
                if lease.get("reason") == pooler.FAILOVER_REFUSED:
                    return self.failover_refused(lease)
                if lease.get("reason") == pooler.DEPLETED_HELD:
                    return self.depleted(lease)
                if "slot" not in lease:
                    if limited or not (tried or skipped):
                        return self.refuse(429, "claude_subscription_pool_unavailable", lease.get("resetsAt"))
                    return self.refuse(529, "claude_subscription_pool_unavailable")
                token = slot_token(lease["configurationDirectory"])
                if token is None:
                    skipped.append(lease["slot"])  # being refreshed: this request only, the pin stays
                    continue
                headers["Authorization"] = "Bearer " + token
                connection = (http.client.HTTPSConnection(upstream["host"], upstream["port"], timeout=900,
                                                          context=ssl.create_default_context())
                              if upstream["tls"] else
                              http.client.HTTPConnection(upstream["host"], upstream["port"], timeout=900))
                try:
                    connection.request(self.command, self.path, body=payload, headers=headers)
                    response = connection.getresponse()
                    received = response.getheaders()
                    observed = observations(received)
                    if observed:
                        pooler.record_usage(pool, None, observed, directory=lease["configurationDirectory"])
                    refused = response.status in (401, 429)
                    log({"body": body_name, "slot": lease["slot"], "method": self.command,
                         "path": self.path.split("?")[0], "status": response.status, "retry": bool(tried),
                         "moved": lease.get("moved", False), **({"move": lease["move"]} if "move" in lease else {})})
                    if refused:
                        response.read()
                        if response.status == 401:
                            backoff.mark(lease["slot"])
                            skipped.append(lease["slot"])
                            continue
                        if not quota_refusal(received):
                            # A transient 429 (overload, retry-after) is no limit: same slot, next time.
                            skipped.append(lease["slot"])
                            continue
                        limited = True
                        if not any(o["status"] == "rejected" for o in observed):
                            # Without a reset date the account still counts as exhausted (the pool's brake).
                            reset = refusal_reset(received)
                            pooler.record_usage(pool, None, [{"window": "five_hour", "status": "rejected",
                                                              **({"resetsAt": reset} if reset else {})}],
                                                directory=lease["configurationDirectory"])
                        tried.append(lease["slot"])
                        continue
                    self.headers_sent = True
                    self.send_response(response.status)
                    for name, value in received:
                        if name.lower() not in HOP:
                            self.send_header(name, value)
                    self.send_header("Transfer-Encoding", "chunked")
                    self.end_headers()
                    meter = UsageMeter(response.getheader("content-type")) if guard else None
                    try:
                        while True:
                            chunk = response.read1(65536)
                            if not chunk:
                                break
                            if meter:
                                meter.feed(chunk)
                            self.wfile.write(b"%x\r\n" % len(chunk) + chunk + b"\r\n")
                            self.wfile.flush()
                        self.wfile.write(b"0\r\n\r\n")
                        self.wfile.flush()
                    finally:
                        if meter:
                            # Spend counts also when the body went away mid-answer.
                            pooler.breaker_spend(pool, key=key, tokens=meter.tokens(), slot=lease["slot"])
                    return
                finally:
                    connection.close()

        do_GET = do_POST = do_PUT = do_PATCH = do_DELETE = forward

    return Handler


class VsockServer(socketserver.ThreadingMixIn, http.server.HTTPServer):
    """One vsock port for one VM body; any other context ID is refused before reading."""

    address_family = getattr(socket, "AF_VSOCK", None)
    daemon_threads = True

    def __init__(self, port, cid, handler):
        self.expected_cid = cid
        socketserver.TCPServer.__init__(self, (socket.VMADDR_CID_ANY, port), handler)

    def server_bind(self):
        socketserver.TCPServer.server_bind(self)

    def verify_request(self, request, client_address):
        return isinstance(client_address, tuple) and client_address[0] == self.expected_cid


class UnixServer(socketserver.ThreadingMixIn, socketserver.UnixStreamServer):
    daemon_threads = True
    peer_uid = None  # None: the socket is private (0600) and only its owner connects.

    def verify_request(self, request, client_address):
        if self.peer_uid is None:
            return True
        try:
            _, uid, _ = struct.unpack("3i", request.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED,
                                                               struct.calcsize("3i")))
        except OSError:
            return False
        return uid == self.peer_uid

    def get_request(self):
        request, _ = super().get_request()
        return request, ("unix", 0)


def serve(config_path, ready=None):
    config = load_config(config_path)
    state = private_state(config["state"])
    allowance = Allowance(state)
    upstream = config.get("upstream", UPSTREAM)
    lock = threading.Lock()
    backoff = LoginBackoff()

    def log(entry):
        line = json.dumps({"at": int(time.time()), **entry}, separators=(",", ":"))
        with lock:
            print(line, flush=True)

    servers = []
    for name, body in config["bodies"].items():
        handler = make_handler(name, body["dailyRequests"], config["pool"], allowance,
                               config.get("perSlot", 4), upstream, log, backoff,
                               human_signal=body.get("humanSignal", "declared"))
        if "vsock" in body:
            servers.append(VsockServer(body["vsock"]["port"], body["vsock"]["cid"], handler))
            continue
        path = Path(body["socket"])
        peer = body.get("peerUid")
        path.parent.mkdir(mode=0o711 if peer else 0o700, parents=True, exist_ok=True)
        info = path.parent.stat()
        if info.st_uid != os.getuid() or (not peer and info.st_mode & 0o077):
            raise ValueError("seat proxy socket directory must be the proxy user's and private")
        if path.is_socket():
            path.unlink()
        previous = os.umask(0o177)
        try:
            server = UnixServer(str(path), handler)
        finally:
            os.umask(previous)
        if peer:
            # Reachable by the per-body account only: SO_PEERCRED is checked per connection.
            server.peer_uid = peer
            os.chmod(path.parent, 0o711)
            os.chmod(path, 0o666)
        else:
            os.chmod(path, 0o600)
        servers.append(server)
    threads = [threading.Thread(target=s.serve_forever, daemon=True) for s in servers]
    for thread in threads:
        thread.start()
    if ready is not None:
        ready(servers)
    for thread in threads:
        thread.join()


def bridge(listen, port, cid=2):
    """Guest side: relay each unix connection to the host's vsock port."""
    path = Path(listen)
    path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    if path.is_socket():
        path.unlink()

    def pump(source, target):
        try:
            while True:
                data = source.recv(65536)
                if not data:
                    break
                target.sendall(data)
        except OSError:
            pass
        finally:
            for item in (source, target):
                try:
                    item.shutdown(socket.SHUT_RDWR)
                except OSError:
                    pass

    class Relay(socketserver.BaseRequestHandler):
        def handle(self):
            upstream = socket.socket(socket.AF_VSOCK, socket.SOCK_STREAM)
            upstream.connect((cid, port))
            other = threading.Thread(target=pump, args=(upstream, self.request), daemon=True)
            other.start()
            pump(self.request, upstream)
            other.join()
            upstream.close()

    previous = os.umask(0o177)
    try:
        server = socketserver.ThreadingUnixStreamServer(str(path), Relay)
    finally:
        os.umask(previous)
    server.daemon_threads = True
    os.chmod(path, 0o600)
    server.serve_forever()


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = parser.add_subparsers(dest="command", required=True)
    serve_parser = sub.add_parser("serve")
    serve_parser.add_argument("config")
    bridge_parser = sub.add_parser("bridge")
    bridge_parser.add_argument("--listen", required=True)
    bridge_parser.add_argument("--vsock-port", type=int, required=True)
    bridge_parser.add_argument("--cid", type=int, default=2)
    args = parser.parse_args(argv)
    if args.command == "serve":
        serve(args.config)
    else:
        bridge(args.listen, args.vsock_port, args.cid)


if __name__ == "__main__":
    main()
