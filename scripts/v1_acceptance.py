#!/usr/bin/env python3
"""The Rewrite's v1 acceptance list (#1638) and its release gate.

The list is docs/ecosystem-capability-catalog.md, the capability catalog
under its stable id. Every row has a class; the rows classed keep with gate
core are the v1 list. Each of them names the executable scenarios that show
it on the new core (`path::needle`, the needle being the case's name or
function as written in that file), or says what is still open. This check
fails when a row is malformed, a scenario cannot be found, or a scenario
does not run in CI, so the v1 list cannot silently lose its proof.

  python3 -B scripts/v1_acceptance.py            # check (CI)
  python3 -B scripts/v1_acceptance.py --summary  # and print the counts
"""
import fnmatch
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
CATALOG = ROOT / 'docs' / 'ecosystem-capability-catalog.md'
CI = ROOT / '.github' / 'workflows' / 'ci.yml'
CLASSES = {'keep', 'drop', 'transition', 'doubt', 'next-stage', 'out-of-scope'}
BASES = {'N', 'R', 'P'}
GATES = {'core', 'ecosystem'}
# The harnesses of v1 (Nicolás, 2026-12-17): their routes run every scenario.
V1_ROUTES = ('claude-agent-sdk', 'codex', 'acp-antigravity', 'acp-muse')
REF = re.compile(r'`([^`]+?)::([^`]+)`')


def rows(text):
    """The catalog's table rows: id, scenario, owner, class, basis, gate,
    scenarios, open."""
    out = []
    for n, line in enumerate(text.splitlines(), 1):
        if not line.startswith('| ') or line.startswith('| id ') or line.startswith('|--'):
            continue
        cells = [c.strip() for c in line.strip().strip('|').split(' | ')]
        out.append((n, cells))
    return out


def in_ci(path, ci, journeys, members):
    runs = '\n'.join(line for line in ci.splitlines() if 'hashFiles' not in line)
    if path in runs or any(fnmatch.fnmatch(path, tok) for tok in re.findall(r'[\w./*-]+\*[\w./*-]*', runs)):
        return True
    if path.startswith('tests/core_journeys/') and pathlib.Path(path).name in journeys:
        return True
    tested = {p for line in ci.splitlines() if 'cargo test' in line for p in re.findall(r'-p ([\w-]+)', line)}
    return path.endswith('.rs') and any(path.startswith(m + '/') and pkg in tested for m, pkg in members)


def members():
    """(directory, package) of the workspace members."""
    text = (ROOT / 'Cargo.toml').read_text()
    dirs = re.findall(r'"([^"]+)"', re.search(r'members\s*=\s*\[([^\]]*)\]', text).group(1))
    out = []
    for d in dirs:
        toml = (ROOT / d / 'Cargo.toml').read_text()
        out.append((d, re.search(r'^name\s*=\s*"([^"]+)"', toml, re.M).group(1)))
    return out


def check():
    errors, seen, counts, v1 = [], set(), {}, {'covered': 0, 'open': 0}
    ci = CI.read_text()
    journeys = set(re.findall(r"'(j[\w]+\.py)'", (ROOT / 'tests/core_journeys/run_all.py').read_text()))
    ws = members()
    files = {}
    for n, cells in rows(CATALOG.read_text()):
        where = f'{CATALOG.name}:{n}'
        if len(cells) != 8:
            errors.append(f'{where}: {len(cells)} cells, want 8')
            continue
        rid, _scenario, _owner, cls, basis, gate, scenarios, still_open = cells
        if not rid or rid in seen:
            errors.append(f'{where}: id {rid!r} empty or repeated')
        seen.add(rid)
        if cls not in CLASSES or basis not in BASES or gate not in GATES:
            errors.append(f'{where}: {rid}: class {cls!r}, basis {basis!r} or gate {gate!r} unknown')
        counts[cls] = counts.get(cls, 0) + 1
        refs = REF.findall(scenarios)
        if scenarios not in ('', '—') and not refs:
            errors.append(f'{where}: {rid}: scenarios cell has no `path::needle`')
        for path, needle in refs:
            p = ROOT / path
            if not p.is_file():
                errors.append(f'{where}: {rid}: {path} does not exist')
                continue
            text = files.setdefault(path, p.read_text())
            if needle.replace('\\|', '|') not in text:
                errors.append(f'{where}: {rid}: {needle!r} not found in {path}')
            if not in_ci(path, ci, journeys, ws):
                errors.append(f'{where}: {rid}: {path} does not run in CI')
        if cls == 'keep' and gate == 'core':
            if refs:
                v1['covered'] += 1
            if still_open in ('', '—'):
                if not refs:
                    errors.append(f'{where}: {rid}: a v1 row needs scenarios or what is open')
            else:
                v1['open'] += 1
    sys.path.insert(0, str(ROOT / 'tests' / 'core_routes'))
    from routes import ROUTES  # noqa: E402 - the routes the suites run
    errors += [f'route {r} of a v1 harness is missing from tests/core_routes/routes.py' for r in V1_ROUTES if r not in ROUTES]
    return errors, counts, v1


def main():
    errors, counts, v1 = check()
    for e in errors:
        print(e)
    if '--summary' in sys.argv[1:]:
        print('classes:', ', '.join(f'{k} {v}' for k, v in sorted(counts.items())))
        print(f"v1 (keep, core): {v1['covered']} with scenarios, {v1['open']} with something open")
    sys.exit(1 if errors else 0)


if __name__ == '__main__':
    main()
