#!/usr/bin/env python3
"""The person's pause of everything (`/stop all`) with a real harness, by hand:
what the simulated ones cannot show. It is an installation of its own, as that
of real_turn.py: a directory in /tmp, a stand-in for Telegram and a flag store
of its own, so the pause reaches this one topic. Only the harness and the
account it signs in with are real. It costs FIVE turns, one more if the end of
the background wakes it, and never repeats.

1  a question is answered, and a command is left in the background that ends
   in the window, after the answer of 3.
2  work of some seconds: everything is paused while the turn runs. It is cut,
   and the entry says how it knows.
3  the person writes: it is answered, and until the end nothing else begins.
   This is what is not known of a real one: its `halt` was lifted for that
   answer and is not asked again.
   What the end of the background begins in the window is noted.
4  the pause ends by itself: the work that was cut is given again, once.
STOP_ALL_QUIET=1 leaves 3 out: the person writes nothing, and the background ends
while the harness is held.
REAL_TURN_RECORD says how long the background lived; read it.

  stop_all_real.py TARGET ROUTE ADAPTER_ARG...     as `adapter.args` of an entry
  stop_all_real.py TARGET ROUTE --fixture          the simulated harness, for free

The routes, REAL_TURN_RECORD and what it keeps are those of real_turn.py.
"""
import os
import sys

if len(sys.argv) < 4:
    sys.exit(__doc__)
import real_turn  # noqa: E402
from topic_rows import paused_meanwhile  # noqa: E402


def row(x, ask, note):
    window = {'window': 14, 'pause': 2, 'behind': 12} if real_turn.fixture else {'window': 120, 'pause': 8, 'behind': 75}
    paused_meanwhile(x, ask, note, writes=not os.environ.get('STOP_ALL_QUIET'), **window)


if __name__ == '__main__':
    try:
        real_turn.main(row, 'the pause of everything cuts a turn, answers the person and gives it back once')
    except AssertionError as e:
        sys.exit(f'FAIL {real_turn.route}: {e}')
