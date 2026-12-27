"""DaimonMemoryKit's own sleep beside a production entry, for the journeys that
harvest a conversation (j_harvest.py, j_harvest_move.py): its scripts are run
as they are in a checkout of theirs, never copied. Simulated: the model's
answer, the service manager that starts the sleep, and the hours of silence.

A rig that mixes it in has `root` (with `entry.json`) and calls `prepare`."""
import datetime as dt
import json
import os
import sqlite3
import subprocess
import sys

BEING, BEING_REF = 'test-being', 'dm:being:v1:' + 'A' * 43
QUESTION = 'sleep harvest, low priority'


class DmkSleep:
    def prepare(self, scripts, flag_cli, key, gateway, wait, others=()):
        """The daimon's memory and its sleep over this rig's entry; `others`
        are more (entry.json, conversation) of the inventory."""
        self.scripts, self.waits = scripts, wait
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
        self.write('binding.json', {
            'schema': 'hmk.deep-recall.binding/v1', 'being_ref': BEING_REF, 'body_ref': 'body:testhost:reader',
            'pools': [{'name': 'main', 'database': str(self.pool)}]})
        self.write('labels.json', {'schema': 'dm.labels.registry/v1', 'beings': {BEING_REF: BEING}, 'overrides': {}})
        self.profile = self.write('profile.json', {
            'schema': 'dmk.session-harvest-profile/v1', 'being': BEING, 'mode': 'live',
            'state_dir': str(self.root / 'harvest'),
            'inventory': [{'kind': 'core-entries', 'owner': BEING, 'entries': [
                {'entry': str(entry), 'name': f'topic-{n}', 'conversation': conversation}
                for n, (entry, conversation) in enumerate([(self.root / 'entry.json', key), *others])]}],
            'budget': {'max_sessions_per_night': 1, 'min_completed_turns': 2, 'initial_lookback_days': 30},
            'routing': {'dmk': {'memoryctl': str(scripts / 'memoryctl.py'), 'binding': str(self.root / 'binding.json'),
                                'labels': str(self.root / 'labels.json'), 'pool': 'main'}}})
        self.sueno = self.write('sueno.json', {
            'runtime': str(scripts), 'profile': str(self.profile), 'gateway_db': str(gateway),
            'flag_store': str(self.root / 'flag.sqlite'), 'flag_cli': str(flag_cli),
            'outbox': str(self.outbox),
            'watch': {'human_id': 100, 'silence_hours': 2.5, 'state_dir': str(self.root / 'watch'),
                      'entries': [str(self.root / 'entry.json')]}})

    def write(self, name, value):
        path = self.root / name
        path.write_text(json.dumps(value))
        path.chmod(0o600)
        return path

    def dmk(self, script, *args, ok=(0,), **env):
        """One of DMK's own commands, at this sleep's hour: its last line."""
        done = subprocess.run([sys.executable, '-B', str(self.scripts / script), *map(str, args)], capture_output=True, text=True,
                              timeout=180, env={**self.env, 'SUENO_NOW': self.at.isoformat(), **env})
        assert done.returncode in ok, f'{script} {args}: {done.returncode} {done.stdout[-600:]} {done.stderr[-600:]}'
        self.said = done.stdout + done.stderr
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

    def asked(self):
        """The questions the harness was given."""
        return [r for r in self.native()[1]['history'] if QUESTION in r['text']]

    def sleep(self):
        """The silence is seen, and the sleep it starts does its part."""
        return self.dmk('sueno_watch.py', 'check', '--config', self.sueno), \
            self.dmk('harvest_sueno.py', 'night', '--config', self.sueno)

    def report(self):
        """What the owner reads of the last night."""
        return max(self.root.glob('harvest/nights/*/report.md')).read_text()

    def keep(self, request):
        """What the owner runs in the morning: the answer is read, then written."""
        got = self.waits('the answer', lambda: (lambda r: r if r['state'] != 'pending' else None)(
            self.dmk('session_harvest.py', 'collect', '--profile', self.profile, '--request-id', request, ok=(0, 4))))
        written = self.dmk('session_harvest.py', 'consolidate', '--profile', self.profile, '--apply',
                           '--sueno-config', self.sueno)
        return got, written

    def recalled(self, query):
        """What the daimon's own recall finds."""
        code = ('import json, sys; sys.path.insert(0, sys.argv[1]); import hmk_mcp; '
                'print(json.dumps(hmk_mcp.recall(hmk_mcp.load_binding(sys.argv[2]), action="search", query=sys.argv[3])))')
        done = subprocess.run([sys.executable, '-B', '-c', code, str(self.scripts), str(self.root / 'binding.json'), query],
                              capture_output=True, text=True, timeout=60, env=self.env)
        assert done.returncode == 0, done.stderr[-800:]
        return done.stdout

    def records(self):
        """The daimon's memory itself: each record's text, and the body it is attributed to."""
        with sqlite3.connect(f'{self.pool.as_uri()}?mode=ro', uri=True) as db:
            db.row_factory = sqlite3.Row
            rows = [dict(r) for r in db.execute('SELECT * FROM chapters ORDER BY rowid')]
        return [(r['raw'], json.loads(r['source_metadata_json'] or '{}').get('source_instance')) for r in rows]
