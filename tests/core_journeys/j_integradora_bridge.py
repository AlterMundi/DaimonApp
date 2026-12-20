#!/usr/bin/env python3
"""Integradora on the new core, the old Gateway still its receiver (#1785).

Fixture: the release build of the old engine with its general conversation
(topic 1, the Integradora) and a heartbeat over one owned report; the flag
names the new core the owner of the general, served by daimon-entry with the
reference adapter. The old engine stays the Telegram poller, the heartbeat
producer and the DaimonApp backend.

H. heartbeat batch -> new conversation turn -> answer -> ack: the producer's
   non-empty batch is journaled once for the new core (self-contained: the
   report's content inlined, no old-engine reader) and never opens a native
   turn of the old engine; the new conversation answers it in its Telegram
   topic (the echo); once the entry applied it, the old producer records it
   reviewed (nothing pending, its source fenced in the cursor).
W. DaimonApp submission -> answer delivered back: a web submission to the
   general is journaled with its return address; the new conversation's
   answer is handed back through the flag store and shown once in the app
   conversation (an `integrator_answer`, which the audio client speaks), with
   the Gateway's receipt; it is not posted on Telegram.

usage: j_integradora_bridge.py <daimon-test-entry> <daimon-reference-adapter>
(daimon-entry, daimon-engine-flag and telecodex are taken from beside them)
"""
import datetime
import json
import pathlib
import sqlite3
import subprocess
import sys
import tempfile
import time
import uuid

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
sys.path.insert(0, str(HERE))
from harness import FakeBot  # noqa: E402

BIN = pathlib.Path(sys.argv[1]).resolve().parent
ADAPTER = str(pathlib.Path(sys.argv[2]).resolve())
ENTRY, OLD, FLAG = (str(BIN / n) for n in ('daimon-entry', 'telecodex', 'daimon-engine-flag'))


def cli(*args):
    p = subprocess.run([FLAG, *map(str, args)], capture_output=True, text=True, timeout=20)
    assert p.returncode == 0, p.stdout + p.stderr
    return json.loads(p.stdout)


def wait(what, pred, timeout=60):
    deadline = time.time() + timeout
    while time.time() < deadline:
        v = pred()
        if v:
            return v
        time.sleep(0.2)
    raise AssertionError(f'timed out waiting for {what}')


def report(name, counts):
    print(json.dumps({'row': name, **counts}))


class Rig:
    def __init__(self):
        from session_requests_io import Sessions
        self.tmp = tempfile.TemporaryDirectory(prefix='core-integradora-bridge-')
        self.root = pathlib.Path(self.tmp.name)
        self.store = self.root / 'flag.sqlite'
        self.j = Sessions(OLD, control=True)
        with open(self.j.config, 'a') as fh:
            fh.write(f'\n[engine_flag]\nstore = "{self.store}"\n')
        self.proc = None
        j = self.j
        j.prepare(seed_entry=True)
        self.chat = j.row('SELECT chat_id FROM sessions WHERE thread_id=1')[0][0]
        self.general = f'{self.chat}:1'
        assert j.row('SELECT codex_thread_id FROM sessions WHERE thread_id=1')[0][0], 'the general has a native session'
        self.native = j.row('SELECT codex_thread_id FROM sessions WHERE thread_id=1')[0][0]
        j.idle()
        # Single writer: from here the new core owns the Integradora.
        self.old_starts = self.native_starts()
        assert cli(self.store, 'assign', self.general, 'new')['engine'] == 'new'
        self.bot = FakeBot()
        self.config = {
            'dir': str(self.root / 'entry'),
            'adapter': {'program': ADAPTER, 'profile': 'journey', 'args': []},
            'conversation': {'id': self.general, 'name': 'Integradora', 'harness': 'reference'},
            'flag_store': str(self.store),
            'telegram': self.bot.api,
            'telegram_pacing_ms': 0,
            'status': '127.0.0.1:0',
            'ready_file': str(self.root / 'ready.json'),
            'human': '100', 'being': 'test-being', 'embodiment': 'test-body',
            'core': {'turn_deadline_ms': 20000, 'interrupt_grace_ms': 500, 'retry_backoff_ms': 400},
        }
        (self.root / 'entry.json').write_text(json.dumps(self.config))
        self.log = open(self.root / 'entry.log', 'ab')
        ready = pathlib.Path(self.config['ready_file'])
        self.proc = subprocess.Popen([ENTRY, str(self.root / 'entry.json')], stdout=self.log, stderr=self.log)
        wait('the entry is ready', lambda: ready.exists() and ready.read_text().strip() or self.proc.poll() is not None, 20)
        assert self.proc.poll() is None, self.tail()
        self.status = 'http://' + json.loads(ready.read_text())['status']

    def native_starts(self):
        """Native turns the old engine opened on the general's thread."""
        with self.j.lock:
            return sum(1 for r in self.j.rpc if r.get('method') in ('turn/start', 'turn/startBoundedIfIdle', 'turn/steer')
                       and (r['params'].get('threadId') == self.native
                            or r['params'].get('turn', {}).get('threadId') == self.native))

    def tail(self):
        self.log.flush()
        return (self.root / 'entry.log').read_bytes()[-3000:].decode(errors='replace')

    def observe(self):
        import urllib.request
        with urllib.request.urlopen(self.status + '/v1/observe', timeout=10) as r:
            return json.loads(r.read())

    def originals(self, pred=lambda o: True):
        return [o for o in self.observe()['originals'] if pred(o)]

    def harness_read(self, needle):
        n = 0
        for path in (self.root / 'entry' / 'adapter').glob('native-*.json'):
            rec = json.loads(path.read_text())
            n += sum(needle in (h.get('text') or '') for h in rec['history'])
        return n

    def posts(self, needle):
        with self.bot.lock:
            return [m for m in self.bot.sent if needle in m.get('text', '') and m.get('message_thread_id') == 1]

    def journal(self, entry):
        return [e for e in cli(self.store, 'journal', self.general) if e['entry'] == entry]

    def flag_rows(self, sql, args=()):
        with sqlite3.connect(self.store, timeout=20) as db:
            return db.execute(sql, args).fetchall()

    def close(self):
        if self.proc and self.proc.poll() is None:
            self.proc.kill()
            self.proc.wait(10)
        self.bot.close()
        self.j.close()
        self.tmp.cleanup()


def heartbeat(x):
    j = x.j
    answer = f'HB-ANSWER-{time.time_ns()}'
    path = x.root / 'incidents.json'
    path.write_text(json.dumps({'clock': 1, 'offers': [
        {'incident_id': 'i-1', 'producer_id': 'journey', 'processing_state': 'open', 'severity': 'high',
         'note': f'disk almost full [fixture:reply={answer}]'}]}))
    paused = j.read('heartbeat', 'pause')['result']
    generation = str(paused['generation'])
    expiry = int((datetime.datetime.now(datetime.timezone.utc) + datetime.timedelta(minutes=10)).timestamp() * 1000)
    j.read('heartbeat', 'configure-resources', generation, json.dumps({
        'contract_id': str(uuid.uuid4()), 'max_provider_attempts': 12, 'provider_attempts_per_execution': 3,
        'max_request_bytes': 1024 * 1024, 'execution_seconds': 60, 'expires_at_unix_ms': expiry}))
    configured = j.read('heartbeat', 'configure-producer', generation, json.dumps({
        'interval_seconds': 30, 'max_checks': 4, 'expires_at_unix_ms': expiry, 'matrix_replies': False,
        'workflows': False, 'session_progress': False,
        'reports': [{'id': 'incidents', 'path': str(path), 'pointers': ['/offers']}]}))['result']
    j.read('heartbeat', 'resume-lane', 'reports', str(configured['lanes']['reports']['generation']))
    j.read('heartbeat', 'resume', generation)

    items = wait('the batch is journaled for the new core', lambda: x.journal('heartbeat'), 120)
    wait('the new conversation answered it in its topic', lambda: x.posts(answer), 60)
    status = wait('the old producer recorded it reviewed', lambda: (
        lambda s: s if s['producer']['pending'] is False and s['producer']['cursor_entries'] >= 1 else None)(
        j.read('heartbeat', 'status')['result']), 60)
    time.sleep(2)
    items = x.journal('heartbeat')
    text = items[0]['payload']['text']
    phases = x.j.row("SELECT json_extract(r.value,'$.phase') FROM bot_state, json_each(bot_state.value,'$.native_returns') r "
                     "WHERE bot_state.key LIKE 'heartbeat_producer:%'")
    originals = x.originals(lambda o: o['author'].get('kind') == 'module')
    counts = {'journal_items': len(items), 'inlined_report': 'disk almost full' in text,
              'old_reader_named': 'heartbeat_source' in text or 'heartbeat_reported' in text,
              'applied': x.flag_rows('SELECT applied FROM journal WHERE seq=?', (items[0]['seq'],))[0][0],
              'new_core_originals': len(originals),
              'author': originals[0]['author'] if originals else None,
              'harness_read_batch': x.harness_read('[Heartbeat batch '),
              'topic_echoes': len(x.posts(answer)),
              'old_native_turns': x.native_starts() - x.old_starts,
              'return_phases': sorted({p for (p,) in phases}),
              'pending': status['producer']['pending']}
    assert counts == {'journal_items': 1, 'inlined_report': True, 'old_reader_named': False, 'applied': 1,
                      'new_core_originals': 1, 'author': {'kind': 'module', 'name': 'heartbeat'},
                      'harness_read_batch': 1, 'topic_echoes': 1, 'old_native_turns': 0,
                      'return_phases': ['accepted_terminal_reviewed'], 'pending': False}, counts
    report('H heartbeat batch journaled, answered in the topic, reviewed once', counts)


def app_submission(x):
    j = x.j
    answer = f'APP-ANSWER-{time.time_ns()}'
    binding = j.read('presentation', 'list', '0', '0')['result']['binding']
    body = {'id': str(uuid.uuid4()), 'binding': binding, 'text': f'from the app [fixture:reply={answer}]'}
    submitted = j.read('input', 'submit', json.dumps(body))['result']
    assert submitted['phase'] == 'journaled', submitted

    def shown():
        page = j.read('presentation', 'list', '0', '0')['result']
        return [i for i in page['items'] if i['kind'] == 'integrator_answer' and answer in i.get('preview', '')]
    wait('the answer is shown in the app', shown, 60)
    receipts = wait('the Gateway receipt', lambda: [r for r in x.flag_rows(
        'SELECT id, destination, message, receipt FROM gateway_deliveries WHERE text LIKE ?', (f'%{answer}%',)) if r[3]])
    time.sleep(2)
    web = x.originals(lambda o: (o.get('dedup') or '') == f'web:{body["id"]}')
    counts = {'journal_items': len([e for e in x.journal('web') if e['dedup'] == f'web:{body["id"]}']),
              'new_core_originals': len(web),
              'surface': web[0]['surface'] if web else None,
              'destination': list(receipts[0][1:3]),
              'gateway_deliveries': len(receipts),
              'receipt_native': receipts[0][3].startswith('native:'),
              'shown_in_app': len(shown()),
              'telegram_posts': len(x.posts(answer)),
              'harness_read': x.harness_read('from the app'),
              'old_native_turns': x.native_starts() - x.old_starts}
    assert counts == {'journal_items': 1, 'new_core_originals': 1,
                      'surface': 'web', 'destination': [x.general, body['id']],
                      'gateway_deliveries': 1, 'receipt_native': True, 'shown_in_app': 1, 'telegram_posts': 0,
                      'harness_read': 1, 'old_native_turns': 0}, counts
    report('W DaimonApp submission answered in the app through the Gateway', counts)


def main():
    x = Rig()
    try:
        heartbeat(x)
        app_submission(x)
    except BaseException:
        print(x.tail(), file=sys.stderr)
        raise
    finally:
        x.close()


if __name__ == '__main__':
    main()
