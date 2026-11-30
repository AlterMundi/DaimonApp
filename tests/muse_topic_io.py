#!/usr/bin/env python3
"""A configured Gateway-owned Muse topic completes and resumes through MSP.

Uses isolated native Muse echo, synthetic body receipts, and no paid provider.
"""
import json
from pathlib import Path
import sys
from uuid import uuid4

from antigravity_foreground_io import host_cli, BEING, BODY, MANIFEST
from session_requests_io import Sessions


def verify(binary, muse):
    journey = Sessions(binary, control=True)
    try:
        journey.prepare(seed_entry=True)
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
        config = journey.config.read_text().replace(
            '[interaction]\n', '[interaction]\ntelegram_projection=true\ntelegram_entry_projection=true\n',
        ).replace('topic_id=7\n', 'topic_id=7\nharness="muse"\n')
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
        journey.wait_control_socket(journey.socket)
        telegram_text = "First MSP topic exchange from Telegram."
        update = journey.admit(telegram_text, topic=7)
        journey.wait(lambda: journey.has(telegram_text, 7), seconds=15)
        items = journey.read("input", "telegram-list", "0", "before")["result"]["items"]
        originals = [item for item in items if item["id"] == f"telegram:{update}"]
        assert len(originals) == 1 and originals[0]["preview"] == telegram_text
        assert originals[0]["portable_phase"] == "accepted"
        echoes = []

        def projected_echo():
            items = journey.read("presentation", "list", "0", "0")["result"]["items"]
            echoes[:] = [item for item in items if item.get("kind") == "worker_result"
                         and item.get("preview") == f"echo: {telegram_text}"]
            return bool(echoes)

        journey.wait(projected_echo)
        assert len(echoes) == 1
        shown = echoes[0]
        answer = journey.read("presentation", "part", shown["id"], shown["revision"], "0")["result"]
        assert answer["text"] == f"echo: {telegram_text}"
        assert answer["target"] == {"chat_id": 100, "thread_id": 7}

        workspace = journey.read("input", "workspace")["result"]
        target = next(item for item in workspace["items"] if item["audio_key"] == "100:7")
        assert target["runtime"]["harness"] == "muse"
        conversation_text = "Second MSP topic exchange from Conversation."
        original = {"id": str(uuid4()), "binding": workspace["binding"],
                    "reply": target["destination"], "text": conversation_text}
        result = journey.read("input", "submit-human", json.dumps(original))["result"]
        assert result["routing"]["target"] == {"chat_id": 100, "thread_id": 7}
        journey.wait(lambda: journey.row("""
            SELECT p.kind,p.phase FROM topic_publications p
            JOIN turns t ON t.id=p.local_turn JOIN sessions s ON s.id=t.session_id
            WHERE s.thread_id=7
              AND p.kind IN ('portable_topic_exchange','portable_topic_original')
            ORDER BY p.kind
        """) == [("portable_topic_exchange", "sent"), ("portable_topic_original", "sent")], seconds=15)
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
        print("PASS Gateway mirrors both surfaces and resumes the exact Muse session")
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
