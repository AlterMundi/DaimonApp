#!/usr/bin/env python3
"""The M3 routes (core-spec §2.1 M3 gate): each production adapter, the
profile it declares and the native fixture harness that stands in for its
harness in CI. A route is what the parity soak and the M3 journeys run.

  python3 -B tests/core_routes/routes.py TARGET_DIR    # list the routes
"""
import os
import pathlib
import shutil
import sys

HERE = pathlib.Path(__file__).resolve().parent
FIXTURE = str(HERE.parent / 'native_fixtures' / 'native_fixture.py')
FIXTURES = HERE.parent / 'native_fixtures'
BRIDGE = str(HERE.parent.parent / 'adapters' / 'claude-contract' / 'agent-sdk-bridge.mjs')

# The Agent SDK the `agent-sdk` profile runs: the stand-in, or the official
# one (its sdk.mjs) when this names it. Claude is the fixture either way.
AGENT_SDK = os.environ.get('CLAUDE_AGENT_SDK_MODULE') or str(FIXTURES / 'fake_agent_sdk.mjs')

# name: (adapter executable, profile, fixture face)
ROUTES = {
    'claude-sdk': ('daimon-claude-adapter', 'sdk', 'claude-sdk'),
    # The Agent SDK profile (#1628): Node runs the bridge, the Agent SDK
    # stand-in runs the same fixture face as the Claude executable.
    'claude-agent-sdk': ('daimon-claude-adapter', 'agent-sdk', 'claude-sdk'),
    'codex': ('daimon-codex-adapter', 'app-server', 'codex'),
    'acp-goose': ('daimon-acp-adapter', 'goose', 'acp'),
    'acp-antigravity': ('daimon-acp-adapter', 'antigravity', 'agy'),
    'acp-muse': ('daimon-acp-adapter', 'muse', 'muse'),
}

# Routes run only when named (journeys.py TARGET agy-sdk): not yet in the
# soak. Antigravity over its SDK runtime (#1789): the adapter
# runs itself as the relay, and the relay runs the fake localharness.
NAMED_ROUTES = {
    'agy-sdk': ('daimon-agy-sdk-adapter', 'sdk', 'localharness'),
}
ALL_ROUTES = {**ROUTES, **NAMED_ROUTES}

def adapter_args(route, test_faults=True, target='.'):
    """The adapter's own configuration for a route: the fixture harness."""
    _, profile, face = ALL_ROUTES[route]
    if profile == 'agent-sdk':
        cli = str(FIXTURES / 'claude_sdk_cli')
        args = ['--native', shutil.which('node') or 'node', '--native-arg', BRIDGE,
                '--version-arg', BRIDGE, '--version-arg', '--version',
                '--version-arg', '--claude-executable', '--version-arg', cli,
                '--version-arg', '--version-key', '--version-arg', '{state_dir}',
                '--env', 'DAIMON_FIXTURE_STATE={state_dir}',
                '--option', f'agent-sdk={AGENT_SDK}',
                '--option', f'claude={cli}']
    elif face == 'localharness':
        args = ['--native', os.path.abspath(program(target, route)), '--native-arg', '--relay',
                '--native-arg', str(FIXTURES / 'localharness'),
                '--version-arg', '--relay-version', '--version-arg', FIXTURE,
                '--version-arg', 'version', '--version-arg', '{state_dir}',
                '--env', 'DAIMON_FIXTURE_STATE={state_dir}', '--env', 'HOME={state_dir}']
    else:
        args = ['--native', FIXTURE, '--native-arg', face, '--native-arg', '{state_dir}',
                '--version-arg', 'version', '--version-arg', '{state_dir}']
    if face.startswith('claude'):
        args += ['--env', 'CLAUDE_CONFIG_DIR={state_dir}']
    if face == 'agy':
        args += ['--env', 'DAIMON_FIXTURE_STATE={state_dir}']
    # The systemd manager of the test (tests/own_manager.py), for an adapter that
    # runs from a release: without it work-scope asks the one of the user.
    if 'OWN_MANAGER' in os.environ:
        for name in ('XDG_RUNTIME_DIR', 'DBUS_SESSION_BUS_ADDRESS'):
            args += ['--env', f'{name}={os.environ[name]}']
    if test_faults:
        args.append('--test-faults')
    return args


def program(target, route):
    return str(pathlib.Path(target) / ALL_ROUTES[route][0])


def entry_adapter(target, route):
    """The test entry's adapter entry for a route."""
    return {'program': program(target, route), 'profile': ALL_ROUTES[route][1], 'args': adapter_args(route, target=target)}


if __name__ == '__main__':
    for name, (exe, profile, face) in ROUTES.items():
        print(f'{name:16} {exe:24} --profile {profile:12} fixture {face}')
