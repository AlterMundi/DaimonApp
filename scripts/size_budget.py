#!/usr/bin/env python3
"""Size budgets of the new core (core-spec A.5), informative (§7.10).

Counts non-blank, non-comment lines of non-test code per part and reports
them against the budgets. Tests are reported, not budgeted. Exit status is
0 unless --strict is given and a part is over budget.

usage: scripts/size_budget.py [--json] [--strict]
"""
import json
import pathlib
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
    ('engine flag (crates/daimon-engine-flag)', ['crates/daimon-engine-flag/src'], 1_650, 'core'),
    ('engine flag tests', ['crates/daimon-engine-flag/tests'], None, 'test'),
    # M4: the translation between the engines' bundles (R2/R3); it maps
    # every item the contract names, so it gets an adapter's budget. Raised
    # by 100 for the topic's durable stop both ways, a return's producer and
    # phase, and the check of each Telegram original's envelope (crosscheck
    # 7a, 7c, 7f), net of the parsers it now takes from the lock file.
    ('continuity bridge (crates/daimon-continuity-bridge)', ['crates/daimon-continuity-bridge/src'], 1_600, 'core'),
    ('adapter: reference', ['adapters/reference/src'], 1_500, 'adapter'),
    # The kit is shared by the three production adapters instead of being
    # copied into each (§7.2); its budget was raised in M3 (docs/core-m3-gate.md,
    # "Sizes"), and the four parts together stay under three adapters' budgets.
    ('adapter kit (shared by the production adapters)', ['adapters/kit/src'], 2_000, 'adapter'),
    ('adapter: claude (sdk and console modes)', ['adapters/claude-contract/src'], 1_500, 'adapter'),
    ('adapter: codex', ['adapters/codex-contract/src'], 1_500, 'adapter'),
    ('adapter: acp family (qwen, goose, antigravity, muse, minimax)', ['adapters/acp-contract/src'], 1_500, 'adapter'),
    ('production adapters together (kit, claude, codex, acp)',
     ['adapters/kit/src', 'adapters/claude-contract/src', 'adapters/codex-contract/src', 'adapters/acp-contract/src'], 4_500, 'adapter'),
    ('module: attention (heartbeat, alerts, inbox, mailbox)', ['modules/attention/src'], 3_000, 'module'),
    ('modules together', ['modules'], 30_000, 'modules'),
    # The production entry (docs/core-rewrite-entry.md): flag-journal ingress,
    # Telegram replies through the relay, the obligation ledger both ways.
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


def count(paths):
    total = 0
    for p in paths:
        base = ROOT / p
        files = [base] if base.is_file() else sorted(base.rglob('*')) if base.exists() else []
        for f in files:
            if not f.is_file() or f.suffix not in EXT or '__pycache__' in f.parts:
                continue
            if f.name.endswith(('-test.py', '_test.py', '.test.mjs')) or f.name.startswith('test_'):
                continue
            marker = EXT[f.suffix]
            in_block = False
            for line in f.read_text(errors='replace').splitlines():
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
