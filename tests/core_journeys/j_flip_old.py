#!/usr/bin/env python3
"""M4 flip with the real old engine (core-spec §2.1 M4; R2/R3 in §5.1).

A fixture conversation (Telegram topic 100:7) served by the real old engine
(a release build, with its fake Bot API and fake native app server from
tests/goals_io.py) moves to the new core (the test entry with the reference
adapter) and back, through the engine flag and M1's continuity bundle:

- R2: begin (all ingress journaled) -> rest -> external-writer evidence ->
  'continuity export' -> journal position -> bridge to-core -> import into
  the new core (held) -> verify, clean and against an expected result built
  from the originals the test sent -> a human message and a late return
  exactly at the flip -> the old process crashes just before the flip -> the
  conditional flip -> the new process crashes just after it -> release.
- R3: begin -> hold, rest and the adapter's writer evidence on the new core
  -> export -> position -> bridge to-old (the old engine's bundle completed
  with what the new engine accepted; originals still queued are journaled
  for the old engine under carry keys) -> 'continuity import' into the live
  old store, exact -> verify against the expected result -> a human message
  at the flip -> the new process crashes just before the flip -> flip -> the
  old process crashes just after it -> release.

Outcome, both ways: every original the human sent is kept and answered
exactly once (by the engine that owned it), nothing runs on both engines,
and the owner record names one engine at every instant.

usage: j_flip_old.py <daimon-test-entry> <daimon-reference-adapter> <telecodex> <daimon-engine-flag> <daimon-continuity-bridge>
"""
import datetime
import gzip
import json
import os
import pathlib
import re
import subprocess
import sys
import tempfile
import time

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
sys.path.insert(0, str(HERE))
from goals_io import Goals  # noqa: E402  the old engine's journey fixture
from acceptance import gated  # noqa: E402
from harness import Entry, quiesce_new_engine, run  # noqa: E402

ENTRY, ADAPTER, OLD, FLAG, BRIDGE = (str(pathlib.Path(p).resolve()) for p in sys.argv[1:6])
KEY = '100:7'
ANSWER = 'Initial goal turn delivered.'


class ApiOnly:
    """The new engine publishes to the old fixture's Bot API; only the old
    engine polls it (one poller per bot)."""

    def __init__(self, port):
        self.api = f'http://127.0.0.1:{port}/botFLIP'

    def close(self):
        pass


def cli(*args, ok=True):
    r = subprocess.run(gated(args), capture_output=True, text=True, timeout=120)
    out = json.loads(r.stdout or '{}') if r.stdout.strip().startswith(('{', '[', 'null')) else r.stdout
    if ok:
        assert r.returncode == 0, (args[:3], r.stdout[-3000:], r.stderr[-2000:])
    return out


class Flip:
    def __init__(self):
        self.tmp = tempfile.TemporaryDirectory(prefix='core-flip-old-')
        self.root = pathlib.Path(self.tmp.name)
        self.store = str(self.root / 'flag.sqlite')
        self.old = Goals(OLD, 'fast')
        with open(self.old.config, 'a') as f:
            f.write(f'\n[engine_flag]\nstore = "{self.store}"\ntopics = ["*"]\ncross_engine = true\n')
        self.old.start()
        self.new = Entry(ENTRY, ADAPTER, bot=ApiOnly(self.old.telegram.server_port), telegram_poll=False,
                         conversations=[{'id': KEY, 'harness': 'reference', 'telegram': [100, 7]}],
                         core={'turn_deadline_ms': 8000, 'interrupt_grace_ms': 500, 'retry_backoff_ms': 400, 'id_space': 'n'},
                         flag={'store': self.store, 'engine': 'new'})
        self.sent = []   # (update id, text): the expected result is built from these

    def flag(self, *args, ok=True):
        return cli(FLAG, self.store, *args, ok=ok)

    def say(self, text):
        u = self.old.admit(text)
        self.sent.append((u, text))
        return u

    def answers_shown(self, update):
        # Every answer the human saw replying to that message, from either engine.
        message = update   # the fixture's message ids equal its update ids
        return [m for m, p in self.old.messages
                if (p.get('reply_parameters') or {}).get('message_id') == message
                or p.get('reply_to_message_id') == message]

    def old_export(self, out):
        return export_old(self.old.root / 'state.sqlite', KEY, out)

    def old_outcomes(self):
        b = self.old_export(self.root / f'observe-{time.time()}.json.gz')
        return {o['ref']: o['outcome'] for o in b['contract']['originals']}, b

    def other_turns(self):
        out = self.root / f'other-{time.time()}.json.gz'
        cli(OLD, 'continuity', 'export', '--store', self.old.root / 'state.sqlite', '--topic', '100:8', '--out', out, '--floor-gb', '0')
        with gzip.open(out) as fh:
            t = json.load(fh)['tables'].get('turns') or {'columns': [], 'rows': []}
        # What the conversation's history is: each turn's id, prompt, status
        # and answer (fields the engine refreshes on its own are left out).
        keep = ('id', 'prompt', 'status', 'assistant_text')
        return [{k: dict(zip(t['columns'], r)).get(k) for k in keep} for r in t['rows']]

    def restart_old(self):
        # A crash: the process dies without a clean shutdown.
        self.old.process.kill()
        self.old.process.wait(10)
        self.old.process = None
        self.old.start()

    def close(self):
        self.new.close()
        self.old.close()
        self.tmp.cleanup()


def export_old(store, key, out, config=None):
    """The old engine's M1 export of one topic, with the native goal read
    through the adapter (R2 step 5): the fixture harness runs no native goal,
    which is what its read says. An unread native goal is unknown, and the
    bridge refuses to translate it."""
    out = pathlib.Path(out)
    # With the old engine's profile (R2): its store, and the topic's open
    # requests registered in the engine flag ledger by id before the move
    # (review r11), by the explicit R2 step; the export itself only reads
    # (M5 review r1).
    source = ['--config', config] if config else ['--store', store]
    if config:
        cli(OLD, 'continuity', 'prepare-r2', '--config', config, '--topic', key)
    probe = out.with_name(out.name + '.probe.json.gz')
    cli(OLD, 'continuity', 'export', *source, '--topic', key, '--out', probe, '--floor-gb', '0')
    with gzip.open(probe) as f:
        b = json.load(f)
    probe.unlink()
    sessions = sorted({g['native_session'] for g in b['contract']['goals'] if g.get('kind') == 'native'})
    reads = out.with_name(out.name + '.native-goals.json')
    reads.write_text(json.dumps({s: {'goal': None} for s in sessions}))
    cli(OLD, 'continuity', 'export', *source, '--topic', key, '--out', out, '--floor-gb', '0', '--native-goals', reads)
    with gzip.open(out) as f:
        return json.load(f)


def wait(what, pred, timeout=30):
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            if pred():
                return
        except (OSError, AssertionError, KeyError):
            pass
        time.sleep(0.1)
    raise AssertionError(f'timed out waiting for {what}')


def real_old_engine_flip():
    f = Flip()
    old, new = f.old, f.new
    try:
        u1 = f.say('First message, served by the old engine')
        wait('old answer', lambda: sum(ANSWER in m['text'] for m, _ in old.messages if m.get('message_thread_id') == 7) == 1)
        old.idle()
        # A second, active conversation of the same store: its history must
        # stay identical through everything that follows (R3 writes rows).
        old.admit('Another topic keeps its own history', topic=8)
        wait('other topic served', lambda: f.other_turns())
        old.idle()
        other_before = f.other_turns()

        # ---- R2: old -> new ------------------------------------------
        h = f.flag('begin', KEY, 'new', 600000)
        # The old engine's rest: no native turn running and no active goal
        # (a native goal can continue by itself; the runbook pauses it
        # before the handover). Every input is journaled from begin on.
        wait('old at rest', lambda: not f.old_outcomes()[1]['contract']['native']['running']
             and not any(g.get('status') == 'active' for g in f.old_outcomes()[1]['contract']['goals']))
        f.flag('at-rest', h['id'])
        # The old engine serves this topic through a harness that declares no
        # external writer (a console adapter's evidence is its own, M3).
        f.flag('writer', h['id'], 'not-declared')
        base = f.root / 'base.json.gz'
        m1 = f.old_export(base)
        # What the old engine observed before any translation: the expected
        # result the new core must equal after import.
        observed = {o['ref'].split(':', 1)[1]: o['outcome'] for o in m1['contract']['originals'] if o['ref'].startswith('telegram:')}
        f.flag('exported', h['id'], m1['sha256'])
        f.flag('positioned', h['id'])
        core = cli(BRIDGE, 'to-core', base, KEY, 'reference', 'test-being', 'test-body', f.root / 'files')
        assert new.request('POST', '/v1/handover/import', core).get('hold'), 'import refused'
        f.flag('imported', h['id'])
        verify = new.request('POST', '/v1/handover/verify', core)
        assert verify['clean'], verify
        # Exact against the expected result built from what the test sent.
        obs = new.observe()
        got = {o['dedup']: (o['text'], o['outcome']) for o in obs['originals'] if o['conversation'] == KEY}
        expected = {f'tg:{u}': (t, 'settled') for u, t in f.sent}
        assert got == expected, (got, expected)
        assert {d.split(':', 1)[1]: o for d, (_, o) in got.items()} == observed, (got, observed)
        f.flag('verified', h['id'], 'clean')
        # Exactly at the flip: a human message (the old engine polls it and
        # journals it) and a late return on the new engine's return entry.
        u2 = f.say('Human message exactly at the flip')
        new.request('POST', f'/v1/conversations/{KEY}/returns', {'text': 'Late return at the flip', 'dedup': 'ret:1'})
        wait('journaled', lambda: {e['dedup'] for e in f.flag('journal', KEY)} >= {f'tg:{u2}', 'ret:1'}, 15)
        f.restart_old()                          # crash just before the flip
        owner = f.flag('flip', h['id'])
        assert owner['engine'] == 'new' and owner['revision'] == 1, owner
        new.restart()                            # crash just after it
        f.flag('release', h['id'])
        obs = new.wait('served on the new engine', lambda o: all(
            any(x['dedup'] == d and x['outcome'] == 'settled' for x in o['originals']) for d in (f'tg:{u2}', 'ret:1')), timeout=30)
        u3 = f.say('After the move: remember the word tamarindo')
        obs = new.wait('new engine answers', lambda o: any(x['dedup'] == f'tg:{u3}' and x['outcome'] == 'settled' for x in o['originals']), timeout=30)
        assert sum(ANSWER in m['text'] for m, _ in old.messages if m.get('message_thread_id') == 7) == 1, 'the old engine answered after the move'
        for u in (u2, u3):
            o = next(x for x in obs['originals'] if x['dedup'] == f'tg:{u}')
            assert o['answers'] == 1 and new.received(o['id']) == 1, o

        # ---- R3: new -> old ------------------------------------------
        h = f.flag('begin', KEY, 'old', 600000)
        new.request('POST', '/v1/handover/hold', {'conversation': KEY, 'handover': h['id']})
        # No writer of the native session left on the new core: evidence
        # taken under the hold, then its worker ended.
        evidence = quiesce_new_engine(new, KEY, h['id'])
        f.flag('at-rest', h['id'])
        f.flag('writer', h['id'], evidence)
        core = new.request('GET', f'/v1/handover/export/{KEY}')
        f.flag('exported', h['id'], core['digest'])
        f.flag('positioned', h['id'])
        (f.root / 'core.json').write_text(json.dumps(core))
        back = f.root / 'back.json.gz'
        carried = cli(BRIDGE, 'to-old', f.root / 'core.json', base, back)
        for update in carried['carry']:
            f.flag('admit', KEY, 'new', 'telegram', 'human', f'carry:tg:{update["update_id"]}', json.dumps(update))
        for web in carried['carry_web']:
            f.flag('admit', KEY, 'new', 'web', 'human', f'carry:web:{web["id"]}', json.dumps({'submit': web['submit']}))
        other_before = f.other_turns()
        report = cli(OLD, 'continuity', 'import', back, '--store', old.root / 'state.sqlite', '--handover', h['id'])
        assert report['ok'] and not report['discrepancies'], report
        # C3: the turns the new engine served are prepared once for the old
        # native session (here the default harness: its next turn's context).
        assert (report.get('history') or {}).get('pending', {}).get('route') == 'engine_flag_history', report.get('history')
        # Importing the same bundle again changes nothing (stable ids), and
        # the other conversation's history is untouched.
        _, before_again = f.old_outcomes()
        report = cli(OLD, 'continuity', 'import', back, '--store', old.root / 'state.sqlite')
        assert report['ok'], report
        _, after_again = f.old_outcomes()
        assert after_again['tables']['turns'] == before_again['tables']['turns'], 'a second import changed the history'
        assert f.other_turns() == other_before, 'R3 changed another conversation'
        f.flag('imported', h['id'])
        outcomes, _ = f.old_outcomes()
        expected = {f'telegram:{u}': 'settled' for u, _ in f.sent}
        assert {k: v for k, v in outcomes.items() if k.startswith('telegram:')} == expected, (outcomes, expected)
        f.flag('verified', h['id'], 'clean')
        u4 = f.say('Human message exactly at the flip back')
        # A late external return on the way back: it arrives at the new
        # engine's return entry exactly at the flip and is journaled for the
        # old engine, which keeps it as its own retained return.
        new.request('POST', f'/v1/conversations/{KEY}/returns', {'text': 'Late return at the flip back', 'dedup': 'ret:2'})
        # A web control sent to the new engine's web entry during R3 is
        # journaled for the owner and applied by the old engine as the
        # human's command (review r3 point 4), never confirmed and dropped.
        control = new.request('POST', f'/v1/conversations/{KEY}/control', {'op': 'set_goal', 'objective': 'Ship the report'})
        assert control.get('journaled'), control
        wait('journaled', lambda: {e['dedup'] for e in f.flag('journal', KEY)} >= {f'tg:{u4}', 'ret:2'}, 15)
        new.restart()                            # crash just before the flip back
        owner = f.flag('flip', h['id'])
        assert owner['engine'] == 'old' and owner['revision'] == 2, owner
        # The old engine restarts with a deterministic crash point right after
        # it reserves journal items and before it applies them.
        marker = f.root / 'old-crashed-after-claim'
        old.extra_env = {'TELECODEX_TEST_CRASH_AFTER_CLAIM': str(marker)}
        f.restart_old()                          # crash just after the flip
        f.flag('release', h['id'])
        wait('old engine crashed after its reservation', lambda: marker.exists() and old.process.poll() is not None, 30)
        old.process = None
        old.start()                              # it applies what it reserved
        try:
            wait('the old engine answers the message sent at the flip back',
                 lambda: f.old_outcomes()[0].get(f'telegram:{u4}') == 'settled', 40)
        except AssertionError:
            import sqlite3
            db = sqlite3.connect(str(old.root / 'state.sqlite'))
            print('messages', [m.get('text', '')[:120] for m, _ in old.messages][-8:], 'rpc', [m.get('method') for m in list(old.rpc)][-15:], flush=True)
            print('updates', db.execute('select update_id,status from incoming_updates').fetchall(),
                  'turns', db.execute('select id,status,prompt from turns').fetchall(),
                  'busy', db.execute('select busy from sessions').fetchall())
            fl = sqlite3.connect(f.store)
            print('cursors', fl.execute('select * from cursors').fetchall(), fl.execute('select seq,taken_by from journal').fetchall(),
                  'owner', fl.execute('select * from owners').fetchall(), 'handovers', fl.execute('select id,step from handovers').fetchall())
            old.process.kill()
            print('old stderr', old.process.communicate(timeout=10)[1][-3000:])
            raise
        # C3 (M5 review r3): the block was bound to the turn it was attached
        # to and consumed when that turn completed, right after the first
        # success, not left pending for the next input.
        import sqlite3
        with sqlite3.connect(str(old.root / 'state.sqlite')) as db:
            rows = db.execute("SELECT handover, state, carried_turn, consumed_turn FROM engine_flag_history"
                              " WHERE state NOT IN ('link','seed')").fetchall()
            links = db.execute("SELECT seed FROM engine_flag_history WHERE state='link'").fetchall()
            ok_turns = {t for (t,) in db.execute("SELECT id FROM turns WHERE status='completed'")}
        assert len(rows) == 1 and rows[0][1] == 'consumed' and rows[0][2] == rows[0][3] and rows[0][3] in ok_turns, rows
        # A repeated import under another handover is linked to that row (M5 review r4).
        assert all(seed == rows[0][0] for (seed,) in links), links
        def retained(dedup):
            _, b = f.old_outcomes()
            t = b['tables'].get('engine_flag_returns') or {'columns': [], 'rows': []}
            return [dict(zip(t['columns'], r)) for r in t['rows'] if dict(zip(t['columns'], r))['dedup'] == dedup]
        wait('the late return lands once as the old engine\'s retained return and is handed to a turn',
             lambda: [r['phase'] for r in retained('ret:2')] == ['submitted'], 40)
        wait('a turn served the late return', lambda: any(
            'Late return at the flip back' in (dict(zip(f.old_outcomes()[1]['tables']['turns']['columns'], r))['prompt'] or '')
            for r in f.old_outcomes()[1]['tables']['turns']['rows']), 40)
        # The web control sent during R3 sets the goal in the native session,
        # once: read in the native state, one goal write, also after a
        # restart (review r4 point 4).
        def goal_writes():
            return [m for m in list(old.rpc) if m.get('method') == 'thread/goal/set'
                    and (m.get('params') or {}).get('objective') == 'Ship the report']
        wait('the web control sent during R3 sets the goal in the native session',
             lambda: any(g.get('objective') == 'Ship the report' for g in old.goals.values()), 40)
        assert len(goal_writes()) == 1, goal_writes()
        f.restart_old()
        time.sleep(2)
        assert len(goal_writes()) == 1, f'the goal was written again after a restart: {goal_writes()}'
        # The return the new engine served on the way there came back as
        # satisfied, never to run again.
        assert [r['phase'] for r in retained('ret:1')] == ['submitted'], retained('ret:1')
        old.idle()   # the return's turn finished (a message during it would steer)
        u5 = f.say('Back on the old engine')
        try:
            wait('old engine serves again', lambda: f.old_outcomes()[0].get(f'telegram:{u5}') == 'settled', 40)
        except AssertionError:
            import sqlite3
            db = sqlite3.connect(str(old.root / 'state.sqlite'))
            print('turns', db.execute('select id,status,substr(prompt,1,60) from turns').fetchall(), 'updates', db.execute('select update_id,status from incoming_updates').fetchall(), 'busy', db.execute('select busy from sessions').fetchall())
            old.process.kill()
            print('stderr', old.process.communicate(timeout=10)[1][-2500:])
            raise
        # C3 on the way back (M5 review r1): the old engine resumed its own
        # pre-move native session; what was said on the new core reaches it
        # as attributed context of its next input (M5 reviews r1, r2).
        # Given until a turn that carried it completes (a turn that failed
        # carries it again), never after: the message sent after that turn
        # gets none.
        with old.lock:
            starts = [json.dumps(m.get('params')) for m in old.rpc if m.get('method') in ('turn/start', 'turn/steer')]
        carried = [i for i, p in enumerate(starts) if 'tamarindo' in p]
        assert carried, 'the word taught on the new core never reached the old native session'
        last = max(i for i, p in enumerate(starts) if 'Back on the old engine' in p)
        assert last not in carried and max(carried) < last, (carried, last)
        outcomes, _ = f.old_outcomes()
        for u, _ in f.sent:
            assert outcomes.get(f'telegram:{u}') == 'settled', (u, outcomes)
        # Answered once each: by the old engine (u1, u4, u5) or the new one
        # (u2, u3), never by both. The old engine's history (its bundle's
        # turns) has one completed turn per message it served, and the ones
        # the new engine answered were carried into it by R3 (C2).
        _, bundle = f.old_outcomes()
        cols = bundle['tables']['turns']['columns']
        turns = [dict(zip(cols, r)) for r in bundle['tables']['turns']['rows']]
        for u, text in f.sent:
            served = [t for t in turns if t['prompt'] == text and t['status'] == 'completed']
            assert len(served) == 1, (text, served)
        new_obs = new.observe()
        for u in (u1, u4, u5):
            o = next((x for x in new_obs['originals'] if x['dedup'] == f'tg:{u}'), None)
            assert o is None or new.received(o['id']) == 0, f'update {u} ran on the new engine'
        assert f.other_turns() == other_before, 'another conversation changed'
        history = [e['event'] for e in f.flag('history', KEY)]
        assert history.count('flipped') == 2 and 'aborted' not in history, history
    finally:
        f.close()


def real_daimonapp_send():
    """Point 5 of review r1: a real DaimonApp send (the old engine's owner
    socket, `input submit`) to the entry conversation while the new core owns
    it arrives there with its text, author and audience, is answered once at
    its place, and comes back to the old engine as settled."""
    from conversation_input_control_io import Inputs  # the old engine with an interaction profile
    tmp = tempfile.TemporaryDirectory(prefix='core-flip-app-')
    root = pathlib.Path(tmp.name)
    store = str(root / 'flag.sqlite')
    key = '100:1'
    old = Inputs(OLD)
    with open(old.config, 'a') as fh:
        fh.write(f'\n[engine_flag]\nstore = "{store}"\ntopics = ["*"]\ncross_engine = true\n')
    new = None
    try:
        old.start()
        old.admit('Seed the entry conversation', topic=1)
        old.wait(lambda: old.has(ANSWER, 1))
        old.idle()
        old.wait_control_socket(old.socket)
        binding = old.read('presentation', 'list', '0', '0')['result']['binding']
        new = Entry(ENTRY, ADAPTER, bot=ApiOnly(old.telegram.server_port), telegram_poll=False,
                    conversations=[{'id': key, 'harness': 'reference', 'telegram': [100, 1]}],
                    core={'turn_deadline_ms': 8000, 'interrupt_grace_ms': 500, 'retry_backoff_ms': 400, 'id_space': 'n'},
                    flag={'store': store, 'engine': 'new'})
        flag = lambda *a: cli(FLAG, store, *a)
        # R2 for the entry conversation.
        h = flag('begin', key, 'new', 600000)
        flag('at-rest', h['id'])
        flag('writer', h['id'], 'not-declared')
        base = root / 'base.json.gz'
        export_old(old.root / 'state.sqlite', key, base)
        with gzip.open(base) as fh:
            flag('exported', h['id'], json.load(fh)['sha256'])
        flag('positioned', h['id'])
        core = cli(BRIDGE, 'to-core', base, key, 'reference', 'test-being', 'test-body')
        assert new.request('POST', '/v1/handover/import', core).get('hold')
        flag('imported', h['id'])
        assert new.request('POST', '/v1/handover/verify', core)['clean']
        flag('verified', h['id'], 'clean')
        flag('flip', h['id'])
        flag('release', h['id'])
        # The human writes in DaimonApp: the old engine's entry point journals it.
        text = 'A DaimonApp message while the new core owns this conversation'
        original, result = old.submit(binding, text)
        assert result['result']['phase'] == 'journaled', result
        obs = new.wait('answered on the new core', lambda o: (new.web_original(o, original['id']) or {}).get('outcome') == 'settled', timeout=30)
        o = new.web_original(obs, original['id'])
        assert o['text'] == text, o['text']
        assert o['author'] == {'kind': 'human', 'id': '100'}, o['author']
        assert o['answers'] == 1 and new.received(o['id']) == 1
        # The answer is published after the result is recorded: wait for it.
        new.wait('answer shown', lambda _: any(m['kind'] == 'answer' and o['id'] in m['covers'] for m in new.web_messages(key)))
        shown = [m for m in new.web_messages(key) if m['kind'] == 'answer' and o['id'] in m['covers']]
        assert len({m['delivery'] for m in shown}) == 1 and shown[0]['reply_to'] == original['id'], shown
        # A message the new core's own web entry receives without a client id
        # (review r4 point 1): it has a stable identity from its admission and
        # comes back answered, never resubmitted.
        bare = 'Sent to the new core without a client id'
        sent = new.request('POST', f'/v1/conversations/{key}/messages', {'text': bare})
        assert sent.get('original'), sent
        new.wait('answered without a client id', lambda o: any(x['id'] == sent['original'] and x['outcome'] == 'settled' for x in o['originals']), timeout=30)
        # R3 back: the old engine has the input settled, never runs it.
        h = flag('begin', key, 'old', 600000)
        new.request('POST', '/v1/handover/hold', {'conversation': key, 'handover': h['id']})
        evidence = quiesce_new_engine(new, key, h['id'])
        flag('at-rest', h['id'])
        flag('writer', h['id'], evidence)
        core = new.request('GET', f'/v1/handover/export/{key}')
        flag('exported', h['id'], core['digest'])
        flag('positioned', h['id'])
        (root / 'core.json').write_text(json.dumps(core))
        back = root / 'back.json.gz'
        carried = cli(BRIDGE, 'to-old', root / 'core.json', base, back)
        assert not carried['carry_web'] and not carried['carry'], carried
        assert cli(OLD, 'continuity', 'import', back, '--store', old.root / 'state.sqlite')['ok']
        flag('imported', h['id'])
        flag('verified', h['id'], 'clean')
        # An attention alert reaching the new core between the export and
        # the flip (review r4 point 3): journaled for the old engine, which
        # keeps it as its own retained return before confirming it, and a
        # turn serves it once.
        alert = 'Disk almost full on the build host'
        mail = 'A mailbox message from another being'
        # An alert and a mailbox item share the producer key, each delivered
        # twice (review r5 point 2): both arrive, once each.
        for _ in range(2):
            answer = new.request('POST', '/v1/attention', {'conversation': key, 'kind': 'alert', 'key': 'disk-r3', 'text': alert})
            assert answer.get('journaled'), answer
            answer = new.request('POST', '/v1/attention', {'conversation': key, 'kind': 'mailbox', 'key': 'disk-r3', 'text': mail})
            assert answer.get('journaled'), answer
        # A DaimonApp message in the same window (review r5 point 1): the old
        # engine's entry journals it for itself; after the flip it is captured
        # under its id and answered once, also after a restart.
        during = 'A DaimonApp message sent during the way back'
        during_original, during_result = old.submit(binding, during)
        assert during_result['result']['phase'] == 'journaled', during_result
        flag('flip', h['id'])
        flag('release', h['id'])
        out = root / 'after.json.gz'
        export_old(old.root / 'state.sqlite', key, out)
        with gzip.open(out) as fh:
            after = json.load(fh)
        view = {x['ref']: x['outcome'] for x in after['contract']['originals']}
        assert view.get(f'conversation:{original["id"]}') == 'settled', view
        # Kept under the identity it was given at admission.
        assert [v for k, v in view.items() if k.startswith('conversation:entry-')] == ['settled'], view
        t = after['tables']['conversation_inputs']
        docs = [dict(zip(t['columns'], r))['doc'] for r in t['rows']]
        assert sum(bare in (d or '') for d in docs) == 1, 'the message without a client id did not come back'
        def served(needle):
            # Turns of the old engine whose prompt carries the text.
            import sqlite3
            db = sqlite3.connect(str(old.root / 'state.sqlite'))
            return sum(needle in (p or '') for (p,) in db.execute('select prompt from turns'))
        def returns():
            import sqlite3
            db = sqlite3.connect(str(old.root / 'state.sqlite'))
            return sorted(db.execute('select dedup, phase, text from engine_flag_returns').fetchall())
        # Each is kept once and handed once to the conversation's worker, where
        # it waits behind the running turn (queued: in the worker's channel,
        # not yet submitted); the DaimonApp message runs as its own turn.
        expected_returns = [('attention:alert:disk-r3', 'queued', alert), ('attention:mailbox:disk-r3', 'queued', mail)]
        wait('the alert, the mailbox item and the DaimonApp message reach the old engine',
             lambda: returns() == expected_returns and served(during) == 1, 60)
        # The fixture's native harness answers the message's turn.
        wait('the message reaches the native session', lambda: old.web_turn is not None, 20)
        old.broadcast(old.web_thread, 'item/completed', {'turnId': old.web_turn, 'item': {
            'type': 'agentMessage', 'id': 'during-final', 'phase': 'final_answer', 'text': 'Answer to the message sent on the way back.'}})
        old.broadcast(old.web_thread, 'turn/completed', {'turn': {'id': old.web_turn, 'status': 'completed'}})
        def starts():
            return sum(1 for m, p in list(old.packets) if m == 'turn/start' and during_original['id'] in json.dumps(p))
        def during_turns():
            import sqlite3
            db = sqlite3.connect(str(old.root / 'state.sqlite'))
            return db.execute('select status from turns where prompt like ?', (f'%{during_original["id"]}%',)).fetchall()
        wait('the DaimonApp message is answered once', lambda: during_turns() == [('completed',)], 40)
        # Then each runs as its own turn, once, and the worker records it
        # submitted only after that turn (never on the hand-off alone).
        expected_returns = [(d, 'submitted', t) for d, _, t in expected_returns]
        wait('each attention item is served by one turn and recorded submitted',
             lambda: returns() == expected_returns and (served(alert), served(mail)) == (1, 1), 30)
        t = after['tables']['conversation_inputs']
        export_old(old.root / 'state.sqlite', key, root / 'after2.json.gz')
        with gzip.open(root / 'after2.json.gz') as fh:
            t = json.load(fh)['tables']['conversation_inputs']
        rows = [dict(zip(t['columns'], r)) for r in t['rows']]
        assert [r['id'] for r in rows if during in (r['doc'] or '')] == [during_original['id']], rows
        time.sleep(1)
        before_restart = (served(alert), served(mail))
        assert max(before_restart) <= 1, before_restart
        old.process.kill()
        old.process.wait(10)
        old.process = None
        old.start()
        time.sleep(3)
        assert returns() == expected_returns, returns()
        assert during_turns() == [('completed',)], during_turns()
        assert starts() == 1, f'the message ran {starts()} times'
        assert (served(alert), served(mail)) == before_restart, 'an attention item ran again after a restart'
        # Run here means sent to the native harness; a history turn the
        # import wrote for the new engine's answer is not a run (M5: answered
        # web originals become history turns).
        # The history the other engine served reaches the old native session
        # once, as attributed history (C3, M5 review r1): that is not a run.
        def runs(needle, history=False):
            n = 0
            for m, p in list(old.packets):
                if m not in ('turn/start', 'turn/steer'):
                    continue
                text = json.dumps(p)
                block, marker, rest = text.partition('[End of that history]')
                if not marker:
                    block, rest = '', text
                n += needle in (block if history else rest)
            return n
        assert runs(bare) == 0, 'the old engine ran the message sent without a client id'
        assert runs(bare, history=True) <= 1, 'the history reached the old native session more than once'
        assert runs(text) == 0, 'the old engine ran it again'
    finally:
        if new:
            new.close()
        old.close()
        tmp.cleanup()


def journal_instruction_carries(flag, key, carried):
    """R3 step 7 for instructions: one the new core never sent to its harness
    runs on the old engine (answers return through the obligation ledger)."""
    for i in carried['carry_instructions']:
        flag('admit', key, 'new', 'session_request', 'return', f'carry:instruction:{i}', json.dumps({'carry_instruction': i}))


def queued_instruction_runs_once_back_on_the_old_engine(stopped=False):
    """Review r7 point 2: Alpha's request reaches the new core while Beta is
    held, so it is never sent to Beta's harness there; R3 hands it back, and
    the old engine runs it once under its own id, with one answer to Alpha.
    Crosscheck 7d (`stopped`): the human stops Beta on the new core first;
    R3 hands the instruction back held under Beta's stop, which the old
    engine keeps: zero runs, also across a restart, until the human lifts
    Beta's stop there (`/stop release`), then exactly one."""
    from session_requests_io import Sessions
    tmp = tempfile.TemporaryDirectory(prefix='core-flip-queued-')
    root = pathlib.Path(tmp.name)
    store = str(root / 'flag.sqlite')
    j = Sessions(OLD, control=True)
    with open(j.config, 'a') as fh:
        fh.write(f'\n[engine_flag]\nstore = "{store}"\ntopics = ["*"]\ncross_engine = true\n')
    new = None
    try:
        j.prepare()
        j.admit('/self#Alpha Work on the selected task and consult Beta if useful.', topic=1)
        j.wait(lambda: j.instructions(7) and j.instructions(7)[0][1] == 'accepted')
        chat = j.row('SELECT chat_id FROM sessions WHERE thread_id=7')[0][0]
        key = f'{chat}:8'
        flag = lambda *a: cli(FLAG, store, *a)
        # Stopped, the human's confirmation goes out on Beta's Telegram.
        new = Entry(ENTRY, ADAPTER, telegram=stopped, telegram_poll=False,
                    conversations=[{'id': key, 'harness': 'reference', 'telegram': [chat, 8]}],
                    core={'turn_deadline_ms': 8000, 'interrupt_grace_ms': 500, 'retry_backoff_ms': 400, 'id_space': 'n'},
                    flag={'store': store, 'engine': 'new'})
        h = flag('begin', key, 'new', 600000)
        flag('at-rest', h['id'])
        flag('writer', h['id'], 'not-declared')
        base = root / 'base.json.gz'
        export_old(j.root / 'state.sqlite', key, base)
        with gzip.open(base) as fh:
            flag('exported', h['id'], json.load(fh)['sha256'])
        flag('positioned', h['id'])
        core = cli(BRIDGE, 'to-core', base, key, 'reference', 'test-being', 'test-body')
        assert new.request('POST', '/v1/handover/import', core).get('hold')
        flag('imported', h['id'])
        assert new.request('POST', '/v1/handover/verify', core)['clean']
        flag('verified', h['id'], 'clean')
        flag('flip', h['id'])
        flag('release', h['id'])
        # Beta is held on the new core: what arrives waits, never sent.
        # Activated after the flip (its worker up), then held.
        new.wait('Beta active', lambda _: new.request('GET', f'/v1/handover/rest/{key}')['rest'].get('worker'))
        new.request('POST', '/v1/handover/hold', {'conversation': key})
        assert new.request('GET', f'/v1/handover/rest/{key}')['rest']['held']
        args, _ = j.request()
        def journaled():
            return [e for e in flag('journal', key) if e['payload'].get('instruction')]
        wait('the instruction journaled for the new engine', lambda: journaled(), 30)
        instruction = journaled()[0]['payload']['instruction']
        obs = new.wait('queued on the new core', lambda o: any(
            x.get('dedup') == f'instruction:{instruction}' and x['outcome'] == 'queued' for x in o['originals']), timeout=30)
        queued = next(x for x in obs['originals'] if x.get('dedup') == f'instruction:{instruction}')
        if stopped:
            # Alpha ends its turn (the old engine restarts below, which would
            # end it anyway): the answer comes back as a new return.
            j.answer(7, 'Alpha waits for Beta.')
            assert new.control(key, 'stop').get('status', 200) < 400
            new.wait('Beta stopped', lambda o: any(c['id'] == key and c['stop_state'] == 'stopped' for c in o['conversations']))
        # R3 while it waits; a stop still settling refuses the begin
        # (retryable) until the new core has settled it.
        h = cli(FLAG, store, 'begin', key, 'old', 600000, ok=False)
        deadline = time.time() + 30
        while 'id' not in h and 'settling' in json.dumps(h) and time.time() < deadline:
            time.sleep(0.5)
            h = cli(FLAG, store, 'begin', key, 'old', 600000, ok=False)
        assert 'id' in h, h
        new.request('POST', '/v1/handover/hold', {'conversation': key, 'handover': h['id']})
        evidence = quiesce_new_engine(new, key, h['id'])
        flag('at-rest', h['id'])
        flag('writer', h['id'], evidence)
        core = new.request('GET', f'/v1/handover/export/{key}')
        flag('exported', h['id'], core['digest'])
        flag('positioned', h['id'])
        (root / 'core.json').write_text(json.dumps(core))
        back = root / 'back.json.gz'
        carried = cli(BRIDGE, 'to-old', root / 'core.json', base, back)
        assert carried['carry_instructions'] == [instruction], carried
        journal_instruction_carries(flag, key, carried)
        report = cli(OLD, 'continuity', 'import', back, '--store', j.root / 'state.sqlite')
        assert report['ok'] and not report['discrepancies'], report
        flag('imported', h['id'])
        flag('verified', h['id'], 'clean')
        flag('flip', h['id'])
        flag('release', h['id'])
        if stopped:
            # Held by Beta's stop on the old engine: never run, also after a restart.
            import sqlite3
            ops = sqlite3.connect(str(j.root / 'state.sqlite')).execute(
                "SELECT id, phase FROM stop_operations WHERE json_extract(document,'$.scope')='topic'").fetchall()
            assert len(ops) == 1 and ops[0][1] == 'stopped', ops
            time.sleep(6)
            assert not j.packets.get('native-topic-8'), j.packets.get('native-topic-8')
            j.process.kill()
            j.process.wait(10)
            j.process = None
            j.start()
            time.sleep(6)
            assert not j.packets.get('native-topic-8'), j.packets.get('native-topic-8')
            assert j.instructions(8)[0][1] != 'accepted', j.instructions(8)
            # The human lifts Beta's stop there (no continuation is started).
            # Its session takes a second to open: the engine flag's pass (each
            # 250 ms) sees the instruction still queued several times.
            j.block_binding = True
            j.admit(f'/stop release {ops[0][0]}', topic=8)
            j.wait(j.binding_held.is_set)
            time.sleep(1)
            j.block_binding = False
            j.release_binding.set()
        # The old engine runs it under its own id; Beta answers there once.
        j.wait(lambda: j.instructions(8) and j.instructions(8)[0][1] == 'accepted')
        assert [r[0] for r in j.instructions(8)] == [instruction], j.instructions(8)
        # Its turn started (the fixture answers the running turn).
        j.wait(lambda: len(j.packets.get('native-topic-8', [])) == 1)
        j.answer(8, 'Selected dependency completed on the old engine.')
        def alpha_request():
            import sqlite3
            db = sqlite3.connect(str(j.root / 'state.sqlite'))
            return db.execute("SELECT phase, json_extract(doc,'$.return_instruction') FROM interaction_session_requests"
                              " WHERE target_instruction=?", (instruction,)).fetchone()
        wait('Alpha receives the answer', lambda: alpha_request() and alpha_request()[1], 30)
        returned = alpha_request()
        beta_runs = len(j.packets.get('native-topic-8', []))
        assert beta_runs == 1, j.packets.get('native-topic-8')
        assert new.received(queued['id']) == 0, 'the new core sent it to its harness'
        j.process.kill()
        j.process.wait(10)
        j.process = None
        j.start()
        time.sleep(3)
        assert alpha_request() == returned, alpha_request()
        assert len(j.packets.get('native-topic-8', [])) == beta_runs, 'Beta ran it again after a restart'
        assert [r[0] for r in j.instructions(8)] == [instruction]
    finally:
        if new:
            new.close()
        j.close()
        tmp.cleanup()


class Sessions2:
    """Alpha (topic 7) and Beta (topic 8) of the real old engine, and the new
    core configured for both: R2/R3 of either, session requests from Alpha
    to Beta, and the observations the cross-session oracle compares."""

    def __init__(self, telegram=False, topics='["*"]'):
        from session_requests_io import Sessions  # the old engine with two topic sessions
        self.tmp = tempfile.TemporaryDirectory(prefix='core-flip-x-')
        self.root = pathlib.Path(self.tmp.name)
        # Both engines' test hook: while this file exists, a receiver's
        # receipt write fails after its effect (review r9).
        self.receipt_fails = self.root / 'receipt-fails'
        os.environ['DAIMON_TEST_RECEIPT_FAILS'] = str(self.receipt_fails)
        # The new core's withdrawal write fails while this file exists (r11).
        self.withdraw_fails = self.root / 'withdraw-fails'
        os.environ['DAIMON_TEST_WITHDRAW_FAILS'] = str(self.withdraw_fails)
        # Crosscheck 6: a stop's other writes fail while these files exist:
        # its intent, the conversation store's write, the intent's resolution.
        self.stop_fails = {w: self.root / f'stop-{w}-fails' for w in ('intent', 'core', 'resolve')}
        for w, path in self.stop_fails.items():
            os.environ[f'DAIMON_TEST_STOP_{w.upper()}_FAILS'] = str(path)
        self.stop_fails['withdraw'] = self.withdraw_fails
        # The old engine's dispatch fails right after its admission (r11).
        self.dispatch_fails = self.root / 'dispatch-fails'
        # Both receivers: the local effect fails right after the ledger
        # admitted it (cross-check item 5).
        self.effect_fails = self.root / 'effect-fails'
        os.environ['DAIMON_TEST_EFFECT_FAILS'] = str(self.effect_fails)
        self.store = str(self.root / 'flag.sqlite')
        self.j = Sessions(OLD, control=True)
        self.j.extra_env = {**getattr(self.j, 'extra_env', {}), 'DAIMON_TEST_RECEIPT_FAILS': str(self.receipt_fails),
                            'TELECODEX_TEST_FAIL_AFTER_ADMIT': str(self.dispatch_fails),
                            'DAIMON_TEST_EFFECT_FAILS': str(self.effect_fails)}
        with open(self.j.config, 'a') as fh:
            fh.write(f'\n[engine_flag]\nstore = "{self.store}"\ntopics = {topics}\ncross_engine = true\n')
        self.new = None
        self.bases = {}
        j = self.j
        j.prepare()
        j.admit('/self#Alpha Work on the selected task and consult Beta if useful.', topic=1)
        j.wait(lambda: j.instructions(7) and j.instructions(7)[0][1] == 'accepted')
        self.chat = j.row('SELECT chat_id FROM sessions WHERE thread_id=7')[0][0]
        self.alpha, self.beta = f'{self.chat}:7', f'{self.chat}:8'
        self.new = Entry(ENTRY, ADAPTER, telegram=telegram, telegram_poll=telegram,
                         conversations=[{'id': self.alpha, 'harness': 'reference', 'telegram': [self.chat, 7]},
                                        {'id': self.beta, 'harness': 'reference', 'telegram': [self.chat, 8]}],
                         core={'turn_deadline_ms': 8000, 'interrupt_grace_ms': 500, 'retry_backoff_ms': 400, 'id_space': 'n'},
                         flag={'store': self.store, 'engine': 'new'})

    def flag(self, *a):
        return cli(FLAG, self.store, *a)

    def r2(self, key, before_export=None, at_flip=None):
        """Old -> new for one conversation."""
        h = self.flag('begin', key, 'new', 600000)
        if before_export:
            before_export()
        # The driver waits until the outgoing engine's direct writes (a stop
        # in progress, say) are confirmed.
        wait('at rest for R2', lambda: 'error' not in cli(FLAG, self.store, 'at-rest', h['id'], ok=False), 15)
        self.flag('writer', h['id'], 'not-declared')
        base = self.root / f'base-{key.replace(":", "-")}.json.gz'
        if base.exists():
            base.unlink()
        export_old(self.j.root / 'state.sqlite', key, base, self.j.config)
        self.bases[key] = base
        with gzip.open(base) as fh:
            self.flag('exported', h['id'], json.load(fh)['sha256'])
        self.flag('positioned', h['id'])
        core = cli(BRIDGE, 'to-core', base, key, 'reference', 'test-being', 'test-body')
        # What the import itself brought in uncertain (answered only with a
        # proof, #1883): the one exception a later check may allow.
        self.imported_uncertain = getattr(self, 'imported_uncertain', {})
        self.imported_uncertain[key] = {i for i, o in core['docs'].get('original', {}).items()
                                        if o['phase']['phase'] == 'uncertain'}
        assert self.new.request('POST', '/v1/handover/import', core).get('hold'), 'import refused'
        self.flag('imported', h['id'])
        assert self.new.request('POST', '/v1/handover/verify', core)['clean']
        self.flag('verified', h['id'], 'clean')
        if at_flip:
            at_flip()
        self.flag('flip', h['id'])
        self.flag('release', h['id'])
        self.new.wait(f'{key} active', lambda _: self.new.request('GET', f'/v1/handover/rest/{key}')['rest'].get('worker'))

    def r3(self, key, after_begin=None):
        """New -> old for one conversation; the import must read back clean.
        A begin refused while a stop is still settling is retried, as the
        driver does, until the current owner lets the conversation go."""
        h = cli(FLAG, self.store, 'begin', key, 'old', 600000, ok=False)
        deadline = time.time() + 30
        while 'id' not in h and 'settling' in json.dumps(h) and time.time() < deadline:
            time.sleep(0.5)
            h = cli(FLAG, self.store, 'begin', key, 'old', 600000, ok=False)
        assert 'id' in h, h
        if after_begin:
            after_begin()
        self.new.request('POST', '/v1/handover/hold', {'conversation': key, 'handover': h['id']})
        evidence = quiesce_new_engine(self.new, key, h['id'])
        self.flag('at-rest', h['id'])
        self.flag('writer', h['id'], evidence)
        core = self.new.request('GET', f'/v1/handover/export/{key}')
        self.flag('exported', h['id'], core['digest'])
        self.flag('positioned', h['id'])
        (self.root / 'core.json').write_text(json.dumps(core))
        back = self.root / 'back.json.gz'
        if back.exists():
            back.unlink()
        carried = cli(BRIDGE, 'to-old', self.root / 'core.json', self.bases[key], back)
        for i in carried['carry_instructions']:
            self.flag('admit', key, 'new', 'session_request', 'return', f'carry:instruction:{i}', json.dumps({'carry_instruction': i}))
        # The old engine's own profile: its routes and engine flag (review r10).
        report = cli(OLD, 'continuity', 'import', back, '--config', self.j.config, '--handover', h['id'])
        assert report['ok'] and not report['discrepancies'], report
        assert 'error' not in (report.get('history') or {}), report['history']
        self.flag('imported', h['id'])
        self.flag('verified', h['id'], 'clean')
        self.flag('flip', h['id'])
        self.flag('release', h['id'])
        return report

    def request(self, text):
        """Alpha (on the old engine) asks Beta."""
        parent = self.j.instructions(7)[0][0]
        ok, result = self.j.tool(7, 'session_request', {'parent_instruction': parent, 'request_id': f'r{time.time_ns()}',
                                                        'selector': '/self#Beta', 'text': text})
        assert ok, result
        return result['request']['id']

    def request_row(self, request):
        import sqlite3
        db = sqlite3.connect(str(self.j.root / 'state.sqlite'))
        return db.execute("SELECT phase, json_extract(doc,'$.return_instruction'), target_instruction FROM interaction_session_requests"
                          " WHERE id=?", (request,)).fetchone()

    def events(self, request):
        return [e for e in self.flag('obligations', self.alpha) if e['obligation']['id'] == request]

    def old_returns(self, request):
        """Return instructions Alpha holds on the old engine for the request."""
        import sqlite3
        db = sqlite3.connect(str(self.j.root / 'state.sqlite'))
        rows = db.execute("SELECT id, doc FROM interaction_instructions WHERE session_id=(SELECT id FROM sessions WHERE thread_id=7)").fetchall()
        return [i for i, d in rows if f'Local request: {request}.' in (json.loads(d).get('text') or '')]

    def cross_instruction(self, event):
        """Alpha's return instruction for an event on the old engine (its id
        and phase), found by the event id it was admitted under."""
        import sqlite3
        db = sqlite3.connect(str(self.j.root / 'state.sqlite'))
        return db.execute("SELECT i.id, i.phase FROM interaction_instructions i JOIN interaction_sources s"
                          " ON s.id=i.input_id WHERE s.event_id=?", (f'cross:{event}',)).fetchall()

    def old_received(self, marker):
        """How many times Alpha's old-engine harness received the text."""
        with self.j.lock:
            sent = [r['params'] for r in self.j.rpc if r.get('method') in ('turn/start', 'turn/steer')
                    and r['params'].get('threadId') == 'native-topic-7']
        return sum(marker in json.dumps(p) for p in sent)

    def beta_received(self, marker):
        """How many times Beta's old-engine harness received the text."""
        with self.j.lock:
            sent = [r['params'] for r in self.j.rpc if r.get('method') in ('turn/start', 'turn/steer')
                    and r['params'].get('threadId') == 'native-topic-8']
        return sum(marker in json.dumps(p) for p in sent)

    def new_received(self, event):
        """How many times Alpha's new-core harness received the event's return."""
        return sum(self.new.received(o['id']) for o in self.new.observe()['originals']
                   if o.get('dedup') == f'event:{event}')

    def new_read(self, text):
        """How many times Alpha's new-core harness received an input with the text."""
        return sum(text in (h.get('text') or '') for r in self.new.native_records() for h in r['history'])

    def alpha_stopped(self):
        return any(c['stopped'] for c in self.new.observe()['conversations'] if c['id'] == self.alpha)

    def obligation_state(self, request):
        import sqlite3
        with sqlite3.connect(self.store) as db:
            row = db.execute('SELECT state FROM obligations WHERE id=?', (request,)).fetchone()
        return row and row[0]

    def open_intents(self):
        """Withdrawal intents not yet resolved (crosscheck 6)."""
        import sqlite3
        with sqlite3.connect(self.store) as db:
            return db.execute('SELECT id FROM withdrawal_intents WHERE resolved_at IS NULL').fetchall()

    def stop_notices(self):
        """The human's stop confirmations for Alpha (on whichever surface)."""
        return [d for d in self.new.observe()['deliveries']
                if d['text'].startswith('Stopped.') and d['destination']['conversation'] == self.alpha]

    def new_returns(self, request):
        return [o for o in self.new.observe()['originals'] if (o.get('dedup') or '').startswith(f'event:{request}:')]

    def make_alpha_portable(self):
        """Alpha's topic becomes a portable session (review r10): served by
        a test worker bound to its route, with no native thread of the
        default harness; the old engine restarts with that profile."""
        from portable_session_fixture import make_portable  # outside the harness-free journeys
        self.j.process.kill()
        self.j.process.wait(10)
        self.j.process = None
        self.portable_log = make_portable(self.j, 'Alpha', 7, self.root)
        self.j.start()
        time.sleep(3)

    def portable_received(self, marker):
        """How many times Alpha's portable worker received the text."""
        log = getattr(self, 'portable_log', None)
        return sum(marker in line for line in log.read_text().splitlines()) if log and log.exists() else 0

    def restart_old(self):
        self.j.process.kill()
        self.j.process.wait(10)
        self.j.process = None
        self.j.start()
        time.sleep(3)

    def close(self):
        if self.new:
            self.new.close()
        self.j.close()
        self.tmp.cleanup()


# The cross-session table (review r8 part B, review r9): each row picks
# which conversation moves and when, the helper's disposition, a lost receipt
# or a stop, and where Alpha is when the result arrives. The oracle follows
# the event id to the text Alpha's harness received, on either engine, and
# counts it: one return per result, never lost, never doubled.
def alpha_answered(observed, alpha, imported_uncertain):
    """Every original of Alpha is answered, but one the import itself
    brought in uncertain and that is still uncertain: an instruction the old
    engine accepted with no completed turn at the export (#1883: answered
    only with a proof). The new core never replays it, and R3 leaves its old
    row as it was. Anything uncertain after the import still fails."""
    return all(o['outcome'] == 'settled' for o in observed['originals']
               if o['conversation'] == alpha
               and not (o['id'] in imported_uncertain and o['outcome'] == 'uncertain'))


CROSS_ROWS = [
    dict(name='Beta on the new core, request after its flip, declared completion (r7)', beta='new', declare='complete'),
    dict(name='Beta on the new core, request before its export, declared completion; Beta back keeps Alpha\'s receipt (r8 A1)',
         beta='new', when='before', declare='complete'),
    dict(name='Beta on the new core answers without a declaration: evidence returned, the request stays open (r8 A3)', beta='new'),
    dict(name='Alpha moves to the new core while Beta works on the old one; Beta answers after the flip (r8 A2)', beta='old', alpha='after'),
    dict(name='Alpha moves while Beta works; Beta answers during Alpha\'s handover (r8 A2)', beta='old', alpha='during'),
    dict(name='Alpha held on the new core gets the result, unread, then moves back: it runs once on the old engine (r9 1)',
         beta='old', alpha='held'),
    dict(name='The same, with Alpha a portable session (a worker bound to its route, no default native thread): R3 completes and the worker reads it once (r10 2)',
         beta='old', alpha='held', portable=True),
    dict(name='The old engine applies the result and loses the receipt; Alpha moves; the retry finds the same return (r9 2)',
         beta='new', declare='complete', fault='old'),
    dict(name='The new core applies the result and loses the receipt; Alpha moves back; the retry finds the same return (r9 2)',
         beta='old', alpha='after', fault='new'),
    dict(name='Alpha stops: its request is withdrawn; Beta\'s late result is kept as evidence, no return (r9 3)',
         beta='new', declare='complete', stop=True),
    dict(name='Alpha stops on the old engine, then moves; Beta answers: suppressed, never read, also after a resume and restarts (r10 1)',
         beta='old', alpha='after', stop='old'),
    dict(name='Alpha moves, then stops on the new core; Beta answers: suppressed, never read, also after a resume and restarts (r10 1)',
         beta='old', alpha='after', stop='new'),
    dict(name='The same, the first stop failing to write its withdrawal: refused, then confirmed with it (r11 2)',
         beta='old', alpha='after', stop='new', withdraw_fails=True),
    dict(name='Beta\'s result arrives while Alpha is still in its own turn: it runs once after that turn (r9)',
         beta='new', declare='complete', busy=True),
    dict(name='Beta answers in two parts: one event, one return with both parts in order (r9 4)', beta='new', declare='complete', parts=2),
    dict(name='Beta on the new core declares completion without covering the instruction: no return, open (r9 4)',
         beta='new', declare='uncovered'),
    dict(name='Beta on the old engine declares completion without covering the instruction: no return, open (r9 4)',
         beta='old', alpha='after', covered=[]),
]


def cross_request(row):
    g = row.get
    x = Sessions2()
    try:
        marker = f'answer-{time.time_ns()}'
        directives = [f'reply=Dependency {marker}'] + [f'{k}={g(k)}' for k in ('declare', 'parts') if g(k)]
        if g('stop'):
            directives.append('slow=4000')
        text = f'Session Alpha asks Beta for the selected dependency answer. [fixture:{",".join(directives)}]'
        if g('fault'):
            x.receipt_fails.touch()
        request = None
        if g('beta') == 'new':
            if g('when') == 'before':
                # Alpha asks while Beta's R2 has begun: journaled, and in
                # Beta's export as the shared request row.
                def ask():
                    nonlocal request
                    request = x.request(text)
                x.r2(x.beta, before_export=ask)
            else:
                x.r2(x.beta)
                request = x.request(text)
            if g('stop'):
                x.j.admit('/stop', topic=7)
                wait('Alpha\'s request withdrawn', lambda: x.request_row(request)[0] == 'withdrawn', 15)
            elif not g('busy'):
                # Alpha finishes its own turn; a return starts its next one.
                x.j.answer(7, 'Alpha waits for Beta.')
            new_obs = x.new.wait('Beta answers on the new core', lambda o: any(
                (oo.get('dedup') or '').startswith('instruction:') and oo['outcome'] == 'settled' for oo in o['originals']), timeout=30)
            beta_answer = next(oo for oo in new_obs['originals'] if (oo.get('dedup') or '').startswith('instruction:'))
            assert beta_answer['author']['name'].startswith(f'session_request {request} from '), beta_answer['author']
        else:
            request = x.request(text)
            x.j.wait(lambda: x.j.instructions(8) and x.j.instructions(8)[0][1] == 'accepted')
            # Alpha finishes its own turn, then moves; Beta still works.
            x.j.answer(7, 'Alpha waits for Beta.')
            covered = {} if g('covered') is None else {'covered': g('covered')}
            beta_says = lambda: x.j.answer(8, f'Selected dependency completed on the old engine. {marker}', **covered)
            if g('stop') == 'old':
                # Withdrawn on the old engine before the move.
                x.j.admit('/stop', topic=7)
                wait('Alpha\'s request withdrawn', lambda: x.request_row(request)[0] == 'withdrawn', 15)
            if g('alpha') == 'during':
                x.r2(x.alpha, at_flip=beta_says)
            else:
                x.r2(x.alpha)
                if g('stop') == 'new':
                    # Withdrawn on the new core after the move.
                    if g('withdraw_fails'):
                        # The withdrawal cannot be written: the stop is refused,
                        # not confirmed without it (review r11).
                        x.withdraw_fails.touch()
                        refused = x.new.control(x.alpha, 'stop')
                        assert refused.get('status', 200) >= 400, refused
                        assert not any(c['stopped'] for c in x.new.observe()['conversations'] if c['id'] == x.alpha)
                        x.withdraw_fails.unlink()
                    stopped = x.new.control(x.alpha, 'stop')
                    assert stopped.get('status', 200) < 400, stopped
                if g('alpha') == 'held':
                    # Alpha's work is held on the new core: the result arrives,
                    # its receipt is recorded, the harness has not read it.
                    x.new.request('POST', '/v1/handover/test-hold', {'conversation': x.alpha})
                beta_says()
        if g('declare') == 'uncovered' or g('covered') == []:
            # The native rule: a declaration that does not cover the helper's
            # instruction returns nothing, on either engine.
            time.sleep(4)
            assert x.events(request) == [], x.events(request)
            assert x.request_row(request)[:2] == ('requested', None), x.request_row(request)
            assert not x.old_returns(request) and not x.new_returns(request)
            assert x.old_received(marker) == 0
            return
        if g('fault') == 'old':
            # Applied and dispatched on the old engine, receipt lost; Alpha
            # reads it, then moves, and the new core retries the event.
            wait('the old engine applied it', lambda: x.old_received(marker) == 1, 30)
            x.j.answer(7, 'Alpha read the return.')
            assert not any(e['receipt'] for e in x.events(request))
            x.r2(x.alpha, before_export=x.receipt_fails.unlink)
        if g('fault') == 'new':
            wait('the new core applied it', lambda: any(x.new_received(e['event_id']) == 1 for e in x.events(request)), 30)
            x.new.wait('Alpha answered it', lambda o: alpha_answered(o, x.alpha, x.imported_uncertain.get(x.alpha, set())), timeout=30)
            assert not any(e['receipt'] for e in x.events(request))
            x.r3(x.alpha, after_begin=x.receipt_fails.unlink)
        wait('the result reaches Alpha', lambda: any(e['receipt'] for e in x.events(request)), 40)
        if g('busy'):
            # It arrived during Alpha's own turn; it runs after that turn.
            time.sleep(1)
            x.j.answer(7, 'Alpha waits for Beta.')
        events = x.events(request)
        expected = 'completed' if g('declare') == 'complete' or g('beta') == 'old' else 'final_unconfirmed'
        assert [e['kind'] for e in events] == [expected], events
        event = events[0]
        event_id, receipt = event['event_id'], event['receipt']
        if g('stop'):
            # The withdrawal won: suppressed, Beta's result kept in the ledger,
            # on whichever engine Alpha is, whichever side of the move.
            assert receipt == 'suppressed:request withdrawn', event
            assert marker in json.dumps(event['body']), event
            assert event['obligation']['state'] == 'withdrawn', event
            assert x.old_returns(request) == [] and x.cross_instruction(event_id) == [] and x.new_returns(request) == []
            if g('alpha'):
                # Resumed, restarted, moved back: still nothing to read.
                x.new.control(x.alpha, 'resume')
                x.new.restart()
            x.restart_old()
            time.sleep(2)
            # A withdrawal on the new core reaches the old store's row too.
            wait('the request withdrawn in the old store', lambda: x.request_row(request)[0] == 'withdrawn', 10)
            assert x.old_returns(request) == [] and x.new_returns(request) == []
            assert x.old_received(marker) + x.new_received(event_id) == 0, (x.old_received(marker), x.new_received(event_id))
            return
        new_ids = [o['id'] for o in x.new_returns(request)]
        if g('alpha') in ('after', 'during') and g('fault') is None:
            # Received on the new core, read there; Alpha back finds it.
            assert new_ids == [receipt] and event['delivered_by'] == 'new', (new_ids, event)
            wait('Alpha\'s harness read it on the new core', lambda: x.new_received(event_id) == 1, 30)
            x.new.wait('Alpha answered it', lambda o: alpha_answered(o, x.alpha, x.imported_uncertain.get(x.alpha, set())), timeout=30)
            x.r3(x.alpha)
        elif g('alpha') == 'held':
            assert new_ids == [receipt] and x.new_received(event_id) == 0, (new_ids, event)
            if g('portable'):
                x.make_alpha_portable()
            x.r3(x.alpha)
            reads = (lambda: x.portable_received(marker)) if g('portable') else (lambda: x.old_received(marker))
            wait('Alpha\'s harness reads it once, on the old engine', lambda: reads() == 1, 30)
        elif g('fault') == 'old':
            # The retry found the return R2 carried under the same event id.
            assert new_ids == [receipt] and receipt.startswith('o-instr-'), (new_ids, event)
            assert event['delivered_by'] == 'new'
        else:
            # Alpha on the old engine throughout (or back, fault='new').
            wait('Alpha\'s harness reads it once', lambda: x.old_received(marker) + x.new_received(event_id) == 1, 30)
        local = x.cross_instruction(event_id)
        if g('fault') != 'old' and (g('alpha') or g('beta') == 'new'):
            # The same executable return on the old engine: one instruction
            # under the event id, the request returned with it when completed.
            assert len(local) == 1, local
            assert x.old_returns(request) == [local[0][0]], (x.old_returns(request), local)
            if g('alpha') is None or g('fault') == 'new':
                assert receipt == local[0][0], (receipt, local)
            if expected == 'completed':
                assert x.request_row(request)[:2] == ('returned', local[0][0]), x.request_row(request)
            else:
                assert x.request_row(request)[:2] == ('requested', None), x.request_row(request)
        if g('parts'):
            text_back = x.j.row('SELECT doc FROM interaction_instructions WHERE id=?', (local[0][0],))[0][0]
            assert '(1/2)' in text_back and '(2/2)' in text_back and text_back.index('(1/2)') < text_back.index('(2/2)'), text_back
            assert len(event['body']['parts']) == 2, event
        # The decisive count: Alpha's harness received the result once, on
        # whichever engine.
        time.sleep(2)
        received = lambda: x.old_received(marker) + x.new_received(event_id) + x.portable_received(marker)
        assert received() == 1, (x.old_received(marker), x.new_received(event_id), x.portable_received(marker))
        if g('beta') == 'new' and g('fault') is None and g('alpha') is None:
            phase, ret, _ = x.request_row(request)
            # Beta back: the import never reverts Alpha's disposition.
            x.r3(x.beta)
            assert x.request_row(request)[:2] == (phase, ret), x.request_row(request)
            if g('when') is None and g('declare') in ('complete', None) and not g('parts'):
                # Beta's answer is its history back here, literally, and a later
                # R2 names Alpha's session as the author of the request (r6, r7),
                # also for an answer that left the request open (crosscheck 7e).
                history = x.j.row('SELECT prompt, assistant_text FROM turns WHERE session_id=(SELECT id FROM sessions WHERE thread_id=8)'
                                  ' AND assistant_text IS NOT NULL AND prompt=?', (text,))
                assert len(history) == 1 and history[0][1], history
                again = x.root / 'again.json.gz'
                export_old(x.j.root / 'state.sqlite', x.beta, again)
                seeds = [s.get('seed') or '' for s in cli(BRIDGE, 'to-core', again, x.beta, 'reference', 'b', 'e')['docs']['session'].values()]
                # The seed reads the original's one label (SabioFable's
                # ruling on #1883): the request and the session that asked.
                said = re.compile(rf'session_request \S+ from {re.escape(x.alpha)}: {re.escape(text)}')
                assert any(said.search(s) for s in seeds), seeds
        before = (x.request_row(request), x.old_returns(request), len(x.events(request)))
        x.restart_old()
        assert (x.request_row(request), x.old_returns(request), len(x.events(request))) == before, 'changed after a restart'
        time.sleep(2)
        assert received() == 1, (x.old_received(marker), x.new_received(event_id), x.portable_received(marker))
    finally:
        x.close()


def admission_won_then_stop(alpha, kind):
    """Cross-check item 5: the ledger admits Beta's result (progress, an
    unconfirmed final or a completion) for Alpha, Alpha's local effect fails
    before its commit, Alpha stops (its request is withdrawn). The ledger's
    decision stands on either engine, also when Alpha moves back (R3) before
    the retry: the return is created once with a live receipt, read 0 times
    while the stop holds it and once after its release (the new core's
    resume; on the old engine a stop holds nothing past itself). Withdrawn
    first: the r10 1 rows (0 reads, also after a resume)."""
    import sqlite3
    x = Sessions2()
    try:
        marker = f'answer-{time.time_ns()}'
        declare = {'completed': ',declare=complete', 'progress': ',declare=defer', 'final': ''}[kind]
        text = f'Session Alpha asks Beta for the selected dependency answer. [fixture:reply=Dependency {marker}{declare}]'
        x.effect_fails.touch()
        x.r2(x.beta)
        request = x.request(text)
        x.j.answer(7, 'Alpha waits for Beta.')

        def steps():
            with sqlite3.connect(x.store) as db:
                return [r[0] for r in db.execute('SELECT step FROM obligation_log WHERE obligation=? ORDER BY seq', (request,))]
        wait('the ledger admitted the result', lambda: 'admitted' in steps(), 40)
        event = x.events(request)[0]
        event_id = event['event_id']
        assert event['kind'] == {'completed': 'completed', 'progress': 'progress', 'final': 'final_unconfirmed'}[kind], event
        assert not event['receipt'], 'the effect failed: no receipt yet'
        reads = lambda: x.old_received(marker) + x.new_received(event_id)
        if alpha != 'old':
            x.r2(x.alpha)
        if alpha == 'r3':
            # The admission recorded while Alpha was on the new core travels
            # with the ledger; Alpha moves back, then stops there.
            x.r3(x.alpha)
        if alpha == 'new':
            stopped = x.new.control(x.alpha, 'stop')
            assert stopped.get('status', 200) < 400, stopped
        else:
            x.j.admit('/stop', topic=7)
            wait('Alpha\'s request withdrawn', lambda: x.request_row(request)[0] == 'withdrawn', 15)
        wait('the ledger withdrew it after the admission', lambda: steps() == ['admitted', 'withdrawn'], 15)
        assert reads() == 0
        x.effect_fails.unlink()
        if alpha != 'new':
            x.restart_old()
        elif alpha == 'new':
            x.new.restart()
        wait('the result reaches Alpha', lambda: any(e['receipt'] for e in x.events(request)), 40)
        receipt = x.events(request)[0]['receipt']
        assert not receipt.startswith('suppressed:'), (receipt, steps())
        if alpha == 'new':
            assert [o['id'] for o in x.new_returns(request)] == [receipt], (x.new_returns(request), receipt)
            time.sleep(3)
            assert reads() == 0, 'read while the stop holds it'
            x.new.control(x.alpha, 'resume')
        else:
            local = x.cross_instruction(event_id)
            assert [r[0] for r in local] == [receipt] and x.old_returns(request) == [receipt], (local, receipt)
        wait('Alpha\'s harness reads it once after the release', lambda: reads() == 1, 30)
        if alpha != 'new':
            assert x.request_row(request)[0] == 'withdrawn', 'the request itself stays withdrawn'
        time.sleep(3)
        assert reads() == 1, reads()
        assert steps() == ['admitted', 'withdrawn'], steps()
    finally:
        x.close()


def scheduled_request_withdrawn_by_stop(moves):
    """Review r11 1: Alpha schedules a request to Beta, then stops, on the old
    engine or after moving to the new core. Beta never runs it and Alpha
    reads nothing, on both engines."""
    x = Sessions2()
    try:
        marker = f'scheduled-{time.time_ns()}'
        parent = x.j.instructions(7)[0][0]
        start = datetime.datetime.now(datetime.timezone.utc) + datetime.timedelta(seconds=15)
        ok, result = x.j.tool(7, 'session_request', {
            'parent_instruction': parent, 'request_id': marker, 'selector': '/self#Beta',
            'text': f'Scheduled synthetic dependency {marker}.',
            'hold': {'start': {'not_before': start.isoformat()},
                     'expires_at': (start + datetime.timedelta(minutes=5)).isoformat()}})
        assert ok and result['request']['hold']['phase'] == 'held', result
        request = result['request']['id']
        x.j.answer(7, 'Alpha waits for the scheduled answer.')
        if moves:
            x.r2(x.alpha)
            assert x.new.control(x.alpha, 'stop').get('status', 200) < 400
            x.new.control(x.alpha, 'resume')
        else:
            x.j.admit('/stop', topic=7)
        wait('the request withdrawn in the old store', lambda: x.request_row(request)[0] == 'withdrawn', 15)
        while datetime.datetime.now(datetime.timezone.utc) < start + datetime.timedelta(seconds=8):
            time.sleep(0.5)
        assert x.beta_received(marker) == 0, 'Beta ran a withdrawn scheduled request'
        assert x.events(request) == [], x.events(request)
        assert x.old_returns(request) == [] and (not moves or x.new_returns(request) == [])
        x.restart_old()
        time.sleep(3)
        assert x.beta_received(marker) == 0 and x.events(request) == []
    finally:
        x.close()


def stop_kept_while_its_withdrawal_fails(route):
    """Review r12: Alpha on the new core, its withdrawal write failing, ONE
    stop sent through the journal (the old engine's Telegram) or directly
    (the new core's Telegram). While the write fails the stop stays pending
    and no later Alpha message runs; once the store recovers the same stop
    leaves Alpha stopped with the obligation withdrawn, and Beta's reply is
    read zero times, also after restarts."""
    x = Sessions2(telegram=route == 'telegram')
    try:
        marker, later = f'answer-{time.time_ns()}', f'later-{time.time_ns()}'
        request = x.request('Session Alpha asks Beta for the selected dependency answer.')
        x.j.wait(lambda: x.j.instructions(8) and x.j.instructions(8)[0][1] == 'accepted')
        x.j.answer(7, 'Alpha waits for Beta.')
        x.r2(x.alpha)
        x.withdraw_fails.touch()
        send = (lambda text: x.j.admit(text, topic=7)) if route == 'journal' else (lambda text: x.new.bot.send(x.chat, 7, text))
        send('/stop')
        time.sleep(2)
        send(f'A later message {later}')
        time.sleep(4)
        assert not x.alpha_stopped() and x.obligation_state(request) == 'open'
        assert x.new_read(later) == 0, 'a message after the pending stop ran'
        x.withdraw_fails.unlink()
        wait('the same stop applied', x.alpha_stopped, 20)
        assert x.obligation_state(request) == 'withdrawn'
        x.j.answer(8, f'Selected dependency completed on the old engine. {marker}')
        wait('Beta\'s reply received', lambda: any(e['receipt'] for e in x.events(request)), 40)
        assert [e['receipt'] for e in x.events(request)] == ['suppressed:request withdrawn'], x.events(request)
        x.new.restart()
        x.restart_old()
        time.sleep(3)
        assert x.alpha_stopped() and x.obligation_state(request) == 'withdrawn'
        assert x.new_read(marker) + x.old_received(marker) == 0 and x.new_read(later) == 0
    finally:
        x.close()


def stop_converges_whatever_write_fails(fault):
    """Crosscheck 6: Alpha on the new core has an open request to Beta. The
    human's stop has to change two stores (the ledger's withdrawal and the
    conversation's stop); `fault` names the write that fails: its intent,
    the withdrawal, the conversation store's write or the intent's
    resolution (the second ledger write). While it fails, Beta's reply is
    never admitted as a return and the human is not told "Stopped." before
    both sides agree; the new core then restarts and
    the fault clears: Alpha is stopped, the request withdrawn exactly once,
    no intent left open, Beta's reply suppressed and read zero times, also
    after restarts and a resume."""
    x = Sessions2()
    try:
        marker = f'answer-{time.time_ns()}'
        request = x.request('Session Alpha asks Beta for the selected dependency answer.')
        x.j.wait(lambda: x.j.instructions(8) and x.j.instructions(8)[0][1] == 'accepted')
        x.j.answer(7, 'Alpha waits for Beta.')
        x.r2(x.alpha)
        x.stop_fails[fault].touch()
        stop = x.new.control(x.alpha, 'stop')
        if fault == 'intent':
            # Nothing written: refused, nothing changed; the human asks again.
            assert stop.get('status', 200) >= 400, stop
            assert not x.alpha_stopped() and x.obligation_state(request) == 'open' and not x.open_intents()
            x.stop_fails[fault].unlink()
            stop = x.new.control(x.alpha, 'stop')
            assert stop.get('status', 200) < 400, stop
        else:
            assert (stop.get('status', 200) < 400) == (fault == 'resolve'), stop
            assert x.open_intents(), 'no durable intent'
            # Beta answers while the stop is unsettled: no return is admitted.
            x.j.answer(8, f'Selected dependency completed on the old engine. {marker}')
            time.sleep(6)
            assert not any(e['receipt'] and not e['receipt'].startswith('suppressed:') for e in x.events(request)), x.events(request)
            assert x.new_read(marker) == 0
            if fault != 'resolve':
                assert not x.alpha_stopped() and not x.stop_notices(), x.stop_notices()
            else:
                # Stopped and withdrawn; a resume waits until the stop settles.
                assert x.new.control(x.alpha, 'resume').get('status', 200) >= 400
            assert x.obligation_state(request) == ('open' if fault == 'withdraw' else 'withdrawn')
            # A restart while it is unsettled, then the store recovers.
            x.new.restart()
            time.sleep(2)
            assert x.open_intents()
            x.stop_fails[fault].unlink()
        wait('the stop settled on both sides', lambda: x.alpha_stopped() and not x.open_intents(), 30)
        assert x.obligation_state(request) == 'withdrawn'
        if fault == 'intent':
            x.j.answer(8, f'Selected dependency completed on the old engine. {marker}')
        wait('Beta\'s reply received', lambda: any(e['receipt'] for e in x.events(request)), 40)
        assert [e['receipt'] for e in x.events(request)] == ['suppressed:request withdrawn'], x.events(request)
        import sqlite3
        with sqlite3.connect(x.store) as db:
            assert db.execute('SELECT COUNT(*) FROM obligations WHERE id=? AND withdrawn_at IS NOT NULL', (request,)).fetchone()[0] == 1
        wait('the human told it stopped', lambda: x.stop_notices(), 15)
        assert x.new.control(x.alpha, 'resume').get('status', 200) < 400
        x.new.restart()
        x.restart_old()
        time.sleep(3)
        assert x.obligation_state(request) == 'withdrawn' and not x.open_intents()
        assert x.new_read(marker) + x.old_received(marker) == 0
    finally:
        x.close()


def topic_stop(x, thread):
    """The stop operation of one topic in the old store (id, phase)."""
    import sqlite3
    return sqlite3.connect(str(x.j.root / 'state.sqlite')).execute(
        "SELECT id, phase FROM stop_operations WHERE json_extract(document,'$.scope')='topic'"
        " AND json_extract(document,'$.targets[0].key.thread_id')=?", (thread,)).fetchall()


def a_released_stop_stays_released_after_r2():
    """Crosscheck review, #1580 item 1: Alpha's topic was stopped on the old
    engine and a message held by it, then the human released the stop. R2
    must not stop Alpha again from that held message: the stop operation
    decides. The held message stays unrun; a new message runs."""
    import sqlite3
    x = Sessions2()
    try:
        held, later = f'held-{time.time_ns()}', f'later-{time.time_ns()}'
        x.j.answer(7, 'Alpha is idle.')
        db = sqlite3.connect(str(x.j.root / 'state.sqlite'))
        human, native = db.execute('SELECT creator_user_id, codex_thread_id FROM sessions WHERE thread_id=7').fetchone()
        op = 'old-topic-stop-1'
        doc = {'id': op, 'human': human, 'phase': 'stopped', 'scope': 'topic', 'targets': [{
            'key': {'chat_id': x.chat, 'thread_id': 7}, 'native': native, 'was_busy': False, 'before': None,
            'paused': None, 'phase': 'native_stopped', 'reason': 'test', 'resume_turn': None, 'physical': None}]}
        db.execute('INSERT INTO stop_operations(id,human,nonce,phase,document) VALUES(?,?,?,?,?)',
                   (op, human, op, 'stopped', json.dumps(doc)))
        db.commit()
        x.j.admit(f'Sent while stopped {held}', topic=7)
        wait('held by the stop', lambda: db.execute("SELECT count(*) FROM incoming_updates WHERE status='stop_held'"
                                                     " AND payload_json LIKE ?", (f'%{held}%',)).fetchone()[0] == 1, 20)
        x.j.admit(f'/stop release {op}', topic=7)
        wait('the stop released', lambda: topic_stop(x, 7) == [(op, 'released')], 20)
        x.r2(x.alpha)
        assert not x.alpha_stopped(), 'R2 stopped Alpha again'
        x.new.web_send(x.alpha, f'After the release {later}', f'later-{time.time_ns()}')
        wait('the new message runs on the new core', lambda: x.new_read(later) == 1, 30)
        assert x.new_read(held) == 0, 'the held message was replayed'
    finally:
        x.close()


def a_received_return_held_by_a_stop_runs_once_after_it_is_lifted():
    """Crosscheck review, #1580 item 2: Alpha, held on the new core, received
    Beta's result (unread) and was then stopped. R3 hands the return back
    under its event id, held by the topic's stop: zero runs, also across a
    restart of the new core while stopped, then exactly one on the old
    engine once the human lifts the stop, and still one after its restart."""
    x = Sessions2(telegram=True)
    try:
        marker = f'answer-{time.time_ns()}'
        request = x.request('Session Alpha asks Beta for the selected dependency answer.')
        x.j.wait(lambda: x.j.instructions(8) and x.j.instructions(8)[0][1] == 'accepted')
        x.j.answer(7, 'Alpha waits for Beta.')
        x.r2(x.alpha)
        x.new.request('POST', '/v1/handover/test-hold', {'conversation': x.alpha})
        x.j.answer(8, f'Selected dependency completed on the old engine. {marker}')
        wait('the result reaches Alpha', lambda: any(e['receipt'] for e in x.events(request)), 40)
        event = x.events(request)[0]
        assert not event['receipt'].startswith('suppressed:'), event
        assert x.new_received(event['event_id']) == 0
        assert x.new.control(x.alpha, 'stop').get('status', 200) < 400
        wait('Alpha stopped and settled', lambda: x.alpha_stopped() and not x.open_intents(), 20)
        # A restart while it is held by the stop (the new core's: an old
        # engine's restart retires a return whose parent turn is of an
        # earlier generation, by the old engine's own rule).
        x.new.restart()
        time.sleep(3)
        assert x.alpha_stopped() and x.new_received(event['event_id']) == 0
        x.r3(x.alpha)
        time.sleep(6)
        assert x.old_received(marker) == 0, 'ran under the stop'

        [(op, phase)] = topic_stop(x, 7)
        assert phase == 'stopped', phase
        x.j.admit(f'/stop release {op}', topic=7)
        wait('read once after the stop is lifted', lambda: x.old_received(marker) == 1, 30)
        time.sleep(3)
        x.restart_old()
        time.sleep(4)
        assert x.old_received(marker) == 1, x.old_received(marker)
    finally:
        x.close()


def r3_waits_until_the_owner_settles_a_stop():
    """Crosscheck review, #1580 item 3: the last write of Alpha's stop (the
    intent's resolution) fails and the new core restarts. R3's first begin
    is refused, retryably, while the intent is open; the new core settles
    it, the retry moves Alpha back with no manual step, stopped there, the
    request withdrawn once and no intent left."""
    import sqlite3
    x = Sessions2(telegram=True)
    try:
        request = x.request('Session Alpha asks Beta for the selected dependency answer.')
        x.j.wait(lambda: x.j.instructions(8) and x.j.instructions(8)[0][1] == 'accepted')
        x.j.answer(7, 'Alpha waits for Beta.')
        x.r2(x.alpha)
        x.stop_fails['resolve'].touch()
        assert x.new.control(x.alpha, 'stop').get('status', 200) < 400
        wait('Alpha stopped', x.alpha_stopped, 20)
        x.new.restart()
        time.sleep(2)
        assert x.open_intents()
        first = cli(FLAG, x.store, 'begin', x.alpha, 'old', 600000, ok=False)
        assert 'settling' in json.dumps(first), first
        x.stop_fails['resolve'].unlink()
        x.r3(x.alpha)
        assert not x.open_intents() and x.obligation_state(request) == 'withdrawn'
        with sqlite3.connect(x.store) as db:
            assert db.execute('SELECT COUNT(*) FROM obligations WHERE id=? AND withdrawn_at IS NOT NULL', (request,)).fetchone()[0] == 1
        assert [p for _, p in topic_stop(x, 7)] == ['stopped'], topic_stop(x, 7)
    finally:
        x.close()


def an_admitted_return_waits_while_its_stop_settles():
    """Review round 3, #1580: Beta's result is admitted for Alpha (on the new
    core) but its return fails before the receipt; then Alpha's stop writes
    its intent and the withdrawal, and its conversation write fails. While
    the stop is unsettled the event is neither offered again nor read by
    Alpha's harness; once it settles Alpha is stopped and the admitted
    return is kept (admitted before the withdrawal), still unread."""
    import sqlite3
    x = Sessions2()
    try:
        marker = f'answer-{time.time_ns()}'
        request = x.request('Session Alpha asks Beta for the selected dependency answer.')
        x.j.wait(lambda: x.j.instructions(8) and x.j.instructions(8)[0][1] == 'accepted')
        x.j.answer(7, 'Alpha waits for Beta.')
        x.r2(x.alpha)
        x.effect_fails.touch()
        x.j.answer(8, f'Selected dependency completed on the old engine. {marker}')

        def admitted():
            with sqlite3.connect(x.store) as db:
                return db.execute("SELECT COUNT(*) FROM obligation_log WHERE obligation=? AND step='admitted'",
                                  (request,)).fetchone()[0]
        wait('admitted, its effect failing', lambda: admitted() == 1, 40)
        x.stop_fails['core'].touch()
        assert x.new.control(x.alpha, 'stop').get('status', 200) >= 400
        assert x.open_intents() and x.obligation_state(request) == 'withdrawn'
        x.effect_fails.unlink()
        time.sleep(6)
        assert not any(e['receipt'] for e in x.events(request)), x.events(request)
        assert x.new_read(marker) == 0, 'read while the stop was settling'
        x.stop_fails['core'].unlink()
        wait('the stop settled', lambda: x.alpha_stopped() and not x.open_intents(), 20)
        wait('the admitted return kept', lambda: any(e['receipt'] for e in x.events(request)), 20)
        assert not x.events(request)[0]['receipt'].startswith('suppressed:'), x.events(request)
        time.sleep(3)
        assert x.new_read(marker) == 0, 'read under the stop'
    finally:
        x.close()


def failed_dispatch_does_not_hold_the_handover():
    """Review r11 3: the old engine's dispatch fails right after its direct
    admission. Once the fault is gone, Beta reaches at-rest and moves
    without an engine restart, and the request still returns to Alpha once."""
    x = Sessions2()
    try:
        marker = f'answer-{time.time_ns()}'
        x.dispatch_fails.touch()
        pid = x.j.process.pid
        request = x.request(f'Session Alpha asks Beta. [fixture:reply=Dependency {marker},declare=complete]')
        x.j.answer(7, 'Alpha waits for Beta.')
        time.sleep(2)
        assert x.beta_received(marker) == 0
        x.dispatch_fails.unlink()
        x.r2(x.beta)
        assert x.j.process.pid == pid, 'the old engine restarted'
        wait('the result reaches Alpha', lambda: any(e['receipt'] for e in x.events(request)), 40)
        wait('Alpha reads it once', lambda: x.old_received(marker) == 1, 30)
    finally:
        x.close()


def export_reads_and_prepare_r2_registers():
    """M5 review r1 (1): an ordinary export only reads (a topic not opted in
    leaves the ledger empty, also exported with the profile); the explicit R2
    step brings the selected topic's open requests into the ledger before its
    owner changes, only when the topic is opted in and its handover is
    current."""
    import sqlite3
    x = Sessions2(topics='["0:9"]')
    try:
        request = x.request('M5 r1: Alpha asks Beta while neither is opted in')

        def rows():
            with sqlite3.connect(x.store) as db:
                return db.execute('SELECT COUNT(*) FROM obligations').fetchone()[0]
        assert rows() == 0, 'the old engine wrote the ledger for a topic not opted in'
        cli(OLD, 'continuity', 'export', '--config', x.j.config, '--topic', x.alpha,
            '--out', x.root / 'foreign.json.gz', '--floor-gb', '0')
        assert rows() == 0, 'an export wrote the ledger'

        def prepare(config):
            r = subprocess.run([OLD, 'continuity', 'prepare-r2', '--config', str(config), '--topic', x.alpha],
                               capture_output=True, text=True, timeout=60)
            return r.returncode, r.stdout
        opted = x.root / 'opted.toml'
        opted.write_text(pathlib.Path(x.j.config).read_text().replace('topics = ["0:9"]', f'topics = ["{x.alpha}"]'))
        assert prepare(x.j.config)[0] != 0, 'prepared a topic not opted in'
        assert prepare(opted)[0] != 0, 'prepared without a handover'
        assert rows() == 0
        h = x.flag('begin', x.alpha, 'new', 600000)
        code, out = prepare(opted)
        assert code == 0, out
        assert json.loads(out)['registered'] == [request], out
        assert x.obligation_state(request) == 'open'
        assert x.flag('owner', x.alpha)['engine'] == 'old', 'the owner changed'
        x.flag('abort', h['id'], 'test done')
    finally:
        x.close()


def say_old(x, text):
    """The M5 driver's say-old route: one input through the owner socket, with
    the explicit selector of the target (no integrating model turn)."""
    import uuid
    binding = x.j.read('presentation', 'list', '0', '0')['result']['binding']
    request = {'id': str(uuid.uuid4()), 'binding': binding, 'text': f'#Alpha {text}', 'client': {'surface': 'deploy-canary'}}
    result = x.j.read('input', 'submit', json.dumps(request))['result']
    return dict(result, id=request['id'], binding=binding)


def claude_route_recalls_after_r3_once_and_keeps_the_original():
    """M5 reviews r2, r3: Alpha is a portable worker topic with a native
    session before R2. A word taught on the new core reaches the SAME native
    session after R3 (resumed, not renewed by the history seed) through its
    continuity context; a first attempt that fails before it is sent does not
    use it up; the human original keeps its text; the next input carries no
    history and still resumes that session."""
    x = Sessions2()
    try:
        x.j.answer(7, 'Alpha is ready.')        # Alpha's own turn ends on the old engine
        x.make_alpha_portable()                  # served by a portable worker from now on

        def packets():
            log = x.portable_log
            return [json.loads(l) for l in log.read_text().splitlines()] if log.exists() else []
        hello = f'Hello before the move {time.time_ns()}'
        say_old(x, hello)
        wait('Alpha answers on the old engine', lambda: any(hello in p['text'] for p in packets()), 40)
        native = next(p for p in packets() if hello in p['text'])['native']
        x.j.wait(lambda: all(r[1] != 'queued' for r in x.j.instructions(7)))
        time.sleep(2)
        x.r2(x.alpha)
        word = f'guayabo{time.time_ns() % 100000}'
        sent = x.new.request('POST', f'/v1/conversations/{x.alpha}/messages',
                             {'text': f'Remember the word {word}.', 'client_id': f'm5-{time.time_ns()}'})
        x.new.wait('the new core answers', lambda o: any(oo['id'] == sent['original'] and oo['outcome'] == 'settled'
                                                         for oo in o['originals']), timeout=30)
        report = x.r3(x.alpha)
        assert (report.get('history') or {}).get('pending', {}).get('route') == 'claude_continuity_seed', report.get('history')
        before = len(packets())
        question = f'Which word did I teach you on the other engine? {time.time_ns()}'
        x.dispatch_fails.touch()                 # the first attempt fails before it is sent
        sent = say_old(x, question)
        instruction = sent['routing']['instruction']
        time.sleep(3)
        assert not [p for p in packets()[before:] if question in p['text']], 'sent while the dispatch fails'
        x.dispatch_fails.unlink()
        # The owner's recovery of the known-unsent input (the old engine's own path).
        x.j.read('input', 'retry', json.dumps({'id': sent['id'], 'binding': sent['binding'], 'instruction': instruction}))
        wait('the question reaches Alpha after recovery', lambda: any(question in p['text'] for p in packets()[before:]), 40)
        got = [p for p in packets()[before:] if question in p['text']]
        assert len(got) == 1, got
        assert got[0]['resumed'] and got[0]['native'] == native, f'not the same native session: {got[0]["native"]} != {native}'
        assert word in (got[0]['seed'] or ''), f'the worker did not receive the word taught on the new core: {got[0]}'
        assert '[History of this conversation' not in got[0]['text'], 'the history was mixed into the original'
        assert f'Current attributed input:\n#Alpha {question}\n' in got[0]['text'], got[0]['text']
        # The human original keeps its text in the old store.
        row = next(r for r in x.j.instructions(7) if r[0] == instruction)
        assert json.loads(row[2])['text'] == f'#Alpha {question}', row
        # Consumed by that completed turn: the next input carries no history
        # and still resumes the same session.
        say_old(x, f'A later question {time.time_ns()}')
        wait('the later question reaches Alpha', lambda: len([p for p in packets()[before:] if 'A later question' in p['text']]) == 1, 40)
        later = [p for p in packets()[before:] if 'A later question' in p['text']][0]
        assert word not in (later['seed'] or ''), later
        assert later['native'] == native, later
        assert sum(word in (p['seed'] or '') for p in packets()) == 1
    finally:
        x.close()


def a_different_pending_seed_fails_the_import_and_both_are_kept():
    """M5 review r3: when another continuity seed is pending for the topic,
    the R3 import fails (the owner does not change) and both pieces of
    evidence are kept; once that seed is settled, the retry stages exactly
    one history seed."""
    import sqlite3
    x = Sessions2()
    try:
        x.j.answer(7, 'Alpha is ready.')
        x.make_alpha_portable()
        x.r2(x.alpha)
        word = f'jacaranda{time.time_ns() % 100000}'
        sent = x.new.request('POST', f'/v1/conversations/{x.alpha}/messages',
                             {'text': f'Remember the word {word}.', 'client_id': f'm5-{time.time_ns()}'})
        x.new.wait('the new core answers', lambda o: any(oo['id'] == sent['original'] and oo['outcome'] == 'settled'
                                                         for oo in o['originals']), timeout=30)
        db_path = str(x.j.root / 'state.sqlite')
        with sqlite3.connect(db_path) as db:
            session = db.execute('SELECT id FROM sessions WHERE thread_id=7').fetchone()[0]
            db.execute("""INSERT INTO claude_continuity_seeds(migration_id,chat_id,thread_id,human,session_id,sha256,
                            text,state,created_at,updated_at) SELECT '00000000-0000-4000-8000-0000000000aa',chat_id,
                            thread_id,1,id,'other','another pending seed','pending','2026-12-12T00:00:00Z',
                            '2026-12-12T00:00:00Z' FROM sessions WHERE id=?""", (session,))
        h = x.flag('begin', x.alpha, 'old', 600000)
        x.new.request('POST', '/v1/handover/hold', {'conversation': x.alpha, 'handover': h['id']})
        evidence = quiesce_new_engine(x.new, x.alpha, h['id'])
        x.flag('at-rest', h['id'])
        x.flag('writer', h['id'], evidence)
        core = x.new.request('GET', f'/v1/handover/export/{x.alpha}')
        x.flag('exported', h['id'], core['digest'])
        x.flag('positioned', h['id'])
        (x.root / 'core.json').write_text(json.dumps(core))
        back = x.root / 'back.json.gz'
        cli(BRIDGE, 'to-old', x.root / 'core.json', x.bases[x.alpha], back)
        imp = lambda: cli(OLD, 'continuity', 'import', back, '--config', x.j.config, '--handover', h['id'], ok=False)
        for _ in range(2):                      # failing again changes nothing
            report = imp()
            assert not report.get('ok') and 'error' in (report.get('history') or {}), report
            with sqlite3.connect(db_path) as db:
                seeds = db.execute('SELECT migration_id, state, origin FROM claude_continuity_seeds').fetchall()
                blocked = db.execute('SELECT state, text FROM engine_flag_history').fetchall()
            assert seeds == [('00000000-0000-4000-8000-0000000000aa', 'pending', 'migration')], seeds
            assert len(blocked) == 1 and blocked[0][0] == 'blocked' and word in blocked[0][1], blocked
        # The owner did not change: the handover cannot reach 'imported' from here
        # without a clean import (the driver stops), and the old seed is intact.
        with sqlite3.connect(db_path) as db:
            db.execute("UPDATE claude_continuity_seeds SET state='withdrawn' WHERE migration_id LIKE '00000000-%'")
        for _ in range(2):                      # the retry stages one seed, exactly
            report = imp()
            assert report.get('ok') and report['history']['pending']['route'] == 'claude_continuity_seed', report
        with sqlite3.connect(db_path) as db:
            mine = db.execute("SELECT state, origin FROM claude_continuity_seeds WHERE origin='engine_history'").fetchall()
        assert mine == [('pending', 'engine_history')], mine
    finally:
        x.close()


def r3_reports_only_a_seed_it_read_back():
    """M5 review r4: the same history imported under a second handover
    resolves to the seed that exists (the link is kept); a consumed seed
    returns its real receipt; a withdrawn seed stops the handover."""
    import sqlite3
    x = Sessions2()
    try:
        x.j.answer(7, 'Alpha is ready.')
        x.make_alpha_portable()
        x.r2(x.alpha)
        word = f'lapacho{time.time_ns() % 100000}'
        sent = x.new.request('POST', f'/v1/conversations/{x.alpha}/messages',
                             {'text': f'Remember the word {word}.', 'client_id': f'm5-{time.time_ns()}'})
        x.new.wait('the new core answers', lambda o: any(oo['id'] == sent['original'] and oo['outcome'] == 'settled'
                                                         for oo in o['originals']), timeout=30)
        h1 = x.flag('begin', x.alpha, 'old', 600000)['id']
        x.new.request('POST', '/v1/handover/hold', {'conversation': x.alpha, 'handover': h1})
        evidence = quiesce_new_engine(x.new, x.alpha, h1)
        x.flag('at-rest', h1)
        x.flag('writer', h1, evidence)
        core = x.new.request('GET', f'/v1/handover/export/{x.alpha}')
        x.flag('exported', h1, core['digest'])
        x.flag('positioned', h1)
        (x.root / 'core.json').write_text(json.dumps(core))
        back = x.root / 'back.json.gz'
        cli(BRIDGE, 'to-old', x.root / 'core.json', x.bases[x.alpha], back)
        imp = lambda h: cli(OLD, 'continuity', 'import', back, '--config', x.j.config, '--handover', h, ok=False)
        first = imp(h1)
        assert first.get('ok'), first
        seed = first['history']['pending']['id']
        x.flag('abort', h1, 'a second R3 imports the same history')
        h2 = x.flag('begin', x.alpha, 'old', 600000)['id']
        db_path = str(x.j.root / 'state.sqlite')

        def seeds():
            with sqlite3.connect(db_path) as db:
                return db.execute("SELECT migration_id, state FROM claude_continuity_seeds"
                                  " WHERE origin='engine_history'").fetchall()
        second = imp(h2)
        assert second.get('ok') and second['history']['pending']['id'] == seed, second
        assert second['history']['pending']['state'] == 'pending', second
        assert seeds() == [(seed, 'pending')], seeds()
        with sqlite3.connect(db_path) as db:
            links = db.execute('SELECT handover, state, seed FROM engine_flag_history ORDER BY handover').fetchall()
        assert sorted(links) == sorted([(h1, 'seed', seed), (h2, 'seed', seed)]), links
        # A consumed seed: a retry returns its real receipt.
        with sqlite3.connect(db_path) as db:
            turn = db.execute('SELECT max(id) FROM turns').fetchone()[0]
            db.execute("UPDATE claude_continuity_seeds SET state='consumed', consumed_turn=? WHERE migration_id=?",
                       (turn, seed))
        again = imp(h2)
        assert again.get('ok') and again['history']['pending'] == dict(again['history']['pending'], id=seed,
                                                                         state='consumed', consumed_turn=turn), again
        # A withdrawn seed stops the handover, under either id.
        with sqlite3.connect(db_path) as db:
            db.execute("UPDATE claude_continuity_seeds SET state='withdrawn' WHERE migration_id=?", (seed,))
        for h in (h1, h2):
            report = imp(h)
            assert not report.get('ok') and 'withdrawn' in report['history'].get('error', ''), report
        assert seeds() == [(seed, 'withdrawn')], seeds()
    finally:
        x.close()


JOURNEYS = [('M5 r2: the portable route receives the history after R3, the original kept', claude_route_recalls_after_r3_once_and_keeps_the_original),
     ('M5 r3: a different pending seed fails the import and both are kept', a_different_pending_seed_fails_the_import_and_both_are_kept),
     ('M5 r4: R3 reports only a seed it read back', r3_reports_only_a_seed_it_read_back),
     ('M5 r1: an export only reads; prepare-r2 registers the selected topic before the owner changes', export_reads_and_prepare_r2_registers),
     *[(f'M4 cross-session: {row["name"]}', lambda row=row: cross_request(row)) for row in CROSS_ROWS],
     *[(f'M4 admitted, effect failed, then a stop: {kind} on {alpha} runs once after the release (cross-check 5)',
        lambda alpha=alpha, kind=kind: admission_won_then_stop(alpha, kind))
       for alpha in ('old', 'new', 'r3') for kind in ('progress', 'final', 'completed')],
     ('M4 a scheduled request withdrawn by a stop on the old engine never runs (r11 1)', lambda: scheduled_request_withdrawn_by_stop(False)),
     ('M4 a scheduled request withdrawn by a stop after Alpha moved never runs (r11 1)', lambda: scheduled_request_withdrawn_by_stop(True)),
     ('M4 a dispatch failing after its admission does not hold Beta\'s handover (r11 3)', failed_dispatch_does_not_hold_the_handover),
     ('M4 a journaled stop whose withdrawal write fails stays pending and applies once the store recovers (r12)',
      lambda: stop_kept_while_its_withdrawal_fails('journal')),
     ('M4 a direct Telegram stop whose withdrawal write fails keeps its offset and applies once the store recovers (r12)',
      lambda: stop_kept_while_its_withdrawal_fails('telegram')),
     *[(f'Crosscheck 6: a stop whose {w} write fails converges on both sides after a restart, one withdrawal, no return admitted meanwhile',
        lambda w=w: stop_converges_whatever_write_fails(w)) for w in ('intent', 'withdraw', 'core', 'resolve')],
     ('Crosscheck review round 3: an admitted return is not offered or read while its stop settles, kept after it',
      an_admitted_return_waits_while_its_stop_settles),
     ('Crosscheck review 1: a stop released on the old engine does not come back with R2; a new message runs',
      a_released_stop_stays_released_after_r2),
     ('Crosscheck review 2: a received return held by a stop runs zero times until the stop is lifted on the old engine, then once, across restarts',
      a_received_return_held_by_a_stop_runs_once_after_it_is_lifted),
     ('Crosscheck review 3: R3 is refused, retryably, while a stop is settling; the owner settles it and R3 completes',
      r3_waits_until_the_owner_settles_a_stop),
     ('Crosscheck 7d: an instruction queued under a stop on the new core runs zero times before the resume on the old engine and once after, across a restart',
      lambda: queued_instruction_runs_once_back_on_the_old_engine(stopped=True)),
     ('M4 an instruction the new core never sent runs once back on the old engine (review r7)', queued_instruction_runs_once_back_on_the_old_engine),
     ('M4 a real DaimonApp send while the new core owns the entry conversation, and back', real_daimonapp_send),
     ('M4 flip of a real old-engine conversation old -> new -> old, late message and late return at each flip, crash on each side', real_old_engine_flip)]

if __name__ == '__main__':
    run(JOURNEYS)
