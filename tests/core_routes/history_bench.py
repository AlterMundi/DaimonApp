#!/usr/bin/env python3
"""Latency with a realistic history (cross-check a1-a6, SabioAstra
2026-12-13): the same traffic as the parity soak, measured after the store
already holds thousands of settled originals and each Claude session's
transcript is tens of megabytes, as a conversation weeks old has.

  python3 -B tests/core_routes/history_bench.py TARGET_DIR --report bench.json
  python3 -B tests/core_routes/history_bench.py TARGET_DIR --drafts off --report bench-nodrafts.json

Steps: the soak's routes open and serve a few warm-up originals; the entry
stops; the store is seeded with --originals settled originals cloned from
the warm-up ones (each with its attempts, turn and answer delivery, under
fresh ids), and every Claude transcript is padded at its start to
--transcript-mb of earlier entries; the entry starts again and serves
--samples originals per route at the soak's send policy.

Measured per route (warm, p50/p95/p99): admission (Telegram update ->
the harness received the prompt), first text (native first text -> first
visible text) and complete reply (native end -> the complete reply
visible). Counters for the measured window: full observation views built
by the entry, store commits (one sync each), documents and bytes written,
and the bytes read and written by the entry and every adapter process
(/proc/PID/io). The benchmark itself never asks for the observation view
while it measures, so the view counter is the entry's own.
"""
import argparse
import json
import os
import pathlib
import random
import re
import signal
import sqlite3
import sys
import time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import soak as S  # noqa: E402

ID_TAIL = re.compile(r'\d{10}$')


def descendants(root):
    """The process tree under root (pid -> (starttime, comm))."""
    children = {}
    for p in pathlib.Path('/proc').iterdir():
        if not p.name.isdigit():
            continue
        try:
            stat = (p / 'stat').read_text()
        except OSError:
            continue
        rest = stat[stat.rfind(')') + 2:].split()
        children.setdefault(int(rest[1]), []).append((int(p.name), rest[19], stat[stat.find('(') + 1:stat.rfind(')')]))
    out, todo = {}, [root]
    while todo:
        pid = todo.pop()
        for child, start, comm in children.get(pid, []):
            out[child] = (start, comm)
            todo.append(child)
    return out


def proc_io(root):
    """/proc/PID/io of root and its descendants, keyed by (pid, starttime)."""
    out = {}
    tree = descendants(root)
    try:
        tree[root] = ((pathlib.Path(f'/proc/{root}/stat').read_text().rsplit(')', 1)[1].split())[19], 'entry')
    except OSError:
        pass
    for pid, (start, comm) in tree.items():
        try:
            fields = dict(line.split(': ') for line in pathlib.Path(f'/proc/{pid}/io').read_text().splitlines())
        except OSError:
            continue
        out[(pid, start)] = {'comm': comm, **{k: int(v) for k, v in fields.items()}}
    return out


def io_delta(before, after, entry_pid):
    """Bytes read/written in the window, by the entry and by the adapters
    (and their native fixtures), for processes alive at both ends."""
    tot = {'entry': {}, 'adapters': {}}
    for key, b in before.items():
        a = after.get(key)
        if not a:
            continue
        side = 'entry' if key[0] == entry_pid else 'adapters'
        for k in ('rchar', 'wchar', 'syscr', 'syscw', 'read_bytes', 'write_bytes'):
            tot[side][k] = tot[side].get(k, 0) + a[k] - b[k]
    return tot


def seed(store, n, rng):
    """Clones the settled warm-up originals (with their attempts, turns and
    answer deliveries) into n settled originals under fresh ids."""
    db = sqlite3.connect(store)
    docs = {(k, i): b for k, i, b in db.execute('SELECT kind, id, body FROM docs')}
    counter = int(db.execute("SELECT value FROM meta WHERE key='counter'").fetchone()[0])
    groups = []
    for (kind, oid), body in docs.items():
        if kind != 'original':
            continue
        o = json.loads(body)
        if o.get('author', {}).get('kind') != 'human' or not o.get('dedup', '').startswith('tg:'):
            continue
        if (o.get('phase') or {}).get('phase') != 'answered':
            continue
        group = [('original', oid)]
        for a in o.get('attempts', []):
            group.append(('attempt', a))
            t = json.loads(docs.get(('attempt', a), '{}')).get('turn')
            if t and ('turn', t) in docs and ('turn', t) not in group:
                group.append(('turn', t))
        for (k, did), b in docs.items():
            if k == 'delivery' and oid in json.loads(b).get('covers', []):
                group.append(('delivery', did))
        groups.append((o['dedup'], group))
    if not groups:
        sample = [json.loads(b) for (k, _), b in docs.items() if k == 'original'][:3]
        raise SystemExit('no settled warm-up original to clone: ' + json.dumps(sample)[:3000])
    rows = []
    for i in range(n):
        dedup, group = groups[i % len(groups)]
        mapping = {}
        for kind, old in group:
            counter += 1
            mapping[old] = ID_TAIL.sub(f'{counter:010d}', old)
        for kind, old in group:
            body = docs[(kind, old)]
            for a, b in mapping.items():
                body = body.replace(json.dumps(a), json.dumps(b))
            body = body.replace(json.dumps(dedup), json.dumps(f'hist:{i}'))
            rows.append((kind, mapping[old], body))
    with db:
        db.executemany('INSERT INTO docs(kind, id, body) VALUES(?, ?, ?)', rows)
        db.execute("UPDATE meta SET value=? WHERE key='counter'", (str(counter),))
    db.close()
    return {'originals': n, 'documents': len(rows), 'cloned_from': len(groups)}


def seed_outbox(store, rows):
    """Fills the outbox to `rows` events (copies of the warm-up ones, dated
    now), as a store that has served for weeks holds."""
    db = sqlite3.connect(store)
    bodies = [b for (b,) in db.execute('SELECT body FROM outbox ORDER BY seq')]
    have = len(bodies)
    if not bodies or rows <= have:
        db.close()
        return have
    now = int(time.time() * 1000)
    with db:
        db.executemany('INSERT INTO outbox(at, body) VALUES(?, ?)',
                       ((now, bodies[i % len(bodies)]) for i in range(rows - have)))
    db.close()
    return rows


def pad_transcript(path, size, rng):
    """Puts size bytes of earlier Claude Code entries before the transcript's
    own (the file keeps its identity: rewritten in place)."""
    session = path.stem
    lines, total, k = [], 0, 0
    while total < size:
        k += 1
        user = {'type': 'user', 'sessionId': session, 'uuid': f'hist-u-{k}', 'cwd': '/history',
                'message': {'role': 'user', 'content': f'Earlier request {k}: ' + 'lorem ipsum ' * rng.randint(5, 40)}}
        tool = {'type': 'tool_use', 'id': f'toolu_{k}', 'name': 'Bash',
                'input': {'command': 'cat notes.txt', 'description': 'x' * rng.randint(100, 2000)}}
        assistant = {'type': 'assistant', 'sessionId': session, 'uuid': f'hist-a-{k}', 'cwd': '/history',
                     'message': {'role': 'assistant', 'stop_reason': 'end_turn', 'usage': {'output_tokens': 300},
                                 'content': [{'type': 'text', 'text': 'Earlier answer ' + 'dolor sit amet ' * rng.randint(20, 200)}, tool]}}
        for e in (user, assistant):
            line = json.dumps(e) + '\n'
            lines.append(line)
            total += len(line)
    own = path.read_text()
    with path.open('r+') as f:
        f.write(''.join(lines) + own)
        f.truncate()
    return path.stat().st_size


class Bench(S.Soak):
    def stats(self):
        return self.entry.request('GET', '/v1/stats')

    def complete_seen(self, o):
        _, complete, notices = self.visible(o)
        return complete is not None or bool(notices)

    def serve(self, samples, interval, deadline_s=60):
        """The soak's send policy, judged from the surfaces and the native
        records only (never from the observation view)."""
        for k in range(samples):
            batch = []
            for i, r in enumerate(self.routes):
                batch.append(self.send(r, self.topics[r]))
                time.sleep(interval / len(self.routes))
            end = time.monotonic() + deadline_s
            while time.monotonic() < end and not all(self.complete_seen(o) for o in batch):
                time.sleep(0.05)
            # Pacing between rounds, as a human would.
            for o in batch:
                first, complete, _ = self.visible(o)
                n = self.native(o['key'])
                if 'committed' in n:
                    o['admission_ms'] = n['committed'] - o['sent']
                if 'first_text' in n and first is not None:
                    o['first_text_ms'] = first - n['first_text']
                if 'terminal' in n and complete is not None:
                    o['complete_ms'] = complete - n['terminal']
                if complete is None:
                    o['violations'].append('no_complete_reply_in_window')
            print(f'round {k + 1}/{samples}', flush=True)


def main():
    p = argparse.ArgumentParser()
    p.add_argument('target')
    p.add_argument('--routes', default='claude-sdk,claude-console,codex,acp-qwen')
    p.add_argument('--originals', type=int, default=5000)
    p.add_argument('--transcript-mb', type=float, default=20)
    p.add_argument('--samples', type=int, default=20)
    p.add_argument('--interval', type=float, default=10.0, help='seconds per round (one original per route)')
    p.add_argument('--pacing-ms', type=int, default=1000)
    p.add_argument('--drafts', choices=('on', 'off'), default='on')
    p.add_argument('--burst', type=int, default=1,
                   help='Telegram writes per chat in one burst (1: the old engine\'s limit; 2: the reply reserve)')
    p.add_argument('--outbox-rows', type=int, default=100_000)
    p.add_argument('--warmup', type=int, default=2)
    p.add_argument('--report')
    p.add_argument('--label', default='')
    args = p.parse_args()
    args.faults, args.disarm, args.smoke, args.enforce_latency, args.min_samples = '', set(), False, False, 1
    S.FAULTS = {}
    rng = random.Random(7)
    b = Bench(args)
    e = b.entry
    e.config['telegram_drafts'] = args.drafts == 'on'
    e.config['telegram_burst'] = args.burst
    (e.root / 'config.json').write_text(json.dumps(e.config))
    rep = {'schema': 'daimon-core.history-bench/v1', 'label': args.label, 'drafts': args.drafts, 'burst': args.burst,
           'routes_measured': b.routes, 'pacing_ms': args.pacing_ms, 'interval_s': args.interval,
           'cpus': os.cpu_count()}
    try:
        e.kill(signal.SIGTERM)
        e.start()
        e.wait('sessions open', lambda o: all(c['native_session'] for c in o['conversations']), timeout=60)
        for _ in range(args.warmup):
            for r in b.routes:
                b.judge(b.send(r, b.topics[r]), settle=30)
        e.kill(signal.SIGTERM)
        t0 = time.monotonic()
        rep['history'] = seed(e.root / 'state' / 'core.sqlite', args.originals, rng)
        rep['outbox_rows'] = seed_outbox(e.root / 'state' / 'core.sqlite', args.outbox_rows)
        rep['transcripts'] = {str(t.relative_to(e.root)): pad_transcript(t, int(args.transcript_mb * 1e6), rng)
                              for t in sorted(e.root.rglob('projects/*/*.jsonl'))}
        rep['seed_s'] = round(time.monotonic() - t0, 1)
        t0 = time.monotonic()
        e.start()
        e.wait('sessions open after the restart', lambda o: all(c['native_session'] for c in o['conversations']),
               timeout=120)
        rep['restart_to_open_s'] = round(time.monotonic() - t0, 2)
        b.originals, b.cold = [], set(b.routes)
        b.load_start = S.load()
        stats0, io0 = b.stats(), proc_io(e.proc.pid)
        started = time.monotonic()
        b.serve(args.samples, args.interval)
        window = time.monotonic() - started
        stats1, io1 = b.stats(), proc_io(e.proc.pid)
        rep['window_s'] = round(window, 1)
        n = len(b.originals)
        st = {k: stats1[k] - stats0[k] for k in ('observe_calls',)}
        st.update({f'store_{k}': stats1['store'][k] - stats0['store'][k] for k in stats1['store']})
        st['observe_calls_per_s'] = round(st['observe_calls'] / window, 1)
        io = io_delta(io0, io1, e.proc.pid)
        rep['counters'] = {'window': st, 'per_original': {k: round(v / max(n, 1), 1) for k, v in st.items()},
                           'io': io, 'io_per_original': {s: {k: round(v / max(n, 1)) for k, v in d.items()}
                                                         for s, d in io.items()},
                           'held': {k: stats1[k] for k in ('originals', 'deliveries')}}
        routes = S.Soak.report(b)['routes']
        rep['routes'] = {r: {'gateway': v['gateway'], 'originals': v['originals']} for r, v in routes.items()}
        rep['violations'] = sorted({x for o in b.originals for x in o['violations']})
        rep['load_average'] = [b.load_start, S.load()]
    finally:
        e.close()
    rep['ok'] = not rep.get('violations') and all(
        v['gateway']['warm']['complete_ms']['n'] > 0 for v in rep.get('routes', {}).values())
    text = json.dumps(rep, indent=1, sort_keys=True, default=str)
    if args.report:
        pathlib.Path(args.report).write_text(text + '\n')
    for r, v in rep.get('routes', {}).items():
        w = v['gateway']['warm']
        print(f"{r:16} admission p50/p95 {w['admission_ms']['p50_ms']}/{w['admission_ms']['p95_ms']}  "
              f"first text {w['first_text_ms']['p50_ms']}/{w['first_text_ms']['p95_ms']}  "
              f"complete {w['complete_ms']['p50_ms']}/{w['complete_ms']['p95_ms']} ms")
    print('counters per original:', rep.get('counters', {}).get('per_original'))
    sys.exit(0 if rep['ok'] else 1)


if __name__ == '__main__':
    main()
