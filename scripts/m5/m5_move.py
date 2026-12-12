#!/usr/bin/env python3
"""Driver of the M5 test move: R2 and R3 for ONE conversation
(docs/core-m5-test-move.md, runbooks R2/R3).

  m5_move.py PLAN.json preflight     read-only checks, no flag step
  m5_move.py PLAN.json r2            move the conversation to the new core
  m5_move.py PLAN.json say-new TEXT  a live message on the new core's web entry
  m5_move.py PLAN.json r3            roll it back to the old engine
  m5_move.py PLAN.json control-new OP stop or resume on the new core's web entry
  m5_move.py PLAN.json say-old TEXT  a live message on the old engine (owner socket)
  m5_move.py PLAN.json status        owner, handover, journal and both views

PLAN.json names the binaries, the flag store, the old engine's config (live)
or a scratch store (rehearsal), the new core's ready file and the work
directory. Every step is checked before the next one; any anomaly aborts the
handover (the conversation stays where it was) and exits non-zero. The move
record (WORK/moves.jsonl) keeps counts, ids and digests only, never message
text or account details.
"""
import gzip
import json
import pathlib
import subprocess
import sys
import time
import urllib.request
import uuid

PLAN = json.loads(pathlib.Path(sys.argv[1]).read_text())
KEY = PLAN['key']
WORK = pathlib.Path(PLAN['work'])
WORK.mkdir(parents=True, exist_ok=True)
LIVE = PLAN.get('store') is None


class Anomaly(Exception):
    pass


def record(event, **fields):
    line = {'at': time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime()), 'event': event, 'key': KEY, **fields}
    with open(WORK / 'moves.jsonl', 'a') as f:
        f.write(json.dumps(line) + '\n')
    print(json.dumps(line), flush=True)


def cli(*args, ok=True, timeout=300):
    r = subprocess.run([str(a) for a in args], capture_output=True, text=True, timeout=timeout)
    text = r.stdout.strip()
    try:
        out = json.loads(text) if text[:1] in '{[' or text == 'null' else text
    except ValueError:
        out = text
    if ok and r.returncode != 0:
        raise Anomaly(f'{pathlib.Path(str(args[0])).name} {" ".join(map(str, args[1:3]))} exited {r.returncode}: '
                      f'{r.stdout[-1500:]} {r.stderr[-1500:]}')
    return out


def flag(*args, ok=True):
    return cli(PLAN['flag'], PLAN['flag_store'], *args, ok=ok)


def entry():
    ready = json.loads(pathlib.Path(PLAN['entry_ready']).read_text())
    return 'http://' + ready['web']


def http(method, path, body=None, timeout=60):
    data = json.dumps(body).encode() if body is not None else None
    req = urllib.request.Request(entry() + path, data=data, method=method,
                                 headers={'Content-Type': 'application/json'})
    try:
        with urllib.request.urlopen(req, timeout=timeout) as r:
            return json.loads(r.read() or b'null')
    except urllib.error.HTTPError as e:
        raise Anomaly(f'new core {method} {path}: {e.code} {e.read()[:800]!r}')


def wait(what, pred, timeout):
    deadline = time.time() + timeout
    last = None
    while time.time() < deadline:
        try:
            value = pred()
            if value:
                return value
        except (OSError, KeyError, Anomaly) as e:
            last = e
        time.sleep(1)
    raise Anomaly(f'timed out waiting for {what} ({last})')


def old_store_args():
    """A fresh read-only snapshot of the live store, or the rehearsal store."""
    if not LIVE:
        return ['--store', PLAN['store']]
    snap = WORK / f'snapshot-{int(time.time() * 1000)}.sqlite3'
    cli(PLAN['gateway'], 'continuity', 'snapshot', '--config', PLAN['gateway_config'], '--out', snap,
        '--floor-gb', PLAN.get('floor_gb', 100))
    return ['--store', snap]


def drop_snapshot(args):
    if LIVE and args[0] == '--store':
        for suffix in ('', '-wal', '-shm', '.source'):
            pathlib.Path(str(args[1]) + suffix).unlink(missing_ok=True)


def native_goals(bundle):
    """The adapter's goal read for the conversation's effective native session."""
    session = ((bundle['contract'].get('native') or {}).get('effective') or {}).get('session')
    if not session or not PLAN.get('goal_read'):
        return None
    out = WORK / f'native-goals-{int(time.time() * 1000)}.json'
    r = subprocess.run([*PLAN['goal_read'], session], capture_output=True, text=True, timeout=60)
    if r.returncode != 0:
        raise Anomaly(f'goal read failed for the effective session: {r.stderr[-500:]}')
    out.write_text(r.stdout)
    return out


def old_export(out, goals=None):
    args = old_store_args()
    try:
        extra = ['--native-goals', goals] if goals else []
        report = cli(PLAN['gateway'], 'continuity', 'export', *args, '--topic', KEY, '--out', out,
                     '--floor-gb', PLAN.get('floor_gb', 100), *extra)
    finally:
        drop_snapshot(args)
    if not report.get('ok') or report.get('conversations_with_losses') or report.get('conversations_inconclusive'):
        raise Anomaly(f'export not clean: {report}')
    with gzip.open(out) as f:
        return json.load(f), report


def old_view(tag):
    b, _ = old_export(WORK / f'view-{tag}-{int(time.time() * 1000)}.json.gz')
    return b


def old_can_serve():
    """The old engine can serve the conversation (M5 finding 1): its last turn
    did not fail with topic_native_session_unavailable, and its native session
    is resumable (the last turn with a native session has the scope and body
    the old engine resumes with) or there is none yet (a fresh session).
    Live: the conversation is also opted in to the flag in the running
    Gateway's profile ([engine_flag] topics)."""
    import sqlite3
    chat, thread = (int(x) for x in KEY.split(':'))
    args = old_store_args()
    try:
        db = sqlite3.connect(f'file:{args[1]}?mode=ro', uri=True)
        last = db.execute(
            "SELECT t.id, t.status, (SELECT reason FROM turn_failure_reasons f WHERE f.turn_id=t.id)"
            " FROM turns t JOIN sessions s ON s.id=t.session_id WHERE s.chat_id=?1 AND s.thread_id=?2"
            " ORDER BY t.id DESC LIMIT 1", (chat, thread)).fetchone()
        native = db.execute(
            "SELECT t.id, t.native_thread_id, t.execution_native_scope IS NOT NULL AND t.execution_body IS NOT NULL"
            " FROM turns t JOIN sessions s ON s.id=t.session_id WHERE s.chat_id=?1 AND s.thread_id=?2"
            " AND t.native_thread_id IS NOT NULL AND t.execution_generation IS NOT NULL"
            # Turns an R3 imported (no execution generation) are history only:
            # the old engine never resumes their session.
            " ORDER BY t.id DESC LIMIT 1", (chat, thread)).fetchone()
    finally:
        drop_snapshot(args)
    reasons = []
    if last and last[1] == 'failed' and last[2] == 'topic_native_session_unavailable':
        reasons.append(f'last turn {last[0]} failed topic_native_session_unavailable')
    if native and not native[2]:
        reasons.append(f'native session of turn {native[0]} is not resumable (no scope/body)')
    if LIVE:
        import tomllib
        with open(PLAN['gateway_config'], 'rb') as f:
            topics = (tomllib.load(f).get('engine_flag') or {}).get('topics') or []
        if KEY not in topics and '*' not in topics:
            reasons.append('not opted in: [engine_flag] topics of the running Gateway lacks it')
    return {'servable': not reasons, 'reasons': reasons, 'last_turn': last and [last[0], last[1]],
            'native': 'fresh' if not native else ('resumable' if native[2] else 'unresumable')}


def old_at_rest(bundle):
    c = bundle['contract']
    active = [g for g in c.get('goals', []) if g.get('status') == 'active' or g.get('state') == 'active']
    return not (c.get('native') or {}).get('running') and not active


def obligations():
    """The conversation's cross-session obligations (M4 r8 ledger) and the
    state of their events: every event emitted must carry exactly one receipt
    by the engine that owned the requester when it was delivered."""
    events = flag('obligations', KEY) or []
    ids = {e['obligation']['id'] for e in events}
    undelivered = [e['event_id'] for e in events if not e.get('receipt')]
    return {'obligations': len(ids), 'events': len(events), 'undelivered': undelivered,
            'open': sorted({e['obligation']['id'] for e in events if e['obligation'].get('state') == 'open'})}


def check_obligations(step, before=None):
    now = obligations()
    if now['undelivered']:
        raise Anomaly(f'{step}: obligation events without a receipt: {now["undelivered"]}')
    if before is not None and now['events'] < before['events']:
        raise Anomaly(f'{step}: obligation events lost: {before["events"]} -> {now["events"]}')
    record(f'{step}.obligations', obligations=now['obligations'], events=now['events'], open=len(now['open']))
    return now


def owner():
    return flag('owner', KEY)


def bot_updates(bundle):
    """Updates the bot itself wrote (a topic's creation message): not human
    originals, and the translation does not carry them."""
    t = bundle['tables'].get('incoming_updates') or {'columns': [], 'rows': []}
    out = set()
    for row in t['rows']:
        u = dict(zip(t['columns'], row))
        try:
            payload = json.loads(u.get('payload_json') or '{}')
        except ValueError:
            continue
        if ((payload.get('message') or {}).get('from') or {}).get('is_bot'):
            out.add(f'telegram:{u["update_id"]}')
    return out


def originals_view(bundle, humans_only=False):
    c = bundle['contract']
    skip = bot_updates(bundle) if humans_only else set()
    view = {o['ref']: o['outcome'] for o in c.get('originals', []) if o['ref'] not in skip}
    view.update({'instruction:' + w['ref']: w['outcome'] for w in c.get('work', [])})
    return view


def new_view():
    obs = http('GET', '/v1/observe')
    return {o['dedup']: o for o in obs.get('originals', []) if o.get('conversation') == KEY}


def preflight():
    own = owner()
    handover = flag('handover', KEY)
    b, report = old_export(WORK / f'preflight-{int(time.time() * 1000)}.json.gz')
    goals = native_goals(b)
    serve = old_can_serve()
    result = {'owner': own, 'handover': handover, 'old_at_rest': old_at_rest(b), 'old_can_serve': serve,
              'originals': len(b['contract'].get('originals', [])), 'work': len(b['contract'].get('work', [])),
              'losses': report.get('conversations_with_losses'), 'native_goal_read': bool(goals)}
    try:
        result['new_core'] = http('GET', '/v1/health')
    except (OSError, Anomaly) as e:
        result['new_core'] = f'unreachable: {e}'
    record('preflight', **{k: v for k, v in result.items() if k != 'owner'}, owner_engine=own.get('engine'),
           revision=own.get('revision'))
    return result


def r2():
    own = owner()
    if own.get('engine') != 'old' or flag('handover', KEY):
        raise Anomaly(f'not on the old engine at rest in the flag: {own}')
    rev = own.get('revision', 0)
    serve = old_can_serve()
    if not serve['servable']:
        raise Anomaly(f'the old engine cannot serve this conversation: {serve["reasons"]}')
    ledger = check_obligations('r2.before')
    h = flag('begin', KEY, 'new', 600000)
    hid = h['id']
    record('r2.begin', handover=hid, revision=rev)
    try:
        wait('old engine at rest', lambda: old_at_rest(old_view('rest')), 600)
        flag('at-rest', hid)
        evidence = PLAN.get('writer_evidence', 'not-declared')
        flag('writer', hid, evidence)
        base = WORK / 'base.json.gz'
        probe, _ = old_export(WORK / 'probe.json.gz')
        goals = native_goals(probe)
        m1, report = old_export(base, goals)
        if goals:
            unknown = [g for g in m1['contract'].get('goals', []) if g.get('state') == 'unknown']
            if unknown:
                raise Anomaly(f'native goal still unknown after the goal read: {len(unknown)}')
        flag('exported', hid, m1['sha256'])
        flag('positioned', hid)
        record('r2.exported', handover=hid, digest=m1['sha256'], originals=len(m1['contract'].get('originals', [])),
               work=len(m1['contract'].get('work', [])), rows=report['bundles'][0]['summary']['rows_carried'])
        core = cli(PLAN['bridge'], 'to-core', base, KEY, PLAN['harness'], PLAN['being'], PLAN['embodiment'],
                   WORK / 'files')
        (WORK / 'core.json').write_text(json.dumps(core))
        imported = http('POST', '/v1/handover/import', core)
        if not imported.get('hold'):
            raise Anomaly(f'import refused: {imported}')
        flag('imported', hid)
        verify = http('POST', '/v1/handover/verify', core)
        if not verify.get('clean'):
            raise Anomaly(f'verify not clean: {verify}')
        # Against the expected result built from the old engine's originals:
        # each once, with its outcome.
        expected = originals_view(m1, humans_only=True)
        got = new_view()
        mapped = {}
        for ref in expected:
            kind, ident = ref.split(':', 1)
            dedup = {'telegram': f'tg:{ident}', 'conversation': f'web:{ident}'}.get(kind, ref)
            mapped[ref] = got.get(dedup, {}).get('outcome')
        missing = [r for r, o in mapped.items() if o is None]
        if missing or len(got) != len(expected):
            raise Anomaly(f'expected originals differ: missing={missing} new={len(got)} old={len(expected)}')
        flag('verified', hid, 'clean')
        record('r2.verified', handover=hid, originals=len(got),
               outcomes={r: [expected[r], mapped[r]] for r in expected})
        flipped = flag('flip', hid)
        if flipped.get('engine') != 'new' or flipped.get('revision') != rev + 1:
            raise Anomaly(f'flip gave {flipped}')
        record('r2.flipped', handover=hid, revision=flipped['revision'])
    except Exception as e:
        flag('abort', hid, f'm5 r2: {str(e)[:200]}', ok=False)
        record('r2.aborted', handover=hid, reason=str(e)[:300])
        raise
    flag('release', hid)
    record('r2.released', handover=hid)
    check_obligations('r2.after', ledger)
    return owner()


def r3():
    own = owner()
    if own.get('engine') != 'new' or flag('handover', KEY):
        raise Anomaly(f'not on the new core at rest in the flag: {own}')
    rev = own['revision']
    ledger = check_obligations('r3.before')
    h = flag('begin', KEY, 'old', 600000)
    hid = h['id']
    record('r3.begin', handover=hid, revision=rev)
    try:
        http('POST', '/v1/handover/hold', {'conversation': KEY, 'handover': hid})

        def quiet():
            r = http('GET', f'/v1/handover/rest/{KEY}').get('rest') or {}
            return r.get('held') and not r.get('running_turn') and not r.get('in_flight') and not r.get('delivering')
        # R2/R3 step 3 (M4 reviews r2, r3): quiet under the hold, the
        # external writer asked to yield for this handover, then end-writer
        # takes the evidence and ends the worker; at rest only once no
        # writer is left. Without evidence it is refused and the handover
        # aborts.
        wait('new core quiet under the hold', quiet, 600)
        http('POST', '/v1/handover/yield-writer', {'conversation': KEY, 'handover': hid})
        try:
            wait('probe answered', lambda: http('GET', f'/v1/handover/rest/{KEY}').get('writer') is not None, 5)
        except Anomaly:
            pass  # end-writer decides: with no evidence it is refused
        writer = http('POST', '/v1/handover/end-writer', {'conversation': KEY})
        if 'writer' not in writer:
            raise Anomaly(f'no writer evidence: {writer}')
        wait('new core at rest with no writer left', lambda: http('GET', f'/v1/handover/rest/{KEY}').get('at_rest'), 120)
        flag('at-rest', hid)
        flag('writer', hid, 'not-declared' if writer.get('writer') == 'not_declared' else writer.get('evidence') or 'none')
        core = http('GET', f'/v1/handover/export/{KEY}')
        (WORK / 'core-back.json').write_text(json.dumps(core))
        flag('exported', hid, core['digest'])
        flag('positioned', hid)
        record('r3.exported', handover=hid, digest=core['digest'], writer=writer.get('writer'))
        back = WORK / 'back.json.gz'
        carried = cli(PLAN['bridge'], 'to-old', WORK / 'core-back.json', WORK / 'base.json.gz', back)
        for update in carried.get('carry', []):
            flag('admit', KEY, 'new', 'telegram', 'human', f'carry:tg:{update["update_id"]}', json.dumps(update))
        for web in carried.get('carry_web', []):
            flag('admit', KEY, 'new', 'web', 'human', f'carry:web:{web["id"]}', json.dumps({'submit': web['submit']}))
        # Instructions the new core never sent to its harness run on the old
        # engine under their own id; answers to the ones it ran return
        # through the obligation ledger (M4 r8), never carried here.
        for i in carried.get('carry_instructions', []):
            flag('admit', KEY, 'new', 'session_request', 'return', f'carry:instruction:{i}',
                 json.dumps({'carry_instruction': i}))
        target = ['--config', PLAN['gateway_config']] if LIVE else ['--store', PLAN['store']]
        report = cli(PLAN['gateway'], 'continuity', 'import', back, *target)
        if not report.get('ok') or report.get('discrepancies'):
            raise Anomaly(f'import into the old store not clean: {report}')
        flag('imported', hid)
        after = old_view('r3')
        base = json.load(gzip.open(WORK / 'base.json.gz'))
        before, now = originals_view(base), originals_view(after)
        lost = [r for r in before if r not in now]
        if lost:
            raise Anomaly(f'originals lost on the way back: {lost}')
        flag('verified', hid, 'clean')
        record('r3.verified', handover=hid, carry=len(carried.get('carry', [])),
               carry_web=len(carried.get('carry_web', [])), carry_instructions=len(carried.get('carry_instructions', [])), imported=report.get('rows', report.get('imported')),
               originals_before=len(before), originals_after=len(now),
               changed={r: [before.get(r), now[r]] for r in now if before.get(r) != now[r]})
        flipped = flag('flip', hid)
        if flipped.get('engine') != 'old' or flipped.get('revision') != rev + 1:
            raise Anomaly(f'flip back gave {flipped}')
        record('r3.flipped', handover=hid, revision=flipped['revision'])
    except Exception as e:
        flag('abort', hid, f'm5 r3: {str(e)[:200]}', ok=False)
        record('r3.aborted', handover=hid, reason=str(e)[:300])
        raise
    flag('release', hid)
    record('r3.released', handover=hid)
    # Give the old engine time to deliver any event pending for it, then
    # every event must hold its one receipt.
    if LIVE:
        try:
            wait('obligation receipts', lambda: not obligations()['undelivered'], 120)
        except Anomaly:
            pass
    check_obligations('r3.after', ledger)
    return owner()


def say_new(text):
    if owner().get('engine') != 'new':
        raise Anomaly('the new core does not own the conversation')
    before = set(new_view())
    client_id = f'm5-{uuid.uuid4()}'
    sent = http('POST', f'/v1/conversations/{KEY}/messages', {'text': text, 'client_id': client_id})
    original = sent.get('original')
    if not original:
        raise Anomaly(f'not accepted on the new core: {sent}')

    def answered():
        mine = [o for d, o in new_view().items() if d not in before]
        return mine and all(o.get('outcome') == 'settled' and o.get('answers', 0) >= 1 for o in mine) and mine
    mine = wait('the new core answers', answered, PLAN.get('turn_timeout', 600))
    web = http('GET', f'/v1/conversations/{KEY}/messages')
    web = web.get('messages', []) if isinstance(web, dict) else web
    shown = [m for m in web if original in (m.get('covers') or []) or m.get('reply_to') == client_id]
    record('say-new', original=original, answers=[o.get('answers') for o in mine], parts=len(shown))
    return {'original': original, 'answer': [m.get('text') for m in shown]}


def control_new(op):
    """A web control on the new core (stop, resume): the human's stop must
    stop the conversation and show it stopped, and resume must bring it back."""
    if owner().get('engine') != 'new':
        raise Anomaly('the new core does not own the conversation')
    out = http('POST', f'/v1/conversations/{KEY}/control', {'op': op})
    obs = http('GET', '/v1/observe')
    conv = next((c for c in obs.get('conversations', []) if c.get('id') == KEY), {})
    record('control-new', op=op, stopped=bool(conv.get('stopped')), stop_state=conv.get('stop_state'))
    return {'reply': out, 'stopped': conv.get('stopped'), 'stop_state': conv.get('stop_state')}


def say_old(text):
    if owner().get('engine') != 'old':
        raise Anomaly('the old engine does not own the conversation')
    if not LIVE:
        raise Anomaly('say-old needs the live old engine')
    control = lambda *a: cli(PLAN['gateway'], '--control', PLAN['gateway_config'], *a, timeout=30)
    binding = control('presentation', 'list', '0', '0')['result']['binding']
    request = {'id': str(uuid.uuid4()), 'binding': binding, 'text': f'#{PLAN["selector"]} {text}',
               'client': {'surface': 'deploy-canary'}}
    submitted = control('input', 'submit', json.dumps(request))['result']
    routing = submitted.get('routing') or {}
    if routing.get('label') != PLAN['selector'] or not routing.get('instruction'):
        raise Anomaly(f'not routed to {PLAN["selector"]}: {submitted.get("phase")} {routing}')
    instruction = routing['instruction']

    def delivered():
        d = control('input', 'delivery', instruction)['result']
        return (d.get('incorporation') or {}).get('state') == 'verified' and d
    d = wait('the old engine answers', delivered, PLAN.get('turn_timeout', 600))
    record('say-old', instruction=instruction, incorporation=d['incorporation']['state'],
           publication=(d.get('publication') or {}).get('state'))
    return {'instruction': instruction, 'delivery': d}


def status():
    out = {'owner': owner(), 'handover': flag('handover', KEY), 'journal': len(flag('journal', KEY) or []),
           'ledger': obligations(),
           'history': flag('history', KEY)}
    try:
        out['new'] = {d: {k: o.get(k) for k in ('outcome', 'answers', 'phase')} for d, o in new_view().items()}
    except (OSError, Anomaly) as e:
        out['new'] = f'unreachable: {e}'
    return out


if __name__ == '__main__':
    step = sys.argv[2]
    try:
        result = {'preflight': preflight, 'r2': r2, 'r3': r3, 'status': status,
                  'say-new': lambda: say_new(sys.argv[3]), 'say-old': lambda: say_old(sys.argv[3]),
                  'control-new': lambda: control_new(sys.argv[3])}[step]()
        print(json.dumps({'ok': True, 'step': step, 'result': result}, default=str))
    except Anomaly as e:
        print(json.dumps({'ok': False, 'step': step, 'anomaly': str(e)}))
        sys.exit(1)
