#!/usr/bin/env python3
"""What each session really began with: whether the being's identity came first.

Claude Code writes the whole system prompt of its requests in its session files
(`api-request-shape`), and Codex the base instructions of its threads
(`session_meta`) and what it adds of its own `AGENTS.md`. This reads them and
prints counts, with a digest of each different text, and never the text itself:

  python3 -B scripts/identity_audit.py --identity STANDING-IDENTITY.md \\
      [--own OWN-TEXT.md] [--days 2] FOLDER...

FOLDER is a Claude configuration directory or its `projects`, or Codex's
`sessions`. `first`: the identity whole before anything else, then the own text
whole, each once. In Codex the own text may come by its `AGENTS.md` instead.
`another revision`: they begin and end as these, in order, and are not these
whole: an earlier one, or one that was cut. `NOT KNOWN`: the harness recorded
no such text there. What Claude Code puts before any prompt and lets nobody
take away is named apart. It ends with 1 unless everything seen is `first`, and
says of what nothing was seen. The sessions that have their own purpose (the
titles, a web reader) are named with the rest: whoever reads decides.
"""
import argparse
import collections
import hashlib
import json
import pathlib
import sys
import time

FIXED = ('x-anthropic-billing-header:', "You are a Claude agent, built on Anthropic's Claude Agent SDK.")


KINDS = [f'{harness} {who}' for harness in ('claude', 'codex') for who in ('session', 'helper')]


def lines_of(text):
    """Its lines without the blanks around them, so that how the parts were put
    together changes nothing."""
    return '\n'.join(line.strip() for line in text.splitlines() if line.strip())


def begun(file):
    """(who, version, blocks, added) of each different start that `file`
    records: `added` is what the harness gives of its own file."""
    seen, version, thread = set(), None, None
    with open(file, encoding='utf-8', errors='replace') as lines:
        for line in lines:
            if thread:
                # What it answers first ends what a thread begins with. One that
                # goes on from another has it in that one's compaction.
                if '"compacted"' in line[:400]:
                    thread[3] = None
                    break
                if '"assistant"' in line[:400]:
                    break
                if '# AGENTS.md instructions' in line[:4000] and '"user"' in line[:400]:
                    thread[3].append(line)
                continue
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
                thread = ['codex helper' if helper else 'codex session', of.get('cli_version'), [text], []]
                continue
            if d.get('type') != 'api-request-shape' or d.get('shapeHash') in seen:
                continue
            seen.add(d.get('shapeHash'))
            version = d.get('version')
            blocks = [b.get('text') or '' for b in (d.get('shape') or {}).get('system') or [] if isinstance(b, dict)]
            yield 'claude helper' if d.get('agentId') else 'claude session', version, blocks, ''
    if thread:
        yield *thread[:3], None if thread[3] is None else '\n'.join(added(line) for line in thread[3])


def added(line):
    """The texts of a message of a Codex thread."""
    try:
        content = (json.loads(line).get('payload') or {}).get('content') or []
    except ValueError:
        return ''
    return '\n'.join(c.get('text') or '' for c in content if isinstance(c, dict))


def judged(blocks, more, identity, own):
    text, unseen = lines_of('\n'.join(b for b in blocks if not b.startswith(FIXED))), more is None
    more = lines_of(more or '')
    if not text:
        return 'NOT KNOWN'
    began, ends = identity.split('\n')[0], [t.split('\n')[i] for t in (identity, own) if t for i in (0, -1)]
    if not text.startswith(began):
        return 'NOT FIRST' if began in text else 'NO IDENTITY'
    whole = (text + '\n').startswith(identity + '\n')
    if not own:
        if whole:
            return 'first' if text.count(identity) == 1 else 'TWICE'
    elif text.count(own) + more.count(own) > 1 or text.count(identity) > 1:
        return 'TWICE'
    elif whole and (own in more or (text + '\n').startswith(f'{identity}\n{own}\n')):
        return 'first'
    elif whole and own in text:
        return 'NOT IN ORDER'
    at, given = 0, f'{text}\n{more}'
    for edge in ends:
        at = given.find(edge, at)
        if at < 0:
            missing = own and edge in ends[2:] and not any(e in given for e in ends[2:])
            if missing and unseen:
                return 'first, its own text NOT KNOWN'
            return 'first, WITHOUT ITS OWN TEXT' if missing else 'NOT WHOLE, or not in order'
    return 'another revision, or cut'


def main(argv):
    a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    a.add_argument('--identity', required=True)
    a.add_argument('--own')
    a.add_argument('--days', type=float, default=2)
    a.add_argument('folders', nargs='+')
    o = a.parse_args(argv)
    identity, own = (lines_of(pathlib.Path(p).read_text()) if p else '' for p in (o.identity, o.own))
    since, counts = time.time() - o.days * 86400, collections.Counter()
    for folder in o.folders:
        for file in pathlib.Path(folder).rglob('*.jsonl'):
            if file.is_file() and file.stat().st_mtime >= since:
                for who, version, blocks, more in begun(file):
                    digest = hashlib.sha256('\n'.join([*blocks, more or '']).encode()).hexdigest()[:12]
                    after = ', after the fixed line' if any(b.startswith(FIXED[1]) for b in blocks) else ''
                    counts[judged(blocks, more, identity, own), who, version or '?', digest, after] += 1
    for (verdict, who, version, digest, after), n in sorted(counts.items()):
        print(f'{n:5} {who:15} {version:10} {digest} {verdict}{after}')
    for who in KINDS:
        if not any(k[1] == who for k in counts):
            print(f'    - {who:15} none seen')
    return any(k[0] != 'first' for k in counts) or not counts


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
