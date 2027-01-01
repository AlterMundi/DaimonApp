#!/usr/bin/env python3
"""A voice that is tried first, and the one of always when it does not read.

    speech_first.py CONFIG        as a `local-command` of scripts/speech_render.py: a request in, a WAV out

CONFIG is a JSON file: `first` and `then`, each a command; `seconds`, how long the first one has; and
`journal`, where it is written down that it did not read. Both get the same request and nothing else.

What the second one reads is as good as if it were alone: who listens is not left without a voice because
a new one failed. It is never hidden: each time is a line of the journal, with why and never with the
words. A failure of both is a failure.
"""
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import time

MAX_REQUEST = 32768
MAX_SOUND = 64 * 1024 * 1024
JOURNAL = 256 * 1024


def command(value):
    return (isinstance(value, list) and 1 <= len(value) <= 64
            and all(isinstance(part, str) and part and '\0' not in part for part in value))


def read(path):
    config = json.loads(Path(path).read_text())
    if (not isinstance(config, dict) or set(config) != {'first', 'then', 'seconds', 'journal'}
            or not command(config['first']) or not command(config['then'])
            or type(config['seconds']) not in (int, float) or not 0 < config['seconds'] <= 60
            or not isinstance(config['journal'], str) or not os.path.isabs(config['journal'])):
        raise ValueError('the configuration is not whole')
    return config


def sound(data):
    return 44 < len(data) <= MAX_SOUND and data[:4] == b'RIFF' and data[8:12] == b'WAVE'


def say(what, request, seconds=None):
    """Its sound, or why there is none. What it began ends with it."""
    try:
        child = subprocess.Popen(what, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                                 start_new_session=seconds is not None)
    except OSError as e:
        return None, f'it did not start: {e.strerror}'
    try:
        data, _ = child.communicate(request, timeout=seconds)
    except subprocess.TimeoutExpired:
        os.killpg(child.pid, signal.SIGKILL)
        child.communicate()
        return None, f'it took more than {seconds:g} s'
    if child.returncode:
        return None, f'it ended with {child.returncode}'
    return (data, None) if sound(data) else (None, 'it gave no sound')


def note(journal, **what):
    """One line more. The journal keeps the last ones."""
    path = Path(journal)
    path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    if path.exists() and path.stat().st_size > JOURNAL:
        path.replace(path.with_name(path.name + '.before'))
    with open(path, 'a', opener=lambda p, flags: os.open(p, flags, 0o600)) as f:
        f.write(json.dumps({'at': round(time.time()), **what}, separators=(',', ':')) + '\n')


def main():
    config = read(sys.argv[1])
    request = sys.stdin.buffer.read(MAX_REQUEST + 1)
    if len(request) > MAX_REQUEST:
        return 2
    began = time.monotonic()
    data, why = say(config['first'], request, config['seconds'])
    if data is None:
        took = round(time.monotonic() - began, 2)
        data, other = say(config['then'], request)
        try:
            note(config['journal'], why=why, took=took, then=other or 'read')
        except OSError as e:
            print(f'the journal: {e}', file=sys.stderr)
    if data is None:
        return 1
    sys.stdout.buffer.write(data)
    return 0


if __name__ == '__main__':
    try:
        sys.exit(main())
    except (ValueError, OSError, IndexError) as e:
        print(f'speech_first: {e}', file=sys.stderr)
        sys.exit(2)
