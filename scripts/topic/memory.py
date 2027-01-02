"""Every Topic of this being is in the memory kit's harvest, or is named as left out, with why. open_topic.py runs this on each tick, with the `moves` of its
configuration; without them it does nothing: nobody said where the memory is, and this host may have none.

  moves.sueno          the sueno.json of the memory kit, and
  moves.writes         who writes in the memory by hand what its harvest answers
  moves.transcripts    {harness: [directories where its native sessions are]}
  moves.not_harvested  optional: {CHAT:THREAD: why}, the Topics that the memory's harvest does not ask. What the person says in one still counts as awake.
                       It is kept in the sueno.json too: the kit does not read by itself what one of these lived before

One that came from before the core with nobody writing (`by` sweep in its move.json) is in `asleep` of the sueno.json, and no sleep asks it until it has a turn.
"""
import contextlib
import json
import os
import pathlib
import shutil
import sqlite3
import subprocess
import sys

import releases

LOOKBACK = 30  # days: row mem-moved-harvest


class Out(Exception):
    """It cannot be enrolled, and why: for the alert."""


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
        """What the row asks to check and write."""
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
            raise Out(f'the harvest looks back {profile["budget"].get("initial_lookback_days")} days for a new Topic, not {LOOKBACK}')
        if not self.writes:
            raise Out('nobody is named to write in the memory what its harvest answers (moves.writes)')
        source = next((s for s in self.sources(profile) if str(s.get('owner')).casefold() == being.casefold()), None)
        if source is None:
            raise Out(f'the harvest profile has no source of {being}')
        there = [e for s in self.sources(profile) for e in s.get('entries') or [] if e.get('conversation') == key]
        if any(e['entry'] != str(entry) for e in there):
            raise Out('the harvest profile has this Topic with another entry')
        if harness != 'antigravity' and not (source.get('transcript_roots') or {}).get(harness) and not roots:
            raise Out(f'the harvest does not know where the {harness} transcripts are (moves.transcripts)')
        return source, there

    def adds(self, key, entry, being, harness, roots):
        """What `enrol` puts: what somebody else had put stays."""
        sueno, _, profile = self.read()
        source, there = self.takes(profile, key, entry, being, harness, roots)
        # Its transcripts have to be found. Antigravity's are in the entry's own state.
        roots_of = harness != 'antigravity' and not (source.get('transcript_roots') or {}).get(harness)
        return ['profile'] * (not there) + [f'roots:{harness}'] * roots_of + ['watch'] * (str(entry) not in sueno['watch']['entries'])

    def enrol(self, key, name, entry, being, harness, roots, run):
        """Puts it in both files, asks the kit whether it takes them, and reads them again. (what this added)"""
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
                raise Out(f'the memory kit does not take its enrolment: {(done.stderr or done.stdout).strip()[-200:] or facts}')
        except (Out, OSError, ValueError, KeyError, subprocess.SubprocessError):
            whole(path, kept[1])
            whole(self.sueno, kept[0])
            raise
        return added

    @staticmethod
    def put(path, value, before):
        """Writes it if it changed, with the one before beside it."""
        text = json.dumps(value, indent=2, ensure_ascii=False) + '\n'
        if json.loads(before) != value:
            keep = path.with_name(path.name + '.before-move')
            keep.write_text(before)
            keep.chmod(0o600)
            whole(path, text)

    def leave(self, key, entry):
        """Takes it out of the profile."""
        _, path, profile = self.read()
        kept = path.read_text()
        for source in self.sources(profile):
            source['entries'] = [e for e in source.get('entries') or [] if (e.get('conversation'), e.get('entry')) != (key, str(entry))]
        self.put(path, profile, kept)

    def stops(self, key, entry):
        """One that is not asked, for a reason that somebody wrote. A sleep goes on looking whether its person is awake there."""
        facts = self.facts(key, entry)
        if facts['in_profile']:
            self.leave(key, entry)
        self.watches(entry)

    def watches(self, entry):
        """The kit knows where its core is: with that alone it asks it nothing."""
        before = self.sueno.read_text()
        sueno = json.loads(before)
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


def learns(host, run):
    """Enrols those that are not. One that cannot be is a trouble: nobody else would notice."""
    if (conf := host.conf.get('moves')) is None:
        return
    if missing := {'sueno', 'writes', 'transcripts'} - conf.keys():
        raise Out(f'moves needs {", ".join(sorted(missing))}')
    memory = Memory(conf['sueno'], conf['writes'])
    out, new = conf.get('not_harvested', {}), None
    # Every one that came asleep, also once it woke: with its key gone, one that slept and woke between two looks of the kit would lose its moment unseen.
    # Until it has a turn it is not enrolled: a question of the memory would be its first.
    asleep = came_asleep(host)
    try:
        memory.lists('not_harvested', {key: str(why) for key, why in out.items() if str(why).strip()})
        memory.lists('asleep', asleep)
    except (OSError, ValueError) as e:
        host.troubles.append(f'the memory\'s harvest does not know which Topics it leaves out: {e}'[:300])
    for key, at in sorted(host.entries().items()):
        try:
            if (at / 'opening.json').exists() and json.loads((at / 'opening.json').read_text()).get('state') == 'gone':
                continue  # its person deleted it: nobody would answer there
            if not memory.readable(at / 'core/core.sqlite'):
                continue  # it did not open yet: a later tick sees it when it has something
            if key in asleep and not memory.woke(at / 'core/core.sqlite', asleep[key]):
                memory.watches(at / 'entry.json')  # also where somebody took it out: else the kit has nowhere to look
                continue
            if new is None:
                new = {o[0]['id'] if isinstance(o[0], dict) else o[0] for o in host.flagged('owners') if o[1]['engine'] == 'new'}
            entry, path = json.loads((at / 'entry.json').read_text()), at / 'entry.json'
            if key not in new or str(entry.get('being')).casefold() != host.entry['being'].casefold():
                continue
            if key in out:
                if not str(out[key]).strip():
                    raise Out('moves.not_harvested does not say why')
                memory.stops(key, path)
                continue
            facts = memory.facts(key, path)
            if facts['in_profile'] and facts['watched']:
                continue
            harness = entry['conversation']['harness']
            memory.enrol(key, at.name.removeprefix('daimon-'), path, entry['being'], harness, conf['transcripts'].get(harness), run)
            print(f'{at.name.removeprefix("daimon-")}: enrolled in the memory')
        except (Out, OSError, ValueError, KeyError, TypeError, sqlite3.Error, subprocess.SubprocessError) as e:
            host.troubles.append(f'{at.name.removeprefix("daimon-")} is not in the memory\'s harvest: {e}'[:300])


def came_asleep(host):
    """{conversation: when, in seconds}: just before its entry started, so before any turn of it here."""
    out = {}
    for path in sorted(releases.STATE.glob('daimon-t[0-9]*/move.json')):
        try:
            r = json.loads(path.read_text())
            if r.get('by') == 'sweep' and r['state'] == 'moved':
                out[r['conversation']] = next((t for what, t in r['steps'] if what == 'entry'), r['began'] // 1000)
        except (OSError, ValueError, KeyError, TypeError) as e:
            host.troubles.append(f'move.json of {path.parent.name} cannot be read ({type(e).__name__})')
    return out
