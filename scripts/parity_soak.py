#!/usr/bin/env python3
"""Bounded synthetic parity soak for an isolated Gateway.

Starts the given Gateway binary with a private temporary state directory, a
fake Telegram Bot API and fixture native workers (no model, no network beyond
loopback), drives synthetic originals through each harness and mode, injects
faults one at a time and writes one JSON report. It reuses the IO journey
machinery in tests/ (questions_io.Journey and its subclasses): the same fake
Bot API, the same fake Codex app-server and the same portable worker protocol
the qualification journeys use. It never talks to a production Gateway,
production Telegram or any paid model.

  python3 -B scripts/parity_soak.py BINARY --smoke --report out.json
  python3 -B scripts/parity_soak.py BINARY --hours 0.5 --report out.json

See docs/parity-soak.md for the measures, the faults and what each one really
exercises. Standard library only.
"""
from __future__ import annotations

import argparse
import base64
import hashlib
import json
import logging
import logging.handlers
import os
from pathlib import Path
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
import uuid

ROOT = Path(__file__).resolve().parents[1]
TESTS = ROOT / 'tests'
SCHEMA = 'daimon-gateway.parity-soak/v1'
BEING = 'dm:being:v1:' + 'A' * 43
BODY = 'embodiment:soak-fixture'
SEED_TEXT = 'Seed the synthetic topic.'
SEED_REPLY = 'Initial goal turn delivered.'
BUDGET_MS = 250.0
CANARY_TOPIC = 11
# The Gateway's limit on configured Interaction targets (interaction.rs MAX_LOCAL_TARGETS).
MAX_TARGETS = 127
# Delivery states in which the Gateway itself says it will not deliver again.
TERMINAL_UNCERTAIN = {'kept_uncertain_never_replayed', 'publication_uncertain_not_repeated',
                      'recover_native_reply_without_replay'}

# One route per harness and mode. Claude console and Claude SDK share the
# Gateway's portable worker protocol (one claude_foreground section); the
# fixture differs in how it streams (screen snapshot plus settle versus deltas).
ROUTES = {
    'claude-sdk': {'topic': 7, 'name': 'Alpha', 'harness': 'claude', 'style': 'sdk'},
    'claude-console': {'topic': 9, 'name': 'Gamma', 'harness': 'claude', 'style': 'console'},
    'acp-qwen': {'topic': 8, 'name': 'Beta', 'harness': 'qwen', 'style': 'acp'},
    'codex': {'topic': 10, 'name': None, 'harness': 'codex', 'style': 'app-server'},
}

# What each fault really does. 'real' faults act on an actual process or socket
# boundary; 'simulated' ones are produced by the fixture at the protocol level
# and exercise the Gateway's real handling of that report.
FAULTS = {
    'worker_crash': {'route': 'claude-sdk', 'realism': 'real',
                     'what': 'the fixture worker process SIGKILLs itself after its native commit and first text'},
    'gateway_restart': {'route': 'claude-sdk', 'realism': 'real',
                        'what': 'the Gateway process is SIGKILLed during an active turn and the same binary is started again'},
    'telegram_restart': {'route': 'claude-sdk', 'realism': 'real (fake Bot API)',
                         'what': 'the fake Bot API server is shut down (connection refused) during a turn and restarted on the same port'},
    'acp_reconnect': {'route': 'acp-qwen', 'realism': 'simulated',
                      'what': 'the ACP fixture reports a dropped and re-established native connection inside its turn; the Gateway only sees the delay'},
    'quota_refusal': {'route': 'claude-sdk', 'realism': 'simulated',
                      'what': 'the worker returns not_submitted claude_account_limited before any native write; the Gateway retains and redelivers'},
    'expired_permits': {'route': 'claude-console', 'realism': 'simulated',
                        'what': 'the body-status transport reports a non-ok integrity (expired permit) for a window, then renews'},
    'deploy_rollback': {'route': 'claude-sdk', 'realism': 'real',
                        'what': 'rollout fence armed through owner control, Gateway SIGTERMed with an active turn, a candidate copy of the binary '
                                'started, cut_recovery snapshot/recover run, then rolled back to the previous binary path the same way'},
}

WORKER = r'''
import json
import os
import pathlib
import re
import signal
import sys
import time

# Synthetic native worker for the parity soak (portable worker protocol).
# argv: EVENTS_DIR PLAN_PATH ENGINE. No model, no network.
if '--observe-models' in sys.argv:
    print(json.dumps([{'value': 'opus', 'resolved': 'claude-opus-5-5'}]))
    sys.exit(0)
if '--observe-runtime' in sys.argv:
    print('{}')
    sys.exit(0)
events, plan_path, engine = pathlib.Path(sys.argv[1]), pathlib.Path(sys.argv[2]), sys.argv[3]
raw = sys.stdin.readline()
packet = json.loads(raw)
ids = {key: packet[key] for key in ('schema', 'inputId', 'sessionId')}
text = packet.get('text') or ''
match = re.search(r'soak:([0-9a-f]{12})', text)
key = match.group(1) if match else 'unkeyed'
try:
    plan = json.loads(plan_path.read_text()).get(key, {})
except (OSError, ValueError):
    plan = {}
log = events / (key + '.jsonl')


def event(kind, **fields):
    with log.open('a') as stream:
        stream.write(json.dumps({'t': time.monotonic(), 'kind': kind, 'pid': os.getpid(),
                                 'input': packet['inputId'], **fields}) + '\n')


def emit(frame):
    print(json.dumps(dict(ids, **frame)), flush=True)


# A native session remembers what it was asked. A Gateway recovery prompt
# (no soak key of its own) resumes the session and answers the original that
# session already holds, as a real native session would. It is a continuation,
# not a second commit of that original.
continuation = False
if key == 'unkeyed' and engine == 'claude' and packet.get('resume'):
    memory = events / ('native-' + packet['resume']['sessionId'] + '.json')
    if memory.exists():
        key = json.loads(memory.read_text())['key']
        log = events / (key + '.jsonl')
        continuation = True
        try:
            plan = json.loads(plan_path.read_text()).get(key, {})
        except (OSError, ValueError):
            plan = {}
previous = sum(1 for line in log.read_text().splitlines() if '"received"' in line) if log.exists() else 0
event('continuation_received' if continuation else 'received', engine=engine, attempt=previous + 1)
steps = ['ok'] if continuation else (plan.get('steps') or ['ok'])
step = steps[min(previous, len(steps) - 1)]
if step not in ('ok', 'crash_after_commit', 'acp_reconnect', 'hold'):
    outcome = {'phase': 'not_submitted', 'reason': step}
    if step == 'claude_account_limited':
        outcome['nextAccountReset'] = int(time.time() * 1000) + int(plan.get('reset_ms', 1000))
    event('refused', reason=step)
    emit({'type': 'outcome', 'outcome': outcome})
    sys.exit(0)
if engine == 'claude':
    resume = packet.get('resume')
    native = resume['sessionId'] if resume else packet.get('freshNativeSessionId', packet['sessionId'])
else:
    resume = packet.get('resume')
    native = resume or packet['sessionId']
prepared = {'type': 'prepare_submission', 'nativeSessionId': native, 'workspace': packet.get('workspace'),
            'inputAcceptance': True, 'progressStream': True}
if engine == 'claude':
    prepared['sessionScope'] = 'a' * 64
emit(prepared)
decision = json.loads(sys.stdin.readline())
if not decision.get('committed'):
    event('not_committed')
    sys.exit(0)
event('continued' if continuation else 'committed', native=native)
if engine == 'claude' and not continuation:
    (events / ('native-' + native + '.json')).write_text(json.dumps({'key': key}))
if decision.get('observeAcceptance'):
    emit({'type': 'input_accepted', 'nativeSessionId': native})
style = plan.get('style', 'sdk')
chunks = plan.get('chunks', 3)
gap = plan.get('gap', 0.15)
time.sleep(plan.get('think', 0.2))
streamed = bool(decision.get('progressStream'))
first = True


def first_text():
    global first
    if first:
        event('first_text', streamed=streamed)
        first = False


if streamed:
    if style == 'console':
        # A console worker publishes screen snapshots, not token deltas.
        first_text()
        emit({'type': 'native_progress', 'progress': {'kind': 'draft', 'text': 'soak:' + key + ' partial screen'}})
    else:
        for index in range(chunks):
            first_text()
            emit({'type': 'native_progress', 'progress': {'kind': 'draft', 'text': ('soak:' + key + ' partial ' if index == 0 else '') + 'chunk%d ' % index}})
            time.sleep(gap)
if step == 'crash_after_commit':
    event('crash')
    os.kill(os.getpid(), signal.SIGKILL)
if step == 'acp_reconnect':
    event('acp_disconnect')
    time.sleep(plan.get('reconnect', 1.0))
    event('acp_reconnected', native=native)
if step == 'hold':
    release = pathlib.Path(plan['release'])
    deadline = time.monotonic() + plan.get('hold_max', 60)
    event('holding')
    while not release.exists() and time.monotonic() < deadline:
        time.sleep(0.05)
if style == 'console':
    time.sleep(plan.get('settle', 1.0))
reply = 'soak:' + key + ' final ' + plan.get('body', 'complete reply')
first_text()
event('terminal')
emit({'type': 'outcome', 'outcome': {'phase': 'completed', 'sessionId': native, 'text': reply}})
'''

BODY_HOST = r'''
import json
import pathlib
import sys
assert sys.argv[1:] == ['--body-status']
expired = pathlib.Path(__file__).with_name('permit-expired').exists()
print(json.dumps({'schema': 'dm.runtime.status/v1', 'integrity': 'expired' if expired else 'ok',
                  'being_ref': @BEING@, 'manifest_hash': 'a' * 64,
                  'local_origin': {'embodiment_id': @BODY@, 'incarnation_id': 'soak'}}))
'''


def percentile(values, fraction):
    if not values:
        return None
    ordered = sorted(values)
    index = min(len(ordered) - 1, max(0, int(round(fraction * (len(ordered) - 1)))))
    return round(ordered[index] * 1000.0, 1)


def summary(values):
    return {'n': len(values), 'p50_ms': percentile(values, .50), 'p95_ms': percentile(values, .95),
            'p99_ms': percentile(values, .99)}


def sha256(path):
    digest = hashlib.sha256()
    with open(path, 'rb') as stream:
        for block in iter(lambda: stream.read(1 << 20), b''):
            digest.update(block)
    return digest.hexdigest()


def tree_bytes(root):
    total = 0
    for base, _, names in os.walk(root):
        for name in names:
            try:
                total += os.lstat(os.path.join(base, name)).st_size
            except OSError:
                pass
    return total


def disk_floor(path, percent, absolute_gb):
    usage = shutil.disk_usage(path)
    floor = min(usage.total * percent / 100.0, absolute_gb * 2**30)
    return usage.free, floor


class Counting(list):
    """Fake Bot API method log that counts instead of retaining every call."""

    def __init__(self):
        super().__init__()
        self.counts = {}

    def append(self, method):
        self.counts[method] = self.counts.get(method, 0) + 1

    def __contains__(self, method):
        return method in self.counts


class Original:
    def __init__(self, route, key, update, sent, fault=None, cold=False):
        self.route, self.key, self.update, self.sent = route, key, update, sent
        self.fault, self.cold = fault, cold
        self.ingress = None
        self.first_visible = None       # first visible text of this original
        self.first_status = None        # first visible non-reply status in its topic
        self.complete_visible = None    # the full final reply visible
        self.statuses = []
        self.settled = None
        self.outcome = None
        self.delivery = None
        self.events = []
        self.violations = []


def build_journey_class():
    sys.path.insert(0, str(TESTS))
    from conversation_routing_io import CanonicalRouting  # noqa: E402  (reused IO machinery)

    class SoakJourney(CanonicalRouting):
        """The canonical isolated Gateway journey with soak instrumentation."""

        def __init__(self, binary, soak):
            self.soak = soak
            super().__init__(binary)
            self.telegram_methods = Counting()
            self.before_poll_reply = soak.on_poll
            self.before_send_message_reply = soak.on_send
            # The lease of a live but silent instance (production: 120 s). A
            # Gateway that takes over from a holder whose process exited does
            # not wait for it; the default keeps the production value.
            self.extra_env = {'TELECODEX_INSTANCE_STALE_SECONDS': str(int(soak.args.instance_stale))}

        def observed_draft(self, payload):
            self.soak.on_draft(payload)
            return True

        def handle_extra_rpc(self, message, send):
            if self.soak.codex_rpc(message, send):
                return True
            return super().handle_extra_rpc(message, send)

        def start(self):
            env = {'PATH': '/usr/bin:/bin', 'HOME': str(self.root), 'CODEX_HOME': str(self.root / 'codex-home'),
                   'LANG': 'C.UTF-8', 'RUST_LOG': 'warn'}
            env.update(self.extra_env)
            self.process = subprocess.Popen([self.binary, str(self.config)], cwd=self.root, env=env,
                                            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
            self.soak.gateway_started(self.process)

        def stop(self, sig=signal.SIGINT, timeout=20):
            process, self.process = self.process, None
            if process is None:
                return None
            if process.poll() is None:
                process.send_signal(sig)
                try:
                    process.wait(timeout=timeout)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait(timeout=10)
            return process.returncode

        def restart_telegram(self, down_seconds):
            handler, port = self.telegram.RequestHandlerClass, self.telegram.server_port
            self.telegram.shutdown()
            self.telegram.server_close()
            time.sleep(down_seconds)
            import http.server
            deadline = time.monotonic() + 10
            while True:
                try:
                    self.telegram = http.server.ThreadingHTTPServer(('127.0.0.1', port), handler)
                    break
                except OSError:
                    if time.monotonic() > deadline:
                        raise
                    time.sleep(.1)
            threading.Thread(target=self.telegram.serve_forever, daemon=True).start()

    return SoakJourney


class Soak:
    def __init__(self, args):
        self.args = args
        self.lock = threading.RLock()
        self.originals = {}
        self.by_update = {}
        self.inflight = {}
        self.done = []
        self.faults = []
        self.writes = 0
        self.direct = {}
        self.stop_reason = None
        self.started = time.monotonic()
        self.cold_routes = set(ROUTES)
        self.codex_turns = {}
        self.exhausted = set()
        self.gateway_generation = 0
        parent = Path(args.state_parent).resolve() if args.state_parent else Path(tempfile.gettempdir())
        parent.mkdir(parents=True, exist_ok=True)
        tempfile.tempdir = str(parent)
        self.parent = parent
        self.journey = build_journey_class()(str(Path(args.binary).resolve()), self)
        self.root = self.journey.root
        self.events = self.root / 'soak-events'
        self.events.mkdir(mode=0o700)
        self.plan_path = self.root / 'soak-plan.json'
        self.plan = {}
        self.plan_path.write_text('{}')
        self.logs = self.root / 'logs'
        self.logs.mkdir(mode=0o700)
        self.log = self.rotating('soak', 'soak.log')
        self.gateway_log = self.rotating('gateway', 'gateway.log')

    # ------------------------------------------------------------ logging
    def rotating(self, name, filename):
        logger = logging.getLogger(f'parity-soak.{name}.{id(self)}')
        logger.setLevel(logging.INFO)
        logger.propagate = False
        handler = logging.handlers.RotatingFileHandler(self.logs / filename, maxBytes=self.args.log_max_bytes,
                                                       backupCount=self.args.log_backups)
        handler.setFormatter(logging.Formatter('%(asctime)s %(message)s'))
        logger.addHandler(handler)
        return logger

    def note(self, message, **fields):
        self.log.info(message + (' ' + json.dumps(fields, sort_keys=True, default=str) if fields else ''))
        self.count_write()
        if self.args.verbose:
            print(f'[{time.monotonic() - self.started:7.1f}s] {message} {fields if fields else ""}', flush=True)

    def count_write(self, n=1):
        with self.lock:
            self.writes += n

    def restart_gateway(self, sig, binary=None, limit=90.0):
        """Stop the Gateway with sig and start it again (optionally another binary path).

        After an abrupt stop the journal's instance lease stays held until it is
        stale; like systemd's Restart=, starts are retried until one serves."""
        j = self.journey
        began = time.monotonic()
        code = j.stop(sig)
        if binary:
            j.binary = str(binary)
        attempts = 0
        while True:
            attempts += 1
            j.start()
            try:
                j.wait_control_socket(j.socket)
                break
            except AssertionError:
                j.process = None
                if time.monotonic() - began > limit:
                    raise
                time.sleep(1.0)
        return {'stop_signal': signal.Signals(sig).name, 'exit': code, 'start_attempts': attempts,
                'serving_after_s': round(time.monotonic() - began, 2)}

    def gateway_started(self, process):
        self.gateway_generation += 1
        self.cold_routes = set(ROUTES)
        for stream in (process.stdout, process.stderr):
            threading.Thread(target=self.drain, args=(stream,), daemon=True).start()

    def drain(self, stream):
        for line in stream:
            self.gateway_log.info(line.rstrip().replace('synthetic-question-token', '[redacted]'))

    # ------------------------------------------------------------ fake Bot API hooks
    def on_poll(self, result):
        now = time.monotonic()
        with self.lock:
            for update in result:
                original = self.by_update.get(update.get('update_id'))
                if original and original.ingress is None:
                    original.ingress = now

    def visible(self, payload, draft):
        now = time.monotonic()
        text = payload.get('text') or ''
        topic = payload.get('message_thread_id')
        self.count_write()
        with self.lock:
            original = None
            if 'soak:' in text:
                # A reply names its original; a late one is attributed even after settling.
                original = self.originals.get(text.split('soak:', 1)[1][:12])
            if original is None:
                original = self.inflight.get(topic)
            if original is None:
                return
            if 'soak:' + original.key in text:
                if original.first_visible is None:
                    original.first_visible = now
                if not draft and 'soak:' + original.key + ' final' in text and self.final_text(original) in text:
                    if original.complete_visible is None:
                        original.complete_visible = now
            elif not draft and 'soak:' not in text:
                if original.first_status is None:
                    original.first_status = now
                if len(original.statuses) < 5:
                    original.statuses.append(text[:160])

    def on_send(self, payload):
        self.visible(payload, draft=False)
        return None

    def on_draft(self, payload):
        self.visible(payload, draft=True)

    def final_text(self, original):
        return 'soak:' + original.key + ' final ' + self.plan.get(original.key, {}).get('body', 'complete reply')

    # ------------------------------------------------------------ Codex app-server fixture
    def codex_rpc(self, message, send):
        if message.get('method') != 'turn/start':
            return False
        params = message.get('params', {})
        text = '\n'.join(part.get('text', '') for part in params.get('input', []))
        if 'soak:' not in text:
            return False
        key = text.split('soak:', 1)[1][:12]
        thread = params['threadId']
        plan = self.plan.get(key, {})
        with self.lock:
            self.codex_turns[key] = self.codex_turns.get(key, 0) + 1
            turn = f'soak-turn-{key}-{self.codex_turns[key]}'
        self.event(key, 'received', engine='codex', attempt=self.codex_turns[key])
        send({'id': message['id'], 'result': {'turn': {'id': turn}}})
        self.event(key, 'committed', native=thread)
        self.journey.broadcast(thread, 'turn/started', {'turn': {'id': turn, 'status': 'inProgress'}})

        def run():
            time.sleep(plan.get('think', .2))
            self.event(key, 'first_text', streamed=True)
            self.journey.broadcast(thread, 'item/completed', {'turnId': turn, 'item': {
                'id': turn + '-progress', 'type': 'agentMessage', 'phase': 'commentary',
                'text': 'soak:' + key + ' partial'}})
            time.sleep(plan.get('gap', .15) * plan.get('chunks', 3))
            self.event(key, 'terminal')
            self.journey.broadcast(thread, 'item/completed', {'turnId': turn, 'item': {
                'id': turn + '-final', 'type': 'agentMessage', 'phase': 'final_answer',
                'text': 'soak:' + key + ' final ' + plan.get('body', 'complete reply')}})
            self.journey.broadcast(thread, 'turn/completed', {'turn': {'id': turn, 'status': 'completed'}})
        threading.Thread(target=run, daemon=True).start()
        return True

    def event(self, key, kind, **fields):
        with self.lock, (self.events / (key + '.jsonl')).open('a') as stream:
            stream.write(json.dumps({'t': time.monotonic(), 'kind': kind, 'pid': os.getpid(), **fields}) + '\n')

    def read_events(self, key):
        path = self.events / (key + '.jsonl')
        try:
            return [json.loads(line) for line in path.read_text().splitlines() if line.strip()]
        except (OSError, ValueError):
            return []

    # ------------------------------------------------------------ setup
    def configure(self):
        j = self.journey
        j.start()
        # Every topic is bound to a session first (an unbound topic is not served).
        # Each fault gets its own fresh topic so one fault never colours another.
        self.fault_topics = {}
        next_topic = 100
        for index in range(self.fault_slots()):
            kind = self.args.faults[index % len(self.args.faults)]
            self.fault_topics.setdefault(kind, []).append(next_topic)
            next_topic += 1
        topics = [1] + [route['topic'] for route in ROUTES.values()] + \
            [topic for kind in self.fault_topics for topic in self.fault_topics[kind]] + \
            ([CANARY_TOPIC] if self.args.canary else [])
        for topic in topics:
            j.admit(SEED_TEXT, topic=topic)
        j.wait(lambda: all(j.has(SEED_REPLY, topic) for topic in topics), seconds=60 + 2 * len(topics))
        j.idle()
        j.stop()
        worker = self.root / 'soak-worker.py'
        worker.write_text(WORKER)
        host = self.root / 'soak-body.py'
        host.write_text(BODY_HOST.replace('@BEING@', repr(BEING)).replace('@BODY@', repr(BODY)))
        self.permit_flag = self.root / 'permit-expired'
        python = sys.executable
        config = j.config.read_text().replace('[telegram]\n', '[telegram]\nuse_message_drafts=true\n', 1)
        for name, route in ROUTES.items():
            if route['name']:
                config += f'[[interaction.targets]]\nname="{route["name"]}"\ntopic_id={route["topic"]}\nharness="{route["harness"]}"\n'
        for kind, fault_topics in self.fault_topics.items():
            harness = ROUTES[FAULTS[kind]['route']]['harness']
            for topic in fault_topics:
                if harness != 'codex':
                    config += f'[[interaction.targets]]\nname="Fault{topic}"\ntopic_id={topic}\nharness="{harness}"\n'
        transport = (f'command={json.dumps([python, str(host)])}\n'
                     f'source={{kind="body",being_ref="{BEING}",embodiment_id="{BODY}"}}\ntimeout_seconds=5\n')
        config += '[interaction.original_delivery]\ninterval_seconds=5\n'
        for engine in ('claude', 'qwen'):
            command = [python, '-B', str(worker), str(self.events), str(self.plan_path), engine]
            config += (f'[interaction.{engine}_foreground]\nworker_command={json.dumps(command)}\ninteraction_direct=true\n'
                       f'[interaction.{engine}_foreground.transport]\n{transport}')
        if self.args.canary:
            config += self.canary_config(python)
        j.config.write_text(config)
        j.routing = True
        self.releases = self.root / 'releases'
        for release in ('previous', 'candidate'):
            (self.releases / release).mkdir(parents=True)
            # The executable name selects the embedded-Telegram mode the fixture uses.
            shutil.copy2(j.binary, self.releases / release / 'telecodex')
        j.binary = str(self.releases / 'previous' / 'telecodex')
        j.start()
        j.wait_control_socket(j.socket)
        self.note('configured', root=str(self.root), routes=list(ROUTES))

    def fault_slots(self):
        if not self.args.faults:
            return 0
        if self.args.smoke:
            return len(self.args.faults)
        planned = int(self.args.hours * 3600 // max(1.0, self.args.fault_every)) + 1
        # Every non-Codex fault topic is an Interaction target; the Gateway
        # refuses a profile with more than MAX_TARGETS of them.
        room = MAX_TARGETS - sum(1 for route in ROUTES.values() if route['name']) - (1 if self.args.canary else 0)
        return min(self.args.fault_pool, room, max(planned, len(self.args.faults)))

    def canary_config(self, python):
        worker = ROOT / 'deploy' / 'daimon-deploy' / 'canary_worker.py'
        slot = self.args.canary_slot
        return (f'[[interaction.targets]]\nname="Canary"\ntopic_id={CANARY_TOPIC}\nharness="{slot}"\n'
                f'[interaction.{slot}_foreground]\nworker_command={json.dumps([python, "-B", str(worker)])}\n'
                f'interaction_direct=true\n[interaction.{slot}_foreground.transport]\n'
                f'command={json.dumps([python, str(self.root / "soak-body.py")])}\n'
                f'source={{kind="body",being_ref="{BEING}",embodiment_id="{BODY}"}}\ntimeout_seconds=5\n')

    # ------------------------------------------------------------ originals
    def send(self, route, plan=None, fault=None, topic=None):
        key = uuid.uuid4().hex[:12]
        entry = {'style': ROUTES[route]['style'], **(plan or {})}
        with self.lock:
            self.plan[key] = entry
            temporary = self.plan_path.with_suffix('.tmp')
            temporary.write_text(json.dumps(self.plan))
            os.replace(temporary, self.plan_path)
            cold = route in self.cold_routes
            self.cold_routes.discard(route)
            topic = topic or ROUTES[route]['topic']
            update = self.journey.admit(f'Soak original soak:{key} on {route}.', topic=topic)
            original = Original(route, key, update, time.monotonic(), fault=fault, cold=cold)
            original.topic = topic
            original.deadline = self.args.steady_seconds if fault is None else self.args.settle_seconds
            self.originals[key] = original
            self.by_update[update] = original
            self.inflight[topic] = original
        self.count_write(2)
        return original

    def instruction(self, original):
        try:
            rows = self.journey.row(
                'SELECT i.id FROM interaction_instructions i JOIN interaction_sources s ON s.id=i.input_id '
                'WHERE s.update_id=? ORDER BY i.rowid', (original.update,))
        except Exception:  # noqa: BLE001 - a busy journal is read again at the next settle
            return None
        return rows[0][0] if rows else None

    def check(self, original, deadline, grace):
        """Settle one original. Returns True when it is settled.

        A reply settles at once. A status-only original settles early only when
        the Gateway itself declares it terminally uncertain (never replayed) and
        it was watched for replays for 'grace' seconds; otherwise it gets the
        whole deadline to be delivered."""
        now = time.monotonic()
        events = self.read_events(original.key)
        terminal = any(e['kind'] == 'terminal' for e in events)
        if original.complete_visible is not None and terminal:
            original.outcome = 'complete'
        elif original.complete_visible is None and original.first_status is not None \
                and now - original.first_status >= grace and self.terminally_uncertain(original, now):
            original.outcome = 'status_only'
        elif now - original.sent >= deadline:
            original.outcome = 'complete' if original.complete_visible is not None else \
                'status_only' if original.first_status is not None else 'nothing_visible'
        else:
            return False
        original.settled = now
        original.events = events
        ident = self.instruction(original)
        if ident:
            try:
                original.delivery = self.journey.read('input', 'delivery', ident)['result']
            except (AssertionError, KeyError, ValueError, subprocess.SubprocessError) as error:
                original.delivery = {'unavailable': str(error)[:200]}
        self.judge(original)
        with self.lock:
            if self.inflight.get(original.topic) is original:
                del self.inflight[original.topic]
            self.done.append(original)
            self.by_update.pop(original.update, None)
            if original.fault is None:
                self.plan.pop(original.key, None)
        if original.fault is None:
            # Keep only the measures of ordinary originals; a long soak stays small in memory.
            original.measures = self.latencies(original)
            original.events = [e for e in events if e['kind'] == 'committed']
            try:
                (self.events / (original.key + '.jsonl')).unlink()
            except OSError:
                pass
        self.note('settled', key=original.key, route=original.route, fault=original.fault, cold=original.cold,
                  outcome=original.outcome, violations=original.violations,
                  ms={k: round(v * 1000, 1) for k, v in self.latencies(original).items()},
                  statuses=original.statuses)
        return True

    def terminally_uncertain(self, original, now):
        if now - getattr(original, 'polled', 0) < 2.0:
            return False
        original.polled = now
        ident = self.instruction(original)
        if not ident:
            return False
        try:
            delivery = self.journey.read('input', 'delivery', ident)['result']
        except (AssertionError, KeyError, ValueError, subprocess.SubprocessError):
            return False
        # 'none' without a visible reply: the Gateway has nothing further to do.
        return delivery.get('next_action') in TERMINAL_UNCERTAIN or delivery.get('next_action') == 'none'

    def judge(self, original):
        commits = sum(1 for e in original.events if e['kind'] == 'committed')
        if commits > 1:
            original.violations.append('unsafe_replay')
        delivery = original.delivery or {}
        # Lost: the Gateway holds no record of the original at all. A retained
        # original that shows nothing is reported as no_visible_status_or_reply.
        try:
            recorded = bool(self.journey.row('SELECT 1 FROM incoming_updates WHERE update_id=?', (original.update,)))
        except Exception:  # noqa: BLE001 - an unreadable journal is not evidence of loss
            recorded = True
        retained = (delivery.get('reception') or {}).get('retained')
        if not recorded or retained is False:
            original.violations.append('lost_original')
        published = (delivery.get('publication') or {}).get('state') == 'published'
        if published and delivery.get('next_action') == 'none' and original.complete_visible is None:
            original.violations.append('partial_marked_complete')
        if original.complete_visible is not None and not any(e['kind'] == 'terminal' for e in original.events):
            original.violations.append('reply_without_native_terminal')
        if original.complete_visible is None and original.first_status is None:
            original.violations.append('no_visible_status_or_reply')

    def latencies(self, original):
        if getattr(original, 'measures', None) is not None and original.complete_visible is not None:
            return original.measures
        e = {}
        for item in original.events:
            e.setdefault(item['kind'], item['t'])
        out = {}
        if original.ingress is not None and 'committed' in e:
            out['ingress_to_native_admission'] = e['committed'] - original.ingress
        if 'first_text' in e and original.first_visible is not None:
            out['native_first_text_to_first_visible_text'] = original.first_visible - e['first_text']
        if 'terminal' in e and original.complete_visible is not None:
            out['native_terminal_to_complete_reply_visible'] = original.complete_visible - e['terminal']
        return out

    # ------------------------------------------------------------ direct native baseline
    def direct_portable(self, route, runs):
        """The same fixture worker driven directly over its own pipe, no Gateway."""
        engine = ROUTES[route]['harness']
        worker = self.root / 'soak-worker.py'
        samples = {'cold': {}, 'warm': {}}
        for index in range(runs):
            key = uuid.uuid4().hex[:12]
            with self.lock:
                self.plan[key] = {'style': ROUTES[route]['style']}
                self.plan_path.write_text(json.dumps(self.plan))
            session = str(uuid.uuid4())
            packet = {'schema': 'soak-direct/v1', 'inputId': str(uuid.uuid4()), 'sessionId': session,
                      'freshNativeSessionId': session, 'text': f'soak:{key} direct', 'workspace': str(self.root)}
            start = time.monotonic()
            process = subprocess.Popen([sys.executable, '-B', str(worker), str(self.events), str(self.plan_path), engine],
                                       stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
            process.stdin.write(json.dumps(packet) + '\n')
            process.stdin.flush()
            read = {}
            for line in process.stdout:
                frame = json.loads(line)
                now = time.monotonic()
                if frame['type'] == 'prepare_submission':
                    process.stdin.write(json.dumps({'type': 'submission_decision', 'committed': True,
                                                    'observeAcceptance': True, 'progressStream': True}) + '\n')
                    process.stdin.flush()
                elif frame['type'] == 'native_progress':
                    read.setdefault('first_text', now)
                elif frame['type'] == 'outcome':
                    read.setdefault('first_text', now)
                    read['terminal'] = now
                    break
            process.wait(timeout=30)
            events = {}
            for item in self.read_events(key):
                events.setdefault(item['kind'], item['t'])
            (self.events / (key + '.jsonl')).unlink(missing_ok=True)
            bucket = samples['cold' if index == 0 else 'warm']
            bucket.setdefault('ingress_to_native_admission', []).append(events['committed'] - start)
            bucket.setdefault('native_first_text_to_first_visible_text', []).append(read['first_text'] - events['first_text'])
            bucket.setdefault('native_terminal_to_complete_reply_visible', []).append(read['terminal'] - events['terminal'])
        return samples

    def direct_codex(self, runs):
        """The same fake app-server read by a direct WebSocket client, no Gateway."""
        samples = {'cold': {}, 'warm': {}}
        for index in range(runs):
            key = uuid.uuid4().hex[:12]
            with self.lock:
                self.plan[key] = {'style': 'app-server'}
            sock = socket.create_connection(self.journey.native.server_address, timeout=20)
            start = time.monotonic()
            nonce = base64.b64encode(os.urandom(16))
            sock.sendall(b'GET / HTTP/1.1\r\nHost: soak\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n'
                         b'Sec-WebSocket-Key: ' + nonce + b'\r\nSec-WebSocket-Version: 13\r\n\r\n')
            stream = sock.makefile('rb')
            while stream.readline() not in (b'\r\n', b''):
                pass

            def send(value):
                data = json.dumps(value).encode()
                mask = os.urandom(4)
                head = bytes([129, 128 | len(data)]) if len(data) < 126 else bytes([129, 254]) + struct.pack('!H', len(data))
                sock.sendall(head + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(data)))

            def receive():
                head = stream.read(2)
                size = head[1] & 127
                if size == 126:
                    size = struct.unpack('!H', stream.read(2))[0]
                elif size == 127:
                    size = struct.unpack('!Q', stream.read(8))[0]
                return json.loads(stream.read(size))
            send({'id': 1, 'method': 'initialize', 'params': {}})
            receive()
            send({'id': 2, 'method': 'thread/start', 'params': {}})
            reply = receive()
            while reply.get('id') != 2:
                reply = receive()
            thread = reply['result']['thread']['id']
            send({'id': 3, 'method': 'turn/start', 'params': {'threadId': thread, 'input': [
                {'type': 'text', 'text': f'soak:{key} direct'}]}})
            read = {}
            while 'terminal' not in read:
                frame = receive()
                now = time.monotonic()
                if frame.get('method') == 'item/completed':
                    read.setdefault('first_text', now)
                    if frame['params']['item'].get('phase') == 'final_answer':
                        read['terminal'] = now
            sock.close()
            events = {}
            for item in self.read_events(key):
                events.setdefault(item['kind'], item['t'])
            (self.events / (key + '.jsonl')).unlink(missing_ok=True)
            bucket = samples['cold' if index == 0 else 'warm']
            bucket.setdefault('ingress_to_native_admission', []).append(events['committed'] - start)
            bucket.setdefault('native_first_text_to_first_visible_text', []).append(read['first_text'] - events['first_text'])
            bucket.setdefault('native_terminal_to_complete_reply_visible', []).append(read['terminal'] - events['terminal'])
        return samples

    def measure_direct(self, runs):
        for route, spec in ROUTES.items():
            samples = self.direct_codex(runs) if spec['harness'] == 'codex' else self.direct_portable(route, runs)
            target = self.direct.setdefault(route, {'cold': {}, 'warm': {}})
            for condition, metrics in samples.items():
                for metric, values in metrics.items():
                    target[condition].setdefault(metric, []).extend(values)
        self.note('direct baseline measured', runs=runs)

    # ------------------------------------------------------------ bounds
    def bounded(self):
        """Returns a stop reason, or None while every bound holds."""
        args = self.args
        if time.monotonic() - self.started >= args.hours * 3600:
            return 'duration'
        if self.writes >= args.max_writes:
            return 'max_writes'
        if len(self.originals) >= args.max_originals:
            return 'max_originals'
        free, floor = disk_floor(self.root, args.disk_floor_percent, args.disk_floor_gb)
        if free < floor:
            return 'disk_floor'
        if tree_bytes(self.root) > args.max_state_mb * 2**20:
            return 'max_state'
        if self.journey.process is None or self.journey.process.poll() is not None:
            return 'gateway_exited'
        return None

    def settle_all(self, deadline=None, grace=None):
        grace = grace or self.args.status_grace
        for original in list(self.inflight.values()):
            self.check(original, min(deadline, original.deadline) if deadline else original.deadline, grace)

    def wait_settled(self, original, seconds=None):
        seconds = seconds or self.args.settle_seconds
        limit = time.monotonic() + seconds + 5
        while original.outcome is None and time.monotonic() < limit:
            self.settle_all()
            if original.outcome is None:
                self.check(original, seconds, self.args.status_grace)
            time.sleep(.05)
        return original

    def wait_event(self, original, kind, seconds=30):
        limit = time.monotonic() + seconds
        while time.monotonic() < limit:
            if any(e['kind'] == kind for e in self.read_events(original.key)):
                return True
            time.sleep(.03)
        return False

    # ------------------------------------------------------------ faults
    def inject(self, kind):
        spec = FAULTS[kind]
        route = spec['route']
        pool = self.fault_topics.get(kind) or []
        record = {'kind': kind, 'realism': spec['realism'], 'what': spec['what'], 'route': route,
                  'at_s': round(time.monotonic() - self.started, 1), 'originals': [], 'steps': []}
        if not pool:
            # Bounded: once its fresh topics are used, a fault is not injected again.
            if kind not in self.exhausted:
                self.exhausted.add(kind)
                self.note('fault pool exhausted', kind=kind)
            return False
        topic = pool.pop(0)
        record['topic'] = topic
        self.note('fault begin', kind=kind, topic=topic)
        originals = []
        try:
            getattr(self, 'fault_' + kind)(route, topic, record, originals)
        except Exception as error:  # noqa: BLE001 - a fault that cannot be injected is recorded, not hidden
            record['injection_error'] = f'{type(error).__name__}: {error}'[:400]
        for original in originals:
            self.wait_settled(original, self.args.settle_seconds)
        # One ordinary original afterwards: does the faulted topic serve again?
        follow = self.send(route, fault=kind + ':after', topic=topic)
        self.wait_settled(follow, self.args.follow_seconds)
        record['topic_serves_after'] = follow.outcome == 'complete'
        for original in originals:
            # Final view: a reply or a delivery change after settling counts.
            if original.complete_visible is not None and original.outcome != 'complete':
                original.outcome = 'complete_late'
            ident = self.instruction(original)
            if ident:
                try:
                    original.delivery = self.journey.read('input', 'delivery', ident)['result']
                except (AssertionError, KeyError, ValueError, subprocess.SubprocessError):
                    pass
            original.events = self.read_events(original.key) or original.events
            original.violations = []
            self.judge(original)
        for original in originals + [follow]:
            record['originals'].append({'key': original.key, 'role': 'after' if original is follow else 'faulted',
                                        'route': original.route, 'outcome': original.outcome,
                                        'violations': original.violations, 'statuses': original.statuses,
                                        'delivery': compact_delivery(original.delivery),
                                        'native_commits': sum(1 for e in original.events if e['kind'] == 'committed'),
                                        'worker_attempts': sum(1 for e in original.events if e['kind'] == 'received'),
                                        'ms': {k: round(v * 1000, 1) for k, v in self.latencies(original).items()}})
        for original in originals + [follow]:
            (self.events / (original.key + '.jsonl')).unlink(missing_ok=True)
        record['invariants_held'] = all(not o['violations'] for o in record['originals']) \
            and 'injection_error' not in record and record.get('takeover_within_budget', True) \
            and record['topic_serves_after']
        self.faults.append(record)
        self.note('fault end', kind=kind, held=record['invariants_held'], serves_after=record['topic_serves_after'])
        return True

    def fault_worker_crash(self, route, topic, record, originals):
        originals.append(self.send(route, {'steps': ['crash_after_commit'], 'think': .3}, fault='worker_crash', topic=topic))
        record['steps'].append({'worker_killed': self.wait_event(originals[0], 'crash')})

    def fault_quota_refusal(self, route, topic, record, originals):
        originals.append(self.send(route, {'steps': ['claude_account_limited', 'ok'], 'reset_ms': 1000},
                                   fault='quota_refusal', topic=topic))
        record['steps'].append({'refused_before_native_write': self.wait_event(originals[0], 'refused')})

    def fault_acp_reconnect(self, route, topic, record, originals):
        originals.append(self.send(route, {'steps': ['acp_reconnect'], 'reconnect': 1.5}, fault='acp_reconnect',
                                   topic=topic))
        record['steps'].append({'reconnected': self.wait_event(originals[0], 'acp_reconnected')})

    def fault_expired_permits(self, route, topic, record, originals):
        self.permit_flag.write_text('expired')
        try:
            originals.append(self.send(route, fault='expired_permits', topic=topic))
            time.sleep(self.args.permit_window)
        finally:
            self.permit_flag.unlink(missing_ok=True)
        record['steps'].append({'expired_seconds': self.args.permit_window, 'renewed': True})

    def fault_telegram_restart(self, route, topic, record, originals):
        original = self.send(route, {'think': 1.0}, fault='telegram_restart', topic=topic)
        originals.append(original)
        record['steps'].append({'turn_committed': self.wait_event(original, 'committed')})
        self.journey.restart_telegram(self.args.telegram_down)
        record['steps'].append({'bot_api_down_seconds': self.args.telegram_down})

    def hold_plan(self):
        release = self.root / f'release-{uuid.uuid4().hex[:8]}'
        return release, {'steps': ['hold'], 'release': str(release), 'hold_max': 60}

    def fault_gateway_restart(self, route, topic, record, originals):
        release, plan = self.hold_plan()
        original = self.send(route, plan, fault='gateway_restart', topic=topic)
        originals.append(original)
        record['steps'].append({'turn_active': self.wait_event(original, 'holding')})
        try:
            restarted = self.restart_gateway(signal.SIGKILL)
            record['steps'].append(restarted)
            # A successor must take the journal from a SIGKILLed owner at once,
            # not after its lease (production: 120 s) runs out.
            record['takeover_budget_s'] = self.args.restart_budget
            record['takeover_within_budget'] = restarted['serving_after_s'] <= self.args.restart_budget
        finally:
            release.write_text('go')

    def fault_deploy_rollback(self, route, topic, record, originals):
        j = self.journey
        release, plan = self.hold_plan()
        active = self.send(route, plan, fault='deploy_rollback', topic=topic)
        originals.append(active)
        record['steps'].append({'turn_active': self.wait_event(active, 'holding')})
        cut = ROOT / 'deploy' / 'daimon-deploy' / 'cut_recovery.py'
        env = dict(os.environ, DAIMON_DEPLOY_JOURNAL=str(self.root / 'state.sqlite'),
                   DAIMON_DEPLOY_RECOVER_SETTLE_SECONDS=str(self.args.recover_settle))
        try:
            for target in ('candidate', 'previous'):
                fence = str(uuid.uuid4())
                begun = subprocess.run([j.binary, '--control', str(j.config), 'rollout', 'begin', fence, '120'],
                                       capture_output=True, text=True, timeout=15)
                try:
                    armed = begun.returncode == 0 and json.loads(begun.stdout).get('result', {}).get('armed') is True
                except ValueError:
                    armed = False
                held = None
                if target == 'candidate':
                    # A new original while the fence is armed: deferred, then admitted by the successor.
                    held = self.send('codex', fault='deploy_rollback')
                    originals.append(held)
                    time.sleep(1.0)
                snapshot = self.root / f'cut-snapshot-{target}.json'
                snap = subprocess.run([sys.executable, '-B', str(cut), 'snapshot', str(snapshot)], env=env,
                                      capture_output=True, text=True, timeout=60)
                restarted = self.restart_gateway(signal.SIGTERM, self.releases / target / 'telecodex')
                recover_began = time.monotonic()
                recovered = subprocess.run([sys.executable, '-B', str(cut), 'recover', str(snapshot), j.binary,
                                            str(j.config), str(self.root / f'cut-recovery-{target}.json')], env=env,
                                           capture_output=True, text=True, timeout=120)
                record['steps'].append({'select': target, 'fence_armed': armed, 'held_original': bool(held),
                                        'snapshot_ok': snap.returncode == 0, **restarted,
                                        'recover_ok': recovered.returncode == 0,
                                        'recover_seconds': round(time.monotonic() - recover_began, 2),
                                        'recover': (recovered.stdout.strip() or recovered.stderr.strip())[-300:]})
                if self.args.canary:
                    record['steps'][-1]['canary'] = self.run_canary()
                if target == 'candidate':
                    release.write_text('go')
        finally:
            release.write_text('go')

    # ------------------------------------------------------------ run
    def run(self):
        args = self.args
        free, floor = disk_floor(self.parent, args.disk_floor_percent, args.disk_floor_gb)
        if free < floor:
            raise SystemExit(f'free space {free >> 30} GiB is under the floor {floor / 2**30:.0f} GiB; not starting')
        self.disk_free_start = free
        self.configure()
        self.measure_direct(args.direct_runs)
        routes = list(ROUTES)
        fault_kinds = [k for k in args.faults]
        next_fault = time.monotonic() + (0 if args.smoke else args.fault_every)
        sent_per_route = {r: 0 for r in routes}
        turn = 0
        next_direct = time.monotonic() + 3600
        try:
            while True:
                reason = self.bounded()
                if reason:
                    self.stop_reason = reason
                    break
                if args.smoke and all(n >= args.smoke_originals for n in sent_per_route.values()) and not fault_kinds \
                        and not self.inflight:
                    self.stop_reason = 'smoke_complete'
                    break
                if fault_kinds and time.monotonic() >= next_fault and \
                        (not args.smoke or all(n >= args.smoke_originals for n in sent_per_route.values())):
                    self.settle_all()
                    while self.inflight:
                        self.settle_all()
                        time.sleep(.05)
                    kind = fault_kinds.pop(0)
                    if self.inject(kind) and not args.smoke:
                        fault_kinds.append(kind)
                    next_fault = time.monotonic() + (0 if args.smoke else args.fault_every)
                    continue
                if not args.smoke and time.monotonic() >= next_direct:
                    self.measure_direct(max(2, args.direct_runs // 2))
                    next_direct = time.monotonic() + 3600
                if len(self.journey.messages) > 4000:
                    with self.journey.lock:
                        del self.journey.messages[:-2000]
                route = routes[turn % len(routes)]
                turn += 1
                topic = ROUTES[route]['topic']
                if topic not in self.inflight and (not args.smoke or sent_per_route[route] < args.smoke_originals):
                    self.send(route)
                    sent_per_route[route] += 1
                self.settle_all()
                time.sleep(args.interval / len(routes))
        finally:
            limit = time.monotonic() + args.settle_seconds
            while self.inflight and time.monotonic() < limit:
                self.settle_all()
                time.sleep(.1)
            for original in list(self.inflight.values()):
                self.check(original, 0, 0)
            self.final_state_bytes = tree_bytes(self.root)
            self.journal_bytes = sum(p.stat().st_size for p in self.root.glob('state.sqlite*'))
            self.log_bytes = tree_bytes(self.logs)
            self.disk_free_end = shutil.disk_usage(self.root).free

    def final_view(self):
        """A reply that arrived after its deadline is kept as complete_late; the
        deadline violation stays, since nothing was visible within it."""
        for original in self.done:
            if original.complete_visible is not None and original.outcome in ('nothing_visible', 'status_only'):
                original.outcome = 'complete_late'

    def report(self):
        self.final_view()
        routes = {}
        totals = {'lost_original': 0, 'unsafe_replay': 0, 'partial_marked_complete': 0,
                  'no_visible_status_or_reply': 0, 'reply_without_native_terminal': 0}
        for original in self.done:
            for violation in original.violations:
                totals[violation] = totals.get(violation, 0) + 1
        for route, spec in ROUTES.items():
            mine = [o for o in self.done if o.route == route]
            clean = [o for o in mine if o.fault is None]
            gateway = {'cold': {}, 'warm': {}}
            for original in clean:
                for metric, value in self.latencies(original).items():
                    gateway['cold' if original.cold else 'warm'].setdefault(metric, []).append(value)
            direct = self.direct.get(route, {'cold': {}, 'warm': {}})
            measures = {c: {m: summary(v) for m, v in gateway[c].items()} for c in gateway}
            baseline = {c: {m: summary(v) for m, v in direct[c].items()} for c in direct}
            added = {}
            for condition in ('cold', 'warm'):
                g = measures[condition].get('native_first_text_to_first_visible_text', {}).get('p95_ms')
                d = baseline[condition].get('native_first_text_to_first_visible_text', {}).get('p95_ms')
                added[condition] = None if g is None or d is None else round(g - d, 1)
            warm_added = added['warm']
            routes[route] = {
                'harness': spec['harness'], 'mode': spec['style'], 'topic': spec['topic'],
                'originals': len(mine), 'fault_originals': len(mine) - len(clean),
                'outcomes': {k: sum(1 for o in mine if o.outcome == k)
                             for k in ('complete', 'complete_late', 'status_only', 'nothing_visible')},
                'gateway': measures, 'direct_native': baseline,
                'added_first_text_p95_ms': added,
                'first_text_budget_ms': self.args.budget_ms,
                'first_text_budget': 'unmeasured' if warm_added is None else
                ('within' if warm_added <= self.args.budget_ms else 'exceeded'),
            }
        steady = {k: 0 for k in totals}
        for original in self.done:
            if original.fault is None:
                for violation in original.violations:
                    steady[violation] = steady.get(violation, 0) + 1
        held = all(totals[k] == 0 for k in totals)
        steady_held = all(v == 0 for v in steady.values())
        injected = all('injection_error' not in f for f in self.faults)
        return {
            'schema': SCHEMA, 'binary_sha256': sha256(self.args.binary),
            'mode': 'smoke' if self.args.smoke else 'soak',
            'duration_s': round(time.monotonic() - self.started, 1), 'stop_reason': self.stop_reason,
            'bounds': {'hours': self.args.hours, 'max_writes': self.args.max_writes,
                       'max_originals': self.args.max_originals, 'max_state_mb': self.args.max_state_mb,
                       'log_max_bytes': self.args.log_max_bytes, 'log_backups': self.args.log_backups,
                       'instance_stale_seconds': self.args.instance_stale,
                       'recover_settle_seconds': self.args.recover_settle,
                       'steady_seconds': self.args.steady_seconds, 'settle_seconds': self.args.settle_seconds,
                       'follow_seconds': self.args.follow_seconds,
                       'disk_floor': {'percent': self.args.disk_floor_percent, 'gb': self.args.disk_floor_gb}},
            'load': {'interval_per_route_s': self.args.interval, 'routes': len(ROUTES),
                     'note': 'the fixture chat is private: the Gateway paces Telegram writes at 1 s per chat '
                             '(a forum group at 3.5 s)'},
            'invariants': {**totals, 'held': held},
            'steady_state_invariants': {**steady, 'held': steady_held},
            'routes': routes,
            'faults': self.faults,
            'resources': {'originals': len(self.originals), 'writes_counted': self.writes,
                          'bot_api_calls': dict(self.journey.telegram_methods.counts),
                          'gateway_starts': self.gateway_generation,
                          'state_bytes_end': getattr(self, 'final_state_bytes', None),
                          'journal_bytes_end': getattr(self, 'journal_bytes', None),
                          'log_bytes_end': getattr(self, 'log_bytes', None),
                          'disk_free_start': getattr(self, 'disk_free_start', None),
                          'disk_free_end': getattr(self, 'disk_free_end', None),
                          'model_calls': 0},
            'faults_injected': injected,
            'fault_invariants_held': all(f['invariants_held'] for f in self.faults),
            # ok: the soak ran as designed, every fault was injected and steady
            # traffic kept every invariant. Fault findings are reported apart.
            'ok': steady_held and injected and self.stop_reason in ('smoke_complete', 'duration', 'max_originals'),
        }

    def deploy_tool(self):
        import importlib.util
        spec = importlib.util.spec_from_file_location('daimon_deploy', ROOT / 'deploy' / 'daimon-deploy' / 'daimon_deploy.py')
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        return module

    def run_canary(self, target='Canary', timeout=30.0):
        """daimon-deploy's own canary against the isolated Gateway."""
        dd = self.deploy_tool()
        result = dd.canary(self.journey.binary, str(self.journey.config),
                           {'target': target, 'timeout_seconds': timeout})
        self.count_write(4)
        return {k: result.get(k) for k in ('state', 'reason', 'incorporation', 'publication', 'reply_visible',
                                           'seconds', 'target')}

    def check_canary(self):
        """The zero-quota canary route verifies; a route whose reply never carries the nonce fails."""
        return {'configured': self.run_canary(),
                # The canary topic must stay usable after its first turn (a
                # storeless slot starts a fresh native session every turn).
                'configured_again': self.run_canary(),
                'fixture_route_without_echo': self.run_canary(ROUTES['acp-qwen']['name'], timeout=8.0),
                'not_configured': self.deploy_tool().canary(self.journey.binary, str(self.journey.config), {})['state']}

    def continuity(self):
        """Export, verify and restore every conversation; each sent original once."""
        try:
            bundles = self.journey.continuity_check()
        except AssertionError as error:
            return {'ok': False, 'error': str(error)[-2000:]}
        return {'ok': True, 'conversations': len(bundles),
                'originals': sum(len(b['contract']['originals']) for b in bundles.values())}

    def close(self):
        try:
            self.journey.close()
        except Exception:  # noqa: BLE001 - teardown of an already failed run
            pass


def compact_delivery(delivery):
    if not isinstance(delivery, dict):
        return None
    keep = {}
    for name in ('reception', 'incorporation', 'publication', 'failure', 'gateway_recovery'):
        value = delivery.get(name)
        if isinstance(value, dict):
            keep[name] = {k: v for k, v in value.items() if k in ('state', 'retained', 'certainty', 'stage', 'attempts')}
    if 'next_action' in delivery:
        keep['next_action'] = delivery['next_action']
    if 'unavailable' in delivery:
        keep['unavailable'] = delivery['unavailable']
    return keep


def human_summary(report):
    lines = [f"parity soak ({report['mode']}): {report['duration_s']} s, stop: {report['stop_reason']}, "
             f"originals: {report['resources']['originals']}, ok: {report['ok']}"]
    inv = report['invariants']
    lines.append('invariants (all originals): ' + ', '.join(f'{k}={v}' for k, v in inv.items()))
    lines.append('invariants (steady traffic): ' + ', '.join(f'{k}={v}' for k, v in report['steady_state_invariants'].items()))
    for route, data in report['routes'].items():
        warm = data['gateway']['warm']
        part = []
        for metric in ('ingress_to_native_admission', 'native_first_text_to_first_visible_text',
                       'native_terminal_to_complete_reply_visible'):
            s = warm.get(metric)
            if s:
                part.append(f"{metric.split('_to_')[0]}->: p50 {s['p50_ms']} p95 {s['p95_ms']} p99 {s['p99_ms']} ms")
        lines.append(f"{route}: outcomes {data['outcomes']}; added first-text p95 {data['added_first_text_p95_ms']} ms "
                     f"({data['first_text_budget']}); " + '; '.join(part))
    for fault in report['faults']:
        lines.append(f"fault {fault['kind']} [{fault['realism']}]: held={fault['invariants_held']} "
                     f"serves_after={fault.get('topic_serves_after')} "
                     + ', '.join(f"{o['outcome']}{'!' + ','.join(o['violations']) if o['violations'] else ''}"
                                 for o in fault['originals'])
                     + (f" error={fault['injection_error']}" if 'injection_error' in fault else ''))
    return '\n'.join(lines)


def parse(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument('binary', help='Gateway binary to qualify (an isolated copy is started; nothing live is touched)')
    parser.add_argument('--smoke', action='store_true', help='tiny bounded run for CI: a few originals per route and each fault once')
    parser.add_argument('--hours', type=float, default=0.25, help='hard maximum duration (default 0.25)')
    parser.add_argument('--interval', type=float, default=20.0,
                        help='seconds between originals per route (default 20: human-paced; lower values load the '
                             "Gateway's per-chat Telegram pacing and measure saturation)")
    parser.add_argument('--fault-pool', type=int, default=150, help='fresh topics prepared for faults (one per fault)')
    parser.add_argument('--fault-every', type=float, default=180.0, help='seconds between faults, one at a time (default 180)')
    parser.add_argument('--faults', default=','.join(FAULTS), help='comma-separated faults (default: all)')
    parser.add_argument('--max-writes', type=int, default=500_000, help='stop after this many counted writes')
    parser.add_argument('--max-originals', type=int, default=100_000, help='stop after this many originals')
    parser.add_argument('--max-state-mb', type=float, default=1536.0,
                        help='stop when the private state (journal, logs, two binary copies) exceeds this size')
    parser.add_argument('--log-max-bytes', type=int, default=5 * 2**20, help='rotate each log at this size')
    parser.add_argument('--log-backups', type=int, default=3)
    parser.add_argument('--disk-floor-percent', type=float, default=15.0)
    parser.add_argument('--disk-floor-gb', type=float, default=100.0)
    parser.add_argument('--steady-seconds', type=float, default=60.0,
                        help='deadline for an ordinary original to show its reply or a status')
    parser.add_argument('--settle-seconds', type=float, default=60.0, help='deadline for a faulted original')
    parser.add_argument('--follow-seconds', type=float, default=60.0,
                        help='deadline for the ordinary original sent to a faulted topic afterwards')
    parser.add_argument('--strict', action='store_true', help='exit non-zero when any fault breaks an invariant')
    parser.add_argument('--status-grace', type=float, default=8.0, help='seconds a status-only original is watched for replays')
    parser.add_argument('--direct-runs', type=int, default=10, help='direct native baseline runs per route')
    parser.add_argument('--smoke-originals', type=int, default=2)
    parser.add_argument('--telegram-down', type=float, default=4.0)
    parser.add_argument('--permit-window', type=float, default=6.0)
    parser.add_argument('--recover-settle', type=float, default=45.0,
                        help="cut_recovery's wait for the new Gateway's own recovery (deploy default 45)")
    parser.add_argument('--instance-stale', type=float, default=120.0,
                        help='TELECODEX_INSTANCE_STALE_SECONDS for the isolated Gateway (default: the production 120)')
    parser.add_argument('--budget-ms', type=float, default=BUDGET_MS)
    parser.add_argument('--restart-budget', type=float, default=10.0,
                        help='seconds a Gateway restarted after SIGKILL may take to serve again')
    parser.add_argument('--canary-slot', choices=('minimax', 'goose'), default='minimax',
                        help="the unused harness slot that serves the zero-quota canary route (default minimax)")
    parser.add_argument('--no-canary', dest='canary', action='store_false',
                        help="skip the zero-quota deploy canary route (daimon-deploy's canary is checked by default)")
    parser.add_argument('--state-parent', help='parent of the private temporary state directory')
    parser.add_argument('--keep', action='store_true', help='keep the private state directory')
    parser.add_argument('--report', help='write the JSON report here')
    parser.add_argument('--verbose', action='store_true')
    args = parser.parse_args(argv)
    args.faults = [f for f in args.faults.split(',') if f]
    unknown = set(args.faults) - set(FAULTS)
    if unknown:
        parser.error(f'unknown faults: {sorted(unknown)}')
    if args.smoke:
        args.hours = min(args.hours, 0.1)
        args.recover_settle = min(args.recover_settle, 3.0)
        args.interval = min(args.interval, 0.5)
        args.direct_runs = min(args.direct_runs, 3)
        args.settle_seconds = min(args.settle_seconds, 20.0)
        args.steady_seconds = min(args.steady_seconds, 45.0)
        args.follow_seconds = min(args.follow_seconds, 15.0)
        args.status_grace = min(args.status_grace, 4.0)
        args.permit_window = min(args.permit_window, 3.0)
        args.telegram_down = min(args.telegram_down, 3.0)
        args.smoke_originals = min(args.smoke_originals, 2)
    return args


def main(argv=None):
    args = parse(argv)
    soak = Soak(args)
    report = None
    try:
        soak.run()
        if args.canary:
            soak.canary_result = soak.check_canary()
            soak.note('canary checked', **soak.canary_result)
        report = soak.report()
        # M1 (core-spec §2.1): J1/J2 end with a continuity round trip of the soak's store.
        report['continuity'] = soak.continuity()
        report['ok'] = report['ok'] and report['continuity']['ok']
        if args.canary:
            report['canary'] = soak.canary_result
            report['ok'] = report['ok'] and soak.canary_result['configured']['state'] == 'verified' \
                and soak.canary_result['configured_again']['state'] == 'verified' \
                and soak.canary_result['fixture_route_without_echo']['state'] == 'failed' \
                and soak.canary_result['not_configured'] == 'not_configured'
    finally:
        if args.keep:
            if soak.journey.temporary is not None:
                soak.journey.temporary._finalizer.detach()
                soak.journey.temporary = None
            print('state kept in', soak.root, file=sys.stderr)
        soak.close()
    text = json.dumps(report, indent=1, sort_keys=True)
    if args.report:
        Path(args.report).write_text(text + '\n')
    print(human_summary(report))
    if not report['ok']:
        return 1
    return 3 if args.strict and not report['fault_invariants_held'] else 0


if __name__ == '__main__':
    sys.exit(main())
