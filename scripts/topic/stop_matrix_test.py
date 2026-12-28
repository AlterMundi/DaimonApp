#!/usr/bin/env python3
"""Every act of deploy-topic.sh that stops a Topic or settles a stop, broken at each command that it runs, on a real systemd of the test's own.

An act is run once whole, with a program in front of each command it calls, which writes down the calls of who asked, of the unit that closes and of the
end of that unit (its ExecStopPost). Then once for each call: with that call failing, with who asked killed just before it, and with the closing unit
killed just before it. After each one the opener's tick comes twice with nothing broken any more, and the same must hold always: see `holds`.

stop_matrix_test.py [--jobs N] [--all] [WORD]...   --all: every call in every way, over an hour with 8 jobs. Without it, what CI runs: in each act each command
                                                   once, and what breaks it by turns. WORD: only the acts that have it in their name"""
import argparse
import concurrent.futures
import contextlib
import fcntl
import json
import os
import pathlib
import random
import shutil
import signal
import subprocess
import sys
import threading
import time

HERE = pathlib.Path(__file__).resolve()
sys.path[:0] = [str(HERE.parent), str(HERE.parents[2] / 'tests')]
import own_manager  # noqa: E402

COMMANDS = ('systemctl systemd-run rm rmdir sed sort cat mkdir python3 mv cp chmod curl pgrep pstree tr grep wc flock readlink head tee').split()
# Who calls is told by what systemd gives to an ExecStopPost and by the cgroup. Waits are short here: they are not what is tried.
SHIM = r'''#!/bin/bash
name=${0##*/} real=REAL
[ "$name" = sleep ] && { case $1 in 0.*) exec $real $1;; *) exec $real 0.2;; esac; }
who=asked; case "$(</proc/self/cgroup)" in *closing-*) who=closer; [ -z "${SERVICE_RESULT:-}" ] || who=end;; esac
exec 7>>AT/calls.lock; FLOCK 7
n=1; [ ! -e AT/n.$who ] || n=$(($(<AT/n.$who) + 1)); echo $n >AT/n.$who
echo "$who $n $name $*" | HEAD -1 >>AT/calls
if [ "$name" = systemd-run ] && [ -e AT/sends ]; then RM AT/sends; echo -n send >AT/begin.new; MV AT/begin.new AT/begin; for i in {1..100}; do [ -e AT/begun ] && break; SLEEP 0.05; done; fi
fault=; [ ! -e AT/fault ] || read -r w k fault <AT/fault
[ "$fault" ] && [ "$w $k" = "$who $n" ] && RM AT/fault || fault=
exec 7>&-
if [ "$name" = systemd-run ] && [ -e AT/dies ]; then RM AT/dies; kill -KILL $(<AT/up); while CTL show -p MainPID --value UNIT | GREP -qx "$(<AT/up)"; do :; done; fi
case $fault in
  fails) [ $name = pgrep ] && exit 2; exit 1;;
  asker) kill -KILL $(<AT/asker); [ $who = asked ] && exit 1;;
  closer) CTL kill --kill-whom=$([ $who = end ] && echo control || echo main) --signal=KILL closing-UNIT; $real_sleep SLEEP 5; exit 1;;
esac
# The entry of the test is a program of Python.
[ "$name" = readlink ] && [[ "$*" = /proc/*/exe ]] && { echo daimon-entry; exit; }
exec $real "$@"
'''.replace('$real_sleep SLEEP', 'SLEEP')
ACTS = {'close idle': '--close', 'close busy': '--close', 'close send': '--close', 'close dies': '--close', 'halt idle': '--halt', 'halt busy': '--halt', 'halt send': '--halt',
        'halt dies': '--halt', 'halt between': '--halt', 'open fails': '--open', 'again down': '--again', 'again stopped': '--again', 'again told': '--again'}


def fixture():
    import quiet_stop_test as q

    class One(q.Case):
        """One act, in one of the ways that ACTS names, with one fault or none."""

        def runTest(self):
            pass

        def begin(self, case):
            self.case, self.act = case, ACTS[case]
            how = case.split()[1]
            tools = self.home / 'tools'
            tools.mkdir()
            real = {name: shutil.which(name) for name in (*COMMANDS, 'sleep', 'true')}
            for name in real:
                text = SHIM.replace('REAL', real[name]).replace('AT', str(self.at)).replace('UNIT', self.unit)
                for word, program in (('CTL', 'systemctl'), ('HEAD', 'head'), ('RM ', 'rm'), ('GREP', 'grep'), ('SLEEP', 'sleep'), ('MV ', 'mv'), ('FLOCK', 'flock')):
                    text = text.replace(word, real[program] + ' ' * word.endswith(' '))
                (tools / name).write_text(text)
                (tools / name).chmod(0o755)
            # Its own program, by its path and not by its name.
            program = self.release / 'bin/daimon-entry'
            program.unlink()
            program.write_text((tools / 'true').read_text().replace(real['true'], str(q.PROGRAM)))
            program.chmod(0o755)
            self.tools = tools
            if how in ('dies', 'between'):
                self.restarts('always' if how == 'dies' else 'on-failure', 2)
            if how == 'dies':
                (self.at / 'dies').touch()
            if how == 'busy':
                (self.at / 'looks.py').write_text(q.STOPPED.format(at=str(self.at)) + 'once = at / "found"\nprint(int(stopped and not once.exists()))\nif stopped: once.touch()\n')
            if how == 'send':
                (self.at / 'sends').touch()
                threading.Thread(target=self.ends_later, daemon=True).start()
            if how == 'fails':
                self.stage()
            # One of its cgroup that somebody else paused: it is not of the act.
            self.paused = subprocess.Popen(['/bin/sleep', '1000'])
            self.addCleanup(lambda: (self.paused.kill(), self.paused.wait()))
            (self.group() / 'cgroup.procs').write_text(str(self.paused.pid))
            os.kill(self.paused.pid, signal.SIGSTOP)
            if self.act == '--again':
                self.owes(how)
            if how == 'between':
                self.between()

        def ends_later(self):
            with contextlib.suppress(AssertionError, FileNotFoundError):
                q.until((self.at / 'begun').exists, 60)
                time.sleep(1.5)
                (self.at / 'go').touch()

        def stage(self):
            """An opening whose adapter does not stay: it is stopped after it opened."""
            q.ctl('stop', self.unit, self.relay)
            (self.at / 'no-adapter').touch()
            (self.at / 'release.json').write_text('{"opened": [1]}')
            shutil.copy(self.at / 'entry.json', self.at / 'entry.json.next')
            for unit in (self.unit, self.relay):
                shutil.copy(q.UNITS / f'{unit}.service', self.at / f'{unit}.service.next')
            q.ctl('start', self.unit)

        told = None

        def owes(self, how):
            if how == 'told':  # to end, by a stop of before, and its signal has not reached it
                (self.at / 'deaf').touch()
                q.ctl('stop', self.unit)
                self.start()
                self.told = self.pids()[0]
                os.kill(int(self.told), signal.SIGTERM)
                (self.at / 'stopping').write_text('restart\n')
                return
            held = q.UNITS / f'{self.unit}.service.d'
            held.mkdir()
            (held / 'closing.conf').write_text('[Service]\nExecCondition=/bin/false\n')
            q.ctl('daemon-reload')
            lines = ['restart']
            if how == 'down':
                q.ctl('stop', self.unit, self.relay)
                q.ctl('disable', self.unit, self.relay)
            else:
                for pid in self.members():
                    if pid != self.paused.pid:
                        lines.append(f'{pid} ' + pathlib.Path(f'/proc/{pid}/stat').read_text().rsplit(') ', 1)[1].split()[19])
                        os.kill(pid, signal.SIGSTOP)
            (self.at / 'stopping').write_text('\n'.join(lines) + '\n')

        def run_it(self, fault=None):
            """Its exit code, as who asked has it."""
            if fault:
                (self.at / 'fault').write_text(' '.join(map(str, fault)) + '\n')
            env = {**self.env(), 'PATH': f'{self.tools}:{os.environ["PATH"]}'}
            # It says its own PID, as the shell that is killed, and not one below it.
            with open(self.at / 'said', 'w') as out:
                p = subprocess.Popen(['/bin/bash', '-c', 'echo $$ >"$0"; exec /bin/bash "$@"', str(self.at / 'asker'), str(self.script), self.act, self.name],
                                     env=env, stdout=out, stderr=out, start_new_session=True)
                code = p.wait(timeout=240)
            (self.at / 'fault').unlink(missing_ok=True)
            return code

        def quiet(self):
            """Who was killed has left nobody that still holds the Topic."""
            with open(self.at / 'switch.lock', 'a') as lock:
                for _ in range(1200):
                    with contextlib.suppress(BlockingIOError):
                        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                        break
                    time.sleep(0.1)
                else:
                    raise AssertionError('its lock is held')
            q.until(lambda: q.ctl('show', '-p', 'ActiveState', '--value', f'closing-{self.unit}') in ('inactive', 'failed'), 180)

        def enabled(self):
            return [line == 'enabled' for line in q.ctl('is-enabled', self.unit, self.relay).split()]

        def holds(self, code, fault):
            """What is always so, whatever broke."""
            said = (self.at / 'said').read_text()
            killed = code < 0
            self.assertTrue(killed or code in (0, 1, 2, 3, 4, 5), said)
            up = self.pids()
            # Who asked may be killed with all done: it had taken away what was owed, which is its last act but to say so.
            asked = [line.split(' ', 3) for line in (self.at / 'calls').read_text().splitlines() if line.startswith('asked')]
            whole = killed and any(c[2] == 'rm' and c[3].endswith('/stopping') and (int(c[1]), 'asker') != tuple(fault[1:]) for c in asked)
            done = (code == 0 or whole) and self.act in ('--close', '--halt')
            if done:  # what it says is so already
                self.assertEqual((up, (self.at / 'stopping').exists()), (['0', '0'], False), said)
                self.assertTrue(self.act == '--halt' or self.enabled() == [False, False], said)
            elif code == 0 and self.act == '--again':
                self.assertTrue('0' not in up and self.told is None and all(self.enabled()) and not (self.at / 'stopping').exists(), said)
            elif code == 3 or code == 1 and self.act != '--open':  # it goes on, and owes nothing
                self.assertFalse((self.at / 'stopping').exists(), said)
                q.until(lambda: '0' not in self.pids())
            self.quiet()
            if self.told:
                self.assertEqual((self.pids()[0], (self.at / 'stopping').exists()), (self.told, True), said)
                (self.at / 'deaf').unlink()
                q.until(lambda: self.pids()[0] != self.told)
            # A thing that was stopped by a person after an act that is settled is not started: see quiet_stop_test.py.
            self.again()
            last = self.again()
            states = self.members()
            self.assertEqual(states.pop(self.paused.pid, 'T'), 'T', 'what somebody else paused goes on')
            self.assertEqual(pathlib.Path(f'/proc/{self.paused.pid}/stat').read_text().rsplit(') ', 1)[1][0], 'T')
            self.assertNotIn('T', states.values(), said)
            self.nothing_is_left()
            self.assertEqual((last, (self.at / 'stopping').exists()), ('[]', False), said)
            if done:
                self.assertEqual(self.pids(), ['0', '0'], 'it was told as stopped, and was started')
            elif self.act != '--open':
                q.until(lambda: '0' not in self.pids())
                self.assertTrue(all(self.enabled()), said)
                q.until((self.at / 'up').exists)
            elif code != 1:  # its opener asks again, and is told
                self.assertEqual(self.run_it(), 1, (self.at / 'said').read_text())
                self.assertEqual((self.pids(), (self.at / 'stopping').exists()), (['0', '0'], False))
            if (self.at / 'begun').exists():
                self.assertEqual(q.until(lambda: (self.at / 'ended').exists() and (self.at / 'ended').read_text()), 'once ')

    return One


def one(case, fault):
    """{'calls': of who: [...], 'code', 'broken': what did not hold}"""
    test = fixture()()
    out = {'case': case, 'fault': fault}
    began = time.monotonic()
    try:
        test.setUp()
        test.begin(case)
        out['code'] = test.run_it(fault)
        calls = [line.split(' ', 3) for line in (test.at / 'calls').read_text().splitlines()]
        out['calls'] = [[who, int(n), name, rest[0][:90] if rest else ''] for who, n, name, *rest in calls]
        out['said'] = (test.at / 'said').read_text()[-300:]
        test.holds(out['code'], fault)
    except BaseException as e:  # noqa: BLE001 - any is a finding
        out['broken'] = f'{type(e).__name__}: {e}'[:600]
    finally:
        with contextlib.suppress(Exception):
            test.doCleanups()
            own_manager.ctl('daemon-reload')
            for _ in range(100):  # the next one wants none of it
                if not own_manager.ctl('list-units', '--all', '--plain', '--no-legend', '*daimon-*').stdout.strip():
                    break
                time.sleep(0.1)
    out['seconds'] = round(time.monotonic() - began, 1)
    return out


def worker():
    """One line in, a case and its fault; one line out."""
    for line in sys.stdin:
        print(json.dumps(one(*json.loads(line))), flush=True)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--jobs', type=int, default=4)
    parser.add_argument('--all', action='store_true')
    parser.add_argument('words', nargs='*')
    args = parser.parse_args()
    # Each with a manager of its own.
    free = [subprocess.Popen([sys.executable, '-B', str(HERE), '--worker'], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) for _ in range(args.jobs)]
    workers = list(free)

    def ask(task):
        p = free.pop()
        try:
            p.stdin.write(json.dumps(task) + '\n')
            p.stdin.flush()
            return json.loads(p.stdout.readline())
        finally:
            free.append(p)

    broken, ran = [], 0
    with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
        whole = list(pool.map(ask, [(case, None) for case in ACTS if not args.words or any(w in case for w in args.words)]))
        tasks = []
        for r in whole:
            print(f'{r["case"]}: exit {r.get("code")}, {len(r.get("calls", []))} calls, {r["seconds"]} s', flush=True)
            broken += [r] if 'broken' in r else []
            calls = r.get('calls', [])
            def ways(who):
                return ('fails', 'asker') if who == 'asked' else ('fails', 'asker', 'closer')

            if args.all:
                # What is read before the closing unit is asked for is the same in all the ways of an act: once is enough.
                first = 0 if r['case'] in ('close idle', 'halt idle', 'open fails') or 'again' in r['case'] else next((i for i, c in enumerate(calls) if c[2] == 'systemd-run'), 0)
                tasks += [(r['case'], (who, n, fault)) for who, n, *_ in calls[first:] for fault in ways(who)]
                continue
            of = {}
            for call in calls:
                verb = next((w for w in call[3].split() if not w.startswith('-')), '') if call[2] == 'systemctl' else ''
                of.setdefault((call[2], verb), []).append(call)
            for same in of.values():
                turn = len(tasks)
                who, n, *_ = same[turn % len(same)]
                tasks.append((r['case'], (who, n, ways(who)[turn % len(ways(who))])))
        print(f'{len(tasks)} cases', flush=True)
        random.Random(0).shuffle(tasks)  # what is broken is seen soon
        for r in pool.map(ask, tasks):
            ran += 1
            hit = next((c for c in r.get('calls', []) if c[:2] == r['fault'][:2]), None)
            if 'broken' in r:
                broken.append(r)
                print(f'BROKEN {r["case"]}, {r["fault"]} at {hit}: exit {r.get("code")}: {r["broken"]}\n  said: {r.get("said")}', flush=True)
            elif ran % 50 == 0:
                print(f'{ran} of {len(tasks)}, {len(broken)} broken', flush=True)
    for p in workers:
        p.stdin.close()
        p.wait()
    print(f'{ran} cases and {len(whole)} whole acts: {len(broken)} broken')
    return 1 if broken else 0


if __name__ == '__main__':
    if sys.argv[1:] == ['--worker']:
        own_manager.own()
        worker()
    else:
        sys.exit(main())
