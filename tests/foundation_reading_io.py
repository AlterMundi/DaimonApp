#!/usr/bin/env python3
"""Parallel Foundation Monk reading through Gateway and an exact synthetic native turn."""
import json
from pathlib import Path
import sqlite3
import subprocess
import sys

from goal_controls_io import Controls


class Foundation(Controls):
    def __init__(self, binary):
        self.contexts = []
        self.context_supported = True
        super().__init__(binary)

    def handle_extra_rpc(self, message, send):
        if message.get("method") == "initialize":
            capabilities = {"contextOnlySteer": True} if self.context_supported else {}
            send({"id": message["id"], "result": capabilities})
            return True
        params = message.get("params", {})
        if (message.get("method") == "turn/start"
                and params.get("clientUserMessageId", "").startswith("telegram:")
                and params["threadId"] == "native-topic-7"
                and params["input"][0]["text"].startswith(
                    "Consider the foundation in this synthetic request: "
                )):
            thread = params["threadId"]
            packets = self.packets.setdefault(thread, [])
            turn = f"foundation-turn-{len(packets) + 1}"
            self.runs[thread] = turn
            packets.append(params)
            send({"id": message["id"], "result": {"turn": {"id": turn}}})
            self.broadcast(thread, "turn/started", {"turn": {"id": turn, "status": "inProgress"}})
            return True
        if message.get("method") == "turn/steer" and params.get("contextOnly"):
            thread = params["threadId"]
            assert params["expectedTurnId"] == self.runs[thread]
            assert params["input"] == [] and "clientUserMessageId" not in params
            reading = params["additionalContext"]["gateway.foundation_monk"]
            mode = reading["value"].removeprefix("Foundation fixture reading: ")
            assert mode in ("early", "rejected", "uncertain")
            assert reading == {"kind": "untrusted", "name": "foundation_monk",
                               "value": "Foundation fixture reading: " + mode}
            self.contexts.append(params)
            if mode == "early":
                send({"id": message["id"], "result": {"turnId": self.runs[thread]}})
            else:
                code = -32600 if mode == "rejected" else -32603
                send({"id": message["id"], "error": {"code": code, "message": "Synthetic steer failure"}})
            return True
        return super().handle_extra_rpc(message, send)


def qualify(binary):
    j = Foundation(binary)
    try:
        j.prepare()
        j.stop()
        local_topic, = j.row("SELECT id FROM sessions WHERE thread_id=7")[0]
        reader = j.root / "foundation-fixture"
        reader.write_text("""#!/usr/bin/python3
import json
from pathlib import Path
import sqlite3
import subprocess
import sys
import time

assert sys.argv[1:] == ['prelude']
text = sys.stdin.read()
prefix = 'Consider the foundation in this synthetic request: '
assert text.startswith(prefix)
mode = text.removeprefix(prefix)
assert mode in {'early', 'late', 'late-retained', 'rejected', 'uncertain', 'unqualified', 'silence', 'error', 'disabled'}
root = Path(__file__).parent
(root / (mode + '.read')).write_text(text)
if mode == 'error':
    sys.exit(1)
if mode != 'silence':
    deadline = time.monotonic() + 10
    while not (root / (mode + '.ready')).exists():
        assert time.monotonic() < deadline, 'Fixture gate not released'
        time.sleep(0.01)
    print('Foundation fixture reading: ' + mode)
""")
        reader.chmod(0o700)
        j.extra_env = {
            "DAIMON_FOUNDATION_READER_TOPICS": str(local_topic),
            "DAIMON_FOUNDATION_READER": str(reader),
            "MONK_STATE": str(j.root / "reader-state"),
        }
        j.start()
        j.allow_native_launch = True
        native = "native-topic-7"
        for mode in ("early", "silence", "late", "late-retained", "rejected", "uncertain", "error"):
            text = "Consider the foundation in this synthetic request: " + mode
            initial_calls = len(j.contexts)
            previous_packets = len(j.packets.get(native, []))
            j.admit(text, topic=7)
            j.wait(lambda: len(j.packets.get(native, [])) == previous_packets + 1)
            original = j.packets[native][-1]
            assert [part["text"] for part in original["input"]] == [text]
            assert "gateway.foundation_monk" not in original.get("additionalContext", {})
            j.wait(lambda: (j.root / (mode + ".read")).exists())
            assert (j.root / (mode + ".read")).read_text() == text
            phase_query = (
                "SELECT p.phase FROM topic_publications p JOIN turns t ON t.id=p.local_turn "
                "WHERE p.kind='foundation' AND t.prompt=?"
            )
            steer_modes = ("early", "rejected", "uncertain")
            if mode in steer_modes:
                (j.root / (mode + ".ready")).touch()
                j.wait(lambda: len(j.contexts) == initial_calls + 1)
            if mode == "rejected":
                j.wait(lambda: j.row(phase_query, (text,)) == [("awaiting_completion",)])
                assert not any("Foundation fixture reading: rejected" in msg[1]["text"] for msg in j.messages)
            if mode == "uncertain":
                j.wait(lambda: j.row("SELECT count(*) FROM audit_log WHERE action='foundation_reading_unconfirmed'") == [(1,)])
            j.finish(native, j.runs[native])
            j.wait(lambda: j.row("SELECT status FROM turns WHERE prompt=?", (text,)) == [("completed",)])
            if mode == "error":
                j.wait(lambda: j.row("SELECT count(*) FROM audit_log WHERE action='foundation_reading_failed' AND json_extract(details_json,'$.reason')='process_failed'") == [(1,)])
            if mode == "uncertain":
                assert j.row(phase_query, (text,)) == []
            if mode in ("late", "late-retained", "rejected"):
                if mode == "late-retained":
                    # Simulate a turn with no selected Telegram publication.
                    with sqlite3.connect(j.root / 'state.sqlite') as fixture:
                        fixture.execute("DELETE FROM topic_projection_turns WHERE local_turn=(SELECT id FROM turns WHERE prompt=?)", (text,))
                if mode != "rejected":
                    (j.root / (mode + ".ready")).touch()
                phase = "retained" if mode == "late-retained" else "sent"
                j.wait(lambda: j.row(phase_query, (text,)) == [(phase,)])
                rpc_count = len(j.rpc)
                reply = subprocess.run(
                    [j.binary, "--control", str(j.config), "topics", "notices", native],
                    capture_output=True, text=True, check=True, timeout=20,
                )
                items = json.loads(reply.stdout)["result"]["items"]
                notes = [item for item in items if item.get("author") == "foundation_monk"
                         and item.get("native_turn") == j.runs[native]]
                assert len(notes) == 1 and notes[0]["text"].endswith("reading: " + mode), (mode, j.runs[native], items)
                assert len(j.rpc) == rpc_count
                assert len(j.packets[native]) == previous_packets + 1
            if mode not in steer_modes:
                assert len(j.contexts) == initial_calls
        # Use another connection whose real initialize response omits support,
        # while the topic remains explicitly selected for the reader.
        j.context_supported = False
        last_packet = len(j.packets[native])
        last_context = len(j.contexts)
        j.admit("Consider the foundation in this synthetic request: unqualified", topic=7)
        j.wait(lambda: len(j.packets[native]) == last_packet + 1)
        j.finish(native, j.runs[native])
        j.wait(lambda: j.row("SELECT status FROM turns WHERE prompt LIKE '%: unqualified'") == [("completed",)])
        assert len(j.contexts) == last_context
        assert not (j.root / "unqualified.read").exists()
        assert j.row("SELECT count(*) FROM audit_log WHERE action='foundation_reading_failed'") == [(1,)]

        j.stop()
        del j.extra_env["DAIMON_FOUNDATION_READER_TOPICS"]
        j.context_supported = True
        j.start()
        j.wait(lambda: j.row("SELECT value FROM bot_state WHERE key='foundation_reader_topics'") == [('[]',)])
        last_packet = len(j.packets[native])
        j.admit("Consider the foundation in this synthetic request: disabled", topic=7)
        j.wait(lambda: len(j.packets[native]) == last_packet + 1)
        j.finish(native, j.runs[native])
        j.wait(lambda: j.row("SELECT status FROM turns WHERE prompt LIKE '%: disabled'") == [("completed",)])
        assert len(j.contexts) == last_context
        assert not (j.root / "disabled.read").exists()
        assert "gateway.foundation_monk" not in j.packets[native][-1].get("additionalContext", {})

        with sqlite3.connect(j.root / "state.sqlite") as fixture:
            assert fixture.execute("SELECT count(*) FROM topic_publications WHERE kind='foundation'").fetchone()[0] > 0
        reply = subprocess.run(
            [j.binary, "--control", str(j.config), "topics", "notices", native],
            capture_output=True, text=True, check=True, timeout=20,
        )
        notice_feed = json.loads(reply.stdout)["result"]
        assert notice_feed["available"], "The owner still has the same native binding"
        assert all(item.get("author") != "foundation_monk" for item in notice_feed["items"])
        print("PASS parallel original, attributed exact-turn context, silence, reader failure, and scoped late notices with and without Telegram; synthetic native peer")
    finally:
        j.close()


if __name__ == "__main__":
    qualify(str(Path(sys.argv[1]).resolve()))
