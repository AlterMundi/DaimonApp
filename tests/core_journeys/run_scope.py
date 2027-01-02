"""One run of a test harness owns everything it starts and every temp file it writes.

`isolate()` re-runs the calling script as the leader of a new session (its
own process group) with TMPDIR set to a per-run directory, and stays behind as
a small supervisor that is the run's child subreaper. When the run ends,
however it ends (success, failure, an exception, SIGINT/SIGTERM/SIGHUP to the
supervisor), the supervisor stops the processes that provably belong to the
run (SIGTERM and SIGCONT, then SIGKILL) and removes the run directory.

A process belongs to the run when it is in the run's process group, when it
descends from the supervisor (as subreaper it adopts orphans, so a fixture that
daemonizes, like a tmux server, stays its descendant), or when its environment
carries DAIMON_TEST_RUN_DIR=<this run dir> (set by isolate() and inherited by
everything the run starts). A process that merely names the run directory (an
observer in another session, `ls`, `tail -f`) is never signalled.

Nested calls (a journey started by run_all.py) see DAIMON_TEST_RUN_DIR and
join the outer run. DAIMON_TEST_RUN_SCOPE=0 disables it, for debugging a
fixture after the run. Linux only; elsewhere it is a no-op.
"""
import ctypes
import os
import shutil
import signal
import sys
import tempfile
import time

RUN_DIR_ENV = 'DAIMON_TEST_RUN_DIR'
PR_SET_CHILD_SUBREAPER = 36
# A path that a message shows has no `_`: two of them are italics there, and the text that a check waits for is another.
tempfile._RandomNameSequence.characters = 'abcdefghijklmnopqrstuvwxyz0123456789'


def _stat(pid):
    """(ppid, pgid, start ticks) or None."""
    try:
        raw = open(f'/proc/{pid}/stat', 'rb').read().decode('utf-8', 'replace')
        rest = raw[raw.rindex(')') + 2:].split()
        return int(rest[1]), int(rest[2]), int(rest[19])
    except (OSError, ValueError, IndexError):
        return None


def _has_marker(pid, run_dir):
    try:
        env = open(f'/proc/{pid}/environ', 'rb').read()
    except OSError:
        return False
    return f'{RUN_DIR_ENV}={run_dir}'.encode() in env.split(b'\0')


def members(supervisor, pgid, run_dir):
    """{pid: start ticks} of this user's processes that belong to the run."""
    uid, procs = os.getuid(), {}
    for name in os.listdir('/proc'):
        if not name.isdigit() or int(name) == supervisor:
            continue
        try:
            if os.stat(f'/proc/{name}').st_uid != uid:
                continue
        except OSError:
            continue
        st = _stat(int(name))
        if st:
            procs[int(name)] = st
    found = {}
    for pid, (ppid, group, start) in procs.items():
        chain, seen = ppid, 0
        while chain in procs and chain != supervisor and seen < 128:
            chain, seen = procs[chain][0], seen + 1
        if group == pgid or chain == supervisor or _has_marker(pid, run_dir):
            found[pid] = start
    return found


def _signal(found, sig):
    for pid, start in found.items():
        st = _stat(pid)
        if st and st[2] == start:  # the same process, not a reused pid
            try:
                os.kill(pid, sig)
            except OSError:
                pass


def _reap():
    while True:
        try:
            pid, _ = os.waitpid(-1, os.WNOHANG)
        except ChildProcessError:
            return
        if pid == 0:
            return


def cleanup(pgid, run_dir, grace=5.0, supervisor=None):
    """Stop every process of the run, then remove its directory."""
    supervisor = os.getpid() if supervisor is None else supervisor
    found = members(supervisor, pgid, run_dir)
    _signal(found, signal.SIGTERM)
    _signal(found, signal.SIGCONT)
    deadline = time.monotonic() + grace
    while time.monotonic() < deadline:
        _reap()
        if not any((_stat(p) or (0, 0, None))[2] == s for p, s in found.items()):
            break
        time.sleep(0.1)
    found.update(members(supervisor, pgid, run_dir))
    _signal(found, signal.SIGKILL)
    time.sleep(0.1)
    _reap()
    shutil.rmtree(run_dir, ignore_errors=True)


def isolate(prefix):
    """Call first thing in a harness's entry script, before any temp file or child."""
    if os.environ.get(RUN_DIR_ENV) or os.environ.get('DAIMON_TEST_RUN_SCOPE') == '0' \
            or not sys.platform.startswith('linux'):
        return
    run_dir = tempfile.mkdtemp(prefix=f'{prefix}-run-')
    env = dict(os.environ, TMPDIR=run_dir, **{RUN_DIR_ENV: run_dir})
    argv = [sys.executable, *sys.orig_argv[1:]]
    sys.stdout.flush()
    sys.stderr.flush()
    try:  # orphans of the run (daemonized fixtures) are reparented to this supervisor
        ctypes.CDLL(None).prctl(PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0)
    except (OSError, AttributeError):
        pass  # the environment marker still identifies them
    pid = os.fork()
    if pid == 0:
        try:
            os.setsid()  # own session and process group; the supervisor keeps the terminal
            os.execve(sys.executable, argv, env)
        finally:
            os._exit(127)

    def forward(sig, _frame):
        try:
            os.killpg(pid, sig)
        except OSError:
            pass

    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(sig, forward)
    status = 1
    try:
        while True:
            try:
                _, raw = os.waitpid(pid, 0)
                status = os.waitstatus_to_exitcode(raw)
                break
            except InterruptedError:
                continue
            except ChildProcessError:
                break
    finally:
        cleanup(pid, run_dir)
    os._exit(status if status >= 0 else 128 - status)
