#!/usr/bin/env python3
"""Read-only conformance check of one daimon body against the fleet target.

Run on the body as its Gateway service user (the pool's owner). It reads the
Gateway TOML, the journal (SQLite, read-only), the Claude owner profile, the
console profiles and the private account pool file. It starts no service,
sends nothing and never prints an account name, credential or message text;
pool slots are named by slot only. It writes nothing itself; with
--verify-logins the broker's report may create its own state file and
`claude auth status` may refresh a slot's login, as in any pool report.
A check that cannot read its input fails with the error type instead of
stopping the run.

Checks (each one reports ok/fail with a short detail; "info" never fails):

- gateway_release       binary sha256 matches the release.json beside it, and its tag is --expect-tag
- running_gateway       the unit's MainPID executes that binary (with --unit)
- teledaimon            Gateway uses external Telegram polling and the TeleDaimon unit is active
- claude_worker         interaction-direct Claude worker with --topic-models-v1 and --session-selection-v1
- no_provider_fallback  [interaction.provider_fallback] enabled = false (no cross-provider fallback)
- general_harness       the integrating conversation is served by Claude
- new_topic_harness     every topic first seen from now on starts on Claude (interaction.new_topic_harness)
- owner_profile         owner profile names an account pool; its and the pool's Claude Code are --expect-claude
- pool                  pool file valid for the broker, failover on, at least --min-slots usable slots
                        (run on the pool host; a body served by the seat proxy is checked there)
- pool_logins           (with --verify-logins) every usable slot has a valid first-party login
- console_profiles      no console profile pins a seat: every one names the same account pool
- topics_on_claude      every topic resolves to Claude, except --keep topics
- topic_folders         every topic has its own topic folder and workspace
- linger                (with --service-user) systemd lingering, needed by resident consoles
- seat_isolation        (seat-proxied body) own private Claude directory without credentials,
                        private proxy socket, no account or pool named anywhere
- reference_drift       (with --reference) every comparable value equals the reference body's
                        report, except keys named with --option (explicit per-daimon options)
- uncertain_inputs      info: uncertain inputs per topic; they are never replayed

Exit 0 when no selected check failed, 1 otherwise, 2 on a usage error or an
unreadable Gateway TOML. --only limits the run to named checks (e.g. --only
pool); an unknown name is a usage error and a requested check that could not
run is reported as failed (not_run). The pool login report (--verify-logins)
runs only when pool_logins is selected; the pool file is always validated.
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
CHECKS = ('gateway_release', 'running_gateway', 'teledaimon', 'claude_worker', 'no_provider_fallback',
          'general_harness', 'new_topic_harness', 'owner_profile', 'pool', 'pool_logins', 'seat_isolation', 'console_profiles',
          'topics_on_claude', 'topic_folders', 'uncertain_inputs', 'linger', 'reference_drift')
# The checks each step adds; a step that fails before adding them fails every one.
STEP_CHECKS = {
    'config': ('teledaimon', 'claude_worker', 'no_provider_fallback', 'general_harness', 'new_topic_harness'),
    'owner_profile': ('owner_profile', 'pool', 'pool_logins', 'seat_isolation'),
    'topics_on_claude': ('topics_on_claude', 'topic_folders', 'uncertain_inputs'),
}


def sha256(path):
    h = hashlib.sha256()
    with open(path, 'rb') as f:
        for block in iter(lambda: f.read(1 << 20), b''):
            h.update(block)
    return h.hexdigest()


def load_pool(account_pool_script, path):
    """The broker's own pool validation, imported from the release beside this script."""
    import importlib.util
    spec = importlib.util.spec_from_file_location('account_pool', account_pool_script)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module.load_pool(path)


def run(argv, timeout=20):
    try:
        out = subprocess.run(argv, capture_output=True, text=True, timeout=timeout)
        return out.returncode, out.stdout.strip()
    except (OSError, subprocess.TimeoutExpired) as error:
        return None, type(error).__name__


class Report:
    def __init__(self):
        self.checks = []
        self.fingerprint = {}

    def add(self, name, ok, detail=None, level='fail'):
        self.checks = [c for c in self.checks if c['check'] != name]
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
    report.fingerprint.update({'release.tag': meta.get('tag'), 'release.commit': meta.get('commit')})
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
    matches = not binary or Path(exe) == Path(binary).resolve()
    report.add('running_gateway', matches, {'unit': unit, 'matches_selected_binary': matches})


def worker_profile(command):
    if '--profile' in command:
        index = command.index('--profile')
        if index + 1 < len(command):
            return command[index + 1]
    return None


def check_config(report, config, teledaimon_unit, system):
    telegram = config.get('telegram', {})
    interaction = config.get('interaction', {})
    external = telegram.get('external_polling') is True
    state = systemctl(teledaimon_unit, system, 'ActiveState') if teledaimon_unit else None
    report.add('teledaimon', external and state == 'active',
               {'external_polling': external, 'unit': teledaimon_unit, 'state': state})
    claude = interaction.get('claude_foreground', {})
    command = claude.get('worker_command', [])
    flags = {flag: flag in command for flag in ('--topic-models-v1', '--session-selection-v1')}
    report.add('claude_worker', bool(command) and claude.get('interaction_direct') is True and all(flags.values()),
               {'configured': bool(command), 'interaction_direct': claude.get('interaction_direct') is True, **flags})
    fallback_section = interaction.get('provider_fallback')
    # Released Gateways default the fallback to on when the section is absent, so
    # only an explicit enabled = false proves it off. Releases that removed the
    # fallback accept and ignore the key, so keeping it is always safe.
    fallback_on = not (isinstance(fallback_section, dict) and fallback_section.get('enabled') is False)
    report.fingerprint.update({
        'worker.flags': sorted(f for f in command if f.startswith('--') and f != '--profile'),
        'interaction.general_harness': interaction.get('general_harness', 'codex'),
        'interaction.new_topic_harness': interaction.get('new_topic_harness', 'codex'),
        'interaction.provider_fallback': fallback_on,
        'interaction.observer_model': interaction.get('observer_model'),
        'telegram.human_request_language': telegram.get('human_request_language'),
        'identity_prompt.claude_all_topics': config.get('identity_prompt', {}).get('claude_all_topics', False),
    })
    report.add('no_provider_fallback', not fallback_on,
               {'section': fallback_section is not None, 'enabled': fallback_on})
    report.add('general_harness', interaction.get('general_harness') == 'claude',
               {'general_harness': interaction.get('general_harness', 'codex')})
    report.add('new_topic_harness', interaction.get('new_topic_harness') == 'claude',
               {'new_topic_harness': interaction.get('new_topic_harness', 'codex')})
    return worker_profile(command)


def usable(account, now):
    return not (account.get('expiresAt') and account['expiresAt'] <= now) \
        and not (account.get('drainingAt') and account['drainingAt'] <= now)


def check_pool(report, profile_path, expect_claude, min_slots, verify_logins, account_pool_script):
    if not profile_path or not Path(profile_path).is_file():
        report.add('owner_profile', False, 'Claude owner profile missing')
        return None
    profile = json.loads(Path(profile_path).read_text())
    report.fingerprint.update({'claude.cliVersion': profile.get('cliVersion'), 'claude.model': profile.get('model'),
                               'claude.effort': profile.get('effort'),
                               'claude.access': 'seat_proxy' if profile.get('seatProxy') else
                               'pool' if profile.get('accountPoolFile') else 'pinned'})
    if profile.get('seatProxy'):
        check_seat_isolation(report, profile, expect_claude)
        return ('seat_proxy', profile)
    pool_path = profile.get('accountPoolFile')
    pool, pool_error = None, None
    if pool_path:
        try:
            pool = load_pool(account_pool_script, pool_path)
        except Exception as error:  # the broker's own validation, reported by type only
            pool_error = type(error).__name__
    binaries = {'profile': profile.get('binary'), 'pool': (pool or {}).get('binary')}
    versions = {}
    for name, binary in binaries.items():
        if binary:
            code, out = run([binary, '--version'])
            versions[name] = out.split(' ')[0] if code == 0 and out else None
    ok = bool(pool_path) and (expect_claude is None or (
        profile.get('cliVersion') == expect_claude and all(v == expect_claude for v in versions.values())))
    report.add('owner_profile', ok, {'account_pool': bool(pool_path), 'cliVersion': profile.get('cliVersion'),
                                     'binary_versions': versions, 'expected': expect_claude})
    if not pool_path:
        return None
    pool_path = str(Path(pool_path).resolve())
    if pool is None:
        report.add('pool', False, {'error': pool_error})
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
                   {'logins': logins, 'exit_code': code})
    return pool_path


def private_dir(path):
    try:
        info = Path(path).stat()
    except OSError:
        return False
    return Path(path).is_dir() and info.st_uid == os.getuid() and not info.st_mode & 0o077


def check_seat_isolation(report, profile, expect_claude):
    """A seat-proxied body: its own private Claude directory, no credential, no account or pool."""
    config = profile.get('configurationDirectory')
    socket_path = (profile.get('seatProxy') or {}).get('socket')
    try:
        socket_ok = Path(socket_path).is_socket() and not Path(socket_path).stat().st_mode & 0o077
    except (OSError, TypeError):
        socket_ok = False
    has_credential = bool(config) and (Path(config) / '.credentials.json').exists()
    named = [k for k in ('subscriptionEmail', 'accountPoolFile', 'apiKeyFile') if k in profile]
    code, out = run([profile['binary'], '--version']) if profile.get('binary') else (None, '')
    version = out.split(' ')[0] if code == 0 and out else None
    ok = (bool(config) and private_dir(config) and not has_credential and socket_ok and not named
          and (expect_claude is None or (profile.get('cliVersion') == expect_claude and version == expect_claude)))
    report.add('owner_profile', expect_claude is None or version == expect_claude,
               {'access': 'seat_proxy', 'cliVersion': profile.get('cliVersion'), 'binary_version': version,
                'expected': expect_claude})
    report.add('seat_isolation', ok, {'private_directory': bool(config) and private_dir(config),
                                      'credential_in_directory': has_credential, 'socket_private': socket_ok,
                                      'names_account_or_pool': named})


def check_consoles(report, console_dir, pool_path):
    pinned, other_pool, unreadable, total = [], [], [], 0
    for path in sorted(Path(console_dir).glob('*.json')) if Path(console_dir).is_dir() else []:
        if path.name == 'topics.json':
            continue
        try:
            value = json.loads(path.read_text())
        except (OSError, ValueError):
            unreadable.append(path.name)
            continue
        if not isinstance(value, dict) or 'binary' not in value:
            unreadable.append(path.name)
            continue
        total += 1
        if isinstance(pool_path, tuple):  # seat-proxied body: every console goes through the same proxy
            owner = pool_path[1]
            if (value.get('seatProxy') != owner.get('seatProxy') or 'subscriptionEmail' in value
                    or 'accountPoolFile' in value
                    or value.get('configurationDirectory') != owner.get('configurationDirectory')):
                pinned.append(path.name)
            continue
        if not value.get('accountPoolFile'):
            pinned.append(path.name)
        elif pool_path and str(Path(value['accountPoolFile']).resolve()) != pool_path:
            other_pool.append(path.name)
    report.add('console_profiles', not pinned and not other_pool and not unreadable,
               {'profiles': total, 'pinned_seat': pinned, 'other_pool': other_pool, 'unreadable': unreadable})


def check_topics(report, gw, keep):
    inventory = thm.inventory(gw, keep)['topics']
    not_claude = [{'session': t['session'], 'topic': t['topic'], 'harness': t['harness']}
                  for t in inventory if t['topic'] not in keep and t['topic'] != 0
                  and t['topic'] != gw.entry_topic and t['harness'] != 'claude']
    report.add('topics_on_claude', not not_claude, {'topics': len(inventory), 'not_claude': not_claude,
                                                    'kept': sorted(keep)})
    seen, missing = {}, []
    for t in inventory:
        if t['topic'] == 0 or t['topic'] in keep:
            continue
        if not t['topic_folder'] or not t['workspace']:
            missing.append(t['session'])
            continue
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
                        help='pool host only: run account-pool.py report --verify (may create broker state '
                             'and refresh a slot login)')
    parser.add_argument('--service-user', help='check systemd lingering for this user')
    parser.add_argument('--only', help='comma-separated check names to keep in the result')
    parser.add_argument('--reference', help="the reference body's saved report (its fingerprint is compared)")
    parser.add_argument('--option', action='append', default=[],
                        help='fingerprint key that is an explicit per-daimon option (repeatable)')
    args = parser.parse_args(argv)
    wanted = None
    if args.only:
        wanted = {name.strip() for name in args.only.split(',') if name.strip()}
        unknown = sorted(wanted - set(CHECKS))
        if not wanted or unknown:
            print(json.dumps({'schema': SCHEMA, 'error': 'unknown_check', 'checks': unknown}))
            return 2
    report = Report()
    try:
        config = tomllib.loads(Path(args.config).read_text())
    except (OSError, ValueError) as error:
        print(json.dumps({'schema': SCHEMA, 'error': type(error).__name__}))
        return 2

    def guarded(name, step, default=None):
        try:
            return step()
        except Exception as error:  # an unreadable input fails its checks, never the run
            present = {c['check'] for c in report.checks}
            for check in STEP_CHECKS.get(name, (name,)):
                if check not in present or check == name:
                    detail = {'error': type(error).__name__}
                    if check != name:
                        detail['inherited_from'] = name
                    report.add(check, False, detail)
            return default

    guarded('gateway_release', lambda: check_release(report, args.gateway_bin, args.expect_tag))
    if args.unit:
        guarded('running_gateway', lambda: check_running(report, args.unit, args.system, args.gateway_bin))
    profile = guarded('config', lambda: check_config(report, config, args.teledaimon_unit, args.system))
    script = str(Path(__file__).resolve().parents[1] / 'adapters/claude/account-pool.py')
    # The pool report (it may create broker state and refresh a slot's login) runs
    # only when pool logins were asked for and selected.
    verify = args.verify_logins and (wanted is None or 'pool_logins' in wanted)
    pool_path = guarded('owner_profile', lambda: check_pool(report, profile, args.expect_claude, args.min_slots,
                                                            verify, script))
    guarded('console_profiles', lambda: check_consoles(report, args.console_dir, pool_path))
    guarded('topics_on_claude', lambda: check_topics(
        report, thm.Gateway(args.config, args.codex_home, Path(args.console_dir) / 'topics.json'), set(args.keep)))
    if args.service_user:
        code, out = run(['loginctl', 'show-user', args.service_user, '-p', 'Linger', '--value'])
        report.add('linger', code == 0 and out == 'yes', {'user': args.service_user, 'linger': out})
    if args.reference:
        def drift():
            reference = json.loads(Path(args.reference).read_text()).get('fingerprint', {})
            options = set(args.option)
            differing = {key: {'reference': reference.get(key), 'body': report.fingerprint.get(key)}
                         for key in sorted(set(reference) | set(report.fingerprint))
                         if key not in options and reference.get(key) != report.fingerprint.get(key)}
            report.add('reference_drift', not differing, {'differs': differing, 'options': sorted(options)})
        guarded('reference_drift', drift)
    if wanted is not None:
        report.checks = [c for c in report.checks if c['check'] in wanted]
        ran = {c['check'] for c in report.checks}
        for name in sorted(wanted - ran):
            report.add(name, False, {'not_run': True})
    result = {'schema': SCHEMA, 'ok': report.ok, 'checks': report.checks, 'fingerprint': report.fingerprint}
    json.dump(result, sys.stdout, indent=2, sort_keys=True)
    sys.stdout.write('\n')
    return 0 if report.ok else 1


if __name__ == '__main__':
    raise SystemExit(main())
