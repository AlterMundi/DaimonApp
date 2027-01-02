#!/usr/bin/env python3
"""Assemble, read-only, the handoff seed for a conversation of the new core
that moves to another harness (`daimon-entry switch-harness --seed-file`),
when the conversation cannot write its own handoff (its harness refuses
work, for example for quota).

It reads, never writes:
- the entry's configuration (`entry.json`);
- the core store (`core.sqlite`), through a private SQLite backup copy:
  the conversation, its session, its goal, its recent human messages, its
  recent answers, its open requests and what still waits;
- the identity seed of the conversation (`conversation.seed_file`);
- optionally a native transcript, in the JSONL form the Antigravity SDK
  adapter keeps (`.system_generated/logs/transcript_full.jsonl`; its latest
  compaction summary, CHECKPOINT, is quoted) or a Codex rollout: its last
  turn inputs after that summary;
- the workspace's file list.

It writes one Markdown file, mode 0600, that ends with pointers (paths) to
the full records, so the new harness reads them on demand. The text is
attributed to the operator who runs it, not to the human.

usage: core_handoff_seed.py ENTRY.json --to HARNESS --reason TEXT --operator NAME
       [--native-transcript PATH] [--transcript-export PATH] [--recent N] [--item-bytes N] --out PATH
"""
import argparse
import datetime
import json
import os
import pathlib
import sqlite3
import sys
import tempfile
import time


def clip(text, most):
    text = (text or '').strip()
    if len(text.encode()) <= most:
        return text
    cut = text.encode()[:most].decode(errors='ignore')
    return cut.rstrip() + f'\n[... clipped: {len(text.encode()) - len(cut.encode())} more bytes in the record]'


def quote(text):
    return '\n'.join('> ' + line if line else '>' for line in text.splitlines())


def when(ms):
    if not ms:
        return 'unknown time'
    return datetime.datetime.fromtimestamp(ms / 1000, datetime.timezone.utc).strftime('%Y-%m-%d %H:%M UTC')


def stretches(text):
    """`FROM-TO`, or `FROM-` until now, comma-separated, as the entry takes
    them (operator.rs): in the past, and in order."""
    now, out = int(time.time() * 1000), []
    for s in text.split(','):
        a, dash, b = s.strip().partition('-')
        if not (dash and a.isdecimal() and (b.isdecimal() or not b) and int(a) <= int(b or now) <= now):
            raise argparse.ArgumentTypeError(f'{s!r} is not FROM-TO, or FROM-, in the past and in ms since 1970')
        out.append((int(a), int(b) if b else None))
    return out


def left(args, ms):
    return any(a <= (ms or 0) and (b is None or ms <= b) for a, b in args.leave_out)


def number(doc_id):
    """The order of the core's ids (`o-e0000000645`)."""
    digits = ''.join(ch for ch in doc_id if ch.isdigit())
    return int(digits) if digits else 0


def snapshot(store):
    """A private copy of the core store, read through SQLite's backup API (a
    consistent snapshot with its write-ahead log; the store is opened
    read-only)."""
    tmp = tempfile.mkdtemp(prefix='handoff-seed-')
    os.chmod(tmp, 0o700)
    copy = pathlib.Path(tmp) / 'core.sqlite'
    src = sqlite3.connect(f'file:{store}?mode=ro', uri=True)
    dst = sqlite3.connect(copy)
    try:
        src.backup(dst)
    finally:
        src.close()
    return dst, copy


def docs(db, kind):
    return [json.loads(body) for (body,) in db.execute('SELECT body FROM docs WHERE kind = ?', (kind,))]


def author(a):
    kind = a.get('kind')
    if kind == 'human':
        return f"human:{a.get('id')}"
    if kind in ('session', 'conversation'):
        return f"{kind}:{a.get('name') or a.get('id')}"
    return f"{kind}:{a.get('name') or a.get('id') or ''}"


def drop_section(text, title, source):
    """The text without its `## TITLE...` section (up to the next `## `), with
    a line saying where it is."""
    lines = text.split('\n')
    out, skipping = [], False
    for line in lines:
        if line.startswith('## '):
            skipping = line[3:].startswith(title)
            if skipping:
                out.append(f'## {line[3:]}\n\n[Left out here for size: it is in `{source}`.]\n')
                continue
        if not skipping:
            out.append(line)
    return '\n'.join(out)


def transcript(path):
    """The steps of a native transcript (Antigravity SDK or Codex rollout)."""
    sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
    import core_native_transcript  # noqa: PLC0415
    return core_native_transcript.steps(path)


def build(args):
    config = json.loads(pathlib.Path(args.entry).read_text())
    home = config['conversation']['id']
    name = config['conversation'].get('name', home)
    core_dir = pathlib.Path(config['dir'])
    workspace = core_dir / 'workspace'
    db, copy = snapshot(core_dir / 'core.sqlite')
    try:
        conv = next(c for c in docs(db, 'conversation') if c['id'] == home)
        # What was left out before stays so.
        args.leave_out = [*((l['from'], l['to']) for l in conv.get('left_out') or []), *args.leave_out]
        if args.leave_out and (args.native_transcript or args.transcript_export):
            sys.exit('a transcript has what is left out: give none where something is')
        sessions = {s['id']: s for s in docs(db, 'session')}
        session = sessions.get(conv.get('session')) or {}
        goals = [g for g in docs(db, 'goal') if g['conversation'] == home]
        originals = sorted((o for o in docs(db, 'original') if o['conversation'] == home),
                           key=lambda o: number(o['id']))
        deliveries = sorted((d for d in docs(db, 'delivery')
                             if d['destination'].get('conversation') == home),
                            key=lambda d: number(d['id']))
        consultations = [c for c in docs(db, 'consultation') if home in (c.get('from'), c.get('return_to'))]
        turns = sorted((t for t in docs(db, 'turn') if t['conversation'] == home),
                       key=lambda t: (t.get('started_at') or 0, number(t['id'])))
        # Its person asked not to carry these on: nothing of them is named here.
        turns = [t for t in turns if not left(args, t.get('started_at'))]
        originals = [o for o in originals if not left(args, (o.get('receipts') or {}).get('reception'))]
        hidden = [d for d in deliveries if left(args, d.get('created_at'))]
        deliveries = [d for d in deliveries if not left(args, d.get('created_at'))]
        consultations = [c for c in consultations if not left(args, c.get('opened_at'))]
    finally:
        db.close()
        copy.unlink(missing_ok=True)
        copy.parent.rmdir()

    now = datetime.datetime.now(datetime.timezone.utc).strftime('%Y-%m-%d %H:%M UTC')
    named = args.native_transcript or args.transcript_export
    native = f", the native transcript of harness {conv.get('harness')}" if named else ''
    reader = 'the transcript' if named else 'the `history` tool'
    out = []
    w = out.append
    w(f'# {name}: handoff to {args.to}\n')
    w(f'> **Attribution.** Assembled by {args.operator} at {now}, read-only, from the records of this')
    w(f'> conversation (the core store{native} and the')
    w('> workspace), because the conversation itself could not write its handoff. It is attributed')
    w('> context, not a message from the human. Quotes of the human are marked as such. Records are')
    w('> copied as they stood at that time: check them live before you act on them.\n')
    if args.present:
        w('## Your body now\n')
        w(f'You run on **{args.to}** now. This holds wherever older text below says otherwise:\n')
        for line in args.present:
            w(f'- {line}')
        w('')
    if args.lacks:
        w('## What this body does not have\n')
        w(f'Tools of the previous body ({conv.get("harness")}) that are not here. Do not plan on them;')
        w('say so when a task needs one:\n')
        for line in args.lacks:
            w(f'- {line}')
        w('')
    w('## Why you are reading this\n')
    if args.to == conv.get('harness'):
        w('This conversation goes on in a new native session, with the same workspace, MCP servers and')
        w(f'standing identity. Reason: {args.reason}')
    else:
        w(f'This conversation moved from harness **{conv.get("harness")}** to **{args.to}**: a new native')
        w(f'session, with the same workspace, MCP servers and standing identity. Reason: {args.reason}')
    w(f'The previous native session ({session.get("native_session") or "unknown"}, core session')
    w(f'{conv.get("session")}) is archived read-only'
      + ('.\n' if not named else ': its full transcript is named under Pointers.\n'))
    if args.leave_out:
        w('Some of what was said here is not carried on, because your person asked so:')
        for a, b in args.leave_out:
            w(f"- from {when(a)} to {when(b) if b else 'this change'}")
        w('\nIt is kept in the record. What is open goes on: the core brings it to you.\n')
    if args.transcript_export:
        w(f'**The whole conversation so far is in `{args.transcript_export}`** (in your workspace): every')
        w('message you were given and every answer, in order, with tool steps condensed. This handoff')
        w('is a summary: when a detail is missing (a decision, a number, a path, what someone asked),')
        w('read that file (search it) before you answer or act, rather than guess.\n')

    seed_file = config['conversation'].get('seed_file')
    if seed_file and pathlib.Path(seed_file).is_file():
        w('## HISTORY: the identity seed of this conversation, as first written\n')
        w(f'> **History, not the present.** Written for the first native session, on {conv.get("harness")}.')
        w('> Who you are and the work it describes still hold. What it says about your harness, model,')
        w('> account, tools, or how messages reach you is how it was then. The present is under')
        w('> "Your body now" above.\n')
        # One written since may quote what is left out: nothing in it says so.
        since = args.leave_out and pathlib.Path(seed_file).stat().st_mtime * 1000 >= min(a for a, _ in args.leave_out)
        text = pathlib.Path(seed_file).read_text(encoding='utf-8') if not since else (
            '[Not given here: it was written after the beginning of what is not carried on.]')
        for title in args.drop_section:
            text = drop_section(text, title, seed_file)
        w(clip(text, args.identity_bytes))
        w('')

    w('## The goal\n')
    if goals:
        g = goals[0]
        paused = g.get('paused_by')
        w(f"Status: **{g.get('status')}**" + (f" (paused by {author(paused)})" if paused else '')
          + f", last changed {when(g.get('updated_at'))} by {author(g.get('updated_by') or {})}.\n")
        w(quote(g.get('objective', '')))
        if g.get('status') == 'paused':
            w('\nA paused goal stays paused: it continues only when the human resumes it.')
        w('')
    else:
        w('No goal is set.\n')

    if args.native_transcript:
        rows = transcript(args.native_transcript)
        checkpoints = [r for r in rows if r.get('type') == 'CHECKPOINT']
        if checkpoints:
            last = checkpoints[-1]
            w(f"## The previous harness's own summary (its latest compaction, {last.get('created_at')})\n")
            w('Written by the previous harness for itself. Paths in it under its private state are')
            w('readable files; tools it names may not exist on this harness. What it says about its own')
            w('harness, model or account is about the previous body.\n')
            w('```text')
            w(clip(last.get('content', ''), args.checkpoint_bytes).replace('```', "'''"))
            w('```\n')
        asks = [r for r in rows if r.get('type') == 'USER_INPUT' and r.get('created_at', '') > (
            checkpoints[-1].get('created_at', '') if checkpoints else '')]
        if asks:
            w('## What reached the previous harness after that summary\n')
            for r in asks[-args.recent:]:
                w(f"- {r.get('created_at')}:\n")
                w(quote(clip(r.get('content', ''), args.item_bytes)))
                w('')

    w('## The last turns, verbatim (from the core store)\n')
    w('Word for word, oldest first: what each turn was given and what this conversation said. Only')
    w('the newest turns that fit are here' + ('.\n' if not named else
      '; the transcript named under Pointers has every one.\n'))
    by_id = {o['id']: o for o in originals}
    blocks = []
    used = 0
    for t in reversed(turns):
        lines = []
        result = ((t.get('state') or {}).get('result') or {}).get('result') or (t.get('state') or {}).get('state')
        lines.append(f"### Turn {t['id']} ({when(t.get('started_at'))}, {result})\n")
        for oid in t.get('originals') or []:
            o = by_id.get(oid)
            if o:
                lines.append(f"**{author(o['author'])}** ({oid}):\n")
                lines.append(quote((o.get('text') or '').strip()))
                lines.append('')
        said = [d for d in deliveries if d.get('turn') == t['id'] and d.get('kind') in ('answer', 'progress')]
        omitted = {d.get('turn') for d in hidden if d.get('kind') in ('answer', 'progress')}
        for d in said:
            label = 'Answer' if d['kind'] == 'answer' else 'Said while working'
            lines.append(f"**{label}** ({d['id']}, {when(d.get('created_at'))}):\n")
            lines.append(quote((d.get('text') or '').strip()))
            lines.append('')
        if t['id'] in omitted:
            lines.append('*(what was said is of a stretch that is not carried on)*\n')
        elif not said:
            lines.append('*(nothing said in this turn)*\n')
        block = '\n'.join(lines)
        size = len(block.encode())
        if blocks and used + size > args.verbatim_bytes:
            break
        blocks.append(block)
        used += size
    for block in reversed(blocks):
        w(block)
    sent_again = set(args.send_again)
    coming = [o for o in originals if o.get('phase', {}).get('phase') in ('queued', 'retained_unsent')
              or o['id'] in sent_again]
    if coming:
        w('## Coming to you as your next turns\n')
        w('The core offers these to this session as turns of their own (what waited for the previous')
        w("harness's quota, what was queued, and what the operator sent again). Answer each there, once;")
        w('they are only named here so you know they come.\n')
        for o in coming:
            first = (o.get('text') or '').strip().splitlines()[:1]
            phase = 'sent again' if o['id'] in sent_again else o['phase'].get('phase')
            w(f"- {o['id']} ({phase}), {author(o['author'])}: {clip(first[0] if first else '', 300)}")
        w('')
    unknown = [o for o in originals if o.get('phase', {}).get('phase') in ('uncertain', 'reconciliation')
               and o['id'] not in sent_again]
    if unknown:
        w('## Of unknown outcome on the previous harness (not sent again)\n')
        w('The previous harness was given these and no outcome was recorded: it may have acted on them.')
        w('They are not given to you again. If one matters now, read it (and what followed) in')
        w(f'{reader} before you act, and never repeat something with effects without checking.\n')
        for o in unknown[-args.recent * 3:]:
            first = (o.get('text') or '').strip().splitlines()[:1]
            w(f"- {o['id']} ({o['phase'].get('phase')}), {author(o['author'])}: {clip(first[0] if first else '', 300)}")
        w('')
    open_requests = [c for c in consultations if (c.get('state') or {}).get('state') not in ('returned', 'expired')]
    recent_requests = sorted(consultations, key=lambda c: number(c['id']))[-args.recent:]
    if open_requests or recent_requests:
        w('## Requests to other conversations\n')
        for c in open_requests:
            w(f"- OPEN {c['id']} to {c.get('to')}: {clip(c.get('question', ''), 400)}")
        for c in recent_requests:
            state = (c.get('state') or {}).get('state')
            w(f"- {c['id']} to {c.get('to')} ({state}), opened {when(c.get('opened_at'))}: "
              f"{clip((c.get('question') or '').splitlines()[0] if c.get('question') else '', 300)}")
        w('')

    w('## The workspace (newest first)\n')
    w(f'`{workspace}`\n')
    files = []
    for path in workspace.rglob('*'):
        try:
            if path.is_file() and '.git' not in path.parts:
                if left(args, path.stat().st_mtime * 1000):
                    continue
                files.append((path.stat().st_mtime, path.stat().st_size, path))
        except OSError:
            pass
    for mtime, size, path in sorted(files, reverse=True)[:args.files]:
        stamp = datetime.datetime.fromtimestamp(mtime, datetime.timezone.utc).strftime('%Y-%m-%d %H:%M')
        w(f'- {path.relative_to(workspace)} ({size} bytes, {stamp} UTC)')
    w('')

    w('## Pointers (read on demand)\n')
    if args.transcript_export:
        w(f'- **The readable transcript of the previous native session: `{args.transcript_export}`.**')
    if args.native_transcript:
        full = pathlib.Path(args.native_transcript)
        w(f'- The archived native transcript, one JSON object per step: `{full}`')
        w('  (fields `step_index`, `type`, `created_at`, `content`; `USER_INPUT` are the turns it was given,')
        w('  `PLANNER_RESPONSE` its answers, `CHECKPOINT` its compaction summaries).')
    w(f"- The core store of this conversation: `{core_dir / 'core.sqlite'}` (read-only; the entry owns it).")
    w(f'- The workspace: `{workspace}`')
    for extra in args.pointer:
        w(f'- {extra}')
    w('')
    return '\n'.join(out) + '\n'


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__.split('\n\n')[0])
    p.add_argument('entry')
    p.add_argument('--to', required=True, help='the harness the conversation moves to')
    p.add_argument('--reason', required=True)
    p.add_argument('--operator', required=True, help='who assembles it (attribution)')
    p.add_argument('--native-transcript')
    p.add_argument('--transcript-export', help='the readable export in the workspace (core_native_transcript.py)')
    p.add_argument('--leave-out', type=stretches, default=[], metavar='FROM-TO,FROM-',
                   help='stretches (ms since 1970) that are not carried on, as its person asked;'
                        ' give the same to `switch-harness` or `renew`')
    p.add_argument('--recent', type=int, default=8)
    p.add_argument('--item-bytes', type=int, default=2500)
    p.add_argument('--identity-bytes', type=int, default=20000)
    p.add_argument('--checkpoint-bytes', type=int, default=60000)
    p.add_argument('--files', type=int, default=40)
    p.add_argument('--verbatim-bytes', type=int, default=100000,
                   help='how many bytes of the newest turns are quoted word for word')
    p.add_argument('--present', action='append', default=[],
                   help='a fact of the body it runs on now (stated at the top)')
    p.add_argument('--lacks', action='append', default=[],
                   help='a tool of the previous body this one does not have')
    p.add_argument('--drop-section', action='append', default=[],
                   help='a section of the identity seed (its ## title, or its start) to leave out for size')
    p.add_argument('--send-again', action='append', default=[],
                   help='an original the switch sends again (named as coming)')
    p.add_argument('--pointer', action='append', default=[], help='another path worth naming')
    p.add_argument('--out', required=True)
    args = p.parse_args(argv)
    text = build(args)
    out = pathlib.Path(args.out)
    fd = os.open(out, os.O_WRONLY | os.O_CREAT | os.O_TRUNC | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, 'w', encoding='utf-8') as f:
        f.write(text)
    os.chmod(out, 0o600)
    print(json.dumps({'out': str(out), 'bytes': len(text.encode())}))
    return 0


if __name__ == '__main__':
    sys.exit(main())
