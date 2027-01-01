#!/usr/bin/env python3
"""The Rewrite's v1 acceptance list (#1638) and its release gate.

The list is docs/ecosystem-capability-catalog.md, the capability catalog
under its stable id. Every row has a class; the rows classed keep with gate
core are the v1 list. Each of them says, per surface where somebody meets the
capability, which scenario shows it on the production entry (daimon-entry) as
`path::case`, or that none does; what is still open; and the resulting status.
A row is `shown` only when every surface has its production scenario and
nothing is open. A scenario on the test entry, an adapter or a library is
kept in its own column and never counts as shown.

The case is the whole name its runner gives it when it passes, never a part of
it; for a Rust test, its function's name. In a suite that names its cases per
route (ROUTED), a case that names a route is that route's. A test scenario may
name none, as `J11` for `J11 codex`: it must pass on every route the suite
requires, unless SKIPS says why not.

  python3 -B scripts/v1_acceptance.py [--summary] [--base-ref REF]
      the catalog alone: every table line well formed, every named file
      present and the case written in it, each status the one its cells give.
      With --base-ref, also compared with that revision's catalog (compare()).
  python3 -B scripts/v1_acceptance.py --ran RAN... [--without-text] [--record OUT]
      and every named case passed in this run: RAN are the files of
      scripts/v1_ran.py, written from the runners' own output. With
      --without-text, the suites of the jobs that only a change to `text`
      runs are not asked for: text_suites() reads them from the workflow.
      --record writes this commit's acceptance record, only when nothing was
      skipped and nothing failed.
  python3 -B scripts/v1_acceptance.py --release COMMIT [--bin DIR]
      fetches (gh) the record of that commit's run on master and fails unless
      the whole run passed, there or on that same merge in its pull request
      (`tested_in`): no record, no release. With --bin, the core's
      binaries in DIR must have been built from that commit, unchanged.
"""
import ast
import hashlib
import json
import pathlib
import re
import subprocess
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
CATALOG = ROOT / 'docs' / 'ecosystem-capability-catalog.md'
WORKFLOW = ROOT / '.github' / 'workflows' / 'ci.yml'
# The whole condition of a job that runs only when a change touches `text`.
TEXT_JOB = "    if: needs.scope.outputs.text == 'true'"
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
HEADER = ('| id | scenario (Given / When / Then) | owner | class | basis | gate | test scenarios (do not count) | open '
          '| production | status | used | set | decision |')
WIDTH = 13
RULE = '|' + '---|' * WIDTH
# The catalog before the gate (#1638): eight cells, no status. Only a base
# revision may still have it.
OLD_HEADER = '| id | scenario (Given / When / Then) | owner | class | basis | gate | scenarios | open |'
OLD_RULE = '|---|---|---|---|---|---|---|---|'
EMPTY = ('', '—')
# Where somebody meets a capability: the person's surfaces, the daimon itself
# (its tools and its prompt), the owner on the host, and peers.
SURFACES = ('telegram', 'web', 'miniapp', 'voice', 'daimon', 'owner', 'matrix')
# `always`: every topic relies on it. `none`: nothing a topic's move takes
# away. The rest are measured by scripts/topic_acceptance.py.
USED = re.compile(r'(always|none|[a-z]+(:[a-z_]+)?(\+[a-z]+(:[a-z_]+)?)*)')
SETTING = re.compile(r'[a-z_]+([.:][a-z_-]+)?')
STATEMENT = re.compile(r'Given \S.*\bthen \S.*')
# A human decision about one row: its date, where it is written, and what the
# catalog may lose by it. A topic's move without a row is not one: that word is
# given at the move (`topic_acceptance.py --word`). One citation decides one row; a word given in bulk decides none. A
# numbered answer, `telegram:QUESTION/ANSWER#N`, is one word: the item N of the person's message ANSWER, to the item N of
# the daimon's message QUESTION, which names the row (the script of a move reads both; here only the form is checked). What
# the person wrote in DaimonApp has no number there: `daimonapp:UUID` is the id of that message. A message has one way to
# be written: a number with no leading zero (as acceptance.rs), an id in lower case.
DECISION = re.compile(r'[0-9]{4}-[0-9]{2}-[0-9]{2} '
                      r'(telegram:[1-9][0-9]*(?:/[1-9][0-9]*#[1-9][0-9]*)?|daimonapp:[0-9a-f]{8}-[0-9a-f]{4}-[1-8][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}|https://github\.com/[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+/(?:issues|pull)/[1-9][0-9]*'
                      r'#(?:issuecomment-|discussion_r)[1-9][0-9]*)'
                      r' ((?:class|missing|scenario|open|surface|used|set)(?:, (?:class|missing|scenario|open|surface|used|set))*)')
RECORD = 'daimon-acceptance-record/1'


class Row:
    """One catalog row. `production` is {surface: [(path, case)]}, an empty
    list for a surface with no scenario yet."""

    def __init__(self, line, cells):
        self.line, self.legacy = line, len(cells) == 8
        cells = cells + ['—'] * (WIDTH - len(cells))
        (self.id, self.scenario, self.owner, self.cls, self.basis, self.gate, tests, self.open,
         production, self.status, used, settings, self.decision) = cells
        self.tests_cell, self.tests = tests, refs(tests)
        self.production, self.malformed = {}, []
        for part in production.split('<br>') if production not in EMPTY else ():
            surface, _, proof = part.partition(': ')
            named = refs(proof)
            if surface not in SURFACES or (proof != 'missing' and (len(named) != 1 or not proof.endswith('`') or proof[0] != '`')):
                self.malformed.append(part)
            elif surface in self.production and not (self.production[surface] and named):
                self.malformed.append(part)
            else:
                self.production.setdefault(surface, []).extend(named)
        self.used, self.settings = split(used), split(settings)

    @property
    def v1(self):
        return self.cls == 'keep' and self.gate == 'core'

    @property
    def shown(self):
        """What the cells say, whatever the status cell says."""
        return bool(self.production) and all(self.production.values()) and self.open in EMPTY

    def refs(self):
        return self.tests + [r for named in self.production.values() for r in named]

    def allows(self):
        """What the row's decision allows, () when it has none."""
        m = DECISION.fullmatch(self.decision)
        return tuple(m[2].split(', ')) if m else ()

    def cites(self):
        """The message its decision cites, None when it has none."""
        m = DECISION.fullmatch(self.decision)
        return citation(m[1]) if m else None


def refs(cell):
    return [(p, c.replace('\\|', '|')) for p, c in REF.findall(cell)]


def split(cell):
    return [] if cell in EMPTY else [x.strip() for x in cell.split(',')]


def rows(text):
    """The catalog's table rows; a line that starts a table cell but is not a
    well formed row is an error, never skipped."""
    out, errors = [], []
    old = OLD_HEADER in text.splitlines()
    for n, line in enumerate(text.splitlines(), 1):
        # Indented, it is still a table line: checked as written, so it fails.
        if not line.lstrip().startswith('|') or line in ((OLD_HEADER, OLD_RULE) if old else (HEADER, RULE)):
            continue
        if not (line.startswith('| ') and line.endswith(' |')):
            errors.append(f'{CATALOG.name}:{n}: malformed table line')
            continue
        cells = [c.strip() for c in line[2:-2].split(' | ')]
        # A row outside the v1 list may leave the last five cells out.
        if len(cells) != 8 and (old or len(cells) != WIDTH):
            errors.append(f'{CATALOG.name}:{n}: {len(cells)} cells, want {8 if old else f"{WIDTH}, or 8 outside the v1 list"}')
            continue
        out.append(Row(n, cells))
    return out, errors


def suite(path):
    """The suite a scenario's file belongs to, as scripts/v1_ran.py names it."""
    if path == 'tests/adapter_conformance/src/cases.rs':
        return 'conformance'
    return 'cargo' if path.endswith('.rs') else pathlib.Path(path).stem


def routes_of(case, known):
    """The routes a case's name names, as whole words."""
    return {w.rstrip(':') for w in case.split()} & known


def literals(path, source):
    """The names a suite can give its cases: its whole string literals, those
    with a part filled in as patterns; its functions, for Rust and unittest; the
    `name: "..."` of the conformance suite."""
    if path.endswith('.rs'):
        return set(re.findall(r'\bname: "([^"]+)"' if suite(path) == 'conformance' else r'\bfn (\w+)', source)), []
    whole, patterns = set(), []
    for node in ast.walk(ast.parse(source)):
        if isinstance(node, ast.Constant) and isinstance(node.value, str):
            whole.add(node.value)
        elif isinstance(node, ast.FunctionDef):
            whole.add(node.name)
        elif isinstance(node, ast.JoinedStr):
            fixed = [v.value if isinstance(v, ast.Constant) else None for v in node.values]
            if len(''.join(f or '' for f in fixed).strip()) > 1:
                patterns.append(re.compile(''.join('(.+)' if f is None else re.escape(f) for f in fixed)))
    return whole, patterns


def written(path, case, names):
    """Whether a suite gives a case this whole name (`J11` for a family of a
    routed one). `names` caches each suite's literals."""
    if path not in names:
        p = ROOT / path
        names[path] = literals(path, p.read_text()) if p.is_file() else (set(), [])
    whole, patterns = names[path]
    if not identifies(case):
        return False
    if suite(path) in ROUTED:
        if any(p.pattern.startswith(re.escape(case) + r'\ ') for p in patterns):
            return True
        # These print the route before the name.
        route, _, rest = case.partition(' ')
        if suite(path) != 'journeys' and any(route in routes for routes in ROUTED.values()):
            case = rest

    def filled(p):
        """What fills a part is a word, or a name written in the suite."""
        m = p.fullmatch(case)
        return m and all(g in whole or re.fullmatch(r'[\w-]+', g) for g in m.groups())
    return case in whole or any(filled(p) for p in patterns)


def identifies(case):
    """A name somebody can look up: written whole, and with a word in it."""
    return case == case.strip() and re.search(r'\w\w', case) is not None


def missing(ran, path, case, known, whole=False):
    """What of a named case did not pass: [''] for the case, or the routes it
    did not pass on; [] when it passed. `whole`: no family of cases counts."""
    s, got = suite(path), ran.get(suite(path), ())
    if not identifies(case):
        return ['']
    if s == 'cargo':
        return [] if any(c.rsplit('::', 1)[-1] == case for c in got) else ['']
    if whole or s not in ROUTED or routes_of(case, known):
        return [] if case in got else ['']

    def match(c):
        # journeys.py gives `J11 route` for the family J11, the others `route case`.
        return c.startswith(case + ' ') if s == 'journeys' else c.split(' ', 1)[-1] == case
    skipped = SKIPS.get((s, case), {})
    return [r for r in ROUTED[s] if r not in skipped
            and not any(match(c) and r in routes_of(c, known) for c in got)]


def on_production(path, case, sources):
    """Whether a scenario runs the production entry, read from its suite: a
    journey that starts daimon-entry (itself, through a rig of its folder, or
    named so by CI) and never the test entry. In journeys.py, per case."""
    if not path.startswith('tests/core_') or not path.endswith('.py'):
        return False

    def source(p):
        if p not in sources:
            sources[p] = (ROOT / p).read_text() if (ROOT / p).is_file() else ''
        return sources[p]
    def starts(code, folder):
        """Whether this code starts daimon-entry, itself or through a journey's rig."""
        seen, todo = set(), [code]
        while todo:
            code = todo.pop()
            if re.search(r"""['"]daimon-entry['"]""", code):
                return True
            for m in set(re.findall(r'^\s*from (j\w+) import', code, re.M)) - seen:
                seen.add(m)
                todo.append(source(f'{folder}/{m}.py'))
        return False
    text = source(path)
    if path.startswith('tests/core_routes/'):
        # The case's function, and what it calls in its own file.
        name = re.escape(case.split(': ', 1)[-1] if suite(path) == 'journeys' else case).replace("'", r"\\?'")
        m = re.search(rf"{name}[^\n]*?['\"],\s*(?:lambda[^:]*: )?(\w+)\b", text)
        defs = {d[1]: d[0] for d in re.finditer(r'^(?:def|class) (\w+).*?(?=^\S|\Z)', text, re.M | re.S)}
        seen, todo = set(), [m[1]] if m else []
        while todo:
            if (d := todo.pop()) not in seen and d in defs:
                seen.add(d)
                todo += re.findall(r'\b(\w+)\(', defs[d])
        bodies = ''.join(defs[d] for d in seen)
        return not re.search(r'\bEntry\(', bodies) and starts(bodies, 'tests/core_journeys')
    if re.search(r'^from harness import [^\n]*\bEntry\b|\bharness\.Entry\b', text, re.M):
        return False
    if starts(text, path.rsplit('/', 1)[0]):
        return True
    return f'{path} target/debug/daimon-entry ' in source('.github/workflows/ci.yml')


def text_suites(workflow):
    """The suites this workflow records only in jobs that a change to `text`
    runs (TEXT_JOB). A suite another job records too is always asked for."""
    conditioned, always = set(), set()
    for job in re.split(r'(?m)^  (?=[\w-]+:$)', workflow.split('\njobs:\n', 1)[1]):
        suites = re.findall(r'(?m)^[^#\n]*scripts/v1_ran\.py "[^"]+" (\w+)', job)
        (conditioned if TEXT_JOB in job.splitlines() else always).update(suites)
    return conditioned - always


def check(ran=None, not_run=(), text=None):
    counts, v1 = {}, {'shown': 0, 'missing': 0}
    table, errors = rows(CATALOG.read_text() if text is None else text)
    sys.path.insert(0, str(ROOT / 'tests' / 'core_routes'))
    from routes import ALL_ROUTES as ROUTES  # noqa: E402 - the routes the suites run
    known, seen, files, names, cited = set(ROUTES), set(), {}, {}, {}
    for r in table:
        def fail(what, r=r):
            errors.append(f'{CATALOG.name}:{r.line}: {r.id}: {what}')
        if not r.id or r.id in seen:
            fail(f'id {r.id!r} empty or repeated')
        seen.add(r.id)
        if r.cls not in CLASSES or r.basis not in BASES or r.gate not in GATES:
            fail(f'class {r.cls!r}, basis {r.basis!r} or gate {r.gate!r} unknown')
        counts[r.cls] = counts.get(r.cls, 0) + 1
        if r.tests_cell not in EMPTY and not r.tests:
            fail('test scenarios cell has no `path::case`')
        for path, case in r.refs():
            p = ROOT / path
            if not p.is_file():
                fail(f'{path} does not exist')
                continue
            if not written(path, case, names):
                fail(f'{case!r} is not the whole name of a case of {path}')
            whole = any((path, case) in named for named in r.production.values())
            if whole and suite(path) in ROUTED and not routes_of(case, known):
                fail(f'{case!r} of {path} names no route: a production scenario is one case')
            for route in missing(ran, path, case, known, whole) if ran is not None and suite(path) not in not_run else ():
                fail(f'{case!r} of {path} did not pass{f" on {route}" if route else ""} in this run')
        if r.decision not in EMPTY:
            m = DECISION.fullmatch(r.decision)
            if not m:
                fail(f'decision {r.decision!r}: want `YYYY-MM-DD CITATION WHAT`, CITATION telegram:MESSAGE, telegram:QUESTION/ANSWER#N, daimonapp:UUID or a GitHub comment link, '
                     'WHAT of class, missing, scenario, open, surface, used, set')
            elif by := spent(citation(m[1]), cited):
                fail(f'its citation already decides {cited[by]}: one word decides one row')
            else:
                cited[citation(m[1])] = r.id
        if not r.v1:
            continue
        if r.legacy:
            fail(f'a v1 row needs its {WIDTH} cells')
            continue
        if not STATEMENT.fullmatch(r.scenario):
            fail('its scenario does not say `Given ..., when ..., then ...`')
        for part in r.malformed:
            fail(f'production cell {part!r}: want `SURFACE: missing` or one `path::case` per SURFACE line, SURFACE of {", ".join(SURFACES)}')
        if not r.production and not r.malformed:
            fail('a v1 row names at least one surface')
        for path, case in (x for named in r.production.values() for x in named):
            if not on_production(path, case, files):
                fail(f'{case!r} of {path} does not run on the production entry: it is a test scenario')
        for path, case in r.tests:
            if on_production(path, case, files):
                fail(f'{case!r} of {path} runs on the production entry: name it in the production cell, with its surface')
        if not r.used or not all(USED.fullmatch(u) for u in r.used) or len(r.used) > 1 and {'always', 'none'} & set(r.used):
            fail(f'used {", ".join(r.used)!r}: want always, none, or the evidence of its use')
        if not all(SETTING.fullmatch(s) for s in r.settings):
            fail(f'set {", ".join(r.settings)!r} is not a list of entry settings')
        want = 'shown' if r.shown else 'missing'
        if r.status != want:
            fail(f'status {r.status!r}, but its scenarios and open part make it {want}')
        v1[want] += 1
    errors += [f'route {r} of a v1 harness is missing from tests/core_routes/routes.py' for r in V1_ROUTES if r not in ROUTES]
    return errors, counts, v1


def citation(text):
    """What a citation cites, however its link is written: one message, or one
    comment (its number is GitHub's own, the same under issues and pull), or one
    numbered answer (`telegram:ANSWER#N`, whatever the question it names)."""
    if text.startswith('daimonapp:'):
        return text
    if text.startswith('telegram:'):
        return 'telegram:' + text.removeprefix('telegram:').rsplit('/', 1)[-1]
    return text.rsplit('#', 1)[1]


def spent(said, others):
    """The one of `others` that is the same word as `said`, or None: a whole
    message and one of its numbers are never two words."""
    message = said.partition('#')[0]
    return next((o for o in others if o == said or o.partition('#')[0] == message and ('#' in o) != ('#' in said)), None)


def parts(cell):
    return [] if cell in EMPTY else [p for p in cell.split('; ') if p.strip()]


def compare(base_text, text):
    """What this catalog loses against the base branch's. Each loss needs a
    decision of a person, new in this change, in the row that loses."""
    before, errors = rows(base_text)
    errors = [f'base: {e}' for e in errors]
    now, names = {r.id: r for r in rows(text)[0]}, {}
    old = {r.id: r for r in before}
    # A base from before the gate has no status: today's state is frozen here.
    frozen = any(r.v1 and r.legacy for r in before)
    # A message the base cites already, in any row and with any date, has
    # decided what it decided.
    decided = {r.cites() for r in before} - {None}

    def lost(before, after):
        """The scenarios that left a cell, and the one of them that its suite
        still runs. Before the gate a case could be named by a part of it."""
        gone = [(p, c) for p, c in before if (p, c) not in after
                and not (frozen and any(p == q and c.strip() in d for q, d in after))]
        return gone, next((c for p, c in gone if written(p, c.strip(), names)), None)
    for rid in sorted(set(old) | set(now)):
        was, new = old.get(rid), now.get(rid)
        fresh = new is not None and new.cites() is not None and not spent(new.cites(), decided)

        def loses(kind, what, new=new, fresh=fresh, rid=rid):
            if not (fresh and kind in new.allows()):
                errors.append(f'{rid}: {what}. Only a person decides that: cite it in the decision cell as `YYYY-MM-DD CITATION {kind}`')
        if new is None:
            if was.cls not in ('drop', 'out-of-scope'):
                errors.append(f'{rid}: the row is gone; a retired row stays, with its class changed and the decision cited')
            continue
        if was is None:
            if new.v1 and not new.shown and not frozen:
                loses('missing', 'a new v1 row that nothing shows on the production entry adds to the missing ones')
            continue
        if new.cls != was.cls and new.cls != 'keep':
            loses('class', f'class {was.cls} became {new.cls}')
        if new.gate != was.gate and was.gate == 'core':
            loses('class', f'gate {was.gate} became {new.gate}')
        if not was.v1:
            if new.v1 and not new.shown:
                loses('missing', 'a row that enters the v1 list with nothing to show it on the production entry adds to the missing ones')
            continue
        if not new.v1:
            continue
        # A scenario leaves only when its case was renamed or removed in the
        # suite and another takes its place.
        gone, kept = lost(was.refs(), new.refs())
        added = [x for x in new.refs() if x not in was.refs()]
        if kept:
            loses('scenario', f'it no longer names {kept!r}, which its suite still runs')
        elif len(gone) > len(added):
            loses('scenario', f'it lost the scenario {gone[0][1]!r} and names no other in its place')
        if frozen:
            continue
        for s, named in was.production.items():
            if s not in new.production:
                loses('surface', f'it no longer names the surface {s}')
                continue
            _, kept = lost(named, new.production[s])
            if kept:
                loses('scenario', f'it no longer names {kept!r} on {s}, which its suite still runs')
            elif len(new.production[s]) < len(named):
                loses('scenario', f'it has fewer production scenarios on {s}')
        if len(parts(new.open)) > len(parts(was.open)):
            loses('open', 'it has more open parts')
        # A part that says what one surface lacks may become `SURFACE: missing`, one surface for each part: the row stays missing, and
        # holds the move of who uses it from there.
        elif len(parts(was.open)) - len(parts(new.open)) > sum(not named and s not in was.production for s, named in new.production.items()) and not any(
                x not in was.refs() for named in new.production.values() for x in named):
            loses('open', 'an open part was closed with no new production scenario that shows it')
        if was.shown and not new.shown:
            loses('missing', 'it was shown and is missing now')
        if dropped := [u for u in was.used if u not in new.used and 'always' not in new.used]:
            loses('used', f'it no longer counts as used by {dropped[0]}')
        if dropped := [s for s in was.settings if s not in new.settings]:
            loses('set', f'it no longer needs the setting {dropped[0]}')
    return errors


def says(r):
    """The cells of a row that say what it asks and what shows it."""
    out = {'statement': [r.scenario], 'owner': [r.owner], 'class': [r.cls], 'basis': [r.basis], 'gate': [r.gate],
           'test scenarios': [f'{p}::{c}' for p, c in r.tests], 'open': parts(r.open), 'used': r.used, 'set': r.settings}
    for s, named in r.production.items():
        out[f'production on {s}'] = [f'{p}::{c}' for p, c in named] or ['missing']
    return out


def claims(base_text, text):
    """What a reviewer has to read: whether a scenario shows its row is a
    judgement this script cannot make. Every change of what a row asks or of
    its evidence is printed, also when it stays shown."""
    was = {r.id: r for r in rows(base_text)[0]}
    out = []
    for r in rows(text)[0]:
        if (old := was.get(r.id)) is None:
            continue
        before, after = says(old), says(r)
        for cell in dict.fromkeys([*before, *after]):
            # A row from before the gate had none of the later cells.
            if old.legacy and (cell in ('used', 'set') or cell.startswith('production')):
                continue
            a, b = before.get(cell, []), after.get(cell, [])
            if a != b:
                out.append(f'review: {r.id}{" (shown)" if r.v1 and r.shown else ""} changes its {cell}: '
                           + '; '.join([f'- {x}' for x in a if x not in b] + [f'+ {x}' for x in b if x not in a] or ['order']))
    for r in rows(text)[0]:
        old = was.get(r.id)
        if r.v1 and r.shown and not (old and old.shown):
            out.append(f'review: {r.id} is shown now, by ' + '; '.join(c for named in r.production.values() for _, c in named))
        if r.decision not in EMPTY and not (old and old.decision == r.decision):
            out.append(f'review: {r.id} cites a decision: {r.decision}')
    return out


def load(paths):
    ran = {}
    for p in paths:
        for line in pathlib.Path(p).read_text(encoding='utf-8').splitlines():
            s, _, case = line.partition('\t')
            ran.setdefault(s, set()).add(case)
    return ran


def git(*args):
    return subprocess.run(['git', '-C', str(ROOT), *args], check=True, capture_output=True, text=True).stdout


def record(commit, text):
    """What a complete, passing run says of its commit."""
    return {'schema': RECORD, 'commit': commit, 'complete': True,
            'catalogue_sha256': hashlib.sha256(text.encode()).hexdigest(),
            'rows': {r.id: r.status for r in rows(text)[0] if r.v1}}


def merge(commit):
    """What a commit is made of, whatever its own name: a pull request is tested on a merge that master makes again."""
    head = git('cat-file', '-p', commit).split('\n\n', 1)[0].splitlines()
    of = lambda what: [line.split()[1] for line in head if line.startswith(what + ' ')]
    return {'tree': of('tree')[0], 'parents': of('parent')}


def read_record(path, commit):
    """The record at `path`, refused unless it is a complete one of `commit`."""
    got = json.loads(pathlib.Path(path).read_text())
    if got.get('schema') != RECORD or got.get('complete') is not True:
        raise ValueError('not the acceptance record of a complete run')
    if got.get('commit') != commit:
        raise ValueError(f'the record is of commit {got.get("commit")}, not {commit}')
    return got


def release(commit):
    """The acceptance record of the commit's run on master, through gh."""
    commit = git('rev-parse', f'{commit}^{{commit}}').strip()

    def gh(*args):
        r = subprocess.run(['gh', *args], cwd=ROOT, capture_output=True, text=True)
        if r.returncode:
            raise ValueError(f'gh {" ".join(args[:2])}: {r.stderr.strip()[:300]}')
        return r.stdout
    runs = json.loads(gh('run', 'list', '--workflow', 'ci.yml', '--event', 'push', '--commit', commit,
                         '--json', 'databaseId,status,conclusion'))
    if not runs:
        raise ValueError(f'no run of master for {commit}: release a commit that was pushed to master')
    good = [r['databaseId'] for r in runs if r['status'] == 'completed' and r['conclusion'] == 'success']
    if not good:
        states = ', '.join(f'{r["databaseId"]} {r["conclusion"] or r["status"]}' for r in runs)
        raise ValueError(f'the run of {commit} did not pass ({states}); fix what failed, or `gh run rerun ID` if it was cancelled')
    with tempfile.TemporaryDirectory(prefix='v1-record-') as d:
        gh('run', 'download', str(good[0]), '-n', 'v1-acceptance-record', '-D', d)
        return {**read_record(pathlib.Path(d) / 'v1-acceptance-record.json', commit), 'run': good[0]}


def stamped(folder, commit):
    """Refuses the core's binaries that do not carry this commit, whole."""
    for name in ('daimon-entry', 'daimon-engine-flag'):
        binary = pathlib.Path(folder) / name
        if not binary.is_file():
            raise ValueError(f'{binary} is not there')
        code = binary.read_bytes()
        if commit.encode() not in code:
            raise ValueError(f'{binary} was not built from {commit}, or by a release before the gate')
        if f'{commit}-dirty'.encode() in code:
            raise ValueError(f'{binary} was built from {commit} with changes: build it from a clean checkout')


def main():
    args = sys.argv[1:]

    def option(name):
        if name not in args:
            return None
        i = args.index(name)
        if len(args) < i + 2:
            sys.exit(f'{name} needs a value')
        value = args[i + 1]
        del args[i:i + 2]
        return value
    if commit := option('--release'):
        folder = option('--bin')
        try:
            if folder:
                stamped(folder, git('rev-parse', f'{commit}^{{commit}}').strip())
            print(json.dumps(release(commit)))
        except (ValueError, OSError, subprocess.CalledProcessError) as e:
            sys.exit(f'not releasable: {e}')
        return
    not_run = text_suites(WORKFLOW.read_text()) if '--without-text' in args else ()
    base, out = option('--base-ref'), option('--record')
    ran = None
    if '--ran' in args:
        i = args.index('--ran')
        ran = load(a for a in args[i + 1:] if not a.startswith('--'))
    text = CATALOG.read_text()
    errors, counts, v1 = check(ran, not_run, text)
    if base:
        before = git('show', f'{base}:{CATALOG.relative_to(ROOT)}')
        errors += compare(before, text)
        for line in claims(before, text):
            print(line)
    for e in errors:
        print(e)
    if '--summary' in args:
        print('classes:', ', '.join(f'{k} {v}' for k, v in sorted(counts.items())))
        print(f"v1 (keep, core): {v1['shown']} shown on the production entry, {v1['missing']} missing")
    if out and not errors and ran is not None and not not_run:
        pathlib.Path(out).write_text(json.dumps({**record(git('rev-parse', 'HEAD').strip(), text), **merge('HEAD')}, indent=1) + '\n')
    sys.exit(1 if errors else 0)


if __name__ == '__main__':
    main()
