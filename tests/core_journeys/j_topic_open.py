#!/usr/bin/env python3
"""A Topic born on the new core opens by itself (#1778): the production
daimon-entry, the real old engine, relay, scripts/topic/open_topic.py and
scripts/topic/deploy-topic.sh, with a fake Bot API, a fake harness, and a fake
`systemctl` that runs the units' own commands. The only act on the host is the
timer's: `open_topic.py tick` every second.

The gate is the release's own, whole: its files are those of
scripts/topic/release-files.txt, no setting is given to it, and the entries it
reads have what those of a host have (tests/host_entry.py). Where a case needs a
refusal, a setting is taken from the model. The binaries carry their commit, so
they are built from one.

Not real here, and what may differ on a host:
- the record that this commit passed its run on master: made here for it, by the
  same code. On a host it is the one of that run, or the release has none;
- `systemctl` runs each unit's ExecStart and starts it again when it fails or
  ends with 75, as its Restart says, and nothing else of it: no order, no
  slice, no limit of starts, no limit of time of the timer's own unit. Its
  cgroup is a list of the processes below its program, and `systemd-run`
  runs its command and then its ExecStopPost; both are tried on the real one by scripts/topic/quiet_stop_test.py;
- the harness is the reference adapter. It checks its list of servers and starts
  none; a real one signs in, starts them, and takes longer to be there;
- the harness of the old engine, its list of servers and Telegram are fakes, the
  last with no limit of messages; the relay is the real one;
- topic-unfinished.py, asked before a stop, reads the transcripts of real harnesses: here it always says none;
- the service of alerts takes each one, which is checked against its contract;
- no memory or disk is asked to be free, but where a case asks for it.

O1. a person opens a Topic and writes: they are answered in it. The Topic is
    told what it does not have yet, and its health says the same. The gate of
    its birth reads that the switch is on here, as its health shows it.
O2. a daimon creates a Topic and asks it something at once, by its name: that
    alone opens it, and the answer comes back. A conversation of the old engine
    does the same with another: the sender is told that it waits, the Topic
    opens, and one answer comes back.
O3. a limit does not let one open: the person reads why in the Topic, once,
    with one alert; when there is room it opens, answers and closes the alert.
O4. it does not open twice: one sentence, one alert, nothing lost, no unit
    left and no third try; `retry`, by hand, opens it on the release of then.
O5. one that nobody uses is stopped and does not count; the next message opens
    it again, with its conversation. One
    that keeps a message unsent is left running, never stopped and started.
O6. with the switch off a Topic the person opens is the old engine's, as
    always, and the tick does nothing; a request to one a daimon created is
    declined at once, from the new core and from the old engine. What a Topic
    that was set up by hand is told is what it was, and its health says that
    the switch is off.
O7. its harness does not stay up: the entry has taken the message from the
    queue when it is stopped, and it is tried again, told, and served by `retry`.
O8. the host stops in the middle of an opening, with its files and units half
    there or its entry running: the next tick goes on from there.
O9. a Topic opened here crosses to another release and back, each with a message
    in the middle: nothing else starts its entry meanwhile, and it is answered
    once. A copy that fails (a full disk) leaves it on the release it had.
O10. one stopped with something it did not finish is opened again; one whose
    last release does not let the one of now take its state opens on its own.
O11. the mark of a birth is not lent. With the switch on and no accepted class,
    a Topic the person opens is the old engine's; given to the new core over
    its history it does not open, and the person is told; one that moved is not
    the opener's, and the gate of a birth refuses it.
O12. `current` changes with a turn at work: the entry and the turn are not
    touched, its answer is sent once by the entry that had it, and only then the
    next release starts, which goes on.
O13. the old engine is switched off, in the order of the host: Topics open on
    the new core before; the general moves in the same stop of the Gateway that
    sets the switch; the old consoles are closed after, and not before. The
    general answers and hands a message to a Topic, a Topic opened before and one
    opened after answer, what is written to one the old engine still has is kept
    and told, and no native turn starts. The consoles are stand-ins.
O14. the person types /new_topic in a Topic of the new core, and a daimon
    creates another: each is made once and is a conversation of its own, with
    its own entry, native session and folder. Nobody names a harness: both are
    served by the one that the owner gives new Topics in the Gateway. Anyone else's /new_topic makes nothing.

With the old engine switched off, and nothing of it left:
O15. whoever opens the Topics stops, and a person writes in one that was closed
    for want of use: the Gateway says so there, once, and raises one alert, also
    started again. When that works again it opens, answers and the alert ends. A
    second time that it stops is said again.
O16. as O15, and one of the two that wait was stopped by its person: it is
    neither told nor alerted. The alert ends once both are stopped, and is back
    when one resumes.
O17. as O15, and one that its person stops while another is told is not told.
O18. a commission opens a closed Topic, and its opening fails: whoever asked
    reads once that it is blocked, and why, also with the Gateway started again.
    Repaired and tried again it is done, once. One that was withdrawn before
    opens nothing.
O19. a new Topic that the gate of its birth refuses: its person is told once,
    there is an alert, and what is commissioned to it then, by its name, is
    blocked with why. Repaired, both are done once.
O20. a Topic that its person opens while the new core accepts none: what they
    write is kept, they are told once that it could not open, there is one
    alert, and whoever commissions something to it by its name reads that it
    waits. Started again, the Gateway loses and repeats nothing. Once they are
    accepted it opens by itself: each thing is done once and the alert ends.
O21. nobody writes: three commissions open two Topics that were closed, once
    each, with what was lived there; each is done once and whoever asked has the
    result.
O22. one that its person stopped and was closed: a commission does not make it
    work, and whoever asked reads once that it is stopped and that it waits for
    its person's /resume; the same of one that is open and stopped. After
    /resume each is done once. One that is withdrawn meanwhile leaves nothing.
    A name that no Topic has is refused at once.
O23. a commission to a closed Topic waits for room and is withdrawn: nothing
    opens, the alert ends, and the next message opens it as ever.
O24. a conversation that stays as text: whoever writes there is told each time
    that nobody answers and that there is another, which is not named; a Stop is
    answered, what is written is kept and runs nowhere, and a commission to it is
    blocked with that reason.
O25. a Topic that opened by itself is enrolled in the memory of the being once
    something was lived there; one that is not to be asked says why, and is not.
    The memory is the stand-in of `kit`: what it does with it is j_harvest.py.
O26. Topics that no release can take, whose person was told (or the app has it to
    say, or it is not known whether they were), and one that does not exist any
    more: whoever commissioned something to one reads once that it is blocked
    and why, also of what came later, and the person is not told again.

usage: j_topic_open.py <daimon-entry> <daimon-reference-adapter> <telecodex> <daimon-engine-flag>
"""
import concurrent.futures
import contextlib
import fcntl
import functools
import io
import json
import os
import pathlib
import re
import shutil
import signal
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request

import j_rewrite_entry as rw
from j_rewrite_entry import ADAPTER, ENTRY, FLAG, Rig, cli, report, wait

REPO = pathlib.Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / 'dashboard'))
sys.path[:0] = [str(REPO / 'scripts/topic'), str(REPO / 'scripts'), str(REPO / 'tests')]
from alerts_contract import validate  # noqa: E402
import host_entry  # noqa: E402
import v1_acceptance  # noqa: E402
from owed import owed  # noqa: E402

RECORD = 'v1-acceptance-record.json'
COMMIT = json.loads(subprocess.run([FLAG, 'acceptance'], capture_output=True, text=True, timeout=20).stdout)['commit']
if not re.fullmatch('[0-9a-f]{40}', COMMIT):
    sys.exit(f'the gate takes no release that was not built from a commit: these binaries are of {COMMIT}. Commit, and build again')

# The three programs, small and once for all: each release has them as its own.
SMALL = tempfile.TemporaryDirectory(prefix='o-bin-')
PROGRAMS = [pathlib.Path(SMALL.name) / n for n in ('daimon-entry', 'daimon-reference-adapter', 'daimon-engine-flag')]
for of, to in zip((ENTRY, ADAPTER, FLAG), PROGRAMS, strict=True):
    subprocess.run(['strip', '-o', to, of], check=True)

SYSTEMCTL = r'''#!/usr/bin/env python3
"""systemctl --user, for the units of this test: it runs their ExecStart."""
import os, pathlib, re, shlex, signal, subprocess, sys, time
UNITS = pathlib.Path.home() / '.config/systemd/user'
RUN = pathlib.Path.home() / 'units'
RUN.mkdir(exist_ok=True)
given = sys.argv[1:]
props = []
while '-p' in given:
    at = given.index('-p')
    props.append(given[at + 1])
    del given[at:at + 2]
args = [a for a in given if not a.startswith('-')]
verb, names = args[0], [a.removesuffix('.service') for a in args[1:]]

def pid(name):
    try:
        p = int((RUN / name).read_text())
        return p if pathlib.Path(f'/proc/{p}/stat').read_text().rsplit(')', 1)[1].split()[0] != 'Z' else 0
    except (OSError, ValueError):
        return 0

def supervised(name):
    return pid(f'{name}.main')

def start(name):
    if supervised(name):
        return
    p = subprocess.Popen([sys.executable, __file__, 'supervise', name], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)
    (RUN / f'{name}.main').write_text(str(p.pid))
    for _ in range(100):  # as systemd does, it comes back with the program begun
        if pid(name) or p.poll() is not None:
            break
        time.sleep(0.05)

def supervise(name):
    while runs(name) and not (RUN / f'{name}.stops').exists():
        time.sleep(0.3)

def group(name):
    at = RUN / f'{name}.cgroup'
    at.mkdir(exist_ok=True)
    return at

def members(name, main):
    """The processes of its cgroup, now: also those of before whose parent ended."""
    procs = group(name) / 'cgroup.procs'
    was = [int(p) for p in procs.read_text().split()] if procs.exists() else []
    alive = [p for p in was if pathlib.Path(f'/proc/{p}').exists()]
    new = procs.with_suffix('.new')
    new.write_text(''.join(f'{p}\n' for p in dict.fromkeys(q for p in (main, *alive) if p for q in tree(p))))
    new.replace(procs)

def runs(name):
    """One run of its program; whether it is started again."""
    if (pathlib.Path(os.environ['XDG_RUNTIME_DIR']) / f'systemd/user/{name}.service.d/closing.conf').exists():
        return False  # its condition
    text = (UNITS / f'{name}.service').read_text().replace('%h', str(pathlib.Path.home()))
    env = dict(os.environ)
    for f in re.findall(r'(?m)^EnvironmentFile=(.*)$', text):
        env.update(line.split('=', 1) for line in pathlib.Path(f).read_text().split())
    command = re.sub(r'\$\{(\w+)\}', lambda m: env[m[1]], re.search(r'(?m)^ExecStart=(.*)$', text)[1])
    with open(RUN / f'{name}.log', 'ab') as log:
        p = subprocess.Popen(shlex.split(command), stdin=subprocess.DEVNULL, stdout=log, stderr=log, env=env, start_new_session=True)
    (RUN / name).write_text(str(p.pid))
    code = p.wait()
    return code not in (0, -signal.SIGTERM) and 'Restart=on-failure' in text

def stop(name):
    (RUN / f'{name}.stops').touch()
    for _ in range(100):
        if p := pid(name):
            os.kill(p, signal.SIGTERM)
        for _ in range(20):
            if not supervised(name):
                break
            time.sleep(0.05)
        else:
            continue
        break
    (RUN / f'{name}.stops').unlink()

def tree(root):
    """The program of a unit and all it started, the program first."""
    of = {}
    for stat in pathlib.Path('/proc').glob('[0-9]*/stat'):
        try:
            of.setdefault(int(stat.read_text().rsplit(')', 1)[1].split()[1]), []).append(int(stat.parent.name))
        except OSError:
            pass
    found = [root]
    for p in found:
        found += of.get(p, [])
    return found

if (RUN / 'fails').exists() and verb in (RUN / 'fails').read_text().split():
    sys.exit(f'fake systemctl: no {verb} now')
if verb == 'start':
    for name in names:
        start(name)
elif verb == 'supervise':
    supervise(names[0])
elif verb in ('stop', 'restart'):
    for name in names:
        if supervised(name):
            stop(name)
        if verb == 'restart':
            start(name)
elif verb in ('enable', 'disable'):
    for name in names:
        mark = RUN / f'{name}.enabled'
        mark.touch() if verb == 'enable' else mark.unlink(missing_ok=True)
elif verb == 'is-enabled':
    print('\n'.join('enabled' if (RUN / f'{n}.enabled').exists() else 'disabled' for n in names))
elif verb == 'show':
    main = pid(names[0])
    if 'ControlGroup' in props:
        members(names[0], main)
    held = pathlib.Path(os.environ['XDG_RUNTIME_DIR']) / f'systemd/user/{names[0]}.service.d/closing.conf'
    said = {'DropInPaths': held if held.exists() else '', 'ControlGroup': f'/../../..{group(names[0])}' if supervised(names[0]) else '', 'MainPID': main, 'Job': '', 'Restart': 'on-failure',
            'ActiveState': 'active' if main else 'activating' if supervised(names[0]) else 'inactive'}
    print('\n'.join(str(said[p]) if '--value' in given else f'{p}={said[p]}' for p in props))
elif verb == 'cat':
    print((UNITS / f'{names[0]}.service').read_text())
elif verb == 'is-active':
    print('\n'.join('active' if pid(n) else 'inactive' for n in names))
elif verb == 'list-units':
    for unit in sorted(UNITS.glob(args[1])):
        if supervised(unit.stem):
            print(f'{unit.name} loaded active running')
elif verb not in ('daemon-reload', 'reset-failed'):
    sys.exit(f'fake systemctl: {sys.argv[1:]}')
'''
SYSTEMD_RUN = r'''#!/usr/bin/env python3
"""systemd-run --user --wait: its command, and then its ExecStopPost, whatever becomes of who asked."""
import os, pathlib, shlex, subprocess, sys
def runs(argv):
    unit, after = None, None
    while argv[0].startswith('-'):
        opt = argv.pop(0)
        if opt == '-p' and (value := argv.pop(0)).startswith('ExecStopPost='):
            after = shlex.split(value.split('=', 1)[1])
        elif opt.startswith('--unit='):
            unit = pathlib.Path.home() / f'units/{opt[7:]}.main'
        elif opt.startswith('--setenv='):
            os.environ.__setitem__(*opt[9:].split('=', 1))
    unit.write_text(str(os.getpid()))
    code = subprocess.call(argv)
    subprocess.call(after)
    unit.unlink()
    return code
if sys.argv[1] == 'inside':
    sys.exit(runs(sys.argv[2:]))
sys.exit(subprocess.Popen([sys.executable, __file__, 'inside', *sys.argv[1:]], start_new_session=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, stdin=subprocess.DEVNULL).wait())
'''
ALERT = '''import json, pathlib, sys
value = json.load(sys.stdin)
with open(pathlib.Path(sys.argv[1]), 'a') as out:
    out.write(json.dumps(value) + '\\n')
print(json.dumps({**{k: value[k] for k in ('schema', 'producer_id', 'incident_id', 'revision')}, 'accepted_at': value['updated_at'], 'idempotent': False}))
'''


KIT = '''import json, pathlib, sys
profile = json.loads(pathlib.Path(sys.argv[sys.argv.index('--profile') + 1]).read_text())
if not all(e['entry'].startswith('/') for s in profile['inventory'] for e in s['entries']):
    sys.exit('refused')
print('{}')
'''


@functools.cache
def ports():
    """Twenty ports that no other case running on this machine has: they are
    picked some time before anything listens on them. The lock ends with this
    process, and is in /tmp because each case has a TMPDIR of its own."""
    for n in range(200):
        taken = open(f'/tmp/daimon-test-ports-{os.getuid()}-{n}', 'w')  # noqa: SIM115
        try:
            fcntl.flock(taken, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except OSError:
            taken.close()
            continue
        HELD.append(taken)
        return [20000 + 20 * n, 20019 + 20 * n]
    raise AssertionError('every block of ports is taken')


HELD = []


class Host:
    """This host's own part: releases, the model Topic, units, the timer."""

    def __init__(self, x, home, accepted=True):
        self.accepted, self.x, self.home, self.releases = accepted, x, home, x.root / 'releases'
        self.state = self.home / '.local/state'
        self.units = self.home / '.config/systemd/user'
        self.alerts = x.root / 'alerts.jsonl'
        tools = x.root / 'tools'
        for d in (self.state / 'daimon-model', self.units, self.home / '.config/daimon-core', self.releases, tools):
            d.mkdir(parents=True)
        for name, text in (('systemctl', SYSTEMCTL), ('systemd-run', SYSTEMD_RUN), ('alert.py', ALERT), ('unfinished.py', 'print(0)\n')):
            (tools / name).write_text(text)
        for name in ('systemctl', 'systemd-run'):
            (tools / name).chmod(0o755)
        self.release('core-one')
        self.release('core-two')
        (self.releases / 'current').symlink_to('core-one')
        token = self.home / 'bot.token'
        api, token_text = x.bot.api.rsplit('/bot', 1)
        token.write_text(token_text)
        self.env = {**{k: v for k, v in os.environ.items() if k != 'CODEX_HOME'}, 'HOME': str(self.home), 'PATH': f'{tools}:{os.environ["PATH"]}',
                    'DAIMON_CORE_RELEASES': str(self.releases), 'DAIMON_TOPIC_UNFINISHED': str(tools / 'unfinished.py'),
                    'XDG_RUNTIME_DIR': str(x.root)}
        s = self.state / 'daimon-model'
        host_entry.host_servers(self.home)
        real = host_entry.settings(self.home, s, x.rewrite)
        self.entry = {
            **real,
            'dir': str(s / 'core'),
            'adapter': {'program': '{release}/bin/daimon-reference-adapter', 'profile': 'journey', **real['adapter']},
            'conversation': {'id': f'{x.chat}:77001', 'name': 'Model', 'harness': host_entry.HARNESS, 'seed_file': str(s / 'seed.md')},
            'flag_store': str(x.store), 'telegram': 'http://127.0.0.1:18801/bot', 'telegram_pacing_ms': 0, 'status': '127.0.0.1:18802',
            'ready_file': str(s / 'ready.json'), 'human': '100', 'being': 'test-being', 'embodiment': 'test-body',
            'core': {**real['core'], 'turn_deadline_ms': 20000, 'interrupt_grace_ms': 500, 'retry_backoff_ms': 400},
            'cross_engine': False, 'ask_outside': True, 'door': str(s / 'door/door.sock'),
            # As the model of a real host: the app reads its Topics.
            'app_stream': {'store': str(x.j.root / 'state.sqlite')},
            'relay_secret': str(s / 'relay.secret'), 'control_secret': str(s / 'control.secret'),
            'alerts': {**real['alerts'], 'command': [sys.executable, str(tools / 'alert.py'), str(self.alerts)], 'producer_id': 'daimon-journey',
                       'receiving_scope': 'body', 'resource_ref': 'daimon-journey'}}
        host_entry.private(s / 'seed.md', 'k' * 48 + '\n')  # and no secrets: it is files that others are made from, and never started
        # #Rewrite, set up by hand and served beside: its opener knows it by its file, and never opens what waits a moment there.
        host_entry.private(self.state / 'daimon-rewrite/entry.json', json.dumps({'conversation': {'id': f'{x.chat}:8'}}))
        self.model()
        (self.units / 'daimon-model.service').write_text(f'''[Unit]
Description=Model on the new core
After=daimon-model-relay.service
ConditionPathExists={s}/entry.json

[Service]
WorkingDirectory=%h
ExecStart={sys.executable} -I {self.releases}/current/scripts/topic/start-topic model
Restart=on-failure
RestartForceExitStatus=75
SuccessExitStatus=75
KillMode=process

[Install]
WantedBy=default.target
''')
        (self.units / 'daimon-model-relay.service').write_text(f'''[Unit]
Description=Telegram relay of Model: only its own topic
Before=daimon-model.service
ConditionPathExists={s}/relay.env

[Service]
EnvironmentFile={s}/relay.env
ExecStart={sys.executable} -I {self.releases}/current/scripts/topic/start-topic model relay --token-file {token} --api {api} --listen 127.0.0.1:18801 --chat {x.chat} --thread ${{THREAD}} --journal {x.store} --human 100 --secret-file {s}/relay.secret --log {s}/relay.log
Restart=on-failure

[Install]
WantedBy=default.target
''')
        if not accepted:  # its units, for the model of the births
            for unit in ('daimon-model', 'daimon-model-relay'):
                (self.units / f'{unit}.service'.replace('model', 'birth')).write_text(self.of_births((self.units / f'{unit}.service').read_text()))
        self.conf = {'model': 'model' if accepted else 'birth', 'gateway': str(x.j.config), 'old_store': str(x.j.root / 'state.sqlite'), 'memory_gb': 0, 'topic_gb': 0,
                     'disk_gb': 0, 'ports': ports()}
        self.over = threading.Event()
        self.timer = None
        self.said = []

    def release(self, name):
        (self.releases / name / 'scripts').mkdir(parents=True)
        (self.releases / name / 'bin').mkdir()
        # Programs of its own: a release is where its programs are.
        for to in PROGRAMS:
            (self.releases / name / 'bin' / to.name).hardlink_to(to) if to.stat().st_dev == self.releases.stat().st_dev else shutil.copy(to, self.releases / name / 'bin')
        # Its files are those that a release carries, each at its place.
        for line in (REPO / 'scripts/topic/release-files.txt').read_text().split():
            to = self.releases / name / line
            to.parent.mkdir(parents=True, exist_ok=True)
            if line == RECORD:
                to.write_text(json.dumps(v1_acceptance.record(COMMIT, (REPO / 'docs/ecosystem-capability-catalog.md').read_text())))
            else:
                shutil.copy(REPO / line, to)
        self.sums(name)

    def sums(self, name):
        """The list of its files, as they are now."""
        at = self.releases / name
        files = sorted(str(p.relative_to(at)) for p in at.rglob('*') if p.is_file() and p.name != 'release.sha256' and '__pycache__' not in p.parts)
        (at / 'release.sha256').write_text(subprocess.run(['sha256sum', *files], cwd=at, capture_output=True, text=True, check=True).stdout)

    def use(self, release, *args):
        """The one act of an update."""
        return subprocess.run([sys.executable, '-B', str(self.releases / release / 'scripts/topic/daimon-release'), *(args or ('use', release))], capture_output=True, text=True,
                              env=self.env, timeout=300)

    def used(self, release, *args):
        done = self.use(release, *args)
        assert done.returncode == 0, done.stdout + done.stderr

    def model(self):
        (self.state / 'daimon-model/entry.json').write_text(json.dumps(self.entry))
        if not self.accepted:  # a model of the births that lacks one setting that a person's new Topic needs: the gate itself refuses their class
            at = self.state / 'daimon-birth'
            at.mkdir(exist_ok=True)
            lacks = {k: v for k, v in self.entry.items() if k != 'app_stream'}
            host_entry.servers(at / 'mcp-servers.json')
            shutil.copy(self.state / 'daimon-model/seed.md', at / 'seed.md')
            (at / 'entry.json').write_text(self.of_births(json.dumps(lacks)))

    @staticmethod
    def of_births(text):
        """What the model has, for the one of the births."""
        for of, to in (('daimon-model', 'daimon-birth'), ('18801', '18811'), ('18802', '18812'), ('77001', '77011')):
            text = text.replace(of, to)
        return text

    def configure(self, **change):
        path = self.home / '.config/daimon-core/open-topic.json'
        path.with_suffix('.new').write_text(json.dumps({**self.conf, **change}))
        path.with_suffix('.new').replace(path)

    def do(self, *args):
        done = subprocess.run([sys.executable, '-B', str(self.releases / 'current/scripts/topic/open_topic.py'), *args], capture_output=True, text=True,
                              env=self.env, timeout=400)
        if done.stdout.strip() or done.returncode:
            self.said.append(done.stdout + done.stderr)
        return done

    def start_timer(self):
        def ticks():
            while not self.over.wait(1):
                self.ticking = subprocess.Popen([sys.executable, '-B', str(self.releases / 'current/scripts/topic/open_topic.py'), 'tick'], stdout=subprocess.PIPE,
                                                stderr=subprocess.STDOUT, text=True, env=self.env, start_new_session=True)
                if (said := self.ticking.communicate(timeout=400)[0]).strip():
                    self.said.append(said)
        self.timer = threading.Thread(target=ticks)
        self.timer.start()

    def slow(self, tool, how):
        """`cp -a` of a core/, or every `mv`, that takes some seconds or fails; None: as always."""
        path = self.x.root / 'tools' / tool
        real, only = shutil.which(tool, path='/usr/bin:/bin'), 'case "$*" in *copying-*)' if tool == 'cp' else 'case x in x)'
        # Once there it stays: a script that runs keeps the path of its tools.
        act = ':'
        if how:
            act = 'echo "No space left on device" >&2; exit 1' if how == 'fail' else f'sleep {how}'
        path.with_name(f'{tool}.new').write_text(f'#!/bin/bash\n{only} {act};; esac\nexec {real} "$@"\n')
        path.with_name(f'{tool}.new').chmod(0o755)
        path.with_name(f'{tool}.new').replace(path)

    def deploy(self, *args):
        return subprocess.run(['bash', str(self.releases / 'current/scripts/topic/deploy-topic.sh'), *args], capture_output=True, text=True, env=self.env, timeout=300)

    def instead(self, release, script):
        """The entry of a release, with `script` before it. The program keeps its place: it knows its release by it."""
        entry = self.releases / release / 'bin/daimon-entry'
        entry.rename(entry.with_name('the-daimon-entry'))
        entry.write_text(f'#!/bin/bash\n# in the place of the program of {COMMIT}\n{script}\nexec {entry.with_name("the-daimon-entry")} "$@"\n')
        entry.chmod(0o755)
        self.sums(release)

    def health(self, name):
        try:
            status = json.loads((self.state / f'daimon-{name}/entry.json').read_text())['status']
            with urllib.request.urlopen(f'http://{status}/v1/health', timeout=10) as answer:
                return json.load(answer)
        except (OSError, ValueError):
            return None

    def release_of(self, name):
        """The release that its entry, its adapter and its relay run."""
        entry, relay = (int((self.home / f'units/daimon-{name}{u}').read_text()) for u in ('', '-relay'))
        adapter = subprocess.run(['pgrep', '-P', str(entry)], capture_output=True, text=True).stdout.split()[:1]
        return [re.search(r'/releases/([^/]+)/', os.readlink(f'/proc/{p}/exe') if p != relay else pathlib.Path(f'/proc/{p}/cmdline').read_text())[1] for p in (entry, *adapter, relay)]

    def crash(self, units):
        """The host stops: the timer and what it had started, and with `units` those too."""
        self.over.set()
        os.killpg(self.ticking.pid, signal.SIGKILL)
        self.timer.join()
        for path in ended_first((self.home / 'units').glob('daimon-t*')) if units else ():
            with contextlib.suppress(OSError, ValueError):
                os.killpg(int(path.read_text()), signal.SIGKILL)

    def running(self, name):
        return self.systemctl('is-active', f'daimon-{name}').stdout.strip() == 'active'

    def systemctl(self, *args):
        return subprocess.run(['systemctl', '--user', *args], capture_output=True, text=True, env=self.env, timeout=30)

    def record(self, name):
        path = self.state / f'daimon-{name}/opening.json'
        return json.loads(path.read_text()) if path.exists() else None

    def judged(self):
        """The Topics that the gate was asked for at their birth."""
        return sorted(p.parent.name.removeprefix('daimon-') for p in self.state.glob('daimon-t*/acceptance.verdict'))

    def told(self):
        """Every alert of the opener, each a valid one of the contract. An entry that cannot serve raises its own."""
        out = [json.loads(line) for line in self.alerts.read_text().splitlines()] if self.alerts.exists() else []
        for value in out:
            validate(value, 'IncidentInput')
        self.of_entries = {v['incident_id']: v['processing_state'] for v in out if not v['incident_id'].startswith('topic-')}
        return [(v['problem_code'], v['revision'], v['processing_state']) for v in out if v['incident_id'].startswith('topic-')]

    def close(self):
        self.over.set()
        if self.timer:
            self.timer.join()
        for path in ended_first((self.home / 'units').glob('*')):
            with contextlib.suppress(OSError, ValueError):
                os.killpg(int(path.read_text()), signal.SIGKILL)

    def tail(self):
        out = '\n'.join(self.said[-6:])
        for path in (self.home / 'units').glob('*.log'):
            out += f'\n--- {path.name}\n{path.read_text()[-1500:]}'
        return out


def ended_first(paths):
    """What starts a program again goes before it."""
    return sorted(paths, key=lambda p: p.suffix != '.main')


def identities(value):
    """The standing identity in what a harness was given, wherever it is."""
    if isinstance(value, dict):
        for k, v in value.items():
            yield from [v] if k == 'standing_identity' and v else identities(v)


def overheard(program):
    """The harness, with what it is given written beside it."""
    program.unlink(missing_ok=True)
    program.write_text(f'#!/bin/bash\nexec {ADAPTER} "$@" < <(tee -a {program}.told)\n')
    program.chmod(0o755)


@contextlib.contextmanager
def host(on=True, accepted=True, flag=''):
    # A short path of its own: the name of a socket has at most 107 bytes.
    short = tempfile.TemporaryDirectory(prefix='o-', dir='/tmp')
    home = pathlib.Path(short.name)
    identity = home / 'identity.md'  # of #Rewrite, set up by hand
    host_entry.private(identity, 'I am the daimon of this test.\n')
    overheard(home / 'adapter')
    theirs = {} if on else {'standing_identity': str(identity), 'adapter': {'program': str(home / 'adapter'), 'profile': 'journey', 'args': []}}
    x = Rig(True, door=True, settings={'ask_outside': True, **theirs}, flag=lambda _: (
        f'new_topic_door = "{home}/.local/state/daimon-t{{thread}}/door/door.sock"\n{flag}' if on else ''))
    h = None
    try:
        h = Host(x, home, accepted)
        if on:
            h.configure()
        h.start_timer()
        if on:  # before its first tick a Topic is still the old engine's
            wait('it works', lambda: worked(x), 30)
            if accepted:  # the opener's own report of the class of a Topic that a person opens
                wait('such a Topic is accepted', lambda: common(x, h), 60)
        yield x, h
    except BaseException:
        if h:
            print(h.tail(), file=sys.stderr)
        raise
    finally:
        if h:
            h.close()
        x.close()
        short.cleanup()


def write(x, sql, *args):
    with contextlib.closing(rw.sqlite3.connect(x.store)) as db, db:
        db.execute(sql, args)


def worked(x):
    with contextlib.closing(rw.sqlite3.connect(x.store)) as db:
        return db.execute("SELECT 1 FROM meta WHERE key = 'opener_worked_at'").fetchone()


def common(x, h):
    """The verdict of the class of the Topics that a person opens, once the store has it."""
    path = h.state / 'daimon-open-topic/common.verdict'
    if not path.exists():
        return False
    verdict = json.loads(path.read_text())
    assert verdict['passed'], verdict['said']
    with contextlib.closing(rw.sqlite3.connect(x.store)) as db:
        return db.execute("SELECT 1 FROM meta WHERE key = 'common_topic'").fetchone()


def posts(x, thread, needle=''):
    with x.bot.lock:
        return [m['text'] for m in x.bot.sent if m.get('message_thread_id') == thread and needle in m.get('text', '')]


def room(x, name):
    """The daimon creates a Topic: its thread, once it belongs to the new core and the daimon has read
    that it was made (what is said while that turn runs is read into it)."""
    before = len(x.bot.topics)
    x.say(f'Open a room [fixture:create_topic={name}]')
    wait('the Topic', lambda: len(x.bot.topics) > before)
    made = list(x.bot.topics)[-1]
    wait('its owner', lambda: cli(x.store, 'owner', f'{x.chat}:{made["message_thread_id"]}')['engine'] == 'new')
    wait('the daimon read that it was made', lambda: any(
        o['text'].startswith(f'[core] The topic "{name}" was created') and o['phase']['phase'] == 'answered' for o in x.observe()['originals']))
    return made['message_thread_id'], made


def ledger(x, thread):
    with contextlib.closing(rw.sqlite3.connect(x.store)) as db:
        return db.execute('SELECT count(*) FROM obligations WHERE executor = ?', (f'{x.chat}:{thread}',)).fetchone()[0]


def person_opens(x, thread, name):
    x.j.admit(None, topic=thread, message_fields={'forum_topic_created': {'name': name, 'icon_color': 7322096}})
    wait('the Topic belongs to the new core', lambda: cli(x.store, 'owner', f'{x.chat}:{thread}')['engine'] == 'new')


def ask(x, h, thread, answer, seconds=90, times=1):
    x.j.admit(f'A question [fixture:reply={answer}]', topic=thread)
    wait('the answer in the Topic', lambda: posts(x, thread, answer), seconds)
    # It answers before its script has seen for some seconds that it stays up.
    wait('it is recorded served', lambda: (h.record(f't{thread}') or {}).get('state') == 'served' and len(h.record(f't{thread}')['opened']) == times and h.running(f't{thread}'), 60)
    time.sleep(1)
    assert len(posts(x, thread, answer)) == 1


def o1():
    with host() as (x, h):
        program = h.releases / 'core-one/bin/daimon-reference-adapter'
        overheard(program)
        person_opens(x, 60, 'Garden')
        time.sleep(3)
        assert not h.record('t60'), 'nothing is started for a Topic nobody wrote in'
        ask(x, h, 60, 'the garden is open')
        r = h.record('t60')
        verdict = json.loads((h.state / 'daimon-t60/acceptance.verdict').read_text())
        entry = json.loads((h.state / 'daimon-t60/entry.json').read_text())
        status = json.loads((h.state / 'daimon-t60/ready.json').read_text())['status']
        with urllib.request.urlopen(f'http://{status}/v1/health', timeout=10) as answer:
            health = json.load(answer)
        lacks, switch = health.get('open_at_birth', {}), json.loads((h.state / 'daimon-t60/acceptance.json').read_text())['new_topic_door']
        assert health['new_topic_door'] == {'on': True, 'gateway': True, 'opener': True}, health['new_topic_door']
        assert {k: switch[k] for k in ('on', 'gateway', 'opener', 'born', 'asked')} == {**health['new_topic_door'], 'born': True, 'asked': True}, switch
        given = pathlib.Path(f'{program}.told').read_text()
        assert health['app_stream']['ok'] and 'app_stream' in entry, health
        # None once the release shows all that a Topic may use: then there is nothing to tell it.
        assert 'tg-topic-conversation' not in lacks and ('What this topic may not have yet' in given) == bool(lacks) and all(f'- {row}: ' in given for row in lacks), lacks
        # The judgement, and after it what the gate notes of a Topic: that nothing was used there yet, and the switch. No complaint.
        judged, end = json.JSONDecoder().raw_decode(verdict['said'])
        notes = [line for line in verdict['said'][end:].splitlines() if line]
        assert set(judged['open_at_birth']) <= set(lacks) and len(notes) == 2 and 'no use in the store' in notes[0] and 'topics created from it' in notes[1], verdict
        counts = {'opened': len(r['opened']), 'tries': r['tries'], 'gate': h.judged(), 'verdict': verdict['passed'],
                  'report_kept': (h.state / 'daimon-t60/acceptance.json').exists(), 'said_besides': len(posts(x, 60)) - 1,
                  'alerts': h.told(), 'name': entry['conversation']['name'], 'model_left': 'daimon-model' in json.dumps(entry),
                  'enabled': (h.home / 'units/daimon-t60.enabled').exists(), 'old_engine_sent_it': sum('the garden is open' in str(r) for r in x.j.rpc)}
        assert counts == {'opened': 1, 'tries': 0, 'gate': ['t60'], 'verdict': True, 'report_kept': True, 'said_besides': 0,
                          'alerts': [], 'name': 'Garden', 'model_left': False, 'enabled': True, 'old_engine_sent_it': 0}, counts
        report('O1 a person opens a Topic, writes and is answered', counts)


def o2():
    with host() as (x, h):
        h.configure(memory_gb=10 ** 6)  # until it was asked: the sender is told before it opens
        answered = lambda: [(c.get('commission') or {}).get('state') for c in x.observe()['consultations']]  # noqa: E731
        first, _ = room(x, 'Studio')
        x.say('Go on [fixture:consult=Studio]')
        wait('its question', answered, 30)
        wait('it waits in the ledger, and nowhere else', lambda: ledger(x, first) and not cli(x.store, 'waiting'), 30)
        wait('the Topic says why it waits', lambda: posts(x, first, 'Todavía no puedo abrirlo'), 30)
        h.configure()
        wait('the answer of the first', lambda: answered()[0] in ('answered', 'done'), 90)
        wait('the first alert closed', lambda: len(h.told()) == 2, 60)
        h.configure(memory_gb=10 ** 6)
        thread, _ = room(x, 'Workshop')
        wait('the old engine knows it', lambda: x.j.row('SELECT 1 FROM sessions WHERE thread_id=?', (thread,)))
        parent = x.j.instructions(7)[0][0]
        ok, result = x.j.tool(7, 'session_request', {'parent_instruction': parent, 'request_id': 'first-work', 'selector': 'Workshop',
                                                     'text': 'Work for the new room. [fixture:reply=the room worked,declare=complete]'})
        assert ok, result
        x.j.answer(7, 'Alpha waits for the room.')
        wait('the Topic says why it waits', lambda: posts(x, thread, 'Todavía no puedo abrirlo'), 30)
        waits = result['request']
        h.configure()
        wait('the answer came back', lambda: x.old_read('the room worked') >= 1, 120)
        wait('the alert closed', lambda: len(h.told()) == 4, 60)
        time.sleep(2)
        mine = [e for e in x.events(x.alpha) if e['obligation']['id'] == waits['id']]
        counts = {'sender_told': result['new_engine']['next'], 'answers': x.old_read('the room worked'),
                  'events': [e['kind'] for e in mine], 'opened': len(h.record(f't{thread}')['opened']), 'alerts': [a[2] for a in h.told()]}
        assert counts['answers'] == 1 and counts['events'] == ['completed'] and counts['opened'] == 1, counts
        assert counts['alerts'] == ['open', 'resolved'] * 2 and 'kept and sent again by itself' in counts['sender_told'], counts
        # A person writes there too.
        ask(x, h, thread, 'the room talks')
        report('O2 a daimon creates a Topic and it is given work at once', counts)


def o3():
    with host() as (x, h):
        person_opens(x, 60, 'First')
        ask(x, h, 60, 'the first answers')
        h.configure(memory_gb=10 ** 6)
        person_opens(x, 61, 'Second')
        x.j.admit('Another question [fixture:reply=the second answers]', topic=61)
        [said] = wait('the reason in the Topic', lambda: posts(x, 61), 30)
        time.sleep(4)
        held = {'said': len(posts(x, 61)), 'alerts': h.told(), 'gate_asked': len(h.judged())}
        assert held == {'said': 1, 'alerts': [('dispatch_unresolved', 1, 'open')], 'gate_asked': 1}, held
        assert 'no le queda memoria para otro Topic' in said and 'no need to repeat it' in said, said
        h.configure()
        wait('it opened and answered', lambda: posts(x, 61, 'the second answers'), 90)
        wait('the alert closed', lambda: len(h.told()) == 2, 60)
        counts = {**held, 'later': len(posts(x, 61, 'the second answers')), 'alerts_after': h.told()}
        assert counts['later'] == 1 and counts['alerts_after'][1] == ('dispatch_unresolved', 2, 'resolved'), counts
        report('O3 a limit holds one: said once, and it opens when there is room', counts)


def o4():
    with host() as (x, h):
        broken = h.releases / 'core-one/scripts/telegram_relay.py'
        broken.unlink()
        broken.write_text('raise SystemExit(1)\n')
        person_opens(x, 60, 'Garden')
        x.j.admit('A question [fixture:reply=late but here]', topic=60)
        [said] = wait('the reason in the Topic', lambda: posts(x, 60), 300)
        time.sleep(4)
        left = cli(x.store, 'waiting')
        held = {'said': len(posts(x, 60)), 'alerts': h.told(), 'tries': h.record('t60')['tries'], 'waits': [w['items'] for w in left],
                'units_left': sorted(p.name for p in h.units.glob('daimon-t60*')), 'running': h.running('t60')}
        assert held == {'said': 1, 'alerts': [('service_unavailable', 1, 'open')], 'tries': 2, 'waits': [1], 'units_left': [],
                        'running': False}, held
        assert 'no pudo abrirse' in said, said
        h.used('core-two')
        assert h.do('retry', 't60').returncode == 0, h.said[-1]
        wait('it opened and answered', lambda: posts(x, 60, 'late but here'), 90)
        wait('the alert closed', lambda: len(h.told()) == 2, 60)
        time.sleep(1)
        counts = {**held, 'answers': len(posts(x, 60, 'late but here')), 'release': h.release_of('t60')}
        assert counts['answers'] == 1 and counts['release'] == ['core-two'] * 3, counts
        report('O4 it does not open twice: told, kept, and opened by hand', counts)


def o5():
    with host() as (x, h):
        person_opens(x, 60, 'Garden')
        ask(x, h, 60, 'the first time')
        h.configure(idle_days=0)
        time.sleep(3)  # a tick that began before reads no new setting
        (h.state / 'daimon-open-topic/looked').unlink()
        # Its close looks several times that it is idle: 45 seconds with a third of a CPU, over two minutes with a tenth.
        wait('it is stopped', lambda: not h.running('t60') and not (h.home / 'units/daimon-t60.enabled').exists(), 400)
        assert not h.running('t60-relay')
        h.configure()
        time.sleep(3)
        assert not h.running('t60'), 'nothing waits for it: it stays stopped'
        # On the release of then, with a copy of what the one before wrote. The
        # backups of before are left as they are.
        h.used('core-two')
        at = h.state / 'daimon-t60'
        (at / 'backup-202612010000-core-x/workspace').mkdir(parents=True)
        (at / 'core/workspace/mine').write_text('its own work')
        ask(x, h, 60, 'the second time', times=2)
        kept = [len(list(at.glob('backup-*'))), [p.name for p in at.glob('before/*')], sorted({'core.sqlite', 'workspace'} & {p.name for p in at.glob('before/*/*')}), (at / 'core/workspace/mine').exists()]
        with contextlib.closing(rw.sqlite3.connect(h.state / 'daimon-t60/core/core.sqlite')) as db:
            [originals] = db.execute("SELECT count(*) FROM docs WHERE kind = 'original'").fetchone()
        besides = len(posts(x, 60)) - 2
        # What it keeps unsent after a Stop never makes it stop and start, time after time.
        x.j.admit('/stop', topic=60)
        time.sleep(2)
        x.j.admit('Kept for later', topic=60)
        wait('it is kept', lambda: owed(h.state / 'daimon-t60/core/core.sqlite')['not_taken'], 30)
        pid = (h.home / 'units/daimon-t60').read_text()
        closed = h.do('close', 't60')
        counts = {'kept_and_left_alone': [closed.returncode, (h.home / 'units/daimon-t60').read_text() == pid and h.running('t60')],
                  'opened': len(h.record('t60')['opened']), 'originals': originals, 'said_besides': besides, 'alerts': h.told(),
                  'kept': kept}
        assert counts == {'kept_and_left_alone': [3, True], 'opened': 2, 'originals': 2, 'said_besides': 0, 'alerts': [], 'kept': [1, ['core-one'], ['core.sqlite'], True]}, counts
        report('O5 one nobody uses is stopped, and opens again with the next message', counts)


def o6():
    with host(on=False) as (x, h):
        x.j.admit(None, topic=60, message_fields={'forum_topic_created': {'name': 'Garden', 'icon_color': 7322096}})
        x.j.admit('A question of always', topic=60)
        served = lambda: [t for t, in x.j.row('SELECT codex_thread_id FROM sessions WHERE thread_id=60') if t and x.old_read('A question of always', t)]  # noqa: E731
        wait('the old engine serves it', served, 30)
        thread, _ = room(x, 'Workshop')
        time.sleep(2)
        ok, refused = x.j.tool(7, 'session_request', {'parent_instruction': x.j.instructions(7)[0][0], 'request_id': 'first-work',
                                                      'selector': 'Workshop', 'text': 'Work for the new room.'})
        with urllib.request.urlopen(f'{x.status}/v1/health', timeout=10) as answer:
            health = json.load(answer)
            told_lacks, switch = 'open_at_birth' in health, health['new_topic_door']
        given = {text for line in (h.home / 'adapter.told').read_text().splitlines() for text in identities(json.loads(line))}
        same = given == {'I am the daimon of this test.\n\n' + (REPO / 'adapters/roles/topic.md').read_text().rstrip()}
        x.say('Go on [fixture:consult=Workshop]')
        [asked] = wait('its question', lambda: x.observe()['consultations'], 30)
        state = lambda: x.observe()['consultations'][0]  # noqa: E731
        wait('it is declined', lambda: (state().get('commission') or {}).get('state') == 'declined', 30)
        notice = [o['text'] for o in x.originals() if 'No topic is named "Workshop". Nothing was sent.' in o.get('text', '')]
        with contextlib.closing(rw.sqlite3.connect(x.store)) as db:
            [names] = db.execute('SELECT count(*) FROM conversations WHERE id = ?', (f'{x.chat}:{thread}',)).fetchone()
        counts = {'owner': cli(x.store, 'owner', f'{x.chat}:60')['engine'], 'opened': h.record('t60'), 'tick': sorted({s.split(':')[0] for s in h.said}),
                  'old_asks': {k: refused.get(k) for k in ('kind', 'admitted', 'candidates', 'reason')}, 'new_asks': len(notice) == 1, 'ledger': ledger(x, thread),
                  'named': names, 'said_in_it': posts(x, thread), 'told_as_always': same, 'health_lists_lacks': told_lacks, 'switch': switch['on'] or switch['gateway']}
        assert counts == {'told_as_always': True, 'health_lists_lacks': False, 'switch': False, 'owner': 'old', 'opened': None, 'tick': ['off'], 'new_asks': True, 'ledger': 0, 'named': 0,
                          'said_in_it': [], 'old_asks': {'kind': 'clarification_required', 'admitted': False, 'candidates': [], 'reason': None}}, counts
        report('O6 with the switch off nothing changes', counts)


def o7():
    with host() as (x, h):
        program = h.releases / 'core-one/bin/daimon-reference-adapter'
        program.unlink()
        program.write_text('#!/bin/sh\ncase "$*" in *--check-config*) exit 0;; esac\nexit 1\n')
        program.chmod(0o755)
        person_opens(x, 60, 'Garden')
        x.j.admit('A question [fixture:reply=late but here]', topic=60)
        wait('it was tried', lambda: (h.record('t60') or {}).get('tries') == 1 and h.said, 180)
        [said] = wait('the person is told', lambda: posts(x, 60, 'no pudo abrirse'), 360)
        time.sleep(4)
        held = {'waits_in_the_queue': len(cli(x.store, 'waiting')), 'state': h.record('t60')['state'], 'tries': h.record('t60')['tries'],
                'alerts': h.told(), 'told': len(posts(x, 60, 'no pudo abrirse')), 'units_left': sorted(p.name for p in h.units.glob('daimon-t60*'))}
        assert held == {'waits_in_the_queue': 0, 'state': 'failed', 'tries': 2, 'alerts': [('service_unavailable', 1, 'open')], 'told': 1, 'units_left': []}, held
        h.used('core-two')
        assert h.do('retry', 't60').returncode == 0, h.said[-1]
        wait('it opened and answered', lambda: posts(x, 60, 'late but here'), 120)
        wait('the alert closed', lambda: len(h.told()) == 2, 60)
        assert not h.of_entries, h.of_entries  # one that is tried ends before it has one of its own
        counts = {**held, 'answers': len(posts(x, 60, 'late but here')), 'after': h.record('t60')['state'], 'alerts_after': h.told()[1:],
                  'of_its_entry': sorted(set(h.of_entries.values()))}
        assert counts['answers'] == 1 and counts['after'] == 'served' and counts['alerts_after'] == [('service_unavailable', 2, 'resolved')], counts
        report('O7 its harness does not stay up: tried again, told, and served by hand', counts)


def o8():
    out = {}
    for case, broke in (('half its files', lambda h: (h.units / 'daimon-t60.service').exists()), ('its entry runs', lambda h: h.running('t60'))):
        with host() as (x, h):
            person_opens(x, 60, 'Garden')
            h.slow('mv', '0.4') if case == 'half its files' else None
            x.j.admit('A question [fixture:reply=after all]', topic=60)
            wait(case, lambda: broke(h), 60)
            h.crash(units=case == 'half its files')
            before = h.record('t60')
            h.slow('mv', None)
            h.over.clear()
            h.start_timer()
            wait('it is answered', lambda: posts(x, 60, 'after all'), 120)
            wait('it is recorded served', lambda: h.record('t60')['state'] == 'served', 60)
            time.sleep(1)
            counts = {'cut': [before['state'], before['tries']], 'answers': len(posts(x, 60, 'after all')), 'opened': len(h.record('t60')['opened']),
                      'enabled': (h.home / 'units/daimon-t60.enabled').exists(), 'alerts': h.told()}
            assert counts == {'cut': ['opening', 1], 'answers': 1, 'opened': 1, 'enabled': True, 'alerts': []}, (case, counts)
            out[case] = counts
    report('O8 the host stops in the middle of an opening: the next tick goes on', out)


def crossed(h, name, release):
    """Whether the Topic runs that release, and it has opened there."""
    with contextlib.suppress(OSError, ValueError, IndexError, TypeError):
        return json.loads((h.state / f'daimon-{name}/release.json').read_text()).get('opened') == release and h.release_of(name) == [release] * 3


def o9():
    with host() as (x, h):
        person_opens(x, 60, 'Garden')
        ask(x, h, 60, 'the first time')
        at = h.state / 'daimon-t60'
        # A full disk: it goes on in the release it had, and no copy counts that is not whole.
        h.slow('cp', 'fail')
        h.used('core-two')
        wait('it goes on in the one before', lambda: (h.health('t60') or {}).get('release', {}).get('did_not_open'), 60)
        after = {'release': h.release_of('t60'), 'backups': len(list(at.glob('before/*')))}
        assert after == {'release': ['core-one'] * 3, 'backups': 0}, after
        h.used('core-one')
        out = {'full_disk': after}
        for way, release in (('upgrade', 'core-two'), ('back', 'core-one')):
            h.slow('cp', '8')
            h.used(release)
            wait('it is stopped, and copied', lambda: list(at.glob('copying-*')), 60)
            x.j.admit(f'A question [fixture:reply=after the {way}]', topic=60)
            wait('it waits', lambda: cli(x.store, 'waiting'), 10)
            time.sleep(4)
            early = len(posts(x, 60, f'after the {way}'))
            h.slow('cp', None)
            wait('it is answered', lambda: posts(x, 60, f'after the {way}'), 60)
            wait('it runs the other', lambda: crossed(h, 't60', release), 60)
            time.sleep(3)
            out[way] = {'answered_in_the_middle': early, 'answers': len(posts(x, 60, f'after the {way}')), 'opened': len(h.record('t60')['opened'])}
            assert out[way] == {'answered_in_the_middle': 0, 'answers': 1, 'opened': 1}, out[way]
        assert not h.told() and sorted(p.name for p in at.glob('before/*')) == ['core-two'], h.told()  # the last one alone
        report('O9 an upgrade, a way back and an opening never cross, and a failed copy changes nothing', out)


def o10():
    with host() as (x, h):
        person_opens(x, 60, 'Garden')
        ask(x, h, 60, 'the first time')
        # Its entry is gone for good, with its relay up: what is written still opens it.
        h.systemctl('stop', 'daimon-t60')
        assert h.running('t60-relay')
        ask(x, h, 60, 'the second time', times=2)
        assert h.do('close', 't60').returncode == 0, h.said[-1]
        assert h.record('t60')['state'] == 'closed'
        # What it ran last says no to the release of now.
        h.instead('core-one', '[ "$1" = rollback-check ] && { echo \'{"ok": false, "blockers": ["a store of later"], "notes": []}\'; exit 1; }')
        h.used('core-two')
        ask(x, h, 60, 'the third time', times=3)
        refused = json.loads((h.state / 'daimon-t60/release.json').read_text())['refused']
        counts = {'release': h.release_of('t60'), 'alerts': h.told(), 'why': 'a store of later' in refused['why']}
        assert counts == {'release': ['core-one'] * 3, 'alerts': [], 'why': True}, counts
        report('O10 one whose entry is gone opens again, and never on a release that cannot take its state', counts)


def o11():
    with host(accepted=False) as (x, h):
        x.j.admit(None, topic=60, message_fields={'forum_topic_created': {'name': 'Garden', 'icon_color': 7322096}})
        x.j.admit('A question of always', topic=60)
        served = lambda: [t for t, in x.j.row('SELECT codex_thread_id FROM sessions WHERE thread_id=60') if t and x.old_read('A question of always', t)]  # noqa: E731
        wait('the old engine serves it', served, 30)
        opened_by_person = cli(x.store, 'owner', f'{x.chat}:60')['engine']
        # A dormant one, given to the new core as if it had been born there.
        write(x, "INSERT INTO owners VALUES(?, 'new', 0, 0, 1)", f'{x.chat}:60')
        x.j.admit('A question after some months', topic=60)
        [said] = wait('the person is told', lambda: posts(x, 60, 'no pudo abrirse'), 120)
        verdict = json.loads((h.state / 'daimon-t60/acceptance.verdict').read_text())
        # One that moved, with its history here and no entry.
        write(x, "INSERT INTO owners VALUES(?, 'new', 1, 0, 1)", f'{x.chat}:61')
        x.j.admit('A question to one that moved', topic=61)
        wait('it is journaled', lambda: any(w['conversation'].endswith(':61') for w in cli(x.store, 'waiting')))
        time.sleep(4)
        own = pathlib.Path(h.state / 'daimon-t60/acceptance.json')
        report_of = json.loads(own.read_text())
        moved = h.home / 'moved.json'
        moved.write_text(json.dumps({**report_of, 'conversation': f'{x.chat}:61'}))
        refused = subprocess.run([FLAG, str(x.store), 'birth', f'{x.chat}:61', str(moved)], capture_output=True, text=True, timeout=20)
        counts = {'opened_by_person': opened_by_person, 'dormant': h.record('t60')['state'], 'ran': h.running('t60'), 'verdict': verdict['passed'],
                  'why': 'the old engine served it' in verdict['said'], 'moved_opened': h.record('t61'), 'moved_gate': refused.returncode,
                  'moved_why': 'was not born on the new core' in refused.stdout, 'kept': len([w for w in cli(x.store, 'waiting') if w['conversation'].endswith(':60')])}
        assert counts == {'opened_by_person': 'old', 'dormant': 'failed', 'ran': False, 'verdict': False, 'why': True, 'moved_opened': None,
                          'moved_gate': 1, 'moved_why': True, 'kept': 1}, (counts, verdict)
        report('O11 one that moved, and a dormant one, are never opened as if they were born here', counts)


def o12():
    with host() as (x, h):
        person_opens(x, 60, 'Garden')
        ask(x, h, 60, 'the first time')
        at = h.state / 'daimon-t60'
        ran = lambda: (h.home / 'units/daimon-t60').read_text()  # noqa: E731

        def seen():
            status = json.loads((at / 'ready.json').read_text())['status']
            with urllib.request.urlopen(f'http://{status}/v1/observe', timeout=10) as answer:
                return json.load(answer)
        at_work = lambda: any(t['state'] == 'running' for t in seen()['turns'])  # noqa: E731
        x.j.admit('Long work [fixture:slow=15000,reply=the long work is done]', topic=60)
        wait('the turn at work', at_work, 30)
        before = ran()
        h.used('core-two')
        looks = 0
        def still():
            with contextlib.suppress(OSError):  # it may leave the moment it ends
                return at_work()
        while still():
            held = ran() == before and h.running('t60')
            assert held or not still(), 'replaced with its turn at work'  # the turn may end during the look
            looks += 1
            time.sleep(0.5)
        wait('its answer', lambda: posts(x, 60, 'the long work is done'), 10)
        wait('it crossed', lambda: crossed(h, 't60', 'core-two'), 60)
        x.j.admit('And now [fixture:reply=the next release answers]', topic=60)
        wait('the next release serves', lambda: posts(x, 60, 'the next release answers'), 60)
        time.sleep(2)
        [original] = [o for o in seen()['originals'] if o['text'].startswith('Long work')]
        given = sum('Long work' in e['text'] for p in (at / 'core/adapter').glob('native-*.json') for e in json.loads(p.read_text())['history'])
        counts = {'answers': len(posts(x, 60, 'the long work is done')), 'given': given,
                  'attempts': len(original['attempts']), 'outcome': original['outcome'], 'cut': len(posts(x, 60, 'cannot confirm')),
                  'release': h.release_of('t60'), 'another_entry': ran() != before}
        assert looks > 10, f'it was looked at {looks} times while the turn was at work'
        assert counts == {'answers': 1, 'given': 1, 'attempts': 1, 'outcome': 'settled', 'cut': 0,
                          'release': ['core-two'] * 3, 'another_entry': True}, counts
        report('O12 a release is replaced with a turn at work: it waits, and the turn is answered once', counts)


def o13():
    sys.path.insert(0, str(REPO / 'scripts'))
    import old_engine_close as closing
    from old_engine_close_test import Host as Consoles
    with host() as (x, h):
        j = x.j
        person_opens(x, 60, 'Garden')
        ask(x, h, 60, 'open before the switch')
        j.answer(7, 'The seeded work is done.')
        j.idle()
        [(alpha,)] = j.row('SELECT id FROM sessions WHERE thread_id=7')
        consoles = Consoles(x.root / 'consoles')
        state = consoles.state(str(alpha))
        state.mkdir(parents=True)
        transcript = x.root / 'native-alpha.jsonl'
        transcript.write_text(json.dumps({'type': 'user', 'sessionId': 'native-alpha'}) + '\n')
        (x.root / 'native-alpha' / 'subagents').mkdir(parents=True)
        (state / 'native-session').write_text('native-alpha')
        (state / 'transcript-path').write_text(str(transcript))
        consoles.live.append(str(alpha))

        def close(record):
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                code = closing.main(['close', str(j.config), '--consoles', '1', '--goals', '0', '--record', str(x.root / record)], consoles)
            return code, json.loads(out.getvalue())
        early, refused = close('early.json')
        assert early == 1 and 'old_engine_off' in refused['error'] and consoles.live, refused

        # One stop of the Gateway: the general is the new core's, and the switch.
        j.stop()
        general = f'{x.chat}:1'
        assert cli(x.store, 'assign', general, 'new')['engine'] == 'new'
        door = x.root / 'general-door' / 'door.sock'
        door.parent.mkdir(mode=0o700)
        text = j.config.read_text()
        assert text.count('cross_engine = true\n') == 1 and text.count('doors = { ') == 1
        j.config.write_text(text.replace('cross_engine = true\n', 'cross_engine = true\nold_engine_off = true\n')
                            .replace('doors = { ', f'doors = {{ "{general}" = "{door}", '))
        before = len(j.rpc)
        ready = x.root / 'general-ready.json'
        own = {k: v for k, v in x.config.items() if k != 'control_secret'}
        (x.root / 'general.json').write_text(json.dumps({
            **own, 'dir': str(x.root / 'general'), 'door': str(door), 'ready_file': str(ready), 'role': {'name': 'general'},
            'conversation': {'id': general, 'name': 'Integradora', 'harness': 'reference'}}))
        entry = x.spawn(x.root / 'general.json')
        try:
            wait('the general is served', lambda: entry.poll() is None and ready.exists() and ready.read_text().strip(), 30)
            j.start()
            j.wait_control_socket(j.socket)
            code, closed = close('closed.json')
            assert code == 0 and not consoles.live, closed

            j.admit('Who is there? [fixture:reply=the general is here]', topic=1)
            wait('the general answers', lambda: posts(x, 1, 'the general is here'), 60)
            j.admit('Water the beds [fixture:consult=Garden,hand_over]', topic=1)
            wait('the Topic is given it', lambda: posts(x, 60, 'Request from #Integradora'), 60)
            wait('and the general its answer', lambda: posts(x, 1, 'Garden'), 60)
            j.admit('And you? [fixture:reply=still here]', topic=60)
            wait('the Topic opened before answers', lambda: posts(x, 60, 'still here'), 60)
            person_opens(x, 61, 'Orchard')
            ask(x, h, 61, 'open after the switch')
            j.admit('Is Alpha there?', topic=7)
            kept = lambda: [m for m, _ in list(j.messages) if m.get('message_thread_id') == 7 and 'nothing is working on it yet' in m.get('text', '')]  # noqa: E731
            wait('it is told that it waits', kept, 30)
            time.sleep(3)
            with j.lock:
                native = [r['method'] for r in j.rpc[before:] if r.get('method') in ('turn/start', 'turn/startBoundedIfIdle', 'turn/steer', 'review/start')]
            counts = {'consoles_closed': closed['consoles_closed'], 'refused_before': early, 'kept_and_told': len(kept()),
                      'waits': len([e for e in cli(x.store, 'journal', x.alpha) if 'Is Alpha there?' in json.dumps(e)]),
                      'native_turns': len(native)}
            assert counts['consoles_closed'] == 1 and counts['kept_and_told'] == counts['waits'] == 1 and not native, counts
        finally:
            entry.terminate()
            entry.wait(30)
        report('O13 the old engine is switched off: the general moves with the switch, Topics open and answer, its consoles close', counts)


def o14():
    with host() as (x, h):
        j = x.j
        # The owner's choice for new Topics, another harness than the model's.
        j.stop()
        h.over.set()
        h.timer.join()
        j.config.write_text(host_entry.new_topics_on_other(j.config.read_text()))
        j.start()
        j.wait_control_socket(j.socket)
        # One tick with the model still of the other harness: it is said. Then the host's model is one of the owner's harness.
        h.do('tick')
        wait('it is said', lambda: any(code == 'service_unavailable' and state == 'open' for code, _, state in h.told()), 30)
        h.entry['conversation']['harness'] = host_entry.OTHER
        h.model()
        h.over.clear()
        h.start_timer()
        wait('and that both agree', lambda: h.told()[-1][2] == 'resolved', 30)

        before = len(x.bot.topics)
        j.admit('/new_topic Intruder', topic=8, message_fields={'from': {'id': 999, 'is_bot': False, 'first_name': 'Other'}})
        typed = j.admit('/new_topic Harbour', topic=8)
        wait('the Topic', lambda: len(x.bot.topics) > before)
        wait('it is said where it was asked', lambda: posts(x, 8, 'Creating the topic "Harbour"'))
        harbour = list(x.bot.topics)[-1]
        assert harbour['name'] == 'Harbour', harbour
        with j.lock:  # Telegram gives the same update again
            j.updates.append({'update_id': typed, 'message': {'message_id': typed, 'message_thread_id': 8, 'text': '/new_topic Harbour', 'chat': {'id': 100, 'type': 'private'},
                                                              'from': {'id': 100, 'is_bot': False, 'first_name': 'Fixture'}}})
        wait('its owner', lambda: cli(x.store, 'owner', f'{x.chat}:{harbour["message_thread_id"]}')['engine'] == 'new')
        quay, made = room(x, 'Quay')
        seen = {}
        for thread, name in ((harbour['message_thread_id'], 'Harbour'), (quay, 'Quay')):
            ask(x, h, thread, f'{name} answers')
            at = h.state / f'daimon-t{thread}'
            entry = json.loads((at / 'entry.json').read_text())
            status = json.loads((at / 'ready.json').read_text())['status']
            with urllib.request.urlopen(f'http://{status}/v1/observe', timeout=10) as answer:
                [mine] = json.load(answer)['conversations']
            assert (mine['id'], mine['harness'], entry['conversation']) == (
                f'{x.chat}:{thread}', host_entry.OTHER, {'id': f'{x.chat}:{thread}', 'name': name, 'harness': host_entry.OTHER}), (mine, entry['conversation'])
            assert (at / 'core/workspace').is_dir()
            seen[name] = mine['native_session']
        [asking] = x.observe()['conversations']
        time.sleep(2)
        counts = {'made': [t['name'] for t in list(x.bot.topics)[before:]], 'sessions': len({asking['native_session'], *seen.values()} - {None}),
                  'gate': len(h.judged()), 'said': len(posts(x, 8, 'Creating the topic'))}
        assert counts['made'] == ['Harbour', 'Quay'] and counts['sessions'] == 3 and counts['gate'] == 2 and counts['said'] == 1, counts
        report('O14 /new_topic and a daimon each create one Topic, with its own session and folder, on the harness the owner gives', counts)


def sql_read(path, text):
    with contextlib.closing(sqlite3.connect(path, timeout=10)) as db:
        return db.execute(text).fetchall()


def sleeps(x, off=True, more=''):
    """The old engine is switched off: its Topics sleep. Or on again."""
    lines = ['cross_engine = true\n', 'cross_engine = true\nold_engine_off = true\n']
    x.j.stop()
    text = x.j.config.read_text()
    assert text.count(lines[not off]) == 1
    x.j.config.write_text(text.replace(*lines[::1 if off else -1]) + more)
    x.j.start()
    x.j.wait_control_socket(x.j.socket)
    with x.j.lock:
        return len(x.j.rpc)


def turns(x, since):
    """The turns that the old engine started since."""
    with x.j.lock:
        return sum(r.get('method') in ('turn/start', 'turn/startBoundedIfIdle', 'turn/steer', 'review/start') for r in x.j.rpc[since:])


def gateway(x, thread, words):
    """What the old engine's Gateway said there."""
    return [m['text'] for m, _ in list(x.j.messages) if m.get('message_thread_id') == thread and words in m.get('text', '')]


def sql_write(path, text):
    with contextlib.closing(sqlite3.connect(path, timeout=20)) as db, db:
        return db.execute(text).rowcount


def untaken(x, thread):
    return [d for d, in sql_read(x.store, f"SELECT dedup FROM journal WHERE conversation='{x.chat}:{thread}' AND taken_by IS NULL")]


def gateway_alerts(x):
    """The Gateway's own alerts, as its service takes them: (its configuration, those of Topics that do not open, the file)."""
    took, adapter = x.root / 'gateway-alerts.jsonl', x.root / 'gateway_alerts.py'
    # The service's own check of what it is given: one that it refuses, retained before, does not hold the ones behind it.
    adapter.write_text(f'import json, sys\nsys.path.append({str(REPO / "dashboard")!r})\nfrom alerts_contract import validate\np = json.loads(sys.stdin.read())\n'
                       'try:\n    validate(p, "IncidentInput")\nexcept Exception:\n    open(sys.argv[1] + ".refused", "a").write(p["incident_id"] + "\\n")\n    sys.exit(1)\n'
                       'open(sys.argv[1], "a").write(json.dumps(p) + "\\n")\n'
                       'print(json.dumps({"schema": "daimon-alerts/v1", **{k: p[k] for k in ("producer_id", "incident_id", "revision")}, "accepted_at": 1, "idempotent": False}))\n')

    def alerts():
        out = [json.loads(line) for line in took.read_text().splitlines()] if took.exists() else []
        for value in out:
            validate(value, 'IncidentInput')
        return [(v['revision'], v['processing_state']) for v in out if v['phase'] == 'topics_not_opened']
    more = (f'\n[goal_recovery]\ninterval_seconds = 5\n[goal_recovery.alerts]\ncommand = {json.dumps([sys.executable, "-I", str(adapter), str(took)])}\n'
            'human_id = 100\nproducer_id = "gateway-journey"\nreceiving_scope = "fictional-human"\nresource_ref = "fictional-topics"\n')
    return more, alerts, took


def commissions(x, h, *asked):
    """#Rewrite commissions something to each (its name, the word of the commission), one after the other: what its core calls each one."""
    does, out = h.home / 'does', []
    for to, word in asked:
        (h.home / f'does-{word}').write_text(f'[fixture:reply=the {word} is done,declare=complete]')
        wait('#Rewrite is at rest', lambda: not any(t['state'] in ('preparing', 'running', 'recovering') for t in x.observe()['turns']), 60)
        # In a file that goes once it is read: a result comes back with what the person wrote since, and that would commission again.
        once = h.home / f'asks-{word}'
        once.write_text(f'[fixture:consult={to},consulted_script={does}-{word}]')
        x.say(f'See to the {word} [fixture:script={once}]')
        try:
            out.append(wait('it is commissioned', lambda: [c['id'] for c in x.observe()['consultations'] if f'See to the {word}' in c['question']], 60)[0])
        except AssertionError:
            print([i['text'][-600:] for r in x.native_records() for i in r['history'][-3:]], posts(x, 8)[-3:], file=sys.stderr)
            raise
        once.unlink()
    wait('the Gateway has them', lambda: all(obligation(x, c) for c in out), 60)
    return out


def obligation(x, commission):
    return sql_read(x.store, f"SELECT id, state FROM obligations WHERE json_extract(author, '$.consultation') = '{commission}'")


def events_of(x, commission):
    """All that was told of it, as it came: [(event, body)]."""
    [(id, _)] = obligation(x, commission)
    return [(e, json.loads(b)) for e, b in sql_read(x.store, f"SELECT event_id, body FROM obligation_events WHERE obligation = '{id}' ORDER BY emitted_at")]


def told(x, commission):
    """What whoever opens the Topics told of it: [(blocked, text)]."""
    return [(b.get('report') == {'state': 'blocked'}, b['text']) for e, b in events_of(x, commission) if ':opener:' in e]


def stands(x, commission):
    """Its state; a commission that nobody reported on yet has none written, and is asked."""
    return next((c.get('commission') or {'state': 'asked'})['state'] for c in x.observe()['consultations'] if c['id'] == commission)


def ran(h, thread, word):
    """How many times the Topic had it."""
    return len(notice(h, thread, f'See to the {word}'))


def notice(h, thread, needle='what you had asked of yourself'):
    return [t for t, in sql_read(h.state / f'daimon-t{thread}/core/core.sqlite', "SELECT json_extract(body, '$.text') FROM docs WHERE kind = 'original'") if needle in t]


def again(x):
    x.j.stop()
    x.j.start()
    x.j.wait_control_socket(x.j.socket)


def idle(x, h, *topics):
    """Topics of the new core, used and then closed as those that nobody uses; and the old engine is off."""
    more, alerts, _ = gateway_alerts(x)
    since = sleeps(x, more=more)
    for thread, name in topics:
        person_opens(x, thread, name)
        ask(x, h, thread, f'the word of {name} is tamarind')
    for thread, _ in topics:
        wait('it is closed', lambda t=thread: h.do('close', f't{t}').returncode == 0, 200)
        assert h.record(f't{thread}')['state'] == 'closed' and not h.running(f't{thread}')
    return since, alerts


def opener_stops(x, h):
    """Whoever opens the Topics looked an hour ago for the last time."""
    h.over.set()
    h.timer.join()
    assert sql_write(x.store, "UPDATE meta SET value = value - 3700000 WHERE key = 'opener_worked_at'") == 1


def opener_works(h):
    h.over.clear()
    h.start_timer()


def not_opened(x, thread):
    return len(gateway(x, thread, 'I could not open this Topic yet'))


def o15():
    with host() as (x, h):
        since, alerts = idle(x, h, (60, 'Garden'))
        opener_stops(x, h)
        x.j.admit('Which word? [fixture:reply=it was tamarind]', topic=60)
        wait('the Gateway says that nobody opens it', lambda: not_opened(x, 60), 150)
        wait('and raises an alert', alerts, 30)
        # Without its receipt, a restart sends the same one again.
        accepted = "SELECT 1 FROM goal_recovery_alert_outbox WHERE receipt IS NOT NULL AND json_extract(payload, '$.phase') = 'topics_not_opened'"
        wait('and keeps its receipt', lambda: sql_read(x.j.root / 'state.sqlite', accepted), 30)
        again(x)
        time.sleep(110)
        silent = {'told': not_opened(x, 60), 'alerts': alerts(), 'kept': len(untaken(x, 60))}
        assert silent == {'told': 1, 'alerts': [(1, 'open')], 'kept': 1}, silent
        opener_works(h)
        wait('it opens and answers', lambda: posts(x, 60, 'it was tamarind'), 300)
        wait('and the alert ends', lambda: alerts() == [(1, 'open'), (2, 'resolved')], 30)
        wait('it is closed', lambda: h.do('close', 't60').returncode == 0, 200)
        opener_stops(x, h)
        x.j.admit('And now? [fixture:reply=still here]', topic=60)
        wait('a second time it is said again', lambda: not_opened(x, 60) == 2, 150)
        opener_works(h)
        wait('and it answers', lambda: posts(x, 60, 'still here'), 300)
        wait('with its alert ended', lambda: [s for _, s in alerts()] == ['open', 'resolved'] * 2, 30)
        counts = {**silent, 'told': not_opened(x, 60), 'answers': [len(posts(x, 60, t)) for t in ('it was tamarind', 'still here')], 'old_turns': turns(x, since)}
        assert counts == {**silent, 'told': 2, 'answers': [1, 1], 'old_turns': 0}, counts
        report('O15 whoever opens the Topics stops: where its person waits the Gateway says it once, raises one alert, and it opens when that works again', counts)


def o16():
    with host() as (x, h):
        since, alerts = idle(x, h, (60, 'Garden'), (61, 'Orchard'))
        opener_stops(x, h)
        x.j.admit('Which word?', topic=60)
        x.j.admit('/stop', topic=60)
        x.j.admit('And what else?', topic=60)
        x.j.admit('Which word?', topic=61)
        wait('the other one is told', lambda: not_opened(x, 61), 150)
        wait('there is an alert', alerts, 30)
        time.sleep(15)
        one = {'told': [not_opened(x, 60), not_opened(x, 61)], 'alerts': alerts()}
        assert one == {'told': [0, 1], 'alerts': [(1, 'open')]}, one
        x.j.admit('/stop', topic=61)
        wait('both stopped, it ends', lambda: alerts()[1:] == [(2, 'resolved')], 60)
        time.sleep(15)
        ended_ = alerts()
        x.j.admit('/resume', topic=60)
        wait('one of them waits again, and so does the alert', lambda: len(alerts()) == 3, 150)
        time.sleep(8)
        counts = {'ended': ended_, 'alerts': [s for _, s in alerts()], 'told': [not_opened(x, 60), not_opened(x, 61)], 'old_turns': turns(x, since)}
        assert counts == {'ended': [(1, 'open'), (2, 'resolved')], 'alerts': ['open', 'resolved', 'open'], 'told': [1, 1], 'old_turns': 0}, counts
        report('O16 with nobody who opens them, one that its person stopped is neither told nor alerted until they resume', counts)


def o17():
    with host() as (x, h):
        threads = (60, 61, 62)
        since, _ = idle(x, h, *zip(threads, ('Garden', 'Orchard', 'Meadow')))
        opener_stops(x, h)
        told_, stopped = [], []
        stops = lambda t: sql_read(x.store, f"SELECT 1 FROM journal WHERE conversation = '{x.chat}:{t}' AND json_extract(payload, '$.x_control') IS NOT NULL")  # noqa: E731

        def reply(payload):
            if 'I could not open this Topic yet' in payload['text']:
                told_.append(payload['message_thread_id'])
                if len(told_) == 1:  # while the first is said, the next one is stopped by its person
                    stopped.append(next(t for t in threads if t != told_[0]))
                    x.j.admit('/stop', topic=stopped[0])
                    wait('the Stop is kept', lambda: stops(stopped[0]), 30)
        x.j.before_send_message_reply = reply
        for thread in threads:
            x.j.admit('Which word?', topic=thread)
        wait('they wait', lambda: all(untaken(x, t) for t in threads), 30)
        wait('two are told', lambda: len(told_) >= 2, 200)
        time.sleep(20)
        [last] = {*threads} - {told_[0], stopped[0]}
        counts = {'told': sorted(told_) == sorted([told_[0], last]), 'stopped': not_opened(x, stopped[0]), 'old_turns': turns(x, since)}
        assert counts == {'told': True, 'stopped': 0, 'old_turns': 0}, (counts, told_, stopped)
        report('O17 one that its person stops while another is told that nobody opens it is not told', counts)


def o18():
    with host() as (x, h):
        since, _ = idle(x, h, (60, 'Garden'), (61, 'Orchard'))
        h.over.set()
        h.timer.join()
        # Its harness does not stay up any more. Without its relay it would serve, as it opened here once.
        program = h.releases / 'core-one/bin/daimon-reference-adapter'
        whole = program.rename(program.with_suffix('.whole'))
        program.write_text('#!/bin/sh\ncase "$*" in *--check-config*) exit 0;; esac\nexit 1\n')
        program.chmod(0o755)
        roses, pears = commissions(x, h, ('Garden', 'roses'), ('Orchard', 'pears'))
        x.say(f'No need of commission {pears}, which is still open [fixture:report=declined:not needed]')
        wait('it is withdrawn', lambda: obligation(x, pears)[0][1] == 'withdrawn', 60)
        opener_works(h)
        wait('whoever asked is told', lambda: told(x, roses), 300)
        wait('it is blocked', lambda: stands(x, roses) == 'blocked', 60)
        again(x)
        time.sleep(15)
        held = {'told': [(blocked, 'did not open twice' in text, 'Your commission is kept' in text) for blocked, text in told(x, roses)], 'person': len(posts(x, 60, 'no pudo abrirse')),
                'alerts': h.told(), 'opened': [len(h.record(t)['opened']) for t in ('t60', 't61')]}
        assert held == {'told': [(True, True, True)], 'person': 1, 'alerts': [('service_unavailable', 1, 'open')], 'opened': [1, 1]}, held
        whole.replace(program)
        assert h.do('retry', 't60').returncode == 0, h.said[-1]
        wait('repaired, it is done', lambda: x.harness_read('the roses is done'), 300)
        wait('the alert ends', lambda: len(h.told()) == 2, 60)
        time.sleep(5)
        heard = ''.join(i['text'] for p in (h.state / 'daimon-t60/core/adapter').glob('native-*.json') for i in json.loads(p.read_text())['history'])
        counts = {**held, 'told': len(told(x, roses)), 'state': stands(x, roses), 'ran': ran(h, 60, 'roses'), 'history': 'the word of Garden' in heard, 'opened': [len(h.record(t)['opened']) for t in ('t60', 't61')],
                  'withdrawn': [h.record('t61')['state'], h.record('t61')['alert']], 'alerts': [s for *_, s in h.told()], 'old_turns': turns(x, since)}
        assert counts == {**held, 'told': 1, 'state': 'done', 'ran': 1, 'history': True, 'opened': [2, 1], 'withdrawn': ['closed', None], 'alerts': ['open', 'resolved'], 'old_turns': 0}, counts
        report('O18 a commission opens a closed Topic and that fails: whoever asked reads why, once, and repaired it is done once, with what was lived there', counts)


def o19():
    with host() as (x, h):
        since = sleeps(x)
        whole = h.entry
        h.entry = {k: v for k, v in whole.items() if k != 'app_stream'}  # after the report of the class, which stays valid
        h.model()
        person_opens(x, 62, 'Meadow')
        x.j.admit('Hello [fixture:reply=the meadow is here]', topic=62)
        shut = lambda: posts(x, 62, 'no pudo abrirse')  # noqa: E731
        wait('its person is told', shut, 300)
        [grass] = commissions(x, h, ('Meadow', 'grass'))
        wait('whoever asked reads that it is blocked', lambda: stands(x, grass) == 'blocked', 120)
        again(x)
        time.sleep(15)
        held = {'told': len(shut()), 'kept': len(untaken(x, 62)), 'alerts': h.told(), 'gate': json.loads((h.state / 'daimon-t62/acceptance.verdict').read_text())['passed'],
                'opened': len(h.record('t62')['opened']), 'asker': [(blocked, 'did not open twice' in text) for blocked, text in told(x, grass)]}
        assert held == {'told': 1, 'kept': 1, 'alerts': [('service_unavailable', 1, 'open')], 'gate': False, 'opened': 0, 'asker': [(True, True)]}, held
        h.entry = whole
        h.model()
        assert h.do('retry', 't62').returncode == 0, h.said[-1]
        wait('repaired, it opens and answers', lambda: posts(x, 62, 'the meadow is here'), 300)
        wait('the commission is done', lambda: x.harness_read('the grass is done'), 300)
        wait('the alert ends', lambda: len(h.told()) == 2, 60)
        time.sleep(5)
        counts = {**held, 'told': len(shut()), 'answers': len(posts(x, 62, 'the meadow is here')), 'ran': ran(h, 62, 'grass'), 'state': stands(x, grass), 'asker': len(told(x, grass)), 'old_turns': turns(x, since)}
        assert counts == {**held, 'answers': 1, 'ran': 1, 'state': 'done', 'asker': 1, 'old_turns': 0}, counts
        report('O19 a new Topic that the gate refuses: its person is told and what is commissioned to it is blocked with why; repaired, it answers and does it once', counts)


def kit(h):
    """The memory of this host, as far as who moves a Topic writes it and asks it. (where it is)"""
    there = h.home / 'kit'
    there.mkdir()
    (there / 'session_harvest.py').write_text(KIT)
    (there / 'sueno_watch.py').write_text("""import sys\nif sys.argv[1:] != ['rules']:\n    sys.exit(2)\nprint('{"asleep": "woke-by-turn/v1"}')\n""")
    (there / 'profile.json').write_text(json.dumps({'inventory': [{'kind': 'core-entries', 'owner': 'test-being', 'entries': [{'entry': '/x/entry.json', 'name': 'x', 'conversation': '100:1000'}]}],
                                                    'budget': {'initial_lookback_days': 30}}))
    (there / 'sueno.json').write_text(json.dumps({'runtime': str(there), 'profile': str(there / 'profile.json'), 'watch': {'entries': ['/x/entry.json']}}))
    return there


def remembers(x, h, **more):
    """That this host says where the memory of the being is, and the rest that it says with it."""
    there = kit(h)
    h.profile, h.sueno = there / 'profile.json', there / 'sueno.json'
    kind = h.entry['conversation']['harness']
    return {'allow': [], 'stay': [], 'models': {kind: 'model'}, 'transcripts': {kind: [str(there)]}, 'sueno': str(h.sueno), 'writes': 'the person of this test', 'repairs': x.rewrite, **more}


def by_name(x):
    """The Topics of the person can be asked by their name, as on a real host."""
    x.j.config.write_text(x.j.config.read_text().replace('[interaction]\n', '[interaction]\ndiscover_owned_sessions=true\n'))


def o20():
    with host(accepted=False) as (x, h):
        more, alerts, _ = gateway_alerts(x)
        by_name(x)
        since = sleeps(x, more=more)
        verdict = h.state / 'daimon-open-topic/common.verdict'
        wait('new Topics are not accepted', lambda: verdict.exists() and not json.loads(verdict.read_text())['passed'], 60)
        x.j.admit(None, topic=62, message_fields={'forum_topic_created': {'name': 'Meadow', 'icon_color': 7322096}})
        x.j.admit('Hello [fixture:reply=the meadow is here]', topic=62)
        shut = lambda: gateway(x, 62, 'I could not open this new Topic yet')  # noqa: E731
        wait('it is told that it could not open', shut, 30)
        x.j.admit('And the gate?', topic=62)
        [grass] = commissions(x, h, ('Meadow', 'grass'))
        wait('whoever asked reads that it waits', lambda: stands(x, grass) == 'blocked', 180)  # the Gateway gives the opener a minute and a half
        wait('there is an alert', alerts, 150)
        # Without its receipt, a restart sends the same one again.
        wait('it has its receipt', lambda: sql_read(x.j.root / 'state.sqlite', "SELECT 1 FROM goal_recovery_alert_outbox WHERE incident LIKE 'topics-not-opened-%' AND receipt IS NOT NULL"), 30)
        again(x)
        time.sleep(15)
        held = {'told': len(shut()), 'said': len(gateway(x, 62, '')), 'alerts': alerts(), 'kept': len(untaken(x, 62)), 'owner': cli(x.store, 'owner', f'{x.chat}:62')['engine'],
                'asker': [b for b, _ in told(x, grass)], 'opened': h.record('t62')}
        assert held == {'told': 1, 'said': 1, 'alerts': [(1, 'open')], 'kept': 2, 'owner': None, 'asker': [True], 'opened': None}, held
        h.configure(model='model')
        h.do('check')
        assert json.loads(verdict.read_text())['passed'], verdict.read_text()
        wait('it opens by itself and answers', lambda: posts(x, 62, 'the meadow is here'), 300)
        wait('the commission is done', lambda: x.harness_read('the grass is done'), 300)
        wait('the alert ends', lambda: alerts() == [(1, 'open'), (2, 'resolved')], 60)
        wait('its entry is recorded as served', lambda: h.record('t62').get('state') == 'served', 60)
        time.sleep(5)
        counts = {**held, 'told': len(shut()), 'alerts': alerts(), 'kept': len(untaken(x, 62)), 'owner': cli(x.store, 'owner', f'{x.chat}:62')['engine'], 'answers': len(posts(x, 62, 'the meadow is here')),
                  'gate': len(notice(h, 62, 'And the gate?')), 'ran': ran(h, 62, 'grass'), 'state': stands(x, grass), 'opened': len(h.record('t62')['opened']), 'old_turns': turns(x, since)}
        assert counts == {**held, 'alerts': [(1, 'open'), (2, 'resolved')], 'kept': 0, 'owner': 'new', 'answers': 1, 'gate': 1, 'ran': 1, 'state': 'done', 'opened': 1, 'old_turns': 0}, counts
        report('O20 a new Topic that the core does not take yet is held, told once and alerted, also after a restart, and opens by itself with all that waits', counts)


def heard(h, thread):
    """Everything that its harness was given, and what it answered."""
    return ''.join(i['text'] for p in (h.state / f'daimon-t{thread}/core/adapter').glob('native-*.json') for i in json.loads(p.read_text())['history'])


def o21():
    with host() as (x, h):
        since, _ = idle(x, h, (60, 'Garden'), (61, 'Orchard'))
        h.over.set()
        h.timer.join()
        asked = dict(zip((('roses', 60), ('pears', 61), ('hedge', 60)), commissions(x, h, ('Garden', 'roses'), ('Orchard', 'pears'), ('Garden', 'hedge'))))
        opener_works(h)
        for word, _ in asked:
            wait(f'#Rewrite reads that the {word} is done', lambda word=word: x.harness_read(f'the {word} is done'), 300)
        wait('each is known to be served', lambda: all(h.record(f't{t}')['state'] == 'served' for t in (60, 61)), 90)
        time.sleep(5)
        counts = {'ran': {w: ran(h, t, w) for w, t in asked}, 'state': [stands(x, c) for c in asked.values()], 'opened': [len(h.record(f't{t}')['opened']) for t in (60, 61)],
                  'history': [f'the word of {name} is tamarind' in heard(h, t) for t, name in ((60, 'Garden'), (61, 'Orchard'))], 'shut': [len(posts(x, t, 'I cannot open')) for t in (60, 61)], 'old_turns': turns(x, since), 'alerts': h.told()}
        assert counts == {'ran': dict.fromkeys(('roses', 'pears', 'hedge'), 1), 'state': ['done'] * 3, 'opened': [2, 2], 'history': [True] * 2, 'shut': [0, 0], 'old_turns': 0, 'alerts': []}, counts
        report('O21 a commission opens a closed Topic with what was lived there: it does it once and whoever asked has the result, with nobody writing', counts)


def o22():
    with host() as (x, h):
        since = sleeps(x)
        for thread, name in ((60, 'Garden'), (61, 'Orchard')):
            person_opens(x, thread, name)
            ask(x, h, thread, 'the word is tamarind')
            x.j.admit('/stop', topic=thread)
            wait('it is stopped', lambda t=thread: sql_read(h.state / f'daimon-t{t}/core/core.sqlite', "SELECT 1 FROM docs WHERE kind = 'conversation' AND json_extract(body, '$.stop') IS NOT NULL"), 30)
        wait('one of them is closed', lambda: h.do('close', 't60').returncode == 0, 200)
        x.say('See to the seeds [fixture:consult=Nursery]')
        wait('one that there is not is refused', lambda: x.harness_read('No topic is named "Nursery"'), 60)
        asked = dict(zip((('roses', 60), ('tulips', 60), ('pears', 61)), commissions(x, h, ('Garden', 'roses'), ('Garden', 'tulips'), ('Orchard', 'pears'))))
        for (word, _), c in asked.items():
            wait(f'#Rewrite reads that the {word} waits for a /resume', lambda c=c: stands(x, c) == 'blocked', 200)
        tulips = asked[('tulips', 60)]
        x.say(f'No need of commission {tulips}, which is still open [fixture:report=declined:not needed]')
        wait('it is withdrawn', lambda: obligation(x, tulips)[0][1] == 'withdrawn', 60)
        time.sleep(15)
        # It has them, and its harness was not given them.
        given = lambda: {w: f'See to the {w}' in heard(h, t) for w, t in asked}  # noqa: E731
        once = lambda: {w: [(b, 'until their /resume' in t) for b, t in told(x, c)] for (w, _), c in asked.items()}  # noqa: E731
        held = {'state': {w: stands(x, c) for (w, _), c in asked.items() if w != 'tulips'}, 'given': given(), 'opened': len(h.record('t60')['opened']), 'alerts': h.told()}
        for thread in (60, 61):
            x.j.admit('/resume', topic=thread)
        for word in ('roses', 'pears'):
            wait(f'after /resume the {word} are done', lambda word=word: x.harness_read(f'the {word} is done'), 300)
        time.sleep(8)
        counts = {**held, 'told': once(), 'after': {w: stands(x, c) for (w, _), c in asked.items() if w != 'tulips'}, 'given_after': given(), 'times': {w: heard(h, t).count(f'See to the {w}') for w, t in asked}, 'old_turns': turns(x, since)}
        both = lambda what: {'roses': what, 'pears': what}  # noqa: E731
        assert counts == {'state': both('blocked'), 'given': dict.fromkeys(('roses', 'tulips', 'pears'), False), 'opened': 2, 'alerts': [], 'told': dict.fromkeys(('roses', 'tulips', 'pears'), [(True, True)]),
                          'after': both('done'), 'given_after': {**both(True), 'tulips': False}, 'times': {**both(1), 'tulips': 0}, 'old_turns': 0}, counts
        report('O22 one that its person stopped does not do what is commissioned to it until their /resume: whoever asked reads that once, and it is done once; one withdrawn meanwhile leaves nothing', counts)


def o23():
    with host() as (x, h):
        since, _ = idle(x, h, (60, 'Garden'))
        h.configure(memory_gb=10 ** 6)
        time.sleep(3)
        [roses] = commissions(x, h, ('Garden', 'roses'))
        wait('there is no room', h.told, 60)
        x.say(f'No need of commission {roses}, which is still open [fixture:report=declined:not needed]')
        wait('it is withdrawn', lambda: obligation(x, roses)[0][1] == 'withdrawn', 60)
        h.configure()
        wait('the alert ends', lambda: [s for *_, s in h.told()] == ['open', 'resolved'], 60)
        time.sleep(8)
        counts = {'state': h.record('t60')['state'], 'opened': len(h.record('t60')['opened']), 'runs': h.running('t60')}
        assert counts == {'state': 'closed', 'opened': 1, 'runs': False}, counts
        # The next thing that comes opens it as ever.
        ask(x, h, 60, 'still tamarind', times=2)
        counts |= {'ran': ran(h, 60, 'roses'), 'old_turns': turns(x, since)}
        assert counts['ran'] == 0 and counts['old_turns'] == 0, counts
        report('O23 a commission that is withdrawn while its Topic waits for room opens nothing, and the alert ends', counts)


def o24():
    with host() as (x, h):
        by_name(x)
        h.configure(moves=remembers(x, h))
        since = sleeps(x, more=f'[engine_flag.goes_on]\n"{x.chat}:7" = "{x.chat}:61"\n')
        person_opens(x, 61, 'Orchard')
        wait('the store has the one that stays', lambda: sql_read(x.store, f"SELECT 1 FROM meta WHERE key = 'stays' AND value LIKE '%{x.chat}:7%'"), 60)
        nobody = lambda: gateway(x, 7, 'Nobody answers in this conversation any more')  # noqa: E731
        x.j.admit('Are you there?', topic=7)
        wait('its person is told', nobody, 60)
        x.j.admit('/stop', topic=7)
        wait('its Stop is answered', lambda: gateway(x, 7, 'Nothing is running here'), 60)
        ask(x, h, 61, 'the word is tamarind')
        x.j.admit('And now?', topic=7)
        wait('its person is told again', lambda: len(nobody()) == 2, 60)
        [roses] = commissions(x, h, ('Alpha', 'roses'))
        wait('the commission is blocked', lambda: stands(x, roses) == 'blocked', 300)
        time.sleep(15)
        why, everything = ' '.join(b['text'] for _, b in events_of(x, roses)), ' '.join(gateway(x, 7, ''))
        counts = {'told': len(nobody()), 'where': ['another of your conversations' in t for t in nobody()], 'named': [w for w in ('Orchard', f'{x.chat}:61', 'topic 61') if w in everything + why],
                  'promises': [w for w in ('I am opening', 'when it opens', 'moved by hand') if w in everything], 'opener': posts(x, 7), 'asked': 'obody answers' in why,
                  'kept': sql_read(x.store, f"SELECT count(*) FROM told WHERE conversation = '{x.chat}:7'"), 'waits': untaken(x, 7), 'alerts': h.told(), 'opened': h.record('t7'), 'old_turns': turns(x, since)}
        assert counts == {'told': 2, 'where': [True] * 2, 'named': [], 'promises': [], 'opener': [], 'asked': True, 'kept': [(3,)], 'waits': [], 'alerts': [], 'opened': None, 'old_turns': 0}, (counts, why, everything)
        report('O24 a conversation that stays as text says that nobody answers and names no other, and whoever commissions something to it reads so', counts)


def o25():
    with host() as (x, h):
        moves = remembers(x, h)
        h.configure(moves=moves)
        listed = lambda t: [f'daimon-t{t}/' in p.read_text() for p in (h.profile, h.sueno)]  # noqa: E731
        sleeps(x)
        person_opens(x, 60, 'Garden')
        time.sleep(3)
        assert listed(60) == [False, False], 'nobody lived anything there yet'
        ask(x, h, 60, 'the word is tamarind')
        wait('the memory asks it from its first day', lambda: listed(60) == [True, True], 60)
        # One that is not to be asked says why, and is not.
        h.configure(moves={**moves, 'not_harvested': {f'{x.chat}:61': 'its person asked for that'}})
        person_opens(x, 61, 'Orchard')
        ask(x, h, 61, 'this is not for the memory')
        time.sleep(8)
        # The sleep names the second one, as left out.
        counts = {'asked': [listed(60), listed(61)], 'why': 'its person asked for that' in h.sueno.read_text(), 'alerts': h.told()}
        assert counts == {'asked': [[True, True], [False, True]], 'why': True, 'alerts': []}, counts
        report('O25 a Topic that opened by itself is asked by the memory from its first day, and one that is not to be asked says why', counts)


def o26():
    with host() as (x, h):
        names = {60: 'Garden', 61: 'Orchard', 62: 'Meadow', 63: 'Hedge'}
        since = sleeps(x)
        for thread, name in names.items():
            person_opens(x, thread, name)
            ask(x, h, thread, f'the word of {name} is tamarind')
        h.over.set()
        h.timer.join()
        # They end, and what ran there last says no to the only release that opened: their starts ask again and again.
        h.instead('core-two', '[ "$1" = rollback-check ] && { echo \'{"ok": false, "blockers": ["a store of later"], "notes": []}\'; exit 1; }')
        for thread, said in ((60, {}), (61, {'no': 'queued'}), (62, {'no': 'unknown'})):
            path = h.state / f'daimon-t{thread}/release.json'
            path.write_text(json.dumps({**json.loads(path.read_text()), 'ran': 'core-two', 'said': said}))
            h.systemctl('restart', f'daimon-t{thread}')
            wait('its start says so', lambda p=path: (json.loads(p.read_text()).get('silent') or {}).get('told'), 60)
        h.systemctl('stop', 'daimon-t63')
        host_entry.private(h.state / 'daimon-t63/opening.json', json.dumps({**h.record('t63'), 'state': 'gone'}))
        first = commissions(x, h, *((name, f'{name.lower()}1') for name in names.values()))
        opener_works(h)
        for name, c in zip(names.values(), first):
            wait(f'whoever asked {name} reads that it is blocked', lambda c=c: stands(x, c) == 'blocked', 300)
        second = commissions(x, h, *((name, f'{name.lower()}2') for name in names.values()))
        for name, c in zip(names.values(), second):
            wait(f'and of what came later to {name}', lambda c=c: stands(x, c) == 'blocked', 120)
        time.sleep(15)
        why = lambda c: [(b, 'no release can take it' in t, 'does not exist any more' in t) for b, t in told(x, c)]  # noqa: E731
        silent = [json.loads((h.state / f'daimon-t{t}/release.json').read_text())['silent']['told'] for t in (60, 61, 62)]
        counts = {'silent': silent, 'told': [[why(c) for c in asked] for asked in (first, second)], 'person': [len(posts(x, t, 'ninguna versión')) + len(posts(x, t, 'no pudo abrirse')) + len(posts(x, t, 'todavía no responde')) for t in names],
                  'state': h.record('t63')['state'], 'old_turns': turns(x, since)}
        each = [[(True, True, False)]] * 3 + [[(True, False, True)]]
        assert counts == {'silent': [True, 'queued', 'unknown'], 'told': [each, each], 'person': [1, 0, 0, 0], 'state': 'gone', 'old_turns': 0}, counts
        report('O26 one that no release can take, or that does not exist any more: whoever asked it something reads that it is blocked and why, once, also later, whatever its person was told', counts)


def run_cases(cases, at_once):
    """Those that are asked for, or all, some at once: each has a host of its own, and most of its time is waiting."""
    os.environ['FIXTURE_SESSIONS'] = f'{os.getpid()}-'  # each case is a process that comes here
    def alone(name):
        done = subprocess.run([sys.executable, '-B', *sys.argv[:5], name], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        print(done.stdout, end='', flush=True)
        return done.returncode
    for name in sys.argv[5:]:
        cases[name]()
    if not sys.argv[5:]:
        with concurrent.futures.ThreadPoolExecutor(at_once) as pool:
            sys.exit(any(list(pool.map(alone, cases))))


CASES = {'O1': o1, 'O2': o2, 'O3': o3, 'O4': o4, 'O5': o5, 'O6': o6, 'O7': o7, 'O8': o8, 'O9': o9, 'O10': o10, 'O11': o11, 'O12': o12, 'O13': o13, 'O14': o14, 'O15': o15, 'O16': o16, 'O17': o17, 'O18': o18, 'O19': o19, 'O20': o20, 'O21': o21, 'O22': o22, 'O23': o23, 'O24': o24, 'O25': o25, 'O26': o26}

if __name__ == '__main__':
    run_cases(CASES, 3)
