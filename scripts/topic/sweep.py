"""The sweep: the Topics that sleep move to the new core asleep, with nobody writing, so that nothing is left in the old engine (SabioFable, 2026-12-30).
It is a third thing that begins a move, beside a message and a commission, and the move is the same one (move_topic.py). Off until an operator starts it.

  open_topic.py sweep start    begins it, or goes on with it: a class that it left is tried again. Refused with the old engine on, or with less
                               ports than one for each that is left and SPARE more
  open_topic.py sweep stop     the move under way ends, and no other begins
  open_topic.py sweep status   counts, and no name: it can be told outside this machine
  open_topic.py sweep report   the whole of it, in a file of the owner only (its path is printed): what each one is, the old commissions by Topic, what
                               its person is owed. It has words of the conversations

  moves.text                   optional: {CHAT:THREAD: why}, the ones that stay as text by a decision. So do those of `goes_on` of the gateway.toml. The general and the arbiters are never moved here:
                               each needs its name here or in `moves.allow` (it moves by its own step), and the sweep is not over before

It starts no turn and says nothing to a person. Each Topic of the old engine ends in one of two ways: `asleep`, moved, with its entry closed until something
comes, or `text`, with a reason of TEXT. Until then it is `not_yet`, with a reason of WAITS, and the sweep is not over.

First what was asked of it before the sweep began, by the state that both stores keep of each (`commissions`). One of our own Topics that nobody
finished is closed as not done, with the one REASON, on both sides and with nobody told; one that was done, and whose answer was received, is only
closed. One that another being asked, one whose asker still waits or is still to be told something, and one of which this cannot be told, are not touched, and hold
their Topic. A reminder is of the commission that it is about: both hold, close and count as one. The words of each are written down before it is closed, as
`intended`, and only once both stores say that it is closed it is `closed`: the seed, the counts and the report have those alone (`closes`).

Then it moves, when nobody waits for an opening: one at a time. A move that fails leaves it as it was, stops its class here (messages still open
the others) and is in the report, and nobody is woken. One that is cut is ended by the next tick and tried once more. What comes during the move, or months
later, opens it like any other, and that is the scenario of its class.

What it asked of others and nobody told it goes in its seed (`begin_asleep`, crates/daimon-engine-flag/src/store.rs), but what it took back before.

One that its person stopped keeps that Stop, and what waits with it goes along. The ones of `moves.stay` move closed: as after a Stop, nothing runs in them until their person sends /resume, and at what they write from then on they read that."""
import contextlib
import datetime
import json
import pathlib
import sqlite3
import sys
import time

import move_topic

sys.path.append(str(pathlib.Path(__file__).resolve().parent.parent))
import continuity_close  # noqa: E402

SPARE = 20  # ports of new Topics that the sweep leaves free
LEASE = 180  # seconds until the mover takes a move that began, as in the Gateway
AGAIN = 600  # seconds until one that could not begin is tried again
SHOWN = 6000  # characters of the old commissions in the seed: the file has all of them
REASON = ('Old request: it was asked before the old engine was switched off, and it was not carried out. If it had started, how it ended is not known. '
          'It is closed, and nobody will do it: ask again if it is still needed.')
TEXT = {'history': 'its history cannot be handed over whole', 'lacks': 'it uses something that the new core does not have', 'goal': 'a goal that only a turn takes off',
        'long': 'its history is too long to move in one step', 'by_hand': 'somebody prepared an entry for it by hand', 'by_word': 'it was decided so', 'goes_on': 'it goes on in another conversation'}
WAITS = {'by_word': 'nobody said yet whether it moves or stays as text', 'by_its_step': 'it moves by its own step, not here', 'only': 'it is not in moves.only',
         'commission': 'a commission of before holds it', 'opens': 'somebody waits for it: it opens as always', 'class': 'its class failed, and waits for `sweep start` or class-go',
         'measure': 'it was not measured yet', 'runs': 'something of it still runs or waits', 'room': 'the machine has no room', 'host': 'something of this host is not ready',
         'moves': 'its move is half way, and the next ticks end it', 'failed': 'it could not be measured or begun', 'turn': 'its turn did not come yet'}
OPEN = 'open'  # of a consultation in the core of whoever asked, and of a commission in the ledger
ENDED = ('moved', 'aborted')  # a record in any other state is of a move that goes on, or that a cut left half way
SWEPT = 'swept'  # what the ledger, as the receipt of its last word, and the old engine say of one that the sweep closed


def when(ms):
    return datetime.datetime.fromtimestamp(ms / 1000, datetime.UTC).strftime('%Y-%m-%d %H:%M UTC') if ms else 'with no date'


def millis(at):
    try:
        return int(datetime.datetime.fromisoformat(at).timestamp() * 1000)
    except (TypeError, ValueError):
        return 0


class Sweep:
    def __init__(self, host, tools, moves=None):
        self.host, self.t = host, tools
        self.moves = moves or move_topic.Moves(host, tools)
        self.path, self.work = tools.STATE / 'daimon-open-topic/sweep.json', tools.STATE / 'daimon-open-topic/sweep'
        self.kept = json.loads(self.path.read_text()) if self.path.exists() else {'on': False, 'started': None, 'halted': {}, 'refused': {}, 'counted': [], 'waits': []}
        self.old, self.flag = host.conf['old_store'], host.flag[1]

    def keep(self):
        self.t.private(self.path, json.dumps(self.kept, indent=1) + '\n')

    # ---- what was asked of it before -------------------------------------

    def commissions(self, key):
        """What is still open of what others asked of this Topic before the sweep began, as either store keeps it, the oldest first. `as`: `undone`, `done`, or None,
        which nothing here closes, with `holds`: why. A thing that is not known is never one of the first two."""
        chat, thread = key.split(':')
        found = {}
        for id, by, at, content, instruction, author in self.host.read(
                self.flag, "SELECT id, requester, created_at, content, instruction, author FROM obligations WHERE state = 'open' AND executor = ?", key):
            found[id] = {'id': id, 'by': by, 'at': at, 'instruction': instruction, 'author': json.loads(author), 'text': json.loads(content or '{}').get('text'), 'ledger': True}
        for id, *by, instruction, doc, at in self.host.read(
                self.old, "SELECT r.id, r.caller_chat, r.caller_topic, i.id, i.doc, s.created_at FROM interaction_session_requests r JOIN interaction_instructions i"
                          " ON i.id = r.target_instruction LEFT JOIN interaction_sources s ON s.id = i.input_id WHERE r.phase = 'requested'"
                          " AND json_extract(i.doc, '$.target.chat_id') = ? AND json_extract(i.doc, '$.target.thread_id') = ?", int(chat), int(thread)):
            if id not in found:  # the ledger does not have it, or has it as ended
                there = self.host.read(self.flag, 'SELECT author FROM obligations WHERE id = ?', id)
                found[id] = {'id': id, 'by': ':'.join(map(str, by)), 'at': millis(at), 'instruction': instruction, 'author': json.loads(there[0][0]) if there else {'kind': 'session_request'}, 'ledger': False, 'ended': bool(there)}
            one = found[id]
            one['doc'] = json.loads(doc)
            one['text'] = one['doc'].get('text') or one.get('text')
        out = [one for one in found.values() if one['at'] < self.kept['started']]
        for one in out:
            one['of'] = f'{one["by"]} {self.number(one)}' if self.number(one) else one['id']
            one['as'], one['holds'] = self.judge(one)
            one['name'] = self.name(one['by'])
        return sorted(out, key=lambda one: one['at'])

    @staticmethod
    def number(one):
        """What the core of whoever asked calls the commission. A reminder of it is `NUMBER~N` (crates/daimon-entry/src/ledger.rs)."""
        return (one['author'].get('consultation') or '').split('~')[0]

    def judge(self, one):
        if one['by'].startswith('matrix:') or one['author'].get('kind') != 'session_request' or one['by'].split(':')[0] != self.moves.chat:
            return None, 'another being asked it'
        said = self.host.read(self.flag, "SELECT kind, receipt FROM obligation_events WHERE obligation IN (SELECT ?1 UNION SELECT id FROM obligations WHERE ?2 <> '' AND requester = ?3"
                              " AND (json_extract(author, '$.consultation') = ?2 OR json_extract(author, '$.consultation') LIKE ?2 || '~%'))", one['id'], self.number(one), one['by'])
        if any(receipt is None for _, receipt in said):
            return None, 'whoever asked is still to be told something of it'
        if self.waits(one):
            return None, 'whoever asked still waits for it in the new core'
        if 'doc' not in one:
            return None, 'the old engine does not have it, and what became of it is not known'
        if any(kind == 'completed' and receipt != SWEPT and not receipt.startswith('suppressed:') for kind, receipt in said) or one.get('ended') and all(receipt != SWEPT for _, receipt in said):
            return 'done', None  # in the new core, which told whoever asked; or they took it back
        with contextlib.closing(sqlite3.connect(f'{pathlib.Path(self.old).as_uri()}?mode=ro', uri=True, timeout=5)) as db:
            if continuity_close.answered(db, one['instruction']):
                got = db.execute("SELECT 1 FROM interaction_sources WHERE channel = 'local-session-result' AND event_id = ?", (one['id'],)).fetchone()
                return ('done', None) if got else (None, 'it was done, and nothing says that whoever asked has the answer')
            turn = one['doc'].get('local_turn')
            if turn is not None and db.execute("SELECT 1 FROM turns WHERE id = ? AND status IN ('queued', 'running', 'observing')", (turn,)).fetchone():
                return None, 'its turn has not ended in the old engine'
        started = turn is not None or continuity_close.exposure(one['doc']) is not None or one['doc'].get('phase') in ('submitting', 'steering', 'accepted', 'uncertain')
        one['started'] = started
        return 'undone', None

    def waits(self, one):
        """Whether the core of whoever asked still has it open: closed only here, that core would remember it later, and begin a turn for it."""
        number, at = self.number(one), self.host.entries().get(one['by'])
        if not number or at is None or not (at / 'core/core.sqlite').exists():
            return bool(number) and self.host.flagged('owner', one['by'])['engine'] == 'new'  # it cannot be asked: not known
        return bool(self.host.read(at / 'core/core.sqlite', "SELECT 1 FROM docs WHERE kind = 'consultation' AND id = ? AND json_extract(body, '$.state.state') = ?", number, OPEN))

    def name(self, key):
        rows = self.host.read(self.flag, 'SELECT name FROM conversations WHERE id = ?', key)
        if not rows and key.split(':')[0] == self.moves.chat:
            rows = self.host.read(self.old, 'SELECT session_title FROM sessions WHERE chat_id = ? AND thread_id = ? AND session_title IS NOT NULL', *key.split(':'))
        return rows[0][0] if rows else None

    def settled(self, key):
        """The commissions of it that the sweep closed (`closed`) or was to close (`intended`), with the words of each."""
        path = self.work / f'{key.split(":")[1]}.json'
        return json.loads(path.read_text()) if path.exists() else {'conversation': key, 'commissions': []}

    def writes(self, kept):
        self.work.mkdir(mode=0o700, parents=True, exist_ok=True)
        self.t.private(self.work / f'{kept["conversation"].split(":")[1]}.json', json.dumps(kept, indent=1, ensure_ascii=False) + '\n')

    def closes(self, key):
        """Which of the intended ones are closed, by what both stores say. One that the ledger closed for the sweep, and whose other half a cut left open, is ended
        here, whoever has the Topic now. One that it did not close stays intended, and nobody is told of it."""
        kept, before = self.settled(key), 0
        for one in [one for one in kept['commissions'] if one['state'] == 'intended']:
            before += 1
            there = self.host.read(self.flag, 'SELECT state, EXISTS(SELECT 1 FROM obligation_events WHERE obligation = o.id AND receipt = ?) FROM obligations o WHERE id = ?', SWEPT, one['id'])
            if there and not (there[0][1] if one['as'] == 'undone' else there[0][0] != OPEN):
                continue
            if there:
                self.ends(one)
            phase = self.host.read(self.old, f"SELECT phase, json_extract(doc, '$.{SWEPT}') FROM interaction_session_requests WHERE id = ?", one['id'])
            if phase and phase[0][0] != 'requested' and (there or phase[0][1]):
                one['state'] = 'closed'
        if before:
            self.writes(kept)

    def ends(self, one):
        """The old engine's own terminal state of a request. None of what reads it hands over one that is not `requested`."""
        with contextlib.closing(sqlite3.connect(self.old, timeout=30)) as db, db:
            db.execute(f"UPDATE interaction_session_requests SET phase = 'returned', doc = json_set(doc, '$.phase', 'returned', '$.{SWEPT}', 1) WHERE id = ? AND phase = 'requested'", (one['id'],))

    def settle(self, key):
        """Closes what was asked of it before, all or none, on both sides. Why it is held, or None: then nothing of before is open."""
        found = self.commissions(key)
        if held := [one for one in found if one['as'] is None]:
            return held[0]['holds']
        if not found:
            return None
        if self.full():  # nothing is closed of one that cannot move
            return WAITS['room']
        kept, now = self.settled(key), {one['id'] for one in found}
        kept['commissions'] = [one for one in kept['commissions'] if one['id'] not in now] + [
            {**{k: one.get(k) for k in ('id', 'of', 'by', 'name', 'at', 'as', 'started', 'text')}, 'state': 'intended'} for one in found]
        self.writes(kept)
        try:
            for one in found:
                if why := self.host.flagged('close-old', key, one['id'], self.kept['started'], *([REASON] if one['as'] == 'undone' else []))['held']:
                    return why
                if not self.host.read(self.flag, 'SELECT 1 FROM obligations WHERE id = ?', one['id']):
                    self.ends(one)  # the old engine alone has it
        finally:
            self.closes(key)
        left = len(self.commissions(key))
        return f'{left} are still open after they were closed' if left else None

    def back(self, key):
        """What it asked and its own store says that it took back, by the rule of the Gateway (src/store/session_requests.rs, reconcile_requests_on)."""
        rows = self.host.read(self.flag, "SELECT id FROM obligations WHERE requester = ? AND state = 'open'", key)
        return [id for id, in rows if self.host.read(
            self.old, "SELECT 1 FROM interaction_session_requests r WHERE id = ? AND (phase = 'withdrawn' OR phase = 'requested' AND json_extract(doc, '$.caller_native') <> 'engine:new'"
                      " AND json_extract(doc, '$.epoch') <> COALESCE((SELECT value FROM bot_state WHERE key = 'stop_admission_epoch:' || r.human_id), 'initial'))", id)]

    def seeds(self, key, at, carries=()):
        """What the seed of its move says of what the sweep closed of it, and of the answers that the move `carries`, with the file that has it whole."""
        self.closes(key)
        undone = [one for one in self.settled(key)['commissions'] if one['as'] == 'undone' and one['state'] == 'closed']
        answers = [{'by': by, 'name': self.name(by), 'at': when_, 'text': json.loads(body).get('text')} for id in carries for body, by, when_ in self.host.read(
            self.flag, 'SELECT e.body, o.executor, e.emitted_at FROM obligation_events e JOIN obligations o ON o.id = e.obligation WHERE e.event_id = ?', id)]
        parts = []
        for title, all_ in (('OLD REQUESTS THAT WERE NOT CARRIED OUT. Other conversations asked them before this one moved. They are closed, whoever asked knows where the list is, and none is to be done '
                             'unless somebody asks for it again', undone),
                            ('ANSWERS TO WHAT THIS CONVERSATION HAD ASKED, never read here. They are old, and nothing in them is new work', answers)):
            if not all_:
                continue
            each = [f'- {when(one["at"])}, #{one["name"] or one["by"]}{" (it had started)" if one.get("started") else ""}: {one["text"] or "(no words are left)"}' for one in all_]
            path = at / f'{"old-requests" if all_ is undone else "old-answers"}.txt'
            self.t.private(path, '\n\n'.join(each) + '\n')
            shown = '\n'.join(each)
            parts.append(f'\n{title} ({len(all_)}; all of it is in {path}):\n\n' + (shown if len(shown) <= SHOWN else shown[:SHOWN] + '\n[the rest is in that file]') + '\n')
        return ''.join(parts)

    def full(self):
        """Why no Topic can move now: what the machine has, by who opens them, and a pair of ports for its entry."""
        return (self.host.full() or {}).get('en') or (None if next(self.host.pairs(), None) else 'no pair of ports is free')

    def free(self):
        return sum(1 for _ in self.host.pairs())

    # ---- how each one is -------------------------------------------------

    def how(self, key):
        """(asleep | text | not_yet, its reason, the whole of it) of one that the old engine still has."""
        m, v = self.moves, self.moves.verdict(key)
        if key in m.named and not m.as_text(key):
            return 'not_yet', 'by_its_step' if key in m.conf['allow'] else 'by_word', ''
        if self.kept['started'] and (held := [one for one in self.commissions(key) if one['holds']]):
            return 'not_yet', 'commission', held[0]['holds']
        if as_text := m.as_text(key):
            return 'text', *as_text
        if key not in m.conf.get('only', [key]):
            return 'not_yet', 'only', ''
        if key in self.kept['waits']:
            return 'not_yet', 'opens', ''
        if not v or not v['moves'] and not m.fresh(key, v):
            return 'not_yet', 'measure', ''
        if not v['moves']:
            why = v['why'] or ''
            if 'cannot be handed over whole' in why:
                return 'text', 'history', why
            name = 'by_hand' if 'by hand' in why else m.plain(why)
            return 'text' if name in TEXT else 'not_yet', name if name in TEXT or name in WAITS else 'failed', why
        name = v.get('class') or key
        if name in self.kept['halted'] or any(c.get('class') == name and c.get('stopped') for c in m.classes):
            return 'not_yet', 'class', (self.kept['halted'].get(name) or {}).get('why') or ''
        if key in self.kept['refused']:
            return 'not_yet', 'failed', self.kept['refused'][key]['why']
        return 'not_yet', 'turn' if m.fresh(key, v) else 'measure', ''

    def all(self):
        """[(conversation, name, how, reason, the whole of it)] of every one that sleeps, or that the sweep moved. `closed`: its person stopped it, or it is of `moves.stay`."""
        mine = [r for r in self.moves.records() if r.get('by') == 'sweep']
        half = {r['conversation']: r['name'] for r in mine if r['state'] not in ENDED}  # whoever has it by now: it is not done until its record says so
        out = [(key, title, *self.how(key)) for key, title in self.moves.topics() if key not in half] + [(key, name, 'not_yet', 'moves', '') for key, name in half.items()]
        for r in mine:
            if r['state'] == 'moved':
                out.append((r['conversation'], r['name'], 'asleep', 'closed' if r['scenario'] == 'asleep' and self.host.rests(self.at(r), {'conversation': r['conversation']}) else r['scenario'], ''))
        return out

    def at(self, r):
        return self.t.STATE / f'daimon-t{r["conversation"].split(":")[1]}'

    # ---- one tick --------------------------------------------------------

    def tick(self):
        """At most one act: what was asked before of one of them, or its measure, or its move. True when it did one."""
        m = self.moves
        for path in self.work.glob('*.json'):  # what a cut left half closed is ended, also once the sweep stopped
            self.closes(json.loads(path.read_text())['conversation'])
        if not self.kept['on'] or m.conf is None:
            return False
        said = self.host.flagged('held', m.human)
        m.off, m.held, m.classes = said['off'], {w['conversation']: w for w in said['held']}, self.host.flagged('classes')
        if self.kept['waits'] != (waits := sorted(k for k, held in m.held.items() if not held.get('stopped') and k not in m.conf['stay'])):  # nobody opens those: they move closed, with what waits
            self.kept['waits'] = waits
            self.keep()
        if not m.off:
            self.host.troubles.append('the sweep is on and the old engine is not switched off: nothing moves asleep')
            return False
        self.failed()
        records = m.records()
        if any(r['state'] == 'moving' or r['scenario'] == 'runs' and not r.get('ran') or r['scenario'] == 'asleep' and not r.get('waits') and m.opening(r) != 'closed' for r in records):
            return False  # one at a time, also in memory. One that is stopped and has words that wait is up like any other
        if any(self.opens(k) for k in waits):
            return False
        for key, title in m.topics():
            if key in m.named and not m.as_text(key) or key in waits:
                continue
            why = self.settle(key)  # also of one that stays as text: nothing of before is left open
            if why == WAITS['room']:
                return False
            if why or m.as_text(key) or key not in m.conf.get('only', [key]):
                continue
            v = m.verdict(key)
            if not m.fresh(key, v):
                if key in m.conf['stay']:  # the mover measures the others by itself
                    m.measure(key, title)
                    return True
                continue
            if self.how(key)[1] not in ('turn', 'failed') or not v['moves'] or self.kept['refused'].get(key, {}).get('at', 0) + AGAIN > time.time():
                continue
            if self.full():
                return False
            self.kept['refused'].pop(key, None)
            try:
                self.host.flagged('begin-asleep', key, LEASE * 1000, 'closed' if key in m.conf['stay'] else 'open', *self.back(key))
            except self.t.Broken as e:
                self.kept['refused'][key] = {'at': int(time.time()), 'why': str(e)[-300:]}
                self.keep()
                continue
            self.keep()
            return m.tick()
        return False

    def opens(self, key):
        """Whether what waits there may still open it: whoever waits goes first."""
        m, v = self.moves, self.moves.verdict(key)
        if m.excluded(key) or m.halted(key):
            return False
        return not m.fresh(key, v) or v['moves'] and m.again(key) and not any(c.get('class') == v.get('class') and c.get('stopped') for c in m.classes)

    def failed(self):
        """What became of the last moves of the sweep: one that failed stops its class here, once. It is in the report, for whoever started the sweep: nobody is woken."""
        for r in self.moves.records():
            if r.get('by') != 'sweep' or r['state'] not in ENDED or r['id'] in self.kept['counted']:
                continue
            self.kept['counted'] = [*self.kept['counted'], r['id']][-500:]
            later = r['state'] == 'aborted' and (r.get('passes') or r['why'] == 'human stop')
            if later:
                self.kept['refused'][r['conversation']] = {'at': int(time.time()), 'why': r['why']}
            if later or r['state'] == 'moved' and r.get('up', True) or r['state'] == 'aborted' and r['why'] in ('cut', 'lease expired') and r['tries'] < 2:
                self.keep()
                continue
            name = r['class'] or self.moves.verdict(r['conversation']).get('class') or r['conversation']
            self.kept['halted'][name] = {'at': int(time.time()), 'why': r['why'], 'move': r['id'], 'of': f'#{r["name"]} ({r["conversation"]}) ' + (
                'did not move, and is as it was' if r['state'] == 'aborted' else 'moved, and its entry did not start: it opens at the next thing that comes to it')}
            self.keep()

    # ---- what an operator does -------------------------------------------

    def start(self):
        m = self.moves
        if m.conf is None:
            return 'moves is not in the configuration'
        self.looks()
        if not m.off:
            return 'the old engine is not switched off here'
        if not m.memory.reads_asleep(self.t.run):
            return 'the memory kit that is installed does not say that it leaves alone the Topics that sleep: update it first'
        left = [key for key, _ in m.topics() if self.how(key)[0] != 'text']
        if why := (self.host.full() or {}).get('en'):
            return why
        if (free := self.free()) < len(left) + SPARE:
            return f'{free} pairs of ports are free, and it takes {len(left)} and {SPARE} more for new Topics: widen `ports` first'
        self.kept.update(on=True, started=self.kept['started'] or int(time.time() * 1000), halted={}, refused={})
        self.keep()
        return None

    def stop(self):
        self.kept['on'] = False
        self.keep()

    def looks(self):
        """What a tick knows, for who only asks: `held` would say that whoever moves the Topics looked."""
        self.moves.off = self.host.read(self.flag, "SELECT value FROM meta WHERE key = 'old_engine_off'") == [('true',)]
        self.moves.classes = self.host.flagged('classes')

    def status(self):
        """Counts, with no name and no word of any."""
        self.looks()
        out, classes, all_ = {}, {}, self.all()
        for key, _, how, reason, _ in all_:
            out.setdefault(how, {}).setdefault(reason, 0)
            out[how][reason] += 1
            r = self.moves.last(key)
            if how == 'asleep' and r.get('class'):
                one = classes.setdefault(r['class'], {'asleep': 0, 'opened_and_answered': 0})
                one['asleep'] += 1
                one['opened_and_answered'] += r['scenario'] == 'passed'
        swept = [r for r in self.moves.records() if r.get('by') == 'sweep' and r['state'] == 'moved']
        closed = {one['of']: one['as'] for path in self.work.glob('*.json') for one in json.loads(path.read_text())['commissions'] if one['state'] == 'closed'}
        closed = list(closed.values())
        left = self.count(all_)  # one that stays as text is known before what was asked of it is closed
        return {'on': self.kept['on'], 'started': self.kept['started'], 'over': bool(self.kept['started']) and 'not_yet' not in out and not left, **out,
                'old_commissions': {'not_done': closed.count('undone'), 'done_before': closed.count('done'), 'open': left, 'open_to_one_moved': self.count(all_, 'asleep')},
                'turns_before_anything_came': sum(self.turns(r) for r in swept if r['scenario'] == 'asleep'), 'classes': classes, 'free_ports': self.free()}

    def count(self, all_, only=None):
        """The old commissions that are still open, each with its reminders: of all of them, or of those that it moved, which has to be zero."""
        return sum(len({one['of'] for one in self.commissions(key)}) for key, _, how, *_ in all_ if only in (None, how)) if self.kept['started'] else None

    def turns(self, r):
        """The turns that began in it since it moved."""
        core = self.at(r) / 'core/core.sqlite'
        return self.host.read(core, "SELECT count(*) FROM docs WHERE kind = 'turn' AND json_extract(body, '$.started_at') >= ?", self.moves.moment(r) * 1000)[0][0]

    def report(self):
        """All of it, for the ones who answer for each part. (where it is)"""
        self.looks()
        all_, out = self.all(), ['# The Topics that slept', '', '```', json.dumps(self.status(), indent=1), '```']
        for title, how in (('Stay as text', 'text'), ('Not done yet', 'not_yet')):
            rows = sorted((reason, title_, key, why) for key, title_, h, reason, why in all_ if h == how)
            words = TEXT if how == 'text' else WAITS
            out += ['', f'## {title} ({len(rows)})', '', *(f'- {reason} ({words.get(reason, reason)}): #{t} ({key}){": " + why if why else ""}' for reason, t, key, why in rows)]
        rows = [f'- {when(c["at"] * 1000)}, {name}: {c["of"]} ({c["move"]}): {c["why"]}' for name, c in self.kept['halted'].items()]
        out += ['', '## Classes that a move that failed stopped', '', 'Nobody was told. Repair the cause, and then run `open_topic.py sweep start`. A message opens any of them as before.', '', *(rows or ['None.'])]
        out += ['', '## What their people were not told', '', 'A goal that was taken off, or that an earlier session left with no end, is told by the system, once, at the first turn of the Topic. Their words with no answer are in the seed of its daimon.', '']
        for r in self.moves.records():
            if r.get('by') == 'sweep' and (r['state'] == 'moved' or r['state'] not in ENDED and r['cleared']):
                words = self.at(r) / f'core/handover/{r["id"]}.left-owed.txt'
                goals, left = [g for g in r['goals'] if g['status'] not in ('complete', 'native')], words.read_text() if words.exists() else ''
                told = 'and its person was told' if goals and r['state'] == 'moved' and self.moves.goal_told(r) else 'not told yet'
                before = (r.get('earlier') or {}).get('goals', ())
                tells = 'and its person was told' if before and r['state'] == 'moved' and self.moves.goal_told(r) else 'not told yet'
                if goals or left or before:
                    out += [f'### #{r["name"]} ({r["conversation"]}){"" if r["state"] == "moved" else ": its move is half way"}', '', *(f'A goal that was taken off ({g["status"]}), {told}:\n\n{g["objective"]}\n' for g in goals),
                            *(f'A goal of an earlier {g["whose"]} session, with no end ({g["status"]}). The move did not take it off, and it is not set; {tells}:\n\n{g["objective"]}\n' for g in before), left, '']
        names, foreign, unknown = {key: title for key, title, *_ in all_}, [], []
        out += ['', '## Old commissions that were closed and not carried out, by Topic', '', 'What is needed today is asked again, today. None of these is done by itself.', '']
        for path in sorted(self.work.glob('*.json')):
            kept = json.loads(path.read_text())
            for title, what in (('closed, not carried out', 'undone'), ('had ended before, and were only closed', 'done')):
                if mine := [one for one in kept['commissions'] if one['as'] == what and one['state'] == 'closed']:
                    out += [f'### #{names.get(kept["conversation"])} ({kept["conversation"]}): {len(mine)} {title}', '',
                            *(f'- {when(one["at"])}, asked by #{one["name"] or one["by"]}{", had started" if one.get("started") else ""}: {one["text"]}' for one in mine), '']
        for key, title, *_ in all_ if self.kept['started'] else ():
            for one in self.commissions(key):
                if one['holds']:
                    (foreign if one['holds'].startswith('another being') else unknown).append(f'- #{title} ({key}), {when(one["at"])}, asked by {one["name"] or one["by"]}: {one["holds"]}: {one["text"]}')
        out += ['## Asked by another being: whoever speaks with them answers, and nothing was closed', '', *(foreign or ['None.']), '', '## Not closed, because what became of them is not known', '', *(unknown or ['None.'])]
        self.work.mkdir(mode=0o700, parents=True, exist_ok=True)
        path = self.work / 'report.md'
        self.t.private(path, '\n'.join(out) + '\n')
        return path
