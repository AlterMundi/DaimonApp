#!/usr/bin/env python3
"""What reaches the daimon's general conversation and the topics it works
with, as their harness reads it: the production entry, the adapter of each
harness, the native fixtures and a fake Bot API. No account and no network.

S. the general reads, on every surface, who wrote and with what.
H. a general served by Claude takes the heartbeat and the topics' returns as
   inputs of their own, each with its author, after the turn that runs.
T. of two messages of the person's in one turn, the one meant goes to its
   topic, with what it replies to; one meant for a topic does not go on to
   another with that topic's answer.
J. an answer that arrives while a turn runs joins it, attributed and once,
   and the person gets both. If it was asked where somebody else than the
   paired human had written too, no other topic's goal is changed from then on, although that
   human opened the turn, until they write again.
W. on every harness, an answer, the end of external work and the outcome of
   another topic's goal come back as attributed inputs, once each.
Q. a message queued before the owner took its writer's account from the
   paired human is read, when its turn comes, as nobody's authority.
K. a topic that is handed work reads its project's open agreements and
   records a new one with one call.

usage: integradora_rows.py <daimon-test-entry> <daimon-reference-adapter>
(daimon-entry, daimon-engine-flag and the adapters are taken from beside them)
"""
import contextlib
import json
import os
import pathlib
import re
import sys
import tempfile
import time

import topic_rows
from topic_rows import Asker, history, topic  # noqa: F401  (sets the path of the journeys)
from harness import FakeBot, run  # noqa: E402
from j_direct import Node, answers, asked, flag_cli  # noqa: E402
from j_files import wait  # noqa: E402
from j_topic_goal import goal, shown  # noqa: E402

RECORD = str(pathlib.Path(__file__).resolve().parents[1] / 'native_fixtures' / 'work_record.py')
GENERAL = {'role': {'name': 'general'}}


def paired(root, *telegram):
    """The owner's file of who the paired human is."""
    path = root / 'human.json'
    path.unlink(missing_ok=True)
    path.write_text(json.dumps({'name': 'Ada', 'identifiers': [
        *({'client': 'telegram', 'id': i} for i in telegram), {'client': 'web', 'id': '100'}]}))
    path.chmod(0o600)
    return str(path)


def line(x, needle):
    """The one input of the harness with this text, from its author on."""
    found = {m.group(0) for text in history(x) for m in re.finditer(rf'^\S.*{re.escape(needle)}.*$', text, re.M)}
    assert len(found) == 1, (needle, found)
    return found.pop()


def served(*made):
    """Each conversation is served by the production entry."""
    for x in made:
        assert pathlib.Path(os.readlink(f'/proc/{x.entry.pid}/exe')).name == 'daimon-entry', x.key


@contextlib.contextmanager
def nodes(route, *more, **own):
    """Alpha on a route's own adapter, and Beta (and `more`) on the reference one."""
    with tempfile.TemporaryDirectory(prefix='core-general-') as tmp, contextlib.closing(FakeBot()) as bot:
        root, made = pathlib.Path(tmp), []
        Node.own = own
        try:
            made.append(Asker(route, root / 'alpha', bot, root / 'flag.sqlite', 8, 'Alpha'))
            for n, name in enumerate(('Beta', *more)):
                made.append(Node(root / name.lower(), bot, root / 'flag.sqlite', 9 + n, name))
            served(*made)
            yield *made, root
        finally:
            Node.own = {}
            for n in made:
                n.close()


def who_and_with_what():
    with topic('claude-agent-sdk', human_identity=lambda root: paired(root, '100'), **GENERAL) as x:
        served(x)

        def app(ident, text, **more):
            x.flag('admit', x.key, 'old', 'web', 'human', f'web:{ident}', json.dumps({
                'client_id': ident, 'text': text, 'author': 100,
                'return': {'surface': 'web', 'conversation': x.key, 'message': ident}, **more}))
        x.say('From the topic [fixture:reply=Here in the topic]')
        wait('the answer in the topic', lambda: x.texts('Here in the topic'))
        def seen(text):
            wait(text, lambda: any(text in d['text'] for d in x.observe()['deliveries']) and all(
                t['result'] for t in x.observe()['turns']), 30)
        app('a1', 'From the app [fixture:reply=Here in the app]', client={'surface': 'daimonapp-web', 'device': 'phone'})
        seen('Here in the app')
        app('a2', 'Said aloud [fixture:reply=Here for the voice]', client={'surface': 'holodeck', 'device': 'headset'}, voice=True)
        seen('Here for the voice')
        x.flag('admit', x.key, 'old', 'heartbeat', 'return', 'heartbeat:1', json.dumps({
            'heartbeat': {'return_id': 'r1', 'revision': '1', 'lane': 'reports'}, 'dedup': 'heartbeat:1',
            'text': 'A report changed [fixture:reply=Seen the report]'}))
        wait('the report is answered in the topic', lambda: x.texts('Seen the report'), 30)
        for needle, frame in [
                ('From the topic', 'Ada (your paired human, through Telegram, device not known, authenticated by the gateway)'),
                ('From the app', 'Ada (your paired human, through DaimonApp web on a phone, authenticated by the gateway)'),
                ('Said aloud', 'Ada (your paired human, through DaimonApp web with Holodeck on a headset, authenticated by the gateway) (voice transcript)'),
                ('A report changed', 'module:heartbeat')]:
            assert line(x, needle).startswith(frame), (needle, line(x, needle))
        # What was written in the app, and its answer, is in Telegram too, once
        # each. A copy has the words of its answer in it, so each is told apart.
        said = {'Here in the app': ('Ada · DaimonApp web (teléfono)', 'From the app'),
                'Here for the voice': ('Ada · Holodeck (visor) · voz', 'Said aloud')}

        def shown():
            posts = x.texts('')
            return {reply: ([t.startswith(reply) for t in posts].count(True),
                            [t.split('\n')[0] == head and text in t for t in posts].count(True))
                    for reply, (head, text) in said.items()}
        wait('the answers of the app in the topic', lambda: all(answers for answers, _ in shown().values()), 60)
        assert shown() == dict.fromkeys(said, (1, 1)), shown()


def the_general_on_claude():
    with nodes('claude-agent-sdk', Alpha=GENERAL) as (alpha, beta, root):
        alpha.say('Ask Beta how it goes [fixture:consult=Beta,consulted_slow=9000]')
        wait('the request at Beta', lambda: asked(beta))
        alpha.say('Long work of mine [fixture:slow=5000,reply=The long work is done]')
        wait('the long turn', lambda: any('Long work of mine' in t for t in history(alpha)))
        flag_cli(alpha.flag_path, 'admit', alpha.key, 'old', 'heartbeat', 'return', 'heartbeat:1', json.dumps({
            'heartbeat': {'return_id': 'r1', 'revision': '1', 'lane': 'reports'}, 'dedup': 'heartbeat:1',
            'text': 'A disk fills up [fixture:reply=I looked at the disk]'}))
        wait('the heartbeat is answered in the topic', lambda: shown(alpha, 'I looked at the disk'), 40)
        assert not answers(alpha, 'Beta'), 'Beta answered before'
        [back] = wait("Beta's answer", lambda: answers(alpha, 'Beta'), 40)
        wait('everything read', lambda: all(o['outcome'] in ('settled', 'answered') for o in alpha.observe()['originals']), 40)
        view = alpha.observe()
        turns = {o: t['id'] for t in view['turns'] for o in t['originals']}
        [batch] = [o for o in view['originals'] if o['author'].get('name') == 'heartbeat']
        [person] = [o for o in view['originals'] if o['text'].startswith('Long work')]
        assert len({turns[o] for o in (person['id'], batch['id'], back['id'])}) == 3, 'not turns of their own'
        assert line(alpha, 'A disk fills up').startswith('module:heartbeat: '), line(alpha, 'A disk fills up')
        told = [t for t in history(alpha) if re.search(r'^conversation:Beta', t, re.M)]
        assert len(told) == 1 and back['text'].splitlines()[0][:40] in told[0], (told, back)
        assert len(shown(alpha, 'I looked at the disk')) == 1 and len(answers(alpha, 'Beta')) == 1


def the_one_meant():
    with nodes('claude-agent-sdk', Alpha=GENERAL) as (alpha, beta, root):
        alpha.say('Look at the accounts of May [fixture:slow=6000,steer_hand=Beta,reply=Both read]')
        wait('it runs', lambda: any('accounts of May' in t for t in history(alpha)))
        alpha.say('Beta, repair the pump', reply_to_message={'message_id': 7, 'text': 'The pump leaks'})
        [o] = wait('what Beta gets', lambda: asked(beta), 40)
        assert 'handed over word for word]\nBeta, repair the pump\n' in o['text'] and '> The pump leaks' in o['text'], o
        assert 'accounts of May' not in o['text'] and o['author']['words'] == 'person', o
        [said] = wait('the general answers', lambda: shown(alpha, 'Both read'), 40)
        refused, done = said['text'].split('after the steer: refused')[1].split('and then: done')
        assert '«Look at the accounts of May' in refused and '«Beta, repair the pump»' in refused, said
        assert '«Beta, repair the pump»' in done and 'accounts of May' not in done, said
        wait("Beta's answer", lambda: answers(alpha, 'Beta'), 40)
        assert len(asked(beta)) == 1


def not_on_to_another():
    with nodes('claude-agent-sdk', 'Gamma', Alpha=GENERAL) as (alpha, beta, gamma, root):
        (beta.root / 'entry' / 'adapter' / 'answers.json').write_text(json.dumps({
            'my plan': 'It is good, ask Gamma too [fixture:consult=Gamma,hand_over]'}))
        alpha.say('For Beta only: my plan [fixture:consult=Beta,hand_over]')
        wait('Beta has it', lambda: asked(beta), 30)
        wait("Beta's answer", lambda: answers(alpha, 'Beta'), 40)
        wait('the general is told which it could be', lambda: any(
            'say which message' in m['text'] and '«For Beta only: my plan' in m['text'] for m in shown(alpha, 'refused')), 40)
        time.sleep(2)
        assert not asked(gamma) and len(alpha.observe()['consultations']) == 1, asked(gamma)


def in_the_turn(x, person):
    """Beta's one answer, once it is read, which has to be in the turn that the
    person's message opened."""
    def turn():
        view = x.observe()
        return next(((t, view) for t in view['turns'] for o in view['originals']
                     if t['result'] and t['originals'][:1] == [o['id']] and o['text'].startswith(person)), None)
    turn_, view = wait('that turn ends', turn, 60)
    [back] = [o for o in view['originals'] if o['id'] in turn_['originals'][1:] and o['author'].get('id') == 'Beta']
    return back


def joined():
    with nodes('claude-agent-sdk', Alpha=GENERAL) as (alpha, beta, root):
        alpha.say('Ask Beta and end the long work '
                  '[fixture:consult=Beta,consulted_slow=2000,slow=9000,reply=The long work is done]')
        back = in_the_turn(alpha, 'Ask Beta and end')
        [said] = wait('the person is answered', lambda: shown(alpha, 'The long work is done'))
        first = back['text'].splitlines()[0]
        assert re.search('Also incorporated: ".*^conversation:Beta: ', said['text'], re.M | re.S) and first[:30] in said['text'], (said, back)
        alpha.restart()
        time.sleep(3)
        told = [t for t in history(alpha) if re.search(r'^conversation:Beta', t, re.M)]
        assert len(told) == 1 and first[:30] in told[0], (told, back)
        assert len(answers(alpha, 'Beta')) == len(shown(alpha, 'The long work is done')) == 1
        assert len(alpha.observe()['turns']) == 1, alpha.observe()['turns']


def joined_by_anothers():
    with nodes('claude-agent-sdk', 'Gamma', Alpha=GENERAL) as (alpha, beta, gamma, root):
        path = alpha.root / 'entry.json'
        path.write_text(json.dumps({**json.loads(path.read_text()), 'human_identity': paired(root, '100')}))
        alpha.restart()
        gamma.say('/goal Mind the store', control={'command': '/goal', 'args': 'Mind the store'})
        wait("Gamma's goal", lambda: goal(gamma).get('status') == 'active')
        for theirs in (True, False):
            # What goes to Beta is asked in a turn of the person's, where
            # another person wrote too, or the person alone.
            alpha.say(f'What does Beta say ({theirs})? [fixture:slow=3000,steer_consult=Beta,consulted_slow=7000,reply=Asked {theirs}]')
            wait('it runs', lambda w=theirs: any(f'Beta say ({w})?' in text for text in history(alpha)), 30)
            alpha.say(f'I want to know it too ({theirs})', person=200 if theirs else 100)
            wait('Beta reads it', lambda w=theirs: any(f'Beta say ({w})?' in text for text in history(beta)), 30)
            wait('that turn ends', lambda w=theirs: shown(alpha, f'Asked {w}'), 30)
            alpha.say(f'Read it ({theirs}) and let Gamma rest [fixture:slow=9000,steer_goal=Gamma/pause,reply=Read {theirs}]')
            back = in_the_turn(alpha, f'Read it ({theirs})')
            assert f'Beta say ({theirs})?' in back['text'], back
            [said] = wait('the person is answered', lambda w=theirs: shown(alpha, f'Read {w}'))
            assert f'after the steer: {"refused" if theirs else "done"}' in said['text'], said
            time.sleep(3)
            assert goal(gamma)['status'] == ('active' if theirs else 'paused'), (theirs, goal(gamma))
            if theirs:
                # Nor in a later turn that is not the person's own message.
                flag_cli(alpha.flag_path, 'admit', alpha.key, 'old', 'heartbeat', 'return', 'heartbeat:1', json.dumps({
                    'heartbeat': {'return_id': 'r1', 'revision': '1', 'lane': 'reports'}, 'dedup': 'heartbeat:1',
                    'text': 'The store is quiet [fixture:topic_goal=Gamma/pause,reply=I saw the store]'}))
                wait('the heartbeat is read', lambda: shown(alpha, 'I saw the store'), 40)
                time.sleep(2)
                assert goal(gamma)['status'] == 'active', 'on the words of another, one turn later'
                alpha.say('I say it: let Gamma rest [fixture:topic_goal=Gamma/pause]')
                wait('on their word it does', lambda: goal(gamma)['status'] == 'paused', 30)
                alpha.say('Now let Gamma go on [fixture:topic_goal=Gamma/resume]')
                wait('and goes on', lambda: goal(gamma)['status'] == 'active', 30)


def returns(route):
    with nodes(route) as (alpha, beta, root):
        beta.say('/goal Mind the store', control={'command': '/goal', 'args': 'Mind the store'})
        wait("Beta's goal", lambda: goal(beta).get('status') == 'active')
        done = root / 'build.done'
        alpha.say(f'Start it all [fixture:consult=Beta,worker=the build|{done}]')
        wait("Beta's answer", lambda: answers(alpha, 'Beta'), 30)
        wait('the work is registered', lambda: len(alpha.observe()['consultations']) == 2)
        alpha.say('And let Beta rest [fixture:topic_goal=Beta/pause]')
        wait('the goal rests', lambda: goal(beta).get('status') == 'paused', 30)
        done.write_text('0\n')
        wanted = {'conversation:Beta': 2, 'module:': 1}

        def back():
            heads = [m.group(0) for t in history(alpha) for m in re.finditer(r'^(conversation:Beta|module:)', t, re.M)]
            return {h: heads.count(h) for h in wanted}
        wait('the three returns are read', lambda: back() == wanted, 60)
        alpha.restart()
        time.sleep(3)
        assert back() == wanted, back()
        said = '\n'.join(history(alpha))
        assert 'the build' in said and 'exit code 0' in said and 'The goal was paused' in said, said[-3000:]
        people = [o for o in alpha.observe()['originals'] if o['author']['kind'] == 'human']
        assert len(people) == 2, people


def rechecked():
    with nodes('claude-agent-sdk') as (alpha, beta, root):
        path = alpha.root / 'entry.json'
        config = json.loads(path.read_text())
        config['human_identity'] = paired(root, '100', '200')
        path.write_text(json.dumps(config))
        alpha.restart()
        beta.say('/goal Mind the store', control={'command': '/goal', 'args': 'Mind the store'})
        wait("Beta's goal", lambda: goal(beta).get('status') == 'active')
        alpha.say('Good day to you [fixture:reply=Ready]', person=200)
        wait('the first answer', lambda: shown(alpha, 'Ready'))
        assert line(alpha, 'Good day').startswith('Ada (your paired human, through Telegram'), line(alpha, 'Good day')
        alpha.say('/stop', control={'command': '/stop', 'args': ''})
        wait('stopped', lambda: alpha.observe()['conversations'][0]['stopped'])
        alpha.say('Let Beta rest [fixture:topic_goal=Beta/pause,reply=Tried it]', person=200)
        [o] = wait('it is queued', lambda: [o for o in alpha.observe()['originals'] if 'Let Beta rest' in o['text']])
        assert o['outcome'] in ('queued', 'held') and o['author'] == {'kind': 'human', 'id': '200'}, o
        paired(root, '100')
        alpha.restart()
        alpha.say('/resume', control={'command': '/resume', 'args': ''})
        wait('it is read', lambda: shown(alpha, 'Tried it'), 30)
        read = line(alpha, 'Let Beta rest')
        assert read.startswith('human:200 (through Telegram, device not known; not your paired human'), read
        time.sleep(2)
        assert goal(beta)['status'] == 'active' and not asked(beta), 'on an account the owner had taken away'
        [again] = [q for q in alpha.observe()['originals'] if q['id'] == o['id']]
        assert (again['author'], again['conversation']) == (o['author'], o['conversation']), again
        alpha.say('Let it rest, I say [fixture:topic_goal=Beta/pause]')
        wait('on their word it does', lambda: goal(beta)['status'] == 'paused', 30)


def agreements(route):
    with nodes(route) as (alpha, beta, root):
        record = root / 'record'
        record.mkdir()
        (record / 'project.json').write_text('{"name": "example"}')
        (record / 'items.json').write_text(json.dumps([
            {'alias': 'eg-1', 'title': 'Keep the well open', 'state': 'open'},
            {'alias': 'eg-2', 'title': 'Paint the door', 'state': 'in-progress'}]))
        owner = root / 'work-record.json'
        owner.write_text(json.dumps({'root': str(record), 'command': [sys.executable, RECORD]}))
        path = alpha.root / 'entry.json'
        config = json.loads(path.read_text())
        config['adapter']['args'] = [*config['adapter']['args'], '--option', f'work-record={owner}']
        path.write_text(json.dumps(config))
        # Its own start writes the configuration again.
        alpha.start = lambda: Node.start(alpha)
        alpha.restart()
        alpha.say('Good morning')
        wait('its turn', lambda: any('Good morning' in t for t in history(alpha)))
        assert not any('Open agreements' in t for t in history(alpha)), 'shown to a person'
        beta.say('We agreed to ship on Friday: go ahead [fixture:consult=Alpha,hand_over,record_add=Ship on Friday]')
        wait('the request at Alpha', lambda: asked(alpha))
        items = wait('the new agreement', lambda: (lambda i: i if len(i) == 3 else None)(
            json.loads((record / 'items.json').read_text())), 30)
        assert items[-1]['title'] == 'Ship on Friday' and items[-1]['actor'], items
        [given] = [t for t in history(alpha) if 'Open agreements' in t]
        assert given.index('eg-2 [in-progress] Paint the door') < given.index('eg-1 [open] Keep the well open'), given
        [back] = wait('the answer names it', lambda: answers(beta, 'Alpha'), 30)
        assert f"Record: {items[-1]['alias']}" in back['text'], back
        assert len(json.loads((record / 'items.json').read_text())) == 3


if __name__ == '__main__':
    run([('S the general reads who wrote and with what, from Telegram, the app, voice and the heartbeat', who_and_with_what),
         ('H Claude: heartbeat and returns reach the general as attributed inputs after the running turn', the_general_on_claude),
         ('T Claude: of two messages in one turn the one meant for a topic is handed to it, with what it replies to', the_one_meant),
         ('T Claude: a message for one topic does not go on to another with the first one\'s answer', not_on_to_another),
         ('J Claude: an answer that arrives in mid-turn joins it, attributed and once, and the person gets both', joined),
         ('J Claude: after an answer to somebody else\'s words joins the person\'s turn, no other topic\'s goal changes', joined_by_anothers),
         ('W Claude: an answer, the end of work and a goal\'s outcome return as attributed inputs, once', lambda: returns('claude-agent-sdk')),
         ('W Codex: an answer, the end of work and a goal\'s outcome return as attributed inputs, once', lambda: returns('codex')),
         ('W Antigravity: an answer, the end of work and a goal\'s outcome return as attributed inputs, once', lambda: returns('acp-antigravity')),
         ('W Muse: an answer, the end of work and a goal\'s outcome return as attributed inputs, once', lambda: returns('acp-muse')),
         ('Q a queued message is read by what its writer is when its turn comes', rechecked),
         ('K Claude: a topic handed work reads the open agreements and records a new one', lambda: agreements('claude-agent-sdk')),
         ('K Codex: a topic handed work reads the open agreements and records a new one', lambda: agreements('codex'))])
