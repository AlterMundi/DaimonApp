"""Body-side context for a Claude pool breaker alert, from this body's own console state.

The pool host and its seat proxy keep no conversation content. When the
breaker raises an incident for a session (its operation_id carries the
session key, see adapters/claude/account-pool.py alert_operation), the body
that ran that session attaches this brief to its own daimon report, for its
own integrating conversation: the last assistant replies, the open native
goal, repeated tool errors and recent changes in the session's workspace.
Everything is trimmed and stays on the body.
"""
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess

SESSION = re.compile(r"[A-Za-z0-9_-]{1,64}")
BODY = re.compile(r"[a-z0-9][a-z0-9-]{0,31}")
TAIL = 4 * 1024 * 1024
PREFIX = "claude-pool_"


def operation_key(operation):
    """(body, session) from a breaker incident's operation_id; None for any other incident."""
    if not isinstance(operation, str) or not operation.startswith(PREFIX):
        return None
    body, _, session = operation[len(PREFIX):].partition("_")
    if (body and not BODY.fullmatch(body)) or not SESSION.fullmatch(session):
        return None
    return body, session


def trimmed(text, width):
    text = " ".join(str(text).split())
    return text if len(text) <= width else text[:width - 1] + "…"


def find_transcript(roots, session):
    if not SESSION.fullmatch(session or ""):
        return None
    for root in roots:
        for path in sorted((Path(root) / "projects").glob(f"*/{session}.jsonl")):
            if path.is_file() and not path.is_symlink():
                return path
    return None


def tail_rows(path):
    with open(path, "rb") as stream:
        stream.seek(0, os.SEEK_END)
        stream.seek(max(0, stream.tell() - TAIL))
        raw = stream.read()
    rows = []
    for line in raw.splitlines():
        try:
            row = json.loads(line)
        except ValueError:
            continue
        if isinstance(row, dict) and not row.get("isSidechain"):
            rows.append(row)
    return rows


def git(cwd, *args):
    try:
        result = subprocess.run(["git", "-C", cwd, *args], capture_output=True, text=True, timeout=5,
                                env={"PATH": "/usr/bin:/bin", "GIT_OPTIONAL_LOCKS": "0"})
    except (OSError, subprocess.SubprocessError):
        return None
    return result.stdout.splitlines() if result.returncode == 0 else None


def brief(roots, session, *, replies=3, width=400, workspace=True):
    """The context a body adds to a breaker incident for one of its own sessions."""
    path = find_transcript(roots, session)
    if path is None:
        return {"session": session, "state": "not_found"}
    rows = tail_rows(path)
    texts, order, goal, errors, last_error, cwd = {}, [], None, {}, None, None
    for row in rows:
        cwd = row.get("cwd") if isinstance(row.get("cwd"), str) else cwd
        message = row.get("message") if isinstance(row.get("message"), dict) else {}
        content = message.get("content")
        if row.get("type") == "assistant" and isinstance(content, list):
            ident = message.get("id") or row.get("uuid")
            text = "".join(b.get("text", "") for b in content if isinstance(b, dict) and b.get("type") == "text")
            if text.strip():
                if ident not in texts:
                    order.append(ident)
                texts[ident] = texts.get(ident, "") + text
        elif row.get("type") == "user" and isinstance(content, list):
            for block in content:
                if isinstance(block, dict) and block.get("type") == "tool_result" and block.get("is_error") is True:
                    value = block.get("content")
                    if isinstance(value, list):
                        value = "".join(b.get("text", "") for b in value if isinstance(b, dict))
                    digest = hashlib.sha256(str(value).encode()).hexdigest()
                    errors[digest] = errors.get(digest, 0) + 1
                    last_error = value
        status = row.get("attachment") if row.get("type") == "attachment" else None
        if isinstance(status, dict) and status.get("type") == "goal_status":
            if status.get("met") is True or status.get("failed"):
                goal = None
            elif isinstance(status.get("condition"), str):
                goal = status["condition"]
    result = {"session": session, "state": "found", "harness": "claude-code",
              "lastReplies": [trimmed(texts[ident], width) for ident in order[-replies:]],
              "goalCondition": trimmed(goal, 280) if goal else None,
              "toolErrors": {"count": sum(errors.values()), "repeated": max(errors.values(), default=0),
                             "last": trimmed(last_error, 200) if last_error is not None else None}}
    if workspace and cwd and Path(cwd).is_dir():
        changed = git(cwd, "status", "--porcelain")
        commits = git(cwd, "log", "-3", "--format=%h %cI %s")
        if changed is not None:
            result["workspace"] = {"changedFiles": [trimmed(line, 200) for line in changed[:20]],
                                   "changedCount": len(changed),
                                   "recentCommits": [trimmed(line, 200) for line in commits or []]}
    return result


class Briefs:
    """Briefs for breaker incidents of this body's sessions, computed once per incident."""

    def __init__(self, settings):
        if (not isinstance(settings, dict) or set(settings) - {"body", "configuration_directories"}
                or not isinstance(settings.get("configuration_directories"), list)
                or not all(isinstance(p, str) and os.path.isabs(p) for p in settings["configuration_directories"])
                or ("body" in settings and not BODY.fullmatch(str(settings["body"])))):
            raise ValueError("Invalid session brief settings")
        self.body, self.roots, self.cache = settings.get("body", ""), settings["configuration_directories"], {}

    def for_incident(self, projection):
        found = operation_key(projection.get("operation_id"))
        if found is None or found[0] not in ("", self.body):
            return None
        key = (projection["producer_id"], projection["incident_id"])
        if key not in self.cache:
            try:
                self.cache[key] = brief(self.roots, found[1])
            except (OSError, ValueError):
                self.cache[key] = {"session": found[1], "state": "unreadable"}
        return self.cache[key]
