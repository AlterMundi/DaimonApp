#!/usr/bin/env python3
"""What each session really began with: whether the being's identity came first.

Claude Code writes the whole system prompt of its requests in its session files
(`api-request-shape`), and Codex the base instructions of its threads
(`session_meta`). This reads them and prints counts, with a digest of each
different text, and never the text itself:

  python3 -B scripts/identity_audit.py --identity STANDING-IDENTITY.md \\
      [--own OWN-TEXT.md] [--days 2] FOLDER...

FOLDER is a Claude configuration directory or its `projects`, or Codex's
`sessions`. `first`: nothing was before the identity, except the lines that
Claude Code puts before any prompt and lets nobody take away. It ends with 1
where a session or a helper began as something else, or without the own text.
The sessions that have their own purpose (the titles, a web reader) are named
with the rest: whoever reads decides.
"""
import argparse
import collections
import hashlib
import json
import pathlib
import sys
import time

FIXED = ('x-anthropic-billing-header:', "You are a Claude agent, built on Anthropic's Claude Agent SDK.")


def edges(path):
    """The first and last lines of a text: enough to know it is there whole."""
    lines = [line.strip() for line in pathlib.Path(path).read_text().splitlines() if line.strip()]
    return lines[0], lines[-1]


def begun(file):
    """(who, version, blocks) of each different start that `file` records."""
    seen, version = set(), None
    with open(file, encoding='utf-8', errors='replace') as lines:
        for line in lines:
            if '"api-request-shape"' not in line[:4000] and '"session_meta"' not in line[:400]:
                continue
            try:
                d = json.loads(line)
            except ValueError:
                continue
            if d.get('type') == 'session_meta':
                of = d.get('payload') or {}
                helper = isinstance(of.get('source'), dict) and 'subagent' in of['source']
                text = (of.get('base_instructions') or {}).get('text') or ''
                yield 'codex helper' if helper else 'codex session', of.get('cli_version'), [text]
                return  # what follows is of the threads it came from
            if d.get('type') != 'api-request-shape' or d.get('shapeHash') in seen:
                continue
            seen.add(d.get('shapeHash'))
            version = d.get('version')
            blocks = [b.get('text') or '' for b in (d.get('shape') or {}).get('system') or [] if isinstance(b, dict)]
            yield 'claude helper' if d.get('agentId') else 'claude session', version, blocks


def judged(blocks, identity, own):
    ours = [b for b in blocks if not b.startswith(FIXED)]
    text = '\n'.join(ours).lstrip()
    if not text.startswith(identity[0]):
        return 'NOT FIRST' if identity[0] in text else 'NO IDENTITY'
    if own and not all(line in text for line in own):
        return 'first, WITHOUT ITS OWN TEXT'
    return 'first'


def main(argv):
    a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    a.add_argument('--identity', required=True)
    a.add_argument('--own')
    a.add_argument('--days', type=float, default=2)
    a.add_argument('folders', nargs='+')
    o = a.parse_args(argv)
    identity, own = edges(o.identity), edges(o.own) if o.own else None
    since, counts = time.time() - o.days * 86400, collections.Counter()
    for folder in o.folders:
        for file in pathlib.Path(folder).rglob('*.jsonl'):
            if file.is_file() and file.stat().st_mtime >= since:
                for who, version, blocks in begun(file):
                    digest = hashlib.sha256('\n'.join(blocks).encode()).hexdigest()[:12]
                    counts[judged(blocks, identity, own), who, version or '?', digest] += 1
    for (verdict, who, version, digest), n in sorted(counts.items()):
        print(f'{n:5} {who:15} {version:10} {digest} {verdict}')
    return any(k[0] != 'first' for k in counts) or not counts


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
