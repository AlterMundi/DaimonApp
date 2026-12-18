#!/usr/bin/env python3
"""The Rewrite's v1 acceptance list (#1638) and its release gate.

The list is docs/ecosystem-capability-catalog.md, the capability catalog
under its stable id. Every row has a class; the rows classed keep with gate
core are the v1 list. Each of them names the executable scenarios that show
it on the new core as `path::case`, or says what is still open. The case is
the name its runner gives it when it passes, or a part of it; for a Rust test,
its function's name. In a suite that names its cases per route (ROUTED), a
case that names a route is that route's; one that names none, as `J11 `,
must pass on every route the suite requires, unless SKIPS says why not.

  python3 -B scripts/v1_acceptance.py [--summary]
      the catalog alone: every table line well formed, every named file
      present and the case written in it.
  python3 -B scripts/v1_acceptance.py --ran RAN... [--not-run SUITE,...]
      and every named case passed in this run: RAN are the files of
      scripts/v1_ran.py, written from the runners' own output. --not-run
      names suites whose job did not run (skipped by the path filter).
"""
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
CATALOG = ROOT / 'docs' / 'ecosystem-capability-catalog.md'
CLASSES = {'keep', 'drop', 'transition', 'doubt', 'next-stage', 'out-of-scope'}
BASES = {'N', 'R', 'P'}
GATES = {'core', 'ecosystem'}
# The harnesses of v1 (Nicolás, 2026-12-17): their routes run every scenario.
V1_ROUTES = ('claude-agent-sdk', 'codex', 'acp-antigravity', 'acp-muse')
# Suites whose runner names each case with its route, and the routes a case
# named without one must pass on: the v1 routes, the Claude one for the
# Claude-only suites.
ROUTED = {'journeys': V1_ROUTES, 'conformance': V1_ROUTES,
          'claude_checks': ('claude-agent-sdk',), 'pool_checks': ('claude-agent-sdk',)}
# Capability-specific skips, (suite, case) -> {route: why}: the conformance
# suite skips a case whose capability the route's profile does not declare.
NO_NATIVE_GOAL = 'its profile declares no native goal'
SKIPS = {
    ('conformance', 'goal_continues_while_progressing'): {'acp-antigravity': NO_NATIVE_GOAL, 'acp-muse': NO_NATIVE_GOAL},
    ('conformance', 'goal_pauses_on_empty_continuations'): {'acp-antigravity': NO_NATIVE_GOAL, 'acp-muse': NO_NATIVE_GOAL},
    ('conformance', 'goal_pauses_on_repetition_and_stays_open'): {'acp-antigravity': NO_NATIVE_GOAL, 'acp-muse': NO_NATIVE_GOAL},
    ('conformance', 'steer_offered_for_every_input_kind'): {'acp-antigravity': 'its profile declares no steer it incorporates'},
}
REF = re.compile(r'`([^`]+?)::([^`]+)`')
HEADER = '| id | scenario (Given / When / Then) | owner | class | basis | gate | scenarios | open |'
RULE = '|---|---|---|---|---|---|---|---|'


def rows(text):
    """The catalog's table rows as (line, cells); a line that starts a table
    cell but is not a well formed row is an error, never skipped."""
    out, errors = [], []
    for n, line in enumerate(text.splitlines(), 1):
        # Indented, it is still a table line: checked as written, so it fails.
        if not line.lstrip().startswith('|') or line in (HEADER, RULE):
            continue
        if not (line.startswith('| ') and line.endswith(' |')):
            errors.append(f'{CATALOG.name}:{n}: malformed table line')
            continue
        cells = [c.strip() for c in line[2:-2].split(' | ')]
        if len(cells) != 8:
            errors.append(f'{CATALOG.name}:{n}: {len(cells)} cells, want 8')
            continue
        out.append((n, cells))
    return out, errors


def suite(path):
    """The suite a scenario's file belongs to, as scripts/v1_ran.py names it."""
    if path == 'tests/adapter_conformance/src/cases.rs':
        return 'conformance'
    return 'cargo' if path.endswith('.rs') else pathlib.Path(path).stem


def routes_of(case, known):
    """The routes a case's name names, as whole words."""
    return {w.rstrip(':') for w in case.split()} & known


def missing(ran, path, case, known):
    """What of a named case did not pass: [''] for the case, or the routes it
    did not pass on; [] when it passed."""
    s, got = suite(path), ran.get(suite(path), ())
    if s == 'cargo':
        return [] if any(c.rsplit('::', 1)[-1] == case for c in got) else ['']

    def match(c):
        # A conformance record is `route case`: the case is matched whole.
        return c.split(' ', 1)[-1] == case if s == 'conformance' else case in c
    if s not in ROUTED or routes_of(case, known):
        return [] if any(match(c) for c in got) else ['']
    skipped = SKIPS.get((s, case), {})
    return [r for r in ROUTED[s] if r not in skipped
            and not any(match(c) and r in routes_of(c, known) for c in got)]


def check(ran=None, not_run=(), text=None):
    errors, seen, counts, v1 = [], set(), {}, {'covered': 0, 'open': 0}
    table, errors = rows(CATALOG.read_text() if text is None else text)
    sys.path.insert(0, str(ROOT / 'tests' / 'core_routes'))
    from routes import ROUTES  # noqa: E402 - the routes the suites run
    known = set(ROUTES)
    files = {}
    for n, (rid, _scenario, _owner, cls, basis, gate, scenarios, still_open) in table:
        where = f'{CATALOG.name}:{n}'
        if not rid or rid in seen:
            errors.append(f'{where}: id {rid!r} empty or repeated')
        seen.add(rid)
        if cls not in CLASSES or basis not in BASES or gate not in GATES:
            errors.append(f'{where}: {rid}: class {cls!r}, basis {basis!r} or gate {gate!r} unknown')
        counts[cls] = counts.get(cls, 0) + 1
        refs = [(p, c.replace('\\|', '|')) for p, c in REF.findall(scenarios)]
        if scenarios not in ('', '—') and not refs:
            errors.append(f'{where}: {rid}: scenarios cell has no `path::case`')
        for path, case in refs:
            p = ROOT / path
            if not p.is_file():
                errors.append(f'{where}: {rid}: {path} does not exist')
                continue
            text = files.setdefault(path, p.read_text())
            # journeys.py names its cases per route (f'J11 {r}'): this run's names are checked with --ran.
            written = case.strip() in text or case.strip().replace("'", "\\'") in text
            if not written and suite(path) != 'journeys':
                errors.append(f'{where}: {rid}: {case!r} not written in {path}')
            for route in missing(ran, path, case, known) if ran is not None and suite(path) not in not_run else ():
                on = f' on {route}' if route else ''
                errors.append(f'{where}: {rid}: {case!r} of {path} did not pass{on} in this run')
        if cls == 'keep' and gate == 'core':
            v1['covered'] += bool(refs)
            if still_open not in ('', '—'):
                v1['open'] += 1
            elif not refs:
                errors.append(f'{where}: {rid}: a v1 row needs scenarios or what is open')
    errors += [f'route {r} of a v1 harness is missing from tests/core_routes/routes.py' for r in V1_ROUTES if r not in ROUTES]
    return errors, counts, v1


def load(paths):
    ran = {}
    for p in paths:
        for line in pathlib.Path(p).read_text(encoding='utf-8').splitlines():
            s, _, case = line.partition('\t')
            ran.setdefault(s, set()).add(case)
    return ran


def main():
    args = sys.argv[1:]
    not_run = set()
    if '--not-run' in args:
        i = args.index('--not-run')
        not_run = {s for s in args[i + 1].split(',') if s}
        del args[i:i + 2]
    ran = None
    if '--ran' in args:
        i = args.index('--ran')
        ran = load(a for a in args[i + 1:] if not a.startswith('--'))
    errors, counts, v1 = check(ran, not_run)
    for e in errors:
        print(e)
    if '--summary' in args:
        print('classes:', ', '.join(f'{k} {v}' for k, v in sorted(counts.items())))
        print(f"v1 (keep, core): {v1['covered']} with scenarios, {v1['open']} with something open")
    sys.exit(1 if errors else 0)


if __name__ == '__main__':
    main()
