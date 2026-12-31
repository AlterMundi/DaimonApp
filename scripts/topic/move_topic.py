"""A Topic of the old engine that moves to the new core by itself, at its next message (#1778). open_topic.py runs this on each tick, with the `moves`
of its configuration; without them it does nothing.

  moves.allow        general and arbiters that may move too, as CHAT:THREAD. Without their name here they never do
  moves.stay         the Topics that do not move by themselves: somebody moves them by hand, or the sweep does, closed. Until then what is written there waits,
                     and that is what its person reads. One that never moves is of `text`. Both lists have to be written, also empty
  moves.only         optional: the only Topics that may move, whatever the other lists say. For the first real ones: with it none else has leave
  moves.models       {harness: the Topic whose settings one of that harness gets, NAME as in ~/.local/state/daimon-NAME}; {CHAT:THREAD: NAME}: that Topic alone
  moves.transcripts  {harness: [directories where its native sessions are]}
  moves.own          {CHAT:THREAD: [more arguments of its own acceptance report: --own, --word ...]}, for one that is outside its class
  moves.sueno        the sueno.json of the memory kit, and
  moves.writes       who writes in the memory by hand what its harvest answers
  moves.not_harvested  optional: {CHAT:THREAD: why}, the Topics that the memory's harvest does not ask. Every other one of the new core is enrolled by
                     itself, however it was opened, and one that cannot be is told. What the person says in one that is not asked still counts as awake.
                     It is kept in the sueno.json too: the kit does not read by itself what one of these lived before
  moves.text         optional: {CHAT:THREAD: why}, the ones that stay in the old engine as text, by a decision
  engine_flag.goes_on  of gateway.toml, not of here: {CHAT:OLD: CHAT:NEW}, the ones that nobody can move. It is written there alone, and
                     read by the Gateway and by this: OLD stays as text. NEW is a note for whoever reads that file: nothing else reads it
  moves.retries      optional: the seconds until one that sleeps is tried again by itself, for each time; [300, 1800] without it
  gateway_program    beside `moves`, optional: the program of the Gateway that runs. Without it, it is the process that runs with this gateway.toml. What
                     belongs to the release of the Gateway (adapters/claude/goal-read.py) is looked for beside that program, wherever gateway.toml is
  moves.mcp_logs     optional: [directories with a copy of ~/.cache/claude-cli-nodejs, with the time of each file], for the Claude sessions whose
                     transcript is lost: Claude deletes those logs after some weeks
  moves.media_archive  optional: the directory where the media retention keeps, by digest, the voices that left the old store
  moves.missing      optional: the exact list of the voices that were already missing (`move_dry.py --missing FILE` measures it). Any other one that
                     is missing stops its Topic
  moves.repairs      CHAT:THREAD, of the new core: who is woken, by a turn of its own, when one that moved does not open or does not answer. Who
                     answers there reads the cause, repairs it, and only then gives `class-go`. Nobody else does, and nothing does it by itself

Before: each tick measures one Topic (STATE/daimon-open-topic/moves/THREAD/verdict.json): its report against its class, its goals, what it has
pending. Only the ones that could move now get leave to, for ten minutes at a time (`daimon-engine-flag may-move`). The Gateway begins the move of
one of them when a message of its person comes and nothing of it runs. That message is in the journal from then on, and one engine answers it: the
new one after the flip, the old one if there is none. The flip is one write of the flag store, so there is no moment with two or with none.

What the old engine never finished for it holds no Topic back and is lost to nobody (scripts/continuity_close.py --crossing). What nobody waits for
is closed; the request of another Topic crosses once, under its own obligation, handed over by the Gateway one at a time (src/app/routing.rs,
cross_moved); of what had started, whoever asked is told that it was cut. The person's own words that got no answer are told to them once, a line each,
after the message that moved it has its answer. If the move ends without the flip, all of it is opened again as it was.

With the old engine switched off (`old_engine_off` in the Gateway) its Topics sleep, and open the same way: by what their person writes, which waits in
the journal. There is no engine to answer it if the move fails: the message stays there, the person reads that the Topic could not be opened and why, whoever
repairs gets a turn, and it is tried again: twice more by itself, at the person's next message, and when its class is given class-go. One that the
gate refuses is told the same, and is measured again at the next message.

A commission opens one that sleeps too, the same way and through the same gates (SabioFable, 2026-12-27): one with its number (`consultation`), of any
conversation of this being that is on the new core already. It arrives as what it is, with who asked it, never as words of the person, and it runs once,
under its own obligation, however many times the move is cut or tried. Several to one Topic are one opening. A heartbeat, the notices and results that
the machine sends, a rename, and what another being or the tribe asks open none; nor does a commission that was answered or withdrawn before. What began a
move is kept with it as it began (`cause` of `daimon-engine-flag moves`): if it was commissions and all of them are withdrawn before the flip, the
store ends the move there and nobody is told; what came since begins another. After the flip it is no failure of its class, and the first word of
the new core on one of them, and on nothing else, is its scenario. One of
`moves.stay` does not open, and one that the person stopped waits for their `/resume`. Where a person waits goes first, then the oldest commission. The
Topic reads one line that says who opened it. Whoever asked reads that it is being opened; when it does not open they read why and the commission is
`blocked` with that (`daimon-engine-flag tell-asked`), and the person reads nothing in the Topic, where they wrote nothing. It is tried again as for a
message, with another commission in the place of another message, and one that is `blocked` is done if the Topic opens later.
Nobody else would answer the others meanwhile, so there the next one may open once the last one's entry is up and its turn is at work, also while that
waits for its quota; what limits how many is the memory and the disk (open_topic.py full);
STATE/daimon-open-topic/moves/leave.json has the last times that there was no room (`no_room`). Whoever waits longer than RESTS reads that others go first.
One that stays for good (`moves.text`, `goes_on`) is told to the store on each tick (`daimon-engine-flag stays`). With the old engine switched off the
Gateway says there, by itself, that nobody answers any more, that what was written is kept and will not be answered, and to go on in another conversation, with none named; it closes what was written,
so no engine runs it later. Nothing is said from here, and nobody is woken. A commission to one of them is `blocked` at once, with that nobody answers there. If the person
cannot be told in half an hour (Telegram does not take the notice), this says it as a trouble, which is the alert of whoever operates.
If this program stops looking, the Gateway says so in the Topics that wait and raises one alert (src/app/unopened.rs).

It opens on the harness that the Gateway would use for its next turn (`continuity next`, which decides it with the functions of its own turns), whatever its
last turn ran on: its settings, its servers and its place in the memory are of that one. Where both are the same it gets, like any other, a file with all that
its last session was given and answered, and it is told of it; one whose transcript is not there or not whole moves all the same, and is told that. An answer
that the harness gave by itself (a task in the background ended, with no turn of the Gateway) is only in there: the last
answers of that transcript are also in what it is told, wherever it goes on, whether the Gateway has them or not. Where they differ it
gets the model and the effort that the Gateway has for it there, and its history crosses: the last things that were said, as in any move, and a file with
all that its last session was given and answered, which it is told of. It does not move while that cannot be whole: a transcript that is not there, of which
there are copies that say different things, or that is not of codex or claude; a model or an effort that the Gateway cannot read, a model chosen for some turns only, or no model named in moves.models for that harness.
One whose turns left no native session is none that never had a turn: it opens there too, only with a model named for that harness, and is told where
what the Gateway keeps of those turns is. A single transcript that ends between two records cannot be told from a whole one: `last_exchange` of its
verdict has the last thing in it and the last completed turn of the Gateway side by side, for whoever tries it first; it decides nothing (completed),
except that one with a completed turn and no answer in its transcript has not a whole one, and stays. One that answered nothing in its last session, with
no completed turn there, opens with what it was given and with what the Gateway kept of all its turns, and is told so. Where no turn names a session, its
last one is the one of Codex that the Gateway has for the conversation (`continuity goals` says it); if that one cannot be read, it opens with its turns.

The goals that its earlier sessions left with no end hold nothing and are not taken off: they were not running. They are read in the time of READS
(`earlier`), and are told apart, as what is not set, to the Topic, to its person in the same notice as the one that was taken off, and in the report.

They also move with nobody writing, when an operator starts the sweep (sweep.py). It is the same move, from the same gates, and its end differs in this: nothing
is said in the Topic or to anybody, no turn begins, its entry is closed again, and the memory has it in `asleep` of the sueno.json, so no sleep asks it until it
has a turn: then this enrols it. Its scenario is the first thing that comes to it, whenever that is.

The move has five minutes, whoever stops: after them the store ends it by itself, and the old engine answers. Each step is written in
STATE/daimon-tTHREAD/move.json before it is taken; a tick that finds one half way ends it, and never goes on with it.
"""
import contextlib
import functools
import json
import os
import pathlib
import re
import shutil
import sqlite3
import subprocess
import sys
import threading
import time
import tomllib
import typing
import uuid

import releases

from owed import owed

CLOSE = pathlib.Path(__file__).resolve().parent.parent / 'continuity_close.py'
TRANSCRIPT = CLOSE.with_name('core_native_transcript.py')
READER = 'adapters/claude/goal-read.py'  # in the release of the Gateway, not in this one
LEASE, LEAVE, HOLDS = 300, 600, 12 * 3600  # seconds: of one move, of the leave to begin one, and that a measure holds
AGAIN = 86400  # one that did not go well is not tried again for this long
MEASURES = 100  # seconds that a measure may take: a move does the same again and more, within its LEASE
SCENARIO = {'unconfirmed': 'answered, delivery not confirmed'}  # its person may not have seen it
PROVES = 600  # seconds that the new core has to answer what moved it, when no turn runs
LOOKBACK = 30  # days: row mem-moved-harvest
SLOW = 30  # seconds after its message when the person is told that it is being moved
PART = 3500  # characters of a goal in one message
RETRIES = (300, 1800)  # seconds until one that sleeps is tried again by itself: so many times for one message
LOOKS = 1800  # seconds that a refusal holds for one that sleeps while its person waits
READS = 30  # seconds for all that is read of a transcript and that a move does without
SOON = 15  # seconds that a refusal holds which may pass by itself; twice as long each time, up to LOOKS
KEPT = 50  # times without room that leave.json keeps, the last ones
# In the journal: what the person said from the app with this Topic selected (src/app/routing.rs). It comes as a return, and is their original: who says it, and
# that nobody asks it, tell it from a result, an alert or a request (`says` of daimon-engine-flag, store.rs). And whether that is a command.
FILES = "COALESCE(json_array_length(payload, '$.files'), 0) > 0"
ROUTED = ("kind = 'return' AND entry = 'session_request' AND json_extract(payload, '$.author') = ? AND json_extract(payload, '$.obligation') IS NULL"
          f" AND json_extract(payload, '$.op') IS NULL AND (trim(COALESCE(json_extract(payload, '$.text'), '')) <> '' OR {FILES})")
TYPED = f"ltrim(COALESCE(json_extract(payload, '$.text'), '')) LIKE '/%' AND NOT {FILES}"
RESTS = 90  # seconds that one with leave may take to be at rest before its person is told
STAYS = ('Quise pasar este Topic al motor nuevo y no se pudo; sigue como estaba y respondo acá, no hace falta repetir nada.',
         'I tried to move this Topic to the new engine and could not; it goes on as it was and I answer here, there is no need to repeat anything.')
MOVING = {'es': 'Estoy mudando este Topic; tu mensaje está guardado y te contesto apenas termine.',
          'en': 'I am moving this Topic; your message is kept and I answer you as soon as it ends.'}
# One that sleeps, with the old engine switched off.
SHUT = {'es': 'No pude abrir este Topic en el motor nuevo: {why}. Tu mensaje está guardado y se atiende cuando abra; no hace falta repetirlo. {next}',
        'en': 'I could not open this Topic on the new engine: {why}. Your message is kept and is answered when it opens; there is no need to repeat it. {next}'}
NEXT = {'es': ('Lo vuelvo a intentar solo en unos minutos.', 'Ya avisé a quien lo repara. Si escribís de nuevo, lo intento otra vez.'),
        'en': ('I try again by myself in some minutes.', 'Whoever repairs it was told. If you write again, I try again.')}
HANDS = {'es': 'Ya avisé a quien lo hace. Hasta entonces, que escribas de nuevo no lo abre.',
         'en': 'Whoever does it was told. Until then, writing again does not open it.'}
QUEUE = {'es': 'Todavía no abrí este Topic: hay otros que se abren antes. Tu mensaje está guardado y se atiende cuando abra; no hace falta repetirlo.',
         'en': 'I did not open this Topic yet: others open before it. Your message is kept and is answered when it opens; there is no need to repeat it.'}
PLAIN = {'by_hand': ('este Topic se pasa a mano, y todavía no se hizo', 'this Topic is moved by hand, and it was not done yet'),
         'goal': ('tiene un objetivo activo que hay que cerrar antes', 'it has an active goal that has to be closed first'),
         'lacks': ('usa algo que el motor nuevo todavía no tiene listo', 'it uses something that the new engine does not have ready yet'),
         'runs': ('algo de su trabajo anterior todavía está corriendo', 'something of its earlier work still runs'),
         'long': ('su historia es demasiado larga para pasarla solo, y hay que hacerlo a mano', 'its history is too long to move it by itself, and it has to be done by hand'),
         'room': ('ahora no hay lugar en la máquina', 'there is no room on the machine now'),
         'class': ('otro Topic como este no anduvo bien al abrir, y lo están revisando', 'another Topic like this one did not open well, and it is being looked at'),
         'host': ('falta preparar algo en esta máquina', 'something is not prepared on this machine'),
         'failed': ('algo falló al prepararlo', 'something failed while it was prepared')}
# What whoever commissioned something reads of one that stays. Its person reads it from the Gateway (src/app/new_core.rs, `stays_text`).
NOBODY = ('[Gateway] #{name} does not open: nobody answers there any more, and it stays with the engine that is switched off. Yours is not delivered and will not be '
          'done there: withdraw it.')
# One that sleeps and what others commissioned to it. The line in the Topic, and what whoever asked reads.
WOKEN = {'es': 'Este Topic estaba dormido; lo abrió un encargo de {who}.', 'en': 'This Topic was asleep; a commission of {who} opened it.'}
ASKED = ('[Gateway] #{name} was asleep and {how}: {why}. {next}',
         'Your commission is kept, and is done if the Topic opens later: do not send it again. Withdraw it if it is not needed any more.')
WITHDRAWN = 'withdrawn'  # the store ended the move: every commission that began it was withdrawn (FlagStore, expire_in)
STOPPED = 'its person stopped it, and only their /resume there opens it'
KNOWN = ('codex', 'claude', 'antigravity', 'muse', 'goose', 'qwen', 'minimax')  # the harnesses of the Gateway (src/execution.rs)
PASSES = ('runs', 'room')  # what may end by itself: whoever asked waits LOOKS for it before the commission is blocked
# What a refusal says, for the person: the first that it has.
SAYS = (('GOAL', 'goal'), ('acceptance report', 'lacks'), ('PENDING', 'runs'), ('still has its native session', 'runs'), ('not confirmed yet', 'runs'), ('not applied', 'runs'), ('and a move has', 'long'),
        ('took too long', 'long'), ('the machine has no', 'room'), ('how much disk', 'room'), ('Gateway that runs', 'host'), ('is the model', 'host'), ('named as the model', 'host'), ('by hand', 'by_hand'))
GOAL = ('Para mudar este Topic le quité su objetivo. Si querés que siga, ponelo de nuevo con /goal. Era este:',
        'To move this Topic I took its goal off. To go on with it, set it again with /goal. It was this one:')
BEFORE = ('Una sesión anterior de este Topic dejó un objetivo sin terminar. No está puesto, y ya no estaba en marcha antes de la mudanza. Si querés que siga, ponelo de nuevo con /goal. Era este:',
          'An earlier session of this Topic left a goal that did not end. It is not set, and it was not running before the move either. To go on with it, set it again with /goal. It was this one:')
SEVERAL = ('Sesiones anteriores de este Topic dejaron {n} objetivos sin terminar. No están puestos, y ya no estaban en marcha antes de la mudanza. Si querés que alguno siga, ponelo de nuevo con /goal. Eran estos, del último al primero:',
           'Earlier sessions of this Topic left {n} goals that did not end. They are not set, and they were not running before the move either. To go on with one, set it again with /goal. They were these, the last one first:')
OVER = ('complete', 'cleared', 'failed', 'none')  # a goal of an earlier session that ended, as Codex and goal-read.py say it
WOKE = 'woke-by-turn/v1'  # what the memory kit answers when it reads `asleep` by the rule of `Memory.woke`


class Last(typing.NamedTuple):
    """What the old engine has of the turns of a Topic, as one of three things that are never taken for one another: none at all (`never`); some, and none
    that left a native session, for example one that failed before it had it (no `session`); or the last that left one, on which harness and in which."""
    turn: int | None
    harness: str | None = None
    session: str | None = None

    @property
    def never(self):
        return self.turn is None and self.session is None


class Stays(Exception):
    """This Topic does not move now, and why: for the log and the list, not for the person."""


class Passes(Stays):
    """The same, for what may end by itself with no turn of the Topic: it is looked at again soon."""


def whole(path, text):
    """Replaces a file of somebody else's, with its mode, whole or not at all."""
    path = path.resolve()
    new = path.with_name(path.name + '.new')
    fd = os.open(new, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, 'w') as out:
        out.write(text)
        out.flush()
        os.fsync(out.fileno())
    shutil.copymode(path, new)
    os.replace(new, path)


def within(part, whole):
    """Whether every line of a transcript is in another one, in the same order. The last one may be cut."""
    with open(part, 'rb') as lines, open(whole, 'rb') as of:
        return all(any(line.rstrip(b'\n') == there.rstrip(b'\n') or not line.endswith(b'\n') and there.startswith(line) for there in of) for line in lines)


def copy_of(harness, session, roots):
    """The one copy of a session that its goal and its history are read from, or None. A session that went from one account or directory to another
    has a copy in each: the one that has the others whole counts, whatever their dates, and where none has, nobody knows which one is true."""
    name = '*/{}.jsonl' if harness == 'claude' else '**/rollout-*{}.jsonl'
    found = [p for root in roots for p in pathlib.Path(root).glob(name.format(session))]
    found = sorted({p.resolve(): p for p in reversed(found)}.values(), key=lambda p: -p.stat().st_size)
    for other in found[1:]:
        if not within(other, found[0]):
            raise Stays(f'there are {len(found)} copies of the transcript of its {harness} session, and neither has the other whole: {found[0]} and {other}')
    return found[0] if found else None


def previous(harness, session, out, *roots):
    """All the reading that a move may do without, in a process of its own (Moves.hands_over), which is ended when its time is over."""
    sys.path.insert(0, str(TRANSCRIPT.parent))
    import core_native_transcript as native  # noqa: PLC0415
    if harness not in ('claude', 'codex'):
        raise Stays(f'nothing here reads the transcripts of {harness}')
    if (source := copy_of(harness, session, roots)) is None:
        raise Stays(f'it is not in moves.transcripts of {harness}')
    said = native.export(source, out)
    if not native.verify(source, out)['ok']:
        raise Stays('it does not read back whole')
    if not said['turn_inputs'] or not said['answers']:
        raise Stays(f'it has {said["turn_inputs"]} messages and {said["answers"]} answers')
    print(json.dumps({**said, 'quoted': native.last(source)}))


class Memory:
    """The enrolment of a Topic in the memory's harvest (row mem-moved-harvest): its profile, and the entries that a sleep looks at first."""

    def __init__(self, sueno, writes):
        self.sueno, self.writes = pathlib.Path(sueno), writes

    def read(self):
        sueno = json.loads(self.sueno.read_text())
        profile = pathlib.Path(sueno['profile'])
        return sueno, profile, json.loads(profile.read_text())

    @staticmethod
    def sources(profile):
        return profile['inventory'] if isinstance(profile['inventory'], list) else [profile['inventory']]

    def facts(self, key, entry):
        """What the row asks whoever moves a Topic to check and write."""
        sueno, _, profile = self.read()
        named = [e for s in self.sources(profile) for e in s.get('entries') or [] if e.get('conversation') == key]
        return {'in_profile': [e['entry'] for e in named] == [str(entry)], 'watched': str(entry) in sueno['watch']['entries'],
                'initial_lookback_days': profile['budget'].get('initial_lookback_days'), 'written_by': self.writes}

    @staticmethod
    def good(facts):
        return facts['in_profile'] and facts['watched'] and facts['initial_lookback_days'] == LOOKBACK and bool(facts['written_by'])

    def takes(self, profile, key, entry, being, harness, roots):
        """Refuses what could not be enrolled. (the source of this being, its entries there of this Topic)"""
        if profile['budget'].get('initial_lookback_days') != LOOKBACK:
            raise Stays(f'the harvest looks back {profile["budget"].get("initial_lookback_days")} days for a new Topic, not {LOOKBACK}')
        if not self.writes:
            raise Stays('nobody is named to write in the memory what its harvest answers (moves.writes)')
        source = next((s for s in self.sources(profile) if str(s.get('owner')).casefold() == being.casefold()), None)
        if source is None:
            raise Stays(f'the harvest profile has no source of {being}')
        there = [e for s in self.sources(profile) for e in s.get('entries') or [] if e.get('conversation') == key]
        if any(e['entry'] != str(entry) for e in there):
            raise Stays('the harvest profile has this Topic with another entry')
        if harness != 'antigravity' and not (source.get('transcript_roots') or {}).get(harness) and not roots:
            raise Stays(f'the harvest does not know where the {harness} transcripts are (moves.transcripts)')
        return source, there

    def adds(self, key, entry, being, harness, roots):
        """What `enrol` would put. It is written down before it does: what somebody else had put is theirs, and stays."""
        sueno, _, profile = self.read()
        source, there = self.takes(profile, key, entry, being, harness, roots)
        # Its transcripts have to be found. Antigravity's are in the entry's own state.
        roots_of = harness != 'antigravity' and not (source.get('transcript_roots') or {}).get(harness)
        return ['profile'] * (not there) + [f'roots:{harness}'] * roots_of + ['watch'] * (str(entry) not in sueno['watch']['entries'])

    def enrol(self, key, name, entry, being, harness, roots, run):
        """Puts it in both files, asks the kit whether it takes them, and reads them again. (the facts, what this added)"""
        sueno, path, profile = self.read()
        kept, added = (self.sueno.read_text(), path.read_text()), self.adds(key, entry, being, harness, roots)
        source, _ = self.takes(profile, key, entry, being, harness, roots)
        if 'profile' in added:
            source['entries'].append({'entry': str(entry), 'name': name, 'conversation': key})
        if f'roots:{harness}' in added:
            source.setdefault('transcript_roots', {})[harness] = [str(r) for r in roots]
        if 'watch' in added:
            sueno['watch']['entries'].append(str(entry))
        try:
            self.put(path, profile, kept[1])
            self.put(self.sueno, sueno, kept[0])
            done = run(sys.executable, '-B', pathlib.Path(sueno['runtime']) / 'session_harvest.py', 'status', '--profile', path)
            facts = self.facts(key, entry)
            if done.returncode or not self.good(facts):
                raise Stays(f'the memory kit does not take its enrolment: {(done.stderr or done.stdout).strip()[-200:] or facts}')
        except (Stays, OSError, ValueError, KeyError, subprocess.SubprocessError):
            whole(path, kept[1])
            whole(self.sueno, kept[0])
            raise
        return facts, added

    @staticmethod
    def put(path, value, before):
        """Writes it if it changed, with the one before beside it."""
        text = json.dumps(value, indent=2, ensure_ascii=False) + '\n'
        if json.loads(before) != value:
            keep = path.with_name(path.name + '.before-move')
            keep.write_text(before)
            keep.chmod(0o600)
            whole(path, text)

    def leave(self, key, entry, added):
        """Takes out what `enrol` put, of a Topic that stays in the old engine."""
        sueno, path, profile = self.read()
        kept = self.sueno.read_text(), path.read_text()
        for source in self.sources(profile):
            here = (key, str(entry)) in [(e.get('conversation'), e.get('entry')) for e in source.get('entries') or []]
            for harness in [a[6:] for a in added if a.startswith('roots:')] if here else ():
                roots = source.get('transcript_roots') or {}
                roots.pop(harness, None)
                if not roots:
                    source.pop('transcript_roots', None)
            if 'profile' in added:
                source['entries'] = [e for e in source.get('entries') or [] if (e.get('conversation'), e.get('entry')) != (key, str(entry))]
        if 'watch' in added:
            sueno['watch']['entries'] = [e for e in sueno['watch']['entries'] if e != str(entry)]
        self.put(path, profile, kept[1])
        self.put(self.sueno, sueno, kept[0])


    def stops(self, key, entry):
        """One that is not asked, for a reason that somebody wrote. A sleep goes on looking whether its person is awake there."""
        facts = self.facts(key, entry)
        if facts['in_profile']:
            self.leave(key, entry, ['profile'])
        self.watches(entry)

    def watches(self, entry, **more):
        """The kit knows where its core is: with that alone it asks it nothing. `more` goes in the same write."""
        before = self.sueno.read_text()
        sueno = json.loads(before) | more
        if str(entry) not in sueno['watch']['entries']:
            sueno['watch']['entries'].append(str(entry))
        self.put(self.sueno, sueno, before)

    def lists(self, name, value):
        """The kit knows them from its own file: `not_harvested`, so that a sleep does not read what they lived before either, and `asleep`, the
        ones that moved with nobody writing, and when. One that is there sleeps until it has a turn since then (`woke`), which is all that the kit looks at:
        no sleep asks it, and another body reads what it lived. Its key stays when it wakes."""
        before = self.sueno.read_text()
        sueno = json.loads(before)
        if sueno.get(name, {}) != value:
            sueno[name] = value
            self.put(self.sueno, sueno, before)

    def slept(self, key, moment, entry=None):
        """When one of the sweep moved, in `asleep`, and where its core is, in one write before its entry starts: whoever looks meanwhile knows it, and can read
        whether it woke. Read again. With no moment it is out: the move was undone. `asleep` is an object, always: with anything else the kit asks nobody."""
        there = json.loads(self.sueno.read_text()).get('asleep')
        want = {k: at for k, at in there.items() if k != key} if isinstance(there, dict) else {}
        if moment is None:
            self.lists('asleep', want)
        else:
            self.watches(entry, asleep=(want := {**want, key: moment}))
        sueno = json.loads(self.sueno.read_text())
        if sueno.get('asleep', {}) != want or moment is not None and str(entry) not in sueno['watch']['entries']:
            raise Stays('the memory does not keep when it moved')

    def reads_asleep(self, run):
        """Whether the kit that is installed says that it reads `asleep` by the rule of `woke`. Any other answer, or none, is no."""
        try:
            runtime = pathlib.Path(json.loads(self.sueno.read_text())['runtime'])  # the programs, or what they are in
            there = runtime / 'scripts/sueno_watch.py'
            done = run(sys.executable, '-I', there if there.exists() else runtime / 'sueno_watch.py', 'rules')
            return done.returncode == 0 and json.loads(done.stdout)['asleep'] == WOKE
        except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError):
            return False

    @staticmethod
    @contextlib.contextmanager
    def reads(database):
        """This core to read, or None: one that a sleep cannot read holds every sleep, so it is not looked at until its entry is up or closed whole."""
        beside = [database.with_name(database.name + end).exists() for end in ('-wal', '-shm')]
        if not database.exists() or any(beside) != all(beside):
            yield None
            return
        with contextlib.closing(sqlite3.connect(f'{database.as_uri()}?mode=ro{"" if all(beside) else "&immutable=1"}', uri=True, timeout=5)) as db:
            yield db

    @staticmethod
    def readable(database):
        """Whether a sleep can read this core. One with no records yet, of an opening that was cut, has nothing to ask. A store that is there and is
        broken raises: that is told."""
        with Memory.reads(database) as db:
            if db is None or not db.execute("SELECT 1 FROM sqlite_master WHERE name='docs'").fetchone():
                return False
            db.execute("SELECT id, json_extract(body, '$.author.kind') FROM docs WHERE kind IN ('original', 'turn') LIMIT 1").fetchall()
        return True

    @staticmethod
    def woke(database, moment):
        """Whether one of `asleep` had a turn since that moment, whatever opened it and however it ended. The kit reads the same, each time: being in the
        profile says nothing of it, so whoever enrols one that sleeps changes nothing."""
        with Memory.reads(database) as db:
            return db is not None and db.execute("SELECT 1 FROM docs WHERE kind = 'turn' AND json_extract(body, '$.started_at') >= ? AND json_extract(body, '$.state.state')"
                                                 " NOT IN ('preparing', 'withdrawn') LIMIT 1", (moment * 1000,)).fetchone() is not None


class Moves:
    def __init__(self, host, tools):
        self.host, self.t = host, tools  # open_topic itself: its files, its locks and its words
        self.conf = host.conf.get('moves')
        self.off, self.held, self.classes = False, {}, []  # the old engine is switched off, and what waits for Topics that sleep: {CHAT:THREAD: the last of it}, what the person said or, with no `person`, what others commissioned
        self.state, self.work = tools.STATE, tools.STATE / 'daimon-open-topic/moves'
        # Switched off, what one half way needs to be undone is still known: it was written when it began.
        self.known = self.conf
        if self.conf is None:
            begun = [r['with'] for r in self.records() if r.get('with')]
            if not begun:
                return
            self.known = begun[-1]
        if missing := {'allow', 'stay', 'models', 'transcripts', 'sueno', 'writes', 'repairs'} - self.known.keys():
            raise tools.Broken(f'moves needs {", ".join(sorted(missing))}')
        self.retries = self.known.get('retries', RETRIES)
        self.memory = Memory(self.known['sueno'], self.known['writes'])
        self.gateway = pathlib.Path(host.conf['gateway'])
        settings = tomllib.loads(self.gateway.read_text())
        profile, self.language = settings['interaction'], settings.get('telegram', {}).get('human_request_language', 'en')
        self.human, self.chat = profile['human_id'], str(profile['chat_id'])
        self.general = f'{self.chat}:{profile["topic_id"]}'
        self.goes_on_in = settings.get('engine_flag', {}).get('goes_on', {})  # the Gateway checked it when it started: src/engine_flag.rs
        # What only the person's word lets go: the general and the arbiters.
        self.named = {self.general, *(f'{self.chat}:{a["topic_id"]}' for a in profile.get('arbiter_topics', []))}

    # ---- the Gateway that runs -------------------------------------------

    @functools.cached_property
    def installed(self):
        """The program of the Gateway of this host: `gateway_program`, else the process that runs with this gateway.toml. Where that file is says nothing of it."""
        if given := self.host.conf.get('gateway_program'):
            return pathlib.Path(given)
        found = set()
        for proc in pathlib.Path('/proc').glob('[0-9]*'):
            try:
                program, *more = (proc / 'cmdline').read_bytes().decode().rstrip('\0').split('\0')
                if len(more) != 1 or not os.path.isabs(more[0]) or not os.path.samefile(more[0], self.gateway):  # its commands have more
                    continue
                with contextlib.suppress(OSError):  # of another user, only what it was called with
                    if os.path.isfile(real := os.readlink(proc / 'exe')):
                        program = real
                if os.path.isabs(program) and pathlib.Path(program).is_file():
                    found.add(pathlib.Path(program))
            except (OSError, ValueError):
                continue
        if len(found) != 1:
            raise Passes(f'the program of the Gateway that runs is not known: {len(found)} run with {self.gateway}, and `gateway_program` of the configuration does not name it')
        return found.pop()

    @functools.cached_property
    def program(self):
        """What reads and exports the old engine's store."""
        return self.installed

    def reader(self):
        """What reads the goal of a Claude session: a file of the release of the Gateway that runs."""
        looked = list(dict.fromkeys(p.parent / READER for p in (self.installed, self.installed.resolve())))
        for path in looked:
            if path.is_file():
                return path
        raise Stays(f'the goal of its Claude session cannot be read: the release of the Gateway that runs has no {" nor ".join(map(str, looked))}')

    # ---- the memory of every Topic -------------------------------------

    def learns(self):
        """Every Topic of the new core is in the memory's harvest, or named in `not_harvested` with why. A move enrols its own before the flip;
        this one also sees those that were born here, or opened by hand. One that cannot be is a trouble: nobody else would notice.
        Without `moves` nobody said where the memory is, and this host may have none."""
        if self.conf is None:
            return
        out, new = self.conf.get('not_harvested', {}), None
        # Every one that the sweep moved, also once it woke: with its key gone, one that slept and woke between two looks of the kit would lose its moment unseen.
        # One half way is in it from before its start, and its end takes it out if it did not move.
        swept = [r for r in self.records() if r.get('by') == 'sweep' and (r['state'] == 'moved' or r['state'] == 'moving' and self.starts(r))]
        # Until it has a turn it is not enrolled: a question of the memory would be its first.
        asleep = {r['conversation']: self.moment(r) for r in swept}
        try:
            self.memory.lists('not_harvested', {key: str(why) for key, why in out.items() if str(why).strip()})
            self.memory.lists('asleep', asleep)
        except (OSError, ValueError) as e:
            self.host.troubles.append(f'the memory\'s harvest does not know which Topics it leaves out: {e}'[:300])
        for key, at in sorted(self.host.entries().items()):
            try:
                if (at / 'opening.json').exists() and json.loads((at / 'opening.json').read_text()).get('state') == 'gone':
                    continue  # its person deleted it: nobody would answer there
                if not self.memory.readable(at / 'core/core.sqlite'):
                    continue  # it did not open yet: a later tick sees it when it has something
                if key in asleep and not self.memory.woke(at / 'core/core.sqlite', asleep[key]):
                    self.memory.watches(at / 'entry.json')  # also where somebody took it out: else the kit has nowhere to look
                    continue
                if new is None:
                    new = {o[0]['id'] if isinstance(o[0], dict) else o[0] for o in self.host.flagged('owners') if o[1]['engine'] == 'new'}
                entry, path = json.loads((at / 'entry.json').read_text()), at / 'entry.json'
                if key not in new or str(entry.get('being')).casefold() != self.host.entry['being'].casefold():
                    continue
                if key in out:
                    if not str(out[key]).strip():
                        raise Stays('moves.not_harvested does not say why')
                    self.memory.stops(key, path)
                    continue
                facts = self.memory.facts(key, path)
                if facts['in_profile'] and facts['watched']:
                    continue
                harness = entry['conversation']['harness']
                self.memory.enrol(key, at.name.removeprefix('daimon-'), path, entry['being'], harness, self.conf['transcripts'].get(harness), self.t.run)
                print(f'{at.name.removeprefix("daimon-")}: enrolled in the memory')
            except (Stays, OSError, ValueError, KeyError, TypeError, sqlite3.Error, subprocess.SubprocessError) as e:
                self.host.troubles.append(f'{at.name.removeprefix("daimon-")} is not in the memory\'s harvest: {e}'[:300])

    @staticmethod
    def moment(r):
        """When it moved, in seconds: just before its entry started, so before any turn of it here, also one of a message that came meanwhile. It is written once:
        nothing that comes to it later changes it, unlike `ended`."""
        return Moves.starts(r) or r['began'] // 1000

    @staticmethod
    def starts(r):
        return next((t for what, t in r['steps'] if what == 'entry'), None)

    # ---- which ones ----------------------------------------------------

    def as_text(self, key):
        """Why it never moves, by a decision: (a reason of `sweep.TEXT`, the whole of it). None: it is not one of those."""
        if key in self.goes_on_in:
            return 'goes_on', 'it goes on in another conversation (goes_on, in the gateway.toml)'
        return ('by_word', str(self.conf['text'][key])) if key in self.conf.get('text', {}) else None

    def staying(self):
        """The ones where nobody answers with the old engine switched off, for the store. Not those of `moves.stay`: somebody moves them by hand, or the
        sweep does, closed, with what waits there. And never the general."""
        return sorted({*self.goes_on_in, *self.conf.get('text', {})} - {self.general})

    def excluded(self, key, asleep=False):
        if as_text := self.as_text(key):
            return as_text[1] if as_text[0] == 'goes_on' else 'it stays as text (moves.text)'
        # Switched off, one with no turn there is no move: its person opened it now, and nobody else would answer.
        if key not in self.conf.get('only', [key]) and not (self.off and self.turn(key) is None):
            return 'it is not in moves.only'
        if key in self.conf['stay'] and not asleep:  # asleep, it moves closed
            return 'it is in moves.stay'
        if key in self.named and key not in self.conf['allow']:
            return 'the general and the arbiters move only with their name in moves.allow'
        return None

    def topics(self):
        """The Topics of the person that the old engine has, the last used first: [(CHAT:THREAD, name)]."""
        owned = {o[0]['id'] if isinstance(o[0], dict) else o[0] for o in self.host.flagged('owners') if o[1]['engine'] == 'new'}
        rows = self.host.read(self.host.conf['old_store'], 'SELECT chat_id, thread_id, session_title FROM sessions WHERE chat_id = ? AND thread_id > 0 AND creator_user_id = ?'
                              ' ORDER BY updated_at DESC', self.chat, self.human)
        return [(f'{c}:{t}', n or f'Topic {t}') for c, t, n in rows if f'{c}:{t}' not in owned]

    def verdict(self, key):
        try:
            return json.loads((self.work / key.split(':')[1] / 'verdict.json').read_text())
        except (OSError, ValueError):
            return {}

    def last(self, key):
        try:
            return json.loads((self.state / f'daimon-t{key.split(":")[1]}/move.json').read_text())
        except (OSError, ValueError):
            return {}

    def turn(self, key):
        """The last turn the old engine ran in it: what was measured before that one may not be so any more."""
        return self.host.read(self.host.conf['old_store'], 'SELECT max(t.id) FROM turns t JOIN sessions s ON s.id = t.session_id WHERE s.chat_id = ? AND s.thread_id = ?', *key.split(':'))[0][0]

    def runs(self, key):
        """Whether a turn of it is at work or waits in the old engine: its report and its export take a while, and that one refuses it anyway."""
        return bool(self.host.read(self.host.conf['old_store'], "SELECT 1 FROM turns t JOIN sessions s ON s.id = t.session_id WHERE s.chat_id = ? AND s.thread_id = ?"
                                   " AND t.status IN ('queued', 'running', 'observing') LIMIT 1", *key.split(':')))

    def fresh(self, key, v):
        if v.get('runs'):  # refused for that alone: it is measured as soon as it ends, however many times it was
            return self.runs(key)
        if (n := v.get('passes')) and v['at'] + min(SOON * 2 ** (min(n, 20) - 1), LOOKS) <= time.time():
            return False
        good = v.get('release') == self.host.release and v.get('conf') == self.conf and v.get('at', 0) + HOLDS > time.time() and v.get('turn') == self.turn(key)
        if good and not v['moves'] and (held := self.held.get(key)):  # somebody waits: what refused it may be repaired
            return not self.newer(held, v) and v['at'] + LOOKS > time.time() and v['at'] >= self.went(v.get('class'))
        return good

    @staticmethod
    def newer(held, last):
        """Whether what waits came after what was there when `last` was written. A message and a commission are counted apart."""
        person, before = bool(held.get('person', True)), bool(last.get('person', True))
        return person != before or held['seq'] > (last.get('seq') or 0)

    def first(self, key):
        """The order of the ones where somebody waits: where the person does, where a commission does, where nobody does."""
        return 2 if key not in self.held else int(not self.held[key].get('person', True))

    def went(self, name):
        """When somebody last let this class go on, in seconds."""
        return next((c.get('went') or 0 for c in self.classes if name and c.get('class') == name), 0) / 1000

    def again(self, key):
        """Whether one whose last move did not end well is tried now."""
        last, held = self.last(key), self.held.get(key)
        if last.get('state') == 'aborted' and last.get('release') != self.host.release:
            return True  # what did not let it move may be repaired in this one
        since = time.time() - last.get('ended', 0)
        if not self.off:
            return since >= AGAIN
        if last.get('state') != 'aborted' or not held:
            return True  # nobody waits: its next message is the one that tries
        tries = last.get('tries') or 1
        return self.newer(held, last) or self.went(last.get('class')) > last['ended'] or tries <= len(self.retries) and since >= self.retries[tries - 1]

    def ready(self, topics):
        """The ones that may move at a message now."""
        # Switched off, nobody else answers the ones that wait: the last one holds them only until its turn is at work.
        if any(r['state'] == 'moving' or r['scenario'] == 'runs' and not (self.off and r.get('ran')) for r in self.records()):
            return []
        stopped = {c.get('class') for c in self.classes if c.get('stopped')}
        return [k for k in topics if (v := self.verdict(k)) and v['moves'] and self.fresh(k, v) and v.get('class') not in stopped and self.again(k)]

    def leave(self):
        """Measures at most one Topic, then says which ones move at their next message. None while it is not known whether the last one that moved is well."""
        h, may, now = self.host, [], time.time()
        if not h.flagged('new-topics')['gateway']:
            h.troubles.append('moves is set, and the Gateway runs without new_topic_door: a Topic that moved would have no door')
            h.flagged('may-move', 0)
            self.shut(dict.fromkeys(self.held, ('host', h.troubles[-1])))
            return
        self.classes = h.flagged('classes')
        if h.flagged('owner', self.conf['repairs'])['engine'] != 'new':
            h.troubles.append('moves.repairs is not a Topic of the new core: nobody would be woken for one that moved and does not answer')
            h.flagged('may-move', 0)
            self.shut(dict.fromkeys(self.held, ('host', h.troubles[-1])))
            return
        mine = dict(self.topics())
        # Where the person waits first, then where a commission does, then the last used. One that they stopped is opened by no commission.
        topics = sorted((k for k in mine if not self.excluded(k) and not self.halted(k)), key=lambda k: (self.first(k), self.held[k]['since'] if k in self.held else 0))
        may = self.ready(topics)
        # Then one never measured. With one ready where somebody waits, that one goes first.
        waits = sorted((k for k in topics if not self.fresh(k, self.verdict(k))), key=lambda k: (self.first(k), bool(self.verdict(k))))
        self.work.mkdir(mode=0o700, parents=True, exist_ok=True)
        said, gave = self.work / 'leave.json', {}
        if said.exists():
            gave = json.loads(said.read_text())
        ended = max([0, *(r.get('ended', 0) for r in self.records())])
        if gave.get('ended') != ended or gave.get('full'):
            gave['since'] = {}  # none had leave in that time
        # One that has leave and does not come to rest holds back the measure of no other.
        if waits and (gave.get('full') or not any(now - gave.get('since', {}).get(k, now) <= RESTS for k in may if k in self.held and self.first(k) <= self.first(waits[0]))):
            if runs := self.runs(waits[0]):  # refused at once: the others keep their leave
                self.measure(waits[0], mine[waits[0]], runs)
            else:
                # Nobody moves meanwhile: a message would wait for the end of the measure.
                h.flagged('may-move', 0)
                self.measure(waits[0], mine[waits[0]])
                self.classes = h.flagged('classes')  # one stopped in another release goes on with its first measure in this one
                took, now = time.time() - now, time.time()
                gave = {'since': {k: at + took for k, at in gave.get('since', {}).items()}, 'no_room': gave.get('no_room', [])}  # nor in this one
                self.t.private(said, json.dumps(gave))
                may = self.ready(topics)
        # Whether the machine has room is measured each five minutes, not on every tick. A move takes the leave of all: it is given again after it.
        if may != gave.get('may') or now - gave.get('at', 0) > LEAVE / 2 or gave.get('ended') != ended:
            room = (h.full() or {}) if may else None  # None: nobody asks for it, and it is not measured
            gave = {'may': may, 'at': now, 'since': gave.get('since', {}), 'ended': ended, 'full': room is not None and room.get('en'),
                    'no_room': self.no_room(gave.get('no_room', []), room, now)}
            h.flagged('may-move', LEAVE, *([] if gave['full'] else may))
            self.t.private(said, json.dumps(gave))
        since = {k: gave['since'].get(k, now) for k in may if k in self.held}
        if since != gave['since']:
            gave['since'] = since
            self.t.private(said, json.dumps(gave))
        if self.held:
            self.shut({k: why for k in self.held if (why := self.closed(k, mine, gave))})

    @staticmethod
    def no_room(kept, room, now):
        """The times that all lost their leave because the machine had no room: from when, why, what was measured then, and until when. One for each change."""
        going = kept[-1] if kept and 'until' not in kept[-1] else None
        if room is None or going and room.get('en') == going['why']:
            return kept
        if going:
            kept = [*kept[:-1], {**going, 'until': int(now)}]
        if room:
            kept = [*kept, {'at': int(now), 'why': room['en'], **({'measured': room['measured']} if 'measured' in room else {})}]
        return kept[-KEPT:]

    # ---- one that sleeps -------------------------------------------------

    def halted(self, key):
        """The person stopped it, and wrote nothing since: a commission does not open it."""
        return key in self.held and not self.held[key].get('person', True) and self.held[key].get('stopped')

    def closed(self, key, mine, gave):
        """Why one that sleeps does not open for what waits there: (a name of PLAIN, the whole of it). None while it may still."""
        if why := self.excluded(key):
            return 'by_hand', why
        if self.halted(key):
            return 'stopped', STOPPED
        if key not in mine:
            return 'host', 'the old engine has no session of this person for it'
        v = self.verdict(key)
        if not self.fresh(key, v):
            return self.queue(key)
        if not v['moves']:
            return self.plain(v['why']), v['why']
        if any(c.get('class') == v.get('class') and c.get('stopped') for c in self.classes):
            return 'class', f'its class {v["class"]} is stopped'
        if key in gave['may'] and gave['full']:
            return 'room', gave['full']
        if key not in gave['may']:
            return self.queue(key) if self.again(key) else None
        if time.time() - gave['since'][key] > RESTS:
            return 'runs', 'it has leave and is not at rest in the old engine: a turn, a voice being written down, or an open Stop'
        return None

    def queue(self, key):
        """That others go before it, when that takes long and its person read nothing else of what they said."""
        held, last, told = self.held[key], self.last(key), self.told(key)
        if time.time() - held['since'] / 1000 <= RESTS or not self.newer(held, told) and set(told['said']) - {'queue'} or last.get('state') == 'aborted' and not self.newer(held, last):
            return None
        return 'queue', 'others open, or are measured, before it'

    def told(self, key):
        try:
            return json.loads((self.work / key.split(':')[1] / 'shut.json').read_text())
        except (OSError, ValueError):
            return {}

    def sleeps(self):
        """Whether the old engine is still switched off: somebody may have switched it on since this tick began, and then it answers."""
        self.off = self.host.flagged('held', self.human)['off']
        return self.off

    @staticmethod
    def plain(why):
        return next((name for said, name in SAYS if said in (why or '')), 'failed')

    def shut(self, whys):
        """The person of each reads once, for what they said, that it did not open and why, and so does whoever commissioned something to it;
        whoever repairs gets a turn."""
        if not whys or not self.sleeps():
            return
        nobody = self.staying()
        for key, (name, why) in whys.items():
            if key in nobody:
                name = 'stays'
            path = self.work / key.split(':')[1] / 'shut.json'
            path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
            held, r = self.held[key], self.told(key)
            person = held.get('person', True)
            if r.get('seq') != held['seq'] or r.get('person', True) != person:
                r = {'conversation': key, 'file': str(path), 'seq': held['seq'], 'person': person, 'said': {}, 'told': []}
            self.tells(r, held, name)
            if name == 'stays':
                continue  # the Gateway tells its person, and there is nothing to repair
            if name == 'queue':
                self.say(r, name, [QUEUE.get(self.language, QUEUE['en'])] if person else [])
                continue
            self.say(r, name, [self.shuts(name, False)] if person else [])  # each cause once for what they said, also when two take turns
            if name != 'stopped':  # there is nothing to repair
                self.calls(r, f'sleeps:{key}:{self.host.release}:{name}', why, name == 'by_hand')

    def tells(self, r, held, name, more=False, once=None):
        """Whoever commissioned something to one that sleeps reads why it does not open: once for each cause (`once`: or for each move), and
        the commission is `blocked` with it. While it may still pass by itself (`more`: it is tried again) it goes on waiting."""
        if not (asked := held.get('asked')):
            return
        waits = more or name == 'queue' or name in PASSES and time.time() - asked[0]['at'] / 1000 < LOOKS
        what = f'{once or name}{":waits" if waits else ""}'
        mark = f'{what}:{asked[-1]["id"]}'
        if mark in r.setdefault('told', []):
            return
        if name == 'stays':
            self.host.flagged('tell-asked', r['conversation'], what, 'blocked', NOBODY.format(name=self.title(r['conversation'])))
            r['told'].append(mark)
            return self.keep(r)
        why = {'queue': 'others open, or are measured, before it', 'stopped': STOPPED}.get(name) or PLAIN[name][1]
        title = self.title(r['conversation'])
        text = ASKED[0].format(name=title, why=why, how='is not open yet' if waits else 'could not be opened on the new engine',
                               next='It is tried again by itself. Yours is kept: do not send it again.' if waits else ASKED[1])
        self.host.flagged('tell-asked', r['conversation'], what, 'waits' if waits else 'blocked', text)
        r['told'].append(mark)
        self.keep(r)

    def title(self, key):
        rows = self.host.read(self.host.conf['old_store'], 'SELECT session_title FROM sessions WHERE chat_id = ? AND thread_id = ?', *key.split(':'))
        return self.verdict(key).get('name') or rows and rows[0][0] or f't{key.split(":")[1]}'

    @staticmethod
    def askers(asked):
        """Who commissioned, by name, each once."""
        return ', '.join(dict.fromkeys(f'#{a["name"]}' if a.get('name') else a['requester'] for a in asked))

    def shuts(self, name, again):
        n = self.language != 'es'
        words = SHUT.get(self.language, SHUT['en'])
        after = HANDS.get(self.language, HANDS['en']) if name == 'by_hand' else NEXT.get(self.language, NEXT['en'])[not again]
        return words.format(why=PLAIN[name][n], next=after)

    def calls(self, r, dedup, why, by_hand=False):
        """Wakes whoever repairs for one that did not open, once for each `dedup`."""
        if dedup not in (called := r.setdefault('called', [])):
            key, person = r['conversation'], r.get('person', True)
            again = ('Nobody but you opens it: it moves by hand, or when `moves` of the configuration lets it.' if by_hand else
                     f'Repair the cause. It is tried again at {"their next message" if person else "the next commission or message"}, and at once with class-go of its class: {" ".join(map(str, self.host.flag))} class-go CLASS (open_topic.py moves lists the class of each).')
            if self.host.wake(dedup, (
                f'[Topic that does not open · t{key.split(":")[1]}]\nAttribution: open_topic.py, which moves the Topics of this host to the new core. This is not human speech, and this text was not sent to the person.\n\n'
                f'The old engine is switched off, {"the person wrote in" if person else "another conversation commissioned something to"} the Topic {key}, and it does not open on the new core: {why}\n\n'
                f'Nothing of it changed, and {"what the person wrote is kept in the journal. " + ("The app tells them" if self.in_app(key) else "They read") if person else "the commission is kept. Whoever asked reads"} that it did not open. {again}')[:3500], self.known['repairs']):
                called.append(dedup)
            self.keep(r)

    def records(self):
        out = []
        for path in sorted(self.state.glob('daimon-t[0-9]*/move.json')):
            try:
                out.append(json.loads(path.read_text()))
            except (OSError, ValueError) as e:
                self.host.troubles.append(f'move.json of {path.parent.name} cannot be read ({type(e).__name__})')
        return out

    # ---- what is asked of one, before and in the move --------------------

    def continuity(self, what, key, *more):
        done = self.t.run(self.program, 'continuity', what, '--config', self.gateway, '--topic', key, *more, timeout=240)
        if done.returncode:
            raise Stays(f'the old engine does not give {what}: {done.stderr.strip()[-300:]}')
        return json.loads(done.stdout)

    def goals(self, key):
        """(its Last, the reads for the export, [what it has to be cleared], its Claude sessions). One that cannot be read is no 'none'."""
        g = self.found = self.continuity('goals', key)
        last = Last(self.turn(key), **(g['native'] or {}))  # that no turn left a session does not say that there was none: the store does
        if last.session is None and self.off:
            # None will run there: it opens with what there is of it, its history and its settings.
            return last, {}, [{'whose': 'gateway', 'objective': g['gateway']['objective'], 'status': g['gateway']['status']}] if g['gateway'] else [], g['sessions']
        if last.session is None:
            raise Stays('it has no native session in the old engine')
        harness, session, reads, found = last.harness, last.session, dict(g['reads']), []
        if harness == 'claude':
            if (copy := self.transcript(harness, session)) is None:
                raise Stays('the transcript of its Claude session is not there: its goal cannot be read')
            # The reader takes one by itself where there is one, and one from before `--transcript` can do no more.
            which = ('--transcript', f'{session}={copy}') if len(list(copy.parent.parent.glob(f'*/{copy.name}'))) > 1 else ()
            done = self.t.run(sys.executable, '-B', self.reader(), '--projects', copy.parent.parent, *which, session)
            if done.returncode:
                raise Stays(f'the goal of its Claude session cannot be read: {done.stderr.strip()[-200:]}')
            reads = json.loads(done.stdout)
            goal = reads[session]['goal']
            if goal and goal['status'] not in ('none', 'cleared'):
                raise Stays(f'GOAL: its Claude session has a goal ({goal["status"]}), which only a turn clears: /goal clear in the Topic')
        elif g['unread']:
            raise Stays(f'its goal was not read: {g["unread"]}')
        found = [{'whose': 'gateway', 'objective': g['gateway']['objective'], 'status': g['gateway']['status']}] if g['gateway'] else []
        found += [{'whose': harness, 'objective': r['goal']['objective'], 'status': r['goal']['status']} for r in reads.values()
                  if r['goal'] and harness != 'claude']
        return last, reads, found, g['sessions']

    def earlier(self, key, last, goals):
        """The goals that its earlier sessions left with no end: {goals: [{whose, session, status, objective}], the last session first, unread: [{whose, session, why}]}.
        `goals` has the last session alone, and that one is what the move takes off. These run nowhere, and hold nothing: what cannot be read is said."""
        rows = self.host.read(self.host.conf['old_store'], "SELECT COALESCE(t.execution_harness, 'codex'), t.native_thread_id, MAX(t.id) FROM turns t JOIN sessions s ON s.id = t.session_id"
                              ' WHERE s.chat_id = ? AND s.thread_id = ? AND t.native_thread_id IS NOT NULL GROUP BY 1, 2 ORDER BY 3 DESC', *key.split(':'))
        there = [(harness, session) for harness, session, _ in rows if session != last.session]
        of_it = self.host.read(self.host.conf['old_store'], 'SELECT codex_thread_id FROM sessions WHERE chat_id = ? AND thread_id = ? AND codex_thread_id IS NOT NULL', *key.split(':'))
        there += [('codex', s) for s, in of_it if s != last.session and s not in [x for _, x in there] and not self.of_another(key, s)]
        said, unread, until = {}, {}, time.monotonic() + READS
        if codex := [s for harness, s in there if harness == 'codex']:
            try:
                said.update(self.codex_goals(codex))
            except (OSError, sqlite3.Error) as e:
                unread.update(dict.fromkeys(codex, f'the goals of Codex: {e}'))
        if claude := [s for harness, s in there if harness == 'claude']:
            for session, (goal, why) in self.claude_goals(claude, until).items():
                (unread if why else said)[session] = why or goal
        known, out = {g['objective'] for g in goals}, []
        for harness, session in there:
            goal = said.get(session)
            if goal and goal['status'] not in OVER and goal['objective'] not in known:
                known.add(goal['objective'])
                out.append({'whose': harness, 'session': session, 'status': goal['status'], 'objective': goal['objective']})
        return {'goals': out, 'unread': [{'whose': harness, 'session': s, 'why': str(unread[s])[:200]} for harness, s in there if s in unread]}

    def codex_goals(self, sessions):
        """From where Codex keeps them, beside its transcripts: asking it would load each session."""
        out, found = {}, [max(at, key=lambda p: int(p.stem.split('_')[1])) for root in self.known['transcripts'].get('codex', ())
                          if (at := [p for p in pathlib.Path(root).parent.glob('goals_*.sqlite') if p.stem.split('_')[1].isdecimal()])]
        if not found:
            raise FileNotFoundError('there are none beside its transcripts (moves.transcripts)')
        for path in dict.fromkeys(p.resolve() for p in found):
            for session, status, objective in self.host.read(path, f'SELECT thread_id, status, objective FROM thread_goals WHERE thread_id IN ({",".join("?" * len(sessions))})', *sessions):
                out.setdefault(session, {'status': status, 'objective': objective})
        return out

    def claude_goals(self, sessions, until):
        """{session: (its goal or None, why it is not known or None)}, by the reader of the Gateway, for as long as there is time."""
        out = {}
        for session in sessions:
            try:
                if (left := until - time.monotonic()) <= 0:
                    raise Stays(f'it was not read in {READS} s')
                if (copy := self.transcript('claude', session)) is None:
                    raise Stays('its transcript is not in moves.transcripts of claude')
                # `--earlier`: its console is another session's by now. A reader of before takes it for one more session, and says that it does not know it.
                which = ('--transcript', f'{session}={copy}') if len(list(copy.parent.parent.glob(f'*/{copy.name}'))) > 1 else ()
                done = self.t.run(sys.executable, '-B', self.reader(), '--projects', copy.parent.parent, *which, session, '--earlier', timeout=left)
                reads = json.loads(done.stdout) if done.stdout.startswith('{') else {}
                if session not in reads:
                    raise Stays(next((line for line in done.stderr.splitlines() if session in line), 'its reader failed').replace(f'unknown {session}: ', ''))
                out[session] = reads[session]['goal'], None
            except (Stays, OSError, ValueError, KeyError, subprocess.SubprocessError) as e:
                out[session] = None, f'it was not read in {READS} s' if isinstance(e, subprocess.TimeoutExpired) else str(e)
        return out

    def clear(self, key):
        """Takes its goals off, and gives the reads for the export. The clear says nothing of a goal that Claude keeps in its own transcript: that was read apart."""
        cleared = self.continuity('goal-clear', key)['reads']
        _, reads, left, _ = self.goals(key)
        if left:
            raise Stays('its goal is still there after its clear')
        return {**reads, **cleared}

    def copies(self, session):
        return [p for root in self.known['transcripts'].get('claude', []) for p in pathlib.Path(root).glob(f'*/{session}.jsonl')]

    def like(self, harness, key):
        """The Topic whose settings it gets: one of its own, or that of its harness."""
        name = self.conf['models'].get(key) or self.conf['models'].get(harness)
        if not name:
            raise Stays(f'no Topic is named as the model of one of {harness} (moves.models)')
        return self.t.Model(name)

    def next(self, key):
        """What the Gateway would use for its next turn, as the Gateway itself decides it: {harness, model, effort, temporary, seed} (src/continuity/next.rs)."""
        done = self.t.run(self.program, 'continuity', 'next', '--config', self.gateway, '--topic', key, timeout=60)
        if done.returncode:
            raise Passes(f'the Gateway that runs does not say what its next turn would run on (one from before `continuity next` cannot): {done.stderr.strip()[-300:]}')
        return json.loads(done.stdout)

    def opens(self, key, last):
        """On which harness it opens, the Topic whose settings it gets, and what crosses to it that its import does not carry: None, or
        {last, session, source: its transcript (these None for one that left no session), seed: what the Gateway has prepared for its next turn | None}.
        One that goes on in the same harness has `same`, and its transcript is looked for in `hands_over`."""
        n = self.next(key)
        harness = n['harness']
        prepared = {'last': None, 'session': None, 'source': None, 'seed': n['seed']} if last.session is None and (n['seed'] or not last.never) else None
        if last.never and not self.conf['models'].keys() & {key, harness}:
            # Nothing to go on with, and no model is named for what the owner has there: it opens like a new one, with all that those have, if they open there.
            model = self.t.Model(self.host.conf['model'])
            if (has := model.entry['conversation']['harness']) != harness:
                raise Stays(f'the Gateway has it go on in {harness}: no Topic is named as the model of one of {harness} (moves.models), and a new one opens on {has}')
            return harness, model, prepared
        # Of one whose session nobody here can read, and no turn names: what there is of its turns is what the Gateway kept, as with one that left no session.
        of_its_turns = {'last': last.harness, 'session': None, 'source': None, 'seed': n['seed']}
        turned = (f'the Gateway has it go on in {harness}' if last.never or last.harness == harness else f'its last turn was on {last.harness}, and the Gateway has it go on in {harness}' if last.session
                  else f'it has turns in the old engine and none left a native session, and the Gateway has it go on in {harness}')
        try:
            model = self.like(harness, key)
        except Stays as e:
            raise (e if last.never or last.session else Stays(f'{turned}: {e}')) from None
        # Its entry runs on what its model runs on, and the memory, the gate and its history are of `harness`.
        if (has := model.entry['conversation']['harness']) != harness and has in KNOWN:
            raise Stays(f'{turned}, and {model.name}, which is named as the model of it (moves.models), runs on {has}')
        whose = last.session and (other := self.of_another(key, last.session)) and f'the Gateway has that session for {other} too, and no turn says whose it is'
        if last.harness == harness and not whose:
            return harness, model, {'last': harness, 'session': last.session, 'source': None, 'seed': None, 'same': True} if last.session else None
        if last.harness == harness:
            return harness, model, {**of_its_turns, 'lacks': whose}
        if n['temporary']:
            raise Stays(f'{turned}, with a model that was chosen for some turns only ({n["temporary"]} are left): /model keep or /model return in the Topic')
        if n['unread']:
            raise Stays(f'{turned}, and with which model or effort is not known: {n["unread"]}')
        # What the Gateway does not set is the harness's own default, never what the model Topic has.
        adapter, args = model.entry['adapter'], []
        given = iter(adapter.get('args', []))
        for a in given:
            pair = [a, *([v] if a == '--option' and (v := next(given, None)) is not None else [])]
            if len(pair) == 1 or pair[1].split('=', 1)[0] not in ('model', 'effort'):
                args += pair
        args += [a for option in ('model', 'effort') if n[option] for a in ('--option', f'{option}={n[option]}')]
        model.entry = {**model.entry, 'adapter': {**adapter, 'args': args}}
        if not last.session:
            return harness, model, prepared
        if whose:
            return harness, model, {**of_its_turns, 'lacks': whose}
        try:
            source = self.source(turned, last.harness, last.session)
        except Stays as e:
            if self.named_by_a_turn(key, last.session):
                raise
            return harness, model, {**of_its_turns, 'lacks': str(e).removeprefix(f'{turned}: its history cannot be handed over whole, because ')}
        return harness, model, {'last': last.harness, 'session': last.session, 'source': str(source), 'seed': n['seed']}

    def named_by_a_turn(self, key, session):
        """Whether a turn of it names that session. If none does, the Gateway has it from the conversation (`codex_thread_id`: the one that Codex goes on with
        there, and `continuity goals` gives it as the last one, src/continuity.rs, native_reference)."""
        return bool(self.host.read(self.host.conf['old_store'], 'SELECT 1 FROM turns t JOIN sessions s ON s.id = t.session_id WHERE s.chat_id = ? AND s.thread_id = ? AND t.native_thread_id = ? LIMIT 1',
                                   *key.split(':'), session))

    def of_another(self, key, session):
        """Another conversation that the Gateway has that session for, if no turn of this one names it: then nothing says whose it is."""
        if self.named_by_a_turn(key, session):
            return None
        chat, thread = key.split(':')
        rows = self.host.read(self.host.conf['old_store'], "SELECT s.chat_id || ':' || s.thread_id FROM sessions s WHERE (s.codex_thread_id = ?1 OR EXISTS (SELECT 1 FROM turns t WHERE t.session_id = s.id"
                              ' AND t.native_thread_id = ?1)) AND NOT (s.chat_id = ?2 AND s.thread_id = ?3) LIMIT 1', session, chat, thread)
        return rows[0][0] if rows else None

    def source(self, turned, last, session):
        """The transcript of its last session. Whoever goes on elsewhere has nothing else of what was said there word for word."""
        if last not in ('claude', 'codex'):
            raise Stays(f'{turned}: its history cannot be handed over whole, because nothing here reads the transcripts of {last}')
        if (found := self.transcript(last, session)) is None:
            raise Stays(f'{turned}: its history cannot be handed over whole, because the transcript of its session is not in moves.transcripts of {last}')
        return found

    def transcript(self, harness, session):
        return copy_of(harness, session, self.known['transcripts'].get(harness, []))

    def hands_over(self, crosses, out):
        """All that was said in its last session, readable for any harness, as when an entry changes its own (daimon-entry switch-harness). One that answered
        nothing there crosses too, with what it was given, and `kept` beside it: what it has from before is there. Not if
        the Gateway has a completed turn of that session: then the transcript is not whole."""
        if not crosses['session']:
            return crosses
        if crosses.get('same'):
            return self.goes_on(crosses, out)
        turned = f'its last turn was on {crosses["last"]}, and it goes on elsewhere: its history cannot be handed over whole'
        for what in ('export', 'verify'):
            done = self.t.run(sys.executable, '-B', TRANSCRIPT, what, crosses['source'], out, timeout=60)
            if done.returncode:
                raise Stays(f'{turned}: {(done.stderr or done.stdout).strip()[-200:]}')
            if what == 'export':
                said = json.loads(done.stdout)
        if not said['turn_inputs'] and said['answers'] or not said['answers'] and self.completed(crosses['session']):
            raise Stays(f'{turned}: its transcript has {said["turn_inputs"]} messages and {said["answers"]} answers')
        if not said['answers']:
            if said['turn_inputs']:
                return {**crosses, 'to': str(out), 'inputs': said['turn_inputs'], 'answers': 0, 'last_exchange': {'transcript': said['last'], 'gateway': self.completed(crosses['session'])}}
            out.unlink()  # nothing was said there
            return {**crosses, 'session': None, 'lacks': 'it is there, and nothing was said in it'}
        began = time.monotonic()
        quoted, _ = self.unless_late(TRANSCRIPT, 'last', crosses['source'])
        return {**crosses, 'to': str(out), 'inputs': said['turn_inputs'], 'answers': said['answers'], 'quoted': quoted, 'spent': time.monotonic() - began,
                'last_exchange': {'transcript': said['last'], 'gateway': self.completed(crosses['session'])}}

    def goes_on(self, crosses, out):
        """The same for one that goes on in the same harness. It never holds the move: without it, `lacks` says why."""
        began = time.monotonic()
        said, lacks = self.unless_late(pathlib.Path(__file__).resolve(), crosses['last'], crosses['session'], out, *self.known['transcripts'].get(crosses['last'], []))
        if said is None:
            out.unlink(missing_ok=True)  # half written
        got = {'lacks': lacks} if said is None else {'to': str(out), 'inputs': said['turn_inputs'], 'answers': said['answers'], 'quoted': said['quoted']}
        return {**crosses, **got, 'spent': time.monotonic() - began,
                'last_exchange': {'transcript': said and said['last'], 'gateway': self.completed(crosses['session']), **({'why': lacks} if said is None else {})}}

    def unless_late(self, program, *args):
        """(What a reading that a move may do without gives, or None, and why not)."""
        try:
            done = self.t.run(sys.executable, '-B', program, *args, timeout=READS)
            return (None, done.stderr.strip()[-300:]) if done.returncode else (json.loads(done.stdout), None)
        except subprocess.TimeoutExpired:
            return None, f'it was not read in {READS} s'
        except (OSError, ValueError) as e:
            return None, type(e).__name__

    def completed(self, session):
        """When the last turn of that native session that the Gateway has as completed was, or None. It is told beside the last one of the transcript and
        decides nothing where that one has an answer: these are the times at which the Gateway wrote its row, and it has completed rows, with the session's name, of what ran nowhere
        there (an answer of the new core, src/store/new_core.rs) or was noted after it ran (src/store/workflows/native_returns.rs)."""
        rows = self.host.read(self.host.conf['old_store'], "SELECT started_at, completed_at FROM turns WHERE native_thread_id = ? AND status = 'completed' ORDER BY id DESC LIMIT 1", session)
        return dict(zip(('started_at', 'completed_at'), rows[0], strict=True)) if rows else None

    def history(self, key, last, crosses, name):
        """What it gets to read of before, in files that begin with `name`: `hands_over`; beside it, where that has no answer, all that the Gateway kept of its
        turns; and always, whatever became of its transcript, the last answer if no turn has it (`apart`: where it is)."""
        if not crosses:
            return crosses
        answer = None if last.never else self.detached(key)
        if answer:
            self.t.private(apart := name.with_name(f'{name.name}.answer.md'), f'### The last answer that the Gateway has for this conversation\n\n{answer}\n')
            crosses = {**crosses, 'apart': str(apart)}
        out = name.with_name(f'{name.name}.previous.md')
        try:
            crosses = self.hands_over(crosses, out)
        except Stays as e:
            if self.named_by_a_turn(key, crosses['session']):
                raise
            out.unlink(missing_ok=True)
            crosses = {**crosses, 'session': None, 'lacks': str(e)}
        if crosses.get('same') or last.never or crosses['session'] and crosses['answers']:
            return crosses
        kept = self.kept(key, name.with_name(f'{name.name}.turns.md'), 'No answer is recorded in this row.' if answer else 'It has no answer.')
        return {**crosses, 'kept': kept['to'], 'turns': kept['turns']}

    def detached(self, key):
        """The last answer that the Gateway has for it, if it is with none of its turns, or None. The Gateway keeps it before it delivers it, and a turn that
        fails after that is left without it (src/app/turns.rs, finalize_foreground_turn), delivered or not. Whether a transcript has it is not looked at:
        a harness writes one answer in several ways, and one that is told twice is better than one that is lost."""
        at = key.split(':')
        [(last,)] = self.host.read(self.host.conf['old_store'], 'SELECT max(last_assistant_text) FROM sessions WHERE chat_id = ? AND thread_id = ?', *at)
        rows = self.host.read(self.host.conf['old_store'], 'SELECT t.assistant_text FROM turns t JOIN sessions s ON s.id = t.session_id WHERE s.chat_id = ? AND s.thread_id = ?', *at)
        return last if (last or '').strip() and last.strip() not in {(said or '').strip() for said, in rows} else None

    def kept(self, key, out, none):
        """What the Gateway keeps of all its turns, word for word: of one that left no native session nothing else has it. `none`: what is said of a row with no answer."""
        rows = self.host.read(self.host.conf['old_store'], 'SELECT t.id, t.started_at, t.status, t.prompt, t.assistant_text FROM turns t JOIN sessions s ON s.id = t.session_id'
                              ' WHERE s.chat_id = ? AND s.thread_id = ? ORDER BY t.id', *key.split(':'))
        self.t.private(out, '\n'.join(f'### Turn {id}, {at}, {status}\n\nIt was given:\n\n{asked}\n\n' + (f'The Gateway has as its answer:\n\n{said}\n' if said else f'{none}\n')
                                      for id, at, status, asked, said in rows))
        return {'to': str(out), 'turns': len(rows)}

    def one_door(self, key, entry):
        """That the Gateway will look for its requests at the door that its entry opens: one named by hand in `doors` wins over `new_topic_door`."""
        flag = tomllib.loads(self.gateway.read_text()).get('engine_flag', {})
        named, own = flag.get('doors', {}).get(key) or flag.get('new_topic_door', '').replace('{thread}', key.split(':')[1]), json.loads(entry.read_text()).get('door')
        if not named or not own or pathlib.Path(named).resolve() != pathlib.Path(own).resolve():  # a link to it is as good
            raise Stays(f'the Gateway would look for its door at {named or "no place"} ([engine_flag] of its gateway.toml), and its entry opens {own or "none"}: nothing asked of it would reach it')

    def report(self, key, entry, out, given_to, sessions):
        self.one_door(key, entry)
        own = self.conf.get('own', {}).get(key, [])
        copies = [p for s in sessions for p in self.copies(s)]
        logs = [a for d in self.conf.get('mcp_logs', ()) for a in ('--mcp-logs', d)]
        done = self.host.report(key, entry, out, given_to, *own, *logs, *(['--session', *copies] if copies else []))
        if done.returncode or not out.is_file():
            raise Stays(f'its acceptance report did not pass: {(done.stderr + done.stdout).strip()[-1500:]}')
        said = json.loads(done.stdout)
        if not given_to and not own:  # its class has to take it too, and says if it was stopped
            said = self.host.flagged('class', key, out)
        return said

    def bundle(self, key, reads, out):
        """An export with its reads, and what of it would refuse the move."""
        given = out.with_name('native-goals.json')
        self.t.private(given, json.dumps(reads))
        out.unlink(missing_ok=True)
        try:
            self.continuity('export', key, '--out', out, '--native-goals', given, '--floor-gb', str(int(self.host.conf['disk_gb'])), *self.media())
        finally:
            given.unlink()
        done = self.movable(out)
        if done.returncode:
            raise Stays(f'its export cannot be read: {done.stderr.strip()[-200:]}')
        said = json.loads(done.stdout)
        return said

    def media(self):
        """Where the voices that left the old store are, and which ones were already missing before any move."""
        given = (('--media-archive', self.conf.get('media_archive')), ('--already-missing', self.conf.get('missing')))
        return [a for option, path in given if path for a in (option, path)]

    def movable(self, bundle):
        """What of an export would refuse its move. The list of what is pending goes beside it, with words of the conversation."""
        return self.t.run(self.t.RELEASES / self.host.release / 'bin/daimon-entry', 'movable', bundle, bundle.with_name('pending.json'), timeout=120)

    def closes(self, at, record=None):
        """What is pending in the old engine, by what becomes of it: closed, asked (somebody waits for it: it crosses), cut (it started: whoever
        asked is told). With `record` it is done, and written there how to undo it; without it nothing is."""
        listed = at / 'pending.json'
        what = ('close', self.host.conf['old_store'], listed, record, self.host.flag[1], '--crossing') if record else ('check', self.host.conf['old_store'], listed, self.host.flag[1])
        try:
            done = self.t.run(sys.executable, '-B', CLOSE, *what, timeout=60)
        finally:
            listed.unlink(missing_ok=True)
        if done.returncode:
            raise Passes(f'PENDING: {(done.stdout or done.stderr).strip()[-400:]}')
        return json.loads(done.stdout)['as']

    def reopen(self, r, at):
        """What the closing act of a move that did not happen closed, as it was."""
        record = at / f'handover-{r["id"]}.closed.json'
        if not record.exists():
            return
        done = self.t.run(sys.executable, '-B', CLOSE, 'reopen', self.host.conf['old_store'], record, self.host.flag[1], timeout=60)
        said = json.loads(done.stdout) if done.stdout.startswith('{') else {}
        r['reopened'] = {'reopened': said.get('reopened'), 'left_alone': len(said.get('left_alone', ()))} if said.get('ok') else None
        if r['reopened'] is None:  # `after` tries again: the record stays where it is
            self.host.troubles.append(f'{r["name"]} did not move, and what was closed for it is not open again: {(said.get("error") or done.stderr)[-200:]}')
        else:
            self.puts_away(record, at / 'aborted')

    @staticmethod
    def lives(session):
        """Whether a process of this host still has its native session."""
        if session is None:
            return False
        for path in pathlib.Path('/proc').glob('[0-9]*/cmdline'):
            try:
                if session.encode() in path.read_bytes():
                    return True
            except OSError:
                continue
        return False

    def measure(self, key, title, runs=False):
        """Whether it could move now, and why not. It changes nothing of the Topic. `runs`: a turn of it was seen at work."""
        at = self.work / key.split(':')[1]
        at.mkdir(mode=0o700, parents=True, exist_ok=True)
        v = {'conversation': key, 'name': title, 'release': self.host.release, 'conf': self.conf, 'at': int(time.time()), 'turn': self.turn(key), 'moves': False, 'why': None,
             'seq': self.held.get(key, {}).get('seq'), 'person': self.held.get(key, {}).get('person', True)}
        before = self.verdict(key)
        try:
            if key in self.host.entries():
                raise Stays('somebody prepared an entry for it by hand')
            if runs or self.runs(key):
                v['runs'] = True
                raise Stays('PENDING: a turn of it has not ended in the old engine')
            last, reads, goals, sessions = self.goals(key)
            if self.lives(last.session):
                raise Passes('a process of this host still has its native session')
            harness, model, crosses = self.opens(key, last)
            v.update(harness=harness, **({'last_harness': last.harness} if crosses and crosses['session'] and not crosses.get('same') else {}), goals=[{'whose': g['whose'], 'status': g['status']} for g in goals])
            earlier = self.earlier(key, last, goals)
            v.update(earlier_goals=[{'whose': g['whose'], 'status': g['status']} for g in earlier['goals']], earlier_goals_unread=len(earlier['unread']))
            self.memory.takes(self.memory.read()[2], key, self.state / f'daimon-t{key.split(":")[1]}/entry.json', model.entry['being'], harness, self.conf['transcripts'].get(harness))
            # The same files that its move would have, and the same way to judge them.
            shutil.rmtree(at / 'staged', ignore_errors=True)
            (at / 'staged').mkdir(mode=0o700)
            self.host.stage(f't{key.split(":")[1]}', at / 'staged', {'conversation': key, 'name': title, 'opened': []}, model,
                            {'bundle': str(at / 'staged/bundle.json.gz'), 'seed_file': str(at / 'staged/seed.md'), 'left': self.language})
            v['class'] = self.report(key, at / 'staged/entry.json.next', at / 'acceptance.json', None, sessions).get('class')
            spent = 0
            if crosses:
                crosses = self.history(key, last, crosses, at / 'staged/handover')
                v['last_exchange'], spent = crosses.get('last_exchange'), crosses.get('spent', 0)  # bounded apart (READS), and no reason to stay
            self.bundle(key, reads, at / 'probe.json.gz')
            v['left'] = self.closes(at)
            if (took := time.time() - v['at'] - spent) > MEASURES:
                raise Stays(f'its report and its export take {took:.0f} s here, and a move has {LEASE} for all')
            v['moves'] = True
        except (Stays, self.t.Refused, self.t.Broken, OSError, ValueError, KeyError, subprocess.SubprocessError) as e:
            v['why'] = f'{"" if isinstance(e, Stays) else type(e).__name__ + ": "}{e}'[-1800:]
            # One that took too long would take as long again.
            if isinstance(e, (Passes, self.t.Broken, OSError, subprocess.SubprocessError)) and not isinstance(e, subprocess.TimeoutExpired):
                v['passes'] = 1 + (before.get('passes', 0) if before.get('turn') == v['turn'] else 0)
        finally:
            v['seconds'] = round(time.time() - v['at'])
            for name in ('probe.json.gz', 'pending.json'):
                (at / name).unlink(missing_ok=True)
            shutil.rmtree(at / 'staged', ignore_errors=True)
        self.t.private(at / 'verdict.json', json.dumps(v, indent=1) + '\n')

    # ---- one move --------------------------------------------------------

    def tick(self):
        """True when it did a move or ended one: then this tick ends."""
        if self.conf is None:
            if (self.work / 'leave.json').exists():  # it was switched off: whoever had leave stays
                self.host.flagged('may-move', 0)
                self.host.flagged('stays')  # nobody says now which ones stay
                (self.work / 'leave.json').unlink()
            if not self.records():
                return False
        else:
            said = self.host.flagged('held', self.human)
            self.off, self.held = said['off'], {w['conversation']: w for w in said['held']}
            if (stay := self.staying()) != said.get('stays', stay):
                self.host.flagged('stays', *stay)
            for key in stay:  # the Gateway tells its person in moments; Telegram may not take it
                if self.off and (w := self.held.get(key)) and w.get('person', True) and time.time() - w['since'] / 1000 > LOOKS:
                    self.host.troubles.append(f'{key} stays, and what its person wrote waits: they were not told yet that nobody answers there. The log of the Gateway says why')
        for m in self.host.flagged('moves'):
            key, name = m['conversation'], f't{m["conversation"].split(":")[1]}'
            r = self.last(key)
            if r.get('id') == m['id'] and r['state'] in ('moved', 'aborted'):
                self.after(r, m)
                continue
            at = self.state / f'daimon-{name}'
            at.mkdir(mode=0o700, exist_ok=True)
            with self.t.locked(at) as lock:
                if lock is None:
                    continue
                if (before := r).get('id') != m['id']:
                    # What began it, as the store kept it then: what waits now may be something else. A Gateway from before that kept nothing, and
                    # moved one that slept only by its person's words, which still wait.
                    held = m.get('cause') or ((was := self.held.get(key)) and was.get('person', True) and was) or None
                    asleep = m.get('by') == 'sweep'
                    known = held or not self.off or asleep
                    r = {'id': m['id'], 'conversation': key, 'name': self.verdict(key).get('name') or name, 'state': 'moving', 'began': m['at'], 'release': self.host.release, 'steps': [], 'goals': [],
                         'with': self.conf, 'cleared': False, 'added': [], 'memory': None, 'class': None, 'why': None, 'scenario': None, 'said': {},
                         # One that slept: what came last is what has to be answered, and how many times it was tried for that.
                         'slept': self.off, **({k: held[k] for k in ('seq', 'dedup', 'person', 'asked') if k in held} if held else {} if known else {'person': False, 'asked': []}),  # nothing of one of the sweep: an opener of before says who commissioned it
                         **({'by': 'sweep', 'closed': key in (self.conf or self.known)['stay'], 'carries': m.get('carries', [])} if asleep else {})}
                    r['tries'] = (before.get('tries') or 0) + 1 if before.get('state') == 'aborted' and not (self.newer(held, before) if held else before.get('seq')) else 1
                    # One that ended by itself long ago, with nobody here: its message has its answer, and a word about it now would only confuse.
                    r['silent'] = m['state'] == 'aborted' and time.time() - m['at'] / 1000 > 2 * LEASE or not known or asleep
                    r['why'] = None if known else 'nothing says what began it'
                    self.keep(r)
                    if m['state'] == 'begun' and self.conf is not None and known:
                        # The person of one that slept read already that it is being opened. One of a commission wrote nothing.
                        with self.slow(m, at) if not self.off and r.get('person', True) else contextlib.nullcontext():
                            self.move(r, name, at, lock)
                # Whatever happened, the store says how it is: one half way is ended here.
                self.ends(r, name, at, lock)
            if r.get('scenario') == 'asleep':  # its lock is free now
                self.after(r, m)
            return True
        if self.conf is not None:
            self.leave()
        return False

    @contextlib.contextmanager
    def slow(self, m, at):
        """While it moves: one sentence in the Topic, SLOW seconds after its message came. The bot says it, not the core: it is no answer to it."""
        over, told, app = threading.Event(), at / f'handover-{m["id"]}.told', self.in_app(m['conversation'])

        def says():
            wait = m['at'] / 1000 + SLOW - time.time()
            while not over.wait(max(0, wait)):
                try:
                    if next(n['state'] for n in self.host.flagged('moves') if n['id'] == m['id']) in ('flipped', 'released', 'aborted'):
                        return
                    if not app:
                        told.touch(exist_ok=False)  # before it is said: never twice. In the app its id does it
                    end, wait = self.host.post(m['conversation'], MOVING.get(self.language, MOVING['en']), lambda: None, f'move-{m["id"]}-slow')
                    if end or wait is None:
                        return
                    told.unlink(missing_ok=True)  # Telegram takes nothing now
                except (OSError, self.t.Broken, subprocess.SubprocessError, StopIteration):
                    return
        teller = threading.Thread(target=says)
        teller.start()
        try:
            yield
        finally:
            over.set()
            teller.join()

    def keep(self, r):
        self.t.private(pathlib.Path(r['file']) if 'file' in r else self.state / f'daimon-t{r["conversation"].split(":")[1]}/move.json', json.dumps(r, indent=1) + '\n')

    def step(self, r, what, **more):
        r.update(more, steps=[*r['steps'], [what, int(time.time())]])
        self.keep(r)

    def move(self, r, name, at, lock):
        h, key, id, asleep = self.host, r['conversation'], r['id'], r.get('by') == 'sweep'
        ends = time.time() + LEASE
        try:
            h.flagged('renew', id, LEASE * 1000)
            if why := self.excluded(key, asleep):
                raise Stays(why)
            if why := (h.full() or {}).get('en'):
                raise Passes(why)
            if (at / 'entry.json').exists():
                raise Stays('somebody prepared an entry for it by hand')
            last, reads, goals, sessions = self.goals(key)
            if self.lives(last.session):
                raise Stays('a process of this host still has its native session')
            harness, model, crosses = self.opens(key, last)
            earlier = self.earlier(key, last, goals)
            seed, bundle = at / 'seed/move.md', at / f'handover-{id}.json.gz'
            seed.parent.mkdir(mode=0o700, exist_ok=True)
            # Written before they are there: an abort takes away the ones of this move, and none of before.
            made = [f for f in ('control.secret',) if releases.in_app(model.entry) and not (at / f).exists()]
            self.step(r, 'report', made=made)
            h.stage(name, at, {'conversation': key, 'name': r['name'], 'opened': []}, model, {'bundle': str(bundle), 'seed_file': str(seed), 'left': self.language})
            if asleep:  # beside the bundle: `entry.json` outlives the move, and an earlier release refuses there what it does not know
                self.t.private(at / f'handover-{id}.asleep.json', json.dumps({'closed': 'moves.stay'} if r.get('closed') else {}))
            r['class'] = self.report(key, at / 'entry.json.next', at / 'acceptance.json', id, sessions).get('class')
            self.step(r, 'rest')
            h.flagged('at-rest', id)
            if not self.continuity('prepare-r2', key).get('crosses'):
                raise Stays('this Gateway does not hand over what a Topic leaves open')
            # What is pending is known, and closed, before its goal is touched.
            self.bundle(key, reads, bundle)
            self.step(r, 'close')
            r['left'] = self.closes(at, at / f'handover-{id}.closed.json')
            if not goals and any(r['left'].values()):
                self.bundle(key, reads, bundle)
            (at / 'pending.json').unlink(missing_ok=True)
            # Before the flip, so that no Topic can be moved and not enrolled. `ends` takes it out again if there is no flip.
            roots = self.conf['transcripts'].get(harness)
            self.step(r, 'memory', added=['watch'] * (str(at / 'entry.json') not in json.loads(self.memory.sueno.read_text())['watch']['entries']) if asleep else self.memory.adds(key, at / 'entry.json', model.entry['being'], harness, roots), sueno=[str(self.memory.sueno), self.memory.writes])
            if not asleep:  # `learns` does once it had a turn
                r['memory'], r['added'] = self.memory.enrol(key, name, at / 'entry.json', model.entry['being'], harness, roots, self.t.run)
            self.step(r, 'goal', goals=goals, earlier=earlier)
            if goals:
                self.t.private(at / f'handover-{id}.goals', json.dumps(self.found))
            crosses = self.history(key, last, crosses, at / f'handover-{id}')
            self.t.private(seed, self.seed(r, last, crosses and {**crosses, 'harness': harness}) + self.of_before(r, at))
            if text := self.notice(r):  # the core that takes it tells them, at its first turn (crates/daimon-entry/src/moved.rs)
                self.t.private(self.takes_off(r), text)
            if goals:
                r['cleared'] = True  # from here it may be: what is told is its text
                self.keep(r)
                reads = self.clear(key)
                self.bundle(key, reads, bundle)
            self.step(r, 'export')
            said = json.loads(self.movable(bundle).stdout)
            (at / 'pending.json').unlink(missing_ok=True)
            if said['pending']:
                raise Stays(f'PENDING: {said["pending"]} things came while it moved')
            if said['goal']:
                raise Stays(f'a goal is left: {said["goal"][:200]}')
            if self.lives(last.session):
                raise Stays('a process of this host still has its native session')
            # Its entry opens on `harness`. If that is not what the Gateway says now, or it does not say, it does not go on.
            if (now := self.next(key)['harness']) != harness:
                raise Passes(f'its entry was prepared for {harness}, and the Gateway has it go on in {now}')
            h.flagged('writer', id, 'not-declared')
            h.flagged('exported', id, said['sha256'])
            if ends - time.time() < 60:
                raise Stays('its export took too long')
            self.step(r, 'entry')
            if asleep:
                self.memory.slept(key, self.moment(r), at / 'entry.json')
            h.flagged('positioned', id)
            # The held entry imports, verifies, flips and releases by itself (crates/daimon-entry/src/handover.rs); this one only starts it.
            done = h.deploy('--open', name, lock=lock)
            r['why'] = f'deploy-topic.sh: {(done.stdout + done.stderr).strip()[-600:]}' if done.returncode else None
            self.step(r, 'deployed', up=done.returncode == 0)
        except (Stays, self.t.Refused, self.t.Broken, OSError, ValueError, KeyError, sqlite3.Error, subprocess.SubprocessError) as e:
            r.update(why=f'{"" if isinstance(e, Stays) else type(e).__name__ + ": "}{e}'[-1800:], passes=isinstance(e, Passes))
            self.keep(r)

    def of_before(self, r, at):
        """What the sweep closed of it, whoever moves it in the end, and the answers that nobody gave it."""
        key, carries = r['conversation'], r.get('carries') or []
        if not (carries or (self.state / f'daimon-open-topic/sweep/{key.split(":")[1]}.json').exists()):
            return ''
        import sweep
        return sweep.Sweep(self.host, self.t, self).seeds(key, at, carries)

    def notice(self, r):
        """What its person reads, once: the goal that the move took off, and those that earlier sessions left. Each with what is true of it."""
        n, before = self.language != 'es', [g['objective'] for g in (r.get('earlier') or {}).get('goals', ())]
        taken = [GOAL[n], *told] if (told := self.taken_off(r)) else []
        return '\n\n'.join([*taken, *([(SEVERAL[n].format(n=len(before)) if before[1:] else BEFORE[n]), *before] if before else [])])

    def takes_off(self, r):
        """Beside the bundle: what its new core tells the person of what the move took off."""
        return self.state / f'daimon-t{r["conversation"].split(":")[1]}/handover-{r["id"]}.taken-off.txt'

    def goal_told(self, r):
        """Whether its person was shown what the move took off: by what became of the notice of its core, where the app shows it by the word of the Gateway.
        With `cleared` it is an opener who tells it, and what it said is in the record."""
        if r['cleared']:
            return bool(texts := self.of_goal(r)) and r['said'].get('goal', {}).get('n', 0) >= len(texts)
        name = f'd-moved-{r["id"]}'
        parts = self.host.read(self.state / f'daimon-t{r["conversation"].split(":")[1]}/core/core.sqlite', "SELECT id, json_extract(body, '$.destination.surface'), json_extract(body, '$.state.state'),"
                               " json_extract(body, '$.state.action') FROM docs WHERE kind = 'delivery' AND (id = ? OR id LIKE ?)", name, f'{name}-p%')
        receipts = releases.receipts(self.host.flag[1], r['conversation']) if any(surface == 'web' for _, surface, *_ in parts) else {}
        return bool(parts) and all((surface != 'web' or bool(releases.shown(receipts.get(id)))) if state == 'published' else state == 'resolved' and action == 'settled' for id, surface, state, action in parts)

    @classmethod
    def of_goal(cls, r):
        """What an opener says of it, one message each."""
        parts = [t[i:i + PART] for t in cls.taken_off(r) for i in range(0, len(t), PART)]
        return ['\n\n'.join(GOAL), *parts] if parts else []

    @staticmethod
    def taken_off(r):
        """The goals that its person is told of. `native`: the Gateway's note of one of its harness's own."""
        return [g['objective'] for g in r['goals'] if g['status'] not in ('complete', 'native')]

    @staticmethod
    def seed(r, last, crosses=None):
        goals = '\n\n'.join(f'Its goal ({g["whose"]}, {g["status"]}), word for word:\n\n{g["objective"]}' for g in r['goals'])
        earlier = r.get('earlier') or {}
        left = '\n\n'.join(f'A goal of an earlier session ({g["whose"]}, {g["status"]}), word for word:\n\n{g["objective"]}' for g in earlier.get('goals', ()))
        unread = [f'{g["whose"]} {g["session"]}: {g["why"]}' for g in earlier.get('unread', ())]
        asleep = r.get('by') == 'sweep'
        by = 'a sweep of the ones that slept: nobody wrote, and what comes to you next may come much later' if asleep else 'the message that you answer now' if r.get('person', True) else f'a commission of {Moves.askers(r["asked"])}, which you get now: its person did not write'
        lacks = (crosses or {}).get('lacks') and not crosses.get('same')
        apart = (crosses or {}).get('apart')
        blank = 'A turn with no answer there has none recorded in its row, which does not say that it got none' if apart else 'What has no answer there got none from you'
        ran = (f'on {last.harness}. ' if lacks else f'on the native {last.harness} session {last.session}, which is kept and nobody writes any more. ' if last.session else 'with no turn yet. ' if last.never
               else 'where none of its turns left a native session: they failed before they had one, or never began. ')
        return (f'This conversation moved to the new core by itself, at {by}. Until here it ran in the old engine, '
                + ran + 'Its files, and what it left running outside its turns (a recording, a unit), are where they were: nothing of it was stopped or moved.\n'
                + (Moves.of_the_same(crosses) if crosses and crosses.get('same')
                   else f'\nThe Gateway had it set to go on in {crosses["harness"]}, so from here on it runs there, and that session is not yours: you have of it the last things that were said, and no more. '
                   f'All of what that session was given and what it answered, word for word ({crosses["inputs"]} and {crosses["answers"]}), is in {crosses["to"]}. Read there what you need before you say that something is not known or was not said.\n' if crosses and crosses['session'] and crosses['answers']
                   else f'\nThe Gateway had it set to go on in {crosses["harness"]}, so from here on it runs there. That session was given what is in {crosses["to"]}, word for word ({crosses["inputs"]}), and its transcript has no answer. '
                   f'What the Gateway keeps of all the turns of this conversation ({crosses["turns"]}), also from before that session, is in {crosses["kept"]}. {blank}: read both before you answer, and do not say that nothing was asked.\n' if crosses and crosses['session']
                   else (f'\nThe transcript of the {last.harness} session {last.session}, which the Gateway has for it, is not handed over: {crosses["lacks"]}.\n' if lacks else '')
                   + f'\nWhat was written in it is not lost: what the Gateway keeps of those turns ({crosses["turns"]}), word for word, is in {crosses["kept"]}. {blank}: '
                   'read it before you answer, and do not say that nothing was asked.\n' if crosses and not last.never else '')
                + (f'\nThe last answer that the Gateway has is with none of its turns: it is in {apart}. It may also be in the history that you have, and then it is the same one. Whether its person received it is not known: '
                   'do not say that they did, nor that they did not, and give it to them if it turns out that they do not know it.\n' if apart else '')
                + Moves.quoted((crosses or {}).get('quoted'))
                + (f'\nWhat the Gateway had prepared for its next turn:\n\n{crosses["seed"].strip()}\n' if crosses and crosses['seed'] else '')
                + (f'\nIt had a goal, which was taken off for the move. It is NOT set, and only the person sets it again, with /goal. {"They are told so with its text, once, by the system and not by you: you need not repeat it. " if Moves.taken_off(r) else ""}Do not go on with it by yourself.\n\n{goals}\n' if goals else '')
                + (f'\nEarlier sessions of this conversation left goals that did not end. They were not running, the move took nothing off, and they are NOT set: only the person sets one again, with /goal. '
                   f'They are told so with the text, once, by the system and not by you. Do not go on with them by yourself.\n\n{left}\n' if left else '')
                + (f'\nWhether these earlier sessions left a goal is not known: say so if you are asked.\n\n' + '\n'.join(f'- {u}' for u in unread) + '\n' if unread else ''))

    @staticmethod
    def of_the_same(crosses):
        if not crosses.get('to'):
            return (f'\nThe transcript of that session was not found whole ({crosses["lacks"]}). You have of it what the Gateway kept of its turns, and no more: what you said there '
                    'with no turn of the Gateway, when a task in the background ended for one, is not here. Do not say that something was not said: say that you do not have it.\n')
        return (f'\nYou go on in the same harness, in a new session: you have of that one the last things that were said, and no more. All of what it was given and what it answered, '
                f'word for word ({crosses["inputs"]} and {crosses["answers"]}), is in {crosses["to"]}. Read there what you need before you say that something is not known or was not said.\n')

    @staticmethod
    def quoted(said):
        """The last answers of the transcript, word for word (core_native_transcript.py last). What of them the Gateway has is not looked at, nor told."""
        if not said:
            return ''
        return ("\nThe last things that session's own transcript has, with their times (your complete answers); some may also be among the turns told further down:\n\n"
                + '\n'.join(f'- at {a["at"]}:\n`````\n' + a['text'].replace('`````', "'''''") + '\n`````\n' for a in said))

    def ends(self, r, name, at, lock):
        """How it ended is what the store says, never what a step returned."""
        h, key = self.host, r['conversation']
        now = next(m for m in h.flagged('moves') if m['id'] == r['id'])
        if now['state'] not in ('released', 'aborted', 'flipped'):
            done = self.t.run(*h.flag, 'abort', r['id'], (r['why'] or 'cut')[:300])  # refused if it flipped meanwhile
            now = next(m for m in h.flagged('moves') if m['id'] == r['id'])
            if done.returncode and now['state'] not in ('released', 'aborted', 'flipped'):
                raise self.t.Broken(f'the move of {name} cannot be ended: {done.stdout.strip()[-200:]}')
        if now['state'] == 'aborted':
            withdrawn = now['reason'] == WITHDRAWN
            r['why'] = now['reason'] if withdrawn else r['why'] or now['reason']
            # Only what this move put there, and it never served.
            units = [u for u in (f'daimon-{name}', f'daimon-{name}-relay') if (self.t.UNITS / f'{u}.service').exists()]
            if r['steps'] and units:
                if (done := h.deploy('--halt', name, lock=lock)).returncode:  # the next tick ends it
                    raise self.t.Broken(f'what the move of {name} opened did not stop: {done.stdout.strip()[-200:]}')
                self.t.systemctl('disable', *units)
                for u in units:
                    (self.t.UNITS / f'{u}.service').unlink()
                self.t.systemctl('daemon-reload')
            (at / 'aborted').mkdir(mode=0o700, exist_ok=True)
            # Each by itself: one that cannot be undone holds back none of the others.
            for what, needed, undo in (('its goal', r['cleared'], lambda: self.restore(r, at, now['reason'] == 'human stop')),
                                       ('its enrolment in the memory', r['added'], lambda: self.forget(r, at)),
                                       ('when it moved, in the memory', r.get('by') == 'sweep' and self.starts(r), lambda: Memory(*r['sueno']).slept(key, None)),
                                       ('what was closed for it', True, lambda: self.reopen(r, at))):
                try:
                    if needed:
                        undo()
                except Exception as e:  # noqa: BLE001
                    h.troubles.append(f'{name} did not move, and {what} is not as it was: {type(e).__name__}: {e}'[:400])
            for path in [at / 'core', at / 'release.json', at / 'entry.json', at / 'pending.json', at / 'mcp-servers.json', at / 'projects.json', at / 'seed/move.md', *at.glob('*.next'), *at.glob('handover-*')]:
                if path.exists() and not path.name.endswith('.closed.json'):
                    self.puts_away(path, at / 'aborted')
            for f in r.get('made', ()):
                (at / f).unlink(missing_ok=True)
            r.update(state='aborted', ended=int(time.time()), silent=r.get('silent') or withdrawn or now['reason'] == 'human stop')
            print(f'{name}: not moved: {r["why"]}')
        else:
            # From here it is a Topic of the new core like any other: open_topic.py starts it again if it is down, and says so if it cannot.
            asleep = r.get('by') == 'sweep'
            if not (at / 'opening.json').exists():
                # In seconds, unlike `began`. Its harness may take what waits while the start still waits for it to stay open: it opens from before its start on.
                starts = next((t for what, t in reversed(r['steps']) if what == 'entry'), int(time.time()))
                h.keep(at, {**self.t.new_record(key, r['name']), 'moved': r['id'], 'release': h.release, 'state': 'open' if r.get('up') else 'closed' if asleep else 'opening',
                            'opened': [starts] if r.get('up') else [], 'since': starts})
            facts = {'asleep': True} if asleep else Memory(*r['sueno']).facts(key, at / 'entry.json')
            if not asleep and not Memory.good(facts):
                h.troubles.append(f'{name} moved and its enrolment in the memory is not whole any more')
            r.update(state='moved', ended=int(time.time()), memory=facts, scenario='asleep' if asleep else 'runs',
                     cleared=r['cleared'] and not self.takes_off(r).exists())  # with `cleared` an opener tells it and the core does not (moved.rs); one of an earlier release that ends this leaves it
            print(f'{name}: moved{", asleep" if asleep else ""}')
        self.keep(r)
        self.after(r, now)

    @staticmethod
    def puts_away(path, to):
        """What a move that did not happen leaves. What it exported has its ID, and is kept: records name it, and it may be all that is left of what was
        said. The rest is of the last one alone, and takes the place of what was there. An end cut in the middle is done again, and finds here what it put."""
        there, n = to / path.name, 1
        if path.name.startswith('handover-'):
            while there.exists():
                there, n = to / f'{path.name}.{n}', n + 1
        elif there.is_dir():
            shutil.rmtree(there)
        path.rename(there)

    def forget(self, r, at):
        """Its enrolment in the memory, out again: what this move put, and no more."""
        Memory(*r['sueno']).leave(r['conversation'], at / 'entry.json', r['added'])
        r['added'] = []

    def restore(self, r, at, stopped):
        """Its goals as they were, or off and told. After a Stop of the person they are off: only the person begins that work again."""
        saved = at / f'handover-{r["id"]}.goals'
        if not saved.exists():  # an end that was cut put it away
            saved = at / 'aborted' / saved.name
        try:
            if stopped:
                r['cleared'] = bool(r['goals']) and len(self.goals(r['conversation'])[2]) < len(r['goals'])  # it may have come before the clear
            else:
                self.continuity('goal-restore', r['conversation'], '--from', saved, '--move', r['id'])
                r['cleared'] = False
            r['goal_left'] = 'stopped by the person' if stopped else 'as it was'
        except (Stays, OSError, ValueError, KeyError, subprocess.SubprocessError) as e:
            r['goal_left'] = f'off: {e}'[-600:]
        self.keep(r)

    def after(self, r, m):
        """What is left of one that ended: what the person is told, and whether the new core answered."""
        if r['state'] == 'aborted' and not r.get('silent'):
            if 'sleeps' not in r:
                r['sleeps'] = bool(r.get('slept')) and self.sleeps()
                self.keep(r)
            if r['sleeps']:
                more = r['tries'] <= len(self.retries)
                self.tells(r, r, self.plain(r['why']), more, r['id'])
                self.say(r, 'stays', [self.shuts(self.plain(r['why']), more)] if r.get('person', True) else [])
                if r['tries'] == 1 or not more:
                    self.calls(r, f'move:{r["id"]}', r['why'])
            else:
                self.say(r, 'stays', ['\n\n'.join(STAYS)] if r.get('person', True) else [])
        at = self.state / f'daimon-t{r["conversation"].split(":")[1]}'
        if r['state'] == 'aborted' and (at / f'handover-{r["id"]}.closed.json').exists():
            self.reopen(r, at)
            self.keep(r)
        if r['state'] == 'aborted' and r.get('added'):  # it could not be undone then
            self.forget(r, at)
            self.keep(r)
        if r['state'] == 'moved' and not r.get('person', True) and r.get('by') != 'sweep':
            self.say(r, 'woken', [WOKEN.get(self.language, WOKEN['en']).format(who=self.askers(r['asked']))])
        if r.get('scenario') == 'asleep' and not self.roused(r, m):
            return
        # The message that moved it is answered first.
        first = r['state'] == 'aborted' or r['scenario'] in ('passed', 'untested', 'unconfirmed') or r.get('let_go') or r['scenario'] == 'failed' and self.answered(r, m)
        if r['cleared'] and first:  # one that did not move and could not have it back; or that moved before its core told it
            self.say(r, 'goal', self.of_goal(r))
        left = at / f'core/handover/{r["id"]}.left-person.txt'
        if r['state'] == 'moved' and first and left.exists() and (text := left.read_text()):  # not there for one of the sweep: it is in its seed and in the report
            self.say(r, 'left', self.parts(text))
        if r['state'] == 'moved' and r['scenario'] == 'runs':
            self.prove(r, m)
        elif r['scenario'] == 'unconfirmed' and time.time() - r['ended'] < AGAIN and self.confirmed(r, m):  # somebody had it sent again
            r['scenario'] = 'passed'
            self.keep(r)
        if r['scenario'] == 'failed' and not r.get('woke'):
            r['woke'] = self.host.wake(f'move:{r["id"]}', self.wakes(r, 'It is up, and the message that moved it has not one answer.'), self.known and self.known['repairs'])
            self.keep(r)
        if r['scenario'] == 'failed' and not r.get('let_go'):
            if self.stopped(r['class']) or not r['class']:
                self.host.troubles.append(f'{r["name"]} moved and did not answer what moved it: no other Topic of its class moves until class-go')
            else:
                r['let_go'] = True  # somebody looked, and let the class go on
                self.keep(r)

    def roused(self, r, m):
        """One that moved asleep: whether something came since. That opens it like any other (open_topic.py), and is the scenario of its class. Until then its
        entry is closed, and one that moved closed goes on so until its person opens it. The words that waited there and went along with it came since too. A commission may be done before this looks."""
        key, at = r['conversation'], self.state / f'daimon-t{r["conversation"].split(":")[1]}'
        wrote = self.host.read(self.host.flag[1], f"SELECT seq, dedup, json_extract(payload, '$.x_control') IS NOT NULL OR kind = 'return' AND {TYPED} FROM journal"
                               f" WHERE conversation = ? AND (kind = 'human' OR {ROUTED}) AND (at >= ? OR taken_by = 'new')"
                               " AND COALESCE(json_extract(payload, '$.message.forum_topic_created'), json_extract(payload, '$.message.forum_topic_edited')) IS NULL ORDER BY 3, seq", key, self.human, m['at'])
        asked = [] if wrote else self.host.read(self.host.flag[1], "SELECT o.id, o.requester, c.name, o.created_at FROM obligations o LEFT JOIN conversations c ON c.id = o.requester"
                                                " WHERE o.executor = ? AND o.requester <> o.executor AND o.state <> 'withdrawn' AND o.created_at >= ? ORDER BY o.created_at", key, m['at'])
        came = bool(wrote or asked)
        # Stopped, or moved closed: that it says nothing is right, until the /resume of its person. With anything that waits there it is up, like any other.
        if self.host.rests(at, {'conversation': key}) and (came or owed(at / 'core/core.sqlite')['not_taken']):
            if not r.get('waits'):
                r['waits'] = True
                self.keep(r)
            return False
        if came:
            r.update(scenario='runs', ended=int(time.time()), roused=int(time.time()), person=bool(wrote), **({'seq': wrote[0][0], 'dedup': wrote[0][1]} if wrote else {}),
                     asked=[dict(zip(('id', 'requester', 'name', 'at'), a, strict=True)) for a in asked])
            self.keep(r)
            return True
        if self.opening(r) != 'closed':
            done = self.host.stop(at.name.removeprefix('daimon-'), at)
            if done.returncode not in (0, 3, 4):  # it is not idle yet, or another act on it goes on: the next tick
                self.host.troubles.append(f'{r["name"]} moved asleep and its entry is not closed: {(done.stdout + done.stderr).strip()[-200:]}')
        return False

    @staticmethod
    def parts(text):
        """A text in messages, each of whole lines."""
        out = ['']
        for line in text.splitlines(keepends=True):
            if len(out[-1]) + len(line) > PART:
                out.append('')
            out[-1] += line
        return [p.strip('\n') for p in out]

    def opening(self, r):
        return json.loads((self.state / f'daimon-t{r["conversation"].split(":")[1]}/opening.json').read_text())['state']

    def stopped(self, name):
        return any(c.get('class') == name and c.get('stopped') for c in self.host.flagged('classes'))

    def wakes(self, r, how):
        """What whoever repairs reads. No text of the conversation."""
        flag = ' '.join(map(str, self.host.flag))
        others = ''
        if r['class']:
            go = f'{flag} class-go {r["class"]}'
            others = (f'No other Topic of its class ({r["class"]}) moves until you give class-go, and only after the cause is repaired: {go}' if self.stopped(r['class']) else
                      f'Its class ({r["class"]}) is not stopped. If the message that moved it gets no answer it will be, and `{flag} classes` says so; then, only after the cause is repaired: {go}')
        name = f't{r["conversation"].split(":")[1]}'
        return (f'[Topic that moved · {name}]\nAttribution: open_topic.py, which moves the Topics of this host to the new core. This is not human speech, and this text was not sent to the person.\n\n'
                f'Topic "{r["name"]}" ({r["conversation"]}) moved to the new core and is not well. {how} {"Its message is kept in its journal" if r.get("person", True) else "The commission that opened it is kept by the Gateway"} and the old engine never takes it: there is no way back.\n\n'
                f'Read the cause in {self.state}/daimon-{name} (move.json, opening.json, relay.log) and in the journal of the unit daimon-{name}. Repair it. If its entry is down, run open_topic.py retry {name}: '
                f'the message is answered then, once. {others}'.rstrip())

    def say(self, r, what, texts):
        """Each text once; one that Telegram does not take now, on a later tick. In the app each has its id and its words kept before it is given: one that
        was cut there is given again as it was, and is the same one."""
        said = r['said'].setdefault(what, {'next': 0, 'n': 0, 'refused': 0})
        app = self.in_app(r['conversation'])
        while said['n'] < len(texts) and time.time() >= said['next'] and said['refused'] < self.t.POSTS:
            text, id = texts[said['n']], None
            if app:
                if 'gives' not in said:
                    said['gives'] = [f'move-{uuid.uuid4()}', text]
                    self.keep(r)
                id, text = said['gives']
            end, wait = self.host.post(r['conversation'], text, lambda: None, id)
            if end:
                said.pop('gives', None)
                said['n'] += 1
                if end == 'unknown':  # it may have arrived: not sent again, and no text says that it was read
                    said['unknown'] = said.get('unknown', 0) + 1
            else:
                said['refused'] += wait is None
                said['next'] = int(time.time() + (wait or self.t.AGAIN))
            self.keep(r)

    def in_app(self, key):
        """Whether this Topic has its person only in the app."""
        return releases.in_app(self.host.home(key))

    def answers(self, r, m):
        """(what came since it moved, how many answers of the new core what moved it has, and '' when every part of
        them is known to have arrived, `comes` while one waits or is on its way, `unsure` otherwise). One of a turn that completed counts however its parts travel; one of a turn that did not, only once a part arrived."""
        core = self.state / f'daimon-t{r["conversation"].split(":")[1]}/core/core.sqlite'
        came = [e for e in self.host.flagged('journal', r['conversation']) if e['at'] >= m['at']]
        if not r.get('person', True):  # what opened it is answered in the ledger, to whoever asked: the first word of the new core on it, and on nothing else
            opened = {a['id'] for a in r['asked']}
            return came, int(any(e['emitted_by'] == 'new' and e['obligation']['id'] in opened for e in self.host.flagged('obligations', r['conversation']))), ''
        # What the person sent to it from the app is no `human` item: the Gateway routed it, and says where it is answered.
        app = lambda e: ((e['payload'] or {}).get('return') or {}).get('surface') == 'web'  # noqa: E731
        first = r.get('dedup') or next(e['dedup'] for e in came if e['kind'] == 'human' or app(e))
        # Where the core hands a part to the Gateway for the app, it is published once that has it; it arrived when the Gateway says that the app shows it.
        # Every part of an answer has the same turn and covers the same: it is known to have arrived when each one is, or somebody settled it. Not
        # one that waits, is on its way or was dismissed.
        parts = self.host.read(core, "SELECT d.id, json_extract(d.body, '$.destination.surface'), json_extract(d.body, '$.turn'), json_extract(d.body, '$.state.state'), json_extract(d.body, '$.state.action'),"
                                 " (SELECT json_extract(t.body, '$.state.result.result') FROM docs t WHERE t.kind = 'turn' AND t.id = json_extract(d.body, '$.turn')) = 'completed'"
                                 " FROM docs d WHERE d.kind = 'delivery' AND json_extract(d.body, '$.kind') IN ('answer', 'file') AND EXISTS(SELECT 1 FROM json_each(d.body, '$.covers') c"
                                 " WHERE c.value IN (SELECT id FROM docs WHERE kind = 'original' AND json_extract(body, '$.dedup') = ?))", first)  # not a join: over a long history it takes minutes, and every tick waits
        receipts = releases.receipts(self.host.flag[1], r['conversation']) if any(surface == 'web' for _, surface, *_ in parts) else {}
        seen = lambda id: 'published' if releases.shown(it := receipts.get(id, '')) else 'sending' if it is None else 'not shown'  # noqa: E731
        parts = [(turn, seen(id) if (surface, state) == ('web', 'published') else state, *rest) for id, surface, turn, state, *rest in parts]
        arrived = lambda state, action: state == 'published' or state == 'resolved' and action == 'settled'  # noqa: E731
        turns = {turn for turn, state, action, completed in parts if completed or arrived(state, action)}
        left = {state for turn, state, action, _ in parts if turn in turns and not arrived(state, action)}
        return came, len(turns), 'comes' if left & {'pending', 'sending'} else 'unsure' if left else ''

    def answered(self, r, m):
        """One that failed, and was repaired since."""
        try:
            _, answers, left = self.answers(r, m)
            return answers > 0 and left != 'comes'
        except (StopIteration, sqlite3.Error):
            return False

    def confirmed(self, r, m):
        """One whose delivery was not known, and is since."""
        try:
            return self.answers(r, m)[1:] == (1, '')
        except (StopIteration, sqlite3.Error):
            return False

    def withdrawn(self, r):
        """Whether nothing is left to answer of the commissions that opened it: they were withdrawn, or ended, meanwhile."""
        try:
            return not r.get('person', True) and not self.host.read(self.host.flag[1], "SELECT 1 FROM obligations o WHERE id IN (SELECT value FROM json_each(?)) AND state = 'open'"
                                                                    " AND NOT EXISTS(SELECT 1 FROM obligation_events e WHERE e.obligation = o.id AND e.kind <> 'progress')", json.dumps([a['id'] for a in r['asked']]))
        except sqlite3.Error:
            return False  # not known: it is still owed

    def prove(self, r, m):
        """The scenario of its class, on the Topic itself: the message that moved it has one answer, published, of the new core.
        One of a completed turn whose delivery is not confirmed, whole or in a part, is an answer too: it holds nothing back, and it is `unconfirmed`, never passed.
        Every move is one, and until it ends no other Topic has leave."""
        at = self.state / f'daimon-t{r["conversation"].split(":")[1]}'
        core, down = at / 'core/core.sqlite', self.opening(r) == 'failed'
        try:
            came, answers, left = self.answers(r, m)
            runs = self.host.read(core, "SELECT count(*) FROM docs WHERE kind = 'turn' AND COALESCE(json_extract(body, '$.state.state'), '') NOT IN ('finished', 'withdrawn')")[0][0]
            # One that waits for its quota works too: the core goes on with it by itself at the reset.
            waits = "SELECT count(*) FROM docs WHERE kind = 'original' AND json_extract(body, '$.phase.phase') = '{}' AND {}"
            runs += self.host.read(core, waits.format('retained_unsent', "json_extract(body, '$.phase.reason') = 'quota'"))[0][0]
            spent = self.host.read(core, waits.format('reconciliation', "json_extract(body, '$.phase.cause.cause') = 'quota_after_work'"))[0][0]
            asked = [(e['payload'] or {}).get('x_control') or {} for e in came if e['kind'] == 'control']
            order = next((c for e in self.host.flagged('journal', r['conversation']) if e['dedup'] == r.get('dedup') and (c := (p := e['payload'] or {}).get('x_control') or
                          e['kind'] == 'return' and not p.get('files') and (p.get('text') or '').strip().startswith('/'))), None)
            stopped = any(c.get('command') in ('/stop', '/interrupt') or c.get('stop_phrase') for c in asked) or bool(self.host.read(
                core, "SELECT 1 FROM docs WHERE kind = 'conversation' AND json_extract(body, '$.stop.by.kind') = 'human' AND json_extract(body, '$.stop.at') >= ?", m['at']))
            rests = self.host.rests(at, {'conversation': r['conversation']})
        except (StopIteration, sqlite3.Error):
            answers = left = runs = stopped = spent = rests = 0
            order = None
        late = time.time() - max(r['ended'], r.get('ran', 0)) > PROVES
        if answers == 1 and (left != 'comes' or late and not runs):
            r['scenario'] = 'unconfirmed' if left else 'passed'
        elif answers == 1:  # a part of it is on its way
            if runs:
                r['ran'] = int(time.time())
        elif not (answers or runs) and (self.withdrawn(r) or (stopped or order or spent) and not down):
            r['scenario'] = 'untested'  # what opened it was withdrawn (one that is down is repaired all the same: open_topic.py wakes who does), the person stopped it, its quota ran out in the middle (the core tells them), or what opened it was a command, which has no turn: no failure, and nothing seen. The next one of its class is the test again
        elif rests and not (answers or down):
            r['ran'] = int(time.time())  # a Stop from before holds it: that it says nothing is right, until its person sends /resume
        elif answers > 1 or down or not runs and late:
            r.update(scenario='failed', woke=r.get('woke') or down)  # for one that is down, open_topic.py wakes who repairs
            if r['class']:
                self.host.flagged('class-stop', r['class'], f'{r["conversation"]} moved, and the {"message that moved" if r.get("person", True) else "commission that opened"} it has {answers} answers')
        elif runs:
            r['ran'] = int(time.time())
        else:
            return
        self.keep(r)

    def list(self):
        """What moves at its next message and what does not, with why. Never a text of a conversation."""
        for key, title in self.topics():
            v, last, why = self.verdict(key), self.last(key), self.excluded(key)
            print(json.dumps({'conversation': key, 'name': title, 'moves': bool(v.get('moves')) and not why, 'why': why or (v.get('why') if v else 'not measured yet'), 'goals': v.get('goals'), 'earlier_goals': v.get('earlier_goals'), 'left': v.get('left'),
                              'class': v.get('class'), 'last': {k: last.get(k) for k in ('state', 'why', 'ended')} if last else None}, ensure_ascii=False))
        for r in self.records():
            if r['state'] == 'moved':
                print(json.dumps({'conversation': r['conversation'], 'name': r['name'], 'moved': r['ended'], 'scenario': SCENARIO.get(r['scenario'], r['scenario']), 'memory': r['memory'], 'steps': [s for s, _ in r['steps']]}, ensure_ascii=False))


if __name__ == '__main__':
    try:
        previous(*sys.argv[1:])
    except Exception as e:  # noqa: BLE001 what is told of it goes to a daimon: no line of the code, nor of a transcript
        sys.exit(str(e) if isinstance(e, (Stays, OSError)) else f'its reader failed: {type(e).__name__}')
