#!/usr/bin/env python3
"""way-back-ok.py CHECKED ENTRY_JSON_BEFORE [ENTRY_JSON_STAGED]: may the earlier entry take this conversation over?
CHECKED is what `daimon-entry rollback-check` printed (#1844). It asks to remove every setting that some earlier entry refuses. Two kinds do
not block: those of ENTRY_JSON_BEFORE, with which the one that served before this release ran, and those that the release brought in
ENTRY_JSON_STAGED, which go away with it, because the way back puts ENTRY_JSON_BEFORE in place. A setting put by hand since, any other
blocker, and an answer that cannot be read, do.
Exit 0 when nothing blocks; prints the blockers, or the notes."""
import json, re, sys
try:
    said = json.loads(open(sys.argv[1]).read())
    before = json.load(open(sys.argv[2]))
    staged = json.load(open(sys.argv[3])) if len(sys.argv) > 3 else {}
    if 'error' in said or not isinstance(said.get('blockers'), list):
        sys.exit(f"not checked: {said.get('error', said)}")
except (OSError, ValueError, AttributeError) as error:
    sys.exit(f'not checked: {error}')


def has(at, name):
    """Whether this configuration has the setting; `core.NAME` is NAME of its `core`."""
    for key in name.split('.'):
        if not isinstance(at, dict) or key not in at: return False
        at = at[key]
    return True


left = [b for b in said['blockers'] if not ((m := re.fullmatch(r'remove `([\w.]+)` from the configuration', b)) and (has(before, m[1]) or has(staged, m[1])))]
for line in left or said.get('notes', []):
    print(line)
sys.exit(bool(left))
