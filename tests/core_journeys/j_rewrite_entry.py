#!/usr/bin/env python3
"""The production entry of the new core (docs/core-rewrite-entry.md), end to
end with the real old engine (requirement 3 of SabioAstra's review before
#Rewrite is switched on).

Fixture: the release build of the old engine with two topics of the paired
human (tests/session_requests_io.py): Alpha (topic 7) plays the Integradora
and stays on the old engine; Beta (topic 8) plays #Rewrite and is owned by
the new core from the start (`daimon-engine-flag assign KEY new`), served by
daimon-entry with the reference adapter. The old engine is the only Telegram
poller; #Rewrite's replies go through a fake Bot API standing in for the
loopback relay.

Rows:
1. exchange: the Integradora asks #Rewrite (a session request of the old
   engine) and gets one reply; then #Rewrite consults the Integradora
   (a consultation of the new core) and gets one reply. Counted: what each
   harness received and what reached each promised destination.
2. lost receipt: the entry applies a consultation's answer and loses the
   ledger receipt; the redelivery finds the same return (one return, read
   once).
3. lost journal ack: a human message the entry applied is marked unapplied
   (the ack was lost) and the entry restarts: one original, answered once.
   The restart resumes the same native session; the seed was given once.
4. stop and resume with a return pending: #Rewrite consults the Integradora,
   the human stops #Rewrite, the Integradora answers: the return is
   suppressed (the ledger keeps it as evidence), never read, also after
   /resume; #Rewrite serves the next message.

usage: j_rewrite_entry.py <daimon-entry> <daimon-reference-adapter> <telecodex> <daimon-engine-flag>
"""
import json
import os
import pathlib
import sqlite3
import subprocess
import sys
import tempfile
import time

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
sys.path.insert(0, str(HERE))
from harness import FakeBot  # noqa: E402

ENTRY, ADAPTER, OLD, FLAG = (str(pathlib.Path(p).resolve()) for p in sys.argv[1:5])
SEED = 'Rewrite seed fixture: continue the migration from the verified state.'


def cli(*args):
    p = subprocess.run([FLAG, *map(str, args)], capture_output=True, text=True, timeout=20)
    assert p.returncode == 0, p.stdout + p.stderr
    return json.loads(p.stdout)


def wait(what, pred, timeout=40):
    deadline = time.time() + timeout
    while time.time() < deadline:
        v = pred()
        if v:
            return v
        time.sleep(0.1)
    raise AssertionError(f'timed out waiting for {what}')


def old_fixture():
    """The old engine with Alpha and Beta, whose turns for a consultation from
    the new core are recorded and answered by the test (not routed work)."""
    from session_requests_io import Sessions

    class Old(Sessions):
        def __init__(self, binary):
            self.consulted = []
            super().__init__(binary, control=True)

        def handle_extra_rpc(self, m, send):
            if m.get('method') == 'turn/start':
                text = '\n'.join(part.get('text', '') for part in m['params']['input'])
                if '[obligation ' in text:
                    thread = m['params']['threadId']
                    turn = f'consulted-{len(self.consulted) + 1}'
                    self.runs[thread] = turn
                    self.consulted.append((thread, turn, text))
                    send({'id': m['id'], 'result': {'turn': {'id': turn}}})
                    self.broadcast(thread, 'turn/started', {'turn': {'id': turn, 'status': 'inProgress'}})
                    return True
            return super().handle_extra_rpc(m, send)

        def reply(self, thread, turn, text):
            self.broadcast(thread, 'item/completed', {'turnId': turn, 'item': {
                'id': f'a-{turn}', 'type': 'agentMessage', 'phase': 'final_answer', 'text': text}})
            self.broadcast(thread, 'turn/completed', {'turn': {'id': turn, 'status': 'completed'}})

    return Old(OLD)


class Rig:
    def __init__(self):
        self.tmp = tempfile.TemporaryDirectory(prefix='core-rewrite-entry-')
        self.root = pathlib.Path(self.tmp.name)
        self.store = self.root / 'flag.sqlite'
        self.receipt_fails = self.root / 'receipt-fails'
        self.j = old_fixture()
        with open(self.j.config, 'a') as fh:
            fh.write(f'\n[engine_flag]\nstore = "{self.store}"\n')
        self.proc = None
        j = self.j
        j.prepare()
        j.admit('/self#Alpha Work on the selected task and consult Beta if useful.', topic=1)
        j.wait(lambda: j.instructions(7) and j.instructions(7)[0][1] == 'accepted')
        self.chat = j.row('SELECT chat_id FROM sessions WHERE thread_id=7')[0][0]
        self.alpha, self.rewrite = f'{self.chat}:7', f'{self.chat}:8'
        # #Rewrite belongs to the new core from its creation.
        assert cli(self.store, 'assign', self.rewrite, 'new')['engine'] == 'new'
        self.bot = FakeBot()
        (self.root / 'seed.md').write_text(SEED)
        self.config = {
            'dir': str(self.root / 'entry'),
            'adapter': {'program': ADAPTER, 'profile': 'journey', 'args': []},
            'conversation': {'id': self.rewrite, 'name': 'Rewrite', 'harness': 'reference',
                             'seed_file': str(self.root / 'seed.md')},
            'remote': [{'id': self.alpha}],
            'flag_store': str(self.store),
            'telegram': self.bot.api,
            'telegram_pacing_ms': 0,
            'status': '127.0.0.1:0',
            'ready_file': str(self.root / 'ready.json'),
            'human': '100', 'being': 'test-being', 'embodiment': 'test-body',
            'core': {'turn_deadline_ms': 20000, 'interrupt_grace_ms': 500, 'retry_backoff_ms': 400},
        }
        (self.root / 'entry.json').write_text(json.dumps(self.config))
        self.log = open(self.root / 'entry.log', 'ab')
        self.start()

    def start(self):
        ready = pathlib.Path(self.config['ready_file'])
        if ready.exists():
            ready.unlink()
        env = dict(os.environ, DAIMON_TEST_RECEIPT_FAILS=str(self.receipt_fails))
        self.proc = subprocess.Popen([ENTRY, str(self.root / 'entry.json')], stdout=self.log, stderr=self.log, env=env)
        wait('the entry is ready', lambda: ready.exists() and ready.read_text().strip() or self.proc.poll() is not None, 20)
        assert self.proc.poll() is None, self.tail()
        self.status = 'http://' + json.loads(ready.read_text())['status']

    def kill(self):
        if self.proc and self.proc.poll() is None:
            self.proc.kill()
            self.proc.wait(10)

    def tail(self):
        self.log.flush()
        return (self.root / 'entry.log').read_bytes()[-3000:].decode(errors='replace')

    def observe(self):
        import urllib.request
        with urllib.request.urlopen(self.status + '/v1/observe', timeout=10) as r:
            return json.loads(r.read())

    def originals(self, pred=lambda o: True):
        return [o for o in self.observe()['originals'] if pred(o)]

    def harness_read(self, needle):
        """How many inputs of the new core's harness carried the text."""
        n = 0
        for path in (self.root / 'entry' / 'adapter').glob('native-*.json'):
            rec = json.loads(path.read_text())
            n += sum(needle in (h.get('text') or '') for h in rec['history'])
        return n

    def native_records(self):
        return [json.loads(p.read_text()) for p in (self.root / 'entry' / 'adapter').glob('native-*.json')]

    def posts(self, needle):
        """Telegram messages the entry published in #Rewrite with the text."""
        with self.bot.lock:
            return [m for m in self.bot.sent if needle in m.get('text', '') and m.get('message_thread_id') == 8]

    def old_read(self, needle, thread='native-topic-7'):
        with self.j.lock:
            sent = [r['params'] for r in self.j.rpc if r.get('method') in ('turn/start', 'turn/steer')
                    and r['params'].get('threadId') == thread]
        return sum(needle in json.dumps(p) for p in sent)

    def events(self, key):
        return cli(self.store, 'obligations', key)

    def say(self, text):
        """A human Telegram message in #Rewrite (the old engine polls; it
        journals it for the new core)."""
        self.j.admit(text, topic=8)

    def consulted_turn(self, n):
        return wait(f'the Integradora took consultation {n}', lambda: len(self.j.consulted) >= n and self.j.consulted[n - 1])

    def close(self):
        self.kill()
        self.bot.close()
        self.j.close()
        self.tmp.cleanup()


def report(name, counts):
    print(json.dumps({'row': name, **counts}))


def exchange(x):
    j = x.j
    # 1a. The Integradora asks #Rewrite (old engine -> new core).
    m1 = f'rewrite-answer-{time.time_ns()}'
    parent = j.instructions(7)[0][0]
    ok, result = j.tool(7, 'session_request', {'parent_instruction': parent, 'request_id': f'r{time.time_ns()}',
                                               'selector': '/self#Beta',
                                               'text': f'Integradora asks Rewrite for the state. [fixture:reply={m1},declare=complete]'})
    assert ok, result
    request = result['request']['id']
    j.answer(7, 'Integradora waits for Rewrite.')
    wait('#Rewrite answered the request', lambda: x.originals(lambda o: (o.get('dedup') or '').startswith('instruction:')
                                                              and o['outcome'] == 'settled'))
    asked = x.originals(lambda o: (o.get('dedup') or '').startswith('instruction:'))
    assert len(asked) == 1 and asked[0]['author'] == {'kind': 'module', 'name': f'session_request {request} from Alpha ({x.alpha})'} \
        or asked[0]['author']['name'].startswith(f'session_request {request} from '), asked
    wait('the reply reached the Integradora', lambda: x.old_read(m1) >= 1, 60)
    events = [e for e in x.events(x.alpha) if e['obligation']['id'] == request]
    wait('its receipt', lambda: all(e['receipt'] for e in [e for e in x.events(x.alpha) if e['obligation']['id'] == request]))
    counts_a = {'rewrite_harness_read_request': x.harness_read('Integradora asks Rewrite for the state.'),
                'events': len(events), 'event_kinds': [e['kind'] for e in events],
                'integradora_harness_read_reply': x.old_read(m1),
                'rewrite_telegram_posts_of_reply': len(x.posts(m1))}
    assert counts_a['rewrite_harness_read_request'] == 1, counts_a
    assert counts_a['events'] == 1 and counts_a['event_kinds'] == ['completed'], counts_a
    assert counts_a['integradora_harness_read_reply'] == 1, counts_a
    assert counts_a['rewrite_telegram_posts_of_reply'] == 0, counts_a   # internal: never on a human surface
    j.answer(7, 'Integradora read the reply.')
    report('1a Integradora asks #Rewrite', counts_a)

    # 1b. #Rewrite consults the Integradora (new core -> old engine).
    q = f'question-{time.time_ns()}'
    m2 = f'integradora-answer-{time.time_ns()}'
    x.say(f'Ask the Integradora {q}. [fixture:consult={x.alpha}]')
    thread, turn, prompt = x.consulted_turn(1)
    assert q in prompt and thread == 'native-topic-7', prompt
    j.reply(thread, turn, f'The Integradora answers {m2}')
    wait('#Rewrite read the return', lambda: x.harness_read(m2) >= 1, 60)
    wait('#Rewrite published its answer', lambda: x.posts(m2), 30)
    time.sleep(2)
    consult = [e for e in x.events(x.rewrite) if e['obligation']['author'].get('kind') == 'consultation']
    counts_b = {'integradora_harness_read_question': x.old_read(q),
                'events': len(consult), 'receipts': [bool(e['receipt']) for e in consult],
                'rewrite_harness_read_return': x.harness_read(m2),
                'rewrite_telegram_posts_with_return': len(x.posts(m2)),
                'telegram_posts_in_rewrite': len(x.posts(''))}
    assert counts_b['integradora_harness_read_question'] == 1, counts_b
    assert counts_b['events'] == 1 and counts_b['receipts'] == [True], counts_b
    assert counts_b['rewrite_harness_read_return'] == 1, counts_b
    assert counts_b['rewrite_telegram_posts_with_return'] == 1, counts_b
    report('1b #Rewrite consults the Integradora', counts_b)


def lost_receipt(x):
    j = x.j
    q = f'question-{time.time_ns()}'
    m = f'integradora-late-{time.time_ns()}'
    before = len(j.consulted)
    x.say(f'Ask the Integradora {q}. [fixture:consult={x.alpha}]')
    thread, turn, _ = x.consulted_turn(before + 1)
    x.receipt_fails.touch()
    j.reply(thread, turn, f'The Integradora answers {m}')
    wait('the return was applied with its receipt lost', lambda: x.harness_read(m) >= 1, 60)
    pending = [e for e in x.events(x.rewrite) if m in json.dumps(e['body'])]
    assert len(pending) == 1 and pending[0]['receipt'] is None, pending
    x.receipt_fails.unlink()
    wait('the redelivery recorded the receipt', lambda: all(e['receipt'] for e in x.events(x.rewrite) if m in json.dumps(e['body'])))
    time.sleep(2)
    event = [e for e in x.events(x.rewrite) if m in json.dumps(e['body'])][0]
    returns = x.originals(lambda o: m in o['text'])
    counts = {'returns': len(returns), 'receipt_is_the_return': event['receipt'] == returns[0]['id'],
              'rewrite_harness_read_return': x.harness_read(m), 'telegram_posts': len(x.posts(m))}
    assert counts == {'returns': 1, 'receipt_is_the_return': True, 'rewrite_harness_read_return': 1, 'telegram_posts': 1}, counts
    report('2 lost ledger receipt, redelivered', counts)


def lost_ack(x):
    before = x.observe()['conversations']
    native = next(c['native_session'] for c in before if c['id'] == x.rewrite)
    text = f'literal human message {time.time_ns()}'
    x.say(text)
    wait('#Rewrite answered it', lambda: x.posts(text))
    with sqlite3.connect(x.store) as db:
        seqs = [s for s, p in db.execute("SELECT seq, payload FROM journal WHERE conversation=?", (x.rewrite,)) if text in p]
        assert len(seqs) == 1, seqs
        db.execute('UPDATE journal SET applied=0 WHERE seq=?', (seqs[0],))   # the ack was lost
    x.kill()
    x.start()
    wait('the item is applied again', lambda: sqlite3.connect(x.store).execute(
        'SELECT applied FROM journal WHERE seq=?', (seqs[0],)).fetchone()[0] == 1, 30)
    after_text = f'after restart {time.time_ns()}'
    x.say(after_text)
    wait('#Rewrite answered after the restart', lambda: x.posts(after_text))
    time.sleep(1)
    conv = next(c for c in x.observe()['conversations'] if c['id'] == x.rewrite)
    originals = x.originals(lambda o: o['text'] == text)
    after = x.originals(lambda o: o['text'] == after_text)
    seeds = [r for r in x.native_records() if r.get('seed')]
    counts = {'originals': len(originals), 'harness_read': x.harness_read(text), 'telegram_answers': len(x.posts(text)),
              'same_native_session': conv['native_session'] == native,
              'next_message_literal_human': len(after) == 1 and after[0]['author'] == {'kind': 'human', 'id': '100'},
              'seeded_sessions': len(seeds), 'seed_given': bool(seeds) and SEED in seeds[0]['seed']}
    assert counts == {'originals': 1, 'harness_read': 1, 'telegram_answers': 1, 'same_native_session': True,
                      'next_message_literal_human': True, 'seeded_sessions': 1, 'seed_given': True}, counts
    report('3 lost journal ack, restart', counts)


def stop_with_return_pending(x):
    j = x.j
    q = f'question-{time.time_ns()}'
    m = f'integradora-after-stop-{time.time_ns()}'
    before = len(j.consulted)
    x.say(f'Ask the Integradora {q}. [fixture:consult={x.alpha}]')
    thread, turn, _ = x.consulted_turn(before + 1)
    obligation = [e for e in cli(x.store, 'obligations', x.rewrite)]  # events so far
    x.say('/stop')
    wait('#Rewrite stopped', lambda: any(c['stopped'] for c in x.observe()['conversations'] if c['id'] == x.rewrite))
    with sqlite3.connect(x.store) as db:
        states = db.execute("SELECT state FROM obligations WHERE requester=? AND author LIKE '%consultation%'"
                            " ORDER BY created_at DESC LIMIT 1", (x.rewrite,)).fetchall()
    assert states == [('withdrawn',)], states
    j.reply(thread, turn, f'The Integradora answers {m}')
    wait('the answer is in the ledger and receipted as suppressed', lambda: [
        e for e in x.events(x.rewrite) if m in json.dumps(e['body']) and (e['receipt'] or '').startswith('suppressed:')])
    x.say('/resume')
    wait('#Rewrite resumed', lambda: not any(c['stopped'] for c in x.observe()['conversations'] if c['id'] == x.rewrite))
    nxt = f'served after resume {time.time_ns()}'
    x.say(nxt)
    wait('#Rewrite serves again', lambda: x.posts(nxt))
    time.sleep(2)
    event = [e for e in x.events(x.rewrite) if m in json.dumps(e['body'])]
    counts = {'events': len(event), 'receipt': event[0]['receipt'], 'rewrite_harness_read_return': x.harness_read(m),
              'telegram_posts_with_return': len(x.posts(m)), 'served_after_resume': len(x.posts(nxt)),
              'events_before_stop': len(obligation)}
    assert counts['events'] == 1 and counts['rewrite_harness_read_return'] == 0, counts
    assert counts['telegram_posts_with_return'] == 0 and counts['served_after_resume'] == 1, counts
    report('4 stop and resume with a return pending', counts)


def main():
    x = Rig()
    try:
        exchange(x)
        lost_receipt(x)
        lost_ack(x)
        stop_with_return_pending(x)
        owners = cli(x.store, 'owners')
        assert [k for k, _ in owners] == [x.rewrite], owners
        print('j_rewrite_entry: 4 rows passed')
    except BaseException:
        print(x.tail())
        raise
    finally:
        x.close()


if __name__ == '__main__':
    main()
