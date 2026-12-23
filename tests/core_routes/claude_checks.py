#!/usr/bin/env python3
"""Checks of the Claude adapter's stream-JSON profiles (review of #1674),
driven directly over the contract with the Claude fixture. They run on
`agent-sdk` (Node bridge) and on `sdk` (Claude directly): both read the same
frames. CLAUDE_AGENT_SDK_MODULE runs `agent-sdk` on the official SDK.

usage: claude_checks.py TARGET_DIR [claude-agent-sdk|claude-sdk]...
"""
import json
import os
import pathlib
import queue
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time

from routes import ROUTES, adapter_args, program


class Worker:
    def __init__(self, target, route, options=(), workspace='ws', native=None, root=None, env=(), extra=(), recovering=(),
                 config=None):
        self.root = root or pathlib.Path(tempfile.mkdtemp(prefix='claude-checks-'))
        self.state, self.route = self.root / 'state', route
        ws = self.ws = self.root / workspace
        ws.mkdir(exist_ok=True)
        args = [a.replace('{state_dir}', str(self.state)) for a in adapter_args(route)]
        args += extra
        for o in options:
            args += ['--option', o]
        for e in env:
            args += ['--env', e]
        self.p = subprocess.Popen([program(target, route), '--harness', 'claude', '--profile', ROUTES[route][1],
                                   '--state-dir', str(self.state), *args],
                                  stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, env={},
                                  restore_signals=False)  # a write over a size limit fails, and kills nobody
        self.seen, self.q = [], queue.Queue()
        threading.Thread(target=self.read, daemon=True).start()
        self.send({'op': 'open', 'session': 's~1', 'conversation': 'c', 'workspace': str(ws), 'identity': 'k@body',
                   'native_session': native, 'seed': None, 'config': config or {'routes': [], 'placeholders': []},
                   'recovering': list(recovering)})

    def read(self):
        for line in self.p.stdout:
            self.q.put(json.loads(line))

    def send(self, *frames):
        # One write: the adapter and the bridge get them together.
        self.p.stdin.write(''.join(json.dumps(f) + '\n' for f in frames))
        self.p.stdin.flush()

    def wait(self, event, timeout=15, **fields):
        end = time.time() + timeout
        while time.time() < end:
            try:
                ev = self.q.get(timeout=0.05)
            except queue.Empty:
                continue
            self.seen.append(ev)
            if ev.get('event') == event and all(ev.get(k) == v for k, v in fields.items()):
                return ev
        return None

    def opened(self):
        ev = self.wait('opened', 30)
        assert ev, f'did not open: {self.seen}'
        return ev['native_session']

    def transcript(self):
        return [json.loads(x) for p in self.state.glob('projects/*/*.jsonl') for x in p.read_text().splitlines()]

    def history(self):
        # Without the rule the kit adds for the model (#1687).
        return [h['text'].removeprefix('human:1: ').split('\n[Before any tool call')[0] for p in self.state.glob('native-*.json') for h in json.loads(p.read_text())['history']]

    def run(self, tid, text, timeout=15):
        self.send(*turn(tid, text))
        out = self.wait('outcome', timeout, turn=tid)
        assert out, f'no outcome of {tid}: {self.seen[-5:]}'
        return out['result']

    def close(self):
        try:
            self.p.stdin.close()
        except OSError:
            pass
        try:
            self.p.wait(10)
        except subprocess.TimeoutExpired:
            self.p.kill()

    def done(self):
        self.close()
        shutil.rmtree(self.root, ignore_errors=True)


def item(aid, text):
    return {'original': 'o-' + aid, 'attempt': aid, 'author': 'human:1', 'kind': {'kind': 'text'}, 'text': text, 'attachments': []}


def turn(tid, text):
    return [{'op': 'prepare', 'turn': tid, 'inputs': [item('a-' + tid, text)]}, {'op': 'commit', 'turn': tid}]


def steer(tid, aid, text):
    return {'op': 'steer', 'turn': tid, 'input': item(aid, text)}


def goal(revision, status='active'):
    return {'op': 'goal_sync', 'goal': {'objective': 'Write the report', 'revision': revision, 'status': status}}


def texts(result):
    assert result['result'] == 'completed', result
    return [p['text'] for p in result['parts']]


def running(pid):
    try:
        return pathlib.Path(f'/proc/{pid}/stat').read_text().rsplit(')', 1)[1].split()[0] != 'Z'
    except (OSError, IndexError):
        return False


def until(what, fn, timeout=5):
    end = time.time() + timeout
    while time.time() < end:
        if fn():
            return
        time.sleep(0.02)
    raise AssertionError(what)


def pid_of(w, name):
    path = w.state / name
    until(f'no {name}', lambda: path.exists() and path.read_text().strip())
    return int(path.read_text())


# 1. Stop ---------------------------------------------------------------------
def stop_with_input(w):
    """A prompt and its Stop in one write: the prompt never runs after it."""
    w.opened()
    w.send(*turn('t1', 'Long [fixture:hold]'), {'op': 'interrupt', 'turn': 't1'})
    out = w.wait('outcome', 10, turn='t1')
    assert out and out['result']['result'] == 'interrupted', out
    assert texts(w.run('t2', 'After the stop')), 'the session does not serve after the Stop'
    late = [e for e in w.seen if e.get('event') == 'outcome' and e['turn'] == 't1']
    assert len(late) == 1, late


def stop_with_steer(w):
    """A steer and the Stop together: the steer is either in the stopped
    turn or proven unsent, and never a turn of its own."""
    w.opened()
    w.send(*turn('t1', 'Long [fixture:hold]'))
    assert w.wait('accepted', 10)
    w.send(steer('t1', 'a-s', 'queued correction'), {'op': 'interrupt', 'turn': 't1'}, steer('t1', 'a-late', 'after the stop'))
    out = w.wait('outcome', 10, turn='t1')
    assert out and out['result']['result'] == 'interrupted', out
    acks = {e['attempt']: e['ack'] for e in w.seen if e.get('event') == 'steered'}
    assert acks.get('a-late') == 'declined', acks
    assert acks.get('a-s') in ('declined', 'incorporated'), acks
    w.run('t2', 'Next')
    n = w.history().count('queued correction')
    assert n == (acks['a-s'] == 'incorporated'), f'{acks} but the harness received it {n} times'
    assert 'after the stop' not in w.history()


def stop_unproven(w):
    """Claude answers no interrupt: it is terminated, then the turn is
    reported stopped, and the next turn runs in a new process."""
    w.opened()
    w.send(*turn('t1', 'Deaf [fixture:lost_outcome_once]'))
    time.sleep(0.5)
    claude = pid_of(w, 'claude.pid')
    w.send({'op': 'interrupt', 'turn': 't1'})
    out = w.wait('outcome', 10, turn='t1')
    assert out and out['result']['result'] == 'interrupted', out
    assert not running(claude), 'reported stopped while Claude runs'
    assert texts(w.run('t2', 'Next')), 'the session does not serve after the Stop'


def early_steer(w):
    """A correction before Claude said what it can do waits for that. It is
    given to one that can cancel it, and a Stop meanwhile takes it back."""
    old = w.ws.name.endswith('#oldqueue')
    w.opened()
    w.send(*turn('t1', 'Work [fixture:slow=700]'), steer('t1', 'a-s', 'early correction'))
    out = w.wait('outcome', 10, turn='t1')
    acks = [(e['attempt'], e['ack']) for e in w.seen if e.get('event') == 'steered']
    assert acks == [('a-s', 'declined' if old else 'incorporated')], acks
    assert out and ('early' in ''.join(texts(out['result']))) != old, out


def early_steer_stopped(w):
    w.opened()
    w.send(*turn('t1', 'Long [fixture:hold]'), steer('t1', 'a-s', 'early correction'), {'op': 'interrupt', 'turn': 't1'})
    out = w.wait('outcome', 10, turn='t1')
    assert out and out['result']['result'] == 'interrupted', out
    w.run('t2', 'Next')
    acks = [(e['attempt'], e['ack']) for e in w.seen if e.get('event') == 'steered']
    assert len(acks) == 1, acks
    assert ('early correction' in w.history()) == (acks[0][1] == 'incorporated'), (acks, w.history())


def stop_queued(w):
    """A correction waits in Claude's own queue when the Stop comes: Claude
    cancels it, or said it can and does not (then Claude is terminated and the
    correction stays uncertain). One that cannot (an older Claude) is never
    given it. It never runs after the Stop; where Claude broke its word it may
    have begun in the moment before its end, and got nowhere."""
    old, keeps = w.ws.name.endswith('#oldqueue'), w.ws.name.endswith('#keepqueue')
    w.opened()
    w.send(*turn('t1', 'Long [fixture:hold,queue_steers]'))
    assert w.wait('accepted', 10)
    claude = pid_of(w, 'claude.pid')
    w.send(steer('t1', 'a-s', 'queued correction [fixture:slow=1500]'))
    if old:
        assert w.wait('steered', 5, attempt='a-s', ack='declined'), w.seen
    else:
        pid_of(w, 'queued')
    w.send({'op': 'interrupt', 'turn': 't1'})
    out = w.wait('outcome', 4, turn='t1')
    assert out and out['result']['result'] == 'interrupted', out
    assert running(claude) != keeps, f'Claude runs: {running(claude)}'
    time.sleep(0.5)
    assert texts(w.run('t2', 'Next')), 'the session does not serve after the Stop'
    ran = [h for h in w.history() if 'queued correction' in h]
    assert keeps or not ran, f'it ran after the Stop: {w.history()}'
    said = [str(e['message']['content']) for e in w.transcript() if e['type'] == 'assistant']
    assert len(said) == 1 and 'Next' in said[0], said
    acks = [(e['attempt'], e['ack']) for e in w.seen if e.get('event') == 'steered']
    assert acks == ([] if keeps else [('a-s', 'declined')]), acks


# 2. Identical steers ---------------------------------------------------------
def lost_twin(w):
    """The prompt's own replay never confirms a lost steer with its text."""
    w.opened()
    text = 'seguí [fixture:slow=300,steer_drop]'
    w.send(*turn('t1', text), steer('t1', 'a-twin', text))
    w.wait('outcome', 2)
    acks = [e for e in w.seen if e.get('event') == 'steered' and e['ack'] == 'incorporated']
    assert not acks, f'a lost steer was confirmed: {acks}'
    assert w.history().count(text) == 1, w.history()


def twins(w):
    """Two equal steers: the second one's evidence is the second one's."""
    w.opened()
    w.send(*turn('t1', 'Work [fixture:slow=900,steer_drop_first]'))
    assert w.wait('accepted', 10)
    w.send(steer('t1', 'a-1', 'same words'), steer('t1', 'a-2', 'same words'))
    w.wait('steered', 5)
    w.wait('outcome', 1.5)
    acks = [(e['attempt'], e['ack']) for e in w.seen if e.get('event') == 'steered']
    assert acks == [('a-2', 'incorporated')], acks


def received_twin(w):
    """A steer equal to its prompt, received: confirmed once."""
    w.opened()
    w.send(*turn('t1', 'seguí [fixture:slow=900]'))
    assert w.wait('accepted', 10)
    w.send(steer('t1', 'a-twin', 'seguí [fixture:slow=900]'))
    assert w.wait('outcome', 10, turn='t1'), w.seen
    acks = [(e['attempt'], e['ack']) for e in w.seen if e.get('event') == 'steered']
    assert acks == [('a-twin', 'incorporated')], acks


def lost_answer(w):
    """Claude took a steer in and its worker died before the replay: Claude's
    transcript holds it as an attachment, and the next worker says only that
    it was given."""
    native = w.opened()
    w.send(*turn('t1', 'Work [fixture:hold,steer_silent]'))
    assert w.wait('accepted', 10)
    w.send(steer('t1', 'a-s', 'a correction'))
    taken = lambda: [e['attachment'] for e in w.transcript() if e['type'] == 'attachment']
    until('not taken in', taken)
    assert taken()[0]['type'] == 'queued_command' and 'a correction' in taken()[0]['prompt'][0]['text'], taken()
    assert not [e for e in w.transcript() if e['type'] == 'user' and 'a correction' in str(e)]
    w.close()
    again = Worker(sys.argv[1], w.route, native=native, root=w.root, recovering=['t1'])
    try:
        told = again.wait('opened', 30)['recovered'][0]
        assert told['attempts'] == [['a-t1', 'incorporated']] and told['given'] == ['a-t1', 'a-s'], told
        assert told['outcome']['result'] == 'completed', told
    finally:
        again.close()


def unwritten(w):
    """A steer that came before Claude took the prompt waits in the adapter: a
    worker that dies then never gave it."""
    native = w.opened()
    claude = pid_of(w, 'claude.pid')
    os.kill(claude, signal.SIGSTOP)
    w.send(*turn('t1', 'Work'), steer('t1', 'a-s', 'a correction'))
    assert w.wait('prepared', 10) and not w.wait('steered', 1), w.seen
    w.p.kill()
    w.p.wait()
    again = Worker(sys.argv[1], w.route, native=native, root=w.root, recovering=['t1'])
    try:
        told = again.wait('opened', 30)['recovered'][0]
        assert told['attempts'] == [] and told['given'] == ['a-t1'], told
    finally:
        again.close()


def steer_runs_next(w):
    """A steer Claude reads after the turn's last word runs next, with a
    result of its own: both answers are the turn's."""
    w.opened()
    w.send(*turn('t1', 'One [fixture:late_result=700,reply=First]'))
    assert w.wait('accepted', 10)
    time.sleep(0.3)
    w.send(steer('t1', 'a-s', 'Two [fixture:reply=Second]'))
    out = w.wait('outcome', 10, turn='t1')
    assert out and texts(out['result']) == ['First', 'Second'], out
    acks = [(e['attempt'], e['ack']) for e in w.seen if e.get('event') == 'steered']
    assert acks == [('a-s', 'incorporated')], acks


# 3. Whose words, and when the turn ends --------------------------------------
def nested(w):
    w.opened()
    got = texts(w.run('t1', 'Delegate [fixture:nested,reply=The parent answers]'))
    assert got == ['The parent answers'], got
    shown = [e['text'] for e in w.seen if e.get('event') == 'progress']
    assert not any('child' in t for t in shown), shown


def result_only(w):
    w.opened()
    got = texts(w.run('t1', 'Answer [fixture:result_only,reply=The whole answer]'))
    assert got == ['The whole answer'], got
    got = texts(w.run('t2', 'Answer [fixture:parts=2,reply=Two messages]'))
    assert got == ['(1/2) Two messages', '(2/2) Two messages'], got


def final_after_text(w):
    """An intermediate message and a tool, then the answer: it is delivered
    once, whether its own message came or only the hook and the result."""
    w.opened()
    for n, (extra, want) in enumerate([
            ('result_only,reply=The whole answer', ['I am checking', 'The whole answer']),
            ('reply=The whole answer', ['I am checking', 'The whole answer']),
            ('result_only,reply=checking', ['I am checking', 'checking']),
            ('result_only,reply=I am checking', ['I am checking', 'I am checking']),
            ('reply=print("a b"),final=print("ab")', ['I am checking', 'print("a b")', 'print("ab")']),
            ('parts=2,reply=Two', ['I am checking', '(1/2) Two', '(2/2) Two'])]):
        got = texts(w.run(f't{n}', f'Answer [fixture:says_first,{extra}]'))
        assert got == want, f'{extra}: {got}'


def hook_stop(w):
    """A tool's hook ends the turn (a loop guard, #1665): the core is told that
    it stopped early, and the same session goes on."""
    w.opened()
    w.send(*turn('t1', 'Try it [fixture:hook_stop]'))
    out = w.wait('outcome', 10, turn='t1')
    assert out and texts(out['result']) == ['I try once more'], out
    assert out.get('stopped_early') == {'reason': 'hook_stopped', 'can_continue': True}, out
    got = texts(w.run('t2', 'Go on'))
    assert 'remember 1 earlier' in got[0], got


def late_result(w):
    """A goal's turn ends at its Stop hook. Its late result belongs to it,
    not to the next turn."""
    w.opened()
    w.send(goal(1))
    assert w.wait('goal_synced', 5)
    assert texts(w.run('t1', 'One [fixture:late_result=400,reply=First]')) == ['First']
    ask = w.wait('continuation_request', 5)
    w.send({'op': 'continuation', 'request': ask['request'], 'decision': {'decision': 'refuse', 'reason': 'pending_human_original'}},
           *turn('t2', 'Two [fixture:slow=600,reply=Second]'))
    out = w.wait('outcome', 10, turn='t2')
    assert out and texts(out['result']) == ['Second'], out


def continuation(w):
    w.opened()
    w.send(goal(1))
    assert w.wait('goal_synced', 5)
    w.run('t1', 'Work [fixture:late_result=200,reply=Started]')
    ask = w.wait('continuation_request', 5)
    w.send({'op': 'continuation', 'request': ask['request'], 'decision': {'decision': 'continue', 'turn': 'tc'}})
    out = w.wait('outcome', 10, turn='tc')
    assert out and texts(out['result']) == ['Continuing goal: Write the report (step 1)'], out


def init_keeps_background(w):
    """Claude says system/init with every prompt on the same process: it does
    not tell the core that a task still running ended (#1801 review r2)."""
    w.opened()
    texts(w.run('t1', 'Start it [fixture:background=9000]'))
    pid = pid_of(w, 'claude.pid')
    texts(w.run('t2', 'Second'))
    texts(w.run('t3', 'Third'))
    w.wait('background', 0.5)
    assert pid_of(w, 'claude.pid') == pid, 'another Claude'
    lists = [e['tasks'] for e in w.seen if e.get('event') == 'background']
    first = lists.index(['work (local_bash)'])
    assert all(t == ['work (local_bash)'] for t in lists[first:]), lists


# 4. Initialization -----------------------------------------------------------
def gone(w, name='claude.pid'):
    pid = pid_of(w, name)
    until(f'{name} {pid} still runs', lambda: not running(pid))


def init_refused(w):
    assert w.wait('open_failed', 15), w.seen
    gone(w)
    w.send(*turn('t1', 'Must not be accepted'))
    out = w.wait('outcome', 5, turn='t1')
    assert out and out['result']['result'] == 'refused_before_work', out
    assert not [e for e in w.seen if e.get('event') in ('opened', 'prepared')], w.seen
    assert 'Must not be accepted' not in w.history()


def relocate_refused(w):
    w.opened()
    w.run('t1', 'Before')
    target = w.root / 'other#refuse'
    target.mkdir()
    w.send({'op': 'relocate', 'workspace': str(target)})
    assert w.wait('relocate_failed', 10), w.seen
    assert texts(w.run('t2', 'Still here')), 'the old workspace does not serve'


# 5. Permissions --------------------------------------------------------------
def permission_default(w):
    w.opened()
    got = texts(w.run('t1', 'Use a tool [fixture:ask_tool,reply=Done]'))
    assert got == ['Done [tool denied]'], got
    argv = ' '.join(json.loads((w.state / 'claude-argv.json').read_text()))
    assert '--permission-prompt-tool' not in argv, argv


def permission_bypass(w):
    w.opened()
    got = texts(w.run('t1', 'Use a tool [fixture:ask_tool,reply=Done]'))
    assert got == ['Done [tool ran]'], got


# 8. Ownership of Claude and its tools ----------------------------------------
def tool_running(w, extra=''):
    w.opened()
    w.send(*turn('t1', f'Run it [fixture:tool_sleep=47{extra}]'))
    return pid_of(w, 'claude.pid'), pid_of(w, 'tool.pid')


def parent(pid):
    return int(pathlib.Path(f'/proc/{pid}/stat').read_text().rsplit(')', 1)[1].split()[1])


def bridge_killed(w, extra='', victim=parent):
    """Nothing of it is left by the time the outcome is reported."""
    claude, tool = tool_running(w, extra)
    os.kill(victim(claude), signal.SIGKILL)
    out = w.wait('outcome', 5, turn='t1')
    left = [p for p in (claude, tool) if running(p)]
    assert out and out['result']['result'] == 'uncertain', out
    assert not left, f'{left} of Claude {claude} and its tool {tool} outlived the bridge'
    assert texts(w.run('t2', 'Again')), 'the session does not serve again'


def adapter_closed(w):
    """The core goes away and the turn does not finish by itself: the adapter
    keeps it, with Claude and its tool, until the next one asks for its end."""
    claude, tool = tool_running(w)
    native = next(e['native_session'] for e in w.seen if e.get('event') == 'opened')
    w.p.stdin.close()
    time.sleep(3)
    assert w.p.poll() is None and running(claude) and running(tool), 'a restart of the core cut the turn'
    after = Worker(TARGET, 'claude-agent-sdk', native=native, root=w.root)
    try:
        after.opened()  # it recovers no turn: nobody waits for this one
        assert not running(claude) and not running(tool), 'opened beside the Claude before it'
        assert w.p.wait(5) is not None
    finally:
        after.close()


def bridge_killed_eof(w):
    """Claude leaves as soon as it loses the bridge, before its tool."""
    bridge_killed(w, ',eof_exit')


def claude_killed(w):
    bridge_killed(w, victim=lambda claude: claude)


def adapter_killed(w, extra=''):
    claude, tool = tool_running(w, extra)
    w.p.kill()
    until(f'Claude {claude} outlived the adapter', lambda: not running(claude), 12)
    until(f'the tool {tool} outlived the adapter', lambda: not running(tool), 2)


def adapter_killed_eof(w):
    adapter_killed(w, ',eof_exit')


def supervisor_killed(w):
    """The owner itself is killed, then the turn stopped: nothing is left."""
    claude, tool = tool_running(w, ',eof_exit')
    bridge = parent(claude)
    os.kill(parent(bridge), signal.SIGKILL)
    w.send({'op': 'interrupt', 'turn': 't1'})
    w.close()
    until('something outlived its owner', lambda: not any(map(running, (bridge, claude, tool))), 3)


# 9. Leaving at rest (contract 1.16) ------------------------------------------
RESTS = {'state': 'rests'}


def asked(w, timeout=12):
    """The core asks this worker whether it is at rest: its answer."""
    w.send({'op': 'close_at_rest'})
    ev = w.wait('close', timeout)
    assert ev, f'no answer: {w.seen[-4:]}'
    return ev['answer']


def ended(w, timeout=20):
    """It ends in order, and Claude with it."""
    assert w.p.wait(timeout) == 0, w.p.returncode
    if (w.state / 'claude.pid').exists():
        gone(w)


def left(w):
    """At rest, it leaves as soon as it is told."""
    w.send({'op': 'leave'})
    ev = w.wait('close', 20)
    assert ev and ev['answer'] == {'state': 'closed'}, w.seen[-4:]
    ended(w)


def withdrawn(w, shut, timeout=20):
    """It had said that it is at rest, and says that it is not."""
    ev = w.wait('close', timeout)
    assert ev and ev['answer']['state'] == 'stays' and ev['answer']['shut'] is shut, w.seen[-4:]
    return ev['answer']['why']


def late(w):
    return [e['text'] for e in w.seen if e['event'] == 'late_text']


def leaves_at_rest(w):
    w.opened()
    assert texts(w.run('t1', 'Hello'))
    assert asked(w) == RESTS
    # That it was asked changes nothing.
    assert texts(w.run('t2', 'And now?'))
    assert asked(w) == RESTS
    left(w)


def leaves_unused(w):
    w.opened()
    assert asked(w) == RESTS
    left(w)


def leaves_after_its_turn(w):
    w.opened()
    w.send(*turn('t1', 'Work [fixture:slow=1500]'))
    assert w.wait('accepted', 10), w.seen
    said = asked(w)
    assert said['state'] == 'stays' and 't1' in said['why'], said
    w.send({'op': 'leave'})  # it did not accept: it does not leave
    assert texts(w.wait('outcome', 10, turn='t1')['result'])
    assert asked(w) == RESTS
    left(w)


def leaves_after_its_background(w):
    """Its work in the background holds it, by name, and so does the turn it
    wakes: that turn's words are told before the worker leaves."""
    w.opened()
    texts(w.run('t1', 'Start it [fixture:background=1500,wake_slow=1500]'))
    said = asked(w)
    assert said['state'] == 'stays' and 'work (local_bash)' in said['why'], said
    until('the task did not end', lambda: w.wait('background', 0.1, tasks=[]), 5)
    answers, end = [], time.time() + 20
    while not answers or answers[-1]['state'] == 'stays':
        assert time.time() < end, answers[-2:]
        answers.append(asked(w))
        time.sleep(0.2)
    assert late(w), answers
    left(w)


def woken_at_rest(w, unlisted='wake=unlisted'):
    """A turn that Claude opens by itself after it said that it is at rest:
    it says so at once, and the turn is a turn as always."""
    w.opened()
    texts(w.run('t1', f'Start it [fixture:background=3000,{unlisted},wake_slow=1500,wake_text=Woken words]'))
    assert asked(w) == RESTS
    at = time.time()
    withdrawn(w, False, 6)
    assert not late(w) and time.time() - at < 4, w.seen[-4:]
    w.send({'op': 'leave'})  # on its way as it woke
    until('no words', lambda: w.wait('late_text', 0.1), 6)
    assert late(w) == ['Woken words'], w.seen
    assert texts(w.run('t2', 'Still there?'))
    assert asked(w) == RESTS
    left(w)


def woken_as_it_leaves(w, how='wake_slow=3000', words='Kept words'):
    """A turn that Claude opens in the very moment its input closes: the close
    is withdrawn, that turn ends by itself and its words are kept, however long
    it is silent before; then the worker ends."""
    w.opened()
    texts(w.run('t1', f'Start it [fixture:background=600000,wake=at_close,{how},wake_text={words}]'))
    assert asked(w) == RESTS
    w.send({'op': 'leave'})
    withdrawn(w, True)
    ended(w, 30)
    w.wait('nothing', 0.5)
    assert late(w) == [words], w.seen
    assert not any(e['event'] == 'close' and e['answer']['state'] == 'closed' for e in w.seen), w.seen


def woken_late_as_it_leaves(w):
    """Its first word takes longer than anybody waits for a harness that does
    nothing."""
    woken_as_it_leaves(w, 'wake_late=16000', 'Late words')


def woken_unsaid_as_it_leaves(w):
    """Claude told only the task's end, after its `idle`."""
    woken_as_it_leaves(w, 'wake_late=16000,wake_unsaid=1', 'Late words')


def never_says_idle(w):
    w.opened()
    texts(w.run('t1', 'Hello'))
    said = asked(w)
    assert said['state'] == 'stays' and 'does not say whether it is idle' in said['why'], said
    assert texts(w.run('t2', 'Still here'))


TARGET = sys.argv[1] if len(sys.argv) > 1 else 'target/debug'
BOTH = ('claude-agent-sdk', 'claude-sdk')
BRIDGE = ('claude-agent-sdk',)
DEFAULT_MODE = {'options': ['permission-mode=default']}
CHECKS = [
    ('1 a Stop written with its prompt', stop_with_input, BOTH, {}),
    ('1 a Stop written with a steer', stop_with_steer, BOTH, {}),
    ('1 a Stop that Claude does not answer', stop_unproven, BRIDGE, {}),
    ('1 an early correction', early_steer, BOTH, {}),
    ('1 an early correction to a Claude that cannot cancel it', early_steer, BOTH, {'workspace': 'ws#oldqueue'}),
    ('1 an early correction and its Stop', early_steer_stopped, BOTH, {}),
    ('1 a Stop cancels a correction in the native queue', stop_queued, BOTH, {}),
    ('1 a Stop with a Claude that cannot cancel one', stop_queued, BOTH, {'workspace': 'ws#oldqueue'}),
    ('1 a Stop with one that Claude keeps', stop_queued, BOTH, {'workspace': 'ws#keepqueue'}),
    ('2 a lost steer equal to its prompt stays unconfirmed', lost_twin, BOTH, {}),
    ('2 of two equal steers the received one is confirmed', twins, BOTH, {}),
    ('2 a received steer equal to its prompt is confirmed once', received_twin, BOTH, {}),
    ('2 a steer taken in whose replay is lost is not confirmed', lost_answer, BOTH, {}),
    ('2 a steer that waited for the prompt was never given', unwritten, BOTH, {}),
    ('2 a steer that runs next ends with the turn', steer_runs_next, BOTH, {}),
    ('3 a subagent neither speaks nor ends the turn', nested, BOTH, {}),
    ('3 the answer in the result only, once', result_only, BOTH, {}),
    ('3 the final answer after an intermediate text, once', final_after_text, BOTH, {}),
    ('3 a turn that a tool hook ends stopped early', hook_stop, BOTH, {}),
    ('3 a late result stays with its turn', late_result, BOTH, {}),
    ('3 a continuation owns its answer', continuation, BOTH, {}),
    ('3 a repeated init leaves the running task listed', init_keeps_background, BOTH, {}),
    ('4 a refused initialize does not open', init_refused, BOTH, {'workspace': 'ws#refuse'}),
    ('4 a refused resume does not open', init_refused, BOTH,
     {'workspace': 'ws#refuse', 'native': '11111111-1111-4111-8111-111111111111'}),
    ('4 a refused initialize does not relocate', relocate_refused, BOTH, {}),
    ('5 default mode grants nothing', permission_default, BOTH, DEFAULT_MODE),
    ('5 bypass stays where it was chosen', permission_bypass, BOTH, {}),
    ('8 a killed bridge takes Claude and its tool', bridge_killed, BRIDGE, {}),
    *[(f'8 the same when Claude leaves first ({i})', bridge_killed_eof, BRIDGE, {}) for i in range(1, 9)],
    ('8 a killed Claude takes its tool', claude_killed, BRIDGE, {}),
    ('8 a closed adapter keeps its turn until the next one ends it', adapter_closed, BRIDGE, {}),
    ('8 a killed adapter takes Claude and its tool', adapter_killed, BRIDGE, {}),
    ('8 the same when Claude leaves first', adapter_killed_eof, BRIDGE, {}),
    ('8 a killed supervisor leaves nothing', supervisor_killed, BRIDGE, {}),
    ('9 at rest it leaves', leaves_at_rest, BOTH, {}),
    ('9 with no turn yet it leaves', leaves_unused, BOTH, {}),
    ('9 its turn holds it', leaves_after_its_turn, BOTH, {}),
    ('9 its work in the background and the turn that wakes hold it', leaves_after_its_background, BOTH, {}),
    ('9 a turn of its own after it said that it is at rest withdraws that', woken_at_rest, BOTH, {}),
    ('9 a turn that wakes as it leaves is not cut', woken_as_it_leaves, BOTH, {}),
    ('9 nor one that is silent for long before its first word', woken_late_as_it_leaves, BOTH, {}),
    ('9 nor one that Claude did not say it opened', woken_unsaid_as_it_leaves, BOTH, {}),
    ('9 a Claude that never says it is idle stays', never_says_idle, BOTH, {'workspace': 'ws#mute'}),
]


def main():
    target, routes = sys.argv[1], sys.argv[2:] or BOTH
    only = os.environ.get('CLAUDE_CHECKS', '')  # the checks whose name starts so
    failed = 0
    for route in routes:
        for name, fn, on, how in CHECKS:
            if route not in on or not name.startswith(only):
                continue
            w = Worker(target, route, **how)
            try:
                fn(w)
                print('PASS', route, name, flush=True)
            except Exception as ex:  # noqa: BLE001
                failed += 1
                print('FAIL', route, name + ':', repr(ex)[:600], flush=True)
            finally:
                for f in ('claude.pid', 'tool.pid'):
                    try:
                        os.kill(int((w.state / f).read_text()), signal.SIGKILL)
                    except (OSError, ValueError):
                        pass
                w.done()
    sys.exit(1 if failed else 0)


if __name__ == '__main__':
    main()
