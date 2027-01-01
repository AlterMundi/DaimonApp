#!/usr/bin/env python3
"""topic-unfinished.py: what counts as nothing to finish, and what cannot be read counts as busy; and deploy-topic.sh asks the one of its own release."""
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
import unittest

HERE = pathlib.Path(__file__).resolve().parent
SESSION = '11111111-2222-3333-4444-555555555555'
# What an entry's process does here: it may start another, and is ready once it did.
STARTS = ('import os, subprocess, sys; child = os.environ.get("starts") and '
          'subprocess.Popen([os.environ["starts"], *(["-f", os.environ["holds"]] if "holds" in os.environ else ["60"])], stdout=subprocess.DEVNULL); '
          'print(flush=True); sys.stdin.read(); child and child.kill()')
END = {'type': 'assistant', 'message': {'stop_reason': 'end_turn'}}


class Case(unittest.TestCase):
    def setUp(self):
        held = tempfile.TemporaryDirectory()
        self.addCleanup(held.cleanup)
        self.root = pathlib.Path(held.name)
        self.home = self.root / 'home'
        self.home.mkdir()

    def asked(self, *args):
        done = subprocess.run([sys.executable, '-I', HERE / 'topic-unfinished.py', *map(str, args)], capture_output=True, text=True, timeout=60,
                              env={**os.environ, 'HOME': str(self.home)})
        return done.stdout.strip()

    def entry(self, *kinds, **given):
        """The process of an entry whose core has these documents; None: a store that is not one."""
        at = self.root / 'daimon-t60'
        (at / 'core').mkdir(parents=True)
        if None in kinds:
            (at / 'core/core.sqlite').write_text('not a store')
        else:
            with contextlib.closing(sqlite3.connect(at / 'core/core.sqlite')) as db, db:
                db.execute('CREATE TABLE docs(kind TEXT, id TEXT, body TEXT)')
                db.executemany("INSERT INTO docs VALUES(?, 'x', '{}')", [(k,) for k in kinds])
        process = subprocess.Popen([sys.executable, '-I', '-c', STARTS, at / 'entry.json'], stdin=subprocess.PIPE, stdout=subprocess.PIPE, env={**os.environ, **given})
        self.addCleanup(process.communicate)
        process.stdout.readline()  # it runs: its command line is there to read
        return process.pid

    def codex(self):
        """A stand-in for an app-server: its name is what tells one. A script, as a program of a multi-call coreutils does not run under another name."""
        (self.root / 'codex').write_text('#!/bin/sh\n[ "$1" = -f ] && exec 3<"$2"\nread _\n')
        (self.root / 'codex').chmod(0o755)

    def transcript(self, name, age, *records):
        path = self.home / '.local/state/claude-altermundi/a/config/projects/p' / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(''.join(json.dumps(r) + '\n' for r in records))
        os.utime(path, (time.time() - age,) * 2)
        return path

    def test_a_session_that_never_had_a_turn_has_nothing_to_finish(self):
        self.assertEqual(self.asked('claude', SESSION, self.entry('conversation')), '0')

    def test_a_transcript_that_is_missing_after_a_turn_is_busy(self):
        self.assertEqual(self.asked('claude', SESSION, self.entry('conversation', 'turn')), '99')

    def test_the_reference_harness_starts_nothing_by_itself(self):
        self.assertEqual(self.asked('reference', SESSION, 0), '0')

    def test_what_cannot_be_read_is_busy(self):
        self.assertEqual(self.asked('claude', SESSION, self.entry(None)), '99', 'its store')
        for args in (('claude', SESSION, 0), ('claude', 'x', 0), ('codex', SESSION, 0), ('codex', SESSION, os.getpid()), ('other', SESSION, 0), ('claude', SESSION, 'x'), ()):
            self.assertEqual(self.asked(*args), '99', args)
        self.transcript(f'{SESSION}.jsonl', 300, END).unlink()
        (self.home / f'.local/state/claude-altermundi/a/config/projects/p/{SESSION}.jsonl').mkdir()
        self.assertEqual(self.asked('claude', SESSION, 0), '99', 'its transcript')

    def test_the_turn_and_the_subagents_of_a_claude_session_are_counted(self):
        self.transcript(f'{SESSION}.jsonl', 300, END)
        self.assertEqual(self.asked('claude', SESSION, 0), '0')
        self.transcript(f'{SESSION}/subagents/one.jsonl', 300, {'type': 'user'})
        self.assertEqual(self.asked('claude', SESSION, 0), '1')
        self.transcript(f'{SESSION}.jsonl', 5, END)
        self.assertEqual(self.asked('claude', SESSION, 0), '2', 'it ended just now')

    def test_a_codex_session_that_never_had_a_turn_has_nothing_to_finish(self):
        self.codex()
        for kinds, said in ((('conversation',), '0'), (('conversation', 'turn'), '99')):
            with self.subTest(kinds):
                shutil.rmtree(self.root / 'daimon-t60', ignore_errors=True)
                main = self.entry(*kinds, starts=str(self.root / 'codex'))
                self.assertEqual(self.asked('codex', SESSION, main), said)

    def test_what_codex_holds_open_is_work_also_before_the_first_turn_of_the_core(self):
        self.codex()
        held = self.root / 'rollout-held.jsonl'
        for last, said in (('task_started', '1'), ('task_complete', '0')):
            with self.subTest(last):
                shutil.rmtree(self.root / 'daimon-t60', ignore_errors=True)
                held.unlink(missing_ok=True)
                held.write_text(json.dumps({'type': 'event_msg', 'payload': {'type': last}}) + '\n')
                os.utime(held, (time.time() - 300,) * 2)
                main = self.entry('conversation', starts=str(self.root / 'codex'), holds=str(held))
                for _ in range(50):  # it opens the file a moment after it starts
                    child = subprocess.run(['pgrep', '-P', str(main)], capture_output=True, text=True).stdout.split()
                    if child and any(os.path.realpath(fd) == str(held.resolve()) for fd in pathlib.Path(f'/proc/{child[0]}/fd').iterdir()):
                        break
                    time.sleep(0.1)
                self.assertEqual(self.asked('codex', SESSION, main), said)

    def test_a_session_outside_the_rotation_of_accounts_is_read_where_its_unit_keeps_it(self):
        own = self.home / '.claude-[body]'  # a name is a name, never a pattern
        main = self.entry('conversation', 'turn', CLAUDE_CONFIG_DIR=str(own))
        self.assertEqual(self.asked('claude', SESSION, main), '99', 'it is nowhere')
        path = own / 'projects/p' / f'{SESSION}.jsonl'
        (path.parent / SESSION / 'subagents').mkdir(parents=True)
        shutil.move(self.transcript(f'{SESSION}.jsonl', 300, END), path)
        self.assertEqual(self.asked('claude', SESSION, main), '0')
        shutil.move(self.transcript('agent-1.jsonl', 300, {'type': 'user', 'message': {}}), path.parent / SESSION / 'subagents/agent-1.jsonl')
        self.assertEqual(self.asked('claude', SESSION, main), '1', 'its subagent works')

    def antigravity(self, *kinds, more=(), copies=1, busy=None):
        """An entry with the adapter of an Antigravity session below it, and that adapter's state directory."""
        at = self.root / 'daimon-t61'
        state, program = at / 'core/adapter', self.root / 'daimon-agy-sdk-adapter'
        (state / 'agy-sdk/store').mkdir(parents=True)
        (state / f'adapter-{SESSION}.json').write_text(json.dumps({'busy': busy, 'turns': []}))
        (state / 'agy-sdk-health.json').write_text('{"ok": true, "works": null}')
        with contextlib.closing(sqlite3.connect(at / 'core/core.sqlite')) as db, db:
            db.execute('CREATE TABLE docs(kind TEXT, id TEXT, body TEXT)')
            db.executemany("INSERT INTO docs VALUES(?, 'x', '{}')", [(k,) for k in kinds])
        run = 'import subprocess,sys; own = [subprocess.Popen([%r, %r, "--state-dir", "/not/this/one", "--state-dir", %r, *%r], executable=sys.executable) for _ in range(%d)]; print(flush=True); sys.stdin.read(); [p.kill() for p in own]'
        wait = self.root / 'wait.py'
        wait.write_text('import time; time.sleep(60)')
        process = subprocess.Popen([sys.executable, '-I', '-c', run % (str(program), str(wait), str(state), list(more), copies), at / 'entry.json'], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        self.addCleanup(process.communicate)
        process.stdout.readline()
        return process.pid, state / 'agy-sdk/store'

    def wrote(self, path, age):
        path.write_text('')
        os.utime(path, (time.time() - age,) * 2)

    def test_the_turn_and_the_trajectories_of_an_antigravity_session_are_counted(self):
        main, store = self.antigravity('conversation', 'turn')
        self.assertEqual(self.asked('antigravity', SESSION, main), '99', 'no trajectory after a turn')
        self.wrote(store / f'{SESSION}.db', 300)
        self.assertEqual(self.asked('antigravity', SESSION, main), '0')
        self.wrote(store / 'subagent.db', 5)
        self.assertEqual(self.asked('antigravity', SESSION, main), '1', 'a subagent writes')
        self.wrote(store / f'{SESSION}.db-wal', 5)
        self.assertEqual(self.asked('antigravity', SESSION, main), '2')
        (store.parent.parent / f'adapter-{SESSION}.json').write_text('{"busy": "t1"}')
        self.assertEqual(self.asked('antigravity', SESSION, main), '3', 'its turn')
        (store.parent.parent / f'adapter-{SESSION}.json').unlink()
        self.assertEqual(self.asked('antigravity', SESSION, main), '99', 'no journal')
        self.assertEqual(self.asked('antigravity', SESSION, os.getpid()), '99', 'no adapter')

    def test_a_subagent_that_thinks_after_the_turn_is_counted_however_long_it_writes_nothing(self):
        main, store = self.antigravity('conversation', 'turn')
        for name in (SESSION, 'subagent'):
            self.wrote(store / f'{name}.db', 3000)
        health = store.parent.parent / 'agy-sdk-health.json'
        for said, count in (('{"works": "a subagent of Antigravity is at work"}', '1'), ('{"works": null}', '0'),
                            ('{"ok": true}', '0'), ('{"works', '99')):  # an adapter of before, whose turn stays open, has none
            health.write_text(said)
            self.assertEqual(self.asked('antigravity', SESSION, main), count, said)
        health.unlink()
        self.assertEqual(self.asked('antigravity', SESSION, main), '99', 'no word of it')

    def test_an_antigravity_session_that_never_had_a_turn_has_nothing_to_finish(self):
        self.assertEqual(self.asked('antigravity', SESSION, self.antigravity('conversation')[0]), '0')

    def test_an_antigravity_store_elsewhere_is_the_one_that_is_read(self):
        main, _ = self.antigravity('conversation', 'turn', more=['--option', f'storage-dir={self.root}/other'])
        (self.root / 'other/store').mkdir(parents=True)
        self.wrote(self.root / f'other/store/{SESSION}.db', 5)
        self.assertEqual(self.asked('antigravity', SESSION, main), '1')

    def test_two_antigravity_adapters_are_no_evidence(self):
        main, store = self.antigravity('conversation', 'turn', copies=2)
        self.wrote(store / f'{SESSION}.db', 300)
        self.assertEqual(self.asked('antigravity', SESSION, main), '99')

    def kept(self, state, harness):
        """The store of a Topic, which says its harness and its session, also with its entry frozen."""
        (state / 'core').mkdir()
        with contextlib.closing(sqlite3.connect(state / 'core/core.sqlite')) as db, db:
            db.execute('CREATE TABLE docs (kind TEXT, id TEXT, body TEXT)')
            db.executemany('INSERT INTO docs VALUES (?, ?, ?)', [('conversation', '100:60', json.dumps({'harness': harness, 'session': 's'})),
                                                                 ('session', 's', json.dumps({'native_session': SESSION}))])

    def test_a_deploy_asks_the_one_of_its_own_release_unless_told_another(self):
        releases, tools, state = self.root / 'releases', self.root / 'tools', self.home / '.local/state/daimon-t60'
        for d in (releases / 'core-one/bin', tools, state):
            d.mkdir(parents=True)
        for name in (HERE / 'release-files.txt').read_text().split():
            if name.startswith('scripts/topic/'):
                (releases / 'core-one' / name).parent.mkdir(parents=True, exist_ok=True)
                shutil.copy(HERE.parent.parent / name, releases / 'core-one' / name)
        (releases / 'topic-unfinished.py').write_text('print(7)\n')  # one that was left outside the release
        (self.root / 'other.py').write_text('print(5)\n')
        (state / 'entry.json').write_text(json.dumps({'status': '127.0.0.1:1', 'conversation': {'id': '100:60'}}))
        self.kept(state, 'reference')
        seen = {'turns': [], 'deliveries': [], 'processes': [], 'conversations': [{'id': '100:60', 'harness': 'reference', 'native_session': SESSION}]}
        for name, says in (('curl', json.dumps(seen)), ('systemctl', '0')):
            (tools / name).write_text(f"#!/bin/sh\necho '{says}'\n")
            (tools / name).chmod(0o755)
        env = {k: v for k, v in os.environ.items() if k != 'DAIMON_TOPIC_UNFINISHED'}
        env.update(HOME=str(self.home), PATH=f'{tools}:{os.environ["PATH"]}', DAIMON_CORE_RELEASES=str(releases), BUSY_ONLY='1')
        for more, count in (({}, '0'), ({'DAIMON_TOPIC_UNFINISHED': str(self.root / 'other.py')}, '5')):
            done = subprocess.run(['bash', releases / 'core-one/scripts/topic/deploy-topic.sh', '--close', 't60'], env={**env, **more}, capture_output=True, text=True, timeout=60)
            self.assertEqual(done.stdout.split()[-1:], [f'unfinished={count}'], done.stdout + done.stderr)

    def test_the_processes_of_an_idle_antigravity_are_no_work(self):
        """Its relay and localharness stay up while nothing runs; what a command of the model runs is work."""
        tools, state = self.root / 'tools', self.home / '.local/state/daimon-t60'
        for d in (tools, state):
            d.mkdir(parents=True)
        (state / 'entry.json').write_text(json.dumps({'status': '127.0.0.1:1', 'conversation': {'id': '100:60'}}))
        self.kept(state, 'antigravity')
        (self.root / 'other.py').write_text('print(0)\n')
        run = '''import subprocess, sys
own = [subprocess.Popen(a, executable=e) for a, e in eval(sys.argv[2])]
print(*[p.pid for p in own], flush=True); sys.stdin.read(); [p.kill() for p in own]'''
        wait = self.root / 'wait.py'
        wait.write_text('import time; time.sleep(60)')
        relay = (['/x/daimon-agy-sdk-adapter --relay /y/bin/localharness', str(wait)], sys.executable)
        # As it is started, with no argument; its standard input is the one of this entry, which says nothing.
        harness = (['/y/google/antigravity/bin/localharness'], shutil.which('cat'))
        command = (['sleep', '60'], shutil.which('sleep'))
        env = {**os.environ, 'HOME': str(self.home), 'PATH': f'{tools}:{os.environ["PATH"]}', 'BUSY_ONLY': '1', 'DAIMON_TOPIC_UNFINISHED': str(self.root / 'other.py')}
        for children, processes, native in (([relay, harness], 0, 0), ([relay, harness, command], 1, 1)):
            entry = subprocess.Popen([sys.executable, '-I', '-c', run, '/x/bin/daimon-entry', repr(children)], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
            self.addCleanup(entry.communicate)
            pids = [int(p) for p in entry.stdout.readline().split()]
            tracked = [{'pid': p} for p in pids[:1] + pids[2:]]
            seen = {'turns': [], 'deliveries': [], 'processes': tracked, 'conversations': [{'id': '100:60', 'harness': 'antigravity', 'native_session': SESSION}]}
            for name, says in (('curl', json.dumps(seen)), ('systemctl', entry.pid)):
                (tools / name).write_text(f"#!/bin/sh\necho '{says}'\n")
                (tools / name).chmod(0o755)
            done = subprocess.run(['bash', HERE / 'deploy-topic.sh', '--close', 't60'], env=env, capture_output=True, text=True, timeout=60)
            self.assertEqual(done.stdout.split(), ['turns+deliveries=0', f'processes={processes}', f'native={native}', 'unfinished=0'], done.stderr)


if __name__ == '__main__':
    unittest.main()
