#!/usr/bin/env python3
"""Keep one native JSONL worker and its receipts independent of its collector."""

import argparse
import asyncio
import json
import os
from pathlib import Path
import signal
import socket
import sqlite3
import stat
import struct
import time
from uuid import UUID

# Match the existing foreground JSONL worker frame bound.
FRAME_BYTES = 528_384
PROTOCOL = "daimon.resident-worker/v1"
SETTLED_JOURNAL_RETENTION = 7 * 24 * 60 * 60
# The worker's own diagnostics: the last bytes it wrote to stderr, kept private
# beside the journal so an exit without an outcome is never unexplained.
STDERR_TAIL_BYTES = 64 * 1024
STDERR_TAIL = "stderr.tail"



def prune_settled_journals(root, now):
    """Retire only the broker journals that a collector explicitly released."""
    for state in root.iterdir():
        try:
            if len(state.name) != 32 or UUID(state.name).hex != state.name:
                continue
            info = state.lstat()
            if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid():
                continue
            marker = state / "released"
            retained = marker.lstat()
            if (not stat.S_ISREG(retained.st_mode) or retained.st_uid != os.getuid()
                    or now - retained.st_mtime < SETTLED_JOURNAL_RETENTION):
                continue
            if {entry.name for entry in state.iterdir()} - {"journal.sqlite", "released", STDERR_TAIL}:
                continue
            (state / STDERR_TAIL).unlink(missing_ok=True)
            (state / "journal.sqlite").unlink(missing_ok=True)
            marker.unlink(missing_ok=True)
            state.rmdir()
        except (FileNotFoundError, ValueError):
            # Another worker may have completed the same cleanup.
            continue

def encode(document):
    return json.dumps(document, ensure_ascii=False, separators=(",", ":")).encode() + b"\n"


class ResidentWorker:
    def __init__(self, state, command, journal_bytes):
        self.state = state
        self.command = command
        self.journal_bytes = journal_bytes
        self.connected = False
        self.child = None
        self.binding = None
        self.size = 0
        self.finished = asyncio.Event()
        self.drained = asyncio.Event()
        self.failure = None
        self.stderr_tail = bytearray()
        # A retained attempt can be inspected but can never start another child.
        fd = os.open(state / "journal.sqlite", os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600)
        os.close(fd)
        self.db = sqlite3.connect(state / "journal.sqlite")
        self.db.executescript("""
            PRAGMA synchronous=FULL;
            CREATE TABLE input(seq INTEGER PRIMARY KEY, frame BLOB NOT NULL, status TEXT NOT NULL);
            CREATE TABLE output(seq INTEGER PRIMARY KEY, frame BLOB NOT NULL);
            CREATE TABLE terminal(status TEXT NOT NULL, code INTEGER);
        """)

    async def start(self):
        self.child = await asyncio.create_subprocess_exec(
            *self.command, stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.PIPE, env={}, start_new_session=True,
            limit=FRAME_BYTES + 1,
        )

    async def collect_stderr(self):
        """Keep a bounded tail; stderr never blocks or alters the native exchange."""
        try:
            while chunk := await self.child.stderr.read(8192):
                self.stderr_tail += chunk
                del self.stderr_tail[:-STDERR_TAIL_BYTES]
        except (OSError, ValueError):
            pass
        finally:
            self.write_stderr_tail()

    def write_stderr_tail(self):
        if not self.stderr_tail:
            return
        try:
            fd = os.open(self.state / STDERR_TAIL, os.O_CREAT | os.O_TRUNC | os.O_WRONLY | os.O_NOFOLLOW, 0o600)
            with os.fdopen(fd, "wb") as out:
                out.write(bytes(self.stderr_tail))
        except OSError:
            pass

    def reserve_space(self, frame):
        if self.size + len(frame) > self.journal_bytes:
            raise ValueError("worker journal bound reached")
        self.size += len(frame)

    async def collect_output(self):
        try:
            while raw := await self.child.stdout.readline():
                if len(raw) > FRAME_BYTES or not raw.endswith(b"\n"):
                    raise ValueError("invalid native worker frame")
                doc = json.loads(raw)
                if self.binding is None or any(doc.get(k) != v for k, v in self.binding.items()):
                    raise ValueError("native worker frame differs from the selected attempt")
                self.reserve_space(raw)
                with self.db:
                    self.db.execute("INSERT INTO output(frame) VALUES (?)", (raw,))
        except (OSError, ValueError, AttributeError):
            self.failure = "unconfirmed_output"
            self.terminate(signal.SIGKILL)
        finally:
            code = await self.child.wait()
            with self.db:
                self.db.execute("INSERT INTO terminal VALUES (?,?)",
                                (self.failure or "exited", code))
            self.finished.set()

    def terminate(self, reason=signal.SIGTERM):
        if self.child and self.child.returncode is None:
            try:
                os.killpg(self.child.pid, reason)
            except ProcessLookupError:
                pass

    async def submit(self, seq, doc):
        if type(seq) is not int or seq < 1 or not isinstance(doc, dict):
            raise ValueError("invalid input")
        raw = encode(doc)
        if len(raw) > FRAME_BYTES:
            raise ValueError("input exceeds native frame bound")
        existing = self.db.execute("SELECT frame,status FROM input WHERE seq=?", (seq,)).fetchone()
        if existing:
            if existing[0] != raw:
                raise ValueError("conflicting retained input")
            return {"status": existing[1]}
        expected = self.db.execute("SELECT coalesce(max(seq),0)+1 FROM input").fetchone()[0]
        if seq != expected or self.child.returncode is not None or self.finished.is_set():
            raise ValueError("input sequence unavailable")
        if self.binding is None:
            binding = {k: doc.get(k) for k in ("schema", "sessionId", "inputId")}
            if doc.get("type") != "start" or not all(isinstance(v, str) and v for v in binding.values()):
                raise ValueError("invalid native start")
            self.binding = binding
        elif doc.get("type") == "start" or any(doc.get(k) != v for k, v in self.binding.items()):
            raise ValueError("input differs from the selected attempt")
        self.reserve_space(raw)
        with self.db:
            self.db.execute("INSERT INTO input VALUES (?, ?, 'unconfirmed')", (seq, raw))
        try:
            self.child.stdin.write(raw)
            await self.child.stdin.drain()
        except (OSError, RuntimeError):
            return {"status": "unconfirmed"}
        with self.db:
            self.db.execute("UPDATE input SET status='written' WHERE seq=?", (seq,))
        return {"status": "written"}

    def inspect_input(self, seq):
        if type(seq) is not int or seq < 1:
            raise ValueError("invalid input sequence")
        row = self.db.execute("SELECT status FROM input WHERE seq=?", (seq,)).fetchone()
        return {"status": row[0] if row else "absent"}

    def input_receipt(self, after):
        if type(after) is not int or after < 0:
            raise ValueError("invalid input cursor")
        row = self.db.execute(
            "SELECT seq,frame,status FROM input WHERE seq>? ORDER BY seq LIMIT 1", (after,),
        ).fetchone()
        if row is None:
            return {"pending": True}
        seq, raw, status = row
        frame = json.loads(raw)
        # The successor needs protocol decisions and correlation IDs. Prompt,
        # correction and tool-result bodies have their own retained records.
        keys = ("type", "id", "callId", "workspace", "controller", "committed", "observeAcceptance",
                "requireWork", "targetedInterrupt", "steering", "progressStream", "liveGoalClear",
                "operationId")
        return {"seq": seq, "status": status,
                "receipt": {key: frame[key] for key in keys if key in frame}}

    def status(self):
        return {
            "protocol": PROTOCOL,
            "binding": self.binding,
            "lastOutput": self.last_cursor(),
            "finished": self.finished.is_set(),
        }

    def read(self, cursor):
        if type(cursor) is not int or cursor < 0 or cursor > self.last_cursor():
            raise ValueError("invalid output cursor")
        item = self.db.execute("SELECT seq,frame FROM output WHERE seq>? ORDER BY seq LIMIT 1",
                               (cursor,)).fetchone()
        if item:
            return {"cursor": item[0], "frame": json.loads(item[1])}
        terminal = self.db.execute("SELECT status,code FROM terminal").fetchone()
        if terminal:
            return {"terminal": {"status": terminal[0], "code": terminal[1]}}
        return {"pending": True}

    def last_cursor(self):
        return self.db.execute("SELECT coalesce(max(seq),0) FROM output").fetchone()[0]

    async def serve(self, reader, writer):
        peer = writer.get_extra_info("socket").getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12)
        _, uid, _ = struct.unpack("3i", peer)
        claimed = uid == os.getuid() and not self.connected
        if claimed:
            self.connected = True
        try:
            writer.write(encode({"attached": claimed}))
            await writer.drain()
            if not claimed:
                return
            while raw := await reader.readline():
                exit_after_reply = False
                try:
                    request = json.loads(raw)
                    operation = request.get("operation")
                    if operation == "status":
                        result = self.status()
                    elif operation == "input_status":
                        result = self.inspect_input(request.get("seq"))
                    elif operation == "input_receipt":
                        result = self.input_receipt(request.get("after"))
                    elif operation == "input":
                        result = await self.submit(request.get("seq"), request.get("frame"))
                    elif operation == "output":
                        result = self.read(request.get("after"))
                    elif operation == "abort":
                        # An explicit attempt-local abort is separate from a
                        # collector disconnect or a replacement.
                        if not self.finished.is_set():
                            self.failure = "explicit_abort"
                            self.terminate(signal.SIGKILL)
                        await self.finished.wait()
                        result = {"aborted": True}
                        exit_after_reply = True
                    elif (operation == "release" and self.finished.is_set()
                          and type(request.get("after")) is int and request["after"] == self.last_cursor()):
                        (self.state / "released").touch()
                        result = {"released": True}
                        exit_after_reply = True
                    else:
                        raise ValueError("unknown operation or undrained output")
                except (ValueError, AttributeError):
                    result = {"error": "invalid_operation"}
                writer.write(encode(result))
                await writer.drain()
                if exit_after_reply:
                    self.drained.set()
                    break
        except (OSError, ValueError):
            # Disconnect is independent of the native process and journal.
            pass
        finally:
            if claimed:
                self.connected = False
            writer.close()
            try:
                await writer.wait_closed()
            except OSError:
                pass


async def run(state, command, journal_bytes):
    state.mkdir(mode=0o700)
    info = state.lstat()
    if info.st_uid != os.getuid() or stat.S_IMODE(info.st_mode) != 0o700:
        raise ValueError("private worker state required")
    prune_settled_journals(state.parent, time.time())
    worker = ResidentWorker(state, command, journal_bytes)
    await worker.start()
    worker_socket = state / "worker.sock"
    server = await asyncio.start_unix_server(worker.serve, path=worker_socket, limit=FRAME_BYTES + 1024)
    worker_socket.chmod(0o600)
    task = asyncio.create_task(worker.collect_output())
    diagnostics = asyncio.create_task(worker.collect_stderr())
    try:
        async with server:
            await worker.drained.wait()
    finally:
        worker.terminate()
        await task
        # A descendant may still hold stderr open; never let diagnostics delay exit.
        done, _ = await asyncio.wait({diagnostics}, timeout=2)
        if not done:
            diagnostics.cancel()
            try:
                await diagnostics
            except asyncio.CancelledError:
                pass
        worker_socket.unlink(missing_ok=True)
        worker.db.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--state", type=Path, required=True)
    parser.add_argument("--journal-bytes", type=int, default=64 * 1024 * 1024)
    parser.add_argument("command", nargs=argparse.REMAINDER)
    options = parser.parse_args()
    command = options.command
    if command[:1] == ["--"]:
        command = command[1:]
    if (not command or not Path(command[0]).is_absolute()
            or not options.state.is_absolute() or options.journal_bytes < FRAME_BYTES):
        parser.error("absolute state, fixed absolute worker command, and a bounded journal are required")
    os.umask(0o077)
    asyncio.run(run(options.state, command, options.journal_bytes))


if __name__ == "__main__":
    main()
