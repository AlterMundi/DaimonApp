"""The telling of a notice to the person, by the entry of their conversation.

Who decides what concerns the person is the receiver, and the one that talks to them is
the core (#1787): the notice is given to the entry with `daimon-engine-flag notice`, which
says it in the conversation as any notice of its own. How it went is read at each look.

**Each one is told in one way.** An alert may be that the entry is down, and then it
cannot be the one that tells it. So one that the entry did not take in `WAIT` seconds is
taken back, and only after that is it told by the bot, which says so in its text. Which of
the two it is, is one fact of the flag store, which this reads and never guesses: what the
entry took cannot be taken back, is not told here, and is not known until the entry says
how it went. What may have arrived is never sent again. A being with no bot has no last
resort: its notice stays written, and the entry tells it when it comes back.

**What is said is so as it is said.** The words are made in one place, as they are offered,
of the incident as it is then: that nothing was lost is said only where it is known. Before
one that nobody took is given again, and before the bot is asked, its incident is read. If
it ended with nothing lost, it is taken back and withheld. If work may be lost and it says
that it is not, it is taken back and given again with other words, under another name. What
the entry took already stays as it was said: only a later notice of that incident says more.

**Each one goes where it was first given**, and that is written with it: which store, and
which file it is, the conversation, the bot and its credential. It is read from there and
never again from the settings. With any other it is held, and told nowhere else: it goes on
if they come back, and after a day it ends as what is known of it.

**What is done with one is done by its `Way`**, and there is no other way to do it: right
before each thing it looks that it is still that one, and that its day is not over.

What was given is kept in the journal of deliveries, before it is given: a cut is no reason
to lose it nor to tell it twice.
"""
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import time
import urllib.parse

from scripts.topic import bot_message
from .client import AlertsUnavailable, private_token
from .notice import load as load_notices

# After how many seconds one that the entry did not take is told by the bot: the one place that says it.
WAIT = 120
# For how many seconds one is given, sent and asked about. After that nothing more is done for it, and what is not known stays so.
ASKED = 24 * 3600
FLAG = Path(__file__).resolve().parents[1] / 'bin/daimon-engine-flag'

# How many times more it is asked of a bot that nobody answers for, each after twice the time of the one before.
REACH = 3
TABLE = '''CREATE TABLE IF NOT EXISTS given(delivery_id TEXT PRIMARY KEY, dedup TEXT NOT NULL, about TEXT NOT NULL, card TEXT,
    text TEXT NOT NULL DEFAULT '', sure INTEGER NOT NULL DEFAULT 0, producer_id TEXT NOT NULL, incident_id TEXT NOT NULL,
    store TEXT NOT NULL, file INTEGER NOT NULL, conversation TEXT NOT NULL, bot TEXT NOT NULL, at INTEGER NOT NULL, way TEXT NOT NULL DEFAULT 'core',
    again REAL NOT NULL DEFAULT 0, tried INTEGER NOT NULL DEFAULT 0, unreached INTEGER NOT NULL DEFAULT 0, looked REAL NOT NULL DEFAULT 0)'''


class Held(AlertsUnavailable):
    """It was given by another way than the one that there is: nothing is done with it."""


class Over(Exception):
    """Its day ended: nothing more is done with it."""


def file_of(store):
    """Which file is there. None: none."""
    try:
        return os.stat(store).st_ino
    except OSError:
        return None


def asked(store, file, *args):
    """What this flag store, and no other in its place, answers. It cannot be asked now: nothing is known, and nothing is done."""
    def same():
        if os.path.realpath(store) != store or file_of(store) != file:
            raise Held('delivery_route_changed')
    same()
    try:
        done = subprocess.run([str(FLAG), store, *map(str, args)], capture_output=True, text=True, timeout=10)
        said = json.loads(done.stdout) if done.returncode == 0 else Held
    except (OSError, ValueError, subprocess.SubprocessError):
        said = Held
    same()
    if said is Held:
        raise AlertsUnavailable('core_unavailable')
    return said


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


def credential_of(path):
    """(the credential of a bot, its digest)."""
    token = private_token(path)
    return token, hashlib.sha256(token.encode()).hexdigest()


class Way:
    """How one notice is told: where it was first given. All that is done with it is done by this."""
    def __init__(self, row, settings):
        self.row, self.store, self.file, self.key = row, row['store'], row['file'], row['conversation']
        self.bot, self.settings = json.loads(row['bot'] or 'null'), settings

    def checked(self, bot=False):
        """Right before each thing. With `bot`, the credential to ask it with."""
        if time.time() - self.row['at'] > ASKED:
            raise Over
        now = self.settings()
        if (self.store, self.file, self.key) != now[:3] or file_of(self.store) != self.file:
            raise Held('delivery_route_changed')
        if bot:
            token, digest = credential_of(self.bot['token_file']) if self.bot and self.row['bot'] == now[3] else (None, None)
            if token is None or digest != self.bot['credential']:
                raise Held('delivery_route_changed')
            return token

    def asked(self, command, *args):
        return asked(self.store, self.file, command, *args)

    def give(self, dedup, text):
        self.checked()
        return self.asked('notice', self.key, dedup, text)['state']

    def take_back(self, dedup, for_bot=False):
        self.checked(bot=for_bot)
        return self.asked('notice-withdraw', self.key, dedup)['state']

    def stands(self, dedup):
        """It only reads: nobody is told that it was asked."""
        return self.asked('notice-state', self.key, dedup)['state']

    def told(self, body):
        """What is kept of one that Telegram says it put there. None: it does not say that."""
        number = bot_message.message_of(body, *map(int, self.key.split(':')))
        return number and {'outcome': 'delivered', 'message_ref': f'telegram-{number}', 'destination_ref': 'telegram-' + self.key.replace(':', '-')}

    def post(self, text, leaves):
        """(what came of it, for how many seconds it waits, the answer) of asking the bot once. `leaves`: right before it is sent."""
        def counts(command, *args):
            if command == 'bot-write':
                self.checked(bot=True)
            try:
                return self.asked(command, *args)
            except AlertsUnavailable:
                # That the limit was not written down does not say that what was refused arrived.
                if command != 'bot-limited':
                    raise

        def going():
            self.checked(bot=True)
            leaves()
        return bot_message.attempt(self.bot['api_base'], self.checked(bot=True), self.key, text, counts, self.bot['bot'], going)


class Sender:
    def __init__(self, config, provider, database, notices):
        self.provider, self.database, self.notices = provider, database, notices
        core = config['alerts']['core']
        if (not isinstance(core, dict) or not {'flag_store', 'conversation'} <= set(core) <= {'flag_store', 'conversation', 'last_resort'}
                or not Path(core['flag_store']).is_absolute() or not re.fullmatch(r'-?[0-9]+:[0-9]+', core['conversation'])):
            raise ValueError('Invalid Alerts core settings')
        self.named, self.key = core['flag_store'], core['conversation']
        if int(self.key.split(':')[0]) != provider.human:
            raise ValueError('Alerts are told in a conversation of their person alone')
        # Once: with another one in its place this ends and starts again (`moved`).
        self.store = os.path.realpath(self.named)
        self.file, self.bot = file_of(self.store), ''
        bot = core.get('last_resort')
        if bot is not None:
            if not isinstance(bot, dict) or not {'token_file', 'api_base'} <= set(bot) <= {'token_file', 'api_base', 'bot'}:
                raise ValueError('Invalid Alerts last resort')
            bot = {'bot': 'telegram', **bot, 'api_base': bot['api_base'].rstrip('/')}
            parts = urllib.parse.urlsplit(bot['api_base'])
            if (parts.scheme not in ('http', 'https') or not parts.hostname or parts.username or parts.password or parts.query
                    or parts.fragment or (parts.scheme == 'http' and parts.hostname not in ('127.0.0.1', '::1'))):
                raise AlertsUnavailable('unsafe_telegram_endpoint')
            token, credential = credential_of(bot['token_file'])
            if config.get('bot_id') is None or token.split(':')[0] != str(config['bot_id']):
                raise ValueError('The last resort is another bot')
            self.bot = json.dumps({**bot, 'credential': credential}, sort_keys=True)
        self.token = bot_of(provider)
        self.held = set()  # Those of another way, as they were looked at.
        with database() as db:
            db.execute(TABLE)

    def settings(self):
        """What a way is compared with: what this started with, where that is still what the settings lead to."""
        return (self.store if os.path.realpath(self.named) == self.store else None), self.file, self.key, self.bot

    def moved(self):
        """Whether another store, or another credential, is where the one that this started with was. What is not there is no other one."""
        now = file_of(self.named)
        if now is not None and (now != self.file or os.path.realpath(self.named) != self.store):
            return True
        try:
            return bool(self.bot) and credential_of(json.loads(self.bot)['token_file'])[1] != json.loads(self.bot)['credential']
        except (AlertsUnavailable, OSError, ValueError):
            return False

    def assert_binding(self):
        self.provider.assert_binding()
        if bot_of(self.provider) != self.token:
            raise AlertsUnavailable('bot_binding_changed')

    def ready(self):
        """Before one is claimed: the store answers, and where it names the conversation of the being it is this one."""
        if self.file is None or self.settings()[0] is None:
            raise AlertsUnavailable('core_unavailable')
        named = asked(self.store, self.file, 'receives')
        if named is not None and named.get('conversation') != self.key:
            raise AlertsUnavailable('not_the_conversation_of_the_being')

    def send(self, name, projection, card=None):
        """How it ended, or None while that is not known: `settled` says it at a later look. `projection`: the incident as it is now."""
        with self.database() as db:
            db.execute("""INSERT OR IGNORE INTO given(delivery_id,dedup,about,card,producer_id,incident_id,store,file,conversation,bot,at)
                          VALUES(?,?,?,?,?,?,?,?,?,?,?)""",
                       (name, name, json.dumps(projection), card, projection['producer_id'], projection['incident_id'],
                        self.store, self.file, self.key, self.bot, int(time.time())))
        try:
            return self.look(name, lambda *_: projection)
        except AlertsUnavailable:
            return None

    def settled(self, latest, goes_on):
        """Each (name, how it ended) of those given before that ended now, as it is known, the longest not looked at
        first. It stops where `goes_on()` says so, and the next time it goes on from there. One that cannot be asked
        holds no other. `latest(producer, incident)`: the incident as it is now, or None where that is not known."""
        with self.database() as db:
            names = [row['delivery_id'] for row in db.execute('SELECT delivery_id FROM given ORDER BY looked, at, delivery_id')]
        for name in names:
            if not goes_on():
                return
            self.keep(name, looked=time.time())
            self.held.discard(name)
            try:
                ended = self.look(name, latest)
            except Held:
                self.held.add(name)
            except AlertsUnavailable:
                pass
            else:
                if ended is not None:
                    yield name, ended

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

    def look(self, name, latest):
        row = self.row(name)
        way = Way(row, self.settings)
        try:
            return self.goes_on(row, way, latest)
        except Over:
            return self.expired(row, way)

    def goes_on(self, row, way, latest):
        name, by, dedup = row['delivery_id'], row['way'], row['dedup']
        if by == 'last_resort':
            return self.by_the_bot(row, way, latest)
        way.checked()  # Before its incident is asked about: one that is held asks for nothing.
        text = row['text']
        if by == 'core':
            now = latest(row['producer_id'], row['incident_id'])
            # Kept first: a cut after it is taken back does not tell it.
            if now is not None and now['processing_state'] == 'resolved' and now['work_preserved']:
                by = self.goes(name, 'over')
            elif now is not None and not now['work_preserved'] and row['sure']:
                by = self.goes(name, 'loss')
            elif not text:
                text, sure = self.words(row, now)
                self.keep(name, text=text, sure=sure)
        # The same one given again is nothing, and says where it stands. One that is taken back says it too, whoever came first.
        state = way.give(dedup, text) if by == 'core' else way.stands(dedup) if by == 'taken' else way.take_back(dedup)
        if by == 'core' and state == 'written' and row['bot'] and row['bot'] == self.bot and time.time() - row['at'] >= WAIT:
            state = way.take_back(dedup, for_bot=True)
        # Nobody has it: it was taken back, or it never was written.
        nobody = state == 'withdrawn' or (state == 'none' and by in ('over', 'loss'))
        if nobody and by == 'over':
            return {'outcome': 'withheld', 'withheld_reason': 'already_resolved'}
        if nobody and by == 'loss':
            self.keep(name, way='core', text='', sure=0, dedup=dedup + '-loss')
            return self.look(name, latest)
        if nobody:
            way.checked(bot=True)
            self.goes(name, 'last_resort')
            return self.look(name, latest)
        if by != 'taken' and state not in ('written', 'none'):
            self.goes(name, 'taken')
        return self.went(row, state)

    def went(self, row, state):
        """How it ended, as the entry says it."""
        if state == 'delivered':
            return {'outcome': 'delivered', 'message_ref': f"core-{row['delivery_id']}"[:128],
                    'destination_ref': 'conversation-' + row['conversation'].replace(':', '-')}
        return {'outcome': 'uncertain'} if state in ('in_doubt', 'dropped') else None

    def expired(self, row, way):
        """Nothing more is given, taken back or sent: only what is known of it is said."""
        if row['way'] == 'last_resort':
            return {'outcome': 'failed'}
        try:
            state = way.stands(row['dedup'])
        except AlertsUnavailable:
            return {'outcome': 'uncertain'}
        if state == 'withdrawn' or (state == 'none' and row['way'] != 'taken'):  # Nobody has it, nor had.
            return {'outcome': 'withheld', 'withheld_reason': 'already_resolved'} if row['way'] == 'over' else {'outcome': 'failed'}
        return self.went(row, state) or {'outcome': 'uncertain'}

    def goes(self, name, way):
        self.keep(name, way=way)
        return way

    def by_the_bot(self, row, way, latest):
        """Once, and once more after the time that Telegram asks for. Where nobody answers for it nothing was asked of Telegram."""
        name = row['delivery_id']
        if row['tried'] and not row['again']:
            return {'outcome': 'uncertain'}  # It was cut as it was sent: it may have arrived.
        way.checked(bot=True)
        if row['again'] > time.time():
            return None
        now = latest(row['producer_id'], row['incident_id'])
        if now is not None and now['processing_state'] == 'resolved' and now['work_preserved']:
            self.goes(name, 'over')
            return {'outcome': 'withheld', 'withheld_reason': 'already_resolved'}
        if not self.provider.authorized(self.provider.human):
            raise AlertsUnavailable('receiving_grant_unavailable')
        came, seconds, body = way.post(self.words(row, now)[0] + '\n' + self.notices.last_resort(),
                                       lambda: self.keep(name, tried=row['tried'] + 1, again=0))
        if came in ('sent', 'unknown'):
            return (came == 'sent' and way.told(body)) or {'outcome': 'uncertain'}
        if came == 'unreached':
            more = {'tried': row['tried'], 'unreached': row['unreached'] + 1}
            seconds *= 2 ** row['unreached']
            lasts = row['unreached'] < REACH
        else:
            more, lasts = {}, came == 'held' or (came == 'limited' and not row['tried'])
        again = time.time() + seconds + 1 if lasts else 0  # From when it was answered.
        if not lasts or again - row['at'] > ASKED:
            return {'outcome': 'failed'}
        self.keep(name, again=again, **more)
        return None
