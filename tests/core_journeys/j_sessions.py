#!/usr/bin/env python3
"""The owner's session controls on the production entry (`owner-socket`):
`daimon-entry sessions`, `cd` and `bind`, on its status port with its
`control_secret`. Fixture: j_switch_harness.py's (two harnesses).

O1. the list says ids, states and counts and no text of the conversation; no
    control answers without the secret.
O2. the session moves to another directory: refused beside a running turn and
    for a path that is no directory; what the harness refuses leaves it where
    it was, and says so; a confirmed move holds across a restart.
O3. after a renewal the owner binds the earlier session again: refused beside
    a running turn and beside a goal, also a paused one; the next message goes to that native session, also after a
    restart (what its prompt says it missed: bind_session.rs); a request sent
    again changes nothing; the replaced session is archived by name, and
    binding it undoes the change.
O4. what is not a session of this conversation, or is of another harness, is
    not bound, and nothing changes.

usage: j_sessions.py <daimon-entry> <daimon-reference-adapter>
"""
import json
import subprocess
import urllib.error
import urllib.request

from harness import run
from j_files import BIN, wait
from j_switch_harness import answered, received, rig, topic


def ask(x, name, *args):
    p = subprocess.run([str(BIN / 'daimon-entry'), name, str(x.root / 'entry.json'), *map(str, args)],
                       capture_output=True, text=True, timeout=60)
    return p.returncode, json.loads(p.stdout) if p.returncode == 0 else p.stderr


def sessions(x):
    code, out = ask(x, 'sessions')
    assert code == 0, out
    return {s['session']: s for s in out['sessions']}


def talk(x, word):
    """One message and its answer. The native session that got it."""
    original = answered(x, x.say(f'{word} [fixture:reply=Answer {word}]'), f'Answer {word}')
    [record] = wait('it was received', lambda: received(x.root / 'entry' / 'adapter', original))
    wait('at rest', lambda: all(t['result'] for t in x.observe()['turns']))
    return record


def busy(x):
    x.say('Long work [fixture:slow=4000,reply=Long done]')
    wait('running', lambda: any(t['state'] == 'running' for t in x.observe()['turns']))


def rested(x):
    wait('the long answer', lambda: x.texts('Long done'))
    wait('at rest', lambda: all(t['result'] for t in x.observe()['turns']))


def listed():
    with rig() as x:
        native = talk(x, 'violet')['id']
        code, out = ask(x, 'sessions')
        assert code == 0, out
        now = topic(x)
        assert out == {
            'conversation': now['id'], 'workspace': now['workspace'], 'relocating_to': None, 'stopped': False, 'queued': 0,
            'sessions': [{'session': now['session'], 'harness': 'reference', 'native_session': native, 'revision': 1,
                          'state': 'open', 'current': True, 'turns': 1, 'bindable': False}]}, out
        for path in ('sessions', 'bind', 'cd'):
            request = urllib.request.Request(f'{x.status}/v1/{path}', b'{}', {'Authorization': 'Bearer no'})
            try:
                urllib.request.urlopen(request, timeout=10)
                raise AssertionError(f'{path} answered without the secret')
            except urllib.error.HTTPError as e:
                assert e.code == 401, e


def moved():
    with rig() as x:
        old = talk(x, 'one')['workspace']
        new, bad = x.root / 'project', x.root / 'project#fail'
        new.mkdir()
        bad.mkdir()
        busy(x)
        code, err = ask(x, 'cd', new)
        assert code == 1 and '409' in err and 'running turn' in err, (code, err)
        rested(x)
        code, err = ask(x, 'cd', x.root / 'nowhere')
        assert code == 2, (code, err)
        code, err = ask(x, 'cd', bad)
        assert code == 1 and 'did not take it' in err and old in err, (code, err)
        assert topic(x)['workspace'] == old
        code, out = ask(x, 'cd', new, '--session', topic(x)['session'])
        assert code == 0 and out['workspace'] == str(new), out
        assert talk(x, 'two')['workspace'] == str(new)
        x.restart()
        assert talk(x, 'three')['workspace'] == str(new) == topic(x)['workspace']


def bound():
    with rig() as x:
        first_native = talk(x, 'one')['id']
        first = topic(x)['session']
        code, out = ask(x, 'renew', '--reason', 'by mistake')
        assert code == 0, out
        second_native, second = talk(x, 'two')['id'], topic(x)['session']
        assert second_native != first_native and sessions(x)[first]['bindable']
        why = ('--reason', 'the renewal was a mistake')
        x.say('/goal Keep it tidy', control={'command': '/goal', 'args': 'Keep it tidy'})
        wait('the goal', lambda: (x.observe()['goals'] or [{}])[0].get('status') == 'active')
        x.say('/goal pause', control={'command': '/goal', 'args': 'pause'})
        wait('the pause', lambda: x.observe()['goals'][0]['status'] == 'paused')
        wait('at rest', lambda: all(t['result'] for t in x.observe()['turns']))
        code, err = ask(x, 'bind', '--to', first, *why)
        assert code == 1 and 'has a goal' in err, (code, err)
        x.say('/goal clear', control={'command': '/goal', 'args': 'clear'})
        wait('no goal', lambda: x.observe()['goals'][0]['status'] == 'complete')
        busy(x)
        code, err = ask(x, 'bind', '--to', first, *why)
        assert code == 1 and '409' in err and 'running turn' in err, (code, err)
        assert topic(x)['session'] == second
        rested(x)
        code, out = ask(x, 'bind', '--to', first, *why, '--session', second)
        assert code == 0, out
        third = topic(x)['session']
        code, err = ask(x, 'bind', '--to', first, *why, '--session', second)
        assert code == 1 and 'nothing was changed' in err and topic(x)['session'] == third, (code, err)
        wait('the human is told', lambda: x.texts(f'goes on in its earlier session {first}'))
        x.restart()
        got = talk(x, 'three')
        assert got['id'] == first_native, 'not the native session that was bound'
        assert talk(x, 'four')['id'] == first_native
        now = sessions(x)
        assert {n: (s['state'], s['native_session']) for n, s in now.items()} == {
            first: ('archived', first_native), second: ('archived', second_native), third: ('open', first_native)}, now
        code, out = ask(x, 'bind', '--to', second, '--reason', 'undo it')
        assert code == 0, out
        assert talk(x, 'five')['id'] == second_native


def refused():
    with rig() as x:
        talk(x, 'one')
        first = topic(x)['session']
        for args in (('--to', f'{first}9', '--reason', 'x'), ('--to', first, '--reason', 'x')):
            code, err = ask(x, 'bind', *args)
            assert code == 1 and 'nothing was bound' in err, (code, err)
        assert ask(x, 'bind', '--to', first)[0] == 2
        code, out = ask(x, 'switch-harness', '--harness', 'beta', '--reason', 'try')
        assert code == 0, out
        code, err = ask(x, 'bind', '--to', first, '--reason', 'x')
        assert code == 1 and 'switch the harness first' in err, (code, err)
        assert topic(x)['harness'] == 'beta' and len(sessions(x)) == 2


if __name__ == '__main__':
    raise SystemExit(run([
        ('O1 the owner lists the sessions: ids, states and counts, by the secret only', listed),
        ('O2 a session moves to another directory, at rest, and stays there', moved),
        ('O3 an earlier session is bound again, and the change undone', bound),
        ('O4 what cannot be bound changes nothing', refused),
    ]))
