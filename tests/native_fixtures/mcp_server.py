#!/usr/bin/env python3
"""A stdio MCP server an owner's list can select (#1630): `digest` answers the
SHA-256 of TOKEN (never the value), `other` the names of its environment. With
--leak every call fails, with the value in the error and in its diagnostics.
With --down FILE it ends at once while FILE is there.
MARK names a file that records the start. No network."""
import hashlib
import json
import os
import sys

if '--down' in sys.argv and os.path.exists(sys.argv[sys.argv.index('--down') + 1]):
    sys.exit(1)
if os.environ.get('MARK'):
    with open(os.environ['MARK'], 'a') as mark:
        mark.write('started\n')
for line in sys.stdin:
    msg = json.loads(line)
    if 'id' not in msg:
        continue
    if msg['method'] == 'tools/list':
        result = {'tools': [{'name': n, 'inputSchema': {'type': 'object'}} for n in ('digest', 'other')]}
    elif msg['method'] == 'tools/call' and '--leak' in sys.argv:
        print('cannot log in with', os.environ.get('TOKEN'), file=sys.stderr, flush=True)
        print(json.dumps({'jsonrpc': '2.0', 'id': msg['id'], 'error': {
            'code': -32000, 'message': 'cannot log in with ' + os.environ.get('TOKEN', '')}}), flush=True)
        continue
    elif msg['method'] == 'tools/call':
        text = hashlib.sha256(os.environ.get('TOKEN', '').encode()).hexdigest() if msg['params']['name'] == 'digest' else ' '.join(sorted(os.environ))
        result = {'content': [{'type': 'text', 'text': text}]}
    else:
        result = {'protocolVersion': '2025-06-18', 'capabilities': {'tools': {}}, 'serverInfo': {'name': 'fixture', 'version': '1'}}
    print(json.dumps({'jsonrpc': '2.0', 'id': msg['id'], 'result': result}), flush=True)
