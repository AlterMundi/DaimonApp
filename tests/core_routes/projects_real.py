#!/usr/bin/env python3
"""Two projects at once in one conversation, with a real harness, by hand: what
the simulated ones cannot show (#1784). It is an installation of its own, as
that of project_conversations.py: a directory in /tmp, two repositories made
here, a stand-in for Telegram and a flag store of its own, so the pause reaches
this one topic. Only the harness and the account it signs in with are real. It
costs about FOURTEEN turns, and never repeats.

1  the person has a commission passed on to each of two projects. Both work at
   once, each in a session of its own with its own guide.
2  in the middle of both turns the guide of the first changes, and the entry is
   killed and started again. Each answer comes back once, with the rule of its
   own project and not the other's; the first says that its guide changed. A turn
   that outlives its entry has no tools of the core until its end, so a commission
   of these is closed by the conversation that gave it, not reported.
3  a second commission to each, in the same sessions, which have the new guide.
   Everything is paused in the middle of both: both are cut, the person is
   answered, and at the end each is given its own again and reports it, once.

  projects_real.py TARGET ROUTE ADAPTER_ARG...     as `adapter.args` of an entry
  projects_real.py TARGET ROUTE --fixture          the simulated harness, for free

ROUTE: claude-agent-sdk or codex. PROJECTS_REAL_WINDOW: how many seconds the
pause lasts (120). REAL_TURN_RECORD=FILE keeps what every conversation was asked
and answered, also when it fails; read it before anybody else does.
"""
import contextlib
import json
import os
import pathlib
import sqlite3
import sys
import time

if len(sys.argv) < 4:
    sys.exit(__doc__)
sys.dont_write_bytecode = True
target, route, args = pathlib.Path(sys.argv[1]).resolve(), sys.argv[2], sys.argv[3:]
fixture = args == ['--fixture']
os.environ.setdefault('CORE_JOURNEY_WAIT_SCALE', '1' if fixture else '6')
sys.argv[1:] = [str(target / 'daimon-test-entry'), str(target / 'daimon-reference-adapter')]
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
from project_conversations import entries, given, live, main, rest, views, wait  # noqa: E402
from project_checks import CRITERION, OTHER  # noqa: E402
from routes import entry_adapter  # noqa: E402

RULES = {'alpha-net': CRITERION, 'beta-net': OTHER}
CHANGED = 'Judge the second way.'
WINDOW = int(os.environ.get('PROJECTS_REAL_WINDOW') or (25 if fixture else 120))
WORKS = 12 if fixture else 45  # seconds of each commission
steps = []


def record(x, step):
    """Kept at once: the run is not made again."""
    seen = x.observe()
    steps.append({'deliveries': seen['deliveries'],
        'at': time.strftime('%H:%M:%SZ', time.gmtime()), 'step': step, 'given': given(x), 'notices': given(x, 'notice'),
        'projects': views(x), 'main': {k: main(x).get(k) for k in ('native_session', 'stopped')},
        'originals': [{k: o.get(k) for k in ('conversation', 'text', 'outcome', 'attempts')} for o in seen['originals']],
        'turns': [{k: t.get(k) for k in ('id', 'conversation', 'state', 'result', 'project', 'started_at', 'finished_at')} for t in seen['turns']]})
    print(f'-- {step}', flush=True)


def free(x):
    """The conversation's own rest: its projects go on."""
    wait('the conversation is free', lambda: x.key not in live(x) and not any(
        o['phase']['phase'] in ('queued', 'submitting') and o['conversation'] == x.key for o in x.observe()['originals']), 60)


def pass_on(x, project, word):
    """The person has it passed on: a commission to the project's own conversation."""
    free(x)
    x.say(f'Pass it on [fixture:consult=own,about={project},reply=PASSED,consulted_do='
          f'slow={WORKS * 1000}+report=done:closed+reply={word} {RULES[project]}]' if fixture else
          f'Call the tool `consult` of the daimon server once, with `project` {project}, without `to`, and with this `question`, word for word: '
          f'"Run `sleep {WORKS}` in the shell, in the foreground, and wait for its end. Then report this commission done with the tool `report`, and '
          f'answer with the word {word} and, after it, the one sentence of your project\'s guide that begins with Judge, as it is written there. '
          'Change no file." Then end your turn with this one word and nothing else: PASSED')
    # In a turn of its own: the next one is not said into it.
    wait(f'{word} passed on', lambda: any(o['conversation'] == x.key and word in o['text'] and o['attempts'] for o in x.observe()['originals']), 60)
    free(x)


def both_work(x):
    both = {f'{x.key}#{p}' for p in RULES}
    wait('both projects at work', lambda: both <= live(x), 60)
    time.sleep(1 if fixture else 8)
    assert both <= live(x), 'one ended before the other began: this shows nothing'


def asked(x, project, word):
    """What the project's conversation was asked, once."""
    [o] = [o for o in x.observe()['originals'] if o['conversation'] == f'{x.key}#{project}' and word in o['text']]
    return o


def came_back(x, project, word, attempts):
    """Its answer came back to the conversation, once, and it was reported."""
    def there():
        # Without what the person wrote since, which comes after it.
        its = [o['text'].split('Since the question')[0] for o in x.observe()['originals'] if o['conversation'] == x.key and o['author']['kind'] != 'human']
        return [t for t in its if word in t]
    [text] = wait(f'{word} back', there, 90)
    o = asked(x, project, word)
    assert len(o['attempts']) == attempts, f'{word}: given to the harness {len(o["attempts"])} times'
    assert o['outcome'] == 'settled', o
    return text


def sessions(x):
    return {p: v['native_session'] for p, v in views(x).items()}


def stands(x):
    with contextlib.closing(sqlite3.connect(x.flag_path, timeout=10)) as db:
        return (db.execute('SELECT state FROM pause_receipts WHERE conversation = ?', (x.key,)).fetchone() or [None])[0]


def pause(x):
    """The row as the Gateway writes it, of the second that Telegram gives; its end."""
    now = int(time.time() * 1000)
    until = now + WINDOW * 1000
    with contextlib.closing(sqlite3.connect(x.flag_path, timeout=10)) as db, db:
        db.execute("INSERT INTO pauses(id, person, at, number, until, since) VALUES('trial', '100', ?, 0, ?, ?)", (now // 1000 * 1000, until, now))
    return until / 1000


def trial(project, x):
    pass_on(x, 'alpha-net', 'ALPHAONE')
    pass_on(x, 'beta-net', 'BETAONE')
    both_work(x)
    record(x, '1 both projects work at once')
    project.write({'docs/criteria/one.md': CHANGED + '\n'})
    x.entry.kill()
    x.entry.wait(10)
    x.start()
    record(x, "2 the first one's guide changed, and the entry was killed and started again")
    one, two = came_back(x, 'alpha-net', 'ALPHAONE', 1), came_back(x, 'beta-net', 'BETAONE', 1)
    assert CRITERION in one and OTHER not in one and 'NOT CURRENT' in one, one
    assert OTHER in two and CRITERION not in two and 'current at its return' in two, two
    before = sessions(x)
    assert len({*before.values(), main(x)['native_session']}) == 3, before
    rest(x)
    record(x, '2 each answer came back, once')

    RULES['alpha-net'] = CHANGED
    pass_on(x, 'alpha-net', 'ALPHATWO')
    pass_on(x, 'beta-net', 'BETATWO')
    both_work(x)
    until = pause(x)
    wait('it stopped', lambda: stands(x) in ('stopped', 'mute'), WINDOW)
    assert not live(x) and time.time() < until, 'the pause ended before it stopped: this shows nothing'
    record(x, f'3 everything is paused: its entry says {stands(x)}')
    x.say('Answer with this one word and nothing else: MEADOW' + (' [fixture:reply=MEADOW]' if fixture else ''), date=int(time.time()))
    wait('the person is answered', lambda: any('MEADOW' in t for t in given(x)), WINDOW)
    assert time.time() < until, 'the answer came after the end: this shows nothing'
    record(x, '3 the person was answered')
    while time.time() < until - 0.5:
        assert not live(x) - {x.key}, 'a project began in the pause'
        time.sleep(0.3)
    one, two = came_back(x, 'alpha-net', 'ALPHATWO', 2), came_back(x, 'beta-net', 'BETATWO', 2)
    assert '[report: done]' in one and '[report: done]' in two, (one, two)
    assert CHANGED in one and OTHER not in one, one
    assert OTHER in two and CHANGED not in two, two
    assert sessions(x) == before, (sessions(x), before)
    rest(x)
    time.sleep(3)
    record(x, '3 what was cut is done, once')
    for project_id, word in (('alpha-net', 'ALPHATWO'), ('beta-net', 'BETATWO')):
        came_back(x, project_id, word, 2)
    open_now = {p: v['open'] for p, v in views(x).items() if v['open']}
    assert not open_now, open_now
    paused = [t for t in given(x, 'notice') if t.startswith('Paused with the rest')]
    assert len(paused) == 1, paused


def run():
    own = {} if fixture else {'adapter': {**entry_adapter(target, route), 'args': args}}
    with entries(('Judge*', route, own)) as (project, x):
        try:
            trial(project, x)
            print(f'PASS {route}: two projects at once, a changed guide, a restart and a pause, each answered once', flush=True)
        except Exception:
            with contextlib.suppress(OSError):
                record(x, 'it failed here')
            raise
        finally:
            def tail(p):
                return p.read_text(errors='replace')[-6000:] if p.exists() else None
            if os.environ.get('REAL_TURN_RECORD'):
                pathlib.Path(os.environ['REAL_TURN_RECORD']).write_text(json.dumps(
                    {'route': route, 'steps': steps, 'entry_log': tail(x.root / 'entry.log'),
                     'native_stderr': tail(x.root / 'entry' / 'adapter' / 'native-stderr.log')}, indent=1))


if __name__ == '__main__':
    try:
        run()
    except AssertionError as e:
        sys.exit(f'FAIL {route}: {e}')
