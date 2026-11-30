#!/usr/bin/env python3
"""Exec a worker from one pinned, owner-selected release directory."""

import os
from pathlib import Path
import stat
import sys


def select_entry(selector, entry):
    if not selector.is_absolute() or entry.is_absolute() or ".." in entry.parts:
        raise ValueError("An absolute selector and relative release entry are required")
    if not selector.is_symlink():
        raise ValueError("The release selector must be a symbolic link")
    root = selector.parent.resolve(strict=True)
    release = selector.resolve(strict=True)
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


def main(arguments):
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
    except (OSError, RuntimeError, ValueError) as failure:
        print(f"Worker release unavailable: {type(failure).__name__}", file=sys.stderr)
        sys.exit(1)
