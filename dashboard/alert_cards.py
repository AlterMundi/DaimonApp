"""One Questbook card per human-actionable incident, in its responsible human's Questbook.

The responsibility map is data: an owner-local JSON file names the paired human,
each human's Questbook lane and language, and which producer/resource belongs to
which human (pool seat owners, host owners); anything unmapped belongs to the
paired human. A card is written only through the existing Questbook API, the
Holodeck own-native world port, which rechecks this being's current access to the
selected project on every operation. A human without a configured lane, or whose
Questbook refuses this being, gets no card: nothing is redirected to another
human's Questbook and no audience is widened.

Card text is the plain lexicon wording in that human's language. Producer
summaries, actions, identifiers and codes never enter it; the incident link is
the deterministic card UUID kept in the private delivery journal.
"""
import json
from pathlib import Path
import re
import socket
import stat
import time
import uuid

from .alert_notice import load as load_notices

SCHEMA = 'telecodex.alert-responsibility/v1'
HUMAN_REF = re.compile(r'(?:human:[A-Za-z0-9:._/-]{1,240}|dm:being:v1:[A-Za-z0-9_-]{43})')
UUID = re.compile(r'[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}')
# Card IDs derive from the incident, so a lost reply or a restart can never open a second card.
CARD_NAMESPACE = uuid.UUID('6f0f3c52-3f43-4f3e-9a55-2c1d8a7e4b19')
RETRY_SECONDS = 300
MAX_RESPONSE = 131072


class CardsUnavailable(Exception):
    """Safe codes only."""


class Responsibility:
    def __init__(self, data):
        if (not isinstance(data, dict) or data.get('schema') != SCHEMA
                or set(data) - {'schema', '_comment', 'paired_human', 'humans', 'resources'}):
            raise ValueError('Invalid alert responsibility map')
        self.paired = data.get('paired_human')
        humans, resources = data.get('humans', {}), data.get('resources', [])
        if (not isinstance(self.paired, str) or not HUMAN_REF.fullmatch(self.paired)
                or not isinstance(humans, dict) or not isinstance(resources, list) or len(resources) > 500):
            raise ValueError('Invalid alert responsibility map')
        self.humans = {}
        for ref, entry in humans.items():
            if (not HUMAN_REF.fullmatch(ref) or not isinstance(entry, dict)
                    or set(entry) - {'language', 'questbook'}
                    or ('language' in entry and not isinstance(entry['language'], str))):
                raise ValueError('Invalid responsible human entry')
            lane = entry.get('questbook')
            if lane is not None and (not isinstance(lane, dict) or set(lane) != {'socket', 'project'}
                    or not isinstance(lane['socket'], str) or not Path(lane['socket']).is_absolute()
                    or not isinstance(lane['project'], str) or not UUID.fullmatch(lane['project'])):
                raise ValueError('Invalid responsible human Questbook lane')
            self.humans[ref] = entry
        self.rules = []
        for rule in resources:
            if (not isinstance(rule, dict) or set(rule) - {'producer', 'resource', 'human', 'record'}
                    or not ({'producer', 'resource'} & set(rule))
                    or not isinstance(rule.get('human'), str) or not HUMAN_REF.fullmatch(rule['human'])
                    or not isinstance(rule.get('record', ''), str)):
                raise ValueError('Invalid responsibility rule')
            self.rules.append((re.compile(rule.get('producer', '')), re.compile(rule.get('resource', '')),
                               rule['human']))

    def responsible(self, projection):
        """The first rule matching producer and resource names the human; otherwise the paired human."""
        for producer, resource, human in self.rules:
            if producer.search(projection['producer_id']) and resource.search(projection['resource_ref']):
                return human
        return self.paired

    def lane(self, human):
        return self.humans.get(human, {}).get('questbook')

    def language(self, human):
        return self.humans.get(human, {}).get('language')


def load_responsibility(path):
    path = Path(path)
    info = path.lstat()
    if not stat.S_ISREG(info.st_mode):
        raise ValueError('Unsafe alert responsibility map')
    return Responsibility(json.loads(path.read_text(encoding='utf-8')))


class Questbook:
    """The calling being's own-native Holodeck world port for one Questbook project."""
    def __init__(self, lane):
        self.socket_path, self.project = lane['socket'], lane['project']

    def call(self, args):
        raw = json.dumps({'ownNative': True, 'operation': 'questbook',
                          'args': {**args, 'project': self.project}}, separators=(',', ':')).encode() + b'\n'
        try:
            if not stat.S_ISSOCK(Path(self.socket_path).lstat().st_mode):
                raise CardsUnavailable('questbook_unavailable')
            with socket.socket(socket.AF_UNIX) as stream:
                stream.settimeout(10)
                stream.connect(self.socket_path)
                stream.sendall(raw)
                reply = bytearray()
                while b'\n' not in reply:
                    chunk = stream.recv(4096)
                    if not chunk or len(reply) + len(chunk) > MAX_RESPONSE:
                        raise CardsUnavailable('questbook_unconfirmed')
                    reply.extend(chunk)
            value = json.loads(reply.split(b'\n', 1)[0])
        except (OSError, ValueError):
            raise CardsUnavailable('questbook_unconfirmed') from None
        if not isinstance(value, dict) or type(value.get('ok')) is not bool:
            raise CardsUnavailable('questbook_unconfirmed')
        return value


def card_id(scope, producer, incident, human):
    return str(uuid.uuid5(CARD_NAMESPACE, json.dumps([scope, producer, incident, human])))


class Cards:
    """Journal states: waiting, unrouted or refused (no card yet); open; completed (the human
    marked it done while the incident is still open); closed. A pending command is the one
    in flight; it is retried exactly until the Questbook confirms or refuses it."""

    def __init__(self, database, responsibility, scope, grace, paired_notices, questbook=Questbook):
        self.database, self.map, self.scope, self.grace = database, responsibility, scope, grace
        self.paired_notices, self.questbook = paired_notices, questbook
        with self.database() as db:
            db.execute('''CREATE TABLE IF NOT EXISTS cards(producer_id TEXT NOT NULL,incident_id TEXT NOT NULL,
                human_ref TEXT NOT NULL,project TEXT,card TEXT NOT NULL,state TEXT NOT NULL,
                revision INTEGER NOT NULL DEFAULT 0,title TEXT,pending TEXT,first_seen INTEGER NOT NULL,
                retry_at INTEGER NOT NULL DEFAULT 0,updated INTEGER NOT NULL,
                PRIMARY KEY(producer_id,incident_id))''')

    def notices(self, human):
        if human == self.map.paired:
            return self.paired_notices
        return load_notices(self.map.language(human))

    def rows(self):
        with self.database() as db:
            return {(r['producer_id'], r['incident_id']): dict(r) for r in db.execute('SELECT * FROM cards')}

    def save(self, row, **changes):
        row.update(changes, updated=int(time.time()))
        with self.database() as db:
            db.execute('INSERT OR REPLACE INTO cards VALUES(?,?,?,?,?,?,?,?,?,?,?,?)',
                (row['producer_id'], row['incident_id'], row['human_ref'], row['project'], row['card'],
                 row['state'], row['revision'], row['title'], row['pending'], row['first_seen'],
                 row['retry_at'], row['updated']))

    def pointer(self, projection):
        """'own' or 'other' once a confirmed card carries this open incident's details."""
        with self.database() as db:
            row = db.execute('SELECT human_ref,state FROM cards WHERE producer_id=? AND incident_id=?',
                             (projection['producer_id'], projection['incident_id'])).fetchone()
        if row is None or row['state'] not in ('open', 'completed'):
            return None
        return 'own' if row['human_ref'] == self.map.paired else 'other'

    def snapshot(self):
        with self.database() as db:
            return [{'producer_id': r['producer_id'], 'incident_id': r['incident_id'], 'state': r['state'],
                     'responsible': 'paired' if r['human_ref'] == self.map.paired else 'other'}
                    for r in db.execute('SELECT * FROM cards ORDER BY updated DESC LIMIT 20')]

    def reconcile(self, incidents, lookup, human_class, now=None):
        """incidents: open Incident records of this scope; lookup(producer, incident) reads one,
        returning None when the service no longer has it."""
        now = int(now if now is not None else time.time())
        rows = self.rows()
        current = set()
        for record in incidents:
            value = record['projection']
            if value['processing_state'] != 'open' or not human_class(value):
                continue
            key = (value['producer_id'], value['incident_id'])
            current.add(key)
            # The service keeps each open notice's creation time; the first local sighting covers the rest.
            opened = min([now] + [d['created_at'] for d in record.get('deliveries', [])
                                  if d['projection']['processing_state'] == 'open'])
            row = rows.get(key)
            if row is None:
                human = self.map.responsible(value)
                row = {'producer_id': key[0], 'incident_id': key[1], 'human_ref': human, 'project': None,
                       'card': card_id(self.scope, *key, human), 'state': 'waiting', 'revision': 0,
                       'title': None, 'pending': None, 'first_seen': opened, 'retry_at': 0, 'updated': now}
                self.save(row)
            elif opened < row['first_seen']:
                self.save(row, first_seen=opened)
            self.advance(row, value, now)
        for key, row in rows.items():
            if key in current or (row['state'] == 'closed' and row['pending'] is None):
                continue
            incident = lookup(*key)
            if (incident is not None and incident['projection']['processing_state'] == 'open'
                    and human_class(incident['projection'])):
                continue  # Beyond a truncated open view; it still needs its card.
            self.close(row, now)

    def lane_of(self, row):
        lane = self.map.lane(row['human_ref'])
        if lane is None or row['project'] not in (None, lane['project']):
            # A card stays in its original Questbook; it is never moved to another audience.
            return None
        return self.questbook(lane), lane['project']

    def advance(self, row, value, now):
        if row['pending']:
            return self.submit(row, None, now)
        if row['state'] == 'closed':
            # The same incident opened again after its card was closed.
            self.save(row, state='waiting' if row['project'] is None else 'reopening')
        if now - row['first_seen'] < self.grace or now < row['retry_at']:
            return
        title, description = self.notices(row['human_ref']).card(value)
        if row['state'] in ('waiting', 'unrouted', 'refused'):
            self.submit(row, {'type': 'create_issue', 'title': title, 'description': description}, now)
        elif row['state'] == 'reopening':
            self.submit(row, {'type': 'set_status', 'status': 'open'}, now)
        elif row['state'] == 'open' and row['title'] != title:
            self.submit(row, {'type': 'edit_title', 'title': title}, now)

    def close(self, row, now):
        if row['pending']:
            return self.submit(row, None, now)  # Settle the command in flight first.
        lane = self.lane_of(row)
        if row['project'] is None or lane is None:
            return self.save(row, state='closed')
        card = self.read(lane[0], row)
        if card is False:
            return
        if card is None or card['status'] == 'done':
            # Already completed by the human, or never written: nothing left to close.
            return self.save(row, state='closed', revision=card['revision'] if card else row['revision'])
        self.save(row, revision=card['revision'])
        self.submit(row, {'type': 'set_status', 'status': 'done'}, now)

    def read(self, questbook, row):
        """The current card, None when absent, False when unconfirmed or refused."""
        try:
            reply = questbook.call({'type': 'read', 'card': row['card']})
        except CardsUnavailable:
            return False
        card = reply.get('result') if reply['ok'] else False
        if card and (not isinstance(card, dict) or card.get('id') != row['card']):
            raise CardsUnavailable('card_binding_mismatch')
        return card

    def adopt(self, row, card):
        if card is None:
            return self.save(row, state='waiting', pending=None)
        return self.save(row, state='completed' if card['status'] == 'done' else 'open', pending=None,
                         revision=card['revision'], title=card['title'])

    def submit(self, row, action, now):
        lane = self.lane_of(row)
        if lane is None:
            return self.save(row, pending=None, state='unrouted' if row['project'] is None else row['state'])
        questbook, project = lane
        if row['pending']:
            command = json.loads(row['pending'])  # The exact original; the writer returns its event.
        else:
            create = action['type'] == 'create_issue'
            command = {'operation': str(uuid.uuid4()), 'card': row['card'],
                       'expected_revision': 0 if create else row['revision'], 'action': action}
            # The intent is durable before the Questbook sees it.
            self.save(row, pending=json.dumps(command), project=project)
        action = command['action']
        create = action['type'] == 'create_issue'
        try:
            reply = questbook.call({'type': 'apply', 'command': command})
        except CardsUnavailable:
            return  # Unconfirmed: the same operation is retried, never a new one.
        result = reply.get('result') if reply['ok'] else None
        status = result.get('status') if isinstance(result, dict) else None
        if status in ('applied', 'retained'):
            card = result['event']['card']
            if card['id'] != row['card'] or card['project'] != project:
                raise CardsUnavailable('card_binding_mismatch')
            done = action == {'type': 'set_status', 'status': 'done'}
            return self.save(row, state='closed' if done else 'open', pending=None,
                             revision=card['revision'], title=card['title'], retry_at=0)
        code = reply.get('code')
        if status == 'conflict' or code == 'exists':
            # Not applied: adopt the card as it is now; the next tick decides again.
            card = self.read(questbook, row)
            if card is False:
                return self.save(row, pending=None, retry_at=now + RETRY_SECONDS)
            if action == {'type': 'set_status', 'status': 'open'} and card and card['status'] == 'done':
                return self.save(row, pending=None, revision=card['revision'])
            return self.adopt(row, card)
        if code == 'missing' and not create:
            return self.save(row, state='closed', pending=None)
        # Refused (this being may not write that human's Questbook now) or invalid:
        # nothing is routed elsewhere; the next attempt waits.
        self.save(row, pending=None, retry_at=now + RETRY_SECONDS,
                  state='refused' if create and code == 'access' else row['state'])
