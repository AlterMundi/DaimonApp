#!/usr/bin/env python3
"""One attributed Claude Code Mode exchange over the Gateway worker pipe."""
import hashlib
import json
import os
import re
import select
import stat
import subprocess
import sys
import time
from pathlib import Path
from uuid import UUID

import importlib.util

_launcher = importlib.util.spec_from_file_location("claude_code_mode", Path(__file__).with_name("code-mode.py"))
launcher = importlib.util.module_from_spec(_launcher)
_launcher.loader.exec_module(launcher)

SCHEMA = "daimon-gateway.claude-turn/v2"
LIMIT = 128 * 1024


def canonical_uuid(value):
    try:
        return isinstance(value, str) and str(UUID(value)) == value
    except (TypeError, ValueError):
        return False


def frame(timeout):
    if not select.select([sys.stdin], [], [], timeout)[0]:
        raise TimeoutError("No Gateway decision")
    raw = sys.stdin.buffer.readline(LIMIT + 1)
    if not raw.endswith(b"\n") or len(raw) > LIMIT:
        raise ValueError("Invalid Gateway frame")
    value = json.loads(raw)
    if not isinstance(value, dict):
        raise ValueError("Expected a Gateway object")
    return value


def send(coordinates, kind, **payload):
    print(json.dumps({**coordinates, "type": kind, **payload}, ensure_ascii=False), flush=True)


def workspace_transcript(home, workspace, native):
    project = re.sub(r"[^A-Za-z0-9-]", "-", workspace)
    return Path(home) / ".claude" / "projects" / project / (native + ".jsonl")


def load_profile(path):
    with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb") as stream:
        info = os.fstat(stream.fileno())
        raw = stream.read(16385)
    if (info.st_uid != os.getuid() or info.st_mode & 0o077 or not stat.S_ISREG(info.st_mode)
            or info.st_nlink != 1 or len(raw) > 16384):
        raise ValueError("Private Code Mode selection required")
    profile = json.loads(raw)
    if set(profile) != {"binary", "home", "workspace", "topicId", "model", "subscriptionEmail", "body"}:
        raise ValueError("Invalid Code Mode profile")
    for key in ("binary", "home", "workspace"):
        if not os.path.isabs(profile[key]):
            raise ValueError("Code Mode profile paths must be absolute")
    body = profile["body"]
    if not isinstance(body, dict) or set(body) != {"beingRef", "embodimentId", "incarnationId", "manifestHash"}:
        raise ValueError("Expected an owner-selected Matrix body")
    return profile, hashlib.sha256(b"claude-code-mode/v1\n" + raw).hexdigest()


def original_text(record):
    content = record.get("message", {}).get("content")
    if isinstance(content, str):
        return content
    if isinstance(content, list) and len(content) == 1 and content[0].get("type") == "text":
        return content[0].get("text")
    return None


class Transcript:
    """Only a fresh native user record can authorize a descendant final answer."""

    def __init__(self, path, session, workspace, packet):
        self.path = path
        self.session = session
        self.workspace = workspace
        self.packet = packet
        self.baseline = path.stat(follow_symlinks=False) if path.exists() else None
        self.on_input = None

    def result(self):
        try:
            fd = os.open(self.path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        except FileNotFoundError:
            return None
        with os.fdopen(fd, "rb") as transcript:
            identity = os.fstat(transcript.fileno())
            if (identity.st_uid != os.getuid() or not stat.S_ISREG(identity.st_mode)
                    or (self.baseline and (identity.st_dev, identity.st_ino) !=
                        (self.baseline.st_dev, self.baseline.st_ino))):
                raise ValueError("Native transcript identity changed")
            offset = self.baseline.st_size if self.baseline else 0
            if identity.st_size < offset or identity.st_size - offset > 8 * 1024 * 1024:
                raise ValueError("Native transcript delta exceeds bound")
            transcript.seek(offset)
            raw = transcript.read(8 * 1024 * 1024 + 1)
        records = {}
        roots = []
        finals = []
        for line in raw.splitlines(keepends=True):
            if not line.endswith(b"\n"):
                break
            row = json.loads(line)
            ident = row.get("uuid")
            if (row.get("sessionId") != self.session or row.get("cwd") != self.workspace
                    or row.get("isSidechain") is not False or row.get("isMeta") is True
                    or not canonical_uuid(ident) or row.get("type") not in {"user", "assistant"}):
                continue
            records[ident] = row
            if row["type"] == "user" and original_text(row) == self.packet:
                roots.append(ident)
            if (row["type"] == "assistant" and row.get("requestId")
                    and row["message"].get("stop_reason") == "end_turn"):
                finals.append(ident)
        if len(roots) > 1:
            raise ValueError("Native original appears more than once")
        if not roots:
            return None
        if self.on_input:
            # The transcript may contain unrelated assistants, including
            # retained branches. Only work below this exact original counts.
            for row in records.values():
                if row["type"] != "assistant" or not row.get("requestId"):
                    continue
                seen = set()
                cursor = row.get("parentUuid")
                while cursor in records and cursor not in seen:
                    if cursor == roots[0]:
                        self.on_input()
                        self.on_input = None
                        break
                    seen.add(cursor)
                    ancestor = records[cursor]
                    if ancestor["type"] == "user" and original_text(ancestor) is not None:
                        break
                    cursor = ancestor.get("parentUuid")
                if self.on_input is None:
                    break
        for final in reversed(finals):
            requests = {}
            repl = False
            seen = set()
            cursor = final
            while cursor in records and cursor not in seen:
                if cursor == roots[0]:
                    message = records[final]["message"]
                    answer = "".join(item.get("text", "") for item in message["content"] if item.get("type") == "text")
                    if not answer.strip() or len(answer.encode()) > 65536:
                        raise ValueError("Native terminal answer is invalid")
                    return {"text": answer, "nativeInputId": roots[0], "nativeFinalId": final,
                            "providerRequests": len(requests), "usedRepl": repl,
                            "tokens": {key: sum(usage.get(key, 0) for usage in requests.values())
                                       for key in launcher.TOKEN_FIELDS}}
                seen.add(cursor)
                row = records[cursor]
                if row["type"] == "user" and original_text(row) is not None:
                    break
                if row["type"] == "assistant":
                    usage = row["message"].get("usage")
                    if isinstance(usage, dict) and row.get("requestId"):
                        requests.setdefault(row["requestId"], usage)
                    repl |= any(item.get("type") == "tool_use" and item.get("name") == "REPL"
                                for item in row["message"].get("content", []))
                cursor = row.get("parentUuid")
        return None


def main(path):
    profile, scope = load_profile(path)
    start = frame(10)
    if not all(canonical_uuid(start.get(key)) for key in ("inputId", "sessionId", "freshNativeSessionId")):
        raise ValueError("Missing exact Gateway coordinates")
    coordinates = {key: start[key] for key in ("schema", "inputId", "sessionId")}
    if start["schema"] != SCHEMA or start.get("type") != "start":
        raise ValueError("Unexpected worker schema")
    text = start.get("text")
    unsupported = ("attachments", "nativeGoalCommand", "controller", "outputDirectory", "historySeed",
                   "interruption", "projectCheckpoint", "sessionInstructions")
    if (start.get("topicId") != profile["topicId"] or start.get("workspace") != profile["workspace"]
            or start.get("body") != profile["body"]
            or start.get("humanOriginal") is not True or any(key in start for key in unsupported)
            or not isinstance(text, str) or not text.strip() or text.lstrip().startswith("/")
            or any(ord(char) < 32 and char not in "\n\t" for char in text)
            or len(text.encode()) > 16 * 1024):
        send(coordinates, "outcome", outcome={"phase": "not_submitted", "reason": "code_mode_input_not_supported"})
        return
    workspace = profile["workspace"]
    selected = [start.get("resume"), *start.get("resumeAlternates", [])]
    prior = next((item for item in selected if item and item["scope"] == scope), None)
    if not prior and any(selected):
        send(coordinates, "outcome", outcome={"phase": "not_submitted", "reason": "code_mode_resume_scope_unavailable"})
        return
    native = prior["sessionId"] if prior else start["freshNativeSessionId"]
    transcript = workspace_transcript(profile["home"], workspace, native)
    if not canonical_uuid(native) or transcript.exists() != bool(prior):
        send(coordinates, "outcome", outcome={"phase": "not_submitted", "reason": "code_mode_transcript_selection_changed"})
        return
    env = dict(launcher.environment(True), HOME=profile["home"])
    actual = subprocess.run([profile["binary"], "auth", "status"], env=env, cwd=workspace,
                            capture_output=True, timeout=5, check=True)
    auth = json.loads(actual.stdout)
    if (auth.get("loggedIn") is not True or auth.get("authMethod") != "claude.ai"
            or auth.get("apiProvider") != "firstParty" or auth.get("apiKeySource") is not None
            or auth.get("email") != profile["subscriptionEmail"]):
        send(coordinates, "outcome", outcome={"phase": "not_submitted", "reason": "code_mode_subscription_unverified"})
        return
    packet = f"[Gateway original {start['inputId']}]\n{text}"
    journal = Transcript(transcript, native, workspace, packet)

    def permit():
        send(coordinates, "prepare_submission", nativeSessionId=native, sessionScope=scope,
             workspace=workspace, inputAcceptance=True, workAcceptance=True)
        response = frame(12)
        accepted = (all(response.get(key) == val for key, val in coordinates.items())
                    and response.get("type") == "submission_decision" and response.get("committed") is True)
        if accepted and response.get("observeAcceptance") is True:
            journal.on_input = lambda: send(coordinates, "input_accepted", nativeSessionId=native)
        return accepted

    outcome = launcher.run_gateway_terminal(profile, env, native, bool(prior), packet, journal.result, permit)
    send(coordinates, "outcome", outcome=outcome)


if __name__ == "__main__":
    try:
        if len(sys.argv) != 3 or sys.argv[1] != "--profile":
            raise ValueError("Select an owner Code Mode profile")
        main(sys.argv[2])
    except (OSError, ValueError, KeyError, TimeoutError, subprocess.SubprocessError):
        sys.exit(1)
