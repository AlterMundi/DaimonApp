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

**What ended is not told late.** While one still waits to be taken, and while Telegram asks
to wait, its incident may end: where nothing was lost it is taken back and withheld.

What was given is kept in the journal of deliveries, before it is given: a cut is no reason
to lose it nor to tell it twice.
"""
import json
from pathlib import Path
import subprocess
import time
import urllib.parse

from scripts.topic import bot_message
from .client import AlertsUnavailable, private_token
from .notice import load as load_notices

# After how many seconds one that the entry did not take is told by the bot: the one place that says it.
WAIT = 120
# For how many seconds it is asked how one went. After that it is not known, for good.
ASKED = 24 * 3600
FLAG = Path(__file__).resolve().parents[1] / 'bin/daimon-engine-flag'

TABLE = '''CREATE TABLE IF NOT EXISTS given(delivery_id TEXT PRIMARY KEY, text TEXT NOT NULL,
    producer_id TEXT NOT NULL, incident_id TEXT NOT NULL, at INTEGER NOT NULL, way TEXT NOT NULL, again INTEGER NOT NULL DEFAULT 0, tried INTEGER NOT NULL DEFAULT 0)'''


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
                or not Path(core['flag_store']).is_absolute()):
            raise ValueError('Invalid Alerts core settings')
        self.flag, self.store, self.key = FLAG, core['flag_store'], core['conversation']
        self.bot = core.get('last_resort')
        if self.bot is not None:
            if not isinstance(self.bot, dict) or not {'token_file', 'api_base'} <= set(self.bot) <= {'token_file', 'api_base', 'bot'}:
                raise ValueError('Invalid Alerts last resort')
            parts = urllib.parse.urlsplit(self.bot['api_base'])
            if (parts.scheme not in ('http', 'https') or not parts.hostname or parts.username or parts.password or parts.query
                    or parts.fragment or (parts.scheme == 'http' and parts.hostname not in ('127.0.0.1', '::1'))):
                raise AlertsUnavailable('unsafe_telegram_endpoint')
            private_token(self.bot['token_file'])
        self.token = bot_of(provider)
        with database() as db:
            db.execute(TABLE)

    def assert_binding(self):
        self.provider.assert_binding()
        if bot_of(self.provider) != self.token:
            raise AlertsUnavailable('bot_binding_changed')

    def flagged(self, *args):
        """What the flag store answers. It cannot be asked now: nothing is known, and nothing is done."""
        try:
            done = subprocess.run([str(self.flag), self.store, *map(str, args)], capture_output=True, text=True, timeout=30)
            if done.returncode == 0:
                return json.loads(done.stdout)
        except (OSError, ValueError, subprocess.SubprocessError):
            pass
        raise AlertsUnavailable('core_unavailable')

    def send(self, name, projection, card=None):
        """How it ended, or None while that is not known: `settled` says it at a later look."""
        # Plain notice in the human's language; producer text, IDs and codes stay diagnostic.
        text = self.notices.render(projection, card=card)
        with self.database() as db:
            db.execute("INSERT OR IGNORE INTO given(delivery_id,text,producer_id,incident_id,at,way) VALUES(?,?,?,?,?,'core')",
                       (name, text, projection['producer_id'], projection['incident_id'], int(time.time())))
        try:
            return self.look(name)
        except AlertsUnavailable:
            return None

    def settled(self, over):
        """[(name, how it ended)] of those given before that ended now. One that cannot be asked holds no other.
        `over(producer, incident)` says whether an incident ended with nothing lost; not known, it is not."""
        with self.database() as db:
            names = [row['delivery_id'] for row in db.execute('SELECT delivery_id FROM given ORDER BY at, delivery_id')]
        found = []
        for name in names:
            try:
                if (ended := self.look(name, over)) is not None:
                    found.append((name, ended))
            except AlertsUnavailable:
                continue
        return found

    def forget(self, db, name):
        """In the same step in which its receipt is kept."""
        db.execute('DELETE FROM given WHERE delivery_id=?', (name,))

    def look(self, name, over=lambda *_: False):
        with self.database() as db:
            row = db.execute('SELECT * FROM given WHERE delivery_id=?', (name,)).fetchone()
        now, way = time.time(), row['way']
        if way == 'last_resort':
            if not row['again'] or not over(row['producer_id'], row['incident_id']):
                return self.by_the_bot(row)
            way = self.goes(name, 'over')
        old = now - row['at'] > ASKED
        try:
            # The same one given again is nothing, and says where it stands.
            state = self.flagged('notice', self.key, name, row['text'])['state']
            if way == 'core' and state in ('written', 'withdrawn') and over(row['producer_id'], row['incident_id']):
                way = self.goes(name, 'over')  # Kept first: a cut after it is taken back does not tell it.
            if state == 'written' and (way == 'over' or (self.bot is not None and now - row['at'] >= WAIT)):
                state = self.flagged('notice-withdraw', self.key, name)['state']
        except AlertsUnavailable:
            if old:
                return {'outcome': 'uncertain'}
            raise
        if state == 'delivered':
            return {'outcome': 'delivered', 'message_ref': f'core-{name}'[:128], 'destination_ref': 'conversation-' + self.key.replace(':', '-')}
        if state in ('in_doubt', 'dropped'):
            return {'outcome': 'uncertain'}
        if state == 'withdrawn':
            # Only here: no entry tells it any more.
            if way == 'over':
                return {'outcome': 'withheld', 'withheld_reason': 'already_resolved'}
            self.goes(name, 'last_resort')
            return self.by_the_bot(row)
        return {'outcome': 'uncertain'} if old else None

    def goes(self, name, way):
        with self.database() as db:
            db.execute('UPDATE given SET way=? WHERE delivery_id=?', (way, name))
        return way

    def by_the_bot(self, row):
        """Once, and once more after the time that Telegram asks for."""
        name = row['delivery_id']
        with self.database() as db:
            row = db.execute('SELECT * FROM given WHERE delivery_id=?', (name,)).fetchone()
        if row['again'] > time.time():
            return None
        if row['tried'] and not row['again']:
            return {'outcome': 'uncertain'}  # It was cut as it was sent: it may have arrived.
        tries = row['tried']

        def leaves():
            with self.database() as db:
                db.execute('UPDATE given SET tried=tried+1,again=0 WHERE delivery_id=?', (name,))

        if not self.provider.authorized(self.provider.human):
            raise AlertsUnavailable('receiving_grant_unavailable')
        ended, seconds = bot_message.say(self.bot['api_base'].rstrip('/'), private_token(self.bot['token_file']), self.key,
                                         row['text'] + '\n' + self.notices.last_resort(), self.flagged, self.bot.get('bot', 'telegram'), leaves)
        if ended == 'said':
            return {'outcome': 'delivered', 'message_ref': f'last-resort-{name}'[:128], 'destination_ref': 'telegram-' + self.key.replace(':', '-')}
        if ended == 'unknown':
            return {'outcome': 'uncertain'}
        with self.database() as db:
            left = db.execute('SELECT tried FROM given WHERE delivery_id=?', (name,)).fetchone()['tried'] > tries
            if seconds is not None and (not left or tries == 0) and time.time() - row['at'] <= ASKED:
                db.execute('UPDATE given SET again=? WHERE delivery_id=?', (int(time.time() + seconds) + 1, name))
                return None
        return {'outcome': 'failed'}
