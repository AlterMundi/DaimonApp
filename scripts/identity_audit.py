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
whole, each once, line by line: the same words inside the identity are no other
copy. In Codex the own text may come by its `AGENTS.md` instead: what Codex marks
as that, never what somebody wrote.
`another revision`: they begin and end as these, in order, and are not these
whole: an earlier one, or one that was cut. `NOT KNOWN`, and why:
the record does not say; it is no failure of the being, and never `first`. What Claude Code puts before any prompt and lets nobody
take away is named apart. It ends with 0 when everything seen is `first`, with
1 when something is not, with 2 when something is not known, and says of what nothing was seen. The sessions that have their own purpose (the
titles, a web reader) are named with the rest: whoever reads decides.
"""
import argparse
import collections
import hashlib
import json
import pathlib
import re
import sys
import time

FIXED = ('x-anthropic-billing-header:', "You are a Claude agent, built on Anthropic's Claude Agent SDK.")


UNKNOWN = 'NOT KNOWN: '
KINDS = [f'{harness} {who}' for harness in ('claude', 'codex') for who in ('session', 'helper')]


def lines_of(text):
    """Its lines without the blanks around them, so that how the parts were put
    together changes nothing."""
    return [line.strip() for line in text.splitlines() if line.strip()]


def begun(file):
    """(who, version, blocks, added) of each different start that `file`
    records: `added` is what the harness gives of its own file, or why it is not
    known."""
    seen = set()
    with open(file, encoding='utf-8', errors='replace') as lines:
        for line in lines:
            if '"api-request-shape"' not in line[:4000] and '"session_meta"' not in line[:400]:
                continue
            d = record(line)
            if d.get('type') == 'session_meta':
                of = d.get('payload') or {}
                helper = isinstance(of.get('source'), dict) and 'subagent' in of['source']
                text = (of.get('base_instructions') or {}).get('text') or ''
                yield 'codex helper' if helper else 'codex session', of.get('cli_version'), [text], added(lines)
                return
            if d.get('type') != 'api-request-shape' or d.get('shapeHash') in seen:
                continue
            seen.add(d.get('shapeHash'))
            blocks = [b.get('text') or '' for b in (d.get('shape') or {}).get('system') or [] if isinstance(b, dict)]
            yield 'claude helper' if d.get('agentId') else 'claude session', d.get('version'), blocks, []


def record(line):
    try:
        d = json.loads(line)
    except ValueError:
        return {}
    return d if isinstance(d, dict) else {}


def added(lines):
    """What Codex gave of its `AGENTS.md` before a thread answered anything: the
    parts of a message that Codex itself marks as that, in their envelope. What
    a person writes has another mark, whatever it says. A text in place of the
    list says why it is not known."""
    given = []
    for line in lines:
        d = record(line)
        of = d.get('payload') or {}
        if d.get('type') == 'compacted':
            return 'the thread goes on from another, which has what was added'
        if d.get('type') != 'response_item':
            continue
        if of.get('type') != 'message' or of.get('role') not in ('user', 'developer'):
            break
        kinds = (of.get('internal_chat_message_metadata_passthrough') or {}).get('content_item_kinds')
        content = of.get('content') or []
        if of['role'] == 'user' and (not isinstance(kinds, list) or len(kinds) != len(content)):
            return 'this Codex does not mark what it adds'
        for kind, part in zip(kinds or [], content):
            if kind == 'agents_md.instructions':
                whole = ENVELOPE.fullmatch((part.get('text') or '').strip())
                if not whole:
                    return 'what Codex marks as its file is in no envelope that this knows'
                given.append(whole[1])
    return given


ENVELOPE = re.compile(r'# AGENTS\.md instructions[^\n]*\n\s*<INSTRUCTIONS>\n(.*)\n\s*</INSTRUCTIONS>', re.DOTALL)


def sections(lines, texts):
    """Where each of `texts` is in `lines`, whole and line by line, as (place,
    which): what one of them says is no other section. And the lines left."""
    found, left, at = [], [], 0
    while at < len(lines):
        here = [t for t in texts if t and lines[at:at + len(t)] == t]
        if here:
            longest = max(here, key=len)
            found.append((at, texts.index(longest)))
            at += len(longest)
        else:
            left.append(lines[at])
            at += 1
    return found, left


def edges(lines, text):
    """Whether `lines` have the first line of `text` and, after it, its last."""
    return text[0] in lines and text[-1] in lines[lines.index(text[0]) + (len(text) > 1):]


def judged(blocks, more, identity, own):
    text = lines_of('\n'.join(b for b in blocks if not b.startswith(FIXED)))
    if not text:
        return UNKNOWN + 'the harness recorded no text here'
    unseen, more = (more, []) if isinstance(more, str) else ('', more)
    if text[0] != identity[0]:
        return 'NOT FIRST' if identity[0] in text else 'NO IDENTITY'
    given = [text, *(lines_of(m) for m in more)]
    found = [(which, source, at) for source, lines in enumerate(given)
             for at, which in sections(lines, (identity, own))[0]]
    left = [line for lines in given for line in sections(lines, (identity, own))[1]]
    ids, owns = ([f for f in found if f[0] == which] for which in (0, 1))
    if len(ids) > 1 or len(owns) > 1:
        return 'TWICE'
    if not ids or (own and not owns):
        rest = text if not ids else left
        if ids and unseen:
            return UNKNOWN + unseen
        if edges(rest, identity if not ids else own):
            return 'another revision, or cut'
        if ids and not {own[0], own[-1]} & set(rest):
            return 'first, WITHOUT ITS OWN TEXT'
        return 'NOT WHOLE, or not in order'
    if ids[0][1:] != (0, 0) or (own and owns[0][1:] != (0, len(identity)) and not (owns[0][1] and not owns[0][2])):
        return 'NOT IN ORDER'
    if any(t and edges(left, t) for t in (identity, own)):
        return 'AND ANOTHER REVISION OF IT'
    return UNKNOWN + unseen if unseen else 'first'


def main(argv):
    a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    a.add_argument('--identity', required=True)
    a.add_argument('--own')
    a.add_argument('--days', type=float, default=2)
    a.add_argument('folders', nargs='+')
    o = a.parse_args(argv)
    identity, own = (lines_of(pathlib.Path(p).read_text()) if p else [] for p in (o.identity, o.own))
    if not identity or (o.own and not own):
        a.error('a file with nothing in it proves nothing')
    own = [] if own == identity else own
    since, counts = time.time() - o.days * 86400, collections.Counter()
    for folder in o.folders:
        for file in pathlib.Path(folder).rglob('*.jsonl'):
            if file.is_file() and file.stat().st_mtime >= since:
                for who, version, blocks, more in begun(file):
                    digest = hashlib.sha256('\n'.join([*blocks, *([more] if isinstance(more, str) else more)]).encode()).hexdigest()[:12]
                    after = ', after the fixed line' if any(b.startswith(FIXED[1]) for b in blocks) else ''
                    counts[judged(blocks, more, identity, own), who, version or '?', digest, after] += 1
    for (verdict, who, version, digest, after), n in sorted(counts.items()):
        print(f'{n:5} {who:15} {version:10} {digest} {verdict}{after}')
    for who in KINDS:
        if not any(k[1] == who for k in counts):
            print(f'    - {who:15} none seen')
    seen = {k[0] for k in counts}
    return 0 if seen == {'first'} else 1 if any(v != 'first' and not v.startswith(UNKNOWN) for v in seen) else 2


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
