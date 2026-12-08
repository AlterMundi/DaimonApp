#!/usr/bin/env python3
"""Read-only conformance check of one daimon body against the fleet target.

Run on the body as its Gateway service user. It reads the Gateway TOML, the
journal (SQLite, read-only), the Claude owner profile, the console profiles
and the private account pool file. It starts no service, sends nothing, writes
no file and never prints an account name, credential or message text; pool
slots are named by slot only.

Checks (each one reports ok/fail with a short detail; "info" never fails):

- gateway_release       binary sha256 matches the release.json beside it, and its tag is --expect-tag
- running_gateway       the unit's MainPID executes that binary (with --unit)
- teledaimon            TeleDaimon unit active, Gateway uses external Telegram polling
- claude_worker         interaction-direct Claude worker with --topic-models-v1 and --session-selection-v1
- no_provider_fallback  [interaction.provider_fallback] enabled = false (no cross-provider fallback)
- general_harness       the integrating conversation is served by Claude
- owner_profile         owner profile names an account pool; Claude Code version is --expect-claude
- pool                  pool file valid, failover on, at least --min-slots usable slots
- pool_logins           (with --verify-logins) every usable slot has a valid first-party login
- console_profiles      no console profile pins a seat: every one names the same account pool
- topics_on_claude      every topic resolves to Claude, except --keep topics
- topic_folders         every topic has its own topic folder and workspace
- linger                (with --service-user) systemd lingering, needed by resident consoles
- uncertain_inputs      info: uncertain inputs per topic; they are never replayed

Exit 0 when no check failed, 1 otherwise, 2 on a usage error.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import time
import tomllib

sys.path.insert(0, str(Path(__file__).resolve().parent))
import topic_harness_migration as thm  # noqa: E402

SCHEMA = 'daimon-gateway.fleet-body-check/v1'


def sha256(path):
    h = hashlib.sha256()
    with open(path, 'rb') as f:
        for block in iter(lambda: f.read(1 << 20), b''):
            h.update(block)
    return h.hexdigest()


def run(argv, timeout=20):
    try:
        out = subprocess.run(argv, capture_output=True, text=True, timeout=timeout)
        return out.returncode, out.stdout.strip()
    except (OSError, subprocess.TimeoutExpired) as error:
        return None, type(error).__name__


class Report:
    def __init__(self):
        self.checks = []

    def add(self, name, ok, detail=None, level='fail'):
        self.checks.append({'check': name, 'ok': bool(ok), 'level': 'info' if level == 'info' else 'fail',
                            'detail': detail})

    @property
    def ok(self):
        return all(c['ok'] for c in self.checks if c['level'] == 'fail')


def systemctl(unit, system, prop):
    argv = ['systemctl'] + ([] if system else ['--user']) + ['show', unit, '-p', prop, '--value']
    code, out = run(argv)
    return out if code == 0 else None


def check_release(report, binary, expect_tag):
    if not binary:
        report.add('gateway_release', False, 'no Gateway binary given (--gateway-bin)')
        return
    binary = Path(binary)
    meta_path = binary.parent / 'release.json'
    if not binary.is_file() or not meta_path.is_file():
        report.add('gateway_release', False, 'binary or release.json missing')
        return
    meta = json.loads(meta_path.read_text())
    ok = meta.get('sha256') == sha256(binary) and (expect_tag is None or meta.get('tag') == expect_tag)
    report.add('gateway_release', ok, {'tag': meta.get('tag'), 'commit': meta.get('commit'),
                                       'expected': expect_tag, 'sha256_matches': meta.get('sha256') == sha256(binary)})


def check_running(report, unit, system, binary):
    pid = systemctl(unit, system, 'MainPID')
    if not pid or pid == '0':
        report.add('running_gateway', False, {'unit': unit, 'state': 'not running'})
        return
    try:
        exe = os.readlink(f'/proc/{pid}/exe')
    except OSError as error:
        report.add('running_gateway', False, {'unit': unit, 'error': type(error).__name__})
        return
    report.add('running_gateway', not binary or Path(exe) == Path(binary).resolve(), {'unit': unit, 'exe': exe})


def worker_profile(command):
    if '--profile' in command:
        index = command.index('--profile')
        if index + 1 < len(command):
            return command[index + 1]
    return None


def check_config(report, config, teledaimon_unit, system):
    telegram = config.get('telegram', {})
    interaction = config.get('interaction', {})
    external = telegram.get('external_polling') is True or telegram.get('enabled') is False
    state = systemctl(teledaimon_unit, system, 'ActiveState') if teledaimon_unit else None
    report.add('teledaimon', external and (teledaimon_unit is None or state == 'active'),
               {'external_polling': external, 'unit': teledaimon_unit, 'state': state})
    claude = interaction.get('claude_foreground', {})
    command = claude.get('worker_command', [])
    flags = {flag: flag in command for flag in ('--topic-models-v1', '--session-selection-v1')}
    report.add('claude_worker', bool(command) and claude.get('interaction_direct') is True and all(flags.values()),
               {'configured': bool(command), 'interaction_direct': claude.get('interaction_direct') is True, **flags})
    fallback = interaction.get('provider_fallback', {})
    report.add('no_provider_fallback', fallback.get('enabled') is False,
               {'provider_fallback_enabled': fallback.get('enabled', True)})
    report.add('general_harness', interaction.get('general_harness') == 'claude',
               {'general_harness': interaction.get('general_harness', 'codex')})
    return worker_profile(command)


def usable(account, now):
    return not (account.get('expiresAt') and account['expiresAt'] <= now) \
        and not (account.get('drainingAt') and account['drainingAt'] <= now)


def check_pool(report, profile_path, expect_claude, min_slots, verify_logins, account_pool_script):
    if not profile_path or not Path(profile_path).is_file():
        report.add('owner_profile', False, 'Claude owner profile missing')
        return None
    profile = json.loads(Path(profile_path).read_text())
    pool_path = profile.get('accountPoolFile')
    version = None
    if profile.get('binary'):
        code, out = run([profile['binary'], '--version'])
        version = out.split(' ')[0] if code == 0 and out else None
    ok = bool(pool_path) and (expect_claude is None or (profile.get('cliVersion') == expect_claude
                                                        and version == expect_claude))
    report.add('owner_profile', ok, {'account_pool': bool(pool_path), 'cliVersion': profile.get('cliVersion'),
                                     'binary_version': version, 'expected': expect_claude})
    if not pool_path:
        return None
    try:
        pool = json.loads(Path(pool_path).read_text())
    except (OSError, ValueError) as error:
        report.add('pool', False, {'error': type(error).__name__})
        return pool_path
    now = int(time.time())
    accounts = pool.get('accounts', [])
    slots = [a.get('slot', f'slot-{i + 1}') for i, a in enumerate(accounts)]
    live = [slots[i] for i, a in enumerate(accounts) if usable(a, now)]
    mode = oct(Path(pool_path).stat().st_mode & 0o777)
    report.add('pool', pool.get('failover') is True and len(live) >= min_slots and mode == '0o600',
               {'failover': pool.get('failover') is True, 'slots': slots, 'usable': live,
                'min_slots': min_slots, 'mode': mode})
    if verify_logins:
        code, out = run([sys.executable, '-B', account_pool_script, 'report', pool_path, '--verify'], timeout=120)
        try:
            data = json.loads(out)
            rows = data.get('slots', data if isinstance(data, list) else [])
            logins = {r.get('slot'): r.get('login') for r in rows if isinstance(r, dict)}
        except ValueError:
            logins = {}
        report.add('pool_logins', code == 0 and all(logins.get(s) == 'valid' for s in live),
                   {'logins': logins})
    return pool_path


def check_consoles(report, console_dir, pool_path):
    pinned, other_pool, total = [], [], 0
    for path in sorted(Path(console_dir).glob('*.json')) if Path(console_dir).is_dir() else []:
        if path.name == 'topics.json':
            continue
        try:
            value = json.loads(path.read_text())
        except ValueError:
            continue
        if not isinstance(value, dict) or 'binary' not in value:
            continue
        total += 1
        if 'accountPoolFile' not in value:
            pinned.append(path.name)
        elif pool_path and value['accountPoolFile'] != pool_path:
            other_pool.append(path.name)
    report.add('console_profiles', not pinned and not other_pool,
               {'profiles': total, 'pinned_seat': pinned, 'other_pool': other_pool})


def check_topics(report, gw, keep):
    inventory = thm.inventory(gw, keep)['topics']
    not_claude = [{'session': t['session'], 'topic': t['topic'], 'harness': t['harness']}
                  for t in inventory if t['topic'] not in keep and t['topic'] != 0
                  and t['topic'] != gw.entry_topic and t['harness'] != 'claude']
    report.add('topics_on_claude', not not_claude, {'topics': len(inventory), 'not_claude': not_claude,
                                                    'kept': sorted(keep)})
    seen, missing = {}, []
    for t in inventory:
        if t['topic'] == 0:
            continue
        if not t['topic_folder']:
            missing.append(t['session'])
        seen.setdefault(t['workspace'], []).append(t['session'])
    shared = {w: s for w, s in seen.items() if len(s) > 1}
    report.add('topic_folders', not missing and not shared,
               {'without_folder': missing, 'shared_workspaces': len(shared),
                'sessions_in_shared': sorted(x for s in shared.values() for x in s)})
    uncertain = {t['session']: len(t['uncertain_inputs']) for t in inventory if t['uncertain_inputs']}
    report.add('uncertain_inputs', True, {'per_session': uncertain, 'replayed': False}, level='info')


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument('--config', required=True, help='the Gateway TOML the body serves')
    parser.add_argument('--gateway-bin', help='the selected release binary')
    parser.add_argument('--expect-tag', help='release tag the fleet serves, e.g. gateway-2026.12.08.9')
    parser.add_argument('--expect-claude', help='Claude Code version the fleet serves, e.g. 2.1.325')
    parser.add_argument('--unit', help='Gateway unit name')
    parser.add_argument('--teledaimon-unit', help='TeleDaimon unit name')
    parser.add_argument('--system', action='store_true', help='units are system units (default: user units)')
    parser.add_argument('--console-dir', default=str(Path.home() / '.config/dm-claude-console'))
    parser.add_argument('--codex-home', default=str(Path.home() / '.codex'))
    parser.add_argument('--keep', type=int, action='append', default=[],
                        help='topic deliberately kept on another harness (repeatable)')
    parser.add_argument('--min-slots', type=int, default=2)
    parser.add_argument('--verify-logins', action='store_true',
                        help='also run account-pool.py report --verify (reads login state only)')
    parser.add_argument('--service-user', help='check systemd lingering for this user')
    args = parser.parse_args(argv)
    report = Report()
    try:
        config = tomllib.loads(Path(args.config).read_text())
    except (OSError, ValueError) as error:
        print(json.dumps({'schema': SCHEMA, 'error': type(error).__name__}))
        return 2
    check_release(report, args.gateway_bin, args.expect_tag)
    if args.unit:
        check_running(report, args.unit, args.system, args.gateway_bin)
    profile = check_config(report, config, args.teledaimon_unit, args.system)
    script = str(Path(__file__).resolve().parents[1] / 'adapters/claude/account-pool.py')
    pool_path = check_pool(report, profile, args.expect_claude, args.min_slots, args.verify_logins, script)
    check_consoles(report, args.console_dir, pool_path)
    gw = thm.Gateway(args.config, args.codex_home, Path(args.console_dir) / 'topics.json')
    check_topics(report, gw, set(args.keep))
    if args.service_user:
        code, out = run(['loginctl', 'show-user', args.service_user, '-p', 'Linger', '--value'])
        report.add('linger', code == 0 and out == 'yes', {'user': args.service_user, 'linger': out})
    result = {'schema': SCHEMA, 'ok': report.ok, 'checks': report.checks}
    json.dump(result, sys.stdout, indent=2, sort_keys=True)
    sys.stdout.write('\n')
    return 0 if report.ok else 1


if __name__ == '__main__':
    raise SystemExit(main())
