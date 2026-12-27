#!/usr/bin/env python3
"""owed.py CORE_SQLITE            how much the entry of a Topic has not finished: turns with no end, messages the harness did not take, answers not
                               published, a topic that is being made. Counts only
owed.py CORE_SQLITE in-hand    of that, only what a stop would cut now: a turn, a message or an answer that was given and has no receipt. What waits in
                               the queue is not cut: whoever serves next has it
owed.py CORE_SQLITE sending    of that, only what is on its way to the surface: with no adapter there is no turn to cut
owed.py CORE_SQLITE session ID the harness and the native session (or None) of a conversation
An error (exit 1) is not zero; a Topic with no store yet owes nothing."""
import contextlib
import json
import pathlib
import sqlite3
import sys

NOT_TAKEN = "json_extract(body, '$.phase.phase') IN ('queued', 'submitting', 'retained_unsent')"
CREATING = "SELECT count(*) FROM docs WHERE kind = 'topic' AND json_extract(body, '$.state.state') = 'creating'"
SQL = {'not_taken': f"SELECT count(*) FROM docs WHERE kind = 'original' AND {NOT_TAKEN}",
       'turns': "SELECT count(*) FROM docs WHERE kind = 'turn' AND COALESCE(json_extract(body, '$.state.state'), '') NOT IN ('finished', 'withdrawn')",
       'unpublished': "SELECT count(*) FROM docs WHERE kind = 'delivery' AND coalesce(json_extract(body, '$.state.state'), '') NOT IN ('published', 'uncertain', 'resolved')",
       'creating': CREATING}
SENDING = {'sending': "SELECT count(*) FROM docs WHERE kind = 'delivery' AND json_extract(body, '$.state.state') = 'sending'", 'creating': CREATING}
IN_HAND = {'given': "SELECT count(*) FROM docs WHERE kind = 'original' AND json_extract(body, '$.phase.phase') = 'submitting'", 'turns': SQL['turns'], **SENDING}
SESSION = ("SELECT json_extract(c.body, '$.harness'), json_extract(s.body, '$.native_session') FROM docs c LEFT JOIN docs s ON s.kind = 'session'"
           " AND s.id = json_extract(c.body, '$.session') WHERE c.kind = 'conversation' AND c.id = ?")


def read(path):
    return contextlib.closing(sqlite3.connect(f'{pathlib.Path(path).resolve().as_uri()}?mode=ro', uri=True, timeout=5))


def owed(path, what=SQL):
    if not pathlib.Path(path).exists():
        return dict.fromkeys(what, 0)
    with read(path) as db:
        return {name: db.execute(sql).fetchone()[0] for name, sql in what.items()}


if __name__ == '__main__':
    try:
        match sys.argv[1:]:
            case [path, 'session', conversation]:
                with read(path) as db:
                    print(*db.execute(SESSION, (conversation,)).fetchone())
            case [path, *what]:
                print(sum(owed(path, {'in-hand': IN_HAND, 'sending': SENDING}[what[0]] if what else SQL).values()))
    except sqlite3.Error as e:
        sys.exit(f'{e}')
