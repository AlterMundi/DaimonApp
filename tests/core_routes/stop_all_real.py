#!/usr/bin/env python3
"""The person's pause of everything (`/stop all`) with a real harness, by hand:
what the simulated ones cannot show. It is an installation of its own, as that
of real_turn.py: a directory in /tmp, a stand-in for Telegram and a flag store
of its own, so the pause reaches this one topic. Only the harness and the
account it signs in with are real. It costs FOUR turns, and never repeats.

1  a question is answered.
2  work of some seconds: everything is paused while the turn runs. It is cut,
   and the entry says how it knows.
3  the person writes: it is answered, and until the end nothing else begins.
   This is what is not known of a real one: its `halt` was lifted for that
   answer and is not asked again.
4  the pause ends by itself: the work that was cut is given again, once.

  stop_all_real.py TARGET ROUTE ADAPTER_ARG...     as `adapter.args` of an entry
  stop_all_real.py TARGET ROUTE --fixture          the simulated harness, for free

The routes, REAL_TURN_RECORD and what it keeps are those of real_turn.py.
"""
import sys

if len(sys.argv) < 4:
    sys.exit(__doc__)
import real_turn  # noqa: E402
from topic_rows import paused_meanwhile  # noqa: E402


def row(x, ask, note):
    window = {'window': 12, 'pause': 2} if real_turn.fixture else {'window': 120, 'pause': 8}
    paused_meanwhile(x, ask, note, **window)


if __name__ == '__main__':
    try:
        real_turn.main(row, 'the pause of everything cuts a turn, answers the person and gives it back once')
    except AssertionError as e:
        sys.exit(f'FAIL {real_turn.route}: {e}')
