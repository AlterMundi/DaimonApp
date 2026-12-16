#!/usr/bin/env python3
"""Checks of the adapter kit's exclusivity and journal (review M3-4), on
the production adapters driven directly over the contract:

K1  A second worker opening a native session that a live worker owns waits
    for it before it takes the bridge socket: the console's hooks keep
    reaching the owner, and the second worker opens once the owner leaves.
K2  A journal that cannot be written before the prompt is sent leaves zero
    exposures: the turn is refused before work and the harness never saw it.
    The same for a granted goal continuation (review M3 r2, point 2).
K3  A native goal state Codex has not confirmed (answer delayed, or refused
    once) is never reported as synced and grants no continuation until Codex
    confirms it (review M3 r2, point 4).
K5  A steer that reaches Codex after its turn ended is declined and the turn
    still reports its outcome; so does one sent after that end, before the
    first is answered (J4 codex -> claude lost the outcome this way).

usage: kit_checks.py TARGET_DIR
"""
import json
import os
import pathlib
import queue
import shutil
import stat
import subprocess
import sys
import tempfile
import threading
import time

from routes import adapter_args, program

TARGET = sys.argv[1]


class Worker:
    def __init__(self, route, state, harness):
        self.p = subprocess.Popen([program(TARGET, route), '--harness', harness, '--profile', ROUTE_PROFILE[route],
                                   '--state-dir', state, *adapter_args(route)],
                                  stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, env={})
        self.q = queue.Queue()
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        for line in self.p.stdout:
            try:
                self.q.put(json.loads(line))
            except ValueError:
                pass

    def send(self, obj):
        self.p.stdin.write(json.dumps(obj) + '\n')
        self.p.stdin.flush()

    def wait(self, event, timeout, seen=None):
        end = time.time() + timeout
        while time.time() < end:
            try:
                ev = self.q.get(timeout=0.1)
            except queue.Empty:
                continue
            if seen is not None:
                seen.append(ev)
            if ev.get('event') == event:
                return ev
        return None

    def close(self):
        try:
            self.p.stdin.close()
            self.p.wait(10)
        except Exception:  # noqa: BLE001
            self.p.kill()


ROUTE_PROFILE = {'claude-console': 'console', 'codex': 'app-server'}


def open_req(ws, native=None):
    return {'op': 'open', 'session': 's~1', 'conversation': 'c', 'workspace': ws, 'identity': 'k@body',
            'native_session': native, 'seed': None, 'config': {'routes': [], 'placeholders': []}, 'recovering': []}


def turn(tid, text):
    return [{'op': 'prepare', 'turn': tid, 'inputs': [{'original': 'o-' + tid, 'attempt': 'a-' + tid, 'author': 'human:1',
                                                       'kind': {'kind': 'text'}, 'text': text, 'attachments': []}]},
            {'op': 'commit', 'turn': tid}]


def k1():
    root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k1-'))
    state, ws = str(root / 'state'), root / 'ws'
    ws.mkdir()
    a = Worker('claude-console', state, 'claude-console')
    b = None
    try:
        a.send(open_req(str(ws)))
        opened = a.wait('opened', 30)
        assert opened, 'the first worker did not open'
        native = opened['native_session']
        b = Worker('claude-console', state, 'claude-console')
        b.send(open_req(str(ws), native))
        assert b.wait('opened', 2) is None, 'a second worker opened a session another worker owns'
        prepare, commit = turn('t1', 'Hello while a second worker waits')
        a.send(prepare)
        assert a.wait('prepared', 10)
        a.send(commit)
        out = a.wait('outcome', 20)
        assert out and out['result']['result'] == 'completed', f'the owner lost its hooks: {out}'
        a.close()
        assert b.wait('opened', 20), 'the second worker never opened after the owner left'
    finally:
        a.close()
        if b:
            b.close()
        subprocess.run(['pkill', '-f', state], check=False)
        shutil.rmtree(root, ignore_errors=True)


def k2():
    root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k2-'))
    state, ws = root / 'state', root / 'ws'
    ws.mkdir()
    w = Worker('codex', str(state), 'codex')
    try:
        w.send(open_req(str(ws)))
        assert w.wait('opened', 30), 'did not open'
        os.chmod(state, stat.S_IRUSR | stat.S_IXUSR)  # nothing can be written there now
        prepare, commit = turn('t1', 'Must never reach the harness')
        w.send(prepare)
        out = w.wait('outcome', 10)
        assert out and out['result']['result'] == 'refused_before_work', f'expected a refusal before work: {out}'
        os.chmod(state, stat.S_IRWXU)
        seen = [h for p in state.glob('native-*.json') for h in json.loads(p.read_text())['history']]
        assert not any('Must never reach the harness' in h['text'] for h in seen), 'the harness saw it'
    finally:
        os.chmod(state, stat.S_IRWXU)
        w.close()
        shutil.rmtree(root, ignore_errors=True)


def goal(revision, objective='Write the report', status='active'):
    return {'op': 'goal_sync', 'goal': {'objective': objective, 'revision': revision, 'status': status}}


def threads_text(state):
    return ' '.join(p.read_text() for p in (state / 'codex-threads').glob('*.json'))


def k2_continuation():
    root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k2c-'))
    state, ws = root / 'state', root / 'ws'
    ws.mkdir()
    w = Worker('codex', str(state), 'codex')
    try:
        w.send(open_req(str(ws)))
        assert w.wait('opened', 30), 'did not open'
        w.send(goal(1))
        assert w.wait('goal_synced', 10), 'goal not synced'
        prepare, commit = turn('t1', 'Work on the report')
        w.send(prepare)
        assert w.wait('prepared', 10)
        w.send(commit)
        assert w.wait('outcome', 20), 'no outcome'
        req = w.wait('continuation_request', 10)
        assert req, 'the adapter did not ask to continue'
        os.chmod(state, stat.S_IRUSR | stat.S_IXUSR)
        w.send({'op': 'continuation', 'request': req['request'], 'decision': {'decision': 'continue', 'turn': 'tc'}})
        out = w.wait('outcome', 10)
        assert out and out['turn'] == 'tc' and out['result']['result'] == 'refused_before_work', out
        time.sleep(1)
        os.chmod(state, stat.S_IRWXU)
        assert 'Continue working on the goal' not in threads_text(state), 'the harness got the continuation'
    finally:
        os.chmod(state, stat.S_IRWXU)
        w.close()
        shutil.rmtree(root, ignore_errors=True)


def k3():
    root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k3-'))
    state, ws = root / 'state', root / 'ws'
    ws.mkdir()
    w = Worker('codex', str(state), 'codex')
    try:
        w.send(open_req(str(ws)))
        assert w.wait('opened', 30), 'did not open'
        # Codex answers the pause late: a turn ending meanwhile asks nothing.
        (state / 'goal-fault.json').write_text(json.dumps({'delay_ms': 2500}))
        w.send(goal(1))
        prepare, commit = turn('t1', 'Work on the report')
        w.send(prepare)
        w.send(commit)
        seen = []
        w.wait('never', 2.0, seen)
        kinds = [e.get('event') for e in seen]
        assert 'goal_synced' not in kinds, f'synced before Codex confirmed: {kinds}'
        assert 'continuation_request' not in kinds, f'a continuation asked for before the pause held: {kinds}'
        assert w.wait('goal_synced', 5), 'never synced after Codex confirmed'
        # Codex refuses once: no sync until a later attempt is confirmed.
        (state / 'goal-fault.json').write_text(json.dumps({'reject': 1}))
        w.send(goal(2, 'Write the other report'))
        seen = []
        w.wait('never', 0.3, seen)
        assert 'goal_synced' not in [e.get('event') for e in seen], 'synced although Codex refused'
        ev = w.wait('goal_synced', 5)
        assert ev and ev['revision'] == 2, f'not synced after the retry: {ev}'
        # Overlapping revisions (review M3 r3, point 1): C is asked while D's
        # answer is late... C's answer arrives at 1.5 s; D, asked right after C,
        # is refused once and its retry answered at about 3.7 s. C's answer
        # must not sync D, and nothing is granted before D's own confirmation.
        (state / 'goal-fault.json').write_text(json.dumps(
            {'delay_by': {'Objective C': 1500, 'Objective D': 3000}, 'reject_by': {'Objective D': 1}}))
        w.send(goal(3, 'Objective C'))
        time.sleep(0.2)
        w.send(goal(4, 'Objective D'))
        prepare, commit = turn('t2', 'More work')
        w.send(prepare)
        w.send(commit)
        start, seen = time.time(), []
        w.wait('never', 3.0, seen)
        early = [e for e in seen if e.get('event') in ('goal_synced', 'continuation_request')]
        assert not early, f'before D was confirmed: {early}'
        ev = w.wait('goal_synced', 5)
        assert ev and ev['revision'] == 4, f'D not synced after its own retry: {ev}'
        assert time.time() - start > 3.3, 'synced before the retry was answered'
        # Reversed completion (review M3 r3, round 4, point 1): E's write is
        # answered late, F (asked after it) would be answered at once. Writes
        # go one at a time, so F is written after E: when both are done the
        # native goal is F, and F is synced only after its own write.
        (state / 'goal-fault.json').write_text(json.dumps({'delay_by': {'Objective E': 2000}}))
        w.send(goal(5, 'Objective E'))
        time.sleep(0.2)
        w.send(goal(6, 'Objective F'))
        start = time.time()
        ev = w.wait('goal_synced', 6)
        assert ev and ev['revision'] == 6, f'F not synced: {ev}'
        assert time.time() - start > 1.5, 'F synced before the earlier write ended'
        time.sleep(2.5)
        native = [json.loads(p.read_text()).get('goal') for p in (state / 'codex-threads').glob('*.json')]
        assert native and all((g or {}).get('objective') == 'Objective F' for g in native), \
            f'a late write restored an older goal: {native}'
    finally:
        w.close()
        shutil.rmtree(root, ignore_errors=True)


def steer(turn_id, attempt, text):
    return {'op': 'steer', 'turn': turn_id, 'input': {'original': 'o-' + attempt, 'attempt': attempt, 'author': 'human:1',
                                                      'kind': {'kind': 'text'}, 'text': text, 'attachments': []}}


def k5():
    root = pathlib.Path(tempfile.mkdtemp(prefix='kit-k5-'))
    state, ws = root / 'state', root / 'ws'
    ws.mkdir()
    w = Worker('codex', str(state), 'codex')
    try:
        w.send(open_req(str(ws)))
        assert w.wait('opened', 30), 'did not open'
        # The fixture ends its turn with the steer unread, and reads (and
        # refuses) it only 1.5 s later.
        prepare, commit = turn('t1', 'Busy [fixture:hold,steer_late,hook_delay=1500]')
        w.send(prepare)
        w.send(commit)
        assert w.wait('accepted', 20), 'the turn did not start'
        w.send(steer('t1', 'late-1', 'A correction'))
        end = time.time() + 10
        while '"status": "completed"' not in threads_text(state) and time.time() < end:
            time.sleep(0.05)
        time.sleep(0.3)
        w.send(steer('t1', 'late-2', 'Another correction'))
        seen = []
        out = w.wait('outcome', 10, seen)
        acks = {e['attempt']: e['ack'] for e in seen if e.get('event') == 'steered'}
        assert acks == {'late-1': 'declined', 'late-2': 'declined'}, f'late steers: {acks}, outcome {out}'
        assert out and out['result']['result'] == 'completed', f'the end of the turn was lost: {out}'
        # The session serves the next turn.
        prepare, commit = turn('t2', 'A correction, again')
        w.send(prepare)
        w.send(commit)
        out = w.wait('outcome', 20)
        assert out and out['turn'] == 't2' and out['result']['result'] == 'completed', out
    finally:
        w.close()
        shutil.rmtree(root, ignore_errors=True)


def main():
    failed = []
    for name, fn in [('K1 a second worker waits for the owner before taking its hooks', k1),
                     ('K2 a journal write failure before sending exposes nothing', k2),
                     ('K2 a journal write failure before a continuation exposes nothing', k2_continuation),
                     ('K3 an unconfirmed Codex goal pause is not synced and grants nothing', k3),
                     ('K5 a steer after the native end is declined and the outcome is kept', k5)]:
        try:
            fn()
            print('PASS', name, flush=True)
        except Exception as ex:  # noqa: BLE001
            failed.append(name)
            print('FAIL', name + ':', ex, flush=True)
    sys.exit(1 if failed else 0)


if __name__ == '__main__':
    main()
