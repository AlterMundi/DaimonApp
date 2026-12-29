"""Owner-local binding of Gateway client API v1.

The HTTP binding under /api/gateway/v1 serves browser and device credentials.
Owner-local adapters that already hold the paired owner's authority (for
example a host sidecar that loads the dashboard provider) use the same operation
names and the same result objects through LocalClient
(`from dashboard.gateway_local import LocalClient`). This module imports no web
framework, so loading it starts no server and installs no route.
"""

from contextlib import closing
import re
import sqlite3
import uuid


class Refusal(Exception):
    """A typed refusal; nothing was written. dashboard.home_publisher.Refusal is this class."""

    def __init__(self, status, reason):
        super().__init__(reason)
        self.status = status
        self.reason = reason

UPDATES = "daimon.gateway-original-updates/v1"
HISTORY = "daimon.gateway-history/v1"


def cursor(page, direction):
    return f"{page['revision']}:{page[direction]}:{int(page[direction + '_scan'])}"


def parse_cursor(value):
    """An opaque history cursor; ValueError when it is not one."""
    match = re.fullmatch(r"([a-f0-9]{64}):([0-9]{1,19}):(0|1)", value or "")
    if match is None or int(match[2]) >= 2**63:
        raise ValueError("Invalid history cursor")
    return match[1], int(match[2]), match[3] == "1"


def public_page(page):
    return {
        "schema": HISTORY,
        "items": page["items"],
        "pending_items": page.get("pending_items", []),
        "console_replies": page.get("console_replies", []),
        "unconfirmed_items": page.get("unconfirmed_items", []),
        "earlier": cursor(page, "before") if page["has_earlier"] else None,
        "resume": cursor(page, "after"),
        "more": page["more"],
    }


def original_id(value):
    if not isinstance(value, str) or str(uuid.UUID(value)) != value:
        raise ValueError("Invalid conversation input identity")
    return value


class LocalClient:
    """Owner-local binding of Gateway client API v1: same operations and result objects as the HTTP routes, for owner-local adapters that already hold the paired owner's authority."""

    OPERATIONS = ("original.list", "original.submit", "original.receipt", "original.lookup",
                  "original.trace", "original.updates", "topic.history", "stream.events",
                  "event.text", "file.read")

    def __init__(self, provider):
        self.provider = provider

    def readonly(self):
        return closing(sqlite3.connect("file:" + str(self.provider.receiver["db_path"]) + "?mode=ro", uri=True))

    def list(self, before=0, direction="before"):
        """original.list: one bounded page of retained originals."""
        return self.provider.conversation_inputs(before, direction)

    def submit(self, body, *, private_host_access=False):
        """original.submit: the writer behind POST /api/gateway/v1/originals.

        private_host_access keeps the provider's meaning: False (the default)
        is the ordinary `input submit`; True is `input submit-human`, which the
        paired owner's own browser session uses. An adapter keeps the value it
        used before. The journal owns idempotency. An uncertain outcome is
        resolved with receipt(), never by submitting again.
        """
        return self.provider.conversation_input_submit(body, private_host_access=private_host_access)

    def receipt(self, original):
        """original.receipt: the retained original's receipt."""
        return self.provider.conversation_input_status(original)

    def lookup(self, original):
        """original.lookup: None when no retained original has this ID.

        An ID that belongs to another human is refused; otherwise this is
        receipt(original). It reads one row and never scans history.
        """
        original = original_id(original)
        with self.readonly() as db:
            row = db.execute("SELECT human_id FROM conversation_inputs WHERE id=?", (original,)).fetchone()
        if row is None:
            return None
        if row[0] != self.provider.human:
            raise Refusal(409, "original_foreign")
        return self.receipt(original)

    def stream(self, after=0, before=None, topic=None):
        """stream.events: the paired owner's integrator stream after a sequence.

        Every original, reply and status of every topic, recorded by Gateway at
        ingest time, oldest first; resume with the returned after. With before
        (0: the newest), the page is the latest events before that sequence,
        of one of the owner's topics if it is named.
        """
        if before is None and topic is None:
            return self.provider.integrator_stream(after)
        return self.provider.integrator_stream(after, before=before, topic=topic)

    def text(self, seq):
        """event.text: {schema, seq, text}, the whole text of one event of the stream."""
        return self.provider.stream_text(seq)

    def file(self, seq, sha256):
        """file.read: (its {name, media_type, bytes, sha256}, the bytes) of one file of an event."""
        return self.provider.stream_file(seq, sha256)

    def trace(self, original):
        """original.trace: the saved routing observation of one original."""
        return self.provider.conversation_input_trace(original)

    def updates(self, original, entry, local_turn):
        """original.updates: native reply and progress items of one retained original.

        entry and local_turn come from the original's receipt (entry_binding
        and local_turn). Only rows of that local turn, in the paired owner's
        session and native thread, that name this original are read.
        """
        original = original_id(original)
        result = {"schema": UPDATES, "original": original, "turn": None, "items": []}
        if (not isinstance(entry, (list, tuple)) or len(entry) != 4
                or type(local_turn) is not int or local_turn <= 0):
            return result
        human = self.provider.human
        db = sqlite3.connect("file:" + str(self.provider.receiver["db_path"]) + "?mode=ro", uri=True)
        db.row_factory = sqlite3.Row
        with closing(db):
            turn = db.execute("""SELECT t.status,t.completed_at FROM turns t JOIN sessions s ON s.id=t.session_id
                WHERE t.id=? AND t.from_user_id=? AND s.creator_user_id=? AND t.session_id=?
                AND t.native_thread_id=?""", (local_turn, human, human, entry[2], entry[3])).fetchone()
            rows = db.execute("""SELECT m.rowid,m.text,m.native_thread,m.native_turn,m.item_id,m.phase,m.observed_at
                FROM interaction_native_messages m JOIN turns t ON t.id=m.local_turn JOIN sessions s ON s.id=t.session_id
                WHERE m.local_turn=? AND m.presentation_input=? AND t.from_user_id=? AND s.creator_user_id=?
                AND t.session_id=? AND m.native_thread=? AND s.codex_thread_id=m.native_thread AND s.force_fresh_thread=0
                AND (m.phase IN ('commentary','final_answer') OR m.phase IS NULL)
                ORDER BY m.rowid DESC LIMIT 8""", (local_turn, original, human, human, entry[2], entry[3])).fetchall()
        if turn is not None:
            result["turn"] = {"status": str(turn["status"]), "completed_at": turn["completed_at"]}
        result["items"] = [{"source": "native:" + str(row["rowid"]), "text": row["text"],
                            "native_thread": row["native_thread"], "native_turn": row["native_turn"],
                            "item": row["item_id"], "phase": row["phase"], "observed_at": row["observed_at"]}
                           for row in reversed(rows)]
        return result

    def topic_history(self, topic, before=None, **window):
        """topic.history: the same page object as GET /api/gateway/v1/topics/{topic}/history.

        before is the page's opaque earlier cursor, as on the HTTP route; other
        keywords are the provider's own window (revision, before, after, scan).
        """
        if isinstance(before, str):
            revision, position, scan = parse_cursor(before)
            window.update(revision=revision, before=position, scan=scan)
        elif before is not None:
            window["before"] = before
        return public_page(self.provider.session_view(topic, **window))
