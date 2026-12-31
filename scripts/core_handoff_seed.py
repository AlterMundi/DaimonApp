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
    finally:
        db.close()
        copy.unlink(missing_ok=True)
        copy.parent.rmdir()

    now = datetime.datetime.now(datetime.timezone.utc).strftime('%Y-%m-%d %H:%M UTC')
    out = []
    w = out.append
    w(f'# {name}: handoff to {args.to}\n')
    w(f'> **Attribution.** Assembled by {args.operator} at {now}, read-only, from the records of this')
    w(f'> conversation (the core store, the native transcript of harness {conv.get("harness")} and the')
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
    if args.in_flight:
        w(pathlib.Path(args.in_flight).read_text(encoding='utf-8').rstrip() + '\n')
    human_section(w, args, config, originals)
    w('## Why you are reading this\n')
    w(f'This conversation moved from harness **{conv.get("harness")}** to **{args.to}**: a new native')
    w(f'session, with the same workspace, MCP servers and standing identity. Reason: {args.reason}')
    w(f'The previous native session ({session.get("native_session") or "unknown"}, core session')
    w(f'{conv.get("session")}) is archived read-only: its full transcript is named under Pointers.\n')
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
        text = pathlib.Path(seed_file).read_text(encoding='utf-8')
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
    w('the newest turns that fit are here; the transcript named under Pointers has every one.\n')
    by_id = {o['id']: o for o in originals}
    quoted_human = human_quoted(args, config, originals)
    blocks = []
    used = 0
    for t in reversed(turns):
        lines = []
        result = ((t.get('state') or {}).get('result') or {}).get('result') or (t.get('state') or {}).get('state')
        lines.append(f"### Turn {t['id']} ({when(t.get('started_at'))}, {result})\n")
        for oid in t.get('originals') or []:
            o = by_id.get(oid)
            if o and oid in quoted_human:
                lines.append(f"**{author(o['author'])}** ({oid}): *{quoted_human[oid]}*\n")
            elif o:
                lines.append(f"**{author(o['author'])}** ({oid}):\n")
                lines.append(quote((o.get('text') or '').strip()))
                lines.append('')
        said = [d for d in deliveries if d.get('turn') == t['id'] and d.get('kind') in ('answer', 'progress')]
        for d in said:
            label = 'Answer' if d['kind'] == 'answer' else 'Said while working'
            lines.append(f"**{label}** ({d['id']}, {when(d.get('created_at'))}):\n")
            lines.append(quote((d.get('text') or '').strip()))
            lines.append('')
        if not said:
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
        w('The core offers these to this session (what waited for the previous harness\'s quota, what')
        w('was queued, and what the operator sent again): the human\'s together in one turn, first;')
        w('each request of another conversation in a turn of its own. Answer each there, once; they')
        w('are only named here so you know they come.\n')
        for o in coming:
            first = (o.get('text') or '').strip().splitlines()[:1]
            phase = 'sent again' if o['id'] in sent_again else o['phase'].get('phase')
            w(f"- {o['id']} ({phase}), {author(o['author'])}: {clip(first[0] if first else '', 300)}")
        w('')
    unknown = [o for o in originals if o.get('phase', {}).get('phase') in ('uncertain', 'reconciliation')
               and o['id'] not in sent_again and not is_human(o, config)]
    if unknown:
        w('## Of unknown outcome on the previous harness (not sent again)\n')
        w('The previous harness was given these and no outcome was recorded: it may have acted on them.')
        w('They are not given to you again. If one matters now, read it (and what followed) in the')
        w('transcript before you act, and never repeat something with effects without checking.\n')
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


def is_human(o, config):
    a = o.get('author') or {}
    return a.get('kind') == 'human' and str(a.get('id')) == str(config.get('human'))


def stamp(ms, offset_hours):
    if not ms:
        return 'time unknown'
    t = datetime.datetime.fromtimestamp(ms / 1000, datetime.timezone.utc)
    local = t + datetime.timedelta(hours=offset_hours)
    return f"{t.strftime('%Y-%m-%d %H:%M:%S')} UTC ({local.strftime('%H:%M')} UTC{offset_hours:+d})"


def human_split(args, config, originals):
    sent_again = set(args.send_again)
    mine = sorted((o for o in originals if is_human(o, config)),
                  key=lambda o: ((o.get('receipts') or {}).get('reception') or 0, o['id']))
    phase = lambda o: (o.get('phase') or {}).get('phase')
    coming = [o for o in mine if phase(o) in ('queued', 'retained_unsent') or o['id'] in sent_again]
    unknown = [o for o in mine if o not in coming
               and phase(o) in ('uncertain', 'reconciliation', 'unanswered', 'accepted')]
    return coming, unknown


def human_quoted(args, config, originals):
    """The human's messages the turns below do not quote again, with where they are: each
    appears once in the seed."""
    coming, unknown = human_split(args, config, originals)
    title = args.human_title or 'the human\'s messages not answered yet'
    out = {o['id']: 'it comes to you in your first turn, word for word (not quoted here)' for o in coming}
    out.update({o['id']: f'quoted under "{title}" (not again here)' for o in unknown})
    return out


def human_section(w, args, config, originals):
    """The human's messages this conversation has not answered: those the core brings in the
    first turn (named with their times, never repeated here), and those the previous harness was
    given with no recorded outcome (quoted here, the only place they appear)."""
    name = args.human_name or f"human {config.get('human')}"
    phase = lambda o: (o.get('phase') or {}).get('phase')
    coming, unknown = human_split(args, config, originals)
    if not coming and not unknown:
        return
    w(f'## {args.human_title or "Messages of " + name + " not answered yet"}\n')
    tz = args.human_utc_offset
    if coming:
        w(f'**They reach you together, as your first turn, in this order, word for word** (the core')
        w(f'brings every queued message of {name} into one turn, oldest first). They are listed here only')
        w('with their times, which the turn does not show; they are not repeated, and nothing replays them')
        w('later. Answer them together, once, in that first turn.\n')
        for o in coming:
            first = (o.get('text') or '').strip().splitlines()[:1]
            w(f"- {stamp((o.get('receipts') or {}).get('reception'), tz)}, {o['id']} ({phase(o)}): "
              f"{clip(first[0] if first else '', 200)}")
        w('')
    if unknown:
        w(f'**Given to the previous harness, with no recorded answer** (it may have seen them and acted;')
        w('they are not sent to you again, and this is the only place they appear). Oldest first, word')
        w('for word. Check in the transcript whether each was answered before you take it up.\n')
        for o in unknown:
            w(f"**{stamp((o.get('receipts') or {}).get('reception'), tz)}**, {o['id']} ({phase(o)}):\n")
            w(quote((o.get('text') or '').strip()))
            w('')
    if args.triage:
        w(pathlib.Path(args.triage).read_text(encoding='utf-8').rstrip() + '\n')


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__.split('\n\n')[0])
    p.add_argument('entry')
    p.add_argument('--to', required=True, help='the harness the conversation moves to')
    p.add_argument('--reason', required=True)
    p.add_argument('--operator', required=True, help='who assembles it (attribution)')
    p.add_argument('--native-transcript')
    p.add_argument('--transcript-export', help='the readable export in the workspace (core_native_transcript.py)')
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
    p.add_argument('--in-flight', help='a Markdown section of the work in flight, placed right after the body')
    p.add_argument('--human-name', help="how the human is named (default: the entry's human id)")
    p.add_argument('--human-title', help="the title of the human's unanswered messages section")
    p.add_argument('--human-utc-offset', type=int, default=0, help="the human's local time offset, in hours")
    p.add_argument('--triage', help='a Markdown section with the triage instruction, after the messages')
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
