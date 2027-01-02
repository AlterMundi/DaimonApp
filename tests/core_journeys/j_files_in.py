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
N5b. a download that hangs ends: the caption and what was said after it arrive.
N6. a clip over two minutes, and any sound that is not a voice message, goes as
    a file, never written down, to a harness that declares sound (#1538).
N7. nothing is written down once the person stopped: a clip that still comes
    down is let go, the commands of one at work end with their children, and a
    clip sent before Resume waits for it.
N8. an item the journal cannot mark as done, and a restart while a clip is
    decoded, download and write down nothing twice; a receipt that cannot be
    read is told and nothing is asked.
N9. the members of an album, which the old engine journals as controls, arrive
    each with its picture and caption.
N10. the files anyone sends in this conversation are read (2026-12-19).
N11. the relay gives only the file of a message of this conversation that waits.
N12. a file goes a day after the last message that needs it, without another
    one arriving.
N13. a recording over 20 MB, which the cloud Bot API does not give, comes
    through a local Bot API server, streamed; one over what a harness is given
    is kept in the workspace's incoming/ and named to the session (#1844).
N14-N16. SabioAstra's review of #1850: a download shorter than Telegram says
    is asked again and never kept; `daimon-entry rollback-check` names what
    keeps an earlier entry from taking over; a copy changed in the workspace,
    also one a receipt names, is never replaced.
N15-N17 (round 2): a file downloaded and not yet decided blocks a downgrade,
    which the previous release's entry proves (DAIMON_PREVIOUS_ENTRY); a copy
    whose original is gone is never given as the file; a Stop does not wait
    for the bound on incoming/.
N15, N18 (round 3): a media item the journal holds with no receipt yet blocks
    a downgrade too; a file an earlier run downloaded is only ever those bytes.
N15 (round 4): the check reads each store in one transaction, never created:
    a checkpoint while it reads hides nothing; an empty or unrelated store is
    an error.
N19. a voice command whose program is missing called nobody: it is tried again
    by itself and the words arrive. One that ends before it answers may have
    called: it is told as one that cannot begin, and runs once (#2199).
What is downloaded and not given as is goes to the session by its path in N3,
N5 and N13 (#1844).
What a harness that takes pictures only gets, and one that opens files by their
path: K63 to K66 of core_routes/kit_checks.py.

usage: j_files_in.py <daimon-test-entry> <daimon-reference-adapter>
"""
import contextlib
import hashlib
import json
import os
import pathlib
import sqlite3
import stat
import subprocess
import sys
import time
import urllib.error
import urllib.request

from harness import FakeBot, run
from j_files import ADAPTER, BIN, KEY, Rig, wait

PNG = b'\x89PNG\r\n\x1a\n picture'
JPEG = b'\xff\xd8\xff picture'
# The clip itself says what is heard in it and how long the transcriber takes.
# Both say who they are, and who their child is.
WORK = """
def work(seconds):
    import os, subprocess
    child = subprocess.Popen(['sleep', str(seconds)])
    with open(sys.argv[0] + '.pids', 'a') as pids:
        pids.write(f'{os.getpid()} {child.pid}\\n')
    child.wait()
"""
FFMPEG = f"""#!{sys.executable}
import pathlib, struct, sys
{WORK}
clip = pathlib.Path(sys.argv[sys.argv.index('-i') + 1]).read_text()
once = pathlib.Path(sys.argv[0] + '.once')
if clip == 'slow to decode' and not once.exists():
    once.touch()
    work(60)
sys.exit(1) if clip == 'broken' else sys.stdout.buffer.write(struct.pack('<f', 0 if clip == 'silence' else 0.5) * 16000)
"""
ASR = f"""#!{sys.executable}
import json, pathlib, sys
{WORK}
assert sys.argv[1] == '--fixture'
said, _, slow = pathlib.Path(sys.argv[2]).read_text().partition('|')
with open(sys.argv[0] + '.log', 'a') as log:
    log.write(said + '\\n')
work(float(slow or 0))
print(json.dumps({{'text': said}}))
"""


class In(Rig):
    def __init__(self, **config):
        super().__init__(**config, voice=lambda root: {'transcription_command': [str(root / 'asr'), '--fixture'], 'timeout_seconds': 30})

    def start(self, program=None):
        (self.root / 'bin').mkdir(exist_ok=True)
        for path, text in ((self.root / 'bin' / 'ffmpeg', FFMPEG), (self.root / 'asr', ASR)):
            path.write_text(text)
            path.chmod(0o700)
        super().start(program)

    def send(self, file_id, body, kind='voice', journaled='human', **extra):
        self.bot.files[file_id] = body
        file = {'file_id': file_id, 'file_size': len(body)}
        return self.say(kind=journaled, **{kind: [file] if kind == 'photo' else {**file, **extra.pop('file', {})}}, **extra)

    def asked(self):
        log = self.root / 'asr.log'
        return log.read_text().splitlines() if log.exists() else []

    def alive(self, program):
        """The processes of a command that still run."""
        log = self.root / f'{program}.pids'
        pids = log.read_text().split() if log.exists() else []
        def runs(pid):
            try:
                with open(f'/proc/{pid}/stat') as f:
                    return f.read().rsplit(')', 1)[1].split()[0] != 'Z'
            except OSError:
                return False
        return [p for p in pids if runs(p)]

    def command(self, name):
        return self.say(name, control={'command': name, 'args': ''})

    def journal(self, sql):
        with contextlib.closing(sqlite3.connect(self.root / 'flag.sqlite', timeout=10)) as db, db:
            return db.execute(sql).fetchall()

    def originals(self):
        """What the core keeps of each message, in order."""
        with contextlib.closing(sqlite3.connect(self.root / 'entry' / 'core.sqlite')) as db:
            found = [json.loads(body) for body, in db.execute("SELECT body FROM docs WHERE kind = 'original'")]
        return sorted(found, key=lambda o: int(o['return_address']['message'] or 0))


def kept_bytes(o):
    """The bytes of the one file of an original that the entry kept in the
    workspace for the session, checked: private, named in the text, the same
    as the original in the core (#1844)."""
    [file] = o['attachments']
    path = pathlib.Path(file['kept_at'])
    assert path.parent.name == 'incoming' and stat.S_IMODE(path.stat().st_mode) == 0o600, path
    assert str(path) in o['text'] and file['digest'] in o['text'], o['text']
    body = path.read_bytes()
    assert 'sha256:' + hashlib.sha256(body).hexdigest() == file['digest'] and len(body) == file['bytes'], file
    return body


class Local(In):
    """The relay downloads from a local Bot API server (#1844): its getFile
    answers an absolute path on this host. The cloud one, where messages go,
    gives no file over 20 MB."""

    def relay_args(self):
        self.local = FakeBot()
        self.local.files = self.bot.files
        self.local.local_dir = str(self.root / 'bot-api-files')
        self.bot.too_big = 20 << 20
        return ['--download-api', self.local.api.rsplit('/bot', 1)[0], '--max-download', str(80 << 20)]

    def __exit__(self, *exc):
        super().__exit__(*exc)
        self.local.close()


# A recording over Telegram's 20 MB, and one over what a harness is given.
BIG = b'\0\0\0\x20ftypM4A ' + bytes(range(256)) * ((25 << 20) // 256)
HUGE = b'\0\0\0\x20ftypM4A ' + bytes(range(256)) * ((60 << 20) // 256)


def big_files():
    with In() as x:
        x.bot.too_big = 20 << 20
        x.send('cloud', BIG, 'audio', file={'file_name': 'BrainStorm.m4a', 'mime_type': 'audio/mp4'})
        wait('the notice', lambda: x.texts('The audio was not read: Telegram does not give it'))
    with Local() as x:
        audio = {'file_name': 'BrainStorm.m4a', 'mime_type': 'audio/mp4', 'duration': 3600}
        x.send('big', BIG, 'audio', file=audio, caption='the meeting')
        wait('the answer', lambda: x.texts('the meeting'))
        [o] = x.originals()
        [file] = o['attachments']
        assert file['bytes'] == len(BIG) and 'kept_at' not in file, file
        digest = hashlib.sha256(BIG).hexdigest()
        assert (x.root / 'entry' / 'attachments' / digest).read_bytes() == BIG
        x.send('huge', HUGE, 'audio', file={**audio, 'file_name': 'Long talk.m4a'})
        [answer] = wait('the answer', lambda: [t for t in x.texts('Long talk') if t.startswith('Reply')])
        o = x.originals()[1]
        assert kept_bytes(o) == HUGE and 'over 50.0 MB' in o['text'], o
        assert o['kind'] == {'kind': 'file'} and str(o['attachments'][0]['kept_at']) in answer, (o, answer)
        name = pathlib.Path(o['attachments'][0]['kept_at']).name
        assert name == hashlib.sha256(HUGE).hexdigest()[:16] + '-Long_talk.m4a', name
        assert x.texts(f'📎 Long talk.m4a · {len(HUGE) // 1_000_000}.{len(HUGE) % 1_000_000 // 100_000} MB → incoming/{name}')
        assert x.local.downloads == ['big', 'huge'] and x.bot.looked_up == [], (x.local.downloads, x.bot.looked_up)
        log = x.relay_log.read_text()
        assert f'"bytes": {len(HUGE)}' in log and 'TEST' not in log, log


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
        wait('no receipt left', lambda: not list((x.root / 'entry' / 'media').iterdir()))
        log = x.relay_log.read_text()
        assert 'downloadFile' in log and 'TEST' not in log and 'p1' not in log, log


def voice():
    with In() as x:
        x.send('v1', b'good morning|1.5')
        x.say('and a text after it')
        wait('both answers', lambda: x.texts('and a text after it'))
        shown = x.bot.sent[0]
        assert shown['text'] == 'Transcripción automática · Automatic voice transcript:\ngood morning' and shown['reply_parameters']['message_id'] == 1, shown
        first, second = x.originals()
        assert (first['text'], first['kind']) == ('good morning', {'kind': 'voice_transcript'}), first
        assert (first['author'], first['surface']) == ({'kind': 'human', 'id': '100'}, 'telegram'), first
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
        # Not asked again, and the clip is the session's all the same (#1844):
        # this harness takes sound, so it gets it as it is.
        wait('the clip', lambda: x.originals())
        x.say('Hello')
        wait('the next answer', lambda: x.texts('Hello'))
        x.command('/stop')
        wait('the stop', lambda: x.texts('Stopped'))
        wait('the end of the transcriber and its child', lambda: not x.alive('asr'), 1)
        clip, _ = x.originals()
        [file] = clip['attachments']
        assert clip['kind'] == {'kind': 'file'} and 'kept_at' not in file, clip
        digest = file['digest'].split(':')[1]
        assert (x.root / 'entry' / 'attachments' / digest).read_bytes() == b'pay it|60'
        assert x.asked() == ['pay it'] and not x.texts('Transcripción automática'), x.bot.sent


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
        # What is downloaded and not given as is goes to the session by its
        # path, with why (#1844): nothing that came is dropped.
        for file_id, body, kind, extra, why in (
                ('a', b'silence', 'voice', {}, 'nothing is heard'),
                ('b', b'broken', 'voice', {}, 'cannot be decoded'),
                ('c', b'', 'voice', {}, 'could not be written down'),
                ('d', b'x', 'video', {}, 'only pictures'),
                ('e', b'x', 'document', {'file': {'mime_type': 'application/pdf'}}, 'only pictures')):
            sent = str(x.send(file_id, body, kind, **extra))
            [o] = wait(why, lambda: [o for o in x.originals() if o['return_address']['message'] == sent])
            assert why in o['text'] and kept_bytes(o) == body, o
        # The notice goes out after the message reaches the core: waited for.
        wait('the five notices', lambda: len(x.texts('📎 ')) == 5)
        assert not x.texts('was not read'), x.bot.sent
        # What is not downloaded is told, in both languages.
        x.send('f', b'x', 'document', file={'mime_type': 'image/png', 'file_size': 3 << 30})
        wait('over 2048 MB', lambda: x.texts('The document was not read: it is over 2048 MB')
             and x.texts('No se pudo leer el archivo: pesa más de 2048 MB'))
        assert len(x.originals()) == 5, x.originals()
        x.send('g', b'x', 'photo', caption='Look here')
        del x.bot.files['g']
        wait('the notice', lambda: x.texts('Only its caption'))
        wait('the answer', lambda: [t for t in x.texts('Look here') if t.startswith('Reply')])
        o = x.originals()[-1]
        assert o['text'].startswith('[A Telegram photo came with this message and was not read') and not o['attachments'], o


def hangs():
    with In() as x:
        x.bot.give.clear()
        x.send('p1', JPEG, 'photo', caption='Look here')
        x.say('and a text after it')
        wait('the notice', lambda: x.texts('could not be downloaded; send it again. Only its caption'), 90)
        wait('both answers', lambda: x.texts('and a text after it'))
        first, second = x.originals()
        assert 'Look here' in first['text'] and not first['attachments'] and second['text'] == 'and a text after it', (first, second)
        assert x.bot.downloads == ['p1'] * 3, x.bot.downloads


def stopped_first():
    with In() as x:
        x.say('Hello')
        wait('the answer', lambda: x.texts('Hello'))
        x.bot.give.clear()
        x.send('v1', b'of before')
        wait('the download', lambda: x.bot.downloads)
        x.command('/stop')
        wait('the notice', lambda: x.texts('The voice was not read: you stopped'))
        x.send('v2', b'of meanwhile')
        x.bot.give.set()
        time.sleep(2)
        assert x.asked() == [] and x.bot.downloads == ['v1'], (x.asked(), x.bot.downloads)
        kept = x.root / 'entry' / 'attachments'
        assert not kept.exists() or not list(kept.iterdir()), 'what came after the Stop was kept'
        x.command('/resume')
        wait('the transcript', lambda: x.texts('Automatic voice transcript:\nof meanwhile'))
        assert x.asked() == ['of meanwhile'], x.asked()
        for body, program in ((b'at work|60', 'asr'), (b'slow to decode', 'bin/ffmpeg')):
            x.send(program.rsplit('/', 1)[-1], body)
            wait(program, lambda: x.alive(program))
            x.command('/stop')
            wait(f'the end of {program}', lambda: not x.alive(program), 5)
            x.command('/resume')
        assert x.asked() == ['of meanwhile', 'at work'], x.asked()
        left = x.root / 'entry' / 'media'
        wait('no receipt to be left', lambda: not list(left.iterdir()))


def once_whatever_fails():
    with In() as x:
        x.journal("CREATE TRIGGER no_ack BEFORE UPDATE OF applied ON journal BEGIN SELECT RAISE(FAIL, 'no'); END")
        x.send('v1', b'pay once')
        wait('the transcript', lambda: x.texts('Automatic voice transcript'))
        time.sleep(1.5)
        x.restart()
        time.sleep(1.5)
        assert (x.bot.downloads, x.asked(), len(x.originals())) == (['v1'], ['pay once'], 1), (x.bot.downloads, x.asked())
        x.journal('DROP TRIGGER no_ack')
        receipts = x.root / 'entry' / 'media'
        wait('the item to be settled', lambda: not list(receipts.iterdir()))

        x.send('v2', b'slow to decode')
        wait('the decoder', lambda: x.alive('bin/ffmpeg'))
        x.restart()
        wait('the transcript', lambda: x.texts('slow to decode'))
        wait('the end of the first decoder', lambda: not x.alive('bin/ffmpeg'), 2)
        assert (x.bot.downloads, x.asked()) == (['v1', 'v2'], ['pay once', 'slow to decode']), (x.bot.downloads, x.asked())

        wait('the item to be settled', lambda: not list(receipts.iterdir()))
        (receipts / f'{x.n + 1}.json').write_text('{"Ask')
        x.send('v3', b'perhaps paid')
        wait('the notice', lambda: x.texts('The voice was not read: '))
        assert x.asked() == ['pay once', 'slow to decode'], x.asked()


def album():
    with In() as x:
        for n, body in enumerate((JPEG, PNG)):
            x.send(f'a{n}', body, 'photo', journaled='control', caption=f'Member {n}', media_group_id='g')
            wait('the answer', lambda: x.texts(f'Member {n}'))
        assert [(o['text'], len(o['attachments'])) for o in x.originals()] == [('Member 0', 1), ('Member 1', 1)], x.originals()
        assert x.bot.downloads == ['a0', 'a1'] and not x.texts('not available'), x.bot.sent
        x.say('pinned', kind='control', media_group_id='g')
        wait('the notice', lambda: x.texts('This control is not available'))


def another_sender():
    with In() as x:
        other = {'from': {'id': 200}}
        x.send('v1', b'spend it|1.5', **other)
        wait('the transcript', lambda: x.texts('Automatic voice transcript:\nspend it'))
        x.send('p1', JPEG, 'photo', caption='Look', **other)
        wait('the answer', lambda: [t for t in x.texts('Look') if t.startswith('Reply')])
        assert x.bot.looked_up == ['v1', 'p1'] and x.asked() == ['spend it'], (x.bot.looked_up, x.asked())
        first, second = x.originals()
        assert first['text'] == 'spend it' and len(second['attachments']) == 1, (first, second)
        # Kept as that person's, never as the paired human's; theirs is theirs.
        x.say('And mine')
        wait('the answer', lambda: x.texts('And mine'))
        assert [o['author'] for o in x.originals()] == [{'kind': 'human', 'id': i} for i in ('200', '200', '100')], x.originals()


def relay_files():
    with In() as x:
        def get(file_id, secret=x.secret):
            req = urllib.request.Request(f'{x.relay}/downloadFile', json.dumps({'file_id': file_id}).encode(),
                                         {'X-Relay-Secret': secret} if secret else {})
            try:
                with urllib.request.urlopen(req, timeout=10) as r:
                    return r.status
            except urllib.error.HTTPError as e:
                return e.code
        x.bot.files.update({'other': b'x', 'there': b'x', 'quoted': b'x'})
        there = {'update_id': 900, 'message': {'voice': {'file_id': 'there'}}}
        x.flag('assign', '-1001:9', 'new')
        x.flag('admit', '-1001:9', 'old', 'telegram', 'human', 'tg:900', json.dumps(there))
        x.bot.give.clear()
        x.send('mine', JPEG, 'photo', caption='Mine', reply_to_message={'voice': {'file_id': 'quoted'}})
        wait('the download', lambda: x.bot.downloads)
        x.bot.give.set()
        wait('the answer', lambda: x.texts('Mine'))
        wait('its end', lambda: not x.journal(f"SELECT 1 FROM journal WHERE conversation = '{KEY}' AND applied = 0"))
        got = [get(f) for f in ('other', 'there', 'quoted', 'mine', None, ['mine'])]
        assert got == [403] * 6 and x.bot.looked_up == ['mine'], (got, x.bot.looked_up)

        # While both wait: only the entry gets one, of anyone in this conversation.
        x.command('/stop')
        wait('the stop', lambda: x.texts('Stopped'))
        x.send('waits', b'x')
        x.send('theirs', b'x', **{'from': {'id': 200}})
        wait('both', lambda: len(x.journal("SELECT 1 FROM journal WHERE taken_by = 'new' AND applied = 0")) == 2)
        got = [get('waits', None), get('waits', 'x' * 64), get('theirs', None)]
        assert got == [403] * 3 and x.bot.looked_up == ['mine'], (got, x.bot.looked_up)
        assert get('waits') == 200 and get('theirs') == 200, x.bot.looked_up
        assert x.bot.looked_up == ['mine', 'waits', 'theirs'], x.bot.looked_up
        assert x.secret not in x.relay_log.read_text() + (x.root / 'entry.log').read_text()


def kept_a_day():
    with In() as x:
        kept = x.root / 'entry' / 'attachments'
        x.send('p1', JPEG, 'photo', caption='Look')
        wait('the answer', lambda: x.texts('Look'))
        new, old = (kept / hashlib.sha256(body).hexdigest() for body in (JPEG, b'old'))
        for path in (old, old.with_suffix('.jpg')):
            path.touch()
            os.utime(path, (time.time() - 3 * 86400,) * 2)
        x.restart()
        wait('the old file to go', lambda: not old.exists() and not old.with_suffix('.jpg').exists())
        assert new.exists()

        # One whose message the core does not have yet, after a long time off.
        x.entry.kill()
        x.entry.wait(10)
        x.send('v1', b'never asked for')
        digest = hashlib.sha256(b'sound').hexdigest()
        (kept / digest).write_bytes(b'sound')
        os.utime(kept / digest, (time.time() - 3 * 86400,) * 2)
        file = {'name': 'voice.ogg', 'media_type': 'audio/ogg', 'bytes': 5, 'digest': f'sha256:{digest}'}
        (x.root / 'entry' / 'media' / f'{x.n}.json').write_text(json.dumps({'Done': {'Speech': ['said before', file]}}))
        x.start()
        wait('the answer', lambda: [t for t in x.texts('said before') if t.startswith('Reply')])
        assert x.originals()[-1]['attachments'] == [file] and (kept / digest).read_bytes() == b'sound', x.originals()[-1]
        assert x.bot.downloads == ['p1'] and not x.asked(), x.bot.downloads


def truncated():
    """SabioAstra's review of #1850: Telegram and getFile said 500,000 bytes,
    100 came, and the entry kept the 100 as the file."""
    with In() as x:
        x.send('t', b'x' * 100, 'audio', file={'file_size': 500_000, 'mime_type': 'audio/mpeg'})
        wait('the notice', lambda: x.texts('The audio was not read: it arrived incomplete (100 of 500000 bytes)')
             and x.texts('llegó incompleto (100 de 500000 bytes)'), 30)
        kept = x.root / 'entry' / 'attachments'
        assert not x.originals() and x.bot.downloads == ['t'] * 3, (x.originals(), x.bot.downloads)
        assert not [p for p in kept.iterdir() if not p.name.endswith('.part')], list(kept.iterdir())
    with Local() as x:
        # The local Bot API still writes it: the relay gives nothing, and the
        # entry asks again until it is whole.
        body = bytes(range(256)) * 2000
        x.local.local_short['l'] = 100
        x.send('l', body, 'audio', file={'mime_type': 'audio/mpeg'})
        wait('the refusal', lambda: '"incomplete"' in x.relay_log.read_text())
        x.local.local_short.clear()
        [o] = wait('the whole file', x.originals, 30)
        assert o['attachments'][0]['bytes'] == len(body), o
        digest = hashlib.sha256(body).hexdigest()
        assert (x.root / 'entry' / 'attachments' / digest).read_bytes() == body


def rollback_check():
    """SabioAstra's review of #1850: an entry before #1844 would hand a kept
    file waiting in the queue to the harness as is. The check at rest names
    what blocks a downgrade."""
    # An adapter that takes nothing into a running turn: the clip waits, and
    # is never on its way to the harness when the entry goes.
    waits = {'program': str(pathlib.Path(ADAPTER).resolve()), 'profile': 'minimal', 'args': []}
    with In(adapter=waits) as x:
        def check():
            p = subprocess.run([str(BIN / 'daimon-entry'), 'rollback-check', str(x.root / 'entry.json')],
                               capture_output=True, text=True, timeout=60)
            return p.returncode, json.loads(p.stdout)
        x.say('Work [fixture:slow=6000]')
        wait('the turn', lambda: any(t['state'] == 'running' for t in x.observe()['turns']))
        x.send('v1', b'a clip', 'video')
        [o] = wait('the kept clip waits', lambda: [o for o in x.originals() if o['attachments']])
        x.entry.kill()
        x.entry.wait(10)
        code, got = check()
        assert code == 1 and any(o['id'] in b for b in got['blockers']), got
        config = json.loads((x.root / 'entry.json').read_text())
        (x.root / 'entry.json').write_text(json.dumps({**config, 'max_file_bytes': 1 << 30}))
        code, got = check()
        assert code == 1 and any('max_file_bytes' in b for b in got['blockers']), got
        (x.root / 'entry.json').write_text(json.dumps(config))
        # An entry that ended between the journal's confirmation of an item and
        # the removal of its receipt left that receipt: the next one removes it.
        (x.root / 'entry' / 'media' / '1.json').write_text('{}')
        x.start()
        wait('its answer', lambda: [t for t in x.texts('Reply') if 'a clip' in t or 'video' in t])
        wait('settled', lambda: not list((x.root / 'entry' / 'media').iterdir()))
        time.sleep(1)
        x.entry.kill()
        x.entry.wait(10)
        assert check() == (0, {'ok': True, 'blockers': []}), check()

        # Round 2: a document downloaded, its receipt written, and the entry
        # gone before it was decided. The check blocks, writes nothing, and
        # this release then keeps it for the session.
        n = downloaded_not_decided(x)
        outputs = x.root / 'entry' / 'outputs'
        if outputs.is_dir() and not any(outputs.iterdir()):
            outputs.rmdir()
        before = tree(x.root / 'entry')
        code, got = check()
        assert code == 1 and any(f'{n}.json' in b for b in got['blockers']), got
        assert tree(x.root / 'entry') == before, ('the check wrote in the entry', set(tree(x.root / 'entry')) ^ set(before))
        # What cannot be inspected never passes.
        media = x.root / 'entry' / 'media'
        media.rename(media.with_name('media.aside'))
        media.write_text('')
        code, got = check()
        assert code == 1 and 'not a directory' in got.get('error', ''), got
        media.unlink()
        media.with_name('media.aside').rename(media)
        x.start()
        [o] = wait('the kept document', lambda: [o for o in x.originals() if o['return_address']['message'] == str(n)])
        assert pathlib.Path(o['attachments'][0]['kept_at']).read_bytes() == PDF, o
        assert 'd1' not in x.bot.downloads, x.bot.downloads

        # Round 3: before the first receipt only the journal names the file.
        # Journaled and not claimed; claimed with the download cut; downloaded
        # under its digest with no receipt yet: each blocks.
        x.entry.kill()
        x.entry.wait(10)
        n = x.send('d2', PDF2, 'document', file={'file_name': 'second.pdf', 'mime_type': 'application/pdf'})
        def blocked(stage):
            code, got = check()
            assert code == 1 and any(f'journal item {n} ' in b for b in got['blockers']), (stage, got)
        blocked('journaled')
        x.bot.give.clear()
        x.start()
        wait('the download', lambda: 'd2' in x.bot.downloads)
        x.entry.kill()
        x.entry.wait(10)
        assert x.journal(f"SELECT taken_by, applied FROM journal WHERE seq = {n}") == [('new', 0)]
        blocked('claimed')
        x.bot.give.set()
        assert not (x.root / 'entry' / 'media' / f'{n}.json').exists()
        kept = x.root / 'entry' / 'attachments'
        (kept / hashlib.sha256(PDF2).hexdigest()).write_bytes(PDF2)
        blocked('downloaded')
        # A log without its store is not a store that is not there.
        store = x.root / 'entry' / 'core.sqlite'
        store.rename(store.with_name('core.aside'))
        wal = store.with_name('core.sqlite-wal')
        had_wal = wal.exists()
        wal.touch()
        code, got = check()
        assert code == 1 and 'a log without its store' in got.get('error', ''), got
        if not had_wal:
            wal.unlink()
        store.with_name('core.aside').rename(store)
        x.start()
        [o] = wait('the second document', lambda: [o for o in x.originals() if o['return_address']['message'] == str(n)])
        assert pathlib.Path(o['attachments'][0]['kept_at']).read_bytes() == PDF2, o

        # Round 4: the journal is read in one transaction. A checkpoint and a
        # write to another conversation while it is read hide nothing, and
        # nothing of the journal changes.
        x.entry.kill()
        x.entry.wait(10)
        flag = x.root / 'flag.sqlite'
        def checkpoint():
            with contextlib.closing(sqlite3.connect(flag, timeout=1)) as db:
                db.execute('PRAGMA wal_checkpoint(TRUNCATE)').fetchall()
        # Held open, so that the last writer to close does not fold the log
        # into the store: the new row is in the log alone.
        keeper = sqlite3.connect(flag)
        keeper.execute('SELECT count(*) FROM sqlite_master').fetchall()
        checkpoint()
        n = x.send('d3', PDF3, 'document', file={'file_name': 'third.pdf', 'mime_type': 'application/pdf'})
        assert (x.root / 'flag.sqlite-wal').stat().st_size > 0
        ours = lambda: (x.journal(f"SELECT seq, taken_by, applied FROM journal WHERE conversation = '{KEY}'"),
                        x.journal(f"SELECT engine, position FROM cursors WHERE conversation = '{KEY}'"))
        before = ours()
        marker = x.root / 'paused'
        p = subprocess.Popen([str(BIN / 'daimon-entry'), 'rollback-check', str(x.root / 'entry.json')],
                             env={**os.environ, 'DAIMON_ROLLBACK_PAUSE': str(marker)}, stdout=subprocess.PIPE, text=True)
        wait('the read', marker.exists)
        checkpoint()
        x.flag('admit', '-1001:9', 'old', 'telegram', 'human', 'tg:991', json.dumps({'update_id': 991, 'message': {'text': 'x'}}))
        marker.unlink()
        out, _ = p.communicate(timeout=60)
        assert p.returncode == 1 and f'journal item {n} ' in out, out
        assert ours() == before, (before, ours())
        keeper.close()
        # A store that is empty, or not one, is no evidence: it is an error,
        # and nothing is created in it.
        config = json.loads((x.root / 'entry.json').read_text())
        empty, other = x.root / 'empty.sqlite', x.root / 'other.sqlite'
        empty.write_bytes(b'')
        with contextlib.closing(sqlite3.connect(other)) as db, db:
            db.execute('CREATE TABLE notes(text TEXT)')
        for bad in (empty, other):
            (x.root / 'entry.json').write_text(json.dumps({**config, 'flag_store': str(bad)}))
            code, got = check()
            assert code == 1 and 'not the store expected' in got.get('error', ''), (bad, got)
        (x.root / 'entry.json').write_text(json.dumps(config))
        core = x.root / 'entry' / 'core.sqlite'
        aside = [(f, f.with_name(f.name + '.aside')) for f in (core, core.with_name('core.sqlite-wal'), core.with_name('core.sqlite-shm')) if f.exists()]
        for f, a in aside:
            f.rename(a)
        for bad in (empty, other):
            core.write_bytes(bad.read_bytes())
            code, got = check()
            assert code == 1 and 'not the store expected' in got.get('error', ''), (bad, got)
            core.unlink()
        for f, a in aside:
            a.rename(f)
        assert empty.read_bytes() == b'', 'the check created tables'

    # The proof that it must block: the entry of the previous release
    # (DAIMON_PREVIOUS_ENTRY, built from the base of this change) gives that
    # document up although it has its bytes.
    previous = os.environ.get('DAIMON_PREVIOUS_ENTRY')
    if previous:
        with In() as x:
            x.entry.kill()
            x.entry.wait(10)
            n = downloaded_not_decided(x)
            x.start(previous)
            # It reads the receipt, and gives the document up for its type.
            wait('the earlier reader', lambda: x.texts('was not read: only pictures and sound are'), 30)
            assert not [o for o in x.originals() if o['attachments']], x.originals()
            assert not any(str(n) == o['return_address']['message'] for o in x.originals()), x.originals()
        # Round 3: downloaded under its digest, no receipt yet. The check
        # blocks; that release gives it up.
        with In() as x:
            x.entry.kill()
            x.entry.wait(10)
            n = x.send('d2', PDF2, 'document', file={'file_name': 'second.pdf', 'mime_type': 'application/pdf'})
            kept = x.root / 'entry' / 'attachments'
            kept.mkdir(mode=0o700, exist_ok=True)
            (kept / hashlib.sha256(PDF2).hexdigest()).write_bytes(PDF2)
            p = subprocess.run([str(BIN / 'daimon-entry'), 'rollback-check', str(x.root / 'entry.json')],
                               capture_output=True, text=True, timeout=60)
            assert p.returncode == 1 and f'journal item {n} ' in p.stdout, p.stdout
            x.start(previous)
            wait('the earlier reader', lambda: x.texts('was not read: only pictures and sound are'), 30)
            assert not any(str(n) == o['return_address']['message'] for o in x.originals()), x.originals()
    else:
        print('  (DAIMON_PREVIOUS_ENTRY not set: the previous reader is not run)')


PDF = b'%PDF-1.4 report'
PDF2 = b'%PDF-1.4 second'
PDF3 = b'%PDF-1.4 third'


def downloaded_not_decided(x):
    """A document whose entry stopped after it was downloaded and kept under
    its digest, and before it was decided: the receipt that run wrote."""
    n = x.send('d1', PDF, 'document', file={'file_name': 'report.pdf', 'mime_type': 'application/pdf'})
    digest = hashlib.sha256(PDF).hexdigest()
    kept = x.root / 'entry' / 'attachments'
    kept.mkdir(mode=0o700, exist_ok=True)
    (kept / digest).write_bytes(PDF)
    file = {'name': 'report.pdf', 'media_type': 'application/pdf', 'bytes': len(PDF), 'digest': f'sha256:{digest}'}
    (x.root / 'entry' / 'media').mkdir(mode=0o700, exist_ok=True)
    (x.root / 'entry' / 'media' / f'{n}.json').write_text(json.dumps({'Kept': file}))
    return n


def tree(root):
    """Every path under `root`, with its size and time; not the shared-memory
    index of a store's log, which any SQLite reader, read-only too, updates
    (it holds no data, and the store is never written)."""
    return sorted((str(p), p.stat().st_size, p.stat().st_mtime_ns) for p in root.rglob('*') if not p.name.endswith('-shm'))


def workspace_edits():
    """SabioAstra's review of #1850: a copy edited in the workspace was
    overwritten by the next copy of the same file, and a receipt's copy was
    trusted without its bytes."""
    with In() as x:
        def kept(n):
            [o] = wait(f'original {n}', lambda: [o for o in x.originals() if o['return_address']['message'] == str(n)])
            return pathlib.Path(o['attachments'][0]['kept_at']), o
        first, o = kept(x.send('v1', b'clip one', 'video'))
        first.write_bytes(b'my notes')
        second, o = kept(x.send('v2', b'clip one', 'video'))
        assert second != first and first.read_bytes() == b'my notes' and second.read_bytes() == b'clip one', (first, second)
        # An earlier run wrote down a copy that was changed since.
        x.entry.kill()
        x.entry.wait(10)
        n = x.send('v3', b'clip one', 'video')
        second.write_bytes(b'more notes')
        receipt = {'Done': {'Kept': {'file': o['attachments'][0], 'said': None, 'why': 'it is a video'}}}
        (x.root / 'entry' / 'media' / f'{n}.json').write_text(json.dumps(receipt))
        x.start()
        third, _ = kept(n)
        assert third not in (first, second) and third.read_bytes() == b'clip one', third
        assert (first.read_bytes(), second.read_bytes()) == (b'my notes', b'more notes')
        assert x.bot.downloads == ['v1', 'v2'], x.bot.downloads

        # Round 2: the copy changed and the original kept under its digest
        # gone too. The edit stays; the bytes come again from Telegram only
        # when they are the file's, and what was said is not asked again.
        original = x.root / 'entry' / 'attachments' / o['attachments'][0]['digest'].removeprefix('sha256:')
        def lost(file_id, body, kept_at, said):
            x.entry.kill()
            x.entry.wait(10)
            n = x.send(file_id, body, 'video')
            file = {**o['attachments'][0], 'kept_at': str(kept_at)}
            receipt = {'Done': {'Kept': {'file': file, 'said': said, 'why': 'it is a video'}}}
            (x.root / 'entry' / 'media' / f'{n}.json').write_text(json.dumps(receipt))
            original.unlink()
            x.start()
            return n
        third.write_bytes(b'third notes')
        fourth, again = kept(lost('v4', b'clip one', third, 'words heard'))
        assert fourth not in (first, second, third) and fourth.read_bytes() == b'clip one', fourth
        assert third.read_bytes() == b'third notes' and 'words heard' in again['text'], again
        assert x.bot.downloads == ['v1', 'v2', 'v4'], x.bot.downloads
        wait('the transcript', lambda: x.texts('Automatic voice transcript:\nwords heard'))
        # Telegram now gives other bytes, and the copy is gone: nothing is
        # given as the file, the person is told in both languages, and what
        # was said still arrives.
        n = lost('v5', b'not the clip', third.with_name('gone.mp4'), 'more words')
        wait('the notice', lambda: x.texts('[The video was not kept: its copy in the workspace changed')
             and x.texts('[No se pudo guardar el video'), 30)
        [o5] = wait('its original', lambda: [o for o in x.originals() if o['return_address']['message'] == str(n)])
        assert o5['attachments'] == [] and o5['text'].startswith('more words'), o5
        assert 'gone.mp4' not in o5['text'] and third.read_bytes() == b'third notes', o5
        assert not x.asked(), x.asked()


def stop_while_bounding():
    """SabioAstra's review of #1850, round 2: the copies in incoming/ were
    read on the loop that applies a Stop. Over the bound, a large copy that may
    go is read to be sure it is unchanged: the Stop does not wait for that."""
    size = 2 << 30
    with In(incoming_max_bytes=1) as x:
        x.say('Hello')
        wait('the answer', lambda: x.texts('Hello'))
        x.entry.kill()
        x.entry.wait(10)
        incoming = x.root / 'entry' / 'workspace' / 'incoming'
        incoming.mkdir(parents=True, exist_ok=True)
        big = incoming / '0123456789abcdef-big.bin'
        with open(big, 'wb') as f:
            f.truncate(size)  # Sparse: nothing on the disk, all of it to read.
        os.utime(big, (time.time() - 3 * 86400,) * 2)
        x.start()
        x.command('/stop')
        wait('the stop', lambda: x.texts('Stopped'), 60)
        with open(f'/proc/{x.entry.pid}/io') as io:
            read = int(next(l for l in io if l.startswith('rchar:')).split()[1])
        assert read < size, f'the Stop waited for {read} bytes read'
        assert big.exists(), 'its name is not the digest of what it holds'


def kept_then_changed():
    """SabioAstra's review of #1850, round 3: an earlier run downloaded a
    file and wrote it down, its bytes went, and Telegram now gives other bytes
    of the same length: those were kept as the file. Only the same bytes are."""
    with In() as x:
        def crashed(file_id, given):
            x.entry.kill()
            x.entry.wait(10)
            n = x.send(file_id, given, 'document', caption=f'Report {file_id}',
                       file={'file_name': 'report.pdf', 'mime_type': 'application/pdf'})
            digest = hashlib.sha256(PDF).hexdigest()
            file = {'name': 'report.pdf', 'media_type': 'application/pdf', 'bytes': len(PDF), 'digest': f'sha256:{digest}'}
            (x.root / 'entry' / 'media').mkdir(mode=0o700, exist_ok=True)
            (x.root / 'entry' / 'media' / f'{n}.json').write_text(json.dumps({'Kept': file}))
            (x.root / 'entry' / 'attachments' / digest).unlink(missing_ok=True)
            x.start()
            return n
        other = bytes(b ^ 1 for b in PDF)
        n = crashed('k1', other)
        wait('the notice', lambda: x.texts('[The document was not read: what Telegram gives now is not the file that came before')
             and x.texts('lo que Telegram entrega ahora no es el archivo que llegó antes'), 30)
        [o] = wait('the caption', lambda: [o for o in x.originals() if o['return_address']['message'] == str(n)])
        assert o['attachments'] == [] and 'Report k1' in o['text'], o
        n = crashed('k2', PDF)
        [o] = wait('the document', lambda: [o for o in x.originals() if o['return_address']['message'] == str(n)])
        assert pathlib.Path(o['attachments'][0]['kept_at']).read_bytes() == PDF, o
        assert x.bot.downloads == ['k1', 'k2'], x.bot.downloads


def cannot_begin():
    def broken():
        return x.journal("SELECT value FROM meta WHERE key = 'transcriber_broken'")
    with In() as x:
        program, aside = x.root / 'asr', x.root / 'aside'
        program.rename(aside)
        x.send('v1', b'said while it was broken')
        wait('the first try', broken)
        aside.rename(program)
        wait('the transcript', lambda: x.texts('said while it was broken'))
        assert x.asked() == ['said while it was broken'] and not broken(), (x.asked(), broken())
        program.write_text(f'#!/bin/sh\necho run >>"{x.root}/runs"\nexit 1\n')
        x.send('v2', b'nobody knows')
        why = 'cannot begin on this host'
        [o] = wait(why, lambda: [o for o in x.originals() if why in o['text']])
        assert kept_bytes(o) == b'nobody knows' and broken(), (o, broken())
        x.say('and a text after it')
        wait('the answer', lambda: x.texts('and a text after it'))
        assert (x.root / 'runs').read_text() == 'run\n'
        # One that ran and is gone afterwards may have called too.
        program.write_text(f'#!/bin/sh\necho gone >>"{x.root}/runs"\nmv "$0" "{aside}"\nexit 1\n')
        x.send('v3', b'it ran and is gone')
        wait('the second is told', lambda: [o for o in x.originals() if why in o['text'] and kept_bytes(o) == b'it ran and is gone'])
        aside.rename(program)
        time.sleep(4)  # the first new try would come 3 s later
        assert (x.root / 'runs').read_text() == 'run\ngone\n'


if __name__ == '__main__':
    run([('N1 a picture is downloaded once and goes with its message', picture),
         ('N2 a voice message is written down once, in its place', voice),
         ('N6 a long clip and other sound go as they are where the harness takes sound', sound_files),
         ('N3 a clip being written down when the entry stops is not asked twice', stopped_meanwhile),
         ('N4 a Stop does not wait for a clip', stop),
         ('N5 what cannot be read is told', unread),
         ('N5b a download that hangs ends', hangs),
         ('N7 nothing is written down once the person stopped', stopped_first),
         ('N8 nothing is done twice, whatever fails', once_whatever_fails),
         ('N9 the members of an album arrive', album),
         ('N10 the files anyone sends in this conversation are read', another_sender),
         ('N11 the relay gives only the file of a message that waits', relay_files),
         ('N12 a file goes a day after it was last needed', kept_a_day),
         ('N13 a file over 20 MB comes through a local Bot API, and is kept when not given as is', big_files),
         ('N14 a download shorter than Telegram says is never kept', truncated),
         ('N15 a downgrade is checked at rest: no kept or undecided file may wait', rollback_check),
         ('N16 a copy changed in the workspace is never replaced nor given as the file', workspace_edits),
         ('N17 a Stop does not wait for the copies in incoming/ to be read', stop_while_bounding),
         ('N18 a file downloaded before is only ever those bytes', kept_then_changed),
         ('N19 a voice command that cannot begin is tried again only when nobody was called', cannot_begin)])
