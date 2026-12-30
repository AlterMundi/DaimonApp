#!/usr/bin/env python3
"""Export, read-only, an archived native session's transcript into a readable
Markdown file in the conversation's own workspace, so the harness it moved to
(`daimon-entry switch-harness`) can read it when a detail is missing.

Sources (the format is told from the lines):
- the JSONL transcript the Antigravity SDK adapter keeps for a native session
  (`<brain>/<native>/.system_generated/logs/transcript_full.jsonl`), one
  object per step: `step_index`, `source`, `type`, `status`, `created_at`,
  `content`;
- a Codex rollout (`~/.codex/sessions/YYYY/MM/DD/rollout-*-<thread>.jsonl`):
  its user and assistant messages are the turn inputs and answers, its tool
  calls and developer messages the condensed steps (reasoning is left out);
- a Claude Code transcript (`<config>/projects/<cwd>/<session>.jsonl`): the text
  of its user and assistant messages the same way, its tool calls and results,
  what Claude Code adds by itself (`isMeta`) and the summary of a compaction the
  condensed steps. What its subagents said (`isSidechain`) and its thinking are
  left out.

In the export, in order:
- every `USER_INPUT` (what the session was given: a person's message, another
  conversation's request, a seed) in full, as `### Turn input N`;
- every `PLANNER_RESPONSE` (what the model said) in full, as `### Answer N`;
- every other step (tools, system messages, compaction checkpoints) condensed
  to one line: its type and the first line of what it did.

`export SOURCE OUT` writes OUT with mode 0600 (refusing a symlink) and prints
the counts. `verify SOURCE OUT` checks, from both files, that the turn inputs
and answers are as many in the export as in the source and that the first and
last of each match the source word for word; exit 0 when they do. `last SOURCE`
prints, as JSON, the last complete answers of a Claude Code transcript or of a Codex
rollout, bounded: only messages that the source says ended a turn.
"""
import json
import os
import pathlib
import sys

KEPT = {'USER_INPUT': 'Turn input', 'PLANNER_RESPONSE': 'Answer'}
QUOTED, QUOTED_BYTES = 6, 12 * 1024  # of the last answers: how many, and together
FENCE = '`````'


def codex_step(i, r):
    """A Codex rollout line as a step, or None when it is not one."""
    p = r.get('payload') or {}
    if r.get('type') != 'response_item':
        return None
    kind = p.get('type')
    if kind == 'message':
        text = '\n'.join(c.get('text', '') for c in p.get('content') or [] if isinstance(c, dict))
        role = p.get('role')
        step_type = {'user': 'USER_INPUT', 'assistant': 'PLANNER_RESPONSE'}.get(role, 'SYSTEM_MESSAGE')
        return {'step_index': i, 'type': step_type, 'status': role, 'created_at': r.get('timestamp'), 'content': text}
    if kind in ('custom_tool_call', 'function_call', 'local_shell_call', 'web_search_call'):
        detail = p.get('input') or p.get('arguments') or json.dumps(p.get('action') or {})
        return {'step_index': i, 'type': 'TOOL ' + str(p.get('name') or kind), 'status': p.get('status') or 'call',
                'created_at': r.get('timestamp'), 'content': str(detail)}
    if kind in ('custom_tool_call_output', 'function_call_output'):
        out = p.get('output')
        return {'step_index': i, 'type': 'TOOL OUTPUT', 'status': 'done', 'created_at': r.get('timestamp'),
                'content': out if isinstance(out, str) else json.dumps(out)}
    return None


def claude_steps(i, r):
    """The steps of a Claude Code line: a message has several parts."""
    message = r.get('message') or {}
    if r.get('type') not in ('user', 'assistant') or r.get('isSidechain'):
        return
    parts, role = message.get('content') or [], r['type']
    for part in [{'type': 'text', 'text': parts}] if isinstance(parts, str) else parts:
        step = {'step_index': i, 'status': role, 'created_at': r.get('timestamp')}
        if part.get('type') == 'text':
            own = r.get('isMeta') or r.get('isCompactSummary')
            kind = 'SYSTEM_MESSAGE' if own else 'USER_INPUT' if role == 'user' else 'PLANNER_RESPONSE'
            yield {**step, 'type': kind, 'content': part.get('text') or ''}
        elif part.get('type') == 'tool_use':
            yield {**step, 'type': 'TOOL ' + str(part.get('name')), 'content': json.dumps(part.get('input'), ensure_ascii=False)}
        elif part.get('type') == 'tool_result':
            out = part.get('content')
            yield {**step, 'type': 'TOOL OUTPUT', 'content': out if isinstance(out, str) else json.dumps(out, ensure_ascii=False)}
        elif part.get('type') not in ('thinking', 'redacted_thinking'):  # an image, a document: that it was there
            yield {**step, 'type': str(part.get('type')).upper(), 'content': ''}


def read(source):
    rows = []
    with open(source, encoding='utf-8') as f:
        for line in f:
            line = line.strip()
            if line:
                rows.append(json.loads(line))
    return rows


def steps(source):
    rows = read(source)
    if any('payload' in r for r in rows[:5]):
        found = (codex_step(i, r) for i, r in enumerate(rows))
        return [s for s in found if s]
    if any('sessionId' in r for r in rows[:5]):
        return [s for i, r in enumerate(rows) for s in claude_steps(i, r)]
    return sorted(rows, key=lambda r: r.get('step_index', 0))


def condensed(step):
    """One line of a tool or system step: its first line that says something."""
    for line in (step.get('content') or '').splitlines():
        line = line.strip()
        if line and not line.startswith(('Created At:', 'Completed At:')):
            return line[:200] + ('...' if len(line) > 200 else '')
    return ''


def export(source, out):
    rows = steps(source)
    counts = {kind: 0 for kind in KEPT}
    tools = 0
    lines = [
        '# Archived native transcript',
        '',
        f'Exported read-only from `{source}`. Turn inputs and answers are complete and in order; tool',
        'and system steps are condensed to one line each (the source has them in full). Each block',
        'is fenced with five backticks; its text is quoted as it was.',
        '',
    ]
    if rows:
        lines += [f"Steps {rows[0].get('step_index')} to {rows[-1].get('step_index')}, "
                  f"{rows[0].get('created_at')} to {rows[-1].get('created_at')}.", '']
    for r in rows:
        kind = r.get('type')
        if kind in KEPT:
            counts[kind] += 1
            lines += [f"### {KEPT[kind]} {counts[kind]} (step {r.get('step_index')}, {r.get('created_at')})", '',
                      FENCE, (r.get('content') or '').replace(FENCE, "'''''"), FENCE, '']
        else:
            tools += 1
            lines.append(f"- step {r.get('step_index')} {kind} ({r.get('status')}): {condensed(r)}")
            lines.append('')
    text = '\n'.join(lines) + '\n'
    fd = os.open(out, os.O_WRONLY | os.O_CREAT | os.O_TRUNC | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, 'w', encoding='utf-8') as f:
        f.write(text)
    os.chmod(out, 0o600)
    last = next((r for r in reversed(rows) if r.get('type') in KEPT), None)
    return {'out': str(out), 'bytes': len(text.encode()), 'turn_inputs': counts['USER_INPUT'],
            'answers': counts['PLANNER_RESPONSE'], 'condensed_steps': tools,
            'last': last and {'at': last.get('created_at'), 'kind': 'message' if last['type'] == 'USER_INPUT' else 'answer'}}


def blocks(out):
    """The kept blocks of an export, by kind, in order."""
    found = {kind: [] for kind in KEPT}
    names = {v: k for k, v in KEPT.items()}
    lines = pathlib.Path(out).read_text(encoding='utf-8').split('\n')
    i = 0
    while i < len(lines):
        head = lines[i]
        if head.startswith('### '):
            label = head[4:].split(' (step')[0].rsplit(' ', 1)[0]
            if label in names and i + 2 < len(lines) and lines[i + 2] == FENCE:
                j = i + 3
                while lines[j] != FENCE:
                    j += 1
                found[names[label]].append('\n'.join(lines[i + 3:j]))
                i = j
        i += 1
    return found


def verify(source, out):
    rows = steps(source)
    got = blocks(out)
    report, ok = {}, True
    for kind in KEPT:
        want = [(r.get('content') or '').replace(FENCE, "'''''") for r in rows if r.get('type') == kind]
        have = got[kind]
        same = len(want) == len(have) and (not want or (want[0] == have[0] and want[-1] == have[-1]))
        ok &= same
        report[kind] = {'source': len(want), 'export': len(have), 'first_and_last_match': same}
    mode = os.stat(out).st_mode & 0o777
    ok &= mode == 0o600
    report['mode'] = oct(mode)
    report['ok'] = ok
    return report


def is_answer(r):
    """Whether a Claude Code row says of itself all that makes it a complete answer: of the conversation itself, by a model that it names, the end of
    a turn, and with no mark of an error. The same yes or no as CompleteReplies (adapters/claude/console-worker.py), except that a row that names no
    model is a no: move_topic_test.py runs the cases of that one through this one."""
    message = r.get('message') or {}
    model = message.get('model')
    return (r.get('type') == 'assistant' and not any(r.get(k) for k in ('isSidechain', 'isMeta', 'isCompactSummary'))
            and isinstance(model, str) and model.strip() not in ('', '<synthetic>')  # Claude Code signs what it writes itself with that
            and message.get('stop_reason') == 'end_turn' and not r.get('error') and not r.get('isApiErrorMessage'))


def finals(rows):
    """[(when, text)] of the complete answers, in order: only what the source affirms. The rows of one message are one, joined as the harness joins its parts."""
    if any('payload' in r for r in rows[:5]):
        return [(r.get('timestamp'), ''.join(c.get('text') or '' for c in p.get('content') or [] if isinstance(c, dict)))
                for r in rows if r.get('type') == 'response_item' and (p := r.get('payload') or {}).get('type') == 'message'
                and p.get('role') == 'assistant' and p.get('phase') == 'final_answer']
    said, seen = {}, set()
    for i, r in enumerate(rows):
        if not is_answer(r) or r.get('uuid', i) in seen:
            continue
        seen.add(r.get('uuid', i))
        parts = r['message'].get('content') or []
        text = parts if isinstance(parts, str) else ''.join(p.get('text') or '' for p in parts if isinstance(p, dict) and p.get('type') == 'text')
        _, before = said.get(key := r['message'].get('id') or i, (None, ''))
        said[key] = (r.get('timestamp'), before + text)
    return list(said.values())


def last(source):
    """The last complete answers, the newest last: QUOTED at most and QUOTED_BYTES together, the newest always, with its middle left out if it is longer."""
    said, room = [], QUOTED_BYTES
    for at, text in reversed(finals(read(source))):
        # A character that no text file of an entry may have, and half of a pair, are told as unknown ones.
        whole = text.strip().replace('\0', '\ufffd').encode('utf-8', 'replace')
        if not whole:
            continue
        if len(whole) > room:
            if said:
                break
            whole = b'\n[... the middle is only in the file ...]\n'.join(part.decode(errors='ignore').encode() for part in (whole[:room // 2], whole[-(room // 2):]))
        room -= len(whole)
        said.insert(0, {'at': at, 'text': whole.decode()})
        if len(said) == QUOTED or room <= 0:
            break
    return said


def main(argv):
    if len(argv) != 3 and argv[:1] != ['last'] or len(argv) < 2 or argv[0] not in ('export', 'verify', 'last'):
        print(__doc__.split('\n\n')[0], file=sys.stderr)
        print('usage: core_native_transcript.py export|verify SOURCE.jsonl OUT.md | last SOURCE.jsonl', file=sys.stderr)
        return 2
    command, source, *out = argv
    if command == 'last':
        print(json.dumps(last(source)))
        return 0
    [out] = out
    if command == 'export':
        print(json.dumps(export(source, out)))
        return 0
    report = verify(source, out)
    print(json.dumps(report))
    return 0 if report['ok'] else 1


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))
