#!/usr/bin/env python3
"""One short run of a real harness on the production entry, by hand: what the
simulated ones cannot show. It is an installation of its own (a directory in
/tmp, a stand-in for Telegram, a flag store of its own); only the harness and
the account it signs in with are real. It costs TWO turns, and never repeats.

1  a question: the harness answers it, once.
2  work of some seconds: the entry is killed while the turn runs and started
   again. The answer of the cut turn is collected once and nothing is sent
   to the harness again.

  real_turn.py TARGET ROUTE ADAPTER_ARG...     as `adapter.args` of an entry
  real_turn.py TARGET ROUTE --fixture          the simulated harness, for free

ROUTE: claude-agent-sdk, codex, agy-sdk, acp-antigravity or acp-muse. For Muse:
  real_turn.py target/debug acp-muse --native RELEASE_OF_MUSE --env HOME=HOME --env PATH=/usr/bin:/bin
REAL_TURN_RECORD=FILE keeps what was asked, what was sent and what the entry
says of each message, also when it fails; read it before anybody else does.
"""
import json
import os
import pathlib
import sys
import time

if len(sys.argv) < 4:
    sys.exit(__doc__)
sys.dont_write_bytecode = True
target, route, given = pathlib.Path(sys.argv[1]).resolve(), sys.argv[2], sys.argv[3:]
fixture = given == ['--fixture']
os.environ.setdefault('CORE_JOURNEY_WAIT_SCALE', '1' if fixture else '6')
sys.argv[1:] = [str(target / 'daimon-test-entry'), str(target / 'daimon-reference-adapter')]
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
from topic_rows import asked_and_cut, topic  # noqa: E402


def version(x):
    said = (x.health().get('harness') or {}).get('version')
    return f', by its version {said}' if said else ''


def record(x, steps, note, seen=True):
    """What is known now, kept at once: the run is not made again. Not
    `seen`: no entry runs that could be asked."""
    if not seen:
        return steps.append({'at': time.strftime('%H:%M:%SZ', time.gmtime()), 'step': note})
    originals = [{k: o[k] for k in ('text', 'outcome', 'answers', 'attempts')} for o in x.observe()['originals']]
    turns = [{k: t.get(k) for k in ('id', 'state', 'result', 'originals', 'continuation', 'started_at', 'finished_at')} for t in x.observe()['turns']]
    steps.append({'at': time.strftime('%H:%M:%SZ', time.gmtime()), 'step': note, 'sent': [m.get('text') for m in list(x.bot.sent)],
                  'originals': originals, 'turns': turns, 'kept': [k for c in x.observe()['conversations'] for k in c['kept_texts']]})


def twice(x, ask, note):
    asked_and_cut(x, ask, note, pause=2 if fixture else 8, gone=6 if fixture else 25)


def main(row=twice, shown='a question is answered once, and so is the turn the entry died in'):
    ask = (lambda text, how: f'{text} [fixture:{how}]') if fixture else (lambda text, how: text)
    steps = []
    with topic(route, None if fixture else lambda root: {'args': given}) as x:
        try:
            row(x, ask, lambda note, seen=True: record(x, steps, note, seen))
            print(f'its harness{version(x)}', flush=True)
            print(f'PASS {route}: {shown}', flush=True)
        except Exception:
            record(x, steps, 'it failed here')
            raise
        finally:
            state = x.root / 'entry' / 'adapter'
            tail = lambda p: p.read_text(errors='replace')[-6000:] if p.exists() else None
            if os.environ.get('REAL_TURN_RECORD'):
                pathlib.Path(os.environ['REAL_TURN_RECORD']).write_text(json.dumps(
                    {'route': route, 'steps': steps, 'entry_log': tail(x.root / 'entry.log'), 'native_stderr': tail(state / 'native-stderr.log')},
                    indent=1))


if __name__ == '__main__':
    try:
        main()
    except AssertionError as e:
        sys.exit(f'FAIL {route}: {e}')
