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
U6. The answer comes after the consultation's check date: it returns, once.
U7. A request behind a message of the human keeps its paired source.
U8. The ledger refuses only final answers, past the grace of a request that
   ended: nothing says there is none; a restart later it returns, once.
U9. A notice that there was none came first, and the ledger misses the answer
   that follows, across a restart: it returns, once, and corrects the notice.
U10. The ledger does not take a request already admitted, and the name it
   used comes to name two topics: it runs once, where it was admitted.
U11. The same, and the request is refused meanwhile: it never runs, also
   after a restart.
U12. The ledger misses a progress and takes the final answer; a Stop, and the
   Gateway starts again: the progress is recorded, and never read as new work.
P1-P6, on each portable route: the answer returns; it does also when the
   Gateway is down as it asks; a worker that dies with no answer is told; U8;
   U9; a turn its provider's quota refuses is told.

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
    door.at_rest(x)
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
    """The Gateway's word that came back for the consultation, once it did."""
    [c] = wait('the consultation returned', lambda: [
        c for said in ('[Gateway] The request got no answer.', door.REFUSED)
        for c in door.returned(x, marker, said)], 90)
    last = ((c.get('commission') or {}).get('returns') or [c['state'].get('original')])[-1]
    return [o['text'] for o in x.originals(lambda o: o['id'] == last)][0]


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
    """Posts that show the question; the goal's own announcement and replies in
    #Rewrite repeat its objective, which is the question here."""
    own = ('Continuing goal: ', 'The session set the goal (revision ')
    posts = [p for p in door.shown(x, marker) if not p.startswith(own)]
    for post in posts:
        print('posted:', json.dumps(post))
    return len(posts)


def inputs(x, op, topic=7):
    """What the target's own tool says of the request it works on."""
    def read():
        ok, reply = x.j.tool(topic, op, {})
        assert ok, reply
        return [i for i in reply['inputs'] if (i['author'] or {}).get('kind') == 'session_request']
    return wait(f'{op} shows the request', read, 20)[-1]


def events_of(x, c):
    """The ledger's events for a consultation: (kind, id, text)."""
    return [(e['kind'], e['event_id'], e['body']['text']) for e in x.events(x.rewrite)
            if e['obligation']['author'].get('consultation') == c['id']]


FINALS = "BEFORE INSERT ON obligation_events WHEN NEW.kind = 'completed'"


def answered_in_the_old_store(x, c):
    """The answer is recorded there; the ledger did not take it."""
    def deliveries():
        with sqlite3.connect(x.j.root / 'state.sqlite', timeout=20) as db:
            return db.execute('SELECT d.id FROM interaction_deliveries d JOIN interaction_session_requests r'
                              ' ON r.target_instruction = d.request_id WHERE r.doc LIKE ?',
                              (f'%"{c["id"]}"%',)).fetchall()
    wait('the answer is in the old store', deliveries, 60)


def restored(x, m, answer):
    """The Gateway is killed, the ledger takes answers again, it starts."""
    stop_gateway(x)
    door.trigger(x.store, 'unanswered')
    x.j.start()
    wait('#Rewrite read the answer', lambda: x.harness_read(answer), 60)
    time.sleep(5)  # more passes of the recovery, and none repeats it
    return {'read': x.harness_read(answer), 'returned': len(door.returned(x, m, answer)),
            'corrects_a_notice': any('corrects the earlier notice' in o['text']
                                     for o in x.originals(lambda o: answer in o['text']))}


def lost_past_the_grace(x, row, m, ask_it, answers, answer, taken):
    door.trigger(x.store, 'unanswered', FINALS)
    c = ask_it()
    answers(c)
    answered_in_the_old_store(x, c)
    wait('the asker is told that the answer is kept',
         lambda: any(':gateway:kept:' in i for _, i, _ in events_of(x, c)), 90)
    before = [k for k, _, _ in events_of(x, c)]
    counts = {'before': before, **restored(x, m, answer), 'requests_in_alpha': taken(m),
              'after': [k for k, _, _ in events_of(x, c)]}
    assert counts == {'before': ['progress'], 'read': 1, 'returned': 1, 'corrects_a_notice': False,
                      'requests_in_alpha': 1, 'after': ['progress', 'completed']}, counts
    report(f'{row}: a final answer the ledger refuses past the grace: kept, never denied, returned once', counts)


def noticed_first(x, row, m, ask_it, answers, answer, taken):
    c = ask_it()
    wait('Alpha took the request', lambda: taken(m) >= 1, 60)
    # The notice of a turn that seemed over, written as the Gateway writes it.
    with sqlite3.connect(x.store, timeout=20) as db:
        [(oid, instruction)] = db.execute("SELECT id, instruction FROM obligations"
                                          " WHERE json_extract(author, '$.consultation') = ?", (c['id'],)).fetchall()
        db.execute('INSERT INTO obligation_events(event_id, obligation, kind, body, emitted_by, emitted_at)'
                   " VALUES(?, ?, 'final_unconfirmed', ?, 'old', ?)",
                   (f'{oid}:gateway:ended:{instruction}', oid,
                    json.dumps({'text': '[Gateway] The request got no answer. Its turn was cut.', 'parts': [],
                                'notice': True}), int(time.time() * 1000)))
    assert 'got no answer' in told(x, m)
    [now] = [v for v in x.observe()['consultations'] if v['id'] == c['id']]
    assert now['state']['state'] == 'open' and now['commission']['state'] == 'answered', now
    door.trigger(x.store, 'unanswered', FINALS)
    answers(c)
    answered_in_the_old_store(x, c)
    time.sleep(3)
    before = [k for k, _, _ in events_of(x, c)]
    counts = {'before': before, **restored(x, m, answer), 'requests_in_alpha': taken(m),
              'after': [k for k, _, _ in events_of(x, c)]}
    assert counts == {'before': ['final_unconfirmed'], 'read': 1, 'returned': 1, 'corrects_a_notice': True,
                      'requests_in_alpha': 1, 'after': ['final_unconfirmed', 'completed']}, counts
    report(f'{row}: the answer after a notice, lost across a restart: returned once, correcting it', counts)


def titled(x, topic, title):
    """The topic's title, as a rename in the app leaves it."""
    with sqlite3.connect(x.j.root / 'state.sqlite', timeout=20) as db:
        done = db.execute('UPDATE sessions SET session_title = ? WHERE thread_id = ?', (title, topic)).rowcount
        db.execute("UPDATE bot_state SET value = json_set(value, '$.name.value', ?)"
                   " WHERE CASE WHEN key LIKE 'topic_catalog:%:' || ? THEN json_type(value, '$.name') = 'object' END",
                   (title, topic))
    assert done == 1, (topic, done)


def admitted_unregistered(x, m, to):
    """The old store admitted the request and the ledger does not know it."""
    door.trigger(x.store, 'unregistered', 'BEFORE INSERT ON obligations')
    c = ask(x, m, to=to)
    wait('the old store admitted it', lambda: door.old_requests(x, c['id']), 40)
    time.sleep(2)
    assert door.requests(x, c['id']) == ['pending'] and not door.obligations(x, c['id'])
    return c


def one_decision(x):
    """U10, U11: refused or run, never both."""
    m = f'unattended-bound-{time.time_ns()}'
    titled(x, 7, 'Front Desk')
    titled(x, 8, 'Elsewhere')
    c = admitted_unregistered(x, m, 'Front Desk')
    titled(x, 8, 'Front Desk')
    time.sleep(2)
    door.trigger(x.store, 'unregistered')
    door.alpha_answers(x, c['id'], m, f'Alpha answers {m}')
    wait('#Rewrite read the answer', lambda: x.harness_read(f'Alpha answers {m}'), 60)
    time.sleep(3)
    counts = {'requests_in_alpha': x.old_read(m), 'read': x.harness_read(f'Alpha answers {m}'),
              'request': door.requests(x, c['id']), 'obligations': [s for _, s in door.obligations(x, c['id'])]}
    assert counts == {'requests_in_alpha': 1, 'read': 1, 'request': ['taken'], 'obligations': ['returned']}, counts
    report('U10 the name became ambiguous after the admission: one run, no refusal', counts)

    titled(x, 8, 'Elsewhere')
    m = f'unattended-refused-{time.time_ns()}'
    c = admitted_unregistered(x, m, 'Front Desk')
    with sqlite3.connect(x.store, timeout=20) as db:  # as the Gateway once its patience ends
        db.execute("UPDATE requests SET state = 'refused', reason = 'It did not run and will not.'"
                   " WHERE consultation = ? AND state = 'pending'", (c['id'],))
    assert 'It did not run and will not.' in told(x, m)
    door.trigger(x.store, 'unregistered')
    time.sleep(3)
    stop_gateway(x)
    x.j.start()
    time.sleep(6)
    counts = {'requests_in_alpha': x.old_read(m), 'request': door.requests(x, c['id']),
              'obligations': [s for _, s in door.obligations(x, c['id'])],
              'in_the_old_store': [p for p, _ in door.old_requests(x, c['id'])]}
    assert counts == {'requests_in_alpha': 0, 'request': ['closed'], 'obligations': ['withdrawn'],
                      'in_the_old_store': ['withdrawn']}, counts
    report('U11 refused after its admission: it never runs, also after a restart', counts)


def after_the_stop(x):
    m = f'unattended-stopped-{time.time_ns()}'
    c = ask(x, m)
    wait('Alpha took the request', lambda: x.old_read(m) >= 1, 60)
    door.trigger(x.store, 'unanswered', "BEFORE INSERT ON obligation_events WHEN NEW.kind = 'progress'")
    with sqlite3.connect(x.store, timeout=20) as db:
        [(instruction,)] = db.execute("SELECT instruction FROM obligations"
                                      " WHERE json_extract(author, '$.consultation') = ?", (c['id'],)).fetchall()
    claim = {'requests': [instruction], 'covered': [instruction], 'completed': [], 'deferred': [instruction]}
    x.j.broadcast('native-topic-7', 'item/completed', {'turnId': x.j.runs['native-topic-7'], 'item': {
        'id': f'progress-{c["id"]}', 'type': 'agentMessage', 'phase': 'final_answer',
        'text': f'Halfway {m}\n<daimon-result>{json.dumps(claim)}</daimon-result>'}})
    answered_in_the_old_store(x, c)
    door.alpha_answers(x, c['id'], m, f'Alpha answers {m}')
    wait('#Rewrite read the answer', lambda: x.harness_read(f'Alpha answers {m}'), 60)
    wait('it returned', lambda: [s for _, s in door.obligations(x, c['id'])] == ['returned'])
    door.stopped(x, True)
    wait('the Stop withdrew the request', lambda: door.requests(x, c['id']) == ['withdrawn'])
    state = {'request': door.requests(x, c['id']), 'obligations': [s for _, s in door.obligations(x, c['id'])],
             'events': [k for k, _, _ in events_of(x, c)]}
    assert state == {'request': ['withdrawn'], 'obligations': ['returned'], 'events': ['completed']}, state
    stop_gateway(x)
    door.trigger(x.store, 'unanswered')
    x.j.start()
    wait('the recovery recorded the progress', lambda: 'progress' in [k for k, _, _ in events_of(x, c)], 60)

    def receipts():
        return [e['receipt'] for e in x.events(x.rewrite) if e['kind'] == 'progress' and m in json.dumps(e['body'])]
    wait('the entry receipted it', lambda: all(receipts()), 30)
    door.stopped(x, False)
    time.sleep(5)
    counts = {'progress_read': x.harness_read(f'Halfway {m}'), 'receipts': receipts(),
              'originals': len(x.originals(lambda o: f'Halfway {m}' in o['text']))}
    assert counts == {'progress_read': 0, 'receipts': ['suppressed:request withdrawn'], 'originals': 0}, counts
    report('U12 a progress recovered after the final and a Stop: recorded, never new work', counts)


def native(x):
    m = f'unattended-{time.time_ns()}'
    c = ask(x, m)
    wait('Alpha took the request', lambda: x.old_read(m) >= 1, 60)
    # Its tools say the same of the author as its first message.
    for op in ('inputs', 'coordination_inputs'):
        seen = inputs(x, op)
        author = seen['author']
        assert author['asked_by']['conversation'] == x.rewrite and author['on_behalf_of'] is None, seen
        assert 'authorized_human' not in json.dumps(seen) and 'human_parent' not in author, seen
        assert not seen['eligible_human_parent'], seen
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
    door.at_rest(x)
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
    counts = {'why': 'No topic is named "Nobody"' in text, 'names': '(t7)' in text,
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

    # U7. Behind a message of the human: that message is its source.
    m = f'attended-{time.time_ns()}'
    c = door.ask(x, m)
    wait('Alpha took the request', lambda: x.old_read(m) >= 1, 60)
    counts = {}
    for op in ('inputs', 'coordination_inputs'):
        author = inputs(x, op)['author']
        counts[op] = {'authority': author['authorized_human'], 'of_the_human': 'input_ref' in author['human_parent'],
                      'asks': f"{author['session']['chat_id']}:{author['session']['thread_id']}" == x.rewrite,
                      'on_its_own': 'asked_by' in author}
    paired = {'authority': 100, 'of_the_human': True, 'asks': True, 'on_its_own': False}
    assert counts == {'inputs': paired, 'coordination_inputs': paired}, counts
    door.alpha_answers(x, c['id'], m, f'Alpha answers {m}')
    wait('#Rewrite read the answer', lambda: x.harness_read(f'Alpha answers {m}'), 60)
    report('U7 behind a message of the human: its paired source is kept', counts)


def lost(x):
    for row, case in (('U8', lost_past_the_grace), ('U9', noticed_first)):
        m = f'unattended-{row.lower()}-{time.time_ns()}'
        answer = f'Alpha answers {m}'
        case(x, f'{row} native', m, lambda: ask(x, m), lambda c: door.alpha_answers(x, c['id'], m, answer),
             answer, x.old_read)


def late(x):
    m = f'unattended-late-{time.time_ns()}'
    c = ask(x, m)
    door.alpha_answers(x, c['id'], m, f'Alpha answers {m}', meanwhile=lambda: door.checked(x, c))
    wait('#Rewrite read the late answer', lambda: x.harness_read(f'Alpha answers {m}'), 60)
    time.sleep(2)
    counts = {'requests_in_alpha': x.old_read(m), 'read': x.harness_read(f'Alpha answers {m}'),
              'returned': len(door.returned(x, m))}
    assert counts == {'requests_in_alpha': 1, 'read': 1, 'returned': 1}, counts
    report('U6 the answer comes after the check date: it returns, read once', counts)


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
              'returned': len(door.returned(x, m, f'The answer is A{m}')),
              'read': x.harness_read(f'The answer is A{m}'),
              **authorship(x, given(m)[0])}
    assert counts == {'requests_in_alpha': 1, 'obligations': ['returned'], 'returned': 1, 'read': 1, **NOBODY}, counts
    report(f'P1 {route}: a goal turn asks, one request, its own; one answer', counts)

    m = f'unattended-down-{time.time_ns()}'
    door.trigger(x.store, 'unpublished', 'BEFORE INSERT ON requests')
    door.at_rest(x)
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

    m = f'unattended-p4-{time.time_ns()}'
    lost_past_the_grace(x, f'P4 {route}', m, lambda: ask(x, f'{m} fixture-worker-answers:A{m}'), lambda c: None,
                        f'The answer is A{m}', lambda m: len(given(m)))
    m = f'unattended-p5-{time.time_ns()}'
    noticed_first(x, f'P5 {route}', m, lambda: ask(x, f'{m} fixture-worker-waits fixture-worker-answers:A{m}'),
                  lambda c: pathlib.Path(f'{log}.go').touch(), f'The answer is A{m}', lambda m: len(given(m)))

    m = f'unattended-quota-{time.time_ns()}'
    c = ask(x, f'{m} fixture-worker-quota')
    text = told(x, m)
    time.sleep(3)
    counts = {'told': '[Gateway] The request got no answer.' in text, 'quota': 'quota' in text.lower(),
              'advice': 'again' in text, 'requests_in_alpha': len(given(m)),
              'events': [k for k, _, _ in events_of(x, c)]}
    assert counts == {'told': True, 'quota': True, 'advice': True, 'requests_in_alpha': 1,
                      'events': ['final_unconfirmed']}, (counts, text)
    report(f"P6 {route}: the provider's quota refuses the turn: the asker is told, once", counts)


def main():
    sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))
    from portable_session_fixture import ROUTES
    rows = [('native', native, None), ('late', late, 8000), ('lost', lost, None), ('one_decision', one_decision, None),
            ('after_the_stop', after_the_stop, None)]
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
