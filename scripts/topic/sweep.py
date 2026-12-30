"""The sweep: the Topics that sleep move to the new core asleep, with nobody writing, so that nothing is left in the old engine (SabioFable, 2026-12-30).
It is a third thing that begins a move, beside a message and a commission, and the move is the same one (move_topic.py). Off until an operator starts it.

  open_topic.py sweep start    begins it, or goes on with it: a class that it left is tried again. Refused with the old engine on, or with less
                               ports than one for each that is left and SPARE more
  open_topic.py sweep stop     the move under way ends, and no other begins
  open_topic.py sweep status   counts, and no name: it can be told outside this machine
  open_topic.py sweep report   the whole of it, in a file of the owner only (its path is printed): what each one is, the old commissions by Topic, what
                               its person is owed. It has words of the conversations

  moves.text                   optional: {CHAT:THREAD: why}, the ones that stay as text by a decision. The general and the arbiters are never moved here:
                               each needs its name here or in `moves.allow` (it moves by its own step), and the sweep is not over before

It starts no turn and says nothing to a person. Each Topic of the old engine ends in one of two ways: `asleep`, moved, with its entry closed until something
comes, or `text`, with a reason of TEXT. Until then it is `not_yet`, with a reason of WAITS, and the sweep is not over.

First what was asked of it before the sweep began, by the state that both stores keep of each (`commissions`). One of our own Topics that nobody
finished is closed as not done, with the one REASON, on both sides and with nobody told; one that was done, and whose answer was received, is only
closed. One that another being asked, one whose asker still waits or is still to be told something, and one of which this cannot be told, are not touched, and hold
their Topic. The words of each are written down before it is closed, and they are in the seed and in the report.

Then it moves, when nobody waits for an opening: one at a time. A move that fails leaves it as it was, stops its class here (messages still open
the others) and wakes whoever repairs. One that is cut is ended by the next tick and tried once more. What comes during the move, or months
later, opens it like any other, and that is the scenario of its class.

The ones of `moves.stay` move closed: as after a Stop, nothing runs in them until their person sends /resume, and at what they write they read that."""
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
        'long': 'its history is too long to move in one step', 'by_hand': 'somebody prepared an entry for it by hand', 'by_word': 'it was decided so'}
WAITS = {'by_word': 'nobody said yet whether it moves or stays as text', 'by_its_step': 'it moves by its own step, not here', 'only': 'it is not in moves.only',
         'commission': 'a commission of before holds it', 'opens': 'somebody waits for it: it opens as always', 'class': 'its class failed, and waits for `sweep start` or class-go',
         'measure': 'it was not measured yet', 'runs': 'something of it still runs or waits', 'room': 'the machine has no room', 'host': 'something of this host is not ready',
         'failed': 'it could not be measured or begun', 'turn': 'its turn did not come yet'}
OPEN = 'open'  # of a consultation in the core of whoever asked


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
            one = found.setdefault(id, {'id': id, 'by': ':'.join(map(str, by)), 'at': millis(at), 'instruction': instruction, 'author': {'kind': 'session_request'}, 'ledger': False})
            one['doc'] = json.loads(doc)
            one['text'] = one['doc'].get('text') or one.get('text')
        out = [one for one in found.values() if one['at'] < self.kept['started']]
        for one in out:
            one['as'], one['holds'] = self.judge(one)
            one['name'] = self.name(one['by'])
        return sorted(out, key=lambda one: one['at'])

    def judge(self, one):
        if one['by'].startswith('matrix:') or one['author'].get('kind') != 'session_request' or one['by'].split(':')[0] != self.moves.chat:
            return None, 'another being asked it'
        said = self.host.read(self.flag, 'SELECT kind, receipt FROM obligation_events WHERE obligation = ?', one['id'])
        if any(receipt is None for _, receipt in said):
            return None, 'whoever asked is still to be told something of it'
        if self.waits(one):
            return None, 'whoever asked still waits for it in the new core'
        if 'doc' not in one:
            return None, 'the old engine does not have it, and what became of it is not known'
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
        number, at = one['author'].get('consultation'), self.host.entries().get(one['by'])
        if number is None or at is None or not (at / 'core/core.sqlite').exists():
            return number is not None and self.host.flagged('owner', one['by'])['engine'] == 'new'  # it cannot be asked: not known
        return bool(self.host.read(at / 'core/core.sqlite', "SELECT 1 FROM docs WHERE kind = 'consultation' AND id = ? AND json_extract(body, '$.state.state') = ?", number, OPEN))

    def name(self, key):
        rows = self.host.read(self.flag, 'SELECT name FROM conversations WHERE id = ?', key)
        if not rows and key.split(':')[0] == self.moves.chat:
            rows = self.host.read(self.old, 'SELECT session_title FROM sessions WHERE chat_id = ? AND thread_id = ? AND session_title IS NOT NULL', *key.split(':'))
        return rows[0][0] if rows else None

    def settled(self, key):
        """What the sweep closed of it, with the words of each, and what it was never told."""
        path = self.work / f'{key.split(":")[1]}.json'
        return json.loads(path.read_text()) if path.exists() else {'conversation': key, 'commissions': [], 'answers': []}

    def writes(self, key, what, new):
        """Before anything is closed: a crash between both leaves words of one that is still open, never one that is closed without its words."""
        self.work.mkdir(mode=0o700, parents=True, exist_ok=True)
        kept = self.settled(key)
        there = {one['id'] for one in kept[what]}
        kept[what] += [one for one in new if one['id'] not in there]
        self.t.private(self.work / f'{key.split(":")[1]}.json', json.dumps(kept, indent=1, ensure_ascii=False) + '\n')

    def settle(self, key):
        """Closes what was asked of it before, all or none, on both sides. Why it is held, or None: then nothing of before is open."""
        found = self.commissions(key)
        if held := [one for one in found if one['as'] is None]:
            return held[0]['holds']
        if not found:
            return None
        self.writes(key, 'commissions', [{k: one.get(k) for k in ('id', 'by', 'name', 'at', 'as', 'started', 'text')} for one in found])
        for one in found:
            why = self.host.flagged('close-old', one['id'], self.kept['started'], *([REASON] if one['as'] == 'undone' else []))['held']
            if why:
                return why
            # The old engine's own terminal state of a request. None of what reads it hands over one that is not `requested`.
            with contextlib.closing(sqlite3.connect(self.old, timeout=30)) as db, db:
                db.execute("UPDATE interaction_session_requests SET phase = 'returned', doc = json_set(doc, '$.phase', 'returned') WHERE id = ? AND phase = 'requested'", (one['id'],))
        left = len(self.commissions(key))
        return f'{left} are still open after they were closed' if left else None

    def told(self, key):
        """What it asked of others and was never told, which would begin a turn as soon as it is served: its daimon reads it as old, in the seed."""
        new = []
        for id, kind, body, by, at in self.host.read(self.flag, 'SELECT e.event_id, e.kind, e.body, o.executor, e.emitted_at FROM obligation_events e JOIN obligations o'
                                                     ' ON o.id = e.obligation WHERE o.requester = ? AND e.receipt IS NULL ORDER BY e.emitted_at', key):
            new.append({'id': id, 'kind': kind, 'by': by, 'name': self.name(by), 'at': at, 'text': json.loads(body).get('text')})
        if new:
            self.writes(key, 'answers', new)
            for one in new:
                self.host.flagged('deliver-old', one['id'], 'in the seed of its move, asleep')

    def seeds(self, key, at):
        """What the seed of its move says of all that, with the file that has it whole."""
        kept = self.settled(key)
        undone = [one for one in kept['commissions'] if one['as'] == 'undone']
        parts = []
        for title, all_ in (('OLD REQUESTS THAT WERE NOT CARRIED OUT. Other conversations asked them before this one moved. They are closed, whoever asked knows where the list is, and none is to be done '
                             'unless somebody asks for it again', undone),
                            ('ANSWERS TO WHAT THIS CONVERSATION HAD ASKED, never read here. They are old, and nothing in them is new work', kept['answers'])):
            if not all_:
                continue
            each = [f'- {when(one["at"])}, #{one["name"] or one["by"]}{" (it had started)" if one.get("started") else ""}: {one["text"] or "(no words are left)"}' for one in all_]
            path = at / f'{"old-requests" if all_ is undone else "old-answers"}.txt'
            self.t.private(path, '\n\n'.join(each) + '\n')
            shown = '\n'.join(each)
            parts.append(f'\n{title} ({len(all_)}; all of it is in {path}):\n\n' + (shown if len(shown) <= SHOWN else shown[:SHOWN] + '\n[the rest is in that file]') + '\n')
        return ''.join(parts)

    # ---- how each one is -------------------------------------------------

    def how(self, key):
        """(asleep | text | not_yet, its reason, the whole of it) of one that the old engine still has."""
        m, v = self.moves, self.moves.verdict(key)
        if key in m.named and key not in m.conf.get('text', {}):
            return 'not_yet', 'by_its_step' if key in m.conf['allow'] else 'by_word', ''
        if self.kept['started'] and (held := [one for one in self.commissions(key) if one['holds']]):
            return 'not_yet', 'commission', held[0]['holds']
        if key in m.conf.get('text', {}):
            return 'text', 'by_word', str(m.conf['text'][key])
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
        """[(conversation, name, how, reason, the whole of it)] of every one that sleeps, or that the sweep moved."""
        out = [(key, title, *self.how(key)) for key, title in self.moves.topics()]
        for r in self.moves.records():
            if r.get('by') == 'sweep' and r['state'] == 'moved':
                out.append((r['conversation'], r['name'], 'asleep', 'closed' if r.get('closed') and r['scenario'] == 'asleep' else r['scenario'], ''))
        return out

    # ---- one tick --------------------------------------------------------

    def tick(self):
        """At most one act: what was asked before of one of them, or its measure, or its move. True when it did one."""
        m = self.moves
        if not self.kept['on'] or m.conf is None:
            return False
        said = self.host.flagged('held', m.human)
        m.off, m.held, m.classes = said['off'], {w['conversation']: w for w in said['held']}, self.host.flagged('classes')
        if self.kept['waits'] != (waits := sorted(m.held)):
            self.kept['waits'] = waits
            self.keep()
        if not m.off:
            self.host.troubles.append('the sweep is on and the old engine is not switched off: nothing moves asleep')
            return False
        self.failed()
        records = m.records()
        if any(r['state'] == 'moving' or r['scenario'] == 'runs' and not r.get('ran') or r['scenario'] == 'asleep' and m.opening(r) != 'closed' for r in records):
            return False  # one at a time, also in memory
        if any(self.opens(k) for k in m.held):
            return False
        for key, title in m.topics():
            if key in m.named and key not in m.conf.get('text', {}) or key in m.held:
                continue
            why = self.settle(key)  # also of one that stays as text: nothing of before is left open
            if why or key in m.conf.get('text', {}) or key not in m.conf.get('only', [key]):
                continue
            v = m.verdict(key)
            if not m.fresh(key, v):
                if key in m.conf['stay']:  # the mover measures the others by itself
                    m.measure(key, title)
                    return True
                continue
            if self.how(key)[1] not in ('turn', 'failed') or not v['moves'] or self.kept['refused'].get(key, {}).get('at', 0) + AGAIN > time.time():
                continue
            if self.host.full():
                return False
            self.told(key)
            self.kept['refused'].pop(key, None)
            try:
                self.host.flagged('begin-asleep', key, LEASE * 1000)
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
        """What became of the last moves of the sweep: one that failed stops its class here, once, and somebody is woken."""
        for r in self.moves.records():
            if r.get('by') != 'sweep' or r['state'] not in ('aborted', 'moved') or r['id'] in self.kept['counted']:
                continue
            self.kept['counted'] = [*self.kept['counted'], r['id']][-500:]
            later = r['state'] == 'aborted' and (r.get('passes') or r['why'] == 'human stop')
            if later:
                self.kept['refused'][r['conversation']] = {'at': int(time.time()), 'why': r['why']}
            if later or r['state'] == 'moved' and r.get('up', True) or r['state'] == 'aborted' and r['why'] in ('cut', 'lease expired') and r['tries'] < 2:
                self.keep()
                continue
            name = r['class'] or self.moves.verdict(r['conversation']).get('class') or r['conversation']
            self.kept['halted'][name] = {'at': int(time.time()), 'why': r['why'], 'move': r['id']}
            self.keep()
            thread = r['conversation'].split(':')[1]
            self.host.wake(f'sweep:{r["id"]}', (
                f'[The sweep of the Topics that sleep · t{thread}]\nAttribution: open_topic.py. This is not human speech, and nothing of it was said to the person.\n\n'
                + (f'The Topic {r["conversation"]} did not move and is as it was: {r["why"]}' if r['state'] == 'aborted' else
                   f'The Topic {r["conversation"]} moved, and its entry did not start: {r["why"]}. It opens at the next thing that comes to it')
                + f'\n\nThe sweep moves no other of its class ({name}); the other classes go on, and a message opens any of them as before. Repair the cause, and then run '
                  '`open_topic.py sweep start`.')[:3500], self.moves.known['repairs'])

    # ---- what an operator does -------------------------------------------

    def start(self):
        m = self.moves
        if m.conf is None:
            return 'moves is not in the configuration'
        self.looks()
        if not m.off:
            return 'the old engine is not switched off here'
        left = [key for key, _ in m.topics() if self.how(key)[0] != 'text']
        if (free := self.host.pairs()) < len(left) + SPARE:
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
        closed = [one['as'] for path in self.work.glob('*.json') for one in json.loads(path.read_text())['commissions']]
        left = self.count(all_)  # one that stays as text is known before what was asked of it is closed
        return {'on': self.kept['on'], 'started': self.kept['started'], 'over': bool(self.kept['started']) and 'not_yet' not in out and not left, **out,
                'old_commissions': {'not_done': closed.count('undone'), 'done_before': closed.count('done'), 'open': left, 'open_to_one_moved': self.count(all_, 'asleep')},
                'turns_before_anything_came': sum(self.turns(r) for r in swept if r['scenario'] == 'asleep'), 'classes': classes, 'free_ports': self.host.pairs()}

    def count(self, all_, only=None):
        """The old commissions that are still open: of all of them, or of those that it moved, which has to be zero."""
        return sum(len(self.commissions(key)) for key, _, how, *_ in all_ if only in (None, how)) if self.kept['started'] else None

    def turns(self, r):
        """The turns that began in it since it moved."""
        core = self.t.STATE / f'daimon-t{r["conversation"].split(":")[1]}/core/core.sqlite'
        began = next((t for what, t in r['steps'] if what == 'entry'), r['ended'])
        return self.host.read(core, "SELECT count(*) FROM docs WHERE kind = 'turn' AND json_extract(body, '$.started_at') >= ?", began * 1000)[0][0]

    def report(self):
        """All of it, for the ones who answer for each part. (where it is)"""
        self.looks()
        all_, out = self.all(), ['# The Topics that slept', '', '```', json.dumps(self.status(), indent=1), '```']
        for title, how in (('Stay as text', 'text'), ('Not done yet', 'not_yet')):
            rows = sorted((reason, title_, key, why) for key, title_, h, reason, why in all_ if h == how)
            words = TEXT if how == 'text' else WAITS
            out += ['', f'## {title} ({len(rows)})', '', *(f'- {reason} ({words.get(reason, reason)}): #{t} ({key}){": " + why if why else ""}' for reason, t, key, why in rows)]
        out += ['', '## What their people were not told', '', 'The daimon of each has it in its seed, to say in its first answer.', '']
        for r in self.moves.records():
            if r.get('by') == 'sweep' and r['state'] == 'moved':
                words = self.t.STATE / f'daimon-t{r["conversation"].split(":")[1]}/core/handover/{r["id"]}.left-person.txt'
                goals, left = [g for g in r['goals'] if g['status'] not in ('complete', 'native')], words.read_text() if words.exists() else ''
                if goals or left:
                    out += [f'### #{r["name"]} ({r["conversation"]})', '', *(f'A goal that was taken off ({g["status"]}):\n\n{g["objective"]}\n' for g in goals), left, '']
        names, foreign, unknown = {key: title for key, title, *_ in all_}, [], []
        out += ['', '## Old commissions that were closed and not carried out, by Topic', '', 'What is needed today is asked again, today. None of these is done by itself.', '']
        for path in sorted(self.work.glob('*.json')):
            kept = json.loads(path.read_text())
            for title, what in (('closed, not carried out', 'undone'), ('were done before, and only closed', 'done')):
                if mine := [one for one in kept['commissions'] if one['as'] == what]:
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
