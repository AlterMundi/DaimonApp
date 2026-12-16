#!/usr/bin/env python3
"""A stdio MCP server an owner's list can select (#1630): `digest` answers the
SHA-256 of TOKEN (never the value), `other` answers too. No network."""
import hashlib
import json
import os
import sys

for line in sys.stdin:
    msg = json.loads(line)
    if 'id' not in msg:
        continue
    if msg['method'] == 'tools/list':
        result = {'tools': [{'name': n, 'inputSchema': {'type': 'object'}} for n in ('digest', 'other')]}
    elif msg['method'] == 'tools/call':
        text = hashlib.sha256(os.environ.get('TOKEN', '').encode()).hexdigest() if msg['params']['name'] == 'digest' else 'other'
        result = {'content': [{'type': 'text', 'text': text}]}
    else:
        result = {'protocolVersion': '2025-06-18', 'capabilities': {'tools': {}}, 'serverInfo': {'name': 'fixture', 'version': '1'}}
    print(json.dumps({'jsonrpc': '2.0', 'id': msg['id'], 'result': result}), flush=True)
