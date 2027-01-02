#!/usr/bin/env python3
"""Commissions end to end: work handed over is not forgotten (ADR 0011).
Production entries on one engine flag store, the reference adapter and a fake
Bot API, as j_direct.py.

B.  two workers of one conversation end at different times, with no goal and
    no message: the owner wakes for each, checks it and hands the next step;
    the entry restarts in the middle, and one end happens while it is down;
    one worker had ended before it was registered.
C.  Alpha asks Beta (new core): "not yet, tests running". The commission stays
    open across a restart of Beta, and the verdict arrives with no second
    question.
C2. Beta answers without a report and forgets: the check date wakes it.
D.  the same with a topic of the old engine, which knows no commissions.
S.  a Stop holds: a reminder to Beta and the end of Alpha's worker come while
    each is stopped, and open a turn only once it is resumed.
N.  a worker that never ends, and an executor that never reports: a bounded
    number of checks, then blocked, with no notice to the human; the owner closes
    both by itself.

usage: j_commissions.py <daimon-test-entry> <daimon-reference-adapter>
"""
import contextlib
import json
import sqlite3
import time

import j_direct
from harness import run
from j_direct import asked, pair, rows
from j_files import CHAT, wait


@contextlib.contextmanager
def nodes(check_ms):
    j_direct.Node.core = {'consultation_deadline_ms': check_ms}
    with pair() as (alpha, beta, flag):
        yield alpha, beta, flag, alpha.root.parent


def script(root, name, *items):
    """What the harness does when the text naming this script comes."""
    path = root / f'{name}.txt'
    path.write_text(f'[fixture:{",".join(items)}]')
    return path


def worker(root, label, then=None):
    return f'worker={label}{f" {{{then}}}" if then else ""}|{root / label}.done'


def end(root, label, code=0):
    (root / f'{label}.done').write_text(f'{code}\n')


def told(node, what):
    return [o for o in node.observe()['originals'] if what in o['text']]


def answered(node, text):
    """The texts the human read in the topic."""
    return [d for d in node.observe()['deliveries']
            if text in d['text'] and d['destination']['surface'] == 'telegram' and d['state']['state'] == 'published']


def settled(originals):
    return originals if all(o['outcome'] == 'settled' for o in originals) else None


def commissions(node):
    return {c['id']: c for c in node.observe()['consultations']}


def stands(c):
    return (c.get('commission') or {}).get('state', 'asked'), c['state']['state'] == 'open'


def journey_b():
    with nodes(600_000) as (alpha, _, _, root):
        a2 = script(root, 'a2', 'reply=A2 checked: part A is whole')
        a1 = script(root, 'a1', worker(root, 'A2', a2), 'reply=A1 checked; A2 runs')
        b1 = script(root, 'b1', 'reply=B1 failed and I say so')
        end(root, 'Early')
        start = script(root, 'start', worker(root, 'A1', a1), worker(root, 'B1', b1),
                       worker(root, 'Early'), 'reply=Three run')
        alpha.say(f'Do it all [fixture:script={start}]')
        wait('the answer', lambda: answered(alpha, 'Three run'))
        wait('the end before the registration', lambda: settled(told(alpha, 'Your worker «Early')), 40)
        end(root, 'A1')
        wait("A1's end and the next step", lambda: answered(alpha, 'A1 checked'), 40)
        assert not told(alpha, 'Your worker «B1'), 'B1 has not ended'
        alpha.entry.kill()
        alpha.entry.wait(10)
        end(root, 'B1', 3)
        alpha.start()
        wait("B1's end, which came while the entry was down", lambda: answered(alpha, 'B1 failed'), 40)
        [b] = told(alpha, 'Your worker «B1')
        assert 'exit code 3' in b['text'], b['text']
        end(root, 'A2')
        wait("the second step's end", lambda: answered(alpha, 'part A is whole'), 40)
        view = alpha.observe()
        assert sum(o['author']['kind'] == 'human' for o in view['originals']) == 1, 'one message only'
        assert not view['goals'], view['goals']
        ends = [o for o in view['originals'] if o['text'].startswith('Your worker')]
        assert len(ends) == 4, [o['text'] for o in ends]
        assert settled(view['originals']), view['originals']
        assert all(stands(c) == ('done', False) for c in view['consultations']), view['consultations']


def one_question(flag):
    assert len(rows(flag, 'SELECT 1 FROM requests')) == 1, 'asked twice'


def journey_c():
    with nodes(600_000) as (alpha, beta, flag, root):
        verdict = script(root, 'verdict', 'report=done:All pass; it is ready', 'reply=Reported')
        first = script(root, 'first', worker(root, 'tests', verdict), 'report=progress:tests run', 'reply=Not yet')
        alpha.say(f'Is it ready? [fixture:consult=Beta,consulted_script={first}]')
        wait('"not yet" at Alpha', lambda: told(alpha, '[report: progress] tests run'), 40)
        [c] = commissions(alpha).values()
        assert stands(c) == ('progress', True), c
        beta.restart()
        time.sleep(2)
        end(root, 'tests')
        [o] = wait('the verdict at Alpha', lambda: told(alpha, '[report: done] All pass; it is ready'), 60)
        c = commissions(alpha)[c['id']]
        assert stands(c) == ('done', False) and c['state']['original'] == o['id'], c
        wait('its obligation', lambda: rows(flag, "SELECT 1 FROM obligations WHERE state = 'returned'"))
        one_question(flag)
        assert len(asked(beta)) == 1, asked(beta)


def journey_c2():
    with nodes(6_000) as (alpha, beta, flag, root):
        does = script(root, 'does', 'reply=I will tell you later')
        alpha.say(f'Is it ready? [fixture:consult=Beta,consulted_script={does}]')
        wait('"later" at Alpha', lambda: told(alpha, 'I will tell you later'), 40)
        [c] = commissions(alpha).values()
        assert stands(c)[1], c
        script(root, 'does', 'report=done:Yes, it is', 'reply=Finished')
        wait('the reminder at Beta', lambda: told(beta, '[core] Reminder 1'), 40)
        wait('the verdict at Alpha', lambda: told(alpha, '[report: done] Yes'), 40)
        assert stands(commissions(alpha)[c['id']]) == ('done', False)
        one_question(flag)


def old_answers(flag, key, obligation, kind, text):
    """The old engine takes a pending request and its topic answers it."""
    with contextlib.closing(sqlite3.connect(flag, timeout=10)) as db, db:
        [(requester,)] = db.execute('SELECT requester FROM requests WHERE consultation = ?', (key,))
        db.execute('INSERT INTO obligations(id, requester, executor, instruction, author, state, created_at) '
                   "VALUES(?, ?, ?, ?, ?, 'open', 0)",
                   (obligation, requester, f'{CHAT}:10', f'i-{obligation}',
                    json.dumps({'kind': 'session_request', 'from': requester, 'consultation': key})))
        db.execute("UPDATE requests SET state = 'taken', obligation = ? WHERE consultation = ?", (obligation, key))
        db.execute('INSERT INTO obligation_events(event_id, obligation, kind, body, emitted_by, emitted_at) '
                   "VALUES(?, ?, ?, ?, 'old', 1)", (f'{obligation}:1', obligation, kind, json.dumps({'text': text})))


def journey_d():
    with nodes(6_000) as (alpha, _, flag, _):
        with contextlib.closing(sqlite3.connect(flag, timeout=10)) as db, db:
            db.execute("INSERT INTO conversations(id, name, at) VALUES(?, 'Gamma', 0)", (f'{CHAT}:10',))
        pending = lambda: [k for (k,) in rows(flag, "SELECT consultation FROM requests WHERE state = 'pending'")]
        alpha.say('Is it ready? [fixture:consult=Gamma]')
        [cid] = wait('the request', pending)
        old_answers(flag, cid, 'q1', 'final_unconfirmed', 'Not yet, tests running')
        wait('"not yet" at Alpha', lambda: told(alpha, 'Not yet, tests running'), 40)
        assert stands(commissions(alpha)[cid]) == ('answered', True), commissions(alpha)
        [again] = wait('the question once more, at the check date', pending, 40)
        # The number of the check date, the second one where the answer was slow.
        assert again.rpartition('~')[0] == cid, again
        old_answers(flag, again, 'q2', 'completed', 'All pass')
        [o] = wait('the verdict', lambda: told(alpha, 'All pass'), 40)
        c = commissions(alpha)[cid]
        assert stands(c) == ('done', False) and c['state']['original'] == o['id'], c
        assert sum(o['author']['kind'] == 'human' for o in alpha.observe()['originals']) == 1


def under_a_stop():
    def order(node, name):
        node.say(f'/{name}', control={'command': f'/{name}', 'args': ''})

    def turns(node):
        return len(node.observe()['turns'])

    with nodes(6_000) as (alpha, beta, flag, root):
        does = script(root, 'does', 'reply=I will tell you later')
        start = script(root, 'start', worker(root, 'W'), 'reply=It runs')
        # In this order: a return repeats what the person wrote after the question.
        alpha.say(f'Start it [fixture:script={start}]')
        wait('the worker', lambda: answered(alpha, 'It runs'))
        alpha.say(f'Is it ready? [fixture:consult=Beta,consulted_script={does}]')
        wait('"later" at Alpha', lambda: settled(told(alpha, 'I will tell you later')), 40)
        script(root, 'does', 'report=done:Yes, it is', 'reply=Finished')
        for node, comes, what in ((beta, lambda: None, '[core] Reminder'),
                                  (alpha, lambda: end(root, 'W'), 'Your worker «W')):
            order(node, 'stop')
            wait('stopped', lambda n=node: n.observe()['conversations'][0]['stop_state'] == 'stopped')
            before = turns(node)
            comes()
            time.sleep(10)  # more than its check date
            assert turns(node) == before, 'a turn under a Stop'
            order(node, 'resume')
            wait(f'{what}, after the resume', lambda n=node, w=what: settled(told(n, w)), 40)
            assert len(told(node, what)) == 1, told(node, what)
        one_question(flag)


def never():
    with nodes(1_500) as (alpha, beta, flag, root):
        does = script(root, 'does', 'reply=later')
        start = script(root, 'start', worker(root, 'Stuck'), 'reply=It runs')
        alpha.say(f'Start it [fixture:script={start}]')
        wait('the worker', lambda: commissions(alpha))
        [stuck] = commissions(alpha)
        alpha.say(f'And ask [fixture:consult=Beta,consulted_script={does}]')
        wait('both blocked', lambda: len(commissions(alpha)) == 2 and all(
            stands(c) == ('blocked', True) for c in commissions(alpha).values()), 90)
        assert not answered(alpha, 'Blocked: '), 'the person is told of what needs nothing of them'
        reminders = len(told(beta, '[core] Reminder'))
        checks = len([o for o in alpha.observe()['originals'] if stuck in o['text'] and o['author']['kind'] == 'core'])
        assert (reminders, checks) == (3, 4), (reminders, checks)
        # What is asked to another entry is checked there; here, only the end of it.
        assert len(told(alpha, 'asked to Beta')) <= 1, told(alpha, 'asked to Beta')
        time.sleep(5)
        assert len(told(beta, '[core] Reminder')) == 3, 'reminded without end'
        [other] = set(commissions(alpha)) - {stuck}
        for cid in (stuck, other):
            alpha.say(f'Leave commission {cid}, which is still open [fixture:report=declined:not needed]')
            wait('it closed by its owner', lambda: stands(commissions(alpha)[cid]) == ('declined', False), 40)
        wait('withdrawn at the ledger', lambda: rows(flag, "SELECT 1 FROM obligations WHERE state = 'withdrawn'"))


def held():
    def pending():
        alpha.say('/pending', control={'command': '/pending', 'args': ''})
        before = len(listed)
        listed[:] = wait('the list', lambda: (lambda got: got if len(got) > before else None)(
            answered(alpha, 'Waiting for you in Alpha: ')))
        return listed[-1]['text']

    def checks():
        return [o['text'] for o in alpha.observe()['originals'] if o['text'].startswith('[core] Check ')]

    listed = []
    braked = {'automatic_limit': 3, 'human_goal_limit': 3, 'wait_backoff_ms': 0}
    j_direct.Node.own = {'Alpha': {'role': {'name': 'general'}}, 'Beta': {'core': braked}}
    try:
        with nodes(8_000) as (alpha, beta, flag, root):
            assert pending().startswith('Waiting for you in Alpha: 0\n'), listed
            beta.say('Start [fixture:goal=Polish the draft,repeat_continuations]')
            wait('the brake', lambda: beta.observe()['conversations'][0].get('loop_paused'), 60)
            wait('its row', lambda: rows(flag, "SELECT 1 FROM holds WHERE kind = 'loop_brake'"))
            # The check repeats the question: this one reads the script too.
            does = script(root, 'does', 'reply=Noted')
            alpha.say(f'Is it ready? [fixture:consult=Beta,consulted_script={does}]')
            [d] = wait("the answer to the request", lambda: answered(alpha, 'Consulting ('))
            says = 'It is held by the loop brake since '
            assert says in d['text'] and "a person's message there" in d['text'], d['text']
            assert d['text'].endswith('Requests that waited there before this one: 0.'), d['text']
            wait('it waits there', lambda: rows(flag, 'SELECT 1 FROM holds WHERE waiting = 1'))
            first = wait('the first check', checks, 30)
            assert says in first[0] and 'Requests that wait there: 1.' in first[0], first
            text = pending()
            # An event or an answer lifts this one too: it does not count as the person's.
            assert text.startswith('Waiting for you in Alpha: 0\n'), text
            assert '\n- #Beta is held by the loop brake since ' in text, text
            assert beta.observe()['conversations'][0].get('loop_paused'), 'a request lifted it'
            wait('it was read', lambda: settled(told(alpha, '[core] Check 1')))
            script(root, 'does', 'slow=60000')
            beta.say('Enough, the draft is done [fixture:goal_clear]')
            wait('lifted', lambda: not rows(flag, 'SELECT 1 FROM holds'))
            assert pending().startswith('Waiting for you in Alpha: 0\n'), listed
            _, second = wait('the next check', lambda: (lambda c: c if len(c) == 2 else None)(checks()), 40)
            assert 'held' not in second and 'There is no word since ' in second, second
            wait('its turn', lambda: len(alpha.observe()['turns']) >= 3)
            view = alpha.observe()
            assert len(view['turns']) == 3, view['turns']
            assert [o['author']['kind'] for o in view['originals']] == ['human', 'core', 'core'], view['originals']
    finally:
        j_direct.Node.own = {}


if __name__ == '__main__':
    run([('B two workers end at different times, across a restart', journey_b),
         ('C the verdict arrives with no second question', journey_c),
         ('C2 the check date wakes an executor that forgot', journey_c2),
         ('D a topic of the old engine is asked again at the check date', journey_d),
         ('S neither a reminder nor a worker opens a turn under a Stop', under_a_stop),
         ('N what never ends is blocked, shown and closed by its owner', never),
         ('H whoever asks one that is held is told so, until a person lifts it', held)])
