#!/usr/bin/env python3
"""Opens the entry of a Topic that was born on the new core and has none (#1778), and stops one that nobody uses.

  open_topic.py tick        what a timer runs: one Topic at most, then it ends. No model, nothing stays awake
  open_topic.py status      the Topics it opened, and what waits for one with no entry. Counts and moments only
  open_topic.py retry N     try again one that did not open twice (N is `t` and its thread, as status names it)
  open_topic.py check       before it is switched on: what the gate says of a common Topic with the model's settings. It opens nothing
  open_topic.py moves       with `moves` set, the Topics of the old engine: which move at their next message, which do not, and why
  open_topic.py sweep WHAT  start, stop, status, report: the Topics of the old engine that sleep move with nobody writing (sweep.py). Off until started
  open_topic.py close N     stop one by hand, if it is idle. Its state stays, and the next message opens it again

So that a Topic does not attend: `/stop` in it, which holds until `/resume`. `systemctl stop` does not keep one down that has unfinished work: it is
as one that fell, and the next tick opens it.

The queue is state that exists already: `daimon-engine-flag STORE waiting` (the conversations of the new core with something in the journal), the
requests one of them asked another directly, in the same store, and those that the old engine keeps in its own until the Topic takes them. A
Topic is of the new core from its birth when a daimon creates it, and when the person opens it with the Gateway's `new_topic_door` set.

What is there leaves that queue when the entry takes it, which is before the harness has it. So each opening has its own record, written before
the first step: STATE/daimon-tTHREAD/opening.json. A tick goes on with every one that is not settled, whatever the queue says:

  opening   an attempt goes on, or was cut (a restart, a time limit): the next tick takes it up. Each attempt counts from its start
  open      it started, stays up, and the harness has not taken yet what came
  served    the harness has it. Only now the alert closes
  failed    it did not open twice: told, and `retry` by hand
  closed    stopped, nobody used it. What comes next opens it again
  gone      the person deleted the Topic

While one act on a Topic goes on (an opening, a stop) its lock is held and no other starts: deploy-topic.sh takes the same.

OFF unless its configuration exists (default ~/.config/daimon-core/open-topic.json):
  model        the Topic (daimon-MODEL) whose files it takes: the new one has the same harness, tools and settings. Its release is the one of `current`,
               as every Topic's, whether the model has crossed to it or not
  gateway      the old engine's gateway.toml, and
  old_store    its store, read only: the requests it keeps for a Topic, and what scripts/topic_acceptance.py reads
               A new Topic is on the harness of that model, which has to be the one that the owner gives new Topics (`new_topic_harness` of
               the gateway.toml, codex without it): with another they open all the same, and there is an alert until both say the same
  drop         settings of the model that a new Topic does not get (keys of entry.json and projects.json), [] by default
  memory_gb    memory that has to stay available for the rest of the machine (10), and
  disk_gb      free disk (55)
  topic_gb     memory that one Topic is taken to need (2): more than those at rest use, and never what a heavy job of one of them uses
  idle_days    days without use after which one it opened is stopped (14)
  ports        the first and the last port for the relays and the entries ([18840, 18999])

  moves        the Topics of the old engine move by themselves, at their next message: what it takes is in move_topic.py. Without it, none does

  alerts       the alerts of an entry, for when the model's cannot be read; of any entry of this host by default

How many run is not a number set here: one opens while the machine has room for it, measured each time. Its memory is taken to be `topic_gb`, and
one that runs and uses less still has the rest of that kept for it. One that uses more has nothing more kept: what it holds is not available
already, and `memory_gb` is for what grows from there. Its disk is taken to be what a crossing copies of the
largest: core/ without workspace/.

One that opens again keeps its own files. It opens on the release of `current` if that one can take its state; otherwise on the last one that opened
there (start-topic).

Before one starts, it passes the gate of a birth: the acceptance report of this release for this Topic, which stays in its directory
(acceptance.json) with its verdict. A row of the catalog not shown yet is open at its birth and does not hold it; the Topic is told what it lacks by
its entry, from the catalog of the release it runs. One that moved, or that the old engine served, is no birth and does not open here, except one that moved by
itself (move_topic.py), which passed the gate of a move. deploy-topic.sh arms, starts and checks it, as it does with every other.

Nothing waits in silence. When a bound does not let it open, it does not open twice, or it opens and does not answer, the person reads one plain
sentence in the Topic, and there is one alert, which says how it is now and closes when what came was taken. One that a bound holds is tried again
on every tick; one that failed twice, by hand. One Topic that breaks never holds the others, and there is an alert too when this itself breaks.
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
import tomllib
import traceback
import urllib.error
import urllib.request
import uuid

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import move_topic  # noqa: E402
import releases  # noqa: E402
import sweep  # noqa: E402
from owed import owed  # noqa: E402

HERE = pathlib.Path(__file__).resolve().parent
HOME = pathlib.Path.home()
STATE = HOME / '.local/state'
UNITS = HOME / '.config/systemd/user'
RELEASES = releases.RELEASES
DEFAULTS = {'drop': [], 'memory_gb': 10, 'disk_gb': 55, 'topic_gb': 2, 'idle_days': 14, 'ports': [18840, 18999]}
TRIES, DAY, GB = 2, 86400, 1024 ** 3
FALLS = 3  # one that opened and stopped so often in a day is not opened again by itself
TAKES = 600  # seconds that one that opened may take to give the harness what came
POSTS, AGAIN = 3, 600  # a sentence that Telegram refuses is tried so often, this far apart
SAYS = {
    'full': ('Lo que llegó a este Topic quedó guardado. Todavía no puedo abrirlo: {es}. Se abre solo y respondo cuando se pueda; no hace falta repetirlo.',
             'What came to this Topic is kept. I cannot open it yet: {en}. It opens by itself and I answer when it can; there is no need to repeat it.'),
    'failed': ('Lo que llegó a este Topic quedó guardado, pero el Topic no pudo abrirse. Alguien tiene que revisarlo; no hace falta repetirlo.',
               'What came to this Topic is kept, but the Topic could not be opened. Somebody has to look at it; there is no need to repeat it.'),
    'stuck': ('Lo que llegó a este Topic quedó guardado, pero el Topic se abrió y todavía no responde. Alguien tiene que revisarlo; no hace falta repetirlo.',
              'What came to this Topic is kept, but the Topic opened and does not answer yet. Somebody has to look at it; there is no need to repeat it.'),
}
ALARMS = {  # cause: problem code, how it is, what to do
    'full': ('dispatch_unresolved', 'has no entry yet: {en}', 'It opens by itself when that is over. The Gateway knows a Topic only with its new_topic_door set.'),
    'failed': ('service_unavailable', 'has no entry: it did not open twice, or it opened and stopped again and again',
               'Look at acceptance.verdict and opening.json in its state directory, then run open_topic.py retry with its name.'),
    'stuck': ('service_unavailable', 'opened, and its harness did not take what came to it', 'Look at its entry; its state directory has the log of its relay.'),
}


class Refused(Exception):
    """It cannot open: what did not pass, for the log and `status`."""


class Broken(Exception):
    """This cannot work now, for any Topic."""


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


@contextlib.contextmanager
def locked(at):
    """The lock of a Topic: its number, or None while another act on it goes on."""
    with open(at / 'switch.lock', 'a') as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            yield None
        else:
            yield lock.fileno()


class Model:
    """The Topic whose settings another one gets."""

    def __init__(self, name):
        self.name, self.at = name, STATE / f'daimon-{name}'
        self.entry = json.loads((self.at / 'entry.json').read_text())
        self.relay = relay_of(name, self.entry)


def relay_of(name, entry):
    """The unit of its relay, or None: a being that is only in the app has none."""
    return None if releases.in_app(entry) else (UNITS / f'daimon-{name}-relay.service').read_text()


class Host:
    def __init__(self, conf):
        self.conf = {**DEFAULTS, **conf}
        self.troubles = []  # what this tick could not do, for the alert
        self.notes = []  # what does not agree in the configuration and holds nothing back, for the same alert
        self.model = STATE / f'daimon-{self.conf["model"]}'
        self.entry = json.loads((self.model / 'entry.json').read_text())
        # The one that `current` names: every Topic opens on it, whatever the others still run.
        self.release = releases.current()[0]
        self.flag = [RELEASES / self.release / 'bin/daimon-engine-flag', self.entry['flag_store']]
        self.chat = self.entry['conversation']['id'].split(':')[0]
        self.relay = relay_of(self.conf['model'], self.entry)

    # ---- what is there -------------------------------------------------

    def flagged(self, *args):
        done = run(*self.flag, *args)
        if done.returncode:
            raise Broken(f'the flag store does not take {args[0]}: {(done.stderr + done.stdout).strip()[-300:]}')
        return json.loads(done.stdout)

    def waiting(self):
        out = self.flagged('waiting')
        born = dict(self.read(self.flag[1], "SELECT c.id, c.name FROM conversations c JOIN owners o ON o.conversation = c.id"
                                            " WHERE o.engine = 'new' AND o.revision = 0"))
        born.update(self.moved())
        # A request enters by the Topic's door, not by the journal. One of the new core stays in the ledger, one of the old engine with the
        # Gateway, which sends it again. One that the Topic has taken stays open until its answer, and is not waited for.
        kept = self.read(self.flag[1], "SELECT executor, instruction FROM obligations WHERE state = 'open' AND withdrawn_at IS NULL"
                                       " AND json_extract(author, '$.direct') AND requester <> executor")
        try:
            kept += self.read(self.conf['old_store'], "SELECT DISTINCT json_extract(i.doc, '$.target.chat_id') || ':' || json_extract(i.doc, '$.target.thread_id'), i.id"
                              " FROM interaction_session_requests c JOIN interaction_instructions i ON i.id = c.target_instruction WHERE c.phase = 'requested'"
                              # What it had taken before the Topic moved does not come.
                              " AND (i.phase = 'queued' OR json_extract(i.doc, '$.moved.as') = 'asked')"
                              # What a Topic had asked of itself does not come either: the Gateway closes it, and tells it.
                              " AND NOT (c.caller_chat = json_extract(i.doc, '$.target.chat_id') AND c.caller_topic = json_extract(i.doc, '$.target.thread_id'))")
        except sqlite3.Error as e:
            self.troubles.append(f'the requests that the old engine keeps cannot be read: {e}')
        for key, instruction in kept:
            if key in born and key not in {w['conversation'] for w in out}:
                try:
                    if not self.took(key, instruction) and not self.read(self.flag[1], "SELECT 1 FROM obligations o JOIN obligation_events e ON e.obligation = o.id"
                                                                         " WHERE o.instruction = ? AND e.kind <> 'progress'", instruction):
                        out.append({'conversation': key, 'born_here': True, 'items': 0, 'name': born[key]})
                except sqlite3.Error as e:
                    self.troubles.append(f'what {key.split(":")[1]} took cannot be read: {e}')
        return out

    def moved(self):
        """{conversation: name} of the ones that moved by themselves: opened here, as if they were born here."""
        return {r['conversation']: r['name'] for _, _, r in self.mine() if r.get('moved')}

    @staticmethod
    def read(path, sql, *args):
        with contextlib.closing(sqlite3.connect(f'{pathlib.Path(path).as_uri()}?mode=ro', uri=True, timeout=5)) as db:
            return db.execute(sql, args).fetchall()

    def took(self, key, instruction):
        """Whether the Topic has this request already."""
        core = STATE / f'daimon-t{key.split(":")[1]}' / 'core/core.sqlite'
        return core.exists() and bool(self.read(core, "SELECT 1 FROM docs WHERE kind = 'original' AND json_extract(body, '$.dedup') = ?", f'instruction:{instruction}'))

    def entries(self):
        """{conversation: directory} of every entry of this host."""
        out = {}
        for path in STATE.glob('daimon-*/entry.json'):
            try:
                out[json.loads(path.read_text())['conversation']['id']] = path.parent
            except FileNotFoundError:
                pass  # its Topic goes
            except (ValueError, KeyError, TypeError, OSError) as e:  # it does not start, and has nobody else to say so
                self.troubles.append(f'entry.json of {path.parent.name.removeprefix("daimon-")} cannot be read ({type(e).__name__}): that Topic does not start')
        return out

    def units(self):
        """The daimon units that run or are about to: a crossing starts the relay again, and it is not down meanwhile."""
        done = systemctl('list-units', '--state=active,activating,reloading,deactivating', '--plain', '--no-legend', 'daimon-*.service')
        if done.returncode:
            raise Broken('systemctl does not say what runs')
        return {line.split()[0].removesuffix('.service') for line in done.stdout.splitlines() if line.strip()}

    def running(self):
        """The Topics that take a place: with an entry or a relay that runs."""
        units, entries = self.units(), {at.name for at in self.entries().values()}
        return {u.removesuffix('-relay') for u in units if u.endswith('-relay')} | (units & entries)

    def up(self, name):
        """Whether it runs whole."""
        return self.whole(name) <= self.units()

    def whole(self, name):
        """The units of a Topic: its entry, and its relay where there is Telegram."""
        return {*releases.units(name, self.settings(name))}

    def settings(self, name):
        """The configuration of a Topic, live or else staged; of one that has none yet, the one that it gets."""
        for f in ('entry.json', 'entry.json.next'):
            with contextlib.suppress(OSError, ValueError):  # one that cannot be read is said by `entries`
                if isinstance(value := json.loads((STATE / f'daimon-{name}' / f).read_text()), dict):
                    return value
        return self.entry

    def mine(self):
        """The Topics opened here, or tried: [(name, directory, record)]."""
        out = []
        for path in sorted(STATE.glob('daimon-t[0-9]*/opening.json')):
            name = path.parent.name.removeprefix('daimon-')
            try:
                record = json.loads(path.read_text())
                out.append((name, path.parent, {**new_record(record['conversation'], record['name']), **record}))
            except (ValueError, KeyError, TypeError, OSError) as e:
                self.troubles.append(f'opening.json of {name} cannot be read ({type(e).__name__}): that Topic is not opened')
        return out

    def used(self, name):
        """The memory that a Topic holds: what its processes wrote, not the files the kernel keeps."""
        total = 0
        for unit in (name, f'{name}-relay'):
            group = systemctl('show', '-p', 'ControlGroup', '--value', unit).stdout.strip()
            with contextlib.suppress(OSError, StopIteration):
                stat = pathlib.Path(f'/sys/fs/cgroup{group}/memory.stat').read_text() if group else ''
                total += next(int(line.split()[1]) for line in stat.splitlines() if line.startswith('anon '))
        return total

    @staticmethod
    def size(path):
        """What a crossing copies of a core/."""
        return int(run('du', '-s', '--block-size=1', f'--exclude={path}/workspace', path, timeout=300).stdout.split()[0]) if path.is_dir() else 0

    def full(self):
        """Why no Topic can open now (in both languages, and for memory what was `measured`), or None: what the machine has, less what is kept and what one more takes."""
        disk = {'es': 'a la máquina no le queda disco para otro Topic', 'en': 'the machine has no disk left for another Topic'}
        if (free := shutil.disk_usage(RELEASES).free) < self.conf['disk_gb'] * GB:  # known without measuring any Topic
            return disk
        try:
            largest = max([0, *(self.size(at / 'core') for at in self.entries().values())])
        except (OSError, IndexError, subprocess.SubprocessError) as e:
            self.troubles.append(f'the disk that a Topic uses cannot be measured: {type(e).__name__}')
            return {'es': 'no se pudo medir cuánto disco queda', 'en': 'how much disk is left could not be measured'}
        used = [self.used(name) for name in self.running()]
        one = self.conf['topic_gb'] * GB
        kept = sum(max(0, one - u) for u in used)
        available = next(int(line.split()[1]) for line in pathlib.Path('/proc/meminfo').read_text().splitlines() if line.startswith('MemAvailable:')) * 1024
        if available - kept - one < self.conf['memory_gb'] * GB:
            return {'es': 'a la máquina no le queda memoria para otro Topic', 'en': 'the machine has no memory left for another Topic',
                    'measured': f'{available / GB:.1f} GB available; {kept / GB:.1f} kept for the {len(used)} that run, {self.conf["topic_gb"]} for one more, '
                                f'{self.conf["memory_gb"]} for the rest; the largest uses {max([0, *used]) / GB:.1f}'}
        return disk if free - largest < self.conf['disk_gb'] * GB else None

    def unknown(self, at, record):
        """The app shows a Topic by the session that the Gateway gives it, some moments after its birth: until then an attempt would fail for that.
        False when it is there; else why it waits, or an empty why in its first minute."""
        chat, thread = record['conversation'].split(':')
        if record['opened'] or record.get('moved') or 'app_stream' not in self.entry or 'app_stream' in self.conf['drop'] or self.read(
                self.conf['old_store'], 'SELECT 1 FROM sessions WHERE chat_id = ? AND thread_id = ?', chat, thread):
            return False
        if not record['since']:
            record['since'] = int(time.time())
            self.keep(at, record)
        return {} if time.time() - record['since'] < 60 else {'es': 'el Gateway todavía no lo conoce', 'en': 'the Gateway does not know it yet'}

    # ---- its files -----------------------------------------------------

    def pairs(self, at=None):
        """Every pair of `ports` that one more Topic could take now: no entry has it, nor anything else of this machine."""
        used = set()
        for path in STATE.glob('daimon-*/entry.json*'):
            if path.parent == at:
                continue
            used |= {int(p) for p in re.findall(r'127\.0\.0\.1:(\d+)', path.read_text())}
        first, last = self.conf['ports']
        for port in range(first, last, 2):
            if used & {port, port + 1}:
                continue
            with contextlib.suppress(OSError), socket.socket() as a, socket.socket() as b:
                a.bind(('127.0.0.1', port))
                b.bind(('127.0.0.1', port + 1))
                yield str(port), str(port + 1)

    def ports(self, at):
        with contextlib.closing(self.pairs(at)) as free:
            for pair in free:
                return pair
        raise Refused('no free ports')

    def stage(self, name, at, record, like=None, handover=None):
        """Its configuration, its list of servers and its units, beside the live ones: what deploy-topic.sh --open installs. None names a release.
        One that moves is `like` another model, and starts held under its `handover`."""
        like = like or Model(self.conf['model'])
        key, title, model = record['conversation'], record['name'] or name, like.name
        ran = (record['opened'] or record.get('moved')) and (at / 'entry.json').exists()
        *relays, own_unit = reversed(releases.units(name, json.loads((at / 'entry.json').read_text()) if ran else like.entry))
        files = ['entry.json', 'mcp-servers.json', *(f'{u}.service' for u in (*relays, own_unit))]
        if ran:
            # It ran before: its own files. One that never did is made from the model again on each attempt.
            text = {f: (self.unit(at, f) if f.endswith('.service') else at / f).read_text() for f in files}
        else:
            thread, (relay, status) = key.split(':')[1], self.ports(at)
            theirs = [like.entry['conversation']['id'].split(':')[1], *(like.entry[k].split(':')[-1].split('/')[0] if like.entry.get(k) else relay for k in ('telegram', 'status'))]
            mine = [thread, relay, status]
            app = releases.in_app(like.entry)
            entry = {k: v for k, v in like.entry.items() if k not in ('handover', 'adapters', 'app_home', *self.conf['drop'])}
            if handover:
                entry['handover'] = handover
            else:
                entry['opened_by_itself'] = True  # it is told what this release does not show yet
            servers = like.entry['adapter'].get('mcp_servers')
            if servers:
                entry['adapter'] = {**entry['adapter'], 'mcp_servers': str(like.at / 'mcp-servers.json')}  # whatever its name was
            # The other harnesses that it may be switched to, each with its own list of servers: an entry does not start with one that is not there.
            lists, others = {}, {}
            for harness, other in ({} if 'adapters' in self.conf['drop'] else like.entry.get('adapters') or {}).items():
                if theirs_of := other.get('mcp_servers'):
                    if not pathlib.Path(theirs_of).is_file():
                        self.notes.append(f'{title} cannot be switched to {harness}: the list of servers of the model {model} for it is not there')
                        continue
                    f = f'mcp-servers.{harness}.json'
                    lists[f] = theirs_of
                    other = {**other, 'mcp_servers': str(like.at / f)}
                others[harness] = other
            if others:
                entry['adapters'] = others
            entry['conversation'] = {'id': key, 'name': title, 'harness': like.entry['conversation']['harness']}
            source = {'entry.json': json.dumps(entry, indent=2, ensure_ascii=False) + '\n',
                      'mcp-servers.json': pathlib.Path(servers).read_text() if servers else '{"mcpServers": {}}\n',
                      **{f: pathlib.Path(v).read_text() for f, v in lists.items()},
                      files[-1]: (UNITS / f'daimon-{model}.service').read_text(), **({files[2]: like.relay} if like.relay else {})}
            # What the model has beside its own files, a login for example, is one for all: it is not made for each Topic.
            own = [like.entry.get(k) for k in ('dir', 'door', 'publication_socket', 'ready_file', 'relay_secret', 'control_secret')] + [like.entry['conversation'].get('seed_file'), servers]
            own = {pathlib.Path(v).relative_to(like.at).parts[0] for v in (*own, *lists.values()) if v and pathlib.Path(v).is_relative_to(like.at)} | {'mcp-servers.json', *lists}
            text = {}
            for f, t in source.items():
                shared = [v for v in set(re.findall(re.escape(str(like.at)) + r'/[^\s"\\,]+', t)) if f in (*files[:2], *lists)
                          and pathlib.Path(v).relative_to(like.at).parts[0] not in own and pathlib.Path(v).exists()]
                for i, v in enumerate(shared := sorted(shared, key=len, reverse=True)):
                    t = t.replace(v, f'\0{i}\0')
                t = re.sub(rf'\bdaimon-{re.escape(model)}(?![A-Za-z0-9_])', f'daimon-{name}', t)
                if f == 'entry.json':
                    t = t.replace(f'127.0.0.1:{theirs[1]}/', f'127.0.0.1:{relay}/').replace(f'"127.0.0.1:{theirs[2]}"', f'"127.0.0.1:{status}"')
                if f.endswith('.service'):
                    t = re.sub(r'(?m)^Description=.*$', f'Description={"Telegram relay of " if "relay" in f else ""}Topic {name} on the new core', t)
                    t = t.replace(f'127.0.0.1:{theirs[1]} ', f'127.0.0.1:{relay} ').replace(f'--thread {theirs[0]} ', f'--thread {thread} ')
                # Its own identity whole, or none: with another's, it would write in that one's Topic.
                if left := [v for v, m in zip(theirs, mine) if v != m and re.search(rf'(?<!\d){v}(?!\d)', t)] + re.findall(rf'daimon-{re.escape(model)}(?![A-Za-z0-9_])', t):
                    raise Refused(f'{f} of the model still names what is the model\'s ({len(left)})')
                for i, v in enumerate(shared):
                    t = t.replace(f'\0{i}\0', v)
                text[f] = t
            if app:  # one for all the Topics of a being, and maybe the model itself
                text[files[0]] = json.dumps({**json.loads(text[files[0]]), 'app_home': like.entry['app_home']}, indent=2, ensure_ascii=False) + '\n'
            # The settings of projects (entry.json would be refused by a release before them): of the model too, and none where it has none.
            for f in at.glob('projects.json*'):
                f.unlink()
            if (theirs := like.at / 'projects.json').exists():
                text['projects.json'] = json.dumps({k: v for k, v in json.loads(theirs.read_text()).items() if k not in self.conf['drop']}, indent=2) + '\n'
            # Who gives it what the person writes in an app, as in the model; but there is one general conversation alone. The entry reads it at each one.
            door = at / 'core/reception.json'
            door.unlink(missing_ok=True)
            if (theirs := pathlib.Path(like.entry['dir']) / 'reception.json').exists():
                door.parent.mkdir(mode=0o700, exist_ok=True)
                private(door, json.dumps({'unit': json.loads(theirs.read_text())['unit']}) + '\n')
            for secret in ('control.secret',) if app else ('relay.secret', 'control.secret'):
                if not (at / secret).exists():
                    private(at / secret, secrets.token_urlsafe(32) + '\n')
            if not app:
                private(at / 'relay.env', f'THREAD={thread}\n')
        (at / 'door').mkdir(mode=0o700, exist_ok=True)
        socket = json.loads(text[files[0]]).get('publication_socket')
        if socket and pathlib.Path(socket).is_relative_to(at):  # the general has one, and its entry does not start without the folder
            pathlib.Path(socket).parent.mkdir(mode=0o700, exist_ok=True)
        for f, t in text.items():
            private(at / f'{f}.next', releases.follows(name, t))

    @staticmethod
    def unit(at, f):
        """One that was stopped keeps its units; of one that did not open, the staged ones are left."""
        if (UNITS / f).exists():
            return UNITS / f
        if not (staged := at / f'{f}.next').exists():
            raise Refused(f'{f} is not there, installed or staged')
        return staged

    def of_the_owner(self):
        """Whether a new Topic is born on the harness that the owner gives new ones. One that is not is served, and it is said."""
        has = self.entry['conversation']['harness']
        try:
            asked = tomllib.loads(pathlib.Path(self.conf['gateway']).read_text()).get('interaction', {}).get('new_topic_harness', 'codex')
        except (OSError, ValueError, AttributeError) as e:  # what waits is opened all the same
            self.troubles.append(f'the harness that the owner gives new Topics cannot be read: {type(e).__name__}: {e}'[:300])
            return
        if asked != has:
            self.notes.append(f'new Topics are born on {has}, the harness of the model {self.conf["model"]}, and the owner gives them {asked} (new_topic_harness)')

    def common(self, now=False):
        """The report of the class of a Topic that a person opens, while the switch is on: with it valid, such a Topic is born on the new core.
        Made again before it is over. Until this release shows all that such a Topic uses it is refused, and nothing changes."""
        at = STATE / 'daimon-open-topic'
        on = self.flagged('new-topics')['on']  # one that the switch refused is made again once it is on
        try:
            last = json.loads((at / 'common.verdict').read_text())
            if not now and last['release'] == self.release and last.get('on') == on and last['next'] > time.time():
                return
        except (OSError, ValueError, KeyError):
            pass
        key = f'{self.chat}:{2 ** 40}'  # no Topic has this number
        private(at / 'common-entry.json', json.dumps({**{k: v for k, v in self.entry.items() if k not in self.conf['drop']}, 'conversation': {**self.entry['conversation'], 'id': key}}))
        done = self.report(key, at / 'common-entry.json', at / 'common.json', 'common')
        private(at / 'common.verdict', json.dumps({'release': self.release, 'on': on, 'next': int(time.time()) + DAY // 2, 'passed': done.returncode == 0,
                                                   'said': (done.stdout + done.stderr).strip()[-40000:]}, indent=1) + '\n')

    def report(self, key, entry, out, given_to, *more):
        # The release's own, never another: a class is only as good as the report that measures it.
        return run(sys.executable, '-B', RELEASES / self.release / 'scripts/topic_acceptance.py', key, *(['--for', given_to] if given_to else []), '--entry', entry, '--flag', RELEASES / self.release / 'bin/daimon-engine-flag', '--store', self.conf['old_store'],
                   '--gateway', self.conf['gateway'], '--out', out, *more, timeout=300)

    def accept(self, at, key):
        """The gate, for a Topic at its birth. Its report and its verdict stay."""
        out = at / 'acceptance.json'
        done = self.report(key, at / 'entry.json.next', out, 'birth')
        private(at / 'acceptance.verdict', json.dumps({'release': self.release, 'at': int(time.time()), 'passed': done.returncode == 0,
                                                       'said': (done.stdout + done.stderr).strip()[-40000:]}, indent=1) + '\n')
        if done.returncode or not out.is_file():
            raise Refused('the acceptance report did not pass (acceptance.verdict)')

    # ---- what is said --------------------------------------------------

    def tell(self, at, record, cause, why=None):
        """One plain sentence in the Topic for each cause, and one alert that says how it is now."""
        said = record['said'].setdefault(cause, {'posts': 0, 'next': 0, 'end': None})
        entry = self.home(record['conversation'])
        app = releases.in_app(entry)
        if said['end'] == 'queued':
            seen = releases.shown(releases.receipts(entry['flag_store'], record['conversation']).get(said['id']))
            said['end'] = {True: 'said', False: 'refused'}.get(seen, 'queued')
        if not said['end'] and time.time() >= said['next']:
            es, en = (t.format(**(why or {})) for t in SAYS[cause])
            # In the app the same words go under the same id, until they are taken.
            id = said.setdefault('id', f'opener-{uuid.uuid4()}') if app else None
            text = said.setdefault('text', f'{es}\n\n{en}') if app else f'{es}\n\n{en}'
            def leaves():  # until its answer is known it may have arrived, also for whoever finds this record
                said['end'] = None if app else 'unknown'
                self.keep(at, record)
            end, wait = self.post(record['conversation'], text, leaves, id)
            said['end'] = end
            if wait is None and not end:
                said['posts'], wait = said['posts'] + 1, AGAIN
                said['end'] = 'refused' if said['posts'] >= POSTS else None
            said['next'] = 0 if said['end'] else int(time.time() + wait)
        if said['end'] == 'gone':
            self.gone(at, record)
        else:
            code, how, action = ALARMS[cause]
            told = {'said': 'the person was told in the app' if app else 'the person was told in the Topic',
                    'queued': 'the app tells the person as soon as the Gateway shows it',
                    'refused': 'the person was NOT told: ' + ('the app could not show it' if app else 'Telegram refuses it there'),
                    'unknown': 'it is not known whether the person was told: that is not sent again'}.get(said['end'], 'the person was not told yet')
            record['alert'] = raised(self.entry.get('alerts'), record['alert'], f'topic-not-open-{at.name.removeprefix("daimon-t")}', code,
                                     f'The new Topic {at.name.removeprefix("daimon-")} {how.format(**(why or {}))}. What came to it is kept, and {told}.',
                                     action, 'topic_opening')
            if cause != 'full':  # what a bound holds opens by itself
                self.tell_asked(at, record, f'{cause}:{record["since"]}', f'cannot do it now: it {how.format(**(why or {}))}. {move_topic.ASKED[1]}')
            # A Topic that moved has no way back: whoever repairs is woken, a list is not enough.
            woke = f'{at.name}:{record["since"]}:{cause}'
            if record.get('moved') and cause != 'full' and record.get('woke') != woke:
                moves = move_topic.Moves(self, sys.modules[__name__])
                if moves.conf and self.wake(woke, moves.wakes(moves.last(record['conversation']), f'It {how}: {record["why"]}. That the message is kept: {told}.')):
                    record['woke'] = woke
        self.sends(at, record)

    def tell_asked(self, at, record, once, text):
        """Whoever commissioned something to it, and has no word of it yet, reads that it is blocked and why: once for each `once` and commission, also of
        what came after its person was told. What is withdrawn is not told. It holds neither its person's sentence nor the alert."""
        try:
            [[last]] = self.read(self.flag[1], "SELECT max(rowid) FROM obligations WHERE executor = ? AND state = 'open'", record['conversation'])
            if last and record.get('asked_told') != (mark := f'{once}:{last}'):
                self.flagged('tell-asked', record['conversation'], once, 'blocked', f'[Gateway] #{record["name"]} {text}')
                record['asked_told'] = mark
                self.keep(at, record)
        except (Broken, sqlite3.Error) as e:
            self.troubles.append(f'who asked something of {at.name} could not be told: {e}'[:300])

    def gone(self, at, record):
        """Its Topic is not there any more: nobody is told in it, and whoever asked it something is."""
        record['state'] = 'gone'
        record['alert'] = ended(record['alert'], 'The Topic does not exist any more.')
        self.tell_asked(at, record, 'gone', 'cannot do it: its Topic does not exist any more. Withdraw it, or ask somebody else.')

    def wake(self, dedup, text, to=None):
        """A turn of whoever repairs (moves.repairs), once for each `dedup`. Whether it was given: it is tried again on the next tick."""
        try:
            self.flagged('alert', to or self.conf['moves']['repairs'], f'alert:topic_opening:{dedup}', text)
            return True
        except (Broken, KeyError, TypeError) as e:
            self.troubles.append(f'who repairs could not be woken: {e}'[:300])
            return False

    def sends(self, at, record):
        """Keeps the record, then gives its alert: one whose answer was lost is given again as it was."""
        self.keep(at, record)
        if record['alert'] and not record['alert']['taken']:
            record['alert'] = sent(self.entry.get('alerts'), record['alert'])
            self.keep(at, record)

    @staticmethod
    def keep(at, record):
        private(at / 'opening.json', json.dumps(record, indent=1) + '\n')

    def home(self, key):
        """The configuration that says where this Topic has its person."""
        return self.settings(f't{key.split(":")[1]}')

    def post(self, key, text, leaves, id):
        """(how it ended, seconds until it may be tried again). It ends 'said', 'gone' (no such Topic any more) or 'unknown': it may have
        arrived, so it is never sent again, nor counted as said. With none it was not said: seconds when it is only not now, None when Telegram refused it.
        `leaves` is called right before it is sent. For a being with no Telegram the Gateway says it in the app, once for each `id`, which `leaves`
        keeps: it ends 'queued', or is given again."""
        entry = self.home(key)
        if releases.in_app(entry):
            leaves()
            return ('queued', None) if releases.say_in_app({**entry, 'conversation': {'id': key}}, text, id, self.release) else (None, 60)
        relay = self.relay or relay_of(f't{key.split(":")[1]}', entry)
        arg = lambda name, other=None: (m := re.search(rf'--{name} (\S+)', relay)) and m[1] or other  # noqa: E731
        token = pathlib.Path(arg('token-file').replace('%h', str(HOME))).read_text().strip()
        bot, (chat, thread) = self.entry.get('telegram_bot', 'telegram'), map(int, key.split(':'))
        # The writes of the bot are counted together, and a limit of Telegram holds every entry.
        if until := self.flagged('bot-write', bot):
            return None, max(1, until / 1000 - time.time())
        ask = urllib.request.Request(f'{arg("api", "https://api.telegram.org")}/bot{token}/sendMessage', method='POST',
                                     data=json.dumps({'chat_id': chat, 'message_thread_id': thread, 'text': text}).encode(),
                                     headers={'Content-Type': 'application/json'})
        leaves()
        sent, code, body = releases.send(ask)
        if code == 429:
            try:
                seconds = max(1, int(json.loads(body)['parameters']['retry_after']))
            except (ValueError, KeyError, TypeError):
                seconds = 60
            self.flagged('bot-limited', bot, seconds)
            return None, seconds
        if sent is not False:
            return 'said' if sent else 'unknown', None
        return (None, 60) if code is None else ('gone' if code == 400 and b'thread not found' in body else None, None)

    # ---- one Topic -----------------------------------------------------

    def deploy(self, *args, lock=None):
        more = {'env': {**os.environ, 'DAIMON_CORE_RELEASES': str(RELEASES)}}
        if lock is not None:
            more = {'env': {**more['env'], 'DAIMON_TOPIC_LOCK_FD': str(lock)}, 'pass_fds': (lock,)}
        return run('/bin/bash', HERE / 'deploy-topic.sh', *args, timeout=1200, **more)

    def care(self, name, waits=None):
        """One look at a Topic: goes on with its opening from wherever it is. True when it did an attempt: then this tick ends."""
        at = STATE / f'daimon-{name}'
        at.mkdir(mode=0o700, exist_ok=True)
        with open(at / 'switch.lock', 'a') as lock:
            try:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                return False  # another act on it goes on: a stop, or what is left of a tick that was cut
            # Read only now: whoever had the lock may have changed all of it.
            if (at / 'opening.json').exists():
                record = json.loads((at / 'opening.json').read_text())
                record = {**new_record(record['conversation'], record['name']), **record}
            elif waits and not (at / 'entry.json').exists():
                record = new_record(waits['conversation'], waits['name'])
            else:
                return False  # set up by hand: it is whoever set it up's, also when it is down
            if record['state'] == 'gone':
                self.gone(at, record)
                self.sends(at, record)
                return False
            # One that no release could take is asked again by its own start (start-topic), with its relay or without it.
            asks = releases.record(at).get('silent') and f'daimon-{name}' in self.units()
            if (asks or self.up(name)) and record['state'] != 'opening':
                return self.look(at, record, waits)
            if record['state'] == 'failed':
                self.tell(at, record, 'failed')
                return False
            if not (waits or record['tries'] or record['asked'] or record['state'] == 'open' or left(at)):
                return False
            if record['state'] in ('open', 'served'):  # it was up, and nobody stopped it here
                record['fell'] = [*(t for t in record['fell'] if time.time() - t < DAY), int(time.time())]
                if len(record['fell']) > FALLS:
                    record.update(state='failed', why=f'it opened and stopped {len(record["fell"])} times in a day')
                    self.tell(at, record, 'failed')
                    return False
            return self.open(name, at, record, lock.fileno())

    def works(self, at, record):
        """Whether its harness took anything since it opened last. What waits behind a turn that goes on is the queue of one that works, not one that does not answer."""
        since = max(record['opened'][-1:], default=0) * 1000
        return bool(self.read(at / 'core/core.sqlite', "SELECT 1 FROM docs WHERE kind = 'original' AND json_extract(body, '$.receipts.incorporation') >= ? LIMIT 1", since))

    def rests(self, at, record):
        """Whether nothing is given to its harness until its person sends /resume: they stopped it, or it moved here closed (sweep.py). It serves as it is."""
        return bool(self.read(at / 'core/core.sqlite', "SELECT 1 FROM docs WHERE kind = 'conversation' AND id = ? AND json_extract(body, '$.stop') IS NOT NULL", record['conversation']))

    def look(self, at, record, waits):
        """One that runs: whether the harness has what came. Until then it is not served."""
        if not waits and (record['state'] == 'served' or not owed(at / 'core/core.sqlite')['not_taken'] or self.works(at, record) or self.rests(at, record)):
            if record['state'] != 'served' or record['alert'] or record['seen']:
                record.update(state='served', tries=0, said={}, why=None, seen=0)
                record['alert'] = ended(record['alert'], 'The new Topic has its entry, and its harness took what came to it.')
                self.sends(at, record)
            return False
        silent = releases.record(at).get('silent') or {}
        if silent.get('told') in (True, 'unknown', 'queued'):  # start-topic said why it does not, and has its alert; to whoever asked it says nothing
            why = 'no release can take it as it is' if silent.get('no') else 'it is not known whether its release can take it'
            # Under the name of one that does not answer: it may have been told as that before.
            self.tell_asked(at, record, f'stuck:{record["since"]}', f'cannot do it now: it does not start, as {why}. {move_topic.ASKED[1]}')
            return False
        if not record['seen']:
            record['seen'] = int(time.time())
            self.keep(at, record)
        if time.time() - record['seen'] > TAKES:  # since it was first seen open, which a slow start does not shorten
            record['state'] = 'open'
            self.tell(at, record, 'stuck')
        return False

    def open(self, name, at, record, lock):
        """One attempt, written before its first step: one that is cut is counted, and gone on with."""
        runs = f'daimon-{name}' in self.units()
        if not runs and record['tries'] >= TRIES:  # the last one was cut
            record.update(state='failed', why=f'{record["why"] or "cut"} (an attempt was cut)')
            self.tell(at, record, 'failed')
            return False
        if not runs and (why := self.unknown(at, record)) == {}:
            return False
        if not runs and (why := why or self.full()):
            record.update(state='opening', why=why['en'])
            self.tell(at, record, 'full', why)
            return False
        # Its harness may take what waits while the start still waits for it to stay open: it opens from before its start on. One that runs already was started by an attempt that was cut.
        began = record.get('began') or record['since'] if runs else 0
        record.update(state='opening', tries=record['tries'] + 1, since=int(time.time()), release=self.release, asked=False)
        record['began'] = began or record['since']
        self.keep(at, record)
        try:
            if not runs:
                self.stage(name, at, record)
                if not record.get('moved'):  # it passed the gate of a move
                    self.accept(at, record['conversation'])
            done = self.deploy('--open', name, lock=lock)
            if done.returncode:
                raise Refused(f'deploy-topic.sh: {(done.stdout + done.stderr).strip()[-600:]}')
        except (Refused, OSError, ValueError, KeyError, subprocess.SubprocessError) as e:
            record['why'] = f'{type(e).__name__}: {e}'[-900:]
            print(f'{name}: not open ({record["tries"]} of {TRIES}): {record["why"]}')
            if record['tries'] >= TRIES:
                record['state'] = 'failed'
                self.tell(at, record, 'failed')
            else:
                self.keep(at, record)
            return True
        record.update(state='open', opened=[*record['opened'], record['began']][-20:], seen=0, tries=0, why=None)
        self.keep(at, record)
        print(f'{name}: open')
        return True

    def again(self):
        """Every Topic whose stop still owes something, also one set up by hand: who asked may not know, or not have lived. What it owes is settled, and no more."""
        for path in sorted(STATE.glob('daimon-*/stopping')):
            at, name = path.parent, path.parent.name.removeprefix('daimon-')
            try:
                if (at / 'move.json').exists() and json.loads((at / 'move.json').read_text())['state'] == 'moving':
                    continue  # the end of its move stops it (move_topic.py)
                with open(at / 'switch.lock', 'a') as lock:
                    try:
                        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    except BlockingIOError:
                        continue  # who asked is still there
                    if path.exists() and (done := self.deploy('--again', name, lock=lock.fileno())).returncode:
                        self.troubles.append(f'{name}: {done.stdout.strip()[-200:]}')
            except Exception as e:  # noqa: BLE001 - one Topic that breaks never holds the others
                self.troubles.append(f'{name}: a stop of it did not end, and it was not looked at: {type(e).__name__}: {e}'[:300])

    def unused(self):
        """Stops the ones nobody used for `idle_days`. The next thing that comes to one opens it again."""
        waited, running = {w['conversation'] for w in self.waiting()}, self.running()
        for name, at, record in self.mine():
            if record['state'] != 'served' or f'daimon-{name}' not in running or record['conversation'] in waited:
                continue
            try:
                [[last]] = self.read(at / 'core/core.sqlite', "SELECT max(max(coalesce(json_extract(body, '$.started_at'), 0), coalesce(json_extract(body, '$.state.at'), 0)))"
                                                              " FROM docs WHERE kind = 'turn'")
                [[goal]] = self.read(at / 'core/core.sqlite', "SELECT count(*) FROM docs WHERE kind = 'goal' AND json_extract(body, '$.status') = 'active'")
            except sqlite3.Error as e:
                self.troubles.append(f'when {name} was last used cannot be read ({e}); it goes on')
                continue
            used = max((last or 0) / 1000, *record['opened'], 0)
            if not goal and time.time() - used >= self.conf['idle_days'] * DAY:
                done = self.stop(name, at)
                print(f'{name}: not used for {self.conf["idle_days"]} days: ' + ('stopped' if done.returncode == 0 else f'not stopped now. {done.stdout.strip()[-200:]}'))

    def stop(self, name, at):
        with open(at / 'switch.lock', 'a') as lock:
            try:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                return subprocess.CompletedProcess([], 4, f'{name}: another act on it goes on\n', '')
            done = self.deploy('--close', name, lock=lock.fileno())
            if done.returncode == 0:
                record = json.loads((at / 'opening.json').read_text())
                self.keep(at, {**record, 'state': 'closed'})
            return done


def new_record(key, title):
    return {'conversation': key, 'name': title, 'state': 'opening', 'release': None, 'since': 0, 'tries': 0, 'asked': False, 'seen': 0, 'why': None,
            'opened': [], 'fell': [], 'said': {}, 'alert': None}


def left(at):
    """What its entry, which does not run, had begun and not finished: nobody else goes on with it."""
    owes = owed(at / 'core/core.sqlite')
    return owes['not_taken'] + owes['turns']


# ---- alerts --------------------------------------------------------------

# The one alert of a thing is {'value': its projection, 'taken': whether the service has it}, or None. It is written before it is given.

def raised(a, alert, name, code, summary, action, phase):
    """Its alert, open and up to date. One that ended and was not given yet is given first."""
    value, summary = alert and alert['value'], re.sub(r'[\x00-\x1f\x7f]+', ' ', summary)[:280]
    if not a or value and (value['processing_state'] == 'resolved' or (value['problem_code'], value['summary']) == (code, summary)):
        return alert
    now = int(time.time())
    if value:
        return {'taken': False, 'value': {**value, 'revision': value['revision'] + 1, 'problem_code': code, 'summary': summary, 'action': action, 'updated_at': now}}
    incident = f'{name}-{now}'
    return {'taken': False, 'value': {
        'schema': 'daimon-alerts/v1', 'producer_id': a['producer_id'], 'incident_id': incident, 'operation_id': incident, 'revision': 1,
        'receiving_scope': a['receiving_scope'], 'phase': phase, 'resource_ref': a['resource_ref'], 'severity': 'error', 'problem_code': code,
        'summary': summary, 'action': action, 'source_at': now, 'updated_at': now, 'processing_state': 'open', 'work_preserved': True}}


def ended(alert, summary):
    if not alert or alert['value']['processing_state'] == 'resolved':
        return alert
    value = alert['value']
    return {'taken': False, 'value': {**value, 'revision': value['revision'] + 1, 'processing_state': 'resolved', 'updated_at': int(time.time()),
                                      'summary': summary, 'action': 'No action is needed.'}}


def sent(a, alert):
    if not a or not publish(a, alert['value']):
        return alert
    return None if alert['value']['processing_state'] == 'resolved' else {**alert, 'taken': True}


def publish(a, payload):
    with contextlib.suppress(OSError, ValueError, subprocess.SubprocessError):
        done = run(*a['command'], input=json.dumps(payload), timeout=30)
        receipt = json.loads(done.stdout) if done.returncode == 0 else {}
        return all(receipt.get(k) == payload[k] for k in ('incident_id', 'producer_id', 'revision'))
    return False


def broken(conf, troubles, notes=()):
    """The alert of this itself: open while a tick could not do all of its work, with the first of what it was, and while
    its configuration does not agree (`notes`), which holds nothing back and comes after that."""
    path = STATE / 'daimon-open-topic/trouble.json'
    held = None
    with contextlib.suppress(OSError, ValueError):
        held = json.loads(path.read_text())
    if not troubles and not notes and not held:
        return
    a = conf.get('alerts')
    for entry in () if a else sorted(STATE.glob('daimon-*/entry.json'), key=lambda p: p.parent.name != f'daimon-{conf.get("model")}'):
        with contextlib.suppress(OSError, ValueError, AttributeError):
            if a := json.loads(entry.read_text()).get('alerts'):
                break
    said = [f'What opens the new Topics could not do all of its work ({len(troubles)}). First: {troubles[0]}'] if troubles else []
    said += [f'Its configuration does not agree: {note}' for note in notes]
    if said:
        held = raised(a, held, 'topic-opener', 'service_unavailable', '. '.join(said),
                      'Run open_topic.py status. What came to a Topic is kept.' if troubles else 'Make both say the same. Topics open meanwhile.', 'topic_opener')
    else:
        held = ended(held, 'What opens the new Topics works again.')
    if held and not held['taken']:
        private(path, json.dumps(held) + '\n')
        held = sent(a, held)
    if held:
        private(path, json.dumps(held) + '\n')
    else:
        path.unlink(missing_ok=True)


def tick(host):
    host.flagged('opener-worked')  # the Gateway and the entries leave a new Topic to it only while it works
    host.of_the_owner()
    # First: a person waits for its answer, in a Topic that the old engine served until now.
    try:
        if move_topic.Moves(host, sys.modules[__name__]).tick():
            return
    except Exception as e:  # noqa: BLE001 - what is wrong with the moves never holds a new Topic
        traceback.print_exc()
        host.troubles.append(f'the moves: {type(e).__name__}: {e}'[:300])
    host.again()
    moved = host.moved()
    waiting = {f't{w["conversation"].split(":")[1]}': w for w in host.waiting()
               if (w['born_here'] or w['conversation'] in moved) and w['conversation'].split(':')[0] == host.chat and re.fullmatch(r'-?\d+:[1-9]\d*', w['conversation'])}
    ours = {at.name.removeprefix('daimon-'): key for key, at in host.entries().items()}
    units = host.units()

    def unsettled(name, at, record):
        if record['state'] in ('served', 'closed') and not record['alert']:
            # One that was seen with something on its way to it is looked at again: what came next, days later, is not late since then.
            return bool(record['seen']) or (not host.whole(name) <= units and left(at))
        return record['state'] != 'gone' or record['alert']

    names = [*waiting]
    for name, at, record in host.mine():  # what waits first, the oldest first; then every opening that is not settled
        try:
            names += [name] if unsettled(name, at, record) else []
        except sqlite3.Error as e:
            host.troubles.append(f'the store of {name} cannot be read: {e}')
    did = False
    for name in dict.fromkeys(names):
        w = waiting.get(name)
        if w and w['conversation'] in ours.values() and ours.get(name) != w['conversation']:
            continue  # set up by hand, under another name
        try:
            if did := host.care(name, w):
                break
        except Exception as e:  # noqa: BLE001 - one Topic that breaks never holds the others
            traceback.print_exc()
            host.troubles.append(f'{name}: {type(e).__name__}: {e}'[:300])
    try:
        move_topic.Moves(host, sys.modules[__name__]).learns()
    except Exception as e:  # noqa: BLE001 - the memory never holds a Topic
        traceback.print_exc()
        host.troubles.append(f'the enrolment in the memory: {type(e).__name__}: {e}'[:300])
    names = {key: name for name, key in ours.items()}  # one set up by hand has another
    try:  # whoever waits goes first
        did or {f'daimon-{names.get(w["conversation"], name)}' for name, w in waiting.items()} - units or sweep.Sweep(host, sys.modules[__name__]).tick()
    except Exception as e:  # noqa: BLE001 - nor does the sweep
        traceback.print_exc()
        host.troubles.append(f'the sweep: {type(e).__name__}: {e}'[:300])
    looked = STATE / 'daimon-open-topic/looked'
    if not looked.exists() or time.time() - looked.stat().st_mtime > 3600:
        looked.touch()
        host.unused()
        host.common()
        releases.drop_copies(time.time())


def ticks(conf):
    """A tick, and the alert of what it could not do."""
    host, troubles = None, []
    try:
        host = Host(conf)
        tick(host)
    except Exception as e:  # noqa: BLE001 - said in the alert, and the exit says it to systemd
        traceback.print_exc()
        troubles = [f'{type(e).__name__}: {e}'[:300]]
    troubles += host.troubles if host else []
    broken(conf, list(dict.fromkeys(troubles)), list(dict.fromkeys(host.notes)) if host else [])
    return 1 if troubles else 0


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--config', type=pathlib.Path, default=HOME / '.config/daimon-core/open-topic.json')
    p.add_argument('action', choices=('tick', 'status', 'check', 'moves', 'sweep', 'retry', 'close'))
    p.add_argument('name', nargs='?', help='t and the thread of the Topic; of sweep: start, stop, status or report')
    a = p.parse_args()
    if a.action == 'sweep':
        if a.name not in ('start', 'stop', 'status', 'report'):
            p.error('sweep takes one of start, stop, status and report')
    elif (a.action in ('retry', 'close')) != bool(a.name) or a.name and not re.fullmatch(r't[1-9]\d*', a.name):
        p.error('retry and close take the name of one Topic: t and its thread')
    if not a.config.exists():
        print(f'off: {a.config} does not exist')
        return 0
    os.umask(0o077)
    at, work = STATE / f'daimon-{a.name}', STATE / 'daimon-open-topic'
    if a.action == 'status':
        host = Host(json.loads(a.config.read_text()))
        for name, _, r in host.mine():
            print(json.dumps({'topic': name, 'running': host.up(name), 'opened': r['opened'][-1:], 'told': {c: s['end'] for c, s in r['said'].items()},
                              **{k: r[k] for k in ('state', 'release', 'tries', 'why')}}))
        waiting = [w for w in host.waiting() if not host.up(f't{w["conversation"].split(":")[1]}')]
        print(json.dumps({'running': len(host.running()), 'waiting': waiting, 'troubles': host.troubles}))
        return 0
    if a.action == 'moves':
        moves = move_topic.Moves(Host(json.loads(a.config.read_text())), sys.modules[__name__])
        if moves.conf is None:
            print('off: no moves in its configuration')
        else:
            moves.list()
        return 0
    work.mkdir(mode=0o700, exist_ok=True)
    with open(work / 'lock', 'w') as held:
        try:
            fcntl.flock(held, fcntl.LOCK_EX | (fcntl.LOCK_NB if a.action == 'tick' else 0))
        except BlockingIOError:
            return 0  # the tick before this one still opens a Topic
        if a.action == 'tick':
            try:
                conf = json.loads(a.config.read_text())
            except ValueError as e:
                broken({}, [f'{a.config.name} cannot be read: {e}'])
                raise
            return ticks(conf)
        if a.action == 'sweep':
            swept = sweep.Sweep(Host(json.loads(a.config.read_text())), sys.modules[__name__])
            if swept.moves.conf is None:
                sys.exit('off: no moves in its configuration')
            if a.name in ('start', 'stop') and (why := getattr(swept, a.name)()):
                sys.exit(f'not started: {why}')
            print(swept.report() if a.name == 'report' else json.dumps(swept.status(), indent=1))
            return 0
        if a.action == 'check':
            Host(json.loads(a.config.read_text())).common(now=True)
            print(json.loads((work / 'common.verdict').read_text())['said'])
            return 0
        if not (at / 'opening.json').exists():
            sys.exit(f'{a.name} was not opened here')
        host = Host(json.loads(a.config.read_text()))
        if a.action == 'close':
            done = host.stop(a.name, at)
            print((done.stdout + done.stderr).strip())
            return done.returncode
        record = json.loads((at / 'opening.json').read_text())
        # The next tick opens it: the alert stays until what came was taken.
        host.keep(at, {**record, 'state': 'opening', 'tries': 0, 'asked': True, 'fell': [], 'said': {}})
    return 0


if __name__ == '__main__':
    sys.exit(main())
