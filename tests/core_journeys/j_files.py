#!/usr/bin/env python3
"""Files a turn made reach the person (#1555, #1631), through the production
entry and its Telegram relay, with the reference adapter and a fake Bot API.

F1. a file arrives as a document after the answer and a picture as a photo,
    each once, in the topic, replying to the message; the workspace's copy is
    changed before it is sent and what arrives is what the turn made.
F2. a picture that Telegram refuses as a photo goes as a document; that
    second POST keeps the chat's pacing (review of #1777, round 2).
F3. the answer to an upload is lost after Telegram took it, and the entry
    restarts: one document at the receiver, one notice, never sent again.
F4. a rate limit holds a file: it is sent once the limit lifts.
F5. a file over the limit is not sent; the person is told.
F8. the relay makes no connection to Telegram: nothing was written, so the
    answer is not uncertain, and it arrives once when Telegram can be reached.
F6. the relay lets an upload only into its topic, and only as a whole form.

usage: j_files.py <daimon-test-entry> <daimon-reference-adapter>
(daimon-entry and daimon-engine-flag are taken from beside them)
"""
import contextlib
import json
import os
import pathlib
import secrets
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request

import own_processes
from acceptance import gated
from harness import WAIT_SCALE, FakeBot, binaries, child, run

TEST_ENTRY, ADAPTER = binaries()
BIN = pathlib.Path(TEST_ENTRY).resolve().parent
RELAY = pathlib.Path(__file__).resolve().parents[2] / 'scripts' / 'm5' / 'telegram_relay.py'
CHAT, THREAD = -1001, 8
KEY = f'{CHAT}:{THREAD}'


def wait(what, pred, timeout=20):
    end = time.time() + timeout * WAIT_SCALE
    while time.time() < end:
        got = pred()
        if got:
            return got
        time.sleep(0.05)
    raise AssertionError(f'timed out waiting for {what}')


class Rig:
    """The production entry behind the relay, with the flag store as its
    ingress (the old engine's part is played by `say`)."""

    def __init__(self, thread=THREAD, **config):
        self.config = config
        # Another topic of the same chat: a second entry beside the first.
        self.thread, self.key = thread, f'{CHAT}:{thread}'

    def __enter__(self):
        self.tmp = tempfile.TemporaryDirectory(prefix='core-files-')
        self.root = pathlib.Path(self.tmp.name)
        self.bot, self.n, self.procs = FakeBot(), 0, []
        (self.root / 'token').write_text('TEST')
        self.secret = secrets.token_hex(32)
        (self.root / 'secret').write_text(self.secret + '\n')
        (self.root / 'secret').chmod(0o600)
        self.relay_log = self.root / 'relay.log'
        self.procs.append(child(
            [sys.executable, '-B', str(RELAY), '--token-file', str(self.root / 'token'), '--chat', str(CHAT),
             '--thread', str(self.thread), '--journal', str(self.root / 'flag.sqlite'), '--human', '100',
             '--secret-file', str(self.root / 'secret'), '--log', str(self.relay_log), '--api', self.bot.api.rsplit('/bot', 1)[0],
             *self.relay_args()]))
        wait('the relay', lambda: self.relay_log.exists() and 'listen' in self.relay_log.read_text())
        self.relay = 'http://' + json.loads(self.relay_log.read_text().splitlines()[0])['listen'] + '/bot'
        self.flag('assign', self.key, 'new')
        (self.root / 'entry.json').write_text(json.dumps({
            'dir': str(self.root / 'entry'),
            'adapter': {'program': str(pathlib.Path(ADAPTER).resolve()), 'profile': 'journey', 'args': []},
            'conversation': {'id': self.key, 'name': 'Files', 'harness': 'reference'},
            'flag_store': str(self.root / 'flag.sqlite'), 'telegram': self.relay, 'telegram_pacing_ms': 0,
            'relay_secret': str(self.root / 'secret'),
            'status': '127.0.0.1:0', 'ready_file': str(self.root / 'ready.json'),
            'human': '100', 'being': 'test-being', 'embodiment': 'test-body',
            **{k: v(self.root) if callable(v) else v for k, v in self.config.items()}}))
        self.start()
        return self

    def relay_args(self):
        """More of the relay's command line."""
        return []

    def __exit__(self, *_):
        for p in self.procs:
            p.kill()
            p.wait(10)
        # A worker of the entry outlives it for a moment, and still writes.
        end = time.time() + 10
        while own_processes.end(self.root, sig=signal.SIGKILL) and time.time() < end:
            time.sleep(0.05)
        self.bot.close()
        self.tmp.cleanup()

    def flag(self, *args):
        p = subprocess.run(gated([BIN / 'daimon-engine-flag', self.root / 'flag.sqlite', *args]),
                           capture_output=True, text=True, timeout=20)
        assert p.returncode == 0, p.stdout + p.stderr
        return json.loads(p.stdout)

    def start(self, program=None):
        """The entry: this release's, or `program` (an earlier one)."""
        ready = self.root / 'ready.json'
        ready.unlink(missing_ok=True)
        with open(self.root / 'entry.log', 'ab') as log:
            self.entry = child([str(program or BIN / 'daimon-entry'), str(self.root / 'entry.json')], stdout=log, stderr=log,
                               env={**os.environ, 'PATH': f'{self.root}/bin:{os.environ["PATH"]}'})
        self.procs.append(self.entry)
        wait('the entry', lambda: ready.exists() and ready.read_text().strip())
        self.status = 'http://' + json.loads(ready.read_text())['status']

    def restart(self):
        self.entry.kill()
        self.entry.wait(10)
        self.start()

    def say(self, text=None, control=None, kind='human', update=None, **extra):
        self.n += 1
        update = {**(update or {}), 'update_id': self.n, 'message': {
            'message_id': self.n, 'chat': {'id': CHAT}, 'message_thread_id': self.thread, 'from': {'id': 100}, **extra}}
        if text is not None:
            update['message']['text'] = text
        if control:
            update['x_control'] = control
        self.flag('admit', self.key, 'old', 'telegram', kind, f'tg:{self.n}', json.dumps(update))
        return self.n

    def files(self, name):
        with self.bot.lock:
            return [m for m in self.bot.sent if m.get('file', ('',))[0] == name]

    def texts(self, needle):
        with self.bot.lock:
            return [m['text'] for m in self.bot.sent if needle in m.get('text', '')]

    def writes(self, name):
        with self.bot.lock:
            return [w for w in self.bot.writes if w.get('file', ('',))[0] == name]

    def observe(self):
        with urllib.request.urlopen(self.status + '/v1/observe', timeout=10) as r:
            return json.loads(r.read())

    def delivery(self, name):
        found = [d for d in self.observe()['deliveries'] if (d.get('file') or {}).get('name') == name]
        assert len(found) == 1, found
        return found[0]['state']['state']


def kept(x):
    """What the chat shows is also in the entry's record. Telegram has a
    message before the entry keeps its id: killed in between, the entry cannot
    know that it arrived, which is a case of its own."""
    wait('the receipts of what was sent', lambda: all(
        d['state']['state'] not in ('pending', 'sending') for d in x.observe()['deliveries']))


def breakable(root):
    """The adapter, which does not start while `broken` exists."""
    path = root / 'adapter.sh'
    path.write_text(f'#!/bin/sh\n[ -e {root}/broken ] && exit 1\nexec {pathlib.Path(ADAPTER).resolve()} "$@"\n')
    path.chmod(0o700)
    return {'program': str(path), 'profile': 'journey', 'args': []}


def arrive():
    with Rig() as x:
        # The answer is held at the Bot API until the workspace has changed.
        x.bot.limit_when = lambda method, body: method == 'sendMessage'
        x.bot.retry_after = 1
        asked = x.say('Make it [fixture:file=modelo ñ.glb]')
        made = x.root / 'entry' / 'workspace' / 'modelo ñ.glb'
        # The held answer, not a reaction on the message (#1776).
        wait('the turn made it and its answer was held',
             lambda: made.exists() and any(w['x_limited'] for w in x.bot.writes))
        made.write_text('something else')
        [got] = wait('the document', lambda: x.files('modelo ñ.glb'))
        assert got['x_method'] == 'sendDocument', got
        assert got['file'] == ('modelo ñ.glb', 'application/octet-stream', 'modelo ñ.glb'.encode()), got
        assert (got['chat_id'], got['message_thread_id'], got['reply_parameters']['message_id']) == (CHAT, THREAD, asked)
        order = [m['x_method'] for m in x.bot.sent]
        assert order == ['sendMessage', 'sendDocument'], order
        x.say('Draw it [fixture:file=a.png]')
        [got] = wait('the photo', lambda: x.files('a.png'))
        assert (got['x_method'], got['file'][1]) == ('sendPhoto', 'image/png'), got
        wait('its receipt', lambda: x.delivery('a.png') == 'published')
        x.restart()
        x.say('Anything else?')
        wait('the next answer', lambda: x.texts('Anything else?'))
        assert len(x.files('modelo ñ.glb')) == len(x.files('a.png')) == 1


def refused_photo():
    with Rig() as x:
        x.bot.refuse_when = lambda method, body: 400 if method == 'sendPhoto' else None
        x.say('Draw it [fixture:file=long.png]')
        [got] = wait('the document', lambda: x.files('long.png'))
        assert got['x_method'] == 'sendDocument', got
        # A refused document is never sent again, and is told.
        x.bot.refuse_when = lambda method, body: 400 if method == 'sendDocument' else None
        x.say('Make it [fixture:file=bad.glb]')
        wait('the notice', lambda: x.texts('cannot confirm that bad.glb arrived'))
        time.sleep(1)
        assert len(x.writes('bad.glb')) == 1 and x.delivery('bad.glb') == 'uncertain'


def plays():
    """A video and a sound play in the chat; one Telegram refuses as such
    goes as a document, once."""
    with Rig() as x:
        want = {'clip.mp4': ('sendVideo', 'video/mp4'), 'clip.mov': ('sendVideo', 'video/quicktime'),
                'song.mp3': ('sendAudio', 'audio/mpeg'), 'note.m4a': ('sendAudio', 'audio/mp4'),
                'draw.webp': ('sendPhoto', 'image/webp')}
        for name, how in want.items():
            x.say(f'Make it [fixture:file={name}]')
            [got] = wait(name, lambda: x.files(name))
            assert (got['x_method'], got['file'][1], got['message_thread_id']) == (*how, THREAD), got
    # Of its own: the bot's budget of writes to one chat.
    with Rig() as x:
        for status, name, method in ((400, 'odd.mp4', 'sendVideo'), (400, 'odd.wav', 'sendAudio'), (403, 'new.mp4', 'sendVideo')):
            x.bot.refuse_when = lambda m, body: status if m == method else None
            x.say(f'Make it [fixture:file={name}]')
            [got] = wait('the document', lambda: x.files(name))
            assert [w['x_method'] for w in x.writes(name)] == [method, 'sendDocument'], x.writes(name)
            wait('its receipt', lambda: x.delivery(name) == 'published')
        assert not x.texts('cannot confirm'), x.texts('cannot confirm')


def refused_photo_paced():
    # The interval itself is checked where the entry grants each write
    # (daimon-entry, `a_refused_photo_and_its_document_keep_the_interval`).
    with Rig(telegram_pacing_ms=700) as x:
        x.bot.refuse_when = lambda method, body: 400 if method == 'sendPhoto' else None
        x.say('Draw it [fixture:file=paced.png]')
        wait('the document', lambda: x.files('paced.png'))
        posts = [w['x_method'] for w in x.writes('paced.png')]
        assert posts == ['sendPhoto', 'sendDocument'], posts


def lost_answer():
    with Rig() as x:
        x.bot.drop_when = lambda body: 'file' in body
        x.say('Make it [fixture:file=lost.glb]')
        wait('the notice', lambda: x.texts('cannot confirm that lost.glb arrived'))
        assert any(e.get('failed') and e['written'] for e in map(json.loads, x.relay_log.read_text().splitlines())), x.relay_log.read_text()
        x.restart()
        x.say('And now?')
        wait('the next answer', lambda: x.texts('And now?'))
        counts = len(x.writes('lost.glb')), x.delivery('lost.glb'), len(x.texts('cannot confirm'))
        assert counts == (1, 'uncertain', 1), counts


def rate_limited():
    with Rig() as x:
        x.bot.limit_when = lambda method, body: method == 'sendDocument'
        x.bot.retry_after = 1
        x.say('Make it [fixture:file=late.glb]')
        wait('the document', lambda: x.files('late.glb'))
        wait('its receipt', lambda: x.delivery('late.glb') == 'published')
        assert (len(x.files('late.glb')), len(x.writes('late.glb')), x.texts('late.glb arrived')) == (1, 2, [])


def too_large():
    with Rig() as x:
        x.say('Make it [fixture:file=big.glb]')
        [told] = wait('the notice', lambda: x.texts('Not sent. big.glb'))
        assert 'over the limit of 50.0 MB' in told and told.rstrip('.]').endswith('/entry/workspace/big.glb'), told
        assert not x.writes('big.glb')


class Unreached(Rig):
    """The relay's Bot API is at a port where nobody listens yet."""

    def relay_args(self):
        with socket.create_server(('127.0.0.1', 0)) as at:
            self.port = at.getsockname()[1]
        return ['--api', f'http://127.0.0.1:{self.port}']


def not_sent():
    with Unreached() as x:
        def failed():
            return [e for line in x.relay_log.read_text().splitlines() if (e := json.loads(line)).get('failed') and e['method'] == 'sendMessage']
        x.say('Which word? [fixture:reply=the word is tamarind]')
        wait('it is tried again', lambda: len(failed()) >= 2)
        assert {(e['failed'], e['written']) for e in failed()} == {('ConnectionRefusedError', False)}, failed()
        assert not [d for d in x.observe()['deliveries'] if d['state']['state'] == 'uncertain'], x.observe()['deliveries']
        there = socket.create_server(('127.0.0.1', x.port))
        bot = int(x.bot.api.split(':')[2].split('/')[0])

        def serve():
            def copy(a, b):
                with contextlib.suppress(OSError):
                    while piece := a.recv(65536):
                        b.sendall(piece)
                    b.shutdown(socket.SHUT_WR)
            with contextlib.suppress(OSError):
                while True:
                    a, b = there.accept()[0], socket.create_connection(('127.0.0.1', bot))
                    for pair in ((a, b), (b, a)):
                        threading.Thread(target=copy, args=pair, daemon=True).start()
        threading.Thread(target=serve, daemon=True).start()
        wait('the answer', lambda: x.texts('the word is tamarind'))
        time.sleep(3)
        assert len(x.texts('the word is tamarind')) == 1, x.texts('the word is tamarind')
        assert not x.texts('cannot confirm'), x.texts('cannot confirm')
        there.close()


def relay_filter():
    with Rig() as x:
        def post(method, fields, kind='multipart/form-data; boundary=b'):
            body = ''.join(f'--b\r\nContent-Disposition: form-data; name="{n}"\r\n\r\n{v}\r\n' for n, v in fields) + '--b--\r\n'
            req = urllib.request.Request(f'{x.relay}/{method}', body.encode(), {'Content-Type': kind})
            try:
                with urllib.request.urlopen(req, timeout=10) as r:
                    return r.status
            except urllib.error.HTTPError as e:
                return e.code
        here = [('chat_id', CHAT), ('message_thread_id', THREAD)]
        there = [('chat_id', CHAT), ('message_thread_id', THREAD + 1)]
        file = [('document"; filename="a.glb', 'a')]
        got = {'here': post('sendDocument', here + file), 'another topic': post('sendDocument', there + file),
               'no topic': post('sendDocument', here[:1] + file), 'twice': post('sendDocument', here + there + file),
               'no file': post('sendDocument', here), 'a link for a file': post('sendDocument', here + [('document', 'http://x')]),
               'not a form': post('sendDocument', here + file, 'application/json'), 'another method': post('sendVideo', here + file),
               'a video': post('sendVideo', here + [('video"; filename="a.mp4', 'a')]),
               'a video elsewhere': post('sendVideo', there + [('video"; filename="a.mp4', 'a')]),
               'an animation': post('sendAnimation', here + [('animation"; filename="a.gif', 'a')])}
        assert got == {'here': 200, 'another topic': 403, 'no topic': 400, 'twice': 400, 'no file': 400,
                       'a link for a file': 400, 'not a form': 400, 'another method': 400, 'a video': 200, 'a video elsewhere': 403,
                       'an animation': 400}, got
        assert len(x.bot.sent) == 2, x.bot.sent


if __name__ == '__main__':
    run([('F1 a file and a picture arrive once, as the turn made them', arrive),
         ('F2 a picture refused as a photo goes as a document', refused_photo),
         ('F7 a video and a sound play in the chat, or go as a document', plays),
         ('F2b the document after a refused photo keeps the pacing', refused_photo_paced),
         ('F3 an upload whose answer is lost is told and never sent again', lost_answer),
         ('F4 a rate limit holds a file', rate_limited),
         ('F5 a file over the limit is told, not sent', too_large),
         ('F8 what the relay could not begin to send goes again, once', not_sent),
         ('F6 the relay lets an upload only into its topic', relay_filter)])
