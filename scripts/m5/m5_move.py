#!/usr/bin/env python3
"""Driver of the M5 test move: R2 and R3 for ONE conversation
(docs/core-m5-test-move.md, runbooks R2/R3).

  m5_move.py PLAN.json preflight     read-only checks, no flag step
  m5_move.py PLAN.json r2            move the conversation to the new core
  m5_move.py PLAN.json stage1 W1     the re-run before the flag (run, old-engine answer, teach W1)
  m5_move.py PLAN.json stage2 W1 W2  the re-run with the flag, R2 to close; stops at the first failure
  m5_move.py PLAN.json run           open a run (the close step judges the current run)
  m5_move.py PLAN.json restore-check the topic's isolated restore, exact, with the originals sent
  m5_move.py PLAN.json say-new TEXT [EXPECT [ROLE]]  a message on the new core; its final visible reply
  m5_move.py PLAN.json close         bound to the run: both owner changes, every stage, relay, other topics
  m5_move.py PLAN.json r3            roll it back to the old engine
  m5_move.py PLAN.json control-new OP stop or resume on the new core's web entry
  m5_move.py PLAN.json say-old TEXT [EXPECT [ROLE]]  via the owner socket; its reply in the DaimonApp projection
  m5_move.py PLAN.json observe-old INSTRUCTION [EXPECT [ROLE]]  the verdict of a sent say-old input, nothing sent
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
import os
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


class Fatal(Anomaly):
    """An anomaly no further waiting can change."""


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
        except Fatal:
            raise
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


def old_export(out, goals=None, topic=None):
    args = old_store_args()
    try:
        extra = ['--native-goals', goals] if goals else []
        report = cli(PLAN['gateway'], 'continuity', 'export', *args, '--topic', topic or KEY, '--out', out,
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
        if topics != [KEY]:
            reasons.append(f'not opted in alone: [engine_flag] topics of the running Gateway is {topics}, not [{KEY!r}]')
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


def acceptance_report():
    """The conversation's acceptance report (scripts/topic_acceptance.py), the
    last argument of what gives it to the new core. The way back (r3) has none."""
    return [PLAN['acceptance']] if PLAN.get('acceptance') else []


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
    # What r2 would be told: refused with the rows it would lose, or accepted.
    judged = cli(PLAN['flag'], 'acceptance', KEY, *acceptance_report(), ok=False)
    result['acceptance'] = judged if 'error' in judged else {'accepted': judged.get('commit'), 'words': judged.get('words')}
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
    h = flag('begin', KEY, 'new', 600000, *acceptance_report())
    hid = h['id']
    record('r2.begin', handover=hid, revision=rev)
    try:
        if LIVE:
            # R2's explicit step (M5 review r1): the topic's open session
            # requests enter the ledger before its owner changes.
            prepared = cli(PLAN['gateway'], 'continuity', 'prepare-r2', '--config', PLAN['gateway_config'], '--topic', KEY)
            record('r2.prepared', handover=hid, registered=len(prepared.get('registered', [])))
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
        report = cli(PLAN['gateway'], 'continuity', 'import', back, *target, '--handover', hid)
        if not report.get('ok') or report.get('discrepancies'):
            raise Anomaly(f'import into the old store not clean: {report}')
        # C3 (M5 reviews r1, r2): the history of the stay is pending for the
        # old native session, keyed by this handover.
        history = report.get('history') or {}
        if 'error' in history:
            raise Anomaly(f'the history of the stay was not prepared: {history["error"]}')
        flag('imported', hid)
        after = old_view('r3')
        base = json.load(gzip.open(WORK / 'base.json.gz'))
        before, now = originals_view(base), originals_view(after)
        lost = [r for r in before if r not in now]
        if lost:
            raise Anomaly(f'originals lost on the way back: {lost}')
        flag('verified', hid, 'clean')
        record('r3.verified', handover=hid, history_route=(history.get('pending') or {}).get('route'),
               history_turns=len(history.get('turns') or []), carry=len(carried.get('carry', [])),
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


# The roles whose reply must contain a given word (M5 review r3): never
# checked against a missing word.
EXPECTING = {'teach-w1', 'ask-w1', 'teach-w2', 'ask-w2'}


# The recall roles (M5 review r4): the word itself, whole, after case and
# punctuation are normalized; 'ceibo77' never proves 'ceibo7'.
RECALL = {'ask-w1', 'ask-w2'}


def words(text):
    import re
    import unicodedata
    folded = unicodedata.normalize('NFKD', text or '').encode('ascii', 'ignore').decode().lower()
    return re.findall(r'[a-z0-9]+', folded)


def contains(text, expect, role):
    if expect is None or not str(expect).strip():
        if role in EXPECTING:
            raise Anomaly(f'{role} needs the expected word')
        return True
    if role in RECALL:
        wanted = words(expect)
        got = words(text)
        return bool(wanted) and any(got[i:i + len(wanted)] == wanted for i in range(len(got)))
    return expect.lower() in (text or '').lower()


def check_words(*words):
    """The stage words (M5 review r3): given, one word each, distinct."""
    import re
    if any(not w or not re.fullmatch(r'[A-Za-z][A-Za-z0-9]{3,40}', w) for w in words):
        raise Anomaly(f'stage words must be single words of 4-41 letters/digits: {words}')
    if len(set(w.lower() for w in words)) != len(words):
        raise Anomaly('the stage words must differ')


def run_records():
    """The move record of the current run: everything since its last
    'run.start' (the run the close step judges)."""
    lines = [json.loads(l) for l in open(WORK / 'moves.jsonl')] if (WORK / 'moves.jsonl').exists() else []
    starts = [i for i, r in enumerate(lines) if r['event'] == 'run.start']
    if not starts:
        raise Anomaly('no run started (run step)')
    return lines[starts[-1]:]


def start_run():
    """Opens a run: its id, the owner and its revision now, the time."""
    own = owner()
    if own.get('engine') != 'old' or flag('handover', KEY):
        raise Anomaly(f'a run starts on the old engine at rest: {own}')
    run = str(uuid.uuid4())
    record('run.start', run=run, revision=own.get('revision', 0))
    return {'run': run, 'owner': own}


def delivery_state(d):
    s = d.get('state')
    return s.get('state') if isinstance(s, dict) else s


def say_new(text, expect=None, role='ask'):
    """One message on the new core's web entry (M5 review r2): its final
    visible reply is one answer turn, with exactly one published part per
    index from 0 to parts-1, covering the original sent; the expected word is
    checked on that visible text."""
    if owner().get('engine') != 'new':
        raise Anomaly('the new core does not own the conversation')
    if expect is None and role in EXPECTING:
        raise Anomaly(f'{role} needs the expected word')
    client_id = f'm5-{uuid.uuid4()}'
    sent = http('POST', f'/v1/conversations/{KEY}/messages', {'text': text, 'client_id': client_id})
    original = sent.get('original')
    if not original:
        raise Anomaly(f'not accepted on the new core: {sent}')

    def final():
        obs = http('GET', '/v1/observe')
        o = next((x for x in obs.get('originals', []) if x.get('id') == original), None)
        if not o or o.get('outcome') != 'settled':
            return None
        ds = [d for d in obs.get('deliveries', []) if d.get('kind') == 'answer' and original in (d.get('covers') or [])]
        if not ds or any(delivery_state(d) != 'published' for d in ds):
            return None
        turns = {d.get('turn') for d in ds}
        parts = {d.get('parts') for d in ds}
        if len(turns) != 1 or len(parts) != 1:
            raise Anomaly(f'not one answer turn: turns={sorted(map(str, turns))} parts={sorted(map(str, parts))}')
        indices = sorted(d.get('part') for d in ds)
        n = next(iter(parts))
        if len(indices) > n or len(set(indices)) != len(indices):
            raise Anomaly(f'parts {indices} for {n}')
        return (o, ds) if indices == list(range(n)) else None
    o, ds = wait('the final visible reply on the new core', final, PLAN.get('turn_timeout', 600))
    answer = '\n'.join(d.get('text') or '' for d in sorted(ds, key=lambda d: d['part']))
    if 'daimon-result' in answer:
        raise Anomaly('a declaration reached the visible reply')
    if not contains(answer, expect, role):
        raise Anomaly(f'the reply does not contain the expected word: {answer[:300]!r}')
    record('say-new', role=role, client=client_id, original=original, turn=ds[0].get('turn'), parts=len(ds),
           expected=expect is not None, matched=True)
    return {'original': original, 'answer': answer}


def control_new(op):
    """A web control on the new core (stop, resume): accepted, then its state
    confirmed (stopped, then serving again)."""
    if owner().get('engine') != 'new':
        raise Anomaly('the new core does not own the conversation')
    if op not in ('stop', 'resume'):
        raise Anomaly(f'unknown control {op}')
    out = http('POST', f'/v1/conversations/{KEY}/control', {'op': op})
    if not isinstance(out, dict) or out.get('ok') is not True or out.get('journaled'):
        raise Anomaly(f'{op} not accepted: {out}')
    want = op == 'stop'

    def confirmed():
        conv = next((c for c in http('GET', '/v1/observe').get('conversations', []) if c.get('id') == KEY), {})
        return conv if bool(conv.get('stopped')) == want and (conv.get('stop_state') == 'stopped') == want else None
    conv = wait(f'{op} confirmed', confirmed, 120)
    record('control-new', op=op, confirmed=True, stop_state=conv.get('stop_state'))
    return {'op': op, 'stopped': conv.get('stopped')}


def gateway_control(*args):
    """The old engine's owner socket: {'ok': true, 'result': {...}}; the
    result is returned (M5 review r3: never the root)."""
    out = cli(PLAN['gateway'], '--control', PLAN['gateway_config'], *args, timeout=30)
    if not isinstance(out, dict) or out.get('ok') is not True or not isinstance(out.get('result'), dict):
        raise Anomaly(f'control {" ".join(map(str, args[:2]))}: {str(out)[:300]}')
    return out['result']


def observe_old_step(instruction, expect, role):
    """observe-old: the verdict of a say-old input this run sent whose
    reading was interrupted (no new input). It recovers the run's pending
    'say-old.sent' record (run, step, input UUID, text digest, expectation)
    whose input is this instruction's source, and closes it with the
    verdict (M5 exit review)."""
    import hashlib
    recs = run_records()
    run = recs[0].get('run')
    db = old_db()
    try:
        row = db.execute("SELECT json_extract(i.doc,'$.text'), x.event_id, x.channel FROM interaction_instructions i"
                         " JOIN interaction_sources x ON x.id=i.input_id WHERE i.id=?1", (instruction,)).fetchone()
    finally:
        db.close()
    if not row or row[2] != 'conversation':
        raise Anomaly(f'unknown instruction {instruction}')
    closed = {r.get('input') for r in recs if r['event'] == 'say-old'}
    pending = [r for r in recs if r['event'] == 'say-old.sent' and r.get('run') == run
               and r.get('input') == row[1] and r['input'] not in closed]
    if not pending:
        raise Anomaly(f'no pending say-old of this run sent instruction {instruction}')
    sent = pending[-1]
    if hashlib.sha256((row[0] or '').encode()).hexdigest() != sent.get('text_sha256'):
        raise Anomaly('the instruction does not carry the text this run sent')
    if role is not None and role != 'ask' and role != sent.get('role'):
        raise Anomaly(f'sent as {sent.get("role")}, not {role}')
    if expect is not None and expect != sent.get('expect'):
        raise Anomaly('the expectation differs from the one recorded at the send')
    return observe_old(instruction, {'id': row[1], 'text': row[0]}, sent.get('expect'), sent.get('role'))


def visible_text(item):
    """The full visible text of a presentation item: the page carries a
    preview only, so the text is read part by part (presentation part)."""
    if isinstance(item.get('text'), str):
        return item['text']
    # The item's revision can change between the page and the part read
    # (its publication state moves on, M5 re-run 2026-12-12): read the page
    # again and restart from offset 0, a bounded number of times.
    for _ in range(5):
        text, offset = '', 0
        try:
            while offset is not None:
                part = gateway_control('presentation', 'part', item['id'], item['revision'], str(offset))
                if part.get('revision') != item['revision']:
                    raise Anomaly('the reply changed while it was read')
                text += part.get('text') or ''
                offset = part.get('next_offset')
            return text
        except Anomaly as e:
            if 'revision changed' not in str(e) and 'changed while it was read' not in str(e):
                raise
            time.sleep(1)
            newest = str(2 ** 63 - 1)
            page = gateway_control('presentation', 'before', newest, newest).get('items') or []
            item = next((i for i in page if i.get('id') == item['id']), None)
            if not item:
                raise Anomaly('the reply left the projection while it was read')
            if isinstance(item.get('text'), str):
                return item['text']
    raise Anomaly('the reply kept changing while it was read')


def old_db():
    import sqlite3
    import tomllib
    with open(PLAN['gateway_config'], 'rb') as f:
        db_path = tomllib.load(f)['db_path']
    return sqlite3.connect(f'file:{db_path}?mode=ro', uri=True)


def say_old(text, expect=None, role='ask'):
    """One input through the owner socket (as DaimonApp sends it), routed to
    this conversation on the old engine (M5 reviews r2, r3): waits for the
    reply in the DaimonApp projection (result.items) linked to the
    instruction's request, exactly one, after its own turn completed; its
    full text (presentation part when the page has only a preview) is checked
    for the expected word."""
    import hashlib
    if owner().get('engine') != 'old':
        raise Anomaly('the old engine does not own the conversation')
    if not LIVE:
        raise Anomaly('say-old needs the live old engine')
    if expect is None and role in EXPECTING:
        raise Anomaly(f'{role} needs the expected word')
    run = run_records()[0].get('run')
    binding = gateway_control('presentation', 'list', '0', '0')['binding']
    request = {'id': str(uuid.uuid4()), 'binding': binding, 'text': f'#{PLAN["selector"]} {text}',
               'client': {'surface': 'deploy-canary'}}
    # Before the send (M5 exit review): this run sends this input for this
    # step; observe-old recovers only such a pending record.
    record('say-old.sent', run=run, role=role, input=request['id'],
           text_sha256=hashlib.sha256(request['text'].encode()).hexdigest(), expect=expect)
    submitted = gateway_control('input', 'submit', json.dumps(request))
    instruction = (submitted.get('routing') or {}).get('instruction')
    if not instruction:
        raise Anomaly(f'not routed: {submitted.get("phase")} {submitted.get("routing")}')
    return observe_old(instruction, request, expect, role)


def observe_old(instruction, request, expect, role):
    """The verdict of one say-old input already submitted (its instruction):
    the same checks as say-old, without sending anything."""
    import hashlib
    chat, thread = (int(x) for x in KEY.split(':'))
    newest = str(2 ** 63 - 1)

    def final():
        db = old_db()
        try:
            row = db.execute("SELECT json_extract(i.doc,'$.local_turn'), s.chat_id, s.thread_id,"
                             " json_extract(i.doc,'$.text'), i.input_id FROM interaction_instructions i"
                             " JOIN sessions s ON s.id=i.session_id WHERE i.id=?1", (instruction,)).fetchone()
            if row and (row[1], row[2]) != (chat, thread):
                raise Fatal(f'routed to another topic: {row[1]}:{row[2]}')
            if not row or row[0] is None:
                return None
            status = db.execute('SELECT status FROM turns WHERE id=?1', (row[0],)).fetchone()
            requests = {r[0] for r in db.execute(
                'SELECT request_id FROM interaction_request_links WHERE instruction_id=?1', (instruction,))}
            source = db.execute('SELECT origin_chat, origin_thread, channel, event_id FROM interaction_sources'
                                ' WHERE id=?1', (row[4],)).fetchone()
        finally:
            db.close()
        if not status or status[0] != 'completed':
            if status and status[0] not in ('running', 'queued', 'pending', 'completed'):
                raise Fatal(f'the answer turn ended {status[0]}')
            return None
        if not requests:
            raise Fatal('the instruction has no request')
        items = gateway_control('presentation', 'before', newest, newest).get('items') or []
        mine = [i for i in items if i.get('kind') == 'worker_result'
                and requests & ({i.get('request_id')} | set(i.get('request_ids') or []))]
        return (row, mine, requests, source) if mine else None
    row, mine, requests, source = wait('the visible reply in the DaimonApp projection', final,
                                       PLAN.get('turn_timeout', 600))
    if len(mine) != 1:
        raise Anomaly(f'not exactly one visible reply: {len(mine)}')
    if row[3] != request['text']:
        raise Anomaly('the original did not keep its text')
    if not source or (source[2], source[3]) != ('conversation', request['id']):
        raise Anomaly(f'the instruction is not linked to its source input: {row[4]} {source and source[2:]}')
    visible = visible_text(mine[0])
    if 'daimon-result' in visible:
        raise Anomaly('a declaration reached the visible reply')
    if not contains(visible, expect, role):
        raise Anomaly(f'the reply does not contain the expected word: {visible[:300]!r}')
    record('say-old', role=role, input=request['id'], source_id=row[4], instruction=instruction, turn=row[0],
           item=mine[0].get('id'),
           requests=sorted(requests), source=f'{source[0]}:{source[1]}' if source else None,
           text_sha256=hashlib.sha256(request['text'].encode()).hexdigest(),
           expected=expect is not None, matched=True)
    return {'instruction': instruction, 'answer': visible}


def restore_check():
    """Before R2 (M5 reviews r1-r4): this topic's isolated restore, exact,
    holding each instruction its say-old steps routed here, with its literal
    text and its link to the source input; each original (the input's UUID)
    in its own source conversation, by a read bounded to that UUID (owner,
    text, link), so a loss elsewhere in that conversation does not block."""
    import hashlib
    import sqlite3
    out = WORK / f'restore-{int(time.time() * 1000)}'
    b, report = old_export(out.with_suffix('.json.gz'))
    restored = cli(PLAN['gateway'], 'continuity', 'restore', out.with_suffix('.json.gz'), '--into', out, '--store-only',
                   '--floor-gb', PLAN.get('floor_gb', 100), ok=False)
    if not isinstance(restored, dict) or not (restored.get('verify') or {}).get('store_restored_exactly'):
        raise Anomaly(f'the isolated restore is not exact: {str(restored)[:400]}')
    sent = [r for r in run_records() if r['event'] == 'say-old']
    if not sent:
        raise Anomaly('no say-old original in this run')
    missing = []
    db = sqlite3.connect(f'file:{out / "state.sqlite"}?mode=ro', uri=True)
    try:
        for r in sent:
            got = db.execute("SELECT i.input_id, json_extract(i.doc,'$.text'), s.chat_id || ':' || s.thread_id"
                             " FROM interaction_instructions i JOIN sessions s ON s.id=i.session_id WHERE i.id=?1",
                             (r['instruction'],)).fetchone()
            if not got:
                missing.append(f'instruction {r["instruction"]} not in the restore')
            elif got[2] != KEY:
                missing.append(f'instruction {r["instruction"]} restored in {got[2]}')
            elif got[0] != r.get('source_id'):
                missing.append(f'instruction {r["instruction"]} not linked to its source {r.get("source_id")}')
            elif hashlib.sha256((got[1] or '').encode()).hexdigest() != r.get('text_sha256'):
                missing.append(f'instruction {r["instruction"]} lost its literal text')
    finally:
        db.close()
    # Each original in its own source conversation, by a read bounded to its
    # UUID (M5 review r4): its owning conversation, its text and its link to
    # the routed instruction; nothing else of that conversation is judged.
    args = old_store_args()
    sources = set()
    try:
        db = sqlite3.connect(f'file:{args[1]}?mode=ro', uri=True)
        try:
            for r in sent:
                src = r.get('source')
                sources.add(src)
                got = db.execute("SELECT s.chat_id || ':' || s.thread_id, json_extract(ci.doc,'$.text')"
                                 " FROM conversation_inputs ci JOIN sessions s ON s.id=ci.session_id WHERE ci.id=?1",
                                 (r['input'],)).fetchone()
                link = db.execute("SELECT channel, event_id, origin_chat || ':' || origin_thread FROM interaction_sources"
                                  " WHERE id=?1", (r.get('source_id'),)).fetchone()
                if not got:
                    missing.append(f'original {r["input"]} not in its source conversation {src}')
                elif got[0] != src:
                    missing.append(f'original {r["input"]} is owned by {got[0]}, not {src}')
                elif hashlib.sha256((got[1] or '').encode()).hexdigest() != r.get('text_sha256'):
                    missing.append(f'original {r["input"]} lost its text')
                elif link != ('conversation', r['input'], src):
                    missing.append(f'original {r["input"]} not linked to instruction {r["instruction"]}: {link}')
        finally:
            db.close()
    finally:
        drop_snapshot(args)
    if missing:
        raise Anomaly(f'the restore lacks what this run sent: {missing}')
    record('restore-check', instructions=len(sent), sources=len(sources),
           rows=report['bundles'][0]['summary']['rows_carried'])
    return {'instructions': len(sent), 'sources': sorted(s for s in sources if s), 'exact': True}

REQUIRED = [('say-old', 'old-answer'), ('say-old', 'teach-w1'), ('say-new', 'ask-w1'), ('say-new', 'teach-w2'),
            ('control-new', 'stop'), ('control-new', 'resume'), ('say-old', 'ask-w2')]


def close():
    """At close (M5 reviews r1, r2), bound to this run: both owner changes
    of this run (revision r, r+1, r+2) with their handovers released, every
    stage's original and reply recorded and matched, the stay's originals in
    the old store, nothing of other topics in the flag store, and a relay log
    that covers the run with zero Telegram posts. Only then may the test
    engine be retired."""
    import sqlite3
    recs = run_records()
    rev0 = recs[0].get('revision', 0)
    flips = {r['event']: r for r in recs if r['event'] in ('r2.flipped', 'r3.flipped', 'r2.released', 'r3.released')}
    problems = []
    if flips.get('r2.flipped', {}).get('revision') != rev0 + 1 or flips.get('r3.flipped', {}).get('revision') != rev0 + 2:
        problems.append(f'owner changes of this run: {[(k, v.get("revision")) for k, v in flips.items()]} from {rev0}')
    if 'r2.released' not in flips or 'r3.released' not in flips:
        problems.append('a handover of this run was not released')
    own, handover = owner(), flag('handover', KEY)
    if own.get('engine') != 'old' or own.get('revision') != rev0 + 2 or handover:
        problems.append(f'final owner {own}, handover {handover}')
    history = flag('history', KEY) or []
    for k in ('r2.released', 'r3.released'):
        hid = flips.get(k, {}).get('handover')
        if hid and not any(h.get('handover') == hid and h.get('event') == 'released' for h in history):
            problems.append(f'{hid} not released in the flag history')
    for event, role in REQUIRED:
        key = 'op' if event == 'control-new' else 'role'
        got = [r for r in recs if r['event'] == event and r.get(key) == role]
        if len(got) != 1 or not (got[0].get('matched') or got[0].get('confirmed')):
            problems.append(f'{event} {role}: {len(got)} matched records')
        elif role in EXPECTING and not got[0].get('expected'):
            problems.append(f'{event} {role}: not checked against its word')
    verdicts = {r.get('input') for r in recs if r['event'] == 'say-old'}
    open_sends = [r['input'] for r in recs if r['event'] == 'say-old.sent' and r['input'] not in verdicts
                  and r.get('role') in {role for _, role in REQUIRED}]
    if open_sends:
        problems.append(f'say-old inputs sent without a verdict: {open_sends}')
    stay = [r for r in recs if r['event'] == 'say-new']
    have = set(originals_view(old_view('close')))
    missing = [r['client'] for r in stay if f'conversation:{r["client"]}' not in have]
    if missing:
        problems.append(f'originals of the stay missing in the old store: {missing}')
    others = [k for k, _ in (flag('owners') or []) if k != KEY]
    with sqlite3.connect(f'file:{PLAN["flag_store"]}?mode=ro', uri=True) as db:
        foreign = db.execute('SELECT COUNT(*) FROM obligations WHERE requester<>?1 AND executor<>?1', (KEY,)).fetchone()[0]
        foreign += db.execute('SELECT COUNT(*) FROM journal WHERE conversation<>?1', (KEY,)).fetchone()[0]
    if others or foreign:
        problems.append(f'other topics in the flag store: owners={others} rows={foreign}')
    if flag('journal', KEY):
        problems.append('journal not empty')
    if obligations()['undelivered']:
        problems.append('undelivered ledger events')
    # The relay log covers the run: listening since before it began, still
    # answering at its end (a probe named by this run's id, logged after
    # every record of the run, M5 review r3), and no post in between.
    posts, covered = None, False
    log = PLAN.get('relay_log')
    run_id = recs[0].get('run')
    try:
        if not run_id:
            raise ValueError('the run has no id')
        port = int(json.loads(open(log).readline())['listen'].rsplit(':', 1)[1])
        end = max(r['at'] for r in recs)
        time.sleep(1.1)   # the probe's second is after every record of the run
        probe = f'/bot/close-probe-{run_id}'
        try:
            urllib.request.urlopen(f'http://127.0.0.1:{port}{probe}', timeout=5)
        except urllib.error.HTTPError:
            pass
        entries = [json.loads(l) for l in open(log)]
        start = recs[0]['at']
        listening = [e for e in entries if 'listen' in e]
        probes = [e for e in entries if e.get('probe') == probe and e.get('at', '') > end]
        covered = bool(listening and len(probes) == 1 and listening[-1].get('at', '9') <= start)
        posts = sum(1 for e in entries if 'method' in e and start <= e.get('at', '') <= probes[0]['at']) if probes else None
    except (OSError, ValueError, KeyError, IndexError) as e:
        problems.append(f'relay log unreadable: {e}')
    if not covered:
        problems.append('the relay log does not cover the run')
    if posts:
        problems.append(f'{posts} Telegram posts went out')
    record('close', owner=own.get('engine'), revision=own.get('revision'), stay_originals=len(stay),
           other_topics=len(others), foreign_rows=foreign, telegram_posts=posts, relay_covered=covered,
           problems=len(problems))
    if problems:
        raise Anomaly('; '.join(problems))
    return {'owner': own, 'stay_originals': len(stay), 'retire_test_engine': True}


def stage1(w1):
    """The re-run before the flag (stops at the first failed step): a run,
    a real old-engine answer, the first word taught on the old engine."""
    check_words(w1)
    start_run()
    say_old('Reply with one short sentence.', None, 'old-answer')
    say_old(f'Remember the word {w1} and reply OK.', 'OK', 'teach-w1')
    return {'stage': 1, 'ok': True}


def stage2(w1, w2):
    """The re-run with the flag (stops at the first failed step)."""
    check_words(w1, w2)
    restore_check()
    pre = preflight()
    if not pre['old_can_serve']['servable']:
        raise Anomaly(f'not servable: {pre["old_can_serve"]["reasons"]}')
    r2()
    say_new('Which word did I ask you to remember before? Answer with the word only.', w1, 'ask-w1')
    say_new(f'Remember the word {w2} and reply OK.', 'OK', 'teach-w2')
    control_new('stop')
    control_new('resume')
    r3()
    say_old('Which word did I ask you to remember on the other engine? Answer with the word only.', w2, 'ask-w2')
    return close()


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
        arg = lambda n: sys.argv[n] if len(sys.argv) > n and sys.argv[n].strip() else None
        result = {'preflight': preflight, 'r2': r2, 'r3': r3, 'status': status, 'run': start_run,
                  'say-new': lambda: say_new(arg(3), arg(4), arg(5) or 'ask'),
                  'say-old': lambda: say_old(arg(3), arg(4), arg(5) or 'ask'),
                  'observe-old': lambda: observe_old_step(arg(3), arg(4), arg(5) or 'ask'),
                  'control-new': lambda: control_new(arg(3)), 'restore-check': restore_check,
                  'close': close, 'stage1': lambda: stage1(arg(3)), 'stage2': lambda: stage2(arg(3), arg(4))}[step]()
        print(json.dumps({'ok': True, 'step': step, 'result': result}, default=str))
    except Anomaly as e:
        print(json.dumps({'ok': False, 'step': step, 'anomaly': str(e)}))
        sys.exit(1)
