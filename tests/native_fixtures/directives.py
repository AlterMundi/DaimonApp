"""The fixture directive vocabulary of the conformance suite, for native
fixture harnesses (core-spec A.4). Same keys and meaning as the reference
adapter's fixture backend (adapters/reference/src/fixture.rs); here a fake
*native* harness acts them out in its own protocol, so the real adapter's
translation is what the suite checks."""
import fcntl
import hashlib
import json
import os
import pathlib
import re
import subprocess
import time
import uuid

# look=MB: Antigravity's SDK face looks at a file of that size, which goes to its
# model endpoint in every request from then on; bulk=MB: a request with that much text;
# crossed=STEPS: its run fails by a 400 of the provider (r), crossed with a request of the
# subagent behind that the bridge drops for its size (l), whose end is told (c) or not;
# fails_waiting: its run fails while a task is behind, and its connection stays open.
KEYS = {'look', 'bulk', 'crossed', 'fails_waiting', 'wakeup', 'step_words', 'steer_late', 'steer_order', 'start_reply_late', 'reply', 'slow', 'hold', 'parts', 'private', 'quota_once', 'busy_once', 'quota_after_work',
        'crash_before_commit_once', 'crash_after_accept_once', 'lost_outcome_once', 'consult', 'arbiter',
        # person=WHAT/WHY opens something for the person, report=STATE:TEXT
        # says where the commission named in the prompt stands, with the tool.
        'person', 'report',
        # history=WORDS looks for them in the conversation's own record, and
        # history=sessions lists its sessions; the answer says what the tool said.
        'history',
        # record_add=TITLE records an agreement in the project's work record
        # and the answer says what the tool said; topic_goal=TO/CHANGE is the
        # goal tool on another conversation (CHANGE: show, pause, resume,
        # clear, set:OBJECTIVE; N?CHANGE only at revision N).
        # steer_goal (as topic_goal) and steer_consult=TO are called once an
        # input was steered into the turn, and the answer says what the tool
        # said (Claude's face only).
        # worker=LABEL|PATH registers external work whose end is the file PATH.
        # hand_over: with consult, no question: the person's message as it is.
        # steer_hand=TO hands over once an input was steered into the turn and,
        # refused, once more naming the last message it is told of.
        'record_add', 'topic_goal', 'steer_goal', 'steer_consult', 'steer_hand', 'hand_over', 'worker',
        'consulted_slow', 'goal', 'goal_clear', 'goal_read', 'hook_delay', 'env_probe', 'skill', 'mail', 'remember', 'steer_silent', 'soak', 'hold_file', 'native_goal_active', 'steer_drop', 'reply_empty', 'repeat_continuations', 'finish_after', 'tool_steps', 'stop_reason',
        # Claude's stream-JSON face only (tests/core_routes/claude_checks.py)
        'nested', 'result_only', 'safety_stops', 'refusal_retry', 'final', 'late_result', 'ask_tool', 'tool_sleep', 'steer_drop_first', 'eof_exit', 'says_first', 'queue_steers',
        # #1680: a tool runs, silent, for the turn's whole wait; work left in
        # the background wakes the session MS after the turn, for wake_slow.
        # With end_first, Claude streams a message's end before the message
        # itself, after a subagent's own message and end.
        # wake=silent says nothing, wake=notice only notifies (the next wake
        # reports for both), wake=early notifies before the turn's own result;
        # wake=at_close is never listed and wakes it as its input closes;
        # wake_late is how long it is silent before its first word;
        # with wake_unsaid Claude does not say that it runs then;
        # wake=deaf goes on when it is interrupted (deaf: the prompt's turn too);
        # wake_anon names no tool, wake_text is what it says;
        # with wake_folds it takes in what a person writes meanwhile, and ends once for both.
        # wake=turn: the end of such work opens a turn in Codex too, which does
        # so for no command (its own runner of goals opens such turns).
        # deaf: the harness never hears an interrupt, nor do its own turns; approval: Codex asks to
        # run a command, and approval.json keeps the answer.
        'deaf', 'approval',
        'long_tool', 'background', 'wake_slow', 'wake_late', 'wake_unsaid', 'end_first', 'wake', 'wake_anon', 'wake_text', 'wake_folds',
        # task_type: how Claude lists that work (local_agent for a subagent);
        # task_id: its task id instead of one of its own (ids repeat across
        # processes); list_anon: its list names no tool, only its
        # notification does.
        'task_type', 'task_id', 'list_anon',
        # cancelled: localharness's model cancels that work in the same turn.
        'cancelled',
        # leaves=SECONDS: a command of the model's leaves a process behind, of
        # which the harness says nothing.
        'leaves',
        # own_command: the turn waits for a command of its own (Claude).
        'own_command',
        # shell=FILE: the model runs that script in a login shell, as Codex
        # does; what it says goes to FILE.out. HARNESS_PATH is the PATH that a
        # shell which is not a login one has.
        'shell',
        # sub_command: that subagent left a command of its own, for MS (#1951);
        # sub_fails: it fails as it ends, instead of waiting for it.
        'sub_command', 'sub_fails',
        # #1687: how the model starts to work (see `first_work`), in a turn
        # or after the steer that carries it.
        # work_after is how long it thinks before that.
        'work_first', 'tool_ms', 'work_after', 'said_before_read', 'steer_seq',
        # #1791 review r2: the agent sends nothing for this long after it gets
        # a prompt (a cancel then finds it before any work).
        'quiet_start',
        # #1791 review r5: Antigravity, after the turn, asks to start a daemon
        # in a turn of its own and sends no update of it.
        'own_daemon',
        # #1665: a hook of a tool ends Claude's turn (`continue: false`).
        'hook_stop',
        # #1629, Antigravity's face: `asks` asks permission for these MCP
        # tools (SERVER/TOOL+SERVER/TOOL) in every shape it has for one;
        # `refuse` refuses the prompt once with this message; with
        # wake_stall the work in the background never ends by itself, and
        # wake_gap is the time between the two pieces of its report;
        # asked_quota runs out of quota once, right after asking to run a
        # command and before it reports that it did.
        # awaits is background work, for MS, whose end the prompt waits for;
        # background=next reports when the session's next prompt is answered.
        'asks', 'refuse', 'wake_stall', 'wake_gap', 'asked_quota', 'awaits',
        # #1631, Muse's face: the context its last model step reports, and
        # the reset its quota refusal names.
        'tokens', 'quota_reset',
        # The result of its work in the background is told in the turn that
        # runs then (wake_joins); an interrupt of its own turn takes effect
        # late, or is refused (wake_stop=late|refused).
        # With monitor it is of a kind that is told of after its process ended.
        'wake_joins', 'wake_stop', 'monitor',
        # #1555, Muse's face: the 3D job it saves in this turn, or in its own.
        'model', 'wake_model', 'late_model', 'accepted', 'check',
        # sends=A+B writes these files in the workspace and the answer names
        # them (A? is not written, /PATH is absolute); with `early` the first
        # draft does too (early=bare ends with the name, early=line with its
        # newline, else another begins), as a complete message with `message`
        # (Codex, Claude, Muse); with `quoted` it only shows how that is written.
        # tail=TEXT is the last line of that answer.
        # aside=A names it in a text that is not in the answer: commentary
        # (Codex, Muse), a draft that is given up (Claude), a thought (ACP).
        'sends', 'early', 'quoted', 'message', 'tail', 'aside',
        # #1802: the harness compacts its context during the turn (Claude's
        # compact_boundary, Codex's contextCompaction item). compact=ask also
        # runs its SessionStart hooks before the model goes on (#1914), all at
        # once; compact=step one after the other; compact=sub in a subagent
        # it started; compact=cut leaves it after its first hook (Claude)
        # or with nobody to read it (Codex); compact=back the last hook first;
        # compact=twice two of them before either's hook (Codex). The record
        # keeps what they gave (`restored`). Muse and localharness only tell it.
        'compact',
        # usage=A+B: its provider tells that A % of the five-hour limit and B %
        # of the weekly one are used (Claude, Codex).
        'usage',
        # consulted_do=A=1+B is the directives of the question.
        'consulted_do',
        # Codex's face (#BrainStorm, 2026-12-20): the model spawns a subagent,
        # which works and answers in its own thread; it is sent a followup and
        # answers again, all before the turn's own answer. Claude's face only
        # starts one. Either record keeps what its SubagentStart hook gave it.
        # The word STARTS_A_SUBAGENT says the same where a directive cannot go,
        # as in an answer that comes back.
        'subagent',
        # #1784: about names the project of the consultation, and consult=own
        # asks the conversation's own side for it. tool=NAME calls this tool of
        # the Gateway, with tool_args=KEY:VALUE+...; the answer says what it
        # replied. consulted_do=A=1+B is the directives of the question.
        'about', 'tool', 'tool_args', 'consulted_do'}

# What the Gateway gives after a compaction quotes earlier messages, their
# directives with them: a model does not act on a quote (#1802).
# Nor on what a return says was written since its question.
RECORD = re.compile(r'\[Gateway record, given again\].*?\[end of the Gateway record\]'
                    r'|Since the question, the human also wrote: [^\n]*', re.S)


def mark(state, what):
    """What a turn that nobody gave did, for the checks (`own-turns`)."""
    with open(pathlib.Path(state) / 'own-turns', 'a') as f:
        f.write(what + '\n')


LEFT = {}  # what a prompt left behind, once for each


def parse(text):
    d = {}
    text = RECORD.sub('', text)
    if 'STARTS_A_SUBAGENT' in text:
        d['subagent'] = True
    for block in re.findall(r'\[fixture:([^\]]*)\]', text):
        for item in block.split(','):
            key, _, value = item.partition('=')
            key = key.strip()
            if key in KEYS:
                d[key] = value.strip() if value else True
    if 'leaves' in d and text not in LEFT:
        LEFT[text] = subprocess.Popen(['sleep', d['leaves']], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    if 'shell' in d and text not in LEFT:
        LEFT[text] = True
        with open(d['shell'] + '.out', 'w') as out:
            subprocess.run(['bash', '-lc', '. ' + d['shell']], stdin=subprocess.DEVNULL, stdout=out, stderr=out,
                           env={**os.environ, 'HARNESS_PATH': os.environ.get('PATH', '')})
    return d


def unruled(text):
    """Without the kit's rule of the first words (#1687), which no model
    repeats and only the last input of a prompt carries."""
    return re.sub(r'\n\[Before any tool call, [^\]]*\]', '', text)


def strip(text):
    """The text without its directives."""
    text = unruled(text)
    return re.sub(r'\[fixture:[^\]]*\]', '', text).strip()


def first_work(native, d, text, say, start, finish, asked=None, note=None):
    """A model that works (#1687). `work_first=speak` says what it will do
    and then calls its tool, and `note` says it as Claude's notes between tool
    calls come; `parallel` calls two tools at once without a
    word, and `obey` one: both speak once they are asked to; `mute` never
    does. `start(tools, step)` calls tools in one model message and returns
    those that run; `finish(tool)` is after their work, `tool_ms` later.
    `asked()` tells whether the model was steered, where nothing refuses."""
    mode = d.get('work_first')
    if not mode:
        return
    time.sleep(float(d.get('work_after') or 0) / 1000.0)
    name = strip(text).split('\n\n')[-1].split(': ', 1)[-1][:40]
    if mode == 'note':
        mode, say = 'speak', note or say
    both, refusals = mode == 'parallel', 0
    for step in range(1 if mode == 'speak' else 5):
        told = mode in ('obey', 'parallel', 'mute') and (refusals or (asked and asked()))
        if mode == 'speak' or (told and mode != 'mute'):
            say(f'Understood: {name}')
            mode = 'spoke'
        tools = [f'w{step}a', f'w{step}b'] if both else [f'w{step}']
        ran = start(tools, f'msg-{uuid.uuid4()}')
        refusals += len(ran) < len(tools)
        if ran:
            time.sleep(float(d.get('tool_ms') or 300) / 1000.0)
        for tool in ran:
            finish(tool)
            native.record.setdefault('effects', []).append(
                {'tool': tool, 'for': name, 'refusals': refusals, 't': time.time()})
            native.save()
        if ran and (asked is None or mode == 'spoke' or step >= 2):
            return


def silent(cwd):
    """A workspace that is never confirmed: by its name, or while it has this file."""
    return cwd.endswith('#silent') or (pathlib.Path(cwd) / '.silent').exists()


class Native:
    """The fixture's native record and its one-time switches (shared by every
    session of the state directory)."""

    def __init__(self, state, session, workspace):
        self.state = pathlib.Path(state)
        self.state.mkdir(parents=True, exist_ok=True)
        safe = re.sub(r'[^A-Za-z0-9-]', '_', session)
        self.path = self.state / f'native-{safe}.json'
        self.record = {'id': session, 'workspace': workspace, 'identity': None, 'seed': None,
                       'history': [], 'turns': 0}
        if self.path.exists():
            try:
                self.record = json.loads(self.path.read_text())
            except ValueError:
                pass
        self.record['workspace'] = workspace

    def save(self):
        tmp = self.path.with_suffix('.tmp')
        tmp.write_text(json.dumps(self.record, indent=1))
        tmp.replace(self.path)

    def received(self, via, text):
        self.record['history'].append({'via': via, 'text': text, 'original': None, 't': time.time()})
        self.save()
        for name in str(parse(text).get('sends') or '').split('+'):
            if name and not name.endswith('?'):
                (pathlib.Path(self.record['workspace']) / name).write_text(f'{name} of {self.record["id"]}')

    def restored(self, parts):
        """What the hooks that run after a compaction gave."""
        self.record.setdefault('restored', []).append({'parts': [p for p in parts if p], 't': time.time()})
        self.save()

    def subagent(self, answer):
        """What the SubagentStart hook gave a subagent that starts."""
        given = (answer.get('hookSpecificOutput') or {}).get('additionalContext')
        self.record.setdefault('subagents', []).append(given)
        self.save()

    def once(self, key, text):
        # Once per input carrying the directive, whatever else shares its turn.
        blocks = [b for b in text.split('\n\n') if '[fixture:' in b and key in b] or [text]
        # Sent again, it can carry the core's note of what came after it, and
        # with it the line that says how a message of several lines is given.
        said = re.split(r'\n *\[core: what is quoted here,', unruled(blocks[0]))[0]
        said = re.sub(r'^\[Each message below begins [^\]]*\]\n', '', said)
        tag = key + '@' + hashlib.sha256(said.encode()).hexdigest()[:16]
        lock = self.state / 'fixture-once.lock'
        with open(lock, 'a') as f:
            fcntl.flock(f, fcntl.LOCK_EX)
            path = self.state / 'fixture-once.json'
            seen = json.loads(path.read_text()) if path.exists() else []
            if tag in seen:
                return False
            seen.append(tag)
            path.write_text(json.dumps(seen))
            return True


def version(state):
    p = pathlib.Path(state) / 'harness-version'
    return p.read_text().strip() if p.exists() else 'fixture-1'


class Mcp:
    """An MCP client of the controller helper the adapter configured. Every
    launch strips the environment, as a harness may (F16)."""

    def __init__(self, command, args, refuses=None):
        self.refuses = refuses
        self.proc = subprocess.Popen([command, *args], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                     stderr=subprocess.DEVNULL, env={}, text=True)
        self.n = 0
        self.call('initialize', {'protocolVersion': '2025-06-18', 'capabilities': {},
                                 'clientInfo': {'name': 'native-fixture', 'version': '1'}})

    def call(self, method, params):
        self.n += 1
        self.proc.stdin.write(json.dumps({'jsonrpc': '2.0', 'id': self.n, 'method': method, 'params': params}) + '\n')
        self.proc.stdin.flush()
        while True:
            line = self.proc.stdout.readline()
            if not line:
                return None
            msg = json.loads(line)
            if msg.get('id') == self.n:
                return msg.get('result')

    def tool(self, name, arguments):
        if self.refuses:
            listed = {t['name']: t for t in (self.call('tools/list', {}) or {}).get('tools', [])}
            refusal = self.refuses(listed.get(name, {}))
            if refusal:
                return False, refusal
        r = self.call('tools/call', {'name': name, 'arguments': arguments}) or {}
        text = ''.join(c.get('text', '') for c in r.get('content', []))
        return (not r.get('isError'), text)

    def close(self):
        try:
            self.proc.stdin.close()
            self.proc.wait(5)
        except Exception:  # noqa: BLE001
            self.proc.kill()


def controller(mcp_spec, d, prompt, refuses=None):
    """The model's controller calls a directive asks for; returns what the
    answer says about them. `refuses(tool)` is the harness's own refusal of a
    listed tool, if any."""
    if not mcp_spec:
        return None, None
    consulted = hook = None
    need = d.get('consult') or d.get('arbiter') or d.get('goal') or d.get('goal_clear') or d.get('goal_read') or d.get('env_probe') or d.get('person') or d.get('report') or d.get('record_add') or d.get('topic_goal') or d.get('worker') or d.get('tool') or d.get('history')
    if not need:
        return None, None
    m = Mcp(*mcp_spec, refuses)
    try:
        target = d.get('consult') or d.get('arbiter')
        if target:
            q = strip(prompt)
            if d.get('consulted_slow'):
                q += f" [fixture:slow={d['consulted_slow']}]"
            if d.get('consulted_do'):
                q += f" [fixture:{d['consulted_do'].replace('+', ',')}]"
            ok, text = m.tool('consult', {**({} if target == 'own' else {'to': target}),
                                          **({} if d.get('hand_over') else {'question': q}),
                                          'scope': 'arbiter' if d.get('arbiter') else 'conversation',
                                          'visibility': 'shared' if target == 'own' else 'private',
                                          **({'project': d['about']} if d.get('about') else {}),
                                          **({'hold': {'file': d['hold_file']}} if d.get('hold_file') else {})})
            if ok:
                try:
                    consulted = json.loads(text).get('consultation') or text
                except ValueError:
                    consulted = text
            else:
                consulted = 'refused:' + text
        if d.get('tool'):
            pairs = [a.partition(':') for a in str(d.get('tool_args') or '').split('+') if a]
            hook = m.tool(d['tool'], {k: v for k, _, v in pairs})[1]
        if d.get('goal'):
            m.tool('goal_set', {'objective': d['goal']})
        if d.get('goal_clear'):
            m.tool('goal_clear', {})
        if d.get('goal_read'):
            hook = 'goal read ' + m.tool('goal_get', {})[1]
        if d.get('history'):
            hook = 'history said ' + m.tool('history', {} if d['history'] == 'sessions' else {'query': d['history']})[1]
        if d.get('person'):
            what, why = d['person'].split('/', 1)
            m.tool('report', {'state': 'blocked', 'what': what, 'text': why})
        if d.get('report'):
            state, _, why = d['report'].partition(':')
            named = re.search(r'commission (\S+), which is still open', prompt)
            m.tool('report', {'commission': named[1] if named else '', 'state': state, 'text': why})
        if d.get('record_add'):
            ok, text = m.tool('record_add', {'title': d['record_add']})
            hook = f'record_add {"ok" if ok else "refused"}: {text}'
        if d.get('worker'):
            label, path = d['worker'].split('|', 1)
            m.tool('register_worker', {'label': label, 'file': path, 'every_seconds': 10})
        if d.get('topic_goal'):
            topic_goal(m, d['topic_goal'])
        if d.get('env_probe'):
            ok, text = m.tool('status', {})
            try:
                hook = 'hook ok ' + json.loads(text)['placeholders']['seat_proxy']
            except (ValueError, KeyError, TypeError):
                hook = 'hook failed: ' + text
    finally:
        m.close()
    return consulted, hook


def topic_goal(m, what):
    to, change = what.split('/', 1)
    revision, asked, then = change.partition('?')
    change, _, objective = (then if asked else change).partition(':')
    return m.tool('goal_get' if change == 'show' else f'goal_{change}', {
        'conversation': to, **({'objective': objective} if objective else {}),
        **({'if_revision': int(revision)} if asked else {})})


def after_steer(mcp_spec, d, prompt):
    """steer_goal and steer_consult, as the answer says them."""
    if not (d.get('steer_goal') or d.get('steer_consult') or d.get('steer_hand')):
        return None
    m = Mcp(*mcp_spec)
    try:
        if d.get('steer_hand'):
            hand = {'to': d['steer_hand'], 'visibility': 'shared'}
            ok, text = m.tool('consult', hand)
            said = f'after the steer: {"done" if ok else "refused"} {text}'
            if not ok:
                last = text.splitlines()[-1].split(': ', 1)[0]
                ok, text = m.tool('consult', {**hand, 'message': last})
                said += f'\nand then: {"done" if ok else "refused"} {text}'
            return said
        ok, text = topic_goal(m, d['steer_goal']) if d.get('steer_goal') else m.tool('consult', {
            'to': d['steer_consult'], 'question': f"{strip(prompt)} [fixture:slow={d.get('consulted_slow') or 40}]",
            'visibility': 'private'})
        return f'after the steer: {"done" if ok else "refused"} {text}'
    finally:
        m.close()


def shared_skill(spec, name):
    """skill=NAME: the owner's server of shared skills lists them and gives one."""
    if not spec:
        return 'no shared skills'
    m = Mcp(spec['command'], spec.get('args', []))
    try:
        listed = m.tool('shared_skill', {})
        return f'{listed} {m.tool("shared_skill", {"name": name})}'
    finally:
        m.close()


def tribe_mail(spec, text, refuses):
    """mail=TEXT: the session reads the tribe's inbox and replies TEXT to its
    latest message, with the server of its list. `refuses(tool)` as above."""
    if not spec:
        return 'no tribe mail'
    m = Mcp(spec['command'], spec.get('args', []), refuses)
    try:
        ok, inbox = m.tool('messaging_inbox', {'channel_id': 'tribe', 'limit': 5})
        if not ok:
            return f'inbox refused: {inbox}'
        latest = json.loads(inbox)['items'][-1]
        ok, sent = m.tool('messaging_reply', {'channel_id': 'tribe', 'received_channel_id': 'tribe', 'message_id': latest['message_id'],
                                              'send_id': str(uuid.uuid4()), 'text': text})
        return f'read {latest["text"]!r}, reply {"sent" if ok else "refused"}: {sent}'
    finally:
        m.close()


def remember(spec, text, refuses):
    """remember=TEXT: the session writes TEXT with the memory server of its
    list, and the answer says what the tool said."""
    if not spec:
        return 'no memory writer'
    m = Mcp(spec['command'], spec.get('args', []), refuses)
    try:
        ok, said = m.tool('dmk_remember', {'text': text})
        return f'memory {"written" if ok else "refused"}: {said}'
    finally:
        m.close()


def signed(servers, d, hook, refuses=None):
    """mail and remember, with the servers this session was given."""
    if d.get('mail'):
        hook = tribe_mail(servers.get('matrix_chat'), d['mail'], refuses)
    if d.get('remember'):
        hook = '; '.join(filter(None, [hook, remember(servers.get('dmk_curate'), d['remember'], refuses)]))
    return hook


def usage(d):
    """(minutes, percent used, reset in seconds) of each limit it is told."""
    used = [int(n) for n in str(d.get('usage') or '').split('+') if n]
    return [(m, n, int(time.time()) + m * 30) for m, n in zip((300, 10080), used)]


def naming(d):
    """The lines of an answer that name the files it sends."""
    lines = [f'<daimon-file>{n.rstrip("?")}</daimon-file>' for n in str(d.get('sends') or '').split('+') if n]
    return '\n'.join(['```', *lines, '```'] if d.get('quoted') else lines)


def aside(d):
    return f'I could send this:\n{naming({"sends": d["aside"]})}'


def compose(prompt, d, *told, **more):
    parts = answer_parts(prompt, d, *told, **more)
    if d.get('sends') and len(parts) < 2:
        return ['\n'.join([*parts[-1:], naming(d), *([d['tail']] if d.get('tail') else [])])]
    return parts


def answer_parts(prompt, d, consulted, steered, hook, earlier, continuation=None, memory=()):
    if d.get('reply_empty'):  # a continuation's are its goal's objective's
        return []
    if continuation is not None:
        text = continuation
    elif d.get('reply'):
        text = d['reply']
    elif consulted:
        text = f'Consulting ({consulted}); I will answer when it returns.'
    else:
        text = f'Reply: {strip(prompt)} (I remember {earlier} earlier messages)'
    for s in steered:
        text += f' Also incorporated: "{strip(s)}".'
    if strip(prompt).startswith('conversation:'):
        # Answering a consultation's return, the session takes into account the
        # corrections it received meanwhile (it remembers its own history).
        for h in memory:
            if 'Correction:' in h['text'] and h['text'] != prompt:
                text += f' Taking into account: "{strip(h["text"])}".'
    if hook:
        text += f' [{hook}]'
    n = int(d.get('parts') or 1) if str(d.get('parts', '1')).isdigit() else 1
    if n <= 1:
        return [text]
    return [f'({i}/{n}) {text}' for i in range(1, n + 1)]


def soak_mark(state, d, kind, once=None):
    """The parity soak's native timeline (committed, first_text, terminal),
    on the host's monotonic clock, for an original carrying [fixture:soak=KEY]."""
    key = d.get('soak')
    if not key or (once is not None and kind in once):
        return
    if once is not None:
        once.add(kind)
    with open(pathlib.Path(state) / 'soak-events.jsonl', 'a') as f:
        f.write(json.dumps({'key': key, 'kind': kind, 't': time.monotonic(), 'pid': os.getpid()}) + '\n')


def working(d):
    """The first draft a fixture shows; it carries the soak key."""
    if d.get('early'):
        return f'Working\n{naming(d)}' + {'bare': '', 'line': '\n'}.get(d['early'], '\n<daimon-fi')
    return f"soak:{d['soak']} working" if d.get('soak') else 'Working'
