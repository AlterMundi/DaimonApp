#!/usr/bin/env python3
"""M4 flip with the real old engine (core-spec §2.1 M4; R2 in §5.1).

A fixture conversation (Telegram topic 100:7) served by the real old engine
(a release build, with its fake Bot API and fake native app server from
tests/goals_io.py) moves to the new core (the test entry with the reference
adapter) through the engine flag and M1's continuity bundle:

- R2: begin (all ingress journaled) -> rest -> external-writer evidence ->
  'continuity export' -> journal position -> bridge to-core -> import into
  the new core (held) -> verify, clean and against an expected result built
  from the originals the test sent -> a human message and a late return
  exactly at the flip -> the old process crashes just before the flip -> the
  conditional flip -> the new process crashes just after it -> release.

Outcome: every original the human sent is kept and answered exactly once (by
the engine that owned it), nothing runs on both engines, and the owner record names one engine at every instant.

usage: j_flip_old.py <daimon-test-entry> <daimon-reference-adapter> <telecodex> <daimon-engine-flag> <daimon-continuity-bridge>
"""
import datetime
import gzip
import json
import os
import pathlib
import subprocess
import sys
import tempfile
import time

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
sys.path.insert(0, str(HERE))
from goals_io import Goals  # noqa: E402  the old engine's journey fixture
from acceptance import gated  # noqa: E402
from harness import Entry, run  # noqa: E402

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
        # stay identical through everything that follows.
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
        o = next(x for x in obs['originals'] if x['dedup'] == f'tg:{u1}')
        assert new.received(o['id']) == 0, 'the message the old engine served ran again'

        assert f.other_turns() == other_before, 'another conversation changed'
        history = [e['event'] for e in f.flag('history', KEY)]
        assert history.count('flipped') == 1 and 'aborted' not in history, history
    finally:
        f.close()


def real_daimonapp_send():
    """Point 5 of review r1: a real DaimonApp send (the old engine's owner
    socket, `input submit`) to the entry conversation while the new core owns
    it arrives there with its text, author and audience and is answered once at
    its place."""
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
        # is answered.
        bare = 'Sent to the new core without a client id'
        sent = new.request('POST', f'/v1/conversations/{key}/messages', {'text': bare})
        assert sent.get('original'), sent
        new.wait('answered without a client id', lambda o: any(x['id'] == sent['original'] and x['outcome'] == 'settled' for x in o['originals']), timeout=30)
    finally:
        if new:
            new.close()
        old.close()
        tmp.cleanup()


class Sessions2:
    """Alpha (topic 7) and Beta (topic 8) of the real old engine, and the new
    core configured for both: R2 of either, session requests from Alpha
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
    only with a proof). The new core never replays it. Anything uncertain after the import still fails."""
    return all(o['outcome'] == 'settled' for o in observed['originals']
               if o['conversation'] == alpha
               and not (o['id'] in imported_uncertain and o['outcome'] == 'uncertain'))


CROSS_ROWS = [
    dict(name='Beta on the new core, request after its flip, declared completion (r7)', beta='new', declare='complete'),
    dict(name='Beta on the new core, request before its export, declared completion (r8 A1)',
         beta='new', when='before', declare='complete'),
    dict(name='Beta on the new core answers without a declaration: evidence returned, the request stays open (r8 A3)', beta='new'),
    dict(name='Alpha moves to the new core while Beta works on the old one; Beta answers after the flip (r8 A2)', beta='old', alpha='after'),
    dict(name='Alpha moves while Beta works; Beta answers during Alpha\'s handover (r8 A2)', beta='old', alpha='during'),
    dict(name='The old engine applies the result and loses the receipt; Alpha moves; the retry finds the same return (r9 2)',
         beta='new', declare='complete', fault='old'),
    dict(name='The new core applies the result and loses the receipt; the retry finds the same return (r9 2)',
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
            x.receipt_fails.unlink()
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
                # Resumed, restarted: still nothing to read.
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
            # Received on the new core, read there.
            assert new_ids == [receipt] and event['delivered_by'] == 'new', (new_ids, event)
            wait('Alpha\'s harness read it on the new core', lambda: x.new_received(event_id) == 1, 30)
            x.new.wait('Alpha answered it', lambda o: alpha_answered(o, x.alpha, x.imported_uncertain.get(x.alpha, set())), timeout=30)
        elif g('fault') == 'old':
            # The retry found the return R2 carried under the same event id.
            assert new_ids == [receipt] and receipt.startswith('o-instr-'), (new_ids, event)
            assert event['delivered_by'] == 'new'
        else:
            # Alpha on the old engine throughout, or on the new core that
            # applied it and lost the receipt (fault='new').
            wait('Alpha\'s harness reads it once', lambda: x.old_received(marker) + x.new_received(event_id) == 1, 30)
        local = x.cross_instruction(event_id)
        if g('fault') != 'old' and g('alpha') is None:
            # The executable return on the old engine: one instruction
            # under the event id, the request returned with it when completed.
            assert len(local) == 1, local
            assert x.old_returns(request) == [local[0][0]], (x.old_returns(request), local)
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
        received = lambda: x.old_received(marker) + x.new_received(event_id)
        assert received() == 1, (x.old_received(marker), x.new_received(event_id))
        before = (x.request_row(request), x.old_returns(request), len(x.events(request)))
        x.restart_old()
        assert (x.request_row(request), x.old_returns(request), len(x.events(request))) == before, 'changed after a restart'
        time.sleep(2)
        assert received() == 1, (x.old_received(marker), x.new_received(event_id))
    finally:
        x.close()


def admission_won_then_stop(alpha, kind):
    """Cross-check item 5: the ledger admits Beta's result (progress, an
    unconfirmed final or a completion) for Alpha, Alpha's local effect fails
    before its commit, Alpha stops (its request is withdrawn). The ledger's
    decision stands on either engine: the return is created once with a live receipt, read 0 times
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


JOURNEYS = [('M5 r1: an export only reads; prepare-r2 registers the selected topic before the owner changes', export_reads_and_prepare_r2_registers),
     *[(f'M4 cross-session: {row["name"]}', lambda row=row: cross_request(row)) for row in CROSS_ROWS],
     *[(f'M4 admitted, effect failed, then a stop: {kind} on {alpha} runs once after the release (cross-check 5)',
        lambda alpha=alpha, kind=kind: admission_won_then_stop(alpha, kind))
       for alpha in ('old', 'new') for kind in ('progress', 'final', 'completed')],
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
     ('M4 a real DaimonApp send while the new core owns the entry conversation', real_daimonapp_send),
     ('M4 flip of a real old-engine conversation old -> new, late message and late return at the flip, crash on each side', real_old_engine_flip)]

if __name__ == '__main__':
    run(JOURNEYS)
