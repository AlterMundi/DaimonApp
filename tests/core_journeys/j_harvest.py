#!/usr/bin/env python3
"""What a conversation of the new core lived reaches the daimon's memory
(#1828): DaimonMemoryKit's own sleep, at a pinned release, on a conversation
that `daimon-entry` serves. Nothing of DMK is copied or imitated: its silence
watcher, its planner, its admission through the engine flag, its reader of the
core's record, its writer and the reader the daimon recalls with. Simulated:
the model's answer, the service manager that starts the sleep, and the hours of
silence.

H1. a person's exchanges with the conversation, then silence: the sleep asks
    that conversation once, in the session that had them; its answer is
    written in the daimon's memory, attributed to its body, and recalled from
    there. The person is shown none of it. Another being's conversation, which
    had exchanges too, is neither asked nor written.
H2. the same silence starts no other sleep, and writing the answer again writes
    nothing twice; what is said later is asked about in its turn.
H3. the memory is locked while the answer is written: DMK says that it stays
    pending, nothing is written by halves, and the next time writes it once.
H4. the first sleep comes three days after the last word: the conversation is
    asked about its first day, and that is recalled.
H5. the model answers with something that the memory has already, beside
    something new: the new one is written, and the other is held, named in the
    report of the next sleep, and never written a second time.
A conversation that moved with its history is in j_harvest_move.py.

usage: j_harvest.py <daimon-test-entry> <daimon-reference-adapter> <daimon-memory-kit checkout>
(daimon-entry and daimon-engine-flag are taken from beside the first)
"""
import json
import pathlib
import sqlite3
import sys

from dmk_sleep import BEING, QUESTION, DmkSleep
from harness import run
from j_files import BIN, KEY, Rig, wait

DMK = pathlib.Path(sys.argv[3] if len(sys.argv) > 3 else 'daimon-memory-kit').resolve() / 'scripts'


class Sleep(DmkSleep, Rig):
    """The production entry, and beside it the daimon's memory and its sleep."""

    def __init__(self, others=()):
        super().__init__()
        self.others = [(o.root / 'entry.json', o.key) for o in others]

    def __enter__(self):
        super().__enter__()
        gateway = self.root / 'gateway.sqlite'
        with sqlite3.connect(gateway) as db:  # the old engine's store: no message there
            db.executescript('CREATE TABLE incoming_updates(update_id INTEGER, updated_at TEXT, status TEXT, payload_json TEXT);'
                             'CREATE TABLE original_ingress_order(channel TEXT, event_id TEXT, captured_at TEXT);'
                             'CREATE TABLE turns(status TEXT, from_user_id INTEGER);')
        self.prepare(DMK, BIN / 'daimon-engine-flag', KEY, gateway, wait, self.others)
        return self

    def exchange(self, *texts):
        for text in texts:
            self.say(text)
            wait(f'the answer to {text!r}', lambda text=text: self.texts(text))


def reaches_memory():
    # Listed by mistake, another being's; with more to tell, it would be asked first.
    with Rig(thread=9, being='other-being') as other, Sleep([other]) as x:
        for text in ('The other one crossed by boat', 'And came back by night', 'Then the river rose'):
            other.say(text)
            wait(f'the answer to {text!r}', lambda text=text: other.texts(text))
        x.exchange('The bridge held because two people checked each knot', 'Then we crossed with the children')
        x.remembers(('Two people for each knot', 'A rope bridge is trusted when two people have checked each knot.'))
        x.later(3)
        watch, night = x.sleep()
        assert watch['state'] == 'woke (silence)', watch
        assert night['state'] == 'done' and len(night['requests']) == 1, night
        [request] = night['requests']
        [asked] = wait('the question', x.asked)
        # In the very session that had the exchanges, which it still holds.
        heard = [r['text'] for r in x.native()[1]['history']]
        assert ['knot' in t for t in heard][:2] == [True, False] and 'children' in heard[1] and heard[2] == asked['text'], heard
        got, written = x.keep(request)
        assert (got['state'], got['items'], got['source_instance']) == ('answered', 1, f'{BEING}.reference@testhost'), got
        assert written.get('performed') is True and written['destination'] == 'dmk', written
        [(text, body)] = x.records()
        assert 'two people have checked each knot' in text and body == f'{BEING}.reference@testhost', (text, body)
        found = x.recalled('rope bridge knot')
        assert 'Two people for each knot' in found, found[:800]
        history = [r['text'] for p in other.root.glob('entry/**/native-*.json') for r in json.loads(p.read_text())['history']]
        assert len(history) == 3 and not any(QUESTION in t for t in history), history
        assert not x.texts('harvest') and not x.texts('This is what stays'), 'the person was shown the harvest'


def once():
    with Sleep() as x:
        x.exchange('We planted the first tree by the well', 'The rain came that same night')
        x.remembers(('The first tree', 'The first tree was planted by the well, and the rain came that night.'))
        x.later(3)
        _, night = x.sleep()
        [request] = night['requests']
        x.keep(request)
        # The wake is over: the same silence starts no other.
        assert x.sleep()[1]['state'] == 'no-wake'
        again = x.dmk('session_harvest.py', 'consolidate', '--profile', x.profile, '--apply', '--sueno-config', x.sueno)
        assert again == {} and len(x.records()) == 1 and len(x.asked()) == 1
        # Life goes on, and only what is new is asked about.
        x.exchange('Today the tree has its first leaves', 'And the children named it')
        x.remembers(('The tree has a name', 'The children gave the tree a name when it had its first leaves.'))
        x.later(6)
        x.dmk('sueno_watch.py', 'check', '--config', x.sueno)
        _, night = x.sleep()
        assert night['state'] == 'done' and len(night['requests']) == 1 and night['requests'] != [request], night
        x.keep(night['requests'][0])
        assert len(x.records()) == 2 and len(x.asked()) == 2
        assert 'The tree has a name' in x.recalled('children tree name leaves')


def locked():
    with Sleep() as x:
        x.exchange('The well ran dry in August', 'We dug two metres more')
        x.remembers(('The well in August', 'The well runs dry in August unless it is two metres deeper.'))
        x.later(3)
        [request] = x.sleep()[1]['requests']
        other = sqlite3.connect(x.pool, isolation_level=None)
        other.execute('BEGIN IMMEDIATE')
        try:
            x.keep(request)
            [note] = [line for line in x.said.splitlines() if 'stays pending' in line]
            assert 'locked' in note and x.records() == [], (note, x.records())
        finally:
            other.close()
        x.dmk('session_harvest.py', 'consolidate', '--profile', x.profile, '--apply', '--sueno-config', x.sueno)
        assert len(x.records()) == 1 and len(x.asked()) == 1, x.records()


def first_night():
    with Sleep() as x:
        x.exchange('The bridge held because two people checked each knot', 'Then we crossed with the children')
        x.remembers(('Two people for each knot', 'A rope bridge is trusted when two people have checked each knot.'))
        x.later(72)
        watch, night = x.sleep()
        assert watch['state'] == 'woke (silence)' and night['state'] == 'done' and len(night['requests']) == 1, (watch, night)
        got, _ = x.keep(night['requests'][0])
        assert got['state'] == 'answered' and len(x.records()) == 1 and 'Two people for each knot' in x.recalled('rope bridge knot'), got


def known():
    lesson = ('The well in August', 'The well runs dry in August unless it is two metres deeper.')
    new = ('The neighbours', 'The neighbours drink from the well while it holds.')
    with Sleep() as x:
        x.dmk('memoryctl.py', 'add-text', '--shelf', 'library', '--title', lesson[0], '--raw', lesson[1],
              HMK_DB_PATH=str(x.pool), HMK_AGENT_MEMORY_BASE=str(x.pool.parent))
        x.exchange('August again, and the well holds', 'The neighbours drank from it')
        x.remembers(lesson, new)
        x.later(3)
        [request] = x.sleep()[1]['requests']
        x.keep(request)

        def written():
            return [sum(text in raw for raw, _ in x.records()) for _, text in (lesson, new)]
        assert written() == [1, 1], x.records()
        # The next sleep names it, and whoever looks at it drops it.
        x.exchange('Nobody was thirsty this summer')
        x.later(6)
        x.dmk('sueno_watch.py', 'check', '--config', x.sueno)
        x.sleep()
        assert f'possible duplicate {request}#1 of ' in x.report() and lesson[1] not in x.report(), x.report()[-900:]
        x.dmk('session_harvest.py', 'consolidate', '--profile', x.profile, '--apply', '--sueno-config', x.sueno, '--drop', f'{request}#1')
        assert x.dmk('session_harvest.py', 'consolidate', '--profile', x.profile, '--apply', '--sueno-config', x.sueno) == {}
        assert written() == [1, 1], x.records()


if __name__ == '__main__':
    run([('H1 what was lived in a conversation of the new core is recalled from the daimon\'s memory', reaches_memory),
         ('H2 a sleep asks once, and later only about what is new', once),
         ('H3 a memory that is locked while the answer is written loses nothing and says so', locked),
         ('H4 a conversation that nobody asked for days is asked about its first day', first_night),
         ('H5 what the memory has already is not written twice', known)])
