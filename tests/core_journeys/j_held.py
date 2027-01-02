#!/usr/bin/env python3
"""A request held until its conditions hold, on two production entries, the
reference adapter and a fake Bot API, as j_direct.py (`c-holds`).

H1. Alpha holds a request to Beta until a time and a file: nothing is asked
    while one of them is missing, also across a restart of Alpha's entry; then
    it is sent once with no turn of Alpha's, and Beta's answer returns.
    `/pending` shows the person what it waits for.
H2. a request that follows another commission: sent once that one is done;
    where it is declined, not sent, and Alpha is told once.
H3. the conditions come after it expired, with Alpha's entry down: not sent,
    and told once however many times the entry starts. While it waits,
    `rollback-check` names it.
H4. one that Alpha withdraws, or that waits when the person stops Alpha, is
    never sent; of the stopped one Alpha is told once, when it goes on.
H5. an earlier release would take a message given again, to resume a goal, for
    a new one: `rollback-check` names it while it waits and in its turn, and
    not once that turn ended.

usage: j_held.py <daimon-test-entry> <daimon-reference-adapter>
"""
import subprocess
import time

from harness import run
from j_commissions import commissions, stands
from j_direct import answers, asked, pair, rows
from j_files import BIN, wait
from j_integradora import general
from j_topic_goal import command, goal


def held(alpha, seconds, *when):
    """The person has Alpha hold a request to Beta. Its id."""
    before = set(commissions(alpha))
    alpha.say(f'Ask Beta later [fixture:held=Beta|{seconds}|{"|".join(when)}]')
    [cid] = wait('the held request', lambda: set(commissions(alpha)) - before)
    quiet(alpha)
    return cid


def quiet(node):
    # A turn cut by a restart before its harness had the message is withdrawn, with no result: another one gives it.
    wait(f'{node.name} at rest', lambda: [t for t in node.observe()['turns'] if t['result']]
         and all(t['result'] or t['state'] == 'withdrawn' for t in node.observe()['turns']))


def turns(node):
    return len(node.observe()['turns'])


def not_sent(node):
    return [o['text'] for o in node.observe()['originals'] if 'was not sent' in o['text']]


def nothing_asked(beta, flag):
    assert not asked(beta) and not rows(flag, 'SELECT 1 FROM requests')


def conditions():
    with pair() as (alpha, beta, flag):
        mark = alpha.root.parent / 'mark'
        cid = held(alpha, 600, 'time:6', f'file:{mark}')
        alpha.say('/pending', control={'command': '/pending', 'args': ''})
        [shown] = wait('what is pending', lambda: [m['text'] for m in alpha.bot.sent if 'Held until something' in m.get('text', '')])
        assert 'a request to Beta' in shown and str(mark) in shown and cid in shown, shown
        mark.write_text('0\n')
        time.sleep(2)
        nothing_asked(beta, flag)
        alpha.restart()
        before = turns(alpha)
        [request] = wait('the request at Beta', lambda: asked(beta), 60)
        assert request['text'].count('The held question') == 1, request
        assert turns(alpha) == before, 'Alpha ran a turn to send it'
        wait("Beta's answer", lambda: answers(alpha, 'Beta'), 30)
        time.sleep(3)
        assert len(asked(beta)) == len(answers(alpha, 'Beta')) == 1
        assert commissions(alpha)[cid]['to'] == 'Beta' and not not_sent(alpha)


def follows():
    for word in ('done', 'declined'):
        with pair() as (alpha, beta, flag):
            alpha.say('Run it [fixture:worker=tests|/nonexistent/never]')
            [first] = wait('the first commission', lambda: list(commissions(alpha)))
            quiet(alpha)
            cid = held(alpha, 600, f'after:{first}')
            nothing_asked(beta, flag)
            alpha.say(f'About commission {first}, which is still open [fixture:report={word}:so it is]')
            wait('it is closed', lambda: stands(commissions(alpha)[first]) == (word, False))
            if word == 'done':
                wait('the request at Beta', lambda: asked(beta), 60)
                continue
            [why] = wait('it is told', lambda: not_sent(alpha), 60)
            assert f'commission {first} ended as declined' in why and cid in why, why
            time.sleep(3)
            nothing_asked(beta, flag)
            assert len(not_sent(alpha)) == 1
            assert stands(commissions(alpha)[cid]) == ('declined', False)


def rollback(node):
    """What `rollback-check` says of an entry that is down."""
    p = subprocess.run([str(BIN / 'daimon-entry'), 'rollback-check', str(node.root / 'entry.json')],
                       capture_output=True, text=True, timeout=30)
    return p.returncode, p.stdout + p.stderr


def expires():
    with pair() as (alpha, beta, flag):
        mark = alpha.root.parent / 'mark'
        cid = held(alpha, 3, f'file:{mark}')
        alpha.entry.kill()
        alpha.entry.wait(10)
        # An earlier release would never send it.
        code, said = rollback(alpha)
        assert code == 1 and f'commission {cid} is a request held' in said, said
        mark.write_text('0\n')
        time.sleep(4)
        alpha.start()
        [why] = wait('it is told', lambda: not_sent(alpha), 60)
        assert 'expired' in why and cid in why, why
        for _ in range(2):
            quiet(alpha)
            alpha.restart()
            time.sleep(3)
            assert len(not_sent(alpha)) == 1, not_sent(alpha)
        nothing_asked(beta, flag)


def never():
    with pair() as (alpha, beta, flag):
        mark = alpha.root.parent / 'mark'
        cid = held(alpha, 600, f'file:{mark}')
        alpha.say(f'No need of commission {cid}, which is still open [fixture:report=declined:not needed]')
        wait('it is withdrawn', lambda: stands(commissions(alpha)[cid]) == ('declined', False))
        quiet(alpha)
        cid = held(alpha, 600, f'file:{mark}')
        alpha.say('/stop', control={'command': '/stop', 'args': ''})
        wait('the stop', lambda: alpha.observe()['conversations'][0]['stopped'])
        mark.write_text('0\n')
        time.sleep(3)
        assert not not_sent(alpha), 'told while it is stopped'
        alpha.say('/resume', control={'command': '/resume', 'args': ''})
        [why] = wait('it is told', lambda: not_sent(alpha), 60)
        assert cid in why and 'stopped' in why, why
        time.sleep(4)
        assert len(not_sent(alpha)) == 1
        nothing_asked(beta, flag)


def given_again():
    with general() as (alpha, beta, _, _):
        command(beta, '/goal Mind the store')
        wait("Beta's goal", lambda: goal(beta).get('status') == 'active')
        command(beta, '/goal pause')
        wait('paused', lambda: goal(beta)['status'] == 'paused')
        command(alpha, '/goal Tidy the shelves [fixture:slow=5000]')
        wait("the goal's turn", lambda: any(t['continuation'] and t['state'] == 'running' for t in alpha.observe()['turns']), 30)
        alpha.say('Let Beta go on [fixture:topic_goal=Beta/resume,acts,slow=6000]')

        def again():
            return [(o['id'], any(o['id'] in t['originals'] for t in alpha.observe()['turns']))
                    for o in alpha.observe()['originals'] if o.get('again')]
        # Waiting for its turn, and in it.
        for running in (False, True):
            [(given, _)] = wait(f'given again, in a turn: {running}', lambda r=running: [a for a in again() if a[1] == r], 60)
            alpha.entry.kill()
            alpha.entry.wait(10)
            code, said = rollback(alpha)
            assert code == 1 and f'message {given} is given again' in said, said
            alpha.start()
        command(alpha, '/goal clear')
        # A turn cut before its harness had the message is withdrawn, with no result: another one gives it.
        wait('it ended', lambda: all(t['result'] for t in alpha.observe()['turns'] if given in t['originals'] and t['state'] != 'withdrawn')
             and not any(o['outcome'] in ('queued', 'in_flight') for o in alpha.observe()['originals']), 60)
        alpha.entry.kill()
        alpha.entry.wait(10)
        code, said = rollback(alpha)
        assert code == 0 and 'given again' not in said, said


if __name__ == '__main__':
    raise SystemExit(run([
        ('H1 it is sent once when its time and file are there, with no turn of the asker', conditions),
        ('H2 it follows another commission, or is told why it does not', follows),
        ('H3 one that expired is not sent and is told once, across restarts', expires),
        ('H4 withdrawn or stopped it is never sent', never),
        ('H5 a message given again that is not finished keeps the entry from going back', given_again),
    ]))
