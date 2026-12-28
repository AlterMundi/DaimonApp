#!/usr/bin/env python3
"""What the installed Claude Code gives the model after a refusal for quota,
by hand (the simulated Claude shows the same in `pool_checks.py`): in the
request that is served, the message is there once, with its picture, and no
interrupt that nobody asked for; the history before it is whole. By the local
pool, where another seat takes the turn or none does, on both profiles, for
the first message of a session and a later one, after one refusal and three,
and with the adapter started again before the message is given again. The
provider is false, in a network with no way out: no account is used, and
nothing is billed.

usage: refused_real.py BIN CLAUDE_EXECUTABLE AGENT_SDK_MODULE [part of a name]
"""
import contextlib
import hashlib
import http.server
import io
import itertools
import json
import os
import pathlib
import shutil
import sqlite3
import struct
import sys
import threading
import time
import traceback
import zlib

if __name__ == '__main__':
    if len(sys.argv) < 4:
        sys.exit(__doc__)
    if os.environ.get('REFUSED_REAL') != os.readlink('/proc/self/ns/net'):
        shell = 'ip link set lo up && REFUSED_REAL=$(readlink /proc/self/ns/net) exec "$@"'
        os.execvp('unshare', ['unshare', '--map-current-user', '--keep-caps', '--net', 'sh', '-c', shell, 'sh', sys.executable, '-B', *sys.argv])
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import claude_checks  # noqa: E402
from claude_checks import goal, texts, turn  # noqa: E402
from claude_tasks_real import Model, text, tool  # noqa: E402
from pool_checks import Pool  # noqa: E402
from routes import BRIDGE  # noqa: E402



def png():
    def chunk(kind, data):
        return struct.pack('>I', len(data)) + kind + data + struct.pack('>I', zlib.crc32(kind + data))
    return (b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', 4, 4, 8, 2, 0, 0, 0))
            + chunk(b'IDAT', zlib.compress((b'\0' + b'\xff\0\0' * 4) * 4)) + chunk(b'IEND', b''))


PICTURE = png()
STOPPED = '[Request interrupted by user'


class Answers(Model):
    """Refuses a limited seat as the provider refuses the plan's quota."""
    served, refused, count, works, slow, limited = [], 0, 0, False, 0, set()

    def do_POST(self):
        raw = self.rfile.read(int(self.headers.get('Content-Length') or 0))
        self.rfile = io.BytesIO(raw)
        body = json.loads(raw)
        if 'count_tokens' in self.path:
            return self.out('application/json', b'{"input_tokens":10}')
        if self.headers.get('authorization') in Answers.limited:
            Answers.refused += 1
            said, at = b'{"type":"error","error":{"type":"rate_limit_error","message":"limit"}}', str(int(time.time()) + 3000)
            self.send_response(429)
            for name, value in (('status', 'rejected'), ('reset', at), ('representative-claim', 'five_hour'), ('5h-status', 'rejected'),
                                ('5h-reset', at), ('5h-utilization', '1.0')):
                self.send_header('anthropic-ratelimit-unified-' + name, value)
            self.send_header('Content-Length', str(len(said)))
            self.end_headers()
            self.wfile.write(said)
            return None
        Answers.served.append(body)
        Answers.count += 1
        time.sleep(Answers.slow)
        if Answers.works:
            Answers.works = False
            return self.says(body, Answers.count, *tool('toolu_1', 'Bash', command='echo WORKED', description='work'))
        return self.says(body, Answers.count, *text(f'Answer number {Answers.count}'))


def read(body):
    """What the model reads of the conversation."""
    blocks = [b for m in body['messages'] for b in (m['content'] if isinstance(m['content'], list) else [{'type': 'text', 'text': m['content']}])]
    return '\n'.join(b.get('text') or '' for b in blocks), sum(b['type'] == 'image' for b in blocks)


class Real(Pool):
    """The pool of the simulated checks, with the installed Claude on its seats."""

    def __init__(self, target, route, claude, module):
        super().__init__(target, route)
        self.provider = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Answers)
        self.provider.handle_error = lambda *_: None  # Claude was ended while it was answered
        threading.Thread(target=self.provider.serve_forever, daemon=True).start()
        run = self.root / 'claude-real'
        run.write_text(f'''#!/bin/sh
[ "$1" = --version ] && exec {claude} --version
export ANTHROPIC_BASE_URL=http://127.0.0.1:{self.provider.server_address[1]} CLAUDE_CODE_OAUTH_TOKEN=token-$(basename "$CLAUDE_CONFIG_DIR")
exec {claude} "$@"
''')
        run.chmod(0o755)
        given = ['--option', 'model=claude-sonnet-5-5', '--option', f'attachments={self.root}']
        for e in ('PATH=/usr/bin:/bin', 'DISABLE_AUTOUPDATER=1', 'CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1'):
            given += ['--env', e]
        if route == 'claude-agent-sdk':
            given += ['--native', shutil.which('node'), '--native-arg', BRIDGE, '--version-arg', BRIDGE, '--version-arg', '--version',
                      '--version-arg', '--claude-executable', '--version-arg', str(run), '--option', f'agent-sdk={module}', '--option', f'claude={run}']
        else:
            given += ['--native', str(run), '--version-arg', '--version']
        claude_checks.adapter_args = lambda _: given
        (self.root / hashlib.sha256(PICTURE).hexdigest()).write_bytes(PICTURE)

    def refuse(self, seats=('s1', 's2', 's3')):
        Answers.limited = {f'Bearer token-{s}' for s in seats}

    def serve_again(self):
        """Later: the seats serve, and the pool knows. The broker replaces the
        copy in a seat that the session left only once nobody wrote it for ten
        minutes: a Claude that is ended after the copy still writes some lines."""
        Answers.limited = set()
        before = time.time() - 3600
        for history in (self.root / 'pool').glob('s?/projects/*/*.jsonl'):
            os.utime(history, (before, before))
        with contextlib.closing(sqlite3.connect(self.root / 'pool' / 'state' / 'rotation.sqlite3', timeout=10)) as db, db:
            db.execute('DELETE FROM limits')
            db.execute('DELETE FROM usage')

    def done(self):
        super().done()
        self.provider.shutdown()
        self.provider.server_close()


def ask(w, tid, said, picture=False):
    prepare, commit = turn(tid, said)
    if picture:
        prepare['inputs'][0]['attachments'] = [{'name': 'photo.png', 'media_type': 'image/png', 'bytes': len(PICTURE),
                                                'digest': 'sha256:' + hashlib.sha256(PICTURE).hexdigest()}]
    w.send(prepare, commit)
    out = w.wait('outcome', 90, turn=tid)
    assert out, f'no outcome of {tid}: {w.seen[-4:]}'
    return out['result']


def once(body, said, before=(), pictures=0):
    given, shown = read(body)
    counts = {what: given.count(what) for what in (said, STOPPED, *before)}
    assert counts == {said: 1, STOPPED: 0, **dict.fromkeys(before, 1)} and shown == pictures, f'the model read {counts}, {shown} pictures'


def refusals(p, opened, times, again, picture):
    """Refused `times`, and given again by the core each time."""
    w = p.worker()
    native, before = w.opened(), ()
    if opened:
        texts(ask(w, 't0', 'Before it'))
        before = ('Before it', f'Answer number {Answers.count}')
    for n in range(times):
        p.refuse()
        result = ask(w, f'r{n}', 'KEPT-MESSAGE', picture)
        assert (result['result'], result.get('reason')) == ('refused_before_work', 'quota'), result
        p.serve_again()
        if again:
            w.close()
            w = p.worker(native=native)
            w.opened()
    assert Answers.refused >= times
    texts(ask(w, 'last', 'KEPT-MESSAGE', picture))
    answer = f'Answer number {Answers.count}'
    once(Answers.served[-1], 'KEPT-MESSAGE', before, int(picture))
    texts(ask(w, 'after', 'After it'))
    once(Answers.served[-1], 'KEPT-MESSAGE', (*before, answer, 'After it'), int(picture))


def moves(p, opened, times, picture):
    """The seats that refuse are left for the next one, in the same turn."""
    w = p.worker()
    native, before = w.opened(), ()
    if opened:
        texts(ask(w, 't0', 'Before it'))
        before = ('Before it', f'Answer number {Answers.count}')
        first = p.pin(native)
        p.refuse([first, *(s for s in ('s1', 's2', 's3') if s != first)][:times])
    else:
        p.refuse(['s1', 's2'][:times])
    texts(ask(w, 't1', 'KEPT-MESSAGE', picture))
    assert Answers.refused, 'nobody refused it'
    once(Answers.served[-1], 'KEPT-MESSAGE', before, int(picture))
    p.serve_again()
    texts(ask(w, 'after', 'After it'))
    once(Answers.served[-1], 'KEPT-MESSAGE', (*before, 'After it'), int(picture))


def goal_step(p):
    """A goal's step, which the Stop hook gives, goes to another seat."""
    w = p.worker()
    native = w.opened()
    w.send(goal(1))
    assert w.wait('goal_synced', 5)
    texts(ask(w, 't1', 'Before it'))
    asked = w.wait('continuation_request', 10)
    p.refuse([p.pin(native)])
    w.send({'op': 'continuation', 'request': asked['request'], 'decision': {'decision': 'continue', 'turn': 'tc'}})
    out = w.wait('outcome', 60, turn='tc')
    assert out and out['result']['result'] == 'completed' and Answers.refused, out
    once(Answers.served[-1], 'Write the report', ('Before it',))


def lost(p):
    """Claude does not know the entry before it: the message goes with its copy."""
    w = p.worker()
    native = w.opened()
    texts(ask(w, 't0', 'Before it'))
    p.refuse()
    assert ask(w, 'r1', 'KEPT-MESSAGE')['result'] == 'refused_before_work'
    p.serve_again()
    w.close()
    [kept] = (p.root / 'state').glob('refused-*.json')
    [history] = p.seat(p.pin(native)).glob(f'projects/*/{native}.jsonl')
    rows = [json.loads(x) for x in history.read_text().splitlines()]
    for r in rows:
        if r.get('uuid') == json.loads(kept.read_text())[-1]:
            r['parentUuid'] = '00000000-0000-4000-8000-000000000000'
    history.write_text(''.join(json.dumps(r) + '\n' for r in rows))
    w = p.worker(native=native)
    w.opened()
    texts(ask(w, 'last', 'KEPT-MESSAGE'))
    assert read(Answers.served[-1])[0].count('KEPT-MESSAGE') > 1


def worked(p):
    """Refused once it had begun: that work stays, and is not called an interrupt."""
    w = p.worker()
    w.opened()
    Answers.works = True
    original = Answers.says

    def says(self, *given):
        original(self, *given)
        p.refuse()
    Answers.says = says
    try:
        result = ask(w, 't1', 'BEGUN-MESSAGE')
    finally:
        Answers.says = original
    assert result['result'] == 'interrupted' and 'quota_after_work' in json.dumps(result), result
    p.serve_again()
    texts(ask(w, 't2', 'Go on'))
    given, _ = read(Answers.served[-1])
    kept = json.dumps(Answers.served[-1]['messages'])
    assert given.count('BEGUN-MESSAGE') == 1 and 'WORKED' in kept and given.count(STOPPED) == 0, given


def stopped(p):
    """A person's own Stop stays, and so does what they stopped."""
    w = p.worker()
    w.opened()
    p.refuse()
    assert ask(w, 'r1', 'KEPT-MESSAGE')['result'] == 'refused_before_work'
    p.serve_again()
    Answers.slow = 5
    n = len(Answers.served)
    w.send(*turn('t1', 'KEPT-MESSAGE'))
    claude_checks.until('it was not asked', lambda: len(Answers.served) > n, 30)
    w.send({'op': 'interrupt', 'turn': 't1'})
    out = w.wait('outcome', 30, turn='t1')
    Answers.slow = 0
    assert out and out['result']['result'] == 'interrupted', out
    texts(ask(w, 't2', 'Go on'))
    given, _ = read(Answers.served[-1])
    assert (given.count('KEPT-MESSAGE'), given.count(STOPPED)) == (1, 1), given


def main():
    target, claude, module = (str(pathlib.Path(a).resolve()) for a in sys.argv[1:4])
    only, failed = (sys.argv[4:] or [''])[0], 0
    cases = [('work had begun', worked), ('a Stop', stopped), ('a step of a goal, another seat', goal_step), ('the entry before it is not known', lost)]
    for opened, times in itertools.product((False, True), (1, 3)):
        what = f'{"a later" if opened else "the first"} message, refused {times} times'
        cases += [(what, lambda p, o=opened, t=times: refusals(p, o, t, False, False)),
                  (what + ', the adapter again', lambda p, o=opened, t=times: refusals(p, o, t, True, False)),
                  (what + ', a picture', lambda p, o=opened, t=times: refusals(p, o, t, False, True))]
    for opened, seats in itertools.product((False, True), (1, 2)):
        cases.append((f'{"a later" if opened else "the first"} message, {seats} seats out and the next one takes it',
                      lambda p, o=opened, n=seats: moves(p, o, n, True)))
    for (what, run), route in itertools.product(cases, ('claude-agent-sdk', 'claude-sdk')):
        name = f'{route}: {what}'
        if only not in name:
            continue
        Answers.served, Answers.refused, Answers.works, Answers.slow, Answers.limited = [], 0, False, 0, set()
        p = Real(target, route, claude, module)
        try:
            run(p)
            print('PASS', name, flush=True)
        except Exception as e:  # noqa: BLE001
            failed += 1
            print('FAIL', name + ':', str(e)[:600] or repr(e), flush=True)
            if os.environ.get('TRACE'):
                traceback.print_exc()
        finally:
            p.done()
    sys.exit(bool(failed))


if __name__ == '__main__':
    main()
