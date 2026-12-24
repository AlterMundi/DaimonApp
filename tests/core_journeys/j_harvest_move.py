#!/usr/bin/env python3
"""A conversation of the real old engine, with history, moves to the
production entry of the new core, and DaimonMemoryKit's own sleep harvests it
there (#1828). It shows what the harvest gets of what was lived before the
move, as it is today: this is the limit of the row `mem-moved-harvest`, not
its proof.

M1. Eight exchanges on the old engine, none harvested; the move; two more on
    the new core; silence. The sleep counts the two new ones and asks the new
    session. That session holds the last six old exchanges, from its seed; the
    two before them are in no session that is asked, and nothing says so.
M2. One old exchange was harvested before the move and is within the seed. The
    question asks for everything since days before the move, so it covers that
    exchange again. It also asks to check the memory first; a model that
    answers with it all the same is written again, as a second record: DMK's
    possible duplicate is a note and stops nothing.

usage: j_harvest_move.py <daimon-entry> <daimon-reference-adapter> <old engine> <daimon-engine-flag> <daimon-memory-kit checkout>
"""
import datetime as dt
import json
import pathlib
import re
import sys

from dmk_sleep import BEING, DmkSleep
from harness import run
from j_entry_handover import FLAG, KEY, Rig, wait

DMK = pathlib.Path(sys.argv[5]).resolve() / 'scripts'
OLD = ['The first dam broke', 'We moved the stones by hand', 'The second dam held', 'A heron came to live there',
       'The children counted frogs', 'We built a small mill', 'The mill ground its first flour', 'We baked bread by the river']
NEW = ['The bakers came from the next valley', 'They asked how the dam was made']


class Moved(DmkSleep, Rig):
    """The conversation, once it moved: the old engine served OLD, the new core NEW."""

    def __init__(self):
        super().__init__()
        try:
            for n, text in enumerate(OLD, 1):
                self.old.admit(text)
                wait(f'the old engine answers {text!r}', lambda n=n: self.old_answers() == n)
                self.old.idle()
            self.r2_until('positioned')
            self.start()
            self.prepare(DMK, FLAG, KEY, self.old.root / 'state.sqlite', wait)
            for text in NEW:
                update = self.old.admit(text)
                wait(f'the new core answers {text!r}', lambda u=update: self.original(f'tg:{u}')['outcome'] == 'settled', 60)
        except BaseException:
            print(self.tail())
            self.close()
            raise

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()

    def asks(self):
        """One sleep: its request, and what the session that is asked holds."""
        self.later(3)
        watch, night = self.sleep()
        assert night['state'] == 'done' and len(night['requests']) == 1, (watch, night)
        [question] = wait('the question', self.asked)
        _, record = self.native()
        holds = (record.get('seed') or '') + ''.join(h['text'] for h in record['history'])
        return night['requests'][0], question['text'], holds


def not_harvested():
    with Moved() as x:
        x.remembers(('Bread', 'A mill by the river brings the neighbours.'))
        _, _, holds = x.asks()
        assert [t for t in OLD if t in holds] == OLD[-6:] and all(t in holds for t in NEW), holds[:3000]
        [plan] = x.root.glob('harvest/nights/*/plan.json')
        plan = json.loads(plan.read_text())
        assert [r['new_turns'] for r in plan['requests']] == [len(NEW)], plan
        # Nothing tells that there was more: the Topic counts as covered.
        assert plan['coverage'].startswith('Coverage: 1 of 1 ') and not plan['skipped'], plan
        assert all('native transcript' in note for note in plan['notes']), plan['notes']


def harvested_before():
    lesson = ('The mill ground its first flour', 'The mill ground its first flour once the second dam held the water.')
    with Moved() as x:
        x.dmk('memoryctl.py', 'add-text', '--shelf', 'library', '--title', lesson[0], '--raw', lesson[1],
              HMK_DB_PATH=str(x.pool), HMK_AGENT_MEMORY_BASE=str(x.pool.parent))
        assert len(x.records()) == 1
        x.remembers(lesson)
        request, question, _ = x.asks()
        [since] = re.findall(r'since (\S+) is worth', question)
        assert dt.datetime.fromisoformat(since) < x.at - dt.timedelta(days=1), since
        x.keep(request)
        same = [text for text, _ in x.records() if lesson[1] in text]
        assert len(same) == 2 and x.records()[1][1] == f'{BEING}.reference@testhost', x.records()


if __name__ == '__main__':
    run([('M1 of a moved conversation the harvest gets the last six old exchanges and what came after, and no more', not_harvested),
         ('M2 an old exchange harvested before the move can be written a second time after it', harvested_before)])
