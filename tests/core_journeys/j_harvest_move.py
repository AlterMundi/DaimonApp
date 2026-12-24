#!/usr/bin/env python3
"""A conversation of the real old engine, with history, moves to the
production entry of the new core, and DaimonMemoryKit's own sleep harvests it
there from its first day (row `mem-moved-harvest`, #1828).

M1. Eight exchanges on the old engine, the move, two more on the new core;
    silence. The first sleep asks the new session about those two and nothing
    before: the question starts at the move and says so, and so does the
    night's report. The session still holds the last six old exchanges, from
    its seed. What was lived before the move is not harvested.
M2. An old exchange is already in the memory, and a model answers with it all
    the same, beside something new. The new one is written; the old one is held
    before its write, named in the report of the next sleep, and never written
    a second time: whoever runs the hand consolidate drops it.
M3. As M1, but the first sleep comes three days after the move: with the
    profile's `initial_lookback_days` at 30 it still asks about both exchanges.
usage: j_harvest_move.py <daimon-entry> <daimon-reference-adapter> <old engine> <daimon-engine-flag> <daimon-memory-kit checkout>
"""
import contextlib
import datetime as dt
import json
import pathlib
import re
import sqlite3
import sys

from dmk_sleep import BEING, DmkSleep
from harness import run
from j_entry_handover import FLAG, KEY, Rig, wait

DMK = pathlib.Path(sys.argv[5]).resolve() / 'scripts'
OLD = ['The first dam broke', 'We moved the stones by hand', 'The second dam held', 'A heron came to live there',
       'The children counted frogs', 'We built a small mill', 'The mill ground its first flour', 'We baked bread by the river']
NEW = ['The bakers came from the next valley', 'They asked how the dam was made']


def since(question):
    [at] = re.findall(r'since (\S+) is worth', question)
    return dt.datetime.fromisoformat(at)


class Moved(DmkSleep, Rig):
    """The conversation, once it moved: the old engine served OLD, the new core NEW."""

    def __init__(self):
        super().__init__()
        try:
            for n, text in enumerate(OLD, 1):
                self.old.admit(text)
                wait(f'the old engine answers {text!r}', lambda n=n: self.old_answers() == n)
                self.old.idle()
            self.old_lived = dt.datetime.now(dt.timezone.utc)
            self.r2_until('positioned')
            self.start()
            self.prepare(DMK, FLAG, KEY, self.old.root / 'state.sqlite', wait)
            for text in NEW:
                self.lives(text)
        except BaseException:
            print(self.tail())
            self.close()
            raise

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()

    def lives(self, text):
        update = self.old.admit(text)
        wait(f'the new core answers {text!r}', lambda: self.original(f'tg:{update}')['outcome'] == 'settled', 60)

    def first_turn(self):
        """When the first turn lived in the new core started, as its store says."""
        with contextlib.closing(sqlite3.connect(self.root / 'entry' / 'core.sqlite', timeout=10)) as db:
            [(at,)] = db.execute("SELECT min(json_extract(body, '$.started_at')) FROM docs WHERE kind = 'turn'")
        return dt.datetime.fromtimestamp(at / 1000, dt.timezone.utc)

    def asks(self, hours=3):
        """One sleep: its request, and what the session that is asked holds."""
        self.later(hours)
        watch, night = self.sleep()
        assert night['state'] == 'done' and len(night['requests']) == 1, (watch, night)
        [question] = wait('the question', self.asked)
        _, record = self.native()
        holds = (record.get('seed') or '') + ''.join(h['text'] for h in record['history'])
        return night['requests'][0], question['text'], holds


def from_the_move(hours=3):
    with Moved() as x:
        x.remembers(('Bread', 'A mill by the river brings the neighbours.'))
        request, question, holds = x.asks(hours)
        assert [t for t in OLD if t in holds] == OLD[-6:] and all(t in holds for t in NEW), holds[:3000]
        first = x.first_turn()  # the whole of it is in the question, not only the turns after it
        assert x.old_lived < since(question) <= first, (x.old_lived, question[:300], first)
        assert 'Nothing said before that moment is asked' in question, question[:600]
        [plan] = x.root.glob('harvest/nights/*/plan.json')
        plan = json.loads(plan.read_text())
        assert [r['new_turns'] for r in plan['requests']] == [len(NEW)] and not plan['skipped'], plan
        assert 'the first question of its session. What was said before' in x.report(), x.report()[:1500]
        x.keep(request)
        assert len(x.records()) == 1, x.records()


def harvested_before():
    lesson = ('The mill ground its first flour', 'The mill ground its first flour once the second dam held the water.')
    new = ('Bread', 'A mill by the river brings the neighbours from the next valley.')
    with Moved() as x:
        x.dmk('memoryctl.py', 'add-text', '--shelf', 'library', '--title', lesson[0], '--raw', lesson[1],
              HMK_DB_PATH=str(x.pool), HMK_AGENT_MEMORY_BASE=str(x.pool.parent))
        x.remembers(lesson, new)
        request, _, _ = x.asks()
        x.keep(request)

        def written():
            return [sum(text in raw for raw, _ in x.records()) for _, text in (lesson, new)]
        assert written() == [1, 1], x.records()
        x.lives('They took a loaf home')
        x.later(6)
        x.dmk('sueno_watch.py', 'check', '--config', x.sueno)  # the first sleep ends
        x.sleep()
        assert f'possible duplicate {request}#1 of ' in x.report() and lesson[1] not in x.report(), x.report()[-900:]
        x.dmk('session_harvest.py', 'consolidate', '--profile', x.profile, '--apply', '--sueno-config', x.sueno,
              '--drop', f'{request}#1')
        assert x.dmk('session_harvest.py', 'consolidate', '--profile', x.profile, '--apply', '--sueno-config', x.sueno) == {}
        assert written() == [1, 1], x.records()


if __name__ == '__main__':
    run([('M1 a moved conversation is harvested from its first day, and nothing from before is asked', from_the_move),
         ('M2 what was harvested before the move is not written a second time after it', harvested_before),
         ('M3 a first sleep three days after the move still asks about its first day', lambda: from_the_move(72))])
