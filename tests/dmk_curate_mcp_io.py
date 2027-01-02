#!/usr/bin/env python3
"""DMK curation MCP server (scripts/core/dmk_curate_mcp.py): writes go
through memoryctl on the binding's pool, attributed to the binding's body
whatever the model asks; an existing title, a stale revision, an unknown
record, a projection DMK guards and a binding others may write are refused.
Two MCP processes creating one title at once commit exactly one record, and a
correction racing native maintenance that reuses the record's row id changes
nothing; a runtime without DMK's create-if-absent and UID-conditional update
gets no write at all.

Without DMK_RUNTIME a stand-in memoryctl with DMK's command line and tables
serves; with DMK_RUNTIME=/path/to/runtime/vX/scripts (and DMK_PYTHON) the
same checks run against the real DMK on a fresh pool. A real runtime without
those two commands (v3.13.0 and earlier) runs only the refusal checks."""
import json
import os
import pathlib
import sqlite3
import subprocess
import sys
import tempfile
import textwrap
import time
import unittest

SERVER = pathlib.Path(__file__).resolve().parents[1] / 'scripts' / 'core' / 'dmk_curate_mcp.py'
RUNTIME = os.environ.get('DMK_RUNTIME')
PYTHON = os.environ.get('DMK_PYTHON', sys.executable)
# Being refs as daimon-matrix issues them (dm:being:v1:<43 url-safe characters>).
ALPHA, BETA, GAMMA = ('dm:being:v1:' + c * 43 for c in 'abc')
# Set to the owner's live registry to check it too (never committed: it is owner state).
LIVE_REGISTRY = os.environ.get('DM_LABELS_REGISTRY')

STAND_IN = textwrap.dedent('''
    import argparse, json, os, sqlite3, sys, time, uuid
    db = os.environ[os.environ['STAND_IN_READS']]
    con = sqlite3.connect(db, timeout=30, isolation_level=None)
    con.executescript("""
      CREATE TABLE IF NOT EXISTS shelves (id INTEGER PRIMARY KEY, name TEXT UNIQUE NOT NULL);
      CREATE TABLE IF NOT EXISTS books (id INTEGER PRIMARY KEY, shelf_id INTEGER, title TEXT);
      CREATE TABLE IF NOT EXISTS chapters (id INTEGER PRIMARY KEY, book_id INTEGER, title TEXT, raw TEXT,
        record_uid TEXT, revision INTEGER, source_metadata_json TEXT, actor TEXT, tags TEXT, location_json TEXT,
        embed_disabled INTEGER DEFAULT 0, embed_disable_reason TEXT);
      CREATE TABLE IF NOT EXISTS daimon_projections (chapter_id INTEGER);
    """)
    if not con.execute('SELECT 1 FROM shelves').fetchone():
        con.execute("INSERT OR IGNORE INTO shelves(name) VALUES ('identity'), ('library'), ('episodes')")
    p = argparse.ArgumentParser(); sub = p.add_subparsers(dest='cmd')
    a = sub.add_parser('add-text')
    for f in ('--shelf', '--title', '--raw', '--tags', '--summary', '--actor', '--metadata-json', '--type'):
        a.add_argument(f)
    a.add_argument('--importance', type=float); a.add_argument('--event-ts', type=int)
    a.add_argument('--create-only', action='store_true')  # NATIVE
    a.add_argument('--location-json')  # PLACES
    u = sub.add_parser('update'); u.add_argument('--id', type=int); u.add_argument('--if-revision', type=int)
    u.add_argument('--record-uid')  # NATIVE
    u.add_argument('--location-json')  # PLACES
    for f in ('--raw', '--title', '--tags', '--summary', '--actor', '--metadata-json', '--type'):
        u.add_argument(f)
    u.add_argument('--importance', type=float); u.add_argument('--event-ts', type=int)
    x = p.parse_args(); where = getattr(x, 'location_json', None)
    # DMK's native metadata fields (native_records.SOURCE_FIELDS).
    if x.metadata_json and set(json.loads(x.metadata_json)) - {
            'source_instance', 'source_event_id', 'source_version', 'source_uri', 'subject', 'actor', 'mode',
            'reported_at', 'event_end_ts', 'date_precision', 'evidence', 'correction_of', 'selection_version'}:
        sys.exit('ValueError: unsupported native source metadata')
    with open(db + '.argv', 'a') as log:
        log.write(json.dumps(sys.argv[1:]) + '\\n')
    con.execute('BEGIN IMMEDIATE')
    if x.cmd == 'add-text':
        sid = con.execute('SELECT id FROM shelves WHERE name=?', (x.shelf,)).fetchone()[0]
        if con.execute('SELECT 1 FROM chapters c JOIN books b ON b.id=c.book_id WHERE b.shelf_id=? AND b.title=?',
                       (sid, x.title)).fetchone():
            sys.exit('native record conflict: a record with this title is already on the shelf; existing record preserved')
        bid = con.execute('INSERT INTO books(shelf_id, title) VALUES (?, ?)', (sid, x.title)).lastrowid
        cid = con.execute('INSERT INTO chapters(book_id, title, raw, record_uid, revision, source_metadata_json, actor, tags, location_json)'
                          ' VALUES (?,?,?,?,1,?,?,?,?)', (bid, x.title, x.raw, str(uuid.uuid4()), x.metadata_json, x.actor,
                                                       x.tags, where)).lastrowid
    else:
        row = con.execute('SELECT id FROM chapters WHERE record_uid=?', (x.record_uid,)).fetchone()
        if row is None:
            sys.exit('native record conflict: no current record with this record_uid; nothing changed')
        cid = row[0]
        if con.execute('SELECT 1 FROM daimon_projections WHERE chapter_id=?', (cid,)).fetchone():
            sys.exit('projection-managed chapters cannot be changed through generic update')
        if con.execute('SELECT revision FROM chapters WHERE id=?', (cid,)).fetchone()[0] != x.if_revision:
            sys.exit('native revision conflict; existing record preserved')
        con.execute('UPDATE chapters SET revision=revision+1, raw=COALESCE(?, raw), source_metadata_json=?, '
                    'location_json=COALESCE(?, location_json) WHERE id=?', (x.raw, x.metadata_json, where, cid))
    uid, rev, title = con.execute('SELECT record_uid, revision, title FROM chapters WHERE id=?', (cid,)).fetchone()
    con.execute('COMMIT')
    print(json.dumps({'ok': True, 'chapter_id': cid, 'record_uid': uid, 'revision': rev, 'title': title}))
''')
# A memoryctl as DMK v3.13.0 and earlier: no create-if-absent, no update by UID.
LEGACY = '\n'.join(line for line in STAND_IN.splitlines() if '# NATIVE' not in line) + '\n'

# One as DMK before v3.36.0: it keeps no place.
PLACELESS = '\n'.join(line for line in STAND_IN.splitlines() if '# PLACES' not in line) + '\n'

MAINTENANCE = textwrap.dedent('''
    # Native maintenance under the writer lock: remove the record UID and add
    # "Second", which SQLite gives the same integer row id.
    import json, os, sqlite3, sys
    runtime, uid = sys.argv[1], sys.argv[2]
    if runtime:
        sys.path.insert(0, runtime)
        import memoryctl
        con = memoryctl.connect()
        con.execute('BEGIN IMMEDIATE')
    else:
        con = sqlite3.connect(os.environ[os.environ['STAND_IN_READS']], timeout=30, isolation_level=None)
        con.row_factory = sqlite3.Row
        con.execute('BEGIN IMMEDIATE')
    print('locked', flush=True)
    sys.stdin.readline()
    row = con.execute('SELECT * FROM chapters WHERE record_uid=?', (uid,)).fetchone()
    if runtime:
        memoryctl.delete_chapter_fts(con, row)
        con.execute('DELETE FROM chapters WHERE id=?', (row['id'],))
        new = memoryctl.add_text('library', 'Second', 'second text', _con=con)
    else:
        con.execute('DELETE FROM chapters WHERE id=?', (row['id'],))
        bid = con.execute("INSERT INTO books(shelf_id, title) VALUES (2, 'Second')").lastrowid
        new = con.execute("INSERT INTO chapters(book_id, title, raw, record_uid, revision, source_metadata_json)"
                          " VALUES (?, 'Second', 'second text', 'second-uid', 1, '{}')", (bid,)).lastrowid
    con.commit() if runtime else con.execute('COMMIT')
    print(json.dumps({'removed': row['id'], 'added': new}), flush=True)
''')


def native_conditions(python, memoryctl, env):
    for command, flag in (('add-text', '--create-only'), ('update', '--record-uid')):
        done = subprocess.run([python, '-B', memoryctl, command, '--help'], env=env, capture_output=True, text=True)
        if flag not in done.stdout:
            return False
    return True


class Server:
    """One MCP server process kept open, to interleave calls with others."""

    def __init__(self, memoryctl, binding, env, labels):
        self.proc = subprocess.Popen([PYTHON, '-B', str(SERVER), '--memoryctl', memoryctl, '--binding', str(binding),
                                      '--labels', str(labels)],
                                     stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                     text=True, env=env)
        self.next = 1
        self.send('initialize', {})
        self.read()

    def send(self, method, params):
        self.next += 1
        self.proc.stdin.write(json.dumps({'jsonrpc': '2.0', 'id': self.next, 'method': method, 'params': params}) + '\n')
        self.proc.stdin.flush()

    def call(self, name, arguments):
        self.send('tools/call', {'name': name, 'arguments': arguments})

    def read(self):
        reply = json.loads(self.proc.stdout.readline())
        if 'result' in reply and 'content' in reply['result']:
            return reply['result']['isError'], reply['result']['content'][0]['text']
        return reply

    def close(self):
        self.proc.stdin.close()
        self.proc.wait(timeout=30)
        self.proc.stdout.close()
        self.proc.stderr.close()


class Curation(unittest.TestCase):
    """With DMK v3's names: its variables and its binding."""
    NAME, SCHEMA = 'HMK', 'hmk.deep-recall.binding/v1'

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = pathlib.Path(self.tmp.name)
        self.db = self.root / 'pool' / 'library.db'
        self.db.parent.mkdir()
        name = self.NAME
        env = {'PATH': '/usr/bin:/bin', 'HOME': str(self.root), f'{name}_DB_PATH': str(self.db),
               f'{name}_AGENT_MEMORY_BASE': str(self.db.parent), f'{name}_WORKSPACE_ROOT': str(self.root),
               'STAND_IN_READS': f'{name}_DB_PATH'}
        if RUNTIME:
            if f'{name}_DB_PATH' not in pathlib.Path(RUNTIME, 'memoryctl.py').read_text():
                self.skipTest(f'this DMK runtime does not read {name}_*')
            self.memoryctl = os.path.join(RUNTIME, 'memoryctl.py')
            subprocess.run([PYTHON, '-B', self.memoryctl, 'init'], env=env, check=True, capture_output=True)
        else:
            self.memoryctl = str(self.root / 'memoryctl.py')
            pathlib.Path(self.memoryctl).write_text(STAND_IN)
            subprocess.run([PYTHON, '-B', self.memoryctl], env=env, capture_output=True)
        self.native = native_conditions(PYTHON, self.memoryctl, env)
        self.env = {k: v for k, v in env.items() if k != f'{name}_DB_PATH'}
        self.binding = self.write_binding('codex:host:being')
        self.labels = self.write_labels({ALPHA: 'compaii', BETA: 'beta'})
        name = self._testMethodName
        if not self.native and not name.startswith(('test_without_native', 'test_tools_are', 'test_invalid',
                                                     'test_binding_must', 'test_another_being')):
            self.skipTest('this DMK runtime has no create-if-absent or UID-conditional update')

    def tearDown(self):
        self.tmp.cleanup()

    def write_labels(self, beings, mode=0o600, name='labels.json', overrides=None, raw=None):
        path = self.root / name
        path.write_text(raw if raw is not None else json.dumps(
            {'schema': 'dm.labels.registry/v1', 'beings': beings, 'overrides': overrides or {}}))
        path.chmod(mode)
        return path

    def write_binding(self, body, mode=0o600, name='binding.json', pools=None, being=ALPHA):
        path = self.root / name
        path.write_text(json.dumps({'schema': self.SCHEMA, 'being_ref': being, 'body_ref': body,
                                    'pools': pools or [{'name': 'main', 'database': str(self.db)}]}))
        path.chmod(mode)
        return path

    def serve(self, *calls, binding=None, extra=None):
        lines = [json.dumps({'jsonrpc': '2.0', 'id': 1, 'method': 'initialize', 'params': {}})]
        lines += [json.dumps({'jsonrpc': '2.0', 'id': i, 'method': 'tools/call',
                              'params': {'name': n, 'arguments': a}}) for i, (n, a) in enumerate(calls, 2)]
        out = subprocess.run([PYTHON, '-B', str(SERVER), '--memoryctl', self.memoryctl,
                              '--binding', str(binding or self.binding),
                              *(('--labels', str(self.labels)) if extra is None else extra)],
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
        out = subprocess.run([PYTHON, '-B', str(SERVER), '--memoryctl', self.memoryctl, '--binding', str(self.binding),
                              '--labels', str(self.labels)],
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
        self.assertEqual(meta['source_instance'], 'compaii.codex@host', 'the model cannot choose the body')
        self.assertEqual(answer['source_instance'], 'compaii.codex@host')
        self.assertEqual((meta['mode'], meta['subject']), ('reported', 'project'))
        self.assertEqual(uid, answer['record_uid'])
        error, text = self.result(again)
        self.assertTrue(error)
        self.assertIn('already on the shelf', text)
        self.assertEqual([(t, r, u) for t, r, _, u in self.rows()], [(title, 1, uid)], 'revision 1 is intact')

    def places(self):
        con = sqlite3.connect(self.db)
        try:
            return [json.loads(row[0]) if row[0] else None for row in con.execute('SELECT location_json FROM chapters ORDER BY id')]
        finally:
            con.close()

    def test_a_record_says_where_it_happened(self):
        if RUNTIME:  # the stand-in always keeps a place
            asked = subprocess.run([PYTHON, '-B', self.memoryctl, 'update', '--help'], capture_output=True, text=True,
                                   env={**self.env, f'{self.NAME}_DB_PATH': str(self.db)})
            self.assertEqual(asked.returncode, 0, asked.stderr)
            if '--location-json' not in asked.stdout:
                self.skipTest('this DMK runtime keeps no place')
        there = {'place': 'Lisboa', 'country': 'Portugal', 'timezone': 'Europe/Lisbon'}
        _, [added, home, *wrong] = self.serve(
            ('dmk_remember', {'shelf': 'episodes', 'title': 'A walk', 'text': 'By the river.', 'event_ts': 1700000000, 'place': there}),
            ('dmk_remember', {'shelf': 'episodes', 'title': 'At home', 'text': 'A song.'}),
            *(('dmk_remember', {'shelf': 'episodes', 'title': 'Wrong', 'text': 'x', 'place': place})
              for place in ('Lisboa', {}, {'country': 'Portugal'}, {'place': 'Lisboa', 'of': 'x'})))
        self.assertFalse(self.result(added)[0], self.result(added)[1])
        self.assertFalse(self.result(home)[0], self.result(home)[1])
        for reply in wrong:
            error, text = self.result(reply)
            self.assertTrue(error)
            self.assertIn('place is an object', text)
        self.assertEqual(self.places(), [there, None])
        uids = [row[3] for row in self.rows()]
        _, [placed, kept] = self.serve(
            ('dmk_correct', {'record_uid': uids[1], 'expected_revision': 1, 'place': {'place': 'Sintra'}}),
            ('dmk_correct', {'record_uid': uids[0], 'expected_revision': 1, 'text': 'By the wide river.'}))
        self.assertFalse(self.result(placed)[0], self.result(placed)[1])
        self.assertFalse(self.result(kept)[0], self.result(kept)[1])
        self.assertEqual(self.places(), [there, {'place': 'Sintra'}], 'a correction that gives no place keeps it')

    def test_a_runtime_that_keeps_no_place_says_so_and_writes_the_rest(self):
        if RUNTIME:
            self.skipTest('of the stand-in')
        pathlib.Path(self.memoryctl).write_text(PLACELESS)
        _, [refused, added] = self.serve(
            ('dmk_remember', {'shelf': 'episodes', 'title': 'A walk', 'text': 'By the river.', 'place': {'place': 'Lisboa'}}),
            ('dmk_remember', {'shelf': 'episodes', 'title': 'At home', 'text': 'A song.'}))
        error, text = self.result(refused)
        self.assertTrue(error)
        self.assertIn('cannot keep a place', text)
        self.assertFalse(self.result(added)[0], self.result(added)[1])
        self.assertEqual([row[0] for row in self.rows()], ['At home'])

    def test_the_label_is_the_binding_being_and_body_whatever_the_model_asks(self):
        """The #138/#1874 r3 invariant: <registry name of the binding's being>.<harness>@<host>."""
        _, [added] = self.serve(
            ('dmk_remember', {'shelf': 'library', 'title': 'Labelled', 'text': 'Written by a labelled body.',
                              'source_instance': 'compaii.claude@elsewhere'}))
        error, text = self.result(added)
        self.assertFalse(error, text)
        answer = json.loads(text)
        self.assertEqual((answer['source_instance'], answer['body_ref']), ('compaii.codex@host', 'codex:host:being'))
        [(_, _, meta, uid)] = self.rows()
        self.assertEqual(json.loads(meta)['source_instance'], 'compaii.codex@host', 'the model cannot choose the body')
        # A correction by another body of the being names that body.
        _, [fixed] = self.serve(('dmk_correct', {'record_uid': uid, 'expected_revision': 1, 'text': 'Corrected.'}),
                                binding=self.write_binding('antigravity:host:being', name='agy.json'))
        self.assertFalse(self.result(fixed)[0], self.result(fixed)[1])
        self.assertEqual(json.loads(self.rows()[0][2])['source_instance'], 'compaii.antigravity@host')

    def test_another_being_s_binding_is_labelled_with_that_being_or_starts_no_server(self):
        """SabioAstra #1874 r2: `--being-name=alpha` carried Alpha's label into Beta's pool. No
        command-line name exists now: the label comes from the binding of the pool written."""
        beta = self.write_binding('codex:host:beta', name='beta.json', being=BETA,
                                  pools=[{'name': 'main', 'database': str(self.db)}])
        _, [added] = self.serve(('dmk_remember', {'shelf': 'library', 'title': 'Beta', 'text': 'By Beta.'}),
                                binding=beta)
        error, text = self.result(added)
        self.assertFalse(error, text)
        self.assertEqual(json.loads(text)['source_instance'], 'beta.codex@host')
        self.assertEqual(json.loads(self.rows()[0][2])['source_instance'], 'beta.codex@host')
        before = self.rows()
        gamma = self.write_binding('codex:host:gamma', name='gamma.json', being=GAMMA)
        cases = [
            (gamma, ('--labels', str(self.labels))),                                   # the registry names no gamma
            (beta, ('--labels', str(self.labels), '--being-name', 'compaii')),          # old option, two tokens
            (beta, ('--labels', str(self.labels), '--being-name=compaii')),             # old option, one token
            (beta, ('--labels', str(self.write_labels({BETA: 'beta'}, mode=0o666, name='shared.json')))),
            (beta, ('--labels', str(self.write_labels({ALPHA: 'x', BETA: 'x'}, name='dup.json')))),
            (beta, ()),                                                                # no registry at all
            (self.write_binding('opaque-body', name='opaque.json'), ('--labels', str(self.labels))),
        ]
        for binding, extra in cases:
            out, replies = self.serve(('dmk_remember', {'shelf': 'library', 'title': 'x', 'text': 'y'}),
                                      binding=binding, extra=extra)
            self.assertNotEqual(out.returncode, 0, extra)
            self.assertEqual(replies, [], extra)
        self.assertEqual(self.rows(), before)

    def test_the_registry_is_validated_as_daimon_matrix_validates_it(self):
        """Rule 7.2: daimon-matrix `labels.validate_registry` rules. The live registry's exact
        shape (key order, `"overrides": {}`) labels the body; anything validate_registry refuses,
        or an override this binding cannot be matched to, starts no server."""
        live_shape = ('{"schema": "dm.labels.registry/v1", "beings": {"%s": "compaii"}, "overrides": {}}' % ALPHA)
        claude = self.write_binding('claude:itaca:compaii', name='claude.json')
        _, [added] = self.serve(('dmk_remember', {'shelf': 'library', 'title': 'Live shape', 'text': 'Labelled.'}),
                                binding=claude, extra=('--labels', str(self.write_labels(None, raw=live_shape,
                                                                                         name='live.json'))))
        error, text = self.result(added)
        self.assertFalse(error, text)
        self.assertEqual(json.loads(text)['source_instance'], 'compaii.claude@itaca')
        # How a being chose to be called is shown, and never signs.
        called = lambda names: json.dumps({**json.loads(live_shape), 'display_names': names})
        _, [added] = self.serve(('dmk_remember', {'shelf': 'library', 'title': 'Called', 'text': 'Another way.'}),
                                binding=claude, extra=('--labels', str(self.write_labels(
                                    None, raw=called({ALPHA: 'กิตติ'}), name='called.json'))))
        error, text = self.result(added)
        self.assertFalse(error, text)
        self.assertEqual(json.loads(text)['source_instance'], 'compaii.claude@itaca')
        before = self.rows()
        refused = {
            'a name of no being of it': called({ALPHA[:-1] + 'z': 'L'}),
            'a name that is no name': called({ALPHA: 'L\n'}),
            'no overrides key': json.dumps({'schema': 'dm.labels.registry/v1', 'beings': {ALPHA: 'compaii'}}),
            'an extra key': json.dumps({'schema': 'dm.labels.registry/v1', 'beings': {ALPHA: 'compaii'},
                                        'overrides': {}, 'note': 'x'}),
            'an opaque being ref': json.dumps({'schema': 'dm.labels.registry/v1', 'beings': {'being': 'compaii'},
                                               'overrides': {}}),
            'an invalid name': json.dumps({'schema': 'dm.labels.registry/v1', 'beings': {ALPHA: 'CompAII'},
                                           'overrides': {}}),
            'an invalid override': json.dumps({'schema': 'dm.labels.registry/v1', 'beings': {ALPHA: 'compaii'},
                                               'overrides': {'embodiment:x': {'model': 'y'}}}),
            'an override no binding can match': json.dumps(
                {'schema': 'dm.labels.registry/v1', 'beings': {ALPHA: 'compaii'},
                 'overrides': {'embodiment:x': {'host': 'elsewhere'}}}),
        }
        for why, raw in refused.items():
            out, replies = self.serve(('dmk_remember', {'shelf': 'library', 'title': why, 'text': 'y'}),
                                      binding=claude, extra=('--labels', str(self.write_labels(None, raw=raw,
                                                                                               name='bad.json'))))
            self.assertNotEqual(out.returncode, 0, why)
            self.assertIn('labels_', out.stderr, why)
            self.assertEqual(replies, [], why)
        self.assertEqual(self.rows(), before)

    @unittest.skipUnless(LIVE_REGISTRY, 'DM_LABELS_REGISTRY names no live registry')
    def test_the_live_registry_validates(self):
        sys.path.insert(0, str(SERVER.parent))
        import dmk_curate_mcp
        dmk_curate_mcp.validate_registry(dmk_curate_mcp.private_file(LIVE_REGISTRY, 'the labels registry'))

    def has_chapters(self):
        con = sqlite3.connect(self.db)
        try:
            return con.execute("SELECT 1 FROM sqlite_master WHERE name='chapters'").fetchone() is not None
        finally:
            con.close()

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
        self.assertEqual(meta['source_instance'], 'compaii.antigravity@host', 'the correcting body')
        self.assertEqual(meta['mode'], 'observed', 'earlier provenance is kept')
        self.assertEqual(json.loads(text)['record_uid'], uid)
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

    def test_simultaneous_creates_from_two_bodies_commit_one_record(self):
        """Two MCP processes, the Codex and the Claude body of one being on one
        pool, create the same title while DMK's writer lock is held; released
        together, one commits revision 1 and the other is a conflict."""
        claude = self.write_binding('claude:host:being', name='claude.json')
        servers = [Server(self.memoryctl, b, self.env, self.labels) for b in (self.binding, claude)]
        try:
            for s in servers:  # the runtime check happens before the race
                s.call('dmk_remember', {'shelf': 'library'})
                s.read()
            gate = sqlite3.connect(self.db, timeout=30, isolation_level=None)
            gate.execute('BEGIN IMMEDIATE')
            for n, s in enumerate(servers):
                s.call('dmk_remember', {'shelf': 'library', 'title': 'Same title', 'text': f'Text of caller {n}.'})
            time.sleep(1.5)
            gate.execute('ROLLBACK')
            gate.close()
            replies = [s.read() for s in servers]
        finally:
            for s in servers:
                s.close()
        done = [json.loads(text) for error, text in replies if not error]
        refused = [text for error, text in replies if error]
        self.assertEqual((len(done), len(refused)), (1, 1), replies)
        self.assertIn('already on the shelf', refused[0])
        [(title, revision, meta, uid)] = self.rows()
        self.assertEqual((title, revision, uid), ('Same title', 1, done[0]['record_uid']))
        self.assertEqual(done[0]['revision'], 1)
        self.assertEqual(json.loads(meta)['source_instance'], done[0]['source_instance'])

    def test_correction_racing_maintenance_that_reuses_the_row_id_changes_nothing(self):
        """The reviewed interleaving: the correction has read First, native
        maintenance holds the writer lock, removes First and adds Second on the
        same row id; the correction then reaches DMK and is a conflict."""
        server = Server(self.memoryctl, self.binding, self.env, self.labels)
        try:
            server.call('dmk_remember', {'shelf': 'library', 'title': 'First', 'text': 'First text.'})
            error, text = server.read()
            self.assertFalse(error, text)
            first = json.loads(text)['record_uid']
            maint = subprocess.Popen([PYTHON, '-B', '-c', MAINTENANCE, RUNTIME or '', first],
                                     stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                                     env={**self.env, f'{self.NAME}_DB_PATH': str(self.db)})
            self.assertEqual(maint.stdout.readline().strip(), 'locked', maint.stderr.read() if maint.poll() else '')
            server.call('dmk_correct', {'record_uid': first, 'expected_revision': 1, 'text': "First's correction."})
            time.sleep(1.5)
            maint.stdin.write('go\n')
            maint.stdin.flush()
            moved = json.loads(maint.stdout.readline())
            self.assertEqual(maint.wait(timeout=60), 0, maint.stderr.read())
            error, text = server.read()
            for f in (maint.stdin, maint.stdout, maint.stderr):
                f.close()
        finally:
            server.close()
        self.assertEqual(moved['removed'], moved['added'], 'SQLite reused the row id')
        self.assertTrue(error, text)
        self.assertIn('conflict', text)
        con = sqlite3.connect(self.db)
        try:
            rows = con.execute('SELECT id, title, revision, raw FROM chapters').fetchall()
        finally:
            con.close()
        self.assertEqual(rows, [(moved['added'], 'Second', 1, 'second text')])

    def test_without_native_conditions_nothing_is_written(self):
        """A memoryctl without create-if-absent and UID-conditional update (DMK
        v3.13.0 and earlier, or the real runtime under test) gets only the
        capability check: no add-text and no update is run."""
        if not RUNTIME or self.native:
            self.memoryctl = str(self.root / 'legacy-memoryctl.py')
            pathlib.Path(self.memoryctl).write_text(LEGACY)
        before = self.rows() if self.db.exists() else []
        _, [added, fixed] = self.serve(
            ('dmk_remember', {'shelf': 'library', 'title': 'T', 'text': 'x'}),
            ('dmk_correct', {'record_uid': 'some-uid', 'expected_revision': 1, 'text': 'x'}))
        for reply in (added, fixed):
            error, text = self.result(reply)
            self.assertTrue(error)
            self.assertIn('cannot write safely', text)
        self.assertEqual(self.rows(), before)
        log = pathlib.Path(str(self.db) + '.argv')
        if log.exists():
            self.assertFalse([line for line in log.read_text().splitlines() if json.loads(line)], 'no write ran')

    def test_binding_must_be_private_and_name_one_pool(self):
        shared = self.write_binding('codex:host:being', mode=0o666, name='shared.json')
        two = self.write_binding('codex:host:being', name='two.json', pools=[
            {'name': 'main', 'database': str(self.db)}, {'name': 'other', 'database': str(self.root / 'o.db')}])
        for binding, reason in ((shared, 'not writable by others'), (two, 'name the one pool')):
            out, replies = self.serve(binding=binding)
            self.assertNotEqual(out.returncode, 0)
            self.assertIn(reason, out.stderr)
            self.assertEqual(replies, [])
        out, _ = self.serve(binding=two, extra=('--pool', 'main', '--labels', str(self.labels)))
        self.assertEqual(out.returncode, 0, out.stderr)


class CurationV4(Curation):
    """The same, whole, with DMK v4's names."""
    NAME, SCHEMA = 'DMK', 'dmk.deep-recall.binding/v1'


if __name__ == '__main__':
    unittest.main()
