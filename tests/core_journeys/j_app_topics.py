#!/usr/bin/env python3
"""The Topics of a being with no Telegram open and move by themselves: the real
Gateway with Telegram off, the real dashboard, scripts/topic/open_topic.py, move_topic.py
and deploy-topic.sh as on a host (j_topic_open.py says what is not real there), and
the production entry with `app_home`. No relay is made, and a fake Bot API has to
be asked nothing.

T1. the person asks for a Topic in the app: it is created, opens by itself, and
    answers them there, once.
T2. its general is the first conversation to move (the one of `moves.repairs` was
    born there): the engine before answers in it, the next message from the app
    moves it, and that one is answered once, by the new core, which knows what
    was said before. Then a Topic moves the same way.
T3. its release cannot serve a being with no Telegram: a Topic that the person
    asked for does not open, they are told so once, in the app, and what they
    wrote to it waits; repaired, it opens and answers.
T4. they ask for a Topic before the opener ran for the first time: the app lists
    it from its birth, and once the opener runs it opens and answers.
T5. the sweep moves one of its Topics asleep, with a goal that it takes off. The
    message that the person sends to it from the app opens it, and is answered
    there, once; the core tells them of the goal, once, whatever the answer says;
    and the memory asks it from then on.
T6. the same, where it was kept closed: what they wrote waits, and /resume opens it.
T7. with the engine before switched off, a Topic that nobody moves (`goes_on`):
    what the person sends it from the app is answered there with that nobody answers, once for each message, and is kept;
    nobody is woken, and the engine before, on again, runs nothing of it.
T8. whoever opens the Topics stops, and the person writes from the app to one
    that was closed: they are told there, once, that it could not be opened yet,
    and are answered when that works again.

usage: j_app_topics.py <daimon-entry> <daimon-reference-adapter> <telecodex> <daimon-engine-flag> [T1 ...]
"""
import contextlib
import json
import pathlib
import sqlite3
import sys
import tempfile
import time
import types

from j_app_only import GENERAL, OLD, TOPIC, App, cli, report, wait
from j_topic_open import Host, host_entry, kit, opener_stops, opener_works, run_cases
from j_topic_moves import its_turns, move_of, starts, swept


class Being(Host):
    """A host whose being has no Telegram: its model has no relay, and says so."""

    def __init__(self, x, home, accepted):
        super().__init__(x, home, accepted)
        for relay in self.units.glob('*-relay.service'):
            relay.unlink()
        for unit in self.units.glob('*.service'):
            unit.write_text(''.join(line for line in unit.read_text().splitlines(True) if 'relay' not in line))
        for of in ('telegram', 'telegram_pacing_ms', 'relay_secret'):
            del self.entry[of]
        self.entry['app_home'] = GENERAL
        host_entry.private(pathlib.Path(self.entry['human_identity']), {'name': 'Person', 'identifiers': [{'client': 'web', 'id': '100'}]})
        self.model()


@contextlib.contextmanager
def being(new, accepted=True, before=lambda h: None, runs=True):
    short = tempfile.TemporaryDirectory(prefix='o-', dir='/tmp')
    home = pathlib.Path(short.name)
    h = None
    with App(new, f'{home}/.local/state/daimon-t{{thread}}/door/door.sock') as x:
        host = types.SimpleNamespace(root=home / 'host', j=x.j, store=x.store, chat='100', rewrite=TOPIC, bot=types.SimpleNamespace(api='http://127.0.0.1:1/bot0:none'))
        try:
            h = Being(host, home, accepted)
            before(h)
            if runs:
                h.start_timer()
            yield x, h
            report('no Telegram', {'asked': x.j.telegram_methods, 'sent': x.j.messages, 'relays': [p.name for p in h.units.glob('*relay*')]}, {'asked': [], 'sent': [], 'relays': []})
        except BaseException:
            print(h.tail() if h else '', *(e.tail() for e in x.entries), sep='\n', file=sys.stderr)
            raise
        finally:
            if h:
                h.close()
            short.cleanup()


def accepted(x):
    with contextlib.closing(sqlite3.connect(x.store)) as db:
        return db.execute("SELECT 1 FROM meta WHERE key = 'common_topic'").fetchone()


def garden(x):
    """The Topic that the person asks for in the general: its key."""
    x.write('Open it [fixture:create_topic=Garden]')
    key = wait('the Topic', lambda: next((k for k in x.listed() if k not in (GENERAL, TOPIC, '100:7')), None))
    wait('it is the new core\'s', lambda: cli(x.store, 'owner', key)['engine'] == 'new')
    return key


def t1():
    with being((GENERAL, TOPIC), before=lambda h: h.configure()) as (x, h):
        x.entry(GENERAL, 'General')
        wait('such a Topic is accepted', lambda: accepted(x), 90)
        key = garden(x)
        ident = x.write('#Garden Good morning [fixture:reply=A-in-the-garden]')
        wait('it answers', lambda: x.answers('A-in-the-garden', key), 120)
        name = f't{key.split(":")[1]}'
        wait('it is open', lambda: h.record(name)['state'] == 'open', 60)
        entry = json.loads((h.state / f'daimon-{name}/entry.json').read_text())
        report('T1 a Topic that the person asks for in the app opens by itself and answers there', {
            'home': entry['app_home'], 'of Telegram': sorted({'telegram', 'relay_secret'} & entry.keys()), 'answers': len(x.answers('A-in-the-garden', key)),
            'alerts': h.told()}, {'home': GENERAL, 'of Telegram': [], 'answers': 1, 'alerts': []})
        assert ident


def moves(h, **more):
    """That its Topics move, or its general too, and the rest of what the host says of it."""
    there = kit(h)
    [(kind,)] = h.x.j.row('SELECT DISTINCT execution_harness FROM turns WHERE execution_harness IS NOT NULL')
    return {'gateway_program': OLD, 'moves': {'allow': [], 'stay': [], 'models': {kind: 'model'}, 'transcripts': {kind: [str(there)]}, 'sueno': str(there / 'sueno.json'),
                                              'writes': 'the person of this test', 'repairs': TOPIC, **more}}


def t2():
    with being((TOPIC,), accepted=False) as (x, h):
        x.write('Remember the word tamarind')
        wait('the engine before has it', lambda: x.j.web_turn)
        x.j.finish(x.j.web_thread, x.j.web_turn)
        wait('the engine before answers', lambda: x.j.row("SELECT 1 FROM turns t JOIN sessions s ON s.id = t.session_id WHERE s.thread_id = 1 AND t.status = 'completed'"), 60)
        h.configure(**moves(h, allow=[GENERAL], only=[GENERAL, '100:7']))

        def leave(key=GENERAL):
            with contextlib.closing(sqlite3.connect(x.store)) as db:
                return db.execute("SELECT 1 FROM meta WHERE key = ?", (f'may_move:{key}',)).fetchone()
        try:
            wait('it may move', leave, 120)
        except AssertionError:
            print(h.do('moves').stdout, file=sys.stderr)
            raise
        ident = x.write('Which word? [fixture:reply=A-tamarind]')
        wait('its answer', lambda: x.answers('A-tamarind'), 150)
        wait('it moved', lambda: move_of(h, 1)['state'] == 'moved' and move_of(h, 1)['scenario'] == 'passed', 90)
        wait('the page has it answered', lambda: x.message(ident).get('receipt') == 'done')
        again = x.write('And now? [fixture:reply=A-and-now]')
        wait('it goes on', lambda: x.answers('A-and-now'), 60)
        # And a Topic that is selected there, which the Gateway sends the message on to.
        wait('the Topic may move', lambda: leave('100:7'), 120)
        x.write('#Alpha And here? [fixture:reply=A-in-the-topic]')
        wait('the Topic answers', lambda: x.answers('A-in-the-topic', '100:7'), 150)
        wait('it is known to be well', lambda: move_of(h, 7)['scenario'] == 'passed', 90)
        seeds = [json.loads(p.read_text()).get('seed') or '' for p in (h.state / 'daimon-t1/core/adapter').glob('native-*.json')]
        report('T2 the general of a being with no Telegram is the first to move, at a message from the app', {
            'owner': cli(x.store, 'owner', GENERAL)['engine'], 'answers': [len(x.answers(t)) for t in ('A-tamarind', 'A-and-now')],
            'knows': 'Remember the word tamarind' in seeds[0], 'messages': bool(x.message(again)),
            'in the topic': [cli(x.store, 'owner', '100:7')['engine'], len(x.answers('A-in-the-topic', '100:7'))], 'alerts': h.told()},
            {'owner': 'new', 'answers': [1, 1], 'knows': True, 'messages': True, 'in the topic': ['new', 1], 'alerts': []})


def t3():
    with being((GENERAL, TOPIC), before=lambda h: h.configure()) as (x, h):
        x.entry(GENERAL, 'General')
        wait('such a Topic is accepted', lambda: accepted(x), 90)
        # As the entry of a release from before `app_home`, whatever it is asked.
        h.instead('core-one', '''case "$*" in *daimon-t*) echo '{"ok":false,"state":0,"incompatible":true,"error":"the configuration: unknown field `app_home`"}'; exit 1;; esac''')
        key = garden(x)
        x.write('#Garden Good morning [fixture:reply=A-in-the-garden]')
        # Where the app has its person, under the name of the Topic.
        told = lambda: x.answers('could not be opened')  # noqa: E731
        wait('the person is told', told, 400)
        early = len(x.answers('A-in-the-garden', key))
        bad = h.releases / 'core-one/bin'
        (bad / 'the-daimon-entry').rename(bad / 'daimon-entry')
        h.sums('core-one')
        name = f't{key.split(":")[1]}'
        assert h.do('retry', name).returncode == 0, h.said[-1:]
        wait('it answers', lambda: x.answers('A-in-the-garden', key), 120)
        wait('the alert ends', lambda: h.told()[-1][2] == 'resolved', 60)
        report('T3 one that cannot open is told in the app, once, and answers when it is repaired', {
            'told': [t['text'].startswith('#Garden: ') for t in told()], 'early': early, 'answers': len(x.answers('A-in-the-garden', key)), 'alerts': len({c for c, *_ in h.told()})},
            {'told': [True], 'early': 0, 'answers': 1, 'alerts': 1})


def t4():
    with being((GENERAL, TOPIC), before=lambda h: h.configure(), runs=False) as (x, h):
        x.entry(GENERAL, 'General')
        key = garden(x)
        name = f't{key.split(":")[1]}'
        x.write('#Garden Good morning [fixture:reply=A-in-the-garden]')
        early = (len(x.answers('A-in-the-garden', key)), (h.state / f'daimon-{name}/entry.json').exists())
        h.start_timer()
        wait('it answers', lambda: x.answers('A-in-the-garden', key), 180)
        report('T4 a Topic from before the opener ran is in the app from its birth, and opens once that runs', {
            'before': early, 'listed': key in x.listed(), 'answers': len(x.answers('A-in-the-garden', key)), 'alerts': h.told()},
            {'before': (0, False), 'listed': True, 'answers': 1, 'alerts': []})


def swept_asleep(stay=()):
    """(what was counted, what it has to be)"""
    with being((GENERAL, TOPIC), accepted=False) as (x, h):
        x.entry(GENERAL, 'General')
        [(native,)] = x.j.row('SELECT codex_thread_id FROM sessions WHERE thread_id = 7')
        x.j.goals[native] = {'threadId': native, 'objective': 'Plant every tree', 'status': 'paused', 'tokenBudget': None, 'tokensUsed': 0, 'timeUsedSeconds': 0, 'createdAt': 1, 'updatedAt': 1}
        x.j.stop()
        text = x.j.config.read_text()
        assert text.count('cross_engine = false\n') == 1
        x.j.config.write_text(text.replace('cross_engine = false\n', 'cross_engine = true\nold_engine_off = true\n'))
        x.j.start()
        x.j.wait_control_socket(x.j.socket)
        others = {f'100:{t}': 'not of this test' for t, in x.j.row('SELECT DISTINCT thread_id FROM sessions') if t != 7}
        h.configure(ports=[h.conf['ports'][0], h.conf['ports'][0] + 79], **moves(h, stay=list(stay), text=others))
        starts(h)
        swept(h)
        told = lambda: [k for k in (GENERAL, '100:7') for _ in x.answers('Plant every tree', k)]  # noqa: E731
        enrolled = lambda: 'daimon-t7/' in (h.home / 'kit/profile.json').read_text()  # noqa: E731
        asleep = [told(), its_turns(h, 7), enrolled()]
        x.write('#Alpha Which word? [fixture:reply=A-tamarind]')
        if stay:
            wait('they read that it is kept closed', lambda: x.answers('kept closed') or x.answers('kept closed', '100:7'), 150)
            time.sleep(10)
            asleep += [told(), its_turns(h, 7), enrolled(), move_of(h, 7)['scenario']]
            x.write('#Alpha /resume')
        wait('it answers there', lambda: x.answers('A-tamarind', '100:7'), 150)
        wait('its scenario', lambda: move_of(h, 7)['scenario'] == 'passed', 90)
        wait('the goal is told', told, 60)
        wait('it is enrolled', enrolled, 60)
        time.sleep(5)
        words = pathlib.Path(h.do('sweep', 'report').stdout.strip()).read_text()
        return ({
            'asleep': asleep, 'answers': len(x.answers('A-tamarind', '100:7')), 'told': len(told()), 'known': 'and its person was told:\n\nPlant every tree' in words, 'turns': its_turns(h, 7), 'alerts': h.told()},
            {'asleep': [[], [0], False] + [[], [0], False, 'asleep'] * bool(stay), 'answers': 1, 'told': 1, 'known': True, 'turns': [1], 'alerts': []})


def t5():
    report('T5 one that the sweep moved asleep opens at a message from the app, and its person is told there of its goal', *swept_asleep())


def t6():
    report('T6 one that the sweep moved closed keeps what its person sends from the app until /resume, and then answers and tells them of its goal', *swept_asleep(['100:7']))


def switched(x, off, more=''):
    x.j.stop()
    lines = ['cross_engine = false\n', 'cross_engine = true\nold_engine_off = true\n']
    text = x.j.config.read_text()
    assert text.count(lines[not off]) == 1
    x.j.config.write_text(text.replace(*lines[::1 if off else -1]) + more)
    x.j.start()
    x.j.wait_control_socket(x.j.socket)


def t7():
    with being((GENERAL, TOPIC), accepted=False) as (x, h):
        x.entry(GENERAL, 'General')
        x.entry(TOPIC, 'Rewrite')
        h.configure(**moves(h))
        ran = lambda: x.j.row('SELECT count(*) FROM turns t JOIN sessions s ON s.id = t.session_id WHERE s.thread_id = 7')[0][0]  # noqa: E731
        before = ran()
        switched(x, True, f'[engine_flag.goes_on]\n"100:7" = "{TOPIC}"\n')
        told = lambda: [t['text'] for k in (GENERAL, '100:7') for t in x.answers('Nobody answers in this conversation any more', k)]  # noqa: E731
        x.write('#Alpha Which word? [fixture:reply=A-tamarind]')
        wait('they are told', told, 60)
        x.write('#Alpha And now?')
        time.sleep(15)
        rows = lambda: sqlite3.connect(x.store).execute("SELECT count(*), (SELECT count(*) FROM journal WHERE conversation = '100:7') FROM told WHERE conversation = '100:7'").fetchall()  # noqa: E731
        asleep = {'told': len(told()), 'where': all('another of your conversations' in t and 'Rewrite' not in t for t in told()), 'kept': rows(), 'alerts': h.told(), 'moves': move_of(h, 7)['state']}
        switched(x, False)
        time.sleep(15)
        report('T7 one that stays says in the app that nobody answers there and names no other, and what was sent to it is kept and never runs', {
            **asleep, 'ran': ran() - before, 'answers': sum(len(x.answers('A-tamarind', k)) for k in (GENERAL, '100:7'))},
            {'told': 2, 'where': True, 'kept': [(2, 0)], 'alerts': [], 'moves': None, 'ran': 0, 'answers': 0})


def t8():
    with being((GENERAL, TOPIC), before=lambda h: h.configure()) as (x, h):
        x.entry(GENERAL, 'General')
        wait('such a Topic is accepted', lambda: accepted(x), 90)
        switched(x, True)
        key = garden(x)
        name = f't{key.split(":")[1]}'
        x.write('#Garden Good morning [fixture:reply=A-in-the-garden]')
        wait('it answers', lambda: x.answers('A-in-the-garden', key), 120)
        wait('it is closed', lambda: h.do('close', name).returncode == 0, 200)
        opener_stops(x, h)
        x.write('#Garden And now? [fixture:reply=A-and-now]')
        told = lambda: [t['text'] for k in (GENERAL, key) for t in x.answers('I could not open this Topic yet', k)]  # noqa: E731
        wait('they are told that nobody opens it', told, 150)
        time.sleep(15)
        silent = {'told': len(told()), 'answers': len(x.answers('A-and-now', key))}
        opener_works(h)
        wait('it opens and answers', lambda: x.answers('A-and-now', key), 200)
        report('T8 whoever opens the Topics stops: who waits is told in the app, once, and is answered when that works again', {
            **silent, 'after': [len(told()), len(x.answers('A-and-now', key))]}, {'told': 1, 'answers': 0, 'after': [1, 1]})


if __name__ == '__main__':
    run_cases({'T1': t1, 'T2': t2, 'T3': t3, 'T4': t4, 'T5': t5, 'T6': t6, 'T7': t7, 'T8': t8}, 4)
