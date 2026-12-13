#!/usr/bin/env python3
"""Forward-port gate of the old engine (docs/core-forward-port.md).

Until every conversation is on the new core, each behaviour change to the
old engine must also exist in the core, or be recorded as not needing it.
A change touching an old-engine path passes when it:

- adds or updates a row of the ledger (docs/core-forward-port.md), every
  row of which is well formed (see ROW below); or
- carries the label `no-core-forward-port` (its reason in the PR body).

Old-engine paths: src/, build.rs, identity/, templates/, the example
configurations (*.toml.example), and adapters/ and modules/ except the new
core's own crates (scripts/core_boundaries.py NEW).

usage:
  scripts/core_forward_port.py --base SHA --head SHA [--labels-json JSON]
  scripts/core_forward_port.py --check        (ledger format only)
exit 1 on a failure, with the reason.
"""
import argparse
import json
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
LEDGER = 'docs/core-forward-port.md'
LABEL = 'no-core-forward-port'
STATUSES = {'ported', 'issue', 'covered', 'n/a'}
REF = re.compile(r'(#\d+|https://github\.com/\S+/(pull|issues)/\d+)')
OLD_PREFIXES = ('src/', 'identity/', 'templates/', 'adapters/', 'modules/')
OLD_FILES = ('build.rs',)

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
from core_boundaries import NEW  # noqa: E402  (one definition of the new core's paths)


def is_old_engine(path):
    """True for a path whose change can change the old engine's behaviour."""
    if any(path == n or path.startswith(n.rstrip('/') + '/') for n in NEW):
        return False
    if path in OLD_FILES or (path.endswith('.toml.example') and '/' not in path):
        return True
    return path.startswith(OLD_PREFIXES)


def rows(text):
    """The ledger's table rows (one per old-engine change), as cell lists.

    A row is a table line whose first cell is a commit (hex) under the
    heading '## Ledger'."""
    out = []
    in_ledger = False
    for line in text.splitlines():
        if line.startswith('## '):
            in_ledger = line.strip() == '## Ledger'
            continue
        if not in_ledger or not line.startswith('|'):
            continue
        cells = [c.strip() for c in line.strip().strip('|').split('|')]
        if cells and re.fullmatch(r'`?[0-9a-f]{7,40}`?', cells[0]):
            out.append((line.rstrip(), cells))
    return out


def row_problems(cells):
    """Why a row is not well formed: | commit | PR | change | status | reason | core PR / issue |"""
    if len(cells) != 6:
        return [f'{len(cells)} cells, expected 6']
    _, pr, change, status, reason, ref = cells
    status = status.strip('`*').lower()
    problems = []
    if not REF.search(pr):
        problems.append('the old-engine PR is not a #number or link')
    if not change:
        problems.append('the change is not described')
    if status not in STATUSES:
        problems.append(f'status {status!r} is not one of {sorted(STATUSES)}')
    elif status in ('ported', 'issue') and not REF.search(ref):
        problems.append(f'status {status} needs the core PR or issue (#number or link)')
    elif status in ('covered', 'n/a') and len(reason) < 12:
        problems.append(f'status {status} needs its reason')
    return problems


def ledger_problems(text):
    found = rows(text)
    if not found:
        return ['the ledger has no rows under "## Ledger"']
    return [f'{line[:80]}...: {p}' for line, cells in found for p in row_problems(cells)]


def git(*args):
    return subprocess.run(['git', '-C', str(ROOT), *args], check=True, text=True,
                          capture_output=True).stdout


def show(rev, path):
    r = subprocess.run(['git', '-C', str(ROOT), 'show', f'{rev}:{path}'], text=True, capture_output=True)
    return r.stdout if r.returncode == 0 else ''


def gate(base, head, labels):
    """(ok, message) for a change from base to head."""
    changed = git('diff', '--name-only', f'{base}...{head}').split()
    old = [f for f in changed if is_old_engine(f)]
    after = show(head, LEDGER)
    problems = ledger_problems(after) if after or LEDGER in changed else []
    if problems:
        return False, 'The ledger has malformed rows:\n  ' + '\n  '.join(problems)
    if not old:
        return True, 'No old-engine path changed.'
    if LABEL in labels:
        return True, f'{len(old)} old-engine path(s) changed; label {LABEL} set.'
    before = {line for line, _ in rows(show(base, LEDGER))}
    touched = [line for line, _ in rows(after) if line not in before]
    if touched:
        return True, f'{len(old)} old-engine path(s) changed; {len(touched)} ledger row(s) added or updated.'
    return False, (
        f'This change touches the old engine ({len(old)} path(s): {", ".join(old[:8])}'
        f'{" ..." if len(old) > 8 else ""}).\n'
        f'Until the switch, every old-engine behaviour change must also exist in the new core '
        f'(docs/core-spec.md). Add or update its row in {LEDGER}: status ported (with the core PR), '
        f'issue (with the issue), covered or n/a (with the reason). '
        f'If it needs no row, set the label {LABEL} and say why in the PR body.')


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    p.add_argument('--base')
    p.add_argument('--head', default='HEAD')
    p.add_argument('--labels-json', default='[]')
    p.add_argument('--check', action='store_true')
    a = p.parse_args(argv)
    if a.check or not a.base:
        problems = ledger_problems((ROOT / LEDGER).read_text())
        print('\n'.join(problems) or f'{LEDGER}: every row is well formed.')
        return 1 if problems else 0
    labels = set(json.loads(a.labels_json or '[]') or [])
    ok, message = gate(a.base, a.head, labels)
    print(message)
    return 0 if ok else 1


if __name__ == '__main__':
    sys.exit(main())
