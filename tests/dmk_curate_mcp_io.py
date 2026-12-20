#!/usr/bin/env python3
"""DMK curation MCP server (scripts/core/dmk_curate_mcp.py): writes go
through memoryctl on the binding's pool, attributed to the binding's body
whatever the model asks; an existing title, a stale revision, an unknown
record, a projection DMK guards and a binding others may write are refused.

Without DMK_RUNTIME a stand-in memoryctl with DMK's command line and tables
serves; with DMK_RUNTIME=/path/to/runtime/vX/scripts (and DMK_PYTHON) the
same checks run against the real DMK on a fresh pool."""
import json
import os
import pathlib
import sqlite3
import subprocess
import sys
import tempfile
import textwrap
import unittest

SERVER = pathlib.Path(__file__).resolve().parents[1] / 'scripts' / 'core' / 'dmk_curate_mcp.py'
RUNTIME = os.environ.get('DMK_RUNTIME')
PYTHON = os.environ.get('DMK_PYTHON', sys.executable)

STAND_IN = textwrap.dedent('''
    import argparse, json, os, sqlite3, sys, time, uuid
    db = os.environ['HMK_DB_PATH']
    con = sqlite3.connect(db)
    con.executescript("""
      CREATE TABLE IF NOT EXISTS shelves (id INTEGER PRIMARY KEY, name TEXT UNIQUE NOT NULL);
      CREATE TABLE IF NOT EXISTS books (id INTEGER PRIMARY KEY, shelf_id INTEGER, title TEXT);
      CREATE TABLE IF NOT EXISTS chapters (id INTEGER PRIMARY KEY, book_id INTEGER, title TEXT, raw TEXT,
        record_uid TEXT, revision INTEGER, source_metadata_json TEXT, actor TEXT, tags TEXT,
        embed_disabled INTEGER DEFAULT 0, embed_disable_reason TEXT);
      CREATE TABLE IF NOT EXISTS daimon_projections (chapter_id INTEGER);
      INSERT OR IGNORE INTO shelves(name) VALUES ('identity'), ('library'), ('episodes');
    """)
    p = argparse.ArgumentParser(); sub = p.add_subparsers(dest='cmd')
    a = sub.add_parser('add-text')
    for f in ('--shelf', '--title', '--raw', '--tags', '--summary', '--actor', '--metadata-json', '--type'):
        a.add_argument(f)
    a.add_argument('--importance', type=float); a.add_argument('--event-ts', type=int)
    u = sub.add_parser('update'); u.add_argument('--id', type=int); u.add_argument('--if-revision', type=int)
    for f in ('--raw', '--title', '--tags', '--summary', '--actor', '--metadata-json', '--type'):
        u.add_argument(f)
    u.add_argument('--importance', type=float); u.add_argument('--event-ts', type=int)
    x = p.parse_args()
    with open(db + '.argv', 'a') as log:
        log.write(json.dumps(sys.argv[1:]) + '\\n')
    if x.cmd == 'add-text':
        sid = con.execute('SELECT id FROM shelves WHERE name=?', (x.shelf,)).fetchone()[0]
        bid = con.execute('INSERT INTO books(shelf_id, title) VALUES (?, ?)', (sid, x.title)).lastrowid
        con.execute('INSERT INTO chapters(book_id, title, raw, record_uid, revision, source_metadata_json, actor, tags)'
                    ' VALUES (?,?,?,?,1,?,?,?)', (bid, x.title, x.raw, str(uuid.uuid4()), x.metadata_json, x.actor, x.tags))
    else:
        row = con.execute('SELECT revision FROM chapters WHERE id=?', (x.id,)).fetchone()
        if con.execute('SELECT 1 FROM daimon_projections WHERE chapter_id=?', (x.id,)).fetchone():
            sys.exit('projection-managed chapters cannot be changed through generic update')
        if row[0] != x.if_revision:
            sys.exit('native revision conflict; existing record preserved')
        con.execute('UPDATE chapters SET revision=revision+1, raw=COALESCE(?, raw), source_metadata_json=? WHERE id=?',
                    (x.raw, x.metadata_json, x.id))
    con.commit()
    print(json.dumps({'ok': True}))
''')


class Curation(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = pathlib.Path(self.tmp.name)
        self.db = self.root / 'pool' / 'library.db'
        self.db.parent.mkdir()
        env = {'PATH': '/usr/bin:/bin', 'HOME': str(self.root), 'HMK_DB_PATH': str(self.db),
               'HMK_AGENT_MEMORY_BASE': str(self.db.parent), 'HMK_WORKSPACE_ROOT': str(self.root)}
        if RUNTIME:
            self.memoryctl = os.path.join(RUNTIME, 'memoryctl.py')
            subprocess.run([PYTHON, '-B', self.memoryctl, 'init'], env=env, check=True, capture_output=True)
        else:
            self.memoryctl = str(self.root / 'memoryctl.py')
            pathlib.Path(self.memoryctl).write_text(STAND_IN)
            subprocess.run([PYTHON, '-B', self.memoryctl], env=env, capture_output=True)
        self.env = {k: v for k, v in env.items() if k != 'HMK_DB_PATH'}
        self.binding = self.write_binding('codex:host:being')

    def tearDown(self):
        self.tmp.cleanup()

    def write_binding(self, body, mode=0o600, name='binding.json', pools=None):
        path = self.root / name
        path.write_text(json.dumps({'schema': 'hmk.deep-recall.binding/v1', 'being_ref': 'being', 'body_ref': body,
                                    'pools': pools or [{'name': 'main', 'database': str(self.db)}]}))
        path.chmod(mode)
        return path

    def serve(self, *calls, binding=None, extra=()):
        lines = [json.dumps({'jsonrpc': '2.0', 'id': 1, 'method': 'initialize', 'params': {}})]
        lines += [json.dumps({'jsonrpc': '2.0', 'id': i, 'method': 'tools/call',
                              'params': {'name': n, 'arguments': a}}) for i, (n, a) in enumerate(calls, 2)]
        out = subprocess.run([PYTHON, '-B', str(SERVER), '--memoryctl', self.memoryctl,
                              '--binding', str(binding or self.binding), *extra],
                             input='\n'.join(lines) + '\n', capture_output=True, text=True, env=self.env, timeout=120)
        return out, [json.loads(line) for line in out.stdout.splitlines()][1:]

    def result(self, reply):
        r = reply['result']
        return r['isError'], r['content'][0]['text']

    def rows(self):
        con = sqlite3.connect(self.db)
        try:
            return con.execute('SELECT title, revision, source_metadata_json, record_uid FROM chapters').fetchall()
        finally:
            con.close()

    def test_tools_are_writes_and_not_destructive(self):
        out = subprocess.run([PYTHON, '-B', str(SERVER), '--memoryctl', self.memoryctl, '--binding', str(self.binding)],
                             input=json.dumps({'jsonrpc': '2.0', 'id': 1, 'method': 'tools/list'}) + '\n',
                             capture_output=True, text=True, env=self.env, timeout=30)
        tools = {t['name']: t for t in json.loads(out.stdout)['result']['tools']}
        self.assertEqual(set(tools), {'dmk_remember', 'dmk_correct'})
        for t in tools.values():
            self.assertIs(t['annotations']['readOnlyHint'], False)
            self.assertIs(t['annotations']['destructiveHint'], False)
        self.assertEqual(tools['dmk_remember']['inputSchema']['properties']['shelf']['enum'],
                         ['identity', 'library', 'episodes'])

    def test_remember_is_attributed_to_the_binding_body(self):
        _, [added, again] = self.serve(
            ('dmk_remember', {'shelf': 'library', 'title': 'A decision', 'text': 'We chose X because Y.',
                              'mode': 'reported', 'subject': 'project', 'source_instance': 'claude:host:being',
                              'tags': ['project']}),
            ('dmk_remember', {'shelf': 'library', 'title': 'A decision', 'text': 'Again.'}))
        error, text = self.result(added)
        self.assertFalse(error, text)
        answer = json.loads(text)
        self.assertEqual((answer['body_ref'], answer['revision'], answer['shelf']), ('codex:host:being', 1, 'library'))
        [(title, revision, meta, uid)] = self.rows()
        meta = json.loads(meta)
        self.assertEqual(meta['source_instance'], 'codex:host:being', 'the model cannot choose the body')
        self.assertEqual((meta['mode'], meta['subject']), ('reported', 'project'))
        self.assertEqual(uid, answer['record_uid'])
        error, text = self.result(again)
        self.assertTrue(error)
        self.assertIn('already on the shelf', text)
        self.assertEqual(len(self.rows()), 1)

    def test_correct_needs_the_revision_read_and_keeps_provenance(self):
        _, [added] = self.serve(('dmk_remember', {'shelf': 'episodes', 'title': 'A day', 'text': 'It rained.',
                                                  'mode': 'observed'}))
        uid = json.loads(self.result(added)[1])['record_uid']
        _, [fixed, stale, empty, unknown] = self.serve(
            ('dmk_correct', {'record_uid': uid, 'expected_revision': 1, 'text': 'It snowed.'}),
            ('dmk_correct', {'record_uid': uid, 'expected_revision': 1, 'text': 'Stale.'}),
            ('dmk_correct', {'record_uid': uid, 'expected_revision': 2}),
            ('dmk_correct', {'record_uid': 'no-such-record', 'expected_revision': 1, 'text': 'x'}),
            binding=self.write_binding('antigravity:host:being', name='agy.json'))
        error, text = self.result(fixed)
        self.assertFalse(error, text)
        self.assertEqual(json.loads(text)['revision'], 2)
        [(_, revision, meta, _)] = self.rows()
        meta = json.loads(meta)
        self.assertEqual(revision, 2)
        self.assertEqual(meta['source_instance'], 'antigravity:host:being', 'the correcting body')
        self.assertEqual(meta['mode'], 'observed', 'earlier provenance is kept')
        for reply, reason in ((stale, 'revision conflict'), (empty, 'nothing to correct'), (unknown, 'no single record')):
            error, text = self.result(reply)
            self.assertTrue(error)
            self.assertIn(reason, text)

    def test_invalid_requests_are_refused_before_dmk(self):
        _, replies = self.serve(
            ('dmk_remember', {'shelf': 'state', 'title': 't', 'text': 'x'}),
            ('dmk_remember', {'shelf': 'library', 'title': 't'}),
            ('dmk_remember', {'shelf': 'library', 'title': 't', 'text': 'x', 'tags': ['a,b']}),
            ('dmk_remember', {'shelf': 'library', 'title': 't', 'text': 'x', 'importance': 3}),
            ('dmk_correct', {'record_uid': '../x', 'expected_revision': 1, 'text': 'x'}),
            ('dmk_delete', {}))
        for reply in replies:
            self.assertTrue(self.result(reply)[0], reply)
        self.assertEqual(self.rows(), [])

    def test_projection_is_refused_by_dmk(self):
        _, [added] = self.serve(('dmk_remember', {'shelf': 'library', 'title': 'Signed', 'text': 'From Matrix.'}))
        uid = json.loads(self.result(added)[1])['record_uid']
        con = sqlite3.connect(self.db)
        try:
            cid = con.execute('SELECT id FROM chapters WHERE record_uid=?', (uid,)).fetchone()[0]
            if RUNTIME:
                self.skipTest('a real projection needs the versioned projection API')
            con.execute('INSERT INTO daimon_projections(chapter_id) VALUES (?)', (cid,))
            con.commit()
        finally:
            con.close()
        _, [reply] = self.serve(('dmk_correct', {'record_uid': uid, 'expected_revision': 1, 'text': 'Changed.'}))
        error, text = self.result(reply)
        self.assertTrue(error)
        self.assertIn('projection', text)

    def test_binding_must_be_private_and_name_one_pool(self):
        shared = self.write_binding('codex:host:being', mode=0o666, name='shared.json')
        two = self.write_binding('codex:host:being', name='two.json', pools=[
            {'name': 'main', 'database': str(self.db)}, {'name': 'other', 'database': str(self.root / 'o.db')}])
        for binding, extra in ((shared, ()), (two, ())):
            out, replies = self.serve(binding=binding, extra=extra)
            self.assertNotEqual(out.returncode, 0)
            self.assertEqual(replies, [])
        out, _ = self.serve(binding=two, extra=('--pool', 'main'))
        self.assertEqual(out.returncode, 0, out.stderr)


if __name__ == '__main__':
    unittest.main()
