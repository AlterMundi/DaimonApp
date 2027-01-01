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
import selectors
import signal
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
# What is no sound for the one that asks is none here: it would be too late there to read with the other.
from speech_render import MAX_AUDIO, RenderError, audio_info  # noqa: E402

MAX_REQUEST = 32768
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


def say(what, request, seconds=None):
    """Its sound, or why there is none. What it began ends with it."""
    try:
        child = subprocess.Popen(what, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                                 start_new_session=seconds is not None)
    except OSError as e:
        return None, f'it did not start: {e.strerror}'
    try:
        data, why = heard(child, request, seconds)
    finally:
        if child.poll() is None:
            os.killpg(child.pid, signal.SIGKILL) if seconds is not None else child.kill()
            child.wait()
    if why is None and child.returncode:
        why = f'it ended with {child.returncode}'
    if why is None:
        try:
            audio_info(data, provider='local-command')
        except RenderError as e:
            why = f'its sound: {e}'
    return (None, why) if why else (data, None)


def heard(child, request, seconds):
    """What it says until its end, never more than what is read of a sound."""
    end = None if seconds is None else time.monotonic() + seconds
    data, rest = bytearray(), memoryview(request)
    with selectors.DefaultSelector() as ready, child.stdin, child.stdout:
        for pipe, what in ((child.stdin, selectors.EVENT_WRITE), (child.stdout, selectors.EVENT_READ)):
            os.set_blocking(pipe.fileno(), False)
            ready.register(pipe, what)
        while True:
            left = None if end is None else end - time.monotonic()
            if left is not None and left <= 0:
                return data, f'it took more than {seconds:g} s'
            for key, _ in ready.select(left):
                if key.fileobj is child.stdout:
                    part = os.read(child.stdout.fileno(), 1 << 16)
                    data += part
                    if len(data) > MAX_AUDIO:
                        return data, 'it says more than a sound'
                    if not part:
                        return data, None if ended(child, end) else f'it took more than {seconds:g} s'
                else:
                    try:
                        rest = rest[os.write(child.stdin.fileno(), rest):]
                    except BrokenPipeError:
                        rest = rest[:0]  # It needs no more of it.
                    if not rest:
                        ready.unregister(child.stdin)
                        child.stdin.close()


def ended(child, end):
    try:
        child.wait(None if end is None else max(end - time.monotonic(), 0))
    except subprocess.TimeoutExpired:
        return False
    return True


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
