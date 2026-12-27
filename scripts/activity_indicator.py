#!/usr/bin/env python3
"""Read-only native activity observer; never consumes Telegram updates or runs turns."""
import argparse
import base64
import collections
import concurrent.futures
import datetime as dt
import fcntl
import hashlib
import html
import importlib.util
import json
import math
import os
import pathlib
import queue
import re
import signal
import sqlite3
import stat
import struct
import subprocess
import sys
import threading
import time
import tomllib
import urllib.error
import urllib.request

# The observer only reads; a loaded host can answer slowly without being down.
NATIVE_RPC_TIMEOUT_SECONDS = 10
# A native connection must keep failing this long, measured from the first
# failure since the last successful sweep, before cards say it is unavailable.
NATIVE_UNAVAILABLE_GRACE_SECONDS = 45
# Parallel core-state read limits: short per-core timeout so one slow core
# never holds the list, and short TTL cache reused across views.
CORE_PROBE_TIMEOUT = 1.0
CORE_CACHE_TTL = 5.0
CORE_HEALTH_MAX_BYTES = 256 * 1024
CORE_OBSERVE_MAX_BYTES = 64 * 1024 * 1024
_LOOPBACK_STATUS = re.compile(r'^(?:127\.0\.0\.1|\[::1\]):([1-9][0-9]{0,4})$')
_CORE_CACHE = {}
_CORE_CACHE_LOCK = threading.Lock()


def atomic_json(path, value):
    temporary = path.with_suffix('.tmp')
    with open(temporary, 'w', opener=lambda p, f: os.open(p, f, 0o600)) as stream:
        json.dump(value, stream)
        stream.flush()
        os.fsync(stream.fileno())
    os.replace(temporary, path)


def readonly(path):
    connection = sqlite3.connect(pathlib.Path(path).resolve().as_uri() + '?mode=ro', uri=True)
    connection.row_factory = sqlite3.Row
    connection.execute('PRAGMA query_only=ON')
    return connection


class Native:
    """Attach to the existing native daemon through its WebSocket stdio proxy."""
    def __init__(self, binary):
        self.process = subprocess.Popen([binary, 'app-server', 'proxy'],
                                        stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                        stderr=subprocess.DEVNULL)
        self.messages = queue.Queue(maxsize=128)
        self.sequence = 0
        self.closed = threading.Event()
        self.write_lock = threading.Lock()
        threading.Thread(target=self.read, daemon=True).start()
        try:
            self.messages.get(timeout=5)  # Verified WebSocket handshake.
            self.rpc('initialize', {'clientInfo': {'name': 'telecodex-activity', 'version': '1.0'},
                                    'capabilities': {'experimentalApi': False}})
            self.send({'method': 'initialized'})
        except Exception:
            self.close()
            raise

    def read_exact(self, size):
        value = self.process.stdout.read(size)
        if len(value) != size:
            raise EOFError()
        return value

    def read(self):
        try:
            key = base64.b64encode(os.urandom(16)).decode()
            request = (f'GET / HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\n'
                       f'Connection: Upgrade\r\nSec-WebSocket-Key: {key}\r\n'
                       'Sec-WebSocket-Version: 13\r\n\r\n')
            self.process.stdin.write(request.encode())
            self.process.stdin.flush()
            header = bytearray()
            while not header.endswith(b'\r\n\r\n'):
                header.extend(self.read_exact(1))
                if len(header) > 8192:
                    raise ValueError('oversized handshake')
            import hashlib
            expected = base64.b64encode(hashlib.sha1(
                (key + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').encode()).digest())
            if not header.startswith(b'HTTP/1.1 101 ') or expected not in header:
                raise ValueError('invalid handshake')
            self.messages.put(True, timeout=1)
            partial = bytearray()
            while not self.closed.is_set():
                head = self.read_exact(2)
                opcode, length = head[0] & 15, head[1] & 127
                if length == 126:
                    length = struct.unpack('!H', self.read_exact(2))[0]
                elif length == 127:
                    length = struct.unpack('!Q', self.read_exact(8))[0]
                if length > 8 * 1024 * 1024 or head[1] & 128:
                    raise ValueError('unsupported native frame')
                data = self.read_exact(length)
                if opcode == 8:
                    break
                if opcode in (9, 10):
                    if opcode == 9:
                        self.frame(data, 10)
                    continue
                partial.extend(data)
                if len(partial) > 8 * 1024 * 1024:
                    raise ValueError('oversized native message')
                if head[0] & 128:
                    message = json.loads(partial)
                    partial.clear()
                    # This client has no authority to answer server requests.
                    if 'method' not in message and 'id' in message:
                        self.messages.put(message, timeout=1)
        except (OSError, ValueError, EOFError, queue.Full):
            pass
        finally:
            self.closed.set()

    def frame(self, data, opcode=1):
        mask = os.urandom(4)
        size = len(data)
        length = bytes([128 | size]) if size < 126 else (
            b'\xfe' + struct.pack('!H', size) if size < 65536 else
            b'\xff' + struct.pack('!Q', size))
        frame = bytes([128 | opcode]) + length + mask
        frame += bytes(value ^ mask[i % 4] for i, value in enumerate(data))
        with self.write_lock:
            self.process.stdin.write(frame)
            self.process.stdin.flush()

    def send(self, value):
        self.frame(json.dumps(value).encode())

    def rpc(self, method, params):
        if method not in ('initialize', 'thread/read', 'thread/items/list', 'thread/goal/get', 'account/rateLimits/read'):
            raise ValueError('observer method forbidden')
        self.sequence += 1
        self.send({'id': self.sequence, 'method': method, 'params': params})
        deadline = time.monotonic() + NATIVE_RPC_TIMEOUT_SECONDS
        while time.monotonic() < deadline:
            value = self.messages.get(timeout=max(.01, deadline - time.monotonic()))
            if value.get('id') == self.sequence:
                if 'error' in value:
                    return None
                return value.get('result', {})
        raise TimeoutError()

    def status(self, thread_id):
        response = self.rpc('thread/read', {'threadId': thread_id, 'includeTurns': False})
        if response is None:
            return {'type': 'unknown'}
        thread = response.get('thread', {})
        if thread.get('id') != thread_id:
            raise ValueError('native thread mismatch')
        return thread.get('status', {'type': 'unknown'})

    def goal(self, thread_id):
        return self.goal_observation(thread_id)['goal']

    def goal_observation(self, thread_id):
        response = self.rpc('thread/goal/get', {'threadId': thread_id})
        if not isinstance(response, dict) or 'goal' not in response:
            return {'state': 'unknown', 'goal': None}
        goal = response.get('goal')
        if goal is not None and (not isinstance(goal, dict) or goal.get('threadId') != thread_id):
            raise ValueError('native goal thread mismatch')
        state = goal.get('status') if goal else 'absent'
        if state not in ('absent', 'active', 'paused', 'blocked', 'usageLimited',
                         'budgetLimited', 'complete'):
            state = 'unknown'
        return {'state': state, 'goal': goal}

    def close(self):
        self.closed.set()
        if self.process.poll() is None:
            self.process.terminate()  # Only this proxy, never the native daemon.
            try:
                self.process.wait(timeout=2)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait()
        self.process.stdin.close()
        self.process.stdout.close()


class NativeOutage:
    """Separate a transient native failure from a connection that stays unavailable."""
    def __init__(self, grace=None, clock=None):
        self.grace = NATIVE_UNAVAILABLE_GRACE_SECONDS if grace is None else grace
        self.clock = clock or time.monotonic
        self.since = None

    def failed(self):
        """Record a failure; true once failures have lasted the whole grace."""
        now = self.clock()
        if self.since is None:
            self.since = now
        return now - self.since >= self.grace

    def recovered(self):
        self.since = None


class Rollout:
    """Bounded initial tail and incremental metadata, restricted to linked threads."""
    def __init__(self, path, thread_id):
        self.path = pathlib.Path(path)
        self.thread_id = thread_id
        self.offset = 0
        self.identity = None
        self.calls = {}
        self.agents = set()
        self.turn_id = None
        self.started = None
        self.last_signal = None
        self.work_running = None
        self.request_id = None
        self.pending_since = None
        self.last_exchange = None
        self.last_conversation_at = None
        self.skipping = False

    def consume(self, value):
        p = value.get('payload', {})
        if not isinstance(p, dict):
            return
        self.last_signal = value.get('timestamp', self.last_signal)
        kind = p.get('type')
        if kind == 'task_started':
            self.calls.clear()
            self.turn_id = p.get('turn_id')
            self.started = value.get('timestamp')
            self.work_running = True
            self.request_id = self.turn_id
            self.last_exchange = None
            self.pending_since = None
        elif kind in ('task_complete', 'turn_aborted'):
            self.calls.clear()
            self.work_running = False
        elif value.get('type') == 'response_item':
            call_id = p.get('call_id')
            if kind in ('function_call', 'custom_tool_call') and call_id:
                self.work_running = True
                # Names are classified, never copied into the public status.
                name = str(p.get('name', '')).rsplit('.', 1)[-1]
                self.calls[call_id] = 'agents' if name in ('wait', 'wait_agent') else 'tools'
            elif kind in ('function_call_output', 'custom_tool_call_output'):
                self.calls.pop(call_id, None)
        if kind == 'item_completed':
            item = p.get('item', {})
            if not isinstance(item, dict):
                return
            if item.get('type') == 'UserMessage':
                self.request_id = item.get('id') or value.get('timestamp')
                self.started = value.get('timestamp')
                self.work_running = True
                self.last_exchange = value.get('timestamp')
                self.pending_since = None
            elif item.get('type') == 'AgentMessage':
                self.last_exchange = value.get('timestamp')
                if item.get('phase') == 'final_answer' and item.get('delivery') != 'async':
                    self.work_running = False
                elif item.get('phase') == 'commentary' or item.get('delivery') == 'async':
                    self.work_running = True
            elif item.get('type') == 'Reasoning':
                self.work_running = True
            if item.get('type') == 'SubAgentActivity':
                agent = item.get('agent_thread_id')
                if agent and item.get('kind') in ('started', 'interacted'):
                    self.agents.add(agent)
                elif agent and item.get('kind') in ('completed', 'errored', 'shutdown'):
                    self.agents.discard(agent)
            elif item.get('type') == 'CollabAgentToolCall':
                self.agents.update(item.get('receiver_thread_ids', []))
            if item.get('type') in ('UserMessage', 'AgentMessage'):
                observed = timestamp(value.get('timestamp'))
                if observed is not None and (self.last_conversation_at is None or
                                             observed > self.last_conversation_at):
                    self.last_conversation_at = observed

    def refresh(self):
        with self.path.open('rb') as stream:
            info = os.fstat(stream.fileno())
            identity = (info.st_dev, info.st_ino)
            if self.identity != identity or info.st_size < self.offset:
                first = json.loads(stream.readline(1024 * 1024))
                if first.get('type') != 'session_meta' or first.get('payload', {}).get('id') != self.thread_id:
                    raise ValueError('rollout binding mismatch')
                self.calls.clear()
                self.agents.clear()
                self.started = self.turn_id = self.last_signal = None
                self.work_running = self.request_id = None
                self.last_exchange = None
                self.last_conversation_at = None
                self.skipping = False
                self.offset = max(0, info.st_size - 4 * 1024 * 1024)
                self.identity = identity
                stream.seek(self.offset)
                if self.offset:
                    stream.readline()  # Skip an incomplete leading record.
                    self.offset = stream.tell()
            stream.seek(self.offset)
            consumed = 0
            while consumed < 4 * 1024 * 1024:
                position = stream.tell()
                line = stream.readline(1024 * 1024)
                if not line:
                    break
                if self.skipping or (len(line) == 1024 * 1024 and not line.endswith(b'\n')):
                    self.skipping = not line.endswith(b'\n')
                    self.calls.clear()  # A skipped output cannot support an exact count.
                    consumed += len(line)
                    self.offset = stream.tell()
                    continue
                if not line.endswith(b'\n'):
                    stream.seek(position)
                    break
                consumed += len(line)
                self.offset = stream.tell()
                try:
                    self.consume(json.loads(line))
                except (ValueError, TypeError):
                    continue


def timestamp(value):
    try:
        parsed = dt.datetime.fromisoformat(value.replace('Z', '+00:00'))
        return parsed.timestamp()
    except (AttributeError, ValueError, TypeError):
        return None


def linked_child(database, child, parent):
    """Validate native ancestry before reading child status; rollout references are data."""
    visited = set()
    for _ in range(8):
        if child in visited:
            return False
        visited.add(child)
        row = database.execute('SELECT source FROM threads WHERE id=? AND archived=0', (child,)).fetchone()
        if not row:
            return False
        try:
            source = json.loads(row['source'])
            ancestor = source['subagent']['thread_spawn']['parent_thread_id']
        except (ValueError, TypeError, KeyError):
            return False
        if ancestor == parent:
            return True
        child = ancestor
    return False


def weekly_snapshot(response):
    if not isinstance(response, dict):
        return None, None
    buckets = response.get('rateLimitsByLimitId')
    snapshot = buckets.get('codex') if isinstance(buckets, dict) else None
    if snapshot is None:
        snapshot = response.get('rateLimits', response.get('rate_limits'))
    if not isinstance(snapshot, dict):
        return None, None
    for name in ('primary', 'secondary'):
        window = snapshot.get(name)
        if not isinstance(window, dict):
            continue
        duration = window.get('windowDurationMins', window.get('window_minutes'))
        used = window.get('usedPercent', window.get('used_percent'))
        if duration == 7 * 24 * 60 and isinstance(used, (int, float)) and not isinstance(used, bool) and math.isfinite(used):
            reset = window.get('resetsAt', window.get('resets_at'))
            if not isinstance(reset, (int, float)) or isinstance(reset, bool) or not math.isfinite(reset) or reset <= 0:
                reset = None
            return max(0, min(100, 100 - used)), reset
    return None, None


def weekly_available(response):
    return weekly_snapshot(response)[0]


class WeeklyLimit:
    def __init__(self):
        self.available = None
        self.resets_at = None
        self.next_read = 0

    def read(self, native, now):
        if now >= self.next_read:
            self.next_read = now + 60
            try:
                self.available, self.resets_at = weekly_snapshot(native.rpc('account/rateLimits/read', None))
            except (OSError, ValueError, queue.Empty, TimeoutError):
                self.available = None  # Keep the activity indicator useful without quota data.
                self.resets_at = None
        return self.available

    def label(self, native, now):
        self.read(native, now)
        return weekly_label(self.available, self.resets_at)


def weekly_label(available, resets_at=None, now=None):
    if available is None:
        return 'weekly n/a'
    label = f'weekly {available:.0f}% available'
    if resets_at is None:
        return label + ' · reset n/a'
    remaining = max(0, int(resets_at - (time.time() if now is None else now)))
    days, hours, minutes = remaining // 86400, remaining // 3600 % 24, remaining // 60 % 60
    duration = f'{days}d {hours}h' if days else (
        f'{hours}h {minutes}m' if hours else f'{minutes}m' if minutes else '<1m')
    return label + f' · reset in {duration}'



# Quiet seconds after the latest exchange before an automatic card appears,
# for every harness. A Gateway-shaped config selects it with
# [interaction] idle_status_card_seconds; see docs/activity-indicator.md.
DEFAULT_QUIET_SECONDS = 10
QUIET_RANGE = range(5, 301)
# An idle topic's background card is edited at most this often.
BACKGROUND_INTERVAL = 300
BACKGROUND_LINES = 5
# Card text for portable and background work, by the language Gateway selects
# for human-facing Telegram text (telegram.human_request_language). Another
# language is one more table; an unknown selection uses English.
CARD_LABELS = {
    'en': {'heading': '⚙ {count} background task(s) working · {age}',
           'during_turn': '⚙ {count} background task(s)',
           'agent': 'agent', 'shell': 'command', 'more': '+{count} more',
           'working': 'working', 'starting': 'starting', 'waiting': '{count} waiting',
           'asleep': 'Asleep', 'asleep_waiting': 'Asleep · work waiting to open'},
    'es': {'heading': '⚙ {count} tarea(s) trabajando en segundo plano · {age}',
           'during_turn': '⚙ {count} tarea(s) en segundo plano',
           'agent': 'agente', 'shell': 'comando', 'more': '+{count} más',
           'working': 'trabajando', 'starting': 'iniciando', 'waiting': '{count} en espera',
           'asleep': 'Dormido', 'asleep_waiting': 'Dormido · trabajo esperando para abrir'},
}
BACKGROUND_LABELS = CARD_LABELS['en']


def card_labels(config):
    language = (config.get('telegram') or {}).get('human_request_language', 'en')
    return CARD_LABELS.get(language, CARD_LABELS['en'])


def idle_status_card_seconds(config):
    value = (config.get('interaction') or {}).get('idle_status_card_seconds', DEFAULT_QUIET_SECONDS)
    if type(value) is not int or value not in QUIET_RANGE:
        raise ValueError('interaction.idle_status_card_seconds must be between 5 and 300')
    return value


def duration_label(seconds):
    seconds = max(0, int(seconds))
    if seconds < 60:
        return f'{seconds}s'
    if seconds < 3600:
        return f'{seconds // 60}m'
    return f'{seconds // 3600}h {seconds % 3600 // 60}m'


def load_console_background():
    """The Claude console's read-only background reader, when this release ships it."""
    path = pathlib.Path(__file__).resolve().parents[1] / 'adapters/claude/console-background.py'
    if not path.is_file():
        return None
    spec = importlib.util.spec_from_file_location('console_background', path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def console_sessions(root):
    """Session ids that have a Claude console state directory."""
    try:
        return sorted(int(entry.name) for entry in pathlib.Path(root).iterdir()
                      if entry.name.isdecimal() and entry.is_dir() and not entry.is_symlink())[:512]
    except OSError:
        return []


def background_view(observed):
    """Bounded projection of a console background reading, or None when nothing runs."""
    if not isinstance(observed, dict) or observed.get('resident') is not True:
        return None
    items = [item for item in observed.get('items') or [] if isinstance(item, dict)][:10]
    if not items:
        return None
    overflow = observed.get('overflow') if type(observed.get('overflow')) is int else 0
    return {'native': observed.get('sessionId'), 'count': len(items) + max(0, overflow),
            'overflow': max(0, overflow), 'last_reply_at': observed.get('lastReplyAt'),
            'items': [{'kind': item.get('kind'), 'description': str(item.get('description', ''))[:80],
                       'started_at': item.get('startedAt') if type(item.get('startedAt')) is int else None}
                      for item in items]}


def background_text(background, now, *, during_turn=False, labels=BACKGROUND_LABELS):
    """One compact card: the count and oldest age, then the first items."""
    if not background:
        return None
    if during_turn:
        return labels['during_turn'].format(count=background['count'])
    started = [item['started_at'] for item in background['items'] if item['started_at'] is not None]
    age = duration_label(now - min(started)) if started else '?'
    lines = [labels['heading'].format(count=background['count'], age=age)]
    for item in background['items'][:BACKGROUND_LINES]:
        line = f"• {labels.get(item['kind'], item['kind'])} · {item['description']}"
        if item['started_at'] is not None:
            line += ' · ' + duration_label(now - item['started_at'])
        lines.append(line)
    hidden = background['count'] - min(len(background['items']), BACKGROUND_LINES)
    if hidden > 0:
        lines.append(labels['more'].format(count=hidden))
    return '\n'.join(lines)


def background_card(background, latest, now, quiet, labels=BACKGROUND_LABELS):
    """An idle topic's background card after the quiet that follows the latest
    human input or console reply, and the exchange it is positioned after."""
    last_reply = background['last_reply_at'] if type(background['last_reply_at']) is int else None
    heard = latest['at'] if latest and latest['at'] is not None else None
    position = {'exchange': last_reply, 'input_id': latest['message_id'] if latest else None}
    exchanged = max([value for value in (heard, last_reply) if value is not None], default=None)
    if exchanged is not None and now - exchanged < quiet:
        return None, position
    return background_text(background, now, labels=labels), position


def status_line(status, rollout, children, now, *, automatic=False, quiet=DEFAULT_QUIET_SECONDS):
    active_children = sum(value.get('type') == 'active' for value in children)
    kind = status.get('type', 'unknown')
    flags = status.get('activeFlags', [])
    waiting = any(flag in flags for flag in ('waitingOnApproval', 'waitingOnUserInput'))
    # Steering may leave one native outer task open across several final answers.
    # A completed answer ends the visible request unless actual work remains.
    active = active_children > 0 or (kind == 'active' and (
        rollout.work_running is not False or rollout.calls or waiting))
    if not active:
        if automatic:
            rollout.pending_since = None
        return None
    if automatic:
        # Native working does not guarantee that Telegram is showing typing.
        # Keep active work visible after quiet exchanges, regardless of tool churn.
        quiet_since = timestamp(rollout.last_exchange or rollout.started)
        if quiet_since is None:
            if rollout.pending_since is None:
                rollout.pending_since = now
            quiet_since = rollout.pending_since
        if now - quiet_since < quiet:
            return None
    if 'waitingOnApproval' in flags:
        summary = 'Waiting for approval'
    elif 'waitingOnUserInput' in flags:
        summary = 'Waiting for your answer'
    elif active_children and (kind != 'active' or rollout.work_running is False or 'agents' in rollout.calls.values()):
        summary = f'Waiting for {active_children} agent(s)'
    elif rollout.calls:
        summary = f'{len(rollout.calls)} tool call(s) active'
        if active_children:
            summary += f' · {active_children} agent(s) active'
    elif active_children:
        summary = f'Working · {active_children} agent(s) active'
    else:
        summary = 'Working'
    started = timestamp(rollout.started)
    elapsed = max(0, int(now - started)) if started is not None else 0
    duration = f'{elapsed // 60}m' if elapsed >= 60 else f'{elapsed}s'
    return f'⏳ {summary} · {duration}'


def status_report(status, rollout, children, now):
    line = status_line(status, rollout, children, now)
    if line:
        return line
    if status.get('type') in ('active', 'idle', 'notLoaded'):
        return '◻️ Idle'
    return '⚠️ Native activity unavailable'


def activity_topics(database, portable_supported, consoles=()):
    portable = """ OR EXISTS (
        SELECT 1 FROM turns t WHERE t.session_id=s.id AND t.status='running'
          AND t.execution_harness IN ('claude','antigravity','goose','muse')
          AND t.from_user_id=s.creator_user_id
    )""" if portable_supported else ''
    # A Claude console can keep background work running after its turn.
    consoles = [int(session) for session in consoles][:512]
    console = (f" OR s.id IN ({','.join('?' * len(consoles))})" if portable_supported and consoles else '')
    return database.execute(f"""SELECT s.id AS session_id,s.chat_id,s.thread_id,s.codex_thread_id,s.creator_user_id,
        (SELECT status FROM turns WHERE session_id=s.id ORDER BY id DESC LIMIT 1) AS turn_status
        FROM sessions s JOIN users u ON u.tg_user_id=s.creator_user_id
        WHERE u.allowed=1 AND ((s.codex_thread_id IS NOT NULL AND s.force_fresh_thread=0){portable}{console})
        """, consoles if console else ()).fetchall()


def routed_portable(database, chat, topic):
    """Whether the topic's latest turn ran outside Codex. Gateway's own /status
    answers for those from the serving seat; a Codex supplement here would read
    another account's quota (a retained Codex thread on a Claude topic)."""
    try:
        row = database.execute('''SELECT t.execution_harness FROM sessions s
            JOIN turns t ON t.session_id=s.id WHERE s.chat_id=? AND s.thread_id=?
            ORDER BY t.id DESC LIMIT 1''', (chat, topic)).fetchone()
    except sqlite3.OperationalError:
        return False  # Older bridge schema: Codex only.
    return row is not None and row[0] not in (None, 'codex')


def has_table(database, name):
    return database.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name=?", (name,)).fetchone() is not None


def portable_activity(database, chat, topic, human, now, quiet=DEFAULT_QUIET_SECONDS, labels=BACKGROUND_LABELS):
    """Read active portable work from Gateway's existing ownership journal.

    A routed topic's turn is owned through its interaction instruction; a
    human original of the general conversation through its conversation input."""
    owner = "(SELECT instance_id FROM app_instance_lock WHERE key='main')"
    general = waiting_general = ''
    if has_table(database, 'conversation_inputs'):
        general = f"""OR EXISTS(SELECT 1 FROM conversation_inputs c
            WHERE c.local_turn=t.id AND c.session_id=s.id AND c.human_id=t.from_user_id
              AND c.retired=0 AND c.phase IN ('queued','sending') AND c.instance_id={owner}
              AND json_extract(c.doc,'$.portable.harness')=t.execution_harness)"""
        waiting_general = f"""+ (SELECT count(*) FROM conversation_inputs c
            WHERE c.session_id=s.id AND c.phase='queued' AND c.retired=0 AND c.local_turn IS NULL
              AND c.instance_id={owner} AND json_extract(c.doc,'$.portable.harness')=t.execution_harness)"""
    row = database.execute(f'''SELECT t.id,t.execution_harness,t.started_at,t.native_thread_id,
        ((SELECT count(*) FROM interaction_instructions i
         WHERE i.session_id=s.id AND i.phase='queued'
           AND i.instance_id={owner}
           AND json_extract(i.doc,'$.target_execution.harness')=t.execution_harness
           AND json_extract(i.doc,'$.local_turn') IS NULL) {waiting_general}) AS waiting
        FROM sessions s JOIN turns t ON t.session_id=s.id
        WHERE s.chat_id=? AND s.thread_id=? AND s.creator_user_id=? AND t.from_user_id=?
          AND t.execution_harness IN ('claude','antigravity','goose','muse') AND t.status='running'
          AND (EXISTS(SELECT 1 FROM interaction_instructions active WHERE active.session_id=s.id
                AND json_extract(active.doc,'$.local_turn')=t.id
                AND active.instance_id={owner}
                AND active.phase IN ('queued','submitting')) {general})
        ORDER BY t.id DESC LIMIT 1''', (chat, topic, human, human)).fetchone()
    if row is None:
        return None
    engine = {'claude': 'Claude Code', 'antigravity': 'Antigravity', 'goose': 'Goose', 'muse': 'Muse Code'}[row['execution_harness']]
    started = timestamp(row['started_at'])
    elapsed = max(0, int(now-started)) if started is not None else 0
    duration = f'{elapsed // 60}m' if elapsed >= 60 else f'{elapsed}s'
    phase = labels['working'] if row['native_thread_id'] else labels['starting']
    text = f'⏳ {engine} · {phase} · {duration}'
    if row['waiting']:
        text += ' · ' + labels['waiting'].format(count=row['waiting'])
    return {'turn': f"portable:{row['id']}", 'started': started, 'text': text,
            'native': row['native_thread_id'], 'visible': elapsed >= quiet}


def goal_line(goal):
    """Literal native metadata, never inferred work or model-generated summaries."""
    if not goal:
        return None
    states = {'active', 'paused', 'blocked', 'usageLimited', 'budgetLimited', 'complete'}
    state = goal.get('status')
    if state not in states or not isinstance(goal.get('objective'), str):
        return None
    objective = ' '.join(goal['objective'].split())
    if len(objective) > 180:
        objective = objective[:177] + '…'
    return f'🎯 Goal · {state} · {objective}'


def goal_recovery_state(database, human, chat, topic, native):
    """Current-owner retained backend state; no RPC, authority or recovery."""
    if not database.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='goal_retries'").fetchone():
        return None  # Older receiving installation, not proof of disabled policy.
    row = database.execute('''SELECT j.phase,j.next_at,j.attempts FROM goal_retries j
        JOIN sessions s ON s.id=j.session_id JOIN users u ON u.tg_user_id=s.creator_user_id
        WHERE j.human_id=? AND s.creator_user_id=j.human_id AND u.allowed=1
          AND s.chat_id=? AND s.thread_id=? AND s.codex_thread_id=? AND s.force_fresh_thread=0
          AND j.native_thread=s.codex_thread_id ORDER BY j.rowid DESC LIMIT 1''',
        (human, chat, topic, native)).fetchone()
    if not row:
        return None
    enabled = None
    tables = {item[0] for item in database.execute("SELECT name FROM sqlite_master WHERE type='table' AND name IN ('bot_state','goal_delegations')")}
    if 'bot_state' in tables:
        backend = database.execute("SELECT value FROM bot_state WHERE key='goal_recovery_backend'").fetchone()
        policy = database.execute('SELECT value FROM bot_state WHERE key=?', (f'goal_recovery_policy:{human}:{chat}:{topic}',)).fetchone()
        backend = json.loads(backend[0]) if backend else None
        policy = json.loads(policy[0]) if policy else None
        if backend and backend.get('enabled') is False or policy and policy.get('enabled') is False:
            enabled = False
        elif backend and backend.get('enabled') is True and 'goal_delegations' in tables:
            grant = database.execute('SELECT doc FROM goal_delegations WHERE human_id=? ORDER BY rowid DESC LIMIT 1',(human,)).fetchone()
            grant = json.loads(grant[0]) if grant else None
            enabled = bool(grant and grant.get('recovery') is True and grant.get('scope') == 'owned_sessions')
    return {'enabled': enabled, 'state': row[0], 'next_attempt_at': row[1] if row[0] == 'waiting' and enabled is True else None,
            'attempts': row[2]}


def recovery_line(state, now=None):
    if not state:
        return None
    labels = {'waiting': 'waiting to retry', 'claimed': 'preparing continuation',
              'submitted': 'native submission unconfirmed', 'acknowledged': 'continuation accepted',
              'uncertain': 'outcome unknown; automatic replay held', 'partial': 'partial outcome; automatic replay held',
              'returned': 'native result retained', 'native_completed': 'native continuation completed',
              'failed_again': 'provider failure observed', 'superseded': 'retired by later direction or authority',
              'disabled': 'disabled', 'interrupted': 'interrupted', 'rejected': 'native control rejected'}
    label = labels.get(state.get('state'))
    if not label:
        return None
    availability = '' if state.get('enabled') is True else ('disabled · retained ' if state.get('enabled') is False else 'availability unknown · retained ')
    text = '⏳ Goal recovery · ' + availability + label
    due = state.get('next_attempt_at')
    if state.get('enabled') is True and state.get('state') == 'waiting' and type(due) is int:
        seconds = max(0, due-int(time.time() if now is None else now))
        text += f' · next check in {seconds}s' if seconds < 60 else f' · next check in {seconds//60}m'
    return text


def with_goal(text, goal):
    """Add metadata to an existing status without creating activity for a goal."""
    return text + ('\n' + goal if goal else '') if text else None


COMMAND_PHASES = {
    'collecting_merge': 'Reading merge source contexts',
    'synthesizing_merge': 'Synthesizing context merge',
    'delivering_merge': 'Delivering context merge',
    'locating_quote': 'Locating quoted message',
    'synthesizing_handoff': 'Synthesizing focused handoff',
    'forking_native_history': 'Forking native history',
    'creating_topic': 'Creating Telegram topic',
    'binding_conversation': 'Preparing new conversation',
    'delivering_links': 'Delivering fork links',
}


def merge_requests(database, chat, topic, user):
    """Scoped delivery metadata; transport receipts never establish understanding."""
    try:
        if not database.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='merge_legs'").fetchone():
            return None
        rows = database.execute('''SELECT l.phase FROM merge_legs l
            JOIN merge_operations m ON m.id=l.operation JOIN users u ON u.tg_user_id=m.requester
            JOIN sessions s ON s.id=json_extract(l.target,'$.session')
            WHERE m.requester=? AND u.allowed=1 AND s.creator_user_id=? AND s.chat_id=? AND s.thread_id=?
              AND s.codex_thread_id IS json_extract(l.target,'$.native')
              AND l.phase IN ('queued','retained_queue','detached_queue','dispatching','submitting','steering','unconfirmed','accepted','accepted_failed','accepted_interrupted')''', (user,user,chat,topic)).fetchall()
        counts = collections.Counter(row[0] for row in rows)
        if not counts:
            return None
        labels = {'queued':'queued', 'retained_queue':'unsent queue retained after restart',
                  'detached_queue':'waiting for detached writer', 'dispatching':'preparing native input',
                  'submitting':'awaiting native receipt', 'steering':'awaiting steering receipt',
                  'unconfirmed':'delivery unconfirmed; inspect without replay',
                  'accepted':'native input accepted; incorporation not yet qualified',
                  'accepted_failed':'native input accepted; turn failed',
                  'accepted_interrupted':'native input accepted; turn interrupted'}
        return '🔀 Context merge · ' + ' · '.join(f'{n} {labels[state]}' for state,n in counts.items())
    except (sqlite3.Error, TypeError):
        return None


def with_merge(text, merge):
    if not merge:
        return text
    return text + '\n' + merge if text else merge


def command_activity(database, chat, topic, now):
    """Read an actual bridge operation owned by its current live instance."""
    try:
        row = database.execute("SELECT b.value,l.instance_id,l.heartbeat_at FROM bot_state b JOIN app_instance_lock l ON l.key='main' WHERE b.key=?",
                               (f'command_activity:{chat}:{topic}',)).fetchone()
        if not row:
            return None
        data = json.loads(row['value'])
        heartbeat = timestamp(row['heartbeat_at'])
        if data.get('instance_id') != row['instance_id'] or heartbeat is None or not 0 <= now - heartbeat <= 60:
            return None
        started = float(data['started_at'])
        label = COMMAND_PHASES.get(data.get('phase'))
        if label is None or started > now or not isinstance(data.get('operation'), str):
            return None
        seconds = int(now-started)
        duration = f'{seconds // 60}m' if seconds >= 60 else f'{seconds}s'
        return {'line': f'⏳ {label} · {duration}', 'operation': data['operation'], 'started': started}
    except (ValueError, KeyError, TypeError, sqlite3.Error):
        return None


def pending_update_line(path, key, now):
    """Project an explicitly configured local updater receipt, never infer tasks."""
    if not path:
        return None
    try:
        descriptor = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        with os.fdopen(descriptor) as stream:
            info = os.fstat(stream.fileno())
            if not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
                return None
            data = json.loads(stream.read(65536))
        if data.get('activation') != 'waiting_for_idle' or data.get('topic_key') != key:
            return None
        if data.get('waiting_for') != 'conversations_idle':
            return '⚠️ Bot update pending · wait reason unconfirmed'
        age = now - float(data['at'])
        pid = int(data['worker_pid'])
        if pid <= 0:
            raise ValueError('invalid worker')
        os.kill(pid, 0)
        if not 0 <= age <= 25:
            return '⚠️ Bot update pending · updater heartbeat stale'
        remaining = math.ceil(float(data['deadline_at']) - now)
        if remaining <= 0:
            return '⚠️ Bot update deadline elapsed · outcome unconfirmed'
        blockers = int(data['busy_conversations'])
        if blockers < 0:
            raise ValueError('invalid count')
        minutes = math.ceil(remaining / 60)
        duration = f'{minutes // 60}h {minutes % 60}m' if minutes >= 60 else f'{minutes}m'
        reason = f'waiting for {blockers} conversation(s) to finish' if blockers else 'waiting for input delivery to settle'
        return f'⏳ Bot update · {reason} · deadline in {duration}'
    except ProcessLookupError:
        return '⚠️ Bot update pending · updater process unavailable'
    except (OSError, ValueError, KeyError, TypeError):
        return None


def combine_update_status(report, active_text, automatic_text, update):
    if not update:
        return report, active_text, automatic_text
    report = update if report == '◻️ Idle' else report + '\n' + update
    active_text = active_text + '\n' + update if active_text else update
    automatic_text = automatic_text + '\n' + update if automatic_text else update
    return report, active_text, automatic_text


def pending_requests(database, chat, topic, user):
    """Read only metadata scoped to the requesting human and current binding.

    Old bridge schemas have no ledger. A native record is live only while its
    owning bridge still holds a fresh lock; restarting never recreates an RPC.
    """
    exists = database.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='human_interactions'").fetchone()
    if not exists:
        return None
    rows = database.execute("""SELECT h.kind,h.state,h.instance_id,h.native_thread,s.codex_thread_id,
        l.instance_id AS owner,l.heartbeat_at FROM human_interactions h
        JOIN sessions s ON s.id=h.session_id JOIN users u ON u.tg_user_id=h.requester
        LEFT JOIN app_instance_lock l ON l.key='main'
        WHERE s.chat_id=? AND s.thread_id=? AND h.requester=? AND u.allowed=1
          AND h.state IN ('pending','answering','unknown')""", (chat,topic,user)).fetchall()
    pending = unknown = changed = 0
    for row in rows:
        if row['native_thread'] != row['codex_thread_id']:
            changed += 1
        elif row['kind'] == 'task' and row['state'] == 'pending':
            pending += 1
        elif row['kind'] == 'native':
            heartbeat = timestamp(row['heartbeat_at'])
            live = row['instance_id'] == row['owner'] and heartbeat is not None and 0 <= time.time()-heartbeat < 120
            if row['state'] == 'pending' and live:
                pending += 1
            elif row['state'] in ('answering','unknown'):
                unknown += 1
    parts = []
    if pending:
        parts.append(f'{pending} pending')
    if unknown:
        parts.append(f'{unknown} answer outcome unconfirmed')
    if changed:
        parts.append(f'{changed} source session changed')
    return {'pending':pending, 'line':'📋 Human requests · ' + ' · '.join(parts) + ' · /pending'} if parts else None


def pending_markup(pending):
    return {'inline_keyboard':[[{'text':'Open human requests','callback_data':'qpending'}]]} if pending else None


def with_pending(text, pending):
    if not pending:
        return text
    return (text + '\n' if text else '') + pending['line']


# One bot token is one Telegram rate limit, shared by every process that holds
# it: Gateway, this observer and its /status worker. A 429 is therefore a
# bot-wide stop: every caller that shares the budget directory waits out
# retry_after instead of each card discovering it on its own. Automatic card
# upkeep also gets a bounded share of the bot, so status cards can never become
# the steady load that earns a long flood wait and blocks the being's replies.
# (Observed: a dozen pending-request cards in one private chat, each edited every
# minute because their quota countdown changed, ended in a 429 of several hours.)
BACKGROUND_BOT_BUDGET = 20   # automatic calls per bot in BUDGET_WINDOW seconds
BACKGROUND_CHAT_BUDGET = 6   # automatic calls per chat in BUDGET_WINDOW seconds
BUDGET_WINDOW = 60
MAX_COOLDOWN = 86400


class BotBudget:
    """Per-bot cooldown and automatic-call budget, optionally in an owner-only file
    so separate processes holding the same bot share it."""
    def __init__(self, bot, directory=None):
        if not isinstance(bot, str) or len(bot) != 64 or any(c not in '0123456789abcdef' for c in bot):
            raise ValueError('Telegram budget requires a bot fingerprint')
        self.path = None
        if directory is not None:
            directory = pathlib.Path(directory)
            directory.mkdir(mode=0o700, parents=True, exist_ok=True)
            info = directory.lstat()
            if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
                raise ValueError('Telegram budget directory must be owner-only')
            self.path = directory / f'{bot}.json'
        self.memory = {}
        self.lock = threading.Lock()
        self.clock = time.time

    def _transact(self, change):
        with self.lock:
            if self.path is None:
                return change(self.memory)
            descriptor = os.open(self.path, os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
            with os.fdopen(descriptor, 'r+') as stream:
                fcntl.flock(stream, fcntl.LOCK_EX)
                try:
                    state = json.loads(stream.read(1024 * 1024) or '{}')
                except ValueError:
                    state = {}
                if not isinstance(state, dict):
                    state = {}
                result = change(state)
                stream.seek(0)
                stream.truncate()
                json.dump(state, stream)
                stream.flush()
                return result

    def admit(self, chat, *, background, now=None):
        """None admits the call; otherwise a refusal that never reached Telegram."""
        now = self.clock() if now is None else now

        def change(state):
            until = state.get('cooldown_until', 0)
            if type(until) in (int, float) and now < until:
                return {'ok': False, 'not_submitted': True, 'error_code': 429,
                        'description': 'Bot cooldown from an earlier Telegram 429',
                        'parameters': {'retry_after': max(1, math.ceil(until - now))}}
            if not background:
                return None
            recent = [item for item in state.get('background', [])
                      if isinstance(item, list) and len(item) == 2
                      and type(item[0]) in (int, float) and now - BUDGET_WINDOW < item[0] <= now]
            same_chat = sum(1 for _, other in recent if other == chat)
            if len(recent) >= BACKGROUND_BOT_BUDGET or same_chat >= BACKGROUND_CHAT_BUDGET:
                state['background'] = recent
                return {'ok': False, 'not_submitted': True, 'budget': True}
            recent.append([now, chat])
            state['background'] = recent
            return None
        return self._transact(change)

    def note(self, method, result, now=None):
        """Turn an actual Telegram 429 into a cooldown for every caller of this bot."""
        if not isinstance(result, dict) or result.get('error_code') != 429 or result.get('not_submitted'):
            return
        retry = (result.get('parameters') or {}).get('retry_after')
        retry = retry if type(retry) is int and retry > 0 else 30
        now = self.clock() if now is None else now
        until = now + min(retry, MAX_COOLDOWN) + 1

        def change(state):
            previous = state.get('cooldown_until', 0)
            previous = previous if type(previous) in (int, float) else 0
            state['cooldown_until'] = max(previous, until)
            return previous < now
        if self._transact(change):
            # Method and wait only: no chat, text, token or URL reaches the journal.
            print(f'activity: Telegram {method} answered 429; every call of this bot paused '
                  f'for {retry}s', file=sys.stderr, flush=True)


class Telegram:
    def __init__(self, config, budget_dir=None):
        token_path = pathlib.Path(config['bot_token_file'])
        descriptor = os.open(token_path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        with os.fdopen(descriptor) as stream:
            info = os.fstat(stream.fileno())
            if not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
                raise ValueError('token file must be owner-only and regular')
            self.token = stream.read(4096).strip()
            if not self.token or len(self.token) >= 4096:
                raise ValueError('invalid bounded token file')
        self.base = config.get('api_base', 'https://api.telegram.org').rstrip('/')
        self.budget = BotBudget(hashlib.sha256(self.token.encode()).hexdigest(), budget_dir)
        self.next_chat = {}
        self.schedule_lock = threading.Lock()

    def pace(self, chat):
        with self.schedule_lock:
            now = time.monotonic()
            scheduled = max(now, self.next_chat.get(chat, now))
            self.next_chat[chat] = scheduled + (3.5 if chat < 0 else 1)
        time.sleep(max(0, scheduled - time.monotonic()))

    def call(self, method, payload, *, background=False, topic=None, native_thread=None):
        if method not in ('sendMessage', 'editMessageText', 'deleteMessage', 'editForumTopic'):
            raise ValueError('observer Telegram method forbidden')
        refusal = self.budget.admit(payload['chat_id'], background=background)
        if refusal:
            return refusal
        self.pace(payload['chat_id'])
        request = urllib.request.Request(f'{self.base}/bot{self.token}/{method}',
                                         data=json.dumps(payload).encode(),
                                         headers={'Content-Type': 'application/json',
                                                  'X-Telecodex-Priority': 'background' if background else 'foreground'})
        try:
            with urllib.request.urlopen(request, timeout=8) as response:
                value = json.load(response)
        except urllib.error.HTTPError as error:
            try:
                value = json.loads(error.read(65536))
            except ValueError:
                value = {'ok': False}
        except (OSError, ValueError):
            return None  # Unknown delivery; do not log the credential-bearing URL.
        self.budget.note(method, value)
        return value


class GatewayTelegram(Telegram):
    """Send Activity projections through the existing authenticated owner socket."""
    def __init__(self, config, budget_dir=None):
        self.socket = config['session_control']['socket_path']
        selection = config['activity_telegram']
        if set(selection) != {'credential_fingerprint'}:
            raise ValueError('Activity Gateway requires an exact bot fingerprint')
        self.fingerprint = selection['credential_fingerprint']
        if not isinstance(self.fingerprint, str) or len(self.fingerprint) != 64 or any(c not in '0123456789abcdef' for c in self.fingerprint):
            raise ValueError('Invalid Activity bot fingerprint')
        self.budget = BotBudget(self.fingerprint, budget_dir)
        self.next_chat = {}
        self.schedule_lock = threading.Lock()

    def call(self, method, payload, *, background=False, topic=None, native_thread=None):
        from dashboard.provider import OwnerControlNotSubmitted, ProviderUnavailable, control

        chat = payload['chat_id']
        selected_topic = payload.get('message_thread_id', 0) if topic is None else topic
        if not isinstance(native_thread, str) or not native_thread:
            return {'ok': False, 'not_submitted': True}
        if method == 'sendMessage':
            operation = {'kind':'send', 'text':payload['text'],
                         'reply_to':payload.get('reply_parameters',{}).get('message_id'),
                         'pending_requests':payload.get('reply_markup') == pending_markup(True)}
        elif method == 'editMessageText':
            operation = {'kind':'edit', 'text':payload['text'], 'message_id':payload['message_id'],
                         'pending_requests':payload.get('reply_markup') == pending_markup(True)}
        elif method == 'deleteMessage':
            operation = {'kind':'delete', 'message_id':payload['message_id']}
        elif method == 'editForumTopic':
            operation = {'kind':'topic_name', 'name':payload['name']}
        else:
            raise ValueError('observer Telegram method forbidden')
        refusal = self.budget.admit(chat, background=background)
        if refusal:
            return refusal
        self.pace(chat)
        try:
            value = control(self.socket,envelope={'activity_telegram':{
                'chat':chat, 'topic':selected_topic, 'native_thread':native_thread,
                'credential_fingerprint':self.fingerprint,'background':background,'operation':operation}})
            self.budget.note(method, value)
            return value
        except OwnerControlNotSubmitted:
            return {'ok': False, 'not_submitted': True}
        except (OSError, ValueError, ProviderUnavailable):
            return None


def telegram_transport(config, budget_dir=None):
    if 'activity_telegram' in config:
        return GatewayTelegram(config, budget_dir)
    return Telegram(config['telegram'], budget_dir)


class Publisher:
    def __init__(self, telegram, path):
        self.telegram, self.path = telegram, path
        self.entries = json.loads(path.read_text()) if path.exists() else {}
        self.lock = threading.RLock()

    def snapshot(self):
        with self.lock:
            return {key: dict(entry) for key, entry in self.entries.items()}

    def save(self):
        atomic_json(self.path, self.entries)

    def update(self, key, chat, topic, turn, text, now, *, requested=False,
               reply_to=None, active_text=None, position=None, markup=None, native_thread=None, interval=30):
        with self.lock:
            self._update(key, chat, topic, turn, text, now, requested=requested,
                         reply_to=reply_to, active_text=active_text, position=position, markup=markup,
                         native_thread=native_thread, interval=interval)
            return self.entries.get(key, {}).get('message_id')

    def _update(self, key, chat, topic, turn, text, now, *, requested,
                reply_to, active_text, position, markup, native_thread, interval=30):
        entry = self.entries.get(key)
        if (entry and native_thread and entry.get('native_thread') is None
                and turn is not None and entry.get('turn') == turn
                and (entry.get('chat_id'),entry.get('topic')) == (chat,topic)):
            # Same physical turn is a proof for an older unannotated receipt.
            entry['native_thread'] = native_thread
            self.save()
        if entry and native_thread and entry.get('native_thread') not in (None,native_thread):
            if not str(entry.get('turn')).startswith(('portable:', 'background:')):
                return
            # Retire the previous card with its own native receipt.
            self.retire(key, entry, background=not requested)
            entry = self.entries.get(key)
            if entry:
                return
        if entry and entry.get('turn') != turn and entry.get('message_id'):
            # Repost once for a new human request, rather than editing above it.
            self.retire(key, entry, background=not requested)
            entry = self.entries.get(key)
            if entry:
                return  # Cleanup must finish before another message is sent.
        if entry and entry.get('turn') != turn and not entry.get('message_id'):
            entry = None  # A new native turn does not replay the old status send.
        if entry and entry.get('message_id') and position is not None and entry.get('position') != position:
            # Telegram edits do not move a card below later messages. Retire it
            # on a new exchange; automatic replacement still honors quiet grace.
            self.retire(key, entry, background=not requested)
            entry = self.entries.get(key)
            if entry:
                return
        if entry and entry.get('requested') and active_text:
            # Explicit status stays live during the automatic silence grace.
            text = active_text
        if text is None:
            if entry:
                self.retire(key, entry)
            return
        if entry is None:
            entry = {'chat_id': chat, 'topic': topic, 'turn': turn, 'attempted': False, 'native_thread': native_thread}
            self.entries[key] = entry
        if position is not None:
            entry['position'] = dict(position)
        if requested:
            entry['requested'] = True
            self.save()
        warning = text.startswith('⚠️')
        if entry.get('unconfirmed', False) != warning:
            entry['next_update'] = 0
        entry['unconfirmed'] = warning
        if now < entry.get('retry_after_until', 0):
            return
        if interval < entry.get('interval', interval):
            entry['next_update'] = 0  # Work resumed on an idle card: show it now.
        entry['interval'] = interval
        if not requested and now < entry.get('next_update', 0):
            return
        entry['next_update'] = now + interval
        payload = {'chat_id': chat, 'text': html.escape(text), 'parse_mode': 'HTML',
                   'reply_markup': markup or {'inline_keyboard':[]}}
        signature = hashlib.sha256(json.dumps(payload, sort_keys=True).encode()).hexdigest()
        message_id = entry.get('message_id')
        if message_id:
            # Persist only a digest, never another copy of the conversation.
            # Explicit /status may relocate a card, but need not edit identical text.
            if signature in (entry.get('accepted_payload'), entry.get('rejected_payload')):
                self.save()
                return
            entry['turn'] = turn
            payload['message_id'] = message_id
            result = self.telegram.call('editMessageText', payload, background=not requested, topic=topic, native_thread=native_thread)
        elif not entry['attempted']:
            entry['attempted'] = True
            self.save()  # Persist before crossing the Telegram boundary.
            payload['disable_notification'] = True
            if reply_to is not None:
                payload['reply_parameters'] = {'message_id': reply_to}
            if topic:
                payload['message_thread_id'] = topic
            result = self.telegram.call('sendMessage', payload, background=not requested, native_thread=native_thread)
            if result and result.get('ok'):
                message = result.get('result', {})
                if message.get('chat', {}).get('id') == chat and message.get('message_thread_id', 0) == topic:
                    entry['message_id'] = message['message_id']
                    entry['turn'] = turn
                else:
                    entry['binding_error'] = True
        else:
            return  # An ambiguous send is never automatically duplicated.
        if result and result.get('ok'):
            entry['accepted_payload'] = signature
            entry.pop('rejected_payload', None)
        if result and not result.get('ok'):
            code = result.get('error_code')
            if code == 429:
                entry['next_update'] = now + max(30, result.get('parameters', {}).get('retry_after', 30))
                entry['retry_after_until'] = entry['next_update']
                if not message_id:
                    entry['attempted'] = False  # Explicitly rejected, not ambiguous.
            elif result.get('not_submitted') is True and not message_id:
                entry['attempted'] = False
            elif message_id and code == 400 and 'message to edit not found' in result.get('description', '').lower():
                entry.pop('message_id')
                entry['attempted'] = False
                entry.pop('accepted_payload', None)
            elif message_id and code == 400 and 'message is not modified' in result.get('description', '').lower():
                entry['accepted_payload'] = signature
            elif code in (400, 403):
                # A changed payload may be attempted; an identical rejected edit
                # cannot repair a non-transient error by repeating every 30s.
                entry['rejected_payload'] = signature
        self.save()

    def retire(self, key, entry, *, background=True):
        with self.lock:
            current = self.entries.get(key)
            if current and current.get('turn') == entry.get('turn'):
                self._retire(key, current, background=background)

    def _retire(self, key, entry, *, background):
        if time.time() < max(entry.get('cleanup_retry', 0), entry.get('retry_after_until', 0)):
            return
        entry['cleanup_retry'] = time.time() + 30
        self.save()
        message_id = entry.get('message_id')
        outcome = 'no_receipt'
        if message_id:
            payload = {'chat_id': entry['chat_id'], 'message_id': message_id}
            result = self.telegram.call('deleteMessage', payload, background=background, topic=entry.get('topic', 0), native_thread=entry.get('native_thread'))
            if result and result.get('error_code') == 429:
                entry['cleanup_retry'] = time.time() + max(30, result.get('parameters', {}).get('retry_after', 30))
                self.save()
                return  # An edit fallback shares the same known cooldown.
            if result and result.get('not_submitted') is True:
                return
            absent = result and result.get('error_code') == 400 and 'message to delete not found' in result.get('description', '').lower()
            outcome = 'already_absent' if absent else 'deleted'
            if not (result and result.get('ok') and result.get('result') is True) and not absent:
                # Keep failed cleanup tracked across restart; never leave "Working".
                payload.update(text='◻️ Activity monitoring ended', parse_mode='HTML')
                result = self.telegram.call('editMessageText', payload, background=background, topic=entry.get('topic', 0), native_thread=entry.get('native_thread'))
                if not result or not result.get('ok'):
                    return
                outcome = 'marked_inactive'
        receipt_path = self.path.with_name('retirements.json')
        receipts = json.loads(receipt_path.read_text()) if receipt_path.exists() else {}
        receipts[key] = {'message_id': message_id, 'outcome': outcome, 'at': time.time()}
        receipts = dict(sorted(receipts.items(), key=lambda item: item[1]['at'])[-32:])
        atomic_json(receipt_path, receipts)
        self.entries.pop(key, None)
        self.save()


class StatusRequests:
    """Supplement explicit /status commands already handled by the sole bridge."""
    def __init__(self, database, telegram, path):
        self.database, self.telegram, self.path = database, telegram, path
        self.state = json.loads(path.read_text()) if path.exists() else {
            'floor': database.execute('SELECT COALESCE(MAX(update_id),0) FROM incoming_updates').fetchone()[0],
            'attempted': {}}
        atomic_json(self.path, self.state)

    def respond(self, reports, weekly, bindings=None, contexts=None, publisher=None):
        recent = self.database.execute("SELECT MIN(update_id) FROM incoming_updates WHERE datetime(updated_at)>=datetime('now','-120 seconds')").fetchone()[0]
        if recent is not None:
            self.state['floor'] = max(self.state['floor'], recent - 1)
        # Project only command routing metadata. No prompt or other input is read.
        rows = self.database.execute('''SELECT i.update_id,i.status,
            json_extract(i.payload_json,'$.message.chat.id') AS chat,
            COALESCE(json_extract(i.payload_json,'$.message.message_thread_id'),0) AS topic,
            json_extract(i.payload_json,'$.message.message_id') AS message,
            json_extract(i.payload_json,'$.message.from.id') AS requester
            FROM incoming_updates i JOIN users u
              ON u.tg_user_id=json_extract(i.payload_json,'$.message.from.id')
            WHERE i.update_id>? AND i.status IN ('handled','received','processing') AND u.allowed=1
              AND datetime(i.updated_at)>=datetime('now','-120 seconds')
              AND trim(json_extract(i.payload_json,'$.message.text'))='/status'
            ORDER BY i.update_id LIMIT 256''', (self.state['floor'],)).fetchall()
        for row in rows:
            identity = str(row['update_id'])
            if identity in self.state['attempted']:
                continue
            key = f"{row['chat']}:{row['topic']}"
            # A long bridge command queues normal per-topic dispatch. The observer
            # may answer an admitted /status early only while that exact operation
            # is still live; it neither consumes nor marks the input handled.
            if row['status'] != 'handled':
                context = (contexts or {}).get(key, {})
                command = command_activity(self.database, row['chat'], row['topic'], time.time())
                if not command or context.get('command') != command['operation']:
                    continue
            if key not in reports:
                continue  # Requires an authorized, current native topic binding.
            if routed_portable(self.database, row['chat'], row['topic']):
                continue  # Gateway answers with one reply from the serving seat.
            if bindings is not None:
                current = self.database.execute('''SELECT s.codex_thread_id FROM sessions s
                    JOIN users u ON u.tg_user_id=s.creator_user_id
                    WHERE s.chat_id=? AND s.thread_id=? AND u.allowed=1''',
                    (row['chat'], row['topic'])).fetchone()
                if not current or current['codex_thread_id'] != bindings.get(key):
                    continue  # A cached report cannot follow a replaced binding.
            self.state['attempted'][identity] = {'attempted': True}
            if len(self.state['attempted']) > 256:
                oldest = min(self.state['attempted'], key=int)
                self.state['floor'] = max(self.state['floor'], int(oldest))
                del self.state['attempted'][oldest]
            atomic_json(self.path, self.state)  # Never replay an ambiguous delivery.
            pending = pending_requests(self.database,row['chat'],row['topic'],row['requester'])
            text = with_pending(reports[key] + ' · ' + weekly(),pending)
            text = with_merge(text, merge_requests(self.database,row['chat'],row['topic'],row['requester']))
            context = (contexts or {}).get(key, {})
            if publisher is not None and context.get('active') and not pending:
                position = dict(context.get('position', {}))
                latest = latest_input(self.database, row['chat'], row['topic'])
                position['input_id'] = latest['message_id'] if latest else row['message']
                message_id = publisher.update(key, row['chat'], row['topic'],
                    context['turn'], text, time.time(), requested=True,
                    reply_to=row['message'], position=position if context.get('position') else None,
                    native_thread=(bindings or {}).get(key))
                if message_id is not None:
                    self.state['attempted'][identity]['message_id'] = message_id
                    atomic_json(self.path, self.state)
                continue
            payload = {'chat_id': row['chat'], 'text': html.escape(text),
                       'parse_mode': 'HTML', 'disable_notification': True,
                       'reply_parameters': {'message_id': row['message']}}
            if row['topic']:
                payload['message_thread_id'] = row['topic']
            if pending:
                payload['reply_markup'] = pending_markup(pending)
            result = self.telegram.call('sendMessage', payload, native_thread=(bindings or {}).get(key))
            if result and result.get('ok'):
                message = result.get('result', {})
                if message.get('chat', {}).get('id') == row['chat'] and message.get('message_thread_id', 0) == row['topic']:
                    self.state['attempted'][identity]['message_id'] = message.get('message_id')
                    atomic_json(self.path, self.state)


class StatusCache:
    """Replace complete snapshots atomically; command reads never wait on native I/O."""
    def __init__(self):
        self.value = None

    def update(self, reports, bindings, weekly, contexts=None):
        value = (dict(reports), dict(bindings), weekly.available, weekly.resets_at, time.time())
        if contexts is not None:
            value += ({key: dict(context) for key, context in contexts.items()},)
        self.value = value

    def respond(self, requests, publisher=None):
        value = self.value
        if value is None:
            return
        reports, bindings, available, resets_at, observed = value[:5]
        contexts = value[5] if len(value) > 5 else None
        if time.time() - observed > 20:
            reports = {key: '⚠️ Native activity unavailable · state unconfirmed' for key in reports}
            available = resets_at = None
            contexts = None
        requests.respond(reports, lambda: weekly_label(available, resets_at), bindings,
                         contexts, publisher)


def watch_status_requests(config, state, cache, stopped, telegram, publisher=None):
    database = readonly(config['db_path'])
    try:
        requests = StatusRequests(database, telegram, state / 'status-requests.json')
        version, snapshot = None, None
        while not stopped.is_set():
            try:
                current = database.execute('PRAGMA data_version').fetchone()[0]
                value = cache.value
                if current != version or value is not snapshot:
                    cache.respond(requests, publisher)
                    version, snapshot = current, value
            except (OSError, ValueError, sqlite3.Error):
                pass  # Leave persisted attempts intact and retry observation, never delivery.
            stopped.wait(.25)
    finally:
        database.close()


def latest_input(database, chat, topic):
    """Telegram commands are exchanges even when they start no native model turn."""
    return database.execute('''SELECT json_extract(i.payload_json,'$.message.message_id') AS message_id,
        COALESCE(json_extract(i.payload_json,'$.message.date'),unixepoch(i.updated_at)) AS at
        FROM incoming_updates i JOIN users u
          ON u.tg_user_id=json_extract(i.payload_json,'$.message.from.id')
        WHERE u.allowed=1 AND json_extract(i.payload_json,'$.message.chat.id')=?
          AND COALESCE(json_extract(i.payload_json,'$.message.message_thread_id'),0)=?
          AND json_extract(i.payload_json,'$.message.message_id') IS NOT NULL
        ORDER BY i.update_id DESC LIMIT 1''',
        (chat, topic)).fetchone()


def _same_file(first, second):
    if not first or not second:
        return False
    try:
        a, b = os.stat(first), os.stat(second)
        return (a.st_dev, a.st_ino) == (b.st_dev, b.st_ino)
    except OSError:
        return False


def _database_path(database):
    try:
        row = database.execute('PRAGMA database_list').fetchone()
        path = row['file'] if row else ''
        return pathlib.Path(path) if path else None
    except (sqlite3.Error, KeyError, IndexError):
        return None


def _ms_to_seconds(value):
    if type(value) not in (int, float) or not math.isfinite(value) or value < 0:
        return None
    return value / 1000.0 if value > 1e11 else float(value)


def _loopback_status(address):
    if not isinstance(address, str):
        return None
    match = _LOOPBACK_STATUS.fullmatch(address.strip())
    if not match or int(match.group(1)) > 65535:
        return None
    return address.strip()


def _read_bounded_json(path, max_bytes=262144):
    try:
        descriptor = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        with os.fdopen(descriptor) as stream:
            info = os.fstat(stream.fileno())
            if not stat.S_ISREG(info.st_mode) or info.st_size > max_bytes:
                return None
            data = json.load(stream)
        return data if isinstance(data, dict) else None
    except (OSError, ValueError):
        return None


def _flag_store_matches(flag_path, db_path):
    try:
        connection = readonly(flag_path)
    except sqlite3.Error:
        return False
    try:
        row = connection.execute("SELECT value FROM meta WHERE key='old_store'").fetchone()
        if not row:
            return False
        stored = json.loads(row[0])
        return isinstance(stored, str) and _same_file(stored, db_path)
    except (sqlite3.Error, ValueError, TypeError):
        return False
    finally:
        connection.close()


def core_ownership(database, *, flag_store=None, core_state_root=None, old_engine_off=None):
    """Resolve core-owned topics, sleeping flag and loopback entry endpoints for this store."""
    state_root = pathlib.Path(core_state_root) if core_state_root is not None else pathlib.Path.home() / '.local/state'
    db_path = _database_path(database)
    matched_flag = None
    if flag_store:
        candidate = pathlib.Path(flag_store)
        if candidate.is_file():
            matched_flag = candidate
    elif db_path is not None and state_root.is_dir():
        candidates = []
        flag_dir = state_root / 'daimon-engine-flag'
        if flag_dir.is_dir():
            candidates.extend(sorted(flag_dir.glob('*.sqlite'))[:32])
        for entry_file in sorted(state_root.glob('daimon-*/entry.json'))[:256]:
            data = _read_bounded_json(entry_file)
            ref = data.get('flag_store') if data else None
            if isinstance(ref, str) and ref:
                p = pathlib.Path(ref)
                if p.is_file() and p not in candidates:
                    candidates.append(p)
        for candidate in candidates:
            if _flag_store_matches(candidate, db_path):
                matched_flag = candidate
                break

    new_owners = set()
    journal_waiting = {}
    engine_off = bool(old_engine_off) if old_engine_off is not None else False
    if matched_flag is not None:
        try:
            flag_db = readonly(matched_flag)
            try:
                if has_table(flag_db, 'owners'):
                    new_owners = {r[0] for r in flag_db.execute("SELECT conversation FROM owners WHERE engine='new'")
                                  if isinstance(r[0], str)}
                if old_engine_off is None and has_table(flag_db, 'meta'):
                    row = flag_db.execute("SELECT value FROM meta WHERE key='old_engine_off'").fetchone()
                    if row is not None:
                        try:
                            engine_off = json.loads(row[0]) is True
                        except ValueError:
                            engine_off = str(row[0]).strip().lower() == 'true'
                if has_table(flag_db, 'journal'):
                    for row in flag_db.execute('SELECT conversation, count(*) FROM journal WHERE applied=0 GROUP BY conversation'):
                        if isinstance(row[0], str) and type(row[1]) is int and row[1] > 0:
                            journal_waiting[row[0]] = row[1]
            finally:
                flag_db.close()
        except sqlite3.Error:
            pass

    entries = {}
    if new_owners and state_root.is_dir():
        for entry_file in sorted(state_root.glob('daimon-*/entry.json'))[:256]:
            data = _read_bounded_json(entry_file)
            if not data:
                continue
            conv = data.get('conversation')
            cid = conv.get('id') if isinstance(conv, dict) else None
            address = _loopback_status(data.get('status'))
            if not isinstance(cid, str) or cid not in new_owners or not address:
                continue
            same_flag = matched_flag is not None and _same_file(data.get('flag_store'), matched_flag)
            app_stream = data.get('app_stream')
            same_db = (db_path is not None and isinstance(app_stream, dict)
                       and _same_file(app_stream.get('store'), db_path))
            if same_flag or same_db:
                entries[cid] = address
    return {'flag_store': str(matched_flag) if matched_flag else None,
            'new_owners': new_owners, 'entries': entries,
            'old_engine_off': engine_off, 'journal_waiting': journal_waiting}


def _http_get_json(url, timeout, max_bytes):
    deadline = time.monotonic() + max(0.05, float(timeout))
    request = urllib.request.Request(url, method='GET')
    with urllib.request.urlopen(request, timeout=max(0.05, deadline - time.monotonic())) as response:
        if getattr(response, 'status', 200) != 200:
            return None
        chunks = []
        total = 0
        while True:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError('core read deadline exceeded')
            raw_sock = getattr(getattr(response, 'fp', None), 'raw', None)
            sock = getattr(raw_sock, '_sock', None)
            if sock is not None:
                try:
                    sock.settimeout(remaining)
                except OSError:
                    pass
            chunk = response.read(min(65536, max_bytes + 1 - total))
            if not chunk:
                break
            total += len(chunk)
            if total > max_bytes:
                return None
            chunks.append(chunk)
        data = json.loads(b''.join(chunks))
        return data if isinstance(data, dict) else None


def _core_runtime(harness, model, effort, usage, now):
    result = {}
    for name, value in (('harness', harness), ('model', model), ('effort', effort)):
        if isinstance(value, str) and value.strip() and len(value) <= 128 and not any(ord(c) < 32 for c in value):
            result[name] = value.strip()
    if isinstance(usage, dict):
        for prefix in ('weekly', 'session'):
            avail = usage.get(f'{prefix}_available_percent')
            reset = usage.get(f'{prefix}_resets_at')
            if type(avail) in (int, float) and math.isfinite(avail) and 0 <= avail <= 100:
                result[f'{prefix}_available_percent'] = float(avail)
                if type(reset) in (int, float) and math.isfinite(reset) and reset > now:
                    result[f'{prefix}_resets_at'] = float(reset)
    return result or None


def _parse_core_topic(key, topic, now):
    if topic.get('conversation') != key:
        return None
    execution = topic.get('execution')
    if execution not in ('working', 'queued', 'idle'):
        return None
    goal = topic.get('goal_state')
    if goal not in ('absent', 'active', 'paused', 'complete'):
        return None
    goal_rev = topic.get('goal_revision')
    goal_rev = goal_rev if type(goal_rev) is int and goal_rev >= 0 else None
    queued = topic.get('queued')
    queued = queued if type(queued) is int and queued >= 0 else 0
    tools = topic.get('tools_running')
    tools = tools if type(tools) is bool else None
    waiting = topic.get('waiting_for_human')
    waiting = waiting if type(waiting) is bool else None
    error = topic.get('error')
    error = error if type(error) is bool else None
    stopped = topic.get('stopped') is True
    work_started = _ms_to_seconds(topic.get('work_started_at')) if execution == 'working' else None
    last_conv = _ms_to_seconds(topic.get('last_conversation_at'))
    runtime = _core_runtime(topic.get('harness'), topic.get('model'), topic.get('effort'),
                            topic.get('usage'), now)
    return {'engine': 'new', 'fresh': True, 'observed_at': now, 'execution': execution,
            'goal_state': goal, 'goal_revision': goal_rev, 'tools_running': tools,
            'waiting_for_human': waiting, 'error': error, 'stopped': stopped,
            'queued': queued, 'work_started_at': work_started,
            'last_conversation_at': last_conv, 'runtime': runtime}


def _parse_core_observe(key, health, observed, now):
    conversations = observed.get('conversations')
    if not isinstance(conversations, list):
        return None
    conv = next((c for c in conversations if isinstance(c, dict) and c.get('id') == key), None)
    if conv is None:
        return None
    harness = conv.get('harness')
    if not isinstance(harness, str) or not harness:
        h = health.get('harness')
        harness = h.get('harness') if isinstance(h, dict) else None
    goals = observed.get('goals') or []
    goal_obj = next((g for g in goals if isinstance(g, dict) and g.get('conversation') == key), None)
    goal_state = 'absent'
    goal_rev = None
    if goal_obj is not None:
        raw_status = goal_obj.get('status')
        if raw_status in ('active', 'paused', 'complete'):
            goal_state = raw_status
        else:
            goal_state = 'unknown'
        rev = goal_obj.get('revision')
        if type(rev) is int and rev >= 0:
            goal_rev = rev
    turns = observed.get('turns') or []
    live_turn = next((t for t in turns if isinstance(t, dict) and t.get('conversation') == key
                      and t.get('state') in ('preparing', 'running', 'recovering')), None)
    originals = observed.get('originals') or []
    queued = 0
    last_conv = None
    for orig in originals:
        if not isinstance(orig, dict) or orig.get('conversation') != key:
            continue
        if orig.get('outcome') in ('queued', 'held', 'retained_unsent'):
            queued += 1
        author = orig.get('author')
        if isinstance(author, dict) and author.get('kind') == 'human':
            at = _ms_to_seconds((orig.get('receipts') or {}).get('reception'))
            if at is not None and (last_conv is None or at > last_conv):
                last_conv = at
    for delivery in observed.get('deliveries') or []:
        if not isinstance(delivery, dict):
            continue
        dest = delivery.get('destination')
        if not isinstance(dest, dict) or dest.get('conversation') != key:
            continue
        if delivery.get('kind') not in ('answer', 'file'):
            continue
        dstate = delivery.get('state')
        if isinstance(dstate, dict) and dstate.get('state') == 'published':
            at = _ms_to_seconds(dstate.get('at'))
            if at is not None and (last_conv is None or at > last_conv):
                last_conv = at
    execution = 'working' if live_turn is not None else ('queued' if queued > 0 else 'idle')
    work_started = _ms_to_seconds(live_turn.get('started_at')) if live_turn is not None else None
    stopped = conv.get('stopped') is True or conv.get('stop_state') == 'stopping'
    error = bool(conv.get('failures_held')) or (type(conv.get('failed_opens')) is int and conv['failed_opens'] > 0)
    runtime = _core_runtime(harness, None, None, None, now)
    return {'engine': 'new', 'fresh': True, 'observed_at': now, 'execution': execution,
            'goal_state': goal_state, 'goal_revision': goal_rev, 'tools_running': None,
            'waiting_for_human': None, 'error': error, 'stopped': stopped,
            'queued': queued, 'work_started_at': work_started,
            'last_conversation_at': last_conv, 'runtime': runtime}


def fetch_core_state(key, address, *, timeout=CORE_PROBE_TIMEOUT, now=None):
    """Read one core entry's status via loopback HTTP within a short bounded timeout."""
    address = _loopback_status(address)
    if not address:
        return None
    deadline = time.monotonic() + max(0.05, float(timeout))
    try:
        health = _http_get_json(f'http://{address}/v1/health', max(0.05, deadline - time.monotonic()),
                                CORE_HEALTH_MAX_BYTES)
        if not health or health.get('ok') is not True:
            return None
        observed_now = time.time() if now is None else now
        if isinstance(health.get('topic'), dict):
            return _parse_core_topic(key, health['topic'], observed_now)
        remaining = deadline - time.monotonic()
        if remaining <= 0.05:
            return None
        observed = _http_get_json(f'http://{address}/v1/observe', remaining, CORE_OBSERVE_MAX_BYTES)
        if not observed:
            return None
        return _parse_core_observe(key, health, observed, observed_now)
    except (OSError, ValueError, urllib.error.URLError, TimeoutError):
        return None


def read_core_states(database, *, flag_store=None, core_state_root=None, old_engine_off=None,
                     timeout=CORE_PROBE_TIMEOUT, cache_ttl=CORE_CACHE_TTL, now=None, fetcher=None):
    """Single parallel, bounded, short-cached reader of core-owned topics and sleeping state."""
    owned = core_ownership(database, flag_store=flag_store, core_state_root=core_state_root,
                           old_engine_off=old_engine_off)
    db_path = _database_path(database)
    cache_key = (str(db_path) if db_path else None, owned['flag_store'],
                 str(core_state_root) if core_state_root is not None else None,
                 owned['old_engine_off'])
    monotonic_now = time.monotonic()
    if cache_ttl and cache_ttl > 0 and fetcher is None:
        with _CORE_CACHE_LOCK:
            cached = _CORE_CACHE.get(cache_key)
            if cached is not None and monotonic_now - cached[0] < cache_ttl:
                return cached[1]
    states = {}
    entries = owned['entries']
    if entries:
        read_one = fetcher or (lambda k, addr: fetch_core_state(k, addr, timeout=timeout, now=now))
        workers = min(32, len(entries))
        with concurrent.futures.ThreadPoolExecutor(max_workers=workers) as pool:
            futures = {pool.submit(read_one, key, addr): key for key, addr in entries.items()}
            for future in concurrent.futures.as_completed(futures):
                key = futures[future]
                try:
                    value = future.result()
                except Exception:
                    value = None
                if isinstance(value, dict):
                    states[key] = value
    result = {**owned, 'states': states, 'observed_at': time.time() if now is None else now}
    if cache_ttl and cache_ttl > 0 and fetcher is None:
        with _CORE_CACHE_LOCK:
            _CORE_CACHE[cache_key] = (monotonic_now, result)
    return result


def core_status_line(state, now, *, labels=BACKGROUND_LABELS):
    """Telegram status text from a core topic's own state, never an old thread."""
    if not isinstance(state, dict) or state.get('fresh') is not True:
        return '⚠️ Core activity unavailable · state unconfirmed'
    execution = state.get('execution')
    if execution == 'working':
        started = state.get('work_started_at')
        elapsed = max(0, int(now - started)) if isinstance(started, (int, float)) and math.isfinite(started) else 0
        line = f'⏳ Working · {duration_label(elapsed)}'
        if state.get('tools_running') is True:
            line += ' · Tools running'
    elif execution == 'queued':
        queued = state.get('queued') or 1
        line = '⏳ ' + labels['waiting'].format(count=queued)
    elif state.get('stopped'):
        line = '⏸ Stopped'
    elif execution == 'idle':
        line = '◻️ Idle'
    else:
        return '⚠️ Core activity unavailable · state unconfirmed'
    goal = state.get('goal_state')
    if goal in ('active', 'paused', 'complete'):
        rev = state.get('goal_revision')
        suffix = f' (r{rev})' if type(rev) is int else ''
        line += f'\n🎯 Goal · {goal}{suffix}'
    if state.get('error') is True:
        line += '\n⚠️ Needs attention'
    return line


def _old_engine_waiting_count(database, session_id, key, journal_waiting):
    count = journal_waiting.get(key, 0)
    try:
        if has_table(database, 'interaction_instructions'):
            row = database.execute(
                "SELECT count(*) FROM interaction_instructions WHERE session_id=? AND phase='queued' "
                "AND json_extract(doc,'$.local_turn') IS NULL", (session_id,)).fetchone()
            if row and type(row[0]) is int:
                count += row[0]
        if has_table(database, 'conversation_inputs'):
            cols = {c['name'] for c in database.execute('PRAGMA table_info(conversation_inputs)')}
            if {'session_id', 'phase', 'retired', 'local_turn'} <= cols:
                row = database.execute(
                    "SELECT count(*) FROM conversation_inputs WHERE session_id=? AND phase='queued' "
                    "AND retired=0 AND local_turn IS NULL", (session_id,)).fetchone()
                if row and type(row[0]) is int:
                    count += row[0]
    except sqlite3.Error:
        pass
    return count


def topic_activity_inventory(database, snapshot, days=7, now=None, *, core_states=None):
    """Join current authorized bindings with dated native or core facts, never cached counts."""
    if not 1 <= days <= 365:
        raise ValueError('choose 1–365 activity days')
    now = time.time() if now is None else now
    observations = snapshot.get('observations', {})
    connected = snapshot.get('connected') is True
    new_owners = set((core_states or {}).get('new_owners') or ())
    states = (core_states or {}).get('states') or {}
    old_engine_off = bool((core_states or {}).get('old_engine_off'))
    journal_waiting = (core_states or {}).get('journal_waiting') or {}
    counts = dict.fromkeys(('active_goal', 'working_without_active_goal', 'passive',
                            'unknown', 'passive_recent', 'passive_recency_unknown'), 0)
    rows = database.execute('''SELECT s.id,s.chat_id,s.thread_id,s.creator_user_id,
        s.codex_thread_id,s.force_fresh_thread,s.session_title,b.value AS catalog,
        (SELECT MAX(t.started_at) FROM turns t WHERE t.session_id=s.id
            AND t.from_user_id=s.creator_user_id) AS bridge_conversation_at
        FROM sessions s JOIN users u ON u.tg_user_id=s.creator_user_id
        LEFT JOIN bot_state b ON b.key='topic_catalog:'||s.chat_id||':'||s.thread_id
        WHERE u.allowed=1 ORDER BY s.id DESC LIMIT 513''').fetchall()
    items = []
    for row in rows[:512]:
        key = f"{row['chat_id']}:{row['thread_id']}"
        catalog = json.loads(row['catalog']) if row['catalog'] else None
        if key in new_owners:
            core = states.get(key)
            if core is None:
                obs = observations.get(key, {})
                obs_at = obs.get('observed_at')
                obs_age = now - obs_at if isinstance(obs_at, (int, float)) and math.isfinite(obs_at) else None
                if (obs.get('engine') == 'new' and obs.get('fresh') is True
                        and obs.get('human') == row['creator_user_id']
                        and obs_age is not None and 0 <= obs_age <= 20):
                    core = obs
            fresh = isinstance(core, dict) and core.get('fresh') is True
            execution = core.get('execution', 'unknown') if fresh else 'unknown'
            goal = core.get('goal_state', 'unknown') if fresh else 'unknown'
            if execution not in ('working', 'idle', 'queued'):
                execution = 'unknown'
            if goal not in ('absent', 'active', 'paused', 'blocked', 'usageLimited',
                            'budgetLimited', 'complete'):
                goal = 'unknown'
            if goal == 'active':
                category, marker = 'active_goal', '🎯'
            elif goal == 'unknown' or execution == 'unknown':
                category, marker = 'unknown', '?'
            elif execution == 'working':
                category, marker = 'working_without_active_goal', '⚙'
            else:
                category, marker = 'passive', ''
            counts[category] += 1
            last = core.get('last_conversation_at') if fresh else None
            if not (isinstance(last, (int, float)) and math.isfinite(last) and last <= now):
                last = None
            recent = True if last is not None and now - last <= days * 86400 else None
            if category == 'passive':
                counts['passive_recent' if recent else 'passive_recency_unknown'] += 1
            items.append({'session': row['id'], 'key': key, 'native': row['codex_thread_id'],
                          'human': row['creator_user_id'], 'telegram': catalog,
                          'title_summary': row['session_title'], 'category': category,
                          'marker': marker, 'execution': execution, 'goal_state': goal,
                          'goal_revision': core.get('goal_revision') if fresh else None,
                          'waiting_for_human': core.get('waiting_for_human') if fresh and type(core.get('waiting_for_human')) is bool else None,
                          'tools_running': core.get('tools_running') if fresh and type(core.get('tools_running')) is bool else None,
                          'error': core.get('error') if fresh and type(core.get('error')) is bool else None,
                          'fresh': fresh, 'observed_at': core.get('observed_at') if fresh else None,
                          'work_started_at': core.get('work_started_at') if fresh and execution == 'working'
                              and type(core.get('work_started_at')) in (int, float)
                              and math.isfinite(core['work_started_at']) and 0 <= core['work_started_at'] <= now else None,
                          'last_observed_conversation_at': last, 'recent_conversation': recent,
                          'background': None, 'engine': 'new', 'runtime': core.get('runtime') if fresh else None,
                          'sleeping': False, 'waiting_count': core.get('queued') if fresh else None})
            continue
        observed = observations.get(key, {})
        at = observed.get('observed_at')
        age = now - at if isinstance(at, (int, float)) and math.isfinite(at) else None
        matched = (observed.get('native') == row['codex_thread_id'] and
                   observed.get('human') == row['creator_user_id'] and
                   row['codex_thread_id'] is not None and not row['force_fresh_thread'])
        fresh = connected and matched and age is not None and 0 <= age <= 20
        execution = observed.get('execution', 'unknown') if fresh else 'unknown'
        goal = observed.get('goal_state', 'unknown') if fresh else 'unknown'
        if execution not in ('working', 'idle'):
            execution = 'unknown'
        if goal not in ('absent', 'active', 'paused', 'blocked', 'usageLimited',
                        'budgetLimited', 'complete'):
            goal = 'unknown'
        if goal == 'active':
            category, marker = 'active_goal', '🎯'
        elif goal == 'unknown' or execution == 'unknown':
            category, marker = 'unknown', '?'
        elif execution == 'working':
            category, marker = 'working_without_active_goal', '⚙'
        else:
            category, marker = 'passive', ''
        counts[category] += 1
        # A bounded native tail can prove recent conversation, never its absence.
        candidates = [timestamp(row['bridge_conversation_at'])]
        if matched:
            native_at = observed.get('last_conversation_at')
            if isinstance(native_at, (int, float)) and math.isfinite(native_at):
                candidates.append(native_at)
        last = max((value for value in candidates if value is not None and value <= now), default=None)
        recent = True if last is not None and now - last <= days * 86400 else None
        if category == 'passive':
            counts['passive_recent' if recent else 'passive_recency_unknown'] += 1
        sleeping = old_engine_off
        waiting_count = _old_engine_waiting_count(database, row['id'], key, journal_waiting) if sleeping else None
        items.append({'session': row['id'], 'key': key, 'native': row['codex_thread_id'],
                      'human': row['creator_user_id'], 'telegram': catalog,
                      'title_summary': row['session_title'], 'category': category,
                      'marker': marker, 'execution': execution, 'goal_state': goal,
                      'goal_revision': None,
                      'waiting_for_human': observed.get('waiting_for_human') if fresh and type(observed.get('waiting_for_human')) is bool else None,
                      'tools_running': observed.get('tools_running') if fresh and type(observed.get('tools_running')) is bool else None,
                      'error': observed.get('error') if fresh and type(observed.get('error')) is bool else None,
                      'fresh': fresh, 'observed_at': at if matched else None,
                      'work_started_at': observed.get('work_started_at') if fresh and execution == 'working'
                          and type(observed.get('work_started_at')) in (int,float)
                          and math.isfinite(observed['work_started_at']) and 0 <= observed['work_started_at'] <= now else None,
                      'last_observed_conversation_at': last, 'recent_conversation': recent,
                      # A resident Claude console's work; its native session is not a Codex binding.
                      'background': observed['background'] if connected and isinstance(observed.get('background'), dict)
                          and observed.get('human') == row['creator_user_id'] and age is not None and 0 <= age <= 20
                          else None,
                      'engine': 'old', 'runtime': None,
                      'sleeping': sleeping, 'waiting_count': waiting_count})
    return {'schema': 'telecodex.topic-activity/v1', 'observed_at': now,
            'connected': connected, 'activity_days': days, 'counts': counts,
            'items': items, 'truncated': len(rows) > 512,
            'recency_scope': 'attributed bridge turns and bounded native conversation tail; absence is unknown'}


def inventory_source(database):
    path = database.execute('PRAGMA database_list').fetchone()['file']
    info = os.stat(path)
    return hashlib.sha256(f'{path}:{info.st_dev}:{info.st_ino}'.encode()).hexdigest()


def read_owner_json(path):
    try:
        descriptor = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        with os.fdopen(descriptor) as stream:
            info = os.fstat(stream.fileno())
            if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or
                    info.st_mode & 0o077 or info.st_size > 1024 * 1024):
                raise ValueError('inventory snapshot must be bounded and owner-only')
            retained = json.load(stream)
        if not isinstance(retained, dict):
            raise ValueError('expected an inventory object')
        return retained
    except FileNotFoundError:
        return {}


def topic_name_revision(item, name):
    return hashlib.sha256(json.dumps([item['human'], name], sort_keys=True).encode()).hexdigest()


def read_topic_inventory(database, path, days=7, *, flag_store=None, core_state_root=None,
                         old_engine_off=None, core_states=None):
    retained = read_owner_json(path)
    snapshot = retained if (retained.get('schema') == 'telecodex.topic-observations/v1' and
                           retained.get('source') == inventory_source(database)) else {}
    if core_states is None:
        core_states = read_core_states(database, flag_store=flag_store, core_state_root=core_state_root,
                                       old_engine_off=old_engine_off)
    view = topic_activity_inventory(database, snapshot, days, core_states=core_states)
    marker_record = read_owner_json(path.with_name('topic-markers.json'))
    markers = marker_record.get('items', {}) if marker_record.get('source') == inventory_source(database) else {}
    for item in view['items']:
        entry = markers.get(item['key'], {})
        name = (item.get('telegram') or {}).get('name')
        if name and entry.get('revision') == topic_name_revision(item, name):
            item['title_projection'] = {field: entry.get(field) for field in
                                       ('phase', 'applied', 'desired', 'attempted_at')}
    return view


class TopicMarkers:
    """Optional reversible title projection; canonical names/icons are never mutated."""
    def __init__(self, telegram, path):
        self.telegram, self.path = telegram, path
        retained = read_owner_json(path)
        if retained and retained.get('schema') != 'telecodex.topic-markers/v1':
            raise ValueError('unknown topic marker receipt schema')
        self.source = retained.get('source')
        self.state = retained.get('items', {})

    def save(self):
        atomic_json(self.path, {'schema': 'telecodex.topic-markers/v1',
                               'source': self.source, 'items': self.state})

    def update(self, database, snapshot, *, restore=False, now=None, core_states=None):
        now = time.time() if now is None else now
        source = inventory_source(database)
        if self.source is not None and self.source != source:
            raise ValueError('topic marker receipts belong to another database')
        self.source = source
        view = topic_activity_inventory(database, snapshot, now=now, core_states=core_states)
        for item in view['items']:
            key = item['key']
            if int(key.split(':')[1]) <= 0:
                continue
            name = (item.get('telegram') or {}).get('name')
            if not isinstance(name, dict) or not isinstance(name.get('value'), str):
                continue  # Never decorate a guessed native/summary title.
            base = name['value']
            revision = topic_name_revision(item, name)
            entry = self.state.get(key, {})
            if entry and entry.get('revision') != revision:
                # A new canonical name supersedes our old decoration. Do not
                # restore the previous human title or strip arbitrary prefixes.
                self.state.pop(key, None)
                self.save()
                entry = {}
            marker = item['marker'] if item['fresh'] and not restore else ''
            if item['category'] == 'unknown':
                marker = ''  # Restore our known decoration instead of guessing.
            desired = f'{marker} {base}' if marker else base
            if len(desired) > 128:
                desired = base  # Keep the whole canonical name, including long titles.
            lifecycle = (item.get('telegram') or {}).get('lifecycle', {}).get('value')
            # Native goal/execution evidence does not establish Telegram's
            # lifecycle. An observed name may be decorated while lifecycle is
            # unknown; editing a title neither opens a topic nor starts work.
            if lifecycle == 'deleted' or (lifecycle == 'closed' and not entry.get('applied')):
                continue
            if (entry.get('phase') in ('attempting', 'uncertain') or
                    (now < entry.get('retry_at', 0) and not (restore and entry.get('phase') == 'applied')) or
                    entry.get('applied') == desired or
                    (not entry.get('applied') and desired == base)):
                continue
            if not entry and len(self.state) >= 512:
                continue  # Retain uncertain receipts rather than evicting them.
            # Recheck the actual allowed creator and name immediately before the
            # API call. This projection never changes the native binding/title.
            current = database.execute('''SELECT b.value FROM sessions s
                JOIN users u ON u.tg_user_id=s.creator_user_id
                JOIN bot_state b ON b.key='topic_catalog:'||s.chat_id||':'||s.thread_id
                WHERE s.id=? AND s.creator_user_id=? AND u.allowed=1''',
                (item['session'], item['human'])).fetchone()
            if not current or json.loads(current['value']).get('name') != name:
                continue
            entry.update({'revision': revision, 'human': item['human'], 'base': base,
                          'desired': desired, 'phase': 'attempting', 'attempted_at': now, 'native_thread':item['native']})
            self.state[key] = entry
            self.save()  # Lost ACK/restart cannot replay this attempt.
            chat, topic = (int(value) for value in key.split(':'))
            response = self.telegram.call('editForumTopic',
                {'chat_id': chat, 'message_thread_id': topic, 'name': desired},
                background=True, native_thread=item['native'])
            if response is None:
                entry['phase'] = 'uncertain'
            elif response.get('ok') is True and response.get('result') is True:
                entry.update({'phase': 'applied', 'applied': desired, 'retry_at': now + 30})
            else:
                retry = response.get('parameters', {}).get('retry_after', 60)
                entry.update({'phase': 'rejected', 'retry_at': now + max(30, retry)})
            self.save()


def run(args):
    config = tomllib.loads(pathlib.Path(args.config).read_text())
    state = pathlib.Path(args.state_dir)
    state.mkdir(parents=True, exist_ok=True, mode=0o700)
    if state.stat().st_uid != os.getuid() or state.stat().st_mode & 0o077:
        raise ValueError('activity state directory must be owner-only')
    if args.inventory:
        database = readonly(config['db_path'])
        ef = config.get('engine_flag') or {}
        try:
            print(json.dumps(read_topic_inventory(
                database, state / 'topics.json', args.activity_days,
                flag_store=ef.get('store'), old_engine_off=ef.get('old_engine_off'))))
        finally:
            database.close()
        return
    lock = open(state / 'observer.lock', 'a', opener=lambda p, f: os.open(p, f, 0o600))
    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    budget_dir = pathlib.Path(getattr(args, 'telegram_budget_dir', None) or state / 'telegram-budget')
    bridge = readonly(config['db_path'])
    portable_supported = any(column['name'] == 'execution_harness'
                             for column in bridge.execute("PRAGMA table_info(turns)"))
    quiet = idle_status_card_seconds(config)
    labels = card_labels(config)
    background_reader = load_console_background() if portable_supported else None
    console_root = pathlib.Path(getattr(args, 'claude_console_state', None) or pathlib.Path.home() / '.local/state/dm-claude-console')
    background_cache = {}
    if args.restore_topic_markers:
        try:
            markers = TopicMarkers(telegram_transport(config, budget_dir), state / 'topic-markers.json')
            markers.update(bridge, {}, restore=True)
            print(json.dumps({'schema': 'telecodex.topic-marker-retirement/v1',
                              'outcomes': {key: item['phase'] for key, item in markers.state.items()}}))
        finally:
            bridge.close()
            lock.close()
        return
    native_home = pathlib.Path(os.environ.get('CODEX_HOME', pathlib.Path.home() / '.codex'))
    native_db = readonly(native_home / 'state_5.sqlite')
    publisher = None if args.probe else Publisher(telegram_transport(config, budget_dir), state / 'messages.json')
    markers = TopicMarkers(publisher.telegram, state / 'topic-markers.json') if publisher and args.topic_markers else None
    stopped = threading.Event()
    for signum in (signal.SIGINT, signal.SIGTERM):
        signal.signal(signum, lambda *_: stopped.set())
    readers, native = {}, None
    weekly = WeeklyLimit()
    outage = NativeOutage()
    cache = StatusCache()
    status_worker = None
    topic_snapshot = {'schema': 'telecodex.topic-observations/v1',
                      'source': inventory_source(bridge), 'connected': False, 'observations': {}}
    if publisher and args.status_requests:
        status_worker = threading.Thread(target=watch_status_requests,
            args=(config, state, cache, stopped, publisher.telegram, publisher), daemon=True)
        status_worker.start()
    try:
        while not stopped.is_set():
            observations = []
            reports = {}
            bindings = {}
            contexts = {}
            topic_observations = {}
            publications = []
            try:
                if native is None:
                    native = Native(str(config['codex'].get('binary', 'codex')))
                weekly.read(native, time.monotonic())
                ef = config.get('engine_flag') or {}
                core_states = read_core_states(bridge, flag_store=ef.get('store'),
                                               old_engine_off=ef.get('old_engine_off'))
                core_owners = core_states['new_owners']
                consoles = console_sessions(console_root) if background_reader else []
                topics = activity_topics(bridge, portable_supported, consoles)
                known = set()
                for topic in topics:
                    tid = topic['codex_thread_id']
                    key = f"{topic['chat_id']}:{topic['thread_id']}"
                    known.add(key)
                    now = time.time()
                    if key in core_owners:
                        core_state = core_states['states'].get(key)
                        if isinstance(core_state, dict):
                            topic_observations[key] = {**core_state, 'human': topic['creator_user_id']}
                            observations.append({'status': 'active' if core_state['execution'] == 'working' else 'idle',
                                                 'visible': False, 'working': core_state['execution'] == 'working',
                                                 'command': False})
                        reports[key] = core_status_line(core_state, now, labels=labels)
                        entry = publisher.snapshot().get(key) if publisher else None
                        if entry:
                            publisher.retire(key, entry)  # The new core owns Telegram cards for this topic.
                        continue
                    portable = (portable_activity(bridge, topic['chat_id'], topic['thread_id'],
                                                  topic['creator_user_id'], now, quiet, labels)
                                if portable_supported else None)
                    background = None
                    if background_reader and topic['session_id'] in consoles:
                        try:
                            background = background_view(background_reader.observe(
                                console_root / str(topic['session_id']), cache=background_cache))
                        except (OSError, ValueError):
                            background = None
                    if portable:
                        portable_native = portable['native']
                        latest = latest_input(bridge, topic['chat_id'], topic['thread_id'])
                        position = {'exchange': None, 'input_id': latest['message_id'] if latest else None}
                        recent = latest and latest['at'] is not None and now - latest['at'] < quiet
                        pending = pending_requests(bridge, topic['chat_id'], topic['thread_id'], topic['creator_user_id'])
                        merge = merge_requests(bridge, topic['chat_id'], topic['thread_id'], topic['creator_user_id'])
                        text = None
                        if portable['visible'] and not recent:
                            text = portable['text']
                            if background:
                                text += '\n' + background_text(background, now, during_turn=True, labels=labels)
                            text = with_pending(with_merge(text, merge), pending)
                        # The Gateway answers explicit /status for routed portable topics.
                        observations.append({'status': 'active', 'visible': bool(text), 'working': True, 'command': False})
                        topic_observations[key] = {
                            'native': portable_native, 'human': topic['creator_user_id'], 'observed_at': now,
                            'execution': 'working', 'goal_state': 'unavailable', 'work_started_at': portable['started'],
                            'background': background,
                        }
                        if publisher:
                            publications.append((key, topic['chat_id'], topic['thread_id'], portable['turn'],
                                                 text, now, None, position, pending_markup(pending), portable_native))
                        continue
                    if background:
                        # No turn runs, but the topic's resident console still works:
                        # one card after the same quiet, edited at most every few minutes.
                        latest = latest_input(bridge, topic['chat_id'], topic['thread_id'])
                        text, position = background_card(background, latest, now, quiet, labels)
                        pending = pending_requests(bridge, topic['chat_id'], topic['thread_id'], topic['creator_user_id'])
                        text = with_pending(text, pending) if text else None
                        started = [item['started_at'] for item in background['items'] if item['started_at'] is not None]
                        observations.append({'status': 'active', 'visible': bool(text), 'working': True, 'command': False})
                        topic_observations[key] = {
                            'native': background['native'], 'human': topic['creator_user_id'], 'observed_at': now,
                            'execution': 'working', 'goal_state': 'unavailable',
                            'work_started_at': min(started) if started else None, 'background': background,
                        }
                        if publisher:
                            publications.append((key, topic['chat_id'], topic['thread_id'], f"background:{background['native']}",
                                                 text, now, None, position,
                                                 pending_markup(pending), background['native'], BACKGROUND_INTERVAL))
                        continue
                    if tid is None:
                        entry = publisher.snapshot().get(key) if publisher else None
                        if entry:
                            publisher.retire(key, entry)  # Its turn and background work ended.
                        continue
                    command = command_activity(bridge, topic['chat_id'], topic['thread_id'], time.time())
                    row = native_db.execute('SELECT rollout_path FROM threads WHERE id=? AND archived=0', (tid,)).fetchone()
                    if not row and not command:
                        entry = publisher.snapshot().get(key) if publisher else None
                        if entry:
                            publisher.retire(key, entry)
                        continue
                    path = pathlib.Path(row['rollout_path']).resolve() if row else native_home / 'sessions' / '.no-rollout'
                    if not path.is_relative_to((native_home / 'sessions').resolve()):
                        raise ValueError('rollout outside native session directory')
                    reader = readers.setdefault(path, Rollout(path, tid)) if row else Rollout(path, tid)
                    if reader.thread_id != tid:
                        raise ValueError('cached rollout binding mismatch')
                    try:
                        if row:
                            reader.refresh()
                    except (OSError, ValueError):
                        if publisher and key in publisher.snapshot():
                            publisher.update(key, topic['chat_id'], topic['thread_id'], reader.turn_id,
                                '⚠️ Native activity unavailable · rollout unconfirmed', time.time(),
                                native_thread=tid)
                        continue
                    status = native.status(tid)
                    children = [native.status(child) for child in sorted(reader.agents)[:32]
                                if linked_child(native_db, child, tid)]
                    now = time.time()
                    report = status_report(status, reader, children, now)
                    observed_goal = native.goal_observation(tid)
                    goal = goal_line(observed_goal['goal'])
                    recovery = goal_recovery_state(bridge, topic['creator_user_id'], topic['chat_id'], topic['thread_id'], tid)
                    recovery_text = recovery_line(recovery, now)
                    if recovery_text:
                        goal = (goal + '\n' if goal else '') + recovery_text
                    active_text = status_line(status, reader, children, now)
                    text = status_line(status, reader, children, now, automatic=True, quiet=quiet)
                    if not text and recovery and recovery['enabled'] is True and recovery['state'] in ('waiting', 'claimed', 'submitted', 'uncertain', 'partial'):
                        text = '⏳ Goal continuation pending'
                    if command:
                        report = active_text = command['line']
                        text = command['line'] if now-command['started'] >= quiet else None
                    work_active = bool(active_text)
                    topic_observations[key] = {
                        'native': tid, 'human': topic['creator_user_id'], 'observed_at': now,
                        'execution': ('working' if work_active else 'idle')
                            if status.get('type') in ('active', 'idle', 'notLoaded') else 'unknown',
                        'goal_state': observed_goal['state'],
                        'tools_running': bool(reader.calls or any(child.get('type') == 'active' for child in children)) if status.get('type') in ('active','idle','notLoaded') else None,
                        'error': status.get('type') == 'systemError' if status.get('type') in ('active','idle','notLoaded','systemError') else None,
                        'waiting_for_human': any(flag in status.get('activeFlags', []) for flag in ('waitingOnApproval','waitingOnUserInput')) if status.get('type') in ('active','idle','notLoaded') else None,
                        'last_conversation_at': reader.last_conversation_at,
                        'work_started_at': (command['started'] if command else timestamp(reader.started)) if work_active else None}
                    update = pending_update_line(args.pending_update_record, key, now)
                    report, active_text, text = combine_update_status(report, active_text, text, update)
                    pending = pending_requests(bridge,topic['chat_id'],topic['thread_id'],topic['creator_user_id'])
                    merge = merge_requests(bridge,topic['chat_id'],topic['thread_id'],topic['creator_user_id'])
                    active_text = with_merge(active_text,merge)
                    text = with_merge(text,merge)
                    if pending and pending['pending']:
                        active_text = with_pending(active_text,pending)
                        text = with_pending(text,pending)
                    exchange = timestamp(reader.last_exchange)
                    if (update or pending or merge or recovery) and exchange is not None and now - exchange < quiet:
                        text = None
                    latest = latest_input(bridge, topic['chat_id'], topic['thread_id'])
                    position = {'exchange': reader.last_exchange,
                                'input_id': latest['message_id'] if latest else None}
                    reports[key] = with_goal(report, goal)
                    bindings[key] = tid
                    contexts[key] = {'turn': command['operation'] if command else reader.request_id or reader.turn_id,
                                     'command': command['operation'] if command else None,
                                     'active': bool(active_text), 'position': position}
                    if not command and status.get('type') in ('unknown', 'systemError') and publisher and key in publisher.snapshot():
                        text = '⚠️ Native activity unavailable · state unconfirmed'
                    if not command and text is None and status.get('type') == 'idle' and topic['turn_status'] == 'running':
                        text = '⏳ Finishing delivery · native work ended'
                    if latest and latest['at'] is not None and now - latest['at'] < quiet:
                        text = None
                    # Fast turns stay clean; existing active turns qualify immediately.
                    started = timestamp(reader.started)
                    if text and not command and started is not None and now - started < quiet:
                        text = None
                    if text:
                        text += ' · ' + weekly.label(native, time.monotonic())
                    if active_text:
                        active_text += ' · ' + weekly.label(native, time.monotonic())
                    text = with_goal(text, goal)
                    active_text = with_goal(active_text, goal)
                    observations.append({'status': status.get('type'), 'visible': bool(text), 'working': work_active, 'command': bool(command)})
                    if publisher:
                        # A card without live work (pending requests, delivery or
                        # goal notes) only changes by its clocks: edit it rarely.
                        interval = 30 if work_active or command else BACKGROUND_INTERVAL
                        publications.append((key, topic['chat_id'], topic['thread_id'],
                                             command['operation'] if command else reader.request_id or reader.turn_id, text, now,
                                             active_text, position, pending_markup(pending), tid, interval))
                # Include core-owned topics that have no old Codex binding in topics.json too.
                for core_key in core_owners - known:
                    core_state = core_states['states'].get(core_key)
                    if isinstance(core_state, dict):
                        chat_s, thread_s = core_key.split(':', 1)
                        row = bridge.execute(
                            'SELECT s.creator_user_id FROM sessions s JOIN users u ON u.tg_user_id=s.creator_user_id '
                            'WHERE u.allowed=1 AND s.chat_id=? AND s.thread_id=? ORDER BY s.id DESC LIMIT 1',
                            (int(chat_s), int(thread_s))).fetchone()
                        if row is not None:
                            topic_observations[core_key] = {**core_state, 'human': row['creator_user_id']}
                            observations.append({'status': 'active' if core_state['execution'] == 'working' else 'idle',
                                                 'visible': False, 'working': core_state['execution'] == 'working',
                                                 'command': False})
                # Publish the native snapshot before automatic Telegram delivery can wait.
                cache.update(reports, bindings, weekly, contexts)
                topic_snapshot['connected'] = True
                topic_snapshot['observations'] = topic_observations
                atomic_json(state / 'topics.json', topic_snapshot)
                inventory = topic_activity_inventory(bridge, topic_snapshot, args.activity_days,
                                                     core_states=core_states)
                if publisher:
                    if markers:
                        markers.update(bridge, topic_snapshot, core_states=core_states)
                    for publication in publications:
                        publisher.update(*publication[:6], active_text=publication[6],
                                         position=publication[7], markup=publication[8],
                                         native_thread=publication[9],
                                         interval=publication[10] if len(publication) > 10 else 30)
                    for key, entry in publisher.snapshot().items():
                        if key not in known:
                            publisher.retire(key, entry)
                atomic_json(state / 'health.json', {'source': inventory_source(bridge), 'updated_at': time.time(), 'connected': True,
                            'topics': len(observations), 'active': sum(x['working'] for x in observations),
                            'topic_activity': {'observed_at': inventory['observed_at'],
                                               'counts': inventory['counts']},
                            'weekly_available': weekly.available,
                            'weekly_resets_at': weekly.resets_at,
                            'status_requests_alive': status_worker.is_alive() if status_worker else False,
                            'published': sum(bool(x.get('message_id')) for x in publisher.snapshot().values()) if publisher else 0})
                outage.recovered()
                if args.probe:
                    print(json.dumps({'connected': True, 'topics': observations, 'weekly_available': weekly.available}))
                    return
            except (OSError, ValueError, sqlite3.Error, queue.Empty, TimeoutError):
                if native:
                    native.close()
                native = None
                # A transient failure leaves cards as last published: no edit, so
                # no refreshed claim. /status still ages its snapshot out after
                # 20 s (StatusCache.respond). Only a sustained outage is announced.
                if outage.failed():
                    # Keep routing, but never answer with an old live claim after disconnect.
                    if cache.value is not None:
                        previous_reports, previous_bindings, *_ = cache.value
                        unavailable = {key: '⚠️ Native connection unavailable · state unconfirmed'
                                       for key in previous_reports}
                        weekly.available = weekly.resets_at = None
                        cache.update(unavailable, previous_bindings, weekly)
                    if publisher:
                        for key, entry in publisher.snapshot().items():
                            publisher.update(key, entry['chat_id'], entry['topic'], entry['turn'],
                                             '⚠️ Native connection unavailable · activity unconfirmed', time.time(),
                                             native_thread=entry.get('native_thread'))
                atomic_json(state / 'health.json', {'updated_at': time.time(), 'connected': False})
                topic_snapshot['connected'] = False
                atomic_json(state / 'topics.json', topic_snapshot)
                if markers:
                    markers.update(bridge, topic_snapshot)
                if args.probe:
                    raise RuntimeError('native activity probe unavailable') from None
            stopped.wait(8)
    finally:
        stopped.set()
        topic_snapshot['connected'] = False
        atomic_json(state / 'topics.json', topic_snapshot)
        if status_worker:
            status_worker.join(timeout=2)
        if native:
            native.close()
        if publisher and not args.retain_projections:
            if markers:
                markers.update(bridge, topic_snapshot, restore=True)
            for key, entry in publisher.snapshot().items():
                publisher.retire(key, entry)
        bridge.close()
        native_db.close()
        lock.close()


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--config', required=True)
    parser.add_argument('--state-dir', required=True)
    parser.add_argument('--claude-console-state',
                        help='Claude console state root (default ~/.local/state/dm-claude-console)')
    parser.add_argument('--telegram-budget-dir',
                        help='owner-only directory shared by every process that holds this bot, for its '
                             'Telegram cooldown and automatic-call budget (default: STATE_DIR/telegram-budget)')
    parser.add_argument('--pending-update-record', help='owner-only heartbeat receipt for an explicitly configured finite bot updater')
    action = parser.add_mutually_exclusive_group()
    action.add_argument('--probe', action='store_true', help='read-only; no token or Telegram calls')
    action.add_argument('--inventory', action='store_true',
                        help='finite cached topic inventory; no native attachment or Telegram calls')
    action.add_argument('--restore-topic-markers', action='store_true',
                        help='finite retirement of acknowledged owned markers; no native attachment')
    parser.add_argument('--topic-markers', action='store_true',
                        help='opt in to reversible goal/work markers on known canonical topic names')
    parser.add_argument('--activity-days', type=int, choices=range(1, 366), default=7,
                        metavar='DAYS', help='recent conversation window, 1–365 days (default 7)')
    parser.add_argument('--retain-projections', action='store_true',
                        help='keep Activity cards and marker receipts across a service replacement')
    parser.add_argument('--status-requests', action='store_true',
                        help='supplement newly handled /status commands with activity and weekly quota')
    try:
        run(parser.parse_args())
    except Exception as error:
        # Exception strings can contain private filenames or credential-bearing URLs.
        raise SystemExit(f'activity observer failed ({type(error).__name__})') from None
