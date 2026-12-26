#!/usr/bin/env python3
"""What each production adapter answers when it is asked whether its harness is
at rest (contract 1.27, `rest`), over the native fixture harness: the question
of a crossing to another release (docs/core-rewrite-entry.md, *One pointer*).

R1. once open, and after a turn, nothing runs, and it says so.
R2. while a turn runs, it says that one does.
R3. work in the background (a shell, a task, a subagent) is told until it ends.
    The ACP harnesses with no such thing to tell have only R1, R2 and R4.
R4. a process that a command left under the harness, of which the harness says
    nothing, is named until it ends. One with a session of its own that left
    the harness's tree is not seen, and goes on: it outlives the adapter.
R5. Antigravity over its SDK keeps R3's answer in its health file, where the
    gate of a close reads it, and takes it back when the work ends or is stopped.
R6. Its session goes on after its process was killed while it waited, when
    localharness says for ever that it waits: a command that the model cancels
    there holds nothing for long, and a Stop ends a turn and not the worker.

usage: rest_checks.py TARGET_DIR [ROUTE ...]
"""
import json
import os
import pathlib
import shutil
import signal
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor

import routes

TARGET = sys.argv[1]
only, sys.argv[1:] = sys.argv[2:], sys.argv[1:2]
import kit_checks  # noqa: E402

kit_checks.TARGET = TARGET
HARNESS = {'acp-goose': 'goose', 'acp-antigravity': 'antigravity', 'acp-muse': 'muse', 'codex': 'codex', 'agy-sdk': 'antigravity'}
# How the fixture of each has work that goes on after its turn.
BEHIND = {
    'claude-sdk': ['background=5000', 'background=5000,task_type=local_agent'],
    'claude-agent-sdk': ['background=5000', 'background=5000,task_type=local_agent'],
    'agy-sdk': ['background=5000', 'background=5000,task_type=local_agent'],
    'codex': ['background=5000'], 'acp-muse': ['background=5000']}


def asked(w, seconds=10, seen=None):
    w.send({'op': 'rest'})
    said = w.wait('rests', seconds, seen)
    assert said, 'it does not answer'
    return said.get('runs')


def ended(w, seconds=20):
    """Asked again, as the core does, until nothing runs."""
    end, last = time.time() + seconds, None
    while time.time() < end:
        if (last := asked(w)) is None:
            return
        time.sleep(0.5)
    raise AssertionError(f'it never rests: {last}')


def kept(root, wanted):
    """The health file says that work goes on, or that none does."""
    end = time.time() + 5
    while time.time() < end:
        works = json.loads((root / 'state' / 'agy-sdk-health.json').read_text()).get('works')
        if bool(works) == wanted:
            return
        time.sleep(0.1)
    raise AssertionError(f'its health file says {works!r}')


def haunted(w, root, turn, seen):
    turn('k1', 'Behind [fixture:background=600000]')
    assert w.wait('outcome', 30, seen), seen[-6:]
    os.kill(int((root / 'state' / 'localharness.pid').read_text()), signal.SIGKILL)
    time.sleep(1)
    turn('k2', 'And now [fixture:background=600000,cancelled=1,leaves=8]')
    end = time.time() + 30
    while not any(e.get('event') == 'outcome' and e['turn'] == 'k2' for e in seen):
        assert time.time() < end and w.p.poll() is None, seen[-6:]
        w.wait('outcome', 1, seen)
    said = asked(w, seen=seen)
    assert said and 'make work' in said and 'sleep' in said, f'it does not name what holds it: {said}'
    ended(w, 30)
    turn('k3', 'Slowly [fixture:slow=20000]')
    time.sleep(1)
    at = time.time()
    w.send({'op': 'interrupt', 'turn': 'k3'})
    said = w.wait('outcome', 10, seen)
    assert said and said['turn'] == 'k3' and time.time() - at < 3, (said, time.time() - at)
    time.sleep(4)
    assert w.p.poll() is None, 'the Stop ended the worker'
    turn('k4', 'Again')
    said = w.wait('outcome', 30, seen)
    assert said and said['turn'] == 'k4', seen[-6:]
    ended(w)


def check(route):
    root = pathlib.Path(tempfile.mkdtemp(prefix='rest-'))
    out = {}
    try:
        (root / 'ws').mkdir()
        w = kit_checks.Worker(route, str(root / 'state'), HARNESS.get(route, 'claude'), stderr=open(root / 'err', 'w'))  # noqa: SIM115
        w.send(kit_checks.open_req(str(root / 'ws')))
        assert w.wait('opened', 40), (root / 'err').read_text()[-800:]
        ended(w)
        seen = []

        def turn(tid, text):
            for frame in kit_checks.turn(tid, text):
                w.send(frame)
        turn('t1', 'Hello')
        assert w.wait('outcome', 30, seen), seen[-6:]
        ended(w)
        turn('t2', 'Slowly [fixture:slow=4000]')
        time.sleep(1)
        out['a turn'] = asked(w, seen=seen)
        assert out['a turn'] and 'turn' in out['a turn'], out
        assert any(e.get('event') == 'outcome' and e['turn'] == 't2' for e in seen) or w.wait('outcome', 30, seen), seen[-6:]
        for n, behind in enumerate(BEHIND.get(route, [])):
            turn(f'b{n}', f'Behind [fixture:{behind}]')
            assert w.wait('outcome', 30, seen), seen[-6:]
            out[behind] = asked(w)
            assert out[behind], f'{behind} is not told'
            if route == 'agy-sdk':
                kept(root, True)
            ended(w, 40)
            if route == 'agy-sdk':
                kept(root, False)
        if route == 'agy-sdk':
            turn('b9', 'Behind [fixture:background=600000,task_type=local_agent]')
            assert w.wait('outcome', 30, seen), seen[-6:]
            kept(root, True)
            w.send({'op': 'halt', 'order': 1, 'on': True})
            kept(root, False)
            w.send({'op': 'halt', 'order': 1, 'on': False})
            haunted(w, root, turn, seen)
        turn('t3', 'Leave one [fixture:leaves=8]')
        assert w.wait('outcome', 30, seen), seen[-6:]
        out['a process'] = asked(w)
        assert out['a process'] and 'sleep' in out['a process'], out
        ended(w)
        w.close()
    finally:
        shutil.rmtree(root, ignore_errors=True)
    return out


def one(route):
    try:
        return route, check(route), None
    except Exception as e:  # noqa: BLE001 - every route is tried
        return route, None, f'{type(e).__name__}: {e}'


if __name__ == '__main__':
    bad = 0
    with ThreadPoolExecutor(4) as pool:
        for route, said, error in pool.map(one, only or list(routes.ALL_ROUTES)):
            print(('FAILED' if error else 'ok') + f'  {route}: {error or said}', flush=True)
            bad += bool(error)
    sys.exit(bool(bad))
