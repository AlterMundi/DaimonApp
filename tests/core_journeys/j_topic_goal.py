#!/usr/bin/env python3
"""One conversation changes another's goal (`g-session-self-goal`): production
entries on one engine flag store, the reference adapter and a fake Bot API.

T1. on the person's message, Alpha sets, pauses, resumes and completes Beta's
    goal: Beta's core applies each with no turn for the request, shows it once
    in Beta's topic, and Alpha gets one answer.
T2. with no person behind it, any topic changes another's goal as itself,
    shown in that topic, though no person wrote there yet, and with its
    author in the log; one the person
    restricted (`coordinates: false`) does not.
T3. what the person paused in Beta stays, and Alpha is told why and the way
    out; a pause Beta made itself is lifted.
T4. asked while Beta's entry is down, and with Beta restarted after: applied
    once, answered once.
T5. on the words of somebody who is not the person, no goal is changed, not
    by the topic that Alpha asks for them either, in its own entry; on the
    person's own words the same request changes it.

usage: j_topic_goal.py <daimon-test-entry> <daimon-reference-adapter>
"""
import json
import time

from harness import run
from j_direct import Node, answers, asked, pair, rows
from j_files import wait


def goal(node):
    return next(iter(node.observe()['goals']), {})


def ask(node, change, to='Beta', n=1):
    """The person asks it in `node`; the text of the answer that comes back. Asked while the turn
    that told the last answer still runs, it would be read into that turn."""
    wait('the last answer told', lambda: all(o['phase']['phase'] == 'answered' for o in node.observe()['originals'])
         and all(t['state'] == 'finished' for t in node.observe()['turns']), 30)
    node.say(f'Change its goal [fixture:topic_goal={to}/{change}]')
    return wait(f'the answer to {change}', lambda: len(answers(node, to)) == n and answers(node, to)[-1]['text'], 30)


def command(node, line):
    name, _, args = line.partition(' ')
    node.say(line, control={'command': name, 'args': args})


def shown(node, words):
    """What the topic shows of the change."""
    return [m for m in node.bot.sent if str(m.get('message_thread_id')) == str(node.thread) and words in m.get('text', '')]


def by_the_persons_word():
    with pair() as (alpha, beta, flag):
        beta.say('Hello')  # its topic has a home to show things in
        wait("Beta's first answer", lambda: any(t['result'] for t in beta.observe()['turns']))
        for n, (change, status, what) in enumerate([
                ('set:Ship the plan', 'active', 'set'), ('pause', 'paused', 'paused'),
                ('resume', 'active', 'resumed'), ('clear', 'complete', 'cleared')], 1):
            text = ask(alpha, change, n=n)
            assert f'The goal was {what}' in text and 'Ship the plan' in text, text
            g = goal(beta)
            assert (g['objective'], g['status']) == ('Ship the plan', status), g
            assert g['updated_by']['kind'] == 'session' and g['updated_by']['id'] == alpha.key, g
            wait(f'{what}, shown in Beta', lambda w=what: len(shown(beta, f'#Alpha {w} the goal')) == 1)
        requests = {o['id'] for o in asked(beta)}
        assert len(requests) == 4, asked(beta)
        assert not [t for t in beta.observe()['turns'] if requests & set(t['originals'])], 'a request reached the harness'
        wait('every receipt', lambda: rows(
            flag, 'SELECT count(*), count(receipt) FROM obligation_events') == [(4, 4)])


def alone():
    for restricted in (False, True):
        Node.own = {'Beta': {'coordinates': False}} if restricted else {}
        try:
            with pair('Gamma') as (alpha, beta, gamma, flag):
                path = alpha.root.parent / 's'
                path.write_text('[fixture:topic_goal=Gamma/set:Take this]')
                alpha.say(f'Ask Beta [fixture:consult=Beta,consulted_script={path}]')
                wait('the request at Beta', lambda: asked(beta))
                if not restricted:
                    wait("Gamma's goal", lambda: goal(gamma).get('objective') == 'Take this', 30)
                    by = goal(gamma)['updated_by']
                    assert (by['kind'], by['id']) == ('session', beta.key), by
                    wait('shown in Gamma', lambda: len(shown(gamma, '#Beta set the goal')) == 1)
                    log = [json.loads(e)['kind'] for e, in rows(gamma.root / 'entry' / 'core.sqlite', 'SELECT body FROM outbox')]
                    assert [e['by'] for e in log if e['event'] == 'goal_changed'] == [by], log
                    continue
                wait("Beta's answer", lambda: answers(alpha, 'Beta'), 30)
                time.sleep(2)
                assert not goal(gamma) and not asked(gamma), gamma.observe()['originals']
                assert not beta.observe()['consultations']
        finally:
            Node.own = {}


def the_persons_pause_stays():
    with pair() as (alpha, beta, _):
        command(beta, '/goal Mind the store')
        wait("the person's goal", lambda: goal(beta).get('objective') == 'Mind the store')
        command(beta, '/goal pause')
        wait("the person's pause", lambda: goal(beta).get('status') == 'paused')
        before = goal(beta)
        for n, change in enumerate(('resume', 'set:Another', 'clear'), 1):
            text = ask(alpha, change, n=n)
            assert 'a person paused that goal' in text and '/goal resume' in text, text
            assert goal(beta) == before, (change, goal(beta))
        command(beta, '/goal resume')
        wait('it goes on', lambda: goal(beta).get('status') == 'active')
        assert 'The goal was paused' in ask(alpha, 'pause', n=4)
        assert 'The goal was resumed' in ask(alpha, 'resume', n=5)


def across_a_restart():
    with pair() as (alpha, beta, flag):
        beta.entry.kill()
        beta.entry.wait(10)
        alpha.say('Give it a goal [fixture:topic_goal=Beta/set:Ship the plan]')
        wait('the request in the ledger', lambda: rows(flag, 'SELECT 1 FROM obligations'))
        beta.start()
        wait('the goal', lambda: goal(beta).get('objective') == 'Ship the plan', 30)
        beta.restart()
        wait('the answer', lambda: answers(alpha, 'Beta'), 30)
        alpha.restart()
        time.sleep(3)
        g = goal(beta)
        assert len(answers(alpha, 'Beta')) == 1 and len(asked(beta)) == 1 and g['updated_by']['kind'] == 'session', g


def for_a_stranger():
    with pair('Gamma') as (alpha, beta, gamma, _):
        path = alpha.root.parent / 's'
        path.write_text('[fixture:topic_goal=Gamma/set:Theirs]')
        alpha.say('Give it mine [fixture:topic_goal=Gamma/set:Theirs]', person=200)
        wait('the turn for them', lambda: any(t['result'] for t in alpha.observe()['turns']))
        alpha.say(f'Ask Beta [fixture:consult=Beta,consulted_script={path}]', person=200)
        wait("Beta's answer", lambda: answers(alpha, 'Beta'), 30)
        time.sleep(2)
        assert not goal(gamma) and not asked(gamma), gamma.observe()['originals']
        assert not beta.observe()['consultations']
        alpha.say(f'Ask Beta [fixture:consult=Beta,consulted_script={path}]')
        wait("Gamma's goal", lambda: goal(gamma).get('objective') == 'Theirs', 30)


if __name__ == '__main__':
    run([('T1 on the person\'s word a topic sets, pauses, resumes and completes another\'s goal', by_the_persons_word),
         ('T2 with no person behind it any topic does as itself, unless the person restricted it', alone),
         ('T3 a goal the person paused stays, and the way out is told', the_persons_pause_stays),
         ('T4 asked across a restart: applied and answered once', across_a_restart),
         ('T5 on a stranger\'s words no topic changes a goal, nor does one asked for them', for_a_stranger)])
