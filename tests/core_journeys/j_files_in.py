#!/usr/bin/env python3
"""The pictures and the voice a person sends on Telegram reach the turn
(#1554), through the production entry and its relay, with the reference
adapter, a fake Bot API, a fake ffmpeg and a fake transcriber.

N1. a photo with its caption is downloaded once, kept privately under its
    digest and goes with its message, also when the entry restarts; a picture
    sent as a document too.
N2. a voice message is written down once; the person sees the words and the
    conversation answers them. A message sent after it waits for it.
N3. the entry stops while a clip is written down: it is told, not asked twice.
N4. a Stop is applied while a clip is still being written down, and the clip
    is told as not read.
N5. what cannot be read is told with its reason and the caption still arrives.
N6. a clip over two minutes, and any sound that is not a voice message, goes as
    a file, never written down, to a harness that declares sound (#1538).
What a harness that takes pictures only gets, and one that opens files by their
path: K63 and K64 of core_routes/kit_checks.py.

usage: j_files_in.py <daimon-test-entry> <daimon-reference-adapter>
"""
import contextlib
import hashlib
import json
import sqlite3
import stat
import sys
import time

from harness import run
from j_files import Rig, wait

PNG = b'\x89PNG\r\n\x1a\n picture'
JPEG = b'\xff\xd8\xff picture'
# The clip itself says what is heard in it and how long the transcriber takes.
FFMPEG = f"""#!{sys.executable}
import pathlib, struct, sys
clip = pathlib.Path(sys.argv[sys.argv.index('-i') + 1]).read_text()
sys.exit(1) if clip == 'broken' else sys.stdout.buffer.write(struct.pack('<f', 0 if clip == 'silence' else 0.5) * 16000)
"""
ASR = f"""#!{sys.executable}
import json, pathlib, sys, time
assert sys.argv[1] == '--fixture'
said, _, slow = pathlib.Path(sys.argv[2]).read_text().partition('|')
with open(sys.argv[0] + '.log', 'a') as log:
    log.write(said + '\\n')
time.sleep(float(slow or 0))
print(json.dumps({{'text': said}}))
"""


class In(Rig):
    def __init__(self, **config):
        super().__init__(**config, voice=lambda root: {'transcription_command': [str(root / 'asr'), '--fixture'], 'timeout_seconds': 30})

    def start(self):
        (self.root / 'bin').mkdir(exist_ok=True)
        for path, text in ((self.root / 'bin' / 'ffmpeg', FFMPEG), (self.root / 'asr', ASR)):
            path.write_text(text)
            path.chmod(0o700)
        super().start()

    def send(self, file_id, body, kind='voice', **extra):
        self.bot.files[file_id] = body
        file = {'file_id': file_id, 'file_size': len(body)}
        return self.say(**{kind: [file] if kind == 'photo' else {**file, **extra.pop('file', {})}}, **extra)

    def asked(self):
        log = self.root / 'asr.log'
        return log.read_text().splitlines() if log.exists() else []

    def originals(self):
        """What the core keeps of each message, in order."""
        with contextlib.closing(sqlite3.connect(self.root / 'entry' / 'core.sqlite')) as db:
            found = [json.loads(body) for body, in db.execute("SELECT body FROM docs WHERE kind = 'original'")]
        return sorted(found, key=lambda o: int(o['return_address']['message'] or 0))


def picture():
    with In() as x:
        asked = x.send('p1', JPEG, 'photo', caption='What is this?')
        [answer] = wait('the answer', lambda: x.texts('What is this?'))
        assert 'not read' not in answer, answer
        digest = hashlib.sha256(JPEG).hexdigest()
        [o] = x.originals()
        assert (o['text'], o['kind'], o['return_address']['message']) == ('What is this?', {'kind': 'file'}, str(asked)), o
        assert o['attachments'] == [{'name': 'photo.jpg', 'media_type': 'image/jpeg', 'bytes': len(JPEG),
                                     'digest': f'sha256:{digest}'}], o
        kept = x.root / 'entry' / 'attachments'
        assert (kept / digest).read_bytes() == JPEG
        assert [stat.S_IMODE(p.stat().st_mode) for p in (kept, kept / digest)] == [0o700, 0o600]
        x.restart()
        x.send('d1', PNG, 'document', file={'file_name': 'plan.png', 'mime_type': 'image/png'}, caption='And this?')
        wait('the next answer', lambda: x.texts('And this?'))
        assert x.originals()[1]['attachments'][0]['name'] == 'plan.png', x.originals()
        assert x.bot.downloads == ['p1', 'd1'], x.bot.downloads
        assert not list((x.root / 'entry' / 'media').iterdir()), 'a receipt is left'
        log = x.relay_log.read_text()
        assert 'downloadFile' in log and 'TEST' not in log and 'p1' not in log, log


def voice():
    with In() as x:
        x.send('v1', b'good morning|1.5')
        x.say('and a text after it')
        wait('both answers', lambda: x.texts('and a text after it'))
        shown = x.bot.sent[0]
        assert shown['text'] == 'Automatic voice transcript:\ngood morning' and shown['reply_parameters']['message_id'] == 1, shown
        first, second = x.originals()
        assert (first['text'], first['kind']) == ('good morning', {'kind': 'voice_transcript'}), first
        assert (first['receipts']['reception'], second['text']) < (second['receipts']['reception'], 'b'), (first, second)
        assert x.asked() == ['good morning'], x.asked()


def sound_files():
    with In() as x:
        for n, (kind, file, name) in enumerate((
                ('voice', {'duration': 200}, 'voice.ogg'),
                ('audio', {'duration': 3, 'file_name': 'song.mp3', 'mime_type': 'audio/mpeg'}, 'song.mp3'),
                ('document', {'file_name': 'take.wav', 'mime_type': 'audio/wav'}, 'take.wav'))):
            x.send(f'f{n}', b'sound %d' % n, kind, file=file)
            wait('the answer', lambda: len(x.texts('Reply')) == n + 1)
            o = x.originals()[n]
            assert (o['kind'], [a['name'] for a in o['attachments']]) == ({'kind': 'file'}, [name]), o
        assert not x.asked() and not x.texts('Automatic voice transcript'), x.bot.sent


def stopped_meanwhile():
    with In() as x:
        x.send('v1', b'pay it|60')
        wait('the transcriber', x.asked)
        x.restart()
        wait('the notice', lambda: x.texts('not asked twice'))
        x.say('Hello')
        wait('the next answer', lambda: x.texts('Hello'))
        assert x.asked() == ['pay it'] and len(x.originals()) == 1 and len(x.texts('not asked twice')) == 1


def stop():
    with In() as x:
        x.say('Work [fixture:hold]')
        wait('the turn', lambda: any(t['state'] == 'running' for t in x.observe()['turns']))
        x.send('v1', b'go on|60')
        wait('the transcriber', x.asked)
        start = time.time()
        x.say('/stop', control={'command': '/stop', 'args': ''})
        wait('the stop', lambda: not any(t['state'] == 'running' for t in x.observe()['turns']), 10)
        assert time.time() - start < 20
        wait('the notice', lambda: x.texts('The voice was not read: you stopped'))
        assert len(x.originals()) == 1, x.originals()


def unread():
    with In() as x:
        for file_id, body, kind, extra, why in (
                ('a', b'silence', 'voice', {}, 'nothing is heard'),
                ('b', b'broken', 'voice', {}, 'cannot be decoded'),
                ('c', b'', 'voice', {}, 'could not be written down'),
                ('d', b'x', 'video', {}, 'only pictures'),
                ('e', b'GIF89a', 'document', {'file': {'mime_type': 'image/png'}}, 'not a PNG or JPEG'),
                ('f', b'x', 'document', {'file': {'mime_type': 'image/png', 'file_size': 5 << 20}}, 'over 4 MB')):
            x.send(file_id, body, kind, **extra)
            wait(why, lambda: x.texts(f'The {kind} was not read: ') and x.texts(why))
        assert not x.originals(), x.originals()
        x.send('g', b'x', 'photo', caption='Look here')
        del x.bot.files['g']
        wait('the notice', lambda: x.texts('Only its caption'))
        wait('the answer', lambda: [t for t in x.texts('Look here') if t.startswith('Reply')])
        [o] = x.originals()
        assert o['text'].startswith('[A Telegram photo came with this message and was not read') and not o['attachments'], o


if __name__ == '__main__':
    run([('N1 a picture is downloaded once and goes with its message', picture),
         ('N2 a voice message is written down once, in its place', voice),
         ('N6 a long clip and other sound go as they are where the harness takes sound', sound_files),
         ('N3 a clip being written down when the entry stops is not asked twice', stopped_meanwhile),
         ('N4 a Stop does not wait for a clip', stop),
         ('N5 what cannot be read is told', unread)])
