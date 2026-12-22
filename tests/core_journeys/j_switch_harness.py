#!/usr/bin/env python3
"""The operator switches a running conversation of the production entry to
another harness, and back, with no restart: `daimon-entry switch-harness`
(`POST /v1/switch-harness`, `control_secret`). The entry has one adapter per
harness (`adapter` for `conversation.harness`, more in `adapters`); a session
runs the adapter of its own harness.

Fixture: daimon-entry behind the relay and a fake Bot API (j_files.Rig), the
reference adapter serving `reference` (state in entry/adapter) and, as the
`beta` adapter, the same program with its own state directory (beta/), so
what each harness received is told apart.

S1. refused while a turn runs; once the stop settled, the switch to beta
    opens a new session at a new revision seeded with the operator's
    handoff (a file larger than a request body), ends the old worker,
    archives the old session (it receives nothing more), moves the goal,
    tells the human, and is attributed to the operator with its reason; a
    request naming a session that is no longer current is refused and
    changes nothing; a restart resumes the beta session; switching back
    opens a third session on reference, seeded with the continuity seed of
    the beta native session, never the archived first one.
S3. an active goal is switched with its next continuation (no Stop, no
    pause first): it moves, active, to the beta session, and the goal goes
    on there without a human message, never on the archived session.
S2. a start whose configuration has no adapter for the harness the
    conversation is on is refused, naming it, and switches nothing;
    `rollback-check` names it too; with the adapter back, it starts.

usage: j_switch_harness.py <daimon-entry> <daimon-reference-adapter>
(daimon-engine-flag is taken from beside daimon-entry)
"""
import glob
import json
import pathlib
import secrets
import subprocess

from harness import run
from j_files import ADAPTER, BIN, Rig, wait

REASON = "reference's quota is exhausted"


def control_secret(root):
    path = root / 'control.secret'
    path.write_text(secrets.token_hex(32) + '\n')
    path.chmod(0o600)
    return str(path)


def beta_adapter(root):
    return {'beta': {'program': str(pathlib.Path(ADAPTER).resolve()), 'profile': 'journey',
                     'args': ['--state-dir', str(root / 'beta')]}}


def rig():
    return Rig(control_secret=control_secret, adapters=beta_adapter)


def topic(x):
    return x.observe()['conversations'][0]


def records(directory):
    out = []
    for path in glob.glob(str(directory / 'native-*.json')):
        try:
            out.append(json.loads(pathlib.Path(path).read_text()))
        except (OSError, ValueError):
            pass
    return out


def received(directory, original):
    return [r for r in records(directory) if any(h['original'] == original for h in r['history'])]


def answered(x, update, needle):
    wait(needle, lambda: x.texts(needle))
    ids = [o['id'] for o in x.observe()['originals'] if o['author']['kind'] == 'human']
    return ids[-1]


def switch(x, *args):
    p = subprocess.run([str(BIN / 'daimon-entry'), 'switch-harness', str(x.root / 'entry.json'), *args],
                       capture_output=True, text=True, timeout=60)
    return p.returncode, json.loads(p.stdout) if p.returncode == 0 else p.stderr


def switched_and_back():
    with rig() as x:
        ref, beta = x.root / 'entry' / 'adapter', x.root / 'beta'
        x.say('Go [fixture:goal=Keep going,hook_delay=600000]')
        wait('the goal', lambda: (x.observe()['goals'] or [{}])[0].get('status') == 'active')
        wait('the first answer', lambda: x.texts('said "Go"'))
        first = topic(x)
        assert (first['harness'], first['revision']) == ('reference', 1), first
        old_native = first['native_session']
        # Never beside a running turn.
        x.say('Long work [fixture:hold]')
        wait('running', lambda: any(t['state'] == 'running' for t in x.observe()['turns']))
        code, err = switch(x, '--harness', 'beta', '--reason', REASON)
        assert code == 1 and '409' in err and 'running turn' in err, (code, err)
        assert topic(x)['session'] == first['session']
        x.say('/stop', control={'command': '/stop', 'args': ''})
        wait('stop confirmed', lambda: topic(x)['stop_state'] == 'stopped')
        # A handoff larger than a request body, from an owner-only file.
        handoff = x.root / 'handoff.md'
        text = '# Handoff\n' + 'What this conversation knows, line by line.\n' * 3000
        handoff.write_text(text)
        handoff.chmod(0o600)
        code, out = switch(x, '--harness', 'beta', '--reason', REASON, '--session', first['session'],
                           '--seed-file', str(handoff))
        assert code == 0, out
        second = topic(x)
        assert out == {'previous': first['session'], 'session': second['session'], 'from': 'reference',
                       'to': 'beta', 'by': {'kind': 'module', 'name': 'operator'}, 'sent_again': [],
                       'queued': []}, out
        assert (second['harness'], second['revision']) == ('beta', 2), second
        assert x.observe()['goals'][0]['session'] == second['session'], 'the goal did not move'
        wait('the human is told', lambda: [t for t in x.texts('Harness switched from reference to beta')
                                           if t.endswith(REASON)])
        # Asked again for the session it saw: refused, switched once.
        code, err = switch(x, '--harness', 'reference', '--reason', 'again', '--session', first['session'])
        assert code == 1 and '409' in err and 'nothing was switched' in err, (code, err)
        assert topic(x)['session'] == second['session']
        x.say('/resume', control={'command': '/resume', 'args': ''})
        on_beta = answered(x, x.say('On beta [fixture:reply=Answered on beta]'), 'Answered on beta')
        [got] = wait('beta received it', lambda: received(beta, on_beta))
        assert got['seed'] == text, 'not seeded with the handoff'
        assert not received(ref, on_beta), 'the reference adapter received it'
        beta_native = got['id']
        # A restart resumes the beta session.
        x.restart()
        after = answered(x, x.say('After the restart [fixture:reply=Still on beta]'), 'Still on beta')
        [again] = wait('beta received it', lambda: received(beta, after))
        assert again['id'] == beta_native and topic(x)['session'] == second['session']
        # Back, with the continuity seed: a third session, on reference.
        code, out = switch(x, '--harness', 'reference', '--reason', 'the quota is back',
                           '--session', second['session'])
        assert code == 0, out
        third = topic(x)
        assert (third['harness'], third['revision']) == ('reference', 3), third
        assert out['previous'] == second['session'] and out['session'] == third['session'], out
        assert third['session'] != first['session']
        back = answered(x, x.say('Back [fixture:reply=Back on reference]'), 'Back on reference')
        [home] = wait('reference received it', lambda: received(ref, back))
        assert home['id'] != old_native, 'the archived session was reopened'
        assert home['seed'] == (f'Continuity seed: this conversation continues from native session {beta_native}'
                                ' (archived read-only).'), home['seed']
        assert not received(beta, back), 'the archived beta session received more'
        old = next(r for r in records(ref) if r['id'] == old_native)
        assert not any(h['original'] in {on_beta, after, back} for h in old['history']), 'the first session received more'
        assert x.observe()['goals'][0]['session'] == third['session']


def goal_carried_across():
    with rig() as x:
        x.say('Go [fixture:goal=Keep going,hook_delay=600000]')
        wait('the goal', lambda: (x.observe()['goals'] or [{}])[0].get('status') == 'active')
        wait('the first answer', lambda: x.texts('said "Go"'))
        first = topic(x)
        code, out = switch(x, '--harness', 'beta', '--reason', REASON, '--session', first['session'])
        assert code == 0, out
        second = topic(x)
        assert (second['harness'], second['revision']) == ('beta', 2), second
        goal = x.observe()['goals'][0]
        assert goal['status'] == 'active' and goal['session'] == second['session'], goal
        # Nobody writes: the goal goes on in the beta session.
        wait('the goal continued on beta', lambda: [
            t for t in x.observe()['turns']
            if t['continuation'] and t['session'] == second['session'] and t['state'] != 'withdrawn'])
        assert not [t for t in x.observe()['turns'] if t['continuation'] and t['session'] == first['session']], \
            'a continuation on the archived session'


def refused_without_its_adapter():
    with rig() as x:
        x.say('Hello [fixture:reply=Hi]')
        wait('the answer', lambda: x.texts('Hi'))
        code, out = switch(x, '--harness', 'beta', '--reason', REASON)
        assert code == 0, out
        session = topic(x)['session']
        x.entry.kill()
        x.entry.wait(10)
        config = x.root / 'entry.json'
        full = json.loads(config.read_text())
        rollback = subprocess.run([str(BIN / 'daimon-entry'), 'rollback-check', str(config)],
                                  capture_output=True, text=True, timeout=60)
        blockers = json.loads(rollback.stdout)['blockers']
        assert rollback.returncode == 1 and any('on harness beta' in b for b in blockers), blockers
        config.write_text(json.dumps({k: v for k, v in full.items() if k != 'adapters'}))
        p = subprocess.run([str(BIN / 'daimon-entry'), str(config)], capture_output=True, text=True, timeout=60)
        assert p.returncode == 1 and 'is on harness beta' in p.stderr and 'Nothing was switched' in p.stderr, p.stderr
        config.write_text(json.dumps(full))
        x.start()
        now = topic(x)
        assert (now['session'], now['harness'], now['revision']) == (session, 'beta', 2), now


if __name__ == '__main__':
    run([('S1 switched to another harness and back, attributed, at rest, once', switched_and_back),
         ('S2 a start with no adapter for the bound harness is refused and switches nothing',
          refused_without_its_adapter),
         ('S3 an active goal is switched with its next continuation and goes on there', goal_carried_across)])
