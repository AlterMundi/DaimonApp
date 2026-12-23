#!/usr/bin/env python3
"""A large seed and an entry from before `/v1/renew-file` (review r8 of #1838).

usage: renew_seed_compat.py OLD_TARGET NEW_TARGET [route]

OLD_TARGET holds the binaries of a release before `/v1/renew-file`
(daimon-entry, daimon-engine-flag and the route's adapter), NEW_TARGET this
tree's. Each production entry runs with a control secret. A seed travels
only as an owner-only file, so this tree's `daimon-entry renew --seed-file`
always asks `/v1/renew-file`:

- the old entry, a 136,000-byte seed and a short one: refused, exit 1,
  "does not offer /v1/renew-file", its session unchanged (it never renewed
  from its default seed);
- the old entry without a seed: renewed (`/v1/renew` is unchanged);
- this tree's entry: renewed with either seed, and the new session stores
  the whole seed.
"""
import json
import os
import pathlib
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
import urllib.request

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / 'core_journeys'))
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
from acceptance import gated  # noqa: E402
from harness import FakeBot  # noqa: E402
from routes import ROUTES, adapter_args  # noqa: E402

OLD, NEW = map(pathlib.Path, sys.argv[1:3])
ROUTE = sys.argv[3] if len(sys.argv) > 3 else 'codex'
KEY = '-1001:8'


class Running:
    def __init__(self, target):
        self.target = target
        self.root = pathlib.Path(tempfile.mkdtemp(prefix='renew-seed-compat-'))
        self.store, self.bot = str(self.root / 'flag.sqlite'), FakeBot()
        subprocess.run(gated([target / 'daimon-engine-flag', self.store, 'assign', KEY, 'new']),
                       check=True, capture_output=True, timeout=20)
        secret = self.root / 'control.secret'
        secret.write_text('k' * 40 + '\n')
        secret.chmod(0o600)
        self.ready = self.root / 'ready.json'
        self.config = self.root / 'entry.json'
        self.config.write_text(json.dumps({
            'dir': str(self.root / 'entry'),
            'adapter': {'program': str(target / ROUTES[ROUTE][0]), 'profile': ROUTES[ROUTE][1],
                        'args': adapter_args(ROUTE)},
            'conversation': {'id': KEY, 'name': 'Seeds', 'harness': ROUTE},
            'flag_store': self.store, 'telegram': self.bot.api, 'telegram_pacing_ms': 0,
            'status': '127.0.0.1:0', 'ready_file': str(self.ready), 'control_secret': str(secret),
            'human': '100', 'being': 'test-being', 'embodiment': 'test-body'}))
        self.log = open(self.root / 'entry.log', 'ab')
        self.proc = subprocess.Popen([str(target / 'daimon-entry'), str(self.config)],
                                     stdout=self.log, stderr=self.log)
        deadline = time.time() + 60
        while not (self.ready.exists() and self.ready.read_text().strip()):
            assert time.time() < deadline and self.proc.poll() is None, (self.root / 'entry.log').read_text()[-2000:]
            time.sleep(0.2)
        self.status = 'http://' + json.loads(self.ready.read_text())['status']
        deadline = time.time() + 60
        while self.session() is None:
            assert time.time() < deadline, 'no session'
            time.sleep(0.2)

    def session(self):
        try:
            with urllib.request.urlopen(self.status + '/v1/observe', timeout=10) as r:
                return next((c['session'] for c in json.loads(r.read())['conversations'] if c['id'] == KEY), None)
        except OSError:
            return None

    def seed_of(self, session):
        db = sqlite3.connect(f'file:{self.root}/entry/core.sqlite?mode=ro', uri=True)
        for (body,) in db.execute("SELECT body FROM docs"):
            d = json.loads(body)
            if isinstance(d, dict) and d.get('id') == session and 'seed' in d:
                return d['seed']
        return None

    def close(self):
        self.proc.terminate()
        try:
            self.proc.wait(timeout=20)
        except subprocess.TimeoutExpired:
            self.proc.kill()
        self.log.close()
        self.bot.close() if hasattr(self.bot, 'close') else None
        shutil.rmtree(self.root, ignore_errors=True)


def renew(entry, seed, reason):
    args = [str(NEW / 'daimon-entry'), 'renew', str(entry.config), '--reason', reason, '--session', entry.session()]
    if seed is not None:
        args += ['--seed-file', str(seed)]
    return subprocess.run(args, capture_output=True, text=True, timeout=60)


def main():
    work = pathlib.Path(tempfile.mkdtemp(prefix='renew-seed-'))
    big, small = work / 'big.md', work / 'small.md'
    big.write_text(('seed line of the conversation. ' * 4388)[:135_999] + '\n')
    small.write_text('a short seed that fits a request\n')
    for f in (big, small):
        f.chmod(0o600)
    assert big.stat().st_size == 136_000
    fails = 0

    def check(name, cond, detail=''):
        nonlocal fails
        fails += not cond
        print(f"{'ok' if cond else 'FAIL'}: {name}{'' if cond else ' ' + detail}")

    old = Running(OLD)
    try:
        before = old.session()
        r = renew(old, big, 'a large seed')
        check('old entry: a large seed is refused (exit 1)', r.returncode == 1, r.stdout + r.stderr)
        check('old entry: the CLI says it does not offer /v1/renew-file',
              'does not offer /v1/renew-file' in r.stderr, r.stderr)
        check('old entry: its session is unchanged', old.session() == before, f'{before} -> {old.session()}')
        r = renew(old, small, 'a small seed')
        check('old entry: a short seed is refused the same way (no inline path)',
              r.returncode == 1 and 'does not offer /v1/renew-file' in r.stderr and old.session() == before,
              r.stdout + r.stderr)
        r = renew(old, None, 'no seed')
        check('old entry: a renewal without a seed still renews', r.returncode == 0 and old.session() != before,
              r.stdout + r.stderr)
    finally:
        old.close()
    new = Running(NEW)
    try:
        before = new.session()
        r = renew(new, big, 'a large seed')
        after = new.session()
        check('this entry: a large seed renews', r.returncode == 0 and after != before, r.stdout + r.stderr)
        stored = new.seed_of(after) or ''
        check('this entry: the new session stores all 136,000 bytes', stored == big.read_text(), f'{len(stored)} bytes')
        before = after
        r = renew(new, small, 'a short seed')
        after = new.session()
        check('this entry: a short seed renews by the same file route', r.returncode == 0 and after != before
              and new.seed_of(after) == small.read_text(), r.stdout + r.stderr)
    finally:
        new.close()
    shutil.rmtree(work, ignore_errors=True)
    print('renew seed compat: ' + ('ok' if not fails else f'{fails} FAILED'))
    return 1 if fails else 0


if __name__ == '__main__':
    sys.exit(main())
