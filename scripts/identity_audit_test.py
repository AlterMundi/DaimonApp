import contextlib
import io
import json
import os
import tempfile
import unittest
from pathlib import Path

import identity_audit

FIXED = [{'type': 'text', 'text': t} for t in identity_audit.FIXED]


class IdentityAudit(unittest.TestCase):
    def says(self, *blocks, helper=False, own=False):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / 'id.md').write_text('# I am Kit\n\nAnd so on.\n')
            (root / 'own.md').write_text('My story\n\nits end\n')
            (root / 's').mkdir()
            shape = {'type': 'api-request-shape', 'shapeHash': 'x', 'version': '2.1.354',
                     'shape': {'system': [*FIXED, *({'type': 'text', 'text': b} for b in blocks)]}}
            shape |= {'agentId': 'a'} if helper else {}
            (root / 's' / 'one.jsonl').write_text('{"type":"user"}\n' + (json.dumps(shape) + '\n') * 2)
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                code = identity_audit.main(['--identity', str(root / 'id.md'),
                                            *(['--own', str(root / 'own.md')] if own else []), str(root / 's')])
            return bool(code), out.getvalue()

    def test_only_an_identity_that_comes_first_passes(self):
        code, out = self.says('# I am Kit\n\nAnd so on.\n\nMy story\n\nits end', own=True)
        self.assertFalse(code, out)
        self.assertIn('    1 claude session', out)
        for blocks, more, verdict in ((['You are an agent', '# I am Kit'], {}, 'NOT FIRST'),
                                      (['You are an agent for Claude Code'], {'helper': True}, 'NO IDENTITY'),
                                      (['# I am Kit\n\nAnd so on.\n\nMy story'], {'own': True}, 'WITHOUT ITS OWN TEXT')):
            code, out = self.says(*blocks, **more)
            self.assertTrue(code)
            self.assertIn(verdict, out)
            self.assertNotIn('Kit', out)


if __name__ == '__main__':
    unittest.main()
