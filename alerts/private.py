"""Small owner-local JSON records with checked, atomic writes."""
import json
import os
from pathlib import Path
import stat
import tempfile


def private_directory(path):
    path = Path(path)
    path.mkdir(mode=0o700, parents=True, exist_ok=True)
    info = path.lstat()
    if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
        raise ValueError('State directory must be owner-only and regular')
    return path


class Oversized(ValueError):
    """A record of more bytes than its readers take."""


def read_json(path, limit=65536):
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, 'rb') as stream:
        info = os.fstat(stream.fileno())
        if not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
            raise ValueError('State record must be owner-only and regular')
        raw = stream.read(limit + 1)
        if len(raw) > limit:
            raise Oversized('State record exceeds bound')
        return json.loads(raw)


def write_json(path, value, limit=65536):
    """What its readers could not take, with the same limit, is not written: what is there stays."""
    path = Path(path)
    private_directory(path.parent)
    raw = json.dumps(value).encode()
    if len(raw) > limit:
        raise Oversized('State record exceeds bound')
    if path.exists() or path.is_symlink():
        try:
            read_json(path, limit)  # Refuse unsafe destinations, including dangling symlinks.
        except Oversized:
            pass  # A regular file of its owner, that no reader takes: this one takes its place.
    fd, name = tempfile.mkstemp(prefix='.write-', dir=path.parent)
    try:
        with os.fdopen(fd, 'wb') as stream:
            stream.write(raw)
            stream.flush()
            os.fsync(stream.fileno())
        os.replace(name, path)
        parent_fd = os.open(path.parent, os.O_RDONLY | os.O_DIRECTORY)
        try:
            os.fsync(parent_fd)
        finally:
            os.close(parent_fd)
    finally:
        if os.path.exists(name):
            os.unlink(name)
