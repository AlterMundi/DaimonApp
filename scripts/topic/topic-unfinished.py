"""Count a Topic session's unfinished native work: its own turn and its subagents, as the harness itself records them.

usage: topic-unfinished.py HARNESS SESSION MAIN_PID [-v]
A turn the harness opens by itself (a background result) is not a core turn, so it is only visible here.
claude: claude-unfinished.py (finished = the last message is a final end_turn, unchanged for 120 s; 6 h bound).
codex:  the same rule on the session's rollout and on every rollout its app-server holds open (its subagents):
        finished = the last turn event is task_complete or turn_aborted, unchanged for 120 s; 6 h bound.
antigravity: the session's adapter (over the SDK runtime) has no turn at work, says that nothing goes on after one (a
        subagent, a task: `works` of its health file, null at rest), and no trajectory in its store, the session's or
        a subagent's, was written for 120 s. A command of either is a process, seen by deploy-topic.sh.
reference: it answers inside its core turn and starts nothing by itself: 0.
A session whose core never ran a turn has no transcript yet, and nothing to finish: 0, told by the core's own store.
Missing evidence (no session, no transcript, no app-server, an unreadable file, another harness) prints 99: busy.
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
    # Where the session writes: a folder of the rotation of accounts, or the one that the unit itself gave its harness.
    bases = {f'{HOME}/.local/state/claude-altermundi/*/config'}
    for pid in tree(main) if main > 0 else ():
        try:
            given = open(f'/proc/{pid}/environ').read().split('\0')
        except OSError:
            continue
        bases |= {glob.escape(one.split('=', 1)[1]) for one in given if re.match('CLAUDE_CONFIG_DIR=.', one)}
    bases = sorted(bases)
    if not any(glob.glob(f'{base}/projects/*/{session}.jsonl') for base in bases):
        if never_ran(main):
            say('no turn yet')
            return 0
        raise LookupError('no transcript of the session')
    helper = os.path.join(os.path.dirname(os.path.abspath(__file__)), 'claude-unfinished.py')
    done = subprocess.run([sys.executable, '-I', helper, session, *bases] + ['-v'] * VERBOSE,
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
        if not never_ran(main):
            raise LookupError('no rollout of the session')
        say('no turn yet')  # Codex writes none before the first; what its app-server holds open is work all the same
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


def antigravity(session, main):
    if main <= 0 or not os.path.exists(f'/proc/{main}'):
        raise LookupError('the unit has no process')
    commands = []
    for pid in tree(main):
        try:
            commands.append(open(f'/proc/{pid}/cmdline').read().split('\0'))
        except FileNotFoundError:
            continue
    adapter = [c for c in commands if os.path.basename(c[0]) == 'daimon-agy-sdk-adapter' and '--state-dir' in c]
    if len(adapter) != 1:
        raise LookupError(f'{len(adapter)} adapters of Antigravity under the unit')
    given = list(zip(adapter[0], adapter[0][1:]))  # the last of each counts, as the adapter reads them
    state = [v for a, v in given if a == '--state-dir'][-1]
    root = ([v[12:] for a, v in given if a == '--option' and v.startswith('storage-dir=')] or [''])[-1] or f'{state}/agy-sdk'
    count = json.load(open(f'{state}/adapter-{session}.json')).get('busy') is not None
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


try:
    harness, session, main = sys.argv[1:4]
    if not re.fullmatch(r'[0-9A-Za-z-]{8,}', session):
        raise LookupError('no session id')
    if harness == 'claude':
        print(claude(session, int(main or 0)))
    elif harness == 'codex':
        print(codex(session, int(main or 0)))
    elif harness == 'antigravity':
        print(antigravity(session, int(main or 0)))
    elif harness == 'reference':
        print(0)
    else:
        raise LookupError(f'no rule for the harness {harness!r}')
except Exception as error:  # what cannot be read counts as busy
    say('no evidence:', error)
    print(99)
