"""One run of a test harness owns everything it starts and every temp file it writes.

`isolate()` re-runs the calling script as the leader of a new session (its
own process group) with TMPDIR set to a per-run directory, and stays behind as
a small supervisor. When the run ends, however it ends (success, failure, an
exception, SIGINT/SIGTERM/SIGHUP to the supervisor), the supervisor:

1. stops the run's process group (SIGTERM and SIGCONT, then SIGKILL);
2. stops any other process of this user whose command line, working
   directory or open files name the run directory. Fixtures that daemonize
   (a tmux server started with -S <run dir>/...sock leaves the group) are
   reparented to `systemd --user` and would otherwise outlive the run by
   days, holding their temp dirs and deleted binaries;
3. removes the run directory.

Nested calls (a journey started by run_all.py) see DAIMON_TEST_RUN_DIR and
join the outer run. DAIMON_TEST_RUN_SCOPE=0 disables it, for debugging a
fixture after the run. Linux only; elsewhere it is a no-op.
"""
import os
import shutil
import signal
import sys
import tempfile
import time

RUN_DIR_ENV = 'DAIMON_TEST_RUN_DIR'


def _uid_procs():
    me, uid = os.getpid(), os.getuid()
    for name in os.listdir('/proc'):
        if not name.isdigit() or int(name) == me:
            continue
        try:
            if os.stat(f'/proc/{name}').st_uid == uid:
                yield int(name)
        except OSError:
            pass


def _names(pid, run_dir):
    try:
        if run_dir.encode() in open(f'/proc/{pid}/cmdline', 'rb').read():
            return True
        if os.readlink(f'/proc/{pid}/cwd').startswith(run_dir):
            return True
        for fd in os.listdir(f'/proc/{pid}/fd'):
            try:
                if os.readlink(f'/proc/{pid}/fd/{fd}').startswith(run_dir):
                    return True
            except OSError:
                pass
    except OSError:
        pass
    return False


def _signal_all(pids, sig):
    for pid in pids:
        try:
            os.kill(pid, sig)
        except OSError:
            pass


def _group_alive(pgid):
    try:
        os.killpg(pgid, 0)
        return True
    except OSError:
        return False


def cleanup(pgid, run_dir, grace=5.0):
    """Stop the run's group and every straggler naming run_dir, then remove it."""
    for sig in (signal.SIGTERM, signal.SIGCONT):
        try:
            os.killpg(pgid, sig)
        except OSError:
            pass
    stragglers = [p for p in _uid_procs() if _names(p, run_dir)]
    _signal_all(stragglers, signal.SIGTERM)
    _signal_all(stragglers, signal.SIGCONT)
    deadline = time.monotonic() + grace
    while time.monotonic() < deadline:
        if not _group_alive(pgid) and not any(os.path.exists(f'/proc/{p}') for p in stragglers):
            break
        time.sleep(0.1)
    try:
        os.killpg(pgid, signal.SIGKILL)
    except OSError:
        pass
    _signal_all([p for p in _uid_procs() if _names(p, run_dir)], signal.SIGKILL)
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
