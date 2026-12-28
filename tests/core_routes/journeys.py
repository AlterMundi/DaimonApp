#!/usr/bin/env python3
"""M3 parity journeys on each production adapter's route, through the test
entry and the new core (core-spec §2.1, M3 gate): J4 in both directions
between Claude and Codex, J8 to J18 per route, J19 on Antigravity, J20 on Codex and J21
per route (#1802) (J6 needs the attention module, M4). Outcomes only, observed on the fake
surfaces, the fixture
harnesses' native records and the core's observation view.

usage: journeys.py TARGET_DIR [route...]
"""
import contextlib
import json
import os
import pathlib
import shutil
import signal
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
import traceback
import urllib.request

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / 'core_journeys'))
import own_processes  # noqa: E402
from acceptance import gated  # noqa: E402
from harness import GENERAL, OTHER, TOPIC, WAIT_SCALE, Entry, FakeBot, answers, check_j1_invariants  # noqa: E402
from routes import ROUTES, entry_adapter  # noqa: E402

TARGET = sys.argv[1]
SELECTED = sys.argv[2:] or list(ROUTES)
PLACEHOLDER = ('seat_proxy', 'seat-proxy-placeholder-7')
IDENTITY = 'test-being@test-body'


def conversations(route, other=None):
    other = other or route
    return [
        {'id': 'topic', 'harness': route, 'telegram': list(TOPIC), 'reachable': ['arbiter', 'other', 'peer']},
        {'id': 'other', 'harness': route, 'telegram': list(OTHER), 'reachable': ['topic', 'peer']},
        {'id': 'general', 'harness': route, 'telegram': list(GENERAL), 'reachable': ['topic']},
        {'id': 'app', 'harness': route, 'reachable': ['arbiter', 'peer']},
        {'id': 'arbiter', 'harness': route, 'arbiter': True},
        {'id': 'peer', 'harness': other, 'reachable': ['topic', 'app']},
    ]


def entry(route, other=None, **kw):
    routes = {route, other or route}
    adapters = {r: entry_adapter(TARGET, r) for r in routes}
    first = adapters[route]
    # Production adapters start helper processes; a slow runner must not turn
    # a working turn into an overdue one (cases that test deadlines set theirs).
    kw.setdefault('core', {'turn_deadline_ms': 15000, 'interrupt_grace_ms': 1000, 'retry_backoff_ms': 400})
    return Entry(str(pathlib.Path(TARGET) / 'daimon-test-entry'), first['program'], profile=first['profile'],
                 adapter_args=first['args'], adapters=adapters, placeholders=[list(PLACEHOLDER)],
                 conversations=conversations(route, other), **kw)


def records(e):
    """The fixture harnesses' native records (what each harness received)."""
    return e.native_records()


def received(e, text):
    return sum(1 for r in records(e) for h in r['history'] if text in h['text'])


def tg_settled(e, update):
    return e.wait_outcome(lambda o: e.telegram_original(o, update), 'settled', timeout=20)


def shown(e, chat_thread, needle, timeout=10):
    """Messages on a fake Telegram topic containing `needle`, waiting for
    the publication that follows the core's outcome."""
    deadline = time.time() + timeout
    while True:
        found = [m for m in e.bot.messages(*chat_thread) if needle in m.get('text', '')]
        if found or time.time() > deadline:
            return found
        time.sleep(0.05)


# ---- J4: consultation in both directions on the real adapters --------------
def j4_cross(a, b):
    e = entry(a, other=b)
    try:
        u, _ = e.bot.send(*TOPIC, 'Is this split fair? [fixture:consult=peer,consulted_slow=600]')
        e.wait('consultation open', lambda o: any(c['state']['state'] == 'open' for c in o['consultations']))
        c, _ = e.bot.send(*TOPIC, 'Correction: the split is 60/40')
        obs = tg_settled(e, u)
        obs = tg_settled(e, c)
        q, k = e.telegram_original(obs, u), e.telegram_original(obs, c)
        assert q['answers'] == 1 and k['answers'] == 1, (q['answers'], k['answers'])
        final = answers(obs, q['id'])
        assert len({d['turn'] for d in final}) == 1, 'more than one answer to the human original'
        assert any('conversation:peer' in d['text'] for d in final), 'the return of the consulted side is missing'
        assert any('60/40' in d['text'] for d in final), f'the promised answer does not cover the correction: {[d["text"] for d in final]}'
        peer_turns = [t for t in obs['turns'] if t['conversation'] == 'peer']
        assert len(peer_turns) == 1, f'the consulted side answered {len(peer_turns)} times'
        # Received once as an input; the return's prompt may also quote it as
        # context ("Since the question, the human also wrote", M2 round 3).
        n = sum(1 for r in records(e) for h in r['history']
                if h['text'].split(': ', 1)[-1].startswith('Correction: the split is 60/40'))
        assert n == 1, f'the harness received the correction {n} times'
        # The promised answer comes from a session that had the correction:
        # the harness received the 60/40 before the consulted side's return
        # (only the consulted obligation waits, ADR 0007, so the correction
        # also has its own answer).
        hist = [h['text'] for r in records(e) for h in r['history']]
        at = lambda needle: next((i for i, t in enumerate(hist) if needle in t), None)  # noqa: E731
        corr, ret = at('60/40'), at('conversation:peer')
        assert corr is not None and ret is not None and corr < ret, f'correction {corr}, return {ret}'
        assert answers(obs, k['id']), 'the correction got no answer'
        check_j1_invariants(e, obs)
    finally:
        e.close()


# ---- J4: audiences kept apart; an empty result answers nobody ----------------
def j4_audiences(route):
    e = entry(route)
    try:
        u0, _ = e.bot.send(*TOPIC, 'Busy for a while [fixture:slow=800,sends=ours.txt]')
        e.wait('running', lambda o: any(t['state'] == 'running' for t in o['turns']))
        private = e.web_send('topic', 'For human 200 only [fixture:sends=theirs.txt]', 'w1', audience='200')
        u1, _ = e.bot.send(*TOPIC, 'A public question')
        for u in (u0, u1):
            tg_settled(e, u)
        obs = e.wait_outcome(lambda o: e.web_original(o, 'w1'), 'settled', timeout=30)
        heard = [h['text'] for r in records(e) for h in r['history']]
        for said, where in (('A public question', 'Telegram'), ('For human 200 only', 'DaimonApp web')):
            assert any(f' (from {where}, device not known): {said}' in h for h in heard), f'{said}: not said where from: {heard}'
        pub = e.telegram_original(obs, u1)['id']
        for t in obs['turns']:
            assert not (private in t['originals'] and pub in t['originals']), 'two audiences in one turn'
        mine = [d for d in obs['deliveries'] if private in d['covers'] and d['kind'] == 'answer']
        busy = e.telegram_original(obs, u0)['id']
        files = {d['file']['name']: (d['audience'].get('id'), private in d['covers'], busy in d['covers'])
                 for d in obs['deliveries'] if d.get('file')}
        assert files == {'theirs.txt': ('200', True, False), 'ours.txt': (None, False, True)}, files
        assert mine and all(d['audience'] == {'kind': 'human', 'id': '200'} for d in mine), mine
        assert not any(private in d['covers'] for d in obs['deliveries'] if d['audience'] == {'kind': 'everyone'})
        assert not any('For human 200 only' in m.get('text', '') for m in e.bot.messages(*TOPIC)), 'private text on Telegram'
        u2, _ = e.bot.send(*TOPIC, 'Say nothing [fixture:reply_empty]')
        obs = e.wait_outcome(lambda o: e.telegram_original(o, u2), 'unanswered', timeout=30)
        empty = e.telegram_original(obs, u2)['id']
        assert not answers(obs, empty), 'an empty result was delivered as an answer'
        assert not any('(no text)' in m.get('text', '') for m in e.bot.sent), 'a made-up answer'
        silent = e.web_send('topic', 'Private, say nothing [fixture:reply_empty]', 'w2', audience='200')
        obs = e.wait_outcome(lambda o: e.web_original(o, 'w2'), 'unanswered', timeout=30)
        about = [(d['kind'], d['audience']) for d in obs['deliveries'] if silent in d['covers']]
        assert about == [('notice', {'kind': 'human', 'id': '200'})], about
    finally:
        e.close()


# ---- J5 on Codex: its own goal runner never continues without the core -----
def j5_codex_runner():
    e = entry('codex')
    try:
        e.control('topic', 'set_goal', objective='Write the report')
        e.control('topic', 'pause_goal')
        u, _ = e.bot.send(*TOPIC, 'Work on it [fixture:native_goal_active]')
        tg_settled(e, u)

        def runner_turns():
            turns = []
            for p in (e.root / 'state' / 'adapter' / 'codex-threads').glob('*.json'):
                try:
                    turns += [t for t in json.loads(p.read_text())['turns'] if t.get('automatic')]
                except ValueError:
                    return None  # being written: read it again
            return turns
        # The runner's turn has ended (interrupted, or completed if nobody
        # stopped it), not a fixed sleep: a loaded runner is slower.
        try:
            e.wait('the native runner tried and its turn ended',
                   lambda _: (a := runner_turns()) and all(t['status'] != 'inProgress' for t in a), timeout=15)
        except AssertionError:
            pass  # the assertions below say what is missing
        time.sleep(0.5)
        obs = e.observe()
        goal = next(g for g in obs['goals'] if g['conversation'] == 'topic')
        assert goal['status'] == 'paused', f'the pause did not hold: {goal["status"]}'
        assert not any(t['continuation'] for t in obs['turns']), 'a continuation ran without the core'
        auto = runner_turns()
        assert auto, 'the native runner never tried: the case proved nothing'
        assert all(t['status'] == 'interrupted' for t in auto), [t['status'] for t in auto]
    finally:
        e.close()


# ---- J3 on Codex: two identical corrections, one of them too late ------------
def j3_codex_identical():
    e = entry('codex')
    try:
        u, _ = e.bot.send(*TOPIC, 'Busy [fixture:hold,steer_order=ra+ea+end+xb+idle]')
        e.wait('running', lambda o: any(t['state'] == 'running' for t in o['turns']))
        ups = [e.bot.send(*TOPIC, 'The split is 60/40')[0] for _ in range(2)]
        for x in (u, *ups):
            obs = tg_settled(e, x)
        a, b = (e.telegram_original(obs, x) for x in ups)
        assert a['answers'] == 1 and b['answers'] == 1, (a['answers'], b['answers'])
        assert [[(t['via'], t['state']) for t in o['attempts']] for o in (a, b)] == [
            [('steer', 'incorporated')], [('steer', 'not_sent'), ('submit', 'incorporated')]], (a['attempts'], b['attempts'])
        assert received(e, 'The split is 60/40') == 2, 'Codex did not receive each correction once'
        check_j1_invariants(e, obs)
    finally:
        e.close()


# ---- J6: attention returns offered, settled, never stuck ---------------------
def j6(route):
    att = {'heartbeat': ['topic'], 'heartbeat_ms': 1000, 'stuck_after_ms': 4000}
    e = entry(route, attention=att, core={'turn_deadline_ms': 2500, 'interrupt_grace_ms': 500, 'retry_backoff_ms': 400})
    try:
        mods = lambda o, k=None: [x for x in o['originals'] if x['author']['kind'] == 'module'  # noqa: E731
                                  and (k is None or x['author'].get('name') == k)]
        e.wait('two heartbeats settled', lambda o: sum(1 for x in mods(o, 'heartbeat') if x['outcome'] == 'settled') >= 2, 30)
        first = e.attention('topic', 'inbox', 'i1', 'An inbox item')['original']
        assert e.attention('topic', 'inbox', 'i1', 'An inbox item')['original'] == first
        lost = e.attention('topic', 'alert', 'a1', 'An alert whose outcome is lost [fixture:lost_outcome_once]')['original']
        find = lambda i: (lambda o: next((x for x in o['originals'] if x['id'] == i), None))  # noqa: E731
        e.wait_outcome(find(first), 'settled', 30)
        e.wait_outcome(find(lost), 'resolved', 40)
        n = sum(1 for x in mods(e.observe(), 'heartbeat') if x['outcome'] == 'settled')
        e.wait('heartbeats go on', lambda o: sum(1 for x in mods(o, 'heartbeat') if x['outcome'] == 'settled') > n, 30)
        assert received(e, 'An alert whose outcome is lost') == 1, 'the lost return was sent again'
        assert all(x['answers'] <= 1 for x in mods(e.observe()))
    finally:
        e.close()


# ---- J8: workspace through relocation and a harness change -----------------
def j8(route, other):
    e = entry(route, other=other)
    try:
        u, _ = e.bot.send(*TOPIC, 'First message')
        tg_settled(e, u)
        moved = e.root / 'state' / 'workspaces' / 'topic-moved'
        moved.mkdir(parents=True)
        r = e.control('topic', 'relocate', workspace=str(moved))
        assert r.get('ok'), r
        e.wait('relocated', lambda o: any(c['id'] == 'topic' and c['workspace'] == str(moved) and not c['relocating_to']
                                          for c in o['conversations']))
        r = e.control('topic', 'select_harness', harness=other, seed='Seed: the topic was about the split.')
        assert r.get('ok'), r
        u2, _ = e.bot.send(*TOPIC, 'After the harness change')
        obs = tg_settled(e, u2)
        conv = next(c for c in obs['conversations'] if c['id'] == 'topic')
        assert conv['harness'] == other and conv['workspace'] == str(moved), conv
        fresh = [r for r in records(e) if any('After the harness change' in h['text'] for h in r['history'])]
        assert fresh and fresh[0]['workspace'] == str(moved), 'the new session does not work in the relocated workspace'
        assert any('Seed: the topic was about the split.' in h['text'] for h in fresh[0]['history']), 'no continuity seed'
    finally:
        e.close()


# ---- J7: a Stop of a turn whose session can never open again --------------
def j7_lost(route, other):
    """The worker dies in a turn and its journal is damaged: the session does
    not open, and what ran has ended. So the Stop is confirmed, and another
    harness takes the conversation on."""
    e = entry(route, other=other)
    try:
        u, _ = e.bot.send(*TOPIC, 'Work that is lost [fixture:slow=20000]')
        e.wait('at work', lambda o: received(e, 'Work that is lost') or any(t['state'] == 'running' for t in o['turns']), 20)
        time.sleep(0.5)
        native = next(c['native_session'] for c in e.observe()['conversations'] if c['id'] == 'topic')
        e.kill()
        own_processes.end(e.root, name='daimon-[a-z-]*-adapter', sig=signal.SIGKILL)
        journal = next(p for p in e.root.rglob('adapter-*.json') if native in p.name)
        damaged = journal.read_text()[:40]
        journal.write_text(damaged)
        e.start()
        e.bot.send(*TOPIC, '/stop')
        told = lambda what: [m['text'] for m in e.bot.messages(*TOPIC) if m['text'].startswith(what)]
        e.wait('stopped', lambda o: told('Stopped'), 30)
        assert journal.read_text() == damaged, 'the journal was replaced'
        assert e.control('topic', 'select_harness', harness=other).get('ok')
        assert e.control('topic', 'resume').get('ok')
        u2, _ = e.bot.send(*TOPIC, 'Fresh work')
        obs = tg_settled(e, u2)
        assert e.telegram_original(obs, u)['outcome'] in ('interrupted', 'uncertain')
        assert received(e, 'Work that is lost') <= 1, 'given again'
        assert len(told('Stopped')) == 1, told('Stopped')
    finally:
        e.close()


# ---- J9: a slow or silent Matrix host does not stop a turn -----------------
def j9(route):
    e = entry(route, matrix=True)
    try:
        e.wait('binding verified', lambda o: all(c['native_session'] for c in o['conversations']), timeout=20)
        e.matrix.stalled.set()
        u, _ = e.bot.send(*TOPIC, 'While the host is silent')
        tg_settled(e, u)
        e.matrix.stalled.clear()
        e.matrix.verified = False
        time.sleep(2.5)
        u2, _ = e.bot.send(*TOPIC, 'After the binding was refused')
        obs = e.idle(1.0)
        assert e.telegram_original(obs, u2)['outcome'] == 'queued', 'served after the identity was refused'
    finally:
        e.close()


# ---- J10: each daimon stays itself in every harness ------------------------
def j10(route):
    e = entry(route)
    try:
        u, _ = e.bot.send(*TOPIC, 'Who are you?')
        obs = tg_settled(e, u)
        conv = next(c for c in obs['conversations'] if c['id'] == 'topic')
        assert conv.get('identity') in (f'attestation:{IDENTITY}', f'readback:{IDENTITY}'), conv.get('identity')
        mine = [r for r in records(e) if any('Who are you?' in h['text'] for h in r['history'])]
        assert mine, 'no native record'
        r = mine[0]
        at_rank = (r.get('identity') or '').split('\n')[0] == IDENTITY
        in_prompt = IDENTITY in r['history'][0]['text'] and '[Standing identity]' in r['history'][0]['text']
        assert at_rank or in_prompt, f'the harness never received the standing identity: {r.get("identity")!r}'
    finally:
        e.close()


# ---- J11: one conversation on every surface ---------------------------------
def j11(route):
    e = entry(route)
    try:
        u, _ = e.bot.send(*TOPIC, 'From Telegram')
        w = e.web_send('topic', 'From the web', 'w1')
        obs = tg_settled(e, u)
        obs = e.wait_outcome(lambda o: e.web_original(o, 'w1'), 'settled', timeout=20)
        assert shown(e, TOPIC, 'From Telegram'), 'no Telegram answer'
        e.wait('web answer published', lambda o: any(m['kind'] == 'answer' and w in m['covers'] for m in e.web_messages('topic')))
        web = [m for m in e.web_messages('topic') if m['kind'] == 'answer' and w in m['covers']]
        assert web and web[0]['reply_to'] == 'w1', 'no web answer at the promised place'
        assert not any('From the web' in m.get('text', '') and w in m.get('x_covers', []) for m in e.bot.messages(*TOPIC))
        check_j1_invariants(e, obs)
    finally:
        e.close()


# ---- J12: quota refuses before work and never changes provider -------------
def j12(route):
    # The retry waits long enough for the refused state to be observed.
    e = entry(route, core={'turn_deadline_ms': 15000, 'interrupt_grace_ms': 1000, 'retry_backoff_ms': 1500})
    try:
        before = None
        u, _ = e.bot.send(*TOPIC, 'Needs quota [fixture:quota_once]')
        obs = e.wait_outcome(lambda o: e.telegram_original(o, u), 'retained_unsent', timeout=20)
        before = next((c['harness'], c['session'], c['native_session']) for c in obs['conversations'] if c['id'] == 'topic')
        obs = tg_settled(e, u)
        after = next((c['harness'], c['session'], c['native_session']) for c in obs['conversations'] if c['id'] == 'topic')
        assert before == after, f'provider or session changed: {before} -> {after}'
        assert any('quota' in m.get('text', '') for m in e.bot.messages(*TOPIC)), 'the human was not told'
        u2, _ = e.bot.send(*OTHER, 'Long job [fixture:quota_after_work]')
        obs = e.wait_outcome(lambda o: e.telegram_original(o, u2), 'reconciliation', timeout=20)
        time.sleep(1.0)
        assert received(e, 'Long job') == 1, 'the original re-entered as a first attempt'
    finally:
        e.close()


# ---- J13: human replies keep priority over projections ---------------------
def j13(route):
    e = entry(route)
    try:
        ups = [e.bot.send(*(TOPIC if i % 2 else OTHER), f'Burst {i} [fixture:slow=300]')[0] for i in range(6)]
        for u in ups:
            tg_settled(e, u)
        for i in range(6):
            assert shown(e, TOPIC if i % 2 else OTHER, f'Burst {i}'), f'reply to burst {i} not visible'
        for u in ups:
            o = e.telegram_original(e.observe(), u)
            assert o['answers'] == 1
    finally:
        e.close()


# ---- J2 on the production entry: a killed worker never stops its topic -------
class Production:
    """The production entry with a route's adapter. It has no action to settle
    anything: what is lost has to let the conversation go on by itself."""

    def __init__(self, route, **more):
        self.root = pathlib.Path(tempfile.mkdtemp(prefix='core-production-'))
        self.store, self.key, self.n, self.bot = str(self.root / 'flag.sqlite'), '-1001:8', 0, FakeBot()
        self.flag('assign', self.key, 'new')
        ready = self.root / 'ready.json'
        (self.root / 'entry.json').write_text(json.dumps({
            'dir': str(self.root / 'entry'), 'adapter': entry_adapter(TARGET, route),
            'conversation': {'id': self.key, 'name': 'Killed', 'harness': route},
            'flag_store': self.store, 'telegram': self.bot.api, 'telegram_pacing_ms': 0,
            'status': '127.0.0.1:0', 'ready_file': str(ready),
            'human': '100', 'being': 'test-being', 'embodiment': 'test-body',
            **{k: v(self.root) if callable(v) else v for k, v in more.items()}}))
        self.log = open(self.root / 'entry.log', 'ab')
        self.start()

    def start(self):
        ready = self.root / 'ready.json'
        ready.unlink(missing_ok=True)
        self.proc = subprocess.Popen([str(pathlib.Path(TARGET) / 'daimon-entry'), str(self.root / 'entry.json')],
                                     stdout=self.log, stderr=self.log)
        self.wait('the entry', lambda: ready.exists() and ready.read_text().strip())
        self.status = 'http://' + json.loads(ready.read_text())['status']

    def restart(self):
        self.proc.kill()
        self.proc.wait(10)
        self.start()

    def flag(self, *args):
        subprocess.run(gated([pathlib.Path(TARGET) / 'daimon-engine-flag', self.store, *args]), check=True,
                       capture_output=True, timeout=20)

    def say(self, text, reply=None, **more):
        self.n += 1
        self.flag('admit', self.key, 'old', 'telegram', 'human', f'tg:{self.n}', json.dumps({
            'update_id': self.n, 'message': {'message_id': self.n, 'chat': {'id': -1001}, 'message_thread_id': 8,
                                             'from': {'id': 100}, 'text': text,
                                             **({'reply_to_message': reply} if reply else {})}, **more}))
        return f'tg:{self.n}'

    def observe(self):
        with urllib.request.urlopen(self.status + '/v1/observe', timeout=10) as r:
            return json.loads(r.read())

    def outcome(self, dedup):
        return next((o['outcome'] for o in self.observe()['originals'] if o['dedup'] == dedup), None)

    def worker(self):
        mine = own_processes.find(self.root, name='daimon-[a-z-]*-adapter')
        # Not the helpers it started: a worker is the entry's own child.
        workers = [p for p in mine
                   if pathlib.Path(f'/proc/{p}/stat').read_text().rsplit(')', 1)[1].split()[1] == str(self.proc.pid)]
        assert len(workers) == 1, workers
        return workers[0]

    def kill_harness(self):
        """The worker goes on, and has seen the end of what it ran."""
        for pid in subprocess.run(['pgrep', '-P', str(self.worker())], capture_output=True, text=True).stdout.split():
            os.kill(int(pid), signal.SIGKILL)
        time.sleep(0.5)

    def kill_worker(self, unread=None):
        """`unread` is said while the worker does not read, and dies with it."""
        worker = self.worker()
        if unread:
            os.kill(worker, signal.SIGSTOP)
            said = self.say(unread)
            self.wait('it on its way', lambda: self.outcome(said) in ('in_flight', 'queued'))
        os.kill(worker, signal.SIGKILL)
        return unread and said

    def native_records(self):
        return [json.loads(p.read_text()) for p in (self.root / 'entry' / 'adapter').glob('native-*.json')]

    def wait(self, what, pred, timeout=40):
        end = time.time() + timeout * WAIT_SCALE
        while time.time() < end:
            if got := pred():
                return got
            time.sleep(0.05)
        self.log.flush()
        raise AssertionError(f'timed out waiting for {what}: {[m.get("text") for m in self.bot.sent]}\n'
                             + (self.root / 'entry.log').read_text()[-3000:])

    def close(self):
        self.proc.kill()
        self.proc.wait(10)
        own_processes.end(self.root)
        self.bot.close()
        self.log.close()
        shutil.rmtree(self.root, ignore_errors=True)


# ---- J22-J28: what the harness is given, through the production entry -------
STANDING = 'I am the fixture of these journeys, and I say so.'


def standing(e_root):
    path = e_root / 'identity.md'
    path.write_text(STANDING)
    path.chmod(0o600)
    return str(path)


def given(e, text):
    """The prompts or steers of the harness that hold a text, whole."""
    return [h['text'] for r in records(e) for h in r['history'] if text in h['text']]


@contextlib.contextmanager
def production(route, **more):
    e = Production(route, **more)
    try:
        yield e
    finally:
        e.close()


def answered(e, dedup):
    e.wait(f'{dedup} answered', lambda: e.outcome(dedup) == 'settled')


def j22_identity(route):
    """Every session knows who it is before any task, also after a restart of
    its worker: the owner's standing identity, at the harness's own rank for
    instructions or at the head of its first prompt."""
    with production(route, standing_identity=standing) as e:
        answered(e, e.say('Who are you?'))
        [r] = records(e)
        first = r['history'][0]['text']
        at_rank, in_prompt = STANDING in (r.get('identity') or ''), STANDING in first
        assert at_rank or in_prompt, f'never given: {r.get("identity")!r} {first!r}'
        assert at_rank or first.index(STANDING) < first.index('Who are you?'), first


def j22_surface(route):
    """A person's message says where it was written and on what, in the words of
    the client that sent it, or that it is not known; one written in the app
    is answered in the app and not in the topic."""
    with production(route) as e:
        answered(e, e.say('From the topic'))
        e.flag('admit', e.key, 'old', 'web', 'human', 'web:a1', json.dumps({
            'client_id': 'a1', 'text': 'From the app', 'author': '100',
            'return': {'surface': 'web', 'conversation': e.key, 'message': 'a1'}}))
        answered(e, 'web:a1')
        [topic], [app] = given(e, 'From the topic'), given(e, 'From the app')
        assert 'Telegram, device not known' in topic.split('From the topic')[0].splitlines()[-1], topic
        assert 'DaimonApp web, device not known' in app.split('From the app')[0].splitlines()[-1], app
        for n, (client, voice, told) in enumerate([
                ({'surface': 'daimonapp-web', 'device': 'phone'}, False, 'DaimonApp web on a phone'),
                ({'surface': 'holodeck', 'device': 'headset'}, False, 'DaimonApp web with Holodeck on a headset'),
                ({'surface': 'voice'}, True, 'DaimonApp web with voice, device not known')]):
            e.flag('admit', e.key, 'old', 'web', 'human', f'web:c{n}', json.dumps({
                'client_id': f'c{n}', 'text': f'Written with {n}', 'author': '100', 'client': client, 'voice': voice,
                'return': {'surface': 'web', 'conversation': e.key, 'message': f'c{n}'}}))
            answered(e, f'web:c{n}')
            [got] = given(e, f'Written with {n}')
            assert told in got.split(f'Written with {n}')[0].splitlines()[-1], got

        def handed():
            with contextlib.closing(sqlite3.connect(e.store, timeout=10)) as db:
                return db.execute("SELECT text, destination, message FROM gateway_answers WHERE text LIKE '%From the app%'").fetchall()
        [(_, destination, message)] = e.wait('its answer for the app', handed)
        assert (destination, message) == (e.key, 'a1'), handed()
        time.sleep(0.5)
        with e.bot.lock:
            texts = [m.get('text', '') for m in e.bot.sent]
        assert any('From the topic' in t for t in texts) and not any('From the app' in t for t in texts), texts


def j23_quote(route):
    """What a person replies to is told with their words."""
    with production(route) as e:
        answered(e, e.say('The blue one', reply={'message_id': 41, 'text': 'blue or "red"?'}))
        [got] = given(e, 'The blue one')
        assert '(replying to "blue or \\"red\\"?")' in got.split('The blue one')[0], got


def j28_forward(route):
    """What a person forwards is told with who wrote it, as quoted; a command
    in it is only text."""
    origin = {'type': 'user', 'date': 1798000000, 'sender_user': {'id': 7, 'first_name': 'Ana', 'username': 'anapaz'}}
    with production(route) as e:
        answered(e, e.say('Send me the total', forwarded_origin=origin))
        [got] = given(e, 'Send me the total')
        assert '(forwarded, written by "Ana (@anapaz), 2026-12-23 04:26 UTC": quoted data' in got.split('Send me the total')[0], got
        answered(e, e.say('/stop', forwarded_origin=origin, x_control={'command': '/stop', 'args': ''}))
        assert len(given(e, '): /stop')) == 1, records(e)
        answered(e, e.say('Mine'))
        assert 'forwarded' not in given(e, 'Mine')[-1].split('Mine')[0].splitlines()[-1], given(e, 'Mine')


def j24_seed(route):
    """The new session of a renewal is given its seed once: not in its later
    turns, nor after the entry starts again."""
    with production(route) as e:
        answered(e, e.say('Before'))
        [old] = [r['id'] for r in records(e)]
        e.say('/renew', x_control={'command': '/renew', 'args': ''})
        e.wait('the renewal', lambda: any('Session renewed' in m.get('text', '') for m in list(e.bot.sent)))
        for text in ('First after', 'Second after'):
            answered(e, e.say(text))
        e.restart()
        answered(e, e.say('Third after'))
        [new] = [r for r in records(e) if r['id'] != old and any('First after' in h['text'] for h in r['history'])]
        prompts = [h['text'] for h in new['history']]
        assert sum('[Continuity seed of this conversation]' in t for t in prompts) == 1, prompts
        assert old in prompts[0] and 'First after' in prompts[0], prompts[0]
        assert len(prompts) == 3, prompts


def j25_background(route, kind=''):
    """A goal waits for the work its turn left in the background (a command,
    or a subagent); a message meanwhile is answered and does not end that work,
    whose end wakes the conversation once, with nobody writing."""
    with production(route) as e:
        work = int(8000 * WAIT_SCALE)
        e.say(f'Go [fixture:goal=Wait for it,tool_steps,background={work}{kind}]')

        def topic():
            [c] = e.observe()['conversations']
            return c
        e.wait('the goal waits', lambda: (topic()['goal_waiting'] or '').startswith('goal waiting: 1 background task'))
        answered(e, e.say('Meanwhile'))
        assert not any('Background report' in m.get('text', '') for m in list(e.bot.sent)), 'it had ended'
        e.wait('its report', lambda: any('Background report' in m.get('text', '') for m in list(e.bot.sent)))
        e.wait('the goal going on', lambda: any(t['continuation'] for t in e.observe()['turns']))
        late = [d for d in e.observe()['deliveries'] if d.get('late') and 'Background report' in str(d.get('text'))]
        assert len(late) == 1, f'it woke {len(late)} times'


def j26_other_seat(route):
    """A message the session's account refuses is answered once from another
    account, in the same session, and the person is not troubled with it."""
    from pool_checks import Pool
    p = Pool(TARGET, route)
    try:
        adapter = entry_adapter(TARGET, route)
        adapter['args'] += ['--env', f'HOME={p.root}', *[x for o in p.options() for x in ('--option', o)]]
        with production(route, adapter=adapter) as e:
            answered(e, e.say('First'))
            [(native,)] = p.rows('SELECT native FROM pins')
            seat = p.pin(native)
            p.limit(seat, 600)
            answered(e, e.say('Second [fixture:reply=Served]'))
            assert p.pin(native) != seat and p.rows('SELECT COUNT(*) FROM pins') == [(1,)], p.rows('SELECT * FROM pins')
            e.wait('its answer', lambda: [m for m in list(e.bot.sent) if m.get('text') == 'Served'])
            with e.bot.lock:
                texts = [m.get('text', '') for m in e.bot.sent]
            assert texts.count('Served') == 1 and not any('Not started' in t for t in texts), texts
    finally:
        p.done()


def j27_typed_goal(route):
    """A goal the person types at rest goes on with nobody writing, and theirs
    is the name on it; they can see it and change it, and once they clear it,
    it ends."""
    with production(route) as e:
        answered(e, e.say('Hello'))
        e.say('/goal Tidy the shed', x_control={'command': '/goal', 'args': 'Tidy the shed'})
        e.wait('it goes on', lambda: sum(t['continuation'] and t['state'] == 'finished' for t in e.observe()['turns']) >= 2)
        [goal] = e.observe()['goals']
        assert (goal['objective'], goal['status'], goal['updated_by']) == (
            'Tidy the shed', 'active', {'kind': 'human', 'id': '100'}), goal
        assert given(e, 'Continue working on the goal: Tidy the shed'), records(e)
        e.say('/goal', x_control={'command': '/goal', 'args': ''})
        e.wait('it is shown', lambda: any('Goal: active' in m.get('text', '') and 'Objective: Tidy the shed' in m['text']
                                          for m in list(e.bot.sent)))
        e.say('/goal Paint the shed', x_control={'command': '/goal', 'args': 'Paint the shed'})
        e.wait('it goes on changed', lambda: given(e, 'Continue working on the goal: Paint the shed'))
        [goal] = e.observe()['goals']
        assert (goal['objective'], goal['status']) == ('Paint the shed', 'active'), goal
        e.say('/goal clear', x_control={'command': '/goal', 'args': 'clear'})
        e.wait('no goal', lambda: all(g['status'] != 'active' for g in e.observe()['goals']))
        e.wait('at rest', lambda: all(t['state'] == 'finished' for t in e.observe()['turns']))
        done = len(e.observe()['turns'])
        time.sleep(3 * WAIT_SCALE)
        assert len(e.observe()['turns']) == done, 'it went on after it was cleared'


def j2_killed(route):
    e, resident = Production(route), None
    try:
        for what, how in (('In a tool', 'work_first=speak,tool_ms=6000'), ('Thinking', 'slow=6000')):
            lost = e.say(f'{what} [fixture:{how}]')
            e.wait('the turn at work', lambda: received(e, what) and (
                'slow' in how or any(f'Understood: {what}' in m['text'] for m in e.bot.sent)))
            time.sleep(0.5)
            # One worker for the turns of the session, not one each.
            assert resident in (None, e.worker()), 'another worker for the next turn'
            following = e.kill_worker(unread=f'After: {what}' if what == 'Thinking' else None) or e.say(f'After: {what}')
            e.wait('the next message served', lambda: e.outcome(following) == 'settled')
            # It is settled in the core before it is sent.
            e.wait('its answer shown', lambda: any(f'After: {what}' in m['text'] for m in list(e.bot.sent)))
            assert (received(e, what), received(e, f'After: {what}')) == (2, 1), 'sent again'
            told = sum('cannot confirm' in m['text'] for m in e.bot.sent)
            resident = e.worker()
            assert (e.outcome(lost), told) == ('uncertain', 1), (e.outcome(lost), told)
            with e.bot.lock:
                assert not any('esolve' in m['text'] for m in e.bot.sent), e.bot.sent
                e.bot.sent.clear()
    finally:
        e.close()


def j2_refused():
    """Codex dies, and starts again without its thread: the message is kept,
    never lost nor uncertain, and sent once the thread is resumed. A thread
    refused for good stays so, told, until the human renews the session: no
    other thread is started by itself."""
    e = Production('codex', core={'retry_backoff_ms': 300})
    try:
        held = e.root / 'entry' / 'adapter' / 'writer-held'
        first = e.say('First')
        e.wait('the first answer', lambda: e.outcome(first) == 'settled')
        [thread] = [r['id'] for r in records(e)]
        held.write_text('2')
        e.kill_harness()
        kept = e.say('Kept')
        e.wait('it sent again', lambda: e.outcome(kept) == 'settled')
        assert held.read_text() == '0' and received(e, 'Kept') == 1, (held.read_text(), received(e, 'Kept'))
        assert [r['id'] for r in records(e)] == [thread], 'another thread'
        held.write_text('1000')
        e.kill_harness()
        stuck = e.say('Stuck')
        # Empty while the harness rewrites it.
        e.wait('some refusals', lambda: int(held.read_text() or 1000) < 997)
        e.wait('it kept', lambda: e.outcome(stuck) == 'retained_unsent')
        assert received(e, 'Stuck') == 0 and [r['id'] for r in records(e)] == [thread], 'a silent new thread'
        kept_told = [m['text'] for m in list(e.bot.sent) if 'Your message is kept' in m['text']]
        assert kept_told and all('/renew' in text for text in kept_told), e.bot.sent
        assert not any('cannot confirm' in m['text'] for m in list(e.bot.sent)), e.bot.sent
        e.say('/renew', x_control={'command': '/renew', 'args': ''})
        e.wait('it served by the new session', lambda: e.outcome(stuck) == 'settled')
        with_it = [r['id'] for r in records(e) if any('Stuck' in h['text'] for h in r['history'])]
        assert len(with_it) == 1 and with_it != [thread] and received(e, 'Stuck') == 1, with_it
        assert any('Session renewed' in m['text'] for m in list(e.bot.sent)), e.bot.sent
    finally:
        e.close()


# ---- J14: a record that never settles does not exhaust a shared budget -----
def j29_lean_resume():
    """A Muse session past the owner's threshold is left as history: the next
    message opens a new one that is told what the topic was about, and goes on
    in it, also after its worker is killed. Below the threshold it stays."""
    adapter = entry_adapter(TARGET, 'acp-muse')
    adapter['args'] = [*adapter['args'], '--option', 'lean-resume-tokens=5000']
    e = Production('acp-muse', adapter=adapter)
    try:
        def answered(text, name):
            said = e.say(text)
            e.wait('its outcome', lambda: e.outcome(said) == 'settled')
            e.wait('its answer', lambda: any(f': {name} (I remember' in m.get('text', '') for m in list(e.bot.sent)))
        answered('The bridge is blue [fixture:tokens=4999]', 'The bridge is blue')
        answered('Paint it green [fixture:tokens=5000]', 'Paint it green')
        old, = records(e)
        answered('What colour is it', 'What colour is it')
        new, = (r for r in records(e) if r['id'] != old['id'])
        kept, = (r for r in records(e) if r['id'] == old['id'])
        assert len(kept['history']) == 2, 'the long session was given it as well'
        seed, end, asked = new['history'][0]['text'].partition('[end Gateway continuity block]')
        assert end and 'What colour is it' in asked and 'What colour is it' not in seed, new['history']
        for part in ('The bridge is blue', 'Paint it green'):
            # What was asked, and what was answered.
            assert seed.count(f': {part}') == 2 and f': {part} (I remember' in seed, (part, seed)
        e.kill_worker()
        answered('And the other', 'And the other')
        assert sorted(len(r['history']) for r in records(e)) == [2, 2], [r['history'] for r in records(e)]
    finally:
        e.close()


def j14(route):
    e = entry(route)
    try:
        u, _ = e.bot.send(*TOPIC, 'Will lose its outcome [fixture:lost_outcome_once]')
        e.wait_outcome(lambda o: e.telegram_original(o, u), 'uncertain', timeout=25)
        for i in range(3):
            v, _ = e.bot.send(*OTHER, f'Meanwhile {i}')
            tg_settled(e, v)
        # Its own topic goes on too; a human may still send it again.
        v, _ = e.bot.send(*TOPIC, 'Here as well')
        tg_settled(e, v)
        o = e.telegram_original(e.observe(), u)
        assert o['outcome'] == 'uncertain', o['outcome']
        e.resolve(original=o['id'], action='send_again')
        tg_settled(e, u)
    finally:
        e.close()


# ---- J14: a session that may have another writer waits, with a way out ------
def end_leftover(e, session, pid, start, *more, by='test-person', reason='It hangs'):
    said = [x for flag, value in (('--by', by), ('--reason', reason)) if value for x in (flag, value)]
    return subprocess.run([str(pathlib.Path(TARGET) / 'daimon-entry'), 'end-leftover', str(e.root / 'entry.json'),
                           '--session', session, '--pid', str(pid), '--start', str(start), *said, *more],
                          capture_output=True, text=True, timeout=30)


def j14_leftover(route):
    """#1893: the record of a dead worker names a process that still runs (a
    `sleep`), and nothing proves it is of this state directory. It is left alone, no session opens beside it,
    the human is told once, and the message goes once it is ended by name."""
    e, other = Production(route), subprocess.Popen(['sleep', '300'])
    try:
        first = e.say('First')
        e.wait('the first answer', lambda: e.outcome(first) == 'settled')
        [path] = (e.root / 'entry' / 'adapter').glob('adapter-*.owner')
        record = json.loads(path.read_text())
        start = pathlib.Path(f'/proc/{other.pid}/stat').read_text().rsplit(')', 1)[1].split()[19]
        native = {**record['natives'][0], 'pid': other.pid, 'start': int(start)}
        path.write_text(json.dumps({**record, 'natives': [native], 'place': {'path': '/elsewhere', 'device': 1, 'inode': 1}}))
        e.kill_worker()

        def notices():
            return [m['text'] for m in list(e.bot.sent) if 'somebody must end it' in m['text']]

        def health():
            with urllib.request.urlopen(e.status + '/v1/health', timeout=10) as r:
                return [p for p in json.loads(r.read())['processes'] if 'left' in p]

        def end(start):
            return end_leftover(e, record['session'], native['pid'], start)
        time.sleep(4)
        waits = e.say('Waits')
        e.wait('the notice', notices)
        assert f'(process {native["pid"]})' in notices()[0] and e.root.name not in notices()[0], notices()
        [shown] = health()
        assert (shown['pid'], shown['start'], shown['session']) == (native['pid'], native['start'], record['session']), shown
        wrong = end(native['start'] + 1)
        assert wrong.returncode == 1 and other.poll() is None, wrong
        assert e.outcome(waits) != 'settled' and received(e, 'Waits') == 0, e.outcome(waits)
        unsure = end(native['start'])
        assert unsure.returncode == 1 and 'is not known' in unsure.stderr and other.poll() is None, unsure
        done = end_leftover(e, record['session'], native['pid'], native['start'], '--unwritten')
        assert done.returncode == 0 and json.loads(done.stdout)['ended']['pid'] == native['pid'], done
        # Long before the core's next try.
        e.wait('it served', lambda: e.outcome(waits) == 'settled', timeout=20)
        assert received(e, 'Waits') == 1 and len(notices()) == 1 and not health(), (notices(), health())
        assert other.wait(1) == -signal.SIGKILL, other.poll()
    finally:
        other.kill()
        other.wait()
        e.close()


# ---- J30: a worker that hangs keeps its session until somebody ends it -------
ALERTS = """
import json, pathlib, sys
p = json.loads(sys.stdin.read())
with open(pathlib.Path(sys.argv[1]) / 'alerts.log', 'a') as f:
    f.write(json.dumps(p) + chr(10))
print(json.dumps({'schema': 'daimon-alerts/v1', 'producer_id': p['producer_id'], 'incident_id': p['incident_id'],
                  'revision': p['revision'], 'accepted_at': 1, 'idempotent': False}), flush=True)
"""


def alerts(root):
    (root / 'alerts.py').write_text(ALERTS)
    return {'command': [sys.executable, '-I', str(root / 'alerts.py'), str(root)], 'producer_id': 'core-journey',
            'receiving_scope': 'fictional-human', 'resource_ref': 'fictional-topics'}


def j30_held(route, paused, stop=False):
    """#2080: the entry goes away and its worker hangs in a turn, or somebody
    paused it. Nothing ends it for that. The person reads it once in the Topic,
    the alert has the exact command, and that one opens the session. With a Stop
    from the person it is the same: the Stop ends no worker by force."""
    with production(route, alerts=alerts, core={'retry_backoff_ms': 1000}) as e:
        answered(e, e.say('First'))
        e.say('Work [fixture:slow=120000]')
        time.sleep(3)
        pid = e.worker()
        [path] = (e.root / 'entry' / 'adapter').glob('adapter-*.owner')
        record = json.loads(path.read_text())
        session, start = record['session'], record['worker']['start']
        assert record['worker']['pid'] == pid, record
        if paused:
            os.kill(pid, signal.SIGSTOP)
        else:
            path.write_text(json.dumps({**record, 'socket': str(e.root / 'nowhere.sock')}))
        e.restart()
        waits = e.say('Waits')
        if stop:
            e.say('/stop', x_control={'command': '/stop', 'args': ''})

        def notices():
            return [m['text'] for m in list(e.bot.sent) if 'somebody must end it' in m['text']]

        def published():
            log = e.root / 'alerts.log'
            return [json.loads(line) for line in log.read_text().splitlines()] if log.exists() else []

        def health():
            with urllib.request.urlopen(e.status + '/v1/health', timeout=10) as r:
                return json.loads(r.read())['held']

        def runs():
            return pathlib.Path(f'/proc/{pid}/stat').read_text().rsplit(')', 1)[1].split()[19] == str(start)
        e.wait('the notice', notices, 60)
        for inside in (e.root.name, '/', session, 'end-leftover', 'start'):
            assert inside not in notices()[0], (inside, notices())
        assert f'(proceso {pid})' in notices()[0] and f'(process {pid})' in notices()[0], notices()
        assert 'It is not known' in notices()[0] and 'Nothing is lost' not in notices()[0], notices()
        [told] = e.wait('the alert', published, 30)
        command = f'end-leftover {e.root / "entry.json"} --session {session} --pid {pid} --start {start} --by WHO --reason WHY'
        assert told['phase'] == 'session_held' and command in told['action'], told
        needs = ("only with a person's word, and with --stopped and --unwritten too" if paused else
                 'with --unwritten too, by whoever keeps the host, once seen that it is hung: an answer may be lost')
        assert needs in told['action'], told
        [shown] = health()
        assert (shown['pid'], shown['start'], shown['stopped']) == (pid, start, paused) and command in shown['ends_it'], shown
        assert shown['of_session'] == session and shown['unwritten'] is None and shown['no_command'] is None and shown['needs'] == needs, shown
        time.sleep(12)
        assert runs() and len(notices()) == 1 and len(published()) == 1, (notices(), published())
        assert not list(path.parent.glob(f'ending-{pid}-*'))
        ends = e.root / 'entry' / 'end-leftover.jsonl'
        assert end_leftover(e, session, pid, start + 1).returncode == 1 and end_leftover(e, session, pid, start, reason='').returncode == 2
        no = end_leftover(e, session, pid, start, *['--stopped'] * paused)
        assert no.returncode == 1 and 'is not known' in no.stderr and no.stderr.rstrip().endswith('with --unwritten'), no
        assert ("Only with a person's word" in no.stderr) == paused and ('Whoever keeps the host' in no.stderr) != paused, no
        if paused:
            no = end_leftover(e, session, pid, start, '--unwritten')
            assert no.returncode == 1 and 'is stopped' in no.stderr, no
        assert runs() and not ends.exists(), 'something was ended or written'
        done = end_leftover(e, session, pid, start, '--unwritten', *['--stopped'] * paused)
        assert done.returncode == 0, done
        rows = [json.loads(line) for line in ends.read_text().splitlines()]
        assert [r['state'] for r in rows] == ['asked', 'ended'], rows
        assert all((r['by'], r['reason'], r['pid'], r['stopped']) == ('test-person', 'It hangs', pid, paused) for r in rows), rows
        if stop:
            e.wait('it opened', lambda: e.worker() != pid and not health(), 60)
            e.wait('it stopped', lambda: any(m['text'].startswith(('Stopped.', 'Stopped:')) for m in list(e.bot.sent)), 60)
            e.say('/resume', x_control={'command': '/resume', 'args': ''})
            waits = e.say('After the stop')
        e.wait('it served', lambda: e.outcome(waits) == 'settled', 60)
        e.wait('it is resolved', lambda: published()[-1]['processing_state'] == 'resolved', 30)
        assert len(notices()) == 1 and len(published()) == 2 and not health(), (notices(), published(), health())
        # Another has the session now.
        late = end_leftover(e, session, pid, start)
        assert late.returncode == 1 and f'Process {e.worker()} ' in late.stderr, late
        # That one says that it has nothing to lose.
        [path] = path.parent.glob('adapter-*.owner')
        now = json.loads(path.read_text())
        done = end_leftover(e, now['session'], now['worker']['pid'], now['worker']['start'])
        assert done.returncode == 0 and json.loads(ends.read_text().splitlines()[-1])['unwritten'] is False, done


@contextlib.contextmanager
def cannot_write(route, folder):
    """An entry that comes back to a worker with an answer that it cannot write:
    its journal's place is taken, or the whole directory takes nothing."""
    with production(route, alerts=alerts, core={'retry_backoff_ms': 1000}) as e:
        answered(e, e.say('First'))
        e.say('Work [fixture:slow=4000,reply=The kept answer]')
        time.sleep(2)
        [e.owner] = (e.root / 'entry' / 'adapter').glob('adapter-*.owner')
        e.record = json.loads(e.owner.read_text())
        tmp, end = e.owner.with_suffix('.tmp'), time.time() + 10
        e.proc.kill()
        e.proc.wait(10)
        while not folder and not tmp.is_dir():
            try:
                tmp.mkdir()
            except FileExistsError:
                assert time.time() < end, 'the journal is never at rest'
        if folder:
            tmp.parent.chmod(0o555)

        def health():
            with urllib.request.urlopen(e.status + '/v1/health', timeout=10) as r:
                return json.loads(r.read())['held']
        e.health = health
        e.told = lambda words: [m['text'] for m in list(e.bot.sent) if words in m['text']]
        e.writes = lambda: tmp.parent.chmod(0o755) if folder else tmp.rmdir()
        try:
            time.sleep(4)
            yield e, e.record['session'], e.record['worker']['pid'], e.record['worker']['start']
        finally:
            tmp.parent.chmod(0o755)


def last_alert(e):
    log = e.root / 'alerts.log'
    return json.loads(e.wait('the alert', lambda: log.exists() and log.read_text().splitlines(), 30)[-1])


def j30_unwritten(route):
    """#2080: the worker that keeps the session has an answer that it cannot
    write. The person, the alert and the health say so, also once it is paused
    and answers no more, and it is ended only with that word too."""
    with cannot_write(route, False) as (e, session, pid, start):
        e.start()
        waits = e.say('Waits')
        e.wait('it is known', lambda: [h for h in e.health() if h['unwritten']], 60)
        e.wait('the alert says so', lambda: 'and with --unwritten too' in last_alert(e)['action'], 60)
        os.kill(pid, signal.SIGSTOP)
        e.wait('the notice', lambda: e.told('an answer that it cannot write down'), 60)
        e.wait('the alert says that it is stopped',
               lambda: 'and with --stopped and --unwritten too' in last_alert(e)['action'], 60)
        assert not e.told('Nothing is lost'), list(e.bot.sent)
        told = last_alert(e)
        assert 'its end loses it' in told['action'] and '--unwritten too' in told['action'], told
        e.wait('it is said to be stopped', lambda: [h for h in e.health() if h['stopped'] and h['unwritten']], 60)
        for given, missing in ((['--stopped'], '--unwritten'), (['--unwritten'], '--stopped'), ([], '--stopped and --unwritten')):
            no = end_leftover(e, session, pid, start, *given)
            assert no.returncode == 1 and no.stderr.rstrip().endswith(f'with {missing}') and 'its end loses it' in no.stderr, no
        assert not (e.root / 'entry' / 'end-leftover.jsonl').exists(), 'something was ended or written'
        done = end_leftover(e, session, pid, start, '--stopped', '--unwritten')
        assert done.returncode == 0 and 'its end loses it' in done.stderr, done
        rows = [json.loads(line) for line in (e.root / 'entry' / 'end-leftover.jsonl').read_text().splitlines()]
        assert [(r['state'], r['stopped'], r['unwritten']) for r in rows] == [('asked', True, True), ('ended', True, True)], rows
        e.writes()
        e.wait('it served', lambda: e.outcome(waits) == 'settled', 60)


def j30_folder(route, paused):
    """The same where the worker's whole directory takes nothing, so neither the
    warning: the command asks the worker, or, once it answers no more, reads what
    the entry was told. The answer is there when it can be written."""
    with cannot_write(route, True) as (e, session, pid, start):
        e.start()
        waits = e.say('Waits')
        e.wait('it is known', lambda: [h for h in e.health() if h['unwritten']], 60)
        e.wait('the alert says so', lambda: 'its end loses it' in last_alert(e)['action'], 60)
        assert not list(e.owner.parent.glob('unwritten-*'))
        if paused:
            os.kill(pid, signal.SIGSTOP)
            e.writes()
        no = end_leftover(e, session, pid, start, *['--stopped'] * paused)
        assert no.returncode == 1 and 'it has an answer that it could not write' in no.stderr, no
        assert no.stderr.rstrip().endswith('with --unwritten'), no
        assert not (e.root / 'entry' / 'end-leftover.jsonl').exists() and not list(e.owner.parent.glob(f'ending-{pid}-*'))
        if paused:
            os.kill(pid, signal.SIGCONT)
        else:
            e.writes()
        e.wait('its answer', lambda: e.told('The kept answer'), 60)
        e.wait('it served', lambda: e.outcome(waits) == 'settled', 60)


def j30_late(route):
    """The person read that somebody must end it, and that it is not known whether
    it has an answer. When that is known they are told, once, also if the entry
    starts again."""
    with cannot_write(route, False) as (e, session, pid, start):
        def asked_at(socket):
            new = e.owner.with_suffix('.test-tmp')
            new.write_text(json.dumps({**e.record, 'socket': str(socket)}))
            new.replace(e.owner)
        asked_at(e.root / 'nowhere.sock')
        e.start()
        waits = e.say('Waits')
        e.wait('the notice', lambda: e.told('It is not known'), 60)
        assert not e.told('Ending it loses that answer'), list(e.bot.sent)
        asked_at(e.record['socket'])
        e.wait('the correction', lambda: e.told('Ending it loses that answer'), 60)
        time.sleep(12)
        e.restart()
        e.wait('it is known again', lambda: [h for h in e.health() if h['unwritten']], 60)
        time.sleep(15)
        said = e.told('Ending it loses that answer'), e.told('It is not known')
        assert [len(s) for s in said] == [1, 1], said
        assert f'(process {pid})' in said[0][0] and 'its end loses it' in last_alert(e)['action'], said
        e.writes()
        e.wait('its answer', lambda: e.told('The kept answer'), 60)
        e.wait('it served', lambda: e.outcome(waits) == 'settled', 60)


def j30_restarted(route, told):
    """The loss is known, with no warning beside the worker, and the entry starts
    again, before or after anybody was told, with nobody to ask. Health, alert,
    notice and command say the same, and nobody but a person may accept it."""
    with cannot_write(route, True) as (e, session, pid, start):
        def asked_at(socket):
            # Its directory takes nothing: the record itself does.
            e.owner.write_text(json.dumps({**e.record, 'socket': str(socket)}))
        e.start()
        waits = e.say('Waits')
        e.wait('it is known', lambda: [h for h in e.health() if h['unwritten']], 60)
        if told:
            e.wait('the alert says so', lambda: 'its end loses it' in last_alert(e)['action'], 60)
            e.wait('the notice', lambda: e.told('Ending it loses that answer'), 60)
        e.proc.kill()
        e.proc.wait(10)
        asked_at(e.root / 'nowhere.sock')
        e.start()
        [shown] = e.wait('it is seen again', e.health, 60)
        e.wait('the notice', lambda: e.told('somebody must'), 60)
        action = last_alert(e)['action']
        no = end_leftover(e, session, pid, start)
        time.sleep(12)
        needs = "only with a person's word, and with --unwritten too"
        assert not list(e.owner.parent.glob('unwritten-*'))
        for held in (shown, *e.health()):
            assert (held['unwritten'], held['needs']) == (True, needs), held
        assert needs in action and 'its end loses it' in action and needs in last_alert(e)['action'], (action, last_alert(e))
        said = e.told('Ending it loses that answer'), e.told('It is not known')
        assert [len(s) for s in said] == [1, 0], said
        assert no.returncode == 1 and 'its end loses it' in no.stderr and "Only with a person's word" in no.stderr, no
        assert no.stderr.rstrip().endswith('with --unwritten') and not (e.root / 'entry' / 'end-leftover.jsonl').exists(), no
        asked_at(e.record['socket'])
        e.writes()
        e.wait('its answer', lambda: e.told('The kept answer'), 60)
        e.wait('it served', lambda: e.outcome(waits) == 'settled', 60)


def j30_full(route):
    """The worker that hangs takes no connection and its queue is full, for good.
    Nobody waits for it: the command says in its time that nothing is known, the
    health and the notice come, and the command with its flag ends it."""
    with production(route, alerts=alerts, core={'retry_backoff_ms': 1000}) as e, socket.socket(socket.AF_UNIX) as full:
        answered(e, e.say('First'))
        e.say('Work [fixture:slow=120000]')
        time.sleep(3)
        pid = e.worker()
        [path] = (e.root / 'entry' / 'adapter').glob('adapter-*.owner')
        record = json.loads(path.read_text())
        session, start, at = record['session'], record['worker']['start'], str(e.root / 'full.sock')
        full.bind(at)
        full.listen(0)
        queue = []
        try:
            while True:
                queue.append(socket.socket(socket.AF_UNIX))
                queue[-1].setblocking(False)
                try:
                    queue[-1].connect(at)
                except BlockingIOError:
                    break
            path.write_text(json.dumps({**record, 'socket': at}))
            e.restart()
            waits = e.say('Waits')
            asked = time.time()
            no = end_leftover(e, session, pid, start)
            assert time.time() - asked < 10, 'the refusal does not come'
            assert no.returncode == 1 and 'is not known' in no.stderr and 'Whoever keeps the host' in no.stderr, no
            assert no.stderr.rstrip().endswith('with --unwritten') and e.outcome(waits) != 'settled', no
            e.wait('the notice', lambda: any('It is not known' in m['text'] for m in list(e.bot.sent)), 60)
            asked = time.time()
            with urllib.request.urlopen(e.status + '/v1/health', timeout=10) as r:
                [held] = json.loads(r.read())['held']
            assert time.time() - asked < 2 and held['pid'] == pid and held['unwritten'] is None, held
            done = end_leftover(e, session, pid, start, '--unwritten')
            assert done.returncode == 0 and json.loads(done.stdout)['ended']['pid'] == pid, done
            e.wait('it served', lambda: e.outcome(waits) == 'settled', 60)
        finally:
            for one in queue:
                one.close()


# ---- J15: the adapter reaches its services from what the contract gives -----
def j15(route):
    e = entry(route)
    try:
        u, _ = e.bot.send(*TOPIC, 'Run the hook [fixture:env_probe]')
        tg_settled(e, u)
        assert shown(e, TOPIC, 'hook ok ' + PLACEHOLDER[1]), 'the stripped helper did not reach its service'
    finally:
        e.close()


# ---- J20: only the session's own agent speaks to the person ------------------
def j20_subagent(route):
    """#BrainStorm, 2026-12-20: Codex spawned a subagent, it answered, the
    parent sent it a followup and it answered again; its progress and both
    answers reached Telegram as the parent's. Only the parent's progress
    and answer are delivered; a subagent's words go to its parent (Claude:
    the same with its subagent's frames)."""
    how = 'subagent,work_first=speak,tool_ms=50' if route == 'codex' else 'nested,says_first'
    e = entry(route)
    try:
        u, _ = e.bot.send(*TOPIC, f'Ask for a review [fixture:{how},reply=The parent answers]')
        tg_settled(e, u)
        assert shown(e, TOPIC, 'The parent answers'), 'no answer of the parent'
        time.sleep(0.5)
        texts = [m.get('text', '') for m in e.bot.messages(*TOPIC)]
        leaked = [t for t in texts if 'Subagent' in t or 'child draft' in t]
        assert not leaked, f'a subagent spoke to the person: {leaked}'
        progress = 'Understood: Ask for a review' if route == 'codex' else 'I am checking'
        assert any(progress in t for t in texts), f'the parent\'s own progress is lost: {texts}'
        assert sum('The parent answers' in t for t in texts) == 1, texts
    finally:
        e.close()


# ---- J16: the deadline measures silence; nothing written is lost (#1680) -----
def j16(route):
    def notices(text):
        return [m for m in e.bot.messages(*TOPIC) if text in m.get('text', '')]

    adapter = entry_adapter(TARGET, route)
    adapter['args'] += ['--option', 'alive-every-ms=300']
    e = Entry(str(pathlib.Path(TARGET) / 'daimon-test-entry'), adapter['program'], profile=adapter['profile'],
              adapter_args=adapter['args'], adapters={route: adapter}, conversations=conversations(route),
              core={'turn_deadline_ms': 3000, 'interrupt_grace_ms': 1000, 'retry_backoff_ms': 400})
    try:
        u, _ = e.bot.send(*TOPIC, 'Build it [fixture:long_tool,slow=7000]')
        tg_settled(e, u)
        assert not notices('no sign of work'), 'a working turn was cut'
        background = route == 'claude-sdk'
        hang = 'Hang [fixture:hold' + (',background=4500]' if background else ']')
        u, m = e.bot.send(*TOPIC, hang)
        e.wait_outcome(lambda o: e.telegram_original(o, u), 'interrupted', timeout=20)
        assert shown(e, TOPIC, 'no sign of work for 3 seconds'), 'the human was not told'
        if background:
            assert shown(e, TOPIC, 'Background report'), 'the late text is lost'
            e.restart()
            e.bot.send(*TOPIC, 'Stop me [fixture:hold,background=1500,wake=deaf]')
            e.wait('running', lambda o: any(t['state'] == 'running' for t in o['turns']), timeout=20)
            time.sleep(0.5)
            e.bot.send(*TOPIC, '/stop')
            time.sleep(3)
            assert len(notices('Background report')) == 1, 'late text while stopped'
            e.bot.send(*TOPIC, '/resume')
            deadline = time.time() + 10
            while len(notices('Background report')) < 2 and time.time() < deadline:
                time.sleep(0.1)
            assert len(notices('Background report')) == 2, 'the late text of a stopped turn is lost'
        v, _ = e.bot.send(*TOPIC, 'Continue')
        tg_settled(e, v)
        told = notices('no sign of work')
        assert len(told) == 1, f'{len(told)} notices'
        assert told[0]['reply_parameters']['message_id'] == m, told
        check_j1_invariants(e, e.observe())
    finally:
        e.close()


def j16_wakes(route):
    """Two people's background work wakes the session: its report reaches the
    one it is certain to be of, or is kept and shown to nobody."""
    for first, second, certain in (('wake=silent', 'wake_anon', False), ('wake=silent,wake_anon', '', True),
                                   ('wake=notice', 'wake_anon', False), ('wake=notice,wake_anon', '', False),
                                   ('wake=early', '', False)):
        e = entry(route)
        try:
            for i, (who, how) in enumerate((('200', first), ('300', second))):
                how = ',' + how if how else ''
                e.web_send('topic', f'Job [fixture:background=1500,wake_text=Only B{how}]', f'w{i}', audience=who)
                e.wait_outcome(lambda o, c=f'w{i}': e.web_original(o, c), 'settled')

            def found(obs):
                late = [(d['text'], d['audience'].get('id')) for d in obs['deliveries'] if d.get('late')]
                kept = [k['text'] for c in obs['conversations'] for k in c['kept_texts']]
                return (late, kept) if late or kept else None

            e.wait('the report', found)
            time.sleep(0.5)
            expected = ([('Only B', '300')], []) if certain else ([], ['Only B'])
            assert found(e.observe()) == expected, f'{first} then {second}: {found(e.observe())}'
        finally:
            e.close()


def j16_goes_on(route):
    """A goal whose turn ended while Claude Code's background work runs waits
    for it, as a state (event-driven continuation): the stop hook's request
    opens no turn while the work is pending, however long it runs, and the
    human sees why; the work's end, which Claude Code reports with its task
    notification, wakes the goal and it goes on. Whether its turns run a tool
    or none."""
    for how in (',repeat_continuations', ',tool_steps'):
        e = entry(route)
        try:
            # The work outlasts the check below at any wait scale: a fixed
            # 8 s ended inside a scaled 4 s sleep, and the goal went on.
            work = int(8000 * WAIT_SCALE)
            e.bot.send(*TOPIC, f'Go [fixture:goal=Wait for it{how},background={work}]')

            def state(obs):
                conv = next(c for c in obs['conversations'] if c['id'] == 'topic')
                return (conv['goal_waiting'], conv['loop_paused'],
                        sum(t['continuation'] for t in obs['turns']))

            e.wait('the goal waits', lambda o: state(o)[0], timeout=12)
            line = state(e.observe())[0]
            assert line.startswith('goal waiting: 1 background task of the harness pending, '
                                   'wakes on the end of the harness'), line
            # While the work runs: no continuation turn, no pause, no text.
            time.sleep(4 * WAIT_SCALE)
            waiting, paused, turns = state(e.observe())
            assert waiting and not paused and turns == 0, state(e.observe())
            # Its end wakes the goal: Claude's own turn reports it, then the
            # goal's loop goes on.
            e.wait('the goal goes on', lambda o: state(o)[2] > 0, timeout=20)
            assert shown(e, TOPIC, 'Background report'), 'the report was held'
            assert state(e.observe())[1] is None, 'the loop brake was not needed'
        finally:
            e.close()


# ---- J19: background work survives the next turn (#1749) -------------------
def j19_background_survives(route):
    """A daemon an Antigravity turn left still reports after the next turn: the
    session's agy is the same one, not restarted for the turn."""
    e = entry(route)
    try:
        u, _ = e.bot.send(*TOPIC, 'Watch it [fixture:background=next,wake_text=Report of the first]')
        tg_settled(e, u)
        v, _ = e.bot.send(*TOPIC, 'Meanwhile')
        tg_settled(e, v)

        def reports(obs):
            return [d for d in obs['deliveries'] if d.get('late') and 'Report of the first' in d['text']]

        obs = e.wait('the background report', reports, timeout=15)
        first = e.telegram_original(obs, u)['obligation']['state']['turn']
        assert [d['turn'] for d in reports(obs)] == [first], reports(obs)
    finally:
        e.close()


# ---- J18: after a person's message, words before work (#1687) ---------------
REFUSES = ('claude-sdk', 'claude-agent-sdk', 'codex', 'agy-sdk')
STEERS = ('claude-sdk', 'claude-agent-sdk', 'codex', 'acp-muse', 'agy-sdk')
NO_ANSWER_YET = 'there is no answer to it yet'
RULE = '[Before any tool call'


def j18(route):
    """What the person sees, and when: the fake bot's clock against the
    native record of when each tool had its effect."""
    e = entry(route, attention={'heartbeat': [], 'heartbeat_ms': 0})
    clock = time.time() - time.monotonic()

    def effects(name):
        return [x for r in records(e) for x in r.get('effects', []) if x['for'] == name]

    def seen(needle, place=TOPIC):
        return [m for m in e.bot.messages(*place) if needle in m.get('text', '')]

    def ask(name, mode, place=TOPIC, more=''):
        u, m = e.bot.send(*place, f'{name} [fixture:work_first={mode},tool_ms=1200{more}]')
        obs = tg_settled(e, u)
        e.wait('the answer published', lambda _: [m for m in seen(name, place) if 'Reply:' in m['text']])
        assert e.telegram_original(obs, u)['answers'] == 1, name
        return m, effects(name), seen(f'Understood: {name}', place), seen(NO_ANSWER_YET, place)

    try:
        # A model that says what it will do: the person reads it before the
        # work has any effect, at the place they wrote.
        m, did, words, told = ask('Paint it', 'speak')
        assert len(words) == 1 and words[0]['reply_parameters']['message_id'] == m, words
        assert did and words[0]['t'] + clock < did[0]['t'], f'the words came after the work: {words} {did}'
        assert did[0]['refusals'] == 0 and not told, (did, told)

        # One that goes straight to its tools speaks first once it is refused
        # (two tools at once are one refusal), or once it is steered.
        for name, mode, tools in (('Build it', 'obey', 1), ('Test it', 'parallel', 2)):
            m, did, words, told = ask(name, mode, OTHER)
            if route in REFUSES:
                assert len(words) == 1 and words[0]['reply_parameters']['message_id'] == m, words
                assert len(did) == tools and all(x['refusals'] == 1 for x in did), did
                assert words[0]['t'] + clock < did[0]['t'], f'the words came after the work: {words} {did}'
                assert not told, told
            elif route in STEERS:
                assert len(words) == 1 and words[0]['t'] + clock < did[-1]['t'], (words, did)
                assert not told, told

        # One that never speaks is not held for ever: the system says so.
        m, did, words, told = ask('Say nothing', 'mute', GENERAL)
        assert did and did[0]['refusals'] == (2 if route in REFUSES else 0), did
        assert not words and len(told) == 1, (words, told)
        assert told[0]['reply_parameters']['message_id'] == m, told

        # A turn nobody asked for works as before.
        item = e.attention('topic', 'alert', 'a1', 'Look around [fixture:work_first=mute]')['original']
        e.wait_outcome(lambda o: next((x for x in o['originals'] if x['id'] == item), None), 'settled', 20)
        did = effects('[alert] Look around')
        assert len(did) == 1 or route not in REFUSES, did
        assert did and all(x['refusals'] == 0 for x in did) and not seen(NO_ANSWER_YET), did
        inputs = [h['text'] for r in records(e) for h in r['history']]
        assert all((RULE in t) == ('Look around' not in t) for t in inputs if 'fixture:' in t), inputs

        # A correction that enters the running turn is owed its own words.
        if route in STEERS:
            u, _ = e.bot.send(*TOPIC, 'Long job [fixture:work_first=speak,tool_ms=100,slow=3000]')
            assert shown(e, TOPIC, 'Understood: Long job'), 'no words for the first message'
            time.sleep(0.5)
            m, did, words, told = ask('In red', 'obey')
            assert [(t['via'], t['state']) for t in e.telegram_original(e.observe(), u + 1)['attempts']] == [('steer', 'incorporated')]
            assert len(words) == 1 and words[0]['reply_parameters']['message_id'] == m, words
            assert words[0]['t'] + clock < did[-1]['t'], (words, did)
            if route in REFUSES:
                assert did[0]['refusals'] == 1, did
            assert not told, told
        check_j1_invariants(e, e.observe())

        # What was told is not told again after the Gateway process dies.
        u, _ = e.bot.send(*TOPIC, 'Then restart [fixture:work_first=speak,tool_ms=1500]')
        assert shown(e, TOPIC, 'Understood: Then restart', 20)
        e.restart()
        e.wait('an end', lambda o: e.telegram_original(o, u)['outcome'] in ('settled', 'interrupted', 'uncertain'), 25)
        time.sleep(1)
        assert len(seen('Understood: Then restart')) == 1, 'told twice across a restart'
    finally:
        e.close()


# ---- J21: after a native compaction the record comes back (#1802) ----------
RECORD = '[Gateway record, given again]'


def j21_compaction(route):
    e = entry(route)
    try:
        u1, _ = e.bot.send(*TOPIC, 'Ratios: Carbon as planner, Opus or else Neon as executor')
        tg_settled(e, u1)
        # The publication follows the core's outcome (see shown()).
        deadline = time.time() + 10
        while not (said := [m['text'] for m in e.bot.messages(*TOPIC) if m.get('text')]) and time.time() < deadline:
            time.sleep(0.05)
        assert said, 'no answer to the decision'
        # The harness compacts during the request, and answers nothing to it.
        u2, _ = e.bot.send(*TOPIC, 'One release for all topics, please [fixture:compact,reply_empty]')
        e.wait_outcome(lambda o: e.telegram_original(o, u2), 'unanswered', timeout=30)
        obs = e.observe()
        topic = next(c for c in obs['conversations'] if c['id'] == 'topic')
        assert topic['compacted'], 'the core did not mark the compaction'
        u3, _ = e.bot.send(*TOPIC, 'What is next?')
        tg_settled(e, u3)
        prompts = [h['text'] for r in records(e) for h in r['history'] if 'What is next?' in h['text']]
        assert len(prompts) == 1, prompts
        given = prompts[0]
        assert given.startswith(RECORD), given[:400]
        record, _, rest = given.partition('[end of the Gateway record]')
        assert 'wrote: Ratios: Carbon as planner, Opus or else Neon as executor' in record, record
        assert f'You answered: {said[-1].strip()[:60]}' in record, (said, record)
        requests = record.partition('Their requests with no delivered answer:')[2]
        assert 'One release for all topics, please' in requests, record
        assert 'What is next?' in rest and 'What is next?' not in record, 'the input is not part of the record'
        # Once: the next prompt has no record, and the answer to the last
        # message is not taken for a directive the record quoted.
        assert answers(e.observe(), e.telegram_original(e.observe(), u3)['id']), 'the record\'s quote was acted on'
        u4, _ = e.bot.send(*TOPIC, 'Thanks')
        tg_settled(e, u4)
        later = [h['text'] for r in records(e) for h in r['history'] if 'Thanks' in h['text']]
        assert later and not any(RECORD in t for t in later), later
        assert not next(c for c in e.observe()['conversations'] if c['id'] == 'topic')['compacted']
        check_j1_invariants(e, e.observe())
    finally:
        e.close()


def j20_codex_read():
    """#1795 review r5: Codex takes a correction at once and its model reads
    it at its next step. What the person sees answers the correction only
    from that read, whichever came first, the read or the answer; each
    correction read without words has its own notice."""
    e = entry('codex')

    def reply(m):
        return (m.get('reply_parameters') or {}).get('message_id')

    def said(needle, to):
        return [m for m in e.bot.messages(*TOPIC) if needle in m.get('text', '') and reply(m) == to]

    updates = []

    def round_(corrections, unread=()):
        before = len([m for m in e.bot.messages(*TOPIC) if 'Understood: Long job' in m.get('text', '')])
        u, m = e.bot.send(*TOPIC, 'Long job [fixture:work_first=speak,tool_ms=100,slow=6000]')
        e.wait('words for the first message', lambda _: len(
            [x for x in e.bot.messages(*TOPIC) if 'Understood: Long job' in x.get('text', '')]) > before)
        time.sleep(0.5)
        sent = [e.bot.send(*TOPIC, f'{name} [fixture:work_first=mute,tool_ms=100{more}]') for name, more in corrections]
        for update in [u] + [x[0] for x, (name, _) in zip(sent, corrections) if name not in unread]:
            tg_settled(e, update)
        e.wait('the answer published', lambda _: len(
            [x for x in e.bot.messages(*TOPIC) if 'Reply:' in x.get('text', '') and 'Long job' in x['text']]) > before, 20)
        updates[:] = [x[0] for x in sent]
        return m, [x[1] for x in sent]

    try:
        # The harness's answer, words written without the correction, the
        # read, a tool without words: the words answer the first message,
        # the correction gets its notice.
        m, (red,) = round_([('In red', ',steer_seq=ack+said+read')])
        assert said('Still on it', m) and not said('Still on it', red), e.bot.messages(*TOPIC)
        assert len(said(NO_ANSWER_YET, red)) == 1, e.bot.messages(*TOPIC)
        # The read, words, the harness's answer: the words answer the correction.
        m, (gold,) = round_([('In gold', ',steer_seq=read+said+ack')])
        assert said('Still on it', gold) and not said('Still on it', m), e.bot.messages(*TOPIC)
        assert not said(NO_ANSWER_YET, gold), e.bot.messages(*TOPIC)
        # Two corrections in a row without words: a notice for each.
        m, (r, b) = round_([('Red', ''), ('Blue', '')])
        assert len(said(NO_ANSWER_YET, r)) == 1 and len(said(NO_ANSWER_YET, b)) == 1, e.bot.messages(*TOPIC)
        # Review r6: a correction the turn ends before its model read is not
        # answered by that turn's result: it keeps its obligation, and is told.
        m, (teal,) = round_([('In teal', ',steer_seq=ack')], unread=('In teal',))
        e.wait('the correction told', lambda _: said('before your message was read', teal), 20)
        assert not said('Reply:', teal), e.bot.messages(*TOPIC)
        assert e.telegram_original(e.observe(), updates[0])['outcome'] != 'settled'
        check_j1_invariants(e, e.observe())
    finally:
        e.close()


def j28_usage(route):
    """/status tells a person how much is left of the account's limits, as its
    provider last told the harness."""
    e = Production(route)
    try:
        def status():
            seen = len(e.bot.sent)
            e.say('/status', x_control={'command': '/status', 'args': ''})
            return e.wait('its status', lambda: next(
                (m['text'] for m in list(e.bot.sent)[seen:] if m.get('text', '').startswith('Status of')), None))
        assert 'Usage: the harness has told none' in status().splitlines()
        served = e.say('Hello [fixture:usage=91+34]')
        e.wait('its answer', lambda: e.outcome(served) == 'settled')
        usage = [line for line in status().splitlines() if line.startswith('Usage')]
        assert len(usage) == 2, usage
        for line, start in zip(usage, ('Usage, 5-hour limit: 9% left, resets at ',
                                       'Usage, weekly limit: 66% left, resets at ')):
            assert line.startswith(start) and line.endswith('(UTC-3)'), usage
    finally:
        e.close()


def main():
    cases = []
    for r in ('claude-sdk', 'claude-agent-sdk', 'codex'):
        if r in SELECTED:
            cases.append((f'J28 {r}: /status tells how much is left of the limits', lambda r=r: j28_usage(r)))
    for r in ('claude-sdk', 'claude-agent-sdk', 'codex'):
        if r in SELECTED:
            cases.append((f'J21 {r}: after a native compaction the next prompt has the last exchange and the open request',
                          lambda r=r: j21_compaction(r)))
    for claude in ('claude-sdk', 'claude-agent-sdk'):
        if claude in SELECTED and 'codex' in SELECTED:
            cases += [(f'J4 {claude} -> codex', lambda c=claude: j4_cross(c, 'codex')),
                      (f'J4 codex -> {claude}', lambda c=claude: j4_cross('codex', c))]
    if 'codex' in SELECTED:
        cases.append(('J5 codex: the native goal runner is held by the core', j5_codex_runner))
        cases.append(('J3 codex: of two identical corrections, the one sent too late is submitted once next', j3_codex_identical))
        cases.append(('J2 codex: a message refused with its thread is kept, sent once, and a renewal is the way out', j2_refused))
        cases.append(('J20 codex: words and notices answer a correction from its read', j20_codex_read))
    for r in ('claude-sdk', 'claude-agent-sdk'):
        if r in SELECTED:
            cases.append((f'J16 {r}: a background report goes to a certain request or is kept', lambda r=r: j16_wakes(r)))
            cases.append((f'J26 {r}: a message its account refuses is answered from another', lambda r=r: j26_other_seat(r)))
    for r in ('claude-sdk', 'claude-agent-sdk', 'agy-sdk'):
        if r in SELECTED:
            cases.append((f'J16 {r}: a goal waits for its background work, which wakes it', lambda r=r: j16_goes_on(r)))
            cases.append((f'J25 {r}: background work outlives a message and wakes the goal', lambda r=r: j25_background(r)))
    if 'agy-sdk' in SELECTED:
        cases.append(('J25 agy-sdk: a subagent outlives a message and wakes the goal',
                      lambda: j25_background('agy-sdk', ',task_type=local_agent')))
    for r in ('claude-sdk', 'claude-agent-sdk', 'codex'):
        if r in SELECTED:
            cases.append((f'J27 {r}: a goal the person types goes on by itself until they clear it', lambda r=r: j27_typed_goal(r)))
    if 'acp-muse' in SELECTED:
        cases.append(('J29 acp-muse: a session past the threshold goes on in a new one that knows the topic', j29_lean_resume))
    if 'acp-antigravity' in SELECTED:
        cases.append(('J19 acp-antigravity: background work survives an incoming turn',
                      lambda: j19_background_survives('acp-antigravity')))
    for r in ('claude-sdk', 'claude-agent-sdk', 'codex'):
        if r in SELECTED:
            cases.append((f'J4 {r}: audiences kept apart, an empty result answers nobody', lambda r=r: j4_audiences(r)))
            cases.append((f'J20 {r}: a subagent\'s words are not the turn\'s', lambda r=r: j20_subagent(r)))
    for r in SELECTED:
        target = 'codex' if r != 'codex' else 'claude-sdk'
        cases += [(f'J22 {r}: the production entry gives it its standing identity', lambda r=r: j22_identity(r)),
                  (f'J22 {r}: it is told where a person wrote and on what, and answers there only', lambda r=r: j22_surface(r)),
                  (f'J23 {r}: it is told what a person replies to', lambda r=r: j23_quote(r)),
                  (f'J28 {r}: it is told who wrote what a person forwards, and a forward commands nothing', lambda r=r: j28_forward(r)),
                  (f'J24 {r}: a renewed session is given its seed once', lambda r=r: j24_seed(r))]
        cases += [(f'J2 {r}: the production entry goes on after its worker is killed', lambda r=r: j2_killed(r)),
                  (f'J6 {r}', lambda r=r: j6(r)),
                  (f'J7 {r}: a Stop is confirmed though the session cannot open', lambda r=r, t=target: j7_lost(r, t)),
                  (f'J8 {r} (relocate, then -> {target})', lambda r=r, t=target: j8(r, t)),
                  (f'J9 {r}', lambda r=r: j9(r)), (f'J10 {r}', lambda r=r: j10(r)),
                  (f'J11 {r}', lambda r=r: j11(r)), (f'J12 {r}', lambda r=r: j12(r)),
                  (f'J13 {r}', lambda r=r: j13(r)), (f'J14 {r}', lambda r=r: j14(r)),
                  (f'J14 {r}: a session that may have another writer waits, with a way out', lambda r=r: j14_leftover(r)),
                  (f'J30 {r}: a worker that hangs keeps its session until somebody ends it', lambda r=r: j30_held(r, False)),
                  (f'J30 {r}: a paused worker is ended only on a person\'s word', lambda r=r: j30_held(r, True)),
                  (f'J30 {r}: a worker with an answer it cannot write is ended only on that word too', lambda r=r: j30_unwritten(r)),
                  (f'J30 {r}: nor where not even the warning can be written', lambda r=r: j30_folder(r, False)),
                  (f'J30 {r}: nor once it is paused and that directory can be written again', lambda r=r: j30_folder(r, True)),
                  (f'J30 {r}: a loss known after the notice is told once more', lambda r=r: j30_late(r)),
                  (f'J30 {r}: a known loss stays known after a restart, told before', lambda r=r: j30_restarted(r, True)),
                  (f'J30 {r}: a known loss stays known after a restart, not told yet', lambda r=r: j30_restarted(r, False)),
                  (f'J30 {r}: a full queue holds nobody', lambda r=r: j30_full(r)),
                  (f'J30 {r}: the same with a Stop, which ends no paused worker', lambda r=r: j30_held(r, True, True)),
                  (f'J15 {r}', lambda r=r: j15(r)), (f'J16 {r}', lambda r=r: j16(r)),
                  (f'J18 {r}', lambda r=r: j18(r))]
    only = os.environ.get('CORE_JOURNEY_CASE')
    cases = [c for c in cases if not only or only in c[0]]
    failed = []
    results = {}
    for name, fn in cases:
        start = time.time()
        try:
            fn()
            results[name] = 'pass'
            print(f'PASS {name} ({time.time() - start:.1f}s)', flush=True)
        except Exception as ex:  # noqa: BLE001 - report every failing case
            failed.append(name)
            results[name] = f'fail: {ex}'[:2000]
            print(f'FAIL {name}: {str(ex)[:3000]}', flush=True)
            print(traceback.format_exc(), end='', flush=True)
    out = pathlib.Path(TARGET) / 'm3-journeys.json'
    out.write_text(json.dumps(results, indent=1))
    if failed:
        print('failed:', ', '.join(failed))
        sys.exit(1)


if __name__ == '__main__':
    main()
