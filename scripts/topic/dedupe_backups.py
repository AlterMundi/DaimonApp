#!/usr/bin/env python3
"""dedupe_backups.py STATE_DIR [--apply]: one copy on disk of each workspace file that is the same in the OLD backups of a Topic.

deploy-topic.sh copies the whole core/ of a Topic before each change of release, and its workspace hardly changes between two copies. The same
file (its path in the workspace, bytes, mode, owner and time) of several old backups becomes one, by hard links. No content is lost, no backup
is deleted, and each one can still be read and restored whole. Without --apply it only counts.

Never linked: the live core/, the newest KEEP backups, what is outside workspace/ (the stores), a SQLite store inside it, and two files of one
backup: a copy of it that keeps its links would join them.
"""
import argparse
import collections
import hashlib
import os
import pathlib
import re
import signal
import stat
import sys

KEEP, SMALL = 2, 16384
STORE = re.compile(r'\.(sqlite3?|db)([-.].*)?$|-(wal|shm|journal)$')


def is_store(path):
    with open(path, 'rb') as f:
        return bool(STORE.search(path)) or f.read(16) == b'SQLite format 3\0'


def digest(path):
    with open(path, 'rb') as f:
        return hashlib.file_digest(f, 'sha256').digest()


def replace(path, by):
    """`path` becomes a link to `by`, at once or not at all."""
    new = f'{path}.dedupe-tmp'
    try:
        os.link(by, new)
    except FileExistsError:
        return False  # one of that name that was there is not ours: it stays, and so does this file
    try:
        os.replace(new, path)
    except BaseException:
        os.unlink(new)
        raise
    return True


def dedupe(state, apply):
    backups = sorted(d.name for d in state.iterdir() if re.match(r'backup-\d{8}', d.name) and d.is_dir() and not d.is_symlink())
    same = collections.defaultdict(list)
    held = collections.defaultdict(set)  # {backup: inodes that it has}
    for backup in backups[:-KEEP]:
        top = state / backup / 'workspace'
        if top.is_symlink():
            continue
        for at, _, files in os.walk(top):
            for name in files:
                path = os.path.join(at, name)
                s = os.lstat(path)
                held[backup].add(s.st_ino)
                if stat.S_ISREG(s.st_mode) and s.st_size >= SMALL:
                    key = os.path.relpath(path, top), s.st_size, s.st_mode, s.st_uid, s.st_gid, s.st_mtime_ns, s.st_dev
                    same[key].append((backup, path, s.st_ino, s.st_nlink))
    linked = freed = 0
    for key, copies in same.items():
        if len({inode for _, _, inode, _ in copies}) < 2 or any(is_store(path) for _, path, _, _ in copies):
            continue
        first, known = {}, {}
        for backup, path, inode, links in copies:
            if inode not in known:
                known[inode] = digest(path)
            kept_path, kept = first.setdefault(known[inode], (path, inode))
            if inode == kept or kept in held[backup]:
                continue
            if apply:
                if not replace(path, kept_path):
                    continue
                held[backup].add(kept)
            linked += 1
            freed += key[1] if links == 1 else 0
    print(f'{state.name}: {len(backups)} backups, the newest {min(KEEP, len(backups))} apart; {linked} files {"linked" if apply else "to link"},'
          f' {freed / 2 ** 30:.1f} GiB or more {"freed" if apply else "to free"}')


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('state', type=pathlib.Path, help='the state directory of one Topic')
    p.add_argument('--apply', action='store_true')
    a = p.parse_args()
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(124))  # a time limit leaves whole files, and nothing half made
    dedupe(a.state, a.apply)


if __name__ == '__main__':
    main()
