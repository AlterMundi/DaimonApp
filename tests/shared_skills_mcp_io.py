#!/usr/bin/env python3
"""The shared skills MCP server (scripts/core/shared_skills_mcp.py): the
catalog and one skill are given; nothing outside the catalog is, and a
catalog others may write is refused."""
import json
import os
import pathlib
import subprocess
import sys
import tempfile
import unittest

SERVER = pathlib.Path(__file__).resolve().parents[1] / 'scripts' / 'core' / 'shared_skills_mcp.py'


def ask(root, *calls, raw=()):
    lines = [json.dumps({'jsonrpc': '2.0', 'id': i, 'method': m, 'params': p}) for i, (m, p) in enumerate(calls, 1)]
    lines += list(raw)
    out = subprocess.run([sys.executable, '-I', '-B', str(SERVER), '--skills', str(root)],
                         input='\n'.join(lines) + '\n', capture_output=True, text=True, timeout=20, check=True)
    return [json.loads(line) for line in out.stdout.splitlines()]


def tool(root, args):
    [reply] = ask(root, ('tools/call', {'name': 'shared_skill', 'arguments': args}))
    result = reply['result']
    return result['isError'], result['content'][0]['text']


class SharedSkills(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = pathlib.Path(self.tmp.name) / 'skills'
        (self.root / 'waiting').mkdir(parents=True)
        (self.root / 'waiting' / 'SKILL.md').write_text('---\nname: waiting\ndescription: Wait cheaply.\n---\nBody\n')
        (self.root / 'no-skill').mkdir()
        (self.root / 'Bad Name').mkdir()
        (pathlib.Path(self.tmp.name) / 'secret.md').write_text('secret')
        os.chmod(self.root, 0o755)

    def tearDown(self):
        self.tmp.cleanup()

    def test_catalog_and_one_skill(self):
        init, listed = ask(self.root, ('initialize', {}), ('tools/list', {}))
        self.assertEqual(init['result']['serverInfo']['name'], 'shared_skills')
        self.assertEqual([t['name'] for t in listed['result']['tools']], ['shared_skill'])
        error, text = tool(self.root, {})
        self.assertFalse(error)
        self.assertEqual(json.loads(text), {'skills': [{'name': 'waiting', 'description': 'Wait cheaply.'}]})
        self.assertEqual(tool(self.root, {'name': 'waiting'}), (False, (self.root / 'waiting' / 'SKILL.md').read_text()))

    def test_nothing_outside_the_catalog(self):
        for name in ['../secret.md', 'no-skill', 'Bad Name', 'missing', 7]:
            self.assertEqual(tool(self.root, {'name': name}), (True, 'unknown shared skill'), name)

    def test_a_catalog_others_may_write_is_refused(self):
        os.chmod(self.root, 0o777)
        self.assertEqual(tool(self.root, {}), (True, 'invalid shared skills directory'))

    def test_a_skill_over_the_bound_is_refused(self):
        (self.root / 'waiting' / 'SKILL.md').write_text('x' * (32 * 1024 + 1))
        self.assertEqual(tool(self.root, {'name': 'waiting'}), (True, 'the skill file exceeds its bound'))

    def test_a_description_is_bounded_to_200_characters(self):
        (self.root / 'waiting' / 'SKILL.md').write_text('---\nname: waiting\ndescription: ' + 'd' * 300 + '\n---\nBody\n')
        error, text = tool(self.root, {})
        self.assertFalse(error)
        self.assertEqual(json.loads(text)['skills'][0]['description'], 'd' * 200)

    def test_wrong_typed_arguments_get_an_error_and_the_server_keeps_serving(self):
        call = lambda args: ('tools/call', {'name': 'shared_skill', 'arguments': args})
        first, wrong, last = ask(self.root, call({'name': 'waiting'}), call('waiting'), call({'name': 'waiting'}))
        body = (self.root / 'waiting' / 'SKILL.md').read_text()
        self.assertEqual(first['result']['content'][0]['text'], body)
        self.assertEqual((wrong['id'], wrong['error']['code']), (2, -32602))
        self.assertNotIn('result', wrong)
        self.assertEqual((last['id'], last['result']['content'][0]['text']), (3, body))

    def test_every_invalid_request_gets_its_own_error(self):
        replies = ask(self.root, ('tools/call', ['not', 'an', 'object']), ('tools/call', {'name': 'shared_skill', 'arguments': [1]}),
                      ('initialize', 'x'), ('ping', {}),
                      raw=['not json', '[1, 2]', json.dumps({'jsonrpc': '2.0', 'id': 9, 'method': 7}),
                           json.dumps({'jsonrpc': '2.0', 'id': 10, 'method': 'ping'})])
        codes = [(r['id'], r.get('error', {}).get('code')) for r in replies]
        self.assertEqual(codes, [(1, -32602), (2, -32602), (3, -32602), (4, None),
                                 (None, -32700), (None, -32600), (9, -32600), (10, None)])


if __name__ == '__main__':
    unittest.main()
