#!/usr/bin/env python3
"""owed.py CORE_SQLITE: how much the stopped entry of a Topic has not finished: turns with no end, messages the harness did not take and answers
not published. Counts only. An error (exit 1) is not zero; a Topic with no store yet owes nothing."""
import contextlib
import json
import pathlib
import sqlite3
import sys

NOT_TAKEN = "json_extract(body, '$.phase.phase') IN ('queued', 'submitting', 'retained_unsent')"
SQL = {'not_taken': f"SELECT count(*) FROM docs WHERE kind = 'original' AND {NOT_TAKEN}",
       'turns': "SELECT count(*) FROM docs WHERE kind = 'turn' AND COALESCE(json_extract(body, '$.state.state'), '') NOT IN ('finished', 'withdrawn')",
       'unpublished': "SELECT count(*) FROM docs WHERE kind = 'delivery' AND coalesce(json_extract(body, '$.state.state'), '') NOT IN ('published', 'uncertain', 'resolved')"}


def owed(path):
    path = pathlib.Path(path)
    if not path.exists():
        return dict.fromkeys(SQL, 0)
    with contextlib.closing(sqlite3.connect(f'{path.resolve().as_uri()}?mode=ro', uri=True, timeout=5)) as db:
        return {name: db.execute(sql).fetchone()[0] for name, sql in SQL.items()}


if __name__ == '__main__':
    try:
        print(sum(owed(sys.argv[1]).values()))
    except sqlite3.Error as e:
        sys.exit(f'{e}')
