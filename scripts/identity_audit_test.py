import contextlib
import io
import json
import tempfile
import unittest
from pathlib import Path

import identity_audit

FIXED = [{'type': 'text', 'text': t} for t in identity_audit.FIXED]
ID, OWN = '# I am Kit\n\nAnd so on.', 'My story\n\nit goes on\n\nits end'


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
            return bool(code), out.getvalue()

    def claude(self, text, own=True, **more):
        shape = {'type': 'api-request-shape', 'shapeHash': 'x', 'version': '2.1.354',
                 'shape': {'system': [*FIXED, {'type': 'text', 'text': text}]}, **more}
        return self.audit(own, {'type': 'user'}, shape, shape)

    def codex(self, base, agents=None, source='vscode', follows=False):
        def item(text):
            return {'type': 'response_item', 'payload': {'type': 'message', 'role': 'user', 'content': [
                {'type': 'input_text', 'text': text}]}}
        return self.audit(True, {'type': 'session_meta', 'payload': {
            'cli_version': '0.180.0', 'source': source, **({'base_instructions': {'text': base}} if base else {})}},
            {'type': 'turn_context', 'payload': {}}, *([{'type': 'compacted', 'payload': {}}] if follows else []),
            *([item(f'# AGENTS.md instructions\n\n<INSTRUCTIONS>\n{agents}\n</INSTRUCTIONS>')] if agents else []),
            {'type': 'response_item', 'payload': {'type': 'message', 'role': 'assistant', 'content': []}},
            item('# AGENTS.md instructions ' + OWN))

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
                (f'{ID}\n\n{OWN}\n\n{OWN}', 'TWICE')):
            code, out = self.claude(text)
            self.assertTrue(code, out)
            self.assertIn(verdict, out)
        self.assertIn('claude helper', self.claude(ID, agentId='a')[1])

    def test_codex_may_give_the_own_text_by_itself(self):
        for base, agents in ((ID, OWN), (f'{ID}\n\n{OWN}', None), (f'{ID}\n\n{OWN}', 'Another')):
            code, out = self.codex(base, agents)
            self.assertFalse(code, out)
        self.assertIn('codex helper', self.codex(ID, OWN, {'subagent': {}})[1])
        code, out = self.codex(ID, follows=True)
        self.assertTrue(code and 'its own text NOT KNOWN' in out, out)
        for base, agents, verdict in ((f'{ID}\n\n{OWN}', OWN, 'TWICE'), (ID, None, 'WITHOUT ITS OWN TEXT'),
                                      (None, OWN, 'NOT KNOWN')):
            code, out = self.codex(base, agents)
            self.assertTrue(code, out)
            self.assertIn(verdict, out)


if __name__ == '__main__':
    unittest.main()
