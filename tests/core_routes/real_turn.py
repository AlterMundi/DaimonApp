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
from topic_rows import settled, topic, wait  # noqa: E402


def words(x, word):
    """Messages that are that answer, alone."""
    return [t for t in x.texts(word) if t.strip().strip('.*`') == word]


def version(x):
    said = (x.health().get('harness') or {}).get('version')
    return f', by its version {said}' if said else ''


def record(x, steps, note):
    """What is known now, kept at once: the run is not made again."""
    originals = [{k: o[k] for k in ('text', 'outcome', 'answers', 'attempts')} for o in x.observe()['originals']]
    turns = [{k: t.get(k) for k in ('id', 'state', 'result')} for t in x.observe()['turns']]
    steps.append({'at': time.strftime('%H:%M:%SZ', time.gmtime()), 'step': note, 'sent': [m.get('text') for m in list(x.bot.sent)],
                  'originals': originals, 'turns': turns})


def run(x, ask, steps):
    x.say(ask('Answer with this one word and nothing else: BRIDGE', 'reply=BRIDGE'))
    wait('the first answer', lambda: settled(x, 'BRIDGE') and words(x, 'BRIDGE'))
    record(x, steps, 'the question is answered')
    assert len(words(x, 'BRIDGE')) == 1, f'{len(words(x, "BRIDGE"))} answers'
    print(f'PASS {route}: a question is answered once{version(x)}', flush=True)
    x.say(ask('Run `sleep 20` in the shell, in the foreground, and wait for its end. Then answer with this one word and '
              'nothing else: LANTERN', 'slow=5000,reply=LANTERN'))
    wait('the turn at work', lambda: any(t['state'] == 'running' for t in x.observe()['turns']))
    time.sleep(2 if fixture else 8)
    record(x, steps, 'the turn is at work; the entry is killed now')
    x.entry.kill()
    x.entry.wait(10)
    assert not words(x, 'LANTERN'), 'it answered before it was cut: this shows nothing'
    time.sleep(6 if fixture else 25)
    assert not words(x, 'LANTERN'), 'answered with no entry'
    steps.append({'at': time.strftime('%H:%M:%SZ', time.gmtime()), 'step': 'nothing was sent with no entry; it is started again now'})
    x.start()
    wait('its answer', lambda: words(x, 'LANTERN') and settled(x, 'LANTERN'))
    record(x, steps, 'the answer of the cut turn is collected')
    x.restart()
    time.sleep(3)
    record(x, steps, 'after one more restart')
    [original] = [o for o in x.observe()['originals'] if 'LANTERN' in o['text']]
    assert len(words(x, 'LANTERN')) == 1 and not x.texts('cannot confirm'), 'not once'
    assert len(original['attempts']) == 1, f'given to the harness {len(original["attempts"])} times'
    print(f'PASS {route}: the answer of a turn the entry died in is collected once, and nothing is given again', flush=True)


def main():
    ask = (lambda text, how: f'{text} [fixture:{how}]') if fixture else (lambda text, how: text)
    steps = []
    with topic(route, None if fixture else lambda root: {'args': given}) as x:
        try:
            run(x, ask, steps)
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
