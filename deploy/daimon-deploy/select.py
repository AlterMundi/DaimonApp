#!/usr/bin/env python3
"""Rolling selector for the Gateway, shipped with each release.

daimon-deploy calls it to replace the serving Gateway with a release binary and
profile without restarting anything else:

  select.py --roll BINARY PROFILE SHA256 [--fence UUID] [--recover-resident LOCAL_TURN]
  select.py --settle BINARY PROFILE SHA256
  select.py --resident-readiness

--settle is for a unit whose selector drop-in does not name what it runs, or that runs nothing: the drop-in names BINARY, and only where nothing
runs the unit is started and verified. It refuses while another binary runs.

A roll arms (or, with --fence, adopts) the Gateway rollout fence, CAS-replaces
the one selector drop-in, restarts only the Gateway unit (the owner socket stays
held by systemd) and verifies the successor: the exact binary and profile, the
owner socket, the TeleDaimon adapter identity, the coordination graph, Alerts,
unchanged protected PIDs, adopted resident workers, Codex turn continuity and a
fresh Activity readback. If verification fails it restores the predecessor's
selection and restarts onto it.

Host specifics come from the [gateway] table of the daimon-deploy host
configuration (see docs/daimon-deploy.md); nothing host-specific lives here.
Standard library plus this release's own dashboard/ and scripts/ packages.
"""
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import re
import signal
import sqlite3
import subprocess
import sys
import tempfile
import time
import tomllib
import urllib.request
import uuid

HERE = Path(__file__).resolve().parent
RELEASE_ROOT = HERE.parents[1]
for _path in (str(HERE), str(RELEASE_ROOT)):
    if _path not in sys.path:
        sys.path.insert(0, _path)

import daimon_deploy  # noqa: E402  (same directory)

PORTABLE_HARNESSES = ('claude', 'antigravity', 'muse', 'qwen', 'minimax', 'goose')
EXIT_SELECTION_FAILED = 70
# A Gateway that failed its check, or that answers nothing, gets this long to end by itself.
FAILED_STOP_SECONDS = 15
# The serving Gateway answers nothing when every ask of this long ends in silence or 'busy'.
SILENT_SECONDS = 30
DEFAULT_DROPIN = daimon_deploy.GATEWAY_DROPIN
UNITS = daimon_deploy.UNITS


# ------------------------------------------------------------------ host access

def service(*args, timeout=18):
    return subprocess.check_output(['systemctl', '--user', *args], text=True, timeout=timeout,
                                   env=dict(os.environ, **daimon_deploy.user_env())).strip()


def system_prop(unit, key):
    return subprocess.check_output(['systemctl', 'show', unit, f'--property={key}', '--value'],
                                   text=True, timeout=6).strip()


def prop(unit, key):
    return service('show', unit, '-p', key, '--value')


def pid(unit):
    return int(prop(unit, 'MainPID') or 0)


def end_main(unit, process):
    """SIGKILL the main process of a unit and nothing else of its cgroup.

    The pidfd is taken before the unit is asked again, so a reused PID is never hit."""
    try:
        handle = os.pidfd_open(process)
    except ProcessLookupError:
        return False
    try:
        if pid(unit) != process:
            return False
        signal.pidfd_send_signal(handle, signal.SIGKILL)
        return True
    except ProcessLookupError:
        return False
    finally:
        os.close(handle)


def restart(unit, serving=None, timeout=90):
    """Restart the unit onto its selection.

    'serving' is the PID of a Gateway known to be bad: it has FAILED_STOP_SECONDS
    to end after SIGTERM, then its main process is killed. Resident workers run in
    units of their own and are not signalled. Without it the unit's own stop time
    applies, as in any normal roll. Returns whether the process was killed."""
    if not serving:
        service('restart', unit, timeout=timeout)
        return False
    deadline = time.monotonic() + timeout
    service('restart', '--no-block', unit)
    grace, killed = time.monotonic() + FAILED_STOP_SECONDS, False
    while pid(unit) in (0, serving) or prop(unit, 'ActiveState') != 'active':
        now = time.monotonic()
        if now >= deadline:
            raise RuntimeError(f'{unit} did not start again within {timeout} s')
        if not killed and now >= grace:
            killed = end_main(unit, serving)
            grace = now + 1  # asked again only if it was not hit
        time.sleep(.1)
    return killed


def argv(proc):
    return [os.fsdecode(a) for a in (Path('/proc') / str(proc) / 'cmdline').read_bytes().split(b'\0') if a]


def digest(path):
    with Path(path).open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def write_json(path, value):
    path = Path(path)
    fd, temporary = tempfile.mkstemp(dir=path.parent, prefix=f'.{path.name}.')
    try:
        with os.fdopen(fd, 'w') as stream:
            os.fchmod(stream.fileno(), 0o600)
            json.dump(value, stream, indent=1, sort_keys=True, default=str)
            stream.write('\n')
            stream.flush()
            os.fsync(stream.fileno())
        os.replace(temporary, path)
    finally:
        Path(temporary).unlink(missing_ok=True)


def read_json(path):
    return json.loads(Path(path).expanduser().read_text())


# ------------------------------------------------------------------ settings

class Host:
    """Host facts for one Gateway unit, from the daimon-deploy [gateway] table."""

    def __init__(self, cfg, profile):
        self.cfg = cfg
        self.unit = cfg.get('unit', 'compaii-telegram.service')
        self.listener = cfg.get('listener', self.unit.removesuffix('.service') + '.socket')
        self.selector = UNITS / f'{self.unit}.d' / cfg.get('selector_dropin', DEFAULT_DROPIN)
        self.protected_units = list(cfg.get('protected_units', []))
        self.protected_system_units = list(cfg.get('protected_system_units', []))
        self.optional_system_units = list(cfg.get('optional_system_units', []))
        self.activity_unit = cfg.get('activity_unit')
        self.adapter_identity = cfg.get('adapter_identity')
        self.alerts_binding = cfg.get('alerts_binding')
        self.profile = Path(profile)
        self.config = tomllib.loads(self.profile.read_text())
        self.socket = Path(self.config['session_control']['socket_path'])
        self.state = Path(self.config['db_path'])


def load_host(profile=None):
    cfg = daimon_deploy.load_config()['gateway']
    if profile is None:
        live = pid(cfg.get('unit', 'compaii-telegram.service'))
        if not live:
            raise RuntimeError('The Gateway unit is not running')
        profile = argv(live)[1]
    return Host(cfg, profile)


# ------------------------------------------------------------------ selection drop-in

def selection(binary, settings):
    return f'[Service]\nExecStart=\nExecStart={binary} {settings}\n'.encode()


def selected_exec(text):
    """The last ExecStart of one selector drop-in, as (binary, profile)."""
    chosen = None
    for line in text.decode().splitlines():
        line = line.strip()
        if line.startswith('ExecStart=') and line != 'ExecStart=':
            chosen = line.removeprefix('ExecStart=').split()
    if not chosen or len(chosen) != 2:
        raise RuntimeError('The selector drop-in does not name one binary and one profile')
    return Path(chosen[0]), Path(chosen[1])


def replace(path, expected, proposed):
    current = path.read_bytes() if path.exists() else None
    if current != expected or path.is_symlink():
        raise RuntimeError('Selection changed during the roll')
    mode = path.stat().st_mode & 0o777 if current is not None else 0o600
    fd, temporary = tempfile.mkstemp(dir=path.parent)
    try:
        with os.fdopen(fd, 'wb') as stream:
            os.fchmod(stream.fileno(), mode)
            stream.write(proposed)
            stream.flush()
            os.fsync(stream.fileno())
        os.replace(temporary, path)
    finally:
        Path(temporary).unlink(missing_ok=True)
    parent = os.open(path.parent, os.O_DIRECTORY)
    try:
        os.fsync(parent)
    finally:
        os.close(parent)


# ------------------------------------------------------------------ probes

def alerts_health(host):
    if not host.alerts_binding:
        return None
    binding = read_json(host.alerts_binding)
    token = Path(binding['token_file']).expanduser().read_text().strip()
    request = urllib.request.Request(binding['base_url'].rstrip('/') + '/v1/status',
                                     headers={'Authorization': 'Bearer ' + token})
    with urllib.request.urlopen(request, timeout=4) as result:
        report = json.load(result)
    if report.get('schema') != 'daimon-alerts/v1':
        raise RuntimeError('Alerts status schema differs')
    return report['schema']


def ready_adapter(host):
    """The serving TeleDaimon adapter answers through the owner socket with its identity."""
    if not host.adapter_identity:
        return
    from dashboard.provider import ProviderUnavailable, control
    split = read_json(host.adapter_identity)
    deadline = time.monotonic() + 39
    while True:
        try:
            state = control(str(host.socket), envelope={'sessions_telegram': {'operation': 'status'}})
            if (state['id'] != split['bot_id']
                    or state['credential_fingerprint'] != split['credential_fingerprint']):
                raise RuntimeError('Serving adapter identity differs')
            return
        except (OSError, KeyError, ProviderUnavailable):
            if time.monotonic() >= deadline:
                raise
            time.sleep(.5)


def protected_pids(host):
    result = {unit: pid(unit) for unit in host.protected_units}
    for unit in (*host.protected_system_units, *host.optional_system_units):
        result[unit] = int(system_prop(unit, 'MainPID') or 0)
    missing = [name for name in (*host.protected_units, *host.protected_system_units) if not result[name]]
    if missing:
        raise RuntimeError(f'Expected service is inactive: {missing}')
    for unit in host.optional_system_units:
        if not result[unit] and system_prop(unit, 'ActiveState') not in ('inactive', 'failed'):
            raise RuntimeError(f'{unit} is transitioning')
    return result


def activity_health(host, activity_pid, since, timeout=40):
    """A fresh connected readback from the same Activity observer process."""
    if not host.activity_unit:
        return None
    from scripts.activity_indicator import read_owner_json
    command = argv(activity_pid)
    directory = Path(command[command.index('--state-dir') + 1])
    deadline = time.monotonic() + timeout
    while pid(host.activity_unit) == activity_pid:
        snapshot = read_owner_json(directory / 'health.json')
        stamp = snapshot.get('updated_at', 0)
        if (snapshot.get('connected') is True and snapshot.get('status_requests_alive') is True
                and isinstance(stamp, (int, float)) and since <= stamp <= time.time() + 1):
            return {'pid': activity_pid, 'updated_at': stamp, 'connected': True, 'status_requests_alive': True}
        if time.monotonic() >= deadline:
            break
        time.sleep(0.25)
    raise RuntimeError('The Activity observer did not publish a fresh connected readback')


def owned_listener(host):
    info = host.socket.lstat()
    return (info.st_dev, info.st_ino, info.st_uid, info.st_mode)


def wait_named_role(host, executable, profile, sha256):
    deadline = time.monotonic() + 10
    while True:
        live = pid(host.unit)
        if live:
            try:
                if (argv(live) == [str(executable), str(profile)]
                        and digest(Path('/proc') / str(live) / 'exe') == sha256):
                    return live
            except (OSError, subprocess.SubprocessError):
                pass
        if time.monotonic() >= deadline or prop(host.unit, 'ActiveState') == 'failed':
            raise RuntimeError('Observed executable or profile differs from the selected role')
        time.sleep(.2)


def verify_selected(host, binary, selected_profile):
    live = wait_named_role(host, binary, selected_profile, digest(binary))
    if prop(host.listener, 'ActiveState') != 'active' or not host.socket.is_socket():
        raise RuntimeError('Owner socket listener is not active')
    ready_adapter(host)
    reply = json.loads(subprocess.check_output(
        [str(binary), '--control', str(selected_profile), 'coordination', 'graph', '{"limit":1}'],
        text=True, timeout=12))
    if not reply.get('ok') or reply['result'].get('schema') != 'daimon.coordination-graph/v1':
        raise RuntimeError('Coordination graph readback failed')
    alerts_health(host)
    return live


# ------------------------------------------------------------------ journal reads

def readonly(path):
    return sqlite3.connect(Path(path).resolve().as_uri() + '?mode=ro', uri=True, timeout=4)


def resident_rows(host, ids=None):
    query = """SELECT t.id, t.execution_harness, t.native_thread_id, t.resident_attempt,
                      t.resident_output_cursor, t.status
               FROM turns AS t"""
    params = ()
    if ids is None:
        query += " WHERE t.status='running' AND coalesce(t.execution_harness,'')!='codex'"
    elif ids:
        query += " WHERE t.id IN (" + ",".join("?" for _ in ids) + ")"
        params = list(ids)
    else:
        return {}
    with readonly(host.state) as db:
        return {row[0]: row[1:] for row in db.execute(query, params)}


def broker_pid(attempt):
    return pid(f'daimon-worker-{uuid.UUID(attempt).hex}.service')


def cgroup_of(process):
    if process <= 0:
        raise RuntimeError('Expected an independently running process')
    membership = Path(f'/proc/{process}/cgroup').read_text().strip()
    if not membership:
        raise RuntimeError('The selected process has no cgroup membership')
    return membership


def worker_process_identity(broker, scope):
    """The child the resident broker owns, without process arguments."""
    try:
        children = Path(f'/proc/{broker}/task/{broker}/children').read_text().split()
        if len(children) != 1:
            return None
        child = int(children[0])
        stats = Path(f'/proc/{child}/stat').read_text().rsplit(')', 1)[1].split()
        if int(stats[1]) != broker or stats[0] == 'Z' or cgroup_of(child) != scope:
            return None
        return {'pid': child, 'start_ticks': int(stats[19])}
    except (FileNotFoundError, ProcessLookupError):
        return None


def receiving_roots(settings, reference):
    """Both profiles share the journal, the owner socket and resident state roots."""
    info = tomllib.loads(Path(settings).read_text())
    if not info['codex'].get('shared_app_server'):
        raise RuntimeError('The profile does not use the shared native server')
    if info['db_path'] != reference['db_path'] or info['session_control'] != reference['session_control']:
        raise RuntimeError('The profiles differ in journal or owner control')
    paths = {name: value['resident_worker']['state_root']
             for name, value in info['interaction'].items()
             if name.endswith('foreground') and isinstance(value, dict) and 'worker_command' in value
             and isinstance(value.get('resident_worker'), dict)}
    if not paths:
        raise RuntimeError('The profile configures no resident worker')
    return paths


def read_resident_completion(host, local, snapshot):
    harness, thread, attempt, previous_cursor, _ = snapshot
    report = {'local_turn': local, 'harness': harness, 'state': 'unconfirmed'}
    if not thread or not attempt:
        return report
    current = resident_rows(host, [local]).get(local)
    if not current or current[:3] != (harness, thread, attempt):
        report['state'] = 'binding_changed'
        return report
    if current[-1] != 'completed':
        report['state'] = current[-1]
        if current[-1] == 'running':
            with readonly(host.state) as store:
                adopted = store.execute(
                    """SELECT EXISTS(
                       SELECT 1 FROM bot_state b JOIN interaction_instructions i
                       ON i.id=json_extract(b.value,'$')
                       JOIN app_instance_lock writer ON writer.key='main'
                       WHERE b.key='execution_root:'||? AND i.phase='submitting'
                         AND i.instance_id=writer.instance_id
                         AND json_extract(i.doc,'$.local_turn')=?
                         AND json_extract(i.doc,'$.native_thread')=?)""",
                    (local, local, thread),
                ).fetchone()[0]
            report['collector'] = 'adopted' if adopted else 'unconfirmed'
        return report
    if not isinstance(current[3], int) or not isinstance(previous_cursor, int) or current[3] < previous_cursor:
        report['state'] = 'cursor_regressed'
        return report
    settings = host.config['interaction'].get(f'{harness}_foreground')
    if not settings or not settings.get('resident_worker'):
        return report
    journal = Path(settings['resident_worker']['state_root']) / uuid.UUID(attempt).hex / 'journal.sqlite'
    if not journal.is_file():
        return report
    with readonly(journal) as worker:
        starts = worker.execute(
            "SELECT frame,status FROM input WHERE json_extract(frame,'$.type')='start'").fetchall()
        commits = worker.execute(
            "SELECT frame,status FROM input WHERE json_extract(frame,'$.type')='submission_decision'").fetchall()
        outcomes = worker.execute(
            "SELECT frame FROM output WHERE json_extract(frame,'$.type')='outcome'").fetchall()
    if len(starts) != 1 or len(commits) != 1 or len(outcomes) != 1:
        report['state'] = 'native_journal_disagrees'
        return report
    start, decision, outcome = (json.loads(item[0]) for item in (starts[0], commits[0], outcomes[0]))
    input_id = start.get('inputId')
    if not isinstance(input_id, str) or not input_id:
        return report
    if (starts[0][1] != 'written' or commits[0][1] != 'written' or decision.get('committed') is not True
            or any(item.get('inputId') != input_id or item.get('sessionId') != start.get('sessionId')
                   for item in (decision, outcome))
            or outcome.get('outcome', {}).get('phase') != 'completed'):
        report['state'] = 'native_journal_disagrees'
        return report
    with readonly(host.state) as store:
        binding = store.execute(
            "SELECT json_extract(doc,'$.local_turn'), json_extract(doc,'$.native_thread') "
            "FROM interaction_instructions WHERE id=?", (input_id,)).fetchone()
        finals = store.execute(
            "SELECT COUNT(*) FROM interaction_results WHERE local_turn=? AND native_thread=? "
            "AND native_turn=? AND item_id='final'", (local, thread, f'gateway:{harness}:{input_id}'),
        ).fetchone()[0]
    report['state'] = 'one_retained_result' if binding == (local, thread) and finals == 1 else 'result_unconfirmed'
    return report


def verify_resident_adoptions(host, previous, required, recovery=None, timeout=15):
    """A live process alone does not confirm the successor adopted its output."""
    deadline = time.monotonic() + timeout
    while True:
        evidence = {local: read_resident_completion(host, local, previous[local]) for local in previous}
        pending = {local for local in required
                   if evidence[local]['state'] == 'running' and evidence[local].get('collector') != 'adopted'}
        broken = {local for local, report in evidence.items()
                  if report['state'] in ('binding_changed', 'cursor_regressed')}
        if broken:
            raise RuntimeError(f'Resident bindings changed: {sorted(broken)}')
        if recovery is not None and evidence[recovery]['state'] not in ('running', 'one_retained_result'):
            raise RuntimeError(f'Requested resident recovery has no confirmed result: {recovery}')
        if not pending:
            return evidence
        if time.monotonic() >= deadline:
            raise RuntimeError(f'Live resident collectors not adopted: {sorted(pending)}')
        time.sleep(0.2)


# ------------------------------------------------------------------ native (Codex) continuity

def db_state(host):
    with readonly(host.state.resolve()) as conn:
        conn.execute('PRAGMA query_only=ON')
        max_turn_id = conn.execute('SELECT COALESCE(MAX(id),0) FROM turns').fetchone()[0]
        human = host.config['session_control']['human_id']
        owned = conn.execute(
            'SELECT chat_id,thread_id,codex_thread_id FROM sessions WHERE creator_user_id=? '
            'AND codex_thread_id IS NOT NULL ORDER BY chat_id,thread_id LIMIT 257', (human,)).fetchall()
        if len(owned) > 256:
            raise ValueError('Owned session inventory exceeds the observation bound')
    return {'max_turn_id': max_turn_id, 'owned': [list(row) for row in owned]}


def observer(binary):
    from scripts.activity_indicator import Native

    class Observer(Native):
        def rpc(self, method, params):
            if method not in ('thread/loaded/list', 'thread/turns/list'):
                return super().rpc(method, params)
            self.sequence += 1
            request = self.sequence
            self.send(dict(id=request, method=method, params=params))
            deadline = time.monotonic() + 4
            while time.monotonic() < deadline:
                item = self.messages.get(timeout=max(.01, deadline - time.monotonic()))
                if item.get('id') == request:
                    if 'error' in item:
                        raise RuntimeError('Native collector observation refused')
                    return item['result']
            raise TimeoutError('Native observation expired')

    return Observer(binary)


# Thread states that cannot hold a running turn. An 'active' or unreported state is read.
SETTLED_THREAD_STATES = ('idle', 'notLoaded', 'systemError')


def live_turns(reader, thread):
    """The in-progress turns of one thread, read newest first.

    A thread runs one turn at a time, so a live turn is the newest one: once a
    page reaches a finished turn, older pages cannot hold a live one. Before
    2026-12-08 a non-idle thread whose newest 100 turns were all finished
    (for example a thread left in an error state) was reported as an
    incomplete observation and refused every selection, including the
    automatic rollback."""
    cursor, live = None, []
    for _ in range(5):
        page = reader.rpc('thread/turns/list', dict(threadId=thread, cursor=cursor, limit=20,
                                                    sortDirection='desc', itemsView='notLoaded'))
        for row in page['data']:
            if row['status'] != 'inProgress':
                return live
            live.append(row['id'])
        cursor = page.get('nextCursor')
        if cursor is None:
            return live
    raise RuntimeError('Native turn observation incomplete')


def observe(app, owned):
    """Live native Codex turns of the owner's sessions (read-only)."""
    reader = observer(app)
    turns = []
    try:
        loaded = reader.rpc('thread/loaded/list', {'limit': 256})
        if loaded.get('nextCursor'):
            raise RuntimeError('Incomplete loaded thread observation')
        current = set(loaded['data'])
        for chat, topic, thread in owned:
            if thread not in current or reader.status(thread)['type'] in SETTLED_THREAD_STATES:
                continue
            turns.extend(dict(chat=chat, topic=topic, thread=thread, turn=turn)
                         for turn in live_turns(reader, thread))
    finally:
        reader.close()
    if len({(row['thread'], row['turn']) for row in turns}) != len(turns):
        raise RuntimeError('A live native turn has multiple retained topic bindings')
    return {'turns': turns}


def terminal_native(app, target):
    reader = observer(app)
    try:
        cursor = None
        for _ in range(5):
            page = reader.rpc('thread/turns/list', dict(threadId=target['thread'], cursor=cursor, limit=20,
                                                        sortDirection='desc', itemsView='notLoaded'))
            for item in page['data']:
                if item['id'] == target['turn']:
                    return item['status']
            cursor = page.get('nextCursor')
            if not cursor:
                break
        return 'unconfirmed'
    finally:
        reader.close()


def collector_exists(host, target, before_count):
    with readonly(host.state) as conn:
        return conn.execute(
            """SELECT 1 FROM turns t JOIN native_collections c ON c.local_turn=t.id
               WHERE t.native_thread_id=? AND c.first_turn=? AND t.id>? AND t.status IN ('running','completed')
               LIMIT 1""", (target['thread'], target['turn'], before_count)).fetchone() is not None


def attach(host, binary, profile, target, before_count):
    """Ask the successor to collect one live native turn the predecessor was collecting."""
    app = host.config['codex']['binary']
    after = observe(app, [(target['chat'], target['topic'], target['thread'])])
    if not any(row['turn'] == target['turn'] for row in after['turns']):
        terminal = terminal_native(app, target)
        if terminal in ('completed', 'interrupted', 'failed'):
            return 'same_turn_terminal_observed'
        return 'native_turn_outcome_unconfirmed'
    proc = subprocess.run([str(binary), '--control', str(profile), 'attach-active',
                           *map(str, (target['chat'], target['topic'], target['thread'], target['turn']))],
                          capture_output=True, text=True, timeout=12)
    deadline = time.monotonic() + 7
    while time.monotonic() < deadline:
        if collector_exists(host, target, before_count):
            return 'same_turn_collector_observed'
        time.sleep(.18)
    try:
        receipt = json.loads(proc.stdout)
    except (TypeError, ValueError):
        receipt = None
    result = receipt.get('result') if isinstance(receipt, dict) else None
    acknowledged = (proc.returncode == 0 and isinstance(result, dict) and receipt.get('ok') is True
                    and result.get('state') == 'attachment_queued'
                    and result.get('native_thread') == target['thread']
                    and result.get('native_turn') == target['turn'])
    return 'attachment_ack_without_collector' if acknowledged else 'same_turn_attachment_unconfirmed'


def reconcile_native(host, binary, profile, retained, outcome_path, before_count):
    """Every live native Codex turn is collected by the successor, or its outcome is recorded."""
    app = host.config['codex']['binary']
    current = observe(app, db_state(host)['owned'])
    turns = {(turn['thread'], turn['turn']): turn
             for group in (retained['native_before'], retained['native_at_stop'], current)
             for turn in group['turns']}
    previous = {(row['thread'], row['turn']): row for row in retained['collectors']}
    for identity, turn in turns.items():
        existing = previous.get(identity)
        if existing and existing['outcome'] in ('same_turn_collector_observed', 'same_turn_completed'):
            continue
        terminal = terminal_native(app, turn)
        if terminal == 'completed':
            outcome = 'same_turn_completed'
        elif terminal in ('failed', 'interrupted'):
            outcome = 'same_turn_' + terminal
        elif terminal == 'inProgress' and collector_exists(host, turn, before_count):
            outcome = 'same_turn_collector_observed'
        elif existing:
            continue  # Observation may settle an original attachment. Never submit it twice.
        elif terminal != 'inProgress':
            outcome = 'native_turn_outcome_unconfirmed'
        else:
            # Store intent before crossing the owner socket.
            row = {**turn, 'outcome': 'same_turn_attachment_unconfirmed'}
            retained['collectors'].append(row)
            write_json(outcome_path, retained)
            result = attach(host, binary, profile, turn, before_count)
            if result == 'same_turn_terminal_observed':
                result = 'same_turn_' + terminal_native(app, turn)
            row['outcome'] = result
            write_json(outcome_path, retained)
            continue
        if existing:
            existing['outcome'] = outcome
        else:
            retained['collectors'].append({**turn, 'outcome': outcome})
        write_json(outcome_path, retained)
    return all(row['outcome'] in ('same_turn_collector_observed', 'same_turn_completed')
               for row in retained['collectors'])


def carry_unconfirmed_collectors(binary, live, native):
    """Keep a prior uncertain attachment tied to its exact live native turn."""
    receipt = Path(binary).parent / 'rolling-selection-receipt.json'
    if not receipt.exists():
        return []
    previous = json.loads(receipt.read_text())
    if previous.get('phase') != 'serving' or previous.get('pid') != live:
        return []
    if previous.get('sha256') != digest(binary):
        raise RuntimeError('Prior collector receipt does not match the loaded binary')
    active = {(turn['thread'], turn['turn']) for turn in native['turns']}
    uncertain = {'same_turn_attachment_unconfirmed', 'attachment_ack_without_collector'}
    return [row.copy() for row in previous.get('collectors', [])
            if row['outcome'] in uncertain and (row['thread'], row['turn']) in active]


# ------------------------------------------------------------------ rollout fence

CONTROL_ATTEMPTS = 15
# As CANARY_CONTROL_BUSY in daimon_deploy.py: capacity, not a verdict.
CONTROL_BUSY = re.compile(r'Broken pipe|Connection reset|early eof|unexpected ?end of file|UnexpectedEof|control busy',
                          re.IGNORECASE)


def rollout_control(binary, settings, verb, rollout_id, seconds=None, sleep=time.sleep):
    """One operation on the rollout fence, asked again while the socket is busy.

    Every operation names its own fence, so asking twice is the same operation."""
    command = [str(binary), '--control', str(settings), 'rollout', verb, str(rollout_id)]
    if seconds is not None:
        command.append(str(int(seconds)))
    for attempt in range(CONTROL_ATTEMPTS):
        result = subprocess.run(command, capture_output=True, text=True, timeout=8)
        if not result.returncode:
            break
        said = f'{result.stderr.strip()[-200:]} {result.stdout.strip()[-200:]}'.strip()
        if attempt and verb == 'cancel' and 'changed or expired' in said:
            # The attempt whose answer was lost had cancelled it, or it expired.
            return {'rollout': str(rollout_id), 'armed': False}
        if attempt + 1 == CONTROL_ATTEMPTS or not CONTROL_BUSY.search(said):
            raise RuntimeError(f'Gateway rollout {verb} control failed: {said}')
        sleep(1.0)
    reply = json.loads(result.stdout)
    accepted = reply.get('result')
    if reply.get('ok') is not True or not isinstance(accepted, dict) or accepted.get('rollout') != str(rollout_id):
        raise RuntimeError(f'Gateway rollout {verb} receipt did not match the operation')
    return accepted


def silent(binary, settings, seconds=SILENT_SECONDS, ask=8, sleep=time.sleep):
    """True when the serving Gateway answers nothing for that long.

    'Busy' counts as silence here: a Gateway whose places are all taken by requests
    that never end says so to the next ones. Any other reply, an error included,
    comes from a Gateway that works."""
    command = [str(binary), '--control', str(settings), 'rollout', 'status', str(uuid.uuid4())]
    deadline = time.monotonic() + seconds
    while True:
        try:
            result = subprocess.run(command, capture_output=True, text=True, timeout=ask)
            if not result.returncode or not CONTROL_BUSY.search(f'{result.stderr} {result.stdout}'):
                return False
        except subprocess.TimeoutExpired:
            pass
        if time.monotonic() >= deadline:
            return True
        sleep(1.0)


@contextmanager
def no_fence():
    """For a silent Gateway: it admits nothing, and it cannot arm a fence."""
    yield None, lambda: None


@contextmanager
def collector_fence(host, binary, settings, writer_pid, adopted=None):
    """Fence only the current writer; no SQLite transaction crosses a restart.

    With 'adopted' the fence (the deploy's admission pause) belongs to the caller:
    it is checked, never armed or cancelled here."""
    rollout_id = adopted or str(uuid.uuid4())

    def ensure_ready():
        status = rollout_control(binary, settings, 'status', rollout_id)
        if (status.get('armed') is not True or status.get('ready') is not True
                or (status.get('expires_at') or 0) <= time.time() + 10):
            raise RuntimeError('Current Gateway rollout fence is not ready')

    try:
        if adopted:
            status = rollout_control(binary, settings, 'status', rollout_id)
            if status.get('armed') is not True:
                raise RuntimeError('The adopted rollout fence is not armed')
        else:
            status = rollout_control(binary, settings, 'begin', rollout_id)
        deadline = time.monotonic() + 12
        while status.get('armed') is True and status.get('ready') is not True:
            if time.monotonic() >= deadline:
                raise RuntimeError('A portable turn still lacks its resident binding')
            time.sleep(0.2)
            status = rollout_control(binary, settings, 'status', rollout_id)
        ensure_ready()
        yield rollout_id, ensure_ready
    finally:
        if not adopted and pid(host.unit) == writer_pid:
            # Acknowledgment can be lost. Inspect only this operation and
            # cancel it once if the same predecessor still owns the slot.
            status = rollout_control(binary, settings, 'status', rollout_id)
            if status.get('armed') is True:
                rollout_control(binary, settings, 'cancel', rollout_id)


# ------------------------------------------------------------------ roll

def roll(next_binary, next_profile, next_sha, fence=None, recover_resident=None):
    """Use the already active owner socket; restart only the Gateway unit."""
    next_binary, next_profile = Path(next_binary).resolve(), Path(next_profile).resolve()
    host = load_host(next_profile)
    live = pid(host.unit)
    current_binary, current_profile = map(Path, argv(live))
    if prop(host.listener, 'ActiveState') != 'active':
        raise RuntimeError('The owner socket listener is not active')
    if current_binary == next_binary:
        raise RuntimeError('The selected binary is already serving')
    if digest(next_binary) != next_sha:
        raise RuntimeError('The selected binary does not match its SHA-256')
    current_config = tomllib.loads(current_profile.read_text())
    if receiving_roots(current_profile, host.config) != receiving_roots(next_profile, host.config):
        raise RuntimeError('Resident state roots differ between the profiles')
    if current_config['db_path'] != host.config['db_path']:
        raise RuntimeError('The profiles name different journals')
    if any(prop(host.unit, key) for key in ('Job', 'ExecStop', 'ExecStopPost')):
        raise RuntimeError('The Gateway unit has a pending job or stop hooks')
    for binary, settings in ((current_binary, current_profile), (next_binary, next_profile)):
        subprocess.run([str(binary), '--preflight', str(settings)], check=True, timeout=18)
    # A deploy armed its fence before this, so its Gateway answered. A rollback
    # has none, and may be here because the serving Gateway hangs.
    hung = fence is None and silent(current_binary, current_profile)
    fenced = no_fence() if hung else collector_fence(host, current_binary, current_profile, live, fence)
    with fenced as (rollout_id, ensure_ready):
        return roll_preflighted(host, (live, current_binary, current_profile), (next_binary, next_profile, next_sha),
                                rollout_id, ensure_ready, recover_resident, hung)


def roll_preflighted(host, previous, selected, rollout_id, ensure_ready, recover_resident, hung=False):
    live, current_binary, current_profile = previous
    next_binary, next_profile, next_sha = selected
    before = host.selector.read_bytes()
    if selected_exec(before) != (current_binary, current_profile):
        raise RuntimeError('The selector drop-in does not name the serving binary and profile')
    successor = selection(next_binary, next_profile)
    protected = protected_pids(host)
    activity_pid = protected.get(host.activity_unit) if host.activity_unit else None
    activity_before = activity_health(host, activity_pid, time.time() - 45) if activity_pid else None
    owner_inode = owned_listener(host)
    projection = host.socket.with_name(host.socket.name + '.projection')
    projection_inode = projection.stat().st_ino if projection.exists() else None
    active = resident_rows(host)
    previous_adoptions = verify_resident_adoptions(host, active, set())
    previously_adopted = {local for local, evidence in previous_adoptions.items()
                          if evidence.get('collector') == 'adopted'}
    required_adoptions = set(previously_adopted)
    if recover_resident is not None:
        if recover_resident not in active:
            raise RuntimeError('Requested resident recovery is no longer a live attempt')
        required_adoptions.add(recover_resident)
    gateway_cgroup = cgroup_of(live)
    workers = {}
    for local, (_, native, attempt, _, _) in active.items():
        if not (native and attempt):
            raise RuntimeError(f'Portable turn {local} has no retained resident binding')
        worker = broker_pid(attempt)
        worker_cgroup = cgroup_of(worker)
        if worker_cgroup == gateway_cgroup:
            raise RuntimeError(f'Portable turn {local} shares the Gateway cgroup')
        workers[local] = (worker, worker_cgroup)
    db_read = db_state(host)
    initial_native = observe(host.config['codex']['binary'], db_read['owned'])
    retained = {'schema': 'daimon-deploy.rolling-selection/v1', 'phase': 'prepared', 'sha256': next_sha,
                'previous_sha256': digest(current_binary), 'binary': str(next_binary), 'profile': str(next_profile),
                'native_before': initial_native, 'native_at_stop': initial_native,
                'stopped_max_id': db_read['max_turn_id'],
                'collectors': carry_unconfirmed_collectors(current_binary, live, initial_native),
                'resident_before': active, 'resident_adoption_before': previous_adoptions,
                'portable_fence': rollout_id, 'predecessor_silent': hung, 'protected_pids': protected, 'activity_before': activity_before,
                'independent_resident_pids': {local: worker[0] for local, worker in workers.items()},
                'worker_process_before': {local: worker_process_identity(*worker) for local, worker in workers.items()}}
    outcome = next_binary.parent / 'rolling-selection-receipt.json'
    if outcome.exists():
        raise RuntimeError(f'{outcome} already exists; move it aside first')

    def save(phase):
        retained['phase'] = phase
        write_json(outcome, retained)

    def verify(binary, settings, required, restarted_at, recovery=None):
        actual = verify_selected(host, binary, settings)
        if actual == live or owned_listener(host) != owner_inode:
            raise RuntimeError('The successor did not take over the held owner socket')
        if protected_pids(host) != protected:
            raise RuntimeError('A protected service changed during the roll')
        if projection_inode is not None and projection.stat().st_ino != projection_inode:
            raise RuntimeError('The owner projection socket changed')
        after = resident_rows(host, active)
        if set(after) != set(active):
            raise RuntimeError('Resident turns changed during the roll')
        successor_cgroup = cgroup_of(actual)
        retained['worker_process_after'] = {}
        for local, old in active.items():
            new = after[local]
            if new[:3] != old[:3] or new[3] < old[3]:
                raise RuntimeError(f'Resident turn {local} binding changed')
            if new[-1] == 'running':
                worker = broker_pid(new[2])
                scope = cgroup_of(worker)
                if (worker, scope) != workers[local] or scope == successor_cgroup:
                    raise RuntimeError(f'Resident worker of turn {local} changed')
                retained['worker_process_after'][local] = worker_process_identity(worker, scope)
        retained['resident_after'] = after
        retained['resident_adoption_after'] = verify_resident_adoptions(host, active, required, recovery)
        retained['codex_continuity_confirmed_at_roll'] = reconcile_native(
            host, binary, settings, retained, outcome, retained['stopped_max_id'])
        if activity_pid:
            retained['activity_after'] = activity_health(host, activity_pid, restarted_at)
        retained['protected_pids_after'] = protected_pids(host)
        if retained['protected_pids_after'] != protected:
            raise RuntimeError('A protected service changed during the roll')
        return actual

    save('prepared')
    replace(host.selector, before, successor)
    try:
        service('daemon-reload')
        if pid(host.unit) != live or prop(host.listener, 'ActiveState') != 'active':
            raise RuntimeError('The Gateway changed before the restart')
        ensure_ready()
        retained['predecessor_killed'] = restart(host.unit, live if hung else None)
        restarted_at = time.time()
        retained['restart_observed_at'] = restarted_at
        retained['pid'] = verify(next_binary, next_profile, required_adoptions, restarted_at, recover_resident)
        save('serving')
        return retained
    except BaseException as error:
        retained['error'] = f'{type(error).__name__}: {error}'[:500]
        save('selection-unverified')
        replace(host.selector, successor, before)
        service('daemon-reload')
        candidate = pid(host.unit)
        if candidate == live:
            retained['predecessor_pid'] = live
            save('predecessor-retained')
        else:
            service('reset-failed', host.unit)
            # The candidate failed: users wait for what served before it.
            retained['candidate_killed'] = restart(host.unit, candidate)
            restarted_at = time.time()
            retained['restart_observed_at'] = restarted_at
            retained['rollback_pid'] = verify(current_binary, current_profile, previously_adopted, restarted_at)
            save('compatible-rollback-observed')
        raise


def settle(binary, profile, sha):
    """The drop-in names BINARY, which is what runs, or nothing runs and it is started. There is no predecessor to keep or to go back to."""
    binary, profile = Path(binary).resolve(), Path(profile).resolve()
    if digest(binary) != sha:
        raise RuntimeError('The selected binary does not match its SHA-256')
    host = load_host(profile)
    runs = pid(host.unit)
    if runs and tuple(Path(a).resolve() for a in argv(runs)[:2]) != (binary, profile):
        raise RuntimeError('Another binary serves')
    if not runs:
        subprocess.run([str(binary), '--preflight', str(profile)], check=True, timeout=18)
    # The very words of what runs: roll compares them.
    words = tuple(map(Path, argv(runs)[:2])) if runs else (binary, profile)
    host.selector.parent.mkdir(parents=True, exist_ok=True)
    replace(host.selector, host.selector.read_bytes() if host.selector.exists() else None, selection(*words))
    service('daemon-reload')
    if runs:
        return
    if prop(host.listener, 'ActiveState') != 'active':
        service('start', host.listener)
    service('reset-failed', host.unit)
    restart(host.unit)
    verify_selected(host, binary, profile)


def resident_readiness():
    """Count live cut candidates without printing conversation or custody data."""
    host = load_host()
    live = pid(host.unit)
    gateway_scope = cgroup_of(live)
    ready = {name: 0 for name in PORTABLE_HARNESSES}
    unclear = {name: 0 for name in PORTABLE_HARNESSES}
    for harness, thread, attempt, cursor, _ in resident_rows(host).values():
        if harness not in ready:
            continue
        if thread and attempt and isinstance(cursor, int):
            try:
                worker = broker_pid(attempt)
                if worker > 0:
                    scope = cgroup_of(worker)
                    if scope != gateway_scope and worker_process_identity(worker, scope) is not None:
                        ready[harness] += 1
                        continue
            except (FileNotFoundError, ProcessLookupError):
                pass  # A worker may finish during this read-only sample.
        unclear[harness] += 1
    ready['codex'] = len(observe(host.config['codex']['binary'], db_state(host)['owned'])['turns'])
    if pid(host.unit) != live:
        raise RuntimeError('Gateway changed during the readiness sample')
    return {'continuity_candidates': ready, 'unconfirmed_portable_workers': unclear,
            'missing_harnesses': sorted(name for name, count in ready.items() if count == 0)}


USAGE = ('Use --roll BINARY PROFILE SHA256 [--fence UUID] [--recover-resident LOCAL_TURN], '
         '--settle BINARY PROFILE SHA256 or --resident-readiness')


def parse(args):
    if args == ['--resident-readiness']:
        return {'action': 'readiness'}
    if len(args) == 4 and args[0] == '--settle':
        return {'action': 'settle', 'binary': args[1], 'profile': args[2], 'sha': args[3]}
    if len(args) < 4 or args[0] != '--roll':
        raise SystemExit(USAGE)
    parsed = {'action': 'roll', 'binary': args[1], 'profile': args[2], 'sha': args[3],
              'fence': None, 'recover': None}
    rest = args[4:]
    while rest:
        if len(rest) < 2:
            raise SystemExit(USAGE)
        flag, value, rest = rest[0], rest[1], rest[2:]
        if flag == '--fence':
            parsed['fence'] = str(uuid.UUID(value))
        elif flag == '--recover-resident' and value.isdecimal():
            parsed['recover'] = int(value)
        else:
            raise SystemExit(USAGE)
    return parsed


def main(args):
    os.umask(0o077)
    parsed = parse(args)
    if parsed['action'] == 'readiness':
        print(json.dumps(resident_readiness(), ensure_ascii=False))
        return 0
    try:
        if parsed['action'] == 'settle':
            settle(parsed['binary'], parsed['profile'], parsed['sha'])
        else:
            roll(parsed['binary'], parsed['profile'], parsed['sha'], parsed['fence'], parsed['recover'])
    except Exception as error:  # noqa: BLE001  the receipt holds the details
        print(f'selection failed: {type(error).__name__}: {error}', file=sys.stderr)
        return EXIT_SELECTION_FAILED
    print(json.dumps({'serving': parsed['binary']}))
    return 0


if __name__ == '__main__':
    raise SystemExit(main(sys.argv[1:]))
