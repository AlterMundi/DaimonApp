#!/usr/bin/env python3
"""May this release serve this store? (#1822, review r4 of #1838)

    core_rollback_guard.py STORE.sqlite RELEASE_DIR

A message the provider refused for its content too often is held for its
human: stored `unanswered` with the mark `held`. A core that does not know
the mark (any release before #1822) takes it as an ordinary unanswered
request: after a compaction it quotes it in its continuity record, twice,
and the refused content goes back to the provider without the human's
decision. So a store with unresolved held messages is never moved to such a
release by a deploy or an automatic rollback: its entry stays where it runs,
held for a human decision (resolve the held messages, or roll forward).

A release knows held messages when its `bin/daimon-entry` carries the line
`daimon-store-features: ... held-originals` (daimon_core::STORE_FEATURES);
the binary is read, never run.

Exit 0: it may (a release that knows them, checked first; no store; no held
message). Exit 3: it may not, a human decides; why, on stdout. Exit 4: the
store exists but cannot be read (locked, corrupt, not a core store): it may
not either, and it is an error to report, not a hold (review r5 of #1838:
fail closed). Exit 2: usage.
"""
import json
import pathlib
import sqlite3
import sys

MARK = b'daimon-store-features:'
FEATURE = b'held-originals'


class Unreadable(Exception):
    """The store exists, but what it holds cannot be known."""


def held(store):
    """The unresolved held messages of a store, by conversation."""
    if not store.exists():
        return {}
    try:
        db = sqlite3.connect(f'file:{store}?mode=ro', uri=True, timeout=2)
        try:
            rows = db.execute("SELECT body FROM docs WHERE kind = 'original'").fetchall()
        finally:
            db.close()
        out = {}
        for (body,) in rows:
            o = json.loads(body)
            if o.get('held') is True and (o.get('phase') or {}).get('phase') == 'unanswered':
                out.setdefault(o.get('conversation', '?'), []).append(o.get('id', '?'))
        return out
    except (sqlite3.Error, ValueError, TypeError, AttributeError) as e:
        raise Unreadable(f'{type(e).__name__}: {e}') from e


def knows(release):
    """Whether the release's entry knows held messages (from its bytes)."""
    try:
        data = (release / 'bin' / 'daimon-entry').read_bytes()
    except OSError:
        return False
    at = data.find(MARK)
    while at >= 0:
        if FEATURE in data[at:at + 120]:
            return True
        at = data.find(MARK, at + 1)
    return False


def main(argv):
    if len(argv) != 3:
        print('usage: core_rollback_guard.py STORE.sqlite RELEASE_DIR', file=sys.stderr)
        return 2
    store, release = pathlib.Path(argv[1]), pathlib.Path(argv[2])
    if knows(release):
        return 0
    try:
        found = held(store)
    except Unreadable as e:
        print(f"{store} cannot be read ({e}); whether it holds messages for a human decision is unknown, "
              f"so it is not moved to {release.name}, which does not know held messages. An error to "
              f"look at, not a hold: the entry stays on the release it runs.")
        return 4
    if not found:
        return 0
    n = sum(len(v) for v in found.values())
    where = '; '.join(f"{c}: {', '.join(ids)}" for c, ids in sorted(found.items()))
    print(f"{n} message(s) held for a human decision ({where}); {release.name} does not know held "
          f"messages and would quote them in its continuity record after a compaction. Not moved to "
          f"{release.name}: the entry stays on the release it runs until the human resolves them "
          f"(/dismiss, /renew or resolve) or the deploy rolls forward.")
    return 3


if __name__ == '__main__':
    sys.exit(main(sys.argv))
