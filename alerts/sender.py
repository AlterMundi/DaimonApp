"""The telling of a notice to the person, by the entry of their conversation.

Who decides what concerns the person is the receiver, and the one that talks to them is
the core (#1787): the notice is given to the entry with `daimon-engine-flag notice`, which
says it in the conversation as any notice of its own. How it went is read at each look.

**A notice never changes its way.** It goes by the core, or it waits for it. What it waits
for may be that the entry is down, and then the entry cannot say so: when a notice has
waited more than `WAIT` seconds, one thing is told by the bot, that the alerts are not
arriving, how many wait and where they are seen. It is a message of its own (`Outage`), and
is said again only if since then the core told one, or a day passed. None of those that wait is taken
back for it, nor sent by the bot.

**What is said is so as it is said.** The store is asked first where the notice is. Only
where it is not there is it offered, and then its incident is read and its words are made:
that nothing was lost is said only where it is known. The words are not kept to be offered
again. If its incident ended with nothing lost before anybody took it, it is taken back and
withheld. If work may be lost and it says that it is not, it is taken back and given again
with other words, under another name. What the entry took already stays as it was said: only
a later notice of that incident says more.

**Each one goes where it was first given**: the store, by the identity that it has of its
own, and the conversation. Both are kept with it before it is offered, and the store looks at
its identity in the same step in which it does what it is asked. With any other it is
held: nothing is done with it until they come back, and after a day it ends as what is
known of it.

What fails of one is of that one: it holds neither the others nor the rest of a look.
"""
import json
from pathlib import Path
import re
import subprocess
import time
import urllib.parse

from scripts.topic import bot_message
from .being import ProviderUnavailable
from .client import AlertsUnavailable, private_token
from .notice import load as load_notices

# After how many seconds one that the person was not told is said to wait: the one place that says it.
WAIT = 120
# For how many seconds one is given and asked about. After that nothing more is done for it, and what is not known stays so.
ASKED = 24 * 3600
FLAG = Path(__file__).resolve().parents[1] / 'bin/daimon-engine-flag'

# How many times more it is asked of a bot that nobody answers for, each after twice the time of the one before.
REACH = 3
# `store`: which one, empty until it was offered to one. `waits`: since when it waits to be told.
# `outage`: when it was last said that they do not arrive. `tried`: how many times that may have reached Telegram; `said`: what came of it.
TABLES = '''CREATE TABLE IF NOT EXISTS given(delivery_id TEXT PRIMARY KEY, dedup TEXT NOT NULL, about TEXT NOT NULL, card TEXT,
    sure INTEGER NOT NULL DEFAULT 0, producer_id TEXT NOT NULL, incident_id TEXT NOT NULL, store TEXT NOT NULL DEFAULT '',
    conversation TEXT NOT NULL, at INTEGER NOT NULL, way TEXT NOT NULL DEFAULT 'core', waits REAL NOT NULL, looked REAL NOT NULL DEFAULT 0);
    CREATE TABLE IF NOT EXISTS outage(at REAL NOT NULL, tried INTEGER NOT NULL DEFAULT 0, unreached INTEGER NOT NULL DEFAULT 0,
    again REAL NOT NULL DEFAULT 0, said TEXT);'''
WITHHELD = {'outcome': 'withheld', 'withheld_reason': 'already_resolved'}


class Held(AlertsUnavailable):
    """It was given by another way than the one that there is: nothing is done with it."""


class Over(Exception):
    """Its day ended: nothing more is done with it."""


def asked(store, *args):
    """What this flag store answers. It cannot be asked now: nothing is known, and nothing is done."""
    try:
        done = subprocess.run([str(FLAG), store, *map(str, args)], capture_output=True, text=True, timeout=10)
        said = json.loads(done.stdout) if done.returncode == 0 else Held
    except (OSError, ValueError, subprocess.SubprocessError):
        said = Held
    if said is Held:
        raise AlertsUnavailable('core_unavailable')
    if said == {'state': 'another_store'}:
        raise Held('delivery_route_changed')
    return said


def general_of(provider):
    """The general conversation of this being, as its Gateway's settings name it. What microphones hear may go to another one."""
    named = getattr(provider, 'receiver', {}).get('interaction')
    chat, topic = (named.get('chat_id'), named.get('topic_id')) if isinstance(named, dict) else (None, None)
    if type(chat) is not int or type(topic) is not int or chat != provider.human or topic < 0:
        raise ValueError('The general conversation of the person is not named')
    return f'{chat}:{topic}'


def notices_for(config, provider):
    """The human's language: explicit alerts.language, then the receiver's human request language."""
    receiver = getattr(provider, 'receiver', None)
    telegram = receiver.get('telegram') if isinstance(receiver, dict) else None
    fallback = telegram.get('human_request_language') if isinstance(telegram, dict) else None
    settings = config.get('alerts', {})
    channel = settings.get('daimon_channel', [])
    if not isinstance(channel, list) or len(channel) > 16 or not all(isinstance(p, str) and 0 < len(p) <= 256 for p in channel):
        raise ValueError('Invalid daimon channel patterns')
    return load_notices(settings.get('language') or fallback, channel)


def bot_of(provider):
    """The credential of the bot that the journal of deliveries is of, as it was bound. Empty: of none here."""
    telegram = getattr(provider, 'receiver', {}).get('telegram')
    if getattr(provider, 'telegram_split', None) is not None or not isinstance(telegram, dict) or 'bot_token_file' not in telegram:
        return ''
    return private_token(telegram['bot_token_file'])


class Sender:
    def __init__(self, config, provider, database, notices):
        self.provider, self.database, self.notices = provider, database, notices
        core = config['alerts']['core']
        if (not isinstance(core, dict) or not {'flag_store'} <= set(core) <= {'flag_store', 'last_resort'}
                or not Path(core['flag_store']).is_absolute()):
            raise ValueError('Invalid Alerts core settings')
        self.at, self.key = core['flag_store'], general_of(provider)
        self.outage = Outage(self, config.get('bot_id'), core['last_resort']) if 'last_resort' in core else None
        self.token = bot_of(provider)
        self.held = set()  # Those with which nothing could be done, as they were looked at.
        with database() as db:
            db.executescript(TABLES)

    def assert_binding(self):
        self.provider.assert_binding()
        if bot_of(self.provider) != self.token:
            raise AlertsUnavailable('bot_binding_changed')

    def send(self, name, request, projection, latest, card=None):
        """How it ended, or None while that is not known: `settled` says it at a later look. `projection`: what it is of.
        Who writes it is who offers it, and nobody else does: in one step, and only while its attempt is
        this one and nobody ended it or decided how it ends."""
        now = time.time()
        with self.database() as db:
            fresh = db.execute("""INSERT OR IGNORE INTO given(delivery_id,dedup,about,card,producer_id,incident_id,conversation,at,waits)
                          SELECT ?,?,?,?,?,?,?,?,? FROM attempts WHERE delivery_id=? AND request_id=? AND state='claiming' AND receipt IS NULL
                          AND delivery_id NOT IN (SELECT delivery_id FROM decided)""",
                       (name, name, json.dumps(projection), card, projection['producer_id'], projection['incident_id'],
                        self.key, int(now), now, name, request)).rowcount == 1
        return self.looked(name, latest) if fresh else None

    def settled(self, latest, goes_on):
        """Each (name, how it ended) of those given before that ended now, as it is known, the longest not looked at
        first. It stops where `goes_on()` says so, and the next time it goes on from there.
        `latest(producer, incident)`: the incident as it is now, or None where that is not known."""
        with self.database() as db:
            names = [row['delivery_id'] for row in db.execute('SELECT delivery_id FROM given ORDER BY looked, at, delivery_id')]
        for name in names:
            if not goes_on():
                return
            ended = self.looked(name, latest)
            if ended is not None:
                yield name, ended

    def looked(self, name, latest):
        """`look`, where what fails of this one holds this one alone."""
        self.keep(name, looked=time.time())
        self.held.discard(name)
        try:
            return self.look(name, latest)
        except (AlertsUnavailable, ProviderUnavailable, OSError, ValueError):
            self.held.add(name)
            return None

    def forget(self, db, name):
        """In the same step in which its receipt is kept."""
        db.execute('DELETE FROM given WHERE delivery_id=?', (name,))

    def row(self, name):
        with self.database() as db:
            return db.execute('SELECT * FROM given WHERE delivery_id=?', (name,)).fetchone()

    def keep(self, name, **values):
        with self.database() as db:
            db.execute(f"UPDATE given SET {','.join(f'{key}=?' for key in values)} WHERE delivery_id=?", (*values.values(), name))

    def words(self, row, now):
        """(what is said of it, whether that says that nothing was lost), of the incident as it is now. That it ended is not
        said: it is told only if work may be lost. In the human's language; producer text, IDs and codes stay diagnostic."""
        sure = now is not None and now['work_preserved']
        about = {**json.loads(row['about']), **(now or {}), 'processing_state': 'open'}
        text, doubt = (self.notices.render({**about, 'work_preserved': of}, card=row['card']) for of in (sure, False))
        return text, text != doubt

    def of(self, row, command, *args):
        """What the store that it was given to answers. `notice-state` only reads, and nobody is told that it was asked."""
        return asked(self.at, 'of', row['store'], command, self.key, row['dedup'], *args)['state']

    def look(self, name, latest):
        row = self.row(name)
        if row['conversation'] != self.key:
            raise Held('delivery_route_changed')
        if not row['store']:
            # It was offered to none yet: to the one that is there, and from now on to no other.
            if time.time() - row['at'] > ASKED:
                return {'outcome': 'failed'}
            store = asked(self.at, 'identity')
            if not isinstance(store, str) or not store:
                raise AlertsUnavailable('core_unavailable')
            self.keep(name, store=store)
            row = self.row(name)
        try:
            return self.goes_on(row, latest)
        except Over:
            return self.expired(row)

    def does(self, row, command, *args):
        """Each thing that changes something: not after its day."""
        if time.time() - row['at'] > ASKED:
            raise Over
        return self.of(row, command, *args)

    def goes_on(self, row, latest):
        name, way = row['delivery_id'], row['way']
        if time.time() - row['at'] > ASKED:
            raise Over
        state = self.of(row, 'notice-state')
        if way == 'core' and state in ('none', 'written'):
            now = latest(row['producer_id'], row['incident_id'])
            over = now is not None and now['processing_state'] == 'resolved' and now['work_preserved']
            if state == 'none':
                if over:
                    return dict(WITHHELD)
                text, sure = self.words(row, now)
                self.keep(name, sure=sure)  # What it says, if it gets there: a cut after it is given does not lose that.
                state = self.does(row, 'notice', text)
                self.keep(name, waits=time.time())
            # Kept first: a cut after it is taken back does not lose why.
            elif over:
                way = self.goes(name, 'over')
            elif now is not None and not now['work_preserved'] and row['sure']:
                way = self.goes(name, 'loss')
        if way in ('over', 'loss'):
            state = self.does(row, 'notice-withdraw')  # It says where it stands, whoever came first.
            if state in ('withdrawn', 'none'):
                if way == 'over':
                    return dict(WITHHELD)
                self.keep(name, way='core', sure=0, dedup=row['dedup'] + '-loss')
                return self.look(name, latest)
        if way != 'taken' and state not in ('written', 'none'):
            self.goes(name, 'taken')
        return self.went(row, state)

    def went(self, row, state):
        """How it ended, as the entry says it. One that was taken back by nobody here is told by nobody."""
        if state == 'delivered':
            return {'outcome': 'delivered', 'message_ref': f"core-{row['delivery_id']}"[:128],
                    'destination_ref': 'conversation-' + row['conversation'].replace(':', '-')}
        return {'in_doubt': {'outcome': 'uncertain'}, 'dropped': {'outcome': 'uncertain'}, 'withdrawn': {'outcome': 'failed'}}.get(state)

    def expired(self, row):
        """Nothing more is given or taken back: only what is known of it is said."""
        try:
            state = self.of(row, 'notice-state')
        except AlertsUnavailable:
            return {'outcome': 'uncertain'}
        if state == 'withdrawn' or (state == 'none' and row['way'] != 'taken'):  # Nobody has it, nor had.
            return dict(WITHHELD) if row['way'] == 'over' else {'outcome': 'failed'}
        return self.went(row, state) or {'outcome': 'uncertain'}

    def goes(self, name, way):
        self.keep(name, way=way)
        return way

    def waiting(self):
        """How many of those that the person is to be told wait for more than `WAIT`, as they were looked at."""
        with self.database() as db:
            return db.execute("SELECT count(*) FROM given WHERE way!='over' AND looked-waits>=?", (WAIT,)).fetchone()[0]


class Outage:
    """That the alerts do not arrive: the one thing that is told by the bot, which needs no entry. It is said
    when one waited too long, and again only if since it was said the core told one or a day passed. It says nothing of
    what each of them is. Nothing else is done by the bot, and nothing of a notice depends on it."""
    def __init__(self, sender, bot_id, settings):
        if not isinstance(settings, dict) or not {'token_file', 'api_base'} <= set(settings) <= {'token_file', 'api_base', 'bot'} or bot_id is None:
            raise ValueError('Invalid Alerts last resort')
        self.sender, self.bot_id, self.database = sender, str(bot_id), sender.database
        self.file, self.api, self.bot = settings['token_file'], settings['api_base'].rstrip('/'), settings.get('bot', 'telegram')
        parts = urllib.parse.urlsplit(self.api)
        if (parts.scheme not in ('http', 'https') or not parts.hostname or parts.username or parts.password or parts.query
                or parts.fragment or (parts.scheme == 'http' and parts.hostname not in ('127.0.0.1', '::1'))):
            raise AlertsUnavailable('unsafe_telegram_endpoint')

    def credential(self):
        """Read as it is used. Only of the bot of this being."""
        token = private_token(self.file)
        if token.split(':')[0] != self.bot_id:
            raise AlertsUnavailable('another_bot')
        return token

    def last(self):
        """The last time that it was said, or is being said. None: never."""
        with self.database() as db:
            return db.execute('SELECT rowid, * FROM outage').fetchone()

    def came(self, row):
        """`told`, `not_told`, `not_known`, or `not_yet`: it is asked for later."""
        return row['said'] or ('not_known' if row['tried'] and not row['again'] else 'not_yet')

    def state(self):
        """For who repairs: when it was last said, and what came of it. `ready`: whether its bot may be asked at all."""
        try:
            ready = bool(self.credential())
        except (AlertsUnavailable, OSError, ValueError):
            ready = False
        row = self.last()
        return {'ready': ready, 'at': row and row['at'], 'told': row and self.came(row)}

    def look(self):
        """Says it, where it has to be said. What fails here is tried at the next look."""
        waiting, row = self.sender.waiting(), self.last()
        if not waiting:
            return
        if row is None or (self.came(row) != 'not_yet' and self.again(row)):
            with self.database() as db:
                db.execute('DELETE FROM outage')
                db.execute('INSERT INTO outage(at) VALUES(?)', (time.time(),))
            row = self.last()
        if self.came(row) != 'not_yet' or row['again'] > time.time():
            return
        try:
            self.tell(row, self.credential(), waiting)
        except (AlertsUnavailable, OSError, ValueError):
            pass  # `state` says that its bot cannot be asked.

    def again(self, row):
        """Whether, since it was said, the core told one or a day passed."""
        if time.time() - row['at'] > ASKED:
            return True
        with self.database() as db:
            return db.execute("""SELECT 1 FROM attempts WHERE updated>? AND json_extract(receipt,'$.outcome')='delivered'
                                 AND json_extract(receipt,'$.message_ref') LIKE 'core-%'""", (row['at'],)).fetchone() is not None

    def tell(self, row, token, waiting):
        def counts(command, *args):
            try:
                return asked(self.sender.at, 'of', asked(self.sender.at, 'identity'), command, *args)
            except AlertsUnavailable:
                return None  # The store may be what fails: its count of the bot holds no word of that.

        came, seconds, body = bot_message.attempt(self.api, token, self.sender.key, self.sender.notices.outage(waiting), counts, self.bot,
                                                  lambda: self.keep(row, at=time.time(), tried=row['tried'] + 1, again=0))
        if came == 'sent':
            # What does not say which message it is of this conversation does not say that it arrived.
            there = bot_message.message_of(body, *map(int, self.sender.key.split(':')))
            return self.keep(row, said='told' if there else 'not_known')
        if came == 'unknown':
            return self.keep(row, said='not_known')
        if came == 'unreached':  # Nobody took it: nothing was asked of Telegram.
            more = {'tried': row['tried'], 'unreached': row['unreached'] + 1}
            seconds, lasts = seconds * 2 ** row['unreached'], row['unreached'] < REACH
        else:
            more, lasts = {}, came == 'held' or (came == 'limited' and not row['tried'])
        self.keep(row, **more, **({'again': time.time() + seconds + 1} if lasts else {'again': 0, 'said': 'not_told'}))

    def keep(self, row, **values):
        with self.database() as db:
            db.execute(f"UPDATE outage SET {','.join(f'{key}=?' for key in values)} WHERE rowid=?", (*values.values(), row['rowid']))
