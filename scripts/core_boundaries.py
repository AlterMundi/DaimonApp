#!/usr/bin/env python3
"""Blocking checks of the engineering standard for the new core (§7).

1. Boundaries (§7.1): daimon-core depends on no other workspace crate;
   adapters and the conformance suite depend only on daimon-core among
   workspace crates, the test entry also on daimon-engine-flag; the Gateway
   depends on none of them but the ones of GATEWAY_MAY_USE.
2. No harness name outside its adapter (§7.2): the core, the test entry,
   the conformance suite and the core journeys name no production harness.
3. No unwrap/expect outside tests (§7.3) in the core, the adapters and the
   test entry.
4. No host specifics (§7.9): no absolute home or host paths and nothing
   that looks like a secret in the new code, tests or fixtures.
5. #![forbid(unsafe_code)] in every crate root (§7.4).
6. What is left of the old engine is what scripts/old_engine_left.toml says,
   each with who needs it and when it ends, and it never grows: not past its
   own count, nor past the one of --base-ref.

usage: scripts/core_boundaries.py [--base-ref REF]   (exit 1 on any finding)
"""
import argparse
import json
import pathlib
import re
import subprocess
import sys
import tomllib

ROOT = pathlib.Path(__file__).resolve().parent.parent
ADAPTERS = ['adapters/kit', 'adapters/claude-contract', 'adapters/codex-contract', 'adapters/acp-contract', 'adapters/antigravity-sdk']
NEW = ['crates/daimon-core', 'crates/daimon-engine-flag', 'crates/daimon-publication', 'crates/daimon-telegram-text', 'crates/daimon-stream', 'crates/daimon-reception', 'crates/daimon-client', 'crates/daimon-entry', 'crates/daimon-test-entry', 'adapters/reference',
       'tests/adapter_conformance', 'tests/core_journeys', *ADAPTERS, 'tests/native_fixtures', 'tests/core_routes', 'modules/attention']
HARNESS_FREE = ['crates/daimon-core', 'crates/daimon-engine-flag', 'crates/daimon-entry', 'crates/daimon-test-entry', 'tests/adapter_conformance', 'tests/core_journeys',
                'modules/attention']
NO_UNWRAP = ['crates/daimon-core/src', 'crates/daimon-engine-flag/src', 'crates/daimon-publication/src', 'crates/daimon-telegram-text/src', 'crates/daimon-stream/src', 'crates/daimon-reception/src', 'crates/daimon-client/src', 'crates/daimon-entry/src', 'crates/daimon-test-entry/src',
             'adapters/reference/src', *[a + '/src' for a in ADAPTERS], 'modules/attention/src']
HARNESSES = re.compile(r'\b(codex|claude|goose|qwen|minimax|antigravity|muse|gemini|opencode)\b', re.I)
HOST = re.compile(r'(/home/[a-z]|/srv/|/Users/|C:\\\\Users)')
SECRET = re.compile(r'(?i)(api[_-]?key|secret|password|bearer)\s*[:=]\s*["\'][A-Za-z0-9_\-]{16,}')
# Production adapters depend on the core's contract and on the shared adapter
# kit only (ADR 0009); the kit depends on the core only. Modules depend on the
# core's public API only; the test entry carries them. The engine flag (M4)
# depends on neither the Gateway nor the core; both depend on it. So does the signed
# conversation publication (#1829). The client of the Gateway's API (#1787)
# knows neither engine: it speaks the published contract only.
CRATES = {'daimon-core': [], 'daimon-engine-flag': ['daimon-client'], 'daimon-publication': [], 'daimon-telegram-text': [], 'daimon-stream': ['daimon-core'], 'daimon-reception': ['daimon-client', 'daimon-core', 'daimon-engine-flag', 'daimon-stream'], 'daimon-client': [], 
          'daimon-adapter-reference': ['daimon-core'],
          'daimon-test-entry': ['daimon-core', 'daimon-engine-flag', 'daimon-attention'],
          'daimon-entry': ['daimon-core', 'daimon-engine-flag', 'daimon-publication', 'daimon-telegram-text', 'daimon-stream'], 'daimon-attention': ['daimon-core'],
          'daimon-conformance': ['daimon-core'], 'daimon-adapter-kit': ['daimon-core'],
          'daimon-adapter-claude': ['daimon-core', 'daimon-adapter-kit'],
          'daimon-adapter-codex': ['daimon-core', 'daimon-adapter-kit'],
          'daimon-adapter-acp': ['daimon-core', 'daimon-adapter-kit'],
          'daimon-adapter-agy-sdk': ['daimon-core', 'daimon-adapter-kit']}
# What the Gateway may depend on among the new crates: the flag, where who has
# each conversation and what comes to it is (M4), the signed publication
# (#1829), the text of a Telegram message, and the documents of the client
# contract (#2151); never the core itself. daimon-client is a leaf, of which the
# Gateway and the entry take only its documents, without its HTTP client.
GATEWAY_MAY_USE = {'daimon-engine-flag', 'daimon-publication', 'daimon-telegram-text', 'daimon-client'}
CODE = {'.rs', '.py', '.toml', '.json', '.mjs', '.js'}


def files(paths, suffixes=CODE):
    for p in paths:
        for f in sorted((ROOT / p).rglob('*')):
            if f.is_file() and f.suffix in suffixes and '__pycache__' not in f.parts and 'schema' not in f.parts:
                yield f


LEFT = 'scripts/old_engine_left.toml'


def tracked():
    """Every file of the repository, as git has it or would take it."""
    out = subprocess.check_output(['git', 'ls-files', '-co', '--exclude-standard'], cwd=ROOT, text=True)
    return [f for f in dict.fromkeys(out.splitlines()) if f != LEFT and (ROOT / f).is_file()]


def left(text, read, paths, base=None):
    """What is wrong with the one list of what is left of the old engine."""
    data, out, covered = tomllib.loads(text), [], set()
    under = lambda f, places: any(f == p or f.startswith(p + '/') for p in places)  # noqa: E731
    lines = {f: read(f).splitlines() for f in paths if under(f, {*data['code'], *(p for e in data['left'] for p in e['in'])})}
    for e in data['left']:
        if not e['needed_by'].strip() or not e['ends'].strip():
            out.append(f'old engine: {e["name"]!r} does not say who needs it and when it ends')
        trace = re.compile(e['trace'], re.I)
        mine = {(f, i) for f, all_ in lines.items() if under(f, e['in']) for i, line in enumerate(all_) if trace.search(line)}
        covered |= mine
        if len(mine) != e['lines']:
            out.append(f'old engine: {e["name"]!r} has {len(mine)} lines and its count says {e["lines"]}'
                       + (': it only goes down' if len(mine) > e['lines'] else f': lower it in {LEFT}'))
    names = re.compile(data['names'], re.I)
    for f, all_ in lines.items():
        if under(f, data['code']):
            out += [f'old engine: {f}:{i + 1} is of no entry of {LEFT}: {line.strip()[:100]}' for i, line in enumerate(all_) if names.search(line) and (f, i) not in covered]
    if base is not None:
        was = {e['name']: e['lines'] for e in tomllib.loads(base)['left']}
        for e in data['left']:
            # One that came out of another (`out_of`) takes its lines from there, all of them together never more.
            of = e['name'] if e['name'] in was else e.get('out_of', e['name'])
            if e['lines'] > was.get(of, 0):
                out.append(f'old engine: {e["name"]!r} grew from {was.get(of, 0)} to {e["lines"]} lines')
            if of != e['name']:
                was[of] = was.get(of, 0) - e['lines']
    return out


def main():
    args = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    args.add_argument('--base-ref')
    ref, base = args.parse_args().base_ref, None
    if ref:
        shown = subprocess.run(['git', 'show', f'{ref}:{LEFT}'], cwd=ROOT, capture_output=True, text=True)
        base = shown.stdout if shown.returncode == 0 else None  # a base from before this list
    findings = left((ROOT / LEFT).read_text(), lambda f: (ROOT / f).read_text(errors='replace'), tracked(), base)
    meta = json.loads(subprocess.check_output(['cargo', 'metadata', '--format-version', '1', '--no-deps', '--offline'], cwd=ROOT))
    names = {p['name'] for p in meta['packages']}
    for p in meta['packages']:
        local = [d['name'] for d in p['dependencies'] if d['name'] in names]
        if p['name'] in CRATES:
            extra = sorted(set(local) - set(CRATES[p['name']]))
            if extra:
                findings.append(f'boundary: {p["name"]} depends on {extra}')
        elif p['name'] == 'telecodex':
            wired = sorted(set(local) & set(CRATES) - GATEWAY_MAY_USE)
            if wired:
                findings.append(f'boundary: the Gateway depends on {wired} (only the engine flag may be shared)')
        for d in p['dependencies']:
            # A test may be the client that an app is.
            if d['name'] == 'daimon-client' and d['kind'] != 'dev' and (d['uses_default_features'] or d['features']):
                findings.append(f'boundary: {p["name"]} takes more of daimon-client than its documents (default-features = false, no features)')
    for f in files(HARNESS_FREE):
        for i, line in enumerate(f.read_text(errors='replace').splitlines(), 1):
            if HARNESSES.search(line):
                findings.append(f'harness name: {f.relative_to(ROOT)}:{i}: {line.strip()[:120]}')
    for f in files(NO_UNWRAP, {'.rs'}):
        for i, line in enumerate(f.read_text().splitlines(), 1):
            if re.search(r'\.(unwrap|expect)\(', line) and not line.strip().startswith('//'):
                findings.append(f'unwrap/expect outside tests: {f.relative_to(ROOT)}:{i}')
    for f in files(NEW):
        text = f.read_text(errors='replace')
        for i, line in enumerate(text.splitlines(), 1):
            if HOST.search(line) or SECRET.search(line):
                findings.append(f'host specific or secret: {f.relative_to(ROOT)}:{i}: {line.strip()[:120]}')
    for root in ['crates/daimon-core/src/lib.rs', 'crates/daimon-engine-flag/src/lib.rs', 'crates/daimon-publication/src/lib.rs', 'crates/daimon-telegram-text/src/lib.rs', 'crates/daimon-stream/src/lib.rs', 'crates/daimon-stream/src/main.rs', 'crates/daimon-reception/src/lib.rs', 'crates/daimon-reception/src/main.rs', 'crates/daimon-client/src/lib.rs', 'crates/daimon-engine-flag/src/main.rs',
                 
                 'crates/daimon-test-entry/src/main.rs', 'crates/daimon-entry/src/main.rs', 'adapters/reference/src/main.rs',
                 'tests/adapter_conformance/src/lib.rs', 'adapters/kit/src/lib.rs', 'adapters/claude-contract/src/main.rs',
                 'adapters/codex-contract/src/main.rs', 'adapters/acp-contract/src/main.rs',
                 'modules/attention/src/lib.rs']:
        if '#![forbid(unsafe_code)]' not in (ROOT / root).read_text():
            findings.append(f'unsafe code not forbidden: {root}')
    for line in findings:
        print(line)
    print(f'{len(findings)} finding(s)')
    sys.exit(1 if findings else 0)


if __name__ == '__main__':
    main()
