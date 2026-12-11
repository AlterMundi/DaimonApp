#!/usr/bin/env python3
"""Read-only M0 inventory of one Gateway store or journal (docs/core-m0-inventory.md).

store MODE: opens the SQLite journal with mode=ro inside one read transaction
(rolled back) and prints counts and shapes only: rows per table, rows in the
last 30 days per timestamp column, small enum breakdowns, bot_state key
families and a few derived session facts. It never reads message text and
never writes.

journal MODE: reads 'journalctl -o short-iso' lines on stdin and prints level
counts and WARN/ERROR message shapes (digits folded, key=value fields cut).

  python3 -I scripts/core_m0_inventory.py store PATH/TO/journal.sqlite3
  journalctl _COMM=daimon-gateway _COMM=telecodex --since '30 days ago' -o short-iso \
    | python3 -I scripts/core_m0_inventory.py journal
"""
import collections
import json
import os
import re
import sqlite3
import sys
import time

DAY = 86400
ENUM = re.compile(r'^(phase|state|status|kind|harness|execution_harness|selection_harness|channel|mode|rule|cause|'
                  r'producer|effect|operation|handling|role|source|outcome|policy|result|stop_state|resolution|terminal|'
                  r'reason|sent|present|retired|busy|internal_handoff|settlement|action|collaboration_mode)$')
SAFE = re.compile(r'^[A-Za-z0-9_.:/ -]{0,48}$')
STAMP = re.compile(r'(_at|_ms|^at$|^created|^updated|observed|recorded|captured|delivered|selected|started|completed|'
                   r'requested|charged|answered)')
TURN_COLUMNS = ('local_turn', 'turn_id', 'consumed_turn', 'committed_after_turn', 'predecessor_turn')
ISO = "replace(%s,char(32),char(84))"


def store(path):
    now = time.time()
    cut = now - 30 * DAY
    cut_iso = time.strftime('%Y-%m-%dT%H:%M:%S', time.gmtime(cut))
    conn = sqlite3.connect('file:' + path + '?mode=ro', uri=True, timeout=30)
    conn.execute('BEGIN')
    q = lambda sql, *args: conn.execute(sql, args).fetchall()
    out = {'generated_at': time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime(now)),
           'db_bytes': os.path.getsize(path), 'tables': {}}
    tables = [r[0] for r in q("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name")]
    for table in tables:
        names = [c[1] for c in q('PRAGMA table_info("%s")' % table)]
        info = {'rows': q('SELECT count(*) FROM "%s"' % table)[0][0]}
        for name in names:
            if not STAMP.search(name):
                continue
            newest = q('SELECT max("%s") FROM "%s"' % (name, table))[0][0]
            if isinstance(newest, (int, float)) and newest > 1e12:
                where, arg = '"%s" >= ?' % name, int(cut * 1000)
            elif isinstance(newest, (int, float)) and newest > 1e9:
                where, arg = '"%s" >= ?' % name, int(cut)
            elif isinstance(newest, str) and re.match(r'^\d{4}-\d\d-\d\d', newest):
                where, arg = (ISO % ('"%s"' % name)) + ' >= ?', cut_iso
            else:
                continue
            info.setdefault('last30', {})[name] = q('SELECT count(*) FROM "%s" WHERE %s' % (table, where), arg)[0][0]
        if 'last30' not in info and table != 'turns':
            column = next((c for c in TURN_COLUMNS if c in names), None)
            if column:
                info['last30_via_turn'] = q('SELECT count(*) FROM "%s" x JOIN turns t ON t.id = x."%s" WHERE %s >= ?'
                                            % (table, column, ISO % 't.started_at'), cut_iso)[0][0]
        breakdown = {}
        for name in names:
            if not ENUM.match(name):
                continue
            values = q('SELECT "%s", count(*) FROM "%s" GROUP BY 1 ORDER BY 2 DESC LIMIT 40' % (name, table))
            if len(values) <= 30 and all(v is None or isinstance(v, (int, float)) or SAFE.match(str(v)) for v, _ in values):
                breakdown[name] = {str(v): n for v, n in values}
        if breakdown:
            info['by'] = breakdown
        out['tables'][table] = info
    if 'bot_state' in tables:
        families = collections.Counter()
        for (key,) in q('SELECT key FROM bot_state'):
            parts = key.split(':')
            families[parts[0] + ''.join(':' + (p if re.match(r'^[a-z_]{3,30}$', p) else '*') for p in parts[1:])] += 1
        out['bot_state_families'] = dict(families.most_common())
    started = ISO % 'started_at'
    d = out['derived'] = {}
    d['sessions'] = q('SELECT count(*) FROM sessions')[0][0]
    d['sessions_by_selection_harness'] = dict(q("SELECT coalesce(selection_harness, '-'), count(*) FROM sessions GROUP BY 1"))
    d['sessions_with_codex_thread'] = q("SELECT count(*) FROM sessions WHERE coalesce(codex_thread_id, '') <> ''")[0][0]
    d['sessions_with_topic_folder'] = q("SELECT count(*) FROM sessions WHERE coalesce(topic_folder, '') <> ''")[0][0]
    d['sessions_active_30d'] = q('SELECT count(DISTINCT session_id) FROM turns WHERE %s >= ?' % started, cut_iso)[0][0]
    d['turns_30d_by_harness'] = dict(q("SELECT coalesce(execution_harness, '-'), count(*) FROM turns WHERE %s >= ? GROUP BY 1" % started, cut_iso))
    d['turns_30d_by_status'] = dict(q('SELECT status, count(*) FROM turns WHERE %s >= ? GROUP BY 1' % started, cut_iso))
    d['chats'] = q('SELECT count(DISTINCT chat_id) FROM sessions')[0][0]
    d['distinct_turn_authors'] = q('SELECT count(DISTINCT from_user_id) FROM turns')[0][0]
    d['sessions_multi_author'] = q('SELECT count(*) FROM (SELECT session_id FROM turns WHERE from_user_id IS NOT NULL '
                                   'GROUP BY session_id HAVING count(DISTINCT from_user_id) > 1)')[0][0]
    d['sessions_multi_human_inputs'] = q('SELECT count(*) FROM (SELECT session_id FROM conversation_inputs '
                                         'GROUP BY session_id HAVING count(DISTINCT human_id) > 1)')[0][0]
    conn.execute('ROLLBACK')
    print(json.dumps(out, sort_keys=True))


def journal(lines):
    levels, shapes, first, last, count = collections.Counter(), collections.Counter(), None, None, 0
    for line in lines:
        m = re.match(r'^\S+\s+\S+\s+\S+?:\s+(\S+Z)\s+(INFO|WARN|ERROR|DEBUG|TRACE)\s+(.*)$', line.rstrip())
        if not m:
            continue
        count += 1
        first, last = first or m.group(1), m.group(1)
        levels[m.group(2)] += 1
        if m.group(2) in ('WARN', 'ERROR'):
            message = re.sub(r'\d+', 'N', re.split(r'\s\w+=', m.group(3))[0])[:90]
            shapes[m.group(2) + ' ' + message] += 1
    print(json.dumps({'lines': count, 'from': first, 'to': last, 'levels': levels, 'top': shapes.most_common(25)}))


if __name__ == '__main__':
    if len(sys.argv) == 3 and sys.argv[1] == 'store':
        store(sys.argv[2])
    elif len(sys.argv) == 2 and sys.argv[1] == 'journal':
        journal(sys.stdin)
    else:
        sys.exit(__doc__)
