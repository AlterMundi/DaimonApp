#!/usr/bin/env python3
"""J6 on the production entry (#1823 P3): attention runs in daimon-entry
only on a machine-checked transfer proof, with the reference adapter, the
relay and a fake Bot API.

A1. Without the proof attention stays off and offers nothing: no verified
    import, then no published hold, then a held producer with work in
    flight. Each refusal is named in health.
A2. With the proof (verified import at the owner revision, the old
    producer's hold published at that generation and binding, nothing of it
    in flight) attention starts: what the inventory said was reviewed is not
    offered again, a change is offered once as an attention original and
    reviewed, and the old producer cannot be released while it is active.
A3. Pause and resume through the CLI follow the control generation; an
    inventory that differs from the one imported is never verified.
A4. Giving the transfer back (paused, settled) clears the take: the old
    producer may be released, and attention does not start again on the
    old receipt.

usage: j_attention_entry.py <daimon-test-entry> <daimon-reference-adapter>
(daimon-entry and daimon-engine-flag are taken from beside them)
"""
import json
import pathlib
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
         'summary': f'{i} is {sev}'} for i, sev in incidents]}))


def secret(root):
    path = root / 'control-secret'
    path.write_text(secrets.token_hex(32) + '\n')
    path.chmod(0o600)
    return str(path)


def attention(root):
    write_report(root, [('x', 'warning')])
    return {
        'authority': {'by': 'the journey', 'original_ref': 'journey-original-1'},
        'transfer': {'producer': 'old', 'generation': 1, 'binding': BINDING},
        'interval_ms': 300,
        'sources': [{'id': 'incidents', 'kind': 'report_file', 'path': str(root / 'report.json'),
                     'pointers': ['/incidents'], 'projection': 'incident_set'}],
    }


def inventory(**over):
    inv = {'schema': 'daimon.attention-inventory/v1', 'conversation': KEY, 'producer': 'old',
           'generation': 1, 'binding': BINDING,
           'sources': {'incidents': {'items': [
               {'scope': '/incidents#-#p', 'id': 'x', 'open': True, 'severity': 'warning',
                'episode': 1, 'transition': 1}]}},
           'next_seq': 40}
    inv.update(over)
    return inv


class Entry(Rig):
    def __init__(self):
        super().__init__(attention=attention, control_secret=secret)

    def health(self):
        with urllib.request.urlopen(self.status + '/v1/health', timeout=10) as r:
            return json.loads(r.read())['attention']

    def cli(self, *args):
        return subprocess.run([str(BIN / 'daimon-entry'), 'attention', str(self.root / 'entry.json'), *args],
                              capture_output=True, text=True, timeout=60)

    def stop(self):
        self.entry.kill()
        self.entry.wait(10)

    def imported(self, inv=None):
        """Imports and verifies `inv` with the entry stopped, then starts it."""
        self.stop()
        path = self.root / 'inventory.json'
        path.write_text(json.dumps(inv or inventory()))
        for verb in ('import', 'verify'):
            p = self.cli(verb, str(path))
            assert p.returncode == 0, (verb, p.stdout, p.stderr)
        self.start()

    def attention_originals(self):
        return [o for o in self.observe()['originals']
                if o['author']['kind'] == 'module' and o['author'].get('name') == 'attention']

    def revision(self):
        return self.flag('owner', KEY)['revision']

    def off_because(self, needle):
        return wait(f'attention off because {needle}',
                    lambda: (h := self.health())['state'] == 'off' and needle in h['reason'] and h)


def proven(x):
    """Brings the entry to an active attention (A1's steps, quickly)."""
    x.imported()
    x.flag('publish-hold', KEY, 'old', '1', BINDING)
    wait('attention active', lambda: x.health().get('state') not in (None, 'off'))


def off_until_proven():
    with Entry() as x:
        x.off_because('no inventory was imported')
        time.sleep(1)
        assert not x.attention_originals(), 'offered without a proof'
        x.imported()
        x.off_because('no hold of the producer is published')
        # The old producer is held but still has a batch in flight: held,
        # not drained.
        admission = x.flag('bridge-reserve', KEY, 'old', str(x.revision()))
        x.flag('publish-hold', KEY, 'old', '1', BINDING)
        x.off_because('admission(s) in flight')
        assert not x.attention_originals()
        x.flag('release-direct', str(admission))
        wait('attention active', lambda: x.health()['state'] not in ('off',))


def active_on_proof():
    with Entry() as x:
        proven(x)
        time.sleep(1.5)
        assert not x.attention_originals(), 'the reviewed incident was offered again'
        write_report(x.root, [('x', 'critical')])
        [o] = wait('the change offered once', lambda: x.attention_originals())
        assert 'Authority: the journey (original journey-original-1)' in o['text'], o['text']
        wait('reviewed', lambda: any(s['review'] == 'reviewed' for s in x.health()['outcomes']))
        assert len(x.attention_originals()) == 1
        # The old producer cannot resume while attention is active.
        p = subprocess.run([str(BIN / 'daimon-engine-flag'), str(x.root / 'flag.sqlite'),
                            'release-hold', KEY, 'old', '1'], capture_output=True, text=True, timeout=20)
        assert p.returncode != 0, p.stdout
        hold = x.flag('hold', KEY, 'old')
        assert hold['released_at'] is None and hold['taken'] == ['new', x.revision()], hold


def controls_and_verify():
    with Entry() as x:
        # An inventory other than the one imported is never verified.
        x.imported()
        x.stop()
        other = x.root / 'other.json'
        other.write_text(json.dumps(inventory(next_seq=41)))
        p = x.cli('verify', str(other))
        assert p.returncode != 0, p.stdout
        x.start()
        x.flag('publish-hold', KEY, 'old', '1', BINDING)
        wait('attention active', lambda: x.health()['state'] not in ('off',))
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
        x.flag('release-hold', KEY, 'old', '1')
        x.restart()
        x.off_because('not verified')


run([
    ('J6-E A1 attention stays off until the transfer proof, each refusal named', off_until_proven),
    ('J6-E A2 on the proof: nothing reviewed offered again, a change once, the old producer held', active_on_proof),
    ('J6-E A3 pause and resume by generation; a different inventory is never verified', controls_and_verify),
    ('J6-E A4 giving the transfer back frees the old producer and needs a new import', give_back),
])
