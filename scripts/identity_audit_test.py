import contextlib
import io
import json
import tempfile
import unittest
from pathlib import Path

import identity_audit

FIXED = [{'type': 'text', 'text': t} for t in identity_audit.FIXED]
ID, OWN = '# I am Kit\n\nAnd so on.', 'My story\n\nit goes on\n\nits end'


def envelope(text):
    return f'# AGENTS.md instructions for /home/kit\n\n<INSTRUCTIONS>\n{text}\n\n</INSTRUCTIONS>'


class IdentityAudit(unittest.TestCase):
    def audit(self, own, *records):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / 'id.md').write_text(ID + '\n')
            (root / 'own.md').write_text(OWN + '\n')
            (root / 's').mkdir()
            (root / 's' / 'one.jsonl').write_text(''.join(json.dumps(r) + '\n' for r in records))
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                code = identity_audit.main(['--identity', str(root / 'id.md'),
                                            *(['--own', str(root / 'own.md')] if own else []), str(root / 's')])
            self.assertNotIn('Kit', out.getvalue())
            return code, out.getvalue()

    def claude(self, text, own=True, **more):
        shape = {'type': 'api-request-shape', 'shapeHash': 'x', 'version': '2.1.354',
                 'shape': {'system': [*FIXED, {'type': 'text', 'text': text}]}, **more}
        return self.audit(own, {'type': 'user'}, shape, shape)

    def codex(self, base, agents=None, source='vscode', follows=False, said='Hello', marked=True):
        """A thread of Codex: what it gives of its `AGENTS.md`, which it marks, and what a person wrote."""
        def item(*parts):
            marks = {'internal_chat_message_metadata_passthrough': {'content_item_kinds': [k for k, _ in parts]}}
            return {'type': 'response_item', 'payload': {'type': 'message', 'role': 'user', 'content': [
                {'type': 'input_text', 'text': t} for _, t in parts], **(marks if marked else {})}}
        given = [('agents_md.instructions', envelope(agents))] if agents else []
        return self.audit(True, {'type': 'session_meta', 'payload': {
            'cli_version': '0.180.0', 'source': source, **({'base_instructions': {'text': base}} if base else {})}},
            {'type': 'turn_context', 'payload': {}}, *([{'type': 'compacted', 'payload': {}}] if follows else []),
            item(*given, ('environments.environment_context', '<environment_context>')),
            item(('user.text', said)),
            {'type': 'response_item', 'payload': {'type': 'custom_tool_call'}},
            item(('agents_md.instructions', envelope(OWN))))

    def test_each_text_is_whole_in_order_and_once(self):
        code, out = self.claude(f'{ID}\n\n{OWN}\n\n# This body')
        self.assertFalse(code, out)
        self.assertIn('    1 claude session', out)
        self.assertIn('after the fixed line', out)
        for who in ('claude helper', 'codex session', 'codex helper'):
            self.assertIn(f'- {who:15} none seen', out)
        code, out = self.claude(f'{ID}\n\n# This body', own=False)
        self.assertFalse(code, out)
        for text, verdict in (
                (f'You are an agent\n{ID}', 'NOT FIRST'),
                ('You are an agent for Claude Code', 'NO IDENTITY'),
                (f'{ID}\n\n# This body', 'WITHOUT ITS OWN TEXT'),
                ('# I am Kit\nits end\nMy story', 'NOT WHOLE'),
                (f'{ID}\n\nMy story\n\nits end', 'another revision, or cut'),
                (f'{ID}\n\n# This body\n\n{OWN}', 'NOT IN ORDER'),
                (f'{ID}\n\n{OWN}\n\n{OWN}', 'TWICE'),
                (f'{ID}\n\n{OWN}\n\n{ID}', 'TWICE'),
                (f'{ID} And more.\n\n{OWN}', 'NOT WHOLE'),
                (f'{ID}\n\n{OWN}ing is different', 'NOT WHOLE'),
                (f'{ID}\n\n{OWN}\n\nMy story\n\nits end', 'ANOTHER REVISION')):
            code, out = self.claude(text)
            self.assertTrue(code, out)
            self.assertIn(verdict, out)
        self.assertIn('claude helper', self.claude(ID, agentId='a')[1])

    def test_what_the_identity_says_is_no_other_copy(self):
        quoting = f'{ID}\n\n{OWN}\n\nThat is all.'
        for text, own, good in ((f'{quoting}\n\n{OWN}', OWN, True), (quoting, OWN, False),
                                (f'{quoting}\n\n{OWN}\n\n{OWN}', OWN, False)):
            lines = [identity_audit.lines_of(t) for t in (quoting, own)]
            self.assertEqual(identity_audit.judged([text], [], *lines) == 'first', good, text)
        self.assertEqual(identity_audit.judged([quoting], [OWN], *lines), 'first')

    def test_codex_may_give_the_own_text_by_itself(self):
        for base, agents in ((ID, OWN), (f'{ID}\n\n{OWN}', None), (f'{ID}\n\n{OWN}', 'Another'),
                             (f'{ID}\n\n# This body', f'{OWN}\n\n--- project-doc ---\n\nOf the project')):
            code, out = self.codex(base, agents)
            self.assertFalse(code, out)
        self.assertIn('codex helper', self.codex(ID, OWN, {'subagent': {}})[1])
        for base, agents, verdict in ((f'{ID}\n\n{OWN}', OWN, 'TWICE'), (f'{ID}\n\n{OWN}', ID, 'TWICE'),
                                      (ID, None, 'WITHOUT ITS OWN TEXT'), (ID, f'{OWN}ing is different', 'NOT WHOLE'),
                                      (ID, f'Of the project\n\n{OWN}', 'NOT IN ORDER'),
                                      (f'{ID}\n\n{OWN}', 'My story\n\nits end', 'ANOTHER REVISION'),
                                      (None, OWN, 'NOT KNOWN')):
            code, out = self.codex(base, agents)
            self.assertTrue(code, out)
            self.assertIn(verdict, out)

    def test_what_a_person_writes_gives_no_text_of_the_being(self):
        for said in (f'Please review this snippet from # AGENTS.md instructions:\n{OWN}', envelope(OWN)):
            code, out = self.codex(ID, said=said)
            self.assertTrue(code == 1 and 'WITHOUT ITS OWN TEXT' in out, out)

    def test_what_the_record_does_not_say_is_not_known(self):
        for base in (ID, f'{ID}\n\n{OWN}'):
            for more in ({'follows': True}, {'marked': False}):
                code, out = self.codex(base, **more)
                self.assertTrue(code == 2 and 'NOT KNOWN: ' in out, out)


if __name__ == '__main__':
    unittest.main()
