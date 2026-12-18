#!/usr/bin/env python3
"""Size budgets of the new core (core-spec A.5), informative (§7.10).

Counts non-blank, non-comment lines of non-test code per part and reports
them against the budgets. Tests are reported, not budgeted. Exit status is
0 unless --strict is given and a part is over budget.

usage: scripts/size_budget.py [--json] [--strict]
"""
import json
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent

# (part, paths, budget or None for reported-only, kind)
PARTS = [
    ('core (crates/daimon-core)', ['crates/daimon-core/src'], 10_000, 'core'),
    # M4: the entry flag shared by both engines (A.5: added within budget).
    # Raised by 150 for the cross-check of 2026-12-13: the withdrawal intents
    # a stop or an R3 import writes before changing a second store (item 6),
    # the ordered log of first admission and withdrawal (item 5) and the
    # transactional schema migration (item 9); deleted with M6.
    # Over it since the checks of the local door (#1694, 75 lines in
    # obligation.rs): a request is taken only as the old engine wrote it here.
    # To meet it, they or the withdrawal intents (112) would have to go: a
    # request nobody can check, or a Stop in one store only after a crash.
    ('engine flag (crates/daimon-engine-flag)', ['crates/daimon-engine-flag/src'], 1_650, 'core'),
    ('engine flag tests', ['crates/daimon-engine-flag/tests'], None, 'test'),
    # M4: the translation between the engines' bundles (R2/R3); it maps
    # every item the contract names, so it gets an adapter's budget. Raised
    # by 100 for the topic's durable stop both ways, a return's producer and
    # phase, and the check of each Telegram original's envelope (crosscheck
    # 7a, 7c, 7f), net of the parsers it now takes from the lock file.
    # Over it by a line or two for each field the core's records gained, and
    # by the reason a turn stopped early (#1637, 21 lines), which goes back as
    # text. To meet it that reason would be lost on the way back.
    ('continuity bridge (crates/daimon-continuity-bridge)', ['crates/daimon-continuity-bridge/src'], 1_600, 'core'),
    ('adapter: reference', ['adapters/reference/src'], 1_500, 'adapter'),
    # The kit is shared by the three production adapters instead of being
    # copied into each (§7.2); its budget was raised in M3 (docs/core-m3-gate.md,
    # "Sizes"). The driver and its journal alone are about 1,960 lines: the
    # contract loop, the two-phase submit, steers, recovery, the brakes and
    # background work, which every adapter needs. Since M3 the kit also has
    # what the old engine gives each harness: the owner's MCP servers and
    # plugins with their checks and their start (#1630, about 1,150 lines),
    # child processes with an owner and a term (#1635, 470), files both ways
    # (190), words before work (#1687, 120). To meet 2,000 all of those would
    # have to go, or be written again in each adapter.
    ('adapter kit (shared by the production adapters)', ['adapters/kit/src'], 2_000, 'adapter'),
    ('adapter: claude', ['adapters/claude-contract/src'], 1_500, 'adapter'),
    ('adapter: codex', ['adapters/codex-contract/src'], 1_500, 'adapter'),
    # Muse is not ACP: it speaks its own protocol (#1631) and is about 1,480
    # of these lines, an adapter's budget by itself; Goose and Antigravity
    # with what they share, and Antigravity's accounts (#1691), are about
    # 1,270. To meet 1,500 together, Muse would have to go back to `muse acp`,
    # which has no receipt for a steer, no images and no reset of a quota.
    ('adapter: acp family (goose, antigravity, muse)', ['adapters/acp-contract/src'], 1_500, 'adapter'),
    # Three adapters' budgets. Over it by what the kit and Muse are over
    # theirs; Claude and Codex are within. The same parts would have to go.
    ('production adapters together (kit, claude, codex, acp)',
     ['adapters/kit/src', 'adapters/claude-contract/src', 'adapters/codex-contract/src', 'adapters/acp-contract/src'], 4_500, 'adapter'),
    ('module: attention (heartbeat, alerts, inbox, mailbox)', ['modules/attention/src'], 3_000, 'module'),
    ('modules together', ['modules'], 30_000, 'modules'),
    # The production entry (docs/core-rewrite-entry.md): flag-journal ingress,
    # Telegram replies through the relay, the obligation ledger both ways.
    # Over it by the pictures and the voice of a message (#1554, media.rs, 560
    # lines), the local door (#1694, door.rs, 170) and the reverse door
    # (#1728, ledger.rs: a consultation asked through the old Gateway);
    # without them it is within. The door and the ledger go with the old engine (M6). To meet it
    # before, a person's pictures and voice would not reach the being.
    ('production entry', ['crates/daimon-entry/src'], 1_500, 'entry'),
    ('test entry (test-only)', ['crates/daimon-test-entry/src'], None, 'test'),
    ('core tests', ['crates/daimon-core/tests'], None, 'test'),
    ('conformance suite', ['tests/adapter_conformance/src', 'tests/adapter_conformance/tests'], None, 'test'),
    ('core journeys', ['tests/core_journeys'], None, 'test'),
    ('native fixture harnesses', ['tests/native_fixtures'], None, 'test'),
    ('M3 routes, journeys and soak', ['tests/core_routes'], None, 'test'),
]

# Today's engine, for comparison (A.5 "Today").
TODAY = [
    ('old engine src/ (Rust)', ['src']),
    ('adapter today: claude', ['adapters/claude']),
    ('adapter today: acp family', ['adapters/acp']),
    ('adapter today: muse', ['adapters/muse']),
    ('adapter today: antigravity', ['adapters/antigravity']),
]

EXT = {'.rs': '//', '.py': '#', '.mjs': '//', '.js': '//', '.sh': '#'}


MODULE = re.compile(r'\s*(?:pub(?:\([^)]*\))? )?mod (\w+)\s*([;{])')


def product(path):
    """The lines of a Rust file without its `#[cfg(test)]` modules, and the
    files of those that have their own. (rustfmt puts the end of a module at
    the indent of its start.)"""
    lines, out, files, i = path.read_text(errors='replace').splitlines(), [], set(), 0
    while i < len(lines):
        at = i
        if lines[i].strip() == '#[cfg(test)]':
            while at < len(lines) and lines[at].strip().startswith('#['):
                at += 1
            found = MODULE.match(lines[at]) if at < len(lines) else None
            if found and found[2] == ';':
                named = re.search(r'#\[path = "(.*)"\]', '\n'.join(lines[i:at]))
                own = path.parent if path.name in ('lib.rs', 'main.rs', 'mod.rs') else path.parent / path.stem
                files |= {(path.parent / named[1]).resolve()} if named else {
                    (own / f'{found[1]}.rs').resolve(), (own / found[1] / 'mod.rs').resolve()}
                i = at + 1
                continue
            if found:
                end = lines[i][:len(lines[i]) - len(lines[i].lstrip())] + '}'
                while at + 1 < len(lines) and lines[at] != end:
                    at += 1
                i = at + 1
                continue
        out.append(lines[i])
        i += 1
    return out, files


def count(paths):
    total = 0
    for p in paths:
        base = ROOT / p
        files = [base] if base.is_file() else sorted(base.rglob('*')) if base.exists() else []
        rust = {f: product(f) for f in files if f.is_file() and f.suffix == '.rs'}
        tests = set().union(*(own for _, own in rust.values()))
        for f in files:
            if f.resolve() in tests or not f.is_file() or f.suffix not in EXT or '__pycache__' in f.parts:
                continue
            if f.name.endswith(('-test.py', '_test.py', '.test.mjs')) or f.name.startswith('test_'):
                continue
            marker = EXT[f.suffix]
            in_block = False
            for line in rust[f][0] if f in rust else f.read_text(errors='replace').splitlines():
                s = line.strip()
                if not s:
                    continue
                if f.suffix == '.py' and s.startswith(('"""', "'''")):
                    quotes = s[:3]
                    if not (len(s) > 3 and s.endswith(quotes)):
                        in_block = not in_block
                    continue
                if in_block:
                    continue
                if s.startswith(marker) or (marker == '//' and s.startswith(('/*', '*'))):
                    continue
                total += 1
    return total


def main():
    rows = []
    for name, paths, budget, kind in PARTS:
        n = count(paths)
        rows.append({'part': name, 'lines': n, 'budget': budget, 'kind': kind,
                     'over': bool(budget is not None and n > budget)})
    today = [{'part': name, 'lines': count(paths)} for name, paths in TODAY]
    if '--json' in sys.argv:
        print(json.dumps({'parts': rows, 'today': today}, indent=1))
    else:
        print('| Part | Lines | Budget | |')
        print('|---|---:|---:|---|')
        for r in rows:
            budget = f'{r["budget"]:,}' if r['budget'] is not None else 'reported'
            flag = 'over' if r['over'] else ('within' if r['budget'] is not None else '')
            print(f'| {r["part"]} | {r["lines"]:,} | {budget} | {flag} |')
        print()
        print('| Today, for comparison | Lines |')
        print('|---|---:|')
        for r in today:
            print(f'| {r["part"]} | {r["lines"]:,} |')
    if '--strict' in sys.argv and any(r['over'] for r in rows):
        sys.exit(1)


if __name__ == '__main__':
    main()
