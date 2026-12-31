#!/usr/bin/env python3
"""Tests of the read-only handoff tools of a harness switch:
core_native_transcript.py (export and verify) and core_handoff_seed.py."""
import json
import os
import pathlib
import sqlite3
import stat
import sys
import tempfile
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import core_handoff_seed  # noqa: E402
import core_native_transcript  # noqa: E402

HOME = '100:8'


def step(i, kind, content, at):
    return {'step_index': i, 'source': 'MODEL', 'type': kind, 'status': 'DONE',
            'created_at': at, 'content': content}


class Fixture:
    def __init__(self, root):
        self.root = root
        core = root / 'core'
        (core / 'workspace').mkdir(parents=True)
        (core / 'workspace' / 'notes.md').write_text('notes')
        db = sqlite3.connect(core / 'core.sqlite')
        db.execute('CREATE TABLE docs(kind TEXT NOT NULL, id TEXT NOT NULL, body TEXT NOT NULL, PRIMARY KEY(kind, id))')
        docs = [
            ('conversation', HOME, {'id': HOME, 'harness': 'alpha', 'session': f'{HOME}~1'}),
            ('session', f'{HOME}~1', {'id': f'{HOME}~1', 'native_session': 'native-1'}),
            ('goal', HOME, {'conversation': HOME, 'objective': 'Close the milestone', 'status': 'paused',
                            'paused_by': {'kind': 'human', 'id': '100'},
                            'updated_by': {'kind': 'human', 'id': '100'}, 'updated_at': 1_797_000_000_000}),
            ('original', 'o-e0000000009', {'id': 'o-e0000000009', 'conversation': HOME,
                                           'author': {'kind': 'human', 'id': '100'}, 'text': 'Where are we?',
                                           'phase': {'phase': 'retained_unsent'}}),
            ('original', 'o-e0000000002', {'id': 'o-e0000000002', 'conversation': HOME,
                                           'author': {'kind': 'human', 'id': '100'}, 'text': 'Start it',
                                           'phase': {'phase': 'answered'}}),
            ('turn', 't-e0000000005', {'id': 't-e0000000005', 'conversation': HOME, 'originals': ['o-e0000000002'],
                                       'started_at': 1_797_000_000_000,
                                       'state': {'state': 'finished', 'result': {'result': 'completed'}}}),
            ('turn', 't-e0000000001', {'id': 't-e0000000001', 'conversation': HOME, 'originals': [],
                                       'started_at': 1_796_000_000_000, 'state': {'state': 'finished'}}),
            ('original', 'o-e0000000006', {'id': 'o-e0000000006', 'conversation': HOME,
                                           'author': {'kind': 'conversation', 'id': 'x', 'name': 'Reviewer'},
                                           'text': 'Verdict: approved\nsecond line', 'phase': {'phase': 'uncertain'}}),
            ('delivery', 'd-e0000000007', {'id': 'd-e0000000007', 'kind': 'answer', 'text': 'Old words ' * 50,
                                           'turn': 't-e0000000001', 'created_at': 1_796_000_000_000,
                                           'destination': {'conversation': HOME}}),
            ('delivery', 'd-e0000000003', {'id': 'd-e0000000003', 'kind': 'answer', 'turn': 't-e0000000005',
                                           'text': 'Started.\n\nSecond paragraph, verbatim.',
                                           'created_at': 1_797_000_000_000,
                                           'destination': {'conversation': HOME}}),
            ('consultation', 'c-e0000000004', {'id': 'c-e0000000004', 'from': HOME, 'return_to': HOME,
                                               'to': 'Reviewer', 'question': 'Review it',
                                               'state': {'state': 'waiting'}, 'opened_at': 1_797_000_000_000}),
        ]
        db.executemany('INSERT INTO docs VALUES (?, ?, ?)', [(k, i, json.dumps(b)) for k, i, b in docs])
        db.commit()
        db.close()
        self.seed = root / 'identity.md'
        self.seed.write_text('# Who you are\nYou are the conversation.\n')
        self.entry = root / 'entry.json'
        self.entry.write_text(json.dumps({'dir': str(core), 'conversation': {
            'id': HOME, 'name': 'Topic', 'harness': 'alpha', 'seed_file': str(self.seed)}}))
        self.source = root / 'transcript_full.jsonl'
        rows = [step(0, 'USER_INPUT', 'first input', '2026-12-20T08:00:00Z'),
                step(1, 'PLANNER_RESPONSE', 'first answer', '2026-12-20T08:00:01Z'),
                step(2, 'RUN_COMMAND', 'Created At: x\nCompleted At: y\nThe command exited with code 0.\nmore',
                     '2026-12-20T08:00:02Z'),
                step(3, 'CHECKPOINT', '# Resuming from a compaction\nsummary of the work', '2026-12-20T09:00:00Z'),
                step(4, 'USER_INPUT', 'last input\n`````\nwith a fence', '2026-12-20T10:00:00Z'),
                step(5, 'PLANNER_RESPONSE', 'last answer\n### Answer 9 (step 1, x)', '2026-12-20T10:00:01Z')]
        with open(self.source, 'w') as f:
            for r in reversed(rows):
                f.write(json.dumps(r) + '\n')


class Tests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.x = Fixture(pathlib.Path(self.tmp.name))

    def tearDown(self):
        self.tmp.cleanup()

    def test_export_is_complete_in_order_and_verified(self):
        out = self.x.root / 'core' / 'workspace' / 'relevo.md'
        counts = core_native_transcript.export(str(self.x.source), str(out))
        self.assertEqual((counts['turn_inputs'], counts['answers'], counts['condensed_steps']), (2, 2, 2))
        self.assertEqual(stat.S_IMODE(os.stat(out).st_mode), 0o600)
        text = out.read_text()
        self.assertLess(text.index('first input'), text.index('first answer'))
        self.assertLess(text.index('first answer'), text.index('last input'))
        self.assertIn('RUN_COMMAND (DONE): The command exited with code 0.', text)
        self.assertNotIn('more', text.split('RUN_COMMAND')[1].split('\n')[0])
        report = core_native_transcript.verify(str(self.x.source), str(out))
        self.assertTrue(report['ok'], report)
        # A changed export no longer verifies.
        out.write_text(text.replace('last answer', 'another answer'))
        os.chmod(out, 0o600)
        self.assertFalse(core_native_transcript.verify(str(self.x.source), str(out))['ok'])

    def test_a_codex_rollout_exports_and_verifies(self):
        source = self.x.root / 'rollout.jsonl'
        lines = [
            {'type': 'session_meta', 'payload': {'id': 't'}},
            {'type': 'response_item', 'timestamp': 'T1', 'payload': {
                'type': 'message', 'role': 'user', 'content': [{'type': 'input_text', 'text': 'first ask'}]}},
            {'type': 'response_item', 'timestamp': 'T2', 'payload': {'type': 'reasoning', 'summary': []}},
            {'type': 'response_item', 'timestamp': 'T3', 'payload': {
                'type': 'custom_tool_call', 'name': 'exec', 'input': 'ls -la\nmore'}},
            {'type': 'response_item', 'timestamp': 'T4', 'payload': {
                'type': 'message', 'role': 'assistant', 'content': [{'type': 'output_text', 'text': 'the answer'}]}},
        ]
        source.write_text(''.join(json.dumps(r) + '\n' for r in lines))
        out = self.x.root / 'codex.md'
        counts = core_native_transcript.export(str(source), str(out))
        self.assertEqual((counts['turn_inputs'], counts['answers'], counts['condensed_steps']), (1, 1, 1))
        text = out.read_text()
        self.assertIn('TOOL exec (call): ls -la', text)
        self.assertLess(text.index('first ask'), text.index('the answer'))
        self.assertTrue(core_native_transcript.verify(str(source), str(out))['ok'])

    def test_a_claude_transcript_exports_and_verifies(self):
        source = self.x.root / 'session.jsonl'

        def line(kind, content, **more):
            return {'type': kind, 'sessionId': 's', 'timestamp': 'T', 'message': {'role': kind, 'content': content}, **more}
        lines = [
            {'type': 'mode', 'sessionId': 's'},
            line('user', 'first ask'),
            line('assistant', [{'type': 'thinking', 'thinking': 'to myself'}]),
            line('assistant', [{'type': 'text', 'text': 'I look'}, {'type': 'tool_use', 'name': 'Bash', 'input': {'command': 'ls'}}]),
            line('user', [{'type': 'tool_result', 'content': 'a file'}]),
            line('user', 'a caveat of the client', isMeta=True),
            line('assistant', [{'type': 'text', 'text': 'of a subagent'}], isSidechain=True),
            line('user', [{'type': 'image'}, {'type': 'text', 'text': 'second ask'}]),
            line('assistant', [{'type': 'text', 'text': 'the answer'}]),
        ]
        source.write_text(''.join(json.dumps(r) + '\n' for r in lines))
        out = self.x.root / 'claude.md'
        counts = core_native_transcript.export(str(source), str(out))
        self.assertEqual((counts['turn_inputs'], counts['answers'], counts['condensed_steps']), (2, 2, 4))
        text = out.read_text()
        order = [text.index(t) for t in ('first ask', 'I look', 'TOOL Bash', 'a file', 'a caveat', 'second ask', 'the answer')]
        self.assertEqual(order, sorted(order))
        self.assertNotIn('to myself', text)
        self.assertNotIn('of a subagent', text)
        self.assertTrue(core_native_transcript.verify(str(source), str(out))['ok'])

    def test_export_refuses_a_symlink(self):
        target = self.x.root / 'elsewhere.md'
        target.write_text('kept')
        link = self.x.root / 'link.md'
        link.symlink_to(target)
        with self.assertRaises(OSError):
            core_native_transcript.export(str(self.x.source), str(link))
        self.assertEqual(target.read_text(), 'kept')

    def test_seed_names_the_records_and_changes_nothing(self):
        store = self.x.root / 'core' / 'core.sqlite'
        before = store.read_bytes()
        out = self.x.root / 'seed.md'
        export = '/w/relevo/agy-transcript.md'
        core_handoff_seed.main([str(self.x.entry), '--to', 'beta', '--reason', 'quota', '--operator', 'the operator',
                                '--native-transcript', str(self.x.source), '--transcript-export', export,
                                '--out', str(out)])
        self.assertEqual(store.read_bytes(), before, 'the store changed')
        self.assertEqual(stat.S_IMODE(os.stat(out).st_mode), 0o600)
        text = out.read_text()
        for needle in ['Assembled by the operator', 'from harness **alpha** to **beta**', 'Reason: quota',
                       'native-1', 'You are the conversation.', 'Close the milestone', 'paused by human:100',
                       'summary of the work', 'last input', 'Where are we?', 'Started.', 'OPEN c-e0000000004',
                       'notes.md', f'`{export}`', 'read that file']:
            self.assertIn(needle, text)
        # The human's messages in the core's order; what waits is listed.
        verbatim = text.split('## The last turns, verbatim')[1].split('\n## ')[0]
        self.assertIn('> Started.\n>\n> Second paragraph, verbatim.', verbatim)
        self.assertIn('**human:100** (o-e0000000002):\n\n> Start it', verbatim)
        self.assertLess(verbatim.index('Old words'), verbatim.index('Start it'), 'oldest first')
        coming = text.split('## Coming to you as your next turns')[1].split('\n## ')[0]
        self.assertIn('o-e0000000009 (retained_unsent)', coming)
        unknown = text.split('## Of unknown outcome')[1].split('\n## ')[0]
        self.assertIn('o-e0000000006 (uncertain), conversation:Reviewer: Verdict: approved', unknown)

        # The present body first; the old identity seed marked as history; a section dropped.
        self.x.seed.write_text('# Who you are\nYou are the conversation.\n## Old memory\nlong ago\n## Rules\nkeep\n')
        core_handoff_seed.main([str(self.x.entry), '--to', 'beta', '--reason', 'quota', '--operator', 'op',
                                '--present', 'Harness beta, model m', '--lacks', 'the image model',
                                '--drop-section', 'Old mem', '--out', str(out)])
        shaped = out.read_text()
        self.assertLess(shaped.index('## Your body now'), shaped.index('## Why you are reading this'))
        self.assertIn('- Harness beta, model m', shaped)
        self.assertIn('## What this body does not have', shaped)
        self.assertIn('- the image model', shaped)
        self.assertIn('## HISTORY: the identity seed', shaped)
        self.assertNotIn('long ago', shaped)
        self.assertIn('Left out here for size', shaped)
        self.assertIn('keep', shaped)
        # The verbatim budget keeps the newest turns; one sent again is coming, not unknown.
        core_handoff_seed.main([str(self.x.entry), '--to', 'beta', '--reason', 'quota', '--operator', 'op',
                                '--verbatim-bytes', '200', '--send-again', 'o-e0000000006', '--out', str(out)])
        small = out.read_text()
        self.assertIn('Second paragraph', small)
        self.assertNotIn('Old words', small)
        self.assertIn('o-e0000000006 (sent again)', small)
        self.assertNotIn('## Of unknown outcome', small)
        # Only inputs after the latest checkpoint are repeated.
        after = text.split('## What reached the previous harness after that summary')[1]
        self.assertNotIn('first input', after.split('##')[0])


    def test_work_in_flight_and_the_humans_messages_come_first_each_once(self):
        entry = json.loads(self.x.entry.read_text())
        entry['human'] = '100'
        self.x.entry.write_text(json.dumps(entry))
        db = sqlite3.connect(self.x.root / 'core' / 'core.sqlite')
        seen = {'id': 'o-e0000000008', 'conversation': HOME, 'author': {'kind': 'human', 'id': '100'},
                'text': 'Seen once, never answered', 'phase': {'phase': 'reconciliation'},
                'receipts': {'reception': 1_797_000_100_000}}
        db.execute('INSERT INTO docs VALUES (?, ?, ?)', ('original', seen['id'], json.dumps(seen)))
        turn = {'id': 't-e0000000010', 'conversation': HOME, 'originals': ['o-e0000000008', 'o-e0000000009'],
                'started_at': 1_797_000_200_000, 'state': {'state': 'finished', 'result': {'result': 'uncertain'}}}
        db.execute('INSERT INTO docs VALUES (?, ?, ?)', ('turn', turn['id'], json.dumps(turn)))
        db.commit()
        db.close()
        flight = self.x.root / 'flight.md'
        flight.write_text('## WORK IN FLIGHT\n\n1. Finish the report\n')
        triage = self.x.root / 'triage.md'
        triage.write_text('### Before you act: you triage\n\nCheck the current state first.\n')
        out = self.x.root / 'seed.md'
        core_handoff_seed.main([str(self.x.entry), '--to', 'beta', '--reason', 'quota', '--operator', 'op',
                                '--present', 'Harness beta', '--in-flight', str(flight), '--triage', str(triage),
                                '--human-name', 'N', '--human-title', 'Mensajes de N sin entregar',
                                '--human-utc-offset', '-3', '--out', str(out)])
        text = out.read_text()
        order = ['## Your body now', '## WORK IN FLIGHT', '## Mensajes de N sin entregar',
                 '### Before you act: you triage', '## Why you are reading this']
        self.assertEqual([text.index(t) for t in order], sorted(text.index(t) for t in order))
        messages = text.split('## Mensajes de N sin entregar')[1].split('\n## ')[0]
        self.assertIn('together, as your first turn', messages)
        self.assertIn('o-e0000000009 (retained_unsent): Where are we?', messages)
        self.assertIn('UTC-3', messages)
        self.assertIn('> Seen once, never answered', messages)
        self.assertNotIn('Start it', messages, 'an answered message is not pending')
        # Each human message is quoted once in the whole seed.
        self.assertEqual(text.count('Seen once, never answered'), 1)
        self.assertNotIn('> Where are we?', text)
        self.assertNotIn('o-e0000000008 (reconciliation), human', text.split('## Of unknown outcome')[-1]
                         if '## Of unknown outcome' in text else '')


if __name__ == '__main__':
    unittest.main()
