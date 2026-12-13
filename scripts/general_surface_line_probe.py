#!/usr/bin/env python3
"""Live probe: the human's originals reach the Claude-served general with the
client surface line ("From: Telegram", "From: DaimonApp web (phone)", ...).

#1379 added the line to every harness prompt; the general's portable route
dropped it (2026-12-13) and nobody noticed. This probe reads the general
console's own transcript (what the model actually received) and the Gateway
journal (which originals are the human's), read-only.

usage:
  scripts/general_surface_line_probe.py --console-dir DIR --db DB [--since ISO] [--last N]

DIR is the general's console state (it holds transcript-path); DB the Gateway
journal. Exit 0 when every checked human original carries the line right after
its [Gateway original ...] header (a slash command keeps its place and is
skipped), 1 when one does not, 2 when there is nothing to check.
Prints one JSON report: ids and verdicts only, never message text.
"""
import argparse
import json
import pathlib
import sqlite3
import sys

HEADER = '[Gateway original '


def human_originals(db):
    """IDs of conversation inputs that are the paired human's own originals."""
    conn = sqlite3.connect(f'file:{db}?mode=ro', uri=True)
    try:
        ids = set()
        for input_id, doc in conn.execute('SELECT id, doc FROM conversation_inputs'):
            try:
                value = json.loads(doc)
            except ValueError:
                continue
            if value.get('tribu_source') or value.get('private_matrix_origin'):
                continue
            if (value.get('client') or {}).get('surface') == 'deploy-canary':
                continue
            ids.add(input_id)
        return ids
    finally:
        conn.close()


def delivered(transcript):
    """(timestamp, id, lines) of each [Gateway original ...] user message."""
    for raw in open(transcript, encoding='utf-8', errors='replace'):
        try:
            item = json.loads(raw)
        except ValueError:
            continue
        if item.get('type') != 'user':
            continue
        content = item.get('message', {}).get('content')
        text = content if isinstance(content, str) else ''.join(
            part.get('text', '') for part in content or [] if isinstance(part, dict) and part.get('type') == 'text')
        if not text.startswith(HEADER):
            continue
        first, _, rest = text.partition('\n')
        yield item.get('timestamp') or '', first[len(HEADER):].rstrip(']').strip(), rest.split('\n')


def main(argv=None):
    parser = argparse.ArgumentParser()
    parser.add_argument('--console-dir', type=pathlib.Path, required=True)
    parser.add_argument('--db', type=pathlib.Path, required=True)
    parser.add_argument('--since', default='')
    parser.add_argument('--last', type=int, default=5)
    args = parser.parse_args(argv)
    transcript = (args.console_dir / 'transcript-path').read_text().strip()
    humans = human_originals(args.db)
    checked = []
    for at, input_id, lines in delivered(transcript):
        if at < args.since or input_id not in humans:
            continue
        body = [line for line in lines if line.strip()]
        if body and body[0].lstrip().startswith('/'):
            continue
        # The surface line follows the header, possibly after another bracketed
        # Gateway header of the same original (for example a transcription).
        carried = any(line.startswith('From: ') for line in lines[:3])
        checked.append({'at': at, 'input_id': input_id, 'from_line': carried})
    checked = checked[-args.last:]
    report = {'probe': 'general_surface_line', 'checked': checked,
              'ok': bool(checked) and all(item['from_line'] for item in checked)}
    print(json.dumps(report, indent=2))
    return 2 if not checked else (0 if report['ok'] else 1)


if __name__ == '__main__':
    sys.exit(main())
