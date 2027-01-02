"""An acceptance report for a journey that gives a conversation to the new
core: `daimon-engine-flag` refuses to without one (docs/ecosystem-capability-
catalog.md, "The gate of a birth"). Every use found and every setting on. A real one is made by
scripts/topic_acceptance.py."""
import atexit
import json
import os
import subprocess
import tempfile
import time

_wanted = {}


def wanted(flag):
    """What this binary asks of a report; None for a release before the gate."""
    if flag not in _wanted:
        with tempfile.TemporaryDirectory() as d:  # an earlier one takes the word for a store's path
            r = subprocess.run([os.path.abspath(flag), 'acceptance'], cwd=d, capture_output=True, text=True, timeout=20)
        _wanted[flag] = json.loads(r.stdout) if r.returncode == 0 else None
    return _wanted[flag]


def report(flag, key, **change):
    w = wanted(flag)
    surfaces = {f'surface:{s}' for r in w['rows'] for s in r['surfaces']}
    used = {p for r in w['rows'] for u in r['used'] for p in u.split('+')}
    return {'schema': w['schema'], 'conversation': key, 'commit': w['commit'], 'accepted_commit': w['commit'],
            'catalogue_sha256': w['catalogue_sha256'], 'made_at': int(time.time() * 1000),
            'evidence': dict.fromkeys(surfaces | used, 1),
            'settings': {s: True for r in w['rows'] for s in r['settings']}, **change}


def gated(argv):
    """The command line, with a report when it gives a conversation to the
    new core (`FLAG STORE assign KEY new`)."""
    argv = [str(a) for a in argv]
    if len(argv) != 5 or argv[2] != 'assign' or argv[4] != 'new' or not wanted(argv[0]):
        return argv
    f = tempfile.NamedTemporaryFile('w', prefix='acceptance-', suffix='.json', delete=False)
    with f:
        json.dump(report(argv[0], argv[3]), f)
    atexit.register(lambda: os.path.exists(f.name) and os.unlink(f.name))
    return [*argv, f.name]
