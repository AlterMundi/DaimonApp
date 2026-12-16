#!/usr/bin/env python3
"""Process leases: an owner, a purpose and an expiry for every long-running
process (core rewrite #1635, failure class F17, journey J17).

  process_lease.py start --owner conversation:ID|service:UNIT --purpose TEXT
                         --expires 8h [--owner-pid PID] [--cwd DIR]
                         [--env NAME]... -- COMMAND [ARG]...
  process_lease.py list
  process_lease.py renew LEASE --expires 8h [--owner-pid PID]
  process_lease.py stop LEASE
  process_lease.py reap [--grace 10m] [--dry-run]

A lease is one transient systemd user service, <namespace>-<random id>.service,
plus one small JSON record. The unit has its own cgroup, so restarting the
service that asked for the work does not end it, and ending it touches nothing
else. Its environment carries the lease too, so a lost record is rebuilt.
The namespace (DAIMON_LEASE_NAMESPACE, default daimon-lease) names both the
units and the record directory under $XDG_STATE_HOME. docs/process-leases.md.
"""
import argparse
import contextlib
import datetime as dt
import fcntl
import json
import os
import re
import secrets
import shutil
import subprocess
import sys
import time
from pathlib import Path
from urllib.parse import quote, unquote

MAX_LEASE = 7 * 86400
GRACE = '10m'
STOP_SECONDS = 10  # SIGTERM to SIGKILL, for the unit's own cgroup
LOCK_SECONDS = 60
OWNER = re.compile(r'(conversation|service):[A-Za-z0-9_.@:/+-]{1,200}')
ENDED = ('inactive', 'failed')


class LeaseError(Exception):
    """A refusal or a failure the caller can act on."""


def seconds(text):
    m = re.fullmatch(r'(\d{1,9})([smhd])', text)
    if not m:
        raise argparse.ArgumentTypeError('expected a duration such as 45m, 8h or 2d')
    return int(m[1]) * {'s': 1, 'm': 60, 'h': 3600, 'd': 86400}[m[2]]


def lease_seconds(text):
    value = seconds(text)
    if not 0 < value <= MAX_LEASE:
        raise argparse.ArgumentTypeError(f'a lease lasts at most {MAX_LEASE // 86400} days; renew it to keep it longer')
    return value


def iso(t):
    return dt.datetime.fromtimestamp(int(t), dt.timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ')


def epoch(text):
    return dt.datetime.strptime(text, '%Y-%m-%dT%H:%M:%SZ').replace(tzinfo=dt.timezone.utc).timestamp()


class Host:
    """The thin seam to systemd, /proc and the clock; unit tests replace it."""

    def __init__(self, proc='/proc'):
        self.proc = Path(proc)
        runtime = os.environ.get('XDG_RUNTIME_DIR') or f'/run/user/{os.getuid()}'
        self.env = {**os.environ, 'XDG_RUNTIME_DIR': runtime}
        self.env.setdefault('DBUS_SESSION_BUS_ADDRESS', f'unix:path={runtime}/bus')

    def now(self):
        return time.time()

    def run(self, *cmd):
        try:
            done = subprocess.run(cmd, env=self.env, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=45)
        except (OSError, subprocess.TimeoutExpired) as e:
            raise LeaseError(f'{cmd[0]}: {e.__class__.__name__}') from e
        if done.returncode:
            raise LeaseError(f'{cmd[0]}: {(done.stderr or done.stdout).strip()[:300]}')
        return done.stdout

    def show(self, props, *units):
        out = self.run('systemctl', '--user', 'show', '--property=' + ','.join(props), '--', *units)
        return [dict(line.split('=', 1) for line in block.splitlines() if '=' in line)
                for block in out.split('\n\n') if block.strip()]

    def units(self):
        """Every running user service and scope."""
        return [u for u in self.show(('Id', 'Transient', 'ActiveState', 'MainPID'), '*.service', '*.scope')
                if u.get('ActiveState') not in ENDED]

    def environment(self, unit):
        """The DAIMON_LEASE_* values of a running transient unit, else None."""
        for u in self.show(('ActiveState', 'Transient', 'Environment'), unit):
            if u.get('Transient') == 'yes' and u.get('ActiveState') not in ENDED:
                pairs = (token.split('=', 1) for token in u.get('Environment', '').split(' ') if '=' in token)
                return {k: unquote(v) for k, v in pairs if k.startswith('DAIMON_LEASE_')}
        return None

    def unit_running(self, unit):
        return any(u.get('ActiveState') not in ENDED for u in self.show(('ActiveState',), unit))

    def start(self, unit, description, lease_env, names, cwd, argv):
        self.run('systemd-run', '--user', '--quiet', '--collect', '--service-type=exec', '--expand-environment=no',
                 f'--unit={unit}', f'--description={description}', f'--working-directory={cwd}',
                 '--property=KillMode=control-group', f'--property=TimeoutStopSec={STOP_SECONDS}',
                 *(f'--setenv={k}={quote(v, safe="/:@+")}' for k, v in lease_env.items()),
                 *(f'--setenv={name}' for name in names), '--', *argv)

    def stop(self, unit):
        self.run('systemctl', '--user', 'stop', '--', unit)

    def process(self, pid):
        """A process's identity: boot and start time, so a reused pid differs.
        None when it is gone (or a zombie)."""
        try:
            stat = (self.proc / str(pid) / 'stat').read_text(errors='replace').rpartition(')')[2].split()
            if stat[0] in 'ZX':
                return None
            return (self.proc / 'sys/kernel/random/boot_id').read_text().strip() + ':' + stat[19]
        except (FileNotFoundError, ProcessLookupError):
            return None
        except (OSError, IndexError) as e:
            raise LeaseError(f'cannot read process {pid}') from e

    def strays(self, units):
        """This user's processes that lost their parent inside one of units
        and are not its main process: daemons left behind by a session."""
        main = {u['Id']: u.get('MainPID') for u in units}
        found = []
        for d in self.proc.iterdir():
            if not d.name.isdigit():
                continue
            with contextlib.suppress(OSError, IndexError):  # it ended meanwhile
                if d.stat().st_uid != os.getuid():
                    continue
                cgroup = (d / 'cgroup').read_text().strip()
                unit = next((p for p in reversed(cgroup.split('/')) if p.endswith(('.service', '.scope'))), None)
                if unit not in main or '/user@' not in cgroup or main[unit] == d.name:
                    continue
                parent = (d / 'stat').read_text(errors='replace').rpartition(')')[2].split()[1]
                if parent == '1' or (self.proc / parent / 'cgroup').read_text().strip().endswith('/init.scope'):
                    found.append({'pid': int(d.name), 'unit': unit, 'command': (d / 'comm').read_text().strip()})
        return sorted(found, key=lambda p: p['pid'])


class Leases:
    """The records, the units they name and the rules between them. Every
    change happens under one lock, so a start, a renewal, a stop and the
    reaper's decision on a lease never interleave."""

    def __init__(self, host, root, namespace):
        if not re.fullmatch(r'[a-z0-9][a-z0-9-]{0,60}', namespace):
            raise LeaseError('invalid DAIMON_LEASE_NAMESPACE')
        self.host, self.namespace = host, namespace
        self.dir = Path(root) / namespace
        self.dir.mkdir(parents=True, exist_ok=True, mode=0o700)

    @contextlib.contextmanager
    def lock(self):
        with open(os.open(self.dir / 'lock', os.O_RDWR | os.O_CREAT, 0o600), 'w') as f:
            deadline = time.monotonic() + LOCK_SECONDS
            while True:
                try:
                    fcntl.flock(f, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    break
                except BlockingIOError:
                    if time.monotonic() > deadline:
                        raise LeaseError('the lease store is busy') from None
                    time.sleep(.05)
            yield

    # Names and records.

    def unit(self, lid):
        return f'{self.namespace}-{lid}.service'

    def lid(self, name):
        """The lease id in an id or a unit name of this namespace, or None."""
        m = re.fullmatch(rf'(?:{re.escape(self.namespace)}-)?([0-9a-f]{{16}})(?:\.service)?', name)
        return m and m[1]

    def load(self, lid):
        """The record, or None when it is missing or unreadable."""
        try:
            lease = json.loads((self.dir / f'{lid}.json').read_text())
            epoch(lease['expires_at'])
            if lease['owner_gone_since'] is not None:
                epoch(lease['owner_gone_since'])
            process = lease['owner_process']
            if process is not None and not (isinstance(process['pid'], int) and isinstance(process['identity'], str)):
                return None
            valid = lease['id'] == lid and OWNER.fullmatch(lease['owner']) and isinstance(lease['purpose'], str)
            return lease if valid else None
        except (FileNotFoundError, ValueError, KeyError, TypeError):
            return None

    def save(self, lease):
        tmp = self.dir / f'{lease["id"]}.tmp'
        with open(os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600), 'w') as f:
            json.dump(lease, f)
            f.flush()
            os.fsync(f.fileno())
        os.replace(tmp, self.dir / f'{lease["id"]}.json')

    def drop(self, lid):
        (self.dir / f'{lid}.json').unlink(missing_ok=True)

    def running(self, lid):
        """The lease values in the unit's environment when the unit runs and
        is the one this lease started, else None."""
        env = self.host.environment(self.unit(lid))
        return env if env and env.get('DAIMON_LEASE_ID') == lid else None

    def ids(self, units=()):
        return sorted({p.stem for p in self.dir.glob('*.json') if self.lid(p.stem)}
                      | {self.lid(u['Id']) for u in units if u['Id'].startswith(self.namespace) and self.lid(u['Id'])})

    # Owners.

    def bind(self, pid):
        if pid is None:
            return None
        identity = self.host.process(pid)
        if identity is None:
            raise LeaseError(f'owner process {pid} is not running')
        return {'pid': pid, 'identity': identity}

    def owner_gone(self, lease):
        """True only when it is verified: the bound process ended, or the
        owning service is not running. A conversation without a bound process
        cannot be verified, so only its expiry ends the lease."""
        process = lease['owner_process']
        if process and self.host.process(process['pid']) != process['identity']:
            return True
        kind, name = lease['owner'].split(':', 1)
        return kind == 'service' and not self.host.unit_running(name)

    # Commands.

    def start(self, owner, purpose, ttl, argv, cwd, owner_pid=None, names=()):
        if not OWNER.fullmatch(owner):
            raise LeaseError('the owner is conversation:ID or service:UNIT')
        if owner.startswith('service:') and not owner.endswith('.service'):
            raise LeaseError('a service owner is a systemd user unit name ending in .service')
        if not purpose.strip() or len(purpose) > 200 or not purpose.isprintable():
            raise LeaseError('the purpose is one printable line of at most 200 characters')
        if not argv:
            raise LeaseError('a command is required after --')
        program = shutil.which(argv[0])
        if program is None:
            raise LeaseError('the command was not found or is not executable')
        for name in names:
            if not re.fullmatch(r'[A-Za-z_][A-Za-z0-9_]*', name) or name not in os.environ or name.startswith('DAIMON_LEASE_'):
                raise LeaseError(f'--env {name[:60]}: not a variable set here')
        lid = secrets.token_hex(8)
        with self.lock():
            now = self.host.now()
            lease = {'id': lid, 'unit': self.unit(lid), 'owner': owner, 'owner_process': self.bind(owner_pid),
                     'purpose': purpose, 'created_at': iso(now), 'expires_at': iso(now + ttl), 'owner_gone_since': None}
            if self.owner_gone(lease):
                raise LeaseError('the owner service is not running')
            self.save(lease)  # first: a crash leaves a record the reaper clears, never an unrecorded unit
            env = {'DAIMON_LEASE_ID': lid, 'DAIMON_LEASE_OWNER': owner, 'DAIMON_LEASE_PURPOSE': purpose,
                   'DAIMON_LEASE_EXPIRES': lease['expires_at']}
            try:
                self.host.start(lease['unit'], f'{purpose} [{owner}]', env, names, os.path.abspath(cwd),
                                [os.path.abspath(program), *argv[1:]])
            except LeaseError:
                if self.running(lid) is None:
                    self.drop(lid)
                raise
            return lease

    def known(self, name):
        lid = self.lid(name)
        if lid is None:
            raise LeaseError('not a lease of this namespace')
        return lid

    def renew(self, name, ttl, owner_pid=None):
        lid = self.known(name)
        with self.lock():
            env = self.running(lid)
            if env is None:
                raise LeaseError('the leased process is not running')
            lease = self.load(lid) or self.rebuild(lid, env)
            if owner_pid is not None:
                lease['owner_process'] = self.bind(owner_pid)
            if self.owner_gone(lease):
                raise LeaseError('the owner is gone; name the new owner process with --owner-pid or let the lease end')
            lease.update(expires_at=iso(self.host.now() + ttl), owner_gone_since=None)
            self.save(lease)
            return lease

    def end(self, lid):
        """Stops the lease's unit, and drops the record once it is down."""
        try:
            self.host.stop(self.unit(lid))
        except LeaseError:
            if self.running(lid) is not None:  # it may have ended by itself
                raise
        if self.running(lid) is not None:
            raise LeaseError('the unit is still running after stop')
        self.drop(lid)

    def stop(self, name):
        lid = self.known(name)
        with self.lock():
            if self.running(lid) is None:
                if self.load(lid) is None:
                    raise LeaseError('no such lease')
                self.drop(lid)
                return {'id': lid, 'unit': self.unit(lid), 'result': 'already ended'}
            self.end(lid)
            return {'id': lid, 'unit': self.unit(lid), 'result': 'stopped'}

    def list(self):
        with self.lock():
            rows = []
            for lid in self.ids(self.host.units()):
                env, lease = self.running(lid), self.load(lid)
                if lease is None:
                    if env is None:
                        continue
                    lease = self.rebuild(lid, env)
                expired = epoch(lease['expires_at']) <= self.host.now()
                rows.append({**lease, 'state': 'ended' if env is None else 'expired' if expired else 'running'})
            return rows

    # The reaper.

    def rebuild(self, lid, env):
        """The lease of a running unit whose record was lost. It may have been
        renewed, so it ends no earlier than now: the grace period applies."""
        now = self.host.now()
        try:
            expires = max(now, epoch(env['DAIMON_LEASE_EXPIRES']))
        except (KeyError, ValueError):
            expires = now
        owner = env.get('DAIMON_LEASE_OWNER', '')
        return {'id': lid, 'unit': self.unit(lid), 'owner': owner if OWNER.fullmatch(owner) else 'conversation:unknown',
                'owner_process': None, 'purpose': env.get('DAIMON_LEASE_PURPOSE', 'unknown'), 'created_at': None,
                'expires_at': iso(expires), 'owner_gone_since': None}

    def settle(self, lid, now, grace, dry):
        """Decides one lease under the lock, from what is true at that moment."""
        env, lease = self.running(lid), self.load(lid)
        row = {'id': lid, 'unit': self.unit(lid)}
        if env is None:
            if not dry:
                self.drop(lid)
            return 'ended', row
        if lease is None:
            lease = self.rebuild(lid, env)
            row['record_rebuilt'] = True
            if not dry:
                self.save(lease)
        row.update({k: lease[k] for k in ('owner', 'purpose', 'expires_at')})
        gone = self.owner_gone(lease)
        if gone != (lease['owner_gone_since'] is not None):
            lease['owner_gone_since'] = iso(now) if gone else None
            if not dry:
                self.save(lease)
        ends = [(epoch(lease['owner_gone_since']), 'owner gone')] if gone else []
        if epoch(lease['expires_at']) <= now:
            ends.append((epoch(lease['expires_at']), 'expired'))
        if not ends:
            return 'kept', row
        since, row['reason'] = min(ends)
        row['reap_after'] = iso(since + grace)
        if now < since + grace:
            return 'in_grace', row
        if dry:
            return 'would_stop', row
        self.end(lid)
        return 'stopped', row

    def reap(self, grace, dry=False):
        now = int(self.host.now())
        units = self.host.units()
        report = {'at': iso(now), 'dry_run': dry, 'stopped': [], 'would_stop': [], 'in_grace': [], 'kept': [],
                  'ended': [], 'failed': []}
        ours = set()
        for lid in self.ids(units):
            try:
                with self.lock():
                    outcome, row = self.settle(lid, now, grace, dry)
                if outcome != 'ended':
                    ours.add(self.unit(lid))
            except (LeaseError, OSError) as e:
                outcome, row = 'failed', {'id': lid, 'unit': self.unit(lid), 'error': str(e)}
                ours.add(self.unit(lid))
            report[outcome].append(row)
        others = [u for u in units if u['Id'] not in ours and u['Id'] != 'init.scope']
        # Listed for a person to look at. Nothing here is ever signalled.
        report['unleased'] = {'units': sorted(u['Id'] for u in others if u.get('Transient') == 'yes'),
                              'processes': self.host.strays(others)}
        return report


def parser():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest='command', required=True)
    s = sub.add_parser('start', help='start a command under a lease (the command follows --)')
    s.add_argument('--owner', required=True)
    s.add_argument('--purpose', required=True)
    s.add_argument('--expires', required=True, type=lease_seconds)
    s.add_argument('--owner-pid', type=int)
    s.add_argument('--cwd', default='.')
    s.add_argument('--env', action='append', default=[], metavar='NAME', help='pass this variable on (nothing else is passed)')
    sub.add_parser('list', help='list the leases')
    s = sub.add_parser('renew', help='give a running lease a new expiry, counted from now')
    s.add_argument('lease')
    s.add_argument('--expires', required=True, type=lease_seconds)
    s.add_argument('--owner-pid', type=int)
    s = sub.add_parser('stop', help="stop one lease's unit")
    s.add_argument('lease')
    s = sub.add_parser('reap', help='end expired and ownerless leases once and report')
    s.add_argument('--grace', type=seconds, default=GRACE)
    s.add_argument('--dry-run', action='store_true')
    return p


def main(args):
    cut = args.index('--') if '--' in args else len(args)
    a = parser().parse_args(args[:cut])
    argv = args[cut + 1:]
    state = os.environ.get('XDG_STATE_HOME') or Path.home() / '.local/state'
    try:
        leases = Leases(Host(), state, os.environ.get('DAIMON_LEASE_NAMESPACE') or 'daimon-lease')
        if a.command == 'start':
            out = leases.start(a.owner, a.purpose, a.expires, argv, a.cwd, a.owner_pid, a.env)
        elif a.command == 'list':
            out = leases.list()
        elif a.command == 'renew':
            out = leases.renew(a.lease, a.expires, a.owner_pid)
        elif a.command == 'stop':
            out = leases.stop(a.lease)
        else:
            out = leases.reap(a.grace, a.dry_run)
    except (LeaseError, OSError) as e:
        print(f'process_lease: {e}', file=sys.stderr)
        return 1
    print(json.dumps(out))
    return 1 if a.command == 'reap' and out['failed'] else 0


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
