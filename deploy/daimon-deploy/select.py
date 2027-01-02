#!/usr/bin/env python3
"""Rolling selector for the Gateway, shipped with each release.

daimon-deploy calls it to replace the serving Gateway with a release binary and
profile without restarting anything else:

  select.py --roll BINARY PROFILE SHA256

A roll CAS-replaces the one selector drop-in, restarts only the Gateway unit (the owner socket stays
held by systemd) and verifies the successor: the exact binary and profile, the
owner socket, the TeleDaimon adapter identity, the coordination graph, Alerts,
unchanged protected PIDs and a fresh Activity readback. If verification fails it restores the predecessor's
selection and restarts onto it.

Host specifics come from the [gateway] table of the daimon-deploy host
configuration (see docs/daimon-deploy.md); nothing host-specific lives here.
Standard library plus this release's own dashboard/ and scripts/ packages.
"""
import hashlib
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import tempfile
import time
import tomllib
import urllib.request

HERE = Path(__file__).resolve().parent
RELEASE_ROOT = HERE.parents[1]
for _path in (str(HERE), str(RELEASE_ROOT)):
    if _path not in sys.path:
        sys.path.insert(0, _path)

import daimon_deploy  # noqa: E402  (same directory)

EXIT_SELECTION_FAILED = 70
# A Gateway that failed its check, or that answers nothing, gets this long to end by itself.
FAILED_STOP_SECONDS = 15
# The serving Gateway answers nothing when every ask of this long ends in silence or 'busy'.
SILENT_SECONDS = 30
DEFAULT_DROPIN = 'zzzzzzzzzzzzz-daimon-deploy-gateway.conf'
UNITS = Path.home() / '.config/systemd/user'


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


# ------------------------------------------------------------------ one that hangs

# As CANARY_CONTROL_BUSY in daimon_deploy.py: capacity, not a verdict.
CONTROL_BUSY = re.compile(r'Broken pipe|Connection reset|early eof|unexpected ?end of file|UnexpectedEof|control busy',
                          re.IGNORECASE)


def silent(binary, settings, seconds=SILENT_SECONDS, ask=8, sleep=time.sleep):
    """True when the serving Gateway answers nothing for that long.

    'Busy' counts as silence here: a Gateway whose places are all taken by requests
    that never end says so to the next ones. Any other reply, an error included,
    comes from a Gateway that works."""
    command = [str(binary), '--control', str(settings), 'coordination', 'graph', '{"limit":1}']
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


# ------------------------------------------------------------------ roll

def roll(next_binary, next_profile, next_sha):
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
    if any(current_config[key] != host.config[key] for key in ('db_path', 'session_control')):
        raise RuntimeError('The profiles differ in journal or owner control')
    if any(prop(host.unit, key) for key in ('Job', 'ExecStop', 'ExecStopPost')):
        raise RuntimeError('The Gateway unit has a pending job or stop hooks')
    for binary, settings in ((current_binary, current_profile), (next_binary, next_profile)):
        subprocess.run([str(binary), '--preflight', str(settings)], check=True, timeout=18)
    # It may be here because the serving Gateway hangs.
    return roll_preflighted(host, (live, current_binary, current_profile), (next_binary, next_profile, next_sha),
                            silent(current_binary, current_profile))


def roll_preflighted(host, previous, selected, hung=False):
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
    retained = {'schema': 'daimon-deploy.rolling-selection/v1', 'phase': 'prepared', 'sha256': next_sha,
                'previous_sha256': digest(current_binary), 'binary': str(next_binary), 'profile': str(next_profile),
                'predecessor_silent': hung, 'protected_pids': protected, 'activity_before': activity_before}
    outcome = next_binary.parent / 'rolling-selection-receipt.json'
    if outcome.exists():
        raise RuntimeError(f'{outcome} already exists; move it aside first')

    def save(phase):
        retained['phase'] = phase
        write_json(outcome, retained)

    def verify(binary, settings, restarted_at):
        actual = verify_selected(host, binary, settings)
        if actual == live or owned_listener(host) != owner_inode:
            raise RuntimeError('The successor did not take over the held owner socket')
        if protected_pids(host) != protected:
            raise RuntimeError('A protected service changed during the roll')
        if projection_inode is not None and projection.stat().st_ino != projection_inode:
            raise RuntimeError('The owner projection socket changed')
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
        retained['predecessor_killed'] = restart(host.unit, live if hung else None)
        restarted_at = time.time()
        retained['restart_observed_at'] = restarted_at
        retained['pid'] = verify(next_binary, next_profile, restarted_at)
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
            retained['rollback_pid'] = verify(current_binary, current_profile, restarted_at)
            save('compatible-rollback-observed')
        raise


USAGE = 'Use --roll BINARY PROFILE SHA256'


def main(args):
    os.umask(0o077)
    if len(args) != 4 or args[0] != '--roll':
        raise SystemExit(USAGE)
    try:
        roll(*args[1:])
    except Exception as error:  # noqa: BLE001  the receipt holds the details
        print(f'selection failed: {type(error).__name__}: {error}', file=sys.stderr)
        return EXIT_SELECTION_FAILED
    print(json.dumps({'serving': args[1]}))
    return 0


if __name__ == '__main__':
    raise SystemExit(main(sys.argv[1:]))
