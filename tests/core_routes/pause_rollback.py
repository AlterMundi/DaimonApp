#!/usr/bin/env python3
"""An earlier release takes over a conversation that goes on with what a pause
of everything cut, and this one takes it back. The state is made here, from
nothing.

usage: pause_rollback.py <daimon-test-entry> <daimon-reference-adapter> OLD_BIN...

Each OLD_BIN holds an earlier release's daimon-entry and adapters. For each one,
with Claude and with Codex over their fixtures: a turn that gives again what the
pause cut, which this release marks in the store, is killed at work. The earlier
entry reads it, ends that turn, and answers what was written meanwhile; this
one goes on after it, and nothing is answered twice.
"""
import contextlib
import json
import pathlib
import sqlite3
import sys
import time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / 'core_journeys'))
import routes  # noqa: E402
from harness import run  # noqa: E402
from j_files import BIN, wait  # noqa: E402
import topic_rows  # noqa: E402

OLD = [pathlib.Path(p).resolve() for p in sys.argv[3:]]


def turn_over(x, program_dir, route):
    """The entry dies, and that of these programs starts on the same store."""
    x.entry.kill()
    x.entry.wait(10)
    path = x.root / 'entry.json'
    config = json.loads(path.read_text())
    config['adapter'] = routes.entry_adapter(program_dir, route)
    path.write_text(json.dumps(config))


def there_and_back(old, route):
    with topic_rows.topic(route) as x:
        x.say('Build [fixture:slow=6000,reply=BUILT]')
        wait('the turn at work', lambda: any(t['state'] == 'running' for t in x.observe()['turns']))
        time.sleep(1)
        now = int(time.time() * 1000)
        with contextlib.closing(sqlite3.connect(x.root / 'flag.sqlite', timeout=10)) as db, db:
            db.execute("INSERT INTO pauses(id, person, at, number, until, since) VALUES('trial', '100', ?, 0, ?, ?)",
                       (now // 1000 * 1000, now + 4000, now))
        wait('it goes on after the end', lambda: topic_rows.given(x, 'paused everything') == 1, 40)
        x.say('Weather [fixture:reply=SUNNY]', date=int(time.time()))
        time.sleep(1)
        with contextlib.closing(sqlite3.connect(x.root / 'entry' / 'core.sqlite', timeout=20)) as db:
            turns = [json.loads(body) for [body] in db.execute("SELECT body FROM docs WHERE body LIKE '%\"closed\":true%'")]
        [turn] = turns
        assert len(turn['originals']) == 1 and topic_rows.given(x, 'Weather') == 0, turn
        turn_over(x, old, route)
        x.start(old / 'daimon-entry')
        for word in 'BUILT', 'SUNNY':
            wait(f'{word} from the earlier entry', lambda w=word: topic_rows.words(x, w), 60)
        turn_over(x, BIN.resolve(), route)
        x.start()
        x.say('Third [fixture:reply=THREE]', date=int(time.time()))
        wait('the answer after the way back', lambda: topic_rows.words(x, 'THREE'), 60)
        for word in 'BUILT', 'SUNNY', 'THREE':
            assert len(topic_rows.words(x, word)) == 1, word


if __name__ == '__main__':
    run([(f'P{n} {old.parent.name} reads a turn that goes on with what a pause cut, {route}',
          lambda old=old, route=route: there_and_back(old, route))
         for n, (old, route) in enumerate(((o, r) for o in OLD for r in ('claude-agent-sdk', 'codex')), 1)])
