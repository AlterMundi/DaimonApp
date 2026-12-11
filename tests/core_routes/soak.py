#!/usr/bin/env python3
"""The M3 parity soak on the new core (core-spec §2.1, M3 gate): every
production adapter's route at once through the test entry, with synthetic
originals at a human pace, then the faults one at a time, each on a fresh
topic of its route. Same invariants and the same latency measure as
scripts/parity_soak.py on the old engine, observed engine-neutrally (fake
Bot API, the fixture harnesses' native timelines, the core's view).

  python3 -B tests/core_routes/soak.py TARGET_DIR --minutes 15 --report soak.json
  python3 -B tests/core_routes/soak.py TARGET_DIR --smoke --report soak.json

Latency: native first text (the fixture's own monotonic timestamp of the
first text it emitted) -> first visible text (the fake Bot API receiving a
draft or message carrying that original's key). The direct native baseline
is taken as zero, which is conservative: the old soak measured it at
0.1-0.5 ms p95.
"""
import argparse
import json
import os
import pathlib
import shutil
import signal
import subprocess
import sys
import time
import uuid

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / 'core_journeys'))
from harness import Entry  # noqa: E402
from routes import ROUTES, entry_adapter  # noqa: E402

BUDGET_MS = 250.0
CHAT = -1001
# fault: (preferred route, which routes it applies to, what it does here)
FAULTS = {
    'worker_crash': ('claude-sdk', 'any', 'real: the adapter worker exits after the harness accepted the original'),
    'gateway_restart': ('claude-sdk', 'any', 'real: the test entry (core) is SIGKILLed during a turn and started again'),
    'telegram_restart': ('claude-sdk', 'any', 'real (fake Bot API): the Bot API refuses connections for 2 s during a turn'),
    'acp_reconnect': ('acp-qwen', 'acp', 'real: the ACP agent process is killed mid-turn (the connection drops) and '
                      'the adapter reconnects a new one to the same session'),
    'quota_refusal': ('claude-sdk', 'any', 'simulated: the harness refuses the prompt for quota before any work'),
    'expired_permits': ('claude-console', 'any', 'simulated: the identity host refuses the binding for a window, then renews'),
    'deploy_rollback': ('claude-sdk', 'any', 'real: SIGTERM with an active turn, a copy of the binary from another path, then back'),
    'lost_outcome': ('claude-sdk', 'any', 'simulated: the harness accepts, drafts, and never sends an outcome'),
}
BASELINE = pathlib.Path(__file__).resolve().parent / 'old-engine-baseline-itaca-20261211.json'
ROUTES_PER_CHAT = 4  # as dense as the old soak's one chat with four routes


def fault_route(name, routes):
    preferred, needs, _ = FAULTS[name]
    if preferred in routes:
        return preferred
    return next((r for r in routes if needs == 'any' or r.startswith(needs + '-')), None)


def pct(values, f):
    if not values:
        return None
    v = sorted(values)
    return round(v[min(len(v) - 1, max(0, int(round(f * (len(v) - 1)))))] * 1000.0, 1)


def summary(values):
    return {'n': len(values), 'p50_ms': pct(values, .5), 'p95_ms': pct(values, .95), 'p99_ms': pct(values, .99)}


def load():
    return os.getloadavg()


class Soak:
    def __init__(self, args):
        self.args = args
        self.routes = args.routes.split(',') if args.routes else list(ROUTES)
        self.topics = {}
        convs = []
        for i, r in enumerate(self.routes):
            chat = CHAT - i // ROUTES_PER_CHAT
            self.topics[r] = (chat, 100 + i)
            convs.append({'id': f's-{r}', 'harness': r, 'telegram': [chat, 100 + i]})
        self.fault_topics, self.fault_routes = {}, {}
        for j, f in enumerate(FAULTS):
            r = fault_route(f, self.routes)
            self.fault_routes[f] = r
            if r:
                self.fault_topics[f] = (CHAT - 1000, 200 + j)
                convs.append({'id': f'f-{f}', 'harness': r, 'telegram': [CHAT - 1000, 200 + j]})
        adapters = {r: entry_adapter(args.target, r) for r in self.routes}
        first = adapters[self.routes[0]]
        self.entry = Entry(str(pathlib.Path(args.target) / 'daimon-test-entry'), first['program'],
                           profile=first['profile'], adapter_args=first['args'], adapters=adapters,
                           placeholders=[['seat_proxy', 'seat-proxy-placeholder-7']], conversations=convs, matrix=True,
                           pacing_ms=args.pacing_ms,
                           core={'turn_deadline_ms': 20000, 'interrupt_grace_ms': 2000, 'retry_backoff_ms': 500})
        self.state = self.entry.root / 'state' / 'adapter'
        self.originals = []
        self.cold = set(self.routes)
        self.faults = []
        self.requested = [f for f in args.faults.split(',') if f]
        self.started = time.monotonic()
        self.load_start = load()

    # ---- one original -------------------------------------------------
    def send(self, route, topic, extra='', fault=None):
        key = uuid.uuid4().hex[:12]
        directives = f'soak={key},slow=650' + (',' + extra if extra else '')
        text = f'Soak original soak:{key} on {route}. [fixture:{directives}]'
        sent = time.monotonic()
        update, _ = self.entry.bot.send(*topic, text)
        o = {'route': route, 'key': key, 'update': update, 'topic': topic, 'sent': sent, 'fault': fault,
             'cold': route in self.cold and fault is None, 'outcome': None, 'violations': []}
        self.cold.discard(route)
        self.originals.append(o)
        return o

    def native(self, key):
        events = {}
        path = self.state / 'soak-events.jsonl'
        if path.exists():
            for line in path.read_text().splitlines():
                try:
                    e = json.loads(line)
                except ValueError:
                    continue
                if e['key'] == key:
                    events.setdefault('pid', e.get('pid'))
                    events.setdefault(e['kind'], e['t'])
                    events[e['kind'] + '_count'] = events.get(e['kind'] + '_count', 0) + 1
        return events

    def visible(self, o):
        bot = self.entry.bot
        tag = 'soak:' + o['key']
        chat, thread = o['topic']
        with bot.lock:
            shown = [m for m in bot.sent + bot.drafts
                     if m.get('chat_id') == chat and m.get('message_thread_id') == thread and tag in m.get('text', '')]
            complete = [m for m in bot.sent if m.get('x_kind') == 'answer' and tag in m.get('text', '')
                        and m.get('message_thread_id') == thread]
            notices = [m for m in bot.sent if m.get('x_kind') == 'notice' and m.get('message_thread_id') == thread
                       and m.get('t', 0) >= o['sent']]
        return (min((m['t'] for m in shown), default=None), min((m['t'] for m in complete), default=None), notices)

    def view(self, o, obs):
        return next((x for x in obs['originals'] if x.get('dedup') == f"tg:{o['update']}"), None)

    def wait(self, o, outcomes=('settled',), seconds=30):
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            try:
                v = self.view(o, self.entry.observe())
            except OSError:
                v = None
            if v and v['outcome'] in outcomes:
                return v
            time.sleep(0.05)
        return None

    def judge(self, o, settle=30):
        v = self.wait(o, ('settled', 'uncertain', 'reconciliation'), settle)
        first, complete, notices = self.visible(o)
        if complete is None and v and v['outcome'] == 'settled':
            end = time.monotonic() + 5
            while complete is None and time.monotonic() < end:
                time.sleep(0.05)
                first, complete, notices = self.visible(o)
        n = self.native(o['key'])
        o['outcome'] = v['outcome'] if v else None
        if v is None and not self.view(o, self.entry.observe()):
            o['violations'].append('lost_original')
        if n.get('committed_count', 0) > 1:
            o['violations'].append('unsafe_replay')
        if v and v['outcome'] == 'settled' and complete is None:
            o['violations'].append('partial_marked_complete')
        if complete is None and not notices:
            o['violations'].append('no_visible_status_or_reply')
        if complete is not None and 'terminal' not in n:
            o['violations'].append('reply_without_native_terminal')
        if 'first_text' in n and first is not None:
            o['first_text_ms'] = (first - n['first_text'])
        if 'committed' in n:
            o['admission_ms'] = n['committed'] - o['sent']
        if 'terminal' in n and complete is not None:
            o['complete_ms'] = complete - n['terminal']
        return o

    # ---- steady traffic -----------------------------------------------
    def steady(self, seconds):
        end = time.monotonic() + seconds
        nxt = {r: time.monotonic() + i * self.args.interval / len(self.routes) for i, r in enumerate(self.routes)}
        inflight = {}
        while time.monotonic() < end or inflight:
            now = time.monotonic()
            for r in self.routes:
                if now < end and now >= nxt[r] and r not in inflight:
                    inflight[r] = self.send(r, self.topics[r])
                    nxt[r] = now + self.args.interval
            for r, o in list(inflight.items()):
                v = self.view(o, self.entry.observe())
                if (v and v['outcome'] in ('settled', 'uncertain', 'reconciliation')) or now - o['sent'] > 40:
                    self.judge(o, settle=1)
                    del inflight[r]
            time.sleep(0.1)

    # ---- faults -------------------------------------------------------
    def fault(self, name):
        route, what = self.fault_routes[name], FAULTS[name][2]
        topic = self.fault_topics[name]
        rec = {'kind': name, 'route': route, 'what': what, 'originals': []}
        e = self.entry
        os_ = []
        try:
            if name == 'worker_crash':
                o = self.send(route, topic, 'crash_after_accept_once', name)
                os_.append(o)
                # Uncertain: never replayed; the human resolves it (C4).
                v = self.wait(o, ('uncertain',), 60)
                rec['observed'] = v and v['outcome']  # before the human resolves it
                if v:
                    e.resolve(original=v['id'], action='settled')
            elif name == 'quota_refusal':
                os_.append(self.send(route, topic, 'quota_once', name))
            elif name == 'lost_outcome':
                o = self.send(route, topic, 'lost_outcome_once', name)
                os_.append(o)
                v = self.wait(o, ('uncertain',), 60)
                rec['observed'] = v and v['outcome']  # before the human resolves it
                if v:
                    e.resolve(original=v['id'], action='settled')
            elif name == 'acp_reconnect':
                o = self.send(route, topic, 'slow=3000', name)
                os_.append(o)
                self.until(lambda: 'committed' in self.native(o['key']), 'the ACP turn started')
                os.kill(self.native(o['key'])['pid'], signal.SIGKILL)  # the connection drops
                v = self.wait(o, ('uncertain', 'settled'), 60)
                rec['observed'] = v and v['outcome']  # before the human resolves it
                if v and v['outcome'] == 'uncertain':
                    e.resolve(original=v['id'], action='settled')
            elif name == 'telegram_restart':
                o = self.send(route, topic, 'slow=1000', name)
                os_.append(o)
                self.until(lambda: 'committed' in self.native(o['key']), 'the turn started')
                e.bot.restart(2.0)
            elif name == 'gateway_restart':
                o = self.send(route, topic, 'slow=1500', name)
                os_.append(o)
                self.until(lambda: 'first_text' in self.native(o['key']), 'the turn showed text')
                e.kill(signal.SIGKILL)
                e.start()
                self.cold = set(self.routes)
            elif name == 'expired_permits':
                e.matrix.verified = False
                time.sleep(2.5)
                os_.append(self.send(route, topic, '', name))
                time.sleep(2.0)
                e.matrix.verified = True
            elif name == 'deploy_rollback':
                o = self.send(route, topic, 'slow=1500', name)
                os_.append(o)
                self.until(lambda: 'first_text' in self.native(o['key']), 'the turn showed text')
                original = e.binary
                release = e.root / 'release-b'
                release.mkdir(exist_ok=True)
                candidate = release / pathlib.Path(original).name
                shutil.copy2(original, candidate)
                e.kill(signal.SIGTERM)
                e.binary = str(candidate)
                e.start()
                os_.append(self.send(route, topic, '', name + ':during'))
                time.sleep(1.0)
                e.kill(signal.SIGTERM)
                e.binary = original
                e.start()
                self.cold = set(self.routes)
            for o in os_:
                self.judge(o, settle=60)
            follow = self.send(route, topic, '', name + ':after')
            self.judge(follow, settle=60)
            rec['topic_serves_after'] = follow['outcome'] == 'settled'
            os_.append(follow)
        except Exception as ex:  # noqa: BLE001 - recorded, not fatal
            rec['injection_error'] = str(ex)
        rec['originals'] = [{k: o.get(k) for k in ('key', 'fault', 'outcome', 'violations')} for o in os_]
        if not all(not o['violations'] for o in os_) or not rec.get('topic_serves_after'):
            try:
                obs = e.observe()
                rec['observed'] = [{k: x[k] for k in ('text', 'outcome')} for x in obs['originals']
                                   if x['conversation'] == f'f-{name}']
                rec['session'] = [c['session_state'] for c in obs['conversations'] if c['id'] == f'f-{name}']
            except OSError as ex:
                rec['observed'] = str(ex)
        rec['invariants_held'] = 'injection_error' not in rec and rec.get('topic_serves_after', False) and \
            all(not o['violations'] for o in os_)
        self.faults.append(rec)
        print(f"fault {name}: held={rec['invariants_held']} serves_after={rec.get('topic_serves_after')}", flush=True)
        if not rec['invariants_held']:
            print(json.dumps(rec, default=str)[:3000], flush=True)

    def until(self, pred, what, seconds=20):
        """A fault's precondition; a fault whose precondition never held was
        not injected and fails the soak."""
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            if pred():
                return
            time.sleep(0.02)
        raise RuntimeError(f'precondition not observed: {what}')

    # ---- report -------------------------------------------------------
    def threshold(self, route):
        """The old engine's added first-text p95 (warm) on this route plus the
        budget; ACP routes without an old route use acp-qwen's."""
        base = json.loads(BASELINE.read_text())
        r = route if route in base['routes'] else base['fallback'].get(route)
        old = (base['routes'].get(r) or {}).get('added_first_text_p95_ms', {}).get('warm')
        return None if old is None else round(old + base['budget_ms'], 1)

    def report(self):
        routes = {}
        for r in self.routes:
            mine = [o for o in self.originals if o['route'] == r]
            clean = [o for o in mine if o['fault'] is None]
            gw = {}
            for cond in ('cold', 'warm'):
                sel = [o for o in clean if o['cold'] == (cond == 'cold')]
                gw[cond] = {m: summary([o[m] for o in sel if m in o])
                            for m in ('admission_ms', 'first_text_ms', 'complete_ms')}
            warm = gw['warm']['first_text_ms']['p95_ms']
            n = gw['warm']['first_text_ms']['n']
            limit = self.threshold(r)
            verdict = []
            if n < self.args.min_samples:
                verdict.append(f'{n} warm first-text samples, {self.args.min_samples} required')
            if self.args.enforce_latency and (limit is None or warm is None or warm > limit):
                verdict.append(f'warm p95 {warm} ms against {limit} ms')
            routes[r] = {
                         'threshold_ms': limit, 'latency_ok': not verdict, 'latency_findings': verdict,'adapter': ROUTES[r][0], 'profile': ROUTES[r][1], 'originals': len(mine),
                         'fault_originals': len(mine) - len(clean),
                         'outcomes': {str(k).lower(): sum(1 for o in mine if o['outcome'] == k) for k in ('settled', 'uncertain', 'reconciliation', None)},
                         'gateway': gw, 'added_first_text_p95_ms': {'cold': gw['cold']['first_text_ms']['p95_ms'], 'warm': warm},
                         'first_text_budget_ms': BUDGET_MS}
        totals = {k: 0 for k in ('lost_original', 'unsafe_replay', 'partial_marked_complete',
                                 'no_visible_status_or_reply', 'reply_without_native_terminal')}
        steady = dict(totals)
        for o in self.originals:
            for v in o['violations']:
                totals[v] += 1
                if o['fault'] is None:
                    steady[v] += 1
        return {'schema': 'daimon-core.m3-parity-soak/v1', 'mode': 'smoke' if self.args.smoke else 'soak',
                'duration_s': round(time.monotonic() - self.started, 1), 'interval_per_route_s': self.args.interval,
                'load_average_start': self.load_start, 'load_average_end': load(), 'cpus': os.cpu_count(),
                'surface': f'test entry Telegram writer paced at {self.args.pacing_ms} ms per chat (replies and drafts), '
                           f'{ROUTES_PER_CHAT} routes per chat' if self.args.pacing_ms else
                           'test entry Telegram writer: 20 writes per second, drafts as projections (5 per second)',
                'baseline': str(BASELINE.name), 'latency_enforced': self.args.enforce_latency,
                'fault_routes': self.fault_routes,
                'faults_not_applicable': [f for f in self.requested if not self.fault_routes.get(f)],
                'invariants': {**totals, 'held': all(v == 0 for v in totals.values())},
                'steady_state_invariants': {**steady, 'held': all(v == 0 for v in steady.values())},
                'routes': routes, 'faults': self.faults,
                'fault_invariants_held': all(f['invariants_held'] for f in self.faults)
                and all(any(x['kind'] == f for x in self.faults) for f in self.requested if self.fault_routes.get(f)),
                'latency_ok': all(v['latency_ok'] for v in routes.values()),
                'model_calls': 0}


def main():
    p = argparse.ArgumentParser()
    p.add_argument('target')
    p.add_argument('--minutes', type=float, default=15)
    p.add_argument('--interval', type=float, default=20)
    p.add_argument('--routes')
    p.add_argument('--faults', default=','.join(FAULTS))
    p.add_argument('--smoke', action='store_true')
    p.add_argument('--report')
    p.add_argument('--pacing-ms', type=int, default=None,
                   help='Telegram writes per chat at most this often (the old engine: 1000 ms in a private chat)')
    p.add_argument('--min-samples', type=int, default=10)
    args = p.parse_args()
    # The gate: every route's warm p95 within the old engine's baseline plus
    # the budget, from enough samples. A smoke checks samples only.
    args.enforce_latency = not args.smoke
    if args.smoke:
        args.minutes, args.interval, args.min_samples = 1.0, 4.0, 2
    if args.pacing_ms is None:
        # A smoke's four-second interval would only measure the pacing queue.
        args.pacing_ms = 0 if args.smoke else 1000
    s = Soak(args)
    try:
        s.entry.wait('sessions open', lambda o: all(c['native_session'] for c in o['conversations']), timeout=60)
        s.steady(args.minutes * 60)
        for f in s.requested:
            if f in s.fault_topics:
                s.fault(f)
        rep = s.report()
    finally:
        s.entry.close()
    rep['ok'] = rep['steady_state_invariants']['held'] and rep['fault_invariants_held'] and rep['latency_ok']
    text = json.dumps(rep, indent=1, sort_keys=True, default=str)
    if args.report:
        pathlib.Path(args.report).write_text(text + '\n')
    for r, v in rep['routes'].items():
        print(f"{r:16} originals {v['originals']:3}  added first-text p95 cold {v['added_first_text_p95_ms']['cold']} "
              f"warm {v['added_first_text_p95_ms']['warm']} ms (limit {v['threshold_ms']})  {'; '.join(v['latency_findings'])}")
    print('invariants held:', rep['invariants']['held'], ' faults held:', rep['fault_invariants_held'],
          ' latency:', rep['latency_ok'], ' not applicable:', rep['faults_not_applicable'])
    sys.exit(0 if rep['ok'] else 1)


if __name__ == '__main__':
    main()
