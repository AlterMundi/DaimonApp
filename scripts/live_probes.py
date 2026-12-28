#!/usr/bin/env python3
"""Model-free live probes of the Rewrite (#1638): a few cheap checks that a
body still works, run every 15 minutes. None of them starts a model turn or
uses quota. The executable scenarios of the acceptance list are the release
gate (scripts/v1_acceptance.py); these only watch production.

  python3 -B scripts/live_probes.py CONFIG.json [--only NAME]...

Prints one JSON line per probe and exits 1 when one failed. A probe without
its section in CONFIG is `not_configured`, which is not a failure.
Runbook: docs/runbooks/rewrite-live-probes.md. Nothing installs a timer.
"""
import importlib.util
import json
import os
import pathlib
import subprocess
import sys
import time
import urllib.request

HERE = pathlib.Path(__file__).resolve().parent
TIMEOUT = 10


def http_json(url, token_file=None):
    req = urllib.request.Request(url)
    if token_file:
        req.add_header('Authorization', 'Bearer ' + pathlib.Path(token_file).read_text().strip())
    with urllib.request.urlopen(req, timeout=TIMEOUT) as r:
        return json.loads(r.read())


def control(cfg, *args):
    """The Gateway's owner control, as daimon-deploy reads it."""
    r = subprocess.run([cfg['gateway'], '--control', cfg['profile'], *args],
                       capture_output=True, text=True, timeout=30, check=False)
    value = json.loads(r.stdout or 'null')
    if r.returncode or not isinstance(value, dict) or value.get('ok') is not True:
        raise RuntimeError(f"control {' '.join(args)}: {(value or {}).get('error') if isinstance(value, dict) else r.stderr[-300:]}")
    return value.get('result') or {}


def canary_turn(cfg):
    """One synthetic original to the zero-quota canary target comes back
    visible (daimon-deploy's canary, deploy/daimon-deploy/canary_worker.py).
    It shows that a reply carrying the nonce is there, not that there is only
    one: exactly once is shown by the journeys (J1, J16), not here."""
    path = HERE.parent / 'deploy' / 'daimon-deploy' / 'daimon_deploy.py'
    spec = importlib.util.spec_from_file_location('daimon_deploy', path)
    deploy = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(deploy)
    receipt = deploy.canary(cfg['gateway'], cfg['profile'], cfg)
    if receipt['state'] != 'verified':
        return False, f"{receipt['state']}: {receipt.get('reason')}"
    return True, f"answered {receipt.get('nonce')} in {receipt.get('seconds')}s"


def entry_health(cfg):
    """The new core's entry answers its health with its MCP servers, plugins
    and standing identity in place."""
    health = http_json(f"http://{cfg['status']}/v1/health")
    bad = [s['name'] for s in (health.get('mcp_servers') or {}).get('servers', []) if s.get('state') != 'configured']
    bad += [p['name'] for p in (health.get('plugins') or {}).get('plugins', []) if p.get('state') != 'configured']
    ok = health.get('ok') is True and not bad and health.get('standing_identity') in (None, 'valid')
    return ok, f"ok={health.get('ok')} identity={health.get('standing_identity')} left_out={bad}"


def heartbeat_mailbox(cfg):
    """The heartbeat's lanes hold their liveness invariants, Messaging reads
    the configured inbox (docs/interaction-heartbeat.md)."""
    status = control(cfg, 'heartbeat', 'status')
    health = status.get('heartbeat_health') or {}
    matches = (status.get('producer') or {}).get('inbox_source_matches_configuration', True)
    ok = health.get('state') == 'healthy' and matches is not False
    return ok, f"state={health.get('state')} broken={health.get('broken_lanes')} inbox_matches={matches}"


def alerts_delivery(cfg):
    """Daimon Alerts is healthy and no notice waits undelivered past the bound."""
    base, token = cfg['url'].rstrip('/'), cfg['token_file']
    status = http_json(base + '/v1/status', token)
    bound = time.time() - 60 * cfg.get('max_age_minutes', 15)
    late = []
    for state in ('pending', 'uncertain'):
        page = http_json(f'{base}/v1/deliveries?state={state}&limit=100', token)
        late += [f"{state}:{d['delivery_id']}" for d in page.get('items', []) if d['created_at'] < bound]
    ok = status.get('state') == 'healthy' and not late
    return ok, f"service={status.get('state')} late={late[:5]}"


def reaper_health(cfg):
    """The units whose lease is over and that still run (docs/process-leases.md):
    a list, since each has an owner who was told, and no service is broken. A
    record that cannot be read is a failure, since nobody is told of its unit,
    and so is a unit of which systemd did not say whether it runs."""
    state = pathlib.Path(os.environ.get('XDG_STATE_HOME') or pathlib.Path.home() / '.local/state')
    at = pathlib.Path(cfg.get('dir') or state / 'daimon-lease')
    expired, unread, unknown = [], [], []
    for path in sorted(at.iterdir()) if at.exists() else ():
        if path.suffix != '.json':
            continue
        try:
            lease = _lease(path.read_bytes())
        except FileNotFoundError:
            continue  # its unit ended meanwhile
        except (OSError, ValueError, RecursionError):
            unread.append(path.name)
            continue
        hours = (time.time() - lease['expires_at'] / 1000) / 3600
        if hours < 0:
            continue
        try:
            if _runs(lease['unit'], f'file:{path}'):
                expired.append(f"{lease['unit']} of {lease['owner']}, {hours:.0f} h over")
        except (OSError, ValueError, subprocess.SubprocessError):
            unknown.append(path.name)
    return not unread and not unknown, f'expired={expired} unreadable={unread} unknown={unknown}'


def _lease(raw):
    """The record, whole, or ValueError: as `read` of the entry (units.rs)."""
    lease = json.loads(raw.decode())
    json.dumps(lease, ensure_ascii=False, allow_nan=False).encode()  # what is no JSON for the entry
    texts, numbers = ('unit', 'owner', 'purpose'), ('made_at', 'length_ms', 'began_at', 'expires_at')
    if not (isinstance(lease, dict) and all(type(lease.get(k)) is str for k in texts)
            and all(type(lease.get(k)) is int and 0 <= lease[k] < 2 ** 64 for k in numbers)):
        raise ValueError('not a lease')
    return lease


def _runs(unit, record):
    """Whether a unit of that lease runs, or ValueError where systemd does not
    say all of it. What starts a service later has the service too."""
    stem, _, kind = unit.rpartition('.')
    names = [unit, f'{stem}.service'] if kind in ('timer', 'path', 'socket') else [unit]
    r = subprocess.run(['systemctl', '--user', 'show', '--all', '--property=ActiveState,Documentation', '--', *names],
                       capture_output=True, text=True, timeout=TIMEOUT, check=False)
    said = [dict(line.split('=', 1) for line in one.splitlines()) for one in r.stdout.strip().split('\n\n')]
    if r.returncode or len(said) != len(names) or not all(one.get('ActiveState') and 'Documentation' in one for one in said):
        raise ValueError('an incomplete answer')
    return any(one['ActiveState'] not in ('inactive', 'failed') and record in one['Documentation'].split(' ') for one in said)


def signin_reachability(cfg):
    """The shared sign-in page answers with its sign-in and its recovery path
    (daimon-cluster, auth.dmn.homes): the markers are parts of that page."""
    with urllib.request.urlopen(cfg['url'], timeout=TIMEOUT) as r:
        body = r.read(65536).decode('utf-8', 'replace')
        missing = [m for m in cfg.get('markers', []) if m not in body]
        return r.status == 200 and not missing, f'http {r.status}, missing markers {missing}'


PROBES = {'canary_turn': canary_turn, 'entry_health': entry_health, 'heartbeat_mailbox': heartbeat_mailbox,
          'alerts_delivery': alerts_delivery, 'reaper_health': reaper_health, 'signin_reachability': signin_reachability}


def run(config, only=()):
    failed = False
    for name, probe in PROBES.items():
        if only and name not in only:
            continue
        cfg = config.get(name)
        start = time.time()
        if cfg is None:
            row = {'probe': name, 'state': 'not_configured'}
        else:
            try:
                ok, detail = probe(cfg)
            except Exception as e:  # noqa: BLE001 - a probe that cannot answer has failed
                ok, detail = False, f'{type(e).__name__}: {e}'[:500]
            row = {'probe': name, 'state': 'ok' if ok else 'failed', 'detail': detail}
            failed |= not ok
        row['seconds'] = round(time.time() - start, 2)
        print(json.dumps(row), flush=True)
    return failed


def main():
    args = sys.argv[1:]
    if not args:
        sys.exit(__doc__)
    only = [args[i + 1] for i, a in enumerate(args) if a == '--only']
    unknown = [o for o in only if o not in PROBES]
    if unknown:
        sys.exit(f'unknown probe: {unknown}; known: {list(PROBES)}')
    sys.exit(1 if run(json.loads(pathlib.Path(args[0]).read_text()), only) else 0)


if __name__ == '__main__':
    main()
