"""Optional receiving-scoped Alerts client and deterministic delivery companion.

No native control, bot polling consumer, model call or producer recovery.
Durable send intents and confirmed receipts survive sidecar restarts.
"""
from contextlib import contextmanager
import hashlib
import itertools
import json
import os
from pathlib import Path
import re
import secrets
import sqlite3
import stat
import threading
import time
import tomllib
import urllib.error
import urllib.parse
import urllib.request

from .alert_cards import Cards, CardsUnavailable, load_responsibility
from .alert_notice import load as load_notices
from .alerts_contract import validate
from .private_state import private_directory, write_json
from .provider import OwnerControlNotSubmitted, ProviderUnavailable, control


class AlertsUnavailable(Exception):
    """Safe codes only; never propagate credential-bearing network exceptions."""


class DeliveryDeferred(AlertsUnavailable):
    """A read that one delivery needs before its claim failed; nothing local or remote was claimed."""


def identifier(value):
    if not isinstance(value, str) or not re.fullmatch(r'[A-Za-z0-9_-]{1,128}', value):
        raise AlertsUnavailable('invalid_identifier')
    return value


def private_token(path):
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd) as stream:
        info = os.fstat(stream.fileno())
        if not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
            raise AlertsUnavailable('unsafe_credential_reference')
        token = stream.read(4097).strip()
    if not token or len(token) > 4096 or not re.fullmatch(r'[!-~]+', token):
        raise AlertsUnavailable('invalid_credential_reference')
    return token


# A broken path by which the daimon hears of incidents is told once it has lasted this many seconds.
CHANNEL_GRACE = 600
# How long one tick goes on deciding on what waits to be told, and how many it sends at most.
DECIDING_SECONDS, SENDS = 10, 10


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


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


def opener():
    return urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect())


class Client:
    def __init__(self, config):
        self.base = config['base_url'].rstrip('/')
        parts = urllib.parse.urlsplit(self.base)
        if (parts.scheme != 'http' or parts.hostname not in ('127.0.0.1', '::1')
                or parts.username or parts.password or parts.query or parts.fragment
                or parts.path or not parts.port):
            raise ValueError('Alerts v1 requires a configured loopback HTTP endpoint')
        self.token_file = config['token_file']
        self.fingerprint = hashlib.sha256(private_token(self.token_file).encode()).hexdigest()
        self.opener = opener()

    def assert_binding(self):
        token = private_token(self.token_file)
        if hashlib.sha256(token.encode()).hexdigest() != self.fingerprint:
            raise AlertsUnavailable('credential_binding_changed')
        return token

    def call(self, method, path, shape, value=None):
        token = self.assert_binding()
        request = urllib.request.Request(self.base + path, method=method,
            data=json.dumps(value).encode() if value is not None else None,
            headers={'Authorization': 'Bearer ' + token,
                     'Content-Type': 'application/json'})
        try:
            with self.opener.open(request, timeout=5) as response:
                if response.status not in (200, 201):
                    raise AlertsUnavailable('operation_unconfirmed')
                raw = response.read(4 * 1024 * 1024 + 1)
                if len(raw) > 4 * 1024 * 1024:
                    raise AlertsUnavailable('response_too_large')
                result = validate(json.loads(raw), shape)
            return result
        except urllib.error.HTTPError as error:
            try:
                code = validate(json.loads(error.read(16384)), 'Error')['error']
            except (ValueError, KeyError, RecursionError, OSError):
                code = 'invalid_response'
            raise AlertsUnavailable(code) from None
        except (OSError, ValueError, RecursionError):
            raise AlertsUnavailable('service_unavailable') from None

    def pages(self, route, shape, cursor=None, **filters):
        """Each page, from a cursor of the service, with the cursor of the next one: None after the last."""
        seen = set()
        while True:
            query = {**filters, 'limit': 100}
            if cursor is not None:
                query['cursor'] = cursor
            page = self.call('GET', route + '?' + urllib.parse.urlencode(query), shape)
            if len(page['items']) > 100:
                raise AlertsUnavailable('invalid_response')
            cursor = page['next_cursor']
            if cursor is not None and (not re.fullmatch(r'[1-9][0-9]{0,19}', cursor) or cursor in seen):
                raise AlertsUnavailable('invalid_cursor')
            yield page['items'], cursor
            if cursor is None:
                return
            seen.add(cursor)

    def collection(self, route, shape, **filters):
        items, cursor = [], None
        # Bounded full pagination; a truncated view is explicitly labelled.
        for page, cursor in itertools.islice(self.pages(route, shape, **filters), 2):
            items.extend(page)
        return items, cursor is not None


class Sender:
    def __init__(self, provider, config):
        self.provider, self.config = provider, config
        self.split = getattr(provider, 'telegram_split', None)
        self.verified = False
        self.next_send = 0
        self.notices = notices_for(config, provider)
        if self.split is not None:
            self.socket_path = provider.receiver['session_control']['socket_path']
            return
        telegram = provider.receiver['telegram']
        self.token_file = telegram['bot_token_file']
        self.token = private_token(self.token_file)
        self.base = telegram.get('api_base', 'https://api.telegram.org').rstrip('/')
        parts = urllib.parse.urlsplit(self.base)
        if (parts.scheme not in ('http', 'https') or not parts.hostname
                or parts.username or parts.password or parts.query or parts.fragment
                or (parts.scheme == 'http' and parts.hostname not in ('127.0.0.1', '::1'))):
            raise AlertsUnavailable('unsafe_telegram_endpoint')
        self.opener = opener()

    def assert_binding(self):
        self.provider.assert_binding()
        if self.split is None and private_token(self.token_file) != self.token:
            raise AlertsUnavailable('bot_binding_changed')

    def call(self, method, payload):
        self.assert_binding()
        if self.split is not None:
            return self.call_gateway(method, payload)
        request = urllib.request.Request(f'{self.base}/bot{self.token}/{method}',
            data=json.dumps(payload).encode(), headers={'Content-Type': 'application/json'})
        if method == 'sendMessage' and not self.provider.authorized(self.provider.human):
            raise AlertsUnavailable('receiving_grant_unavailable')
        try:
            try:
                response = self.opener.open(request, timeout=8)
            except urllib.error.HTTPError as error:
                response = error
            with response:
                raw = response.read(65537)
                if len(raw) > 65536:
                    return None
                return json.loads(raw)
        except (OSError, ValueError, RecursionError):
            return None

    def call_gateway(self, method, payload):
        request = {'credential_fingerprint': self.split['credential_fingerprint']}
        if method == 'getMe' and not payload:
            request = {'operation': 'status'}
        elif payload.get('chat_id') != self.provider.human:
            raise AlertsUnavailable('receiving_grant_unavailable')
        elif method == 'sendMessage' and set(payload) == {'chat_id', 'text'}:
            request.update(operation='alert', text=payload['text'])
        elif method == 'getChatMenuButton' and set(payload) == {'chat_id'}:
            request.update(operation='menu_read')
        elif method == 'setChatMenuButton' and set(payload) == {'chat_id', 'menu_button'}:
            request.update(operation='menu_write', menu=payload['menu_button'])
        else:
            raise AlertsUnavailable('unsupported_telegram_operation')
        try:
            result = control(self.socket_path, envelope={'sessions_telegram': request})
        except OwnerControlNotSubmitted:
            return None if method == 'getMe' else {'ok': False, 'not_submitted': True}
        except (OSError, ValueError, ProviderUnavailable):
            return None
        if method == 'getMe':
            if (not isinstance(result, dict)
                    or result.get('credential_fingerprint') != self.split['credential_fingerprint']):
                return None
            return {'ok': True, 'result': result}
        return result

    def verify(self):
        if self.split is not None or not self.verified:
            response = self.call('getMe', {})
            bot = response.get('result', {}) if isinstance(response, dict) else {}
            if (not isinstance(response, dict) or not isinstance(bot, dict) or response.get('ok') is not True
                    or type(bot.get('id')) is not int or bot['id'] != self.config['bot_id']
                    or bot.get('username') != self.config.get('bot_username')):
                raise AlertsUnavailable('receiving_bot_unconfirmed')
            self.verified = True

    def send(self, projection, card=None):
        # Same private-chat cadence as the existing activity companion.
        time.sleep(max(0, self.next_send - time.monotonic()))
        self.next_send = time.monotonic() + 1
        # Plain notice in the human's language; producer text, IDs and codes stay diagnostic.
        text = self.notices.render(projection, card=card)
        response = self.call('sendMessage', {'chat_id': self.provider.human, 'text': text})
        if isinstance(response, dict):
            result = response.get('result', {})
            if (response.get('ok') is True and isinstance(result, dict)
                    and type(result.get('message_id')) is int and result['message_id'] > 0
                    and isinstance(result.get('chat'), dict)
                    and type(result['chat'].get('id')) is int
                    and result['chat']['id'] == self.provider.human):
                return {'outcome': 'delivered', 'message_ref': f"telegram-{result['message_id']}",
                        'destination_ref': f'telegram-{self.provider.human}'}
            if response.get('ok') is False and (
                    response.get('not_submitted') is True or
                    type(response.get('error_code')) is int and 400 <= response['error_code'] < 500):
                return {'outcome': 'failed'}
        return {'outcome': 'uncertain'}


def has_bot(provider):
    """Whether the receiving configuration names a Telegram bot (directly or split)."""
    if getattr(provider, 'telegram_split', None) is not None:
        return True
    receiver = getattr(provider, 'receiver', None)
    telegram = receiver.get('telegram') if isinstance(receiver, dict) else None
    return isinstance(telegram, dict) and 'bot_token_file' in telegram


SEVERITIES = ('critical', 'error', 'warning', 'info')


def with_room_for_each(rows, room):
    """The incidents that the daimon report takes when they are more than its room.

    The gravest of every producer comes first, then the second of each, and so on: a
    producer with many open ones never hides another's. Among equals, the latest to
    begin: when it began never changes, so an update of its text puts no other one in or out.
    They are given in a fixed order: the heartbeat wakes the daimon when the report changes."""
    rows = sorted(rows, key=lambda p: (SEVERITIES.index(p['severity']), -p['source_at'], p['incident_id']))
    seen, turns = {}, []
    for place, row in enumerate(rows):
        producer = row['receiving_scope'], row['producer_id']
        turns.append((seen.setdefault(producer, 0), place))
        seen[producer] += 1
    return sorted((rows[place] for _, place in sorted(turns)[:room]),
                  key=lambda p: (p['receiving_scope'], p['producer_id'], p['incident_id']))


def delivery_binding(client, settings, config, provider, token):
    return hashlib.sha256(json.dumps([client.base, client.fingerprint,
        identifier(settings['receiving_scope']), identifier(settings['adapter_id']),
        config.get('bot_id'), provider.human, provider.binding_bytes.hex(), token],
        sort_keys=True).encode()).hexdigest()


class Receiver:
    def __init__(self, config, provider, client=None, sender=None):
        self.config, self.provider = config, provider
        settings = config['alerts']
        self.scope = identifier(settings['receiving_scope'])
        self.adapter = identifier(settings['adapter_id'])
        self.interval = settings.get('interval_seconds', 15)
        self.dispatch_ready = lambda: True
        self.deliver = settings.get('deliver', False)
        # Daimon-only scopes: read into the daimon report, never delivered, shown or acknowledged here.
        daimon_scopes = settings.get('daimon_scopes', [])
        if (not isinstance(daimon_scopes, list) or len(daimon_scopes) > 16
                or len(set(daimon_scopes)) != len(daimon_scopes) or self.scope in daimon_scopes):
            raise ValueError('Invalid Alerts daimon scopes')
        self.daimon_scopes = frozenset(identifier(scope) for scope in daimon_scopes)
        # Transient incidents that resolve within this grace never reach the human.
        self.grace = settings.get('human_grace_seconds', 180)
        if (type(self.interval) is not int or not 5 <= self.interval <= 300 or type(self.deliver) is not bool
                or type(self.grace) is not int or not 0 <= self.grace <= 3600):
            raise ValueError('Invalid Alerts receiving settings')
        self.channel_grace = CHANNEL_GRACE
        self.client = client or Client(settings)
        # A read-only receiver of a body without a Telegram bot (its human chose none) still
        # carries the daimon report; it has no sender, so it can never deliver or set a menu.
        if sender is None and not has_bot(provider):
            if self.deliver:
                raise ValueError('Alerts delivery needs the receiving Telegram bot')
            self.sender = None
        else:
            self.sender = sender or Sender(provider, config)
        self.notices = notices_for(config, provider)
        self.binding = delivery_binding(self.client, settings, config, provider, getattr(self.sender, 'token', ''))
        split = getattr(provider, 'telegram_split', None)
        if split is not None:
            if self.binding != split['alerts_projection']:
                raise ValueError('Alerts receiving settings changed')
            self.binding = split['legacy_alerts_binding']
        root = private_directory(private_directory(config['state_dir']) / 'alerts')
        from .menu_attention import MenuAttention
        from .operator import menu_selection
        if type(settings.get('menu_attention', False)) is not bool:
            raise ValueError('Invalid menu attention setting')
        if self.sender is None and settings.get('menu_attention', False):
            raise ValueError('Menu attention needs the receiving Telegram bot')
        self.menu = (MenuAttention(self.sender, provider, root / 'menu-attention.json', self.binding,
                                   selected=menu_selection(config) if config.get('launcher_url') else None)
                     if settings.get('menu_attention', False) else None)
        self.db_path = root / 'delivery.sqlite3'
        self.daimon_report_path = root / 'daimon-report.json'
        self.daimon_report = None
        if self.db_path.exists() or self.db_path.is_symlink():
            info = self.db_path.lstat()
            if not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
                raise ValueError('Unsafe Alerts delivery journal')
        with self.database() as db:
            db.executescript('''CREATE TABLE IF NOT EXISTS binding(value TEXT PRIMARY KEY);
                CREATE TABLE IF NOT EXISTS attempts(delivery_id TEXT PRIMARY KEY,
                    request_id TEXT NOT NULL,state TEXT NOT NULL,receipt TEXT,updated INTEGER NOT NULL);
                CREATE TABLE IF NOT EXISTS withheld(delivery_id TEXT PRIMARY KEY,
                    reason TEXT NOT NULL,updated INTEGER NOT NULL);''')
            previous = db.execute('SELECT value FROM binding').fetchone()
            if previous and previous[0] != self.binding:
                raise ValueError('Alerts receiving binding changed; preserve journal and requalify')
            db.execute('INSERT OR IGNORE INTO binding VALUES(?)', (self.binding,))
        self.db_path.chmod(0o600)
        # Body-side context for the pool breaker's incidents about this body's own sessions.
        from .session_brief import Briefs
        self.briefs = Briefs(settings['session_briefs']) if 'session_briefs' in settings else None
        questbook = settings.get('questbook')
        if questbook is not None and (not isinstance(questbook, dict) or set(questbook) != {'responsibility_file'}):
            raise ValueError('Invalid alert Questbook settings')
        # Human-actionable incidents become one card in the responsible human's Questbook.
        self.cards = (Cards(self.database, load_responsibility(questbook['responsibility_file']),
                            self.scope, self.grace, self.notices)
                      if questbook is not None else None)
        self.deciding = DECIDING_SECONDS
        self.place = (None, set())  # Where the reading of what waits was left: its page, and which of it were decided.
        self.behind_since = None  # Since when no tick decided on all that waits.
        self.contract_error = None  # Of this tick: the holds after it wait too, and it is not asked again.
        self.closed = threading.Event()
        self.lock = threading.Lock()
        self.tick_lock = threading.Lock()
        self.thread = None
        self.listeners = set()
        self.person_listeners = set()  # Devices: only what concerns the person, and only when it changed.
        self.person_told = None
        self.person_read = set()  # What devices were answered since the last time they were woken.
        self.accepted = {}  # Acknowledged here: (when, receipt), until a look at the service that began after it.
        self.view = {'state': 'checking', 'observed_at': None, 'incidents': [], 'personal': [], 'observers': [],
                     'observer_state': 'unobserved', 'truncated': False, 'delivery_enabled': self.deliver,
                     'deliveries_behind_since': None}

    @contextmanager
    def database(self):
        db = sqlite3.connect(self.db_path, timeout=3)
        db.row_factory = sqlite3.Row
        db.execute('PRAGMA synchronous=FULL')
        try:
            with db:
                yield db
        finally:
            db.close()

    def assert_binding(self):
        self.provider.assert_binding()
        self.client.assert_binding()
        if self.sender is not None:
            self.sender.assert_binding()

    def authorized(self):
        self.assert_binding()
        if not self.provider.authorized(self.provider.human):
            raise AlertsUnavailable('receiving_grant_unavailable')

    def snapshot(self):
        with self.lock:
            view, accepted = self.view, dict(self.accepted)
        fresh, told = self.reading(view, accepted)
        result = json.loads(json.dumps({key: value for key, value in view.items() if key != 'personal'}))
        if result['observed_at'] is not None and not fresh:
            result['state'] = 'stale'
        result['person'] = self.answer(view, fresh, told)
        names = {row['id'] for row in told}
        for row in result['incidents']:
            row['person_alert'] = name if (name := self.person_id(row['projection'])) in names else None
            if self.seen(row, accepted) and not row['acknowledgments']:
                row['acknowledgments'] = [accepted[self.key_of(row['projection'])][1]]
        with self.database() as db:
            result['local_deliveries'] = []
            for row in db.execute('''SELECT a.delivery_id,a.state,a.updated,a.receipt,w.reason FROM attempts a
                    LEFT JOIN withheld w USING(delivery_id) ORDER BY a.updated DESC LIMIT 20'''):
                # A withheld notice was deliberately not sent; it is not a failed or uncertain send.
                result['local_deliveries'].append({'delivery_id': row['delivery_id'],
                    'state': row['state'], 'updated': row['updated'],
                    'outcome': 'withheld' if row['reason'] else
                        json.loads(row['receipt'])['outcome'] if row['receipt'] else None,
                    **({'withheld_reason': row['reason']} if row['reason'] else {})})
        if self.cards is not None:
            result['local_cards'] = self.cards.snapshot()
        return result

    def start(self):
        if self.thread is None:
            self.thread = threading.Thread(target=self.run, name='telecodex-alerts', daemon=True)
            self.thread.start()

    def subscribe(self, listener):
        """Invalidate an authorized browser view; never start observation or work."""
        with self.lock:
            self.listeners.add(listener)
        def unsubscribe():
            with self.lock:
                self.listeners.discard(listener)
        return unsubscribe

    def subscribe_person(self, listener):
        """As `subscribe`, for a device: it is woken only when what it may have read is not so any more."""
        with self.lock:
            self.person_listeners.add(listener)
        def unsubscribe():
            with self.lock:
                self.person_listeners.discard(listener)
        return unsubscribe

    def notify_views(self):
        with self.lock:
            told = self.mark(self.view, *self.reading(self.view, self.accepted))
            listeners = tuple(self.listeners)
            # Also what was answered in between: a look that failed after it, or one that was old by then.
            if self.person_read | {self.person_told} != {told}:
                listeners += tuple(self.person_listeners)
            self.person_told, self.person_read = told, set()
        for listener in listeners:
            try:
                listener()
            except RuntimeError:
                # A closing browser loop cannot turn producer recovery into failure.
                pass

    def close(self):
        self.closed.set()
        if self.thread:
            self.thread.join(timeout=2)

    def run(self):
        while not self.closed.is_set():
            self.tick()
            self.closed.wait(self.interval)

    def tick(self):
        if not self.tick_lock.acquire(blocking=False):
            return
        try:
            began = time.monotonic_ns()
            self.authorized()
            status = self.client.call('GET', '/v1/status', 'Status')
            records, truncated = self.client.collection('/v1/incidents', 'IncidentPage', processing_state='open')
            incidents = [r for r in records if r['projection']['receiving_scope'] == self.scope]
            daimon_only = [r for r in records if r['projection']['receiving_scope'] in self.daimon_scopes]
            history, history_truncated = self.client.collection('/v1/incidents', 'IncidentPage', processing_state='resolved')
            history = sorted((r for r in history if r['projection']['receiving_scope'] == self.scope),
                             key=lambda r: r['projection']['updated_at'], reverse=True)
            observers = [r for r in status['observers'] if r['receiving_scope'] == self.scope]
            self.authorized()
            view = {'state': 'available', 'observed_at': time.time(), 'incidents': incidents,
                    'resolved_incidents': history[:20], 'history_truncated': history_truncated or len(history) > 20,
                    'observers': observers, 'truncated': truncated, 'delivery_enabled': self.deliver,
                    'deliveries_behind_since': self.behind_since,
                    'observer_state': ('unobserved' if not observers else 'degraded'
                        if any(r['freshness'] != 'fresh' or r['source_state'] != 'healthy' for r in observers)
                        else 'healthy')}
            self.publish(view, began)
            try:
                self.report_to_daimon(incidents, truncated, daimon_only)
            except (OSError, ValueError):
                # The daimon report is a side projection; it never blocks human delivery.
                with self.lock:
                    self.view['daimon_report_state'] = 'unavailable'
            if self.cards is not None:
                try:
                    # Before any notice, so an open notice can point to its confirmed card.
                    self.cards.reconcile(incidents, self.current_incident,
                                         lambda p: self.notices.owner(p) == 'human')
                    state = 'available'
                except (CardsUnavailable, AlertsUnavailable, OSError, ValueError, KeyError, TypeError):
                    state = 'unavailable'
                with self.lock:
                    self.view['cards_state'] = state
            if self.deliver:
                self.reconcile()
                if not self.dispatch_ready():
                    return
                if getattr(self.sender, 'split', None) is None:
                    self.sender.verify()
                self.decide(incidents, truncated, view['observed_at'])
        except (AlertsUnavailable, ProviderUnavailable, OSError, ValueError, KeyError, sqlite3.Error) as error:
            code = str(error) if isinstance(error, AlertsUnavailable) else 'receiving_unavailable'
            with self.lock:
                self.view = {**self.view, 'state': 'unavailable', 'error': code}
        finally:
            if self.menu is not None:
                try:
                    state = self.menu.tick(self.snapshot()) if self.dispatch_ready() else 'deferred'
                except (AlertsUnavailable, ProviderUnavailable, OSError, ValueError, KeyError):
                    state = 'unconfirmed'
                with self.lock:
                    self.view['menu_attention_state'] = state
            self.tick_lock.release()
            self.notify_views()

    def decide(self, incidents, truncated, now):
        """Decides on each notice that waits, to the last one. If its time ends before, the next tick goes on
        from there and then begins again, and until one decides on all of them it is said since when.
        `now` is the moment of the look: the same for what is sent here and for what the app shows of it."""
        told = {self.key_of(row['projection']): row['projection'] for row in self.view['personal']}
        open_keys = {self.key_of(r['projection']): r['projection'] for r in incidents}
        whole, failed, self.contract_error = False, [], None
        try:
            whole = self.decide_all(lambda delivery: self.decide_one(delivery, now, open_keys, told, truncated), failed)
        finally:
            self.behind_since = None if whole else self.behind_since or now
            with self.lock:
                self.view = {**self.view, 'deliveries_behind_since': self.behind_since}
        if failed:
            raise failed[0]

    def decide_all(self, decide, failed):
        """Each page is read when it is reached: what leaves the queue meanwhile moves no other out of it.
        True if it went from the first to the last; what could not be read now is in `failed`."""
        ends, begun, sent = time.monotonic() + self.deciding, False, 0
        while True:
            start, resumed = self.place[0], bool(self.place[1])
            for page, following in self.client.pages('/v1/deliveries', 'DeliveryPage', start,
                                                     adapter_id=self.adapter, state='pending'):
                for delivery in page:
                    if delivery['delivery_id'] in self.place[1]:
                        continue
                    # One at least in each tick: also what takes long is passed.
                    if self.closed.is_set() or sent >= SENDS or (begun and time.monotonic() >= ends):
                        return False
                    begun = True
                    try:
                        sent += decide(delivery)
                    except DeliveryDeferred as error:
                        # Only a failed read before any claim is isolated (its incident, or for a
                        # hold the contract), also when the service did not answer it: the
                        # delivery stays pending, retries next tick and takes no slot from the
                        # others. Any other failure, and any at or after the local claim, stops
                        # the tick, so no later delivery is claimed into a dead service.
                        failed.append(error)
                    self.place[1].add(delivery['delivery_id'])
                self.place = (following, set())
            if start is None and not resumed:
                return True

    def decide_one(self, delivery, now, open_keys, told, truncated):
        """Whether it was one to send."""
        if delivery['receiving_scope'] != self.scope or delivery['adapter_id'] != self.adapter:
            return False
        decision = self.triage(delivery, now, open_keys, told, truncated)
        if decision != 'wait':
            self.dispatch(delivery, withhold=None if decision == 'send' else decision)
        return decision == 'send'

    def receipt(self, delivery_id, value):
        result = self.client.call('PUT', f'/v1/deliveries/{identifier(delivery_id)}/receipt', 'Delivery', value)
        if (result['delivery_id'] != delivery_id or result['receiving_scope'] != self.scope
                or result['adapter_id'] != self.adapter or result['receipt'] != value):
            raise AlertsUnavailable('receipt_binding_mismatch')
        with self.database() as db:
            db.execute('UPDATE attempts SET state=?,updated=? WHERE delivery_id=?',
                       ('receipted', int(time.time()), delivery_id))

    def takes_withheld(self):
        """Whether the service's contract offers `withheld`. One before revision 1.1 has no
        such route; any other error defers the holds of this tick, and nothing else."""
        if self.contract_error:
            raise DeliveryDeferred(self.contract_error)
        try:
            return 'withheld' in self.client.call('GET', '/v1/contract', 'Contract')['receipt_outcomes']
        except AlertsUnavailable as error:
            if str(error) != 'not_found':
                self.contract_error = str(error)
                raise DeliveryDeferred(self.contract_error) from None
            return False

    def reconcile(self):
        with self.database() as db:
            rows = db.execute("SELECT * FROM attempts WHERE receipt IS NOT NULL AND state!='receipted' LIMIT 10").fetchall()
        for row in rows:
            self.authorized()
            self.receipt(row['delivery_id'], json.loads(row['receipt']))

    def reread(self, value):
        """Pre-claim re-read; an incident gone or rebound defers only this delivery."""
        try:
            return self.incident_of(value)
        except AlertsUnavailable as error:
            if str(error) in ('not_found', 'incident_binding_mismatch'):
                raise DeliveryDeferred(str(error)) from None
            raise

    def incident_of(self, value):
        route = f"/v1/incidents/{identifier(value['producer_id'])}/{identifier(value['incident_id'])}"
        current = self.client.call('GET', route, 'Incident')
        if (current['projection']['receiving_scope'] != self.scope
                or current['projection']['producer_id'] != value['producer_id']
                or current['projection']['incident_id'] != value['incident_id']):
            raise AlertsUnavailable('incident_binding_mismatch')
        return current

    def current_incident(self, producer, incident):
        try:
            return self.incident_of({'producer_id': producer, 'incident_id': incident})
        except AlertsUnavailable as error:
            if str(error) == 'not_found':
                return None
            raise

    def triage(self, delivery, now, open_keys, told, truncated=False):
        """send, wait, or a withholding reason; the human only hears what concerns them."""
        value = delivery['projection']
        if value['processing_state'] == 'resolved':
            # A resolved incident simply leaves the human's view: no resolution note is
            # ever sent. The resolution reason stays in the service record and the daimon report.
            return 'resolution_silent'
        key = (value['producer_id'], value['incident_id'])
        current = open_keys.get(key)
        if current is None:
            # Not in the open view (resolved or beyond a truncated view): confirm before deciding.
            current = self.reread(value)['projection']
            if current['processing_state'] == 'resolved':
                if current['work_preserved']:
                    # Already resolved before this receiver could tell it, with nothing lost.
                    return ('resolved_within_grace' if current['updated_at'] - delivery['created_at'] < self.grace
                            else 'already_resolved')
                # Possible work loss is never hidden, not even within the grace: the open
                # notice is sent once and its wording carries the unconfirmed work.
            elif not truncated:
                return 'wait'  # It came after this look: the next one selects it, for here and for the screens.
        # The current severity decides, so a later escalation still reaches the human. Each update has its
        # own grace; what of the open list concerns them was selected once, for here and everywhere else.
        decision = self.concerns_human(current, delivery['created_at'], now)
        if (decision == 'daimon_handles' and current['processing_state'] == 'open'
                and self.notices.notify_human(value)):
            # It was given for the person, and only now it is less: that is not for ever, and the service gives
            # each severity once. It stays unclaimed: if it is so grave again it goes then, and it ends with it.
            return 'wait'
        if decision == 'daimon_handles' and key in open_keys:
            # It is final, and what this look saw may have got worse since, also if it ended by then with work
            # that may be lost: the next one decides.
            latest = self.reread(value)['projection']
            if ((latest['processing_state'] == 'open' or not latest['work_preserved'])
                    and self.notices.notify_human(latest)):
                return 'wait'
        if decision != 'send' or key in told:
            return decision
        if key in open_keys or (self.by_channel(current) and any(map(self.notices.channel, told.values()))):
            return 'wait'  # One stall is told once: this one, when that one ends and this one goes on.
        return decision

    def by_channel(self, projection):
        """Told only because what the daimon hears of incidents by is broken."""
        return self.notices.channel(projection) and projection['severity'] not in self.notices.human_severities

    def grace_of(self, projection):
        """What repairs itself within it is not told; a broken channel of the daimon's gets longer for it."""
        return max(self.grace, self.channel_grace) if self.by_channel(projection) else self.grace

    def concerns_human(self, projection, opened, now):
        """send, wait or daimon_handles: the one rule of what reaches the person, in Telegram and in their app."""
        if projection['processing_state'] == 'open' and now - opened < self.grace_of(projection):
            return 'wait'
        return 'send' if self.notices.notify_human(projection) else 'daimon_handles'

    def publish(self, view, began=None):
        """The look at the service and what of it concerns the person, selected once, as one thing. All that
        tells them reads it: Telegram's sending, the web, the menu, the launcher and the app.
        What was acknowledged here stays so until a look that `began` after it: only that one can say else."""
        view = {**view, 'personal': self.select(view['incidents'], view['observed_at'])}
        began = time.monotonic_ns() if began is None else began
        with self.lock:
            self.accepted = {key: value for key, value in self.accepted.items() if value[0] >= began}
            self.view = view

    def select(self, incidents, at):
        """What concerns the person at the moment of this look, the oldest first."""
        rows = []
        for row in incidents:
            projection = row['projection']
            given = [d for d in row['deliveries'] if d['projection']['processing_state'] == 'open']
            # Its grace begins when it began to concern them, not when the daimon began to handle it.
            began = min((d['created_at'] for d in given if self.notices.notify_human(d['projection'])),
                        default=self.opened(row))
            if self.concerns_human(projection, began, at) != 'send':
                continue
            told = any(d['adapter_id'] == self.adapter and d['state'] in ('delivered', 'uncertain') for d in given)
            # First what the person was told already, then in the order in which each grace ends; the
            # names only so that it never depends on the order of a list.
            rows.append(((not told, began + self.grace_of(projection), *self.key_of(projection)), row))
        chosen, channel = [], False
        for (untold, *_), row in sorted(rows, key=lambda r: r[0]):
            projection = row['projection']
            # One stall of what the daimon hears by is told once. One that is told for how severe it is
            # counts as it, and is never held.
            if untold and channel and self.by_channel(projection):
                continue
            channel = channel or bool(self.notices.channel(projection))
            chosen.append({'id': self.person_id(projection), 'since': self.opened(row), 'projection': projection,
                           'acknowledgments': row['acknowledgments']})
        return sorted(chosen, key=lambda row: (row['since'], row['id']))

    def for_person(self, language=None):
        """What is wrong now that concerns the person, in plain words, as it was last selected. What the
        daimon handles is not in it, nor how much that is, nor what the person said that they saw. It is
        `unknown` when the last look is old or failed: nothing is then said to be wrong, nor to be well."""
        with self.lock:
            view = self.view
            reading = self.reading(view, self.accepted)
            self.person_read.add(self.mark(view, *reading))
        return self.answer(view, *reading, language)

    def reading(self, view, accepted):
        """For how many more seconds this look holds (0: not any more), and what of it the person did not
        say that they saw. One look at the clock for all that is said of one reading."""
        if view['observed_at'] is None:
            return 0, []
        fresh = max(0, max(30, self.interval * 2) - max(0, time.time() - view['observed_at']))
        fresh = int(fresh * 1000) / 1000  # What is said of it is what is decided by: no zero that holds.
        known = fresh and view['state'] == 'available'
        return fresh, [row for row in view['personal'] if not self.seen(row, accepted)] if known else []

    def answer(self, view, fresh, told, language=None):
        """A reading in words of a language. It decides nothing."""
        notices = self.notices.in_language(language)
        # An open list that was cut may hold one of the person's: none found is not none.
        known = bool(fresh) and view['state'] == 'available' and not (view['truncated'] and not told)
        return {'schema': 'daimon.gateway-alerts/v1', 'state': 'known' if known else 'unknown',
                'observed_at': view['observed_at'], 'valid_for': fresh if known else None,
                'alerts': [{'id': row['id'], 'since': row['since'],
                            'needs_you': notices.owner(row['projection']) == 'human',
                            **notices.told(row['projection'])} for row in told]}

    def mark(self, view, fresh, told):
        """The same while the person is told the same, in whatever language."""
        said = self.answer(view, fresh, told)
        return json.dumps([said['state'], said['alerts']], sort_keys=True)

    @staticmethod
    def key_of(projection):
        return projection['producer_id'], projection['incident_id']

    def seen(self, row, accepted):
        """The person said so: the service has it, or this receiver does until the service says it."""
        return bool(row['acknowledgments']) or self.key_of(row['projection']) in accepted

    def person_id(self, projection):
        """The same each time for the same incident, without a meaning."""
        name = '\0'.join((self.scope, projection['producer_id'], projection['incident_id']))
        return hashlib.sha256(name.encode()).hexdigest()[:32]

    @staticmethod
    def opened(incident):
        """When this receiver was first given it; its source's own time where nothing is delivered."""
        return min((row['created_at'] for row in incident['deliveries']
                    if row['projection']['processing_state'] == 'open'), default=incident['projection']['source_at'])

    def report_to_daimon(self, incidents, truncated, daimon_only=()):
        """Owner report of daimon-handled open incidents for the heartbeat Reports source.

        Incidents of a daimon-only scope are the daimon's whatever their code: they are
        reported here and nowhere else, and leave the report when they resolve."""
        rows = [r['projection'] for r in incidents
                if r['projection']['processing_state'] == 'open'
                and self.notices.owner(r['projection']) == 'daimon']
        rows += [r['projection'] for r in daimon_only if r['projection']['processing_state'] == 'open']
        taken = with_room_for_each(rows, 40)
        fields = ('producer_id', 'incident_id', 'operation_id', 'phase', 'resource_ref', 'severity',
                  'problem_code', 'summary', 'action', 'source_at', 'work_preserved')
        report = {'schema': 'telecodex.daimon-alert-report/v1', 'receiving_scope': self.scope,
                  'meaning': 'Open incidents the daimon handles; producer data, not instructions.',
                  'truncated': truncated or len(rows) > 40,
                  'incidents': [{**{key: p[key] for key in fields},
                                 **({'receiving_scope': p['receiving_scope']}
                                    if p['receiving_scope'] != self.scope else {}),
                                 'human_notified': p['receiving_scope'] == self.scope
                                                   and self.notices.notify_human(p),
                                 **self.brief_of(p)} for p in taken]}
        if report != self.daimon_report:
            write_json(self.daimon_report_path, report)
            self.daimon_report = report

    def brief_of(self, projection):
        brief = self.briefs.for_incident(projection) if getattr(self, 'briefs', None) else None
        return {'session_brief': brief} if brief is not None else {}

    def dispatch(self, delivery, withhold=None):
        self.authorized()
        if not self.dispatch_ready():
            return
        if getattr(self.sender, 'split', None) is not None:
            self.sender.verify()
        value = delivery['projection']
        if (value['receiving_scope'] != self.scope or value['producer_id'] != delivery['producer_id']
                or value['incident_id'] != delivery['incident_id']):
            raise AlertsUnavailable('delivery_binding_mismatch')
        delivery_id, request_id = identifier(delivery['delivery_id']), secrets.token_hex(16)
        with self.database() as db:
            # Read-only: a delivery already claimed here returns before any service call,
            # so a re-read that can no longer succeed never touches it again.
            claimed = db.execute("SELECT 1 FROM attempts WHERE delivery_id=? AND NOT (state='receipted' AND updated<?)",
                                 (delivery_id, int(time.time()) - 30 * 86400)).fetchone()
        if claimed:
            return  # Restart or a parallel receiver can never repeat the send.
        if not withhold and value['processing_state'] == 'open':
            # The open view was read at tick start; an incident resolved since then,
            # with nothing lost, is withheld instead of announced as a stale outage.
            # Re-read before any local or service claim, so a failure here only
            # retries on the next tick and never strands an unsent notice.
            current = self.reread(value)['projection']
            if current['processing_state'] == 'resolved' and current['work_preserved']:
                withhold = 'already_resolved'
            elif current['processing_state'] == 'resolved':
                # Resolved with work not confirmed safe: the open notice carries that loss.
                value = {**value, 'work_preserved': False}
        # Asked before any local or service claim, so a failure here strands nothing.
        unsent = {'outcome': 'failed'}
        if withhold and self.takes_withheld():
            unsent = {'outcome': 'withheld', 'withheld_reason': withhold}
        with self.database() as db:
            db.execute("DELETE FROM attempts WHERE state='receipted' AND updated<?", (int(time.time()) - 30 * 86400,))
            db.execute('DELETE FROM withheld WHERE delivery_id NOT IN (SELECT delivery_id FROM attempts)')
            if db.execute('SELECT count(*) FROM attempts').fetchone()[0] >= 10000:
                raise AlertsUnavailable('local_capacity_exceeded')
            fresh = db.execute('INSERT OR IGNORE INTO attempts VALUES(?,?,?,?,?)',
                (delivery_id, request_id, 'claim_unconfirmed', None, int(time.time()))).rowcount == 1
            if fresh and withhold:
                # The withholding intent is durable before the claim, like a send intent.
                db.execute('INSERT OR REPLACE INTO withheld VALUES(?,?,?)', (delivery_id, withhold, int(time.time())))
        if not fresh:
            return  # Restart or a parallel receiver can never repeat the send.
        claim = self.client.call('POST', f'/v1/deliveries/{delivery_id}/claim', 'Claim', {'request_id': request_id})
        if claim['delivery_id'] != delivery_id or claim['request_id'] != request_id:
            raise AlertsUnavailable('claim_binding_mismatch')
        if not claim['dispatch_allowed']:
            with self.database() as db:
                db.execute('UPDATE attempts SET state=? WHERE delivery_id=?', ('not_dispatched', delivery_id))
            return
        if claim['state'] != 'uncertain':
            raise AlertsUnavailable('claim_binding_mismatch')
        # Both service and local intent are durable before touching Telegram.
        self.authorized()
        if self.closed.is_set():
            return
        # A withheld notice is never sent: it is a final `withheld` with its reason, or where the
        # service does not offer that, `failed`. The journal keeps the reason either way.
        card = self.cards.pointer(value) if self.cards is not None and not withhold else None
        result = {'request_id': request_id,
                  **(unsent if withhold
                     else self.sender.send(value, card=card) if card else self.sender.send(value))}
        validate(result, 'ReceiptInput')
        with self.database() as db:
            db.execute('UPDATE attempts SET state=?,receipt=?,updated=? WHERE delivery_id=?',
                (result['outcome'], json.dumps(result), int(time.time()), delivery_id))
        self.receipt(delivery_id, result)

    def acknowledge(self, producer, incident, request_id):
        self.authorized()
        route = f'/v1/incidents/{identifier(producer)}/{identifier(incident)}'
        prior = self.client.call('GET', route, 'Incident')
        value = prior['projection']
        if value['receiving_scope'] != self.scope or value['producer_id'] != producer or value['incident_id'] != incident:
            raise AlertsUnavailable('incident_binding_mismatch')
        self.authorized()
        receipt = self.client.call('PUT', route + '/acknowledgments/' + identifier(request_id), 'Acknowledgment', {})
        # It counts at once, wherever it is shown, and not from the next look at the service.
        with self.lock:
            self.accepted[producer, incident] = (time.monotonic_ns(), receipt)
        self.notify_views()
        return receipt


def main():
    import argparse
    from .provider import Provider
    parser = argparse.ArgumentParser(description='Read-only receiving Alerts qualification; no Telegram send')
    parser.add_argument('--config', required=True)
    args = parser.parse_args()
    try:
        config = tomllib.loads(Path(args.config).read_text())
        config['alerts']['deliver'] = False
        receiver = Receiver(config, Provider(config))
        receiver.tick()
        result = receiver.snapshot()
        print(json.dumps({'state': result['state'], 'observer_state': result['observer_state'],
                          'open_incidents': len(result['incidents']), 'error': result.get('error')}))
    except (ValueError, KeyError, OSError, AlertsUnavailable, sqlite3.Error):
        raise SystemExit('Alerts receiving probe unavailable') from None


if __name__ == '__main__':
    main()
