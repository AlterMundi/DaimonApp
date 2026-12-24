#!/usr/bin/env python3
"""Opens the entry of a Topic that was born on the new core and has none (#1778), and stops one that nobody uses.

  open_topic.py tick        what a timer runs: one Topic at most, then it ends. No model, nothing stays awake
  open_topic.py status      the Topics it opened, and what waits for one with no entry. Counts and moments only
  open_topic.py retry N     try again one that did not open twice (N is `t` and its thread, as status names it)
  open_topic.py close N     stop one by hand, if it is idle. Its state stays, and the next message opens it again

The queue is state that exists already: `daimon-engine-flag STORE waiting`, the conversations of the new core with something in the journal,
and the requests that the old engine keeps in its own store until the Topic takes them. A
Topic is of the new core from its birth when a daimon creates it, and when the person opens it with the Gateway's `new_topic_door` set. What
is written there waits in the journal, so nothing is lost while there is no entry.

OFF unless its configuration exists (default ~/.config/daimon-core/open-topic.json):
  model        the Topic (daimon-MODEL) whose files it takes: the new one runs the same release, harness, tools and settings
  gateway      the old engine's gateway.toml, and
  old_store    its store, read only: the requests it keeps for a Topic, and what scripts/topic_acceptance.py reads
  drop         settings of the model that a new Topic does not get (entry.json keys), [] by default
  running      Topics running at once, all of them (12). One that is stopped does not count
  per_day      Topics opened in 24 hours (3)
  memory_gb    memory that has to be available (10), and
  disk_gb      free disk (55)
  idle_days    days without use after which one it opened is stopped (14)
  ports        the first and the last port for the relays and the entries ([18840, 18999])
  acceptance   the command of the acceptance report (scripts/topic_acceptance.py of the release)

Before one starts, it passes the gate of a move: the acceptance report of this release for this Topic, which stays in its directory
(acceptance.json) with its verdict. deploy-topic.sh arms, starts and checks it, as it does with every other.

Nothing waits in silence. When a bound does not let it open, or it does not open twice, the person reads one plain sentence in the Topic, and
there is one alert, which closes when the Topic opens. One that a bound holds is tried again on every tick; one that failed twice, by hand.
"""
import argparse
import contextlib
import fcntl
import json
import os
import pathlib
import re
import secrets
import shutil
import socket
import sqlite3
import subprocess
import sys
import time
import urllib.error
import urllib.request

HERE = pathlib.Path(__file__).resolve().parent
HOME = pathlib.Path.home()
STATE = HOME / '.local/state'
UNITS = HOME / '.config/systemd/user'
RELEASES = pathlib.Path(os.environ.get('DAIMON_CORE_RELEASES', '/srv/development/debian/releases/daimon-core'))
DEFAULTS = {'drop': [], 'running': 12, 'per_day': 3, 'memory_gb': 10, 'disk_gb': 55, 'idle_days': 14, 'ports': [18840, 18999]}
TRIES, DAY = 2, 86400
SAYS = {
    'full': ('Lo que llegó a este Topic quedó guardado. Todavía no puedo abrirlo: {es}. Se abre solo y respondo cuando se pueda; no hace falta repetirlo.',
             'What came to this Topic is kept. I cannot open it yet: {en}. It opens by itself and I answer when it can; there is no need to repeat it.'),
    'failed': ('Lo que llegó a este Topic quedó guardado, pero el Topic no pudo abrirse. Ya hay un aviso para revisarlo; no hace falta repetirlo.',
               'What came to this Topic is kept, but the Topic could not be opened. An alert was raised to look at it; there is no need to repeat it.'),
}


class Refused(Exception):
    """It cannot open: what did not pass, for the log and `status`."""


def run(*args, **more):
    return subprocess.run([str(a) for a in args], capture_output=True, text=True, timeout=more.pop('timeout', 60), **more)


def systemctl(*args):
    return run('systemctl', '--user', *args)


def private(path, text):
    """Writes a file of the owner only, whole or not at all."""
    new = path.with_name(path.name + '.new')
    fd = os.open(new, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, 'w') as out:
        out.write(text)
    os.replace(new, path)


class Host:
    def __init__(self, conf):
        self.conf = {**DEFAULTS, **conf}
        self.model = STATE / f'daimon-{self.conf["model"]}'
        self.entry = json.loads((self.model / 'entry.json').read_text())
        found = re.fullmatch(re.escape(str(RELEASES)) + r'/([^/]+)/bin/[^/]+', self.entry['adapter']['program'])
        if not found:
            raise SystemExit(f'the model {self.conf["model"]} does not run a release of {RELEASES}')
        self.release = found[1]
        self.flag = [RELEASES / self.release / 'bin/daimon-engine-flag', self.entry['flag_store']]
        self.chat = self.entry['conversation']['id'].split(':')[0]
        self.relay = (UNITS / f'daimon-{self.conf["model"]}-relay.service').read_text()

    # ---- what is there -------------------------------------------------

    def waiting(self):
        done = run(*self.flag, 'waiting')
        if done.returncode:
            raise SystemExit(f'the flag store cannot be read: {done.stderr.strip()[-300:]}')
        out = json.loads(done.stdout)
        # A request of the old engine enters by the Topic's door, not by the journal: with no entry it stays with the Gateway, which sends it
        # again. One that the Topic has taken stays open until its answer, and is not waited for.
        try:
            with contextlib.closing(sqlite3.connect(f'{pathlib.Path(self.conf["old_store"]).as_uri()}?mode=ro', uri=True, timeout=5)) as db:
                kept = db.execute("SELECT DISTINCT json_extract(i.doc, '$.target.chat_id') || ':' || json_extract(i.doc, '$.target.thread_id'), i.id"
                                  " FROM interaction_session_requests c JOIN interaction_instructions i ON i.id = c.target_instruction"
                                  " WHERE c.phase = 'requested'").fetchall()
        except sqlite3.Error as e:
            print(f'the requests that the old engine keeps cannot be read: {e}')
            kept = []
        born = dict(self.born()) if kept else {}
        for key, instruction in kept:
            if key in born and key not in {w['conversation'] for w in out} and not self.took(key, instruction):
                out.append({'conversation': key, 'born_here': True, 'items': 0, 'name': born[key]})
        return out

    def born(self):
        """(conversation, name) of every one of the new core since its birth."""
        with contextlib.closing(sqlite3.connect(f'{pathlib.Path(self.flag[1]).as_uri()}?mode=ro', uri=True, timeout=5)) as db:
            return db.execute("SELECT c.id, c.name FROM conversations c JOIN owners o ON o.conversation = c.id"
                              " WHERE o.engine = 'new' AND o.revision = 0").fetchall()

    @staticmethod
    def took(key, instruction):
        """Whether the Topic has this request already."""
        core = STATE / f'daimon-t{key.split(":")[1]}' / 'core/core.sqlite'
        if not core.exists():
            return False
        with contextlib.closing(sqlite3.connect(f'{core.as_uri()}?mode=ro', uri=True, timeout=5)) as db:
            return bool(db.execute("SELECT 1 FROM docs WHERE kind = 'original' AND json_extract(body, '$.dedup') = ?",
                                   (f'instruction:{instruction}',)).fetchone())

    def entries(self):
        """{conversation: directory} of every entry of this host."""
        out = {}
        for path in STATE.glob('daimon-*/entry.json'):
            with contextlib.suppress(ValueError, KeyError, TypeError, OSError):
                out[json.loads(path.read_text())['conversation']['id']] = path.parent
        return out

    def running(self):
        """The Topics whose relay runs: an entry never runs without its own."""
        done = systemctl('list-units', '--state=active', '--plain', '--no-legend', 'daimon-*-relay.service')
        if done.returncode:
            raise SystemExit('systemctl does not say what runs')
        return {line.split()[0].removesuffix('-relay.service') for line in done.stdout.splitlines() if line.strip()}

    def mine(self):
        """The Topics opened here, or tried: [(name, directory, record)]."""
        out = []
        for path in sorted(STATE.glob('daimon-t[0-9]*/opening.json')):
            with contextlib.suppress(ValueError, OSError):
                out.append((path.parent.name.removeprefix('daimon-'), path.parent, json.loads(path.read_text())))
        return out

    def full(self):
        """Why no Topic can open now (in both languages), or None."""
        running, day = len(self.running()), time.time() - DAY
        opened = sum(at > day for *_, r in self.mine() for at in r.get('opened', []))
        memory = next(int(line.split()[1]) for line in pathlib.Path('/proc/meminfo').read_text().splitlines() if line.startswith('MemAvailable:')) / 1024 ** 2
        disk = shutil.disk_usage(RELEASES).free / 1024 ** 3
        if running >= self.conf['running']:
            return {'es': f'ya hay {running} Topics corriendo, que es el máximo', 'en': f'{running} Topics run already, which is the limit'}
        if opened >= self.conf['per_day']:
            return {'es': f'hoy ya se abrieron {opened}, que es el máximo por día', 'en': f'{opened} were opened today, which is the limit for a day'}
        if memory < self.conf['memory_gb']:
            return {'es': 'a la máquina le queda poca memoria', 'en': 'the machine is short of memory'}
        if disk < self.conf['disk_gb']:
            return {'es': 'a la máquina le queda poco disco', 'en': 'the machine is short of disk'}
        return None

    # ---- its files -----------------------------------------------------

    def ports(self):
        used = set()
        for path in STATE.glob('daimon-*/entry.json*'):
            used |= {int(p) for p in re.findall(r'127\.0\.0\.1:(\d+)', path.read_text())}
        first, last = self.conf['ports']
        for port in range(first, last, 2):
            if used & {port, port + 1}:
                continue
            with contextlib.suppress(OSError), socket.socket() as a, socket.socket() as b:
                a.bind(('127.0.0.1', port))
                b.bind(('127.0.0.1', port + 1))
                return str(port), str(port + 1)
        raise Refused('no free ports')

    def stage(self, name, at, key, title):
        """Its configuration, its list of servers and its units, beside the live ones: what deploy-topic.sh --open installs."""
        release, model = self.release, self.conf['model']
        files = ['entry.json', 'mcp-servers.json', f'daimon-{name}-relay.service', f'daimon-{name}.service']
        if (at / 'entry.json').exists():
            # It ran before: its own files, on the release of now.
            text = {f: (self.unit(at, f) if f.endswith('.service') else at / f).read_text() for f in files}
            text = {f: re.sub(re.escape(str(RELEASES)) + r'/[^/ "]+/', f'{RELEASES}/{release}/', t) for f, t in text.items()}
        else:
            thread, (relay, status) = key.split(':')[1], self.ports()
            theirs = [self.entry['conversation']['id'].split(':')[1], *(self.entry[k].split(':')[-1].split('/')[0] for k in ('telegram', 'status'))]
            mine = [thread, relay, status]
            entry = {k: v for k, v in self.entry.items() if k not in ('handover', *self.conf['drop'])}
            servers = self.entry['adapter'].get('mcp_servers')
            if servers:
                entry['adapter'] = {**entry['adapter'], 'mcp_servers': str(self.model / 'mcp-servers.json')}  # whatever its name was
            entry['conversation'] = {'id': key, 'name': title, 'harness': self.entry['conversation']['harness']}
            source = {'entry.json': json.dumps(entry, indent=2, ensure_ascii=False) + '\n',
                      'mcp-servers.json': pathlib.Path(servers).read_text() if servers else '{"mcpServers": {}}\n',
                      files[2]: self.relay, files[3]: (UNITS / f'daimon-{model}.service').read_text()}
            text = {}
            for f, t in source.items():
                t = re.sub(rf'\bdaimon-{re.escape(model)}(?![A-Za-z0-9_])', f'daimon-{name}', t)
                if f == 'entry.json':
                    t = t.replace(f'127.0.0.1:{theirs[1]}/', f'127.0.0.1:{relay}/').replace(f'"127.0.0.1:{theirs[2]}"', f'"127.0.0.1:{status}"')
                if f.endswith('.service'):
                    t = re.sub(r'(?m)^Description=.*$', f'Description={"Telegram relay of " if "relay" in f else ""}Topic {name} on the new core', t)
                    t = re.sub(re.escape(str(RELEASES)) + r'/[^/ ]+/', f'{RELEASES}/{release}/', t)
                    t = t.replace(f'127.0.0.1:{theirs[1]} ', f'127.0.0.1:{relay} ').replace(f'--thread {theirs[0]} ', f'--thread {thread} ')
                # Its own identity whole, or none: with another's, it would write in that one's Topic.
                if left := [v for v, m in zip(theirs, mine) if v != m and re.search(rf'(?<!\d){v}(?!\d)', t)] + re.findall(rf'daimon-{re.escape(model)}(?![A-Za-z0-9_])', t):
                    raise Refused(f'{f} of the model still names what is the model\'s ({len(left)})')
                text[f] = t
            for secret in ('relay.secret', 'control.secret'):
                private(at / secret, secrets.token_urlsafe(32) + '\n')
            private(at / 'relay.env', f'THREAD={thread}\n')
        (at / 'door').mkdir(mode=0o700, exist_ok=True)
        for f, t in text.items():
            private(at / f'{f}.next-{release}', t)

    @staticmethod
    def unit(at, f):
        """One that was stopped keeps its units; of one that did not open, the staged ones are left."""
        if (UNITS / f).exists():
            return UNITS / f
        staged = sorted(at.glob(f'{f}.next-*'), key=lambda p: p.stat().st_mtime)
        if not staged:
            raise Refused(f'{f} is not there, installed or staged')
        return staged[-1]

    def accept(self, at, key):
        """The gate of a move, for a Topic at its birth. Its report and its verdict stay."""
        command = self.conf.get('acceptance') or [sys.executable, '-B', HERE.parent / 'topic_acceptance.py']
        out = at / 'acceptance.json'
        done = run(*command, key, '--entry', at / f'entry.json.next-{self.release}', '--flag', self.flag[0], '--store', self.conf['old_store'],
                   '--gateway', self.conf['gateway'], '--out', out, timeout=300)
        private(at / 'acceptance.verdict', json.dumps({'release': self.release, 'at': int(time.time()), 'passed': done.returncode == 0,
                                                       'said': (done.stdout + done.stderr).strip()[-4000:]}, indent=1) + '\n')
        if done.returncode or not out.is_file():
            raise Refused('the acceptance report did not pass (acceptance.verdict)')

    # ---- what is said --------------------------------------------------

    def tell(self, at, key, record, cause, why=None):
        """One plain sentence in the Topic for each cause, and one alert, until it opens."""
        if cause not in record['told']:
            es, en = (t.format(**(why or {})) for t in SAYS[cause])
            if (sent := self.post(key, f'{es}\n\n{en}')) != 'later':
                record['told'].append(cause)
                record['gone'] = sent == 'gone'
        if not record.get('gone') and not record.get('alert') and (a := self.entry.get('alerts')):
            now = int(time.time())
            incident = f'topic-not-open-{key.split(":")[1]}-{now}'
            payload = {'schema': 'daimon-alerts/v1', 'producer_id': a['producer_id'], 'incident_id': incident, 'operation_id': incident, 'revision': 1,
                       'receiving_scope': a['receiving_scope'], 'phase': 'topic_opening', 'resource_ref': a['resource_ref'], 'severity': 'error',
                       'problem_code': {'full': 'dispatch_unresolved', 'failed': 'service_unavailable'}[cause],
                       'summary': f'The new Topic {at.name.removeprefix("daimon-")} has no entry yet: '
                                  + (why['en'] if why else 'it did not open twice') + '. What came to it is kept, and the person was told in the Topic.',
                       'action': 'It opens by itself when the limit allows it.' if why else
                                 'Look at acceptance.verdict and opening.json in its state directory, then run open_topic.py retry with its name.',
                       'source_at': now, 'updated_at': now, 'processing_state': 'open', 'work_preserved': True}
            if self.publish(a, payload):
                record['alert'] = payload
        private(at / 'opening.json', json.dumps(record, indent=1) + '\n')

    def post(self, key, text):
        """'said', 'gone' (no such Topic any more) or 'later'. One whose answer was lost counts as said: it is never sent twice."""
        arg = lambda name, other=None: (m := re.search(rf'--{name} (\S+)', self.relay)) and m[1] or other  # noqa: E731
        token = pathlib.Path(arg('token-file').replace('%h', str(HOME))).read_text().strip()
        chat, thread = map(int, key.split(':'))
        ask = urllib.request.Request(f'{arg("api", "https://api.telegram.org")}/bot{token}/sendMessage', method='POST',
                                     data=json.dumps({'chat_id': chat, 'message_thread_id': thread, 'text': text}).encode(),
                                     headers={'Content-Type': 'application/json'})
        try:
            with urllib.request.urlopen(ask, timeout=20):
                return 'said'
        except urllib.error.HTTPError as e:
            return 'gone' if e.code == 400 and b'thread not found' in e.read() else 'later'
        except urllib.error.URLError as e:
            return 'later' if isinstance(e.reason, (ConnectionRefusedError, socket.gaierror)) else 'said'
        except OSError:
            return 'said'

    def publish(self, a, payload):
        with contextlib.suppress(OSError, ValueError, subprocess.SubprocessError):
            done = run(*a['command'], input=json.dumps(payload), timeout=30)
            return done.returncode == 0 and json.loads(done.stdout).get('incident_id') == payload['incident_id']
        return False

    # ---- one Topic -----------------------------------------------------

    def deploy(self, *args):
        return run('/bin/bash', HERE / 'deploy-topic.sh', *args, timeout=600, env={**os.environ, 'DAIMON_CORE_RELEASES': str(RELEASES)})

    def open(self, key, title):
        """True when it did something for this Topic: then this tick ends."""
        name = f't{key.split(":")[1]}'
        at = STATE / f'daimon-{name}'
        at.mkdir(mode=0o700, exist_ok=True)
        path = at / 'opening.json'
        record = json.loads(path.read_text()) if path.exists() else {'conversation': key, 'opened': [], 'tries': 0, 'told': [], 'why': None}
        if record.get('gone'):
            return False
        if record['tries'] >= TRIES:
            # Told already, unless Telegram or the alerts did not take it.
            if 'failed' not in record['told'] or not record.get('alert') and self.entry.get('alerts'):
                self.tell(at, key, record, 'failed')
            return False
        if why := self.full():
            record['why'] = why['en']
            self.tell(at, key, record, 'full', why)
            return False
        try:
            self.stage(name, at, key, title or name)
            self.accept(at, key)
            done = self.deploy(self.release, '--open', name)
            if done.returncode:
                raise Refused(f'deploy-topic.sh: {(done.stdout + done.stderr).strip()[-600:]}')
        except (Refused, OSError, ValueError, subprocess.SubprocessError) as e:
            record.update(tries=record['tries'] + 1, why=str(e)[-900:])
            print(f'{name}: not open ({record["tries"]} of {TRIES}): {record["why"]}')
            if record['tries'] >= TRIES:
                self.tell(at, key, record, 'failed')
            else:
                private(path, json.dumps(record, indent=1) + '\n')
            return True
        alert = record.get('alert')
        record.update(opened=[*record['opened'], int(time.time())][-20:], tries=0, told=[], why=None, alert=None, resolve=alert)
        private(path, json.dumps(record, indent=1) + '\n')
        print(f'{name}: open with {self.release}')
        return True

    def resolve(self):
        """The alert of one that opened since."""
        for _, at, record in self.mine():
            if (alert := record.get('resolve')) and self.entry.get('alerts'):
                done = {**alert, 'revision': 2, 'processing_state': 'resolved', 'updated_at': int(time.time()),
                        'summary': 'The new Topic has its entry, and what came to it was given to it.', 'action': 'No action is needed.'}
                if self.publish(self.entry['alerts'], done):
                    record['resolve'] = None
                    private(at / 'opening.json', json.dumps(record, indent=1) + '\n')

    def unused(self):
        """Stops the ones nobody used for `idle_days`. The next thing that comes to one opens it again."""
        waited = {w['conversation'] for w in self.waiting()}
        running = self.running()
        for name, at, record in self.mine():
            if f'daimon-{name}' not in running or record['conversation'] in waited:
                continue
            try:
                with contextlib.closing(sqlite3.connect(f'{(at / "core/core.sqlite").as_uri()}?mode=ro', uri=True, timeout=5)) as db:
                    last = db.execute("SELECT max(max(coalesce(json_extract(body, '$.started_at'), 0), coalesce(json_extract(body, '$.state.at'), 0)))"
                                      " FROM docs WHERE kind = 'turn'").fetchone()[0] or 0
                    goal = db.execute("SELECT count(*) FROM docs WHERE kind = 'goal' AND json_extract(body, '$.status') = 'active'").fetchone()[0]
            except sqlite3.Error as e:
                print(f'{name}: when it was last used cannot be read ({e}); it goes on')
                continue
            used = max(last / 1000, *record['opened'], 0)
            if goal or time.time() - used < self.conf['idle_days'] * DAY:
                continue
            if self.deploy(self.release, '--close', name).returncode == 0:
                print(f'{name}: stopped, not used for {self.conf["idle_days"]} days')


def tick(host):
    host.resolve()
    entries, running = host.entries(), host.running()
    for w in host.waiting():
        key = w['conversation']
        if not w['born_here'] or key.split(':')[0] != host.chat or not re.fullmatch(r'-?\d+:[1-9]\d*', key):
            continue
        at = entries.get(key)
        # One set up by hand is whoever set it up's, also when it is down.
        if at and not (at / 'opening.json').exists() or f'daimon-t{key.split(":")[1]}' in running:
            continue
        if host.open(key, w['name']):
            break
    looked = STATE / 'daimon-open-topic/looked'
    if not looked.exists() or time.time() - looked.stat().st_mtime > 3600:
        looked.touch()
        host.unused()


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--config', type=pathlib.Path, default=HOME / '.config/daimon-core/open-topic.json')
    p.add_argument('action', choices=('tick', 'status', 'retry', 'close'))
    p.add_argument('name', nargs='?', help='t and the thread of the Topic')
    a = p.parse_args()
    if (a.action in ('retry', 'close')) != bool(a.name) or a.name and not re.fullmatch(r't[1-9]\d*', a.name):
        p.error('retry and close take the name of one Topic: t and its thread')
    if not a.config.exists():
        print(f'off: {a.config} does not exist')
        return 0
    os.umask(0o077)
    host = Host(json.loads(a.config.read_text()))
    at = STATE / f'daimon-{a.name}'
    if a.action == 'status':
        running = host.running()
        for name, _, r in host.mine():
            print(json.dumps({'topic': name, 'running': f'daimon-{name}' in running, 'opened': r['opened'][-1:], 'tries': r['tries'], 'told': r['told'], 'why': r['why']}))
        print(json.dumps({'running': len(running), 'waiting': [w for w in host.waiting() if f'daimon-t{w["conversation"].split(":")[1]}' not in running]}))
        return 0
    lock = STATE / 'daimon-open-topic'
    lock.mkdir(mode=0o700, exist_ok=True)
    with open(lock / 'lock', 'w') as held:
        try:
            fcntl.flock(held, fcntl.LOCK_EX | (fcntl.LOCK_NB if a.action == 'tick' else 0))
        except BlockingIOError:
            return 0  # the tick before this one still opens a Topic
        if a.action == 'tick':
            tick(host)
        elif not (at / 'opening.json').exists():
            sys.exit(f'{a.name} was not opened here')
        elif a.action == 'retry':
            record = json.loads((at / 'opening.json').read_text())
            record.update(tries=0, told=[], gone=False)
            private(at / 'opening.json', json.dumps(record, indent=1) + '\n')
        else:
            done = host.deploy(host.release, '--close', a.name)
            print((done.stdout + done.stderr).strip())
            return done.returncode
    return 0


if __name__ == '__main__':
    sys.exit(main())
