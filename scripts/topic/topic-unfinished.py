"""Count a Topic session's unfinished native work: its own turn and its subagents, as the harness itself records them.

usage: topic-unfinished.py HARNESS SESSION MAIN_PID [-v]
A turn the harness opens by itself (a background result) is not a core turn, so it is only visible here.
claude: claude-unfinished.py (finished = the last message is a final end_turn, unchanged for 120 s; 6 h bound).
codex:  the same rule on the session's rollout and on every rollout its app-server holds open (its subagents):
        finished = the last turn event is task_complete or turn_aborted, unchanged for 120 s; 6 h bound.
antigravity: the session's adapter (over the SDK runtime) has no turn at work, says that nothing goes on after one (a
        subagent, a task: `works` of its health file, null at rest), and no trajectory in its store, the session's or
        a subagent's, was written for 120 s. A command of either is a process, seen by deploy-topic.sh.
muse:   its adapter has no turn at work, and in every log that the Muse below it holds open (the session it runs, a subagent's) each run and each task
        that began has its end, each result left for a later turn was told in one, and nothing was written for 120 s. That is what Muse itself calls
        quiescent, which only its adapter can ask it. A command or a subagent in the background is a task with no end; those of a process that ended,
        ended with it. A schedule is not counted: it is in a store of its own, and nothing of it runs until its hour.
reference: it answers inside its core turn and starts nothing by itself: 0.
A session whose core never ran a turn has no transcript yet, and nothing to finish: 0, told by the core's own store.
Missing evidence (no session, no transcript, no app-server, an unreadable file) prints 99: busy.
Another harness too, and exits 6: it would be busy for ever, and who asked has to say so.
"""
import glob, json, os, re, sqlite3, subprocess, sys, time
HOME = os.path.expanduser('~')
VERBOSE = '-v' in sys.argv


def say(*words):
    if VERBOSE:
        print(*words, file=sys.stderr)


def never_ran(main):
    """Whether the core of this entry has no turn at all, by its store (the entry's command line names its directory)."""
    entry = next(a for a in open(f'/proc/{main}/cmdline').read().split('\0') if a.endswith('entry.json'))
    store = sqlite3.connect(f'file:{os.path.dirname(os.path.join(os.readlink(f"/proc/{main}/cwd"), entry))}/core/core.sqlite?mode=ro', uri=True)
    return store.execute("SELECT count(*) FROM docs WHERE kind = 'conversation'").fetchone()[0] > 0 and not store.execute("SELECT count(*) FROM docs WHERE kind = 'turn'").fetchone()[0]


def claude(session, main):
    if not glob.glob(f'{HOME}/.local/state/claude-altermundi/*/config/projects/*/{session}.jsonl'):
        if never_ran(main):
            say('no turn yet')
            return 0
        raise LookupError('no transcript of the session')
    helper = os.path.join(os.path.dirname(os.path.abspath(__file__)), 'claude-unfinished.py')
    done = subprocess.run([sys.executable, '-I', helper, session] + ['-v'] * VERBOSE,
                          stdout=subprocess.PIPE, text=True, check=True, timeout=60)
    return int(done.stdout)


def tree(root):
    """The process and all it started."""
    children = {}
    for stat in glob.glob('/proc/[0-9]*/stat'):
        try:
            text = open(stat).read()
        except OSError:
            continue
        children.setdefault(int(text.rsplit(')', 1)[1].split()[1]), []).append(int(text.split()[0]))
    found = [root]
    for pid in found:
        found += children.get(pid, [])
    return found


def codex(session, main):
    if main <= 0 or not os.path.exists(f'/proc/{main}'):
        raise LookupError('the unit has no process')
    servers = [p for p in tree(main) if os.path.exists(f'/proc/{p}') and open(f'/proc/{p}/comm').read().strip() == 'codex']
    if not servers:
        raise LookupError('no codex app-server under the unit')
    own = glob.glob(f'{HOME}/.codex/sessions/*/*/*/rollout-*-{session}.jsonl')
    if not own:
        raise LookupError('no rollout of the session')
    held = set()
    for pid in servers:
        for fd in os.listdir(f'/proc/{pid}/fd'):
            try:
                path = os.readlink(f'/proc/{pid}/fd/{fd}')
            except FileNotFoundError:
                continue
            if re.search(r'/rollout-[^/]*\.jsonl$', path):
                held.add(path)
    count = 0
    for path in sorted(held | set(own)):
        age = time.time() - os.path.getmtime(path)
        if age > 6 * 3600:
            say('old', os.path.basename(path), int(age))
            continue
        last = None
        for line in open(path, errors='replace'):
            try:
                record = json.loads(line)
            except ValueError:
                continue
            kind = (record.get('payload') or {}).get('type')
            if record.get('type') == 'event_msg' and kind in ('task_started', 'task_complete', 'turn_aborted'):
                last = kind
        busy = age < 120 or last not in ('task_complete', 'turn_aborted')
        say('BUSY' if busy else 'done', os.path.basename(path), int(age), last)
        count += busy
    return count


def adapter_state(main, program, name):
    """The state directory of the one adapter below the entry, and its command line in pairs."""
    if main <= 0 or not os.path.exists(f'/proc/{main}'):
        raise LookupError('the unit has no process')
    commands = []
    for pid in tree(main):
        try:
            commands.append(open(f'/proc/{pid}/cmdline').read().split('\0'))
        except FileNotFoundError:
            continue
    adapter = [c for c in commands if os.path.basename(c[0]) == program and '--state-dir' in c]
    if len(adapter) != 1:
        raise LookupError(f'{len(adapter)} adapters of {name} under the unit')
    given = list(zip(adapter[0], adapter[0][1:]))  # the last of each counts, as the adapter reads them
    return [v for a, v in given if a == '--state-dir'][-1], given


def antigravity(session, main):
    state, given = adapter_state(main, 'daimon-agy-sdk-adapter', 'Antigravity')
    root = ([v[12:] for a, v in given if a == '--option' and v.startswith('storage-dir=')] or [''])[-1] or f'{state}/agy-sdk'
    count = json.load(open(f'{state}/adapter-{session}.json'))['busy'] is not None
    say('BUSY' if count else 'done', 'the turn of the adapter')
    # A subagent that thinks writes nothing for minutes. An adapter of before has no `works`: its turn stays open instead.
    works = json.load(open(f'{state}/agy-sdk-health.json')).get('works')
    say('BUSY' if works else 'done', 'after a turn:', works)
    count += works is not None
    if not os.path.exists(f'{root}/store/{session}.db'):
        if never_ran(main):
            say('no turn yet')
            return int(count)
        raise LookupError('no trajectory of the session')
    for path in sorted(glob.glob(f'{root}/store/*.db') + glob.glob(f'{root}/store/*.db-wal')):
        age = time.time() - os.path.getmtime(path)
        say('BUSY' if age < 120 else 'done', os.path.basename(path), int(age))
        count += age < 120
    return int(count)


def muse_records(path):
    """What Muse wrote, in order. A line is one of three: a record, a transaction that holds its records as nested texts, or the mark of a piece of a
    tool's output that it did not keep. Any other may be work that goes on, and so may a record with a part of another shape: it raises, never left out."""
    def read(value, shape):
        if not isinstance(value, shape) or not value:
            raise ValueError('a log of Muse of another shape')
        return value
    for line in open(path, encoding='utf-8'):
        entry = read(json.loads(line), dict)
        form, = entry.keys() & {'payload_type', 'children', 'omitted_record'}
        if form == 'omitted_record':
            if entry[form]['omission_class'] != 'task_tool_delta_v1':
                raise ValueError('Muse left out a record that may matter')
            continue
        for record in [entry] if form == 'payload_type' else [json.loads(c['record_json']) for c in read(entry[form], list)]:
            kind, payload, event = read(record['payload_type'], str), read(record['payload'], dict), None
            if kind == 'runtime.session.task' or kind == 'runtime.session' and read(payload['kind'], str) in ('run', 'task'):
                event = read(payload['event'], dict)
                read(event['kind'], str)
            yield kind, payload, event


def muse(session, main):
    state, _ = adapter_state(main, 'daimon-acp-adapter', 'Muse')
    count = json.load(open(f'{state}/adapter-{session}.json'))['busy'] is not None
    say('BUSY' if count else 'done', 'the turn of the adapter')
    try:  # the session that goes on from the one the core knows
        runs = json.load(open(f'{state}/muse-session-{session}.json'))['session']
    except FileNotFoundError:
        runs = session
    held = set()
    for pid in tree(main):
        try:
            links = [os.readlink(f'/proc/{pid}/fd/{fd}') for fd in os.listdir(f'/proc/{pid}/fd')]
        except FileNotFoundError:
            if os.path.exists(f'/proc/{pid}'):
                raise  # it closed one meanwhile: it works
            continue
        held.update(p for p in links if re.search(r'/sessions/.*/session\.jsonl$', p))
    if not any(os.path.basename(os.path.dirname(p)) == runs for p in held):
        raise LookupError('no Muse holds the log of the session')
    for path in sorted(held):
        age, begun, going, untold = time.time() - os.path.getmtime(path), False, set(), []
        for kind, payload, event in muse_records(path):
            if kind == 'session.started':  # by a process: what ran in the one before ended with it, and what it had to tell is kept
                begun, going = True, set()
            if event is None:
                continue
            what = event['kind']
            if kind == 'runtime.session.task' or payload['kind'] == 'task':
                if what in ('proposed', 'started'):
                    going.add(('task', event['task_id']))
                elif what in ('completed', 'failed', 'cancelled', 'rejected'):
                    going.discard(('task', event['task_id']))
            elif what == 'started':
                going.add(('run', payload['run_id']))
            elif what == 'terminal':
                going.discard(('run', payload['run_id']))
            elif what == 'inbox_item_queued':
                untold.append(event['source'])
            elif what == 'inbox_item_drained' and event['delivery_snapshot']['source'] in untold:
                untold.remove(event['delivery_snapshot']['source'])
        if not begun:
            raise LookupError('a log of Muse that does not say when it began')
        say('BUSY' if age < 120 or going or untold else 'done', os.path.basename(os.path.dirname(path)), int(age), *sorted(going), f'{len(untold)} not told')
        count += len(going) + len(untold) or age < 120
    return int(count)


RULES = {'claude': claude, 'codex': codex, 'antigravity': antigravity, 'muse': muse, 'reference': lambda session, main: 0}
try:
    harness, session, main = sys.argv[1:4]
    if harness not in RULES:
        say(f'no rule for the harness {harness!r}')
        print(99)
        sys.exit(6)
    if not re.fullmatch(r'[0-9A-Za-z-]{8,}', session):
        raise LookupError('no session id')
    print(RULES[harness](session, int(main or 0)))
except Exception as error:  # what cannot be read counts as busy
    say('no evidence:', error)
    print(99)
