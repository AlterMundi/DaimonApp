#!/usr/bin/env python3
"""A configured Gateway-owned Muse topic completes and resumes through MSP.

Uses isolated native Muse echo, synthetic body receipts, and no paid provider.
"""
import json
from pathlib import Path
import sys

from antigravity_foreground_io import host_cli, BEING, BODY, MANIFEST
from routing_io import Routing


def verify(binary, muse):
    journey = Routing(binary)
    try:
        journey.prepare()
        journey.stop()
        owner = journey.root / "muse-home"
        owner.mkdir()
        profile = journey.root / "muse-profile.json"
        profile.touch(mode=0o600)
        profile.write_text(json.dumps({
            "binary": muse, "home": str(owner), "model": None, "provider": "echo",
        }))
        status = journey.root / "matrix-status.py"
        fixture = journey.root / "matrix-status.json"
        host_cli(status)
        fixture.write_text(json.dumps({"being": BEING, "body": BODY, "manifest": MANIFEST}))
        worker = Path(__file__).resolve().parents[1] / "adapters/muse/gateway-worker.mjs"
        config = journey.config.read_text().replace('topic_id=7\n', 'topic_id=7\nharness="muse"\n')
        journey.config.write_text(config + f"""
[interaction.muse_foreground]
interaction_direct=true
worker_command={json.dumps(["/usr/bin/node", str(worker), "--profile", str(profile)])}
[interaction.muse_foreground.transport]
command={json.dumps(["/usr/bin/python3", str(status), str(fixture)])}
source={{kind="body",being_ref="{BEING}",embodiment_id="{BODY}"}}
timeout_seconds=5
""")
        journey.start()
        for original in ("First MSP topic exchange.", "Second MSP topic exchange."):
            journey.admit(original, topic=7)
            journey.wait(lambda: journey.has(original, 7), seconds=15)
        rows = journey.row("""
            SELECT t.status,t.native_thread_id,json_extract(i.doc,'$.native_muse_command_id'),
                   json_extract(i.doc,'$.native_input_accepted'),json_extract(i.doc,'$.native_muse_turn_id')
            FROM turns t JOIN sessions s ON s.id=t.session_id
            JOIN interaction_instructions i ON json_extract(i.doc,'$.local_turn')=t.id
            WHERE s.thread_id=7 AND t.execution_harness='muse' ORDER BY t.id
        """)
        assert len(rows) == 2 and all(
            status == "completed" and session and command and receipt == 1 and native_turn
            for status, session, command, receipt, native_turn in rows
        ), rows
        assert rows[0][1] == rows[1][1] and rows[0][2] != rows[1][2] and rows[0][4] != rows[1][4], rows
        assert journey.row("SELECT codex_thread_id FROM sessions WHERE thread_id=7") == [("native-topic-7",)]
        requests_before_rename = len(journey.rpc)
        journey.command("/rename Named Muse topic", "Telegram topic renamed.", topic=7)
        assert journey.row("SELECT session_title FROM sessions WHERE thread_id=7") == [("Named Muse topic",)]
        assert all(packet.get("method") != "thread/name/set" for packet in journey.rpc[requests_before_rename:])
        journey.command("/new", "The next message will start a fresh session", topic=7)
        assert journey.row("SELECT count(*) FROM turns WHERE execution_harness='muse'") == [(2,)]
        next_original = "Fresh MSP topic exchange."
        journey.admit(next_original, topic=7)
        journey.wait(lambda: journey.has(next_original, 7), seconds=15)
        fresh = journey.row("""
            SELECT t.native_thread_id FROM turns t JOIN sessions s ON s.id=t.session_id
            WHERE s.thread_id=7 AND t.execution_harness='muse' ORDER BY t.id
        """)
        assert len(fresh) == 3 and fresh[0] == fresh[1] and fresh[2] != fresh[1], fresh
        print("PASS Gateway receives /new without inference and opens a fresh portable native session")
    finally:
        journey.close()


if __name__ == "__main__":
    verify(str(Path(sys.argv[1]).resolve()), str(Path(sys.argv[2]).absolute()))
