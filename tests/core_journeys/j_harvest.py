#!/usr/bin/env python3
"""What a conversation of the new core lived reaches the daimon's memory
(#1828): DaimonMemoryKit's own sleep, at a pinned release, on a conversation
that `daimon-entry` serves. Nothing of DMK is copied or imitated: its silence
watcher, its planner, its admission through the engine flag, its reader of the
core's record, its writer and the reader the daimon recalls with. Simulated:
the model's answer, the service manager that starts the sleep, and the hours of
silence.

H1. a person's exchanges with the conversation, then silence: the sleep asks
    that conversation once, in the session that had them; its answer is
    written in the daimon's memory, attributed to its body, and recalled from
    there. The person is shown none of it.
H2. the same sleep again, and the next one with nothing new, asks nothing and
    writes nothing twice; what is said later is asked about in its turn.

usage: j_harvest.py <daimon-test-entry> <daimon-reference-adapter> <daimon-memory-kit checkout>
(daimon-entry and daimon-engine-flag are taken from beside the first)
"""
import datetime as dt
import json
import os
import pathlib
import sqlite3
import subprocess
import sys

from harness import run
from j_files import BIN, KEY, Rig, wait

DMK = pathlib.Path(sys.argv[3] if len(sys.argv) > 3 else 'daimon-memory-kit').resolve() / 'scripts'
BEING, BEING_REF = 'test-being', 'dm:being:v1:' + 'A' * 43
QUESTION = 'sleep harvest, low priority'


class Sleep(Rig):
    """The production entry, and beside it the daimon's memory and its sleep."""

    def __enter__(self):
        super().__enter__()
        self.at = dt.datetime.now(dt.timezone.utc)
        self.pool = self.root / 'memory' / 'pool.sqlite'
        self.pool.parent.mkdir()
        self.outbox = self.root / 'outbox'
        env = {k: v for k, v in os.environ.items() if not k.startswith(('HMK_', 'HERMES_', 'AGENT_MEMORY'))}
        self.env = {**env, 'PATH': f'{self.root}/bin:{env["PATH"]}'}
        self.dmk('memoryctl.py', 'init', HMK_DB_PATH=str(self.pool), HMK_AGENT_MEMORY_BASE=str(self.pool.parent))
        (self.root / 'bin').mkdir(exist_ok=True)
        # The watcher starts the sleep with the service manager: the journey runs it itself.
        manager = self.root / 'bin' / 'systemctl'
        manager.write_text(f'#!/bin/sh\necho "$@" >> {self.root}/started\n')
        manager.chmod(0o755)
        gateway = self.root / 'gateway.sqlite'
        with sqlite3.connect(gateway) as db:  # the old engine's store: no message there
            db.executescript('CREATE TABLE incoming_updates(update_id INTEGER, updated_at TEXT, status TEXT, payload_json TEXT);'
                             'CREATE TABLE original_ingress_order(channel TEXT, event_id TEXT, captured_at TEXT);'
                             'CREATE TABLE turns(status TEXT, from_user_id INTEGER);')
        self.write('binding.json', {
            'schema': 'hmk.deep-recall.binding/v1', 'being_ref': BEING_REF, 'body_ref': 'body:testhost:reader',
            'pools': [{'name': 'main', 'database': str(self.pool)}]})
        self.write('labels.json', {'schema': 'dm.labels.registry/v1', 'beings': {BEING_REF: BEING}, 'overrides': {}})
        self.profile = self.write('profile.json', {
            'schema': 'dmk.session-harvest-profile/v1', 'being': BEING, 'mode': 'live',
            'state_dir': str(self.root / 'harvest'),
            'inventory': [{'kind': 'core-entries', 'owner': BEING, 'entries': [
                {'entry': str(self.root / 'entry.json'), 'name': 'topic', 'conversation': KEY}]}],
            'budget': {'max_sessions_per_night': 1, 'min_completed_turns': 2, 'initial_lookback_days': 2},
            'routing': {'dmk': {'memoryctl': str(DMK / 'memoryctl.py'), 'binding': str(self.root / 'binding.json'),
                                'labels': str(self.root / 'labels.json'), 'pool': 'main'}}})
        self.sueno = self.write('sueno.json', {
            'runtime': str(DMK), 'profile': str(self.profile), 'gateway_db': str(gateway),
            'flag_store': str(self.root / 'flag.sqlite'), 'flag_cli': str(BIN / 'daimon-engine-flag'),
            'outbox': str(self.outbox),
            'watch': {'human_id': 100, 'silence_hours': 2.5, 'state_dir': str(self.root / 'watch'),
                      'entries': [str(self.root / 'entry.json')]}})
        return self

    def write(self, name, value):
        path = self.root / name
        path.write_text(json.dumps(value))
        path.chmod(0o600)
        return path

    def dmk(self, script, *args, ok=(0,), **env):
        """One of DMK's own commands, at this sleep's hour: its last line."""
        done = subprocess.run([sys.executable, '-B', str(DMK / script), *map(str, args)], capture_output=True, text=True,
                              timeout=60, env={**self.env, 'SUENO_NOW': self.at.isoformat(), **env})
        assert done.returncode in ok, f'{script} {args}: {done.returncode} {done.stdout[-600:]} {done.stderr[-600:]}'
        lines = done.stdout.splitlines()
        return json.loads(lines[-1]) if lines and lines[-1].startswith('{') else {}

    def later(self, hours):
        self.at = dt.datetime.now(dt.timezone.utc) + dt.timedelta(hours=hours)

    def native(self):
        """What the harness itself received, in the session that had it."""
        [record] = self.root.glob('entry/**/native-*.json')
        return record, json.loads(record.read_text())

    def remembers(self, *items):
        """What the model answers when it is asked."""
        record, _ = self.native()
        answer = {'items': [{'kind': 'lesson', 'destination': 'dmk', 'text': text, 'title': title,
                             'why_durable': 'it holds in any project'} for title, text in items],
                  'project_updates': 'nothing to update'}
        (record.parent / 'answers.json').write_text(json.dumps(
            {QUESTION: f'This is what stays. <harvest>{json.dumps(answer)}</harvest>'}))

    def exchange(self, *texts):
        for text in texts:
            self.say(text)
            wait(f'the answer to {text!r}', lambda text=text: self.texts(text))

    def asked(self):
        """The questions the harness was given."""
        return [r for r in self.native()[1]['history'] if QUESTION in r['text']]

    def sleep(self):
        """The silence is seen, and the sleep it starts does its part."""
        return self.dmk('sueno_watch.py', 'check', '--config', self.sueno), \
            self.dmk('harvest_sueno.py', 'night', '--config', self.sueno)

    def keep(self, request):
        """What the owner runs in the morning: the answer is read, then written."""
        got = wait('the answer', lambda: (lambda r: r if r['state'] != 'pending' else None)(
            self.dmk('session_harvest.py', 'collect', '--profile', self.profile, '--request-id', request, ok=(0, 4))))
        written = self.dmk('session_harvest.py', 'consolidate', '--profile', self.profile, '--apply',
                           '--sueno-config', self.sueno)
        return got, written

    def recalled(self, query):
        """What the daimon's own recall finds."""
        code = ('import json, sys; sys.path.insert(0, sys.argv[1]); import hmk_mcp; '
                'print(json.dumps(hmk_mcp.recall(hmk_mcp.load_binding(sys.argv[2]), action="search", query=sys.argv[3])))')
        done = subprocess.run([sys.executable, '-B', '-c', code, str(DMK), str(self.root / 'binding.json'), query],
                              capture_output=True, text=True, timeout=60, env=self.env)
        assert done.returncode == 0, done.stderr[-800:]
        return done.stdout

    def records(self):
        with sqlite3.connect(f'{self.pool.as_uri()}?mode=ro', uri=True) as db:
            return db.execute('SELECT count(*) FROM chapters').fetchone()[0]


def reaches_memory():
    with Sleep() as x:
        x.exchange('The bridge held because two people checked each knot', 'Then we crossed with the children')
        x.remembers(('Two people for each knot', 'A rope bridge is trusted when two people have checked each knot.'))
        x.later(3)
        watch, night = x.sleep()
        assert watch['state'] == 'woke (silence)', watch
        assert night['state'] == 'done' and len(night['requests']) == 1, night
        [request] = night['requests']
        [asked] = wait('the question', x.asked)
        # In the very session that had the exchanges, which it still holds.
        heard = [r['text'] for r in x.native()[1]['history']]
        assert ['knot' in t for t in heard][:2] == [True, False] and 'children' in heard[1] and heard[2] == asked['text'], heard
        got, written = x.keep(request)
        assert (got['state'], got['items'], got['source_instance']) == ('answered', 1, f'{BEING}.reference@testhost'), got
        assert written.get('performed') is True and written['destination'] == 'dmk', written
        assert x.records() == 1
        found = x.recalled('rope bridge knot')
        assert 'Two people for each knot' in found, found[:800]
        assert not x.texts('harvest') and not x.texts('This is what stays'), 'the person was shown the harvest'


def once():
    with Sleep() as x:
        x.exchange('We planted the first tree by the well', 'The rain came that same night')
        x.remembers(('The first tree', 'The first tree was planted by the well, and the rain came that night.'))
        x.later(3)
        _, night = x.sleep()
        [request] = night['requests']
        x.keep(request)
        # The wake is over: the same silence starts no other.
        assert x.sleep()[1]['state'] == 'no-wake'
        again = x.dmk('session_harvest.py', 'consolidate', '--profile', x.profile, '--apply', '--sueno-config', x.sueno)
        assert again == {} and x.records() == 1 and len(x.asked()) == 1
        # Life goes on, and only what is new is asked about.
        x.exchange('Today the tree has its first leaves', 'And the children named it')
        x.remembers(('The tree has a name', 'The children gave the tree a name when it had its first leaves.'))
        x.later(6)
        x.dmk('sueno_watch.py', 'check', '--config', x.sueno)
        _, night = x.sleep()
        assert night['state'] == 'done' and len(night['requests']) == 1 and night['requests'] != [request], night
        x.keep(night['requests'][0])
        assert x.records() == 2 and len(x.asked()) == 2
        assert 'The tree has a name' in x.recalled('children tree name leaves')


if __name__ == '__main__':
    run([('H1 what was lived in a conversation of the new core is recalled from the daimon\'s memory', reaches_memory),
         ('H2 a sleep asks once, and later only about what is new', once)])
