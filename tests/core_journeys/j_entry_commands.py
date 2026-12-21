#!/usr/bin/env python3
"""The person's Telegram commands on the production entry (#1825), through
daimon-entry and its Telegram relay, with the reference adapter and a fake
Bot API. The old engine's part (it recognizes the command and journals it
with `x_control`) is played by `say`.

C1. /status answers with the harness, model, effort, seat, running state and
    session; never "not available", and it changes nothing.
C2. /goal OBJECTIVE sets the goal as the person's; /goal shows it; /goal
    pause and /goal resume pause and resume it; /goal clear completes it.
C3. /model and /effort apply to the next turn: a turn running when they come
    ends as it would; the next one runs with them in the same native session,
    and a restart keeps them; /model default goes back to the configured one.
C4. /rename renames the topic through editForumTopic (in the relay's filter,
    only for this topic and only a name), once, also across a restart; the
    person is told.
C5. /new renews the native session at rest (the operator's renewal), and is
    refused while a turn runs.
C6. a command this entry does not offer is still answered as unavailable.

usage: j_entry_commands.py <daimon-test-entry> <daimon-reference-adapter>
(daimon-entry and daimon-engine-flag are taken from beside them)
"""
import json
import urllib.error
import urllib.request

from harness import run
from j_files import CHAT, THREAD, Rig, wait


def command(x, text):
    """The person types a command the old engine recognized."""
    name, _, args = text.partition(' ')
    return x.say(text, control={'command': name, 'args': args.strip()})


def replies(x, message):
    with x.bot.lock:
        return [m['text'] for m in x.bot.sent
                if (m.get('reply_parameters') or {}).get('message_id') == message and 'text' in m]


def topic(x):
    return next(c for c in x.observe()['conversations'] if c['id'] == f'{CHAT}:{THREAD}')


def goal(x):
    return next((g for g in x.observe()['goals'] if g['conversation'] == f'{CHAT}:{THREAD}'), None)


def received(x, marker):
    """What the harness received of a message, with the options its worker had."""
    got = []
    for f in (x.root / 'entry' / 'adapter').glob('native-*.json'):
        record = json.loads(f.read_text())
        got += [(record['id'], h) for h in record['history'] if marker in h['text']]
    return got


def status():
    with Rig() as x:
        x.say('Hello')
        wait('the answer', lambda: x.texts('Hello'))
        asked = command(x, '/status')
        [text] = wait('the status', lambda: replies(x, asked))
        for line in ('Harness: reference', 'Model: ', 'Effort: ', 'Seat: none reported', 'State: at rest',
                     'No goal.', 'Session: '):
            assert line in text, text
        assert 'not available' not in text
        asked = x.say('Work [fixture:hold]')
        wait('running', lambda: any(t['state'] == 'running' for t in x.observe()['turns']))
        asked = command(x, '/status')
        [text] = wait('the status', lambda: replies(x, asked))
        assert 'State: running a turn' in text, text
        assert not topic(x)['stopped']


def goals():
    with Rig() as x:
        asked = command(x, '/goal Write the report')
        wait('set', lambda: (goal(x) or {}).get('objective') == 'Write the report')
        g = goal(x)
        assert (g['status'], g['updated_by']) == ('active', {'kind': 'human', 'id': '100'}), g
        assert wait('told', lambda: replies(x, asked)) == ['Goal set: Write the report']
        asked = command(x, '/goal')
        assert wait('shown', lambda: replies(x, asked)) == ['Goal (active): Write the report']
        command(x, '/goal pause')
        wait('paused', lambda: goal(x)['status'] == 'paused')
        command(x, '/goal resume')
        wait('resumed', lambda: goal(x)['status'] == 'active')
        asked = command(x, '/goal clear')
        wait('cleared', lambda: goal(x)['status'] == 'complete')
        assert wait('told', lambda: replies(x, asked)) == ['Goal cleared.']


def model_and_effort():
    with Rig() as x:
        x.say('Before m1')
        wait('the answer', lambda: x.texts('Before m1'))
        [(native, before)] = received(x, 'Before m1')
        assert before.get('options', []) == [], before
        # Chosen while a turn runs: that turn ends as it would.
        x.say('Slow m2 [fixture:slow=2500]')
        wait('running', lambda: any(t['state'] == 'running' for t in x.observe()['turns']))
        asked = command(x, '/model m-large')
        assert wait('told', lambda: replies(x, asked)) == ['The model is now m-large: the next turn runs with it.']
        asked = command(x, '/effort HIGH')
        assert wait('told', lambda: replies(x, asked)) == ['The effort is now high: the next turn runs with it.']
        wait('the slow answer', lambda: x.texts('Slow m2'))
        slow = [t for t in x.observe()['turns'] if t['state'] == 'finished']
        assert all(t['result']['result'] == 'completed' for t in slow), slow
        x.say('After m3')
        wait('the answer', lambda: x.texts('After m3'))
        [(again, after)] = received(x, 'After m3')
        assert again == native, 'not the same native session'
        assert after['options'] == ['model=m-large', 'effort=high'], after
        asked = command(x, '/status')
        [text] = wait('the status', lambda: replies(x, asked))
        assert 'Model: m-large (chosen)' in text and 'Effort: high (chosen)' in text, text
        x.restart()
        x.say('Restarted m4')
        wait('the answer', lambda: x.texts('Restarted m4'))
        [(_, restarted)] = received(x, 'Restarted m4')
        assert restarted['options'] == ['model=m-large', 'effort=high'], restarted
        asked = command(x, '/effort extreme')
        [text] = wait('refused', lambda: replies(x, asked))
        assert text.startswith('Nothing was changed: refused: the effort is one of'), text
        command(x, '/model default')
        command(x, '/effort default')
        x.say('Default m5')
        wait('the answer', lambda: x.texts('Default m5'))
        [(_, default)] = received(x, 'Default m5')
        assert default.get('options', []) == [], default


def rename():
    with Rig() as x:
        asked = command(x, '/rename Plan B')
        wait('told', lambda: replies(x, asked) == ['Topic renamed to "Plan B".'])
        with x.bot.lock:
            renames = list(x.bot.renames)
        assert [(r['chat_id'], r['message_thread_id'], r['name']) for r in renames] == [(CHAT, THREAD, 'Plan B')], renames
        assert json.loads((x.root / 'entry' / 'settings.json').read_text())['name'] == 'Plan B'
        x.restart()
        x.say('After the rename')
        wait('the answer', lambda: x.texts('After the rename'))
        assert len(x.bot.renames) == 1, 'renamed again after a restart'
        asked = command(x, '/rename')
        [text] = wait('refused', lambda: replies(x, asked))
        assert text.startswith('Nothing was changed'), text

        def post(body):
            req = urllib.request.Request(x.relay + '/editForumTopic', data=json.dumps(body).encode(),
                                         headers={'Content-Type': 'application/json'}, method='POST')
            try:
                with urllib.request.urlopen(req, timeout=10) as r:
                    return r.status
            except urllib.error.HTTPError as e:
                return e.code

        refused = [{'chat_id': CHAT, 'message_thread_id': THREAD + 1, 'name': 'Other topic'},
                   {'chat_id': CHAT - 1, 'message_thread_id': THREAD, 'name': 'Other chat'},
                   {'chat_id': CHAT, 'message_thread_id': THREAD, 'name': ''},
                   {'chat_id': CHAT, 'message_thread_id': THREAD, 'name': 'x' * 129},
                   {'chat_id': CHAT, 'message_thread_id': THREAD, 'name': 'Icon', 'icon_custom_emoji_id': '1'}]
        assert [post(b) for b in refused] == [403] * len(refused)
        assert len(x.bot.renames) == 1


def new_session():
    with Rig() as x:
        x.say('Before new')
        wait('the answer', lambda: x.texts('Before new'))
        first = topic(x)['session']
        x.say('Long [fixture:hold]')
        wait('running', lambda: any(t['state'] == 'running' for t in x.observe()['turns']))
        asked = command(x, '/new')
        [text] = wait('refused', lambda: replies(x, asked))
        assert 'a turn is running' in text, text
        assert topic(x)['session'] == first
        command(x, '/stop')
        wait('stopped', lambda: topic(x)['stop_state'] == 'stopped')
        command(x, '/resume')
        wait('resumed', lambda: not topic(x)['stopped'])
        command(x, '/new')
        wait('renewed', lambda: topic(x)['revision'] == 2)
        assert topic(x)['session'] != first
        wait('told', lambda: x.texts('Session renewed'))
        x.say('After new')
        wait('the answer', lambda: x.texts('After new'))
        [(native, _)] = received(x, 'After new')
        [(old, _)] = received(x, 'Before new')
        assert native != old, 'the renewed conversation ran in the archived native session'


def unavailable():
    with Rig() as x:
        asked = command(x, '/fork Elsewhere')
        [text] = wait('answered', lambda: replies(x, asked))
        assert 'is not available' in text, text
        assert not topic(x)['stopped']


if __name__ == '__main__':
    run([('C1 /status shows harness, model, seat and running state', status),
         ('C2 /goal sets, shows, pauses, resumes and clears the person\'s goal', goals),
         ('C3 /model and /effort apply to the next turn, in the same native session', model_and_effort),
         ('C4 /rename renames the topic once through the relay', rename),
         ('C5 /new renews the native session at rest only', new_session),
         ('C6 a command not offered is still answered', unavailable)])
