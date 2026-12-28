#!/usr/bin/env python3
"""M4 flip journeys (core-spec §2.1 M4 gate; R2, R3 in §5.1 as amended by
review B1). Two entries share one engine flag store, one fake Bot API and
one native store: entry A runs as the old engine (it polls Telegram, as the
old engine does), entry B as the new one. The driver performs R2 and R3 step
by step: begin (all ingress journaled), hold, rest, external-writer evidence,
export, journal position, import (held), verify, the conditional flip,
release; each engine converges on the owner the flag names.

- flip_old_new_old: a conversation with a queued original, an active goal
  and a retained return flips old -> new -> old. A human message and a late
  return are injected exactly at the owner change; the outgoing process
  crashes just before the flip and the incoming one just after it, on the
  way there and on the way back. Outcome: every original kept, at most one
  execution of each, one writer at every instant, verify clean both ways.
- stop_during_flip: a human stop during the handover aborts it and leaves
  the conversation where it was; it stops, and serves again on resume.
- J16 with a flip at the correction: the correction arrives exactly at the
  owner change while the arbiter (on the old engine) works; the return
  travels through the journal and one answer covers both originals at the
  promised place.

usage: j_flip.py <daimon-test-entry> <daimon-reference-adapter> [<daimon-engine-flag>]
"""
import json
import pathlib
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request

from acceptance import gated
from harness import TOPIC, Entry, FakeBot, answers, default_conversations, quiesce_new_engine, run

ENTRY, ADAPTER = sys.argv[1], sys.argv[2]
FLAG = sys.argv[3] if len(sys.argv) > 3 else str(pathlib.Path(ENTRY).with_name('daimon-engine-flag'))
# The topic by the name both engines give it: what moves is a topic, and the
# person's words for it are messages of its chat.
KEY = f'{TOPIC[0]}:{TOPIC[1]}'
APP = f'{TOPIC[0]}:9'
LIVE = ('preparing', 'running', 'recovering')


def conversations():
    named = {'topic': KEY, 'app': APP}
    return [{**c, 'id': named.get(c['id'], c['id']), 'reachable': [named.get(r, r) for r in c.get('reachable', [])]}
            for c in default_conversations()]


class Pair:
    """Entry A (old engine) and entry B (new engine) around one flag store."""

    def __init__(self, telegram=True):
        self.root = pathlib.Path(tempfile.mkdtemp(prefix='core-flip-'))
        self.store = str(self.root / 'flag.sqlite')
        shared = self.root / 'native'
        self.bot = FakeBot() if telegram else None
        core = {'turn_deadline_ms': 8000, 'interrupt_grace_ms': 500, 'retry_backoff_ms': 400}
        self.a = Entry(ENTRY, ADAPTER, bot=self.bot, conversations=conversations(), telegram=telegram, adapter_state=shared,
                       core=dict(core, id_space='a'), flag={'store': self.store, 'engine': 'old'})
        self.b = Entry(ENTRY, ADAPTER, bot=self.bot, conversations=conversations(), telegram=telegram, telegram_poll=False, adapter_state=shared,
                       core=dict(core, id_space='b'), flag={'store': self.store, 'engine': 'new'})
        self.entries = {'old': self.a, 'new': self.b}
        self.overlaps = []
        self.watching = True
        self.watcher = threading.Thread(target=self.watch, daemon=True)
        self.watcher.start()

    def flag(self, *args, ok=True):
        r = subprocess.run(gated([FLAG, self.store, *args]), capture_output=True, text=True)
        out = json.loads(r.stdout or '{}')
        if ok:
            assert r.returncode == 0, f'flag {args}: {out}'
        return out

    def owner(self, conv):
        return self.flag('owner', conv)

    def watch(self):
        """One writer at every instant: never a live turn of the same
        conversation on both engines."""
        while self.watching:
            live = []
            for name, e in self.entries.items():
                try:
                    obs = e.observe()
                except Exception:  # noqa: BLE001 - a process being restarted
                    continue
                live.append({t['conversation'] for t in obs['turns'] if t['state'] in LIVE})
            if len(live) == 2 and live[0] & live[1]:
                self.overlaps.append(sorted(live[0] & live[1]))
            time.sleep(0.03)

    def move(self, conv, to, at_flip=None, crash_outgoing_before=False, crash_incoming_after=False):
        """R2 (to new) or R3 (to old), step by step. Returns the bundle."""
        out = self.entries['old' if to == 'new' else 'new']
        inc = self.entries[to]
        h = self.flag('begin', conv, to, 60000)
        out.request('POST', '/v1/handover/hold', {'conversation': conv, 'handover': h['id']})
        evidence = quiesce_new_engine(out, conv, h['id'])
        self.flag('at-rest', h['id'])
        self.flag('writer', h['id'], evidence)
        bundle = out.request('GET', f'/v1/handover/export/{conv}')
        self.flag('exported', h['id'], bundle['digest'])
        positioned = self.flag('positioned', h['id'])
        assert inc.request('POST', '/v1/handover/import', bundle).get('hold'), 'import refused'
        self.flag('imported', h['id'])
        verify = inc.request('POST', '/v1/handover/verify', bundle)
        assert verify['clean'], f'verify not clean: {verify}'
        self.flag('verified', h['id'], 'clean')
        if at_flip:
            at_flip()
        if crash_outgoing_before:
            out.restart()
        owner = self.flag('flip', h['id'])
        assert owner['engine'] == to and owner['position'] == positioned['position'], owner
        if crash_incoming_after:
            inc.restart()
        self.flag('release', h['id'])
        return bundle, owner

    def close(self):
        self.watching = False
        self.watcher.join(2)
        self.a.close()
        self.b.close()
        if self.bot:
            self.bot.close()
        shutil.rmtree(self.root, ignore_errors=True)


def post_return(entry, conv, text, dedup):
    return entry.request('POST', f'/v1/conversations/{conv}/returns', {'text': text, 'dedup': dedup})


def flip_old_new_old():
    p = Pair()
    a, b, bot = p.a, p.b, p.bot
    try:
        u1, _ = bot.send(*TOPIC, 'First message')
        a.wait_outcome(lambda o: a.telegram_original(o, u1), 'settled')
        # Held on the old engine: an active goal (its continuation
        # suppressed), a queued original and a retained return.
        a.request('POST', '/v1/handover/hold', {'conversation': KEY})
        bot.send(*TOPIC, '/goal Keep the report current')
        a.wait('goal', lambda o: any(g['conversation'] == KEY and g['status'] == 'active' for g in o['goals']))
        u2, _ = bot.send(*TOPIC, 'Queued while held')
        a.wait_outcome(lambda o: a.telegram_original(o, u2), 'queued')
        post_return(a, KEY, 'Return of an earlier session request', 'ret:1')
        a.wait('retained return', lambda o: any(x.get('dedup') == 'ret:1' and x['outcome'] == 'queued' for x in o['originals']))
        injected = []

        def at_flip_there():
            u, _ = bot.send(*TOPIC, 'Human message exactly at the flip')
            injected.append(u)
            post_return(a, KEY, 'Late return at the flip', 'ret:2')
            time.sleep(0.3)   # A's poller journals it before the flip

        there, owner = p.move(KEY, 'new', at_flip=at_flip_there, crash_outgoing_before=True, crash_incoming_after=True)
        assert owner == {'engine': 'new', 'revision': 1, 'position': owner['position']}
        obs = b.wait('all served on the new engine', lambda o: all(
            (b.telegram_original(o, u) or {}).get('outcome') == 'settled' for u in (u1, u2, *injected))
            and all(any(x.get('dedup') == d and x['outcome'] == 'settled' for x in o['originals']) for d in ('ret:1', 'ret:2')), timeout=30)
        assert any(g['conversation'] == KEY and g['objective'] == 'Keep the report current' and g['status'] == 'active' for g in obs['goals'])
        u3, _ = bot.send(*TOPIC, 'After the move')
        b.wait_outcome(lambda o: b.telegram_original(o, u3), 'settled')

        def at_flip_back():
            u, _ = bot.send(*TOPIC, 'Human message exactly at the flip back')
            injected.append(u)
            post_return(a, KEY, 'Late return at the flip back', 'ret:3')
            time.sleep(0.3)

        back, owner = p.move(KEY, 'old', at_flip=at_flip_back, crash_outgoing_before=True, crash_incoming_after=True)
        assert owner['engine'] == 'old' and owner['revision'] == 2, owner
        humans = (u1, u2, u3, *injected)
        obs = a.wait('all served back on the old engine', lambda o: all(
            (a.telegram_original(o, u) or {}).get('outcome') == 'settled' for u in humans)
            and all(any(x.get('dedup') == d and x['outcome'] == 'settled' for x in o['originals']) for d in ('ret:1', 'ret:2', 'ret:3')), timeout=30)
        for u in humans:
            o = a.telegram_original(obs, u)
            assert o['answers'] == 1, f'update {u} answered {o["answers"]} times'
            assert a.received(o['id']) <= 1, f'update {u} executed {a.received(o["id"])} times'
            # The answer is published after the result is recorded: wait for it.
            a.wait(f'update {u}: answer shown', lambda _, oid=o['id']: any(
                m.get('x_kind') == 'answer' and oid in m.get('x_covers', []) for m in bot.messages(*TOPIC)))
        rets = [x for x in obs['originals'] if (x.get('dedup') or '').startswith('ret:')]
        assert sorted(x['dedup'] for x in rets) == ['ret:1', 'ret:2', 'ret:3'], rets
        assert all(a.received(x['id']) <= 1 for x in rets)
        assert any(g['conversation'] == KEY and g['objective'] == 'Keep the report current' for g in obs['goals'])
        history = [e['event'] for e in p.flag('history', KEY)]
        assert history.count('flipped') == 2 and 'aborted' not in history, history
        # The new engine keeps a dormant copy: held, never running.
        b.wait('dormant copy', lambda _: b.request('GET', '/v1/handover/rest/' + KEY)['rest']['held'])
        journal = {e['dedup'] for e in p.flag('journal', KEY)}
        assert {f'tg:{u}' for u in injected} <= journal and {'ret:2', 'ret:3'} <= journal, journal
        assert not p.overlaps, f'two writers at once: {p.overlaps[:3]}'
    finally:
        p.close()


def stop_during_flip():
    p = Pair()
    a, b, bot = p.a, p.b, p.bot
    try:
        u1, _ = bot.send(*TOPIC, 'Hello')
        a.wait_outcome(lambda o: a.telegram_original(o, u1), 'settled')
        h = p.flag('begin', KEY, 'new', 60000)
        a.request('POST', '/v1/handover/hold', {'conversation': KEY, 'handover': h['id']})
        evidence = quiesce_new_engine(a, KEY, h['id'])
        p.flag('at-rest', h['id'])
        p.flag('writer', h['id'], evidence)
        bundle = a.request('GET', '/v1/handover/export/' + KEY)
        p.flag('exported', h['id'], bundle['digest'])
        p.flag('positioned', h['id'])
        b.request('POST', '/v1/handover/import', bundle)
        p.flag('imported', h['id'])
        u2, _ = bot.send(*TOPIC, 'Sent during the handover')
        bot.send(*TOPIC, '/stop')
        a.wait('stopped where it was', lambda o: any(c['id'] == KEY and c['stopped'] for c in o['conversations']))
        refused = p.flag('verified', h['id'], 'clean', ok=False)
        assert 'error' in refused, refused
        assert p.flag('owner', KEY) == {'engine': 'old', 'revision': 0, 'position': 0}
        assert p.flag('handover', KEY) is None
        # Released on the old engine; the copy on the new engine stays dormant.
        a.wait('hold released', lambda _: not a.request('GET', '/v1/handover/rest/' + KEY)['rest']['held'])
        assert b.request('GET', '/v1/handover/rest/' + KEY)['rest']['held']
        bot.send(*TOPIC, '/resume')
        obs = a.wait_outcome(lambda o: a.telegram_original(o, u2), 'settled', timeout=20)
        assert a.telegram_original(obs, u2)['answers'] == 1
        assert not any(t['conversation'] == KEY for t in b.observe()['turns'] if t['state'] in LIVE)
        assert not p.overlaps
    finally:
        p.close()


def j16_flip_at_the_correction():
    p = Pair(telegram=False)
    a, b = p.a, p.b
    try:
        a.web_send(APP, 'Is this split fair? [fixture:arbiter=arbiter,consulted_slow=2500]', 'q1')
        a.wait('consultation open', lambda o: any(c['state']['state'] == 'open' for c in o['consultations']))

        def correction():
            r = a.request('POST', f'/v1/conversations/{APP}/messages', {'text': 'Correction: the split is 60/40', 'client_id': 'q2'})
            assert r.get('journaled'), r

        p.move(APP, 'new', at_flip=correction)
        obs = b.wait('answered on the new engine', lambda o: all(
            (b.web_original(o, q) or {}).get('outcome') == 'settled' for q in ('q1', 'q2')), timeout=30)
        q1, q2 = b.web_original(obs, 'q1'), b.web_original(obs, 'q2')
        assert q1['answers'] == 1 and q2['answers'] == 1
        # Only the consulted obligation waits (ADR 0007): the correction is
        # answered on its own, and the one answer at q1 integrates the
        # arbiter's return and the correction.
        b.wait('visible', lambda o: any(m['kind'] == 'answer' and q1['id'] in m['covers'] for m in b.web_messages(APP)))
        shown = [m for m in b.web_messages(APP) + a.web_messages(APP) if m['kind'] == 'answer' and q1['id'] in m['covers']]
        assert len({m['delivery'] for m in shown}) == 1, f'{len(shown)} answers shown for q1'
        assert shown[0]['reply_to'] == 'q1', f'answered at {shown[0]["reply_to"]}, promised q1'
        assert '60/40' in shown[0]['text'], shown[0]['text']
        assert 'conversation:arbiter' in shown[0]['text'], 'the arbiter answer is missing'
        assert any(m['kind'] == 'answer' and q2['id'] in m['covers'] for m in b.web_messages(APP) + a.web_messages(APP)), 'the correction got no answer'
        arbiter_turns = [t for t in a.observe()['turns'] if t['conversation'] == 'arbiter']
        assert len(arbiter_turns) == 1, f'arbiter answered {len(arbiter_turns)} times'
        assert b.received(q1['id']) == 1 and b.received(q2['id']) == 1
        assert not p.overlaps
    finally:
        p.close()


def crash_between_reservation_and_effect():
    """The new engine reserves a message, a return and a stop from the
    journal and dies before applying them: after its restart each is applied
    exactly once (deterministic crash point right after the reservation)."""
    import os
    p = Pair()
    a, b, bot = p.a, p.b, p.bot
    try:
        p.move(KEY, 'new')
        marker = p.root / 'new-crashed-after-claim'
        os.environ['DAIMON_TEST_CRASH_AFTER_CLAIM'] = str(marker)
        try:
            b.restart()
        finally:
            del os.environ['DAIMON_TEST_CRASH_AFTER_CLAIM']
        b.wait('ready', lambda o: True)
        # Journal all three before the new engine takes any: a dormant pause
        # of its claim loop is the restart itself.
        u, _ = bot.send(*TOPIC, 'Message reserved before the crash')
        post_return(a, KEY, 'Return reserved before the crash', 'ret:crash')
        bot.send(*TOPIC, '/stop')
        deadline = time.time() + 20
        while time.time() < deadline and not (marker.exists() and b.proc.poll() is not None):
            time.sleep(0.05)
        assert marker.exists() and b.proc.poll() == 9, 'the new engine did not stop at the crash point'
        b.start()
        obs = b.wait('applied after the restart', lambda o: b.telegram_original(o, u)
                     and any(x.get('dedup') == 'ret:crash' for x in o['originals'])
                     and any(c['id'] == KEY and c['stopped'] for c in o['conversations']), timeout=20)
        assert sum(1 for x in obs['originals'] if x.get('dedup') == f'tg:{u}') == 1
        assert sum(1 for x in obs['originals'] if x.get('dedup') == 'ret:crash') == 1
        assert b.received(b.telegram_original(obs, u)['id']) <= 1
        assert not p.overlaps
    finally:
        p.close()


def journal_controls_once():
    """Review r2 point 2: a control taken from the journal uses the same
    implementation as a direct one (select_harness included); one that fails
    before its effect stays pending and is applied later; one whose effect is
    durable when the engine dies before the acknowledgement is not applied
    again (one goal revision, one new session)."""
    import os
    p = Pair()
    a, b = p.a, p.b
    try:
        p.move(KEY, 'new')
        before = next(c for c in b.observe()['conversations'] if c['id'] == KEY)['session']
        crashed = p.root / 'new-crashed-after-apply'
        failed = p.root / 'new-failed-first-control'
        os.environ['DAIMON_TEST_CRASH_AFTER_APPLY'] = str(crashed)
        os.environ['DAIMON_TEST_FAIL_FIRST_CONTROL'] = str(failed)
        try:
            b.restart()
        finally:
            del os.environ['DAIMON_TEST_CRASH_AFTER_APPLY']
            del os.environ['DAIMON_TEST_FAIL_FIRST_CONTROL']
        b.wait('ready', lambda o: True)
        # Received by the old engine's entry point: journaled for the owner.
        r = a.request('POST', f'/v1/conversations/{KEY}/control', {'op': 'set_goal', 'objective': 'Ship the report'})
        assert r.get('journaled'), r
        deadline = time.time() + 20
        while time.time() < deadline and not (crashed.exists() and b.proc.poll() is not None):
            time.sleep(0.05)
        assert failed.exists(), 'the first attempt did not fail'
        assert crashed.exists() and b.proc.poll() == 9, 'the new engine did not stop after the effect'
        b.start()
        b.wait('ready', lambda o: True)
        # The goal goes on by itself until the core pauses it, for turns that
        # ran no tool. Only then does no turn of it run or come: a harness is
        # not selected during one.
        b.wait('the goal paused and no turn left', lambda o: any(
            g['conversation'] == KEY and g.get('braked') for g in o['goals'])
            and not any(t['conversation'] == KEY and t['state'] in LIVE for t in o['turns']), timeout=30)
        goals = [g for g in b.observe()['goals'] if g['conversation'] == KEY]
        assert len(goals) == 1 and goals[0]['revision'] == 1, f'set_goal applied more than once: {goals}'
        r = a.request('POST', f'/v1/conversations/{KEY}/control', {'op': 'select_harness', 'harness': 'reference-b', 'seed': 'Seed.'})
        assert r.get('journaled'), r
        obs = b.wait('both controls applied', lambda o: any(c['id'] == KEY and c['session'] != before for c in o['conversations']))
        time.sleep(1.0)
        obs = b.observe()
        goals = [g for g in obs['goals'] if g['conversation'] == KEY]
        # The harness change moves the goal to the new session: one revision more.
        assert len(goals) == 1 and goals[0]['revision'] == 2, f'goal: {goals}'
        topic = next(c for c in obs['conversations'] if c['id'] == KEY)
        assert topic['harness'] == 'reference-b' and topic['session'] == f'{KEY}~2', topic
        # Each effect is recorded with its journal item, in the core's store.
        import sqlite3
        keys = set()
        for f in (b.root / 'state').rglob('*.sqlite'):
            try:
                keys |= {k for (k,) in sqlite3.connect(str(f)).execute('SELECT key FROM meta')}
            except sqlite3.Error:
                pass
        assert {'applied:journal:1', 'applied:journal:2'} <= keys, keys
        assert not p.overlaps
    finally:
        p.close()


def flag_failure_is_not_a_received_stop():
    """Review r2 point 3: when the flag cannot record anything, a stop is
    never reported received: the web client gets 503, and the Telegram
    receiver keeps its offset before the update, so the stop arrives again
    and the owner applies it once the flag works."""
    import os
    p = Pair()
    a, bot = p.a, p.bot
    try:
        failing = p.root / 'flag-fails'
        failing.write_text('1')
        os.environ['DAIMON_TEST_FLAG_FAIL'] = str(failing)
        try:
            a.restart()
        finally:
            del os.environ['DAIMON_TEST_FLAG_FAIL']
        a.wait('ready', lambda o: True)
        r = a.request('POST', '/v1/conversations/other/control', {'op': 'stop'})
        assert r.get('status') == 503 and not r.get('ok') and not r.get('journaled'), r
        bot.send(*TOPIC, '/stop')
        time.sleep(1.5)
        obs = a.observe()
        assert not any(c['id'] in (KEY, 'other') and c['stopped'] for c in obs['conversations']), 'stopped without the flag'
        # The flag works again: Telegram delivers the stop again; the web
        # client sends its stop again.
        failing.unlink()
        a.wait('telegram stop applied', lambda o: any(c['id'] == KEY and c['stopped'] for c in o['conversations']), timeout=10)
        assert a.request('POST', '/v1/conversations/other/control', {'op': 'stop'}).get('ok')
        a.wait('web stop applied', lambda o: any(c['id'] == 'other' and c['stopped'] for c in o['conversations']), timeout=10)
    finally:
        p.close()


def telegram_core_failure_after_admission():
    """Review r3 point 2: the flag admits a Telegram update directly and the
    core's commit then fails: the receiver keeps its offset, Telegram
    delivers the update again, and it is applied once (a message, a goal, a
    stop of the topic)."""
    import os
    p = Pair()
    a, bot = p.a, p.bot
    try:
        failing = p.root / 'telegram-failures'
        failing.mkdir()
        os.environ['DAIMON_TEST_FAIL_FIRST_TELEGRAM'] = str(failing)
        try:
            a.restart()
        finally:
            del os.environ['DAIMON_TEST_FAIL_FIRST_TELEGRAM']
        a.wait('ready', lambda o: True)
        u, _ = bot.send(*TOPIC, 'Applied once after a failed commit')
        bot.send(*TOPIC, '/goal Keep the report current')
        obs = a.wait('the message and the goal applied after redelivery', lambda o: a.telegram_original(o, u)
                     and any(g['conversation'] == KEY for g in o['goals']), timeout=20)
        goals = [g for g in obs['goals'] if g['conversation'] == KEY]
        assert len(goals) == 1 and goals[0]['revision'] == 1, f'the goal applied more than once: {goals}'
        bot.send(*TOPIC, '/stop')
        obs = a.wait('the stop applied after redelivery', lambda o: any(c['id'] == KEY and c['stopped'] for c in o['conversations']), timeout=20)
        assert len(list(failing.iterdir())) == 3, 'each update failed once'
        assert sum(1 for x in obs['originals'] if x.get('dedup') == f'tg:{u}') == 1
    finally:
        p.close()


def alert_between_export_and_flip():
    """Review r3 point 3: an attention producer's alert that reaches the
    outgoing engine between the export and the flip is journaled and reaches
    the final owner once; the outgoing copy never takes it. Review r4 point
    3: the owner's first write of it fails (store unavailable): the item
    stays in the journal and is applied after, exactly once."""
    import os
    p = Pair()
    a, b = p.a, p.b
    try:
        failed = p.root / 'attention-failed'
        os.environ['DAIMON_TEST_FAIL_FIRST_ATTENTION'] = str(failed)
        try:
            b.restart()
        finally:
            del os.environ['DAIMON_TEST_FAIL_FIRST_ATTENTION']
        b.wait('ready', lambda o: True)
        offer = {'conversation': KEY, 'kind': 'alert', 'key': 'disk-1', 'text': 'Disk almost full'}
        answers = []
        p.move(KEY, 'new', at_flip=lambda: answers.append(a.request('POST', '/v1/attention', offer)))
        assert answers and answers[0].get('journaled'), answers
        # The module wraps the producer's text for the session.
        b.wait('the alert on the final owner', lambda o: any('Disk almost full' in x['text'] for x in o['originals']))
        time.sleep(1.0)
        obs = b.observe()
        assert sum(1 for x in obs['originals'] if 'Disk almost full' in x['text']) == 1
        assert not any('Disk almost full' in x['text'] for x in a.observe()['originals']), 'the outgoing copy took it'
        assert failed.exists(), 'the first write did not fail'
    finally:
        p.close()


def redelivered_goal_after_the_journal_applied_it():
    """Review r4 point 2: a Telegram /goal applied from the journal is not
    applied again when Telegram delivers the same update to the direct
    path: both paths record the effect under tg:<update_id>."""
    p = Pair()
    a, bot = p.a, p.bot
    try:
        h = p.flag('begin', KEY, 'new', 60000)
        bot.send(*TOPIC, '/goal Keep the report current')
        deadline = time.time() + 10
        while time.time() < deadline and not p.flag('journal', KEY):
            time.sleep(0.05)
        assert p.flag('journal', KEY), 'the goal was not journaled during the handover'
        p.flag('stop', KEY)  # aborted: the old engine takes the journal
        a.wait('goal from the journal', lambda o: any(g['conversation'] == KEY for g in o['goals']))
        # The entry restarts from offset 0: Telegram delivers every update
        # again, the /goal included, now admitted directly.
        a.restart()
        a.wait('ready', lambda o: True)
        time.sleep(2.0)
        goals = [g for g in a.observe()['goals'] if g['conversation'] == KEY]
        assert len(goals) == 1 and goals[0]['revision'] == 1, f'the goal was applied again: {goals} ({h["id"]})'
    finally:
        p.close()


def two_goals_first_fails():
    """Review r3 point 4: two consecutive goals journaled for the owner; the
    first fails before its effect. The second waits for it: the final goal is
    the human's last decision."""
    import os
    p = Pair()
    a, b = p.a, p.b
    try:
        p.move(KEY, 'new')
        failed = p.root / 'first-control-failed'
        os.environ['DAIMON_TEST_FAIL_FIRST_CONTROL'] = str(failed)
        try:
            b.restart()
        finally:
            del os.environ['DAIMON_TEST_FAIL_FIRST_CONTROL']
        b.wait('ready', lambda o: True)
        for objective in ('Goal A', 'Goal B'):
            r = a.request('POST', f'/v1/conversations/{KEY}/control', {'op': 'set_goal', 'objective': objective})
            assert r.get('journaled'), r
        b.wait('both goals applied', lambda o: any(g['conversation'] == KEY and g['revision'] == 2 for g in o['goals']))
        time.sleep(1.0)
        goal = next(g for g in b.observe()['goals'] if g['conversation'] == KEY)
        assert failed.exists(), 'the first control did not fail'
        assert goal['objective'] == 'Goal B' and goal['revision'] == 2, goal
    finally:
        p.close()


run([
    ('M4 Telegram: a core failure after admission keeps the update; applied once after redelivery', telegram_core_failure_after_admission),
    ('M4 an alert between export and flip reaches the final owner once', alert_between_export_and_flip),
    ('M4 two goals, the first failing: the final goal is the last decision', two_goals_first_fails),
    ('M4 a /goal applied from the journal is not applied again when Telegram redelivers it', redelivered_goal_after_the_journal_applied_it),
    ('M4 a flag that cannot record is never a received stop (web 503, Telegram offset kept)', flag_failure_is_not_a_received_stop),
    ('M4 journal controls: same implementation as direct, pending after a failure, once after a crash past the effect', journal_controls_once),
    ('M4 a crash between the journal reservation and its effect loses nothing (message, return, stop)', crash_between_reservation_and_effect),
    ('M4 flip old -> new -> old: queued original, goal, retained return; late message and return at the flip; crash on each side', flip_old_new_old),
    ('M4 a human stop during the flip aborts it and leaves the conversation where it was', stop_during_flip),
    ('J16 with an engine flip at the correction', j16_flip_at_the_correction),
])
