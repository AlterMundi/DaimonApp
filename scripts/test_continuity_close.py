#!/usr/bin/env python3
"""The move's closing act (scripts/continuity_close.py) on scratch stores.

Close checks every row inside its transaction (state, session, chat and
thread, the exact exported document, no exposure, no open session request)
and writes the old engine's own terminal form (`cancelled` with an
`owner_retirement` receipt carrying the act's id). Reopen undoes exactly one
act on exactly one store, only while the old engine owns the conversation
and no handover is in progress, holding the flag store's write lock until
the old store commits (SabioAstra's r3 counterexamples on #1883, each a
case below). That the old Gateway reads a closed row and never runs it is
proven by its own test (src/store/original_delivery.rs
`the_moves_closing_act_leaves_a_row_this_engine_reads_and_never_runs`)."""
import hashlib
import json
import os
import pathlib
import sqlite3
import stat
import subprocess
import sys
import tempfile
import time

HERE = pathlib.Path(__file__).resolve().parent
CLOSE = HERE / 'continuity_close.py'
KEY = '100:7'
FAR = 2 ** 62


def run(*args, ok=True):
    r = subprocess.run([sys.executable, '-B', str(CLOSE), *map(str, args)], capture_output=True, text=True, timeout=60)
    out = json.loads(r.stdout) if r.stdout.strip().startswith('{') else {}
    assert (r.returncode == 0) == ok, (args, r.returncode, r.stdout, r.stderr)
    return out


def sha(text):
    return hashlib.sha256(text.encode()).hexdigest()


DOC_A = '{"text":"hola","phase":"retained_unsent","local_turn":null,"native_turn":null}'
DOC_B = '{"text":"un resultado","phase":"retained_unsent","native_turn":null}'


def old_store(path):
    c = sqlite3.connect(path)
    c.executescript(f'''
        CREATE TABLE sessions(id INTEGER PRIMARY KEY, chat_id INTEGER, thread_id INTEGER);
        CREATE TABLE interaction_sources(id TEXT PRIMARY KEY, update_id INTEGER);
        CREATE TABLE interaction_instructions(id TEXT PRIMARY KEY, input_id TEXT, session_id INTEGER, sequence INTEGER,
            phase TEXT NOT NULL, doc TEXT NOT NULL, instance_id TEXT);
        CREATE TABLE native_input_receipts(update_id INTEGER);
        CREATE TABLE turns(id INTEGER PRIMARY KEY, status TEXT NOT NULL);
        CREATE TABLE interaction_session_requests(id TEXT PRIMARY KEY, caller_chat INTEGER, caller_topic INTEGER,
            target_instruction TEXT, phase TEXT);
        CREATE TABLE late_original_packets(id TEXT PRIMARY KEY, human_id INTEGER, session_id INTEGER,
            instruction TEXT, originals TEXT, mode TEXT, created_at TEXT);
        INSERT INTO sessions VALUES(15,100,7),(16,100,8);
        INSERT INTO interaction_sources VALUES('sa',55),('sb',NULL),('sc',NULL);
        INSERT INTO interaction_instructions VALUES('a','sa',15,1,'retained_unsent','{DOC_A}','x');
        INSERT INTO interaction_instructions VALUES('b','sb',15,2,'retained_unsent','{DOC_B}','x');
        INSERT INTO interaction_instructions VALUES('c','sc',15,3,'accepted','{{"text":"done"}}','x');
    ''')
    c.commit()
    return c


def flag_store(path, engine='old', step='writer_yielded'):
    f = sqlite3.connect(path)
    f.executescript('''
        CREATE TABLE owners(conversation TEXT PRIMARY KEY, engine TEXT NOT NULL, revision INTEGER NOT NULL,
            position INTEGER NOT NULL, changed_at INTEGER NOT NULL);
        CREATE TABLE handovers(id TEXT NOT NULL UNIQUE, conversation TEXT PRIMARY KEY, from_engine TEXT NOT NULL,
            to_engine TEXT NOT NULL, expected_revision INTEGER NOT NULL, step TEXT NOT NULL, position INTEGER,
            bundle TEXT, writer TEXT, lease_until INTEGER NOT NULL, started_at INTEGER NOT NULL);
    ''')
    if engine != 'old':
        f.execute('INSERT INTO owners VALUES(?,?,1,0,0)', (KEY, engine))
    if step:
        f.execute("INSERT INTO handovers VALUES('h1',?,'old','new',0,?,NULL,NULL,NULL,?,0)", (KEY, step, FAR))
    f.commit()
    return f


def item(key, doc, session=15, state='retained_unsent'):
    return {'original': f'o-instr-{key}', 'table': 'interaction_instructions', 'key_column': 'id', 'key': key,
            'column': 'phase', 'state': state, 'session': session, 'doc_sha256': sha(doc), 'label': 'x', 'line': ''}


def pending(d, *items, name='pending.json'):
    p = os.path.join(d, name)
    pathlib.Path(p).write_text(json.dumps({'key': KEY, 'chat': 100, 'thread': 7, 'pending': list(items)}))
    return p


def rows(c):
    return {k: c.execute('SELECT phase, doc FROM interaction_instructions WHERE id=?', (k,)).fetchone()
            for k in ('a', 'b', 'c')}


def main():
    with tempfile.TemporaryDirectory() as d:
        db, fl = os.path.join(d, 'old.sqlite3'), os.path.join(d, 'flag.sqlite')
        c, f = old_store(db), flag_store(fl)
        both = pending(d, item('a', DOC_A), item('b', DOC_B))
        rec = lambda n: os.path.join(d, f'closed-{n}.json')  # noqa: E731
        before = rows(c)

        # A dry run lists and writes nothing.
        out = run('close', db, both, rec(0), fl, '--dry-run')
        assert out['dry_run'] and out['closed'] == 2, out
        assert rows(c) == before and not os.path.exists(rec(0))

        # Anything but an original instruction (a turn still running) is
        # refused by name: the old engine finishes it.
        turn = {'original': None, 'table': 'turns', 'key_column': 'id', 'key': 3, 'column': 'status',
                'state': 'observing'}
        out = run('close', db, pending(d, item('a', DOC_A), turn, name='t.json'), rec(0), fl, ok=False)
        assert 'turn 3 (observing)' in out['error'], out
        assert rows(c) == before

        # r3 1: the same pending, not only the same key and state. Its text
        # changed (state kept), or it moved to another session: refused whole.
        c.execute("UPDATE interaction_instructions SET doc=json_set(doc,'$.text','otro') WHERE id='b'")
        c.commit()
        out = run('close', db, both, rec(0), fl, ok=False)
        assert 'document changed' in out['error'], out
        c.execute('UPDATE interaction_instructions SET doc=? WHERE id=?', (DOC_B, 'b'))
        c.execute("UPDATE interaction_instructions SET session_id=16 WHERE id='b'")
        c.commit()
        out = run('close', db, both, rec(0), fl, ok=False)
        assert 'session 16' in out['error'], out
        # Moved to another thread of the same session number, as exported.
        out = run('close', db, pending(d, item('b', DOC_B, session=16), name='s.json'), rec(0), fl, ok=False)
        assert 'not of this conversation' in out['error'], out
        c.execute("UPDATE interaction_instructions SET session_id=15 WHERE id='b'")
        c.commit()
        assert rows(c) == before

        # Exposure, a running turn, an open request, a receipt: refused.
        for change, why in [
            ("UPDATE interaction_instructions SET doc=json_set(doc,'$.native_input_accepted',json('true')) WHERE id='a'",
             'exposure evidence'),
            ("INSERT INTO native_input_receipts VALUES(55)", 'native input receipt'),
            ("INSERT INTO interaction_session_requests VALUES('r1',100,9,'a','requested')", 'still requested'),
        ]:
            c.execute(change)
            c.commit()
            doc = c.execute("SELECT doc FROM interaction_instructions WHERE id='a'").fetchone()[0]
            out = run('close', db, pending(d, item('a', doc), name='e.json'), rec(0), fl, ok=False)
            assert why in out['error'], (why, out)
            c.execute('UPDATE interaction_instructions SET doc=? WHERE id=?', (DOC_A, 'a'))
            c.execute('DELETE FROM native_input_receipts')
            c.execute("UPDATE interaction_session_requests SET phase='withdrawn'")
            c.commit()
        assert rows(c) == before

        # An original the old engine packed into a late packet (b, itself
        # unsent): closed only together with its packet's instruction.
        c.execute("INSERT INTO late_original_packets VALUES('p1',1,15,'b','[\"a\"]','m','t')")
        c.execute("UPDATE interaction_instructions SET doc=json_set(doc,'$.late_context',"
                  "json('{\"packet\":\"p1\",\"instruction\":\"b\",\"state\":\"delivered_as_late_context\"}'))"
                  " WHERE id='a'")
        c.commit()
        packed = c.execute("SELECT doc FROM interaction_instructions WHERE id='a'").fetchone()[0]
        out = run('close', db, pending(d, item('a', packed), name='l.json'), rec(0), fl, ok=False)
        assert 'is not closed by this act' in out['error'], out
        out = run('close', db, pending(d, item('a', packed), item('b', DOC_B), name='l.json'), rec(0), fl, '--dry-run')
        assert out['closed'] == 2, out
        c.execute("UPDATE late_original_packets SET session_id=16")
        c.commit()
        out = run('close', db, pending(d, item('a', packed), item('b', DOC_B), name='l.json'), rec(0), fl, ok=False)
        assert 'not of this session' in out['error'], out
        c.execute("UPDATE interaction_instructions SET doc=json_set(doc,'$.late_context.state','other') WHERE id='a'")
        c.commit()
        other = c.execute("SELECT doc FROM interaction_instructions WHERE id='a'").fetchone()[0]
        out = run('close', db, pending(d, item('a', other), item('b', DOC_B), name='l.json'), rec(0), fl, ok=False)
        assert 'exposure evidence' in out['error'], out
        c.execute('UPDATE interaction_instructions SET doc=? WHERE id=?', (DOC_A, 'a'))
        c.execute('DELETE FROM late_original_packets')
        c.commit()
        assert rows(c) == before

        # r4 follow-up: the packet's row must list the original.
        c.execute("INSERT INTO late_original_packets VALUES('p1',1,15,'b','[\"x\"]','m','t')")
        c.execute('UPDATE interaction_instructions SET doc=? WHERE id=?', (packed, 'a'))
        c.commit()
        out = run('close', db, pending(d, item('a', packed), item('b', DOC_B), name='l.json'), rec(0), fl, ok=False)
        assert 'does not list it' in out['error'], out
        # r4 follow-up: the key must be the pending list's own chat and thread.
        wrong = os.path.join(d, 'k.json')
        pathlib.Path(wrong).write_text(json.dumps({'key': KEY, 'chat': 100, 'thread': 8,
                                                   'pending': [item('b', DOC_B)]}))
        out = run('close', db, wrong, rec(0), fl, ok=False)
        assert 'chat and thread 100:8' in out['error'], out

        # r4 2: a late packet and its original are reopened whole or not at
        # all. Close both; the packet changes after the act; reopen puts
        # back neither, and says why; once the packet is as the act left
        # it, both come back together.
        c.execute("UPDATE late_original_packets SET originals='[\"a\"]'")
        c.commit()
        out = run('close', db, pending(d, item('a', packed), item('b', DOC_B), name='l.json'), rec('L'), fl)
        assert out['closed'] == 2, out
        closed_l = rows(c)
        linked = {r['key']: r['linked'] for r in json.loads(pathlib.Path(rec('L')).read_text())['rows']}
        assert linked == {'a': ['a', 'b'], 'b': ['a', 'b']}, linked
        c.execute("UPDATE interaction_instructions SET doc=json_set(doc,'$.text','tocado') WHERE id='b'")
        c.commit()
        touched = rows(c)
        f.execute('DELETE FROM handovers')
        f.commit()
        out = run('reopen', db, rec('L'), fl)
        assert out['reopened'] == 0 and sorted(out['left_alone']) == ['a', 'b'], out
        assert 'changed since' in out['why']['b'] and 'linked set' in out['why']['a'], out
        assert rows(c) == touched
        c.execute('UPDATE interaction_instructions SET doc=? WHERE id=?', (closed_l['b'][1], 'b'))
        c.commit()
        out = run('reopen', db, rec('L'), fl)
        assert out['reopened'] == 2, out
        now = rows(c)
        assert now['a'] == ('retained_unsent', packed) and now['b'] == ('retained_unsent', DOC_B), now
        c.execute('UPDATE interaction_instructions SET doc=? WHERE id=?', (DOC_A, 'a'))
        c.execute('DELETE FROM late_original_packets')
        c.commit()
        f.execute("INSERT INTO handovers VALUES('h1',?,'old','new',0,'writer_yielded',NULL,NULL,NULL,?,0)", (KEY, FAR))
        f.commit()
        assert rows(c) == before

        # Only under a handover at rest, while the old engine owns it.
        for engine, step, why in [('old', None, 'no handover'), ('old', 'exported', 'no handover'),
                                  ('new', None, 'new engine owns')]:
            other = os.path.join(d, f'flag-{engine}-{step}.sqlite')
            flag_store(other, engine, step).close()
            out = run('close', db, both, rec(0), other, ok=False)
            assert why in out['error'], (engine, step, out)
        assert rows(c) == before

        # Close: the old engine's own terminal form, with the act's id.
        out = run('close', db, both, rec(1), fl)
        act1 = out['act']
        assert out['closed'] == 2 and act1, out
        after = rows(c)
        for k in ('a', 'b'):
            phase, doc = after[k]
            doc = json.loads(doc)
            assert phase == 'cancelled' and doc['phase'] == 'cancelled', after[k]
            r = doc['owner_retirement']
            assert r['kind'] == 'closed_by_move' and r['act'] == act1 and r['previous_phase'] == 'retained_unsent', r
            assert r['reason'] == 'closed by the move, not processed', r
        assert after['c'] == before['c']
        assert stat.S_IMODE(os.stat(rec(1)).st_mode) == 0o600
        record = json.loads(pathlib.Path(rec(1)).read_text())
        assert record['act'] == act1 and [r['previous_doc'] for r in record['rows']] == [DOC_A, DOC_B], record
        # Recorded once: a second close into the same record is refused.
        run('close', db, both, rec(1), fl, ok=False)

        # Reopen needs the handover aborted, the old engine owning it.
        out = run('reopen', db, rec(1), fl, ok=False)
        assert 'in progress' in out['error'], out
        f.execute('DELETE FROM handovers')
        f.commit()
        # Another store: refused (the act is of exactly that store).
        copy = os.path.join(d, 'copy.sqlite3')
        sqlite3.connect(db).backup(sqlite3.connect(copy))
        out = run('reopen', copy, rec(1), fl, ok=False)
        assert 'not of' in out['error'], out
        out = run('reopen', db, rec(1), fl, '--dry-run')
        assert out['reopened'] == 2 and rows(c) == after, out
        out = run('reopen', db, rec(1), fl)
        assert out['reopened'] == 2 and rows(c) == before, (out, rows(c))

        # r3 2b: close A, reopen A, close B; reopening with A's record
        # leaves B's rows alone.
        f.execute("INSERT INTO handovers VALUES('h2',?,'old','new',0,'at_rest',NULL,NULL,NULL,?,0)", (KEY, FAR))
        f.commit()
        act2 = run('close', db, both, rec(2), fl)['act']
        assert act2 != act1
        closed_b = rows(c)
        f.execute('DELETE FROM handovers')
        f.commit()
        out = run('reopen', db, rec(1), fl)
        assert out['reopened'] == 0 and sorted(out['left_alone']) == ['a', 'b'], out
        assert rows(c) == closed_b

        # r3 2a: reopen after the flip is refused, and reopen serializes with
        # the owner change: while it waits for the old store, it holds the
        # flag store's write lock, so the flip cannot happen in between.
        hold = sqlite3.connect(db, isolation_level=None)
        hold.execute('BEGIN IMMEDIATE')
        proc = subprocess.Popen([sys.executable, '-B', str(CLOSE), 'reopen', db, rec(2), fl],
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        time.sleep(1.5)
        flip = sqlite3.connect(fl, timeout=0.5, isolation_level=None)
        try:
            flip.execute('BEGIN IMMEDIATE')
            raise AssertionError('the owner changed while reopen held the old engine\'s ownership')
        except sqlite3.OperationalError as e:
            assert 'locked' in str(e), e
        hold.execute('ROLLBACK')
        stdout, _ = proc.communicate(timeout=60)
        assert proc.returncode == 0 and json.loads(stdout)['reopened'] == 2, stdout
        assert rows(c) == before
        flip.execute('BEGIN IMMEDIATE')
        flip.execute("INSERT INTO owners VALUES(?, 'new', 1, 0, 0)", (KEY,))
        flip.execute('COMMIT')
        # After the flip: nothing is reopened (a third act to try it on).
        f.execute('DELETE FROM owners')
        f.execute("INSERT INTO handovers VALUES('h3',?,'old','new',0,'at_rest',NULL,NULL,NULL,?,0)", (KEY, FAR))
        f.commit()
        run('close', db, both, rec(3), fl)
        closed3 = rows(c)
        f.execute('DELETE FROM handovers')
        f.execute("INSERT INTO owners VALUES(?, 'new', 1, 0, 0)", (KEY,))
        f.commit()
        out = run('reopen', db, rec(3), fl, ok=False)
        assert 'after the flip' in out['error'], out
        assert rows(c) == closed3
    crossing()
    print('continuity_close: all cases passed')


def crossing():
    """A Topic that moves by itself: each one by the state the old engine kept, and all of it back if it does not move."""
    with tempfile.TemporaryDirectory() as d:
        db, fl = os.path.join(d, 'old.sqlite3'), os.path.join(d, 'flag.sqlite')
        c, f = old_store(db), flag_store(fl, step='at_rest')
        sent = '{"text":"x","phase":"retained_unsent","native_receipt":"r"}'
        moved = '{"text":"x","phase":"retained_unsent","late_context":{"moved_to":"100:8"}}'
        plain = '{"text":"x","phase":"retained_unsent"}'
        c.executescript("""
            ALTER TABLE interaction_session_requests ADD COLUMN doc TEXT;
            ALTER TABLE interaction_session_requests ADD COLUMN human_id INTEGER;
            CREATE TABLE bot_state(key TEXT PRIMARY KEY, value TEXT);
            CREATE TABLE interaction_session_authors(input_id TEXT PRIMARY KEY, doc TEXT);
            CREATE TABLE interaction_workflows(id TEXT PRIMARY KEY, phase TEXT, doc TEXT);
            CREATE TABLE interaction_deliveries(id TEXT PRIMARY KEY, request_id TEXT, doc TEXT);
            CREATE TABLE incoming_updates(update_id INTEGER PRIMARY KEY, payload_json TEXT, status TEXT, turn_id INTEGER);
            CREATE TABLE general_deliveries(id TEXT PRIMARY KEY, session_id INTEGER, kind TEXT, body TEXT, phase TEXT, local_turn INTEGER, native_session TEXT, settlement TEXT);
            CREATE TABLE conversation_inputs(id TEXT PRIMARY KEY, session_id INTEGER, phase TEXT, local_turn INTEGER, doc TEXT);
            INSERT INTO conversation_inputs VALUES('w-said',15,'retained_unsent',NULL,'w'),('w-runs',15,'retained',2,'w'),('w-far',16,'retained_unsent',NULL,'w');
            INSERT INTO turns VALUES(1,'failed'),(2,'running');
            INSERT INTO general_deliveries VALUES('g-watch',15,'heartbeat_attention','w','retained_unsent',1,NULL,NULL),('g-alert',15,'topic_failure_alert','w','retained',NULL,NULL,NULL),
                ('g-back',15,'session_return','w','retained_unsent',1,NULL,NULL),('g-tribu',15,'tribu','w','retained_unsent',1,NULL,'{"was":1}'),
                ('g-new',15,'a kind of tomorrow','w','retained_unsent',NULL,NULL,NULL),
                ('g-had',15,'heartbeat_attention','w','retained_unsent',1,'n',NULL),('g-runs',15,'heartbeat_attention','w','retained_unsent',2,NULL,NULL),
                ('g-far',16,'heartbeat_attention','w','retained_unsent',1,NULL,NULL);
            INSERT INTO bot_state VALUES('stop_admission_epoch:1','now');
            INSERT INTO interaction_workflows VALUES('w-old','withdrawn','{}'),('w-live','active','{"plan":{"expires_at":"2999-01-01T00:00:00Z"}}'),
                ('w-past','active','{"plan":{"expires_at":"2026-12-10T00:00:00.123456789+00:00"}}'),('w-odd','active','{"plan":{"expires_at":"soon"}}'),('w-bare','active','{}');
        """)
        f.executescript("""CREATE TABLE obligations(id TEXT PRIMARY KEY, state TEXT);
                           CREATE TABLE obligation_events(obligation TEXT, kind TEXT);
                           INSERT INTO obligation_events VALUES('r-told','final_unconfirmed'),('r-waits','progress');
                           INSERT INTO obligations VALUES('r-gone','withdrawn');""")
        f.commit()

        def put(key, doc, phase='retained_unsent', request=None, epoch='now', workflow=None):
            c.execute('INSERT INTO interaction_sources VALUES(?,NULL)', (f's-{key}',))
            c.execute('INSERT INTO interaction_instructions VALUES(?,?,15,9,?,?,?)', (key, f's-{key}', phase, doc, 'x'))
            if request:
                c.execute("INSERT INTO interaction_session_requests VALUES(?,1,2,?,'requested',?,1)", (request, key, json.dumps({'epoch': epoch})))
            if workflow:
                c.execute('INSERT INTO interaction_session_authors VALUES(?,?)', (f's-{key}', json.dumps({'kind': 'workflow_step', 'workflow': workflow})))
        want = {'waits': 'asked', 'told': 'closed', 'gone': 'closed', 'stopped': 'closed', 'sent': 'cut', 'moved': 'closed', 'step': 'closed', 'past': 'closed', 'ran': 'cut'}
        put('waits', plain, request='r-waits')
        put('told', plain, request='r-told')
        put('gone', plain, request='r-gone')
        put('stopped', plain, request='r-stopped', epoch='before')
        put('sent', sent, request='r-sent')
        put('moved', moved)
        put('step', plain, workflow='w-old')
        put('past', plain, workflow='w-past')
        put('ran', '{"text":"x","phase":"uncertain","native_turn":"t"}', 'uncertain', request='r-ran')
        put('answered', '{"text":"x","phase":"accepted"}', 'accepted', request='r-answered')
        # A result that is not of a request done leaves its asker waiting: one put off, one that covers another, one that only ended.
        for key, result in (('answered', {'declared': True, 'covered': ['answered'], 'completed': True}), ('later', {'declared': True, 'covered': ['later'], 'completed': False}),
                            ('other', {'declared': True, 'covered': ['x'], 'completed': True}), ('ended', {'internal': True, 'completed': False})):
            if key != 'answered':
                put(key, '{"text":"x","phase":"accepted"}', 'accepted', request=f'r-{key}')
                want[key] = 'cut'
            c.execute('INSERT INTO interaction_deliveries VALUES(?,?,?)', (f'd-{key}', key, json.dumps({'id': f'd-{key}', **result})))
        c.execute('INSERT INTO incoming_updates VALUES(9,?,?,NULL)', (json.dumps({'message': {'chat': {'id': 100}, 'message_thread_id': 7}}), 'stop_held'))
        c.commit()
        docs = {'sent': sent, 'moved': moved}
        held = {'table': 'incoming_updates', 'key': 9, 'column': 'status', 'state': 'stop_held'}
        listed = [item(k, docs.get(k, plain)) for k in want if k not in ('ran', 'later', 'other', 'ended')]
        everything = lambda: (c.execute('SELECT id, phase, doc FROM interaction_instructions ORDER BY id').fetchall(), c.execute('SELECT status FROM incoming_updates').fetchall(),
                              c.execute('SELECT id, phase, settlement FROM general_deliveries ORDER BY id').fetchall(),
                              c.execute('SELECT id, phase FROM conversation_inputs ORDER BY id').fetchall())  # noqa: E731
        delivery = lambda key, state='retained_unsent', session=15: {'table': 'general_deliveries', 'key': key, 'column': 'phase', 'state': state, 'session': session, 'doc_sha256': sha('w')}  # noqa: E731
        listed += [delivery('g-watch'), delivery('g-alert', 'retained'), delivery('g-back'), delivery('g-tribu'), delivery('g-new'), {**delivery('w-said'), 'table': 'conversation_inputs'}]
        before, rec = everything(), os.path.join(d, 'moved.json')
        counted = {'closed': 10, 'asked': 1, 'cut': 5, 'travels': 3, 'told': 1,
                   'deliveries': {'heartbeat_attention': 1, 'topic_failure_alert': 1, 'session_return': 1, 'tribu': 1, 'a kind of tomorrow': 1}}
        assert run('check', db, pending(d, *listed, held), fl)['as'] == counted and everything() == before
        assert run('close', db, pending(d, *listed, held), rec, fl, '--crossing')['as'] == counted
        now = {k: (p, json.loads(doc)) for k, p, doc in everything()[0]}
        for key, became in want.items():
            phase, doc = now[key]
            assert (phase == 'uncertain') == (key in ('sent', 'ran')) and doc.get('moved', {}).get('as', 'closed') == became, (key, phase, doc)
        assert everything()[1] == [('closed_by_move',)] and now['answered'][0] == 'accepted' and 'moved' not in now['answered'][1]
        # A workflow past its date gives no step again: its step is closed unsent, how it stood is kept, and its row is not written.
        assert {r['key']: r['workflow'] for r in json.load(open(rec))['rows'] if r.get('workflow')} == {
            'step': {'id': 'w-old', 'phase': 'withdrawn', 'expires_at': None},
            'past': {'id': 'w-past', 'phase': 'active', 'expires_at': '2026-12-10T00:00:00.123456789+00:00'}}
        assert now['past'][1]['owner_retirement']['previous_phase'] == 'retained_unsent'
        assert c.execute("SELECT phase FROM interaction_workflows WHERE id='w-past'").fetchone() == ('active',)
        # One of the Gateway's own notices is closed; what may carry words of a person never is, only.
        assert {k: (p, s and json.loads(s).get('as')) for k, p, s in everything()[2]} == {
            **{k: ('closed_by_move', 'closed') for k in ('g-watch', 'g-alert', 'g-back')}, **{k: ('closed_by_move', 'travels') for k in ('g-tribu', 'g-new')},
            **{k: ('retained_unsent', None) for k in ('g-had', 'g-runs', 'g-far')}}
        assert everything()[3] == [('w-far', 'retained_unsent'), ('w-runs', 'retained'), ('w-said', 'closed_by_move')]
        f.execute('DELETE FROM handovers')
        f.commit()
        assert run('reopen', db, rec, fl)['reopened'] == 19 and everything() == before
        for bad, why in (({**delivery('w-runs', 'retained'), 'table': 'conversation_inputs'}, 'still running'), ({**delivery('w-far', session=16), 'table': 'conversation_inputs'}, 'not of this conversation'),
                         ({**delivery('w-said', 'queued'), 'table': 'conversation_inputs'}, 'not closed by this act'), (delivery('g-had'), 'may have it'), (delivery('g-runs'), 'may have it'), (delivery('g-far', session=16), 'not of this conversation'),
                         (delivery('g-watch', 'retained'), 'export again'), (delivery('g-watch', 'queued'), 'not closed by this act')):
            assert why in run('check', db, pending(d, bad), fl, ok=False)['error'], bad
        # Somebody waits for the step of a workflow that runs, and it has no way across.
        for key in ('live', 'odd', 'bare', 'gone-away'):
            put(f'of-{key}', plain, workflow=f'w-{key}')
            c.commit()
            assert 'which still runs' in run('check', db, pending(d, item(f'of-{key}', plain)), fl, ok=False)['error'], key


if __name__ == '__main__':
    main()
