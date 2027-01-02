#!/usr/bin/env python3
"""What a microphone heard (#2189) when a Topic goes back to a release that does
not know it, and comes here again, by `daimon-release use`, each release with its
own programs and its own launcher, as units of a systemd manager of this test
alone (tests/own_manager.py; the Topic is the one of project_crossing.py).

H1. one that waits past the limit, of an hour and of a day: the earlier release
    has no turn of it, answers a person, and is given nothing more that was
    heard, which its producer says. Here again it is as it was, its limit holds,
    and it is answered once, when a person writes.
H2. one that is in the journal with the entry down, under the limit, and a cold
    start of the earlier release: it does not take it. Here it is answered once.
H3. one that a turn has: the Topic stays until it is answered, and crosses by
    itself; also with the entry killed meanwhile. Nothing is done twice.
H4. the same where this release does not start any more: the earlier one is not
    opened over it, which is said with the way out, a person closes it, and the
    earlier one serves.
H5. a request made on something heard, between two other conversations, is open:
    the Topic stays, says which one and why, answers a person, and crosses by
    itself when it ends. It is not started again and again meanwhile. `use` of
    this release does not choose the earlier one then.
H6. the same request, and this release does not open: the Topic does not go on in
    the earlier one, which had opened. It stays closed, and says why. Once the
    request ended it goes on there.

H7. the Topic sleeps, and the earlier release, which was the last one there, is
    retired (`daimon-release retire`), which the one that serves is not: only what
    says what it left is kept. With this release broken the Topic has nobody: it
    does not go back. Repaired, it opens here by its own launcher, after the
    earlier one was asked, and what was kept goes with the next one retired.

What is heard is given while the earlier release is not installed, and that one is
put there afterwards: with it nothing heard is taken, which H1 sees too.

usage: heard_crossing.py <daimon-test-entry> <daimon-reference-adapter> OLD_BIN
OLD_BIN is the `bin` of a release, or its programs, from before `heard`. With one
that has it, and would lose it when it goes back, only H6 and H7 are run.
"""
import contextlib
import json
import os
import pathlib
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time

sys.path[1:1] = [str(pathlib.Path(__file__).resolve().parents[n]) + d for n, d in ((1, '/core_journeys'), (1, ''))]
import own_manager  # noqa: E402
from harness import run  # noqa: E402
from j_files import BIN, Rig, wait  # noqa: E402
from project_crossing import OLD, Topic  # noqa: E402


class Heard:
    """A conversation that receives what is heard, as a Topic."""

    def __init__(self, hour=90, day=600, first='later'):
        self.limit, self.first = (str(hour), str(day)), first

    def __enter__(self):
        self.tmp = tempfile.TemporaryDirectory()
        words = {'program': str(pathlib.Path(sys.argv[2]).resolve()), 'profile': 'words', 'args': []}
        self.rig = Rig(adapter=words, door=lambda root: str(root / 'door.sock')).__enter__()
        self.topic = Topic(self.rig, pathlib.Path(self.tmp.name), self.first).__enter__()
        self.topic.serves(self.first)
        self.rig.flag('receives', self.rig.key, *self.limit)
        return self

    def __exit__(self, *why):
        self.topic.__exit__(*why)
        self.rig.__exit__(*why)
        self.tmp.cleanup()

    def cli(self, *args):
        """The newest producer, whatever serves."""
        done = subprocess.run([str(BIN / 'daimon-engine-flag'), str(self.rig.root / 'flag.sqlite'), *args], capture_output=True, text=True, timeout=60,
                              env={**os.environ, 'DAIMON_CORE_RELEASES': str(self.topic.found)})
        return done.returncode, json.loads(done.stdout)

    def hear(self, id, text, installed=False):
        """Gives it, with the earlier release out of the folder unless it is to be `installed`."""
        at, away = self.topic.found / 'earlier', self.topic.found.parent / 'earlier'
        if not installed:
            at.rename(away)
        try:
            return self.gives(id, text)
        finally:
            if not installed:
                away.rename(at)

    def gives(self, id, text):
        given = {'text': text, 'place': 'kitchen', 'microphone': 'table', 'at': int(time.time() * 1000), 'seems': 'Ana', 'sure': 0.82}
        return self.cli('heard', id, json.dumps(given))

    def answer(self, id, wait_ms=20000):
        return self.cli('heard-answer', self.rig.key, id, '0', str(wait_ms))

    def ledger(self, sql, *args):
        with contextlib.closing(sqlite3.connect(self.rig.root / 'flag.sqlite', timeout=20)) as db, db:
            db.execute(sql, args)

    def asked_elsewhere(self):
        """A request made on something heard, between two other conversations."""
        self.ledger("INSERT INTO obligations(id, requester, executor, instruction, author, state, created_at) VALUES('direct:one', '100:1', '100:2', 'i', ?, 'open', 1)",
                    json.dumps({'kind': 'session_request', 'on_heard': {'place': 'kitchen', 'microphone': 'table', 'at': 1}}))

    def docs(self, kind):
        with sqlite3.connect(f'file:{self.rig.root}/entry/core.sqlite?mode=ro', uri=True) as db:
            return [json.loads(b) for (b,) in db.execute('SELECT body FROM docs WHERE kind = ? ORDER BY id', (kind,))]

    def heard(self, text):
        """The original of it, as the store has it: nothing of when it was touched."""
        found = [o for o in self.docs('original') if text in o['text']]
        return [{k: o[k] for k in ('id', 'text', 'phase', 'envelope', 'dedup', 'author', 'attempts')} for o in found]

    def turns_of(self, text):
        ids = {o['id'] for o in self.docs('original') if text in o['text']}
        return [t['id'] for t in self.docs('turn') if ids & set(t['originals'])]

    def said(self, words):
        """Where the chat has them as an answer: what was heard is shown there too, with what the test asks of the harness."""
        return [t for t in self.rig.texts(words) if 'fixture' not in t]

    def turns(self):
        return len(self.docs('turn'))

    def goes(self, release, by, seconds=120):
        done = self.topic.use(release, by=by)
        assert done.returncode == 0, done
        if seconds:
            self.topic.serves(release, seconds)

    def person(self, text, says):
        self.rig.say(f'{text} [fixture:texts={says}]')
        wait('the answer to the person', lambda: self.said(says), 60)


def past_its_limit(hour, day):
    with Heard(hour, day) as x:
        assert not x.hear('mic:1', 'One call [fixture:texts=Here.]')[1]['held']
        assert x.answer('mic:1')[1]['text'] == 'Here.'
        assert x.hear('mic:2', 'Second call [fixture:texts=Yes.]')[1]['held']
        wait('it is in the queue', lambda: x.heard('Second call'), 40)
        assert x.answer('mic:2', 300) == (3, {'state': 'not_yet', 'as': 'held'})
        first, second, turns = x.heard('One call'), x.heard('Second call'), x.turns()
        assert turns == 1 and second[0]['envelope']['heard']['cap'] == {'hour': hour, 'day': day, 'past': True}, second

        x.goes('earlier', by='later')
        time.sleep(6)  # several passes of its pump and of its journal
        assert x.turns() == 1 and not x.said('Yes.') and not x.heard('Second call'), x.docs('original')
        code, said = x.hear('mic:3', 'Third call')
        assert code == 1 and f'{x.rig.key} is served by a program' in said['error'] and 'nothing was written' in said['error'], said
        x.person('Are you there?', 'At your service.')
        assert x.turns() == 2 and not x.said('Yes.')

        x.goes('later', by='earlier')
        wait('it is there again', lambda: x.heard('Second call'), 40)
        time.sleep(6)
        assert x.heard('Second call') == second and x.heard('One call') == first, (x.heard('Second call'), second, x.heard('One call'), first)
        assert x.answer('mic:2', 300) == (3, {'state': 'not_yet', 'as': 'held'}) and x.turns() == 2
        # Nothing more is taken while the earlier one is installed.
        code, said = x.hear('mic:3', 'Third call', installed=True)
        assert code == 1 and f'retired (`daimon-release retire REL`) from {x.topic.found}: earlier.' in said['error'], said
        assert x.hear('mic:3', 'Third call')[1]['held']
        x.person('It is me', 'Good.')
        # What waited together is one turn, and the first has its answer.
        code, said = x.answer('mic:2')
        assert (code, said.get('text')) == (0, 'Yes.'), said
        assert x.answer('mic:3')[1]['state'] == 'joined', x.answer('mic:3')
        wait('it is said there', lambda: x.said('Yes.'), 40)
        assert len(x.turns_of('Second call')) == 1 and len(x.said('Yes.')) == 1, x.rig.bot.sent


def both_limits():
    past_its_limit(1, 9)
    past_its_limit(90, 1)


def in_the_journal():
    with Heard() as x:
        x.topic.ctl('stop', x.topic.unit.name)
        assert x.hear('mic:1', 'While down [fixture:texts=Up again.]')[1]['held'] is False
        x.goes('earlier', by='later', seconds=0)
        x.topic.ctl('start', x.topic.unit.name)
        x.topic.serves('earlier')
        time.sleep(6)
        assert x.turns() == 0 and not x.heard('While down') and not x.said('Up again.')
        x.person('Are you there?', 'At your service.')
        x.goes('later', by='earlier')
        assert x.answer('mic:1')[1]['text'] == 'Up again.'
        [got] = x.heard('While down')
        assert got['envelope']['heard']['place'] == 'kitchen' and len(x.turns_of('While down')) == 1, got
        time.sleep(3)
        assert x.turns() == 2 and len(x.said('Up again.')) == 1


def under_way(killed):
    with Heard() as x:
        x.hear('mic:1', 'A long one [fixture:texts=Begun.+Ended.,every=15000,linger=500]')
        assert x.answer('mic:1')[1]['text'] == 'Begun.'
        x.goes('earlier', by='later', seconds=0)
        time.sleep(3)
        assert x.topic.health()['running'] == 'later', x.topic.health()
        if killed:
            x.topic.kill()
        x.topic.serves('earlier', 240)
        turns, [was] = x.turns_of('A long one'), x.heard('A long one')
        assert turns and was['phase'] != {'state': 'queued'}, was
        ended = x.said('Ended.')
        time.sleep(6)
        assert x.turns_of('A long one') == turns and x.said('Ended.') == ended, 'the earlier one did it again'
        x.goes('later', by='earlier')
        time.sleep(3)
        [now] = x.heard('A long one')
        # The earlier one may have written it again, without what it does not know.
        origin = now['envelope'].pop('heard')
        was['envelope'].pop('heard', None)
        assert (origin['place'], origin['microphone'], origin['seems']) == ('kitchen', 'table', 'Ana'), origin
        assert now == was and x.turns_of('A long one') == turns, (now, was)
        if not killed:
            assert len(turns) == len(ended) == 1, x.rig.bot.sent


def both_ways_under_way():
    under_way(False)
    under_way(True)


def closed_by_a_person():
    with Heard() as x:
        x.hear('mic:1', 'A long one [fixture:texts=Begun.+Ended.,every=600000,linger=500]')
        assert x.answer('mic:1')[1]['text'] == 'Begun.'
        x.topic.breaks_now()
        x.topic.kill()
        x.goes('earlier', by='later', seconds=0)
        log = x.topic.at / 'entry.log'
        wait('it says what holds it, and the way out', lambda: 'which a microphone heard or was asked on it, is under way' in log.read_text()
             and 'close-projects' in log.read_text(), 60)
        assert x.topic.health().get('running') != 'earlier' and x.turns() == 1
        done = x.topic.act('later', 'close-projects', 'judge', 'the new one does not start')
        assert done.returncode == 0 or 'not seen to run' in done.stderr, done
        x.topic.serves('earlier')
        x.person('Are you there?', 'At your service.')
        assert x.turns() == 2 and len(x.turns_of('A long one')) == 1 and not x.said('Ended.')


def asked_elsewhere():
    with Heard() as x:
        x.asked_elsewhere()
        done = x.topic.use('earlier', by='later')
        assert done.returncode and 'request direct:one' in done.stderr and 'Nothing changed' in done.stderr, done
        # By the launcher of before, which asks nothing of it.
        x.goes('earlier', by='earlier', seconds=0)
        said = wait('it says what holds it', lambda: (h := x.topic.health()) and 'direct:one' in (h.get('waits') or '') and h, 60)
        assert said['running'] == 'later' and 'earlier would lose where it was heard' in said['waits'], said
        process = x.topic.ctl('show', '-p', 'MainPID', '--value', x.topic.unit.name)
        x.person('Are you there?', 'Here.')
        time.sleep(25)
        assert x.topic.ctl('show', '-p', 'MainPID', '--value', x.topic.unit.name) == process, 'it was started again'
        # With its entry killed the earlier launcher is told the same, and this one goes on.
        x.topic.kill()
        wait('it goes on here', lambda: x.topic.health().get('running') == 'later' and 'direct:one' in (x.topic.health().get('waits') or ''), 120)
        x.ledger("UPDATE obligations SET state = 'returned'")
        x.topic.serves('earlier')
        x.person('And now?', 'At your service.')


def does_not_open():
    with Heard(first='earlier') as x:
        x.asked_elsewhere()
        x.topic.breaks_now()
        x.goes('later', by='earlier', seconds=0)
        said = wait('no release can take it', lambda: (last := x.topic.record().get('silent') or {}).get('told') and last, 120)
        assert said['no'] and 'request direct:one' in said['why'] and 'earlier would lose where it was heard' in said['why'], said
        time.sleep(5)
        assert not x.topic.health() and 'refused' not in x.topic.record(), x.topic.record()
        x.ledger("UPDATE obligations SET state = 'returned'")
        x.topic.ctl('restart', x.topic.unit.name)  # and not wait for the pause
        x.topic.serves('earlier')
        x.person('Are you there?', 'At your service.')


def retired():
    with Heard(first='earlier') as x:
        kept, unit = x.topic.found.parent / 'releases-retired', x.topic.unit.name
        refused = x.topic.act('later', 'retire', 'earlier')
        assert refused.returncode and 'the one of `current`' in refused.stderr, refused
        x.person('Are you there?', 'At your service.')
        shutil.copytree(x.topic.found / 'later', x.topic.found / 'another')
        x.topic.breaks_now()
        x.topic.ctl('stop', unit, x.topic.relay.name)
        x.goes('later', by='earlier', seconds=0)
        for name in ('earlier', 'another'):
            done = x.topic.act('later', 'retire', name)
            assert done.returncode == 0 and ('is kept' in done.stdout) == (name == 'earlier'), done
        assert sorted(str(p.relative_to(kept)) for p in kept.rglob('*') if p.is_file()) == ['earlier/bin/daimon-entry'] and not (x.topic.found / 'earlier').exists()
        if KNOWS:  # one from before it is given nothing until it crossed
            code, said = x.gives('mic:1', 'While asleep [fixture:texts=Awake.]')
            assert code == 0, said
        x.topic.ctl('start', unit)
        said = wait('no release can take it', lambda: (last := x.topic.record().get('silent') or {}).get('told') and last, 120)
        assert said['no'] and 'earlier is not installed' in said['why'], said
        for what in ('broken', 'silent'):
            (x.topic.found / 'later/bin' / what).unlink(missing_ok=True)
        x.topic.ctl('restart', unit)
        x.topic.serves('later')
        if KNOWS:
            assert x.answer('mic:1')[1]['text'] == 'Awake.'
        x.person('And now?', 'Here.')
        (x.topic.found / 'another').mkdir()
        done = x.topic.act('later', 'retire', 'another')
        assert 'nobody needs them any more: earlier' in done.stdout and not list(kept.iterdir()), done


if __name__ == '__main__':
    own_manager.own()
    KNOWS = b'journal_aside' in (OLD / 'daimon-entry').read_bytes()
    run([*([] if KNOWS else [
         ('H1 what waits past the limit, of an hour or of a day, is not of the earlier release, and is held here again', both_limits),
         ('H2 what waits in the journal of a Topic that is down is not taken by a cold start of the earlier release', in_the_journal),
         ('H3 what a turn has is ended here first, also after a kill, and is not done again', both_ways_under_way),
         ('H4 what does not end, where this release does not start: a person closes it, and the earlier one serves', closed_by_a_person),
         ('H5 while a request made on something heard is open on the host it stays, and then crosses by itself', asked_elsewhere)]),
         ('H6 while that is open it does not go on in the earlier release when this one does not open', does_not_open),
         ('H7 the last one that ran is retired while the Topic sleeps: it opens here, and not before the one that is gone is asked', retired)])
