#!/usr/bin/env python3
"""A Topic born on the new core opens by itself (#1778): the production
daimon-entry, the real old engine, relay, scripts/topic/open_topic.py and
scripts/topic/deploy-topic.sh, with a fake Bot API, a fake harness, and a fake
`systemctl` that runs the units' own commands. The only act on the host is the
timer's: `open_topic.py tick` every second.

Not real here, and said: the acceptance report (a development build has no
commit that passed its run) is a stub that answers yes or no, and so is
topic-unfinished.py, which reads the transcripts of real harnesses.

O1. a person opens a Topic and writes: they are answered in it.
O2. a daimon creates a Topic, and a conversation of the old engine passes it
    work at once, by its name: the sender is told that it waits, the Topic
    opens, and one answer comes back.
O3. a limit does not let one open: the person reads why in the Topic, once,
    with one alert; when there is room it opens, answers and closes the alert.
O4. it does not open twice: one sentence, one alert, nothing lost, no unit
    left and no third try; `retry`, by hand, opens it on the release of then.
O5. one that nobody uses is stopped and does not count; the next message opens
    it again, with its conversation, and its old backups share their files.
O6. with the switch off a Topic the person opens is the old engine's, as
    always, and the tick does nothing; a request to one a daimon created is
    refused, and the sender is told why.

usage: j_topic_open.py <daimon-entry> <daimon-reference-adapter> <telecodex> <daimon-engine-flag>
"""
import contextlib
import json
import os
import pathlib
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time

import j_rewrite_entry as rw
from j_rewrite_entry import ADAPTER, ENTRY, FLAG, Rig, cli, report, wait

REPO = pathlib.Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / 'dashboard'))
from alerts_contract import validate  # noqa: E402

SYSTEMCTL = r'''#!/usr/bin/env python3
"""systemctl --user, for the units of this test: it runs their ExecStart."""
import os, pathlib, re, shlex, signal, subprocess, sys, time
UNITS = pathlib.Path.home() / '.config/systemd/user'
RUN = pathlib.Path.home() / 'units'
RUN.mkdir(exist_ok=True)
opts = [a for a in sys.argv[1:] if a.startswith('-')]
args = [a for a in sys.argv[1:] if not a.startswith('-')]
if '-p' in opts:
    prop = args.pop(1)
verb, names = args[0], [a.removesuffix('.service') for a in args[1:]]

def pid(name):
    try:
        p = int((RUN / name).read_text())
        return p if pathlib.Path(f'/proc/{p}/stat').read_text().rsplit(')', 1)[1].split()[0] != 'Z' else 0
    except (OSError, ValueError):
        return 0

def start(name):
    if pid(name):
        return
    text = (UNITS / f'{name}.service').read_text().replace('%h', str(pathlib.Path.home()))
    env = dict(os.environ)
    for f in re.findall(r'(?m)^EnvironmentFile=(.*)$', text):
        env.update(line.split('=', 1) for line in pathlib.Path(f).read_text().split())
    command = re.sub(r'\$\{(\w+)\}', lambda m: env[m[1]], re.search(r'(?m)^ExecStart=(.*)$', text)[1])
    with open(RUN / f'{name}.log', 'ab') as log:
        p = subprocess.Popen(shlex.split(command), stdin=subprocess.DEVNULL, stdout=log, stderr=log, env=env, start_new_session=True)
    (RUN / name).write_text(str(p.pid))

if verb == 'start':
    for name in names:
        start(name)
elif verb == 'stop':
    for name in names:
        if p := pid(name):
            os.kill(p, signal.SIGTERM)
            for _ in range(100):
                if not pid(name):
                    break
                time.sleep(0.1)
elif verb in ('enable', 'disable'):
    for name in names:
        mark = RUN / f'{name}.enabled'
        mark.touch() if verb == 'enable' else mark.unlink(missing_ok=True)
elif verb == 'show':
    print({'MainPID': pid(names[0]), 'ActiveState': 'active' if pid(names[0]) else 'inactive'}[prop])
elif verb == 'cat':
    print((UNITS / f'{names[0]}.service').read_text())
elif verb == 'is-active':
    print('\n'.join('active' if pid(n) else 'inactive' for n in names))
elif verb == 'list-units':
    for unit in sorted(UNITS.glob(args[1])):
        if pid(unit.stem):
            print(f'{unit.name} loaded active running')
elif verb != 'daemon-reload':
    sys.exit(f'fake systemctl: {sys.argv[1:]}')
'''
ALERT = '''import json, pathlib, sys
value = json.load(sys.stdin)
with open(pathlib.Path(sys.argv[1]), 'a') as out:
    out.write(json.dumps(value) + '\\n')
print(json.dumps({'incident_id': value['incident_id']}))
'''
ACCEPT = '''import json, pathlib, sys
here = pathlib.Path(__file__).parent
with open(here / 'asked', 'a') as out:
    out.write(sys.argv[1] + '\\n')
pathlib.Path(sys.argv[sys.argv.index('--out') + 1]).write_text(json.dumps({'conversation': sys.argv[1]}))
'''


class Host:
    """This host's own part: releases, the model Topic, units, the timer."""

    def __init__(self, x, home):
        self.x, self.home, self.releases = x, home, x.root / 'releases'
        self.state = self.home / '.local/state'
        self.units = self.home / '.config/systemd/user'
        self.alerts = x.root / 'alerts.jsonl'
        tools = x.root / 'tools'
        for d in (self.state / 'daimon-model', self.units, self.home / '.config/daimon-core', self.releases, tools):
            d.mkdir(parents=True)
        for name, text in (('systemctl', SYSTEMCTL), ('alert.py', ALERT), ('accept.py', ACCEPT), ('unfinished.py', 'print(0)\n')):
            (tools / name).write_text(text)
        (tools / 'systemctl').chmod(0o755)
        self.release('core-one')
        self.release('core-two')
        token = self.home / 'bot.token'
        api, token_text = x.bot.api.rsplit('/bot', 1)
        token.write_text(token_text)
        self.env = {**os.environ, 'HOME': str(self.home), 'PATH': f'{tools}:{os.environ["PATH"]}',
                    'DAIMON_CORE_RELEASES': str(self.releases), 'DAIMON_TOPIC_UNFINISHED': str(tools / 'unfinished.py'),
                    'DAIMON_WAY_BACK_TMP': str(x.root)}
        s = self.state / 'daimon-model'
        self.entry = {
            'dir': str(s / 'core'),
            'adapter': {'program': str(self.releases / 'core-one/bin/daimon-reference-adapter'), 'profile': 'journey', 'args': []},
            'conversation': {'id': f'{x.chat}:77001', 'name': 'Model', 'harness': 'reference', 'seed_file': str(s / 'seed.md')},
            'flag_store': str(x.store), 'telegram': 'http://127.0.0.1:18801/bot', 'telegram_pacing_ms': 0, 'status': '127.0.0.1:18802',
            'ready_file': str(s / 'ready.json'), 'human': '100', 'being': 'test-being', 'embodiment': 'test-body',
            'core': {'turn_deadline_ms': 20000, 'interrupt_grace_ms': 500, 'retry_backoff_ms': 400},
            'cross_engine': False, 'ask_outside': True, 'door': str(s / 'door/door.sock'),
            'relay_secret': str(s / 'relay.secret'), 'control_secret': str(s / 'control.secret'),
            'alerts': {'command': [sys.executable, str(tools / 'alert.py'), str(self.alerts)], 'producer_id': 'daimon-journey',
                       'receiving_scope': 'body', 'resource_ref': 'daimon-journey'}}
        self.model('core-one')
        (self.units / 'daimon-model.service').write_text(f'''[Unit]
Description=Model on the new core
After=daimon-model-relay.service
ConditionPathExists={s}/entry.json

[Service]
WorkingDirectory=%h
ExecStart={self.releases}/core-one/bin/daimon-entry {s}/entry.json
Restart=on-failure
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
ExecStart={sys.executable} -B {self.releases}/core-one/scripts/telegram_relay.py --token-file {token} --api {api} --listen 127.0.0.1:18801 --chat {x.chat} --thread ${{THREAD}} --journal {x.store} --human 100 --secret-file {s}/relay.secret --log {s}/relay.log
Restart=on-failure

[Install]
WantedBy=default.target
''')
        self.conf = {'model': 'model', 'gateway': str(x.j.config), 'old_store': str(x.j.root / 'state.sqlite'), 'memory_gb': 0,
                     'disk_gb': 0, 'ports': [18840 + 10 * (os.getpid() % 200), 18849 + 10 * (os.getpid() % 200)], 'acceptance': [sys.executable, '-B', str(tools / 'accept.py')]}
        self.asked = tools / 'asked'
        self.over = threading.Event()
        self.timer = None
        self.said = []

    def release(self, name):
        (self.releases / name / 'scripts').mkdir(parents=True)
        (self.releases / name / 'bin').mkdir()
        for binary, to in (('daimon-entry', ENTRY), ('daimon-reference-adapter', ADAPTER), ('daimon-engine-flag', FLAG)):
            (self.releases / name / 'bin' / binary).symlink_to(to)
        shutil.copy(REPO / 'scripts/m5/telegram_relay.py', self.releases / name / 'scripts')

    def model(self, release):
        self.entry['adapter']['program'] = str(self.releases / release / 'bin/daimon-reference-adapter')
        (self.state / 'daimon-model/entry.json').write_text(json.dumps(self.entry))

    def configure(self, **change):
        path = self.home / '.config/daimon-core/open-topic.json'
        path.with_suffix('.new').write_text(json.dumps({**self.conf, **change}))
        path.with_suffix('.new').replace(path)

    def do(self, *args):
        done = subprocess.run([sys.executable, '-B', str(REPO / 'scripts/topic/open_topic.py'), *args], capture_output=True, text=True,
                              env=self.env, timeout=400)
        if done.stdout.strip() or done.returncode:
            self.said.append(done.stdout + done.stderr)
        return done

    def start_timer(self):
        def ticks():
            while not self.over.wait(1):
                self.do('tick')
        self.timer = threading.Thread(target=ticks)
        self.timer.start()

    def running(self, name):
        return self.systemctl('is-active', f'daimon-{name}').stdout.strip() == 'active'

    def systemctl(self, *args):
        return subprocess.run(['systemctl', '--user', *args], capture_output=True, text=True, env=self.env, timeout=30)

    def record(self, name):
        path = self.state / f'daimon-{name}/opening.json'
        return json.loads(path.read_text()) if path.exists() else None

    def told(self):
        """Every alert, each a valid one of the contract."""
        out = [json.loads(line) for line in self.alerts.read_text().splitlines()] if self.alerts.exists() else []
        for value in out:
            validate(value, 'IncidentInput')
        return [(v['problem_code'], v['revision'], v['processing_state']) for v in out]

    def close(self):
        self.over.set()
        if self.timer:
            self.timer.join()
        for path in (self.home / 'units').glob('*'):
            with contextlib.suppress(OSError, ValueError):
                os.killpg(int(path.read_text()), signal.SIGKILL)

    def tail(self):
        out = '\n'.join(self.said[-6:])
        for path in (self.home / 'units').glob('*.log'):
            out += f'\n--- {path.name}\n{path.read_text()[-1500:]}'
        return out


@contextlib.contextmanager
def host(on=True):
    # A short path of its own: the name of a socket has at most 107 bytes.
    short = tempfile.TemporaryDirectory(prefix='o-', dir='/tmp')
    home = pathlib.Path(short.name)
    x = Rig(True, door=True, settings={'ask_outside': True}, flag=lambda _: (
        f'new_topic_door = "{home}/.local/state/daimon-t{{thread}}/door/door.sock"\n' if on else ''))
    h = None
    try:
        h = Host(x, home)
        if on:
            h.configure()
        h.start_timer()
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


def posts(x, thread, needle=''):
    with x.bot.lock:
        return [m['text'] for m in x.bot.sent if m.get('message_thread_id') == thread and needle in m.get('text', '')]


def person_opens(x, thread, name):
    x.j.admit(None, topic=thread, message_fields={'forum_topic_created': {'name': name, 'icon_color': 7322096}})
    wait('the Topic belongs to the new core', lambda: cli(x.store, 'owner', f'{x.chat}:{thread}')['engine'] == 'new')


def ask(x, h, thread, answer, seconds=90, times=1):
    x.j.admit(f'A question [fixture:reply={answer}]', topic=thread)
    wait('the answer in the Topic', lambda: posts(x, thread, answer), seconds)
    # It answers before its script has seen for some seconds that it stays up.
    wait('it is recorded open', lambda: len((h.record(f't{thread}') or {}).get('opened', [])) == times and h.running(f't{thread}'), 60)
    time.sleep(1)
    assert len(posts(x, thread, answer)) == 1


def o1():
    with host() as (x, h):
        person_opens(x, 60, 'Garden')
        time.sleep(3)
        assert not h.record('t60'), 'nothing is started for a Topic nobody wrote in'
        ask(x, h, 60, 'the garden is open')
        r = h.record('t60')
        verdict = json.loads((h.state / 'daimon-t60/acceptance.verdict').read_text())
        entry = json.loads((h.state / 'daimon-t60/entry.json').read_text())
        counts = {'opened': len(r['opened']), 'tries': r['tries'], 'gate': h.asked.read_text().split(), 'verdict': verdict['passed'],
                  'report_kept': (h.state / 'daimon-t60/acceptance.json').exists(), 'said_besides': len(posts(x, 60)) - 1,
                  'alerts': h.told(), 'name': entry['conversation']['name'], 'model_left': 'daimon-model' in json.dumps(entry),
                  'enabled': (h.home / 'units/daimon-t60.enabled').exists(), 'old_engine_sent_it': sum('the garden is open' in str(r) for r in x.j.rpc)}
        assert counts == {'opened': 1, 'tries': 0, 'gate': [f'{x.chat}:60'], 'verdict': True, 'report_kept': True, 'said_besides': 0,
                          'alerts': [], 'name': 'Garden', 'model_left': False, 'enabled': True, 'old_engine_sent_it': 0}, counts
        report('O1 a person opens a Topic, writes and is answered', counts)


def o2():
    with host() as (x, h):
        h.configure(running=0)  # until it was asked: the sender is told before it opens
        x.say('Open a room [fixture:create_topic=Workshop]')
        [made] = wait('the Topic', lambda: list(x.bot.topics))
        thread = made['message_thread_id']
        key = f'{x.chat}:{thread}'
        wait('its owner', lambda: cli(x.store, 'owner', key)['engine'] == 'new')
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
        wait('the alert closed', lambda: len(h.told()) == 2, 60)
        time.sleep(2)
        mine = [e for e in x.events(x.alpha) if e['obligation']['id'] == waits['id']]
        counts = {'sender_told': result['new_engine']['next'], 'answers': x.old_read('the room worked'),
                  'events': [e['kind'] for e in mine], 'opened': len(h.record(f't{thread}')['opened']), 'alerts': [a[2] for a in h.told()]}
        assert counts['answers'] == 1 and counts['events'] == ['completed'] and counts['opened'] == 1, counts
        assert counts['alerts'] == ['open', 'resolved'] and 'kept and sent again by itself' in counts['sender_told'], counts
        # So does the daimon that created it, which is on the new core too.
        x.say('Go on [fixture:consult=Workshop]')
        wait('its question', lambda: x.observe()['consultations'], 30)
        wait('its answer', lambda: (x.observe()['consultations'][0].get('commission') or {}).get('state') in ('answered', 'done'), 60)
        # A person writes there too.
        ask(x, h, thread, 'the room talks')
        report('O2 a daimon creates a Topic and it is given work at once', counts)


def o3():
    with host() as (x, h):
        person_opens(x, 60, 'First')
        ask(x, h, 60, 'the first answers')
        h.configure(running=1)
        person_opens(x, 61, 'Second')
        x.j.admit('Another question [fixture:reply=the second answers]', topic=61)
        [said] = wait('the reason in the Topic', lambda: posts(x, 61), 30)
        time.sleep(4)
        held = {'said': len(posts(x, 61)), 'alerts': h.told(), 'gate_asked': len(h.asked.read_text().split())}
        assert held == {'said': 1, 'alerts': [('dispatch_unresolved', 1, 'open')], 'gate_asked': 1}, held
        assert '1 Topics corriendo' in said and 'no need to repeat it' in said, said
        assert h.do('close', 't60').returncode == 0, h.said[-1]
        wait('it opened and answered', lambda: posts(x, 61, 'the second answers'), 90)
        wait('the alert closed', lambda: len(h.told()) == 2, 20)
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
        [said] = wait('the reason in the Topic', lambda: posts(x, 60), 120)
        time.sleep(4)
        left = cli(x.store, 'waiting')
        held = {'said': len(posts(x, 60)), 'alerts': h.told(), 'tries': h.record('t60')['tries'], 'waits': [w['items'] for w in left],
                'units_left': sorted(p.name for p in h.units.glob('daimon-t60*')), 'running': h.running('t60')}
        assert held == {'said': 1, 'alerts': [('service_unavailable', 1, 'open')], 'tries': 2, 'waits': [1], 'units_left': [],
                        'running': False}, held
        assert 'no pudo abrirse' in said, said
        h.model('core-two')
        assert h.do('retry', 't60').returncode == 0, h.said[-1]
        wait('it opened and answered', lambda: posts(x, 60, 'late but here'), 90)
        wait('the alert closed', lambda: len(h.told()) == 2, 20)
        time.sleep(1)
        unit = (h.units / 'daimon-t60.service').read_text()
        counts = {**held, 'answers': len(posts(x, 60, 'late but here')), 'release_two': 'core-two/bin' in unit and 'core-one' not in unit}
        assert counts['answers'] == 1 and counts['release_two'], counts
        report('O4 it does not open twice: told, kept, and opened by hand', counts)


def o5():
    with host() as (x, h):
        person_opens(x, 60, 'Garden')
        ask(x, h, 60, 'the first time')
        h.configure(idle_days=0)
        (h.state / 'daimon-open-topic/looked').unlink()
        wait('it is stopped', lambda: not h.running('t60') and not (h.home / 'units/daimon-t60.enabled').exists(), 60)
        assert not h.running('t60-relay')
        h.configure()
        time.sleep(3)
        assert not h.running('t60'), 'nothing waits for it: it stays stopped'
        # On the release of then, with the backup of any change of release; and
        # the old backups of its workspace become one copy on disk.
        h.model('core-two')
        at = h.state / 'daimon-t60'
        for day in (1, 2, 3):
            (at / f'backup-2026120{day}0000-core-x/workspace').mkdir(parents=True)
            shutil.copy2(FLAG, at / f'backup-2026120{day}0000-core-x/workspace/big')
        ask(x, h, 60, 'the second time', times=2)
        backups = sorted(p.name for p in at.glob('backup-*'))
        joined = [(at / b / 'workspace/big').stat().st_nlink for b in backups[:3]]
        with contextlib.closing(rw.sqlite3.connect(h.state / 'daimon-t60/core/core.sqlite')) as db:
            [originals] = db.execute("SELECT count(*) FROM docs WHERE kind = 'original'").fetchone()
        counts = {'opened': len(h.record('t60')['opened']), 'originals': originals, 'said_besides': len(posts(x, 60)) - 2, 'alerts': h.told(),
                  'backups': len(backups), 'joined': joined}
        assert counts == {'opened': 2, 'originals': 2, 'said_besides': 0, 'alerts': [], 'backups': 4, 'joined': [2, 2, 1]}, counts
        report('O5 one nobody uses is stopped, and opens again with the next message', counts)


def o6():
    with host(on=False) as (x, h):
        x.j.admit(None, topic=60, message_fields={'forum_topic_created': {'name': 'Garden', 'icon_color': 7322096}})
        x.j.admit('A question of always', topic=60)
        served = lambda: [t for t, in x.j.row('SELECT codex_thread_id FROM sessions WHERE thread_id=60') if t and x.old_read('A question of always', t)]  # noqa: E731
        wait('the old engine serves it', served, 30)
        x.say('Open a room [fixture:create_topic=Workshop]')
        [made] = wait('the Topic', lambda: list(x.bot.topics))
        wait('its owner', lambda: cli(x.store, 'owner', f'{x.chat}:{made["message_thread_id"]}')['engine'] == 'new')
        time.sleep(2)
        ok, refused = x.j.tool(7, 'session_request', {'parent_instruction': x.j.instructions(7)[0][0], 'request_id': 'first-work',
                                                      'selector': 'Workshop', 'text': 'Work for the new room.'})
        assert ok and refused['admitted'] is False and 'runs on the new engine' in refused['reason'], refused
        counts = {'owner': cli(x.store, 'owner', f'{x.chat}:60')['engine'], 'opened': h.record('t60'),
                  'tick': sorted({s.split(':')[0] for s in h.said})}
        assert counts == {'owner': 'old', 'opened': None, 'tick': ['off']}, counts
        report('O6 with the switch off nothing changes', counts)


if __name__ == '__main__':
    only = sys.argv[5:]
    for name, case in (('O1', o1), ('O2', o2), ('O3', o3), ('O4', o4), ('O5', o5), ('O6', o6)):
        if not only or name in only:
            case()
