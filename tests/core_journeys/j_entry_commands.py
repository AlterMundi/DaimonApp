#!/usr/bin/env python3
"""The person's Telegram commands on the production entry (#1825), through
daimon-entry and its Telegram relay, with the reference adapter and a fake
Bot API. The old engine's part (it recognizes the command and journals it
with `x_control`) is played by `say`.

C1. /model and /effort apply to the next turn: a turn running when they come
    ends as it would; the next one runs with them in the same native session,
    and a restart keeps them; /model default goes back to the configured one.
C2. A choice never cuts background work of the harness nor holds messages for
    it: they run as before until it ended and its result was told.
C3. A choice the adapter refuses is refused before it is kept, and the earlier
    one stays.
C4. A partial reset is checked with the other choice; `reset all` takes both
    configured ones back.
C5. /rename renames the topic through editForumTopic (in the relay's filter,
    only for this topic and only a name), once, also across a restart.
C6. One rename at a time; one posted without an answer, across a restart, is
    told as uncertain once and never posted again.
C7. /new opens a new native session at rest (the renewal of /renew), names the
    topic when a name is given, and changes nothing while a turn runs.
C8. A command this entry does not offer is still answered.
C9. /pending lists what waits for the person, from the core's records: a
    Stop; apart, a commission that is blocked and not theirs, not counted,
    until it is closed, also across a restart; and apart what is not confirmed (a message with no outcome, an answer whose
    send was lost; an earlier list is not one). It says what it leaves out, changes nothing and answers
    the paired human alone.
C10. /clear does what /new does.
C11. /icon changes the topic's icon to one of Telegram's own for topics, once,
    or back to the default one; alone, or with another emoji, it lists them.
C12. a name or an icon the paired human changes in Telegram's own interface is
    in /status and is told the other entries, with no answer; what the bot
    changed itself, or another person, is not taken, and says nothing.
C13. /pending by its buttons: one is opened whole, then said to be done or
    cancelled, once and with no turn; pressed again it changes nothing and says
    how it ended. A press while the entry is down counts, once, when it is
    back; another person's does not. The daimon is told with its next turn.
C14. one is answered, as the next text after its button or as a reply to what
    shows it, once; a reply to one settled is a message as any other, and says
    so. The history tells how each ended, and opens it.
C15. a button of the old engine's list, still in the chat, opens the new list
    or says that it is of the old one; and a press that Telegram gives with no
    topic, as of an old message, is done.
C16. after Answer, a text written before the question was in the chat (the
    entry was down), or while nobody knows whether it arrived, is a message as
    any other; a reply to the question is its answer in any case.
C17. a reply answers the one its message names, also where that message's
    number is not known, never the one asked for last; one that names none
    known is a message as any other.
C18. another one opened, or a Stop also after its Resume, ends the wait for
    the next text; the same one opened again does not.
C19. /status tells the paired human how many wait for them in this topic, with
    a button that opens its list; nothing of it when none does, or to another.
C20. a text that answers and a Stop behind it, both while the entry is down: it
    is that answer, read after the Resume; a text after the Stop is not.
C21. /topic NAME (also /new_topic) from the paired human creates one topic, with
    one answer, also when its update comes again and across a restart; with a name no topic can have, or while the conversation
    is stopped, it creates none and says so.

usage: j_entry_commands.py <daimon-test-entry> <daimon-reference-adapter>
(daimon-entry and daimon-engine-flag are taken from beside them)
"""
import contextlib
import json
import re
import sqlite3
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


def received(x, marker):
    """What the harness received of a message, with the options its worker had."""
    got = []
    for f in (x.root / 'entry' / 'adapter').glob('native-*.json'):
        record = json.loads(f.read_text())
        got += [(record['id'], h) for h in record['history'] if marker in h['text']]
    return got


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
        [text] = wait('told', lambda: replies(x, asked))
        assert text == ('The model is now m-large, once this ends: the turn that runs now. Until then turns run as before. '
                        'This harness has given no list of its models: nobody checked that name.'), text
        asked = command(x, '/effort HIGH')
        [text] = wait('told', lambda: replies(x, asked))
        assert text.startswith('The effort is now high, once this ends: '), text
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
        asked = command(x, '/effort extreme!')
        [text] = wait('refused', lambda: replies(x, asked))
        assert text.startswith('Nothing was changed: refused: the effort is one word'), text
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
                   {'chat_id': CHAT, 'message_thread_id': THREAD, 'name': 'Icon', 'icon_custom_emoji_id': '1'},
                   {'chat_id': CHAT, 'message_thread_id': THREAD + 1, 'icon_custom_emoji_id': '1111'},
                   {'chat_id': CHAT, 'message_thread_id': THREAD, 'icon_custom_emoji_id': 'x'},
                   {'chat_id': CHAT, 'message_thread_id': THREAD}]
        assert [post(b) for b in refused] == [403] * len(refused)
        assert len(x.bot.renames) == 1 and not x.bot.icons


def new_session():
    with Rig() as x:
        x.say('Before new')
        wait('the answer', lambda: x.texts('Before new'))
        first = topic(x)['session']
        x.say('Long [fixture:hold]')
        wait('running', lambda: any(t['state'] == 'running' for t in x.observe()['turns']))
        asked = command(x, '/new Plan N')
        [text] = wait('refused', lambda: replies(x, asked))
        assert text.startswith('Not renewed: ') and text.endswith('Nothing was changed.'), text
        assert topic(x)['session'] == first and not x.bot.renames
        command(x, '/stop')
        wait('stopped', lambda: topic(x)['stop_state'] == 'stopped')
        command(x, '/resume')
        wait('resumed', lambda: not topic(x)['stopped'])
        asked = command(x, '/new Plan N')
        wait('told', lambda: len(replies(x, asked)) == 2)
        assert [t.split(':')[0] for t in replies(x, asked)] == ['Session renewed', 'Topic renamed to "Plan N".'], replies(x, asked)
        assert topic(x)['session'] != first
        assert [r['name'] for r in x.bot.renames] == ['Plan N'], x.bot.renames
        x.say('After new')
        wait('the answer', lambda: x.texts('After new'))
        [(native, _)] = received(x, 'After new')
        [(old, _)] = received(x, 'Before new')
        assert native != old, 'the renewed conversation ran in the archived native session'


def cleared():
    with Rig() as x:
        x.say('Before clear')
        wait('the answer', lambda: x.texts('Before clear'))
        first = topic(x)['session']
        x.say('Long [fixture:hold]')
        wait('running', lambda: any(t['state'] == 'running' for t in x.observe()['turns']))
        asked = command(x, '/clear')
        [text] = wait('refused', lambda: replies(x, asked))
        assert text.startswith('Not renewed: ') and text.endswith('Nothing was changed.'), text
        assert topic(x)['session'] == first
        command(x, '/stop')
        wait('stopped', lambda: topic(x)['stop_state'] == 'stopped')
        command(x, '/resume')
        wait('resumed', lambda: not topic(x)['stopped'])
        asked = command(x, '/clear and start again')  # The text names nothing.
        [text] = wait('told', lambda: replies(x, asked))
        assert text.startswith('Session renewed') and topic(x)['session'] != first and not x.bot.renames, text
        x.say('After clear')
        wait('the answer', lambda: x.texts('After clear'))
        assert received(x, 'After clear')[0][0] != received(x, 'Before clear')[0][0], 'the archived native session ran'
        assert not received(x, '/clear'), 'the model read the command'


def settings(x):
    return json.loads((x.root / 'entry' / 'settings.json').read_text()) \
        if (x.root / 'entry' / 'settings.json').exists() else {}


def chosen(x):
    """What is kept for the harness of the conversation."""
    return settings(x).get('harnesses', {}).get('reference', {})


def ended_tasks(x):
    got = []
    for f in (x.root / 'entry' / 'adapter').glob('native-*.json'):
        got += json.loads(f.read_text()).get('background_ended', [])
    return got


def background():
    with Rig() as x:
        x.say('Start b1 [fixture:background=6000]')
        wait('the answer', lambda: x.texts('Start b1'))
        [(native, _)] = received(x, 'Start b1')
        asked = command(x, '/model m-large')
        [text] = wait('told', lambda: replies(x, asked))
        assert text.startswith('The model is now m-large, once this ends: background work: fixture task of'), text
        x.say('Meanwhile b2')
        wait('the answer', lambda: x.texts('Meanwhile b2'))
        assert not ended_tasks(x), 'the message waited for the background work'
        [(same, held)] = received(x, 'Meanwhile b2')
        assert (same, held.get('options', [])) == (native, []), held
        wait('the task ended on its worker', lambda: len(ended_tasks(x)) == 1, timeout=20)
        x.say('After b3')
        wait('the answer', lambda: x.texts('After b3'))
        [(again, after)] = received(x, 'After b3')
        assert (again, after['options']) == (native, ['model=m-large']), after
        assert len(ended_tasks(x)) == 1


def refused_choice():
    with Rig() as x:
        command(x, '/effort high')
        wait('kept', lambda: chosen(x).get('effort') == 'high')
        asked = command(x, '/effort max')
        [text] = wait('refused', lambda: replies(x, asked))
        assert text.startswith('Nothing was changed: refused: the adapter refuses it: effort max is not one of'), text
        assert chosen(x) == {'effort': 'high'}, settings(x)
        x.say('After max')
        wait('the answer', lambda: x.texts('After max'))
        [(_, after)] = received(x, 'After max')
        assert after['options'] == ['effort=high'], after
        asked = command(x, '/effort reset')
        assert wait('told', lambda: replies(x, asked)) == ['The effort is the configured one again, from the next turn on.']
        assert chosen(x) == {}


def partial_reset():
    from j_files import ADAPTER
    import pathlib
    with Rig(adapter={'program': str(pathlib.Path(ADAPTER).resolve()), 'profile': 'journey',
                      'args': ['--option', 'model=m-high']}) as x:
        asked = command(x, '/model m')
        assert wait('told', lambda: replies(x, asked))[0].startswith('The model is now m,')
        asked = command(x, '/effort low')
        assert wait('told', lambda: replies(x, asked))[0].startswith('The effort is now low,')
        asked = command(x, '/model reset')
        [text] = wait('refused', lambda: replies(x, asked))
        assert text.startswith('Nothing was changed: refused: the adapter refuses it: model m-high names effort high, effort is low'), text
        assert 'send /model reset all to take both configured ones back' in text, text
        assert chosen(x) == {'model': 'm', 'effort': 'low'}, settings(x)
        asked = command(x, '/model reset all')
        assert wait('told', lambda: replies(x, asked)) == [
            'The model and the effort are the configured ones again, from the next turn on.']
        assert chosen(x) == {}, settings(x)
        x.say('After reset all')
        wait('the answer', lambda: x.texts('After reset all'))
        [(_, after)] = received(x, 'After reset all')
        assert 'effort=low' not in after.get('options', []), after


def renames():
    with Rig() as x:
        x.bot.retry_after = 4
        x.bot.limit_when = lambda method, body: method == 'editForumTopic'
        first = command(x, '/rename Plan B')
        wait('limited', lambda: any(w.get('x_limited') for w in x.bot.writes))
        second = command(x, '/rename Plan C')
        [text] = wait('busy', lambda: replies(x, second))
        assert text == 'Not renamed: the topic is still being renamed to "Plan B". Send /rename again once that is answered.', text
        assert wait('told', lambda: replies(x, first)) == ['Topic renamed to "Plan B".']
        with x.bot.lock:
            assert [r['name'] for r in x.bot.renames] == ['Plan B'], x.bot.renames
        asked = command(x, '/status')
        [text] = wait('the status', lambda: replies(x, asked))
        assert text.startswith('Status of Plan B (new engine)'), text
        # Posted, never answered, and the entry restarts: uncertain, once.
        x.bot.release.clear()
        x.bot.hold_when = lambda body: body.get('name') == 'Plan D'
        third = command(x, '/rename Plan D')
        wait('posted', lambda: len(x.bot.renames) == 2)
        x.restart()
        x.bot.release.set()
        [text] = wait('told', lambda: replies(x, third), timeout=30)
        assert text.startswith('The rename to "Plan D" may or may not have reached Telegram'), text
        x.say('After the restart')
        wait('the answer', lambda: x.texts('After the restart'))
        assert len(x.bot.renames) == 2, 'posted again'
        assert len(replies(x, third)) == 1
        assert 'rename' not in settings(x), settings(x)
        # It had reached Telegram: asked again, it has that name.
        fourth = command(x, '/rename Plan D')
        assert wait('told', lambda: replies(x, fourth)) == ['Topic renamed to "Plan D".']
        assert settings(x)['name'] == 'Plan D', settings(x)


def unavailable():
    with Rig() as x:
        asked = command(x, '/fork Elsewhere')
        [text] = wait('answered', lambda: replies(x, asked))
        assert 'is not available' in text, text
        assert not topic(x)['stopped']


def new_topic():
    with Rig() as x:
        made = lambda: [t['name'] for t in list(x.bot.topics)]  # noqa: E731
        asked = command(x, '/new_topic Harbour')
        [text] = wait('answered', lambda: replies(x, asked))
        assert text.startswith('Creating the topic "Harbour"'), text
        wait('the topic', made)
        for _ in range(2):  # the same update again, and once more after a restart
            x.flag('admit', x.key, 'old', 'telegram', 'human', f'tg:{asked}', json.dumps({'update_id': asked, 'message': {
                'message_id': asked, 'chat': {'id': CHAT}, 'message_thread_id': x.thread, 'from': {'id': 100}, 'text': '/new_topic Harbour'},
                'x_control': {'command': '/new_topic', 'args': 'Harbour'}}))
            # What comes behind it is answered, so it was taken by then.
            wait('the next one', lambda after=command(x, '/status'): replies(x, after))
            x.restart()
        assert (made(), len(replies(x, asked))) == (['Harbour'], 1), (made(), replies(x, asked))
        [text] = wait('refused', lambda asked=command(x, '/topic ' + 'x' * 129): replies(x, asked))
        assert 'No topic was created' in text, text
        x.say('/stop', control={'command': '/stop', 'args': ''})
        wait('stopped', lambda: topic(x)['stopped'])
        [text] = wait('refused', lambda asked=command(x, '/topic Quay'): replies(x, asked))
        assert '/resume' in text and 'No topic was created' in text, text
        assert made() == ['Harbour'], made()


def pending():
    with Rig() as x:
        def told():
            asked = command(x, '/pending')
            [text] = wait('answered', lambda: replies(x, asked))
            return text
        nothing = told()
        assert nothing.startswith('Waiting for you in Files: 0\n\nNot confirmed: 0\n'), nothing
        assert 'What the daimon only asks in an answer is not listed' in nothing, nothing
        # A worker that is blocked: listed apart, and not counted.
        x.say(f'Start it [fixture:worker=Deploy|{x.root}/never]')
        [work] = wait('the worker', lambda: x.observe()['consultations'])
        x.say(f'On commission {work["id"]}, which is still open [fixture:report=blocked:the key of the server]')
        wait('blocked', lambda: x.observe()['consultations'][0]['commission']['state'] == 'blocked')
        assert not x.texts('Blocked: '), 'the person is told of what needs nothing of them'
        # A message with no outcome, and an answer whose send was lost.
        x.say('Lost p1 [fixture:crash_after_accept_once]')
        wait('uncertain', lambda: any(o['outcome'] == 'uncertain' for o in x.observe()['originals']), 60)
        x.bot.drop_when = lambda body: 'Dropped p2' in body.get('text', '')
        x.say('Dropped p2')
        wait('its answer is uncertain', lambda: any('uncertain' in json.dumps(d['state']) for d in x.observe()['deliveries']), 60)
        x.bot.drop_when = None
        turns = len(x.observe()['turns'])
        for again in range(2):
            text = told()
            waits, unconfirmed = text.split('\nNot confirmed: ')
            theirs, ours = waits.split('\n\nEntre nosotros · Between us, nothing for you to do: 1\n')
            assert theirs == 'Waiting for you in Files: 0', text
            assert f'- {number(work["id"])}. your worker «Deploy»: the key of the server' in ours, text
            assert unconfirmed.startswith('2\n') and 'Your message «Lost p1' in unconfirmed, text
            assert 'Dropped p2' in unconfirmed and 'may not have arrived' in unconfirmed, text
            if not again:
                # Seen in the chat is not yet acknowledged to the entry: killed
                # between the two, this answer itself would not be confirmed.
                wait('acknowledged', lambda: all(d['state']['state'] not in ('pending', 'sending')
                                                 for d in x.observe()['deliveries']))
                x.restart()
        asked = command(x, '/status')
        [counts] = wait('the status', lambda: replies(x, asked))
        assert 'Te esperan' not in counts, counts
        # It can still be opened from there.
        before = last(x)
        command(x, '/pending')
        menu = shown(x, 'Waiting for you in Files: 0', before)
        [data] = [d for t, d in keys(menu).items() if t.startswith('↔ ') and t.endswith('your worker «Deploy»')]
        press(x, menu, data)
        card = shown(x, 'Entre nosotros · Between us: ', menu)
        assert list(keys(card)) == ['Responder · Answer', 'Hecho · Done', 'Cancelar · Cancel', 'Pendientes · Pending (0)'], card
        # A list whose send was lost, across a restart, is not in the next one.
        x.bot.drop_when = lambda body: body.get('text', '').startswith('Waiting for you in')
        command(x, '/pending')
        wait('it is uncertain', lambda: sum('uncertain' in json.dumps(d['state']) for d in x.observe()['deliveries']) == 2)
        x.restart()
        text = told()
        assert text.split('\nNot confirmed: ')[1].startswith('2\n') and '«Waiting for you' not in text, text
        assert len(x.observe()['turns']) == turns, 'a model read it'
        x.say(f'On commission {work["id"]}, which is still open [fixture:report=done:has it]')
        wait('closed', lambda: x.observe()['consultations'][0]['state']['state'] != 'open')
        assert told().startswith('Waiting for you in Files: 0\n')
        x.say('/stop', control={'command': '/stop', 'args': ''})
        wait('stopped', lambda: topic(x)['stop_state'] == 'stopped')
        assert 'Waiting for you in Files: 1\n- The conversation is stopped: /resume continues it.' in told()
        asked = command_of(x, 999, '/pending')
        [text] = wait('refused', lambda: replies(x, asked))
        assert text.startswith('Only the paired human can ask what waits'), text


def press(x, message, data, who=100):
    """The person presses a button of that message, as the Gateway journals it."""
    x.n += 1
    update = {'update_id': x.n, 'callback_query': {'id': str(x.n), 'from': {'id': who, 'is_bot': False}, 'data': data, 'message': {
        'message_id': message['message_id'], 'chat': {'id': CHAT}, 'message_thread_id': x.thread,
        'from': {'id': 7, 'is_bot': True}, 'text': message['text']}}}
    x.flag('admit', x.key, 'old', 'telegram', 'control', f'tg:{x.n}', json.dumps(update))


def shown(x, start, after=None):
    """The newest message that begins so, sent after that one."""
    def newest():
        with x.bot.lock:
            got = [m for m in x.bot.sent if m.get('text', '').startswith(start)
                   and m['message_id'] > (after['message_id'] if after else 0)]
        return got[-1] if got else None
    return wait(f'a message that begins {start!r}', newest)


def quoting(x, text):
    """What the person's message is told to the daimon to answer."""
    with contextlib.closing(sqlite3.connect(x.root / 'entry' / 'core.sqlite', timeout=20)) as db:
        docs = [json.loads(b) for b, in db.execute("SELECT body FROM docs WHERE kind = 'original'")]
    [kind] = [d['kind'] for d in docs if d['text'] == text]
    return kind.get('quoted', '')


def keys(message):
    """What its buttons say and carry."""
    rows = (message.get('reply_markup') or {}).get('inline_keyboard', [])
    return {b['text']: b['callback_data'] for row in rows for b in row}


def last(x):
    with x.bot.lock:
        return x.bot.sent[-1]


class Waiting:
    """What the daimon opened for the person, and the buttons that show it."""

    def __init__(self, x, *names):
        self.x, self.first = x, {}
        for what in names:
            x.say(f'For them [fixture:person={what}/the site cannot go up]')
            self.first[what] = shown(x, 'Blocked: commission ', next(reversed(self.first.values()), None))
            wait('the turn ended', lambda: all(t['state'] == 'finished' for t in x.observe()['turns']))
        self.ident = {what: re.search(r'commission (\S+),', m['text'])[1] for what, m in self.first.items()}

    def state(self, what):
        [c] = [c for c in self.x.observe()['consultations'] if c['id'] == self.ident[what]]
        return c['state']['state'], c['commission']['state']

    def lists(self):
        before = last(self.x)
        command(self.x, '/pending')
        return shown(self.x, 'Waiting for you in Files: ', before)

    def opens(self, menu, what):
        before = last(self.x)
        [data] = [d for t, d in keys(menu).items() if t.endswith(what)]
        press(self.x, menu, data)
        return shown(self.x, 'Te espera · It waits for you: ', before)

    def says(self, text, **more):
        """The person writes now: Telegram gives it the chat's next number."""
        with self.x.bot.lock:
            number, self.x.bot.next_message = self.x.bot.next_message, self.x.bot.next_message + 1
        return self.x.say(text, message_id=number, **more)

    def replies_to(self, message, text):
        return self.says(text, reply_to_message={
            'message_id': message['message_id'], 'from': {'id': 7, 'is_bot': True}, 'text': message['text']})

    def asked(self, what):
        """Answer is pressed on the first word of that one."""
        before, first = last(self.x), self.first[what]
        press(self.x, first, keys(first)['Responder · Answer'])
        return shown(self.x, 'Tu respuesta a · Your answer to: ', before)

    def reads(self, text):
        """The daimon read it, as a message that answers nothing."""
        wait('the daimon read it', lambda: received(self.x, text))
        assert quoting(self.x, text) == '', text

    def acknowledged(self):
        wait('acknowledged', lambda: all(d['state']['state'] not in ('pending', 'sending') for d in self.x.observe()['deliveries']))


def by_buttons():
    with Rig() as x:
        w = Waiting(x, 'Pay the domain', 'Choose a name')
        # The first word of each already has what can be done with it.
        assert list(keys(w.first['Pay the domain']))[:3] == ['Responder · Answer', 'Hecho · Done', 'Cancelar · Cancel'], w.first
        turns = len(x.observe()['turns'])
        menu = w.lists()
        assert menu['text'].startswith('Waiting for you in Files: 2\n'), menu
        assert [t.split(' · ', 1)[1] for t in keys(menu)] == ['Choose a name', 'Pay the domain', 'History (0)'], keys(menu)
        # Done, twice.
        card = w.opens(menu, 'Pay the domain')
        assert f'{number(w.ident["Pay the domain"])}. Pay the domain' in card['text'] and 'the site cannot go up' in card['text'], card
        press(x, card, keys(card)['Hecho · Done'])
        took = shown(x, 'Taken off your list: ', card)
        assert 'Pay the domain' in took['text'] and w.state('Pay the domain') == ('returned', 'done'), took
        press(x, card, keys(card)['Hecho · Done'])
        again = shown(x, 'Nothing was changed: ', took)
        assert 'you said it was done' in again['text'] and 'lo diste por hecho' in again['text'], again
        press(x, card, keys(card)['Cancelar · Cancel'])
        shown(x, 'Nothing was changed: ', again)
        assert w.state('Pay the domain') == ('returned', 'done')
        # Somebody else's press; and one made while the entry is down.
        card = w.opens(menu, 'Choose a name')
        press(x, card, keys(card)['Cancelar · Cancel'], who=999)
        refused = shown(x, 'Only the paired human can', card)
        assert w.state('Choose a name') == ('open', 'blocked'), refused
        w.acknowledged()
        x.entry.kill()
        x.entry.wait(10)
        press(x, card, keys(card)['Cancelar · Cancel'])
        x.start()
        gone = shown(x, 'Cancelled: ', refused)
        assert 'Choose a name' in gone['text'] and w.state('Choose a name') == ('returned', 'declined'), gone
        w.acknowledged()
        x.restart()
        assert len(x.texts('Cancelled: ')) == 1
        assert len(x.observe()['turns']) == turns, 'a model ran for a button'
        x.say('Go on q0')
        [(_, read)] = wait('the daimon read it', lambda: received(x, 'Go on q0'))
        assert f'as done: commission {w.ident["Pay the domain"]}' in read['text'], read
        assert f'does not want done: commission {w.ident["Choose a name"]}' in read['text'], read


def answered():
    with Rig() as x:
        w = Waiting(x, 'Lend the key', 'Sign the form')
        # An answer, as the next text (some clients do not make it a reply).
        first = w.first['Lend the key']
        press(x, first, keys(first)['Responder · Answer'])
        asks = shown(x, 'Tu respuesta a · Your answer to: ')
        assert asks['reply_markup']['force_reply'] is True, asks
        w.acknowledged()
        w.says('It is under the mat q1')
        given = shown(x, 'Your answer reached the daimon: ', asks)
        assert 'Lend the key' in given['text'] and w.state('Lend the key') == ('returned', 'done'), given
        wait('the daimon read it', lambda: received(x, 'It is under the mat q1'))
        assert quoting(x, 'It is under the mat q1').startswith(f'Commission {w.ident["Lend the key"]}, which waited for me in /pending')
        # The next one is a message as any other.
        w.says('And how is it going q2')
        wait('the daimon read it', lambda: received(x, 'And how is it going q2'))
        assert quoting(x, 'And how is it going q2') == ''
        # An answer as a reply to the first word of it; and to one settled.
        w.replies_to(w.first['Sign the form'], 'Signed q3')
        given = shown(x, 'Your answer reached the daimon: ', given)
        assert 'Sign the form' in given['text'] and w.state('Sign the form') == ('returned', 'done'), given
        w.replies_to(first, 'It was the blue one q4')
        told = shown(x, f'{number(w.ident["Lend the key"])}. Lend the key did not wait for you any more', given)
        assert 'you answered it' in told['text'], told
        for text in ('Signed q3', 'It was the blue one q4'):
            wait('the daimon read it once', lambda: len(received(x, text)) == 1)
        # The history, and one of it whole.
        menu = w.lists()
        assert menu['text'].startswith('Waiting for you in Files: 0\n') and list(keys(menu)) == ['Historial · History (2)'], menu
        press(x, menu, keys(menu)['Historial · History (2)'])
        past = shown(x, 'Historial · History: 2', menu)
        assert sum('lo respondiste · you answered it' in line for line in past['text'].splitlines()) == 2, past['text']
        [data] = [d for t, d in keys(past).items() if t.endswith('Lend the key')]
        press(x, past, data)
        one = shown(x, 'Ya no te espera · It does not wait any more: ', past)
        assert 'the site cannot go up' in one['text'] and 'lo respondiste' in one['text'] and not keys(one), one
        press(x, past, keys(past)['Pendientes · Pending (0)'])
        shown(x, 'Waiting for you in Files: 0', one)


def not_the_answer():
    with Rig() as x:
        w = Waiting(x, 'Buy bread', 'Buy salt')
        still = ('open', 'blocked')
        # Pressed with the entry down, and a text written before the question
        # was in the chat.
        w.acknowledged()
        x.entry.kill()
        x.entry.wait(10)
        first = w.first['Buy bread']
        press(x, first, keys(first)['Responder · Answer'])
        w.says('Why are you silent r1')
        x.start()
        asks = shown(x, 'Tu respuesta a · Your answer to: ', first)
        w.reads('Why are you silent r1')
        assert w.state('Buy bread') == still
        # Now it is there, and the next one is its answer.
        w.acknowledged()
        w.says('Rye bread r2')
        shown(x, 'Your answer reached the daimon: ', asks)
        assert w.state('Buy bread') == ('returned', 'done') and 'Commission' in quoting(x, 'Rye bread r2')

        # The question was sent and nobody knows whether it arrived.
        x.bot.drop_when = lambda body: body.get('text', '').startswith('Tu respuesta a')
        lost = w.asked('Buy salt')
        wait('it is uncertain', lambda: any('uncertain' in json.dumps(d['state']) for d in x.observe()['deliveries']))
        w.says('Deploy the site now r3')
        w.reads('Deploy the site now r3')
        assert w.state('Buy salt') == still
        # A reply to it names what it answers.
        w.replies_to(lost, 'Sea salt r4')
        wait('it is answered', lambda: w.state('Buy salt') == ('returned', 'done'))
        assert quoting(x, 'Sea salt r4').startswith(f'Commission {w.ident["Buy salt"]}')


def the_right_one():
    with Rig() as x:
        w = Waiting(x, 'Pay A', 'Pay B')
        still = ('open', 'blocked')
        # Answer on A; the card of B, whose number is not known; a reply to it.
        w.asked('Pay A')
        w.acknowledged()
        x.bot.drop_when = lambda body: body.get('text', '').startswith('Te espera')
        card = w.opens(w.lists(), 'Pay B')
        wait('it is uncertain', lambda: any('uncertain' in json.dumps(d['state']) for d in x.observe()['deliveries']))
        w.replies_to(card, 'Yes, for B r5')
        wait('B is answered', lambda: w.state('Pay B') == ('returned', 'done'))
        assert w.state('Pay A') == still
        assert quoting(x, 'Yes, for B r5').startswith(f'Commission {w.ident["Pay B"]}')
        # One that names none that is known here is a message as any other.
        w.replies_to({'message_id': 5, 'text': 'Blocked: commission c-e0000099999, «Pay Z»: x'}, 'Which one r6')
        wait('the daimon read it', lambda: received(x, 'Which one r6'))
        assert not quoting(x, 'Which one r6').startswith('Commission c-'), quoting(x, 'Which one r6')
        assert w.state('Pay A') == still


def the_wait_ends():
    """In a rig of its own: the chat's writes of a minute are bounded."""
    with Rig() as x:
        w = Waiting(x, 'Pay A', 'Pay C')
        still = ('open', 'blocked')
        # Another one opened ends the wait; the same one does not.
        w.asked('Pay A')
        w.opens(w.lists(), 'Pay C')
        w.acknowledged()
        w.says('What is that r7')
        w.reads('What is that r7')
        assert (w.state('Pay A'), w.state('Pay C')) == (still, still)
        # So does a Stop, also after its Resume.
        w.asked('Pay A')
        w.acknowledged()
        for name, what in (('/stop', 'stopped'), ('/resume', None)):
            command(x, name)
            wait(name, lambda: topic(x)['stop_state'] == what)
        w.says('Go on r8')
        w.reads('Go on r8')
        assert w.state('Pay A') == still
        w.asked('Pay A')
        w.opens(w.lists(), 'Pay A')
        w.acknowledged()
        w.says('It is paid r9')
        wait('A is answered', lambda: w.state('Pay A') == ('returned', 'done'))
        assert w.state('Pay C') == still


def answered_then_stopped():
    with Rig() as x:
        w = Waiting(x, 'Pay A', 'Pay C')
        # The answer and then the Stop, both while the entry is down: it is that answer, and the daimon reads it after the Resume.
        asks = w.asked('Pay A')
        w.acknowledged()
        x.entry.kill()
        x.entry.wait(10)
        w.says('It is paid s1')
        command(x, '/stop')
        x.start()
        shown(x, 'Your answer reached the daimon: ', asks)
        wait('stopped', lambda: topic(x)['stop_state'] == 'stopped')
        assert w.state('Pay A') == ('returned', 'done') and not received(x, 'It is paid s1')
        command(x, '/resume')
        wait('the daimon reads it', lambda: received(x, 'It is paid s1'))
        assert quoting(x, 'It is paid s1').startswith(f'Commission {w.ident["Pay A"]}')
        # The Stop first, and then a text: that one ends the wait.
        w.asked('Pay C')
        w.acknowledged()
        x.entry.kill()
        x.entry.wait(10)
        command(x, '/stop')
        w.says('Go on s2')
        x.start()
        wait('stopped', lambda: topic(x)['stop_state'] == 'stopped')
        command(x, '/resume')
        w.reads('Go on s2')
        assert w.state('Pay C') == ('open', 'blocked')


def counted():
    with Rig() as x:
        line = 'Te esperan · Waiting for you: '

        def status_of(who=100):
            asked = command_of(x, who, '/status')
            return wait('the status', lambda: next((m for m in list(x.bot.sent) if m.get('text', '').startswith('Status of')
                                                    and (m.get('reply_parameters') or {}).get('message_id') == asked), None))
        none = status_of()
        assert line not in none['text'] and not keys(none), none
        w = Waiting(x, 'Pay A', 'Pay B')
        turns = len(x.observe()['turns'])
        told = status_of()
        assert told['text'].splitlines()[2] == f'{line}2 (/pending)' and list(keys(told)) == ['Pendientes · Pending (2)'], told
        press(x, told, keys(told)['Pendientes · Pending (2)'])
        menu = shown(x, 'Waiting for you in Files: 2', told)
        assert [t.split(' · ', 1)[1] for t in keys(menu)][:2] == ['Pay B', 'Pay A'], menu
        # Another person is not told what waits for this one.
        other = status_of(999)
        assert line not in other['text'] and not keys(other), other
        for what in w.ident:
            command(x, f'/pending done {number(w.ident[what])}')
            wait(what, lambda: w.state(what) == ('returned', 'done'))
        none = status_of()
        assert line not in none['text'] and not keys(none), none
        assert len(x.observe()['turns']) == turns, 'a model ran for it'


def old_buttons():
    with Rig() as x:
        old = {'message_id': 5, 'text': 'Pendientes'}
        press(x, old, 'qpending')
        menu = shown(x, 'Waiting for you in Files: 0')
        press(x, old, 'qhistory:0')
        past = shown(x, 'Historial · History: 0', menu)
        press(x, old, 'hp:0123:done')
        told = shown(x, 'That button is of the old list. Nothing was changed', past)
        press(x, old, 'q:0123:0:1')
        told = shown(x, 'That button is of the old list. Nothing was changed', told)
        # As Telegram tells of a press on a message its bot cannot open any more.
        x.n += 1
        x.flag('admit', x.key, 'old', 'telegram', 'control', f'tg:{x.n}', json.dumps({'update_id': x.n, 'callback_query': {
            'id': str(x.n), 'from': {'id': 100, 'is_bot': False}, 'data': keys(menu)['Historial · History (0)'],
            'message': {'message_id': 5, 'chat': {'id': CHAT}, 'date': 0}}}))
        shown(x, 'Historial · History: 0', told)
        assert not x.observe()['turns'], 'a model ran for a button'


def status(x):
    asked = command(x, '/status')
    [text] = wait('the status', lambda: replies(x, asked))
    return text


def icon():
    with Rig() as x:
        assert 'Icon' not in status(x)
        for text, told in (('/icon 🚀', 'Topic icon changed to 🚀.'), ('/icon ❤', 'Topic icon changed to ❤️.'),
                           ('/icon default', 'The topic has its default icon again.')):
            asked = command(x, text)
            wait(text, lambda: replies(x, asked) == [told])
        x.restart()
        for text in ('/icon', '/icon 🐆'):
            asked = command(x, text)
            [got] = wait('which there are', lambda: replies(x, asked))
            assert got == "The icon was not changed: /icon takes default or one of Telegram's icons for topics: 🚀 ❤️.", got
            assert '<code>default</code>' in x.bot.sent[-1]['x_html'], x.bot.sent[-1]
        assert [(i['chat_id'], i['message_thread_id'], i['icon_custom_emoji_id']) for i in x.bot.icons] == [
            (CHAT, THREAD, '1111'), (CHAT, THREAD, '2222'), (CHAT, THREAD, '')], x.bot.icons
        assert 'Icon: the default' in status(x) and not x.bot.renames
        asked = command_of(x, 999, '/icon')
        [text] = wait('refused', lambda: replies(x, asked))
        assert text.startswith("Only the paired human can change this Topic's icon"), text


def in_telegram():
    with Rig() as x:
        def known_as():
            with contextlib.closing(sqlite3.connect(x.root / 'flag.sqlite', timeout=20)) as db:
                return [db.execute(sql).fetchall() for sql in ('SELECT name FROM conversations', 'SELECT name FROM renames')]

        def edit(who=100, bot=False, **what):
            return x.say(forum_topic_edited=what, kind='control' if bot else 'human', **{'from': {'id': who, 'is_bot': bot}})
        edit(name='Plan H', icon_custom_emoji_id='1111')
        wait('the others know it', lambda: known_as() == [[('Plan H',)], [('Plan H',)]])
        wait('looked up', lambda: (settings(x).get('icon') or {}).get('emoji') == '🚀')
        got = status(x)
        assert got.startswith('Status of Plan H (new engine)') and 'Icon: 🚀' in got, got
        # Nobody else's, and never the bot's own.
        edit(999, name='Other')
        edit(7, True, name='Echo', icon_custom_emoji_id='2222')
        edit(icon_custom_emoji_id='9')
        x.restart()
        wait('looked up', lambda: (settings(x).get('icon') or {}).get('emoji') == '')
        got = status(x)
        assert got.startswith('Status of Plan H (new engine)') and 'Icon: a custom emoji' in got, got
        asked = command(x, '/rename Plan B')
        wait('told', lambda: replies(x, asked) == ['Topic renamed to "Plan B".'])
        edit(7, True, name='Plan B')
        edit(name='Plan C', icon_custom_emoji_id='')
        wait('the last one', lambda: known_as()[0] == [('Plan C',)])
        got = status(x)
        assert got.startswith('Status of Plan C (new engine)') and 'Icon: the default' in got, got
        with x.bot.lock:
            said = [m['text'] for m in x.bot.sent if not m['text'].startswith(('Status of', 'Topic renamed'))]
            assert (said, len(x.bot.renames), x.bot.icons) == ([], 1, []), (said, x.bot.renames, x.bot.icons)
        assert not x.observe()['turns'], 'a model read it'


def number(commission):
    """The number the person names it by."""
    return re.search(r'[0-9]+$', commission)[0].lstrip('0')


def command_of(x, who, text):
    return x.say(text, control={'command': text, 'args': ''}, **{'from': {'id': who}})


if __name__ == '__main__':
    run([('C1 /model and /effort apply to the next turn, in the same native session', model_and_effort),
         ('C2 background work is never cut by a choice, and holds no message', background),
         ('C3 a choice the adapter refuses is refused before it is kept', refused_choice),
         ('C4 a partial reset is checked with the other choice; reset all restores both', partial_reset),
         ('C5 /rename renames the topic once through the relay', rename),
         ('C6 one rename at a time, and an unanswered one is uncertain', renames),
         ('C7 /new opens a new native session at rest only, and names the topic', new_session),
         ('C8 a command not offered is still answered', unavailable),
         ('C9 /pending lists what waits for the person and what is not confirmed', pending),
         ('C10 /clear does what /new does: a new native session, at rest only', cleared),
         ('C11 /icon changes the topic icon once, to one Telegram has', icon),
         ('C12 a name or an icon changed in Telegram itself is known here, and the bot own change is not', in_telegram),
         ('C13 /pending by its buttons: one is opened, done or cancelled once, also pressed while the entry is down', by_buttons),
         ('C14 one of /pending is answered in Telegram, and the history tells how each ended', answered),
         ('C15 a button of the old list opens the new one or says it is old', old_buttons),
         ('C16 a text written before its question was in the chat is not the answer', not_the_answer),
         ('C17 a reply answers what it replies to, never the one asked for last', the_right_one),
         ('C18 another one opened, or a Stop, ends the wait for the next text', the_wait_ends),
         ('C19 /status says how many wait for the person, with the button of the list', counted),
         ('C20 a text that waited with a Stop behind it is still the answer it was asked for', answered_then_stopped),
         ('C21 /topic creates one topic, once, and none with a bad name or while stopped', new_topic)])
