"""Who watches the alerts of this being and tells each one what is theirs.

It reads what is wrong from Daimon Alerts, decides what of it concerns the person, tells
them once, opens their cards, and writes down the rest for the daimon. No bot polling,
model call or repair of what failed. Durable send intents and confirmed receipts
survive a restart.

What it found is left in files of this being, each with when it was looked at and until
when it holds: one that is old, or cannot be read, says that it is not known.
- `daimon-report-RECEIVING.json`: what the daimon handles, for its heartbeat;
- `person-RECEIVING.json`: what concerns the person, in the words of each language, for their apps;
- `view.json`: the whole look with its deliveries, for who repairs.
Each says whose it is (`receiving`): one of another scope, person or credential is of nobody here.
"""
from contextlib import closing, contextmanager
import hashlib
import json
import os
from pathlib import Path
import secrets
import sqlite3
import stat
import sys
import threading
import time

from .being import ProviderUnavailable
from .cards import Cards, CardsUnavailable, load_responsibility
from .client import AlertsUnavailable, Client, identifier
from .contract import validate
from .private import Oversized, private_directory, read_json, write_json
from .sender import Sender, bot_of, notices_for


class DeliveryDeferred(AlertsUnavailable):
    """A read that one delivery needs before its claim failed; nothing local or remote was claimed."""


# A broken path by which the daimon hears of incidents is told once it has lasted this many seconds.
CHANNEL_GRACE = 600
# How long one tick goes on deciding on what waits to be told, and how many it sends at most.
DECIDING_SECONDS, SENDS = 10, 10
# How long one goes on, before that, with how those of before went.
SETTLING_SECONDS = 10
# How often it looks where its settings do not say.
INTERVAL = 15
# For how long what was written for the daimon holds, at least. Longer than for the person, who is told only what is
# so now: a restart or a service that is slow is no news for who repairs.
REPORT_HOLDS = 300
# The largest files that are written, of which their readers take no more: the report, what of it the heartbeat selects
# (`src/store/heartbeat/reports.rs`), what concerns the person (also `daimon-reception`) and the view.
REPORT, SELECTED, PERSON, VIEW = 256 * 1024, 60 * 1024, 1024 * 1024, 8 * 1024 * 1024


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


def looked(config, receiving):
    """The view that this being's receiver left, `stale` after it holds no more: what it says is then of before, and
    nothing in it is marked as the person's. None was left, or it is another receiver's: `unavailable`."""
    try:
        view = read_json(Path(config['state_dir']) / 'alerts/view.json', VIEW)
        if view['receiving'] != receiving:
            raise ValueError('of another receiver')
        if view['state'] == 'available' and time.time() >= (view['valid_until'] or 0):
            view['state'] = 'stale'
        if view['state'] != 'available':
            for row in view['incidents']:
                row['person_alert'] = None
        return view
    except (OSError, ValueError, KeyError, TypeError):
        return {'state': 'unavailable', 'observed_at': None, 'incidents': [], 'observers': []}


def receiving_of(client, config, provider):
    """Whose what is written here is, as a name without a meaning: another scope, person, service or credential has another."""
    of = journal_binding(client, config, provider, bot_of(provider))
    return hashlib.sha256(('what is read\0' + of).encode()).hexdigest()


def person_file(config, receiving):
    return Path(config['state_dir']) / f'alerts/person-{receiving}.json'


def daimon_file(config, receiving):
    """The report for the daimon: its name is of what is selected for it, with the scopes that are only the daimon's. The
    heartbeat is told this file, and takes none that says another name inside (src/store/heartbeat/reports.rs)."""
    of = json.dumps(['report', receiving, sorted(config['alerts'].get('daimon_scopes', []))])
    return Path(config['state_dir']) / f'alerts/daimon-report-{hashlib.sha256(of.encode()).hexdigest()}.json'


def holds(interval):
    """For how many seconds a look says how things are."""
    return max(30, interval * 2)


def journal_binding(client, config, provider, token):
    """What the journal of deliveries is of: another bot, person, service or scope is another journal."""
    binding = delivery_binding(client, config['alerts'], config, provider, token)
    split = getattr(provider, 'telegram_split', None)
    if split is None:
        return binding
    if binding != split['alerts_projection']:
        raise ValueError('Alerts receiving settings changed')
    return split['legacy_alerts_binding']


def told_by(row):
    """How the person was told of one: by the `core`, by the `bot`, `not_told`, or `not_known`. The one answer, for every reader."""
    receipt = json.loads(row['receipt']) if row['receipt'] else {}
    if receipt.get('outcome') == 'delivered':
        # Those of before the core told them went by the bot itself.
        return 'core' if receipt.get('message_ref', '').startswith('core-') else 'bot'
    return 'not_told' if row['reason'] or receipt.get('outcome') in ('failed', 'withheld') else 'not_known'


# What the service answers of a receipt that it will not take however often it is given.
REFUSED = frozenset({'not_found', 'invalid_request', 'provenance_conflict', 'claim_conflict', 'receipt_conflict', 'receipt_binding_mismatch'})


# An attempt of which nothing was offered to anybody: who offers one writes it first in `given`. One of a release before
# this is `claim_unconfirmed`, and may have been told.
CLAIMING = 'claiming'
# What somebody who looked says of a notice. It ends none: the one that runs does, in its turn.
DECIDED = 'CREATE TABLE IF NOT EXISTS decided(delivery_id TEXT PRIMARY KEY, outcome TEXT NOT NULL)'
# Of those that are not settled: without a receipt or a decision, and not waiting for who tells them.
UNSETTLED = f"receipt IS NULL AND state IN ('{CLAIMING}','claim_unconfirmed')"
UNDECIDED = 'delivery_id NOT IN (SELECT delivery_id FROM decided)'
# For how long one of them is the work of the next looks, and not yet something to be looked at by somebody.
SETTLES = 600
# Those that ended at the service: it offers them never again, and after 30 days they are taken from here. No other is.
ENDED, KEPT = "state IN ('receipted','closed')", 30 * 86400


def settle(config, delivery_id, outcome):
    """Leaves what somebody who looked says of a notice that no look settles, for the one that runs. Where it stands:
    `decided`, it will be applied; `settled`, it was; `told`, it was being told already; `not_unknown`, it is none of them."""
    if outcome not in ('failed', 'uncertain'):
        raise ValueError('Invalid outcome')
    name, path = identifier(delivery_id), Path(config['state_dir']) / 'alerts' / 'delivery.sqlite3'
    with closing(sqlite3.connect(f'file:{path}?mode=rw', uri=True, timeout=10)) as db, db:
        db.execute('BEGIN IMMEDIATE')
        db.execute(DECIDED)
        tables = {row[0] for row in db.execute('SELECT name FROM sqlite_master')}
        if 'given' in tables and db.execute('SELECT 1 FROM given WHERE delivery_id=?', (name,)).fetchone():
            return 'told'
        if db.execute(f'SELECT 1 FROM attempts WHERE delivery_id=? AND updated<=? AND {UNSETTLED}', (name, int(time.time()) - SETTLES)).fetchone():
            db.execute('INSERT OR REPLACE INTO decided VALUES(?,?)', (name, outcome))
            return 'decided'
        row = db.execute('SELECT receipt FROM attempts WHERE delivery_id=?', (name,)).fetchone()
        ended = json.loads(row[0])['outcome'] if row and row[0] else None
        return 'settled' if ended == outcome else 'told' if ended == 'delivered' else 'not_unknown'


class Receiver:
    def __init__(self, config, provider, client=None, sender=None):
        self.config, self.provider = config, provider
        settings = config['alerts']
        self.scope = identifier(settings['receiving_scope'])
        self.adapter = identifier(settings['adapter_id'])
        self.interval = settings.get('interval_seconds', INTERVAL)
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
        self.notices = notices_for(config, provider)
        self.binding = journal_binding(self.client, config, provider, bot_of(provider) if sender is None else sender.token)
        root = private_directory(private_directory(config['state_dir']) / 'alerts')
        self.db_path, self.view_path = root / 'delivery.sqlite3', root / 'view.json'
        self.receiving = receiving_of(self.client, config, provider)
        self.person_path, self.daimon_report_path = person_file(config, self.receiving), daimon_file(config, self.receiving)
        self.disowns(root)
        if self.db_path.exists() or self.db_path.is_symlink():
            info = self.db_path.lstat()
            if not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
                raise ValueError('Unsafe Alerts delivery journal')
        with self.database() as db:
            db.executescript('''CREATE TABLE IF NOT EXISTS binding(value TEXT PRIMARY KEY);
                CREATE TABLE IF NOT EXISTS attempts(delivery_id TEXT PRIMARY KEY,
                    request_id TEXT NOT NULL,state TEXT NOT NULL,receipt TEXT,updated INTEGER NOT NULL);
                CREATE TABLE IF NOT EXISTS withheld(delivery_id TEXT PRIMARY KEY,
                    reason TEXT NOT NULL,updated INTEGER NOT NULL);''' + DECIDED)
            previous = db.execute('SELECT value FROM binding').fetchone()
            if previous and previous[0] != self.binding:
                raise ValueError('Alerts receiving binding changed; preserve journal and requalify')
            db.execute('INSERT OR IGNORE INTO binding VALUES(?)', (self.binding,))
        self.db_path.chmod(0o600)
        # One that only reads still carries the daimon report; it has no sender, so it can never deliver.
        self.sender = sender
        if sender is None and self.deliver:
            if 'core' not in settings:
                raise ValueError('Alerts delivery needs the core that tells the person')
            self.sender = Sender(config, provider, self.database, self.notices)
        # Body-side context for the pool breaker's incidents about this body's own sessions.
        from .brief import Briefs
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
        self.settling = SETTLING_SECONDS
        self.contract_error = None  # Of this tick: the holds after it wait too, and it is not asked again.
        self.closed = threading.Event()
        self.lock = threading.Lock()
        self.tick_lock = threading.Lock()
        self.thread = None
        self.view = {'state': 'checking', 'observed_at': None, 'incidents': [], 'personal': [], 'observers': [],
                     'observer_state': 'unobserved', 'truncated': False, 'delivery_enabled': self.deliver,
                     'deliveries_behind_since': None, 'deliveries_held': 0, 'outage': None, 'deliveries_unknown': []}
        # Of this release: the files it was started from, also once `current` names another one.
        self.release = Path(__file__).resolve().parents[1].name

    def disowns(self, root):
        """Takes away what another receiver left here, or the web. No reader believes it: each looks for the name of its own."""
        for path in (*root.glob('person*.json'), *root.glob('daimon-report*.json')):
            if path not in (self.person_path, self.daimon_report_path):
                path.unlink()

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
            view = self.view
        fresh, told = self.reading(view)
        person = self.for_person(view, fresh, told)
        result = json.loads(json.dumps({key: value for key, value in view.items() if key != 'personal'}))
        if result['observed_at'] is not None and not fresh:
            result['state'] = 'stale'
        result.update(release=self.release, receiving=self.receiving,
                      valid_until=view['observed_at'] + holds(self.interval) if view['observed_at'] is not None else None)
        result['person'] = self.answer(view, fresh, told)
        result['for_person'] = person
        names = {row['id'] for row in told}
        for row in result['incidents']:
            row['person_alert'] = name if (name := self.person_id(row['projection'])) in names else None
        with self.database() as db:
            result['local_deliveries'] = []
            for row in db.execute('''SELECT a.delivery_id,a.state,a.updated,a.receipt,w.reason FROM attempts a
                    LEFT JOIN withheld w USING(delivery_id) ORDER BY a.updated DESC LIMIT 20'''):
                # A withheld notice was deliberately not sent; it is not a failed or uncertain send.
                result['local_deliveries'].append({'delivery_id': row['delivery_id'],
                    'state': row['state'], 'updated': int(row['updated']),
                    'outcome': 'withheld' if row['reason'] else
                        json.loads(row['receipt'])['outcome'] if row['receipt'] else None,
                    'told': told_by(row),
                    **({'withheld_reason': row['reason']} if row['reason'] else {})})
        if self.cards is not None:
            result['local_cards'] = self.cards.snapshot()
        return result

    def start(self):
        if self.thread is None:
            self.thread = threading.Thread(target=self.run, name='telecodex-alerts', daemon=True)
            self.thread.start()

    def close(self):
        self.closed.set()
        if self.thread:
            self.thread.join()  # What it is doing ends: it is never cut half way through a write or a sending.

    def run(self):
        while not self.closed.is_set():
            began = time.monotonic()
            self.tick()
            self.closed.wait(max(1, self.interval - (time.monotonic() - began)))

    def tick(self):
        if not self.tick_lock.acquire(blocking=False):
            return
        self.contract_error = None
        try:
            self.authorized()
            if self.deliver:
                self.applies()
                self.settle()  # Also with no service: what the entry took may be told by now, and that none arrives is told.
                if self.sender.outage is not None:
                    self.sender.outage.look()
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
            self.publish(view)
            try:
                self.report_to_daimon(incidents, truncated, daimon_only, view['observed_at'])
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
                self.resume()
                self.decide(incidents, truncated, view['observed_at'])
        except (AlertsUnavailable, ProviderUnavailable, OSError, ValueError, KeyError, sqlite3.Error) as error:
            code = str(error) if isinstance(error, AlertsUnavailable) else 'receiving_unavailable'
            with self.lock:
                self.view = {**self.view, 'state': 'unavailable', 'error': code}
        finally:
            if self.deliver:  # Also of a look that failed: it may be the same that holds them.
                with self.lock:
                    self.view = {**self.view, 'deliveries_held': len(self.sender.held),
                                 'deliveries_unknown': [row['delivery_id'] for row in self.unknown(time.time())][:20],
                                 'outage': self.sender.outage.state() if self.sender.outage is not None else None}
            self.write_down()
            self.tick_lock.release()

    def decide(self, incidents, truncated, now):
        """Decides on each notice that waits, to the last one. If its time ends before, the next tick goes on
        from there and then begins again, and until one decides on all of them it is said since when.
        `now` is the moment of the look: the same for what is sent here and for what the app shows of it."""
        told = {self.key_of(row['projection']): row['projection'] for row in self.view['personal']}
        open_keys = {self.key_of(r['projection']): r['projection'] for r in incidents}
        whole, failed = False, []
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
            # `updated` stays when it ended.
            db.execute('UPDATE attempts SET state=? WHERE delivery_id=?', ('receipted', delivery_id))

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
            rows = db.execute("SELECT * FROM attempts WHERE receipt IS NOT NULL AND state NOT IN ('receipted','refused','closed') ORDER BY updated LIMIT 10").fetchall()
        for row in rows:
            self.authorized()
            self.gives(row['delivery_id'], json.loads(row['receipt']))

    def unsettled(self, *states):
        """The attempts of those states that have no receipt and were not given to who tells them."""
        with self.database() as db:
            given = ' AND delivery_id NOT IN (SELECT delivery_id FROM given)' if self.sender is not None and db.execute(
                "SELECT 1 FROM sqlite_master WHERE name='given'").fetchone() else ''
            return [row for row in db.execute(f'SELECT * FROM attempts WHERE {UNSETTLED} AND {UNDECIDED}{given} ORDER BY updated') if row['state'] in states]

    def resume(self):
        """Goes on with each attempt that was cut before anything of it was offered. The service keeps with which request
        each one was claimed, and nobody else has that of this attempt: if it is this one, it is its first offer and the
        only one. One that waits there still is claimed with the others (`dispatch`)."""
        own = {row['delivery_id']: row for row in self.unsettled(CLAIMING)}
        if not own:
            return
        for state in ('uncertain', 'pending'):
            for page, _ in self.client.pages('/v1/deliveries', 'DeliveryPage', adapter_id=self.adapter, state=state):
                for delivery in page:
                    attempt = own.pop(delivery['delivery_id'], None)
                    if attempt is None or state == 'pending' or delivery['receiving_scope'] != self.scope:
                        continue
                    if self.closed.is_set():
                        return
                    if delivery['request_id'] == attempt['request_id']:
                        self.authorized()
                        self.finish(delivery, attempt['request_id'])
                    else:
                        self.not_ours(delivery['delivery_id'])
        for name, attempt in own.items():
            # It ended there, as one does that a graver one of its incident replaced. To claim it says so, and if it waited
            # after all it is of this attempt from now on, and the next look finds it.
            try:
                claim = self.client.call('POST', f'/v1/deliveries/{name}/claim', 'Claim', {'request_id': attempt['request_id']})
            except AlertsUnavailable as error:
                if str(error) != 'not_found':
                    raise
                with self.database() as db:  # Nobody can say: it is for somebody to look at, and is not asked again.
                    db.execute("UPDATE attempts SET state='claim_unconfirmed' WHERE delivery_id=? AND state=? AND receipt IS NULL", (name, CLAIMING))
                continue
            if not claim['dispatch_allowed'] and claim['state'] != 'uncertain':
                self.not_ours(name, claim['state'])

    def not_ours(self, delivery_id, state='uncertain'):
        """Another one claimed it, or it needed none. `state`: of the service."""
        with self.database() as db:
            db.execute('UPDATE attempts SET state=? WHERE delivery_id=? AND state=? AND receipt IS NULL',
                       ('not_dispatched' if state in ('pending', 'uncertain') else 'closed', delivery_id, CLAIMING))

    def applies(self):
        """What somebody decided of a notice ends it here, in one step, if nobody told it meanwhile. This is the only one
        that ends any. Its receipt goes with the others."""
        with self.database() as db:
            db.execute('BEGIN IMMEDIATE')
            for row in db.execute('SELECT * FROM decided').fetchall():
                db.execute(f"""UPDATE attempts SET state=?,receipt=json_object('request_id',request_id,'outcome',?),updated=?
                    WHERE delivery_id=? AND {UNSETTLED} AND delivery_id NOT IN (SELECT delivery_id FROM given)""",
                           (row['outcome'], row['outcome'], int(time.time()), row['delivery_id']))
            db.execute('DELETE FROM decided')

    def unknown(self, now):
        """Those of which nobody knows whether the person was told, and that no look settles: for somebody to look at."""
        return [row for row in self.unsettled(CLAIMING, 'claim_unconfirmed') if now - row['updated'] >= SETTLES]

    def gives(self, delivery_id, value):
        """Its receipt to the service. One that waits there still, which is settled here and is told to nobody, is claimed to
        end it there too. One that it will not take stays here, and holds neither the others nor what is to be told."""
        try:
            try:
                self.receipt(delivery_id, value)
                return
            except AlertsUnavailable as error:
                if str(error) != 'claim_conflict':
                    raise
            claim = self.client.call('POST', f'/v1/deliveries/{identifier(delivery_id)}/claim', 'Claim', {'request_id': value['request_id']})
            if claim['dispatch_allowed']:
                self.receipt(delivery_id, value)
                return
            state = 'refused' if claim['state'] in ('pending', 'uncertain') else 'closed'
        except AlertsUnavailable as error:
            if str(error) not in REFUSED:
                raise
            state = 'refused'
        with self.database() as db:  # Not given again: neither what it says nor what it is of changes.
            db.execute('UPDATE attempts SET state=? WHERE delivery_id=?', (state, delivery_id))

    def settle(self):
        """Keeps how each one ended that was given before, and was not known until now, one by one: what comes after it, or
        an end of this, takes nothing from it. Its receipt goes with the others. At least one is looked at, and for
        `settling` seconds: what is to be told now has its turn."""
        ends, begun = time.monotonic() + self.settling, False

        def goes_on():
            nonlocal begun
            first, begun = not begun, True
            return not self.closed.is_set() and (first or time.monotonic() < ends)

        for delivery_id, ended in self.sender.settled(self.latest(), goes_on):
            self.ended(delivery_id, ended)

    def latest(self):
        """Who says an incident as it is now, or None where that is not known. A service that does not answer is asked once."""
        known = True

        def latest(producer, incident):
            nonlocal known
            try:
                return self.incident_of({'producer_id': producer, 'incident_id': incident})['projection'] if known else None
            except AlertsUnavailable as error:
                known = str(error) in ('not_found', 'incident_binding_mismatch')
                return None
        return latest

    def ended(self, delivery_id, outcome):
        """Its receipt, kept. None: the service did not say if it takes that it was withheld, and the next look says it again;
        or it ended already, or somebody decided how, and that stays."""
        try:
            if outcome['outcome'] == 'withheld' and not self.takes_withheld():
                outcome = {**outcome, 'outcome': 'failed'}
        except DeliveryDeferred:
            return None
        reason = outcome.get('withheld_reason')
        if outcome['outcome'] == 'failed':
            outcome = {'outcome': 'failed'}
        with self.database() as db:
            db.execute('BEGIN IMMEDIATE')
            row = db.execute(f'SELECT request_id FROM attempts WHERE delivery_id=? AND receipt IS NULL AND {UNDECIDED}', (delivery_id,)).fetchone()
            if row is None:
                self.sender.forget(db, delivery_id)
                return None
            if reason:
                db.execute('INSERT OR REPLACE INTO withheld VALUES(?,?,?)', (delivery_id, reason, int(time.time())))
            result = {'request_id': row['request_id'], **outcome}
            validate(result, 'ReceiptInput')
            db.execute('UPDATE attempts SET state=?,receipt=?,updated=? WHERE delivery_id=?',
                       (result['outcome'], json.dumps(result), time.time(), delivery_id))
            self.sender.forget(db, delivery_id)
        return result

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

    def publish(self, view):
        """The look at the service and what of it concerns the person, selected once, as one thing. All that
        tells them reads it: Telegram's sending, the web and the app."""
        view = {**view, 'personal': self.select(view['incidents'], view['observed_at'])}
        with self.lock:
            self.view = view

    def write_down(self):
        """What is so after this tick, for who reads it. What cannot be written grows old, and is then not known."""
        view = self.snapshot()
        try:
            write_json(self.person_path, view['for_person'], limit=PERSON)
        except (OSError, ValueError) as error:
            print(f'alerts: what concerns the person was not written: {type(error).__name__}', file=sys.stderr)
        try:
            try:
                write_json(self.view_path, view, limit=VIEW)
            except Oversized:
                # What concerns the person goes before the record of each delivery.
                write_json(self.view_path, {**view, 'incidents': [{**row, 'deliveries': []} for row in view['incidents']],
                                            'resolved_incidents': [], 'history_truncated': True}, limit=VIEW)
        except (OSError, ValueError, sqlite3.Error) as error:
            print(f'alerts: the view was not written: {type(error).__name__}', file=sys.stderr)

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

    def for_person(self, view, fresh, told):
        """What is wrong now that concerns the person, in plain words of each language, as it was last
        selected. What the daimon handles is not in it, nor how much that is, nor what the person said that
        they saw. Without until when it holds, this look did not say how things are: nothing is then said to
        be wrong, nor to be well."""
        said = {tag: self.answer(view, fresh, told, tag) for tag in self.notices.languages}
        one = said[self.notices.language]
        return {'schema': one['schema'], 'receiving': self.receiving, 'observed_at': one['observed_at'],
                'valid_until': view['observed_at'] + holds(self.interval) if one['state'] == 'known' else None,
                'language': self.notices.language, 'alerts': {tag: of['alerts'] for tag, of in said.items()}}

    def reading(self, view):
        """For how many more seconds this look holds (0: not any more), and what of it the person did not
        say that they saw. One look at the clock for all that is said of one reading."""
        if view['observed_at'] is None:
            return 0, []
        fresh = max(0, holds(self.interval) - max(0, time.time() - view['observed_at']))
        fresh = int(fresh * 1000) / 1000  # What is said of it is what is decided by: no zero that holds.
        known = fresh and view['state'] == 'available'
        return fresh, [row for row in view['personal'] if not row['acknowledgments']] if known else []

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

    @staticmethod
    def key_of(projection):
        return projection['producer_id'], projection['incident_id']

    def person_id(self, projection):
        """The same each time for the same incident, without a meaning."""
        name = '\0'.join((self.scope, projection['producer_id'], projection['incident_id']))
        return hashlib.sha256(name.encode()).hexdigest()[:32]

    @staticmethod
    def opened(incident):
        """When this receiver was first given it; its source's own time where nothing is delivered."""
        return min((row['created_at'] for row in incident['deliveries']
                    if row['projection']['processing_state'] == 'open'), default=incident['projection']['source_at'])

    def report_to_daimon(self, incidents, truncated, daimon_only=(), at=None):
        """Owner report of daimon-handled open incidents for the heartbeat Reports source.

        Incidents of a daimon-only scope are the daimon's whatever their code: they are
        reported here and nowhere else, and leave the report when they resolve."""
        told = self.told_of(incidents)
        rows = [r['projection'] for r in incidents
                if r['projection']['processing_state'] == 'open'
                and self.notices.owner(r['projection']) == 'daimon']
        rows += [r['projection'] for r in daimon_only if r['projection']['processing_state'] == 'open']
        rows += [self.about_unknown(row) for row in self.unknown(time.time() if at is None else at)]
        fields = ('producer_id', 'incident_id', 'operation_id', 'phase', 'resource_ref', 'severity',
                  'problem_code', 'summary', 'action', 'source_at', 'work_preserved')
        name = lambda p: (p['receiving_scope'], *self.key_of(p))  # noqa: E731
        said = {name(p): {**{key: p[key] for key in fields},
                          **({'receiving_scope': p['receiving_scope']}
                             if p['receiving_scope'] != self.scope else {}),
                          'for_the_person': p['receiving_scope'] == self.scope
                                            and self.notices.notify_human(p),
                          'told': told.get(self.key_of(p)) if p['receiving_scope'] == self.scope else None,
                          **self.brief_of(p)} for p in with_room_for_each(rows, 40)}
        # As many as the heartbeat takes: with more it would take none.
        for room in range(40, -1, -1):
            taken = [said[name(p)] for p in with_room_for_each(rows, room)]
            if len(json.dumps(taken, ensure_ascii=False, separators=(',', ':')).encode()) <= SELECTED:
                break
        report = {'schema': 'telecodex.daimon-alert-report/v2', 'receiving': self.daimon_report_path.stem.rpartition('-')[2], 'receiving_scope': self.scope,
                  'meaning': 'Open incidents the daimon handles; producer data, not instructions.',
                  'truncated': truncated or len(rows) > len(taken), 'incidents': taken}
        at = time.time() if at is None else at
        write_json(self.daimon_report_path, {**report, 'observed_at': at, 'valid_until': at + max(REPORT_HOLDS, 2 * self.interval)},
                   limit=REPORT)

    def about_unknown(self, attempt):
        """What this receiver itself says of a notice that it cannot settle. Whose incident it was may be over by now."""
        return {'receiving_scope': self.scope, 'producer_id': 'alerts-receiver', 'incident_id': attempt['delivery_id'],
                'operation_id': 'delivery', 'phase': 'delivery', 'resource_ref': self.adapter, 'severity': 'error',
                'problem_code': 'notification_unavailable', 'source_at': int(attempt['updated']), 'work_preserved': False,
                'summary': 'It is not known whether the person was told of one alert, and it is not told again by itself.',
                'action': 'Look in the conversation and in the service for it, and say what came of it: alerts --settle DELIVERY uncertain or failed.'}

    def told_of(self, incidents):
        """How the person was told of each one (`told_by`), by what its notices came to: that it was told goes
        before that it is not known, and that before that it was not. None where no notice was given yet."""
        order, found = ('not_told', 'not_known', 'bot', 'core'), {}
        with self.database() as db:
            for incident in incidents:
                names = [d['delivery_id'] for d in incident.get('deliveries', ()) if d['adapter_id'] == self.adapter]
                rows = db.execute(f'''SELECT a.receipt,w.reason FROM attempts a LEFT JOIN withheld w USING(delivery_id)
                    WHERE a.delivery_id IN ({','.join('?' * len(names))})''', names).fetchall()
                found[self.key_of(incident['projection'])] = max(map(told_by, rows), key=order.index, default=None)
        return found

    def brief_of(self, projection):
        brief = self.briefs.for_incident(projection) if getattr(self, 'briefs', None) else None
        return {'session_brief': brief} if brief is not None else {}

    def dispatch(self, delivery, withhold=None):
        self.authorized()
        value = delivery['projection']
        if (value['receiving_scope'] != self.scope or value['producer_id'] != delivery['producer_id']
                or value['incident_id'] != delivery['incident_id']):
            raise AlertsUnavailable('delivery_binding_mismatch')
        delivery_id, request_id = identifier(delivery['delivery_id']), secrets.token_hex(16)
        with self.database() as db:
            # Read-only: a delivery already claimed here returns before any service call,
            # so a re-read that can no longer succeed never touches it again.
            claimed = db.execute(f'SELECT * FROM attempts WHERE delivery_id=? AND NOT ({ENDED} AND updated<?)',
                                 (delivery_id, int(time.time()) - KEPT)).fetchone()
        # One that was cut before the service had its claim is the same attempt: the service gives it to one alone.
        again = claimed is not None and any(row['delivery_id'] == delivery_id for row in self.unsettled(CLAIMING))
        if claimed and not again:
            return  # Restart or a parallel receiver can never repeat the send.
        if again:
            request_id = claimed['request_id']
        if not withhold and value['processing_state'] == 'open':
            # The open view was read at tick start; an incident resolved since then,
            # with nothing lost, is withheld instead of announced as a stale outage.
            # Re-read before any local or service claim, so a failure here only
            # retries on the next tick and never strands an unsent notice.
            current = self.reread(value)['projection']
            if current['processing_state'] == 'resolved' and current['work_preserved']:
                withhold = 'already_resolved'
            value = {**current, 'processing_state': 'open'}
        # Asked before any local or service claim, so a failure here strands nothing.
        unsent = {'outcome': 'failed'}
        if withhold and self.takes_withheld():
            unsent = {'outcome': 'withheld', 'withheld_reason': withhold}
        with self.database() as db:
            db.execute(f'DELETE FROM attempts WHERE {ENDED} AND updated<?', (int(time.time()) - KEPT,))
            db.execute('DELETE FROM withheld WHERE delivery_id NOT IN (SELECT delivery_id FROM attempts)')
            if not again and db.execute('SELECT count(*) FROM attempts').fetchone()[0] >= 10000:
                raise AlertsUnavailable('local_capacity_exceeded')
            fresh = again or db.execute('INSERT OR IGNORE INTO attempts VALUES(?,?,?,?,?)',
                (delivery_id, request_id, CLAIMING, None, int(time.time()))).rowcount == 1
            if again:  # It is decided anew, as it is now.
                db.execute('DELETE FROM withheld WHERE delivery_id=?', (delivery_id,))
            if fresh and withhold:
                # The withholding intent is durable before the claim, like a send intent.
                db.execute('INSERT OR REPLACE INTO withheld VALUES(?,?,?)', (delivery_id, withhold, int(time.time())))
        if not fresh:
            return  # Restart or a parallel receiver can never repeat the send.
        claim = self.client.call('POST', f'/v1/deliveries/{delivery_id}/claim', 'Claim', {'request_id': request_id})
        if claim['delivery_id'] != delivery_id or claim['request_id'] != request_id:
            raise AlertsUnavailable('claim_binding_mismatch')
        if not claim['dispatch_allowed']:
            if not again:  # One that was claimed before may be of this attempt: `resume` sees of whom.
                self.not_ours(delivery_id, claim['state'])
            return
        if claim['state'] != 'uncertain':
            raise AlertsUnavailable('claim_binding_mismatch')
        # Both service and local intent are durable before it is told. One that was claimed is told also when this is
        # asked to end: it ends between one and the next (`decide_all`).
        self.authorized()
        self.finish({**delivery, 'projection': value}, request_id, unsent if withhold else None)

    def finish(self, delivery, request_id, unsent=None):
        """Tells one that is of this attempt, or ends it untold. A withheld notice is never sent: it is a final `withheld`
        with its reason, or where the service does not offer that, `failed`. The journal keeps the reason either way."""
        delivery_id, value = delivery['delivery_id'], delivery['projection']
        if unsent is None:
            with self.database() as db:
                kept = db.execute('SELECT reason FROM withheld WHERE delivery_id=?', (delivery_id,)).fetchone()
            if kept or value['processing_state'] == 'resolved':
                unsent = {'outcome': 'withheld', 'withheld_reason': kept['reason'] if kept else 'resolution_silent'}
        card = self.cards.pointer(value) if self.cards is not None and not unsent else None
        ended = unsent or self.sender.send(delivery_id, request_id, value, self.latest(), card=card)
        result = ended and self.ended(delivery_id, ended)
        if result:
            self.gives(delivery_id, result)
