#!/usr/bin/env python3
"""The daimon's general conversation coordinates the others from the new core:
production entries on one engine flag store, the reference adapter and a fake
Bot API. The first node serves with the general's role; no Gateway runs.

R. the person's message goes on to the topic that owns the work, word for
   word: shown there, on their authority, and its answer comes back to them.
   Another person's words are never handed on as theirs.
D. the destination picked when it is asked is the one that gets it, though
   the names of the topics change meanwhile, across restarts and a second
   delivery of the same message.
B. more work than the bound: what is over it waits, in order, and goes out by
   itself as each answer comes, with no message and no turn for that.
G. the person asks for another topic's goal to be paused, resumed or
   completed: each is applied there once, with its receipt, and told to them.
U. a goal the person paused in its own topic goes on when they ask the
   general for it themselves, from Telegram or the app, and the topic is told
   who asked and through where. On anything else (a heartbeat, what was said
   in a voice dialogue, a workflow's result, what comes back of an earlier
   request, another conversation, another person, or their message read in
   one turn with an answer or with the goal's work: that message is given
   again, alone, and there it counts, unless they took it back, paused it
   again or stopped that topic since) it stays as they left it,
   and so does a topic they stopped.
P. by the person's standing grant it reads and changes another topic's goal by
   itself, only at the revision it read; without the grant, or on somebody
   else's words, it does not.
A. an arbiter answers each one's requests up to its quota, declines the next
   with the time it opens, and its /status tells the use.
E. end to end: one message puts two topics to work; one asks for a decision,
   which waits for the person until they give it; the results reach them.

usage: j_integradora.py <daimon-test-entry> <daimon-reference-adapter>
"""
import contextlib
import json
import re
import time

from harness import run
from j_commissions import answered, end, script, told, worker
from j_direct import Node, answers, asked, flag_cli, pair, rows
from j_files import wait
from j_topic_goal import command, goal, shown

GENERAL = {'role': {'name': 'general'}}


@contextlib.contextmanager
def general(*more, core=None, **own):
    """Alpha is the general, with the topics named besides."""
    Node.own = {'Alpha': {**GENERAL, **({'core': core} if core else {})}, **own}
    try:
        with pair(*more) as made:
            yield (*made, made[0].root.parent)
    finally:
        Node.own = {}


def read(node, text):
    """How many inputs of the harness have this text."""
    return sum(text in h['text'] for p in (node.root / 'entry' / 'adapter').glob('native-*.json')
               for h in json.loads(p.read_text())['history'])


def configured(node, **changes):
    path = node.root / 'entry.json'
    config = json.loads(path.read_text())
    config['conversation'].update(changes)
    path.write_text(json.dumps(config))


def routes_an_original():
    with general() as (alpha, beta, flag, _):
        alpha.say('The pump at the north well fails: look at it [fixture:consult=Beta,hand_over]')
        [o] = wait('the request at Beta', lambda: asked(beta))
        assert "human's message in #Alpha, handed over word for word" in o['text'], o
        assert 'The pump at the north well fails: look at it' in o['text'], o
        assert (o['author']['id'], o['author']['words']) == (alpha.key, 'person'), o['author']
        wait('it is shown in its topic', lambda: len(shown(beta, '← Request from #Alpha')) == 1)
        [back] = wait('the answer at the general', lambda: answers(alpha, 'Beta'), 30)
        wait('what the general says of it', lambda: back['id'] in {
            o for t in alpha.observe()['turns'] if t['result'] for o in t['originals']}, 30)
        assert len(rows(flag, 'SELECT 1 FROM obligations')) == 1
        # By its name and by its key it is one conversation: the message goes there once.
        alpha.say(f'And at the south well [fixture:consult=Beta+{beta.key},hand_over]')
        wait('it is told', lambda: [o for o in alpha.observe()['originals'] if f'Nothing was sent to {beta.key}' in o['text']], 30)
        time.sleep(2)
        assert len(asked(beta)) == 2 and len(rows(flag, 'SELECT 1 FROM obligations')) == 2, asked(beta)
        # Another person's words are not handed over as the paired human's.
        alpha.say('Look at mine too [fixture:consult=Beta,hand_over]', person=200)
        wait('that turn', lambda: all(t['result'] for t in alpha.observe()['turns']) and read(alpha, 'Look at mine too'))
        time.sleep(2)
        assert len(asked(beta)) == 2 and not read(beta, 'Look at mine too'), asked(beta)


def keeps_the_destination():
    with general('Gamma') as (alpha, beta, gamma, flag, _):
        beta.entry.kill()
        beta.entry.wait(10)
        alpha.say('Let #Beta see to it [fixture:consult=Beta]')
        wait('the request in the ledger', lambda: rows(flag, 'SELECT 1 FROM obligations'))
        # Another topic takes the name, and the one picked gets a new one.
        configured(beta, name='Old Beta')
        configured(gamma, name='Beta')
        gamma.restart()
        alpha.restart()
        beta.start()
        [o] = wait('the request where it was picked', lambda: asked(beta), 30)
        # The same message once more, as a poll that was not confirmed.
        alpha.n -= 1
        alpha.say('Let #Beta see to it [fixture:consult=Beta]')
        [back] = wait('its one answer', lambda: answers(alpha, 'Beta'), 30)
        beta.restart()
        alpha.restart()
        time.sleep(3)
        assert not asked(gamma), asked(gamma)
        assert [r['id'] for r in asked(beta)] == [o['id']], asked(beta)
        assert [a['id'] for a in answers(alpha, 'Beta')] == [back['id']]
        assert rows(flag, 'SELECT executor FROM obligations') == [(beta.key,)]


def bounded():
    with general('Gamma', 'Delta', core={'open_requests_limit': 2}) as (alpha, beta, gamma, delta, flag, root):
        slow = script(root, 'slow', 'slow=6000', 'reply=Done there')
        for to in ('Beta', 'Gamma', 'Delta'):
            alpha.say(f'Work for {to} [fixture:consult={to},consulted_script={slow}]')
            wait(f'{to} asked', lambda t=to: read(alpha, f'Work for {t}'))
        wait('two work', lambda: asked(beta) and asked(gamma))
        wait('at rest', lambda: all(t['result'] for t in alpha.observe()['turns']))
        assert not asked(delta) and len(rows(flag, 'SELECT 1 FROM obligations')) == 2
        command(alpha, '/pending')
        wait('the person sees what waits', lambda: shown(alpha, 'fewer than 2 requests'))
        alpha.restart()
        wait('the third, by itself', lambda: asked(delta), 40)
        assert answers(alpha, 'Beta') or answers(alpha, 'Gamma'), 'it went out before a place was free'
        for to in ('Beta', 'Gamma', 'Delta'):
            wait(f'the answer of {to}', lambda t=to: len(answers(alpha, t)) == 1, 40)
        people = [o for o in alpha.observe()['originals'] if o['author']['kind'] == 'human']
        assert len([o for o in people if 'Work for' in o['text']]) == 3, people


def the_persons_word():
    with general() as (alpha, beta, flag, _):
        command(beta, '/goal Mind the store')
        wait("Beta's goal", lambda: goal(beta).get('objective') == 'Mind the store')
        # A workflow's result may be anybody's words: nothing is changed on it.
        flag_cli(alpha.flag_path, 'admit', alpha.key, 'old', 'mailbox', 'return', 'workflow:w1', json.dumps({
            'return': 'workflow_attention', 'id': 'w1', 'dedup': 'workflow:w1',
            'text': 'The survey ended. Let Beta rest [fixture:topic_goal=Beta/pause]'}))
        wait('it is read', lambda: read(alpha, 'The survey ended') and all(t['result'] for t in alpha.observe()['turns']), 30)
        time.sleep(2)
        assert goal(beta)['status'] == 'active' and not asked(beta), goal(beta)
        for n, (change, status, what) in enumerate([
                ('pause', 'paused', 'paused'), ('resume', 'active', 'resumed'), ('clear', 'complete', 'cleared')], 1):
            alpha.say(f'Have #Beta {change} its goal [fixture:topic_goal=Beta/{change},reply=Asked]')
            wait(what, lambda s=status: goal(beta).get('status') == s, 30)
            [*_, back] = wait('its outcome at the general', lambda n=n: len(answers(alpha, 'Beta')) == n and answers(alpha, 'Beta'), 30)
            assert f'The goal was {what}' in back['text'], back
            wait('told to the person', lambda n=n, w=what: len(answered(alpha, f'The goal was {w}')) == 1, 30)
            assert len(shown(beta, f'#Alpha {what} the goal')) == 1
        before = goal(beta)
        # The last message again, and both start again: nothing is applied twice.
        alpha.n -= 1
        alpha.say('Have #Beta clear its goal [fixture:topic_goal=Beta/clear,reply=Asked]')
        alpha.restart()
        beta.restart()
        time.sleep(3)
        assert goal(beta) == before and len(asked(beta)) == 3, goal(beta)
        wait('every receipt', lambda: rows(flag, 'SELECT count(*), count(receipt) FROM obligation_events') == [(3, 3)])


def the_persons_pause():
    with general('Gamma') as (alpha, beta, gamma, flag, root):
        command(beta, '/goal Mind the store')
        wait("Beta's goal", lambda: goal(beta).get('objective') == 'Mind the store')
        resume = '[fixture:topic_goal=Beta/resume,reply=Asked]'

        def paused():
            command(beta, '/goal pause')
            wait('paused by the person', lambda: goal(beta).get('status') == 'paused' and goal(beta)['paused_by']['kind'] == 'human')
            return goal(beta)

        def at_rest(node, text):
            wait(f'{text!r} is read', lambda: read(node, text) and all(t['result'] for t in node.observe()['turns']), 40)

        def stays(before, why):
            time.sleep(2)
            assert goal(beta) == before, (why, goal(beta))
            assert not shown(beta, 'resumed the goal'), (why, shown(beta, 'resumed the goal'))

        def back(node, n):
            return wait('what came of it', lambda: len(answers(node, 'Beta')) == n and answers(node, 'Beta')[-1]['text'], 30)

        def comes(ident, entry, payload):
            flag_cli(flag, 'admit', alpha.key, 'old', entry, 'return', ident, json.dumps({**payload, 'dedup': ident}))

        before = paused()
        # The producer's batch, with nobody's words: it is asked, and declined with the way out.
        comes('heartbeat:1', 'heartbeat', {'heartbeat': {'return_id': 'r1', 'revision': '1', 'lane': 'reports'},
                                           'text': f'A report changed {resume}'})
        text = back(alpha, 1)
        assert 'a person paused that goal' in text and "they ask the daimon's general conversation" in text and '/goal resume' in text, text
        stays(before, 'a heartbeat')
        # What may be anybody's words asks nothing at all.
        comes('live-voice:1', 'mailbox', {'text': f'Said in the dialogue: let Beta go on {resume}'})
        at_rest(alpha, 'Said in the dialogue')
        comes('workflow:w1', 'mailbox', {'return': 'workflow_attention', 'id': 'w1', 'text': f'The survey ended {resume}'})
        at_rest(alpha, 'The survey ended')
        alpha.say(f'Somebody else asks for Beta {resume}', person=200)
        at_rest(alpha, 'Somebody else asks')
        assert len(asked(beta)) == 1, asked(beta)
        stays(before, "somebody else's words")
        # Another conversation, on the person's own message there, and asked by the general on one of theirs.
        gamma.say(f'Let Beta go on {resume}')
        assert 'a person paused that goal' in back(gamma, 1)
        path = script(root, 'g', 'topic_goal=Beta/resume', 'reply=Tried')
        alpha.say(f'Work [fixture:consult=Gamma,consulted_script={path}]')
        assert 'a person paused that goal' in back(gamma, 2)
        stays(before, 'another conversation')
        # What comes back of an earlier request of theirs is not their asking for it.
        wait('at rest', lambda: all(t['result'] for t in alpha.observe()['turns']) and answers(alpha, 'Gamma'), 30)
        (alpha.root / 'entry' / 'adapter' / 'directives.json').write_text(json.dumps({'The count is done': resume}))
        alpha.say(f"Ask it [fixture:consult=Gamma,consulted_script={script(root, 'h', 'reply=The count is done')}]")
        assert 'a person paused that goal' in back(alpha, 2)
        stays(before, 'a return')

        # A turn is worth the least of its inputs: their message read together with
        # something else is not their asking, whichever came first. It is given again,
        # alone: there it is, and nothing else of it is done twice.
        def at_ease(node):
            view = node.observe()
            return all(t['result'] for t in view['turns']) and not any(
                o['outcome'] in ('queued', 'in_flight') for o in view['originals'])

        def refused(n):
            text = back(alpha, n)
            assert 'a person paused that goal' in text, text
            return 'given to you again, alone' in text

        def ids(text, again):
            return [o['id'] for o in alpha.observe()['originals'] if o['text'].startswith(text)
                    and o['author']['kind'] == 'human' and bool(o.get('again')) == again]

        def turns_of(original):
            return [t for t in alpha.observe()['turns'] if original in t['originals']]

        def alone(text):
            """Given twice: with something else, then by itself."""
            wait(f'{text} is given again', lambda: ids(text, True) and all(t['result'] for t in turns_of(ids(text, True)[0]))
                 and turns_of(ids(text, True)[0]), 40)
            [first], [again] = ids(text, False), ids(text, True)
            [one], [two] = turns_of(first), turns_of(again)
            assert len(one['originals']) > 1 or one['continuation'], one
            assert two['originals'] == [again] and not two['continuation'], two

        acts, given = '[fixture:topic_goal=Beta/resume,acts]', alpha.root / 'entry' / 'adapter' / 'directives.json'
        wait('at rest', lambda: at_ease(alpha), 30)
        # The answer asks for it, not they: given again, their message asks for nothing.
        given.write_text(json.dumps({'The second count': acts}))
        alpha.say(f"Ask it twice [fixture:slow=5000,consult=Gamma,consulted_script={script(root, 'i', 'reply=The second count')}]")
        assert refused(3)
        alone('Ask it twice')
        wait('at rest', lambda: at_ease(alpha), 40)
        stays(before, 'an answer that joined their turn')
        assert len([o for o in asked(gamma) if 'Ask it twice' in o['text']]) == 1, asked(gamma)
        # Their message, with something else to do besides, joins an answer's turn.
        given.write_text(json.dumps({'The third count': '[fixture:slow=5000]'}))
        alpha.say(f"Ask it again [fixture:consult=Gamma,consulted_script={script(root, 'j', 'reply=The third count')}]")
        wait("the answer's turn", lambda: any(not t['result'] and any(
            'The third count' in o['text'] and o['id'] in t['originals'] for o in alpha.observe()['originals'])
            for t in alpha.observe()['turns']), 30)
        alpha.say('Thanks, go on [fixture:topic_goal=Beta/resume,person=Buy the soil/It ran out,acts]')
        assert refused(4)
        assert goal(beta) == before, goal(beta)
        wait('it goes on', lambda: goal(beta)['status'] == 'active', 40)
        assert 'The goal was resumed' in back(alpha, 5)
        alone('Thanks, go on')
        wait('at rest', lambda: at_ease(alpha), 40)
        assert len([c for c in alpha.observe()['consultations'] if 'Buy the soil' in c['question']]) == 1, 'done twice'

        def in_a_goal_turn(objective, text):
            command(alpha, f'/goal {objective} [fixture:slow=5000]')
            wait('a turn of the goal', lambda: any(t['continuation'] and t['state'] == 'running' for t in alpha.observe()['turns']), 30)
            alpha.say(f'{text} {acts}')

        def over():
            command(alpha, '/goal clear')
            wait('the goal is over', lambda: goal(alpha).get('status') not in ('active', 'paused'), 30)
            wait('at rest', lambda: at_ease(alpha), 40)
        paused()
        in_a_goal_turn('Tidy the shelves', 'Water the plants')
        assert refused(6)
        wait('it goes on', lambda: goal(beta)['status'] == 'active', 40)
        back(alpha, 7)
        alone('Water the plants')
        over()
        # A pause of theirs after they wrote it holds; so does a Stop of the general.
        paused()
        in_a_goal_turn('Sweep the floor', 'Air the room')
        assert refused(8)
        command(beta, '/goal pause')
        assert 'after they asked for it' in back(alpha, 9)
        over()
        in_a_goal_turn('Wash the windows', 'Light the lamps')
        assert refused(10)
        command(alpha, '/stop')
        wait('stopped', lambda: alpha.observe()['conversations'][0]['stop_state'] == 'stopped', 30)
        command(alpha, '/resume')
        wait('it goes on', lambda: not alpha.observe()['conversations'][0]['stopped'], 30)
        over()
        [dropped] = ids('Light the lamps', True)
        assert not turns_of(dropped) and len(answers(alpha, 'Beta')) == 10, answers(alpha, 'Beta')
        assert goal(beta)['status'] == 'paused', goal(beta)
        # They ask for it themselves: from Telegram, then from the app.
        alpha.say(f'Let Beta go on {resume}')
        wait('it goes on', lambda: goal(beta)['status'] == 'active', 30)
        assert 'The goal was resumed' in back(alpha, 11)
        assert goal(beta)['updated_by']['id'] == alpha.key, goal(beta)
        # The bot writes 40 messages a minute: a notice may wait for its turn.
        wait('the topic is told', lambda: len(shown(
            beta, '#Alpha resumed the goal of this conversation, asked by your paired human, through Telegram')) == 3, 90)
        wait('told to the person', lambda: answered(alpha, 'The goal was resumed'), 90)
        paused()
        flag_cli(flag, 'admit', alpha.key, 'old', 'web', 'human', 'web:u1', json.dumps({
            'client_id': 'u1', 'text': f'Beta may go on {resume}', 'author': 100,
            'client': {'surface': 'daimonapp-web', 'device': 'phone'},
            'return': {'surface': 'web', 'conversation': alpha.key, 'message': 'u1'}}))
        wait('it goes on again', lambda: goal(beta)['status'] == 'active', 30)
        wait('the topic is told', lambda: len(shown(beta, 'asked by your paired human, through DaimonApp')) == 1, 90)
        back(alpha, 12)
        # To read the goal first costs them nothing, though its answer comes in another turn.
        paused()
        reads = {'[report: done] Its goal is paused': '[fixture:topic_goal=Beta/resume,slow=2000]'}
        given.write_text(json.dumps(reads))
        alpha.say('Beta may start [fixture:topic_goal=Beta/show,reply=Looking]')
        assert 'Its goal is paused (a person paused it)' in back(alpha, 13)
        given.write_text(json.dumps({**reads, 'Beta may start': resume}))
        assert refused(14)
        wait('it goes on', lambda: goal(beta)['status'] == 'active', 40)
        assert 'The goal was resumed' in back(alpha, 15)
        wait('at rest', lambda: at_ease(alpha), 40)
        # What they wrote after it goes with it: whether that takes it back is read, not guessed here.
        paused()
        in_a_goal_turn('Rake the leaves', 'Feed the cat')
        assert refused(16)
        alpha.say('No, forget it: leave Beta paused')
        given.write_text(json.dumps({'Feed the cat': '[fixture:reply=It stays paused]'}))
        wait('both are read', lambda: any('they also wrote' in h['text'] and h['text'].endswith('\n> No, forget it: leave Beta paused')
             for p in (alpha.root / 'entry' / 'adapter').glob('native-*.json') for h in json.loads(p.read_text())['history']), 40)
        over()
        assert goal(beta)['status'] == 'paused', goal(beta)
        # A Stop of theirs there, after they asked, ends that request, though they lift it themselves.
        in_a_goal_turn('Mend the fence', 'Oil the hinge')
        assert refused(17)
        command(beta, '/stop')
        wait('stopped', lambda: beta.observe()['conversations'][0]['stop_state'] == 'stopped', 30)
        command(beta, '/resume')
        wait('it goes on', lambda: not beta.observe()['conversations'][0]['stopped'], 30)
        assert 'after they asked for it' in back(alpha, 18)
        over()
        # So does a pause, though the general was down and received both late.
        command(beta, '/goal resume')
        wait('it goes on', lambda: goal(beta)['status'] == 'active', 30)
        alpha.entry.kill()
        alpha.entry.wait(10)
        alpha.say(f'Let Beta go on again {resume}')
        time.sleep(.1)
        paused()
        alpha.start()
        assert 'after they asked for it' in back(alpha, 19)
        assert goal(beta)['status'] == 'paused', goal(beta)
        # A Stop is not a pause.
        command(beta, '/stop')
        wait('stopped', lambda: [beta.observe()['conversations'][0][k] for k in ('stopped', 'stop_state')] == [True, 'stopped'], 30)
        before = goal(beta)
        alpha.say(f'And now let Beta go on {resume}')
        text = back(alpha, 20)
        assert 'a person stopped that conversation' in text, text
        wait('the topic is told of the last one', lambda: len(shown(beta, 'resumed the goal')) == 5, 90)
        time.sleep(2)
        assert goal(beta) == before and len(shown(beta, 'resumed the goal')) == 5, goal(beta)


def the_grant():
    for own in ({}, {'coordinates': False}):
        with general(**({'Beta': own} if own else {})) as (alpha, beta, _, root):
            command(alpha, '/goal Mind the store')
            wait("the general's goal", lambda: goal(alpha).get('objective') == 'Mind the store')

            # Beta is asked by a conversation, with no person behind the change.
            def tries(change, name):
                # Said while its goal runs, it would be steered into that turn.
                wait('the general is at rest', lambda: goal(alpha)['status'] != 'active' or goal(alpha).get('waiting'), 60)
                path = script(root, name, f'topic_goal=Alpha/{change}', 'reply=Tried')
                alpha.say(f'Work [fixture:consult=Beta,consulted_script={path}]')
                wait('Beta tried', lambda: all(o['outcome'] == 'settled' for o in asked(beta)
                                               if o['author']['id'] == alpha.key) and read(beta, str(path)), 30)

            tries('show', 'a')
            if own:
                time.sleep(2)
                assert not asked(alpha), 'it asked without the grant'
                continue
            def told_beta():
                return [o for o in answers(beta, 'Alpha') if o['author']['kind'] == 'conversation']
            [stands] = wait('what it is', told_beta, 30)
            revision = goal(alpha)['revision']
            assert f'active at revision {revision}, last changed by a person' in stands['text'], stands
            assert 'Mind the store' in stands['text'] and not shown(alpha, '#Beta read'), stands
            tries(f'{revision}?pause', 'b')
            wait('paused', lambda: goal(alpha)['status'] == 'paused')
            assert goal(alpha)['updated_by']['id'] == beta.key or goal(alpha)['paused_by']['id'] == beta.key, goal(alpha)
            wait('shown to the person', lambda: len(shown(alpha, '#Beta paused the goal')) == 1)
            before = goal(alpha)
            tries(f'{revision}?set:Another', 'c')
            wait('declined', lambda: any('Nothing changed: it is not at revision' in a['text']
                                         for a in told_beta()), 30)
            assert goal(alpha) == before, goal(alpha)
            # On somebody else's words, nothing: not read, not changed.
            n = len(asked(alpha))
            beta.say('Resume it for me [fixture:topic_goal=Alpha/resume]', person=200)
            wait('that turn', lambda: read(beta, 'Resume it for me') and all(t['result'] for t in beta.observe()['turns']))
            time.sleep(2)
            assert goal(alpha) == before and len(asked(alpha)) == n


def an_arbiter():
    def answered_by_beta(alpha, n):
        """So many answers came, and each was read in a turn that is over: what
        the person says next is not steered into it."""
        wait('its answer', lambda: len(answers(alpha, 'Beta')) == n and all(
            o['phase']['phase'] == 'answered' for o in alpha.observe()['originals']), 30)
    with general(Beta={'arbiter': {}}) as (alpha, beta, *_):
        for n in range(4):
            alpha.say(f'With no quota set, {n}? [fixture:arbiter=Beta]')
            answered_by_beta(alpha, n + 1)
        assert not [o for o in answers(alpha, 'Beta') if 'your quota' in o['text']], 'on by default'
    with general('Gamma', Beta={'arbiter': {'daily_requests_per_caller': 2, 'weekly_requests_per_caller': 5}}) as (
            alpha, beta, gamma, flag, _):
        def status():
            before = len(shown(beta, 'Status of'))
            command(beta, '/status')
            return wait('/status', lambda: shown(beta, 'Status of')[before:])[0]['text']
        assert 'Arbiter, requests by who asked: none this week' in status()
        for n in (1, 2):
            alpha.say(f'Which of the two, {n}? [fixture:arbiter=Beta]')
            answered_by_beta(alpha, n)
        beta.restart()
        alpha.say('And a third? [fixture:arbiter=Beta]')
        [*_, third] = wait('the refusal', lambda: len(answers(alpha, 'Beta')) == 3 and answers(alpha, 'Beta'), 30)
        assert '[report: declined] Not read, and not charged' in third['text'], third
        assert '2 of 2 today, 2 of 5 this week' in third['text'] and 'goal_wait with seconds' in third['text'], third
        opens = re.search(r'It opens at (21:00 on [0-9-]+ \(UTC-3\))', third['text'])
        assert opens and not read(beta, 'And a third?') and len(beta.observe()['turns']) == 2, (third, beta.observe()['turns'])
        [*_, over] = alpha.observe()['consultations']
        assert over['state'] != 'open' and over['commission']['state'] == 'declined', over
        [in_topic] = wait('the topic shows it', lambda: shown(beta, 'Request of #Alpha declined'))
        assert opens.group(1) in in_topic['text'], in_topic
        gamma.say('Mine? [fixture:arbiter=Beta]')
        wait("another one's own quota", lambda: answers(gamma, 'Beta'), 30)
        assert 'your quota' not in answers(gamma, 'Beta')[0]['text']
        told_ = status()
        assert '#Alpha: 2 of 2 today, 2 of 5 this week' in told_ and '#Gamma: 1 of 2 today' in told_, told_


def end_to_end():
    with general('Gamma') as (alpha, beta, gamma, flag, root):
        command(gamma, '/goal Tidy the archive')
        wait("Gamma's goal", lambda: goal(gamma).get('status') == 'active')
        finished = script(root, 'finished', 'report=done:The plan is ready', 'reply=Finished')
        begins = script(root, 'begins', worker(root, 'draft', finished),
                        'report=blocked:Which site goes first?', 'reply=I need a decision')
        # What the general does when Beta's question comes: it is the person's.
        asks = script(root, 'asks', 'person=Choose the first site/Beta cannot plan without it', 'reply=I need you: which site goes first?')
        alpha.say(f'Have the plan made and let Gamma rest meanwhile [fixture:consult=Beta,consulted_script={begins},topic_goal=Gamma/pause]')
        wait("Gamma's goal rests", lambda: goal(gamma).get('status') == 'paused', 30)
        wait('it is shown there', lambda: len(shown(gamma, '#Alpha paused the goal')) == 1)
        wait("Beta's question", lambda: told(alpha, '[report: blocked] Which site goes first?'), 30)
        [plan] = [c for c in alpha.observe()['consultations'] if c['to'] == 'Beta']
        # The fixture's model acts on what the prompt says: here, a message.
        alpha.say(f'Ask me what you need [fixture:script={asks}]')
        wait('the question reaches the person', lambda: answered(alpha, 'which site goes first?'), 30)
        command(alpha, '/pending')
        wait('it waits for them', lambda: any('Choose the first site' in m['text'] for m in shown(alpha, 'Waiting for you')))
        for n in (alpha, beta):
            n.restart()
        [item] = [c for c in alpha.observe()['consultations'] if 'Choose the first site' in c['question']]
        before = len(shown(alpha, 'Waiting for you'))
        alpha.say(f'The north one, on commission {item["id"]}, which is still open [fixture:report=done:The north one,reply=The north one it is]')
        wait('taken', lambda: answered(alpha, 'The north one it is'), 30)
        command(alpha, '/pending')
        # The entry may have been ended before it knew that the first list was
        # shown: this one then names that list below, as not confirmed.
        wait('nothing waits for them', lambda: [m for m in shown(alpha, 'Waiting for you')[before:]
                                                if 'Choose the first site' not in m['text'].split('Not confirmed')[0]], 60)
        # The result comes with what the person wrote meanwhile, directives too:
        # from here that script is what the general does with the result.
        script(root, 'asks', 'reply=It is ready and starts at the north one')
        end(root, 'draft')
        [done] = wait('the result at the general', lambda: told(alpha, '[report: done] The plan is ready'), 60)
        c = wait('the commission is closed', lambda: next(
            (c for c in alpha.observe()['consultations'] if c['id'] == plan['id'] and c['state']['state'] != 'open'), None))
        assert c['state']['original'] == done['id'], c
        wait('and told to the person', lambda: answered(alpha, 'It is ready and starts at the north one'), 30)
        alpha.say('Gamma may go on [fixture:topic_goal=Gamma/resume]')
        wait('it goes on', lambda: goal(gamma).get('status') == 'active', 30)
        assert len(rows(flag, 'SELECT 1 FROM obligations')) == 3, 'work was asked twice'


if __name__ == '__main__':
    run([('R the general hands the person\'s message to the topic that owns it, word for word', routes_an_original),
         ('D the destination picked is kept across renames, restarts and a repeated message', keeps_the_destination),
         ('B requests over the bound wait and go out by themselves in order', bounded),
         ('G the person has the general pause, resume and complete another topic\'s goal, once each', the_persons_word),
         ('U a goal the person paused goes on at their own word to the general, and on nothing else', the_persons_pause),
         ('P by the grant a topic reads and changes another\'s goal at the revision it read', the_grant),
         ('A an arbiter counts what each one asks and declines over the quota', an_arbiter),
         ('E the general dispatches, follows, asks the person and brings the results', end_to_end)])
