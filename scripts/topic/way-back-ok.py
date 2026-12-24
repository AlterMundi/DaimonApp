#!/usr/bin/env python3
"""way-back-ok.py CHECKED ENTRY_JSON_BEFORE: may the earlier entry take this conversation over?
CHECKED is what `daimon-entry rollback-check` printed (#1844). It asks to remove every setting that some earlier entry refuses; the one that
served before this release ran with those of ENTRY_JSON_BEFORE, so these do not block. Any other blocker, and an answer that cannot be read,
does. Exit 0 when nothing blocks; prints the blockers, or the notes."""
import json, re, sys
try:
    said = json.loads(open(sys.argv[1]).read())
    before = json.load(open(sys.argv[2]))
    if 'error' in said or not isinstance(said.get('blockers'), list):
        sys.exit(f"not checked: {said.get('error', said)}")
except (OSError, ValueError, AttributeError) as error:
    sys.exit(f'not checked: {error}')


def ran_with(name):
    """Whether the earlier one ran with this setting; `core.NAME` is NAME of its `core`."""
    at = before
    for key in name.split('.'):
        if not isinstance(at, dict) or key not in at: return False
        at = at[key]
    return True


left = [b for b in said['blockers'] if not ((m := re.fullmatch(r'remove `([\w.]+)` from the configuration', b)) and ran_with(m[1]))]
for line in left or said.get('notes', []):
    print(line)
sys.exit(bool(left))
