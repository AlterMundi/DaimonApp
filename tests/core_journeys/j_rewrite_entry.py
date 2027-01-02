#!/usr/bin/env python3
"""The production entry of the new core (docs/core-rewrite-entry.md), end to
end with the real Gateway (requirement 3 of SabioAstra's review before
#Rewrite is switched on).

Fixture: the release build of the Gateway with the general and two Topics of
the paired human (tests/gateway_journey.py), all of the new core: #Rewrite is
Beta (topic 8), served by daimon-entry with the reference adapter; Alpha
(topic 7) has an entry of its own where a row needs it. The Gateway is the
only Telegram poller (but for 3b, where TeleDaimon is); #Rewrite's replies go
through a fake Bot API standing in for the loopback relay.

2. /status on Telegram is answered in the Topic, as a reply to it, with the
   conversation's state; a command this entry does not offer (/fork, /stop
   with a subcommand) is answered as unavailable; none stops #Rewrite.
A. /status in DaimonApp (the real dashboard over the real Gateway), typed
   with the Topic selected and as `#Beta /status`: each is answered in the
   app's conversation and in the Topic's own view, once, with the same text
   as on Telegram; it is not posted on Telegram and never reaches the model.
   A stopped conversation says so, and it is still stopped. A command the
   entry does not offer (/fork) is answered as unavailable in the app.
B. (review of #1922) A long goal: /status fits one Telegram message and says
   what it cut, /goal shows it whole in messages that fit. A renamed Topic is
   selected by its name of now; its former name and an unknown one are refused
   in the app with the reason, change nothing and reach no model. A page that
   shows another entry generation changes nothing. The same command id sent
   again after the entry and the Gateway start again is applied and answered
   once. A command that waits when an earlier entry takes over, or when the
   entry of the Topic is taken off, is answered in the app and never
   applied; so is one its entry reserved behind an unread audio of a stopped
   Topic.
D. /model, /effort (/think), /rename and /new in DaimonApp: the next turn runs
   with what was chosen, in the same native session; a value the adapter does
   not take is refused with its reason; the Topic's new name is in Telegram and
   in the app, which selects it by that name; /new opens another native session
   and keeps the choices. The same four typed in Telegram are answered there.
   A model the harness does not list is refused, and a check that takes long
   holds no Stop; what is chosen on a harness is not given to another.
F. /pending in DaimonApp and in Telegram: the commission that waits for the
   person and what is not confirmed, answered where it was asked; in the app a
   message written in Telegram is named and not repeated; no model reads it.
   What the daimon opens for the person is in the same list; they take one off
   alone from either place, with no turn, and its next turn is told, once.
   In Telegram by its buttons, which the Gateway journals, acknowledges and
   never applies itself, also while the entry is down; in the app the same is
   typed: one whole, cancelled, answered, and the history of how each ended.
W. (DaimonApp, the real dashboard) The person writes to the Topic with eight
   pictures in order, each with the point they marked, and a file: the new
   core gets all of it once and answers in the app, not on Telegram. Without
   the person's session nothing is read, sent or uploaded.
P. "pará", "stop", "basta" and "frená", recognized by the Gateway, each
   interrupt the turn of #Rewrite and no other; words that are no order are a
   message.
3. a second entry for the same key refuses to start; another topic owned by
   the new core keeps its items untaken.
4. a send whose answer is lost after Telegram took it: one message at the
   receiver, the delivery uncertain, never re-posted. The operator settles
   it as arrived: still one message, also after a restart. Another whose
   POST was refused without a trace is uncertain too: sent again by the
   operator, it is posted once more and has its receipt.
5. a long answer (a 4,096-character message echoed back) reaches Telegram
   as ordered parts within its limit; a Bot API that refuses longer texts
   (400) never sees one; its first write is held by the rate limit (429) and
   goes out again; every part published once, none uncertain.
6. a failed recovery read never lets a later message overtake a Stop: with
   the entry down, a message, a bare /stop and a later message are
   journaled; the first two are reserved and the first is made unreadable.
   The restarted entry applies and claims nothing; once the row is readable
   again the Stop is applied and the later message is not answered before
   /resume (review r4).
7. a Stop that waits in the journal behind messages, with the entry down,
   goes before them: none begins a turn just to be cut and never answered.
   They are answered once after /resume, whether it waits there too or comes
   later, also when the Stop is a phrase. A message after the Stop waits as
   ever. The Stop is found also behind more messages than the entry takes at a
   time. One whose turn had begun before the entry went down ends as it did,
   and is not given again.

3. lost journal ack: a human message the entry applied is marked unapplied
   (the ack was lost) and the entry restarts: one original, answered once.
   The restart resumes the same native session; the seed was given once.
3b. a message the Gateway's store refuses: the poll cursor stays before it,
   the poller asks again after a pause, and once the store takes it the
   message is answered once, with nothing started again (#1943). With the
   poller inside the Gateway, and in a rig of its own with TeleDaimon as a
   separate process, which also dies meanwhile and is started again as its
   unit does.
usage: j_rewrite_entry.py <daimon-entry> <daimon-reference-adapter> <telecodex> <daimon-engine-flag>
"""
import contextlib
import hashlib
import json
import pathlib
import re
import sqlite3
import struct
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request
import uuid
import zlib
from urllib.parse import quote

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
sys.path.insert(0, str(HERE))
from acceptance import gated  # noqa: E402
from gateway_journey import Gateway  # noqa: E402
from harness import FakeBot  # noqa: E402

ENTRY, ADAPTER, OLD, FLAG = (str(pathlib.Path(p).resolve()) for p in sys.argv[1:5])
SEED = 'Rewrite seed fixture: continue the migration from the verified state.'


def cli(*args):
    p = subprocess.run(gated([FLAG, *args]), capture_output=True, text=True, timeout=20)
    assert p.returncode == 0, p.stdout + p.stderr
    return json.loads(p.stdout)


def wait(what, pred, timeout=40):
    deadline = time.time() + timeout
    while time.time() < deadline:
        v = pred()
        if v:
            return v
        time.sleep(0.1)
    raise AssertionError(f'timed out waiting for {what}')


class Rig:
    def __init__(self, door=False, app=False, flag=None, settings=None):
        self.tmp = tempfile.TemporaryDirectory(prefix='core-rewrite-entry-')
        self.root = pathlib.Path(self.tmp.name)
        self.store = self.root / 'flag.sqlite'
        self.j = Gateway(OLD)
        self.chat = 100
        self.general, self.alpha, self.rewrite = (f'{self.chat}:{topic}' for topic in (1, 7, 8))
        doors = ''
        if door:
            self.door = self.root / 'door' / 'door.sock'
            self.door.parent.mkdir(mode=0o700)
            doors = f'doors = {{ "{self.rewrite}" = "{self.door}" }}\n'
        # `flag`: more of [engine_flag], which names paths of this rig.
        self.j.flag(self.store, doors + (flag(self.root) if flag else ''))
        for key in (self.rewrite, *([self.general] if app else [])):
            assert cli(self.store, 'assign', key, 'new')['engine'] == 'new'
        self.proc = None
        self.j.prepare()
        self.bot = FakeBot()
        (self.root / 'seed.md').write_text(SEED)
        control = self.root / 'control.secret'
        control.write_text('k' * 48)
        control.chmod(0o600)
        self.config = {
            'dir': str(self.root / 'entry'),
            'adapter': {'program': ADAPTER, 'profile': 'journey', 'args': []},
            'conversation': {'id': self.rewrite, 'name': 'Rewrite', 'harness': 'reference',
                             'seed_file': str(self.root / 'seed.md')},
            'flag_store': str(self.store),
            'telegram': self.bot.api,
            'telegram_pacing_ms': 0,
            'status': '127.0.0.1:0',
            'ready_file': str(self.root / 'ready.json'),
            'human': '100', 'being': 'test-being', 'embodiment': 'test-body',
            'core': {'turn_deadline_ms': 20000, 'interrupt_grace_ms': 500, 'retry_backoff_ms': 400},
            'control_secret': str(control),
            **(settings or {}),
        }
        if door:
            self.config['door'] = str(self.door)
        if app:
            self.config['app_stream'] = {'store': str(self.j.root / 'state.sqlite')}
        (self.root / 'entry.json').write_text(json.dumps(self.config))
        self.log = open(self.root / 'entry.log', 'ab')
        self.start()

    def spawn(self, config_path):
        return subprocess.Popen([ENTRY, str(config_path)], stdout=self.log, stderr=self.log)

    def start(self):
        ready = pathlib.Path(self.config['ready_file'])
        if ready.exists():
            ready.unlink()
        self.proc = self.spawn(self.root / 'entry.json')
        wait('the entry is ready', lambda: ready.exists() and ready.read_text().strip() or self.proc.poll() is not None, 20)
        assert self.proc.poll() is None, self.tail()
        self.status = 'http://' + json.loads(ready.read_text())['status']

    def kill(self):
        if self.proc and self.proc.poll() is None:
            self.proc.kill()
            self.proc.wait(10)

    def tail(self):
        self.log.flush()
        return (self.root / 'entry.log').read_bytes()[-3000:].decode(errors='replace')

    def observe(self):
        with urllib.request.urlopen(self.status + '/v1/observe', timeout=10) as r:
            return json.loads(r.read())

    def originals(self, pred=lambda o: True):
        return [o for o in self.observe()['originals'] if pred(o)]

    def kept(self):
        """The originals as the core keeps them, with their files."""
        with contextlib.closing(sqlite3.connect(self.root / 'entry' / 'core.sqlite', timeout=10)) as db:
            return [json.loads(body) for body, in db.execute("SELECT body FROM docs WHERE kind = 'original'")]

    def harness_read(self, needle, entry='entry'):
        """How many inputs of the harness of #Rewrite, or of another
        conversation's `entry`, carried the text."""
        n = 0
        for path in (self.root / entry / 'adapter').glob('native-*.json'):
            rec = json.loads(path.read_text())
            n += sum(needle in (h.get('text') or '') for h in rec['history'])
        return n

    def native_records(self):
        return [json.loads(p.read_text()) for p in (self.root / 'entry' / 'adapter').glob('native-*.json')]

    def posts(self, needle):
        """Telegram messages the entry published in #Rewrite with the text."""
        with self.bot.lock:
            return [m for m in self.bot.sent if needle in m.get('text', '') and m.get('message_thread_id') == 8]

    def events(self, key):
        return cli(self.store, 'obligations', key)

    def say(self, text):
        """A human Telegram message in #Rewrite (the Gateway polls; it
        journals it for the new core)."""
        self.j.admit(text, topic=8)

    def close(self):
        self.kill()
        self.bot.close()
        self.j.close()
        self.tmp.cleanup()


def another_entry(x, key, name, **extra):
    """The entry of another conversation: its process and its observation."""
    assert cli(x.store, 'assign', key, 'new')['engine'] == 'new'
    low = name.lower()
    config = dict(x.config, dir=str(x.root / f'{low}-entry'), ready_file=str(x.root / f'{low}-ready.json'),
                  conversation={'id': key, 'name': name, 'harness': 'reference'})
    config.pop('door', None)
    config.update(extra)
    (x.root / f'{low}.json').write_text(json.dumps(config))
    ready = pathlib.Path(config['ready_file'])
    ready.unlink(missing_ok=True)
    proc = subprocess.Popen([ENTRY, str(x.root / f'{low}.json')], stdout=x.log, stderr=x.log)
    wait(f'{name}\'s entry is ready', lambda: ready.exists() and ready.read_text().strip(), 20)
    status = 'http://' + json.loads(ready.read_text())['status']

    def observe():
        with urllib.request.urlopen(status + '/v1/observe', timeout=10) as r:
            return json.loads(r.read())
    return proc, observe


def down(proc):
    proc.kill()
    proc.wait(10)


def report(name, counts):
    print(json.dumps({'row': name, **counts}))


def lost_ack(x):
    before = x.observe()['conversations']
    native = next(c['native_session'] for c in before if c['id'] == x.rewrite)
    text = f'literal human message {time.time_ns()}'
    x.say(text)
    wait('#Rewrite answered it', lambda: x.posts(text))
    with sqlite3.connect(x.store) as db:
        seqs = [s for s, p in db.execute("SELECT seq, payload FROM journal WHERE conversation=?", (x.rewrite,)) if text in p]
        assert len(seqs) == 1, seqs
        db.execute('UPDATE journal SET applied=0 WHERE seq=?', (seqs[0],))   # the ack was lost
    x.kill()
    x.start()
    wait('the item is applied again', lambda: sqlite3.connect(x.store).execute(
        'SELECT applied FROM journal WHERE seq=?', (seqs[0],)).fetchone()[0] == 1, 30)
    after_text = f'after restart {time.time_ns()}'
    x.say(after_text)
    wait('#Rewrite answered after the restart', lambda: x.posts(after_text))
    time.sleep(1)
    conv = next(c for c in x.observe()['conversations'] if c['id'] == x.rewrite)
    originals = x.originals(lambda o: o['text'] == text)
    after = x.originals(lambda o: o['text'] == after_text)
    seeds = [r for r in x.native_records() if r.get('seed')]
    counts = {'originals': len(originals), 'harness_read': x.harness_read(text), 'telegram_answers': len(x.posts(text)),
              'same_native_session': conv['native_session'] == native,
              'next_message_literal_human': len(after) == 1 and after[0]['author'] == {'kind': 'human', 'id': '100'},
              'seeded_sessions': len(seeds), 'seed_given': bool(seeds) and SEED in seeds[0]['seed']}
    assert counts == {'originals': 1, 'harness_read': 1, 'telegram_answers': 1, 'same_native_session': True,
                      'next_message_literal_human': True, 'seeded_sessions': 1, 'seed_given': True}, counts
    report('3 lost journal ack, restart', counts)


class TeleDaimon:
    """TeleDaimon as a process of its own, as a host runs it: the Gateway has
    `external_polling`, no token and no Bot API. What its unit does is done here
    (`Restart=on-failure`, `RestartSec=3s`)."""
    RESTART_SEC = 3

    def __init__(self, j):
        config = j.config.read_text().replace('[telegram]\n', '[telegram]\nexternal_polling=true\nexternal_bot_id=123\n')
        self.profile, self.program = j.root / 'teledaimon.toml', j.root / 'teledaimon'
        self.profile.write_text(config)
        self.profile.chmod(0o600)
        self.program.symlink_to(OLD)
        config = re.sub(r'^(?:bot_token_file|api_base)=.*\n', '', config, flags=re.M)
        j.stop()
        j.config.write_text(config.replace('[telegram]\n', '[telegram]\napi_base="http://127.0.0.1:1"\n'))
        j.start()
        j.wait_control_socket(j.socket)
        self.env = {'PATH': '/usr/bin:/bin', 'HOME': str(j.root), 'LANG': 'C.UTF-8', 'RUST_LOG': 'warn'}
        self.log = j.root / 'teledaimon.log'
        self.pids, self.over = [], threading.Event()
        self.unit = threading.Thread(target=self.run, daemon=True)
        self.unit.start()
        wait('TeleDaimon', lambda: self.pids)

    def run(self):
        while not self.over.is_set():
            with open(self.log, 'ab') as log:
                self.process = subprocess.Popen([str(self.program), str(self.profile)], env=self.env, stdout=log, stderr=log)
            self.pids.append(self.process.pid)
            if self.process.wait() == 0:
                return
            self.over.wait(self.RESTART_SEC)

    def close(self):
        self.over.set()
        if self.process.poll() is None:
            self.process.kill()
        self.unit.join(10)


def refused_poll(x, poller=None):
    """While the Gateway's store takes no update, the cursor stays before the
    message, and whoever polls asks for it again, a pause after each refusal.
    Once the store takes it, the production entry answers it, once. Nothing is
    started again for it. The poller is the Gateway itself, or `poller`, a
    TeleDaimon of its own: that one also dies meanwhile, its unit starts it
    again, and it asks from the same cursor."""
    j = x.j
    state = j.root / 'state.sqlite'

    def cursor():
        with sqlite3.connect(state) as db:
            read = db.execute("SELECT value FROM bot_state WHERE key='last_update_id'").fetchone()
            return int(read[0]) if read else None  # none was kept yet

    def asked_again(times):
        """Waits for that many more polls; the seconds they took."""
        j.poll_offsets, start = [], time.time()
        wait('asked again', lambda: len(j.poll_offsets) >= times)
        return time.time() - start
    before, j.acknowledged_updates, gateway = cursor(), True, j.process.pid
    with sqlite3.connect(state) as db:
        db.execute("CREATE TRIGGER refuse_input BEFORE INSERT ON incoming_updates BEGIN SELECT RAISE(ABORT, 'refused'); END")
    text = f'said while nothing can be kept {time.time_ns()}'
    x.say(text)
    update = j.sequence
    wait('the update handed to the poller', lambda: update in j.delivered_updates)
    took = asked_again(2)
    assert took > 4, f'no pause between refusals: {took:.1f} s for two'
    if poller:
        assert f'update {update} was not admitted' in poller.log.read_text(), poller.log.read_text()[-2000:]
        assert len(poller.pids) == 1, 'TeleDaimon ended on a refused update'
        poller.process.kill()
        wait('its unit starts it again', lambda: len(poller.pids) == 2)
        asked_again(1)
    kept = [p for (p,) in sqlite3.connect(x.store).execute('SELECT payload FROM journal') if text in p]
    refused = {'cursor_moved': cursor() != before, 'asked_past_it': any(o > update for o in j.poll_offsets),
               'journaled': len(kept), 'originals': len(x.originals(lambda o: o['text'] == text))}
    assert refused == {'cursor_moved': False, 'asked_past_it': False, 'journaled': 0, 'originals': 0}, refused
    with sqlite3.connect(state) as db:
        db.execute('DROP TRIGGER refuse_input')
    wait('#Rewrite answered it', lambda: x.posts(text), 60)
    wait('asked past it', lambda: any(o == update + 1 for o in list(j.poll_offsets)))
    time.sleep(2)
    counts = {'cursor': cursor() - update, 'originals': len(x.originals(lambda o: o['text'] == text)),
              'harness_read': x.harness_read(text), 'telegram_answers': len(x.posts(text))}
    assert counts == {'cursor': 0, 'originals': 1, 'harness_read': 1, 'telegram_answers': 1}, counts
    assert j.process.pid == gateway and j.process.poll() is None, 'the Gateway was started again'
    report('3 a TeleDaimon of its own asks again for an update that was not kept' if poller
           else '3 the poll cursor waits for the update to be kept', {**refused, **counts})


def isolated_start(x):
    """Commands keep their operation; one writer per key; no other topic's
    items consumed; a lost send answer is never re-posted."""
    j = x.j
    # 2. /status and other commands, including /stop with a subcommand and a
    # leading space, are answered as unavailable; never a stop. /STOP stops.
    asked = 'Status of Rewrite'
    for n, command in enumerate(['/status', ' /status'], 1):
        x.say(command)
        wait(f'{command!r} is answered', lambda: len(x.posts(asked)) == n)
    for command, notice in [('/fork', '/fork is not available'),
                            ('/stop status', '/stop status is not available'),
                            ('/stop release', '/stop release is not available')]:
        before = len(x.posts(notice))
        x.say(command)
        wait(f'{command!r} is answered', lambda: len(x.posts(notice)) > before)
        assert not any(c['stopped'] for c in x.observe()['conversations'] if c['id'] == x.rewrite), command
    x.say('/STOP')
    wait('/STOP stops', lambda: any(c['stopped'] for c in x.observe()['conversations'] if c['id'] == x.rewrite))
    # A photo captioned "/resume" is an ordinary message: only an operation
    # the Gateway recognized changes state (review r3). Its file is not read
    # while the conversation is stopped, so it waits for the Resume (#1554).
    captioned = j.admit(None, topic=8, message_fields={
        'caption': '/resume', 'photo': [{'file_id': 'p1', 'file_unique_id': 'u1', 'width': 1, 'height': 1}]})
    photo = lambda: x.originals(lambda o: o.get('dedup') == f'tg:{captioned}')
    time.sleep(3)
    assert any(c['stopped'] for c in x.observe()['conversations'] if c['id'] == x.rewrite), 'a caption lifted the stop'
    assert not photo(), 'a file was read while the conversation was stopped'
    x.say('/resume')
    wait('/resume resumes', lambda: not any(c['stopped'] for c in x.observe()['conversations'] if c['id'] == x.rewrite))
    wait('the captioned photo is an original of #Rewrite', photo, 20)
    after = f'after status {time.time_ns()}'
    x.say(after)
    wait('#Rewrite still serves', lambda: x.posts(after))
    shown = x.posts(asked)
    counts_s = {'caption_left_it_stopped': True, 'stopped': False, 'status_answers': len(shown),
                'replies': len({m['reply_parameters']['message_id'] for m in shown}),
                'says_harness_and_state': all('Harness: reference' in m['text'] and 'State: at rest' in m['text'] for m in shown),
                'read_by_the_model': x.harness_read('/status'),
                'fork_notices': len(x.posts('/fork is not available')),
                'stop_subcommand_notices': len(x.posts('/stop status is not available')) + len(x.posts('/stop release is not available')),
                'served_after': len(x.posts(after))}
    assert counts_s == {'caption_left_it_stopped': True, 'stopped': False, 'status_answers': 2, 'replies': 2,
                        'says_harness_and_state': True, 'read_by_the_model': 0, 'fork_notices': 1,
                        'stop_subcommand_notices': 2, 'served_after': 1}, (counts_s, shown)
    report('2 /status is answered in the Topic on Telegram', counts_s)

    # 3a. A second entry for the same key refuses to start (one writer):
    # another work dir, and the same store by its path and by a symlink.
    (x.root / 'links').mkdir()
    (x.root / 'links' / 'flag-alias.sqlite').symlink_to(x.store)
    code = None
    for name, store in [('second', x.store), ('third', x.root / 'links' / 'flag-alias.sqlite'),
                        ('fourth', x.root / 'links' / '..' / 'flag.sqlite')]:
        other_cfg = dict(x.config, dir=str(x.root / name), ready_file=str(x.root / f'{name}-ready.json'),
                         status='127.0.0.1:0', flag_store=str(store))
        (x.root / f'{name}.json').write_text(json.dumps(other_cfg))
        p = x.spawn(x.root / f'{name}.json')
        code = p.wait(20)
        assert code != 0 and not (x.root / f'{name}-ready.json').exists(), (name, code)
    assert x.tail().count('one writer only') >= 3, x.tail()
    assert x.proc.poll() is None   # the first entry still serves
    # 3b. Another topic owned by the new core: its items are never taken
    # by #Rewrite's entry.
    other = f'{x.chat}:9'
    cli(x.store, 'assign', other, 'new')
    cli(x.store, 'admit', other, 'old', 'telegram', 'human', 'tg:other-1', json.dumps({'update_id': 1}))
    time.sleep(3)
    with sqlite3.connect(x.store) as db:
        row = db.execute('SELECT taken_by, applied FROM journal WHERE conversation=?', (other,)).fetchone()
    counts_w = {'second_entry_exit': code != 0, 'other_topic_item': list(row)}
    assert counts_w == {'second_entry_exit': True, 'other_topic_item': [None, 0]}, counts_w
    report('3 one writer per key; another topic untouched', counts_w)

    # 4. The send's answer is lost after Telegram took it: one message at the
    # receiver, the delivery uncertain, never posted again.
    lost = f'lost answer {time.time_ns()}'
    x.bot.drop_when = lambda body: lost in body.get('text', '')
    x.say(lost)
    wait('the reply reached the receiver', lambda: x.posts(lost))
    time.sleep(6)
    deliveries = [d for d in x.observe()['deliveries'] if lost in d['text']]
    counts_l = {'messages_at_receiver': len(x.posts(lost)),
                'deliveries_uncertain': [('uncertain' in json.dumps(d['state']).lower()) for d in deliveries]}
    assert counts_l == {'messages_at_receiver': 1, 'deliveries_uncertain': [True]}, (counts_l, [d['state'] for d in deliveries])
    report('4 lost send answer: one message, uncertain', counts_l)
    settled_by_the_operator(x, lost)
    long_answer(x)
    stop_after_unreadable_recovery(x)


def quotes_arrive(x):
    """2q. What a person replies to reaches the new core whole, though this
    engine's own copy of the message keeps no file and no part of a text; a
    first message, which Telegram says replies to the Topic's creation, quotes
    nothing."""
    letter = {'message_id': 900, 'caption': 'For Ana', 'document': {'file_id': 'd1', 'file_unique_id': 'd1', 'file_name': 'letter.pdf'}}
    replies = [('the part', {'reply_to_message': {'message_id': 901, 'text': 'Red or blue, or both?'},
                             'quote': {'text': 'or both', 'position': 13, 'is_manual': True}}, 'or both'),
               ('the file', {'reply_to_message': letter}, '[document letter.pdf] For Ana'),
               ('the whole', {'reply_to_message': {'message_id': 902, 'text': 'Red or blue?'}}, 'Red or blue?'),
               ('no quote', {'reply_to_message': {'message_id': 8, 'forum_topic_created': {'name': 'Rewrite', 'icon_color': 1}}}, None)]
    told = {}
    for what, fields, _ in replies:
        n = x.j.admit(f'About {what}', topic=8, message_fields=fields)
        [o] = wait(f'{what} is an original', lambda n=n: x.originals(lambda o: o.get('dedup') == f'tg:{n}'), 30)
        told[what] = o['kind'].get('quoted')
        # Answered before the next, which would else join its turn.
        wait(f'{what} is answered', lambda n=n: x.originals(lambda o: o.get('dedup') == f'tg:{n}' and o['outcome'] == 'settled'), 60)
    assert told == {what: quoted for what, _, quoted in replies}, told
    report('2q a quoted file and a quoted part of a text reach the new core', {'quoted': len(told) - 1})


def menu_is_set(x):
    """2m. The Gateway, at each start, gives Telegram the menu of commands.
    Where the new core serves it is that core's: Telegram has one for a whole
    chat and none for a topic of it. Each command it offers is answered in a
    Topic of the new core, none as not available."""
    x.j.stop()
    x.j.command_menu = None
    x.j.start()
    menu = wait('the menu', lambda: x.j.command_menu, 60)
    names = [c['command'] for c in menu]
    assert {'resume', 'renew', 'effort'} <= set(names) and len(names) == len(set(names)), names
    assert all(c['description'].startswith(f"/{c['command']}") for c in menu), menu
    # As it is offered: a Stop just before what lifts it.
    for name in names:
        before = len(x.posts(''))
        x.say(f'/{name}')
        wait(f'/{name} is answered', lambda b=before: len(x.posts('')) > b, 90)
    assert not x.posts('not available in this conversation'), x.posts('not available in this conversation')
    report('2m the command menu is set at each start', {'commands': len(names), 'not_available': 0})


def settled_by_the_operator(x, lost):
    def deliveries(*more):
        p = subprocess.run([ENTRY, 'deliveries', str(x.root / 'entry.json'), *more], capture_output=True, text=True, timeout=20)
        return p.returncode, json.loads(p.stdout) if p.returncode == 0 else p.stderr

    def uncertain(needle):
        code, out = deliveries()
        assert code == 0, out
        return next((d for d in out['uncertain'] if needle in d['first_words']), None)

    gone = f'never arrived {time.time_ns()}'
    x.bot.refuse_when = lambda method, body: 500 if method == 'sendMessage' and gone in body.get('text', '') else None
    x.say(gone)
    try:
        second = wait('the refused reply is uncertain', lambda: uncertain(gone))
    finally:
        x.bot.refuse_when = None
    first = uncertain(lost)
    reason = ['--reason', 'journey: looked at the receiver']
    settle = lambda d, how: deliveries('--resolve', d['id'], '--revision', d['revision'], '--as', how, *reason)
    assert settle(first, 'arrived')[0] == 0
    before = len(x.posts(gone))
    # Sent again, Telegram takes it and its answer is lost: another attempt,
    # so the same request, repeated also after a restart, sends nothing.
    x.bot.drop_when = lambda body: gone in body.get('text', '')
    assert settle(second, 'send-again')[0] == 0
    third = wait('sent again, its answer is lost', lambda: (d := uncertain(gone)) and d['revision'] != second['revision'] and d)
    stale = [settle(second, how)[0] for how in ('send-again', 'arrived')]
    x.kill()
    x.start()
    stale += [settle(second, how)[0] for how in ('send-again', 'arrived')]
    time.sleep(2)
    lost_again = {'stale_refused': stale == [1] * 4, 'posts': len(x.posts(gone)), 'same_attempt': uncertain(gone)['revision'] == third['revision']}
    assert lost_again == {'stale_refused': True, 'posts': 1, 'same_attempt': True}, lost_again
    # Who looks again may still have it sent: here the person deleted it.
    assert settle(third, 'send-again')[0] == 0
    again = lambda: next(d for d in x.observe()['deliveries'] if d['id'] == second['id'])
    wait('the one sent again is published', lambda: 'published' in json.dumps(again()['state']))
    twice, _ = settle(third, 'send-again')
    x.kill()
    x.start()
    time.sleep(2)
    counts = {'before': before, 'posts_sent_again': len(x.posts(gone)), 'posts_arrived': len(x.posts(lost)),
              'published_one_refused': twice == 1, 'left': deliveries()[1]['uncertain']}
    assert counts == {'before': 0, 'posts_sent_again': 2, 'posts_arrived': 1, 'published_one_refused': True, 'left': []}, counts
    report('4b the operator settles both ways', counts)


def units(text):
    """Telegram's length: UTF-16 code units."""
    return len(text.encode('utf-16-le')) // 2


def long_answer(x):
    marker = f'long-{time.time_ns()}'
    body = (marker + ' ' + 'palabra ñandú 🐆 café, ' * 400)[:4096]
    x.bot.refuse_when = lambda method, b: 400 if method == 'sendMessage' and units(b.get('text', '')) > 4096 else None
    x.bot.limit_when = lambda method, b: method == 'sendMessage' and marker in b.get('text', '')   # the first try: 429
    try:
        x.say(body)
        original = wait('the long message is an original', lambda: x.originals(lambda o: marker in o['text']), 30)[0]

        def parts():
            return sorted((d for d in x.observe()['deliveries']
                           if original['id'] in d['covers'] and d['kind'] == 'answer'), key=lambda d: d['part'])
        wait('every part is published', lambda: parts() and all('published' in json.dumps(d['state']) for d in parts()), 60)
        time.sleep(2)
        ds = parts()
        texts = [d['text'] for d in ds]
        with x.bot.lock:
            refused = [w for w in x.bot.writes if w.get('x_refused') and marker in w.get('text', '')]
            limited = [w for w in x.bot.writes if w.get('x_limited') and marker in w.get('text', '')]
            delivered = [m['text'] for m in x.bot.sent if m.get('message_thread_id') == 8 and m['text'] in texts]
        counts = {'parts': len(ds), 'within_limit': all(units(t) <= 4096 for t in texts),
                  'numbered': [d['part'] for d in ds] == list(range(len(ds))) and all(d['parts'] == len(ds) for d in ds),
                  'whole': body in ''.join(texts), 'refused_writes': len(refused), 'limited_writes': len(limited),
                  'posted_in_order': delivered == texts, 'uncertain': sum('uncertain' in json.dumps(d['state']) for d in ds),
                  'settled': original['id'] in [o['id'] for o in x.originals(lambda o: o['outcome'] == 'settled')]}
        assert counts['parts'] >= 2, counts
        assert {k: v for k, v in counts.items() if k != 'parts'} == {
            'within_limit': True, 'numbered': True, 'whole': True, 'refused_writes': 0, 'limited_writes': 1, 'posted_in_order': True,
            'uncertain': 0, 'settled': True}, counts
        report('5 a long answer in parts within the limit', counts)
    finally:
        x.bot.refuse_when = None


def stop_after_unreadable_recovery(x):
    ns = time.time_ns()
    first, later = f'before the stop {ns}', f'after the stop {ns}'
    x.kill()
    x.say(first)
    x.say('/stop')
    x.say(later)

    def journal():
        with sqlite3.connect(x.store) as db:
            return db.execute('SELECT seq, payload, taken_by, applied FROM journal WHERE conversation=? ORDER BY seq',
                              (x.rewrite,)).fetchall()

    def seqs():
        rows = journal()
        s1 = next((r[0] for r in rows if first in r[1]), None)
        s3 = next((r[0] for r in rows if later in r[1]), None)
        s2 = next((r[0] for r in rows if s1 and r[0] > s1 and '"/stop"' in r[1]), None)
        return (s1, s2, s3) if s1 and s2 and s3 else None
    s1, s2, s3 = wait('the three items are journaled', seqs, 30)
    assert s1 < s2 < s3
    with sqlite3.connect(x.store) as db:
        saved = db.execute('SELECT payload FROM journal WHERE seq=?', (s1,)).fetchone()[0]
        db.execute("UPDATE journal SET taken_by='new' WHERE seq IN (?, ?)", (s1, s2))
        db.execute("INSERT INTO cursors(conversation, engine, position) VALUES(?, 'new', ?)"
                   " ON CONFLICT(conversation, engine) DO UPDATE SET position=excluded.position", (x.rewrite, s2))
        db.execute("UPDATE journal SET payload='{' WHERE seq=?", (s1,))   # unreadable
    x.start()
    time.sleep(4)

    def state(seq):
        return next((r[2], r[3]) for r in journal() if r[0] == seq)
    while_unreadable = [state(s)[1] for s in (s1, s2, s3)]
    later_taken = state(s3)[0]
    later_answered_early = len(x.posts(later))
    with sqlite3.connect(x.store) as db:
        db.execute('UPDATE journal SET payload=? WHERE seq=?', (saved, s1))
    wait('the Stop is applied', lambda: any(c['stopped'] for c in x.observe()['conversations'] if c['id'] == x.rewrite), 30)
    time.sleep(3)
    later_answered_stopped = len(x.posts(later))
    x.say('/resume')
    wait('#Rewrite resumed', lambda: not any(c['stopped'] for c in x.observe()['conversations'] if c['id'] == x.rewrite))
    # Rows 1 to 6 write more than the bot's 40 writes a minute once every
    # message also has its reactions and "typing" (#1776): the answer may
    # wait for the window to slide, up to one window (60 s) past the last
    # write.
    wait('the later message is served after resume', lambda: x.posts(later), 90)
    counts = {'applied_while_unreadable': while_unreadable, 'later_claimed_while_unreadable': later_taken is not None,
              'later_answered_before_stop': later_answered_early + later_answered_stopped,
              'stop_applied_after_restore': True, 'later_answered_after_resume': len(x.posts(later))}
    assert counts == {'applied_while_unreadable': [0, 0, 0], 'later_claimed_while_unreadable': False,
                      'later_answered_before_stop': 0, 'stop_applied_after_restore': True,
                      'later_answered_after_resume': 1}, counts
    report('6 a failed recovery read never lets a later message overtake a Stop', counts)


def stop_behind_messages(x):
    ns = time.time_ns()

    def stopped():
        return any(c['stopped'] for c in x.observe()['conversations'] if c['id'] == x.rewrite)

    def phases(name):
        return [o['phase']['phase'] for o in x.originals(lambda o: o['text'].startswith(f'{name} {ns}'))]

    def waiting(name, *after, many=6):
        """Some messages and what follows them, all while the entry is down. The first one's turn would last."""
        x.kill()
        for n in range(many):
            x.say(f'{name} {ns} part {n}' + (f' [fixture:slow=4000,reply=answer to {name} {ns}]' if n == 0 else ''))
        for text in after:
            x.say(text)
            time.sleep(0.2)
        with contextlib.closing(sqlite3.connect(x.store)) as db:
            wait('they are journaled', lambda: db.execute('SELECT count(*) FROM journal WHERE conversation=? AND applied=0', (x.rewrite,)).fetchone()[0] == many + len(after), 60)
        x.start()

    def answered(name):
        wait(f'{name} is answered', lambda: x.posts(f'answer to {name} {ns}'), 60)
        wait('each of them', lambda: set(phases(name)) == {'answered'}, 30)
        return [len(phases(name)), len(x.posts(f'answer to {name} {ns}')), x.harness_read(f'{name} {ns} part 0')]
    waiting('resumed', '/stop', '/resume')
    counts = {'resumed': answered('resumed')}
    for name, stop in (('stopped', '/stop'), ('phrase', 'pará')):
        waiting(name, stop, f'after {name} {ns}')
        wait('it is stopped', stopped, 30)
        time.sleep(3)
        kept = [sorted(set(phases(name))), phases(f'after {name}'), x.harness_read(f'{name} {ns}')]
        x.say('/resume')
        counts[name] = [*kept, answered(name)]
        wait('and the one after the Stop', lambda name=name: phases(f'after {name}') == ['answered'], 60)
    # More of them than an entry takes at a time.
    waiting('many', '/stop', '/resume', many=56)
    counts['many'] = answered('many')
    x.say(f'begun {ns} [fixture:slow=60000,reply=answer to begun {ns}]')
    wait('its turn runs', lambda: x.harness_read(f'begun {ns}') == 1, 30)
    x.kill()
    before = len(x.posts('Resumed.'))
    x.say('/stop')
    x.say('/resume')
    x.start()
    # Its harness may not have said yet that nothing runs: then the person is told to resume it again.
    wait('it is resumed, or told that not yet', lambda: len(x.posts('Resumed.')) > before or x.posts('Not resumed'), 60)
    if len(x.posts('Resumed.')) == before:
        wait('it says that it stopped', lambda: x.posts('Stopped. Nothing more runs')[-1:] and stopped(), 60)
        time.sleep(1)
        x.say('/resume')
    x.say(f'next {ns} [fixture:reply=answer to next {ns}]')
    wait('the next one is answered', lambda: x.posts(f'answer to next {ns}'), 90)
    # Cut, or what its harness had ended meanwhile: never given again.
    counts['begun'] = [phases('begun')[0] in ('answered', 'interrupted', 'uncertain'), x.harness_read(f'begun {ns}'), len(x.posts(f'answer to begun {ns}')) <= 1]
    each = [['queued'], ['queued'], 0, [6, 1, 1]]
    assert counts == {'resumed': [6, 1, 1], 'stopped': each, 'phrase': each, 'many': [56, 1, 1], 'begun': [True, 1, True]}, counts
    report('7 a Stop behind messages that wait for the entry goes before them, and each is answered once after /resume', counts)


class App:
    """DaimonApp for the paired human: the real dashboard over this Gateway,
    what the person sends and what each of its views then shows."""

    def __init__(self, x):
        sys.path.insert(0, str(HERE.parents[1]))
        from fastapi.testclient import TestClient

        from dashboard.app import create_app
        from dashboard.provider import Provider
        config = {'receiver_config': str(x.j.config), 'state_dir': str(x.root / 'dashboard'),
                  'origin': 'https://example.test', 'bot_id': 123}
        self.provider = Provider(config)
        self.client = TestClient(create_app(config, self.provider, lambda raw, bot: int(raw)), base_url=config['origin'])
        self.headers = {'origin': config['origin']}
        self.headers['authorization'] = 'Bearer ' + self.call('/api/session', {'init_data': '100'})['session_token']
        page = self.call('/api/interaction/inputs')
        self.binding, self.headers['x-dashboard-csrf'] = page['binding'], page['csrf']

    def call(self, path, body=None):
        r = (self.client.get(path, headers=self.headers) if body is None
             else self.client.post(path, json=body, headers=self.headers))
        assert r.status_code == 200, (path, r.status_code, r.text)
        return r.json()

    def topic(self, key):
        """The destination the app sends with a Topic selected."""
        return next(s['destination'] for s in self.call('/api/interaction/sessions')['sessions'] if s['audio_key'] == key)

    def send(self, text, reply=None, ident=None):
        body = {'id': ident or str(uuid.uuid4()), 'binding': self.binding, 'text': text}
        return self.call('/api/interaction/inputs', {**body, 'reply': reply} if reply else body)

    def refused(self, text):
        """What the person reads when it is not sent (nothing was submitted)."""
        r = self.client.post('/api/interaction/inputs', headers=self.headers,
                             json={'id': str(uuid.uuid4()), 'binding': self.binding, 'text': text})
        assert r.status_code == 409 and r.json()['submission_attempted'] is False, (text, r.status_code, r.text)
        return r.json()['reason']

    def answers(self):
        """Every answer the app's conversation holds, page after page."""
        found, at = [], {'delivery': 0, 'native': 0}
        while True:
            page = self.call(f"/api/interaction?delivery={at['delivery']}&native={at['native']}")
            found += [i['preview'] for i in page['items'] if i['kind'] == 'integrator_answer']
            following = {k: page['cursor'][k] for k in at}
            if following == at:
                return found
            at = following

    def conversation(self, needle):
        """The answers with the text in the app's conversation."""
        return [text for text in self.answers() if needle in text]

    def topic_view(self, thread, needle):
        """The messages of the daimon with the text in the Topic's own view,
        as the app's stream reader makes them."""
        topics = {row['thread_id']: self.provider.identity(row) for row in self.provider.bindings()}
        events, before = [], 0
        while True:
            page = self.call(f'/api/gateway/v1/stream?before={before}')
            events, before = page['items'] + events, page['before']
            if not page['earlier']:
                break
        mine = [e for e in events if e['topic'] == topics[thread]]
        script = ("const {thread}=require('./dashboard/web/integrator-stream.js');let i='';"
                  "process.stdin.on('data',c=>i+=c).on('end',()=>console.log(JSON.stringify(thread(JSON.parse(i)))))")
        done = subprocess.run(['node', '-e', script], input=json.dumps(mine), capture_output=True, text=True,
                              cwd=HERE.parents[1], timeout=60, check=True)
        return [i['text'] for i in json.loads(done.stdout) if i['role'] == 'assistant' and needle in (i.get('text') or '')]


def app_status(x):
    """A. /status in DaimonApp for a Topic of the new core."""
    app, asked = App(x), 'Status of Rewrite'
    ways = [('selected', '/status', app.topic(x.rewrite)), ('named', '#Beta /status', None)]
    for n, (way, text, reply) in enumerate(ways, 1):
        assert app.send(text, reply)['phase'] == 'journaled', way
        wait(f'{way}: the answer in the app', lambda: len(app.conversation(asked)) == n, 60)
        wait(f"{way}: the answer in the Topic's view", lambda: len(app.topic_view(8, asked)) == n, 60)
    app.send('/fork x', app.topic(x.rewrite))
    wait('the unavailable command in the app', lambda: app.conversation('/fork x is not available'), 60)
    x.say('/stop')
    wait('/stop stops', lambda: any(c['stopped'] for c in x.observe()['conversations'] if c['id'] == x.rewrite))
    app.send('/status', app.topic(x.rewrite))
    stopped = wait('the stopped state in the app', lambda: [t for t in app.conversation(asked) if 'State: stop' in t], 60)
    time.sleep(2)
    told = app.conversation(asked)
    counts = {'in_the_app': len(told), 'in_the_topic_view': len(app.topic_view(8, asked)),
              'says_harness_and_state': sum('Harness: reference' in t and 'State: at rest' in t for t in told),
              'says_stopped': len(stopped), 'telegram_posts': len(x.posts(asked)),
              'read_by_the_model': x.harness_read('/status'),
              'still_stopped': any(c['stopped'] for c in x.observe()['conversations'] if c['id'] == x.rewrite)}
    assert counts == {'in_the_app': 3, 'in_the_topic_view': 3, 'says_harness_and_state': 2, 'says_stopped': 1,
                      'telegram_posts': 0, 'read_by_the_model': 0, 'still_stopped': True}, (counts, told)
    report('A /status is answered in DaimonApp and in its view of the Topic', counts)

    # A2. A new /stop of a stopped conversation is answered on Telegram; the
    # same one, delivered again to either side, is not.
    def store(*statements):
        with contextlib.closing(sqlite3.connect(x.store, timeout=20)) as db, db:
            return [db.execute(sql).fetchall() for sql in statements][-1]
    with x.j.lock:
        x.j.sequence += 1
        again = {'update_id': x.j.sequence, 'message': {
            'message_id': x.j.sequence, 'message_thread_id': 8, 'text': '/stop', 'chat': {'id': 100, 'type': 'private'},
            'from': {'id': 100, 'is_bot': False, 'first_name': 'Fixture'}}}
        x.j.updates.append(again)
    wait('the new /stop is answered', lambda: x.posts('Already stopped'), 60)
    x.j.updates.append(again)
    last = "FROM journal WHERE entry = 'telegram'"
    store(f'UPDATE journal SET applied = 0 WHERE seq = (SELECT max(seq) {last})')
    wait('it was applied again', lambda: store(f'SELECT 1 {last} AND applied = 0') == [])
    time.sleep(2)
    counts = {'already_stopped': len(x.posts('Already stopped')), 'stopped': len(x.posts('Stopped. Nothing more runs'))}
    assert counts == {'already_stopped': 1, 'stopped': 1}, counts
    report('A2 a new /stop of a stopped conversation is answered once', counts)

    # A3. The entry applies a command and is lost before the queue knows, for
    # longer than a command waits. With its answer lost too, the person reads
    # that the result is not confirmed yet, then the result; with its answer
    # already shown, nothing more.
    def told(needle):
        return [t for t in app.answers() if needle in t]

    def goal():
        return next((g for g in x.observe()['goals'] if g['conversation'] == x.rewrite), None)
    refuse = "BEGIN SELECT RAISE(ABORT, 'journey'); END"
    no_ack = f"CREATE TRIGGER no_ack BEFORE UPDATE OF applied ON commands WHEN NEW.applied = 1 AND NEW.taken_by = 'new' {refuse}"
    no_answer = f'CREATE TRIGGER no_answer BEFORE INSERT ON gateway_answers {refuse}'
    late = 'UPDATE commands SET at = at - 300001, started = started - 300001 WHERE applied = 0'
    app.send('/goal A3', app.topic(x.rewrite))
    wait('the goal is set', lambda: told('Goal set'), 60)
    store(no_ack, no_answer)
    app.send('/goal pause', app.topic(x.rewrite))
    wait('it is paused', lambda: goal()['status'] == 'paused')
    revision = goal()['revision']
    x.kill()
    store('DROP TRIGGER no_ack', 'DROP TRIGGER no_answer', late)
    wait('the person is told it is not confirmed', lambda: told('/goal: its result is not confirmed yet'), 60)
    before = len(told('Goal paused'))
    x.start()
    wait('the result follows', lambda: told('Goal paused'), 60)
    applied_once = goal()['revision'] == revision
    store(no_ack)
    app.send('/goal clear', app.topic(x.rewrite))
    wait('the answer is shown', lambda: told('Goal cleared'), 60)
    x.kill()
    store('DROP TRIGGER no_ack', late)
    wait('it is over', lambda: store('SELECT 1 FROM commands WHERE applied = 0') == [], 60)
    x.start()
    time.sleep(3)
    notices = told('its result is not confirmed yet')
    counts = {'result_before_the_notice': before, 'results': len(told('Goal paused')), 'applied_once': applied_once,
              'says_it_may_follow': 'If its answer arrives, it follows here' in notices[0],
              'cleared': len(told('Goal cleared')), 'notices': len(notices)}
    assert counts == {'result_before_the_notice': 0, 'results': 1, 'applied_once': True, 'says_it_may_follow': True,
                      'cleared': 1, 'notices': 1}, counts
    report('A3 a result not confirmed in time is told as such, and follows', counts)

    # A4. A Stop that takes long to confirm, and a /resume meanwhile, from the
    # app and from Telegram: each reads what really happens where it asked.
    x.kill()
    x.config['core']['interrupt_grace_ms'] = 15000
    (x.root / 'entry.json').write_text(json.dumps(x.config))
    x.start()
    app.send('/resume', app.topic(x.rewrite))
    wait('it is resumed', lambda: told('Resumed.'), 60)
    x.say('[fixture:slow=30000,slow_interrupt=6000] work')
    wait('it works', lambda: any(t['state'] == 'running' for t in x.observe()['turns']), 60)
    before = {t: len(x.posts(t)) for t in ('Stopped. Nothing', 'Not resumed: the current turn')}
    app.send('/STOP', app.topic(x.rewrite))
    wait('the app reads that it is stopping', lambda: told('Stopping: what runs here'), 60)
    early = len(told('Stopped. Nothing'))
    app.send('/RESUME', app.topic(x.rewrite))
    wait('the app reads that it is not resumed', lambda: told('Not resumed: the current turn'), 60)
    x.say('/resume')
    wait('and so does Telegram', lambda: len(x.posts('Not resumed: the current turn')) == before['Not resumed: the current turn'] + 2, 60)
    held = any(c['stop_state'] == 'stopping' for c in x.observe()['conversations'] if c['id'] == x.rewrite)
    wait('"Stopped" follows on Telegram', lambda: len(x.posts('Stopped. Nothing')) == before['Stopped. Nothing'] + 1, 60)
    app.send('/resume', app.topic(x.rewrite))
    wait('then it is resumed', lambda: len(told('Resumed.')) == 2, 60)
    counts = {'stopped_too_early': early, 'still_stopping_meanwhile': held, 'stopping': len(told('Stopping: ')),
              'not_resumed': len(told('Not resumed'))}
    assert counts == {'stopped_too_early': 0, 'still_stopping_meanwhile': True, 'stopping': 1, 'not_resumed': 1}, counts
    report('A4 a /resume while a Stop is being confirmed is told where it was asked', counts)


def app_commands_hold(x):
    """B. The cases of the review of #1922, on what the person sees."""
    app = App(x)

    def goal():
        return next((g for g in x.observe()['goals'] if g['conversation'] == x.rewrite), None)

    def told(needle):
        return app.conversation(needle)

    def old_db(sql, *args):
        with contextlib.closing(sqlite3.connect(x.j.root / 'state.sqlite', timeout=20)) as db, db:
            db.execute(sql, args)

    # B1. A goal of 4,000 characters that take two units each.
    long = 'B1 ' + '🐆' * 3_997
    app.send(f'#Beta /goal {long}')
    wait('the goal is set', lambda: goal() and goal()['objective'] == long)
    x.say('/status')
    status = wait('/status on Telegram', lambda: x.posts('Status of Rewrite'))
    before = len(x.posts(''))
    x.say('/goal')
    wait('/goal on Telegram', lambda: '🐆' * 3_997 in ''.join(m['text'] for m in x.posts('')[before:]))
    x.say('/goal pause')
    wait('the goal is paused', lambda: goal()['status'] == 'paused')
    uncertain = [d for d in x.observe()['deliveries'] if 'uncertain' in json.dumps(d['state'])]
    counts = {'status_messages': len(status), 'units': units(status[0]['text']) <= 4096,
              'says_it_was_cut': '… [cut: /goal shows it whole]' in status[0]['text'], 'uncertain': len(uncertain)}
    assert counts == {'status_messages': 1, 'units': True, 'says_it_was_cut': True, 'uncertain': 0}, (counts, status)
    report('B1 /status and /goal of the longest goal reach Telegram', counts)

    # B2. Names. The owner renames the Topic.
    revision = goal()['revision']
    old_db("INSERT OR REPLACE INTO bot_state(key, value) VALUES('session_title_owner:'||?||':8', 'Refactor')", x.chat)
    app.send('#Refactor /status')
    wait('the name of now', lambda: len(told('Status of Rewrite')) == 1, 60)
    reasons = [app.refused(t) for t in ('#Beta /goal clear', '#Beta /status', '#Nobody /status', '#Beta /stop')]
    time.sleep(2)
    counts = {'reasons_name_it': sum(r.startswith(('#Beta', '#Nobody')) for r in reasons), 'answers': len(told('Status of Rewrite')),
              'goal_untouched': goal()['revision'] == revision, 'model_read': x.harness_read('/status')}
    assert counts == {'reasons_name_it': 4, 'answers': 1, 'goal_untouched': True, 'model_read': 0}, (counts, reasons)
    report('B2 a command typed in the app goes to the name the Topic has now or nowhere', counts)

    # B3. A page that shows another generation of the entry.
    page = app.binding
    app.binding = 'f' * 64
    reasons = [app.refused(t) for t in ('#Refactor /goal clear', '#Refactor /stop')]
    app.binding = page
    time.sleep(1)
    stopped = any(c['stopped'] for c in x.observe()['conversations'] if c['id'] == x.rewrite)
    counts = {'told': sum('nothing was changed' in r for r in reasons), 'goal_untouched': goal()['revision'] == revision, 'stopped': stopped}
    assert counts == {'told': 2, 'goal_untouched': True, 'stopped': False}, (counts, reasons)
    report('B3 a stale page changes nothing', counts)

    # B4. The same id again: with the entry down, after it starts, and after
    # the Topic was renamed.
    x.kill()
    ident = str(uuid.uuid4())
    app.send('#Refactor /goal B4 once', ident=ident)
    app.send('#Refactor /goal B4 once', ident=ident)
    x.start()
    wait('the command that waited is applied', lambda: goal()['objective'] == 'B4 once')
    wait('and answered', lambda: told('B4 once'), 60)
    after = goal()['revision']
    old_db("UPDATE bot_state SET value='Renamed' WHERE key='session_title_owner:'||?||':8'", x.chat)
    x.kill()
    app.send('#Refactor /goal B4 once', ident=ident)
    x.start()
    app.send('#Refactor /goal B4 once', ident=ident)
    time.sleep(3)
    counts = {'answers': len(told('B4 once')), 'applied_again': goal()['revision'] != after}
    assert counts == {'answers': 1, 'applied_again': False}, (counts, goal())
    report('B4 the same command id across restarts is applied once', counts)

    # B5. The Topic is stopped with an audio unread: the entry reserves what
    # comes after it and applies none of it. Five minutes later (their time in
    # the queue is set back) the person is told, and a Resume does not bring
    # them back.
    def stopped():
        return any(c['stopped'] for c in x.observe()['conversations'] if c['id'] == x.rewrite)

    def queue(sql, *args):
        with contextlib.closing(sqlite3.connect(x.store, timeout=20)) as db, db:
            return db.execute(sql, args).fetchall()
    x.say('/stop')
    wait('it is stopped', stopped)
    answers = len(told('Status of Rewrite'))
    x.bot.files['b5'] = b'sound'
    x.j.admit('', topic=8, message_fields={'voice': {'file_id': 'b5', 'file_size': 5, 'duration': 1}})
    waiting = "SELECT 1 FROM journal WHERE conversation = ? AND applied = 0"
    wait('the audio is reserved', lambda: queue(waiting + " AND taken_by = 'new' AND kind = 'human'", x.rewrite))
    app.send('#Renamed /goal clear')
    app.send('#Renamed /status')
    wait('both are reserved', lambda: len(queue("SELECT 1 FROM commands WHERE taken_by = 'new' AND applied = 0")) == 2)
    time.sleep(2)
    early = len(told('was not applied'))
    queue('UPDATE commands SET at = at - 300001 WHERE applied = 0')
    wait('the person is told of both', lambda: len(told('was not applied')) == 2, 60)
    x.say('/resume')
    wait('it is resumed', lambda: not stopped())
    wait('the audio is over', lambda: not queue(waiting, x.rewrite), 60)
    time.sleep(2)
    counts = {'told_early': early, 'told': len(told('was not applied')), 'goal': goal()['objective'],
              'uncertain': len(told('may not have been')), 'status_answers': len(told('Status of Rewrite')) - answers}
    assert counts == {'told_early': 0, 'told': 2, 'goal': 'B4 once', 'uncertain': 0, 'status_answers': 0}, counts
    report('B5 a command reserved behind an unread audio expires', counts)

    # B6. A command that waits when an earlier entry takes over: that entry
    # names the conversation when it starts, and says nothing of commands.
    x.kill()
    app.send('#Renamed /goal clear')
    with contextlib.closing(sqlite3.connect(x.store, timeout=20)) as db, db:
        db.execute('UPDATE conversations SET at = at + 1 WHERE id = ?', (x.rewrite,))
        journaled = db.execute("SELECT count(*) FROM journal WHERE conversation = ? AND applied = 0", (x.rewrite,)).fetchone()[0]
    wait('the person is told in the app', lambda: len(told('/goal was not applied')) == 2, 60)
    reason = app.refused('#Renamed /status')
    # Back to this release, and later to the Gateway with one waiting.
    x.start()
    time.sleep(2)
    kept = goal()['objective'] == 'B4 once'
    x.kill()
    app.send('#Renamed /goal pause')
    # As a released handover leaves it.
    with contextlib.closing(sqlite3.connect(x.store, timeout=20)) as db, db:
        db.execute("UPDATE owners SET engine = 'old', revision = revision + 1 WHERE conversation = ?", (x.rewrite,))
    wait('and when its entry is taken off', lambda: len(told('/goal was not applied')) == 3, 60)
    time.sleep(2)
    counts = {'told': len(told('/goal was not applied')) - 1, 'goal_kept': kept, 'for_the_earlier_entry': journaled,
              'refused_meanwhile': 'not available' in reason, 'on_telegram': len(x.posts('was not applied')) + len(x.posts('control command'))}
    assert counts == {'told': 2, 'goal_kept': True, 'for_the_earlier_entry': 0, 'refused_meanwhile': True, 'on_telegram': 0}, (counts, reason)
    report('B6 a command nobody takes is answered in the app and never applied', counts)


def every_command_answers(x):
    """C. Every command and control of the app, in any spelling, with and
    without a goal, stopped or not, each sent twice under its id, while
    Telegram refuses everything: one answer in the app each."""
    # The goal's turn runs until the Stop, however slow the machine is.
    x.kill()
    x.config['core']['turn_deadline_ms'] = 600000
    (x.root / 'entry.json').write_text(json.dumps(x.config))
    x.start()
    app = App(x)
    x.bot.refuse_when = lambda method, body: 502
    # (state, what is typed for the Topic, how its answer starts)
    nothing, offered = 'Nothing to resume: this conversation is not stopped.', 'is not available in this conversation yet'
    asked = [('no goal', t, a) for t, a in [
        ('/status', 'Status of'), ('/STATUS', 'Status of'), ('/goal', 'No goal is set'), ('/GOAL pause', 'No goal is set'),
        ('/goal resume', 'No goal is set'), ('/Goal clear', 'No goal is set'), ('/goal edit', 'The goal editor'),
        ('/resume', nothing), ('/RESUME', nothing), ('/RENEW later', offered), ('/fork x', offered), ('/resume now', offered),
        ('/renew', '')]]
    asked += [('no goal, stopped', t, a) for t, a in [
        ('/STOP', 'Stopped. Nothing more runs'), ('/stop', 'Already stopped.'), ('/status', 'Status of'), ('/goal', 'No goal is set'),
        ('/goal pause', 'No goal is set'), ('/goal clear', 'No goal is set'), ('/Renew', ''), ('/RESUME', 'Resumed.'),
        ('/Interrupt', 'Stopped. '), ('/resume', 'Resumed.'), ('/stop', 'Stopped. ')]]
    asked += [('goal, stopped', t, a) for t, a in [
        ('/goal keep it', 'Goal set'), ('/status', 'Status of'), ('/goal', 'Goal: '), ('/renew', ''),
        ('/goal pause', 'Goal paused'), ('/goal pause', 'The goal is already paused'),
        ('/RESUME', 'Resumed. The goal stays paused')]]
    asked += [('goal paused', t, a) for t, a in [
        ('/Resume', 'Nothing to resume'), ('/status', 'Status of'), ('/goal', 'Goal: paused'), ('/renew', '')]]
    asked += [('goal active', t, a) for t, a in [
        ('/goal resume', 'Goal resumed'), ('/status', 'Status of'), ('/goal', 'Goal: active'), ('/resume', nothing), ('/renew', '')]]
    # Three continuations with nothing new make the core wait: a Resume ends
    # the wait. One that works has nothing to resume.
    asked += [('goal waiting', '/GOAL RESUME', 'Goal resumed')]
    asked += [('goal working', t, a) for t, a in [
        ('/goal edit [fixture:hold] keep that', 'Goal set'), ('/GOAL RESUME', 'Nothing was paused'),
        ('/status', 'State: working on its goal'), ('/renew', 'Not renewed: a turn is running'), ('/resume', nothing), ('/STOP', 'Stopp')]]
    asked += [('goal paused by the Stop', t, a) for t, a in [('/goal', 'Goal: paused'), ('/status', 'Status of')]]

    def answers(ident):
        return [d for d in x.observe()['deliveries']
                if d['destination']['surface'] == 'web' and d['destination'].get('message') == ident]

    def goal():
        return next(g for g in x.observe()['goals'] if g['conversation'] == x.rewrite)
    table, sent = [], []
    for state, text, start in asked:
        if state == 'goal waiting':
            wait('the goal waits', lambda: goal().get('waiting'), 60)
        if state == 'goal working' and table[-1][1].startswith('/goal edit'):
            wait('it works', lambda: any(t['continuation'] and t['state'] == 'running' and t['goal_revision'] == goal()['revision']
                                         for t in x.observe()['turns']))
        ident = str(uuid.uuid4())
        for _ in range(2):
            assert app.send(text, app.topic(x.rewrite), ident)['phase'] == 'journaled', text
        told = wait(f'{state}: {text} is answered', lambda: answers(ident), 60)[0]['text']
        assert start in told, (state, text, told)
        table.append((state, text, told.splitlines()[0][:110]))
        sent.append((text, ident))
    # Again, all of them, once each was answered and after a restart.
    x.kill()
    x.start()
    for text, ident in sent:
        assert app.send(text, app.topic(x.rewrite), ident)['phase'] == 'journaled', text
    def shown():
        return [t for t in app.answers() if t.startswith('#Beta')]
    wait('all are shown in the app', lambda: len(shown()) >= len(sent), 120)
    time.sleep(3)
    for row in table:
        print('  ' + ' | '.join(row))
    counts = {'asked': len(sent), 'one_answer': sum(len(answers(i)) == 1 for _, i in sent),
              'in_the_app': len(shown()), 'read_by_the_model': sum(x.harness_read(t) for t in ('/RESUME', '/STOP', '/stat'))}
    assert counts == {'asked': len(sent), 'one_answer': len(sent), 'in_the_app': len(sent), 'read_by_the_model': 0}, counts
    report('C every command is answered once in the app in every state', counts)


def app_settings(x):
    """D. /model, /effort, /rename and /new typed in DaimonApp."""
    app = App(x)

    def told(text, start):
        ident, topic, known = str(uuid.uuid4()), app.topic(x.rewrite), len(app.answers())
        assert app.send(text, topic, ident)['phase'] == 'journaled', text
        # Its own answer, never that of the same command sent before.
        return wait(f'{text} is answered in the app', lambda: [t for t in app.answers()[known:] if start in t], 60)[-1]

    def run_with(text):
        x.say(text)
        wait(f'{text}: its turn ran', lambda: x.harness_read(text) == 1 and all(
            t['state'] == 'finished' for t in x.observe()['turns']), 60)
        return next((r['id'], h.get('options', [])) for r in x.native_records() for h in r['history'] if text in h['text'])
    native, plain = run_with('D before')
    told('/model m-large', 'The model is now m-large, from the next turn on.')
    told('/think HIGH', 'The effort is now high, from the next turn on.')
    told('/effort extreme', 'Nothing was changed: refused: the adapter refuses it')
    shown = told('/status', 'Model: m-large (chosen)')
    after = run_with('D after')
    counts = {'options_before': plain, 'options_after': after[1], 'same_native_session': after[0] == native,
              'status_says_the_effort': 'Effort: high (chosen)' in shown, 'telegram_posts': len(x.posts('is now'))}
    assert counts == {'options_before': [], 'options_after': ['model=m-large', 'effort=high'], 'same_native_session': True,
                      'status_says_the_effort': True, 'telegram_posts': 0}, counts
    report('D1 /model and /effort typed in the app apply to the next turn', counts)

    names = lambda: [s['title'] for s in app.call('/api/interaction/sessions')['sessions'] if s['audio_key'] == x.rewrite]  # noqa: E731
    told('/rename PlanB', 'Topic renamed to "PlanB".')
    wait('the app shows the new name', lambda: names() == ['PlanB'], 60)
    assert app.send('#PlanB /model')['phase'] == 'journaled'
    wait('it is selected by its new name', lambda: [t for t in app.answers() if 'The model is m-large.' in t], 60)
    old = app.refused('#Beta /status')
    told('/new PlanN', 'Session renewed')
    wait('the app shows the name given with /new', lambda: names() == ['PlanN'], 60)
    named = run_with('D named')
    told('/clear', 'Session renewed')  # What /new does, and the name stays.
    renewed = run_with('D renewed')
    counts = {'telegram_renames': [r['name'] for r in x.bot.renames], 'former_name_refused': old.startswith('#Beta'),
              'new_native_session': len({native, named[0], renewed[0]}) == 3, 'options_kept': renewed[1],
              'read_by_the_model': sum(x.harness_read(t) for t in ('/rename', '/new', '/clear', '/model'))}
    assert counts == {'telegram_renames': ['PlanB', 'PlanN'], 'former_name_refused': True, 'new_native_session': True,
                      'options_kept': ['model=m-large', 'effort=high'], 'read_by_the_model': 0}, counts
    report('D2 /rename and /new typed in the app are seen in Telegram and in the app', counts)

    # D3. The same four typed in Telegram, through the real Gateway.
    typed = [('/model default', 'The model is the configured one again'), ('/effort low', 'The effort is now low'),
             ('/rename PlanT', 'Topic renamed to "PlanT".'), ('/new', 'Session renewed')]
    before = len(app.answers())
    for text, start in typed:
        x.say(text)
        wait(f'{text} is answered in Telegram', lambda: x.posts(start), 60)
    wait('the app shows the name given in Telegram', lambda: names() == ['PlanT'], 60)
    last = run_with('D telegram')
    counts = {'answers': [len(x.posts(start)) for _, start in typed], 'options': last[1], 'new_native_session': last[0] != renewed[0],
              'answered_in_the_app': len([t for t in app.answers()[before:] if 'PlanT' in t]),
              'read_by_the_model': sum(x.harness_read(t) for t, _ in typed)}
    assert counts == {'answers': [1, 1, 1, 1], 'options': ['effort=low'], 'new_native_session': True,
                      'answered_in_the_app': 0, 'read_by_the_model': 0}, counts
    report('D3 the same commands typed in Telegram', counts)

    # D4. The name changed in Telegram's own interface, and the bot's own echo.
    said = len(x.bot.sent)
    with x.j.lock:
        for who, bot, name in ((100, False, 'PlanU'), (7, True, 'Echo')):
            x.j.sequence += 1
            x.j.updates.append({'update_id': x.j.sequence, 'message': {
                'message_id': x.j.sequence, 'message_thread_id': 8, 'chat': {'id': 100, 'type': 'private'},
                'from': {'id': who, 'is_bot': bot, 'first_name': 'Fixture'},
                'forum_topic_edited': {'name': name, 'icon_custom_emoji_id': '1111'}}})
    wait('the app shows that name', lambda: names() == ['PlanU'], 60)
    # The icon is looked up as a projection: once the bot's writes of the last minute leave it room.
    icon = lambda: 'Icon: 🚀' in told('/status', 'Status of PlanU') or time.sleep(2)  # noqa: E731
    counts = {'app': names(), 'icon': wait('the icon was looked up', icon, 90), 'posts': len(x.bot.sent) - said,
              'read_by_the_model': x.harness_read('PlanU')}
    assert counts == {'app': ['PlanU'], 'icon': True, 'posts': 0, 'read_by_the_model': 0}, counts
    report('D4 a name and an icon changed in Telegram itself reach the entry and the app', counts)

    # D5. The same question typed in the Topic itself.
    before = len(app.answers())
    x.say('/status')
    status = wait('/status on Telegram', lambda: x.posts('Status of PlanU'), 60)
    time.sleep(2)
    counts = {'posts': len(x.posts('Status of PlanU')), 'icon': 'Icon: 🚀' in status[0]['text'],
              'answered_in_the_app': len(app.answers()) - before}
    assert counts == {'posts': 1, 'icon': True, 'answered_in_the_app': 0}, counts
    report('D5 /status typed in Telegram names the Topic as it is now', counts)


def number(commission):
    """The number the person names it by."""
    return re.search(r'[0-9]+$', commission)[0].lstrip('0')


def app_pending(x):
    """F. /pending typed in DaimonApp, and the same in Telegram."""
    app = App(x)
    app.send('/pending', app.topic(x.rewrite))
    wait('nothing waits', lambda: [t for t in app.answers() if 'Waiting for you in Rewrite: 0' in t], 60)
    x.say(f'F start [fixture:worker=Deploy|{x.root}/never]')
    work = wait('the worker', lambda: x.observe()['consultations'])[0]['id']
    x.say(f'On commission {work}, which is still open [fixture:report=blocked:the key of the server]')
    line = f'Blocked: commission {work}, your worker «Deploy»: the key of the server'
    wait('shown once', lambda: x.posts(line))
    x.say('F lost [fixture:crash_after_accept_once]')
    wait('uncertain', lambda: any(o['outcome'] == 'uncertain' for o in x.observe()['originals']), 60)
    wait('the worker is back', lambda: all(t['state'] == 'finished' for t in x.observe()['turns']), 60)
    line = f'- {number(work)}. your worker «Deploy»: the key of the server'
    before, turns = len(x.posts('Waiting for you')), len(x.observe()['turns'])
    app.send('/pending', app.topic(x.rewrite))
    [told] = wait('the app shows it', lambda: [t for t in app.answers() if 'nothing for you to do: 1' in t], 60)
    posted = len(x.posts('Waiting for you')) - before
    x.say('/pending')
    [post] = wait('and Telegram, its own', lambda: x.posts('Waiting for you in Rewrite: 0'), 60)
    counts = {'names_the_commission': line in told, 'posted_on_telegram': posted,
              'says_where_not_what': 'A message you sent from Telegram' in told and 'F lost' not in told}
    assert counts == {'names_the_commission': True, 'posted_on_telegram': 0, 'says_where_not_what': True}, (counts, told)
    report('F1 /pending typed in the app lists what waits for the person', counts)
    counts = {'names_the_commission': line in post['text'], 'names_the_message': '«F lost' in post['text'],
              'turns': len(x.observe()['turns']) - turns, 'read_by_the_model': x.harness_read('/pending')}
    assert counts == {'names_the_commission': True, 'names_the_message': True, 'turns': 0, 'read_by_the_model': 0}, (counts, post['text'])
    report('F2 /pending typed in Telegram lists the same there', counts)

    # What the daimon opens for the person: the same list, and the person
    # takes one off alone from either place.
    def opened(what):
        x.say(f'F for them [fixture:person={what}/the site cannot go up]')
        [post] = wait('shown once', lambda: x.posts(f'«{what}»: the site cannot go up'), 60)
        wait('the turn ended', lambda: all(t['state'] == 'finished' for t in x.observe()['turns']), 60)
        return re.search(r'commission (\S+),', post['text'])[1]

    def state(item):
        [c] = [c for c in x.observe()['consultations'] if c['id'] == item]
        return c['state']['state'], c['commission']['state']

    pay, name, key = opened('Pay the domain'), opened('Choose a name'), opened('Lend the key')
    x.kill()  # they are kept: the next start lists them
    x.start()
    turns = len(x.observe()['turns'])
    app.send('/pending', app.topic(x.rewrite))
    [told] = wait('the app lists the three', lambda: [t for t in app.answers() if 'Waiting for you in Rewrite: 3' in t], 60)
    app.send(f'/pending done {number(pay)}', app.topic(x.rewrite))
    taken = f'Taken off your list: {number(pay)}. Pay the domain.'
    wait('taken off in the app', lambda: [t for t in app.answers() if taken in t], 60)
    counts = {'listed': f'- {number(pay)}. Pay the domain: the site cannot go up' in told, 'item': state(pay),
              'posted_on_telegram': len(x.posts(taken)), 'turns': len(x.observe()['turns']) - turns}
    assert counts == {'listed': True, 'item': ('returned', 'done'), 'posted_on_telegram': 0, 'turns': 0}, (counts, told)
    report('F3 the person takes off in the app what the daimon opened for them', counts)
    x.say(f'/pending done {number(name)}')
    wait('taken off in Telegram', lambda: x.posts(f'Taken off your list: {number(name)}. Choose a name.'), 60)
    x.say(f'/pending done {number(name)}')
    wait('nothing left to take', lambda: x.posts(f'Nothing was changed: no {number(name)} waits'), 60)
    quiet = len(x.observe()['turns']) - turns
    x.say(f'On commission {key}, which is still open [fixture:report=done:they lent it]')
    wait('the daimon closed its own', lambda: state(key) == ('returned', 'done'), 60)
    x.say('F and now')
    wait('answered', lambda: x.harness_read('F and now'), 60)
    x.say('/pending')
    wait('only the worker is left', lambda: len(x.posts('Waiting for you in Rewrite: 0')) == 2, 60)
    note = 'the person took off their list, as done'
    counts = {'turns_of_its_own': quiet, 'item': state(name), 'told': x.harness_read(note),
              'names_both': x.harness_read(f'commission {pay}, «Pay the domain»; commission {name}, «Choose a name»'),
              'read_by_the_model': x.harness_read('/pending done')}
    assert counts == {'turns_of_its_own': 0, 'item': ('returned', 'done'), 'told': 1, 'names_both': 1, 'read_by_the_model': 0}, counts
    report('F4 in Telegram too, and the daimon learns it once with its next turn', counts)
    pending_buttons(x, opened, state)
    pending_in_the_app(x, app, opened, state)


def pending_buttons(x, opened, state):
    """F5. A button of the entry's message, pressed in Telegram: the update is
    the Gateway's, the work is the entry's."""
    x.j.telegram_methods = []

    def acknowledged():
        return x.j.telegram_methods.count('answerCallbackQuery')

    def press(message, text, user=100):
        [data] = [b['callback_data'] for row in message['reply_markup']['inline_keyboard'] for b in row if text in b['text']]
        seen = acknowledged()
        x.j.admit(callback=({'message_id': message['message_id'], 'chat': {'id': x.chat, 'type': 'private'},
                             'from': {'id': 123, 'is_bot': True, 'first_name': 'Fixture'}, 'text': message['text']}, data),
                  topic=8, user=user)
        wait('the Gateway acknowledges the press', lambda: acknowledged() == seen + 1, 60)

    def newest(start, count=1):
        return wait(start, lambda: (lambda got: got[-1] if len(got) >= count else None)(
            [m for m in x.posts(start) if m['text'].startswith(start)]), 60)
    seal, book = opened('Lend the seal'), opened('Buy the book')
    turns = len(x.observe()['turns'])
    lists = len(x.posts('Waiting for you in Rewrite'))
    x.say('/pending')
    menu = newest('Waiting for you in Rewrite', lists + 1)
    press(menu, 'Lend the seal')
    card = newest('Te espera · It waits for you: ')
    # The entry is down when it is pressed: kept, and done once.
    x.kill()
    press(card, 'Hecho · Done')
    waited = state_kept(x, seal)
    x.start()
    newest(f'Taken off your list: {number(seal)}. Lend the seal')
    press(card, 'Hecho · Done')
    newest(f'Nothing was changed: no {number(seal)} waits for you here any more')
    press(menu, 'Buy the book')
    card = newest('Te espera · It waits for you: ', 2)
    press(card, 'Responder · Answer')
    newest('Tu respuesta a · Your answer to: ')
    quiet = len(x.observe()['turns']) - turns
    # The question was in the chat before the text: its number is lower.
    wait('acknowledged', lambda: all(d['state']['state'] not in ('pending', 'sending') for d in x.observe()['deliveries']), 60)
    x.j.admit('F bought at the fair', topic=8, message_fields={'message_id': 900001})
    newest(f'Your answer reached the daimon: {number(book)}. Buy the book')
    wait('the daimon read it', lambda: x.harness_read('F bought at the fair'), 60)
    counts = {'waited_while_down': waited, 'done': state(seal), 'answered': state(book), 'turns_of_the_buttons': quiet,
              'done_once': len(x.posts(f'Taken off your list: {number(seal)}.')),
              'read_with_what_it_answers': sum(f'Commission {book}, which waited for me in /pending' in o['kind'].get('quoted', '') for o in x.kept())}
    assert counts == {'waited_while_down': 'open', 'done': ('returned', 'done'), 'answered': ('returned', 'done'), 'turns_of_the_buttons': 0,
                      'done_once': 1, 'read_with_what_it_answers': 1}, counts
    report('F5 the buttons of /pending in Telegram: each press counts once, also while the entry is down', counts)


def state_kept(x, item):
    """How that one stands in the store of an entry that is down."""
    with contextlib.closing(sqlite3.connect(x.root / 'entry' / 'core.sqlite', timeout=10)) as db:
        [body] = [json.loads(b) for b, in db.execute("SELECT body FROM docs WHERE kind = 'consultation'") if json.loads(b)['id'] == item]
    return body['state']['state']


def pending_in_the_app(x, app, opened, state):
    """F6. The same from DaimonApp, typed, and answered there."""
    form, gift = opened('Sign the form'), opened('Choose the gift')
    # The answers of those turns are posted after they end: they are not counted.
    wait('acknowledged', lambda: all(d['state']['state'] not in ('pending', 'sending') for d in x.observe()['deliveries']), 60)
    turns, posted = len(x.observe()['turns']), len(x.bot.sent)

    def typed(text, start):
        known = len(app.answers())
        app.send(text, app.topic(x.rewrite))
        return wait(f'{text} is answered in the app', lambda: [t for t in app.answers()[known:] if start in t], 60)[0]
    waits = re.search(r'Waiting for you in Rewrite: (\d+)', typed('/pending', 'Waiting for you in Rewrite: '))[1]
    said = typed('/status', 'Status of Rewrite').splitlines()[2]
    whole = typed(f'/pending {number(form)}', 'Te espera · It waits for you: ')
    typed(f'/pending cancel {number(form)}', f'Cancelled: {number(form)}. Sign the form')
    again = typed(f'/pending cancel {number(form)}', 'Nothing was changed: ')
    quiet, seen = len(x.observe()['turns']) - turns, len(x.bot.sent) - posted
    app.send(f'/pending answer {number(gift)} F a kite,\nred', app.topic(x.rewrite))
    wait('the daimon read it', lambda: x.harness_read('F a kite,\nred'), 60)
    wait('and answered in the app', lambda: [t for t in app.answers() if 'F a kite' in t], 60)
    past = typed('/pending history', 'Historial · History: ')
    counts = {'whole': 'the site cannot go up' in whole and f'/pending cancel {number(form)}' in whole, 'cancelled': state(form),
              'status_counts': said == f'Te esperan · Waiting for you: {waits} (/pending)', 'said_so': 'you cancelled it' in again, 'answered': state(gift), 'turns': quiet, 'posted_on_telegram': seen,
              'history': f'{number(form)}. Sign the form: lo cancelaste' in past and f'{number(gift)}. Choose the gift: lo respondiste' in past}
    assert counts == {'whole': True, 'cancelled': ('returned', 'declined'), 'status_counts': True, 'said_so': True, 'answered': ('returned', 'done'), 'turns': 0,
                      'posted_on_telegram': 0, 'history': True}, (counts, past, [m.get('text') for m in x.bot.sent[posted:][:3]])
    report('F6 in the app one is seen whole, cancelled or answered, and the history tells how each ended', counts)


def app_choices(x):
    """D5, D6. What the harness lists, and the harness a choice is for."""
    app, state = App(x), x.root / 'entry' / 'adapter'

    def told(text, start):
        assert app.send(text, app.topic(x.rewrite))['phase'] == 'journaled', text
        return wait(f'{text} is answered in the app', lambda: [t for t in app.answers() if start in t], 60)[-1]

    def options(text, directory=state):
        x.say(text)
        def got():
            records = [json.loads(p.read_text()) for p in directory.glob('native-*.json')]
            return [h.get('options', []) for r in records for h in r['history'] if text in h['text']]
        return wait(f'{text} was read', got, 60)[0]

    def switched(harness):
        wait('at rest', lambda: all(t['state'] == 'finished' for t in x.observe()['turns']), 60)
        p = subprocess.run([ENTRY, 'switch-harness', str(x.root / 'entry.json'), '--harness', harness, '--reason', 'the test'],
                           capture_output=True, text=True, timeout=60)
        assert p.returncode == 0, p.stderr
        wait(f'on {harness}', lambda: x.observe()['conversations'][0]['harness'] == harness, 60)
    # The harness lists its models as it starts; a second harness is served.
    x.kill()
    (state / 'harness-models').write_text('m-large\nm-small\n')
    x.config['adapters'] = {'other': {**x.config['adapter'], 'args': ['--state-dir', str(x.root / 'other')]}}
    (x.root / 'entry.json').write_text(json.dumps(x.config))
    x.start()
    told('/model reset all', 'The model and the effort are the configured ones again')
    assert options('D plain') == []
    told('/model m-small', 'The model is now m-small, from the next turn on.')
    assert options('D small') == ['model=m-small']
    wrong = told('/model m-smal', 'm-smal is not in the list')
    x.say('/model m-smal')
    wait('refused in Telegram', lambda: x.posts('m-smal is not in the list'), 60)
    # A check that takes long holds nothing: the Stop behind it goes first.
    (state / 'slow-check').write_text('8000')
    begun = time.monotonic()
    x.say('/model m-large')
    x.say('/stop')
    wait('stopped', lambda: x.observe()['conversations'][0]['stopped'], 60)
    took = time.monotonic() - begun
    wait('the choice is not made', lambda: x.posts('a Stop came before it was checked'), 60)
    (state / 'slow-check').unlink()
    x.say('/resume')
    wait('resumed', lambda: not x.observe()['conversations'][0]['stopped'], 60)
    after = options('D after the refusals')
    counts = {'refused': 'Nothing was changed: refused: m-smal is not in the list of models of this harness (m-large, m-small)' in wrong,
              'options': after, 'uncertain': [o['id'] for o in x.observe()['originals'] if o['outcome'] == 'uncertain'],
              'stop_waited': took > 6}
    assert counts == {'refused': True, 'options': ['model=m-small'], 'uncertain': [], 'stop_waited': False}, (counts, took)
    report('D5 a model the harness does not list is refused in the app and in Telegram', counts)

    switched('other')
    there = options('D on the other', x.root / 'other')
    told('/model m-else', 'nobody checked that name')
    chosen = options('D chosen there', x.root / 'other')
    switched('reference')
    counts = {'other_before': there, 'other_chosen': chosen, 'back': options('D back')}
    assert counts == {'other_before': [], 'other_chosen': ['model=m-else'], 'back': ['model=m-small']}, counts
    report('D6 a choice is for the harness it was made on', counts)


def stop_phrases(x):
    """P. A stop order in words, as the Gateway recognizes it, interrupts the
    turn of that topic alone: Alpha goes on."""
    proc, alpha = another_entry(x, x.alpha, 'Alpha')
    try:
        stops_one(x, alpha)
    finally:
        down(proc)


def stops_one(x, alpha):
    x.j.admit('[fixture:slow=60000] the long work of Alpha', topic=7)

    def alpha_works():
        return [t['state'] for t in alpha()['turns']] == ['running']
    wait('Alpha works', alpha_works)

    def stopped():
        return any(c['stopped'] for c in x.observe()['conversations'] if c['id'] == x.rewrite)

    def results():
        return [(t.get('result') or {}).get('result') for t in x.observe()['turns']]
    phrases = ['pará', 'stop', 'basta', 'frená']
    for n, phrase in enumerate(phrases, 1):
        x.say(f'[fixture:slow=30000] long work {n}')
        wait('it works', lambda n=n: any(t['state'] == 'running' for t in x.observe()['turns'])
             and x.harness_read(f'long work {n}'))
        x.say(phrase)
        wait(f'{phrase}: it stops', lambda n=n: stopped() and results().count('interrupted') == n)
        assert not x.harness_read(phrase), f'{phrase}: given to the model'
        x.say('/resume')
        wait('it is resumed', lambda: not stopped())
    x.say('no hace falta frenar nada, seguí')
    wait('words that are no order are a message', lambda: x.harness_read('no hace falta frenar nada'))
    counts = {'phrases': len(phrases), 'interrupted': results().count('interrupted'),
              'alpha_still_works': alpha_works(), 'stopped_at_the_end': stopped()}
    assert counts == {'phrases': 4, 'interrupted': 4, 'alpha_still_works': True, 'stopped_at_the_end': False}, counts
    report('P a stop order in words interrupts only the turn of its topic', counts)


def picture(width, height, shade):
    """A PNG of one colour."""
    def chunk(kind, body):
        return struct.pack('>I', len(body)) + kind + body + struct.pack('>I', zlib.crc32(kind + body))
    lines = (b'\0' + bytes([shade, 0, 0]) * width) * height
    return (b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', width, height, 8, 2, 0, 0, 0))
            + chunk(b'IDAT', zlib.compress(lines)) + chunk(b'IEND', b''))


def app_files(x):
    """W. The person writes to a topic of the new core from DaimonApp with
    eight pictures, each with the point they marked, and a file; nobody else
    can, and the answer is in the app's history."""
    app = App(x)

    def post(path, body, headers):
        return app.client.post(path, content=body, headers={**app.headers, **headers})
    # Who does not prove to be the person reads, writes and uploads nothing.
    strangers = [{'authorization': ''}, {'authorization': 'Bearer nobody'}]
    page = app.call('/api/interaction/inputs')
    body = {'id': str(uuid.uuid4()), 'binding': page['binding'], 'text': 'from a stranger'}
    refused = []
    for who in strangers:
        headers = {**app.headers, **who}
        refused += [app.client.get('/api/interaction', headers=headers).status_code,
                    app.client.post('/api/interaction/inputs', json=body, headers=headers).status_code,
                    post('/api/interaction/visual', b'x', who).status_code, post('/api/interaction/files', b'x', who).status_code]
    refused.append(app.client.post('/api/session', json={'init_data': '101'}, headers={'origin': app.headers['origin']}).status_code)
    refused.append(post('/api/interaction/files', b'x', {'x-dashboard-csrf': 'forged'}).status_code)
    assert all(code in (401, 403) for code in refused), refused

    ident, now = str(uuid.uuid4()), time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime(time.time() - 2))
    images = [picture(40 + n, 30, 20 * n) for n in range(8)]
    visual = []
    for n, image in enumerate(images):
        sha = hashlib.sha256(image).hexdigest()
        r = post('/api/interaction/visual', image, {'content-type': 'image/png', 'x-image-sha256': sha})
        assert r.status_code == 200, r.text
        visual.append({'source_kind': 'selected_image', 'source_id': str(uuid.uuid4()), 'image_sha256': sha, 'width': 40 + n,
                       'height': 30, 'captured_at': now, 'selected_at': now, 'selected_revision': sha, 'state': 'selected',
                       'point': {'x': 30 + n, 'y': n} if n != 3 else None})
    report_file = b'the report of the topic'
    ref = {'file_id': str(uuid.uuid4()), 'sha256': hashlib.sha256(report_file).hexdigest(), 'name': 'informe ñ.txt',
           'mime': 'text/plain', 'size': len(report_file)}
    r = post('/api/interaction/files', report_file, {'x-file-reference': quote(json.dumps(ref))})
    assert r.status_code == 200, r.text
    body = {'id': ident, 'binding': app.binding, 'text': 'Look at these [fixture:reply=I looked at them]',
            'reply': app.topic(x.rewrite), 'visual': visual, 'files': [ref],
            'client': {'surface': 'daimonapp-web', 'device': 'phone'}}
    for _ in range(2):  # sent again under its id
        app.call('/api/interaction/inputs', body)
    [o] = wait('the message at the topic', lambda: [o for o in x.kept() if 'Look at these' in o['text']], 60)
    brought = [(a['name'], a['digest'].removeprefix('sha256:')) for a in o['attachments']]
    assert brought == [*((f'selected-view-{n + 1}.png', v['image_sha256']) for n, v in enumerate(visual)),
                       ('informe ñ.txt', ref['sha256'])], brought
    held = [(x.root / 'entry' / 'attachments' / digest).read_bytes() for _, digest in brought]
    assert held == [*images, report_file], 'the entry keeps other files'
    for n, v in enumerate(visual):
        mark = f'selected-view-{n + 1}.png: x={30 + n}, y={n} of its {40 + n} by 30 pixels'
        assert (mark in o['text']) == (v['point'] is not None), (n, o['text'])
    wait('the model read the points', lambda: x.harness_read('selected-view-8.png: x=37'), 60)
    assert x.harness_read('selected-view-8.png: x=37') == 1, 'the model did not read the points'
    wait('the answer in the app', lambda: app.conversation('I looked at them'), 60)
    # The bot writes only so many a minute, and a copy waits for its room.
    wait('both in Telegram', lambda: len(x.posts('I looked at them')) >= 2, 90)
    time.sleep(2)
    counts = {'pictures_in_order': len(visual), 'files': 1, 'given_to_the_topic': len(x.originals(lambda o: 'Look at these' in o['text'])),
              'answers_in_the_app': len(app.conversation('I looked at them')), 'telegram_posts': len(x.posts('I looked at them')),
              # the message, whose text has these words here, and its answer
              'given_to_the_general': sum('Look at these' in json.dumps(e) for e in cli(x.store, 'journal', x.general)),
              'from_a_stranger': len(x.originals(lambda o: 'stranger' in o['text']))}
    assert counts == {'pictures_in_order': 8, 'files': 1, 'given_to_the_topic': 1, 'answers_in_the_app': 1, 'telegram_posts': 2,
                      'given_to_the_general': 0, 'from_a_stranger': 0}, counts
    # Both events of the message name the file, and it is read by them.
    with sqlite3.connect(x.j.root / 'state.sqlite', timeout=20) as db:
        events = db.execute("SELECT seq,source,doc FROM integrator_stream WHERE kind='original' AND text LIKE 'Look at these%' "
                            "AND source IN ('conversation_inputs','interaction_sources') ORDER BY seq").fetchall()
    assert [source for _, source, _ in events] == ['conversation_inputs', 'interaction_sources'], events
    named = {'name': ref['name'], 'media_type': ref['mime'], 'bytes': ref['size'], 'sha256': ref['sha256']}
    for seq, source, doc in events:
        assert json.loads(doc).get('files') == [named], (source, doc)
        assert json.loads(doc).get('client') == {'surface': 'daimonapp-web', 'device': 'phone'}, (source, doc)
        r = app.client.get(f"/api/gateway/v1/stream/{seq}/files/{ref['sha256']}", headers=app.headers)
        assert (r.status_code, r.content) == (200, report_file), (source, r.status_code)
    report('W DaimonApp with pictures, their points and a file to a topic, from the person alone', counts)

    # A file or a picture the Gateway's store lost: the app says which one to
    # attach again, and nothing is sent.
    lost, view = b'a file that is gone', picture(61, 30, 9)
    gone = {**ref, 'file_id': str(uuid.uuid4()), 'sha256': hashlib.sha256(lost).hexdigest(), 'name': 'gone.txt', 'size': len(lost)}
    sha = hashlib.sha256(view).hexdigest()
    marked = {**visual[0], 'source_id': str(uuid.uuid4()), 'image_sha256': sha, 'selected_revision': sha, 'width': 61}

    def upload():
        assert post('/api/interaction/files', lost, {'x-file-reference': quote(json.dumps(gone))}).status_code == 200
        assert post('/api/interaction/visual', view, {'content-type': 'image/png', 'x-image-sha256': sha}).status_code == 200

    def lose():
        (x.j.root / 'state.sqlite.files' / gone['sha256']).unlink()
        (x.j.root / 'state.sqlite.visual' / sha).unlink()
    upload()
    lose()
    body = {'binding': app.binding, 'text': 'Without two [fixture:reply=I miss two]', 'reply': app.topic(x.rewrite)}
    for only, code, says in (({'files': [gone]}, 409, 'The file gone.txt is no longer kept. Attach it again.'),
                             ({'visual': [marked]}, 400, 'Select the captured image again.')):
        r = app.client.post('/api/interaction/inputs', json={'id': str(uuid.uuid4()), **body, **only}, headers=app.headers)
        assert r.status_code == code and says in r.json()['detail'] and r.json()['submission_attempted'] is False, r.text

    # Handed over to nobody (here the staging directory refuses), the message
    # reads "saved; not sent" in the app, and nothing tries it again.
    upload()
    staging = pathlib.Path(f'{x.store}.files')
    staging.chmod(0o755)
    ident = str(uuid.uuid4())
    app.client.post('/api/interaction/inputs', headers=app.headers, json={
        'id': ident, **body, 'visual': [marked, visual[1]], 'files': [{**ref, 'file_id': str(uuid.uuid4())}, gone]})

    def phase(change=()):
        with contextlib.closing(sqlite3.connect(x.j.root / 'state.sqlite', timeout=20)) as db, db:
            for sql in change:
                db.execute(sql, (ident,))
            return [p for (p,) in db.execute(
                'SELECT i.phase FROM interaction_instructions i JOIN interaction_sources s ON s.id=i.input_id WHERE s.event_id=?', (ident,))]
    wait('it is not sent', lambda: phase() == ['retained_unsent'])
    # A Gateway that stopped between taking a message and handing it over
    # leaves it in its queue. With its files lost there, the next look sends
    # it with the rest: it says what is missing and leaves the queue.
    lose()
    staging.chmod(0o700)
    phase(["UPDATE interaction_sources SET created_at=datetime('now', '-10 minutes') WHERE event_id=?",
           "UPDATE interaction_instructions SET phase='queued' WHERE input_id=(SELECT id FROM interaction_sources WHERE event_id=?)"])
    [o] = wait('the message without its lost files', lambda: [o for o in x.kept() if 'Without two' in o['text']], 90)
    for name in ('selected-view-1.png', 'gone.txt'):
        assert f'was not read: {name}: the Gateway no longer has it as it was sent.' in o['text'], o['text']
    assert [a['name'] for a in o['attachments']] == ['selected-view-2.png', 'informe ñ.txt'], o['attachments']
    wait('its answer in the app', lambda: app.conversation('I miss two'), 60)
    assert phase() != ['queued']
    counts = {'refused_in_the_app': 2, 'given_to_the_topic': len(x.originals(lambda o: 'Without two' in o['text'])),
              'answers_in_the_app': len(app.conversation('I miss two'))}
    assert counts == {'refused_in_the_app': 2, 'given_to_the_topic': 1, 'answers_in_the_app': 1}, counts
    upload()  # the Gateway's own export, at the end, wants every file
    report('W a file the Gateway lost is told to the person, or named in the message', counts)


def every_client(x):
    """X. What the person writes in each client, and its answer, is once in
    the others: the app, its web and the Topic in Telegram."""
    app, posts = App(x), lambda needle: [m for m in x.bot.sent if needle in m.get('text', '')]

    def in_stream(needle):
        with contextlib.closing(sqlite3.connect(x.j.root / 'state.sqlite', timeout=20)) as db:
            return db.execute("SELECT kind,source,doc FROM integrator_stream WHERE text LIKE ? AND kind IN ('original','reply') "
                              "AND source LIKE 'core_%'", (f'%{needle}%',)).fetchall()
    counts = {}
    for n, client in enumerate(({'surface': 'daimonapp-web', 'device': 'desktop'}, {'surface': 'daimonapp-web', 'device': 'phone'})):
        # Written in the general's window with this Topic selected.
        app.call('/api/interaction/inputs', {'id': str(uuid.uuid4()), 'binding': app.binding, 'client': client,
                                             'text': f'Written in web {n} [fixture:reply=Answer {n} for **all**]', 'reply': app.topic(x.rewrite)})
        wait('its answer in the app', lambda: app.conversation(f'Answer {n} for'), 60)
        wait('both in Telegram', lambda: len(posts(f'Answer {n} for')) == 2, 60)
        written, answer = posts(f'Answer {n} for')
        who = 'DaimonApp web (computadora)' if n == 0 else 'DaimonApp web (teléfono)'
        assert written['text'].splitlines()[0] == who, written
        assert answer['text'] == f'Answer {n} for all' and answer['x_html'].endswith('<b>all</b>'), answer
        assert {m['message_thread_id'] for m in (written, answer)} == {8}, 'a copy in another Topic'
    x.say('Written in Telegram [fixture:reply=Answer for the app]')
    wait('its answer in the Topic of the app', lambda: len(app.topic_view(8, 'Answer for the app')) == 1, 60)
    time.sleep(2)
    mine = in_stream('Written in Telegram')
    assert [(kind, source) for kind, source, _ in mine] == [('original', 'core_originals')], mine
    assert json.loads(mine[0][2])['channel'].startswith('telegram:'), mine
    counts = {'app_to_telegram': [len(posts(f'Answer {n} for')) for n in range(2)], 'telegram_to_app': len(app.topic_view(8, 'Answer for the app')),
              'telegram_again_in_telegram': len(posts('Answer for the app')), 'answers_in_the_app': [len(app.conversation(f'Answer {n} for')) for n in range(2)],
              'read_once_each': [len(x.originals(lambda o, n=n: f'Written in web {n}' in o['text'])) for n in range(2)]}
    assert counts == {'app_to_telegram': [2, 2], 'telegram_to_app': 1, 'telegram_again_in_telegram': 1, 'answers_in_the_app': [1, 1],
                      'read_once_each': [1, 1]}, counts
    report('X what the person writes in one client, and its answer, is once in the others', counts)


def main():
    if len(sys.argv) > 5:  # one part alone
        x = Rig(app=True)
        try:
            globals()[sys.argv[5]](x)
        finally:
            print(x.tail())
            x.close()
        return
    x = Rig(app=True)
    try:
        app_status(x)
    except BaseException:
        print(x.tail())
        raise
    finally:
        x.close()
    x = Rig(app=True)
    try:
        app_commands_hold(x)
    except BaseException:
        print(x.tail())
        raise
    finally:
        x.close()
    x = Rig(app=True)
    try:
        every_command_answers(x)
    except BaseException:
        print(x.tail())
        raise
    finally:
        x.close()
    x = Rig(app=True)
    try:
        every_client(x)
        app_settings(x)
        app_choices(x)
        app_files(x)
        # Not before the rows below: the chat's writes of a minute are bounded.
        stop_phrases(x)
    except BaseException:
        print(x.tail())
        raise
    finally:
        x.close()
    x = Rig(app=True)
    try:
        app_pending(x)
        # Here, as isolated_start's rows need the chat's writes of a minute.
        quotes_arrive(x)
        menu_is_set(x)
    except BaseException:
        print(x.tail())
        raise
    finally:
        x.close()
    x = Rig()
    try:
        stop_behind_messages(x)
    except BaseException:
        print(x.tail())
        raise
    finally:
        x.close()
    x = Rig()
    try:
        isolated_start(x)
    except BaseException:
        print(x.tail())
        raise
    finally:
        x.close()
    x = Rig()
    try:
        lost_ack(x)
        refused_poll(x)
    except BaseException:
        print(x.tail())
        raise
    finally:
        x.close()
    x, poller = Rig(), None
    try:
        poller = TeleDaimon(x.j)
        refused_poll(x, poller)
        print('j_rewrite_entry: all rows passed')
    except BaseException:
        print(x.tail())
        raise
    finally:
        if poller:
            poller.close()
        x.close()


if __name__ == '__main__':
    main()
