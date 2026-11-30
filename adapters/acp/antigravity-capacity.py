"""Read Antigravity's own quota panel through its structured status line.

The process has no prompt argument, and an unrecognized terminal exposes no
capacity. This adapter supports the qualified Gemini quota group.
"""
import datetime
import fcntl
import json
import math
import os
from pathlib import Path
import pty
import re
import select
import shlex
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import time


BUCKETS = ('gemini-5h', 'gemini-weekly')
VERSION = '1.5.20'
USAGE_ENTRY = re.compile(rb'/usage\s+View model quota usage')
TERMINAL_CONTROL = re.compile(rb'\x1b\[[0-?]*[ -/]*[@-~]')
QUOTA_LOADING = b'loading quota summary'
QUOTA_FAILED = b'failed to retrieve user quota summary'


def collect_status(destination):
    value = json.loads(sys.stdin.buffer.read(16385))
    # The native status includes private fields. Keep only the selected group's
    # window fields and the data needed to reject a different model or a turn.
    quotas = value.get('quota') or {}
    snapshot = {
        'version': value.get('version'),
        'product': value.get('product'),
        'model': (value.get('model') or {}).get('id'),
        'state': value.get('agent_state'),
        'conversation': bool(value.get('conversation_id')),
        'response': (value.get('context_window') or {}).get('current_usage') is not None,
        'windows': {
            name: {key: window[key] for key in ('remaining_fraction', 'reset_time', 'disabled')
                   if key in window}
            for name in BUCKETS if isinstance(window := quotas.get(name), dict)
        },
    }
    path = Path(destination)
    draft = path.with_suffix('.next')
    draft.write_text(json.dumps(snapshot), encoding='utf-8')
    draft.replace(path)
    print('Quota status')


def capacity(snapshot, now):
    windows = {}
    for name in BUCKETS:
        window = snapshot.get('windows', {}).get(name)
        if not isinstance(window, dict) or window.get('disabled', False) is not False:
            return None
        fraction = window.get('remaining_fraction')
        if type(fraction) not in (int, float) or not math.isfinite(fraction) or not 0 <= fraction <= 1:
            return None
        try:
            reset = datetime.datetime.fromisoformat(window['reset_time'])
            until = int(reset.timestamp() * 1000) if reset.tzinfo is not None else 0
        except (KeyError, TypeError, ValueError, OverflowError):
            return None
        if until <= now:
            return None
        windows[name] = (fraction, until)
    exhausted = [until for fraction, until in windows.values() if fraction == 0]
    if exhausted:
        return {'exhaustedUntilMs': max(exhausted)}
    return {'availableUntilMs': min(now + 60000, *(until for _, until in windows.values()))}


def reap(child):
    try:
        os.killpg(child, signal.SIGTERM)
    except ProcessLookupError:
        pass
    deadline = time.monotonic() + .4
    while time.monotonic() < deadline:
        if os.waitpid(child, os.WNOHANG)[0]:
            return
        time.sleep(.025)
    try:
        os.killpg(child, signal.SIGKILL)
    except ProcessLookupError:
        pass
    os.waitpid(child, 0)


def cancel(*_):
    raise SystemExit(1)


def observe(binary, cwd, model, effort):
    if not model.startswith('gemini-'):
        return None
    deadline = time.monotonic() + 8
    model_id = model if model.endswith('-' + effort) else f'{model}-{effort}'
    listing = subprocess.run([binary, 'models'], cwd=cwd, capture_output=True,
                             text=True, check=True, timeout=2.5)
    labels = [fields[1].strip() for line in listing.stdout.splitlines()
              if len(fields := line.split('\t', 1)) == 2 and fields[0].strip() == model_id]
    if len(labels) != 1 or not labels[0]:
        return None

    with tempfile.TemporaryDirectory(prefix='daimon-agy-capacity-') as directory:
        root = Path(directory)
        status = root / 'status.json'
        native_log = root / 'native.log'
        command = shlex.join([sys.executable, str(Path(__file__).resolve()), '--status', str(status)])
        settings = json.dumps({'statusLine': {'type': 'command', 'command': command}})
        child, terminal = pty.fork()
        if child == 0:
            os.chdir(cwd)
            os.environ['TERM'] = 'xterm-256color'
            os.execv(binary, [binary, '--settings', settings, '--log-file', str(native_log),
                              '--model', model_id])
        try:
            fcntl.ioctl(terminal, termios.TIOCSWINSZ, struct.pack('HHHH', 40, 110, 0, 0))
            display = bytearray()
            phase = 'ready'
            log_offset = None
            while time.monotonic() < deadline:
                if select.select([terminal], [], [], .1)[0]:
                    data = os.read(terminal, 16384)
                    if not data:
                        break
                    display = (display + data)[-16384:]
                if log_offset is not None and native_log.is_file():
                    with native_log.open('rb') as log:
                        log.seek(log_offset)
                        if QUOTA_FAILED in log.read(65536).lower():
                            return None
                try:
                    with status.open(encoding='utf-8') as sample:
                        snapshot = json.load(sample)
                        sampled_at = os.fstat(sample.fileno()).st_mtime_ns
                except FileNotFoundError:
                    continue
                if snapshot['product'] != 'antigravity' or snapshot['version'] != VERSION:
                    return None
                if snapshot['conversation'] or snapshot['response']:
                    return None
                if snapshot['state'] != 'idle':
                    continue
                if phase == 'ready':
                    os.write(terminal, b'/usage')
                    display.clear()
                    phase = 'typed'
                elif phase == 'typed' and USAGE_ENTRY.search(TERMINAL_CONTROL.sub(b'', display)):
                    log_offset = native_log.stat().st_size if native_log.is_file() else 0
                    os.write(terminal, b'\r')
                    display.clear()
                    refreshed_after = time.time_ns()
                    phase = 'confirmed'
                elif phase == 'confirmed' and QUOTA_LOADING in TERMINAL_CONTROL.sub(b'', display).lower():
                    # A cached panel can redraw both windows and re-run the
                    # status line even after a server refresh fails.
                    display.clear()
                    phase = 'loading'
                elif phase == 'loading' and b'quota' in display.lower() and any(label in display.lower()
                        for label in (b'weekly', b'5-hour', b'remaining', b'models & quota')):
                    os.write(terminal, b'\x1b')
                    phase = 'closed'
                elif (phase == 'closed' and sampled_at > refreshed_after
                      and snapshot['model'] == labels[0]):
                    receipt = capacity(snapshot, time.time_ns() // 1000000)
                    if receipt is not None:
                        return receipt
        finally:
            reap(child)
            os.close(terminal)
    return None


if __name__ == '__main__':
    if len(sys.argv) == 3 and sys.argv[1] == '--status':
        collect_status(sys.argv[2])
    elif len(sys.argv) == 5:
        signal.signal(signal.SIGTERM, cancel)
        try:
            result = observe(*sys.argv[1:])
        except (OSError, ValueError, KeyError, subprocess.SubprocessError):
            result = None
        print(json.dumps(result))
    else:
        raise SystemExit(2)
