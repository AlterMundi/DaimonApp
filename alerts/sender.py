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

**What changed is not told as it was.** Before one that nobody took is given again, and
before each one that surely was not sent is asked of the bot, its incident is read. If it
ended with nothing lost, it is taken back and withheld. If work may be lost, it is taken
back and given again with the words for that, under another name.

**Each one goes where it was first given.** The store, the conversation, the bot and its
credential are kept with it. With others in the settings it is held, and told nowhere
else: it goes on if they come back, and after a day it ends as what is known of it.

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
TABLE = '''CREATE TABLE IF NOT EXISTS given(delivery_id TEXT PRIMARY KEY, dedup TEXT NOT NULL, text TEXT NOT NULL, loss TEXT NOT NULL,
    producer_id TEXT NOT NULL, incident_id TEXT NOT NULL, core TEXT NOT NULL, resort TEXT NOT NULL, at INTEGER NOT NULL, way TEXT NOT NULL,
    again REAL NOT NULL DEFAULT 0, tried INTEGER NOT NULL DEFAULT 0, unreached INTEGER NOT NULL DEFAULT 0, looked REAL NOT NULL DEFAULT 0)'''


class Held(AlertsUnavailable):
    """It was given by another way than the one in the settings: nothing is done with it."""


def mark(*parts):
    """What settings are, with no secret in it."""
    return hashlib.sha256(json.dumps(parts).encode()).hexdigest()[:32]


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
        if (not isinstance(core, dict) or not {'flag_store', 'conversation'} <= set(core) <= {'flag_store', 'conversation', 'last_resort'}
                or not Path(core['flag_store']).is_absolute() or not re.fullmatch(r'-?[0-9]+:[0-9]+', core['conversation'])):
            raise ValueError('Invalid Alerts core settings')
        self.flag, self.store, self.key = FLAG, core['flag_store'], core['conversation']
        self.chat, self.thread = map(int, self.key.split(':'))
        if self.chat != provider.human:
            raise ValueError('Alerts are told in a conversation of their person alone')
        self.core, self.resort = mark(os.path.realpath(self.store), self.key), ''
        self.bot = core.get('last_resort')
        if self.bot is not None:
            if not isinstance(self.bot, dict) or not {'token_file', 'api_base'} <= set(self.bot) <= {'token_file', 'api_base', 'bot'}:
                raise ValueError('Invalid Alerts last resort')
            self.bot = {'bot': 'telegram', **self.bot, 'api_base': self.bot['api_base'].rstrip('/')}
            parts = urllib.parse.urlsplit(self.bot['api_base'])
            if (parts.scheme not in ('http', 'https') or not parts.hostname or parts.username or parts.password or parts.query
                    or parts.fragment or (parts.scheme == 'http' and parts.hostname not in ('127.0.0.1', '::1'))):
                raise AlertsUnavailable('unsafe_telegram_endpoint')
            token = private_token(self.bot['token_file'])
            if config.get('bot_id') is not None and token.split(':')[0] != str(config['bot_id']):
                raise ValueError('The last resort is another bot')
            self.resort = self.of_the_bot(token)
        self.token = bot_of(provider)
        self.held = set()  # Those of another way, as they were looked at.
        with database() as db:
            db.execute(TABLE)

    def of_the_bot(self, token):
        return mark(self.bot['api_base'], self.bot['bot'], hashlib.sha256(token.encode()).hexdigest())

    def assert_binding(self):
        self.provider.assert_binding()
        if bot_of(self.provider) != self.token:
            raise AlertsUnavailable('bot_binding_changed')

    def ready(self):
        """Before one is claimed: the store answers, and where it names the conversation of the being it is this one."""
        named = self.flagged('receives')
        if named is not None and named.get('conversation') != self.key:
            raise AlertsUnavailable('not_the_conversation_of_the_being')

    def flagged(self, *args):
        """What the flag store answers. It cannot be asked now: nothing is known, and nothing is done."""
        try:
            done = subprocess.run([str(self.flag), self.store, *map(str, args)], capture_output=True, text=True, timeout=10)
            if done.returncode == 0:
                return json.loads(done.stdout)
        except (OSError, ValueError, subprocess.SubprocessError):
            pass
        raise AlertsUnavailable('core_unavailable')

    def counted(self, *args):
        """As `flagged`, for the sending: that the limit of the bot was not written down does not say that what was refused arrived."""
        try:
            return self.flagged(*args)
        except AlertsUnavailable:
            if args[0] == 'bot-limited':
                return None
            raise

    def send(self, name, projection, card=None):
        """How it ended, or None while that is not known: `settled` says it at a later look."""
        # Plain notice in the human's language; producer text, IDs and codes stay diagnostic.
        text, loss = (self.notices.render({**projection, **more}, card=card) for more in ({}, {'work_preserved': False}))
        with self.database() as db:
            db.execute("""INSERT OR IGNORE INTO given(delivery_id,dedup,text,loss,producer_id,incident_id,core,resort,at,way)
                          VALUES(?,?,?,?,?,?,?,?,?,'core')""",
                       (name, name, text, loss, projection['producer_id'], projection['incident_id'], self.core, self.resort, int(time.time())))
        try:
            return self.look(name)
        except AlertsUnavailable:
            return None

    def settled(self, over, goes_on):
        """Each (name, how it ended) of those given before that ended now, as it is known, the longest not looked at
        first. It stops where `goes_on()` says so, and the next time it goes on from there. One that cannot be asked
        holds no other. `over(producer, incident)` says 'safe' of an incident that ended with nothing lost, 'loss'
        where work may be lost, and nothing otherwise, also when it is not known."""
        with self.database() as db:
            names = [row['delivery_id'] for row in db.execute('SELECT delivery_id FROM given ORDER BY looked, at, delivery_id')]
        for name in names:
            if not goes_on():
                return
            self.keep(name, looked=time.time())
            self.held.discard(name)
            try:
                ended = self.look(name, over)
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

    def look(self, name, over=lambda *_: None):
        row = self.row(name)
        way, old = row['way'], time.time() - row['at'] > ASKED
        if way == 'last_resort':
            return self.by_the_bot(row, old, over)
        if row['core'] != self.core:
            if old:
                return {'outcome': 'uncertain'}
            raise Held('delivery_route_changed')
        if old:
            return self.expired(row)
        if way == 'core':
            stands = over(row['producer_id'], row['incident_id'])
            # Kept first: a cut after it is taken back does not tell it.
            way = self.goes(name, 'over') if stands == 'safe' else self.goes(name, 'loss') if stands == 'loss' and row['loss'] != row['text'] else way
        # The same one given again is nothing, and says where it stands. One that is taken back says it too, whoever came first.
        state = (self.flagged('notice', self.key, row['dedup'], row['text']) if way == 'core' else
                 self.flagged('notice-state' if way == 'taken' else 'notice-withdraw', self.key, row['dedup']))['state']
        if way == 'core' and state == 'written' and self.bot is not None and row['resort'] == self.resort and time.time() - row['at'] >= WAIT:
            state = self.flagged('notice-withdraw', self.key, row['dedup'])['state']
        # Nobody has it: it was taken back, or it never was written.
        nobody = state == 'withdrawn' or (state == 'none' and way in ('over', 'loss'))
        if nobody and way == 'over':
            return {'outcome': 'withheld', 'withheld_reason': 'already_resolved'}
        if nobody and way == 'loss':
            self.keep(name, way='core', text=row['loss'], dedup=row['dedup'] + '-loss')
            return self.look(name)
        if nobody:
            if self.bot is None or row['resort'] != self.resort:
                raise Held('delivery_route_changed')
            self.goes(name, 'last_resort')
            return self.by_the_bot(self.row(name), old, over)
        if way != 'taken' and state not in ('written', 'none'):
            self.goes(name, 'taken')
        return self.went(name, state)

    def went(self, name, state):
        """How it ended, as the entry says it."""
        if state == 'delivered':
            return {'outcome': 'delivered', 'message_ref': f'core-{name}'[:128], 'destination_ref': 'conversation-' + self.key.replace(':', '-')}
        return {'outcome': 'uncertain'} if state in ('in_doubt', 'dropped') else None

    def expired(self, row):
        """Nothing more is given, taken back or sent: only what is known of it is said."""
        try:
            state = self.flagged('notice-state', self.key, row['dedup'])['state']
        except AlertsUnavailable:
            return {'outcome': 'uncertain'}
        if state == 'withdrawn' or (state == 'none' and row['way'] != 'taken'):  # Nobody has it, nor had.
            return {'outcome': 'withheld', 'withheld_reason': 'already_resolved'} if row['way'] == 'over' else {'outcome': 'failed'}
        return self.went(row['delivery_id'], state) or {'outcome': 'uncertain'}

    def goes(self, name, way):
        self.keep(name, way=way)
        return way

    def by_the_bot(self, row, old, over):
        """Once, and once more after the time that Telegram asks for. Where nobody answers for it nothing was asked of Telegram."""
        name, now = row['delivery_id'], time.time()
        if row['tried'] and not row['again']:
            return {'outcome': 'uncertain'}  # It was cut as it was sent: it may have arrived.
        if old:
            return {'outcome': 'failed'}
        if self.bot is None or row['resort'] != self.resort:
            raise Held('delivery_route_changed')
        if row['again'] > now:
            return None
        text, stands = row['text'], over(row['producer_id'], row['incident_id'])
        if stands == 'safe':
            self.goes(name, 'over')
            return {'outcome': 'withheld', 'withheld_reason': 'already_resolved'}
        if stands == 'loss' and text != row['loss']:
            text = row['loss']
            self.keep(name, text=text)
        if not self.provider.authorized(self.provider.human):
            raise AlertsUnavailable('receiving_grant_unavailable')
        token = private_token(self.bot['token_file'])
        if self.of_the_bot(token) != self.resort:
            raise Held('delivery_route_changed')
        came, seconds, body = bot_message.attempt(self.bot['api_base'], token, self.key, text + '\n' + self.notices.last_resort(), self.counted,
                                                  self.bot['bot'], lambda: self.keep(name, tried=row['tried'] + 1, again=0))
        if came == 'sent' and (number := bot_message.message_of(body, self.chat, self.thread)) is not None:
            return {'outcome': 'delivered', 'message_ref': f'telegram-{number}', 'destination_ref': 'telegram-' + self.key.replace(':', '-')}
        if came in ('sent', 'unknown'):
            return {'outcome': 'uncertain'}
        if came == 'unreached':
            more = {'tried': row['tried'], 'unreached': row['unreached'] + 1}
            seconds *= 2 ** row['unreached']
            lasts = row['unreached'] < REACH
        else:
            more, lasts = {}, came == 'held' or (came == 'limited' and not row['tried'])
        again = now + seconds + 1 if lasts else 0
        if not lasts or again - row['at'] > ASKED:
            return {'outcome': 'failed'}
        self.keep(name, again=again, **more)
        return None
