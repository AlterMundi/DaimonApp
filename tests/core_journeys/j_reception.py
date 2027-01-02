#!/usr/bin/env python3
"""The door of a being for the apps of its person (`daimon-reception`), with the
entries that take what it gives (#1787): the real programs, each as it runs, the
reference adapter and a fake Bot API. The door is a unit of a manager of this
test alone (tests/own_manager.py).

R1. what the person writes in the app is answered in its conversation, and the
    app reads both by the door. It is one original of the person, and says by
    which channel it came, whose unit gave it and with which permission. The
    same id again is nothing new; with other words, or for another conversation,
    it is refused. Words that come too late are not given.
R2. nobody but the main process of that unit gives it: not another process of
    the same user, nor one inside the group of the unit, nor when systemd does
    not say which one it is. Each refusal says why, and leaves nothing.
R3. the door ends and another one comes, as a new version does: the app goes on
    with the same device, and what was given is given once. When another release
    is in use it ends by itself.
R4. a conversation that sleeps: the general one leaves the words in its journal
    and has nothing of them, not in its core, its stream nor its turns. They are
    answered there, and say who received them. The same when the person chooses
    it by writing `#its name` first, to no conversation in particular.
R5. (only with the earlier release's programs) while that one is installed the door
    gives nothing, be it words, an order or a recording: the person is told which
    release it is, and nothing is written. The same where the releases cannot be
    looked at. Going back to it sets nothing aside, and it serves. Once it is
    retired, with another one of now beside this, the same message is taken, once.
R6. beside the messages: where each one stands, for who gave it and never
    "it did not arrive" when it is not known; what the Gateway has under the same
    id of the app, which changes nothing of what the door says, and the other way;
    the same message again, where it went first, whatever that is called now; a conversation that the person
    puts away, the same with another version of the door, comes back by itself
    with what they say there; what is wrong, until what was written is old; what
    the person may not do any more, which their device does not either.
    Of two phones that ask, the one that who takes care of the home lets in by
    its code, and no other, also if the door started again meanwhile.
R7. what was said aloud keeps its place: what is written after it waits until it
    is written down, which is asked once. One that another start of the entry cut,
    or that cannot be written down, is given as a file in its place, and that is said.
R8. an order is none of its words: what the Gateway makes of each thing that a
    person types (crates/daimon-engine-flag/tests/what-a-person-types.json), the
    door makes too, in the conversation that it says or in none. A stop phrase
    stops what works there. Each order is done or answered by who serves it, and
    no model reads it. The same recording many times at once is one.
R9. a file that a turn makes for the app alone: the person opens it there once the turn
    is settled, the core has let go of it and the entry has swept what was staged.
R10. (only with the programs of a release that has the door and does not write down a
    recording that comes with words and files) one of those that waits when the home goes
    back to it is given by it once, with the sound as a file, and is the same one after
    this release comes again, which does not write it down. This one gives the next with
    its sound as a file too if it cannot be written down, and says why.
R11. (only with the same programs, and what the web needs) the voice that the person
    chooses by the door, with the voices said as the runbook says: the web that is there
    reads, and so does one that starts again, with that voice if it is of the provider
    that it reads with and with its own if it is not. The home goes back to the door of
    that release, which opens with the same configuration and reads, and this one comes
    again with the voice that they chose.

usage: j_reception.py <daimon-entry> <daimon-reference-adapter> <telecodex (release)> [<earlier programs> [<programs of R10 and R11>]]
With them R5 runs, and R10 and R11 with the last ones, and no other.
(daimon-engine-flag, daimon-reception and daimon-stream are taken from beside daimon-entry)
"""
import concurrent.futures
import hashlib
import io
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
import uuid
import wave
from contextlib import closing

sys.path.insert(1, str(pathlib.Path(__file__).resolve().parents[1]))
import own_manager

if __name__ == '__main__':
    own_manager.own()

from harness import Releases, run
from j_app_stream import HUMAN, Gateway, core_sql
from j_files import BIN, CHAT, THREAD, Rig, wait

SECRET = 'A' * 43
ORIGIN = 'https://h.example'
PROGRAM = 'daimon-reception'
# What the other conversation is called.
NAMED = 'Ratios'


def listens(root):
    return str(root / 'entry.sock')


# Writes down what it is given, once it may, and says how many times it was asked.
HEARS = """import json,pathlib,sys,time
root=pathlib.Path(sys.argv[1]); asked=root/'heard'
json.loads(sys.stdin.read() or '{}')
with asked.open('a') as f: f.write('x')
end=time.time()+40
while (root/'slow').exists() and time.time()<end: time.sleep(.05)
if (root/'deaf').exists(): sys.exit('it hears nothing')
print(json.dumps({'text':'Hablado [fixture:reply=Oido]'}))"""


def rig(g):
    return Rig(app_stream={'store': str(g.db)}, door=listens, voice=hears)


def hears(root):
    return {'transcription_command': [sys.executable, '-c', HEARS, str(root)], 'timeout_seconds': 60}


def sound(n=0):
    with io.BytesIO() as out:
        with wave.open(out, 'wb') as to:
            to.setparams((1, 2, 16000, 0, 'NONE', None))
            to.writeframes(b'\x00\x20\x00\xe0' * (8000 + n))
        return out.getvalue()


def systemctl(*args):
    return subprocess.run(['systemctl', '--user', *args], capture_output=True, text=True, timeout=30)


def sha(text):
    return hashlib.sha256(text.encode()).hexdigest()


class Beside(Rig):
    """Another conversation of the same being: its entry has the flag store of the first."""

    def __init__(self, first, **config):
        self.first = first
        super().__init__(thread=THREAD + 1, flag_store=str(first.root / 'flag.sqlite'),
                         conversation={'id': f'{CHAT}:{THREAD + 1}', 'name': NAMED, 'harness': 'reference'}, **config)

    def flag(self, *args):
        if args[0] == 'assign':
            super().flag(*args)  # its relay looks at the store beside it
        return self.first.flag(*args)


class Door:
    """The door as its unit runs it, and a device of the person that asks it."""

    def __init__(self, g, main, *others):
        self.g, self.main, self.root = g, main, main.root / 'door'
        self.unit = f'daimon-reception-{uuid.uuid4().hex[:8]}'
        self.root.mkdir()
        (self.root / 'grants').mkdir()
        authority = sha(json.dumps(['app', ORIGIN, f'{ORIGIN}/x:app:human:1', 'human:1', HUMAN], separators=(',', ':')))
        grant = self.root / 'grants' / f'{sha(SECRET)}.json'
        grant.write_text(json.dumps({'schema': 'telecodex.companion-grant/v1', 'kind': 'app', 'scope': 'interaction_only', 'label': 'A phone',
                                     'device': 'phone', 'human': HUMAN, 'authority': authority, 'made': 1, 'expires': 1, 'csrf': SECRET}))
        grant.chmod(0o600)
        with closing(socket.socket()) as s:
            s.bind(('127.0.0.1', 0))
            self.port = s.getsockname()[1]
        self.index = g.db.with_name('being-stream.sqlite3')
        wait('the index', self.index.is_file)
        sessions = [g.moved, g.other]
        told = '\n'.join(json.dumps({'id': x.key, 'session': s, 'store': str(x.root / 'entry/core.sqlite'), 'name': x.key,
                                     'status': x.status.removeprefix('http://')}) for x, s in zip((main, *others), sessions))
        p = subprocess.run([str(BIN / 'daimon-stream'), 'knows', str(self.index), str(HUMAN)], input=told, capture_output=True, text=True, timeout=20)
        assert p.returncode == 0, p.stderr
        (self.root / 'reception-config.json').write_text(json.dumps({
            'person': str(HUMAN), 'index': str(self.index), 'main': main.key, 'listen': f'127.0.0.1:{self.port}', 'files': str(main.root / 'flag.sqlite'),
            'sounds': {'folder': str(self.root / 'sounds'), 'days': 30, 'most': 1 << 20},
            'alerts': str(self.root / 'person.json'), 'devices': {'folder': str(self.root / 'grants'), 'settings': str(self.root / 'web.toml')},
            'accepts': {'entry': '/x/'}, 'state': str(self.root / 'state')}))
        (self.root / 'state').mkdir(mode=0o700)
        (self.root / 'gateway.toml').write_text(f'startup_admin_ids = [{HUMAN}]\n[session_control]\nhuman_id = {HUMAN}\n')
        self.permits('artifact_access', 'alerts_access', 'workspace_access')
        for x in (main, *others):
            self.names(x, general=x is main)

    def permits(self, *what):
        """What the person may do now, as the web says it."""
        says = '\n'.join(f'{name} = true' for name in ('enabled', *what))
        (self.root / 'web.toml').write_text(
            f'origin = "{ORIGIN}"\nprefix = "/x"\napplication_id = "app"\nreceiver_config = "{self.root}/gateway.toml"\n'
            f'[shared_auth]\nhome_origin = "{ORIGIN}"\nhuman_ref = "human:1"\n{says}\n')

    def names(self, x, **more):
        (x.root / 'entry/reception.json').write_text(json.dumps({'unit': f'{self.unit}.service', **more}))

    def __enter__(self):
        self.version('first')
        return self

    def __exit__(self, *_):
        systemctl('kill', '--kill-whom=all', '--signal=KILL', self.unit)
        systemctl('stop', self.unit)

    def version(self, name, programs=BIN):
        """The door, from a release of that name that `current` points to, with its programs."""
        if not (self.root / 'current').is_symlink():
            own_manager.guard()  # before the first one: later the door itself is a unit there
        systemctl('stop', self.unit)
        release, current = self.root / name, self.root / 'current'
        release.mkdir(exist_ok=True)
        if not (release / PROGRAM).exists():
            (release / PROGRAM).hardlink_to(programs / PROGRAM) if (programs / PROGRAM).stat().st_dev == release.stat().st_dev else shutil.copy2(
                programs / PROGRAM, release / PROGRAM)
        new = self.root / 'next'
        new.symlink_to(name)
        new.replace(current)
        p = subprocess.run(['systemd-run', '--user', f'--unit={self.unit}', '--collect', str(current / PROGRAM), 'serve', str(self.root / 'reception-config.json')],
                           capture_output=True, text=True, timeout=30)
        assert p.returncode == 0, p.stderr
        wait('the door', lambda: self.ask('/v1/health', prefix='')[0] == 200)

    def ask(self, path, body=None, prefix='/api/gateway/v1'):
        headers = {'authorization': f'Companion {SECRET}', 'x-dashboard-csrf': SECRET, 'x-client-understands': '1', 'content-type': 'application/json'}
        data = None if body is None else json.dumps(body).encode()
        try:
            with urllib.request.urlopen(urllib.request.Request(f'http://127.0.0.1:{self.port}{prefix}{path}', data, headers), timeout=40) as r:
                return r.status, json.loads(r.read())
        except urllib.error.HTTPError as e:
            return e.code, json.loads(e.read())
        except (urllib.error.URLError, ConnectionError):  # also one that ends while it is asked
            return 0, None

    def speak(self, sound):
        """A recording, to the general conversation."""
        id = str(uuid.uuid4())
        code, said = self.speaks(sound, id)
        assert code == 200, said
        return id

    def speaks(self, sound, id):
        headers = {'authorization': f'Companion {SECRET}', 'x-dashboard-csrf': SECRET, 'x-client-understands': '1', 'content-type': 'audio/wav', 'x-input-id': id,
                   'x-input-binding': self.ask('/originals')[1]['binding'], 'x-audio-sha256': hashlib.sha256(sound).hexdigest()}
        try:
            with urllib.request.urlopen(urllib.request.Request(f'http://127.0.0.1:{self.port}/api/gateway/v1/voice', sound, headers), timeout=40) as r:
                return r.status, json.loads(r.read())
        except urllib.error.HTTPError as e:
            return e.code, json.loads(e.read())

    def places(self):
        """Each conversation, as an app names it to write there."""
        code, topics = self.ask('/topics')
        assert code == 200, topics
        return {t['id']: t['destination'] for t in topics['sessions']}

    def leaves(self, name, data, mime='text/plain'):
        """A file that a message will name."""
        said = {'file_id': str(uuid.uuid4()), 'sha256': hashlib.sha256(data).hexdigest(), 'name': name, 'mime': mime, 'size': len(data)}
        headers = {'authorization': f'Companion {SECRET}', 'x-dashboard-csrf': SECRET, 'x-client-understands': '1', 'x-file-reference': json.dumps(said).replace('"', '%22')}
        with urllib.request.urlopen(urllib.request.Request(f'http://127.0.0.1:{self.port}/api/gateway/v1/files', data, headers), timeout=40) as r:
            return json.loads(r.read())

    def give(self, text, id=None, to=None, ago=10, **more):
        """What the app sends, to the general conversation or to another."""
        id = id or str(uuid.uuid4())
        code, page = self.ask('/originals')
        assert code == 200, page
        body = {'binding': page['binding'], 'id': id, 'text': text, 'client': {'surface': 'daimonapp', 'device': 'phone'}, 'given_ago_ms': ago, **more}
        if to is not None:
            body['reply'] = self.places()[to]
        return id, *self.ask('/originals', body)

    def stream(self):
        code, page = self.ask('/stream?before=0')
        assert code == 200, page
        return page['items']


def originals(x, text):
    return [o for o in x.observe()['originals'] if o['text'].startswith(text)]


# One that connects, gives a line and tells the answer. Its group is the one that it is given.
GIVES = """import socket,sys,pathlib
if sys.argv[3]: pathlib.Path(sys.argv[3]).write_text('0')
s=socket.socket(socket.AF_UNIX); s.settimeout(30); s.connect(sys.argv[1]); s.sendall(sys.argv[2].encode()+b'\\n')
print(s.makefile().readline())"""


def gives(x, text, group=''):
    said = {'submit': {'to': x.key, 'id': str(uuid.uuid4()), 'person': str(HUMAN), 'text': text, 'is': 'words', 'grant': 'none', 'given_ago_ms': 1}}
    p = subprocess.run([sys.executable, '-c', GIVES, str(x.root / 'entry.sock'), json.dumps(said), group], capture_output=True, text=True, timeout=40)
    assert p.returncode == 0, p.stderr
    return json.loads(p.stdout)


def answered(door, x, id, reply):
    def there():
        events = door.stream()
        mine = [e for e in events if (e['doc'] or {}).get('event_id') == id]
        says = [e for e in events if e['kind'] == 'reply' and reply in (e['text'] or '')]
        done = any((e['doc'] or {}).get('phase') == 'answered' for e in mine)
        return (mine, says) if done and says else None
    try:
        return wait(f'the answer {reply} by the door', there, 25)
    except AssertionError as e:
        had = [(i['kind'], i['source'], i['text'], i['doc']) for i in door.stream()]
        raise AssertionError(f"{e}: the door has {had}; the core has {x.observe()['originals']}; {(x.root / 'entry.log').read_text()[-1500:]}") from e


def from_the_app():
    with Gateway() as g, rig(g) as x, Door(g, x) as door:
        text = 'Hola desde la app [fixture:reply=Hola a la app]'
        id, code, said = door.give(text)
        assert (code, said['phase'], said['id']) == (200, 'journaled', id), said
        mine, says = answered(door, x, id, 'Hola a la app')
        [original] = [e for e in mine if e['kind'] == 'original']
        assert original['text'] == text and original['doc']['role'] == 'human' and original['doc']['channel'] == 'conversation', original
        assert original['topic'] == g.topic == says[0]['topic'], (original, says)
        [o] = originals(x, 'Hola desde la app')
        assert o['author'] == {'kind': 'human', 'id': str(HUMAN)}, o
        kept = core_sql(x, "SELECT body FROM docs WHERE kind='original'")
        [proof] = [b for (b,) in kept if text in b]
        for part in ('"channel":"app"', f'{door.unit}.service', PROGRAM, sha(SECRET)):
            assert part in proof.replace('\\"', '"').replace('": "', '":"'), (part, proof)
        assert SECRET not in proof.replace(sha(SECRET), ''), proof
        # again, and with other words
        _, code, said = door.give(text, id)
        assert (code, said.get('phase')) == (200, 'journaled'), said
        _, code, said = door.give('Otra cosa', id)
        assert (code, said['code']) == (409, 'not_submitted') and 'identity' in said['detail'], said
        time.sleep(2)
        assert len(originals(x, 'Hola desde la app')) == 1 and not originals(x, 'Otra cosa'), x.observe()['originals']
        # the Topic of the person in Telegram shows what they wrote, with its client, and the answer
        told = x.texts('Hola a la app')
        assert told.count('Hola a la app') == 1 and len(told) == 2 and told[0].endswith(text) and told[0] != text, told
        # a late order is none, and words alone may be one
        for late in ('/stop', 'stop that'):
            _, code, said = door.give(late, ago=60_000)
            assert code == 409 and 'too late' in said['detail'], said


def only_the_door():
    with Gateway() as g, rig(g) as x, Door(g, x) as door:
        group = systemctl('show', door.unit, '-p', 'ControlGroup', '--value').stdout.strip()
        inside = f'/sys/fs/cgroup{group}/cgroup.procs'
        assert pathlib.Path(inside).exists(), inside
        for where in ('', inside):
            answer = gives(x, 'I am not the door', where)
            assert 'does not come from the door' in answer.get('refused', ''), answer
        # systemd does not say it
        (x.root / 'bin').mkdir(exist_ok=True)
        fake = x.root / 'bin/systemctl'
        fake.write_text('#!/bin/sh\necho "no manager" >&2\nexit 1\n')
        fake.chmod(0o755)
        _, code, said = door.give('Nobody knows who gives this')
        assert code == 409 and said['reason'], said
        fake.unlink()
        # one that names no door takes nothing
        (x.root / 'entry/reception.json').rename(x.root / 'away.json')
        _, code, said = door.give('There is no door')
        assert code == 409 and 'no door for apps' in said['detail'], said
        (x.root / 'away.json').rename(x.root / 'entry/reception.json')
        id, code, said = door.give('The door [fixture:reply=Abierta]')
        assert code == 200, said
        answered(door, x, id, 'Abierta')
        assert [o['text'] for o in x.observe()['originals']] == ['The door [fixture:reply=Abierta]'], x.observe()['originals']


def another_version():
    with Gateway() as g, rig(g) as x, Door(g, x) as door:
        main = systemctl('show', door.unit, '-p', 'MainPID', '--value').stdout.strip()
        id, code, _ = door.give('One [fixture:reply=Uno]')
        assert code == 200
        answered(door, x, id, 'Uno')
        for n, (version, reply) in enumerate((('second', 'Dos'), ('first', 'Tres')), 2):
            door.version(version)
            now = systemctl('show', door.unit, '-p', 'MainPID', '--value').stdout.strip()
            assert now != main, now
            main = now
            _, code, _ = door.give('One [fixture:reply=Uno]', id)
            assert code == 200
            other, code, _ = door.give(f'Number {n} [fixture:reply={reply}]')
            assert code == 200
            answered(door, x, other, reply)
        # killed, and nobody is there
        systemctl('stop', door.unit)
        assert door.ask('/stream?before=0')[0] == 0
        door.version('first')
        assert len(originals(x, 'One')) == 1 and len(x.observe()['originals']) == 3
        # the entry ends in between, and is not taken for another
        x.entry.kill()
        x.entry.wait(10)
        lost, code, said = door.give('Is somebody there? [fixture:reply=Cuatro]')
        assert code == 409 and 'nobody is there' in said['detail'], said
        x.start()
        _, code, _ = door.give('Is somebody there? [fixture:reply=Cuatro]', lost)
        assert code == 200
        answered(door, x, lost, 'Cuatro')
        # another release is in use: it ends by itself, for its unit to start that one
        (door.root / 'third').mkdir()
        shutil.copy2(BIN / PROGRAM, door.root / 'third' / PROGRAM)
        (door.root / 'next').symlink_to('third')
        (door.root / 'next').replace(door.root / 'current')
        wait('the door of the release before ends', lambda: door.ask('/v1/health', prefix='')[0] == 0)


def asleep():
    with Gateway() as g, rig(g) as x, Beside(x, app_stream={'store': str(g.db)}, door=listens) as y, Door(g, x, y) as door:
        other = g.topics[g.other]
        id, code, said = door.give('Awake [fixture:reply=Despierta]', to=other)
        assert code == 200, said
        answered(door, y, id, 'Despierta')
        y.entry.kill()
        y.entry.wait(10)
        word = 'palabras-de-la-que-duerme'
        id, code, said = door.give(f'{word} [fixture:reply=Buen dia]', to=other)
        assert (code, said.get('phase')) == (200, 'journaled'), said
        _, code, _ = door.give(f'{word} [fixture:reply=Buen dia]', id, to=other)
        assert code == 200
        # the general one goes on, and has nothing of it
        mine, code, _ = door.give('Mine [fixture:reply=Lo mio]')
        assert code == 200
        answered(door, x, mine, 'Lo mio')
        assert word not in json.dumps(x.observe()), 'the general conversation has words of another'
        kept = [row for (table,) in core_sql(x, "SELECT name FROM sqlite_schema WHERE type='table'") for row in core_sql(x, f'SELECT * FROM "{table}"')]
        assert word not in str(kept), 'the core of the general conversation has words of another'
        assert not [e for e in door.stream() if word in (e['text'] or '')]
        y.start()
        mine, _ = answered(door, y, id, 'Buen dia')
        assert {e['topic'] for e in mine} == {other}, mine
        [o] = originals(y, word)
        [proof] = [b for (b,) in core_sql(y, "SELECT body FROM docs WHERE kind='original'") if word in b]
        assert x.key in proof, proof
        assert len(x.observe()['originals']) == 1 and not x.texts('Buen dia')
        # chosen by its name, and the same id is not of the general one
        y.entry.kill()
        y.entry.wait(10)
        word = 'palabras-por-su-nombre'
        id, code, said = door.give(f'#{NAMED} {word} [fixture:reply=Me llamaste]')
        assert code == 200, said
        _, code, said = door.give('Hola', id)
        assert code == 409 and 'identity' in said['detail'], said
        _, code, said = door.give(f'#{NAMED}')
        assert code == 409, said
        time.sleep(1)
        kept = [row for (table,) in core_sql(x, "SELECT name FROM sqlite_schema WHERE type='table'") for row in core_sql(x, f'SELECT * FROM "{table}"')]
        assert word not in str(kept), 'the core of the general conversation has words of another'
        y.start()
        answered(door, y, id, 'Me llamaste')
        [o] = originals(y, word)
        assert NAMED not in o['text'] and len(x.observe()['originals']) == 1, o


def by_the_gateway(door, x, y, other):
    """The Gateway has something under the same id of the app: waiting, told to its person, or only in the core. Each way
    has its own, and what the door says is the same whatever the other one has. An app changes of way with nothing in doubt,
    so this is what would be if one did not."""
    store, files = x.root / 'flag.sqlite', x.root / 'flag.sqlite.files'
    spoken, at = sound(7), {x.key: None, y.key: other}
    files.mkdir(0o700, exist_ok=True)
    (files / sha256(spoken)).write_bytes(spoken)
    (files / sha256(spoken)).chmod(0o600)
    beside = {'name': 'voice.wav', 'media_type': 'audio/wav', 'sha256': sha256(spoken)}
    for rig_, dedup, entry, kind, more in (
            (y, 'instruction:{}', 'session_request', 'return', {}),
            (x, 'web:{}', 'web', 'human', {}),
            (x, 'web:{}', 'web', 'human', {'files': [beside]})):
        id, text = str(uuid.uuid4()), f'By both {uuid.uuid4().hex} [fixture:reply=Por los dos]'
        own, first = str(uuid.uuid4()) if entry == 'session_request' else id, bool(more)
        item = {'text': text, 'author': HUMAN, 'client': {'surface': 'daimonapp'}, 'return': {'surface': 'web', 'conversation': x.key, 'message': id},
                **({'instruction': own, 'dedup': dedup.format(own)} if own != id else {'client_id': id}), **more}

        def there(text=text, rig_=rig_):
            return [o for o in rig_.observe()['originals'] if text in o['text']]

        def by_the_door(when):
            _, code, said = door.give(text, id, to=at[rig_.key])
            assert (code, said.get('phase')) == (200, 'journaled'), (when, said)
            _, code, said = door.give('Another thing', id, to=at[rig_.key])
            assert code == 409 and 'identity' in said['detail'], (when, said)
            code, said = door.ask(f'/originals/{id}')
            assert (code, said['conversation'], said['sha256']) == (200, rig_.key, sha(text)), (when, said)
        if first:  # By the door before the Gateway has one with a file, which is none of it.
            by_the_door('alone')
            wait('its conversation has it', lambda: len(there()) == 1)
        with closing(sqlite3.connect(store, timeout=10)) as flag, flag:
            flag.execute('INSERT INTO journal(conversation,entry,kind,dedup,payload,at) VALUES(?,?,?,?,?,?)',
                         (rig_.key, entry, kind, dedup.format(own), json.dumps(item), int(time.time() * 1000)))
        wait('its conversation has that of the Gateway', lambda: len(there()) == 1 + first)
        if not first:
            code, said = door.ask(f'/originals/{id}')
            assert (code, said['code']) == (409, 'original_not_known'), said
        by_the_door('its row is there')
        wait('its conversation has both', lambda: len(there()) == 2)
        assert {(o['dedup'], bool(o.get('attachments'))) for o in there()} == {
            (f'door:{id}', False), (dedup.format(own), bool(more))} or not more, there()
        wait('it was applied', lambda: flagged(store, 'SELECT 1 FROM journal WHERE dedup=? AND applied=1', dedup.format(own)))
        with closing(sqlite3.connect(store, timeout=10)) as flag, flag:
            flag.execute("INSERT INTO told SELECT seq,conversation,entry,kind,dedup,payload,at,'x',at FROM journal WHERE dedup=?", (dedup.format(own),))
            flag.execute('DELETE FROM journal WHERE dedup=?', (dedup.format(own),))
        by_the_door('its person was told')
        with closing(sqlite3.connect(store, timeout=10)) as flag, flag:
            flag.execute('DELETE FROM told WHERE dedup=?', (dedup.format(own),))
        by_the_door('only the core has it')
        time.sleep(.5)
        assert len(there()) == 2, there()


def where_it_went(door, x, y, other):
    """It is where it went first: the journal forgot it, and that conversation is called, or named by the app, in another way."""
    store = x.root / 'flag.sqlite'
    for chosen in (False, True):
        text = f'To where it went {uuid.uuid4().hex} [fixture:reply=Aca estoy]'
        text = text if chosen else f'#{NAMED} {text}'
        body = {'binding': door.ask('/originals')[1]['binding'], 'id': str(uuid.uuid4()), 'text': text, 'given_ago_ms': 5,
                **({'reply': door.places()[other]} if chosen else {})}
        code, said = door.ask('/originals', body)
        assert code == 200, said
        words = text.removeprefix(f'#{NAMED} ')
        wait('it is there', lambda: len(originals(y, words)) == 1)
        wait('it was applied', lambda: flagged(store, 'SELECT 1 FROM journal WHERE dedup=? AND applied=1', f"door:{body['id']}"))
        answered(door, y, body['id'], 'Aca estoy')  # its entry writes the index again at each change
        with closing(sqlite3.connect(store, timeout=10)) as flag, flag:
            flag.execute('DELETE FROM journal WHERE dedup=?', (f"door:{body['id']}",))
            if not chosen:
                flag.execute("UPDATE conversations SET name='Moved' WHERE id=?", (y.key,))
                assert flag.execute('SELECT changes()').fetchone() == (1,)
        if chosen:
            with closing(sqlite3.connect(door.index, timeout=10)) as index, index:
                index.execute('UPDATE conversations SET topic=? WHERE id=?', ('f' * 32, y.key))
                assert index.execute('SELECT changes()').fetchone() == (1,)
        try:
            code, said = door.ask('/originals', body)
            assert (code, said.get('phase')) == (200, 'journaled'), said
            code, said = door.ask('/originals', {**body, 'text': text + ' more'})
            assert code == 409 and 'identity' in said['detail'], said
            code, said = door.ask(f"/originals/{body['id']}")
            assert (code, said['conversation'], said['sha256']) == (200, y.key, sha(words)), said
            # as another one it goes nowhere that it does not name
            code, said = door.ask('/originals', {**body, 'id': str(uuid.uuid4())})
            assert (code == 409) if chosen else (code == 200), said
        finally:
            with closing(sqlite3.connect(store, timeout=10)) as flag, flag:
                flag.execute('UPDATE conversations SET name=? WHERE id=?', (NAMED, y.key))
            with closing(sqlite3.connect(door.index, timeout=10)) as index, index:
                index.execute('UPDATE conversations SET topic=? WHERE id=?', (other, y.key))
        time.sleep(.5)
        assert len(originals(y, words)) == 1 and not originals(x, words), 'it was given twice'


def flagged(store, sql, *of):
    with closing(sqlite3.connect(store, timeout=10)) as flag:
        return flag.execute(sql, of).fetchone()


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def beside_the_messages():
    with Gateway() as g, rig(g) as x, Beside(x, app_stream={'store': str(g.db)}, door=listens) as y, Door(g, x, y) as door:
        other = g.topics[g.other]
        text = 'Awake [fixture:reply=Despierta]'
        id, code, said = door.give(text, to=other)
        assert code == 200, said
        answered(door, y, id, 'Despierta')
        code, here = door.ask(f'/originals/{id}')
        assert (code, here['id'], here['conversation'], here['topic'], here['sha256']) == (200, id, y.key, other, sha(text)), here
        assert here['turn']['state'] == 'completed', here
        code, said = door.ask(f'/originals/{uuid.uuid4()}')
        assert (code, said['code']) == (409, 'original_not_known'), said
        by_the_gateway(door, x, y, other)
        where_it_went(door, x, y, other)
        # without its journal it is not known, and not said to be lost
        store, hidden = x.root / 'flag.sqlite', x.root / 'flag.hidden'
        store.rename(hidden)
        code, said = door.ask(f'/originals/{id}')
        hidden.rename(store)
        assert code == 503 and 'code' not in said, said

        # what was said aloud is there as words, and its sound is kept for some time
        said_id = door.speak(sound())
        answered(door, x, said_id, 'Oido')
        [receipt] = wait('the receipt of the recording', lambda: list((door.root / 'sounds').glob('*.json')))
        kept = json.loads(receipt.read_text())
        assert kept['source'] == {'id': said_id, 'conversation': x.key}, kept
        assert (door.root / 'sounds' / kept['audio_sha256']).read_bytes() == sound()

        # said beside what was written and a file: one message with the three, and its sound is kept too
        note = door.leaves('voice', sound(7), 'audio/wav')
        picture = door.leaves('a.txt', b'what is in it')
        both, code, said = door.give('Written', files=[{**note, 'spoken': True}, picture])
        assert code == 200, said
        answered(door, x, both, 'Oido')
        [it] = [o for o in x.observe()['originals'] if (o['dedup'] or '').endswith(both)]
        assert it['text'] == 'Written\n\nTranscripción automática · Automatic voice transcript:\nHablado [fixture:reply=Oido]', it
        assert [f['name'] for f in it['attachments']] == ['a.txt'], it
        assert door.give('Written', id=both, files=[note, picture])[1] == 200
        assert len([o for o in x.observe()['originals'] if (o['dedup'] or '').endswith(both)]) == 1
        wait('the sound of it', lambda: (door.root / 'sounds' / note['sha256']).exists())

        # put away, and brought back
        def lists():
            both = door.ask('/topics'), door.ask('/topics?archived=true')
            assert [code for code, _ in both] == [200, 200], both
            return [{t['id'] for t in page['sessions']} for _, page in both]
        to = [t for t in door.ask('/topics')[1]['sessions'] if t['id'] == other][0]['destination']
        assert lists() == [{g.topic, other}, set()], lists()
        assert door.ask(f'/topics/{g.topic}/archive', {'archived': True})[0] == 409
        assert door.ask(f'/topics/{other}/archive', {'archived': True}) == (200, {'archived': True})
        assert lists() == [{g.topic}, {other}], lists()
        door.version('second')
        assert lists() == [{g.topic}, {other}], lists()
        # what the person says there brings it back, also with where it was known from before
        late = {'binding': door.ask('/originals')[1]['binding'], 'id': str(uuid.uuid4()), 'text': 'Late [fixture:reply=Tarde]', 'reply': to}
        code, said = door.ask('/originals', late)
        assert code == 200, said
        answered(door, y, late['id'], 'Tarde')
        wait('it is in the list again', lambda: lists() == [{g.topic, other}, set()])
        # and so does what they say by another way
        assert door.ask(f'/topics/{other}/archive', {'archived': True}) == (200, {'archived': True})
        assert lists() == [{g.topic}, {other}], lists()
        y.say('From Telegram [fixture:reply=Sigue]')
        wait('it is in the list again', lambda: lists() == [{g.topic, other}, set()])

        # what is wrong
        path, now = door.root / 'person.json', time.time()
        assert door.ask('/alerts')[1]['state'] == 'unknown'
        one = {'id': 'a' * 32, 'since': 1, 'needs_you': True, 'title': 'La voz', 'meaning': 'No lee', 'next': 'Nadie'}
        for until, state, count in ((now + 300, 'known', 1), (now - 1, 'unknown', 0)):
            path.write_text(json.dumps({'observed_at': now, 'valid_until': until, 'language': 'es', 'alerts': {'es': [one]}}))
            code, said = door.ask('/alerts?language=es-AR')
            assert (code, said['state'], len(said['alerts'])) == (200, state, count), said

        # the person may not see them any more, nor the list: the same device asks
        has = lambda: set(door.ask('')[1]['operations'])  # noqa: E731
        before = has()
        door.permits('artifact_access')
        assert before - has() == {'alert.list', 'topic.list', 'topic.archive'}, before - has()
        assert [door.ask(path)[0] for path in ('/alerts', '/topics', '/stream?before=0')] == [403, 403, 200]
        door.permits('artifact_access', 'alerts_access', 'workspace_access')
        assert has() == before

        # who takes care of the home sees that this one comes by here, and not with what credential
        said = subprocess.run([str(BIN / PROGRAM), 'devices', str(door.root / 'reception-config.json')], capture_output=True, text=True, timeout=20)
        one = json.loads(said.stdout)
        assert (one['label'], one['by']) == ('A phone', 'door') and sha(SECRET) not in said.stdout, said

        # two phones ask, the door starts again, and who takes care of the home lets one in by its code
        def program(*args):
            p = subprocess.run([str(BIN / PROGRAM), args[0], str(door.root / 'reception-config.json'), *args[1:]], capture_output=True, text=True, timeout=20)
            return p.returncode, [json.loads(line) for line in p.stdout.splitlines()]
        new = {name: secrets.token_urlsafe(32) for name in ('The phone of Amelie', 'Another')}
        codes = {}
        for name, secret in new.items():
            code, said = door.ask('/devices/ask', {'challenge': sha(secret), 'label': name, 'device': 'phone'})
            assert code == 200, said
            codes[name] = said['code']
        by = ('--operator', 'human:telegram:1', '--authorization', 'Nicolás, by CompAII')
        door.version('second')
        code, (said,) = program('accept', *by)
        assert (code, said['state'], {o['label']: o['code'] for o in said['waiting']}) == (1, 'choose', codes), said
        code, (said,) = program('accept', codes['The phone of Amelie'], *by)
        assert (code, said['state'], said['device']['label']) == (0, 'accepted', 'The phone of Amelie'), said
        claim = lambda name: door.ask('/devices/claim', {'secret': new[name]})[1]['state']  # noqa: E731
        assert [claim(name) for name in new] == ['accepted', 'waiting']
        assert [o['label'] for o in program('asks')[1]] == ['Another']
        assert program('accept', codes['The phone of Amelie'], *by) == (1, [{'state': 'nobody'}])
        assert {o['label']: o['approved'] and o['approved']['operator'] for o in program('devices')[1]} == {'A phone': None, 'The phone of Amelie': by[1]}

        # it is taken back at the Home: the next thing that it asks is refused, and nothing of it is given
        (door.root / 'grants' / f'{sha(SECRET)}.json').unlink()
        assert [door.ask(path)[0] for path in ('', '/topics', '/stream?before=0')] == [401, 401, 401]
        late = {**late, 'id': str(uuid.uuid4()), 'text': 'After it was taken back'}
        assert door.ask('/originals', late)[0] == 401 and not originals(y, late['text']) and not originals(x, late['text'])


def spoken_in_order():
    with Gateway() as g, rig(g) as x, Door(g, x) as door:
        slow, asked = x.root / 'slow', x.root / 'heard'

        def first_words():
            return [o['text'].split(' [')[0] for o in x.observe()['originals']]

        def waits(n, text):
            """One that is being written down, and what is written after it."""
            slow.touch()
            first = door.speak(sound(n))
            wait('it is being written down', lambda: asked.exists() and len(asked.read_text()) == n + 1)
            then, code, said = door.give(text)
            assert code == 200, said
            time.sleep(2)
            return first, then
        first, then = waits(0, 'Despues [fixture:reply=Lo escrito]')
        assert not first_words(), 'what was written went before what was said'
        slow.unlink()
        answered(door, x, first, 'Oido')
        answered(door, x, then, '')  # Maybe with the one before.
        assert first_words() == ['Hablado', 'Despues'], first_words()
        # said again it is the same, and is not written down again; another sound is not it, nor words
        code, said = door.speaks(sound(), first)
        assert code == 200, said
        for code, said in (door.speaks(sound(9), first), door.give('Hablado', first)[1:]):
            assert (code, said['code']) == (409, 'not_submitted') and 'identity' in said['detail'], said
        assert asked.read_text() == 'x' and len(first_words()) == 2

        def a_file(id):
            return [b for (b,) in core_sql(x, "SELECT body FROM docs WHERE kind='original'") if id in b and 'voice.wav' in b]
        # the entry starts again meanwhile: that is not asked twice, and keeps its place as a file
        lost, then = waits(1, 'Y despues [fixture:reply=Lo otro]')
        x.entry.kill()
        x.entry.wait(10)
        slow.unlink()
        x.start()
        answered(door, x, then, '')
        assert first_words() == ['Hablado', 'Despues', '', 'Y despues'] and a_file(lost), first_words()
        assert asked.read_text() == 'xx'
        # nobody can write it down
        (x.root / 'deaf').touch()
        lost = door.speak(sound(2))
        wait('it is given as a file', lambda: len(first_words()) == 5 and a_file(lost))
        wait('the app says so', lambda: [e for e in door.stream() if 'No se pudo transcribir' in (e['text'] or '')])


TYPED = pathlib.Path(__file__).resolve().parents[2] / 'crates/daimon-engine-flag/tests/what-a-person-types.json'


def orders():
    with Gateway() as g, rig(g) as x, Beside(x, app_stream={'store': str(g.db)}, door=listens) as y, Door(g, x, y) as door:
        other, store = g.topics[g.other], x.root / 'flag.sqlite'

        def came(id):
            """What was written of it, wherever: the conversation, and what it is."""
            with closing(sqlite3.connect(store)) as flag:
                rows = [row for table in ('journal', 'commands') for row in flag.execute(
                    f'SELECT conversation, kind, payload FROM {table} WHERE dedup = ?', (f'door:{id}',))]
            found = []
            for where, kind, it in rows:
                it = json.loads(it)
                what = f"{it['command']} {it['args']}".strip() if it.get('op') == 'command' else it.get('op') or 'words'
                assert it['author'] == HUMAN and (kind == 'human') == (what == 'words'), (kind, it)
                found.append((where, what))
            return found

        # it works there, and a phrase stops it
        held, code, said = door.give('Long work [fixture:hold]', to=other)
        assert code == 200, said
        wait('it works', lambda: (door.ask(f'/originals/{held}')[1]['turn'] or {}).get('state') == 'running')
        for refused in (f'#t{THREAD + 900} /stop', f'#{NAMED}x pará'):
            _, code, said = door.give(refused, to=other)
            assert code == 409 and 'nothing was changed' in said['detail'], said
        for words in ('#Stop now', '#Stop'):
            id, code, said = door.give(words, to=other)
            assert code == 200 and came(id) == [(y.key, 'words')], (said, came(id))
        time.sleep(1)
        assert door.ask(f'/originals/{held}')[1]['turn']['state'] == 'running'
        stop, code, said = door.give('pará', to=other)
        assert code == 200, said
        wait('it stopped', lambda: door.ask(f'/originals/{held}')[1]['turn']['state'] == 'interrupted')
        assert not originals(y, 'pará') and not originals(x, 'pará'), 'the model has the order as words'
        code, here = door.ask(f'/originals/{stop}')
        assert (code, here['conversation'], here['text'], here['sha256']) == (200, y.key, 'pará', sha('pará')), here
        assert door.give('pará', stop, to=other)[1] == 200 and len(came(stop)) == 1

        # each thing that a person types: these two are the general one and Bee
        table = json.loads(TYPED.read_text())
        ids = {'7': (x.key, g.topic), '8': (y.key, other)}
        gone = {'source': 'session:' + 'a' * 32, 'revision': 'b' * 64}
        names = {'#Bee': f'#{NAMED}', '#bee': f'#{NAMED.lower()}', '#Home': '#Files', '#t7': f'#t{THREAD}', '#t8': f'#t{THREAD + 1}', '#t9 ': f'#t{THREAD + 800} '}
        places, file = door.places(), door.leaves('a.txt', b'abc')
        for row in table['rows']:
            text = row['text']
            text = re.sub('|'.join(names), lambda of: names[of.group()], text)  # At once: one is named as another was.
            more = {'files': [file]} if row.get('file') else {}
            if row.get('chosen'):
                more['reply'] = places[ids[row['chosen']][1]] if row['chosen'] in ids else gone
            id, code, said = door.give(text, ago=row.get('ago', 5), **more)
            want = [(ids[row['to']][0], row.get('door', row['as']))] if 'to' in row else []
            assert (code == 200, came(id)) == (bool(want), want), (row, text, code, said, came(id))

        # an order is done or answered by who serves it, and no model has it: also one that it does not have
        def told(rig_, id):
            return [b for (b,) in core_sql(rig_, "SELECT body FROM docs WHERE kind='delivery'") if f'door:{id}' in b]
        for chosen in (None, other):
            rig_ = y if chosen else x
            for text in ('/goal', '/goal pause', '/renew later', '/icon', '/resume later', '/stop it', '/nothing of ours', '/status'):
                id, code, said = door.give(text, to=chosen)
                assert code == 200, (text, said)
                # Telegram is asked for its icons, when its turn comes: until then it is owed
                owed = lambda: text == '/icon' and any(id in f.read_text() for f in rig_.root.rglob('settings.json'))  # noqa: E731
                wait(f'{text} is answered', lambda: told(rig_, id) or owed())
                assert not [b for (b,) in core_sql(rig_, "SELECT body FROM docs WHERE kind='original'") if id in b], f'the model has {text}'
            for text in ('/cancel', '/cancel all'):
                id, code, said = door.give(text, to=chosen)
                assert (code, said['code']) == (409, 'not_submitted') and 'Nothing was withdrawn' in said['detail'], (text, said)
                assert not came(id) and not [b for (b,) in core_sql(rig_, "SELECT body FROM docs WHERE kind='original'") if id in b], text

        # one that the app says again before it hears the answer, and others with the same sound
        same, many = str(uuid.uuid4()), sound(3)
        ids = [same] * 4 + [str(uuid.uuid4()) for _ in range(4)]
        with concurrent.futures.ThreadPoolExecutor(len(ids)) as at_once:
            told = list(at_once.map(lambda id: door.speaks(many, id), ids))
        assert [(code, said.get('phase')) for code, said in told] == [(200, 'journaled')] * len(ids), told
        for id in ids:
            assert came(id) == [(x.key, 'words')] and door.ask(f'/originals/{id}')[0] == 200, came(id)
        [kept] = [p for p in (x.root / 'flag.sqlite.files').iterdir() if p.name == hashlib.sha256(many).hexdigest()]
        assert kept.read_bytes() == many
        # the recordings of what was said: one receipt for each, also said again
        receipts = lambda: len(list((door.root / 'sounds').glob('*.json')))  # noqa: E731
        assert receipts() == 5, receipts()
        time.sleep(1.1)
        assert door.speaks(many, same)[0] == 200 and receipts() == 5, receipts()


def a_file_for_the_app():
    with Gateway() as g, rig(g) as x, Door(g, x) as door:
        door.give('Hazlo [fixture:file=modelo.glb]')

        def made():
            return [(e['seq'], f) for e in door.stream() if e['kind'] == 'reply' for f in e['doc'].get('files') or []]
        [(seq, file)] = wait('its row', made)
        digest = f'sha256:{file["sha256"]}'
        wait('the core lets go of it', lambda: core_sql(x, f"SELECT count(*) FROM files WHERE digest='{digest}'") == [(0,)])
        staged = x.root / 'flag.sqlite.files'
        assert list(staged.iterdir())
        for path in staged.iterdir():
            os.utime(path, (time.time() - 31 * 24 * 3600,) * 2)
        x.restart()
        wait('the sweep', lambda: not list(staged.iterdir()))
        with urllib.request.urlopen(urllib.request.Request(f'http://127.0.0.1:{door.port}/api/gateway/v1/stream/{seq}/files/{file["sha256"]}',
                                                           headers={'authorization': f'Companion {SECRET}', 'x-client-understands': '1'}), timeout=40) as r:
            assert hashlib.sha256(r.read()).hexdigest() == file['sha256']


def with_the_earlier():
    """Words, an order and a recording, each with the earlier release installed, with it serving, and once it is retired."""
    with Gateway() as g, rig(g) as x, Door(g, x) as door:
        config = str(x.root / 'entry.json')

        def asks(program, *args):
            p = subprocess.run([str(program), *args], capture_output=True, text=True, timeout=40)
            assert p.returncode in (0, 1), p.stderr
            return json.loads(p.stdout)

        def journal(sql):
            with closing(sqlite3.connect(x.root / 'flag.sqlite', timeout=10)) as flag:
                return flag.execute(sql).fetchall()

        def all_of_it():
            tables = ('journal', 'journal_aside', 'commands', 'told', 'given')
            return {t: journal(f'SELECT * FROM {t} ORDER BY 1') for t in tables}, [o['text'] for o in x.observe()['originals']]

        def refused(why):
            """Nothing of what is given is anywhere, and the person is told which release it is."""
            was, ids = all_of_it(), []
            for text in ('Nobody has this [fixture:reply=Ahora si]', '/stop'):
                id, code, said = door.give(text)
                assert code == 409 and why in json.dumps(said), (code, said)
                ids.append(id)
            code, said = door.speaks(sound(), str(uuid.uuid4()))
            assert code == 409 and why in json.dumps(said), (code, said)
            time.sleep(2)
            assert all_of_it() == was, (was, all_of_it())
            assert not (x.root / 'heard').exists()
            return ids[0]
        id, code, _ = door.give('Before [fixture:reply=Antes]')
        assert code == 200
        answered(door, x, id, 'Antes')
        # It is installed and nobody opened it: what would be taken now could be given to it later.
        RELEASES.install('earlier', EARLIER)
        refused('earlier')
        x.entry.kill()
        x.entry.wait(10)
        number = str(asks(EARLIER / 'daimon-entry', 'takes-over', config)['state'])
        aside = journal('SELECT * FROM journal_aside')
        said = asks(BIN / 'daimon-entry', 'rollback-check', config, '--for', number)
        assert said['ok'] and journal('SELECT * FROM journal_aside') == aside == [], said
        x.start(EARLIER / 'daimon-entry')
        x.say('With the earlier [fixture:reply=Con la anterior]')
        wait('the earlier one answers', lambda: x.texts('Con la anterior'))
        assert door.give('Given to the earlier')[1] in (409, 503)
        assert not originals(x, 'Given to the earlier')
        x.entry.kill()
        x.entry.wait(10)
        x.start()
        lost = refused('earlier')
        # Another one that knows it may come, and this one may go back to it.
        RELEASES.retire('earlier')
        RELEASES.install('another', BIN)
        away = RELEASES.at.with_name(f'{RELEASES.at.name}-away')
        RELEASES.at.rename(away)
        try:
            refused(str(RELEASES.at))  # which ones there are is not known
        finally:
            away.rename(RELEASES.at)
        _, code, _ = door.give('Nobody has this [fixture:reply=Ahora si]', lost)
        assert code == 200
        answered(door, x, lost, 'Ahora si')
        RELEASES.retire('another')


def note_with_files_goes_back():
    earlier = pathlib.Path(sys.argv[5]) / 'daimon-entry'
    RELEASES.install('door', earlier.parent)  # it has the door: what is given may go back to it
    with Gateway() as g, rig(g) as x, Door(g, x) as door:
        def stops():
            x.entry.kill()
            x.entry.wait(10)

        def gives(text, n):
            files = [door.leaves('voice', sound(n), 'audio/wav') | {'spoken': True}, door.leaves('a.txt', b'what is in it')]
            id, code, said = door.give(text, files=files)
            assert code == 200, said
            return id

        def those(id):
            return [(o['text'], sorted(f['name'] for f in o['attachments'])) for o in x.observe()['originals'] if (o['dedup'] or '').endswith(id)]
        # it waits to be written down, and the home goes back
        (x.root / 'slow').touch()
        text = 'Written [fixture:reply=Visto]'
        id = gives(text, 7)
        wait('it is being written down', (x.root / 'heard').exists)
        assert not those(id)
        stops()

        def asks(program, *args):
            p = subprocess.run([str(program), *args], capture_output=True, text=True, timeout=40)
            return json.loads(p.stdout)
        config = str(x.root / 'entry.json')
        said = asks(BIN / 'daimon-entry', 'rollback-check', config, '--for', str(asks(earlier, 'takes-over', config)['state']))
        assert said['ok'], said
        x.start(earlier)
        answered(door, x, id, 'Visto')
        once = [(text, ['a.txt', 'voice'])]
        assert those(id) == once, those(id)
        # this one comes again, and serves what is written after it
        stops()
        (x.root / 'slow').unlink()
        (x.root / 'deaf').touch()
        x.start()
        then = gives('After [fixture:reply=Leido]', 9)
        answered(door, x, then, 'Leido')
        assert those(id) == once and (x.root / 'heard').read_text() == 'xx', (those(id), (x.root / 'heard').read_text())
        # and that one could not be written down: nothing of it is lost
        [(text, names)] = those(then)
        assert text.startswith('After ') and names == ['a.txt', 'voice'], (text, names)
        wait('the person reads why', lambda: [e for e in door.stream() if 'No se pudo transcribir la grabación' in (e['text'] or '')])
    RELEASES.retire('door')


# Reads aloud: it says by which provider and with which voice.
READS = """import hashlib,json,pathlib,sys
json.loads(sys.stdin.read())
made=json.loads(pathlib.Path(sys.argv[3]).read_text())
out=pathlib.Path(sys.argv[3]+'.wav'); out.write_bytes(b'sound')
print(json.dumps({'audio_path':str(out),'audio_sha256':hashlib.sha256(b'sound').hexdigest(),'provider':made['provider']+':'+made['voice'],'next_offset':None}))"""


def a_voice_goes_back():
    import dashboard_local_command_speech as web
    earlier = pathlib.Path(sys.argv[5])
    its = web.LocalCommandDashboard('test_streaming_output_and_false_incremental_rejected_for_local_command')
    its.setUp()
    try:
        with Gateway() as g, rig(g) as x:
            door = Door(g, x)
            config, route = door.root / 'reception-config.json', its.local_binding
            voices = {'deep': route.read_text(), 'high': json.dumps(json.loads(route.read_text()) | {'voice': 'high'}), 'openai': its.openai_binding.read_text()}
            for name, made in voices.items():
                (door.root / name).write_text(made)
                (door.root / name).chmod(0o600)
            reads = {'command': [sys.executable, '-c', READS], 'voices': {name: str(door.root / name) for name in voices}, 'voice': 'deep'}
            config.write_text(json.dumps(json.loads(config.read_text()) | {'reads': reads}))
            (door.root / 'voices.json').write_text(json.dumps({'route': str(route), 'sample': 'Hola', 'labels': {'high': 'Aguda'}}))
            with door:
                id, code, said = door.give('One [fixture:reply=Uno]')
                assert code == 200, said
                answered(door, x, id, 'Uno')
                one = next(e for e in door.stream() if e['kind'] == 'reply' and 'Uno' in (e['text'] or ''))

                def heard():
                    body = json.dumps({'source': f"stream:{one['seq']}", 'revision': sha(one['text']), 'offset': 0}).encode()
                    headers = {'authorization': f'Companion {SECRET}', 'x-dashboard-csrf': SECRET, 'x-client-understands': '1', 'content-type': 'application/json'}
                    with urllib.request.urlopen(urllib.request.Request(f'http://127.0.0.1:{door.port}/api/gateway/v1/speech', body, headers), timeout=40) as r:
                        return r.headers['x-speech-provider']

                def by_the_web(client, headers):
                    body = {'source': 'native:1', 'revision': its.provider.revision, 'offset': 0}
                    said = client.post('/api/gateway/v1/speech', json=body, headers=headers)
                    assert said.status_code == 200, said.text
                    return said.headers['x-speech-provider'], json.loads(route.read_text())['voice']

                _, *there = its.authenticated_client(its.base_config())
                own, openai = 'local-command', 'openai-realtime:cedar'
                for voice, here, there_too in (('openai', openai, 'profunda_octava'), ('high', f'{own}:high', 'high'), ('openai', openai, 'high'),
                                               ('deep', f'{own}:profunda_octava', 'profunda_octava'), ('openai', openai, 'profunda_octava')):
                    code, said = door.ask('/speech/voice', {'voice': voice})
                    assert (code, said['voice'], heard()) == (200, voice, here), (voice, said)
                    _, *again = its.authenticated_client(its.base_config())
                    assert by_the_web(*there) == by_the_web(*again) == (own, there_too), voice
                assert [v['label'] for v in said['voices']] == ['deep', 'Aguda', 'openai'], said
                door.version('before', earlier)
                assert 'voice.list' not in door.ask('')[1]['operations'] and door.ask('/topics')[0] == 200
                assert heard() == f'{own}:profunda_octava'  # the one of the beginning: it knows of no other
                door.version('first')
                assert door.ask('/speech/voices')[1]['voice'] == 'openai' and heard() == openai
    finally:
        its.doCleanups()


if __name__ == '__main__':
    RELEASES = Releases(new=BIN)
    EARLIER = pathlib.Path(sys.argv[4]).resolve() if len(sys.argv) > 4 else None
    for which, needs in (('R5', 4), ('R10 R11', 5)):
        if len(sys.argv) <= needs:
            print(f'NOT RUN {which}: no programs of an earlier release were given', flush=True)
    run([('R5 nothing is given while an earlier release is installed, which is named, and going back to it leaves nothing aside', with_the_earlier),
          ('R10 a recording with words and files that waits is one message when the home goes back, and after', note_with_files_goes_back),
          ('R11 the voice that the person chooses leaves the web reading, and the door goes back and again with it', a_voice_goes_back)][:3 if len(sys.argv) > 5 else 1] if EARLIER else [
        ('R1 what the person writes in the app is answered, once, and says how it came', from_the_app),
        ('R2 only the main process of the unit of the door gives it', only_the_door),
        ('R3 another version of the door, and back: the same device, and nothing twice', another_version),
        ('R4 a conversation that sleeps gets its words, and the general one has none of them', asleep),
        ('R6 where a message stands, a conversation that is put away, what is wrong, and what the person may', beside_the_messages),
        ('R7 what is said aloud keeps its place, and is written down once', spoken_in_order),
        ('R8 an order is none of its words, and the same recording at once is one', orders),
        ('R9 a file made for the app alone is opened there for as long as its row is', a_file_for_the_app)])
