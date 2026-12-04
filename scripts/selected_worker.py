#!/usr/bin/env python3
"""Exec a worker from one pinned, owner-selected release directory."""

import fcntl
import os
from pathlib import Path
import stat
import subprocess
import sys
import tempfile


def select_entry(selector, entry):
    if not selector.is_absolute() or entry.is_absolute() or ".." in entry.parts:
        raise ValueError("An absolute selector and relative release entry are required")
    if not selector.is_symlink():
        raise ValueError("The release selector must be a symbolic link")
    root = selector.parent.resolve(strict=True)
    return release_entry(root, selector.resolve(strict=True), entry)


def release_entry(root, release, entry):
    if release.parent != root or not release.is_dir():
        raise ValueError("The worker release must be a sibling directory of its selector")
    path = release / entry
    if path.resolve(strict=True) != path or not stat.S_ISREG(path.stat().st_mode):
        raise ValueError("The worker entry must be a regular file in the selected release")
    for component in (path, *path.parents):
        info = component.stat()
        if info.st_uid != os.getuid() or info.st_mode & 0o022:
            raise ValueError("The worker release must be controlled by the receiving user")
        if component == root:
            break
    return path


def activate(arguments):
    if len(arguments) < 5:
        raise ValueError("Expected SELECTOR CURRENT_RELEASE NEW_RELEASE INTERPRETER RELATIVE_ENTRY [PREFLIGHT_ARGS...]")
    selector, expected, candidate, interpreter, entry = map(Path, arguments[:5])
    if not selector.is_absolute() or not interpreter.is_absolute() or entry.is_absolute() or ".." in entry.parts:
        raise ValueError("An absolute selector and interpreter and a relative release entry are required")
    if any(p.name != str(p) or p.name in ("", "..") for p in (expected, candidate)):
        raise ValueError("Use sibling release directory names")
    root = selector.parent.resolve(strict=True)
    expected = root / expected
    candidate = root / candidate
    pinned = release_entry(root, candidate, entry)
    fd = os.open(root, os.O_RDONLY | os.O_DIRECTORY)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX)
        if not selector.is_symlink() or selector.resolve(strict=True) != expected:
            raise ValueError("The worker selection changed")
        subprocess.run([str(interpreter), str(pinned), *arguments[5:]], stdin=subprocess.DEVNULL,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=30, check=True)
        if not selector.is_symlink() or selector.resolve(strict=True) != expected:
            raise ValueError("The worker selection changed during preflight")
        with tempfile.TemporaryDirectory(prefix=".worker-selection-", dir=root) as directory:
            pending = Path(directory) / "selected"
            pending.symlink_to(candidate.name)
            os.replace(pending, selector)
        print(candidate.name)
    finally:
        os.close(fd)


def main(arguments):
    if arguments and arguments[0] == "--activate":
        activate(arguments[1:])
        return
    if len(arguments) < 3:
        raise ValueError("Expected SELECTOR INTERPRETER RELATIVE_ENTRY [WORKER_ARGS...]")
    selector, interpreter, entry, *worker_args = arguments
    if not Path(interpreter).is_absolute():
        raise ValueError("The worker interpreter must be an absolute path")
    pinned = select_entry(Path(selector), Path(entry))
    os.execv(interpreter, [interpreter, str(pinned), *worker_args])


if __name__ == "__main__":
    try:
        main(sys.argv[1:])
    except (OSError, RuntimeError, ValueError, subprocess.SubprocessError) as failure:
        print(f"Worker release unavailable: {type(failure).__name__}", file=sys.stderr)
        sys.exit(1)
