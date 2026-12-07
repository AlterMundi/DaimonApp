#!/usr/bin/env python3
"""Integrator stream completeness against the per-topic reader, on real triggers.

The release binary creates the Gateway journal (schema and the integrator
stream's SQLite triggers) and stops. A Claude topic's rows are then written to
the real source tables in capture order: originals answered in turns, console
replies, an original whose failed turn left delivery unconfirmed and a queued
original. The triggers record the stream, as they do for Gateway's own writes.

Every original and reply that the per-topic reader (session_view.read_portable,
the reader behind topic.history and the selected-session view) shows for the
topic is in stream.events filtered by that topic, and every human original and
reply of that filter is shown by the reader. The actual Sessions workspace
renders both in the same order: its stream filter (no read on selection) and
its per-topic history view. No model, native process or Telegram is used.
"""
from contextlib import closing
import hashlib
import json
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
sys.path.insert(0, str(ROOT / 'tests'))
from conversation_requests_http_io import Requests
from dashboard.gateway_local import LocalClient
from dashboard.provider import Provider
from dashboard.session_view import read_portable

HUMAN, CHAT, THREAD = 100, 100, 9

RENDER = """const [module,name]=process.argv.slice(1);const render=require(module)[name];
let input='';process.stdin.on('data',chunk=>input+=chunk);
process.stdin.on('end',async()=>{process.stdout.write(JSON.stringify(await render(JSON.parse(input))));});"""


def node(module, name, payload):
    executable = shutil.which('node')
    assert executable, 'node is required to render the Sessions workspace'
    done = subprocess.run([executable, '-e', RENDER, str(ROOT / 'tests' / module), name],
                          input=json.dumps(payload), capture_output=True, text=True, cwd=ROOT,
                          timeout=120, check=True)
    return json.loads(done.stdout)


def journal(db, session):
    # Gateway gives every topic its conversation generation.
    generation = db.execute('SELECT generation FROM conversation_entry_generations WHERE session_id=?',
                            (session,)).fetchone()[0]
    binding = hashlib.sha256(json.dumps(
        [HUMAN, {'chat_id': CHAT, 'thread_id': THREAD}, session, generation],
        ensure_ascii=False, separators=(',', ':')).encode()).hexdigest()
    target = {'harness': 'claude', 'revision': binding}
    sequence = [0]

    def original(ident, text, captured, telegram=None):
        doc = json.dumps({'text': text, 'target_sessions': [session]})
        if telegram is None:
            db.execute("""INSERT INTO interaction_sources(id,human_id,update_id,channel,event_id,origin_chat,
                origin_thread,origin_message,doc,created_at) VALUES(?,?,NULL,'conversation',?,?,1,NULL,?,?)""",
                       (ident, HUMAN, 'web-' + ident, CHAT, doc, captured))
        else:
            db.execute("""INSERT INTO interaction_sources(id,human_id,update_id,channel,event_id,origin_chat,
                origin_thread,origin_message,doc,created_at) VALUES(?,?,?,'telegram:fixture',?,?,?,?,?,?)""",
                       (ident, HUMAN, telegram, str(telegram), CHAT, THREAD, 900 + telegram, doc, captured))
        sequence[0] += 1
        db.execute("""INSERT INTO interaction_instructions(id,input_id,session_id,sequence,phase,doc,instance_id)
            VALUES(?,?,?,?,'queued',?,'fixture')""",
                   ('instruction-' + ident, ident, session, sequence[0], json.dumps({'target_execution': target})))

    def phase(ident, value, local=None):
        doc = {'target_execution': target}
        if local is not None:
            doc.update(local_turn=local, native_turn='native-%d' % local)
        db.execute('UPDATE interaction_instructions SET phase=?,doc=? WHERE id=?',
                   (value, json.dumps(doc), 'instruction-' + ident))

    def turn(local, started):
        db.execute("""INSERT INTO turns(id,session_id,from_user_id,prompt,status,started_at,native_thread_id,
            execution_harness,execution_generation) VALUES(?,?,?,'Gateway-composed prompt','running',?,
            'console-thread','claude',?)""", (local, session, HUMAN, started, generation))

    def answer(local, text, completed):
        db.execute("""INSERT INTO interaction_results(id,local_turn,native_thread,native_turn,item_id,body)
            VALUES(?,?,'console-thread',?,'final',?)""", ('result-%d' % local, local, 'native-%d' % local, text))
        db.execute("UPDATE turns SET status='completed',assistant_text=?,completed_at=? WHERE id=?", (text, completed, local))

    def console(ident, local, text, created):
        db.execute("""INSERT INTO topic_publications(id,local_turn,session_id,human_id,kind,source,body,phase,
            instance_id,created_at) VALUES(?,?,?,?,'notice',?,?,'sent','fixture',?)""",
                   (ident, local, session, HUMAN, 'console:%d' % ident, text, created))

    original('o1', 'First question', '2026-12-07T06:14:40.000Z')
    phase('o1', 'accepted', 11)
    turn(11, '2026-12-07T06:14:48.000Z')
    answer(11, 'First answer', '2026-12-07T06:15:08.000Z')
    console(1, 11, 'Console progress reply', '2026-12-07T07:00:00.000Z')
    original('o60', 'Old question in a failed turn', '2026-12-07T08:00:00.000Z', telegram=60)
    phase('o60', 'accepted', 12)
    turn(12, '2026-12-07T08:00:05.000Z')
    phase('o60', 'uncertain', 12)
    db.execute("UPDATE turns SET status='failed',completed_at='2026-12-07T08:01:00.000Z' WHERE id=12")
    console(2, 11, 'Console answer to the old question', '2026-12-07T08:05:00.000Z')
    original('o2', 'Second question', '2026-12-07T08:59:58.000Z')
    phase('o2', 'accepted', 13)
    turn(13, '2026-12-07T09:00:00.000Z')
    answer(13, 'Second answer', '2026-12-07T09:00:30.000Z')
    original('o61', 'Waiting question', '2026-12-07T09:10:00.000Z', telegram=61)


def qualify(binary):
    j = Requests(str(Path(binary).resolve()))
    provider = None
    try:
        # The binary creates the journal with its stream triggers.
        j.start()
        j.wait_control_socket(j.socket)
        j.stop()
        with closing(sqlite3.connect(j.root / 'state.sqlite')) as db, db:
            triggers = db.execute("""SELECT count(*) FROM sqlite_schema WHERE type='trigger'
                AND name LIKE 'integrator_stream_%'""").fetchone()[0]
            assert triggers >= 30, triggers
            columns = {row[1]: row for row in db.execute('PRAGMA table_info(sessions)')}
            values = {'chat_id': CHAT, 'thread_id': THREAD, 'session_title': 'Stream topic',
                      'cwd': str(j.root), 'sandbox_mode': 'workspace-write', 'approval_policy': 'never',
                      'search_mode': 'disabled', 'add_dirs_json': '[]', 'creator_user_id': HUMAN,
                      'created_at': '2026-12-07T06:00:00Z', 'updated_at': '2026-12-07T06:00:00Z'}
            assert all(name in values for name, row in columns.items()
                       if row[3] and row[4] is None and name != 'id'), columns
            session = db.execute('INSERT INTO sessions(%s) VALUES(%s)' % (','.join(values), ','.join('?' * len(values))),
                                 tuple(values.values())).lastrowid
            journal(db, session)
        config = {'receiver_config': str(j.config), 'state_dir': str(j.root / 'dashboard'),
                  'origin': 'https://example.test', 'bot_id': 123}
        provider = Provider(config)
        topic = {row['id']: provider.identity(row) for row in provider.bindings()}[session]
        client = LocalClient(provider)
        # The whole owner stream, read forward and (additively) backward.
        events, after = [], 0
        while True:
            page = client.stream(after)
            events += page['items']
            after = page['after']
            if not page['more']:
                break
        newest = client.stream(before=0)
        assert newest['items'] == events[-256:] and newest['earlier'] is (len(events) > 256), newest
        seqs = [event['seq'] for event in events]
        assert seqs == sorted(seqs) and len(set(seqs)) == len(seqs)
        filtered = [event for event in events if event['topic'] == topic]
        assert filtered and all(event['session_id'] == session for event in filtered)

        with closing(sqlite3.connect(j.root / 'state.sqlite')) as db:
            page = read_portable(db, session, HUMAN, 'claude')
        shown = page['items'] + page['console_replies'] + page['unconfirmed_items'] + page['pending_items']
        reader = sorted((item['role'], item['text']) for item in shown)
        stream = sorted(('user' if event['kind'] == 'original' else 'assistant', event['text'])
                        for event in filtered if event['kind'] in ('original', 'reply')
                        and (event['kind'] == 'reply' or (event['doc'] or {}).get('role') == 'human'))
        assert reader == stream, (reader, stream)

        # The workspace renders both readers in the same order: the stream
        # filter and the per-topic history view (its original reader).
        selected = [{**event, 'topic': 'b' if event['topic'] == topic else 'other'} for event in events]
        from_stream = node('session_workspace_stream_ui.js', 'streamOrder', selected)
        from_history = node('session_workspace_ui.js', 'renderOrder', page)
        expected = ['First question', 'First answer', 'Console progress reply', 'Old question in a failed turn',
                    'Console answer to the old question', 'Second question', 'Second answer', 'Waiting question']
        assert [row[1] for row in from_history] == expected, from_history
        assert [row[:2] for row in from_stream] == [row[:2] for row in from_history], (from_stream, from_history)
        assert from_stream[3][2:] == ['unconfirmed', 'delivery:uncertain'], from_stream
        assert from_stream[-1][2:] == ['pending', 'delivery:queued'], from_stream
        print('PASS stream completeness: every original and reply the per-topic reader shows is in '
              'stream.events filtered by its topic and vice versa, recorded by the real triggers; the '
              'workspace renders the stream filter in the per-topic order with only the queued original last.')
    finally:
        if provider is not None:
            provider.close()
        j.close()


if __name__ == '__main__':
    qualify(sys.argv[1])
