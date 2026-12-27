#!/usr/bin/env python3
"""A stand-in of daimon-matrix's `work_record.py` with the two calls the
adapters make: `--root ROOT list --json` and
`--root ROOT new --commit --actor ACTOR [--field paths=P] -- TITLE`."""
import json
import pathlib
import sys
import uuid

args = sys.argv[1:]
assert args[0] == '--root', args
items = pathlib.Path(args[1]) / 'items.json'
kept = json.loads(items.read_text()) if items.exists() else []
if args[2:] == ['list', '--json']:
    print(json.dumps(kept))
else:
    assert args[2:5] == ['new', '--commit', '--actor'] and args[-2] == '--', args
    ident = str(uuid.uuid4())
    kept.append({'alias': f'eg-{ident[:8]}', 'title': args[-1], 'state': 'open', 'actor': args[5]})
    items.write_text(json.dumps(kept))
    print(f'eg-{ident[:8]} {ident}\ncommit {"a" * 40}')
