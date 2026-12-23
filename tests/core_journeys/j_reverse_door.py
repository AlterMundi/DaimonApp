#!/usr/bin/env python3
"""The reverse door (#1728), end to end with the real old engine: a topic of
the new core asks another session by its ordinary selector. With
`ask_outside` in the entry's configuration, each consultation for a
conversation the core does not serve is a request in the shared ledger,
published after the core commits it; the old Gateway takes it on its
pass through its own session_request, and the answer returns through the
obligation ledger as the consultation's return. A Stop withdraws the
request in the ledger, taken or not.

The fixture is j_rewrite_entry's: Alpha (topic 7) on the old engine, #Rewrite
(topic 8) served by daimon-entry with the reference adapter, with its door.

R1. #Rewrite asks Alpha, a topic of the old engine's own native threads: one
   request there, one obligation in the ledger naming the consultation, one
   answer, read once by #Rewrite as the consultation's return.
R2. The Gateway cannot admit it (its store refuses the write): the request
   waits in the ledger, also across a restart of the entry, and goes by
   itself once the store is back: one request there, one answer.
R3. #Rewrite is down when the answer is ready: it reads it once when back.
R4. A Stop while the answer is pending withdraws the request: the answer is
   kept in the ledger and never read, also after /resume.
R8. #Rewrite withdraws one request by itself, with no Stop: while Alpha works
   on it (Alpha finishes; the answer is kept and never read), and after an
   answer that did not say it was the end. The old engine's own request is
   withdrawn too, so it holds back no move of Alpha; a fresh one is answered.
R9. The same while the request waits in the old engine, behind a turn of a
   portable Alpha that nothing can steer: Alpha is never given it, and a
   fresh one is answered.
R5. The Gateway refuses (no topic of that name; #Rewrite itself): #Rewrite
   reads the refusal, which is final.
R6. Alpha served by a portable session: one request, one answer.
R7. Alpha moves to the new core too, with its own entry, and asks #Rewrite:
   through #Rewrite's door, the request is Alpha's (never the human's) on the
   human original, and its answer returns to Alpha's consultation once.
N1. Delta, a conversation born on the new core (it never had a session in
   the old engine), asks Alpha by its whole title, "Alpha Stash": the
   request waits while the Gateway cannot admit it, the store held
   no session of Delta's, and once it admits again the request
   goes, one, and its answer returns to Delta's consultation once
   (BrainStorm, 2026-12-20: "Interaction target is not an owned bound
   session"; Ratios: 0 topics match "Wiggle Stash").
N2. Echo, another conversation born on the new core (#1917): a stranger's
   message makes no session; the paired human's first message makes one, the
   inert anchor of N1, bound to the human, and Echo's answer is in the
   app's stream under it; a second message makes no other, and the Gateway
   runs nothing for it.
L1. Late: the request is held across the deadline (restarts on both sides
   of the notice); it goes once the Gateway admits again, and the answer is
   the consultation's return: past the check date it stayed open (ADR 0011).
S1. A request held before the Gateway admits it, then a Stop, the deadline
   and the release: the stopped work never starts, also after /resume; a
   fresh request after /resume is answered (review r2, first reproduction).
S2. The ledger refuses the obligation after the Gateway admitted it, then a
   Stop, the deadline, the stalled-queue recovery and the ledger back: the
   stopped work never starts; a fresh request after /resume is answered
   (review r2, second reproduction).
L3. A Stop after the notice: the answer of the running helper is kept and
   never read, across /resume and a restart; a fresh request is answered.
E. A refusal held past the deadline is one result (review r3).
C1-C3, K, A (review r3): only a committed consultation is published (the
   core cannot commit it: nothing reaches the ledger or Alpha); committed and
   published after a restart; a Stop before publication holds across a
   restart and /resume; a key held by another request refuses it; a lost
   closing of a refusal delivers it again under the same receipt.
G, S3, K2, K3, B (review r4): a configured topic with no session is refused;
   a Stop whose core commit fails holds publication back, whichever fault
   clears first and across a restart; another request's refusal or answer
   under the key never reaches this consultation; an unwritten publication
   does not hold an answer through the door.
O, W (review r5): the Gateway hands a request on, and the asker reads a
   refusal, only behind the asker's journal: a Stop journaled while Alpha's
   entry is down, whichever entry comes back first, and a Stop whose
   withdrawal fails.
Every consultation of the reference adapter is private: no bot of either
engine posts its question (R1, R2, R7).

usage: j_reverse_door.py <daimon-entry> <daimon-reference-adapter> <telecodex> <daimon-engine-flag>
"""
import json
import os
import pathlib
import sqlite3
import sys
import time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import j_rewrite_entry as base  # noqa: E402
from j_rewrite_entry import cli, old_turns, report, wait  # noqa: E402


def gateway_on(x, deadline=None):
    """The entry asks through the old Gateway."""
    x.kill()
    x.config['ask_outside'] = True
    if deadline:
        x.config['core']['consultation_deadline_ms'] = deadline
    (x.root / 'entry.json').write_text(json.dumps(x.config))
    x.start()


def consultations(x, marker):
    return [c for c in x.observe()['consultations'] if marker in c['question']]


def obligations(x, cid, requester=None):
    """The ledger's requests for a consultation (its id is the asking core's)."""
    with sqlite3.connect(x.store) as db:
        return db.execute("SELECT id, state FROM obligations"
                          " WHERE json_extract(author, '$.consultation') = ? AND requester = ?",
                          (cid, requester or x.rewrite)).fetchall()


def requests(x, cid):
    """The state of the ledger's request for a consultation."""
    with sqlite3.connect(x.store) as db:
        return [s for (s,) in db.execute('SELECT state FROM requests WHERE consultation = ? AND requester = ?',
                                         (cid, x.rewrite))]


def trigger(path, name, sql=None):
    """A fault in a store: the trigger `sql`, or none."""
    with sqlite3.connect(path, timeout=20) as db:
        db.execute(f'DROP TRIGGER IF EXISTS {name}')
        if sql:
            db.execute(f"CREATE TRIGGER {name} {sql} BEGIN SELECT RAISE(ABORT, 'held for the test'); END")


def held(x, on):
    """The Gateway cannot admit a request: its store refuses the write."""
    trigger(x.j.root / 'state.sqlite', 'held', on and 'BEFORE INSERT ON interaction_session_requests')


def old_requests(x, cid):
    with sqlite3.connect(x.j.root / 'state.sqlite', timeout=20) as db:
        return db.execute("SELECT phase, json_extract(doc, '$.target_instruction') FROM interaction_session_requests"
                          ' WHERE doc LIKE ?', (f'%"{cid}"%',)).fetchall()


def stopped(x, on):
    x.say('/stop' if on else '/resume')
    wait('#Rewrite stopped' if on else '#Rewrite resumed', lambda: on == any(
        v['stopped'] for v in x.observe()['conversations'] if v['id'] == x.rewrite))


def checked(x, c):
    """The check date of a consultation nobody stopped: whoever asked is told,
    and it stays open for the answer (ADR 0011)."""
    first = wait('the asker was told at the check date', lambda: x.originals(
        lambda o: o.get('dedup') == f'check:{c["id"]}:1'), 30)
    [now] = [v for v in x.observe()['consultations'] if v['id'] == c['id']]
    assert now['state']['state'] == 'open', now
    return len(first)


def expired(x, marker):
    return wait('the consultation expired', lambda: [
        c for c in consultations(x, marker) if 'expired' in json.dumps(c['state'])], 30)


def notice(x, marker):
    """What the asker was told when its consultation ended unanswered."""
    [c] = expired(x, marker)
    return [o['text'] for o in x.originals(lambda o: o['id'] == c['state']['original'])]


def answered_after_resume(x):
    """The positive control: a fresh request is answered and read."""
    m = f'reverse-fresh-{time.time_ns()}'
    c = ask(x, m)
    alpha_answers(x, c['id'], m, f'Alpha answers {m}')
    wait('#Rewrite read the fresh answer', lambda: x.harness_read(f'Alpha answers {m}'), 60)
    return x.harness_read(f'Alpha answers {m}')


def at_rest(x):
    """#Rewrite works on nothing, and its goal, if any, waits: a message now
    gets a turn of its own. One that comes during a turn is read by that turn,
    and the reference adapter follows no directive in it."""
    def rests():
        view = x.observe()
        return not (any(t['state'] in ('preparing', 'running', 'recovering') for t in view['turns'])
                    or any(o['outcome'] in ('queued', 'submitting') for o in view['originals'])
                    or any(g['status'] == 'active' and not (g.get('waiting') or g.get('braked')) for g in view['goals']))
    wait('#Rewrite is at rest', rests)


def ask(x, marker, to='Alpha'):
    at_rest(x)
    x.say(f'{marker} [fixture:consult={to}]')
    return wait('#Rewrite opened its consultation', lambda: consultations(x, marker), 40)[0]


def alpha_answers(x, cid, marker, text, meanwhile=lambda: None, requester=None, declares=True):
    """Alpha's turn took the request (a new turn or a steer of the running
    one) and answers it, declaring that request, and only it, complete, or
    (`declares`: False) saying nothing of it."""
    wait('Alpha took the request', lambda: x.old_read(marker) >= 1, 60)
    meanwhile()
    [(obligation, _)] = obligations(x, cid, requester)
    with sqlite3.connect(x.store) as db:
        [(instruction,)] = db.execute('SELECT instruction FROM obligations WHERE id = ?', (obligation,)).fetchall()
    # Alpha's own record names the request by its instruction.
    claim = {'requests': [instruction], 'covered': [instruction], 'completed': [instruction]}
    thread = 'native-topic-7'
    turn = x.j.runs[thread]
    x.j.broadcast(thread, 'item/completed', {'turnId': turn, 'item': {
        'id': f'answer-{cid}', 'type': 'agentMessage', 'phase': 'final_answer',
        'text': text + ('\n<daimon-result>' + json.dumps(claim) + '</daimon-result>' if declares else '')}})
    x.j.broadcast(thread, 'turn/completed', {'turn': {'id': turn, 'status': 'completed'}})


def came_back(x, c, originals, said, receipt=True):
    """The answer `said` came back for a consultation: its last return is an
    original of the asker (`originals`) with those words, the ledger's receipt
    names it, and it is an answer: a progress report or a block is not. A
    plain answer leaves the commission open until a report closes it (ADR
    0011). `receipt`: False for what the entry refused by itself."""
    m = c.get('commission') or {}
    last = (m.get('returns') or [c['state'].get('original')])[-1]
    if not last or m.get('state', 'done') not in ('answered', 'done', 'declined'):
        return False
    if not any(o['id'] == last and said in o['text'] for o in originals):
        return False
    with sqlite3.connect(x.store, timeout=20) as db:
        # Each core numbers its own originals: the receipt is the asker's.
        named = db.execute('SELECT 1 FROM obligation_events e JOIN obligations o ON o.id = e.obligation'
                           ' WHERE e.receipt = ?1 AND o.requester = ?2'
                           ' UNION ALL SELECT 1 FROM requests WHERE receipt = ?1 AND requester = ?2',
                           (last, c['from'])).fetchall()
    return len(named) == (1 if receipt else 0)


def returned(x, marker, said=None, receipt=True):
    said = said or f'Alpha answers {marker}'
    return [c for c in consultations(x, marker) if came_back(x, c, x.originals(), said, receipt)]


REFUSED = 'The Gateway refused the request to '
NOT_ASKED = 'Not asked: another request holds '


def shown(x, marker):
    """Posts of either engine's bot, in any topic, that show the question
    (the reference harness's own replies quote what it read)."""
    posts = [m.get('text', '') for m in list(x.bot.sent)] + [m.get('text', '') for m, _ in list(x.j.messages)]
    return [p for p in posts if marker in p and not p.startswith('Reply:')]


def native(x):
    """R1, R3, R4: Alpha on its native thread."""
    j = x.j
    m = f'reverse-ask-{time.time_ns()}'
    c = ask(x, m)
    alpha_answers(x, c['id'], m, f'Alpha answers {m}')
    wait('#Rewrite read the answer', lambda: x.harness_read(f'Alpha answers {m}'), 60)
    time.sleep(2)
    counts = {'requests_in_alpha': x.old_read(m), 'obligations': [s for _, s in obligations(x, c['id'])],
              'returned': len(returned(x, m)), 'read': x.harness_read(f'Alpha answers {m}'),
              'private_question_posted': len(shown(x, m))}
    assert counts == {'requests_in_alpha': 1, 'obligations': ['returned'], 'returned': 1, 'read': 1,
                      'private_question_posted': 0}, counts
    report('R1 #Rewrite asks a native topic: one request, one answer read once', counts)

    # R3. #Rewrite is down when the answer is ready.
    m = f'reverse-down-{time.time_ns()}'
    c = ask(x, m)
    alpha_answers(x, c['id'], m, f'Alpha answers {m}', meanwhile=x.kill)
    wait('the answer is in the ledger', lambda: [e for e in x.events(x.rewrite) if m in json.dumps(e['body'])])
    x.start()
    wait('#Rewrite read the answer', lambda: x.harness_read(f'Alpha answers {m}'), 60)
    time.sleep(2)
    counts = {'returned': len(returned(x, m)), 'read': x.harness_read(f'Alpha answers {m}')}
    assert counts == {'returned': 1, 'read': 1}, counts
    report('R3 #Rewrite is down when the answer is ready: read once when back', counts)

    # R4. A Stop while the answer is pending.
    m = f'reverse-stop-{time.time_ns()}'
    c = ask(x, m)

    def stop():
        x.say('/stop')
        wait('#Rewrite stopped', lambda: any(v['stopped'] for v in x.observe()['conversations'] if v['id'] == x.rewrite))
        wait('the request is withdrawn', lambda: [s for _, s in obligations(x, c['id'])] == ['withdrawn'])
    alpha_answers(x, c['id'], m, f'Alpha answers {m}', meanwhile=stop)
    wait('the answer is kept, not read', lambda: [
        e for e in x.events(x.rewrite) if m in json.dumps(e['body']) and (e['receipt'] or '').startswith('suppressed:')])
    x.say('/resume')
    wait('#Rewrite resumed', lambda: not any(v['stopped'] for v in x.observe()['conversations'] if v['id'] == x.rewrite))
    time.sleep(3)
    counts = {'read': x.harness_read(f'Alpha answers {m}'), 'returned': len(returned(x, m))}
    assert counts == {'read': 0, 'returned': 0}, counts
    report('R4 a Stop while the answer is pending: kept, never read', counts)


def withdraw(x, c):
    at_rest(x)
    x.say(f'No need of commission {c["id"]}, which is still open [fixture:report=declined:not needed]')
    wait('the request is withdrawn', lambda: requests(x, c['id']) == ['withdrawn']
         and [s for _, s in obligations(x, c['id'])] == ['withdrawn'], 30)
    wait("the old engine's request too", lambda: [p for p, _ in old_requests(x, c['id'])] == ['withdrawn'], 30)


def withdrawn(x):
    """R8: the conversation that asked withdraws its own request."""
    m = f'reverse-withdrawn-{time.time_ns()}'
    c = ask(x, m)
    alpha_answers(x, c['id'], m, f'Alpha answers {m}', meanwhile=lambda: withdraw(x, c))
    wait('the answer is kept, not read', lambda: [
        e for e in x.events(x.rewrite) if m in json.dumps(e['body']) and (e['receipt'] or '').startswith('suppressed:')], 30)

    late = f'reverse-unconfirmed-{time.time_ns()}'
    c = ask(x, late)
    alpha_answers(x, c['id'], late, f'Alpha answers {late}', declares=False)
    wait('#Rewrite read the answer', lambda: x.harness_read(f'Alpha answers {late}'), 60)
    before = [s for _, s in obligations(x, c['id'])] + [p for p, _ in old_requests(x, c['id'])]
    withdraw(x, c)
    time.sleep(3)
    counts = {'read': x.harness_read(f'Alpha answers {m}'), 'returned': len(returned(x, m)),
              'open_after_an_unconfirmed_answer': before, 'stopped': any(v['stopped'] for v in x.observe()['conversations'])}
    assert counts == {'read': 0, 'returned': 0, 'open_after_an_unconfirmed_answer': ['open', 'requested'],
                      'stopped': False}, counts
    counts['fresh_read'] = answered_after_resume(x)
    assert counts['fresh_read'] == 1, counts
    report('R8 the asker withdraws its request by itself: the late answer is never read, the old engine lets go', counts)


def gateway_down(x):
    """R2: the Gateway's store refuses the admission, then takes it."""
    held(x, True)
    m = f'reverse-held-{time.time_ns()}'
    c = ask(x, m)
    time.sleep(3)  # passes, each of which finds it held
    waiting = requests(x, c['id'])
    x.kill()
    x.start()
    time.sleep(2)
    held(x, False)
    alpha_answers(x, c['id'], m, f'Alpha answers {m}')
    wait('#Rewrite read the answer', lambda: x.harness_read(f'Alpha answers {m}'), 60)
    time.sleep(2)
    counts = {'while_held': waiting, 'requests_in_alpha': x.old_read(m), 'request': requests(x, c['id']),
              'obligations': len(obligations(x, c['id'])), 'read': x.harness_read(f'Alpha answers {m}'),
              'private_question_posted': len(shown(x, m))}
    assert counts == {'while_held': ['pending'], 'requests_in_alpha': 1, 'request': ['taken'], 'obligations': 1,
                      'read': 1, 'private_question_posted': 0}, counts
    report('R2 the Gateway cannot admit it: it waits in the ledger, and goes by itself after', counts)


def refused(x):
    """R5: no topic of that name, and #Rewrite itself (Beta): each refusal
    is the return, final, never sent again."""
    counts = {}
    for to in ('Nobody', 'Beta'):
        m = f'reverse-refused-{time.time_ns()}'
        c = ask(x, m, to=to)
        wait('#Rewrite read the refusal', lambda: x.harness_read(f'The Gateway refused the request to {to}'), 40)
        time.sleep(3)
        counts[to] = {'returned': len(returned(x, m, REFUSED + to)), 'obligations': len(obligations(x, c['id'])),
                      'request': requests(x, c['id'])}
    once = {'returned': 1, 'obligations': 0, 'request': ['closed']}
    assert counts == {'Nobody': once, 'Beta': once}, counts
    report('R5 the Gateway refuses (no such topic, itself): the refusal is the return', counts)

    # G. A configured topic with no session: a decided refusal (review r4).
    j = x.j
    j.process.kill()
    j.process.wait(10)
    j.process = None
    with open(j.config, 'a') as fh:
        fh.write('\n[[interaction.targets]]\nname="Gamma"\ntopic_id=9\n')
    j.start()
    time.sleep(3)
    m = f'reverse-sessionless-{time.time_ns()}'
    c = ask(x, m, to='Gamma')
    wait('#Rewrite read the refusal', lambda: x.harness_read('The Gateway refused the request to Gamma'), 40)
    time.sleep(3)
    counts = {'returned': len(returned(x, m, REFUSED + 'Gamma')), 'request': requests(x, c['id']), 'old_requests': old_requests(x, c['id']),
              'no_session': x.harness_read('That topic has no session here yet')}
    assert counts == {'returned': 1, 'request': ['closed'], 'old_requests': [], 'no_session': 1}, counts
    report('G a configured topic with no session: refused, never pending', counts)


def portable(x):
    """R6: Alpha served by a portable session."""
    from portable_session_fixture import make_portable  # outside the harness-free journeys
    j = x.j
    j.process.kill()
    j.process.wait(10)
    j.process = None
    log = make_portable(j, 'Alpha', 7, x.root)
    j.start()
    time.sleep(3)
    m = f'reverse-portable-{time.time_ns()}'
    before = x.harness_read('Alpha read the return.')
    c = ask(x, m)
    wait('the portable session got the request', lambda: log.exists() and m in log.read_text(), 60)
    wait('#Rewrite read the answer', lambda: x.harness_read('Alpha read the return.') > before, 60)
    time.sleep(2)
    counts = {'requests_in_alpha': sum(m in line for line in log.read_text().splitlines()),
              'read': x.harness_read('Alpha read the return.') - before,
              'returned': len(returned(x, m, 'Alpha read the return.')),
              'obligations': len(obligations(x, c['id']))}
    assert counts == {'requests_in_alpha': 1, 'read': 1, 'returned': 1, 'obligations': 1}, counts
    report('R6 #Rewrite asks a portable topic: one request, one answer', counts)


def waiting(x):
    """R9: withdrawn while it waits behind a turn of the old engine (the portable Alpha of R6)."""
    j, log, go = x.j, x.root / 'portable-7.jsonl', x.root / 'portable-7.jsonl.go'
    m, busy = f'reverse-waiting-{time.time_ns()}', f'alpha-busy-{time.time_ns()}'
    go.unlink(missing_ok=True)
    j.admit(f'{busy} fixture-worker-waits', topic=7)
    wait('Alpha is at work', lambda: busy in log.read_text(), 60)
    c = ask(x, m)

    def phase():
        return [p for i, p, *_ in j.instructions(7) if i in {t for _, t in old_requests(x, c['id'])}]
    wait('its request waits behind that turn', lambda: phase() == ['queued'], 60)
    withdraw(x, c)
    go.touch()
    n = f'reverse-after-waiting-{time.time_ns()}'
    fresh = ask(x, n)
    wait('Alpha is given a fresh request', lambda: n in log.read_text(), 60)
    wait('#Rewrite read its answer', lambda: returned(x, n, 'Alpha read the return.'), 60)
    time.sleep(3)
    counts = {'given_to_alpha': m in log.read_text(), 'returned': len(returned(x, m, 'Alpha read the return.')),
              'obligation': [s for _, s in obligations(x, c['id'])], 'fresh': len(obligations(x, fresh['id']))}
    assert counts == {'given_to_alpha': False, 'returned': 0, 'obligation': ['withdrawn'], 'fresh': 1}, (counts, phase())
    report('R9 withdrawn while it waits behind a turn of the old engine: it never runs there', counts)


def alpha_entry(x, key=None, name='Alpha', **extra):
    """Alpha's own entry, once Alpha moved to the new core (or another
    conversation's of the new core): its process and its observation."""
    import subprocess
    import urllib.request
    low = name.lower()
    config = dict(x.config, dir=str(x.root / f'{low}-entry'), ready_file=str(x.root / f'{low}-ready.json'),
                  conversation={'id': key or x.alpha, 'name': name, 'harness': 'reference'}, **extra)
    config.pop('door', None)
    (x.root / f'{low}.json').write_text(json.dumps(config))
    ready = pathlib.Path(config['ready_file'])
    ready.unlink(missing_ok=True)
    proc = subprocess.Popen([base.ENTRY, str(x.root / f'{low}.json')], stdout=x.log, stderr=x.log)
    wait(f'{name}\'s entry is ready', lambda: ready.exists() and ready.read_text().strip(), 20)
    status = 'http://' + json.loads(ready.read_text())['status']

    def observe():
        with urllib.request.urlopen(status + '/v1/observe', timeout=10) as r:
            return json.loads(r.read())
    return proc, observe


def down(proc):
    proc.kill()
    proc.wait(10)


def moved(x):
    """R7: Alpha moves to the new core and asks #Rewrite through its door."""
    assert cli(x.store, 'assign', x.alpha, 'new')['engine'] == 'new'
    proc, observe = alpha_entry(x)
    try:
        m = f'reverse-moved-{time.time_ns()}'
        x.j.admit(f'{m} [fixture:consult=Beta]', topic=7)
        wait('#Rewrite got the request', lambda: x.originals(lambda o: m in o['text']), 60)
        [original] = x.originals(lambda o: m in o['text'])
        def answered(c):  # the reference harness answers with what it read
            return came_back(x, c, observe()['originals'], m)
        wait('the answer returned to Alpha', lambda: [c for c in observe()['consultations']
                                                     if m in c['question'] and answered(c)], 60)
        time.sleep(2)
        [c] = [c for c in observe()['consultations'] if m in c['question']]
        author = original['author']
        counts = {'author': (author['kind'], author['id']), 'parent': bool(author.get('parent')),
                  'originals_in_rewrite': len(x.originals(lambda o: m in o['text'])),
                  'obligations': len(obligations(x, c['id'], x.alpha)), 'returned': answered(c),
                  'private_question_posted': [p[:60] for p in shown(x, m) if not p.startswith(m)]}
        assert counts == {'author': ('session', x.alpha), 'parent': True, 'originals_in_rewrite': 1,
                          'obligations': 1, 'returned': True, 'private_question_posted': []}, counts
        report('R7 a moved topic asks another through its door: the session asks, one answer', counts)
    finally:
        down(proc)


def born_new(x):
    """N1: a conversation born on the new core asks an old topic by its
    whole title."""
    delta = f'{x.chat}:12'
    # The fixture's routed worker checks where a request came from.
    x.j.routed_source_topics = (*x.j.routed_source_topics, 12)
    assert cli(x.store, 'assign', delta, 'new')['engine'] == 'new'
    old_store = x.j.root / 'state.sqlite'

    def sessions_of(thread):
        with sqlite3.connect(old_store, timeout=20) as db:
            return db.execute('SELECT codex_thread_id, force_fresh_thread FROM sessions WHERE thread_id = ?',
                              (thread,)).fetchall()
    with sqlite3.connect(old_store, timeout=20) as db:
        db.execute("UPDATE sessions SET session_title = 'Alpha Stash' WHERE thread_id = 7")
    proc, observe = alpha_entry(x, delta, 'Delta')
    try:
        def delta_asked(marker):
            return [c for c in observe()['consultations'] if marker in c['question']]

        def delta_requests(cid):
            with sqlite3.connect(x.store) as db:
                return [s for (s,) in db.execute('SELECT state FROM requests WHERE consultation = ? AND requester = ?',
                                                 (cid, delta))]
        # Held: the Gateway cannot write Delta's anchor, neither for its
        # message (#1917) nor for its request.
        trigger(old_store, 'unanchored', 'BEFORE INSERT ON sessions WHEN NEW.thread_id = 12')
        m = f'reverse-born-{time.time_ns()}'
        x.j.admit(f'{m} [fixture:consult=Alpha Stash]', topic=12)
        [c] = wait('Delta opened its consultation', lambda: delta_asked(m), 60)
        wait('the request is in the ledger', lambda: delta_requests(c['id']), 30)
        time.sleep(3)  # passes, each of which finds it held
        while_held = {'request': delta_requests(c['id']), 'delta_sessions': sessions_of(12)}
        trigger(old_store, 'unanchored')
        alpha_answers(x, c['id'], m, f'Alpha answers {m}', requester=delta)
        def answered(d):
            return came_back(x, d, observe()['originals'], f'Alpha answers {m}')
        wait('the answer returned to Delta', lambda: [d for d in delta_asked(m) if answered(d)], 60)
        time.sleep(2)
        [c] = delta_asked(m)
        counts = {'while_held': while_held, 'requests_in_alpha': x.old_read(m), 'request': delta_requests(c['id']),
                  'obligations': len(obligations(x, c['id'], delta)), 'returned': answered(c),
                  'delta_sessions': sessions_of(12), 'private_question_posted': len(shown(x, m))}
        assert counts == {'while_held': {'request': ['pending'], 'delta_sessions': []}, 'requests_in_alpha': 1,
                          'request': ['taken'], 'obligations': 1, 'returned': True, 'delta_sessions': [(None, 1)],
                          'private_question_posted': 0}, counts
        report('N1 a conversation born on the new core asks an old topic by its title: one request, one answer',
               counts)
    finally:
        down(proc)


def app_session(x):
    """N2 (#1917): a conversation born on the new core shows in the app."""
    echo, old_store = f'{x.chat}:13', x.j.root / 'state.sqlite'
    assert cli(x.store, 'assign', echo, 'new')['engine'] == 'new'

    def rows(sql, *args):
        with sqlite3.connect(old_store, timeout=20) as db:
            return db.execute(sql, args).fetchall()

    def sessions():
        return rows('SELECT id, creator_user_id, codex_thread_id, force_fresh_thread FROM sessions WHERE thread_id = 13')

    def stream(marker, kind):
        return rows("SELECT session_id FROM integrator_stream WHERE source LIKE 'core_%' AND kind = ?"
                    ' AND instr(text, ?) > 0', kind, marker)

    def journaled(marker):
        return [e for e in cli(x.store, 'journal', echo) if marker in json.dumps(e)]
    proc, observe = alpha_entry(x, echo, 'Echo', app_stream={'store': str(old_store)})
    try:
        stranger, first, second = (f'app-{n}-{time.time_ns()}' for n in ('stranger', 'first', 'second'))
        x.j.admit(stranger, topic=13, user=999)
        wait('the stranger\'s message is journaled', lambda: journaled(stranger), 20)
        # Its turn over: a message that comes while it runs would join it, and
        # not get an answer of its own.
        wait('the stranger is answered', lambda: [
            o for o in observe()['originals'] if stranger in o['text'] and o['phase']['phase'] == 'answered'], 40)
        of_stranger = sessions()
        x.j.admit(f'{first} [fixture:reply=Echo answers {first}]', topic=13)
        wait('the first answer is in the app\'s stream', lambda: stream(f'Echo answers {first}', 'reply'), 60)
        once = sessions()
        x.j.admit(f'{second} [fixture:reply=Echo answers {second}]', topic=13)
        wait('the second answer is in the app\'s stream', lambda: stream(f'Echo answers {second}', 'reply'), 60)
        time.sleep(2)
        [(ident, creator, thread, fresh)] = sessions()
        counts = {'of_stranger': of_stranger, 'same_session': once == sessions(),
                  'session': (creator, thread, fresh),
                  'originals': [len(stream(m, 'original')) for m in (first, second)],
                  'replies': [len(stream(f'Echo answers {m}', 'reply')) for m in (first, second)],
                  'elsewhere': sum(row != (ident,) for m in (first, second) for kind in ('original', 'reply')
                                   for row in stream(m, kind)),
                  'old_turns': rows('SELECT count(*) FROM turns WHERE session_id = ?', ident)[0][0]}
        assert counts == {'of_stranger': [], 'same_session': True, 'session': (100, None, 1), 'originals': [1, 1],
                          'replies': [1, 1], 'elsewhere': 0, 'old_turns': 0}, counts
        report('N2 a conversation born on the new core shows in the app from its human\'s first message', counts)
    finally:
        down(proc)


def offline(x):
    """O1, O2 (review r5): Alpha (moved) asks #Rewrite while #Rewrite is
    down; Alpha's entry goes down and the human stops Alpha through the
    Gateway; then either entry comes back first. #Rewrite never reads the
    stopped question; a fresh one after /resume is answered."""
    def alphas(cid):
        with sqlite3.connect(x.store, timeout=20) as db:
            return [s for (s,) in db.execute('SELECT state FROM requests WHERE consultation = ? AND requester = ?',
                                             (cid, x.alpha))]
    for first in ('#Rewrite', 'Alpha'):
        proc, observe = alpha_entry(x)
        x.kill()
        m = f'reverse-offline-{time.time_ns()}'
        x.j.admit(f'{m} [fixture:consult=Beta]', topic=7)
        [c] = wait('Alpha asked', lambda: [c for c in observe()['consultations'] if m in c['question']], 40)
        wait('the Gateway took it', lambda: alphas(c['id']) == ['taken'], 30)
        down(proc)
        x.j.admit('/stop', topic=7)
        wait('the Stop is journaled', lambda: [e for e in cli(x.store, 'journal', x.alpha) if 'stop' in json.dumps(e)], 20)
        if first == '#Rewrite':
            x.start()
            time.sleep(6)
            proc, observe = alpha_entry(x)
        else:
            proc, observe = alpha_entry(x)
            time.sleep(3)
            x.start()
        wait('the request is withdrawn', lambda: alphas(c['id']) == ['withdrawn'], 30)
        time.sleep(4)
        read = len(x.originals(lambda o: m in o['text']))
        x.j.admit('/resume', topic=7)
        time.sleep(2)
        fresh = f'reverse-offline-fresh-{time.time_ns()}'
        x.j.admit(f'{fresh} [fixture:consult=Beta]', topic=7)
        wait('the fresh answer returned to Alpha', lambda: [c for c in observe()['consultations']
                                                           if fresh in c['question']
                                                           and came_back(x, c, observe()['originals'], fresh)], 60)
        counts = {'read': read, 'fresh_read': len(x.originals(lambda o: fresh in o['text']))}
        down(proc)
        assert counts == {'read': 0, 'fresh_read': 1}, counts
        report(f'O {first} back first after a Stop of the offline requester: never read; a fresh one is', counts)


def late(x):
    """L1, S1, S2, L3, with a deadline of eight seconds."""
    # L1. Held across the deadline; the entry restarts before and after the
    # notice.
    held(x, True)
    m = f'reverse-late-{time.time_ns()}'
    c = ask(x, m)
    x.kill()
    x.start()
    told = checked(x, c)
    x.kill()
    x.start()
    time.sleep(3)
    held(x, False)
    alpha_answers(x, c['id'], m, f'Alpha answers {m}')
    wait('#Rewrite read the late answer', lambda: x.harness_read(f'Alpha answers {m}'), 60)
    time.sleep(2)
    counts = {'told': told,
              'requests_in_alpha': x.old_read(m), 'read': x.harness_read(f'Alpha answers {m}'),
              'returned': len(returned(x, m))}
    assert counts == {'told': 1, 'requests_in_alpha': 1, 'read': 1, 'returned': 1}, counts
    report('L1 late, restarts before and after the notice: sent once admitted, read once', counts)

    # S1. Held before admission, then a Stop, the deadline and the release.
    held(x, True)
    m = f'reverse-stop-held-{time.time_ns()}'
    c = ask(x, m)
    time.sleep(1)
    stopped(x, True)
    wait('the request is withdrawn', lambda: requests(x, c['id']) == ['withdrawn'])
    expired(x, m)
    held(x, False)
    time.sleep(5)
    stopped(x, False)
    time.sleep(3)
    counts = {'requests_in_alpha': x.old_read(m), 'old_requests': len(old_requests(x, c['id'])),
              'obligations': len(obligations(x, c['id'])), 'request': requests(x, c['id']),
              'stop_notice': ['Unless a Stop' in t for t in notice(x, m)]}
    assert counts == {'requests_in_alpha': 0, 'old_requests': 0, 'obligations': 0, 'request': ['withdrawn'],
                      'stop_notice': [True]}, counts
    counts['fresh_read'] = answered_after_resume(x)
    assert counts['fresh_read'] == 1, counts
    report('S1 a held request, then a Stop: the stopped work never starts; a fresh one is answered', counts)

    # S2. The ledger refuses the obligation after the Gateway admitted it.
    trigger(x.store, 'refused', "BEFORE INSERT ON obligations WHEN json_extract(NEW.author, '$.consultation') IS NOT NULL")
    m = f'reverse-stop-admitted-{time.time_ns()}'
    c = ask(x, m)
    [(phase, instruction)] = wait('the Gateway admitted it', lambda: old_requests(x, c['id']), 30)
    stopped(x, True)
    wait('the request is withdrawn', lambda: requests(x, c['id']) == ['withdrawn'])
    expired(x, m)
    # The source is three minutes old: the stalled-queue recovery takes it.
    with sqlite3.connect(x.j.root / 'state.sqlite', timeout=20) as db:
        db.execute("UPDATE interaction_sources SET created_at = datetime('now', '-3 minutes')"
                   ' WHERE id = (SELECT input_id FROM interaction_instructions WHERE id = ?)', (instruction,))
    seen = f'stalled_queue_seen:{instruction}'
    wait('the recovery tried it', lambda: old_turns(x, 'SELECT 1 FROM bot_state WHERE key = ?', (seen,)), 90)
    trigger(x.store, 'refused')
    wait('the ledger took it withdrawn', lambda: [s for _, s in obligations(x, c['id'])] == ['withdrawn'], 30)
    time.sleep(5)
    stopped(x, False)
    time.sleep(3)
    counts = {'admitted_as': phase, 'requests_in_alpha': x.old_read(m),
              'obligations': [s for _, s in obligations(x, c['id'])],
              'old_request': [p for p, _ in old_requests(x, c['id'])]}
    assert counts == {'admitted_as': 'requested', 'requests_in_alpha': 0, 'obligations': ['withdrawn'],
                      'old_request': ['withdrawn']}, counts
    counts['fresh_read'] = answered_after_resume(x)
    assert counts['fresh_read'] == 1, counts
    report('S2 the obligation failed after admission, then a Stop and recovery: never starts', counts)

    # L3. A Stop after the notice: the running helper's answer is kept.
    m = f'reverse-late-kept-{time.time_ns()}'
    c = ask(x, m)

    def stop_after_notice():
        checked(x, c)
        stopped(x, True)
        wait('the request is withdrawn', lambda: [s for _, s in obligations(x, c['id'])] == ['withdrawn'])
    alpha_answers(x, c['id'], m, f'Alpha answers {m}', meanwhile=stop_after_notice)
    wait('the answer is kept, not read', lambda: [
        e for e in x.events(x.rewrite) if m in json.dumps(e['body']) and (e['receipt'] or '').startswith('suppressed:')])
    stopped(x, False)
    x.kill()
    x.start()
    time.sleep(3)
    counts = {'read': x.harness_read(f'Alpha answers {m}')}
    counts['fresh_read'] = answered_after_resume(x)
    assert counts == {'read': 0, 'fresh_read': 1}, counts
    report('L3 a Stop after the notice: the answer is kept, never read; a fresh one is answered', counts)

    # E. A refusal that comes after the deadline: one result.
    trigger(x.store, 'unrefused', "BEFORE UPDATE ON requests WHEN NEW.state = 'refused'")
    m = f'reverse-late-refusal-{time.time_ns()}'
    c = ask(x, m, to='Nobody')
    told = checked(x, c)
    trigger(x.store, 'unrefused')
    wait('the refusal is closed', lambda: requests(x, c['id']) == ['closed'], 30)
    x.kill()
    x.start()
    time.sleep(3)
    counts = {'told': told,
              'late_refusals': len(x.originals(lambda o: o.get('dedup') == f'refused:{c["id"]}')),
              'returned': len(returned(x, m, REFUSED + 'Nobody'))}
    assert counts == {'told': 1, 'late_refusals': 1, 'returned': 1}, counts
    report('E a refusal after the deadline: one result', counts)


def ledger_rows(x, needle):
    with sqlite3.connect(x.store, timeout=20) as db:
        return db.execute('SELECT consultation, state FROM requests WHERE body LIKE ?', (f'%{needle}%',)).fetchall()


def commits(x):
    """C1-C3, K, A: only a committed consultation is published, once, as
    one request; a Stop before publication holds across a restart and
    /resume; a refusal is closed only against its receipt."""
    core = x.root / 'entry' / 'core.sqlite'

    # I. An idle pass takes no admission (review r6).
    time.sleep(3)
    with sqlite3.connect(x.store, timeout=20) as db:
        db.executescript('CREATE TABLE counted(n); CREATE TRIGGER counting AFTER INSERT ON admissions'
                         ' BEGIN INSERT INTO counted VALUES(1); END;')
    time.sleep(3)
    with sqlite3.connect(x.store, timeout=20) as db:
        [(n,)] = db.execute('SELECT COUNT(*) FROM counted').fetchall()
        db.executescript('DROP TRIGGER counting; DROP TABLE counted;')
    assert n == 0, n
    report('I an idle pass takes no admission', {'admissions': n})

    # C1. The asking core cannot commit the consultation.
    trigger(core, 'rollback', "BEFORE INSERT ON docs WHEN NEW.kind = 'consultation'")
    m = f'reverse-rolled-back-{time.time_ns()}'
    x.say(f'{m} [fixture:consult=Alpha]')
    wait('#Rewrite read it', lambda: x.harness_read(m), 40)
    time.sleep(6)
    counts = {'consultations': len(consultations(x, m)), 'published': len(ledger_rows(x, m)),
              'requests_in_alpha': x.old_read(m)}
    assert counts == {'consultations': 0, 'published': 0, 'requests_in_alpha': 0}, counts
    trigger(core, 'rollback')
    x.kill()
    x.start()
    time.sleep(8)
    # A later attempt that commits is published, once; nothing else is.
    counts['after'] = (len(consultations(x, m)), len(ledger_rows(x, m)), x.old_read(m))
    assert counts['after'][0] == counts['after'][1] == counts['after'][2] <= 1, counts
    report('C1 the core cannot commit the consultation: nothing is published, nothing reaches Alpha', counts)

    # C2. Committed, not published yet (the ledger refuses the write); the
    # entry restarts before it is published.
    trigger(x.store, 'unpublished', 'BEFORE INSERT ON requests')
    m = f'reverse-unpublished-{time.time_ns()}'
    c = ask(x, m)
    x.kill()
    x.start()
    time.sleep(3)
    before = {'published': requests(x, c['id']), 'requests_in_alpha': x.old_read(m)}
    trigger(x.store, 'unpublished')
    alpha_answers(x, c['id'], m, f'Alpha answers {m}')
    wait('#Rewrite read the answer', lambda: x.harness_read(f'Alpha answers {m}'), 60)
    time.sleep(2)
    counts = {'before': before, 'request': requests(x, c['id']), 'requests_in_alpha': x.old_read(m),
              'read': x.harness_read(f'Alpha answers {m}')}
    assert counts == {'before': {'published': [], 'requests_in_alpha': 0}, 'request': ['taken'],
                      'requests_in_alpha': 1, 'read': 1}, counts
    report('C2 committed, published after a restart: one request, one answer', counts)

    # C3. A Stop before publication, then a restart and /resume.
    trigger(x.store, 'unpublished', 'BEFORE INSERT ON requests')
    m = f'reverse-stopped-unpublished-{time.time_ns()}'
    c = ask(x, m)
    stopped(x, True)
    x.kill()
    x.start()
    stopped(x, False)
    trigger(x.store, 'unpublished')
    time.sleep(5)
    counts = {'request': requests(x, c['id']), 'requests_in_alpha': x.old_read(m)}
    assert counts == {'request': [], 'requests_in_alpha': 0}, counts
    counts['fresh_read'] = answered_after_resume(x)
    assert counts['fresh_read'] == 1, counts
    report('C3 a Stop before publication, a restart and /resume: never published; a fresh one is answered', counts)

    # K. Another request holds the consultation's key in the ledger.
    trigger(x.store, 'unpublished', "BEFORE INSERT ON requests WHEN NEW.body NOT LIKE '%planted%'")
    m = f'reverse-conflict-{time.time_ns()}'
    c = ask(x, m)
    with sqlite3.connect(x.store, timeout=20) as db:
        db.execute("INSERT INTO requests(requester, consultation, body, state, at) VALUES(?, ?, ?, 'closed', 0)",
                   (x.rewrite, c['id'], json.dumps({'selector': 'Beta', 'text': 'planted', 'parent': None,
                                                     'private': True})))
    trigger(x.store, 'unpublished')
    wait('the consultation is refused', lambda: returned(x, m, NOT_ASKED, False), 30)
    time.sleep(3)
    with sqlite3.connect(x.store) as db:
        [(body,)] = db.execute('SELECT body FROM requests WHERE consultation = ? AND requester = ?',
                               (c['id'], x.rewrite)).fetchall()
    counts = {'told': x.harness_read(f'another request holds {c["id"]}'), 'kept': json.loads(body)['text'],
              'requests_in_alpha': x.old_read(m), 'requests_in_beta': x.old_read(m, 'native-topic-8')}
    assert counts == {'told': 1, 'kept': 'planted', 'requests_in_alpha': 0, 'requests_in_beta': 0}, counts
    report('K a conflicting key: refused, the held request unchanged, nothing sent', counts)

    # A. The refusal's closing is lost: delivered again, the same receipt.
    trigger(x.store, 'unclosed', "BEFORE UPDATE ON requests WHEN NEW.state = 'closed'")
    m = f'reverse-unclosed-{time.time_ns()}'
    c = ask(x, m, to='Nobody')
    # Read, with no receipt yet: that is what is lost.
    wait('#Rewrite read the refusal', lambda: returned(x, m, REFUSED + 'Nobody', False), 40)
    time.sleep(3)
    x.kill()
    x.start()
    time.sleep(2)
    trigger(x.store, 'unclosed')
    wait('the refusal is closed', lambda: requests(x, c['id']) == ['closed'], 30)
    time.sleep(2)
    with sqlite3.connect(x.store) as db:
        [(receipt,)] = db.execute('SELECT receipt FROM requests WHERE consultation = ? AND requester = ?',
                                  (c['id'], x.rewrite)).fetchall()
    [con] = consultations(x, m)
    counts = {'receipt_is_the_return': receipt == con['state']['original'],
              'returned': len(returned(x, m, REFUSED + 'Nobody')),
              'refusals': len(x.originals(lambda o: o.get('dedup') == f'refused:{c["id"]}'))}
    assert counts == {'receipt_is_the_return': True, 'returned': 1, 'refusals': 1}, counts
    report('A a lost closing of the refusal: delivered again, one return, closed against it', counts)

    # W. The Stop's withdrawal in the ledger fails (review r5): it is claimed
    # and not applied; neither the held admission nor a waiting refusal goes
    # on for #Rewrite meanwhile.
    held(x, True)
    trigger(core, 'unread', "BEFORE INSERT ON docs WHEN NEW.body LIKE '%refused:%'")
    m, n = f'reverse-unwithdrawn-{time.time_ns()}', f'reverse-unwithdrawn-refused-{time.time_ns()}'
    c, d = ask(x, m), ask(x, n, to='Nobody')
    wait('the Gateway refused one', lambda: requests(x, d['id']) == ['refused'], 30)
    trigger(x.store, 'unwithdrawn', "BEFORE UPDATE ON requests WHEN NEW.state = 'withdrawn'")
    x.say('/stop')
    time.sleep(3)
    waiting = any(v['stopped'] for v in x.observe()['conversations'] if v['id'] == x.rewrite)
    held(x, False)
    trigger(core, 'unread')
    time.sleep(8)
    counts = {'stopped_while_failing': waiting, 'requests_in_alpha': x.old_read(m),
              'refusal_read': len(x.originals(lambda o: o.get('dedup') == f'refused:{d["id"]}'))}
    trigger(x.store, 'unwithdrawn')
    wait('#Rewrite stopped', lambda: any(v['stopped'] for v in x.observe()['conversations'] if v['id'] == x.rewrite))
    time.sleep(3)
    counts['requests'] = requests(x, c['id']) + requests(x, d['id'])
    stopped(x, False)
    counts['fresh_read'] = answered_after_resume(x)
    assert counts == {'stopped_while_failing': False, 'requests_in_alpha': 0, 'refusal_read': 0,
                      'requests': ['withdrawn', 'withdrawn'], 'fresh_read': 1}, counts
    report('W a Stop whose withdrawal fails: the held request and a waiting refusal wait behind it', counts)

    # S3. A Stop whose core commit fails, before and after publication is
    # possible again (review r4): never published, also across a restart.
    for released in ('the request first', 'the Stop first'):
        trigger(x.store, 'unpublished', 'BEFORE INSERT ON requests')
        m = f'reverse-stop-uncommitted-{time.time_ns()}'
        c = ask(x, m)
        trigger(core, 'unstopped', "BEFORE INSERT ON docs WHEN NEW.kind = 'consultation'")
        x.say('/stop')
        time.sleep(3)
        waiting = any(v['stopped'] for v in x.observe()['conversations'] if v['id'] == x.rewrite)
        for fault in (x.store, core) if released == 'the request first' else (core, x.store):
            trigger(fault, 'unpublished' if fault == x.store else 'unstopped')
            if fault == x.store:
                x.kill()
                x.start()
            time.sleep(4)
        wait('#Rewrite stopped', lambda: any(v['stopped'] for v in x.observe()['conversations'] if v['id'] == x.rewrite))
        time.sleep(3)
        stopped(x, False)
        time.sleep(3)
        counts = {'stopped_while_failing': waiting, 'request': requests(x, c['id']), 'requests_in_alpha': x.old_read(m),
                  'fresh_read': answered_after_resume(x)}
        assert counts == {'stopped_while_failing': False, 'request': [], 'requests_in_alpha': 0, 'fresh_read': 1}, counts
        report(f'S3 a Stop whose commit fails, {released}: never published; a fresh one is answered', counts)

    # K2. Another request's refusal waits under the key: not this one's.
    trigger(x.store, 'unpublished', "BEFORE INSERT ON requests WHEN NEW.body NOT LIKE '%planted%'")
    m = f'reverse-conflict-refused-{time.time_ns()}'
    c = ask(x, m)
    plant(x, c['id'], 'refused', 'Beta')
    trigger(x.store, 'unpublished')
    wait('the consultation is refused', lambda: returned(x, m, NOT_ASKED, False), 30)
    time.sleep(3)
    counts = {'told': x.harness_read(f'another request holds {c["id"]}'), 'request': requests(x, c['id']),
              'their_refusal': x.harness_read('The Gateway refused the request to Beta: planted')}
    assert counts == {'told': 1, 'request': ['refused'], 'their_refusal': 0}, counts
    report('K2 a waiting refusal of another request: never this one\'s return, never closed by it', counts)

    # K3. Another request is answered while this one's conflict notice cannot
    # be committed: the answer is not this consultation's.
    trigger(x.store, 'unpublished', "BEFORE INSERT ON requests WHEN NEW.body NOT LIKE '%planted%'")
    m, other = f'reverse-conflict-answered-{time.time_ns()}', f'reverse-planted-{time.time_ns()}'
    c = ask(x, m, to='Nobody')
    trigger(core, 'untold', f"BEFORE INSERT ON docs WHEN NEW.body LIKE '%conflict:{c['id']}%'")
    plant(x, c['id'], 'pending', 'Alpha', other)
    trigger(x.store, 'unpublished')
    alpha_answers(x, c['id'], other, f'Alpha answers {other}')
    wait('the answer is kept, not read', lambda: [
        e for e in x.events(x.rewrite) if other in json.dumps(e['body']) and e['receipt'] == 'suppressed:another request'])
    trigger(core, 'untold')
    wait('the consultation is refused', lambda: returned(x, m, NOT_ASKED, False), 30)
    time.sleep(3)
    [con] = consultations(x, m)
    [back] = x.originals(lambda o: o['id'] == con['state']['original'])
    counts = {'returned_with': back['text'][:10], 'read': x.harness_read(f'Alpha answers {other}')}
    assert counts == {'returned_with': 'Not asked:', 'read': 0}, counts
    report('K3 another request\'s answer across a failed conflict notice: never this one\'s', counts)

    # B. One publication that cannot be written does not hold an answer of
    # #Rewrite through its door (review r4).
    m, n = f'reverse-unwritten-{time.time_ns()}', f'door-unheld-{time.time_ns()}'
    trigger(x.store, 'unpublished', f"BEFORE INSERT ON requests WHEN NEW.body LIKE '%{m}%'")
    ask(x, m)
    j = x.j
    j.admit(f'/self#Alpha {n}', topic=1)
    wait('Alpha serves the human', lambda: n in j.instructions(7)[-1][2] and j.instructions(7)[-1][1] == 'accepted')
    args = {'parent_instruction': j.instructions(7)[-1][0], 'request_id': n, 'selector': '/self#Beta', 'text': n}
    ok, result = j.tool(7, 'session_request', args)
    assert ok, result
    request = result['request']['id']
    wait('the answer is in the ledger', lambda: [e for e in x.events(x.alpha) if e['obligation']['id'] == request], 60)
    counts = {'still_unpublished': len(ledger_rows(x, m))}
    trigger(x.store, 'unpublished')
    wait('published after', lambda: ledger_rows(x, m), 30)
    assert counts == {'still_unpublished': 0}, counts
    report('B an unwritten publication does not hold a door answer', counts)


def plant(x, cid, state, to, text='planted'):
    """Another request under the consultation's key."""
    with sqlite3.connect(x.store, timeout=20) as db:
        # On a message of the human an earlier request stood on.
        [(parent,)] = db.execute("SELECT json_extract(body, '$.parent') FROM requests WHERE requester = ?"
                                 " AND json_extract(body, '$.parent') IS NOT NULL ORDER BY at DESC LIMIT 1",
                                 (x.rewrite,)).fetchall()
        body = json.dumps({'selector': to, 'text': text, 'parent': parent, 'private': True})
        db.execute('INSERT INTO requests(requester, consultation, body, state, reason, at) VALUES(?, ?, ?, ?, ?, 0)',
                   (x.rewrite, cid, body, state, state == 'refused' and 'planted' or None))


def main():
    # Alpha moves in R7 and is served by a portable session in R6; the late
    # rows have a short deadline: three rigs.
    for rows, deadline in (('native,withdrawn,gateway_down,refused,born_new,app_session,moved,offline', None), ('portable,waiting', None), ('late', 8000),
                           ('commits', None)):
        x = base.Rig(cross_engine=False, door=True)
        try:
            gateway_on(x, deadline)
            for row in os.environ.get('ROWS', rows).split(','):
                if row in rows.split(','):
                    globals()[row](x)
        except BaseException:
            print(x.tail())
            raise
        finally:
            x.close()
    print('j_reverse_door: all rows passed')


if __name__ == '__main__':
    main()
