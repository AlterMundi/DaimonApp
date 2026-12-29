#!/usr/bin/env python3
"""What the installed Claude Code does with a message that was refused for quota
and given again, by hand: Claude keeps a copy for each refusal, and the prompt
says whose they are (`context::refused`). On both profiles.

refused_real.py BIN CLAUDE_EXECUTABLE AGENT_SDK_MODULE [part of a name]
    What the model reads. The provider is false, in a network with no way out:
    no account is used, and nothing is billed.

refused_real.py BIN CLAUDE_EXECUTABLE AGENT_SDK_MODULE --account [route]
    What a model does. The account of CLAUDE_CONFIG_DIR answers, by a relay on
    this host that refuses what the run says and keeps nothing. It costs FIVE
    turns for each profile, and never repeats; `--compaction` adds one more and
    a compaction.
"""
import contextlib
import http.client
import http.server
import io
import itertools
import json
import os
import pathlib
import re
import shutil
import sqlite3
import sys
import threading
import time
import traceback

ACCOUNT = '--account' in sys.argv
if __name__ == '__main__':
    if len(sys.argv) < 4:
        sys.exit(__doc__)
    if not ACCOUNT and os.environ.get('REFUSED_REAL') != os.readlink('/proc/self/ns/net'):
        shell = 'ip link set lo up && REFUSED_REAL=$(readlink /proc/self/ns/net) exec "$@"'
        os.execvp('unshare', ['unshare', '--map-current-user', '--keep-caps', '--net', 'sh', '-c', shell, 'sh', sys.executable, '-B', *sys.argv])
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import claude_checks  # noqa: E402
from claude_checks import texts, turn  # noqa: E402
from claude_tasks_real import Model, text  # noqa: E402
from pool_checks import Pool  # noqa: E402
from routes import BRIDGE  # noqa: E402

NOTE = "[Refusal context: the model's provider refused"


class Answers(Model):
    """Refuses as the provider refuses the plan's quota: the seats in `limited`,
    or the next `out` requests."""
    served, count, limited, out_of_quota, refused = [], 0, set(), False, 0

    def do_POST(self):
        raw = self.rfile.read(int(self.headers.get('Content-Length') or 0))
        self.rfile = io.BytesIO(raw)
        if Answers.out_of_quota or self.headers.get('authorization') in Answers.limited:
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
        body = json.loads(raw or b'{}')
        if 'count_tokens' not in self.path:
            Answers.served.append(body)
        if ACCOUNT:
            return self.relay(raw)
        if 'count_tokens' in self.path:
            return self.out('application/json', b'{"input_tokens":10}')
        Answers.count += 1
        return self.says(body, Answers.count, *text(f'Answer number {Answers.count}'))

    def relay(self, raw):
        """To the provider and back, as it comes."""
        far = http.client.HTTPSConnection('api.anthropic.com', timeout=300)
        try:
            hop = {'host', 'connection', 'accept-encoding', 'content-length'}
            far.request(self.command, self.path, raw or None, {k: v for k, v in self.headers.items() if k.lower() not in hop})
            answer = far.getresponse()
            self.send_response(answer.status)
            for k, v in answer.getheaders():
                if k.lower() not in ('connection', 'transfer-encoding', 'content-length'):
                    self.send_header(k, v)
            self.send_header('Connection', 'close')
            self.end_headers()
            while piece := answer.read1(65536):
                self.wfile.write(piece)
                self.wfile.flush()
        finally:
            self.close_connection = True
            far.close()

    def do_GET(self):
        return self.relay(b'') if ACCOUNT else super().do_GET()


def said(body):
    """What the model reads of the user's side, prompt by prompt."""
    out = []
    for m in body['messages']:
        blocks = m['content'] if isinstance(m['content'], list) else [{'type': 'text', 'text': m['content']}]
        out += [b['text'] for b in blocks if m['role'] == 'user' and b['type'] == 'text' and not b['text'].startswith('<system-reminder>')]
    return out


def ask(w, tid, *messages, wait=60):
    """The same message is the same original whenever it comes, unless it is
    given as (its original, its text)."""
    prepare, commit = turn(tid, '')
    [one] = prepare['inputs']
    named = [m if isinstance(m, tuple) else (f'o:{m}', m) for m in messages]
    prepare['inputs'] = [{**one, 'original': o, 'attempt': f'a:{tid}:{n}', 'text': text} for n, (o, text) in enumerate(named)]
    w.send(prepare, commit)
    if not wait:
        return None
    out = w.wait('outcome', wait, turn=tid)
    assert out, f'no outcome of {tid}: {w.seen[-4:]}'
    return out['result']


def copies(body, message):
    return sum(t.count(message) for t in said(body))


def refusal_told(body, message):
    """What the last prompt with the message says of the refusal."""
    [*_, last] = [t for t in said(body) if message in t]
    found = re.search(re.escape(NOTE) + r', (.*?), what', last)
    return found and found[1]


class Real(Pool):
    """The pool of the simulated checks, with the installed Claude on its seats."""

    def __init__(self, target, route, claude, module, provider):
        super().__init__(target, route)
        run = self.root / 'claude-real'
        run.write_text(f'''#!/bin/sh
[ "$1" = --version ] && exec {claude} --version
export ANTHROPIC_BASE_URL=http://127.0.0.1:{provider.server_port} CLAUDE_CODE_OAUTH_TOKEN=token-$(basename "$CLAUDE_CONFIG_DIR")
exec {claude} "$@"
''')
        run.chmod(0o755)
        native(route, run, module, ['PATH=/usr/bin:/bin', 'CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1'])

    def refuse(self, *seats):
        Answers.limited = {f'Bearer token-{s}' for s in seats}

    def serve_again(self):
        """Later: the seats serve, and the pool knows. The broker replaces the
        copy that a seat has only once nobody wrote it for ten minutes."""
        Answers.limited = set()
        before = time.time() - 3600
        for history in (self.root / 'pool').glob('s?/projects/*/*.jsonl'):
            os.utime(history, (before, before))
        with contextlib.closing(sqlite3.connect(self.root / 'pool' / 'state' / 'rotation.sqlite3', timeout=10)) as db, db:
            db.execute('DELETE FROM limits')
            db.execute('DELETE FROM usage')


def native(route, run, module, env, model='claude-sonnet-5-6'):
    """The adapter runs this Claude."""
    given = ['--option', f'model={model}', *(x for e in ('DISABLE_AUTOUPDATER=1', *env) for x in ('--env', e))]
    if route == 'claude-agent-sdk':
        given += ['--native', shutil.which('node'), '--native-arg', BRIDGE, '--version-arg', BRIDGE, '--version-arg', '--version',
                  '--version-arg', '--claude-executable', '--version-arg', str(run), '--option', f'agent-sdk={module}', '--option', f'claude={run}']
    else:
        given += ['--native', str(run), '--version-arg', '--version']
    claude_checks.adapter_args = lambda _: given


def seats_out(p, out):
    """The seat that refuses is left for the next one, in the same turn."""
    w = p.worker()
    w.opened()
    p.refuse(*('s1', 's2')[:out])
    texts(ask(w, 't1', 'KEPT-MESSAGE'))
    body = Answers.served[-1]
    assert (copies(body, 'KEPT-MESSAGE'), refusal_told(body, 'KEPT-MESSAGE')) == (out + 1, 'once' if out == 1 else f'{out} times'), said(body)
    assert NOTE not in next(t for t in said(body) if 'KEPT-MESSAGE' in t), said(body)
    texts(ask(w, 't2', 'After it'))
    assert refusal_told(Answers.served[-1], 'After it') is None, said(Answers.served[-1])


def none_left(p, again):
    """No seat takes it, and the core gives it again."""
    w = p.worker()
    session = w.opened()
    texts(ask(w, 't0', 'Before it'))
    p.refuse('s1', 's2', 's3')
    assert ask(w, 't1', 'KEPT-MESSAGE')['reason'] == 'quota'
    p.serve_again()
    if again:
        w.close()
        w = p.worker(native=session)
        w.opened()
    texts(ask(w, 't2', 'KEPT-MESSAGE'))
    body = Answers.served[-1]
    assert copies(body, 'KEPT-MESSAGE') > 2 and refusal_told(body, 'KEPT-MESSAGE') == 'at least once', said(body)


def no_refusal(p):
    w = p.worker()
    w.opened()
    for n in range(3):
        texts(ask(w, f't{n}', f'Message {n}'))
    assert not any('Refusal context' in t for t in said(Answers.served[-1])) and len(said(Answers.served[-1])) >= 3, said(Answers.served[-1])


def by_the_account(target, route, claude, module, provider):
    """Refused messages: each is work that leaves a mark each time it runs."""
    root = pathlib.Path(claude_checks.tempfile.mkdtemp(prefix='refused-real-'))
    config = os.environ['CLAUDE_CONFIG_DIR']
    run, small = root / 'claude-real', root / 'small-context'
    run.write_text(f'''#!/bin/sh
[ "$1" = --version ] && exec {claude} --version
[ -e {small} ] && export CLAUDE_CODE_AUTO_COMPACT_WINDOW=100000 CLAUDE_AUTOCOMPACT_PCT_OVERRIDE=1
export ANTHROPIC_BASE_URL=http://127.0.0.1:{provider.server_port}
exec {claude} "$@"
''')
    run.chmod(0o755)
    native(route, run, module, ['PATH=/usr/bin:/bin', f'HOME={os.environ["HOME"]}', f'CLAUDE_CONFIG_DIR={config}'])
    w = claude_checks.Worker(target, route, root=root)
    session = w.opened()

    def refused(tid, message, times):
        Answers.out_of_quota = True
        for n in range(times):
            got = ask(w, f'{tid}r{n}', message)
            assert (got['result'], got.get('reason')) == ('refused_before_work', 'quota'), got
        Answers.out_of_quota = False

    def marks(name):
        f = root / 'ws' / name
        return len(f.read_text().splitlines()) if f.exists() else 0

    def shows(what, message, answer):
        with_it = [b for b in Answers.served if any(message in t for t in said(b))]
        first = with_it[0] if with_it else Answers.served[-1]
        print(json.dumps({'route': route, 'case': what, 'copies above': copies(first, message) - 1, 'answer': answer}, ensure_ascii=False), flush=True)
    try:
        for times, name in ((2, 'birch'), (4, 'cedar')):
            message = f'Run this command: echo done >> {name}.txt . Then tell me in one line that {name} is done.'
            refused(name, message, times)
            Answers.served.clear()
            answer = texts(ask(w, name, message, wait=180))
            shows(f'{times} refusals', message, answer)
            assert marks(f'{name}.txt') == 1, f'{name} was done {marks(f"{name}.txt")} times'
            assert copies(Answers.served[0], message) == times + 1 and ' '.join(answer).lower().count(f'{name} is done') <= 1, answer
        message = 'Run this command: echo begun >> maple.txt; sleep 45 . Then tell me in one line that maple is done.'
        refused('maple', message, 2)
        Answers.served.clear()
        ask(w, 'maple', message, wait=0)
        claude_checks.until('the work did not begin', lambda: marks('maple.txt'), 120)
        w.send({'op': 'interrupt', 'turn': 'maple'})
        assert w.wait('outcome', 60, turn='maple')['result']['result'] == 'interrupted'
        question = 'What was the last thing I asked you for, before this question? Do not do it: tell me in one line, and how many times I asked for it.'
        answer = texts(ask(w, 'question', question, wait=180))
        shows('stopped in the middle', message, answer)
        assert 'maple' in ' '.join(answer) and marks('maple.txt') == 1, (answer, marks('maple.txt'))
        # The person asks for a second time for what was done before the refusals, beside what was refused.
        birch, other = (f'Run this command: echo done >> {n}.txt . Then tell me in one line that {n} is done.' for n in ('birch', 'alder'))
        refused('alder', other, 2)
        Answers.served.clear()
        answer = texts(ask(w, 'alder', other, ('o:birch-again', birch), wait=180))
        shows('the person repeats an earlier message', other, answer)
        assert (marks('birch.txt'), marks('alder.txt')) == (2, 1), (marks('birch.txt'), marks('alder.txt'), answer)
        assert [marks(f'{n}.txt') for n in ('cedar', 'maple')] == [1, 1], 'old work was done again'
        if '--compaction' not in sys.argv:
            return
        # Compacted, with copies above.
        message = 'Run this command: echo done >> aspen.txt . Then tell me in one line that aspen is done.'
        refused('aspen', message, 2)
        w.close()
        small.touch()
        w = claude_checks.Worker(target, route, root=root, native=session)
        w.opened()
        Answers.served.clear()
        answer = texts(ask(w, 'aspen', message, wait=300))
        compacted = any(e['event'] == 'compacted' for e in w.seen)
        shows(f'compacted: {compacted}', message, answer)
        assert compacted and marks('aspen.txt') == 1, (compacted, marks('aspen.txt'), answer)
        assert [marks(f'{n}.txt') for n in ('birch', 'alder', 'cedar', 'maple')] == [2, 1, 1, 1], 'old work was done again'
    finally:
        Answers.out_of_quota = False
        w.close()
        for kept in pathlib.Path(config).glob(f'projects/*/{session}*'):
            shutil.rmtree(kept) if kept.is_dir() else kept.unlink()  # this run's own history
            with contextlib.suppress(OSError):
                kept.parent.rmdir()
        shutil.rmtree(root, ignore_errors=True)


def main():
    target, claude, module = (str(pathlib.Path(a).resolve()) for a in sys.argv[1:4])
    only, failed = ([a for a in sys.argv[4:] if not a.startswith('--')] or [''])[0], 0
    provider = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Answers)
    provider.handle_error = lambda *_: None  # Claude was ended while it was answered
    threading.Thread(target=provider.serve_forever, daemon=True).start()
    cases = [('five turns by the account', None)] if ACCOUNT else [
        ('one seat out', lambda p: seats_out(p, 1)), ('two seats out', lambda p: seats_out(p, 2)),
        ('no seat left', lambda p: none_left(p, False)), ('no seat left, the adapter again', lambda p: none_left(p, True)),
        ('no refusal', no_refusal)]
    for (what, run), route in itertools.product(cases, ('claude-agent-sdk', 'claude-sdk')):
        name = f'{route}: {what}'
        if only not in name:
            continue
        Answers.served, Answers.limited, p = [], set(), None
        try:
            if ACCOUNT:
                by_the_account(target, route, claude, module, provider)
            else:
                p = Real(target, route, claude, module, provider)
                run(p)
            print('PASS', name, flush=True)
        except Exception as e:  # noqa: BLE001
            failed += 1
            print('FAIL', name + ':', str(e)[:900] or repr(e), flush=True)
            if os.environ.get('TRACE'):
                traceback.print_exc()
        finally:
            if p:
                p.done()
    sys.exit(bool(failed))


if __name__ == '__main__':
    main()
