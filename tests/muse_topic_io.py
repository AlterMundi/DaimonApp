#!/usr/bin/env python3
"""A configured Gateway-owned Muse topic completes and resumes through MSP.

Uses isolated native Muse echo, synthetic body receipts, and no paid provider.
"""
import json
from pathlib import Path
import sys

from antigravity_foreground_io import host_cli, BEING, BODY, MANIFEST
from routing_io import Routing
from session_requests_io import Sessions


def select_muse(journey, muse, topic):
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
    name = f'topic_id={topic}\n'
    config = journey.config.read_text()
    assert config.count(name) == 1
    config = config.replace(name, name + 'harness="muse"\n')
    journey.config.write_text(config + f"""
[interaction.muse_foreground]
interaction_direct=true
worker_command={json.dumps(["/usr/bin/node", str(worker), "--profile", str(profile)])}
[interaction.muse_foreground.transport]
command={json.dumps(["/usr/bin/python3", str(status), str(fixture)])}
source={{kind="body",being_ref="{BEING}",embodiment_id="{BODY}"}}
timeout_seconds=5
""")


def verify(binary, muse):
    journey = Routing(binary)
    try:
        journey.prepare()
        journey.stop()
        select_muse(journey, muse, topic=7)
        journey.start()
        for original in ("First MSP topic exchange.", "Second MSP topic exchange."):
            journey.admit(original, topic=7)
            journey.wait(lambda: journey.has(original, 7), seconds=15)
        rows = journey.row("""
            SELECT t.status,t.native_thread_id,json_extract(i.doc,'$.native_muse_command_id')
            FROM turns t JOIN sessions s ON s.id=t.session_id
            JOIN interaction_instructions i ON json_extract(i.doc,'$.local_turn')=t.id
            WHERE s.thread_id=7 AND t.execution_harness='muse' ORDER BY t.id
        """)
        assert len(rows) == 2 and all(status == "completed" and session and command for status, session, command in rows), rows
        assert rows[0][1] == rows[1][1] and rows[0][2] != rows[1][2], rows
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


def verify_attributed_request(binary, muse):
    journey = Sessions(binary, control=True)
    try:
        journey.prepare()
        journey.stop()
        select_muse(journey, muse, topic=8)
        journey.start()
        journey.wait_control_socket(journey.socket)
        journey.allow_native_launch = True
        update = journey.admit('Please consult the selected Muse topic.', topic=7)
        journey.wait(lambda: journey.row('SELECT count(*) FROM interaction_direct_parents') == [(1,)])
        ok, inputs = journey.tool(7, 'coordination_inputs', {})
        assert ok, inputs
        parent = next(item['instruction'] for item in inputs['inputs']
                      if item['original_ingress_update'] == update)
        ok, public = journey.tool(7, 'session_request', {
            'parent_instruction': parent, 'request_id': 'visible-muse-fixture',
            'selector': 'Beta', 'text': 'This fixture may not be public.',
            'report_to_topic': True,
        })
        assert ok and public['kind'] == 'topic_report_destination_unsupported', public
        assert journey.row("SELECT count(*) FROM turns WHERE execution_harness='muse'") == [(0,)]
        args = {'parent_instruction': parent, 'request_id': 'private-muse-fixture',
                'selector': 'Beta', 'text': 'Return an attributed Muse fixture result.'}
        ok, admitted = journey.tool(7, 'session_request', args)
        assert ok, admitted
        request_id = admitted['request']['id']
        helper = admitted['instruction']['id']
        journey.wait(lambda: journey.row("""
            SELECT i.phase FROM interaction_instructions i
            JOIN interaction_session_authors a ON a.input_id=i.input_id
            WHERE json_extract(a.doc,'$.kind')='session_result'
              AND json_extract(a.doc,'$.local_request')=?
        """, (request_id,)) == [('accepted',)], seconds=20)
        rows = journey.row("""
            SELECT t.status,t.execution_harness,t.native_thread_id,
                   json_extract(i.doc,'$.native_muse_command_id'),i.phase
            FROM interaction_instructions i
            JOIN turns t ON t.id=json_extract(i.doc,'$.local_turn')
            WHERE i.id=?
        """, (helper,))
        assert len(rows) == 1 and rows[0][0:2] == ('completed', 'muse') and rows[0][2] and rows[0][3], rows
        assert rows[0][4] == 'accepted', rows
        returned = journey.row("""
            SELECT d.doc,r.body,d.id
            FROM interaction_deliveries d JOIN interaction_results r ON r.id=d.result_id
            WHERE d.request_id=?
        """, (helper,))
        assert len(returned) == 1 and json.loads(returned[0][0])['internal'], returned
        assert args['text'] in returned[0][1]
        # Echo proves native delivery, not actual task completion. It returns
        # a final observation without closing the dependency.
        assert journey.row("""
            SELECT q.phase,json_extract(a.doc,'$.dependency_status'),json_extract(a.doc,'$.canonical_result')
            FROM interaction_session_requests q JOIN interaction_session_authors a
              ON json_extract(a.doc,'$.local_request')=q.id
            JOIN interaction_results r ON r.id=json_extract(a.doc,'$.canonical_result')
            WHERE q.id=? AND json_extract(a.doc,'$.kind')='session_result'
        """, (request_id,))[0][:2] == ('requested', 'progress')
        delivery = returned[0][2]
        assert journey.row('SELECT count(*) FROM interaction_public_deliveries WHERE id=?',
                           (delivery,)) == [(0,)]
        assert not journey.has('Return an attributed Muse fixture result.', 8)
        ok, repeated = journey.tool(7, 'session_request', args)
        assert ok and not repeated['new_admission'] and repeated['request']['id'] == request_id
        assert journey.row("SELECT count(*) FROM turns WHERE execution_harness='muse'") == [(1,)]
        print('PASS Gateway admits attributed work to native Muse and returns it privately exactly once')
    finally:
        journey.close()


if __name__ == "__main__":
    binary, muse = str(Path(sys.argv[1]).resolve()), str(Path(sys.argv[2]).absolute())
    verify(binary, muse)
    verify_attributed_request(binary, muse)
