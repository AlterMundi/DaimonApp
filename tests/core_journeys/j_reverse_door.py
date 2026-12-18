#!/usr/bin/env python3
"""The reverse door (#1728), end to end with the real old engine: a topic of
the new core asks another session by its ordinary selector. Its entry hands
each open consultation for a conversation it does not serve to the old
Gateway's own session_request (`gateway` in the entry's configuration); the
answer returns through the obligation ledger as the consultation's return.

The fixture is j_rewrite_entry's: Alpha (topic 7) on the old engine, #Rewrite
(topic 8) served by daimon-entry with the reference adapter, with its door.

R1. #Rewrite asks Alpha, a topic of the old engine's own native threads: one request there, one obligation in
   the ledger naming the consultation, one answer, read once by #Rewrite as
   the consultation's return.
R2. The Gateway does not answer: #Rewrite is told once that its request is not
   confirmed, also across a restart of the entry, and the request goes by
   itself once the Gateway is back: one request there, one answer.
R3. #Rewrite is down when the answer is ready: it reads it once when back.
R4. A Stop while the answer is pending withdraws the request: the answer is
   kept in the ledger and never read, also after /resume.
R5. The Gateway refuses (no topic of that name): #Rewrite reads the refusal.
R6. Alpha served by a portable session: one request, one answer.
R7. Alpha moves to the new core too, with its own entry, and asks #Rewrite:
   through #Rewrite's door, the request is Alpha's (never the human's) on the
   human original, and its answer returns to Alpha's consultation once.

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
from j_rewrite_entry import cli, report, wait  # noqa: E402


def gateway_on(x):
    """The entry asks through the old Gateway's owner socket."""
    x.kill()
    x.config['gateway'] = str(x.j.socket)
    (x.root / 'entry.json').write_text(json.dumps(x.config))
    x.start()


def consultations(x, marker):
    return [c for c in x.observe()['consultations'] if marker in c['question']]


def obligations(x, cid, requester=None):
    """The ledger's requests for a consultation (its id is the asking core's)."""
    with sqlite3.connect(x.store) as db:
        return db.execute("SELECT id, state, json_extract(author, '$.depth') FROM obligations"
                          " WHERE json_extract(author, '$.consultation') = ? AND requester = ?",
                          (cid, requester or x.rewrite)).fetchall()


def ask(x, marker, to='Alpha'):
    x.say(f'{marker} [fixture:consult={to}]')
    return wait('#Rewrite opened its consultation', lambda: consultations(x, marker), 40)[0]


def alpha_answers(x, cid, marker, text, meanwhile=lambda: None):
    """Alpha's turn took the request (a new turn or a steer of the running
    one) and answers it, declaring that request, and only it, complete."""
    wait('Alpha took the request', lambda: x.old_read(marker) >= 1, 60)
    meanwhile()
    [(obligation, _, _)] = obligations(x, cid)
    with sqlite3.connect(x.store) as db:
        [(instruction,)] = db.execute('SELECT instruction FROM obligations WHERE id = ?', (obligation,)).fetchall()
    # Alpha's own record names the request by its instruction.
    claim = {'requests': [instruction], 'covered': [instruction], 'completed': [instruction]}
    thread = 'native-topic-7'
    turn = x.j.runs[thread]
    x.j.broadcast(thread, 'item/completed', {'turnId': turn, 'item': {
        'id': f'answer-{cid}', 'type': 'agentMessage', 'phase': 'final_answer',
        'text': text + '\n<daimon-result>' + json.dumps(claim) + '</daimon-result>'}})
    x.j.broadcast(thread, 'turn/completed', {'turn': {'id': turn, 'status': 'completed'}})


def returned(x, marker):
    return [c for c in consultations(x, marker) if 'returned' in json.dumps(c['state'])]


def told(x, cid):
    return x.originals(lambda o: 'not confirmed' in o['text'] and cid in o['text'])


def native(x):
    """R1, R3, R4: Alpha on its native thread."""
    j = x.j
    m = f'reverse-ask-{time.time_ns()}'
    c = ask(x, m)
    alpha_answers(x, c['id'], m, f'Alpha answers {m}')
    wait('#Rewrite read the answer', lambda: x.harness_read(f'Alpha answers {m}'), 60)
    time.sleep(2)
    counts = {'requests_in_alpha': x.old_read(m), 'obligations': [s for _, s, _ in obligations(x, c['id'])],
              'depth': [d for _, _, d in obligations(x, c['id'])], 'returned': len(returned(x, m)),
              'read': x.harness_read(f'Alpha answers {m}')}
    assert counts == {'requests_in_alpha': 1, 'obligations': ['returned'], 'depth': [1], 'returned': 1, 'read': 1}, counts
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
        wait('the request is withdrawn', lambda: [s for _, s, _ in obligations(x, c['id'])] == ['withdrawn'])
    alpha_answers(x, c['id'], m, f'Alpha answers {m}', meanwhile=stop)
    wait('the answer is kept, not read', lambda: [
        e for e in x.events(x.rewrite) if m in json.dumps(e['body']) and (e['receipt'] or '').startswith('suppressed:')])
    x.say('/resume')
    wait('#Rewrite resumed', lambda: not any(v['stopped'] for v in x.observe()['conversations'] if v['id'] == x.rewrite))
    time.sleep(3)
    counts = {'read': x.harness_read(f'Alpha answers {m}'), 'returned': len(returned(x, m))}
    assert counts == {'read': 0, 'returned': 0}, counts
    report('R4 a Stop while the answer is pending: kept, never read', counts)


def gateway_down(x):
    """R2: the Gateway's socket answers nobody, then again."""
    aside = x.j.socket.with_name('control.aside')
    os.rename(x.j.socket, aside)
    m = f'reverse-unconfirmed-{time.time_ns()}'
    c = ask(x, m)
    wait('#Rewrite is told', lambda: told(x, c['id']), 30)
    time.sleep(5)  # passes, each of which finds it unconfirmed
    once = len(told(x, c['id']))
    x.kill()
    x.start()
    time.sleep(5)
    after_restart = len(told(x, c['id']))
    os.rename(aside, x.j.socket)
    alpha_answers(x, c['id'], m, f'Alpha answers {m}')
    wait('#Rewrite read the answer', lambda: x.harness_read(f'Alpha answers {m}'), 60)
    time.sleep(2)
    counts = {'told': once, 'told_after_restart': after_restart, 'requests_in_alpha': x.old_read(m),
              'obligations': len(obligations(x, c['id'])), 'read': x.harness_read(f'Alpha answers {m}')}
    assert counts == {'told': 1, 'told_after_restart': 1, 'requests_in_alpha': 1, 'obligations': 1, 'read': 1}, counts
    report('R2 the Gateway does not answer: told once, sent by itself after', counts)


def refused(x):
    """R5: no topic of that name."""
    m = f'reverse-nobody-{time.time_ns()}'
    c = ask(x, m, to='Nobody')
    wait('#Rewrite read the refusal', lambda: x.harness_read('The Gateway refused the request to Nobody'), 40)
    counts = {'returned': len(returned(x, m)), 'obligations': len(obligations(x, c['id']))}
    assert counts == {'returned': 1, 'obligations': 0}, counts
    report('R5 the Gateway refuses: the refusal is the return', counts)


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
              'read': x.harness_read('Alpha read the return.') - before, 'returned': len(returned(x, m)),
              'obligations': len(obligations(x, c['id']))}
    assert counts == {'requests_in_alpha': 1, 'read': 1, 'returned': 1, 'obligations': 1}, counts
    report('R6 #Rewrite asks a portable topic: one request, one answer', counts)


def moved(x):
    """R7: Alpha moves to the new core and asks #Rewrite through its door."""
    import subprocess
    assert cli(x.store, 'assign', x.alpha, 'new')['engine'] == 'new'
    config = dict(x.config, dir=str(x.root / 'alpha-entry'), ready_file=str(x.root / 'alpha-ready.json'),
                  conversation={'id': x.alpha, 'name': 'Alpha', 'harness': 'reference'})
    config.pop('door', None)
    (x.root / 'alpha.json').write_text(json.dumps(config))
    log = open(x.root / 'alpha.log', 'ab')
    proc = subprocess.Popen([base.ENTRY, str(x.root / 'alpha.json')], stdout=log, stderr=log)
    try:
        ready = pathlib.Path(config['ready_file'])
        wait('Alpha\'s entry is ready', lambda: ready.exists() and ready.read_text().strip(), 20)
        status = 'http://' + json.loads(ready.read_text())['status']

        def observe():
            import urllib.request
            with urllib.request.urlopen(status + '/v1/observe', timeout=10) as r:
                return json.loads(r.read())
        m = f'reverse-moved-{time.time_ns()}'
        x.j.admit(f'{m} [fixture:consult=Beta]', topic=7)
        wait('#Rewrite got the request', lambda: x.originals(lambda o: m in o['text']), 60)
        [original] = x.originals(lambda o: m in o['text'])
        wait('the answer returned to Alpha', lambda: [c for c in observe()['consultations']
                                                     if m in c['question'] and 'returned' in json.dumps(c['state'])], 60)
        time.sleep(2)
        [c] = [c for c in observe()['consultations'] if m in c['question']]
        author = original['author']
        counts = {'author': (author['kind'], author['id'], author.get('depth')), 'parent': bool(author.get('parent')),
                  'originals_in_rewrite': len(x.originals(lambda o: m in o['text'])),
                  'obligations': len(obligations(x, c['id'], x.alpha)), 'returned': 'returned' in json.dumps(c['state'])}
        assert counts == {'author': ('session', x.alpha, 1), 'parent': True, 'originals_in_rewrite': 1,
                          'obligations': 1, 'returned': True}, counts
        report('R7 a moved topic asks another through its door: the session asks, one answer', counts)
    finally:
        proc.kill()
        proc.wait(10)
        log.close()


def main():
    # Alpha moves in R7 and is served by a portable session in R6: two rigs.
    for rows in ('native,gateway_down,refused,moved', 'portable'):
        x = base.Rig(cross_engine=False, door=True)
        try:
            gateway_on(x)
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
