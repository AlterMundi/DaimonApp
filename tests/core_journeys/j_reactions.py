#!/usr/bin/env python3
"""What the person sees of their own message while the core works on it
(#1776), through the production entry and its Telegram relay, with the
reference adapter and a fake Bot API. The old engine's vocabulary: 👀
received, ✍ incorporated, 👌 answered, 😴 held, 😱 failed, none withdrawn.

R1. a message shows received, then incorporated, then answered, in that
    order, on that message; "typing" is shown in the topic while the turn
    works and stops after it.
R2. a turn the harness refuses for its quota shows held.
R3. a stopped turn takes the reaction away.
R4. a 429 on the answer holds every write; the answer goes before any
    reaction or "typing" once it lifts.
R5. the relay lets a reaction only on a message of the person in its topic,
    and only with a stage emoji.
R6. a restart between the answer and its publication: once the answer is
    published the message shows answered (it is not left on incorporated).
R7. a 429 holds every process writing as that bot: another entry process
    (here, the same entry restarted inside the hold) writes nothing until
    it lifts.
R8. the answer is published and the entry stops before the final reaction
    is written: started again, the message still shows answered, and once
    recorded as shown it is not shown again by a later start (review of
    #1777, round 2).
R9. the entry stops after Telegram took the final reaction and before its
    answer: nothing says it is shown, so the next start shows it once more
    (Telegram changes nothing for the same reaction), and no later one does
    (#1907).

usage: j_reactions.py <daimon-test-entry> <daimon-reference-adapter>
(daimon-entry and daimon-engine-flag are taken from beside them)
"""
import json
import time
import urllib.error
import urllib.request

from harness import run
from j_files import CHAT, THREAD, Rig, wait


def shown(x, message):
    """The reactions on a message, in order: an emoji, or None for none."""
    with x.bot.lock:
        return [(r['reaction'][0]['emoji'] if r['reaction'] else None)
                for r in x.bot.reactions if r['message_id'] == message]


def typing(x):
    with x.bot.lock:
        return [a for a in x.bot.actions if a['action'] == 'typing']


def stages():
    with Rig() as x:
        asked = x.say('Think [fixture:slow_prepare=800,slow=2500]')
        wait('answered', lambda: '👌' in shown(x, asked))
        got = shown(x, asked)
        assert got == ['👀', '✍', '👌'], got
        acts = typing(x)
        assert acts and all((a['chat_id'], a['message_thread_id']) == (CHAT, THREAD) for a in acts), acts
        with x.bot.lock:
            done = next(r['t'] for r in x.bot.reactions if r['reaction'] and r['reaction'][0]['emoji'] == '👌')
            answer = next(m['t'] for m in x.bot.sent if 'Think' in m.get('text', ''))
        assert answer < done, 'answered shown before the answer arrived'
        before = len(typing(x))
        time.sleep(5)
        assert len(typing(x)) == before, 'typing after the turn'
        assert shown(x, asked) == got, 'a reaction after the last stage'


def held():
    with Rig() as x:
        asked = x.say('Needs quota [fixture:quota_once]')
        wait('held', lambda: '😴' in shown(x, asked))


def stopped():
    with Rig() as x:
        asked = x.say('Work [fixture:hold]')
        wait('working', lambda: '✍' in shown(x, asked) and typing(x))
        x.say('/stop', control={'command': '/stop', 'args': ''})
        wait('taken away', lambda: shown(x, asked)[-1:] == [None])
        before = len(typing(x))
        time.sleep(5)
        assert len(typing(x)) == before, 'typing after the stop'


def rate_limited():
    with Rig() as x:
        x.bot.retry_after = 2
        x.bot.limit_when = lambda method, body: method == 'sendMessage'
        asked = x.say('Hello')
        wait('answered', lambda: '👌' in shown(x, asked))
        with x.bot.lock:
            writes = list(x.bot.writes)
        at = next(i for i, w in enumerate(writes) if w['x_limited'])
        after = writes[at + 1:]
        assert after and after[0]['x_method'] == 'sendMessage', [w['x_method'] for w in after]
        assert after[0]['t'] - writes[at]['t'] >= 1.9, 'a write inside the rate limit'


def relay_filter():
    with Rig() as x:
        asked = x.say('Hello')
        wait('answered', lambda: '👌' in shown(x, asked))

        def react(body):
            req = urllib.request.Request(x.relay + '/setMessageReaction', data=json.dumps(body).encode(),
                                         headers={'Content-Type': 'application/json'}, method='POST')
            try:
                with urllib.request.urlopen(req, timeout=10) as r:
                    return r.status
            except urllib.error.HTTPError as e:
                return e.code

        def body(message=asked, emoji='👀', chat=CHAT, **extra):
            return {'chat_id': chat, 'message_id': message,
                    'reaction': [{'type': 'emoji', 'emoji': emoji}] if emoji else [], **extra}

        assert react(body()) == 200
        assert react(body(emoji=None)) == 200
        # The bot's own answer, a message not in the journal, another chat,
        # another emoji, two of them, or anything more: refused.
        refused = [body(message=1000), body(message=999), body(chat=CHAT - 1), body(emoji='🔥'),
                   dict(body(), reaction=[{'type': 'emoji', 'emoji': '👀'}] * 2), body(is_big=True),
                   body(message=True)]
        got = [react(b) for b in refused]
        assert got == [403] * len(refused), got


def refused_recorded(x):
    """The entry has recorded the 429 (the answer is owed again). The fake
    Bot API notes the write before it answers: a restart before the entry
    reads that answer leaves the answer `sending`, which a restart recovers
    as uncertain and never sends again, by design; these cases are about a
    restart after the refusal."""
    def answer_owed_again():
        # One observation: the answer's delivery is back to pending.
        answers = [d for d in x.observe()['deliveries'] if d['kind'] == 'answer']
        return answers and all(d['state']['state'] == 'pending' for d in answers)
    wait('the refusal recorded', answer_owed_again)


def restarted_before_publication():
    with Rig() as x:
        # The answer is refused once for the rate limit: generated, not yet
        # published, when the entry restarts.
        x.bot.retry_after = 3
        x.bot.limit_when = lambda method, body: method == 'sendMessage'
        asked = x.say('Think [fixture:slow_prepare=800,slow=1500]')
        wait('working', lambda: '✍' in shown(x, asked))
        wait('the answer refused', lambda: any(w['x_limited'] for w in x.bot.writes))
        refused_recorded(x)
        x.restart()
        wait('the answer', lambda: x.texts('Think'), timeout=30)
        wait('answered', lambda: shown(x, asked)[-1:] == ['👌'], timeout=15)


def hold_across_processes():
    with Rig() as x:
        x.bot.retry_after = 4
        x.bot.limit_when = lambda method, body: method == 'sendMessage'
        x.say('Hello')
        wait('the answer refused', lambda: any(w['x_limited'] for w in x.bot.writes))
        refused_recorded(x)
        x.restart()
        wait('the answer', lambda: x.bot.sent, timeout=30)
        with x.bot.lock:
            writes = list(x.bot.writes)
        at = next(i for i, w in enumerate(writes) if w['x_limited'])
        after = writes[at + 1:]
        assert after, 'nothing written after the hold'
        gap = after[0]['t'] - writes[at]['t']
        assert gap >= 3.9, f'{after[0]["x_method"]} written {gap:.1f}s into a 4s hold by another process'


def is_final(body):
    return (body.get('reaction') or [{}])[0].get('emoji') == '👌'


def recorded(x, text):
    """The final stage the entry has recorded as shown on this message. The bot
    has a reaction before that: its answer comes first."""
    [o] = [o for o in x.observe()['originals'] if o['text'] == text]
    return (o['receipts'].get('shown') or {}).get('stage')


def not_shown_again(x, asked, text):
    """Recorded as shown, the reactions on a message stay as they are over a
    restart. What a start owes goes in order, so before the next message's."""
    wait('the final reaction recorded', lambda: recorded(x, text) == 'answered')
    before = shown(x, asked)
    x.restart()
    after = x.say('And now?')
    wait('the next message answered', lambda: '👌' in shown(x, after))
    assert shown(x, asked) == before, f'shown again after a restart: {shown(x, asked)}'


def restarted_before_the_final_reaction():
    with Rig() as x:
        x.bot.refuse_when = lambda method, body: 502 if method == 'setMessageReaction' and is_final(body) else None
        asked = x.say('Hello')
        wait('the answer', lambda: x.texts('Hello'))
        wait('the final reaction refused', lambda: any(
            w['x_method'] == 'setMessageReaction' and w['x_refused'] for w in x.bot.writes))
        assert '👌' not in shown(x, asked)
        x.entry.kill()
        x.entry.wait(10)
        x.bot.refuse_when = None
        x.start()
        wait('answered after the restart', lambda: shown(x, asked)[-1:] == ['👌'], timeout=15)
        not_shown_again(x, asked, 'Hello')
        assert shown(x, asked).count('👌') == 1, shown(x, asked)


def restarted_before_the_final_reaction_is_recorded():
    with Rig() as x:
        x.bot.hold_reaction_when = is_final
        asked = x.say('Hello')
        wait('the final reaction taken', lambda: '👌' in shown(x, asked))
        assert recorded(x, 'Hello') is None, 'recorded before Telegram answered'
        x.entry.kill()
        x.entry.wait(10)
        x.bot.release.set()
        before = shown(x, asked)
        assert before.count('👌') == 1 and before[-1] == '👌', before
        x.start()
        not_shown_again(x, asked, 'Hello')
        assert shown(x, asked) == before + ['👌'], f'not once more: {before}, then {shown(x, asked)}'


if __name__ == '__main__':
    run([('R1 received, incorporated, answered; typing while it works', stages),
         ('R2 a quota refusal shows held', held),
         ('R3 a stop takes the reaction away', stopped),
         ('R4 a 429 holds every write; the answer goes first', rate_limited),
         ('R5 the relay reacts only on the person\'s messages here', relay_filter),
         ('R6 a restart before the publication still shows answered', restarted_before_publication),
         ('R7 a 429 holds every process of the bot', hold_across_processes),
         ('R8 a restart before the final reaction still shows answered', restarted_before_the_final_reaction),
         ('R9 a final reaction not known to be shown is shown once more', restarted_before_the_final_reaction_is_recorded)])
