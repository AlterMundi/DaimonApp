#!/usr/bin/env python3
"""A configured Gateway-owned Muse topic completes and resumes through MSP.

Uses isolated native Muse echo, synthetic body receipts, and no paid provider.
"""
import json
from pathlib import Path
import sys
import time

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


MSP_FIXTURE = r'''#!/usr/bin/node
// Synthetic Muse MSP host for Gateway journeys: no provider, no network.
const fs = require('node:fs');
const path = require('node:path');
const crypto = require('node:crypto');
const readline = require('node:readline');
const dir = __dirname;
const state = () => JSON.parse(fs.readFileSync(path.join(dir, 'mode.json'), 'utf8'));
const respond = (id, result) => console.log(JSON.stringify({jsonrpc: '2.0', id, result}));
const send = (method, params) => console.log(JSON.stringify({jsonrpc: '2.0', method, params}));
const logOf = id => path.join(dir, 'sessions', id + '.jsonl');
const record = (log, value) => fs.appendFileSync(log, JSON.stringify(value) + '\n');
const session = id => ({sessionId: id, path: logOf(id), workspaceRoot: process.cwd(), status: 'idle',
  approvalMode: {mode: 'allowAll'}});
readline.createInterface({input: process.stdin}).on('line', line => {
  const request = JSON.parse(line);
  const p = request.params || {};
  switch (request.method) {
    case 'initialize':
      return respond(request.id, {schema: {version: 1}, sessionDurability: 'durable', experimentalApi: true});
    case 'initialized': return;
    case 'account/read': return respond(request.id, {state: 'accountLogin', credentialRequired: true});
    case 'usage/refresh': {
      const now = Date.now();
      const window = {resetsAtMs: now + 3600_000, usedPercent: 6};
      fs.appendFileSync(path.join(dir, 'probes'), 'probe\n');
      return respond(request.id, {usage: {observedAtMs: now, window, weekly: window}});
    }
    case 'session/resume':
      if (!fs.existsSync(logOf(p.sessionId))) process.exit(43);
      return respond(request.id, {session: session(p.sessionId)});
    case 'session/start': {
      const id = crypto.randomUUID();
      fs.mkdirSync(path.join(dir, 'sessions'), {recursive: true});
      fs.writeFileSync(logOf(id), '');
      return respond(request.id, {session: session(id)});
    }
    case 'turn/start': {
      const turnId = p.commandId;
      const log = logOf(p.sessionId);
      const mode = state();
      fs.appendFileSync(path.join(dir, 'inputs.jsonl'), JSON.stringify({sessionId: p.sessionId, text: p.input[0].text}) + '\n');
      const run = event => record(log, {payload_type: 'runtime.session', payload: {kind: 'run', run_id: turnId, event}});
      run({kind: 'started'});
      respond(request.id, {commandId: turnId, turnId, status: 'accepted', disposition: 'started', startedNewTurn: true});
      const params = {sessionId: p.sessionId, turnId};
      send('item/completed', {...params, item: {kind: 'userMessage', turnId, text: p.input[0].text}});
      if (mode.mode === 'quota') {
        record(log, {payload_type: 'runtime.session', payload: {kind: 'task', run_id: turnId, event: {kind: 'status',
          details: {facets: [{kind: 'external_attempt', http_status: 429, error_kind: 'tier_limit'}]}}}});
        run({kind: 'terminal', terminal: 'failed'});
        return send('turn/completed', {...params, terminal: 'failed', error: {kind: 'modelError',
          message: 'API error 429 [request_id=fixture]: Subscription quota exhausted. Your usage window resets at ' + mode.reset + '. (rate_limit_error)'}});
      }
      run({kind: 'model_completed', usage: {input_tokens: mode.tokens}});
      run({kind: 'terminal', terminal: 'completed'});
      const count = fs.readFileSync(path.join(dir, 'inputs.jsonl'), 'utf8').trim().split('\n').length;
      send('item/completed', {...params, item: {kind: 'agentMessage', messagePhase: 'finalAnswer', turnId,
        text: 'Muse fixture reply ' + count + '.'}});
      return send('turn/completed', {...params, terminal: 'completed'});
    }
    default: process.exit(42);
  }
});
'''


def select_metered_muse(journey, topic, lean_tokens):
    """A Meta-shaped Muse profile served by the synthetic MSP host."""
    host = journey.root / "msp-host"
    host.mkdir()
    binary = host / "muse"
    binary.write_text(MSP_FIXTURE)
    binary.chmod(0o700)
    (host / "mode.json").write_text(json.dumps({"mode": "ok", "tokens": 500}))
    owner = journey.root / "muse-home"
    owner.mkdir()
    profile = journey.root / "muse-profile.json"
    profile.touch(mode=0o600)
    profile.write_text(json.dumps({
        "binary": str(binary), "home": str(owner), "model": "muse-wonder-1.0-contributor", "provider": "meta",
    }))
    status = journey.root / "matrix-status.py"
    fixture = journey.root / "matrix-status.json"
    host_cli(status)
    fixture.write_text(json.dumps({"being": BEING, "body": BODY, "manifest": MANIFEST}))
    worker = Path(__file__).resolve().parents[1] / "adapters/muse/gateway-worker.mjs"
    name = f'topic_id={topic}\n'
    config = journey.config.read_text()
    assert config.count(name) == 1 and config.count('max_active_workers=') == 1
    config = config.replace(name, name + 'harness="muse"\n')
    config = config.replace('max_active_workers=', f'muse_quota_resume_topics=[{topic}]\nmax_active_workers=')
    journey.config.write_text(config + f"""
[interaction.muse_foreground]
interaction_direct=true
lean_resume_tokens={lean_tokens}
worker_command={json.dumps(["/usr/bin/node", str(worker), "--profile", str(profile)])}
[interaction.muse_foreground.transport]
command={json.dumps(["/usr/bin/python3", str(status), str(fixture)])}
source={{kind="body",being_ref="{BEING}",embodiment_id="{BODY}"}}
timeout_seconds=5
[goal_recovery]
interval_seconds=5
""")
    return host


def verify_quota_resume_and_lean_start(binary):
    journey = Routing(binary)
    try:
        journey.prepare()
        journey.stop()
        host = select_metered_muse(journey, topic=7, lean_tokens=2000)
        mode = lambda **value: (host / "mode.json").write_text(json.dumps(value))
        inputs = lambda: [json.loads(line) for line in (host / "inputs.jsonl").read_text().splitlines()]
        journey.start()
        journey.admit("First metered Muse exchange.", topic=7)
        journey.wait(lambda: journey.has("Muse fixture reply 1.", 7), seconds=20)
        journey.idle()

        reset = int(time.time()) + 15
        mode(mode="quota", reset=time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(reset)))
        notice = "Muse has used up its subscription quota."
        phases = lambda: journey.row("""
            SELECT i.phase,json_extract(i.doc,'$.subscription_limit.resets_at'),
                   json_extract(i.doc,'$.quota_recovery.profile') IS NOT NULL
            FROM interaction_instructions i JOIN interaction_sources x ON x.id=i.input_id
            WHERE x.channel LIKE 'telegram:%' AND x.origin_thread=7 ORDER BY i.sequence""")
        for number, original in enumerate(("Quota refused original.", "Second refused original."), 1):
            journey.admit(original, topic=7)
            journey.wait(lambda: len(phases()) >= number + 1 and phases()[number][0] == "rejected", seconds=20)
            journey.idle()
        assert phases()[1:] == [("rejected", reset, 1)] * 2, phases()
        journey.wait(lambda: journey.has(notice, 7), seconds=10)
        notices = [m["text"] for m, _ in journey.messages if notice in m["text"]]
        assert len(notices) == 1, notices
        assert "I will try to continue it automatically once there is quota again" in notices[0], notices[0]
        assert time.strftime("%H:%M UTC", time.gmtime(reset)) in notices[0], notices[0]
        assert len(inputs()) == 3

        # After the reset the recovery tick observes the subscription and
        # continues once, quoting both refused originals as history.
        mode(mode="ok", tokens=500)
        journey.wait(lambda: len(inputs()) == 4, seconds=60)
        continued = inputs()[3]["text"]
        assert "The Muse subscription quota reset has been verified." in continued, continued
        assert "[1] Quota refused original." in continued and "[2] Second refused original." in continued
        journey.wait(lambda: journey.has("Muse fixture reply 4.", 7), seconds=20)
        journey.idle()
        assert (host / "probes").read_text().count("probe") >= 1
        time.sleep(6)
        assert len(inputs()) == 4, "one continuation per quota event"
        assert len([m for m, _ in journey.messages if notice in m["text"]]) == 1
        print("PASS Muse quota refusal is retained, noticed once and continued once after the reset")

        mode(mode="ok", tokens=5000)
        journey.admit("Grow the retained context.", topic=7)
        journey.wait(lambda: journey.has("Muse fixture reply 5.", 7), seconds=20)
        journey.idle()
        mode(mode="ok", tokens=500)
        journey.admit("Lean turn after a large context.", topic=7)
        journey.wait(lambda: journey.has("Muse fixture reply 6.", 7), seconds=20)
        journey.idle()
        journey.admit("Next turn in the lean session.", topic=7)
        journey.wait(lambda: journey.has("Muse fixture reply 7.", 7), seconds=20)
        journey.idle()
        sent = inputs()
        assert sent[5]["sessionId"] != sent[4]["sessionId"] and sent[6]["sessionId"] == sent[5]["sessionId"], sent
        assert sent[5]["text"].startswith("[Gateway continuity block sha256:"), sent[5]["text"]
        assert "Grow the retained context." in sent[5]["text"]
        assert sent[5]["text"].endswith("Lean turn after a large context."), sent[5]["text"]
        assert not sent[6]["text"].startswith("[Gateway continuity block"), sent[6]["text"]
        assert (host / "sessions" / (sent[4]["sessionId"] + ".jsonl")).exists(), "the old session is kept"
        receipts = journey.row("SELECT details_json FROM audit_log WHERE action='muse_lean_resume'")
        assert len(receipts) == 1, receipts
        receipt = json.loads(receipts[0][0])
        assert receipt["previous_native_session"] == sent[4]["sessionId"] and receipt["native_session"] == sent[5]["sessionId"]
        assert receipt["context_tokens"] == 5000 and receipt["threshold_tokens"] == 2000
        threads = journey.row("""SELECT t.native_thread_id FROM turns t JOIN sessions s ON s.id=t.session_id
            WHERE s.thread_id=7 AND t.execution_harness='muse' AND t.status='completed' ORDER BY t.id""")
        assert threads[-1] == threads[-2] != threads[-3], threads
        print("PASS Muse starts a fresh seeded native session past the context threshold and keeps the old one")
    finally:
        journey.close()


if __name__ == "__main__":
    binary, muse = str(Path(sys.argv[1]).resolve()), str(Path(sys.argv[2]).absolute())
    verify(binary, muse)
    verify_attributed_request(binary, muse)
    verify_quota_resume_and_lean_start(binary)
