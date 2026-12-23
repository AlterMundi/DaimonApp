#!/usr/bin/env python3
"""Validate the OpsBridge map snapshot and acceptance journey fixtures (no network)."""
import json,sys,hashlib,os
d=os.path.dirname(os.path.abspath(__file__))
s=json.load(open(f'{d}/snapshot-nicolas-compaii.json'));j=json.load(open(f'{d}/acceptance-journey.json'))
assert s['schema']=='dm.opsbridge-map/v1'
ids={t['selector'] for t in s['topics']};pids={p['id'] for p in s['projects']}
for t in s['topics']:
    assert t['lifecycle']['state'] in {'active','paused','blocked','finished','archived','resumable','unknown'}
    assert set(t['projects'])<=pids
for p in s['projects']:
    for r in p['repositories']:assert len(r['commit'])==40 and r['locator'].startswith('git:')
for e in s['requests']:assert e['from'] in ids and e['to'] in ids
assert s['unknown'],'unknowns must be explicit'
canon=json.dumps(s,sort_keys=True,ensure_ascii=False).encode()
assert [st['id'] for st in j['steps']]==['world','command','bridge','cabin','return']
print('ok topics',len(ids),'projects',len(pids),'requests',len(s['requests']),'sha256',hashlib.sha256(canon).hexdigest())
