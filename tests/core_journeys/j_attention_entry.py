#!/usr/bin/env python3
"""J6 on the production entry (#1823 P3, design §5.10, review #1857):
attention runs in daimon-entry only on a machine-checked transfer proof,
with the reference adapter, the relay and a fake Bot API.

A1. Without the proof attention stays off and offers nothing: no verified
    import, then an authority that names no retained human original, then
    no published hold, then a held producer with work in flight. Each
    refusal is named in health.
A2. With the proof attention starts: the baseline the inventory carried is
    not offered again and a reword is silent, a change is offered once as
    an attention original and reviewed, and the old producer can neither be
    released nor reserve new work while it is active.
A3. Pause and resume through the CLI follow the control generation; a
    source-scoped control is refused; an inventory that differs from the
    one imported is never verified.
A4. Giving the transfer back (paused, settled) retires the receipt and
    frees the old producer; a hold left taken (the entry stopped between
    its two writes) is given back at the next start; the old document never
    verifies again; the work exports with its files.
A5. A human message goes before attention that waits behind a busy turn.
A6. A Stop interrupts an attention turn: its batch is kept unreconciled,
    never offered again.
A7. Changes while a batch is pending coalesce into the next batch.
A8. A restart while attention work runs neither replays nor loses it.
A9. A schedule source offers its slots on the production entry.
A10. When the conversation moves away, attention reports off at once,
    writes nothing more, and the old producer may be released.
A11. (#1823 P5) Liveness at read time, from committed state: a producer
    that cannot tick (the flag store held by another writer) is raised as
    producer_stale while the process still answers, and clears once it
    ticks again; a source failing past its bound is raised as
    source_failing and clears on a whole read.
A12. (#1823 P5) Process loss is its own case: the health endpoint does not
    answer at all (what the outside check alarms on); a restart answers
    again from the committed record, off until the proof is checked again.

usage: j_attention_entry.py <daimon-test-entry> <daimon-reference-adapter>
(daimon-entry and daimon-engine-flag are taken from beside them)
"""
import json
import secrets
import subprocess
import time
import urllib.request

from harness import run
from j_files import BIN, KEY, Rig, wait

BINDING = 'attention:journey'


def write_report(root, incidents):
    (root / 'report.json').write_text(json.dumps({'incidents': [
        {'producer_id': 'p', 'incident_id': i, 'severity': sev, 'processing_state': 'open',
         'summary': summary or f'{i} is {sev}'} for i, sev, *rest in incidents
        for summary in [rest[0] if rest else None]]}))


def secret(root):
    path = root / 'control-secret'
    path.write_text(secrets.token_hex(32) + '\n')
    path.chmod(0o600)
    return str(path)


def attention_with(*extra):
    def make(root):
        write_report(root, [('x', 'warning')])
        return {
            # The first human message of the conversation (its surface dedup
            # key): the retained original that granted the standing work.
            'authority': {'by': 'the journey', 'original_ref': 'tg:1'},
            'transfer': {'producer': 'old', 'generation': 1, 'binding': BINDING},
            'interval_ms': 300,
            'source_failing_after_ms': 1500,
            'sources': [{'id': 'incidents', 'kind': 'report_file', 'path': str(root / 'report.json'),
                         'pointers': ['/incidents'], 'projection': 'incident_set'}, *extra],
        }
    return make


class Entry(Rig):
    def __init__(self, *extra):
        super().__init__(attention=attention_with(*extra), control_secret=secret)

    def health(self):
        with urllib.request.urlopen(self.status + '/v1/health', timeout=30) as r:
            return json.loads(r.read())['attention']

    def cli(self, *args):
        return subprocess.run([str(BIN / 'daimon-entry'), 'attention', str(self.root / 'entry.json'), *args],
                              capture_output=True, text=True, timeout=60)

    def stop(self):
        self.entry.kill()
        self.entry.wait(10)

    def inventory(self, **over):
        """What the old producer last offered: the sources as they read now."""
        p = self.cli('baseline')
        assert p.returncode == 0, p.stderr
        inv = {'schema': 'daimon.attention-inventory/v2', 'conversation': KEY, 'producer': 'old',
               'generation': 1, 'binding': BINDING, 'next_seq': 40, **json.loads(p.stdout)}
        inv.update(over)
        return inv

    def imported(self, inv=None):
        """Imports and verifies `inv` with the entry stopped, then starts it."""
        inv = inv or self.inventory()
        self.stop()
        path = self.root / 'inventory.json'
        path.write_text(json.dumps(inv))
        for verb in ('import', 'verify'):
            p = self.cli(verb, str(path))
            assert p.returncode == 0, (verb, p.stdout, p.stderr)
        self.start()
        return inv

    def attention_originals(self):
        return [o for o in self.observe()['originals']
                if o['author']['kind'] == 'module' and o['author'].get('name') == 'attention']

    def revision(self):
        return self.flag('owner', KEY)['revision']

    def violations(self):
        live = self.health()['liveness']
        assert live['schema'] == 'daimon.attention-liveness/v1', live
        return {(v['invariant'], v['subject']): v for v in live['violations']}

    def off_because(self, needle):
        return wait(f'attention off because {needle}',
                    lambda: (h := self.health())['state'] == 'off' and needle in h['reason'] and h)

    def active(self):
        return wait('attention active', lambda: self.health().get('state') not in (None, 'off'))


def proven(x):
    """Brings the entry to an active attention (A1's steps, quickly)."""
    x.say('Keep an eye on the incidents for me')
    x.imported()
    x.flag('publish-hold', KEY, 'old', '1', BINDING)
    x.active()


def turn_of(obs, original):
    return next(i for i, t in enumerate(obs['turns']) if original in t['originals'])


def off_until_proven():
    with Entry() as x:
        x.off_because('no inventory was imported')
        assert ('attention_off', None) in x.violations(), x.health()
        time.sleep(1)
        assert not x.attention_originals(), 'offered without a proof'
        x.imported()
        x.off_because('not a retained human original')
        x.say('Keep an eye on the incidents for me')
        x.off_because('no hold of the producer is published')
        # The old producer reserved work before its hold was published: held,
        # not drained.
        admission = x.flag('bridge-reserve', KEY, 'old', str(x.revision()))
        x.flag('publish-hold', KEY, 'old', '1', BINDING)
        x.off_because('admission(s) in flight')
        assert not x.attention_originals()
        x.flag('release-direct', str(admission))
        x.active()


def active_on_proof():
    with Entry() as x:
        proven(x)
        time.sleep(1.5)
        assert not x.attention_originals(), 'the carried baseline was offered again'
        write_report(x.root, [('x', 'warning', 'x is still warning, reworded')])
        time.sleep(1.5)
        assert not x.attention_originals(), 'a reword was offered'
        write_report(x.root, [('x', 'critical')])
        [o] = wait('the change offered once', lambda: x.attention_originals())
        assert 'Authority: the journey (original tg:1)' in o['text'], o['text']
        wait('reviewed', lambda: any(s['review'] == 'reviewed' for s in x.health()['outcomes']))
        assert len(x.attention_originals()) == 1
        # The old producer can neither resume nor reserve new work.
        p = subprocess.run([str(BIN / 'daimon-engine-flag'), str(x.root / 'flag.sqlite'),
                            'release-hold', KEY, 'old', '1'], capture_output=True, text=True, timeout=20)
        assert p.returncode != 0, p.stdout
        assert x.flag('bridge-reserve', KEY, 'old', str(x.revision())) is None
        hold = x.flag('hold', KEY, 'old')
        assert hold['released_at'] is None and hold['taken'] == ['new', x.revision()], hold


def controls_and_verify():
    with Entry() as x:
        x.say('Keep an eye on the incidents for me')
        inv = x.imported()
        x.stop()
        other = x.root / 'other.json'
        other.write_text(json.dumps({**inv, 'next_seq': 41}))
        p = x.cli('verify', str(other))
        assert p.returncode != 0, p.stdout
        x.start()
        x.flag('publish-hold', KEY, 'old', '1', BINDING)
        x.active()
        assert x.cli('pause', '--source', 'incidents').returncode == 2, 'a source-scoped pause'
        p = x.cli('pause')
        assert p.returncode == 0, p.stderr
        g = json.loads(p.stdout)['control_generation']
        assert x.health()['state'] == 'paused'
        assert x.cli('resume', '--generation', str(g - 1)).returncode != 0, 'resumed on a stale generation'
        assert x.cli('resume', '--generation', str(g)).returncode == 0
        wait('resumed', lambda: x.health()['state'] != 'paused')


def give_back():
    with Entry() as x:
        proven(x)
        g = json.loads(x.cli('pause').stdout)['control_generation']
        p = x.cli('give-back', '--generation', str(g))
        assert p.returncode == 0, p.stderr
        x.off_because('given back')
        assert x.flag('hold', KEY, 'old')['taken'] is None
        # The entry stops between its two writes: the core's give-back is
        # made, the hold still taken. The next start completes it.
        x.stop()
        x.flag('take-hold', KEY, 'old', '1', BINDING, 'new', str(x.revision()))
        x.start()
        wait('the hold given back at the next start', lambda: x.flag('hold', KEY, 'old')['taken'] is None)
        x.off_because('given back')
        x.flag('release-hold', KEY, 'old', '1')
        # The old document never verifies again; the work exports.
        x.stop()
        p = x.cli('verify', str(x.root / 'inventory.json'))
        assert p.returncode != 0 and 'given back' in p.stderr, p.stderr
        out = x.root / 'reverse.json'
        p = x.cli('export', '--generation', '2', '--binding', BINDING, '--out', str(out))
        assert p.returncode == 0, p.stderr
        reverse = json.loads(out.read_text())
        assert reverse['schema'] == 'daimon.attention-inventory/v2' and reverse['paused'], reverse
        assert reverse['sources']['incidents']['items'][0]['id'] == 'x', reverse


def human_first():
    with Entry() as x:
        proven(x)
        x.say('Busy [fixture:slow=1500]')
        wait('running', lambda: any(t['state'] == 'running' for t in x.observe()['turns']))
        write_report(x.root, [('x', 'critical')])
        [a] = wait('attention admitted', lambda: x.attention_originals())
        x.say('A human question')
        def settled():
            obs = x.observe()
            human = next((o for o in obs['originals'] if o['text'] == 'A human question'), None)
            ours = next((o for o in obs['originals'] if o['id'] == a['id']), None)
            return human and ours and human['outcome'] == ours['outcome'] == 'settled' and (obs, human)
        obs, human = wait('both settled', settled)
        assert turn_of(obs, human['id']) <= turn_of(obs, a['id']), 'attention went before the human'


def stop_holds_attention():
    with Entry() as x:
        proven(x)
        write_report(x.root, [('x', 'critical', 'x is critical [fixture:hold]')])
        [a] = wait('attention working', lambda: [o for o in x.attention_originals()
                                                 if any(t['state'] == 'running' and o['id'] in t['originals']
                                                        for t in x.observe()['turns'])])
        x.say('/stop', control={'command': '/stop', 'args': ''})
        wait('kept unreconciled', lambda: any(r.startswith('unreconciled') for r in x.health().get('reasons', [])))
        time.sleep(1.5)
        assert len(x.attention_originals()) == 1, 'offered again after a Stop'


def coalesced():
    with Entry() as x:
        proven(x)
        write_report(x.root, [('x', 'critical', 'x is critical [fixture:slow=2500]')])
        [first] = wait('first batch', lambda: x.attention_originals())
        write_report(x.root, [('x', 'critical', 'x is critical [fixture:slow=2500]'), ('y', 'warning'), ('z', 'warning')])
        time.sleep(1)
        assert len(x.attention_originals()) == 1, 'a second batch while one was pending'
        later = wait('the next batch', lambda: [o for o in x.attention_originals() if o['id'] != first['id']])
        assert len(later) == 1 and ' y ' in later[0]['text'] and ' z ' in later[0]['text'], later


def restart_with_work():
    with Entry() as x:
        proven(x)
        write_report(x.root, [('x', 'critical', 'x is critical [fixture:slow=2500]')])
        [a] = wait('attention running', lambda: [o for o in x.attention_originals()
                                                 if any(t['state'] == 'running' and o['id'] in t['originals']
                                                        for t in x.observe()['turns'])])
        x.restart()
        wait('settled after the restart', lambda: any(o['id'] == a['id'] and o['outcome'] == 'settled'
                                                     for o in x.attention_originals()))
        wait('its outcome kept', lambda: x.health().get('outcomes'))
        time.sleep(1.5)
        assert [o['id'] for o in x.attention_originals()] == [a['id']], 'replayed or lost'


def schedule():
    tick = {'id': 'tick', 'kind': 'schedule', 'every_ms': 1500, 'text': 'Look around the workshop'}
    with Entry(tick) as x:
        x.say('Keep an eye on the incidents for me')
        inv = x.inventory()
        inv['sources']['tick'] = {'items': [], 'last_slot': 0}
        x.imported(inv)
        x.flag('publish-hold', KEY, 'old', '1', BINDING)
        x.active()
        wait('two slots offered', lambda: len([o for o in x.attention_originals()
                                               if 'Look around the workshop' in o['text']]) >= 2, timeout=30)


def ownership_lost():
    with Entry() as x:
        proven(x)
        h = x.flag('begin', KEY, 'old', '60000')
        wait('at rest', lambda: subprocess.run([str(BIN / 'daimon-engine-flag'), str(x.root / 'flag.sqlite'),
                                                'at-rest', h['id']], capture_output=True, timeout=20).returncode == 0)
        x.flag('writer', h['id'], 'not-declared')
        x.flag('exported', h['id'], 'sha256:journey')
        x.flag('positioned', h['id'])
        x.flag('imported', h['id'])
        x.flag('verified', h['id'], 'clean')
        x.flag('flip', h['id'])
        x.flag('release', h['id'])
        x.off_because('moved')
        assert ('owner_mismatch', None) in x.violations(), x.health()
        before = len(x.attention_originals())
        write_report(x.root, [('x', 'critical')])
        time.sleep(1.5)
        assert len(x.attention_originals()) == before, 'attention wrote after the move'
        x.flag('release-hold', KEY, 'old', '1')


def stalled_and_failing():
    import sqlite3
    import threading
    with Entry() as x:
        proven(x)
        wait('live', lambda: not x.violations())
        # Another writer holds the flag store: the producer cannot take its
        # admission, so it does not tick; the process still serves health.
        lock = sqlite3.connect(str(x.root / 'flag.sqlite'), timeout=30, isolation_level=None)
        lock.execute('BEGIN IMMEDIATE')
        seen = {}
        def watch():
            while 'stale' not in seen and not seen.get('done'):
                try:
                    v = x.violations().get(('producer_stale', 'tick'))
                    if v:
                        seen['stale'] = v
                except Exception as e:  # noqa: BLE001 - a slow answer is retried
                    seen['error'] = repr(e)
        t = threading.Thread(target=watch, daemon=True)
        t.start()
        t.join(40)
        seen['done'] = True
        lock.execute('ROLLBACK')
        lock.close()
        assert 'stale' in seen, seen
        assert seen['stale']['since'] > 0, seen
        wait('ticking again', lambda: ('producer_stale', 'tick') not in x.violations(), timeout=40)
        # A source failing past its bound (1.5 s here, ten minutes by default).
        (x.root / 'report.json').unlink()
        v = wait('source failing raised', lambda: x.violations().get(('source_failing', 'incidents')))
        assert x.health()['state'] == 'degraded', x.health()
        assert x.health()['sources']['incidents']['state'] == 'failing'
        write_report(x.root, [('x', 'warning')])
        wait('cleared by a whole read', lambda: ('source_failing', 'incidents') not in x.violations())
        assert v['since'] > 0


def process_lost():
    with Entry() as x:
        proven(x)
        wait('live', lambda: not x.violations())
        x.stop()
        try:
            x.health()
            raise AssertionError('a lost process answered')
        except OSError:
            pass  # unreachable: what the outside check alarms on
        x.start()
        h = wait('answers again', lambda: x.health())
        assert 'liveness' in h, h
        wait('active and live again', lambda: x.health().get('state') not in (None, 'off') and not x.violations())


run([
    ('J6-E A1 attention stays off until the transfer proof, each refusal named', off_until_proven),
    ('J6-E A2 on the proof: the baseline and a reword silent, a change once, the old producer held', active_on_proof),
    ('J6-E A3 pause and resume by generation, no source scope; a different inventory is never verified', controls_and_verify),
    ('J6-E A4 giving back retires the receipt, completes after a stop between its writes, and exports', give_back),
    ('J6-E A5 a human message goes before attention behind a busy turn', human_first),
    ('J6-E A6 a Stop interrupts attention; its batch is kept, never offered again', stop_holds_attention),
    ('J6-E A7 changes while a batch is pending coalesce into the next one', coalesced),
    ('J6-E A8 a restart while attention works neither replays nor loses it', restart_with_work),
    ('J6-E A9 a schedule source offers its slots', schedule),
    ('J6-E A10 ownership lost: attention off at once, nothing more written, the old producer freed', ownership_lost),
    ('J6-E A11 liveness at read time: a stalled producer and a failing source raised, then cleared', stalled_and_failing),
    ('J6-E A12 process loss: health does not answer; a restart answers from the committed record', process_lost),
])
