#!/usr/bin/env python3
"""Tests for scripts/process_lease.py. The rules run against a fake host (no
systemd); one integration test uses real transient user units under a
namespace of its own and is skipped when there is no user systemd."""
import json
import os
import secrets
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import process_lease as pl  # noqa: E402

SCRIPT = Path(pl.__file__).resolve()
GRACE = 600
BOOT = '01234567-89ab-cdef-0123-456789abcdef'


def process(start, boot=BOOT, namespace='pid:[1]'):
    return {'boot': boot, 'namespace': namespace, 'start': start}


class FakeHost:
    """Units, processes and a clock in memory."""

    def __init__(self):
        self.clock = 1_800_000_000
        self.running = {}   # unit -> Host.lease
        self.processes = {}  # pid -> start time
        self.stopped = []
        self.fail_start = self.fail_stop = False
        self.on_units = self.on_stop = lambda: None

    def now(self):
        return self.clock

    def units(self):
        snapshot = [{'Id': u, 'Transient': 'yes', 'ActiveState': 'active', 'MainPID': '1'} for u in self.running]
        self.on_units()
        return snapshot

    def run_unit(self, unit, **env):
        self.running[unit] = {'invocation': secrets.token_hex(16), **env}

    def lease(self, unit):
        return self.running.get(unit)

    def unit_running(self, unit):
        return unit in self.running

    def start(self, unit, description, lease_env, names, cwd, argv):
        if self.fail_start:
            raise pl.LeaseError('exec failed')
        self.run_unit(unit, **lease_env)

    def stop(self, invocation):
        self.on_stop()
        if self.fail_stop:
            raise pl.LeaseError('stop timed out')
        unit = next((u for u, v in self.running.items() if v['invocation'] == invocation), None)
        if unit is None:
            raise pl.LeaseError('no such invocation')
        self.stopped.append(unit)
        del self.running[unit]

    def process(self, pid):
        return process(self.processes.get(pid))

    def strays(self, units):
        return []


class Rules(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.tmp = Path(tmp.name)
        self.host = FakeHost()
        self.leases = pl.Leases(self.host, self.tmp, 'daimon-lease')

    def start(self, owner='conversation:-100:7', ttl=3600, **kw):
        return self.leases.start(owner, 'a bench', ttl, ['true'], '.', **kw)

    def reap(self, **kw):
        return self.leases.reap(GRACE, **kw)

    def test_a_lease_needs_an_owner_a_purpose_a_command_and_a_bounded_expiry(self):
        for owner, purpose, argv in (('someone', 'p', ['true']), ('conversation:', 'p', ['true']), ('service:x', 'p', ['true']),
                                     ('conversation:1', ' ', ['true']), ('conversation:1', 'a\nb', ['true']),
                                     ('conversation:1', 'p', []), ('conversation:1', 'p', ['no-such-command-here'])):
            with self.subTest(owner=owner, purpose=purpose, argv=argv), self.assertRaises(pl.LeaseError):
                self.leases.start(owner, purpose, 60, argv, '.')
        for text in ('0s', '8d', '8', '-1h', 'forever'):
            with self.subTest(text=text), self.assertRaises(pl.argparse.ArgumentTypeError):
                pl.lease_seconds(text)
        self.assertEqual(pl.lease_seconds('7d'), pl.MAX_LEASE)
        self.assertEqual(self.host.running, {})
        self.assertEqual(self.leases.ids(), [])

    def test_an_expired_lease_ends_only_after_the_grace_period(self):
        lease, other = self.start(), self.start(ttl=86400)
        self.host.clock += 3599
        self.assertEqual(len(self.reap()['kept']), 2)
        self.host.clock += 1
        self.assertEqual(self.reap()['in_grace'][0]['id'], lease['id'])
        self.assertEqual({r['id']: r['state'] for r in self.leases.list()}, {lease['id']: 'expired', other['id']: 'running'})
        self.host.clock += GRACE
        self.assertEqual(self.reap(dry=True)['would_stop'][0]['reason'], 'expired')
        self.assertEqual(self.host.stopped, [])
        self.assertEqual(self.reap()['stopped'][0]['id'], lease['id'])
        self.assertEqual(self.host.stopped, [lease['unit']])
        self.assertEqual(self.leases.ids(), [other['id']])

    def test_a_renewal_during_the_grace_period_keeps_the_process(self):
        lease = self.start()
        self.host.clock += 3600
        self.assertTrue(self.reap()['in_grace'])
        self.leases.renew(lease['unit'], 3600)
        self.host.clock += GRACE
        self.assertTrue(self.reap()['kept'])

    def test_a_renewal_and_a_start_that_race_with_the_reaper_win(self):
        lease = self.start()
        self.host.clock += 3600 + GRACE
        new = []

        def race():  # after the reaper's snapshot, before its decision
            self.leases.renew(lease['id'], 3600)
            new.append(self.start())
        self.host.on_units = race
        report = self.reap()
        self.assertEqual({r['id'] for r in report['kept']}, {lease['id'], new[0]['id']})
        self.assertEqual((report['stopped'], report['ended'], report['unleased']['units']), ([], [], []))
        self.assertIn(new[0]['unit'], self.host.running)

    def test_the_lock_keeps_a_second_writer_out(self):
        lease = self.start()
        self.addCleanup(setattr, pl, 'LOCK_SECONDS', pl.LOCK_SECONDS)
        pl.LOCK_SECONDS = .1
        with self.leases.lock():
            with self.assertRaisesRegex(pl.LeaseError, 'busy'):
                self.leases.renew(lease['id'], 60)
            self.assertIn('busy', self.reap()['unknown'][0]['error'])

    def test_an_owner_process_that_ended_ends_the_lease_after_the_grace_period(self):
        self.host.processes[42] = '100'
        lease = self.start(owner_pid=42)
        self.assertTrue(self.reap()['kept'])
        self.host.processes[42] = '999'  # the pid was reused
        self.assertEqual(self.reap()['in_grace'][0]['reason'], 'owner gone')
        with self.assertRaisesRegex(pl.LeaseError, 'owner is gone'):
            self.leases.renew(lease['id'], 60)
        self.host.clock += GRACE
        self.assertEqual(self.reap()['stopped'][0]['reason'], 'owner gone')

    def test_a_new_owner_process_takes_the_lease_over(self):
        self.host.processes[42] = '100'
        lease = self.start(owner_pid=42)
        self.host.processes = {43: '200'}
        self.reap()
        self.leases.renew(lease['id'], 3600, owner_pid=43)
        self.host.clock += GRACE
        self.assertTrue(self.reap()['kept'])
        with self.assertRaises(pl.LeaseError):
            self.start(owner_pid=42)

    def test_a_service_that_restarts_within_the_grace_period_keeps_its_work(self):
        self.host.run_unit('gateway.service')
        self.start('service:gateway.service')
        del self.host.running['gateway.service']
        self.assertEqual(self.reap()['in_grace'][0]['reason'], 'owner gone')
        self.host.run_unit('gateway.service')
        self.host.clock += GRACE
        self.assertTrue(self.reap()['kept'])
        del self.host.running['gateway.service']
        self.assertTrue(self.reap()['in_grace'])  # counted again from here
        self.host.clock += GRACE
        self.assertTrue(self.reap()['stopped'])
        with self.assertRaisesRegex(pl.LeaseError, 'not running'):
            self.start('service:gateway.service')

    def test_a_conversation_without_a_process_is_never_called_gone(self):
        self.start()
        self.host.clock += 3599
        self.assertTrue(self.reap()['kept'])

    def test_what_has_no_lease_of_ours_is_only_listed(self):
        foreign = 'daimon-lease-' + '0' * 16 + '.service'  # our name, not our lease
        self.host.run_unit('other.service')
        self.host.run_unit(foreign, DAIMON_LEASE_ID='f' * 16)
        self.host.run_unit('daimon-lease-test-' + '0' * 16 + '.service', DAIMON_LEASE_ID='0' * 16)
        self.host.clock += 10 ** 8
        report = self.reap()
        self.assertEqual(report['unleased']['units'], sorted(self.host.running))
        for name in ('other.service', foreign):
            with self.assertRaises(pl.LeaseError):
                self.leases.stop(name)
        self.assertEqual(self.host.stopped, [])

    def test_a_lost_or_damaged_record_is_unknown_and_ends_nothing(self):
        for damage in (Path.unlink, lambda p: p.write_text('{'), lambda p: p.write_text('[]'),
                       lambda p: p.write_text(p.read_text().replace('purpose', 'x'))):
            lease = self.start(ttl=60)
            self.leases.renew(lease['id'], 86400)
            damage(self.leases.dir / f'{lease["id"]}.json')
            for _ in range(3):
                self.host.clock += 60 + GRACE
                row = self.reap()['unknown'][0]
                self.assertEqual((row['owner'], row['purpose']), (lease['owner'], lease['purpose']))
            self.assertEqual(self.leases.list()[0]['state'], 'unknown')
            self.assertEqual(self.host.stopped, [])
            self.leases.renew(lease['id'], 60)  # a new record
            self.assertTrue(self.reap()['kept'])
            self.leases.stop(lease['id'])
            self.host.stopped.clear()

    def test_another_record_directory_cannot_end_a_renewed_lease(self):
        other = pl.Leases(self.host, self.tmp / 'other', 'daimon-lease')
        lease = self.start(ttl=60)
        self.leases.renew(lease['id'], 7200)
        for _ in range(3):
            self.host.clock += 60 + GRACE
            report = other.reap(GRACE)
            self.assertEqual(report['unleased']['units'], [lease['unit']])
            self.assertEqual([k for k in report if isinstance(report[k], list) and report[k]], [])
        for change in (lambda: other.stop(lease['id']), lambda: other.renew(lease['id'], 60)):
            with self.assertRaises(pl.OtherStore):
                change()
        self.assertEqual((other.list(), other.ids(), self.host.stopped), ([], [], []))
        self.assertTrue(self.reap()['kept'])

    def test_a_unit_that_took_the_name_after_the_check_is_not_stopped(self):
        for end in (lambda lid: self.leases.stop(lid), lambda lid: self.reap()):
            lease = self.start()
            self.host.clock += 3600 + GRACE
            self.host.on_stop = lambda unit=lease['unit']: self.host.run_unit(unit)
            end(lease['id'])
            self.assertIn(lease['unit'], self.host.running)
            self.assertEqual((self.host.stopped, self.leases.ids()), ([], []))

    def test_missing_evidence_never_proves_that_an_owner_process_is_gone(self):
        proc = FakeProc(self.tmp / 'proc')
        proc.add(42, 1, '/x')
        self.host.process = proc.host.process
        self.start(ttl=86400, owner_pid=42)
        boot, namespace, stat = (proc.root / p for p in ('sys/kernel/random/boot_id', 'self/ns/pid', '42/stat'))
        for path, damage in ((boot, Path.unlink), (boot, lambda p: p.write_text('')), (namespace, Path.unlink),
                             (stat, Path.unlink), (stat, lambda p: p.write_text(''))):
            aside = path.with_name('aside')
            path.rename(aside)
            path.symlink_to(os.readlink(aside)) if aside.is_symlink() else path.write_text('')
            damage(path)
            for _ in range(3):
                self.assertTrue(self.reap()['unknown'])
                self.host.clock += GRACE
            aside.replace(path)
            self.assertTrue(self.reap()['kept'])
        namespace.unlink()
        namespace.symlink_to('pid:[2]')
        self.assertTrue(self.reap()['unknown'])
        namespace.unlink()
        namespace.symlink_to('pid:[1]')
        self.assertEqual(self.host.stopped, [])
        stat.unlink()
        proc.pids.clear()  # the kernel confirms it
        self.assertTrue(self.reap()['in_grace'])

    def test_an_unclear_answer_never_proves_that_an_owner_service_is_gone(self):
        self.host.run_unit('gateway.service')
        self.start('service:gateway.service', ttl=86400)
        real, answer = pl.Host(), ''
        real.run = lambda *cmd: answer
        self.host.unit_running = real.unit_running
        for answer in ('', '\n', 'ActiveState=\n', 'Id=gateway.service\n', 'ActiveState=odd\n'):
            for _ in range(3):
                self.assertTrue(self.reap()['unknown'], answer)
                self.host.clock += GRACE
        answer = 'ActiveState=active\n'
        self.assertTrue(self.reap()['kept'])
        self.assertEqual(self.host.stopped, [])
        answer = 'ActiveState=inactive\n'
        self.assertTrue(self.reap()['in_grace'])

    def test_an_unclear_answer_about_the_leased_unit_keeps_its_record(self):
        lease = self.start()
        real, answer = pl.Host(), ''
        real.run = lambda *cmd: answer
        self.host.lease = real.lease
        for answer in ('', 'ActiveState=active\nEnvironment=\n', f'ActiveState=active\nInvocationID={"a" * 32}\n'):
            self.assertTrue(self.reap()['unknown'], answer)
            self.assertEqual(self.leases.ids(), [lease['id']])

    def test_a_process_that_ended_by_itself_leaves_nothing(self):
        lease = self.start()
        del self.host.running[lease['unit']]
        with self.assertRaises(pl.LeaseError):
            self.leases.renew(lease['id'], 60)
        self.assertEqual(self.leases.list()[0]['state'], 'ended')
        self.assertEqual(self.reap()['ended'][0]['id'], lease['id'])
        self.assertEqual(self.leases.ids(), [])

    def test_a_failed_start_leaves_no_record_and_a_failed_stop_keeps_it(self):
        self.host.fail_start = True
        with self.assertRaises(pl.LeaseError):
            self.start()
        self.assertEqual(self.leases.ids(), [])
        self.host.fail_start = False
        lease = self.start()
        self.host.clock += 3600 + GRACE
        self.host.fail_stop = True
        self.assertIn('timed out', self.reap()['failed'][0]['error'])
        self.assertEqual(self.leases.ids(), [lease['id']])


class FakeProc:
    """A made-up /proc and the pids its kernel knows."""

    def __init__(self, root):
        self.root, self.pids = root, set()
        (root / 'sys/kernel/random').mkdir(parents=True)
        (root / 'sys/kernel/random/boot_id').write_text(BOOT + '\n')
        (root / 'self/ns').mkdir(parents=True)
        (root / 'self/ns/pid').symlink_to('pid:[1]')
        self.host = pl.Host(root)
        self.host.exists = lambda pid: pid in self.pids

    def add(self, pid, parent, cgroup, state='S', start=5):
        self.pids.add(pid)
        d = self.root / str(pid)
        d.mkdir()
        (d / 'stat').write_text(f'{pid} (a ) b) {state} {parent} ' + '0 ' * 17 + f'{start} 0')
        (d / 'cgroup').write_text(f'0::{cgroup}\n')
        (d / 'comm').write_text('a ) b\n')


class Proc(unittest.TestCase):
    """Reading /proc, against a made-up tree."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.proc = FakeProc(Path(tmp.name))
        self.host, self.add = self.proc.host, self.proc.add

    def test_identity_holds_the_boot_and_the_start_time(self):
        self.add(7, 1, '/x', start=55)
        self.add(8, 1, '/x', state='Z')
        self.assertEqual(self.host.process(7), process('55'))
        self.assertEqual(self.host.process(8), process(None))
        self.assertEqual(self.host.process(9), process(None))

    def test_strays_are_the_daemons_left_inside_a_unit(self):
        user = '/user.slice/user-1.slice/user@1.service'
        self.add(50, 1, user + '/init.scope')
        self.add(60, 50, user + '/app.slice/console.service')  # main process
        self.add(61, 60, user + '/app.slice/console.service')  # its child
        self.add(62, 50, user + '/app.slice/console.service')  # left behind
        self.add(63, 62, user + '/app.slice/console.service')  # child of the one left behind
        self.add(64, 50, user + '/app.slice/unknown.service')
        found = self.host.strays([{'Id': 'console.service', 'MainPID': '60'}])
        self.assertEqual(found, [{'pid': 62, 'unit': 'console.service', 'command': 'a ) b'}])


def user_systemd():
    try:
        pl.Host().run('systemctl', '--user', 'show', '--property=Version')
        pl.Host().run('busctl', '--user', 'get-property', 'org.freedesktop.systemd1', '/org/freedesktop/systemd1',
                      'org.freedesktop.systemd1.Manager', 'Version')
        return True
    except pl.LeaseError:
        return False


@unittest.skipUnless(user_systemd(), 'no user systemd here')
class RealUnits(unittest.TestCase):
    """The whole path with real units. Every unit has a name of its own, and
    the clean-up stops exactly the units this test started."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.tmp = Path(tmp.name)
        self.host = pl.Host()
        self.namespace = 'daimon-lease-test-' + secrets.token_hex(6)
        self.env = {**os.environ, 'XDG_STATE_HOME': tmp.name, 'DAIMON_LEASE_NAMESPACE': self.namespace}
        self.units = []
        self.addCleanup(self.stop_units)

    def stop_units(self):
        for unit in self.units:
            try:
                self.host.run('systemctl', '--user', 'stop', '--', unit)
            except pl.LeaseError:
                pass  # already gone

    def call(self, *args, ok=True, **env):
        done = subprocess.run([sys.executable, '-B', str(SCRIPT), *args], env={**self.env, **env}, cwd=self.tmp,
                              capture_output=True, text=True, timeout=90)
        self.assertEqual(done.returncode == 0, ok, done.stderr)
        return json.loads(done.stdout) if ok else done.stderr

    def start(self, *command, options=(), expires='1h', **env):
        lease = self.call('start', '--owner', 'conversation:test', '--purpose', 'lease test: 100% "quoted"',
                          '--expires', expires, *options, '--', *command, **env)
        self.units.append(lease['unit'])
        return lease

    def wait(self, what):
        deadline = time.monotonic() + 15
        while not what():
            self.assertLess(time.monotonic(), deadline, 'timed out')
            time.sleep(.05)

    def test_start_renew_reap_and_stop(self):
        # A neighbour without a lease: it must outlive everything below.
        decoy = f'{self.namespace}-neighbour.service'
        self.units.append(decoy)
        self.host.run('systemd-run', '--user', '--quiet', '--collect', f'--unit={decoy}', 'sleep', '300')

        # The command gets its arguments as written, and only the variables named.
        first = self.start('sh', '-c', 'printf "%s|" "$@" "$KEPT" "$LEFT" >out.tmp; mv out.tmp out; sleep 300', 'sh', '%n', '$HOME', 'a  b',
                   options=('--env', 'KEPT'), KEPT='k v', LEFT='x')
        out = self.tmp / 'out'
        self.wait(out.exists)
        self.assertEqual(out.read_text(), '%n|$HOME|a  b|k v||')

        # A detached child that ignores SIGTERM still belongs to its lease.
        pid = self.tmp / 'pid'
        tree = self.start('sh', '-c', "setsid sh -c 'trap \"\" TERM; echo $$ >pid.tmp; mv pid.tmp pid; while :; do sleep 1; done' & sleep 300",
                          expires='1s')
        self.wait(pid.exists)
        child = int(pid.read_text())
        identity = self.host.process(child)
        self.assertIsNotNone(identity['start'])
        self.assertNotIn(tree['unit'], Path('/proc/self/cgroup').read_text())
        self.assertIn(tree['unit'], Path(f'/proc/{child}/cgroup').read_text())
        time.sleep(1.1)
        self.assertEqual([r['id'] for r in self.call('reap')['in_grace']], [tree['id']])

        # A renewal saves it; without one it ends, with its whole tree.
        self.call('renew', tree['id'], '--expires', '1h')
        self.assertEqual(self.call('reap', '--grace', '0s')['stopped'], [])
        self.call('renew', tree['id'], '--expires', '1s')
        time.sleep(1.1)
        report = self.call('reap', '--grace', '0s')
        self.assertEqual([r['id'] for r in report['stopped']], [tree['id']])
        self.assertNotEqual(self.host.process(child), identity)
        self.assertEqual(len(report['kept']), 1)
        self.assertIn(decoy, report['unleased']['units'])

        # The owner's process ends.
        owner = subprocess.Popen(['sleep', '300'])
        self.addCleanup(owner.wait)
        self.addCleanup(owner.kill)
        owned = self.start('sleep', '300', options=('--owner-pid', str(owner.pid)))
        self.assertEqual(self.call('reap', '--grace', '0s')['stopped'], [])
        owner.kill()
        owner.wait()
        self.assertEqual(self.call('reap', '--grace', '0s')['stopped'][0]['id'], owned['id'])

        # Starts that race with the reaper are kept.
        started = []
        threads = [threading.Thread(target=lambda: started.append(self.start('sleep', '300'))) for _ in range(4)]
        for t in threads:
            t.start()
        while any(t.is_alive() for t in threads):
            report = self.call('reap', '--grace', '0s')
            self.assertEqual((report['stopped'], report['ended']), ([], []))
        self.assertEqual(len(started), 4)

        # An invocation that ended cannot be stopped through its old name.
        old = self.host.lease(decoy)
        self.host.stop(old['invocation'])
        self.wait(lambda: not self.host.unit_running(decoy))
        self.host.run('systemd-run', '--user', '--quiet', '--collect', f'--unit={decoy}', 'sleep', '300')
        with self.assertRaises(pl.LeaseError):
            self.host.stop(old['invocation'])
        self.assertTrue(self.host.unit_running(decoy))

        # Another record directory leaves these leases alone.
        report = self.call('reap', '--grace', '0s', XDG_STATE_HOME=str(self.tmp / 'other'))
        self.assertEqual([k for k in report if isinstance(report[k], list) and report[k]], [])

        # Stop ends one lease and nothing else; a lease whose record is lost is
        # listed from its unit and kept; a failed start leaves nothing.
        self.call('stop', started[0]['unit'])
        self.assertFalse(self.host.unit_running(started[0]['unit']))
        bad = self.tmp / 'bad'
        bad.write_text('#!/no/such/interpreter\n')
        bad.chmod(0o755)
        self.call('start', '--owner', 'conversation:test', '--purpose', 'p', '--expires', '1m', '--', './bad', ok=False)
        (self.tmp / self.namespace / f'{first["id"]}.json').unlink()
        rows = self.call('list')
        self.assertEqual({(r['owner'], r['purpose']) for r in rows}, {(first['owner'], first['purpose'])})
        self.assertEqual(sorted(r['state'] for r in rows), ['running'] * 3 + ['unknown'])
        self.assertEqual(self.call('renew', first['id'], '--expires', '1h')['purpose'], first['purpose'])
        self.assertEqual(len(rows), 4)
        self.assertTrue(self.host.unit_running(decoy))


if __name__ == '__main__':
    unittest.main()
