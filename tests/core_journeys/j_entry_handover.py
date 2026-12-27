#!/usr/bin/env python3
"""A conversation of the real old engine, with history, moves in place to the
production entry of the new core (daimon-entry), with a held start (R2 into
the production entry; docs/runbooks/integradora-cutover.md step 3a).

Fixture: the release build of the old engine with topic 100:7 (its fake Bot
API and native app server, tests/goals_io.py) and a flag store opting every
topic in. The entry publishes to the old fixture's Bot API, as it would to
the loopback relay; only the old engine polls.

M. The move. The old engine answers a message (history). The driver takes
   R2's steps on the old engine (begin, rest, writer, export, position); a
   human message during the handover is journaled. The entry starts held
   with the M1 bundle and dies once right after its core import, before the
   flag records it (crash mid-import). The restart continues: imported,
   verified, flip, release. Then: the earlier history is in the new core,
   the message journaled during the hold is answered once, by the new core,
   in the same thread; a new message is answered there too, with the
   history given to the new native session (the continuity seed); the old
   engine answers nothing more, and is refused as a writer (its admission
   is journaled for the new owner).
A. Rollback before the flip: the entry is held (the driver has not
   positioned yet) and a message arrives; the operator aborts. The entry
   ends serving nothing, the old engine answers the message once, and a
   restarted entry refuses to start (the flag names the old engine).

W. An abort that cannot be written: while the entry is held, another topic
   moves with a word of this one, so this move ends. The entry fails, and
   does not say it ended; the old engine takes nothing of the journal. Once
   the abort can be written, the next start ends the handover and the old
   engine answers the message once.

The move is one-way: the entry offers no way back after the flip.

usage: j_entry_handover.py <daimon-entry> <daimon-reference-adapter> <telecodex> <daimon-engine-flag>
"""
import contextlib
import gzip
import json
import os
import pathlib
import sqlite3
import subprocess
import sys
import tempfile
import time

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
sys.path.insert(0, str(HERE))
from goals_io import Goals  # noqa: E402  the old engine's journey fixture
from acceptance import gated, report, wanted, word  # noqa: E402
from harness import run  # noqa: E402

ENTRY, ADAPTER, OLD, FLAG = (str(pathlib.Path(p).resolve()) for p in sys.argv[1:5])
KEY = '100:7'
ANSWER = 'Initial goal turn delivered.'   # what the old fixture answers


def cli(*args, ok=True):
    r = subprocess.run(gated(args), capture_output=True, text=True, timeout=120)
    out = json.loads(r.stdout) if r.stdout.strip().startswith(('{', '[', 'null')) else r.stdout
    if ok:
        assert r.returncode == 0, (args[:3], r.stdout[-3000:], r.stderr[-2000:])
    return out


def wait(what, pred, timeout=40):
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            v = pred()
            if v:
                return v
        except (OSError, AssertionError, KeyError, StopIteration):
            pass
        time.sleep(0.1)
    raise AssertionError(f'timed out waiting for {what}')


class Rig:
    def __init__(self):
        self.tmp = tempfile.TemporaryDirectory(prefix='core-entry-handover-')
        self.root = pathlib.Path(self.tmp.name)
        self.store = str(self.root / 'flag.sqlite')
        self.old = Goals(OLD, 'fast')
        with open(self.old.config, 'a') as f:
            f.write(f'\n[engine_flag]\nstore = "{self.store}"\ntopics = ["*"]\ncross_engine = true\n')
        self.old.start()
        self.base = self.root / 'base.json.gz'
        self.config = {
            'dir': str(self.root / 'entry'),
            'adapter': {'program': ADAPTER, 'profile': 'journey', 'args': []},
            'conversation': {'id': KEY, 'name': 'Integradora', 'harness': 'reference'},
            'flag_store': self.store,
            'telegram': f'http://127.0.0.1:{self.old.telegram.server_port}/botFLIP',
            'telegram_pacing_ms': 0,
            'status': '127.0.0.1:0',
            'ready_file': str(self.root / 'ready.json'),
            'human': '100', 'being': 'test-being', 'embodiment': 'test-body',
            'core': {'turn_deadline_ms': 20000, 'interrupt_grace_ms': 500, 'retry_backoff_ms': 400},
            'handover': {'bundle': str(self.base)},
        }
        (self.root / 'entry.json').write_text(json.dumps(self.config))
        self.log = open(self.root / 'entry.log', 'ab')
        self.proc = None

    def flag(self, *args, ok=True):
        return cli(FLAG, self.store, *args, ok=ok)

    def spawn(self, env=None):
        ready = pathlib.Path(self.config['ready_file'])
        if ready.exists():
            ready.unlink()
        self.proc = subprocess.Popen([ENTRY, str(self.root / 'entry.json')], stdout=self.log, stderr=self.log,
                                     env={**os.environ, **(env or {})})
        return ready

    def start(self):
        ready = self.spawn()
        wait('the entry is ready', lambda: (ready.exists() and ready.read_text().strip()) or self.proc.poll() is not None, 60)
        assert self.proc.poll() is None, self.tail()
        self.status = 'http://' + json.loads(ready.read_text())['status']

    def tail(self):
        self.log.flush()
        return (self.root / 'entry.log').read_bytes()[-3000:].decode(errors='replace')

    def observe(self):
        import urllib.request
        with urllib.request.urlopen(self.status + '/v1/observe', timeout=10) as r:
            return json.loads(r.read())

    def original(self, dedup):
        return next(o for o in self.observe()['originals'] if o.get('dedup') == dedup)

    def seeds(self):
        return [json.loads(p.read_text()).get('seed') or ''
                for p in (self.root / 'entry' / 'adapter').glob('native-*.json')]

    def harness_read(self, needle):
        n = 0
        for p in (self.root / 'entry' / 'adapter').glob('native-*.json'):
            n += sum(needle in (h.get('text') or '') for h in json.loads(p.read_text())['history'])
        return n

    def old_answers(self):
        return sum(ANSWER in m.get('text', '') for m, _ in self.old.messages if m.get('message_thread_id') == 7)

    def stop_there(self):
        """The old engine keeps a confirmed Stop of the topic (the row its
        store writes, `src/store/stopping.rs`): it is held from now on."""
        target = {'key': {'chat_id': 100, 'thread_id': 7}, 'native': None, 'was_busy': False, 'before': None, 'paused': None,
                  'phase': 'native_stopped', 'reason': 'stopped', 'resume_turn': None, 'physical': None}
        stop = {'id': 'stop-7', 'human': 100, 'phase': 'stopped', 'scope': 'topic', 'targets': [target]}
        with contextlib.closing(sqlite3.connect(self.old.root / 'state.sqlite', timeout=10)) as db, db:
            db.execute("INSERT INTO stop_operations(id,human,nonce,phase,document) VALUES('stop-7',100,'stop-7','stopped',?)",
                       (json.dumps(stop),))

    def replies_to(self, update):
        return [m for m, p in self.old.messages if (p.get('reply_parameters') or {}).get('message_id') == update
                or p.get('reply_to_message_id') == update]

    def old_outcomes(self):
        out = self.root / f'observe-{time.time_ns()}.json.gz'
        cli(OLD, 'continuity', 'export', '--store', self.old.root / 'state.sqlite', '--topic', KEY, '--out', out, '--floor-gb', '0')
        with gzip.open(out) as fh:
            b = json.load(fh)
        out.unlink()
        return {o['ref']: o['outcome'] for o in b['contract']['originals']}, b

    def journaled(self, *dedups):
        return wait(f'journaled {dedups}', lambda: {e['dedup'] for e in self.flag('journal', KEY)} >= set(dedups), 30)

    def export_old(self):
        """R2 step 5, with the adapter's native-goal read (the fixture runs none)."""
        probe = self.root / 'probe.json.gz'
        cli(OLD, 'continuity', 'export', '--store', self.old.root / 'state.sqlite', '--topic', KEY, '--out', probe, '--floor-gb', '0')
        with gzip.open(probe) as f:
            b = json.load(f)
        sessions = sorted({g['native_session'] for g in b['contract']['goals'] if g.get('kind') == 'native'})
        reads = self.root / 'native-goals.json'
        reads.write_text(json.dumps({s: {'goal': None} for s in sessions}))
        cli(OLD, 'continuity', 'export', '--store', self.old.root / 'state.sqlite', '--topic', KEY, '--out', self.base,
            '--floor-gb', '0', '--native-goals', reads)
        with gzip.open(self.base) as f:
            return json.load(f)

    def r2_until(self, last, *accepted):
        """The driver's R2 steps on the old engine, up to `last`."""
        h = self.flag('begin', KEY, 'new', 600000, *accepted)
        wait('the old engine at rest', lambda: not self.old_outcomes()[1]['contract']['native']['running'])
        self.flag('at-rest', h['id'])
        self.flag('writer', h['id'], 'not-declared')
        m1 = self.export_old()
        self.flag('exported', h['id'], m1['sha256'])
        if last == 'positioned':
            self.flag('positioned', h['id'])
        return h, m1

    def close(self):
        if self.proc and self.proc.poll() is None:
            self.proc.kill()
            self.proc.wait(10)
        self.old.close()
        self.tmp.cleanup()


def move_in_place():
    x = Rig()
    old = x.old
    try:
        u1 = old.admit('Remember the word tamarindo for later')
        wait('the old engine answers', lambda: x.old_answers() == 1)
        old.idle()

        # ---- M: R2 into the production entry, held start -------------
        h, m1 = x.r2_until('positioned')
        u2 = old.admit('A message during the handover')
        x.journaled(f'tg:{u2}')
        marker = x.root / 'crashed-after-import'
        x.spawn({'DAIMON_ENTRY_CRASH_AFTER_IMPORT': str(marker)})
        wait('the entry dies right after its core import', lambda: x.proc.poll() is not None, 60)
        assert x.proc.returncode == 9 and marker.exists(), (x.proc.returncode, x.tail())
        assert x.flag('handover', KEY)['step'] == 'positioned', 'the flag moved on past the crash'
        assert x.flag('owner', KEY)['engine'] == 'old'
        assert not pathlib.Path(x.config['ready_file']).exists(), 'a held entry announced itself ready'
        x.start()   # the restart continues the import
        owner = x.flag('owner', KEY)
        assert owner['engine'] == 'new' and owner['revision'] == 1, owner
        assert x.flag('handover', KEY) is None
        events = [e['event'] for e in x.flag('history', KEY)]
        assert events[-5:] == ['positioned', 'imported', 'verified', 'flipped', 'released'], events
        # The history is the new core's: the old engine's original, settled.
        assert x.original(f'tg:{u1}')['outcome'] == 'settled'
        # The message journaled during the hold: answered once, by the new
        # core, in the same thread.
        wait('the held message is answered', lambda: x.original(f'tg:{u2}')['outcome'] == 'settled', 60)
        o2 = x.original(f'tg:{u2}')
        assert o2['answers'] == 1 and x.harness_read('A message during the handover') == 1, o2
        wait('its reply in the topic', lambda: x.replies_to(u2))
        assert all(m.get('message_thread_id') == 7 for m in x.replies_to(u2)), x.replies_to(u2)
        # A human message after the move: answered by the new core, whose
        # native session started from the conversation's history.
        u3 = old.admit('Which word did I ask you to remember?')
        wait('answered by the new core', lambda: x.original(f'tg:{u3}')['outcome'] == 'settled', 60)
        seeds = [s for s in x.seeds() if s]
        assert len(seeds) == 1 and 'Remember the word tamarindo for later' in seeds[0], seeds
        # The old native session is named, and archived.
        assert 'its native session native-topic-7 is archived read-only' in seeds[0], seeds[0][:300]
        assert x.old_answers() == 1, 'the old engine answered after the move'
        # The old engine is refused as a writer: its admission is journaled
        # for the owner, never taken directly.
        probe = x.flag('admit', KEY, 'old', 'telegram', 'human', 'probe:old-writer', '{"probe": true}')
        assert probe['admission'] == 'journaled' and probe['owner'] == 'new', probe
        counts = {'history_kept': True, 'held_message_answers': o2['answers'], 'old_engine_answers': x.old_answers(),
                  'seeded_sessions': len(seeds), 'crash_mid_import_resumed': True}
        print(json.dumps({'row': 'M move with a held start', **counts}))

    except Exception:
        print(x.tail())
        raise
    finally:
        x.close()


def stopped_one_way():
    """The topic moves under its Stop, with a message that waits: both are
    kept across a restart, and what runs after the resume is a new native
    session, never the old one, which nobody writes again. The topic does not
    move back."""
    x = Rig()
    old = x.old
    try:
        old.admit('Remember the word tamarindo for later')
        wait('the old engine answers', lambda: x.old_answers() == 1)
        old.idle()
        before = x.old_outcomes()[1]['contract']['native']['effective']['session']
        x.stop_there()
        x.r2_until('positioned')
        waits = old.admit('It waits for the resume')
        x.journaled(f'tg:{waits}')
        x.start()

        def view():
            [c] = x.observe()['conversations']
            return c
        for when in ('after the move', 'after a restart'):
            wait('the message is held', lambda: x.original(f'tg:{waits}')['outcome'] == 'held')
            time.sleep(2)
            assert view()['stopped'] and not x.harness_read('It waits'), (when, view())
            assert x.original(f'tg:{waits}')['answers'] == 0, when
            if when == 'after the move':
                x.proc.kill()
                x.proc.wait(10)
                x.start()
        old.admit('/resume')
        wait('it is answered once resumed', lambda: x.original(f'tg:{waits}')['outcome'] == 'settled', 60)
        assert x.harness_read('It waits for the resume') == 1 and x.old_answers() == 1
        assert view()['native_session'] not in (None, before), (view()['native_session'], before)
        [seed] = [s for s in x.seeds() if s]
        assert f'its native session {before} is archived read-only' in seed, seed[:300]
        # Asked to move back, the entry takes no step out: the owner stays.
        back = x.flag('begin', KEY, 'old', 600000)
        time.sleep(3)
        assert x.flag('handover', KEY)['step'] == 'begun' and x.flag('owner', KEY)['engine'] == 'new'
        x.flag('abort', back['id'], 'there is no way back')
        last = old.admit('And it goes on here')
        wait('it goes on in the new core', lambda: x.original(f'tg:{last}')['outcome'] == 'settled', 60)
        assert x.old_answers() == 1, 'the old engine answered after the move'
    except Exception:
        print(x.tail())
        raise
    finally:
        x.close()


def rollback_before_the_flip():
    x = Rig()
    old = x.old
    try:
        u1 = old.admit('A message the old engine answers')
        wait('the old engine answers', lambda: x.old_answers() == 1)
        old.idle()
        h, _ = x.r2_until('exported')
        x.spawn()
        time.sleep(2)
        assert x.proc.poll() is None, x.tail()
        assert not pathlib.Path(x.config['ready_file']).exists(), 'a held entry announced itself ready'
        u2 = old.admit('A message while the entry is held')
        x.journaled(f'tg:{u2}')
        x.flag('abort', h['id'], 'rollback by the operator')
        wait('the held entry ends', lambda: x.proc.poll() is not None, 30)
        assert x.proc.returncode == 0 and 'not serving' in x.tail(), x.tail()
        wait('the old engine answers the held message', lambda: x.old_answers() == 2, 60)
        wait('and it is settled', lambda: x.old_outcomes()[0].get(f'telegram:{u2}') == 'settled', 30)  # its answer is seen a moment before
        assert not (x.root / 'entry' / 'adapter').exists() or not x.seeds(), 'the new core started a session'
        x.spawn()
        wait('a restarted entry refuses', lambda: x.proc.poll() is not None, 30)
        assert x.proc.returncode == 1 and 'names old the owner' in x.tail(), x.tail()
        assert x.flag('owner', KEY)['engine'] == 'old'
        print(json.dumps({'row': 'A rollback before the flip', 'old_engine_answers': x.old_answers(),
                          'restart_refused': True, 'first': u1}))
    except Exception:
        print(x.tail())
        raise
    finally:
        x.close()


def by_words(x, key):
    """A report for `key` of an entry without one setting, that KEY's person
    let go by a word for each row: the catalog may have no other to give."""
    whole = report(FLAG, KEY)
    unset = min(whole['settings'])
    words = {r['id']: word(KEY, r['id']) for r in wanted(FLAG)['rows'] if unset in r['settings']}
    path = x.root / f'words-{key.replace(":", "-")}.json'
    path.write_text(json.dumps(report(FLAG, key, settings={**whole['settings'], unset: False}, words={**whole['words'], **words})))
    return path


def abort_not_written():
    x = Rig()
    old = x.old
    try:
        old.admit('A message the old engine answers')
        wait('the old engine answers', lambda: x.old_answers() == 1)
        old.idle()
        h, _ = x.r2_until('exported', by_words(x, KEY))
        # Another topic moves with this one's words before it flips.
        x.flag('assign', '100:8', 'new', by_words(x, '100:8'))
        with sqlite3.connect(x.store) as db:
            db.execute("CREATE TRIGGER full BEFORE INSERT ON history WHEN NEW.event LIKE '%\"aborted\"%'"
                       " BEGIN SELECT RAISE(ABORT, 'disk full'); END")
        u2 = old.admit('A message while the abort is not written')
        x.journaled(f'tg:{u2}')
        x.spawn()
        wait('the entry ends', lambda: x.proc.poll() is not None, 30)
        said = x.tail()
        assert x.proc.returncode == 1 and 'already let go' in said and 'disk full' in said and 'not serving' not in said, (x.proc.returncode, said)
        assert x.flag('handover', KEY)['id'] == h['id'] and x.flag('owner', KEY)['engine'] == 'old'
        time.sleep(3)
        kept = [e for e in x.flag('journal', KEY) if e['dedup'] == f'tg:{u2}']
        assert x.old_answers() == 1 and len(kept) == 1, (x.old_answers(), kept)
        assert x.old_outcomes()[0].get(f'telegram:{u2}') != 'settled'
        with sqlite3.connect(x.store) as db:
            db.execute('DROP TRIGGER full')
        x.spawn()
        wait('the next start ends it', lambda: x.proc.poll() is not None, 30)
        assert x.proc.returncode == 0 and 'not serving' in x.tail() and x.flag('handover', KEY) is None, x.tail()
        wait('the old engine answers the held message', lambda: x.old_answers() == 2, 60)
        wait('and it is settled', lambda: x.old_outcomes()[0].get(f'telegram:{u2}') == 'settled', 30)  # its answer is seen a moment before
    except Exception:
        print(x.tail())
        raise
    finally:
        x.close()


if __name__ == '__main__':
    run([('R2 into the production entry: held start, crash mid-import, resumed, history kept, old engine refused',
          move_in_place),
         ('A stopped topic moves stopped, goes on after a resume in a new native session, and not back', stopped_one_way),
         ('Rollback before the flip: the held entry ends, the old engine keeps the conversation', rollback_before_the_flip),
         ('An abort that cannot be written: the entry fails, the old engine takes nothing until it is', abort_not_written)])
