#!/usr/bin/env python3
"""One progress message per turn (#1931), through the production entry and its
relay, with the reference adapter and a fake Bot API. What counts is what the
chat shows, in its order, and what each message said on the way.

P1.  each text is added to one silent message, and nothing goes from it; the
     answer is a new message, which notifies.
P2.  a turn with one text has no progress message; an answer that was shown
     early is sent first and only then taken out.
P3.  past the limit of a message the texts go on in a new one.
P4.  a message sent during the turn is answered in a message of its own, and
     the progress message goes on where it was.
P5.  the entry is killed in the middle of the turn, and of an edit: the same
     message goes on.
P6.  a rate limit is waited for, and the text is added once.
P7.  the answer to an edit is lost: it is made again.
P8.  a person deletes the message: one new message with everything so far.
P9.  the message takes no edit: a new one, silent too, with what follows.
P10. the entry is killed once Telegram has the new progress message and before
     its id is kept: no text twice, none missing.
P11. killed once Telegram has the answer, before that is kept; and between the
     answer and its removal from the progress message, before and after it.
P13. quiet for 10 s, the message ends with a line of state, time and tools;
     it changes at most every 30 s, gives way to the next text and goes with
     the turn, also when the entry is killed while it stands.
P14. a Stop in the middle: what was shown stays, nothing comes as an answer,
     and the next turn has a message of its own.
P15. what the turn is writing stands above that line, at its pace; a turn that
     has completed no text gets its silent message that way, and the text that
     is completed takes its place there.
P16. an answer seen while it was written is sent before that goes; so it is
     when the entry is killed meanwhile.
P17. past the limit of a message the end of what is being written is shown.
P18. a Stop, and a turn that ends with no answer, leave nothing half written.
P19. Telegram answers the first message of a draft after 7 s: it is the only
     one, the text completed meanwhile goes into it, and an answer that is
     ready is not held for it. Refused for the rate limit, it comes later.
P20. the format of a text is shown, in the progress message and in the answer,
     and the core keeps the text as it was written; a block of code that the
     limit cuts goes on in the next message.
P21. a format that Telegram refuses, or an edit that a relay of an earlier
     release does not know, goes once more as it was written: no second
     message, and nothing left uncertain.
P12. the relay lets edits and deletions reach only messages it sent here.

usage: j_progress.py <daimon-test-entry> <daimon-reference-adapter>
(daimon-entry and daimon-engine-flag are taken from beside them)
"""
import json
import sys
import time
import urllib.error
import urllib.request

import j_files
from harness import run
from j_files import CHAT, RELAY, kept, wait

sys.path.insert(0, str(RELAY.parent))
from telegram_relay import sent_before  # noqa: E402


class Rig(j_files.Rig):
    """The entry with a harness whose words are shown as it says them."""

    def __init__(self, **config):
        adapter = {'program': str(j_files.pathlib.Path(j_files.ADAPTER).resolve()), 'profile': 'words', 'args': []}
        super().__init__(adapter=adapter, **config)


def shown(x):
    """The chat as a person sees it, without the notices of the system."""
    with x.bot.lock:
        return [m['text'] for m in x.bot.sent]


def loud(x):
    with x.bot.lock:
        return [m['text'] for m in x.bot.sent if not m.get('disable_notification')]


def writes(x, *methods):
    with x.bot.lock:
        return [w for w in x.bot.writes if w['x_method'] in (methods or ('sendMessage', 'editMessageText', 'deleteMessage'))]


def quiet(x, ends=1):
    """Every turn ended and nothing is owed, nor to be taken out."""
    def done():
        o = x.observe()
        state = {d['id']: d['state']['state'] for d in o['deliveries']}
        return (len([t for t in o['turns'] if t['state'] == 'finished']) >= ends
                and all(d['state']['state'] not in ('pending', 'sending') for d in o['deliveries'])
                and not any((d.get('progress') or {}).get('place') == 'moved' and state.get(d['progress']['to']) == 'published'
                            for d in o['deliveries']))
    wait('the turn and its writes', done, 40)
    time.sleep(0.5)


def told(x, *texts):
    """Waits for the progress message to hold exactly these."""
    wait(f'{texts} in the progress message', lambda: '\n\n'.join(texts) in shown(x))


def killing(x, method, text):
    """Kills the entry when Telegram has taken this write, before its answer."""
    def reached(body):
        if body.get('x_method', 'sendMessage') != method or text is not None and text not in body.get('text', ''):
            return False
        x.entry.kill()
        return True
    x.bot.drop_when = reached


def died(x):
    x.entry.wait(20)
    x.start()


def additive():
    with Rig() as x:
        x.say('Go [fixture:texts=One.+Two.+Three.+Built.,every=2500,linger=500]')
        told(x, 'One.')
        told(x, 'One.', 'Two.')
        quiet(x)
        assert shown(x) == ['One.\n\nTwo.\n\nThree.', 'Built.'], shown(x)
        assert loud(x) == ['Built.'], loud(x)
        assert [w['x_method'] for w in writes(x)] == ['sendMessage', 'editMessageText', 'editMessageText', 'sendMessage'], writes(x)
        kept = [w['text'] for w in writes(x)][:3]
        assert all(b.startswith(a) for a, b in zip(kept, kept[1:])), kept
        # Texts that come together are one write.
        x.say('Again [fixture:texts=A.+B.+C.+D.,every=100,linger=100]')
        quiet(x, 2)
        assert shown(x)[2:] == ['A.\n\nB.\n\nC.', 'D.'], shown(x)
        assert len(writes(x)) == 6, writes(x)


def one_text():
    with Rig() as x:
        x.say('Go [fixture:texts=Hello.,linger=300]')
        quiet(x)
        assert (shown(x), len(writes(x)), loud(x)) == (['Hello.'], 1, ['Hello.'])
        x.say('Slow [fixture:texts=Alone.,linger=3500]')
        quiet(x, 2)
        assert shown(x) == loud(x) == ['Hello.', 'Alone.'], shown(x)
        got = [(w['x_method'], w.get('text')) for w in writes(x)][1:]
        assert got == [('sendMessage', 'Alone.'), ('sendMessage', 'Alone.'), ('deleteMessage', None)], got
        x.say('Two [fixture:texts=First.+Last.,every=100,linger=3500]')
        quiet(x, 3)
        assert shown(x)[2:] == ['First.', 'Last.'] and loud(x)[2:] == ['Last.'], shown(x)
        got = [(w['x_method'], w.get('text')) for w in writes(x)][4:]
        assert got[-2:] == [('sendMessage', 'Last.'), ('editMessageText', 'First.')], got
        assert got[-3][1] == 'First.\n\nLast.', got


def status_line():
    with Rig() as x:
        x.say('Go [fixture:texts=One.+Two.+Built.,every=46000,linger=300,tools=2]')
        told(x, 'One.')
        at = time.monotonic()
        line = lambda: [t.split('\n\n')[1:] for t in shown(x)]
        wait('the status line', lambda: line() and line()[0], 25)
        assert time.monotonic() - at > 8, 'before the turn was quiet'
        first = line()[0][0]
        assert first.startswith('Working · ') and first.endswith(' · 2 tools running'), first
        wait('its renewal', lambda: line()[0] and line()[0][0] != first, 45)
        assert time.monotonic() - at > 35, 'sooner than 30 s after the first'
        wait('the text in its place', lambda: line()[0] == ['Two.'], 25)
        wait('the line below it', lambda: line()[0][1:], 45)
        x.entry.kill()
        died(x)
        wait('no line after the restart', lambda: shown(x)[0] == 'One.\n\nTwo.', 60)
        time.sleep(1)
        assert not any('Working' in t for t in shown(x)), shown(x)
        assert not any('Working' in t for t in loud(x)), loud(x)


def stopped():
    with Rig() as x:
        x.say('Go [fixture:texts=One.+Two.+Three.+Built.,every=3000,linger=100]')
        told(x, 'One.', 'Two.')
        x.say('/stop', control={'command': '/stop', 'args': ''})
        wait('the end of the turn', lambda: any(t['state'] == 'finished' for t in x.observe()['turns']))
        wait('the word of it', lambda: any('topped' in t for t in shown(x)))
        time.sleep(4)
        got = shown(x)
        assert got[0] in ('One.\n\nTwo.', 'One.\n\nTwo.\n\nThree.'), got
        assert not any('Built.' in t or 'Working ·' in t or 'Stopping ·' in t for t in got), got
        assert not any('One.' in t or 'Two.' in t for t in loud(x) + got[1:]), got
        held = len(got)
        x.say('/resume', control={'command': '/resume', 'args': ''})
        x.say('Again [fixture:texts=New.+Done.,every=2500,linger=100]')
        wait('the next answer', lambda: 'Done.' in loud(x))
        assert shown(x)[0] == got[0] and 'New.' in shown(x)[held:], shown(x)


WRITING = 'Writing it'


def being_written():
    with Rig() as x:
        x.say('Go [fixture:texts=One.+Second text.+Built.,every=24000,linger=300,typed]')
        told(x, 'One.')
        wait('the half of the next', lambda: shown(x) and shown(x)[0].startswith('One.\n\nSecond\n\nWorking · '), 25)
        told(x, 'One.', 'Second text.')
        quiet(x)
        assert shown(x) == ['One.\n\nSecond text.', 'Built.'] and loud(x) == ['Built.'], shown(x)
        said = [d['text'] for d in x.observe()['deliveries']]
        assert sorted(said) == ['Built.', 'One.', 'Second text.'], said


def written_first():
    with Rig() as x:
        x.say(f'Go [fixture:draft={WRITING},slow=24000,reply=The answer.]')
        wait('what it writes', lambda: any(t.startswith(f'{WRITING}\n\nWorking · ') for t in shown(x)), 20)
        assert loud(x) == [], loud(x)
        quiet(x)
        wait('nothing half written', lambda: shown(x) == ['The answer.'])
        assert loud(x) == ['The answer.'], loud(x)
        got = [w['x_method'] for w in writes(x)]
        assert got == ['sendMessage', 'sendMessage', 'deleteMessage'], got
    with Rig() as x:
        x.say(f'Go [fixture:draft={WRITING},slow=26000,reply=The answer.]')
        wait('what it writes', lambda: any(WRITING in t for t in shown(x)), 20)
        time.sleep(1)
        x.entry.kill()
        died(x)
        wait('only the answer', lambda: shown(x) == ['The answer.'], 60)
    with Rig() as x:
        # Killed once Telegram has it and before its id is kept: no other one.
        killing(x, 'sendMessage', WRITING)
        x.say(f'Go [fixture:draft={WRITING},slow=26000,reply=The answer.]')
        died(x)
        wait('the answer', lambda: 'The answer.' in shown(x), 60)
        quiet(x)
        assert len(shown(x)) == 2 and loud(x) == ['The answer.'], shown(x)


def its_end():
    with Rig() as x:
        x.say('Go [fixture:draft=A~9000,slow=24000,reply=The answer.]')
        wait('its end', lambda: any(t.startswith('… xxx') and 'Working · ' in t for t in shown(x)), 20)
        assert 4000 < len(shown(x)[0]) <= 4096, len(shown(x)[0])
        quiet(x)
        wait('nothing half written', lambda: shown(x) == ['The answer.'])


def nothing_half_written():
    with Rig() as x:
        x.say(f'Go [fixture:draft={WRITING},slow=40000,reply=The answer.]')
        wait('what it writes', lambda: any(WRITING in t for t in shown(x)), 20)
        x.say('/stop', control={'command': '/stop', 'args': ''})
        wait('the word of it', lambda: any(t.startswith('Stopped.') for t in shown(x)))
        wait('nothing half written', lambda: not any(WRITING in t or 'ing ·' in t for t in shown(x)))
        time.sleep(2)
        assert not any('The answer.' in t for t in shown(x)), shown(x)
    with Rig() as x:
        x.say(f'Go [fixture:draft={WRITING},slow=24000,reply_empty]')
        wait('what it writes', lambda: any(WRITING in t for t in shown(x)), 20)
        quiet(x)
        wait('nothing half written', lambda: not any(WRITING in t or 'ing ·' in t for t in shown(x)))


def slowly_opened():
    slow = lambda body: 7 if WRITING in body.get('text', '') else None
    with Rig() as x:
        x.bot.slow_when = slow
        x.say(f'Go [fixture:draft={WRITING},slow=15000,texts=One.+Built.,every=12000,linger=100]')
        wait('what it writes', lambda: any(WRITING in t for t in shown(x)), 20)
        wait('the text in its place', lambda: shown(x) == ['One.'], 20)
        quiet(x)
        assert shown(x) == ['One.', 'Built.'] and loud(x) == ['Built.'], shown(x)
        got = [w['x_method'] for w in writes(x)]
        assert got == ['sendMessage', 'editMessageText', 'sendMessage'], got
    with Rig() as x:
        x.bot.slow_when = slow
        x.say(f'Go [fixture:draft={WRITING},slow=15000,reply=The answer.]')
        wait('the answer', lambda: 'The answer.' in shown(x), 25)
        with x.bot.lock:
            opened, answer = [m['t'] for m in x.bot.sent]
        assert answer - opened < 6.5, f'the answer waited {answer - opened:.1f} s'
        wait('nothing half written', lambda: shown(x) == ['The answer.'], 20)
        got = [w['x_method'] for w in writes(x)]
        assert got == ['sendMessage', 'sendMessage', 'deleteMessage'], got
    with Rig() as x:
        x.bot.limit_when = lambda method, body: method == 'sendMessage' and WRITING in body.get('text', '')
        x.say(f'Go [fixture:draft={WRITING},slow=46000,reply=The answer.]')
        wait('what it writes', lambda: any(WRITING in t for t in shown(x)), 50)
        quiet(x)
        wait('nothing half written', lambda: shown(x) == ['The answer.'])
        assert loud(x) == ['The answer.'], loud(x)


def past_the_limit():
    with Rig() as x:
        x.say('Go [fixture:texts=A~3000+B~2000+C.+D~5000+E.,every=100,linger=100]')
        quiet(x)
        got = shown(x)
        assert got[0] == 'A' + 'x' * 2999 and got[1].startswith('B' + 'x' * 1999 + '\n\nC.'), [t[:9] for t in got]
        assert got[-1] == 'E.' and loud(x) == ['E.'], [t[:9] for t in got]
        assert ''.join(got).replace('\n', '').count('x') == 2999 + 1999 + 4999, [len(t) for t in got]
        assert len(got) == 5 and all(len(t) <= 4096 for t in got), [len(t) for t in got]


def meanwhile():
    with Rig() as x:
        x.say('Go [fixture:texts=One.+In red.+Two.+Built.,every=4000,linger=100]')
        told(x, 'One.')
        asked = x.say('In red')
        wait('its answer', lambda: 'In red.' in shown(x))
        told(x, 'One.', 'Two.')
        quiet(x)
        assert shown(x) == ['One.\n\nTwo.', 'In red.', 'Built.'], shown(x)
        assert loud(x) == ['In red.', 'Built.'], loud(x)
        [red] = [m for m in x.bot.sent if m['text'] == 'In red.']
        assert red['reply_parameters']['message_id'] == asked, red


def killed_in_the_middle():
    with Rig() as x:
        x.say('Go [fixture:texts=One.+Two.+Three.+Built.,every=3000,linger=100]')
        told(x, 'One.')
        kept(x)
        x.restart()
        quiet(x)
        assert shown(x) == ['One.\n\nTwo.\n\nThree.', 'Built.'], shown(x)
        assert loud(x) == ['Built.'], loud(x)
    with Rig() as x:
        # In the middle of an edit too: Telegram has it, and nobody here knows.
        killing(x, 'editMessageText', 'Two.')
        x.say('Go [fixture:texts=One.+Two.+Three.+Built.,every=2500,linger=100]')
        died(x)
        quiet(x)
        assert shown(x) == ['One.\n\nTwo.\n\nThree.', 'Built.'], shown(x)


def limited():
    with Rig() as x:
        x.bot.retry_after = 3
        x.bot.limit_when = lambda method, body: method == 'editMessageText'
        x.say('Go [fixture:texts=One.+Two.+Built.,every=2500,linger=2500]')
        quiet(x)
        assert shown(x) == ['One.\n\nTwo.', 'Built.'], shown(x)
        i = next(i for i, w in enumerate(writes(x)) if w['x_limited'])
        held, after = writes(x)[i:i + 2]
        assert after['t'] - held['t'] >= 3 and after['text'] == held['text'] == 'One.\n\nTwo.', (held, after)


def lost_edit():
    with Rig() as x:
        x.bot.drop_when = lambda body: body.get('x_method') == 'editMessageText'
        x.say('Go [fixture:texts=One.+Two.+Built.,every=2500,linger=4500]')
        told(x, 'One.', 'Two.')
        wait('the edit again', lambda: len(writes(x, 'editMessageText')) >= 2)
        quiet(x)
        assert shown(x) == ['One.\n\nTwo.', 'Built.'] and loud(x) == ['Built.'], shown(x)


def lost_edit_of_the_answer():
    with Rig() as x:
        # The edit arrives, its answer is lost, and those made again fail.
        x.bot.drop_when = lambda body: body.get('x_method') == 'editMessageText'
        x.bot.refuse_when = lambda method, body: 502 if method == 'editMessageText' and x.bot.edits else None
        x.say('Go [fixture:texts=Two.+Done.,every=2500,linger=2800]')
        told(x, 'Two.', 'Done.')
        wait('the answer, though the edit waits', lambda: 'Done.' in shown(x))
        x.bot.refuse_when = None
        quiet(x)
        assert shown(x) == ['Two.', 'Done.'], shown(x)


def deleted():
    with Rig() as x:
        x.say('Go [fixture:texts=One.+Two.+Three.+Built.,every=3000,linger=100]')
        told(x, 'One.', 'Two.')
        x.bot.take_away(x.bot.sent[0]['message_id'])
        told(x, 'One.', 'Two.', 'Three.')
        quiet(x)
        assert shown(x) == ['One.\n\nTwo.\n\nThree.', 'Built.'], shown(x)
        assert loud(x) == ['Built.'] and len(writes(x, 'sendMessage')) == 3, writes(x)


def refused():
    with Rig() as x:
        x.bot.refuse_when = lambda method, body: 400 if method == 'editMessageText' and body['text'].startswith('One.') else None
        x.say('Go [fixture:texts=One.+Two.+Three.+Built.,every=2500,linger=100]')
        quiet(x)
        assert shown(x) == ['One.', 'Two.\n\nThree.', 'Built.'], shown(x)
        assert loud(x) == ['Built.'], loud(x)


def killed_at_the_first_message():
    with Rig() as x:
        killing(x, 'sendMessage', 'One.')
        x.say('Go [fixture:texts=One.+Two.+Three.+Built.,every=2500,linger=100]')
        died(x)
        quiet(x)
        # Nobody can ask Telegram for the id: the first text stays alone, and
        # what follows begins another message.
        assert shown(x) == ['One.', 'Two.\n\nThree.', 'Built.'] and loud(x) == ['Built.'], shown(x)


def killed_around_the_answer():
    # (the write it dies at, its text, how the chat ends)
    for method, text in (('sendMessage', 'Built.'), ('editMessageText', 'One.')):
        with Rig() as x:
            x.say('Go [fixture:texts=One.+Built.,every=100,linger=3500]')
            told(x, 'One.', 'Built.')
            killing(x, method, text)
            died(x)
            quiet(x)
            assert shown(x).count('Built.') == 1, shown(x)
            if method == 'editMessageText':
                assert shown(x) == ['One.', 'Built.'], shown(x)
            else:
                # Nobody knows that the answer arrived: it is not sent again,
                # and what the progress message says stays.
                assert shown(x)[:2] == ['One.\n\nBuilt.', 'Built.'], shown(x)
    with Rig() as x:
        # Published, and its removal not made yet.
        x.bot.refuse_when = lambda method, body: 502 if method == 'editMessageText' and body['text'] == 'One.' else None
        x.say('Go [fixture:texts=One.+Built.,every=100,linger=3500]')
        wait('the removal', lambda: any(w['x_refused'] for w in writes(x)))
        x.entry.kill()
        x.bot.refuse_when = None
        died(x)
        quiet(x)
        assert shown(x) == ['One.', 'Built.'], shown(x)


def relay_filter():
    with Rig() as x:
        def post(method, **fields):
            req = urllib.request.Request(f'{x.relay}/{method}', json.dumps(fields).encode(), {'Content-Type': 'application/json'})
            try:
                with urllib.request.urlopen(req, timeout=10) as r:
                    return r.status
            except urllib.error.HTTPError as e:
                return e.code
        x.say('Hello [fixture:reply=Mine.]')
        wait('the answer', lambda: shown(x) == ['Mine.'])
        mine = x.bot.sent[0]['message_id']
        # What it knows after a restart of its own.
        wait('the relay kept it', lambda: sent_before(str(x.relay_log), x.key) == {mine})
        assert not sent_before(str(x.relay_log), f'{CHAT}:9')
        x.bot.sent.append({'message_id': 5, 'chat_id': CHAT, 'text': 'Of another topic'})
        here = {'chat_id': CHAT, 'message_id': mine}
        got = {'its own': post('editMessageText', **here, text='Changed.'),
               'another': post('editMessageText', chat_id=CHAT, message_id=5, text='x'),
               'another chat': post('editMessageText', chat_id=CHAT - 1, message_id=mine, text='x'),
               'its own, formatted': post('editMessageText', **here, text='<b>x</b>', parse_mode='HTML'),
               'in another format': post('editMessageText', **here, text='x', parse_mode='MarkdownV2'),
               'more fields': post('editMessageText', **here, text='x', reply_markup={}),
               'deletes with a format': post('deleteMessage', **here, parse_mode='HTML'),
               'deletes another': post('deleteMessage', chat_id=CHAT, message_id=5),
               'deletes its own': post('deleteMessage', **here)}
        want = dict.fromkeys(got, 403) | {'its own': 200, 'its own, formatted': 200, 'deletes its own': 200}
        assert got == want and shown(x) == ['Of another topic'], (got, shown(x))


def seen(x):
    """The chat with its formats, as they were sent."""
    with x.bot.lock:
        return [m.get('x_html', m['text']) for m in x.bot.sent]


def formatted():
    with Rig() as x:
        x.say('Go [fixture:texts=**One** of `a_b`.+Two_of_us.+**Built** it.,every=2500,linger=500]')
        told(x, 'One of a_b.')
        quiet(x)
        assert shown(x) == ['One of a_b.\n\nTwo_of_us.', 'Built it.'], shown(x)
        assert seen(x) == ['<b>One</b> of <code>a_b</code>.\n\nTwo_of_us.', '<b>Built</b> it.'], seen(x)
        kept = [d['text'] for d in x.observe()['deliveries']]
        assert sorted(kept) == ['**Built** it.', '**One** of `a_b`.', 'Two_of_us.'], kept
        code = '```rs\n' + 'let a;\n' * 900 + '```\n**end**'
        x.say(f'Long [fixture:reply={code}]')
        quiet(x, 2)
        first, second = seen(x)[2:]
        assert all(t.startswith('<pre><code class="language-rs">') and '</code></pre>' in t for t in (first, second)), (first[:60], second[:60])
        assert second.endswith('<b>end</b>') and '```' not in first + second, second[-60:]
        assert (first + second).count('let a;') == 900, 'something of it was lost'


def misread():
    for refuse in ('the format', 'the relay'):
        with Rig() as x:
            if refuse == 'the format':
                x.bot.refuses_formats = True
                x.bot.refuse_when = lambda method, body: 400 if 'x_html' in body else None
            else:
                x.bot.refusal = "relay: not a message sent here"
                x.bot.refuse_when = lambda method, body: 403 if method == 'editMessageText' and 'x_html' in body else None
            x.say('Go [fixture:texts=**One.**+**Two.**+**Three.**+**Built.**,every=2500,linger=500]')
            quiet(x)
            as_it_is = refuse == 'the format'
            want = ['**One.**\n\n**Two.**\n\n**Three.**', '**Built.**' if as_it_is else 'Built.']
            assert shown(x) == want, (refuse, shown(x))
            states = {d['state']['state'] for d in x.observe()['deliveries']}
            assert states == {'published'}, (refuse, states)
            tries = [w['x_refused'] for w in writes(x)]
            assert tries == ([400, None] * 4 if as_it_is else [None, 403, None, None, None]), (refuse, tries)


if __name__ == '__main__':
    run([('P1 the texts of a turn are added to one silent message, and the answer is a new one', additive),
         ('P2 a turn with one text has no progress message, and an answer shown early is sent before it is taken out', one_text),
         ('P3 past the limit the texts go on in a new message', past_the_limit),
         ('P4 a message sent meanwhile is answered in one of its own', meanwhile),
         ('P5 killed in the middle, the same message goes on', killed_in_the_middle),
         ('P6 a rate limit is waited for and the text is added once', limited),
         ('P7 an edit whose answer is lost is made again', lost_edit),
         ('P7b an answer perhaps added is sent and taken out', lost_edit_of_the_answer),
         ('P8 a deleted message is followed by one with everything', deleted),
         ('P9 a message that takes no edit is followed by a new silent one', refused),
         ('P10 killed before the id of the message is kept, no text is lost or twice', killed_at_the_first_message),
         ('P11 killed around the answer, it is there once', killed_around_the_answer),
         ('P13 a quiet turn has a last line of state, time and tools, and it goes', status_line),
         ('P14 a Stop in the middle leaves what was shown, and nothing comes as the answer', stopped),
         ('P15 what the turn is writing is seen in its progress message', being_written),
         ('P16 an answer seen while it was written is sent before that goes', written_first),
         ('P17 past the limit the end of what is being written is seen', its_end),
         ('P18 a Stop or a turn with no answer leaves nothing half written', nothing_half_written),
         ('P19 a first message answered late is the only one and holds no answer', slowly_opened),
         ('P20 the format of a text is shown, also past the limit, and the core keeps it as written', formatted),
         ('P21 a format that is refused goes once more as it was written', misread),
         ('P12 the relay edits and deletes only what it sent here', relay_filter)])
