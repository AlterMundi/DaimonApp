"""Ending the processes a test started, each by its PID.

Never `pkill -f`: a text found anywhere in a command line is also in one that
only mentions it (a person's session, another agent's shell), and those die
with it. A process is the test's own when all of these hold:

- it is this user's, and began after this test did;
- it works in the test's own temporary directory, or has a path of it as an
  argument of its own (a whole word, not a mention inside a text);
- it runs the program asked for, where one is.
"""
import os
import pathlib
import re
import signal


def _began(stat):
    return int(stat.rsplit(')', 1)[1].split()[19])


def find(root, name=None, pair=None):
    """PIDs of this test's processes in or on `root`. `name`: a pattern its
    program's whole name matches. `pair`: that name is an argument followed by
    `root` itself (`agy STATE`, however it is interpreted)."""
    root = str(root).rstrip('/')
    ours = re.compile(rf'(?:[^\s]*[=:])?{re.escape(root)}(?:/\S*)?')
    since = _began(pathlib.Path('/proc/self/stat').read_text())
    spared, found = {os.getpid()}, []
    parent = os.getppid()
    while parent > 1 and parent not in spared:
        spared.add(parent)
        parent = int(pathlib.Path(f'/proc/{parent}/stat').read_text().rsplit(')', 1)[1].split()[1])
    for proc in pathlib.Path('/proc').iterdir():
        if not proc.name.isdigit() or int(proc.name) in spared:
            continue
        try:
            if proc.stat().st_uid != os.getuid() or _began((proc / 'stat').read_text()) < since:
                continue
            exe, cwd = os.readlink(proc / 'exe'), os.readlink(proc / 'cwd')
            argv = [a.decode(errors='replace') for a in (proc / 'cmdline').read_bytes().split(b'\0')]
        except OSError:
            continue  # it ended, or cannot be read: not one to end
        if pair:
            if not any(os.path.basename(a) == pair and b == root for a, b in zip(argv, argv[1:])):
                continue
        elif not (cwd == root or cwd.startswith(root + '/') or any(ours.fullmatch(a) for a in argv)):
            continue
        if name and not any(re.fullmatch(name, os.path.basename(p)) for p in (exe, argv[0])):
            continue
        found.append(int(proc.name))
    return found


def end(root, name=None, pair=None, sig=signal.SIGTERM):
    """Sends `sig` to each of them; returns the PIDs."""
    pids = find(root, name, pair)
    for pid in pids:
        try:
            os.kill(pid, sig)
        except ProcessLookupError:
            pass
    return pids
