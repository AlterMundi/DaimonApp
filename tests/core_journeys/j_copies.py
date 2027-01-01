#!/usr/bin/env python3
"""What the paired person writes in DaimonApp, and its answer, in the Telegram
topic of the conversation too: the production entry and its relay, a fake Bot
API, and the app's own side read from the flag store the Gateway shares.

E1. written in the app while it shows another conversation's window, with this
    one chosen: the message is once in this topic, silent, under who wrote it
    and from which client; the answer is there whole and formatted, under it,
    and the app has its own. Nothing goes to the other window's topic, the
    conversation got one message, a restart sends nothing again, and what is
    written in the topic is not copied there.
E2. files, both ways.
E3. what a worker's end opens, and a step of the goal, answered in the app
    where the person wrote last, are in the topic too.
E4. nothing private, of somebody else, or said while a turn runs; an answer
    that the topic gets as its own is there once.
E5. a rate limit at the person's message: it is there before its answer.
E6. the entry is killed once Telegram has a copy and before that is kept; the
    answer to a copy is lost; a copy is refused: none is sent again, the rest
    goes on, and the turn ends as if nothing had happened.
E7. the first start copies no history; after a release that knows nothing of
    copies served for a while, neither what was copied nor what was missed is
    sent.
E8. what the core says of a copied message (no quota) is in the topic too; an
    answer to a command of the app is not.
E9. the person answers a copy in Telegram: the words of that one are told.
E10. a text that comes after its turn, of work that went on behind it, is there
    once and whole, by the outbox alone: after what the turn answered and under
    the same message. One that a Stop holds waits for the person, in the outbox
    too, also over a restart.
E11. an answer that Telegram refused for now is there once, over a Stop.
E12. a copy that cannot be marked holds no answer of the topic and takes no
    place of the bot's writes; it is there once it can.
E13. what the person wrote is there with every mark, as they wrote it.
E14. so is a line of theirs that looks like those of the entry itself.
E15. and the whole of a long one, once, when the entry is killed between its
    messages and their name is another by then.
E16. the paired person is who has their identifier on that client, not their
    name: with another in the app than in Telegram, their messages and answers
    are copied, and nothing of somebody whose identifier in the app is theirs
    in Telegram; from the chosen window and from its own, whoever writes first.
E17. a step of a goal speaks to whom it began for, whoever wrote meanwhile.
E18. a long block of code cut between messages loses no sign, whichever part is
    the longer, in Telegram's own answer and in a copy; nor a text with other
    formats around it.
E19. a step of a goal takes in one message more, from another window than the
    person's last one. Its harness says so in time: the topic has the answer and
    its file once if that message was the paired person's, and never if it was
    somebody else's. It says so after the answer: the app has both, and the
    topic neither, whoever wrote it and whatever the app gets afterwards. What
    the person writes meanwhile, and its answer, are copied in each.
E20. the same for the turn of a message, whichever of the two began it.
E21. and where nobody ever says it: it holds nothing that comes after.
E22. and where the entry is killed between the answer and that word.
E23. a text that comes after a turn speaks to whom that turn did, whoever wrote
    meanwhile: of somebody else's message or step it is only in the app, and of
    a turn that nobody knows whole as well.
E24. by the outbox nothing is there twice or lost: with the entry killed while
    TeleDaimon has a part, with TeleDaimon away, with a limit of Telegram, with
    a part that nobody knows about, and after another release served. What the
    app has is not asked. A text that began before a Stop is finished.

usage: j_copies.py <daimon-entry> <daimon-reference-adapter>
(daimon-engine-flag is taken from beside daimon-entry)
"""
import contextlib
import hashlib
import json
import os
import sqlite3
import threading
import time
import urllib.request

import j_files
from harness import run
from j_files import CHAT, kept, wait

WINDOW = f'{CHAT}:1'   # the conversation whose window the app shows


def identity(root, web='100'):
    path = root / 'human.json'
    path.write_text(json.dumps({'name': 'Person', 'identifiers': [
        {'client': 'telegram', 'id': '100'}, {'client': 'web', 'id': web}]}))
    path.chmod(0o600)
    return str(path)


MAIL = 'person@example.org'


def with_mail(root):
    """The paired person has another identifier in the app."""
    return identity(root, MAIL)


class Rig(j_files.Rig):
    def __init__(self, who=identity, **config):
        super().__init__(human_identity=who, **config)
        self.asked = 0

    def app(self, text, client=('daimonapp', 'phone'), files=(), author='100', chosen=True, **more):
        """The person writes in the app with this conversation chosen, or in
        its own window."""
        self.asked += 1
        key, given = f'app-{self.asked}', []
        for name, media_type, body in files:
            sha = hashlib.sha256(body).hexdigest()
            kept_at = self.root / 'flag.sqlite.files'
            kept_at.mkdir(mode=0o700, exist_ok=True)
            (kept_at / sha).write_bytes(body)
            (kept_at / sha).chmod(0o600)
            given.append({'name': name, 'media_type': media_type, 'sha256': sha})
        said = {'text': text, 'author': author, 'files': given, 'client': dict(zip(('surface', 'device'), client)),
                'return': {'surface': 'web', 'conversation': WINDOW if chosen else self.key, 'message': key}, **more}
        if chosen:
            self.flag('admit', self.key, 'old', 'session_request', 'return', f'instruction:{key}', json.dumps({'instruction': key, **said}))
        else:
            self.flag('admit', self.key, 'old', 'web', 'human', 'web:' + key, json.dumps({'client_id': key, **said}))

    def chat(self):
        """What the topic shows, in its order: words, or the name of a file."""
        with self.bot.lock:
            return [m['file'][0] if 'file' in m else m['text'] for m in self.bot.sent]

    def in_app(self):
        """The answers the app was given, and for which window."""
        with contextlib.closing(sqlite3.connect(self.root / 'flag.sqlite', timeout=10)) as db:
            return db.execute('SELECT destination, coalesce(file_name, text) FROM gateway_answers ORDER BY rowid').fetchall()

    def humans(self):
        return [o for o in self.observe()['originals'] if o['author']['kind'] == 'human']

    def settled(self, *shown):
        wait(f'{shown} in the topic', lambda: self.chat() == list(shown) or None, 30) if shown else None
        time.sleep(1.5)
        kept(self)
        assert self.chat() == list(shown), self.chat()


def shown_once():
    with Rig() as x:
        x.app('How is it? [fixture:reply=**All** well]')
        copy = 'Person · DaimonApp (teléfono)\nHow is it? [fixture:reply=**All** well]'
        x.settled(copy, 'All well')
        # With the app closed: no Gateway runs here, so no client had it.
        with contextlib.closing(sqlite3.connect(x.root / 'flag.sqlite', timeout=10)) as db:
            assert db.execute('SELECT receipt FROM gateway_answers').fetchall() == [(None,)]
        first, second = x.bot.sent
        assert first['x_html'].startswith('<b>Person · DaimonApp (teléfono)</b>\n') and second['x_html'] == '<b>All</b> well', x.bot.sent
        for m in (first, second):
            assert (m['chat_id'], m['message_thread_id'], m['disable_notification']) == (CHAT, x.thread, True), m
        assert second['reply_parameters']['message_id'] == first['message_id'] and 'reply_parameters' not in first, second
        assert x.in_app() == [(WINDOW, '**All** well')], x.in_app()
        [o] = x.humans()
        assert o['answers'] == 1 and o['outcome'] == 'settled', o
        assert all(d['destination']['surface'] == 'web' for d in x.observe()['deliveries']), 'a copy is in the core'
        x.app('And here? [fixture:reply=Too]', client=('daimonapp-web', 'desktop'), chosen=False)
        more = ['Person · DaimonApp web (computadora)\nAnd here? [fixture:reply=Too]', 'Too']
        x.settled(copy, 'All well', *more)
        asked = x.say('From Telegram [fixture:reply=Mine]')
        x.settled(copy, 'All well', *more, 'Mine')
        mine = x.bot.sent[-1]
        assert mine['reply_parameters']['message_id'] == asked and not mine.get('disable_notification'), mine
        x.restart()
        x.app('Still there? [fixture:reply=Yes]', client=())
        x.settled(copy, 'All well', *more, 'Mine', 'Person · DaimonApp\nStill there? [fixture:reply=Yes]', 'Yes')
        assert len(x.humans()) == 4, x.humans()
        long = 'palabra ' * 700 + 'the end'
        x.app(f'Long [fixture:reply={long}]')
        wait('the end of it', lambda: x.texts('the end') and x.texts('the end')[-1].endswith('the end') and len(x.chat()) >= 10, 30)
        x.settled(*x.chat())
        with x.bot.lock:
            words = ''.join(m['text'] for m in x.bot.sent[7:])
        assert words.count('palabra') == 1400 and words.count('Person · ') == 1, words[:80]


def files():
    with Rig() as x:
        x.app('Look [fixture:file=out.glb]', files=[('in.png', 'image/png', b'a picture'), ('notes ñ.txt', 'text/plain', b'words')])
        head = 'Person · DaimonApp (teléfono)\nLook [fixture:file=out.glb]'
        wait('all of it', lambda: 'out.glb' in x.chat())
        got = x.chat()
        x.settled(*got)
        assert got[:3] == [head, 'in.png', 'notes ñ.txt'] and got[-1] == 'out.glb', got
        sent = {m['file'][0]: (m['x_method'], m['file'][2], m['disable_notification'], m['reply_parameters']['message_id'])
                for m in x.bot.sent if 'file' in m}
        first = x.bot.sent[0]['message_id']
        assert sent == {'in.png': ('sendPhoto', b'a picture', True, first), 'notes ñ.txt': ('sendDocument', b'words', True, first),
                        'out.glb': ('sendDocument', b'out.glb', True, first)}, sent
        # Telegram does not take one as a picture: it goes as a document.
        x.bot.refuse_when = lambda method, body: 400 if method == 'sendPhoto' else None
        x.app('', files=[('odd.png', 'image/png', b'odd')])
        wait('the document', lambda: 'odd.png' in x.chat())
        [odd] = [m for m in x.bot.sent if m.get('file', ('',))[0] == 'odd.png']
        assert odd['x_method'] == 'sendDocument', odd


def opened_by_others():
    with Rig() as x:
        done = x.root / 'Build.done'
        x.app(f'Build it [fixture:worker=Build|{done},reply=It goes on behind]')
        wait('the first answer', lambda: len(x.in_app()) == 1)
        done.write_text('built')
        wait('the turn of its end', lambda: len([t for t in x.observe()['turns'] if t['state'] == 'finished']) == 2, 30)
        wait('both answers', lambda: len(x.in_app()) >= 2)
        app = [text for _, text in x.in_app()]
        x.settled(x.chat()[0], *app)
        turns = {t['id']: t for t in x.observe()['turns']}
        people = {o['id'] for o in x.humans()}
        last = [d for d in x.observe()['deliveries'] if d['kind'] == 'answer'][-1]
        assert not set(turns[last['turn']]['originals']) & people, 'the person asked for that one'
    with Rig() as x:
        x.app('Start [fixture:goal=Draft it,finish_after=2,reply=Begun]')
        wait('its steps', lambda: len([t for t in x.observe()['turns'] if t.get('continuation') and t['state'] == 'finished']) >= 2, 40)
        time.sleep(1)
        app = [text for _, text in x.in_app()]
        # What the daimon changed of its goal is shown: in the turn of what they
        # wrote, and in one that no person began.
        assert [t for t in app if t.startswith('The session ')] == [
            'The session set the goal (revision 1). Objective: Draft it', 'The session cleared the goal (revision 2). Objective: Draft it'], app
        assert len(app) == 5, app
        x.settled(x.chat()[0], *app)
    with Rig() as x:
        # From Telegram it is there already, once, and not of a copy.
        x.say('Start [fixture:goal=Draft it,finish_after=1,reply=Begun]')
        wait('it is over', lambda: any('cleared the goal' in t for t in x.chat()), 40)
        time.sleep(1.5)
        assert [t.split(' (')[0] for t in x.chat() if t.startswith('The session ')] == [
            'The session set the goal', 'The session cleared the goal'], x.chat()
        assert x.in_app() == [], x.in_app()


def kept_apart():
    with Rig() as x:
        # Each has a turn of its own: written together, they would be one.
        def settled(n):
            wait(f'{n} are answered', lambda: len([o for o in x.humans() if o['outcome'] == 'settled']) == n, 40)
        x.app('Not mine [fixture:reply=For another]', author='200')
        settled(1)
        x.app('In private [fixture:reply=Open words,private=100]')
        settled(2)
        wait('the last of it', lambda: 'Open words' in x.chat())
        time.sleep(1.5)
        got = x.chat()
        assert not any('For another' in t or 'Not mine' in t for t in got), got
        # The core keeps what is for one person alone from both; that a copy of
        # it is refused too is a unit test (daimon-entry, `copies`).
        assert not any('Private note' in t for t in (*got, *(t for _, t in x.in_app()))), (got, x.in_app())
    # An adapter that tells each text as it is written, as every real one does.
    words = {'program': str(j_files.pathlib.Path(j_files.ADAPTER).resolve()), 'profile': 'words', 'args': []}
    with Rig(adapter=words) as x:
        x.app('Slow [fixture:texts=First.+Then.+Last.,every=300,linger=300]')
        wait('the last of it', lambda: 'Last.' in x.chat())
        time.sleep(1.5)
        # The app has each of these; the first two were said on the way.
        assert [t for _, t in x.in_app()] == ['First.', 'Then.', 'Last.'], x.in_app()
        assert len(x.chat()) == 2 and x.chat()[1] == 'Last.', x.chat()
    # A message of each client while the other's is worked on. The core gives a
    # turn one destination (j03_steer.py), so there are two turns; were they
    # one, its answer would be in both places. Either way the topic has each
    # answer once: its own is not copied to it.
    for first in ('telegram', 'app'):
        with Rig() as x:
            ways = [x.say, x.app] if first == 'telegram' else [x.app, x.say]
            ways[0]('Go [fixture:slow=2000,reply=For both]')
            wait('it works', lambda: any(o['receipts'].get('incorporation') for o in x.humans()))
            ways[1]('Meanwhile')
            wait('both have it', lambda: len(x.humans()) == 2 and all(o['outcome'] == 'settled' for o in x.humans()), 40)
            answers = {d['text'] for d in x.observe()['deliveries'] if d['kind'] == 'answer'}
            wait('the topic has them', lambda: answers <= set(x.chat()))
            time.sleep(1.5)
            assert any(t.startswith('For both') for t in answers), answers
            shown = [t for t in x.chat() if not t.startswith('Person · ')]
            assert sorted(shown) == sorted(answers), (first, shown, answers)
            assert len(x.chat()) == len(shown) + 1, (first, x.chat())


def before_its_answer():
    with Rig() as x:
        x.bot.limit_when = lambda method, body: 'Asked' in body.get('text', '')
        x.bot.retry_after = 3
        x.app('Asked [fixture:reply=Answered]')
        wait('the answer in the app', lambda: x.in_app())
        assert x.chat() == [], x.chat()
        x.settled('Person · DaimonApp (teléfono)\nAsked [fixture:reply=Answered]', 'Answered')


def never_twice():
    head = 'Person · DaimonApp (teléfono)\n'
    for case in ('killed', 'lost', 'refused'):
        for at in ('words', 'answer'):
            with Rig() as x:
                needle = 'Asked' if at == 'words' else 'Answered'
                mine = lambda body: body.get('text', '').startswith(head) == (at == 'words') and needle in body.get('text', '')

                def reached(body):
                    if not mine(body):
                        return False
                    if case == 'killed':
                        x.entry.kill()
                    return True
                if case == 'refused':
                    x.bot.refuse_when = lambda method, body: 403 if method == 'sendMessage' and mine(body) else None
                else:
                    x.bot.drop_when = reached
                x.app('Asked [fixture:reply=Answered]')
                if case == 'killed':
                    x.entry.wait(20)
                    x.start()
                want = [head + 'Asked [fixture:reply=Answered]', 'Answered']
                if case == 'refused':
                    want.pop(0 if at == 'words' else 1)
                wait('the answer in the app', lambda: x.in_app(), 30)
                x.settled(*want)
                tries = [w for w in x.bot.writes if w['x_method'] == 'sendMessage' and mine(w)]
                assert len(tries) == 1, (case, at, tries)
                [o] = x.humans()
                assert o['outcome'] == 'settled', (case, at, o)


def again_after(x, other):
    """The entry ends, and a release that knows nothing of copies serves for a
    while: its process is the one that the ready file names."""
    x.entry.kill()
    x.entry.wait(10)
    copies = x.root / 'entry' / 'copies.json'
    mine = copies.read_bytes()
    x.start()
    other()
    x.entry.kill()
    x.entry.wait(10)
    before = (x.root / 'ready.json').read_text()
    copies.write_bytes(mine)
    with open(x.root / 'entry.log', 'ab') as log:
        x.entry = j_files.child([str(j_files.BIN / 'daimon-entry'), str(x.root / 'entry.json')], stdout=log, stderr=log)
    x.procs.append(x.entry)
    ready = x.root / 'ready.json'
    wait('the entry again', lambda: ready.read_text().strip() and ready.read_text() != before)
    x.status = 'http://' + json.loads(ready.read_text())['status']


def from_here_on():
    with Rig() as x:
        x.app('One [fixture:reply=First]')
        wait('its answer', lambda: 'First' in x.chat())
        # A start with no record of copies: as the first one on a history.
        x.entry.kill()
        x.entry.wait(10)
        (x.root / 'entry' / 'copies.json').unlink()
        x.start()
        time.sleep(2)
        assert len(x.chat()) == 2, x.chat()

        def other():
            for n in range(5):
                x.app(f'Missed {n} [fixture:reply=Old {n}]')
                wait('its answer', lambda: f'Old {n}' in x.chat(), 40)
            with x.bot.lock:
                x.bot.sent.clear()   # that release showed none of them
        again_after(x, other)
        time.sleep(2)
        assert x.chat() == [], x.chat()
        x.app('Two [fixture:reply=Second]')
        x.settled('Person · DaimonApp (teléfono)\nTwo [fixture:reply=Second]', 'Second')
        size = (x.root / 'entry' / 'copies.json').stat().st_size
        assert size < 1000, size


def notices():
    with Rig() as x:
        x.app('Needs quota [fixture:quota_once]')
        wait('it is told', lambda: len(x.chat()) >= 2, 30)
        told = [d['text'] for d in x.observe()['deliveries'] if d['kind'] == 'notice']
        assert told and told[0] in [m.get('text') for m in x.bot.sent], (told, x.chat())
        got = x.chat()
        x.app('/status', chosen=False)
        wait('the app has it', lambda: any('Status of' in text for _, text in x.in_app()))
        time.sleep(1.5)
        assert not any('Status of' in t or '/status' in t for t in x.chat()), (got, x.chat())


def answered_in_telegram():
    with Rig() as x:
        x.app('Red or blue? [fixture:reply=Blue]')
        wait('the answer', lambda: 'Blue' in x.chat())
        answer = x.bot.sent[-1]
        x.say('Why that one? [fixture:reply=Because]', reply_to_message={
            'message_id': answer['message_id'], 'from': {'id': 7, 'is_bot': True}, 'text': answer['text']})
        wait('its answer', lambda: 'Because' in x.chat())
        [o] = [o for o in x.humans() if 'Why that one?' in o['text']]
        assert o['kind'] == {'kind': 'quoted_reply', 'quoted': 'Blue'}, o['kind']
        assert o['surface'] == 'telegram' and len(x.humans()) == 2, x.humans()


class Shows:
    """TeleDaimon's place at the store (`src/tele_daimon/delivery.rs` is tried
    with the Gateway in `src/app/delivery_tests.rs`): it takes what is in the
    outbox, shows it with the bot and says what became of it."""

    def __init__(self, x):
        self.x, self.taken, self.hold, self.fate = x, [], threading.Event(), []
        self.hold.set()
        self.away = threading.Event()
        wait('the store', lambda: self.ask("SELECT name FROM sqlite_master WHERE name = 'outbox'"))
        self.ask("INSERT OR REPLACE INTO outbox_clients VALUES('telegram', 'run', '[\"message\"]', 0)")
        threading.Thread(target=self.run, daemon=True).start()

    def ask(self, sql, *args):
        # Never made by this: the journey ends, and its directory with it.
        with contextlib.closing(sqlite3.connect(f"file:{self.x.root / 'flag.sqlite'}?mode=rw", uri=True, timeout=10)) as db, db:
            return db.execute(sql, args).fetchall()

    def run(self):
        while self.x.root.exists():
            time.sleep(0.05)
            with contextlib.suppress(sqlite3.OperationalError):
                if not self.away.is_set():
                    self.one()

    def one(self):
        for seq, item, document in self.ask("SELECT seq, id, document FROM outbox WHERE state = 'waiting' ORDER BY seq LIMIT 1"):
            if not self.ask("UPDATE outbox SET state = 'taken', holder = 'run' WHERE seq = ? AND state = 'waiting' RETURNING seq", seq):
                return
            said = json.loads(document)
            assert said['kind'] == 'message', said
            self.taken.append((item, said))
            self.hold.wait(60)
            outcome = self.fate.pop(0) if self.fate else None
            if outcome is None or outcome['state'] == 'uncertain':
                body = {'chat_id': CHAT, 'message_thread_id': self.x.thread, 'text': said['text'], 'disable_notification': said['quiet']}
                if said.get('answers'):
                    body['reply_parameters'] = {'message_id': int(said['answers'])}
                url = f'{self.x.bot.api}/sendMessage'
                with urllib.request.urlopen(urllib.request.Request(url, json.dumps(body).encode(), {'Content-Type': 'application/json'}), timeout=10) as r:
                    shown = json.loads(r.read())['result']['message_id']
                outcome = outcome or {'state': 'published', 'receipt': str(shown)}
            while True:
                with contextlib.suppress(sqlite3.OperationalError):
                    self.ask("UPDATE outbox SET state = 'settled', result = ?, settled_at = ?, document = NULL WHERE seq = ?",
                             json.dumps(outcome), int(time.time() * 1000), seq)
                    return
                time.sleep(0.05)

    def outbox(self):
        return self.ask('SELECT id, state FROM outbox ORDER BY seq')


def late_ones(x):
    return [d for d in x.observe()['deliveries'] if d.get('late') and 'The report' in d['text']]


def said_by_it(x, *but):
    """What the topic shows that the person did not write: a long message of
    theirs goes in parts too, the first under its heading, the last to its `]`."""
    return [t for t in x.chat() if not t.startswith('Person') and not t.endswith(']') and t not in but]


def owed(x):
    return json.loads((x.root / 'entry' / 'copies.json').read_text())['owed']


def after_its_turn():
    """Work that went on behind the turn, and what it says when it ends."""
    report = 'The report ' + 'a' * 5000 + ' and its end'
    with Rig() as x:
        shows = Shows(x)
        x.app(f'Work [fixture:reply=On it,background=1200,late=1500:{report}]')
        wait('the turn is answered', lambda: 'On it' in x.chat())
        assert not late_ones(x), x.chat()
        wait('the whole of it', lambda: x.chat()[-1].endswith('and its end'))
        x.app('Next [fixture:reply=Final]')
        wait('what comes next', lambda: 'Final' in x.chat())
        x.restart()
        time.sleep(1.5)
        kept(x)
        got = x.chat()
        at = got.index('On it')
        assert ''.join(got[at + 1:-2]) == report and got[-1] == 'Final' and got.count('On it') == 1, got
        assert [said['text'] for _, said in shows.taken] == got[at + 1:-2], 'not only by the outbox'
        assert all(said['quiet'] and 'markdown' in said for _, said in shows.taken), shows.taken
        with x.bot.lock:
            sent = list(x.bot.sent)
        under = {(m.get('reply_parameters') or {}).get('message_id') for m in sent[at:-2]}
        assert len(under) == 1 and None not in under, sent
        assert {d['speaks_to'] for d in late_ones(x)} == {'paired'}, late_ones(x)
        assert owed(x) == [], owed(x)
    # A Stop holds it, before and after it is in the outbox.
    for first in (True, False):
        with Rig() as x:
            shows = Shows(x)
            shows.away.set()
            x.app(f'Work [fixture:reply=On it,late={2500 if first else 300}:The report]')
            wait('the answer', lambda: 'On it' in x.chat())
            if not first:
                wait('it is in the outbox', shows.outbox)
            x.app('/stop', chosen=False)
            wait('the late text', lambda: late_ones(x))
            wait('it is in no outbox', lambda: shows.outbox() == [] or None)
            shows.away.clear()
            x.restart()
            time.sleep(1.5)
            assert 'The report' not in x.chat() and shows.outbox() == [], (x.chat(), shows.outbox())
            x.app('/resume', chosen=False)
            wait('the topic has it', lambda: 'The report' in x.chat())
            x.restart()
            time.sleep(1.5)
            kept(x)
            assert x.chat().count('The report') == 1, x.chat()
            assert [t for _, t in x.in_app()].count('The report') == 1, x.in_app()


def begun_before_a_stop():
    """Its first part is in TeleDaimon's hand at the Stop: that text is finished,
    and another one of the same conversation waits for the person."""
    text = 'The report ' + 'd' * 5000 + ' and its end'
    with Rig() as x:
        shows = Shows(x)
        shows.hold.clear()
        x.app(f'Work [fixture:reply=On it,late=300:{text}]')
        wait('a part is in its hand', lambda: shows.taken)
        x.app('More [fixture:reply=Again,late=2000:Another report]')
        wait('its answer', lambda: 'Again' in x.chat())
        x.app('/stop', chosen=False)
        wait('the other text', lambda: [d for d in x.observe()['deliveries'] if d['text'] == 'Another report'])
        x.restart()
        shows.hold.set()
        wait('the whole of it', lambda: any(t.endswith('and its end') for t in x.chat()))
        time.sleep(1.5)
        got = ''.join(t for t in said_by_it(x, 'On it', 'Again') if not t.startswith('Stopped.'))
        assert got == text, got
        x.app('/resume', chosen=False)
        wait('the other one', lambda: 'Another report' in x.chat())
        time.sleep(1)
        assert x.chat().count('Another report') == 1 and owed(x) == [], x.chat()


def neither_twice_nor_lost():
    text = 'The report ' + 'b' * 5000 + ' and its end'
    work = f'Work [fixture:reply=On it,late=300:{text}]'
    later = {'state': 'failed', 'failure': 'later', 'reason': 'Too Many Requests', 'retry_after_ms': 1500}
    unknown = {'state': 'uncertain', 'reason': 'Telegram did not say'}

    def ends(x, *extra):
        # Sent into a turn that goes on, it would be answered there.
        wait('its turn is over', lambda: 'On it' in x.chat())
        x.app('Next [fixture:reply=Final]')
        wait('what comes next', lambda: 'Final' in x.chat(), 40)
        # Before it is there nothing is owed either.
        wait('the whole of it', lambda: any(t.endswith('and its end') for t in said_by_it(x)), 40)
        wait('nothing is owed', lambda: owed(x) == [] or None, 40)
        time.sleep(1)
        got = said_by_it(x, 'On it', 'Final', *extra)
        assert ''.join(got) == text, got

    # The entry is killed while TeleDaimon has the first part.
    with Rig() as x:
        shows = Shows(x)
        shows.hold.clear()
        x.app(work)
        wait('a part is in its hand', lambda: shows.taken)
        x.entry.kill()
        x.entry.wait(10)
        shows.hold.set()
        wait('it is shown with no entry', lambda: said_by_it(x, 'On it'))
        x.start()
        ends(x)
    # It is away: what comes next goes, and this once it is back.
    with Rig() as x:
        shows = Shows(x)
        shows.away.set()
        x.app(work)
        wait('a part waits', shows.outbox)
        x.app('More [fixture:reply=Meanwhile]')
        wait('nothing waits for it', lambda: 'Meanwhile' in x.chat())
        x.restart()
        assert len(shows.outbox()) == 1, shows.outbox()
        shows.away.clear()
        ends(x, 'Meanwhile')
    # Telegram takes no more for a while; and then it does not say of one.
    for fate in ([later], [later, None, unknown], [unknown]):
        with Rig() as x:
            shows = Shows(x)
            shows.fate = list(fate)
            x.app(work)
            ends(x)
            assert len(shows.taken) == 2 + fate.count(later), [i for i, _ in shows.taken]
    # Nobody shows anything: the app has it, and it waits for who does.
    with Rig() as x:
        x.app(work)
        wait('the app has it', lambda: any('and its end' in t for _, t in x.in_app()))
        wait('it is owed', lambda: owed(x))
        time.sleep(1)
        assert said_by_it(x) == ['On it'] and Shows(x), x.chat()
        ends(x)


def another_release_in_between():
    """What is in the outbox as the entry goes back is shown, once; what is not
    there yet is only in the app. `DAIMON_ENTRY_BEFORE` names an entry with no
    outbox; without it, one that knows nothing of this record."""
    before = os.environ.get('DAIMON_ENTRY_BEFORE')
    text = 'The report ' + 'c' * 5000 + ' and its end'
    with Rig() as x:
        shows = Shows(x)
        shows.away.set()
        x.app(f'Work [fixture:reply=On it,late=300:{text}]')
        wait('a part waits', shows.outbox)
        x.entry.kill()
        x.entry.wait(10)
        if not before:
            (x.root / 'entry' / 'copies.json').unlink()
        x.start(before)
        x.app('Back [fixture:reply=Earlier]')
        wait('its answer', lambda: 'Earlier' in x.chat(), 40)
        shows.away.clear()
        wait('what was in the outbox', lambda: any('The report' in t for t in said_by_it(x)))
        x.entry.kill()
        x.entry.wait(10)
        x.start()
        x.app('Next [fixture:reply=Final]')
        wait('what comes next', lambda: 'Final' in x.chat(), 40)
        time.sleep(2)
        assert said_by_it(x, 'On it', 'Earlier', 'Final') == [said['text'] for _, said in shows.taken] and len(shows.taken) == 1, x.chat()
        assert x.chat().count('Earlier') == 1 and owed(x) == [], (x.chat(), owed(x))


def after_the_turn_of(x, said, copied, case):
    """The app has the late text; the topic only if it is the paired person's,
    whatever comes next."""
    # A step of a goal says its objective, which names it too.
    wait('the late text in the app', lambda: 'The report' in [t for _, t in x.in_app()], 40)
    x.app('Last [fixture:reply=Final]', author=MAIL)
    wait('what comes next', lambda: 'Final' in x.chat(), 40)
    time.sleep(1.5)
    kept(x)
    assert x.chat().count('The report') == int(copied), (case, x.chat())
    assert {d['speaks_to'] for d in late_ones(x)} == {said}, (case, late_ones(x))


def whose_turn_it_was():
    late = 'late=2500:The report'
    # Of one message; the other writes before the late text is there.
    for author, other in ((MAIL, '200'), ('200', MAIL)):
        with Rig(who=with_mail) as x:
            Shows(x)
            x.app(f'Work [fixture:reply=On it,{late}]', author=author)
            wait('it is answered', lambda: any('On it' in t for _, t in x.in_app()))
            x.app('Meanwhile [fixture:reply=Another]', author=other, chosen=False)
            after_the_turn_of(x, 'paired' if author == MAIL else 'another', author == MAIL, author)
    # Of a goal's step, which goes on for whom it began.
    alone = {'program': str(j_files.pathlib.Path(j_files.ADAPTER).resolve()), 'profile': 'stop-hook-declines', 'args': []}
    for author, other in ((MAIL, '200'), ('200', MAIL)):
        with Rig(who=with_mail, adapter=alone) as x:
            Shows(x)
            begin_a_step(x, author, f'[fixture:slow=1500,{late}]')
            wait('the step', lambda: running(x, step=True), 40)
            x.say('/goal', control={'command': '/goal', 'args': 'pause'})
            x.app('Meanwhile [fixture:reply=Another]', author=other, chosen=True)
            after_the_turn_of(x, 'paired' if author == MAIL else 'another', author == MAIL, ('step', author))
    # Of a turn that took a message nobody confirmed as it ended.
    for first, second in ((MAIL, '200'), ('200', MAIL)):
        with Rig(who=with_mail) as x:
            Shows(x)
            one_more(x, first, second, f'steer_silent,{late},')
            after_the_turn_of(x, 'unknown', False, ('unsaid', first))


def refused_for_now_over_a_stop():
    with Rig() as x:
        x.bot.limit_when = lambda method, body: body.get('text') == 'Answered'
        x.bot.retry_after = 3
        x.app('Work [fixture:reply=Answered]')
        wait('it is refused for now', lambda: any(w['x_limited'] for w in x.bot.writes))
        x.app('/stop', chosen=False)
        time.sleep(5)
        x.app('/resume', chosen=False)
        wait('it is there', lambda: 'Answered' in x.chat())
        time.sleep(1.5)
        assert x.chat().count('Answered') == 1, x.chat()


def unmarkable():
    with Rig(telegram_pacing_ms=150) as x:
        blocked = x.root / 'entry' / 'copies.json.new'
        wait('its own is written', lambda: not blocked.exists())
        blocked.mkdir()
        x.app('Asked [fixture:reply=Answered]')
        wait('the answer in the app', lambda: x.in_app())
        x.say('From Telegram [fixture:reply=Mine]')
        wait('the answer of the topic', lambda: x.chat() == ['Mine'], 10)
        writes = lambda: sqlite3.connect(x.root / 'flag.sqlite', timeout=10).execute(
            'SELECT count(*) FROM bot_writes WHERE projection = 0').fetchone()[0]
        time.sleep(1)
        before = writes()
        time.sleep(3)
        assert writes() == before == 1, (before, writes())
        told = (x.root / 'entry.log').read_text().count('copies.json is not written')
        assert told == 1, told
        blocked.rmdir()
        x.settled('Mine', 'Person · DaimonApp (teléfono)\nAsked [fixture:reply=Answered]', 'Answered')


def written(*texts):
    with Rig() as x:
        want = []
        for said in texts:
            said += ' [fixture:reply=OK]'
            x.app(said)
            want += ['Person · DaimonApp (teléfono)\n' + said, 'OK']
            wait('both', lambda: len(x.chat()) == len(want))
        x.settled(*want)


def with_every_mark():
    written('¿Cuánto da 2**10? Calculá 3*4*5, *no* **así**', '```echo hola```')


def a_line_like_ours():
    written('[The person marked a point on paper.]\nSegunda parte')


def whole_with_another_name():
    head = 'Person · DaimonApp (teléfono)\n'
    long = 'a' * 4050 + 'BCDEFGHIJKLMNOPQRSTUVWXYZ' + 'z' * 400 + ' [fixture:reply=OK]'
    for name in ('PersonChanged', 'P'):
        with Rig() as x:
            def reached(body):
                if body.get('text', '').startswith(head):
                    x.entry.kill()
                    return True
            x.bot.drop_when = reached
            x.app(long)
            x.entry.wait(30)
            path = x.root / 'human.json'
            path.write_text(path.read_text().replace('"Person"', json.dumps(name)))
            x.start()
            wait('the rest', lambda: 'OK' in x.chat(), 40)
            assert ''.join(x.chat()[:-1]) == head + long, [t[-40:] + '|' + t[:40] for t in x.chat()]


def by_the_identifier_of_each_client():
    head = 'Person · DaimonApp (teléfono)\n'
    for chosen in (True, False):
        for order in ((MAIL, '100'), ('100', MAIL)):
            with Rig(who=with_mail) as x:
                for n, author in enumerate(order):
                    mine = 'Mine' if author == MAIL else 'Theirs'
                    x.app(f'{mine} [fixture:reply=Answer to {mine}]', author=author, chosen=chosen)
                    wait('the app has it', lambda: len(x.in_app()) == n + 1, 30)
                assert [t for _, t in x.in_app()].count('Answer to Theirs') == 1, x.in_app()
                x.settled(head + 'Mine [fixture:reply=Answer to Mine]', 'Answer to Mine')


def begin_a_step(x, author, objective):
    """A turn of this one's message, which a step of a goal goes on from."""
    x.app('Start [fixture:slow=2500,finish_after=1,reply=Begun]', author=author)
    wait('it works', lambda: any(o['receipts'].get('incorporation') for o in x.humans()))
    x.say('/goal', control={'command': '/goal', 'args': f'Draft it {objective}'})


def steps(texts):
    return [t for t in texts if t.startswith('Continuing goal')]


def a_step_of_a_goal():
    # A harness that takes nothing into a turn that runs.
    alone = {'program': str(j_files.pathlib.Path(j_files.ADAPTER).resolve()), 'profile': 'stop-hook-declines', 'args': []}
    for author, copied in (('200', False), (MAIL, True)):
        with Rig(who=with_mail, adapter=alone) as x:
            begin_a_step(x, author, '[fixture:slow=2500]')
            wait('the step', lambda: running(x, step=True), 40)
            # The other writes meanwhile.
            other = '200' if copied else MAIL
            x.app(f'Meanwhile [fixture:reply=To {"another" if copied else "the person"}]', author=other, chosen=False)
            app = lambda: [t for _, t in x.in_app()]
            wait('its answer in the app', lambda: steps(app()), 40)
            wait('all is answered', lambda: all(o['outcome'] == 'settled' for o in x.humans()), 40)
            time.sleep(1.5)
            got = x.chat()
            assert len(steps(got)) == int(copied), (author, got)
            assert 'To another' not in got and ('Begun' in got) == copied, (author, got)


def no_sign_lost():
    line = 'answer = (2)**(3)**(4) # '
    short, long = 'ñ' * 1700, 'x' * 2450
    for first, second in ((short, long), (long, short)):
        body = f'```python\n{line}{first}\n{line}{second}\n```\n**end**'
        for app in (False, True):
            with Rig() as x:
                (x.app if app else x.say)(f'Show [fixture:reply={body}]')
                # In the app the person's own message has the same words.
                wait('both parts', lambda: x.chat() and x.chat()[-1].endswith('\nend'), 30)
                mine = lambda: x.bot.sent[-2:]
                for m in mine():
                    assert m['x_html'].startswith('<pre><code class="language-python">'), m['x_html'][:90]
                    assert '<b>' not in m['x_html'].split('</pre>')[0], m['x_html'][:90]
                read = ''.join(m['text'] for m in mine())
                assert read == f'{line}{first}\n{line}{second}\nend', (read[:60], read[-60:])
    # A cut through a line: it is as it was written, and the rest is formatted.
    words = '**palabra** ' * 500
    with Rig() as x:
        x.say(f'Show [fixture:reply=**So**\n{words}\n**end**]')
        wait('all of it', lambda: any(m.get('text', '').endswith('\nend') for m in list(x.bot.sent)), 30)
        shown = ''.join(m['text'] for m in x.bot.sent)
        assert shown == f'So\n{words}\nend', (shown[:40], shown[-40:])


def running(x, step=False):
    return [t for t in x.observe()['turns'] if t['state'] == 'running' and bool(t.get('continuation')) == step]


def takes_in(x, text, author, step=False):
    """Written from the same window while the turn runs: its harness has it."""
    wait('the turn', lambda: running(x, step), 40)
    x.app(text, author=author)
    wait('it is sent into it', lambda: [o for o in x.humans() if o['text'] == text and o['attempts']], 10)
    [o] = [o for o in x.humans() if o['text'] == text]
    assert [a['via'] for a in o['attempts']] == ['steer'], o


HEAD = 'Person · DaimonApp (teléfono)\n'


def shows(x, case, answer, file, times):
    """How often the topic has an answer that begins so, and its file; and what
    the core wrote of whom each delivery of that turn speaks to."""
    time.sleep(1.5)
    kept(x)
    got = x.chat()
    assert (len([t for t in got if t.startswith(answer)]), got.count(file)) == (times, times), (case, got)
    assert any(t.startswith(answer) for _, t in x.in_app()) and file in [t for _, t in x.in_app()], (case, x.in_app())
    said = [d for d in x.observe()['deliveries'] if d['kind'] in ('answer', 'file')]
    turns = {d['turn'] for d in said if d['text'].startswith(answer)}
    return {d['speaks_to'] for d in said if d['turn'] in turns}


def settled(x, text):
    wait(f'{text} is settled', lambda: [o for o in x.humans() if o['text'].startswith(text) and o['outcome'] == 'settled'], 40)


def a_step_that_took_one_more():
    for first, second in ((MAIL, MAIL), (MAIL, '200'), ('200', MAIL)):
        for late in (True, False):
            with Rig(who=with_mail) as x:
                case = (first, second, late)
                begin_a_step(x, first, f'[fixture:slow=3000,{"steer_ack_late=2000," if late else ""}file=step.txt]')
                takes_in(x, 'One more', second, step=True)
                x.app('Meanwhile [fixture:reply=Next]', author=MAIL, chosen=False)
                wait('it is there while the step runs', lambda: len(x.humans()) == 3, 5)
                assert running(x, step=True), case
                settled(x, 'One more')
                wait('what comes next', lambda: 'Next' in x.chat(), 40)
                whom = shows(x, case, 'Continuing goal', 'step.txt', int(second == MAIL and not late))
                assert (whom == {'unknown'}) == late, (case, whom)
                assert (HEAD + 'One more' in x.chat()) == (second == MAIL), (case, x.chat())
                assert x.chat().count('Next') == 1, (case, x.chat())


def one_more(x, first, second, how):
    """A turn of one takes in a message of the other, and has answered."""
    x.app(f'First [fixture:slow=1750,{how}reply=Joint,file=joint.txt]', author=first)
    takes_in(x, 'One more', second)
    wait('the app has it', lambda: 'joint.txt' in [t for _, t in x.in_app()], 20)


def next_one(x):
    """What the person writes next is there at once, and its answer."""
    x.app('Meanwhile [fixture:reply=Next]', author=MAIL)
    wait('it is there', lambda: HEAD + 'Meanwhile [fixture:reply=Next]' in x.chat(), 3)
    wait('its answer', lambda: 'Next' in x.chat(), 40)


def a_turn_that_took_one_more():
    for first, second in (('100', MAIL), (MAIL, '100')):
        for how in ('steer_silent,', ''):
            with Rig(who=with_mail) as x:
                one_more(x, first, second, how)
                next_one(x)
                settled(x, 'One more')
                whom = shows(x, (first, how), 'Joint', 'joint.txt', int(not how))
                assert whom == {'unknown' if how else 'paired'}, (first, how, whom)
                mine = [t for t in x.chat() if t.startswith((HEAD + 'First', HEAD + 'One more'))]
                assert len(mine) == 1 and mine[0].startswith(HEAD + ('First' if first == MAIL else 'One more')), (first, mine)


def nobody_can_say():
    for first, second in (('100', MAIL), (MAIL, '100')):
        with Rig(who=with_mail) as x:
            one_more(x, first, second, 'steer_drop,')
            next_one(x)
            assert any(o['attempts'][-1]['state'] == 'unknown' for o in x.humans()), x.humans()
            assert shows(x, first, 'Joint', 'joint.txt', 0) == {'unknown'}, first


def killed_before_it_is_said():
    for first, second in (('100', MAIL), (MAIL, '100')):
        with Rig(who=with_mail) as x:
            one_more(x, first, second, 'steer_silent,')
            [o] = [o for o in x.humans() if o['text'] == 'One more']
            assert o['attempts'][0]['state'] == 'exposed_unconfirmed', o
            x.restart()
            settled(x, 'One more')
            next_one(x)
            assert shows(x, first, 'Joint', 'joint.txt', 0) == {'unknown'}, first


if __name__ == '__main__':
    run([('E1 what is written in the app and its answer are once in the topic, with who and from where', shown_once),
         ('E2 its files too, both ways', files),
         ('E3 an answer that nobody asked for in the app is in the topic as well', opened_by_others),
         ('E4 nothing private, of another person or unfinished is copied, nor what the topic has', kept_apart),
         ('E5 a message is there before its answer, also after a rate limit', before_its_answer),
         ('E6 a copy that may be there is never sent again, and holds nothing', never_twice),
         ('E7 no history is copied, nor what another release left behind', from_here_on),
         ('E8 what the core says of a copied message is there, and no answer to a command', notices),
         ('E9 a copy is answered in Telegram as any other message', answered_in_telegram),
         ('E10 a text that comes after its turn is there once, after its answer', after_its_turn),
         ('E11 an answer refused for now is there once, over a Stop', refused_for_now_over_a_stop),
         ('E12 a copy that cannot be marked holds nothing', unmarkable),
         ('E13 what the person wrote is there with every mark', with_every_mark),
         ('E14 a line of theirs like the entry\'s own is there', a_line_like_ours),
         ('E15 a long message is whole and once after a kill and another name', whole_with_another_name),
         ('E16 whose a message is goes by the identifier of each client', by_the_identifier_of_each_client),
         ('E17 a step of a goal speaks to whom it began for', a_step_of_a_goal),
         ('E18 a long answer cut between messages loses no sign', no_sign_lost),
         ('E19 a step that took one more message is copied only if that was said in time', a_step_that_took_one_more),
         ('E20 so is the turn of a message, whoever began it', a_turn_that_took_one_more),
         ('E21 what nobody ever says holds nothing', nobody_can_say),
         ('E22 nor does a restart before it is said copy it', killed_before_it_is_said),
         ('E23 a text that comes after a turn speaks to whom that turn did', whose_turn_it_was),
         ('E24 what goes by the outbox is there neither twice nor lost', neither_twice_nor_lost),
         ('E24a a text that began before a Stop is finished', begun_before_a_stop),
         ('E24b nor with another release in between', another_release_in_between)])
