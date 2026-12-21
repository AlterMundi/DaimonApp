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
A11. A Matrix inbox (#1823 P4, through a fake matrix_operator): a peer
    message is offered once under its id, a self-authored one never; a
    restart neither replays nor loses (the cursor is committed with what
    was retained).
A12. A reply whose dispatch is ambiguous is reserved, sent once, left
    uncertain, inspected and reconciled by its receipt; asking again never
    sends it twice.
A13. A second answering owner of the same feed is refused across
    processes: while another process holds the feed's lock, attention stays
    off with the reason; released, it starts.

usage: j_attention_entry.py <daimon-test-entry> <daimon-reference-adapter>
(daimon-entry and daimon-engine-flag are taken from beside them)
"""
import fcntl
import hashlib
import json
import os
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
            'sources': [{'id': 'incidents', 'kind': 'report_file', 'path': str(root / 'report.json'),
                         'pointers': ['/incidents'], 'projection': 'incident_set'}, *extra],
        }
    return make


ME = {'being_ref': 'dm:being:v1:me', 'embodiment_id': 'embodiment:me'}
PEER = {'being_ref': 'dm:being:v1:peer', 'embodiment_id': 'embodiment:peer'}

# The host command of `matrix_inbox`: pages from matrix.json; --respond
# records the send first and exits 1 when `ambiguous` is set (the effect
# landed, the outcome is unknown); --response-status finds recorded sends.
FAKE_OPERATOR = r'''#!/usr/bin/env python3
import hashlib, json, os, pathlib, sys, uuid
root = pathlib.Path(__file__).resolve().parent.parent
mode, value = sys.argv[-1], json.loads(sys.stdin.read())
state = json.loads((root / 'matrix.json').read_text())
def receipt(send, parent):
    return {"schema": "daimon.matrix-response-outcome/v1", "send_id": send,
            "parent_message_id": parent["message_id"],
            "delivery": {"send_id": send, "message_id": str(uuid.uuid5(uuid.NAMESPACE_OID, send)),
                         "message_hash": hashlib.sha256(send.encode()).hexdigest()}}
if mode == "--inbox":
    after, limit = value["after"], value["limit"]
    items = [i for i in state["items"] if i["inbox_sequence"] > after][:limit]
    print(json.dumps({"schema": "daimon.matrix-inbox-page/v1", "source": value["source"],
        "channel_id": value["channel_id"], "after": after,
        "next_cursor": items[-1]["inbox_sequence"] if items else after,
        "page_full": len(items) == limit, "items": items, "meaning": "journey fixture"}))
elif mode == "--respond":
    state["sends"].append(value["send_id"])
    tmp = root / "matrix.json.tmp"
    tmp.write_text(json.dumps(state))
    os.replace(tmp, root / "matrix.json")
    if state.get("ambiguous"):
        sys.exit(1)
    print(json.dumps(receipt(value["send_id"], value["parent"])))
elif mode == "--response-status":
    if value["send_id"] not in state["sends"]:
        sys.exit(1)
    print(json.dumps(receipt(value["send_id"], value["parent"])))
else:
    sys.exit(2)
'''


def uuid(n):
    return f'00000000-0000-4000-8000-{n:012x}'


def message(seq, author, text):
    return {'inbox_sequence': seq, 'message_id': uuid(seq), 'message_hash': f'{seq:064x}',
            'author': author, 'thread_id': uuid(1000 + seq), 'destination': None,
            'response_context': None, 'coordination': None, 'text': text, 'state': 'available'}


def matrix(root, items=None, **over):
    path = root / 'matrix.json'
    state = json.loads(path.read_text()) if path.exists() else {'items': [], 'sends': []}
    if items is not None:
        state['items'] = items
    state.update(over)
    tmp = root / 'matrix.json.new'
    tmp.write_text(json.dumps(state))
    os.replace(tmp, path)
    return state


def attention_inbox(root):
    config = attention_with()(root)
    (root / 'bin').mkdir(exist_ok=True)
    fake = root / 'bin' / 'matrix_operator'
    fake.write_text(FAKE_OPERATOR)
    fake.chmod(0o755)
    matrix(root, [])
    config['sources'].append({'id': 'tribe', 'kind': 'matrix_inbox', 'command': [str(fake)],
                              'owner': ME, 'channel_id': 'tribe', 'timeout_ms': 5000,
                              'every_crossing': True})
    return config


def feed_lock(root):
    digest = hashlib.sha256(f"{ME['being_ref']}\n{ME['embodiment_id']}\ntribe".encode()).hexdigest()
    return f"{os.path.realpath(root / 'flag.sqlite')}.answering-{digest[:16]}.lock"


class Entry(Rig):
    def __init__(self, *extra, config=None):
        super().__init__(attention=config or attention_with(*extra), control_secret=secret)

    def health(self):
        with urllib.request.urlopen(self.status + '/v1/health', timeout=10) as r:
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
        before = len(x.attention_originals())
        write_report(x.root, [('x', 'critical')])
        time.sleep(1.5)
        assert len(x.attention_originals()) == before, 'attention wrote after the move'
        x.flag('release-hold', KEY, 'old', '1')


def offered(x, text):
    return [o for o in x.attention_originals() if text in o['text']]


def inbox_health(x):
    return x.health().get('sources', {}).get('tribe', {}).get('inbox') or {}


def inbox_once():
    with Entry(config=attention_inbox) as x:
        matrix(x.root, [message(1, PEER, 'first question'), message(2, ME, 'my own words')])
        proven(x)
        [o] = wait('the peer message offered', lambda: offered(x, 'first question'))
        assert uuid(1) in o['text'] and 'dm:being:v1:peer' in o['text'], o['text']
        wait('reviewed', lambda: inbox_health(x).get('reviewed') == 1 and inbox_health(x))
        assert inbox_health(x)['cursor'] == 2 and inbox_health(x)['own'] == 1, inbox_health(x)
        x.restart()
        matrix(x.root, [message(1, PEER, 'first question'), message(2, ME, 'my own words'),
                        message(3, PEER, 'second question')])
        wait('the new message offered', lambda: offered(x, 'second question'))
        wait('reviewed', lambda: inbox_health(x).get('reviewed') == 2 and inbox_health(x))
        time.sleep(1.5)
        assert len(offered(x, 'first question')) == 1, 'replayed after the restart'
        assert len(offered(x, 'second question')) == 1
        assert not offered(x, 'my own words'), 'a self-authored message was offered'
        assert inbox_health(x)['cursor'] == 3


def ambiguous_reply():
    with Entry(config=attention_inbox) as x:
        matrix(x.root, [message(1, PEER, 'will you answer?')])
        proven(x)
        wait('offered', lambda: offered(x, 'will you answer?'))
        matrix(x.root, ambiguous=True)
        p = x.cli('reply', '--source', 'tribe', '--message', uuid(1), '--text', 'yes, here')
        assert p.returncode == 0, (p.stdout, p.stderr)
        out = json.loads(p.stdout)
        assert out['fresh'] and out['state']['state'] == 'uncertain', out
        assert matrix(x.root)['sends'] == [out['send_id']]
        # Asked again with the same text: the reservation, never a resend.
        p = x.cli('reply', '--source', 'tribe', '--message', uuid(1), '--text', 'yes, here')
        assert p.returncode == 0 and not json.loads(p.stdout)['fresh'], p.stdout
        # Another text while it is uncertain is refused.
        assert x.cli('reply', '--source', 'tribe', '--message', uuid(1), '--text', 'other').returncode != 0
        # The tick inspects it and its receipt reconciles it.
        wait('reconciled by its receipt', lambda: inbox_health(x).get('replies', {}).get('sent') == 1)
        assert 'reply_uncertain:tribe' not in x.health()['reasons'], x.health()['reasons']
        assert matrix(x.root)['sends'] == [out['send_id']], 'sent twice'


def one_answering_owner():
    with Entry(config=attention_inbox) as x:
        fd = os.open(feed_lock(x.root), os.O_CREAT | os.O_WRONLY, 0o600)
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        try:
            x.say('Keep an eye on the incidents for me')
            x.imported()
            x.flag('publish-hold', KEY, 'old', '1', BINDING)
            x.off_because('another process answers the Matrix feed tribe')
        finally:
            fcntl.flock(fd, fcntl.LOCK_UN)
            os.close(fd)
        x.active()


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
    ('J6-E A11 an inbox message is offered once under its id; a restart neither replays nor loses', inbox_once),
    ('J6-E A12 an ambiguous Matrix reply is reconciled by its receipt, never sent twice', ambiguous_reply),
    ('J6-E A13 a second answering owner of the same feed is refused across processes', one_answering_owner),
])
