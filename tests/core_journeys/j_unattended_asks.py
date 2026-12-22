#!/usr/bin/env python3
"""A conversation of the new core asks a topic of the old engine with no
message of the human behind the request, end to end with the real old engine
and on each of its routes. The fixture is j_reverse_door's: #Rewrite (topic
8, the new core) works on a goal, and a continuation of that goal asks Alpha
(topic 7, the old engine).

U1. Native thread: one request, one answer, read once. Alpha sees which
   conversation asks, on nobody's behalf, and never the human as its author.
U2. The Gateway is down when it asks: the request goes once it is back.
U3. Alpha answers and the ledger does not take the answer; the Gateway is
   killed and starts again: the answer returns, once.
U4. A name no topic has: the refusal comes at once, with names it can use.
U5. Alpha's turn ends with no answer: #Rewrite is told so, with what to do.
U6. The answer comes after the consultation's deadline: read once.
P1-P3, on each portable route: the answer returns; it does also when the
   Gateway is down as it asks; a worker that dies with no answer is told.

usage: j_unattended_asks.py <daimon-entry> <daimon-reference-adapter> <telecodex> <daimon-engine-flag>
"""
import json
import os
import pathlib
import sqlite3
import sys
import time
import traceback

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import j_rewrite_entry as base  # noqa: E402
import j_reverse_door as door  # noqa: E402
from j_rewrite_entry import report, wait  # noqa: E402


def ask(x, marker, to='Alpha'):
    """A continuation of #Rewrite's goal asks; no human message is behind it."""
    x.say(f'Work on it [fixture:goal={marker},goal_consult={to}]')
    c = wait('the goal turn opened its consultation', lambda: door.consultations(x, marker), 60)[0]
    assert c['original'] is None, c
    wait('it is published', lambda: door.requests(x, c['id']))
    with sqlite3.connect(x.store, timeout=20) as db:
        [(parent,)] = db.execute("SELECT json_extract(body, '$.parent') FROM requests WHERE consultation = ?",
                                 (c['id'],)).fetchall()
    assert parent is None, parent
    return c


def told(x, marker):
    """What came back for the consultation, once it returned."""
    [c] = wait('the consultation returned', lambda: door.returned(x, marker), 90)
    return [o['text'] for o in x.originals(lambda o: o['id'] == c['state']['original'])][0]


def stop_gateway(x):
    x.j.process.kill()
    x.j.process.wait(10)
    x.j.process = None


def authorship(x, text):
    """How the target reads the request's author."""
    assert '"asked_by"' in text and x.rewrite in text, text
    return {'on_behalf_of_nobody': '"on_behalf_of":null' in text.replace(' ', ''),
            'names_the_human_as_author': '"original_human_author":100' in text.replace(' ', ''),
            'names_a_human_authority': '"authorized_human":100' in text.replace(' ', '')}


NOBODY = {'on_behalf_of_nobody': True, 'names_the_human_as_author': False, 'names_a_human_authority': False}


def exposed(x, marker):
    """What Alpha's native turn was given with the marker."""
    with x.j.lock:
        turns = [r['params'] for r in x.j.rpc if r.get('method') in ('turn/start', 'turn/steer')
                 and r['params'].get('threadId') == 'native-topic-7']
    return ['\n'.join(p.get('text', '') for p in t['input']) for t in turns if marker in json.dumps(t)][0]


def posted(x, marker):
    """Posts that show the question; the goal's own replies in #Rewrite repeat
    its objective, which is the question here."""
    return len([p for p in door.shown(x, marker) if not p.startswith('Continuing goal: ')])


def native(x):
    m = f'unattended-{time.time_ns()}'
    c = ask(x, m)
    door.alpha_answers(x, c['id'], m, f'Alpha answers {m}')
    wait('#Rewrite read the answer', lambda: x.harness_read(f'Alpha answers {m}'), 60)
    time.sleep(2)
    counts = {'requests_in_alpha': x.old_read(m), 'obligations': [s for _, s in door.obligations(x, c['id'])],
              'returned': len(door.returned(x, m)), 'read': x.harness_read(f'Alpha answers {m}'),
              'question_posted': posted(x, m), **authorship(x, exposed(x, m))}
    assert counts == {'requests_in_alpha': 1, 'obligations': ['returned'], 'returned': 1, 'read': 1,
                      'question_posted': 0, **NOBODY}, counts
    report('U1 a goal turn asks a native topic: one request, its own; one answer', counts)

    # U2. The Gateway is down as it asks. The human's message sets the goal
    # before; the entry goes down with it, so the goal turn asks alone.
    m = f'unattended-down-{time.time_ns()}'
    door.trigger(x.store, 'unpublished', 'BEFORE INSERT ON requests')
    x.say(f'Work on it [fixture:goal={m},goal_consult=Alpha]')
    c = wait('the goal turn opened its consultation', lambda: door.consultations(x, m), 60)[0]
    stop_gateway(x)
    door.trigger(x.store, 'unpublished')
    wait('it is published', lambda: door.requests(x, c['id']) == ['pending'])
    x.j.start()
    door.alpha_answers(x, c['id'], m, f'Alpha answers {m}')
    wait('#Rewrite read the answer', lambda: x.harness_read(f'Alpha answers {m}'), 60)
    time.sleep(2)
    counts = {'original': c['original'], 'requests_in_alpha': x.old_read(m), 'read': x.harness_read(f'Alpha answers {m}')}
    assert counts == {'original': None, 'requests_in_alpha': 1, 'read': 1}, counts
    report('U2 the Gateway is down as it asks: one request once back, one answer', counts)

    # U3. The answer is recorded and the ledger does not take it; a restart.
    m = f'unattended-lost-{time.time_ns()}'
    c = ask(x, m)
    door.trigger(x.store, 'unanswered', 'BEFORE INSERT ON obligation_events')
    door.alpha_answers(x, c['id'], m, f'Alpha answers {m}')
    time.sleep(4)
    lost = len([e for e in x.events(x.rewrite) if m in json.dumps(e['body'])])
    stop_gateway(x)
    door.trigger(x.store, 'unanswered')
    x.j.start()
    wait('#Rewrite read the answer', lambda: x.harness_read(f'Alpha answers {m}'), 60)
    time.sleep(3)
    counts = {'events_before_restart': lost, 'requests_in_alpha': x.old_read(m),
              'read': x.harness_read(f'Alpha answers {m}'), 'returned': len(door.returned(x, m))}
    assert counts == {'events_before_restart': 0, 'requests_in_alpha': 1, 'read': 1, 'returned': 1}, counts
    report('U3 the ledger missed the answer and the Gateway restarted: it returns, once', counts)

    # U4. No such topic.
    m = f'unattended-nobody-{time.time_ns()}'
    begun = time.time()
    ask(x, m, to='Nobody')
    text = told(x, m)
    counts = {'why': 'No topic is named "Nobody"' in text, 'names': 'Alpha (t7)' in text,
              'seconds': round(time.time() - begun)}
    assert counts['why'] and counts['names'] and counts['seconds'] < 30, (counts, text)
    report('U4 no such topic: refused at once, with the names there are', counts)

    # U5. Alpha's turn ends and answers nothing.
    m = f'unattended-silent-{time.time_ns()}'
    c = ask(x, m)
    wait('Alpha took the request', lambda: x.old_read(m) >= 1, 60)
    turn = x.j.runs['native-topic-7']
    x.j.broadcast('native-topic-7', 'turn/completed', {'turn': {'id': turn, 'status': 'completed'}})
    text = told(x, m)
    counts = {'told': text.startswith('[Gateway] The request got no answer.') or '[Gateway] The request got no answer.' in text,
              'advice': 'before asking again' in text, 'obligations': len(door.obligations(x, c['id']))}
    assert counts == {'told': True, 'advice': True, 'obligations': 1}, (counts, text)
    report('U5 the turn ended with no answer: the asker is told', counts)


def late(x):
    m = f'unattended-late-{time.time_ns()}'
    c = ask(x, m)
    door.alpha_answers(x, c['id'], m, f'Alpha answers {m}', meanwhile=lambda: door.expired(x, m))
    wait('#Rewrite read the late answer', lambda: x.harness_read(f'Alpha answers {m}'), 60)
    time.sleep(2)
    counts = {'requests_in_alpha': x.old_read(m), 'read': x.harness_read(f'Alpha answers {m}'),
              'returned': len(door.returned(x, m))}
    assert counts == {'requests_in_alpha': 1, 'read': 1, 'returned': 0}, counts
    report('U6 the answer comes after the deadline: read once, late', counts)


def portable(x, route):
    from portable_session_fixture import make_portable  # outside the harness-free journeys
    stop_gateway(x)
    log = make_portable(x.j, 'Alpha', 7, x.root, route)
    x.j.start()
    time.sleep(3)

    def given(marker):
        lines = log.read_text().splitlines() if log.exists() else []
        return [json.loads(line)['text'] for line in lines if marker in line]

    m = f'unattended-{time.time_ns()}'
    c = ask(x, f'{m} fixture-worker-answers:A{m}')
    wait('#Rewrite read the answer', lambda: x.harness_read(f'The answer is A{m}'), 60)
    time.sleep(2)
    counts = {'requests_in_alpha': len(given(m)), 'obligations': [s for _, s in door.obligations(x, c['id'])],
              'returned': len(door.returned(x, m)), 'read': x.harness_read(f'The answer is A{m}'),
              **authorship(x, given(m)[0])}
    assert counts == {'requests_in_alpha': 1, 'obligations': ['returned'], 'returned': 1, 'read': 1, **NOBODY}, counts
    report(f'P1 {route}: a goal turn asks, one request, its own; one answer', counts)

    m = f'unattended-down-{time.time_ns()}'
    door.trigger(x.store, 'unpublished', 'BEFORE INSERT ON requests')
    x.say(f'Work on it [fixture:goal={m} fixture-worker-answers:A{m},goal_consult=Alpha]')
    c = wait('the goal turn opened its consultation', lambda: door.consultations(x, m), 60)[0]
    stop_gateway(x)
    door.trigger(x.store, 'unpublished')
    wait('it is published', lambda: door.requests(x, c['id']) == ['pending'])
    x.j.start()
    wait('#Rewrite read the answer', lambda: x.harness_read(f'The answer is A{m}'), 60)
    time.sleep(2)
    counts = {'original': c['original'], 'requests_in_alpha': len(given(m)), 'read': x.harness_read(f'The answer is A{m}')}
    assert counts == {'original': None, 'requests_in_alpha': 1, 'read': 1}, counts
    report(f'P2 {route}: the Gateway is down as it asks: one request once back, one answer', counts)

    m = f'unattended-dies-{time.time_ns()}'
    ask(x, f'{m} fixture-worker-dies')
    text = told(x, m)
    counts = {'told': '[Gateway] The request got no answer.' in text, 'advice': 'gain' in text,
              'requests_in_alpha': len(given(m))}
    assert counts == {'told': True, 'advice': True, 'requests_in_alpha': 1}, (counts, text)
    report(f'P3 {route}: the worker dies with no answer: the asker is told', counts)


def main():
    sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))
    from portable_session_fixture import ROUTES
    rows = [('native', native, None), ('late', late, 8000)]
    rows += [(route, lambda x, route=route: portable(x, route), None) for route in ROUTES]
    wanted = os.environ.get('ROWS')
    failed = []
    for name, row, deadline in rows:
        if wanted and name not in wanted.split(','):
            continue
        x = base.Rig(cross_engine=False, door=True)
        try:
            door.gateway_on(x, deadline)
            row(x)
        except Exception:  # the other routes are still checked
            print(x.tail())
            traceback.print_exc()
            failed.append(name)
        finally:
            x.close()
    if failed:
        sys.exit(f'j_unattended_asks: failed: {", ".join(failed)}')
    print('j_unattended_asks: all rows passed')


if __name__ == '__main__':
    main()
