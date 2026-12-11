#!/usr/bin/env python3
"""The M3 routes (core-spec §2.1 M3 gate): each production adapter, the
profile it declares and the native fixture harness that stands in for its
harness in CI. A route is what the parity soak and the M3 journeys run.

  python3 -B tests/core_routes/routes.py TARGET_DIR    # list the routes
"""
import pathlib
import sys

HERE = pathlib.Path(__file__).resolve().parent
FIXTURE = str(HERE.parent / 'native_fixtures' / 'native_fixture.py')

# name: (adapter executable, profile, fixture face)
ROUTES = {
    'claude-sdk': ('daimon-claude-adapter', 'sdk', 'claude-sdk'),
    'claude-console': ('daimon-claude-adapter', 'console', 'claude-console'),
    'codex': ('daimon-codex-adapter', 'app-server', 'codex'),
    'acp-qwen': ('daimon-acp-adapter', 'qwen', 'acp'),
    'acp-goose': ('daimon-acp-adapter', 'goose', 'acp'),
    'acp-antigravity': ('daimon-acp-adapter', 'antigravity', 'acp'),
    'acp-muse': ('daimon-acp-adapter', 'muse', 'acp'),
    'acp-minimax': ('daimon-acp-adapter', 'minimax', 'acp'),
}

# Options per route: a surviving console's running turn is awaited no
# longer than the journeys' turn deadline before the console is restarted.
OPTIONS = {'claude-console': ['recover-wait-ms=2000']}


def adapter_args(route, test_faults=True):
    """The adapter's own configuration for a route: the fixture harness."""
    _, _, face = ROUTES[route]
    args = ['--native', FIXTURE, '--native-arg', face, '--native-arg', '{state_dir}',
            '--version-arg', 'version', '--version-arg', '{state_dir}']
    for o in OPTIONS.get(route, []):
        args += ['--option', o]
    if test_faults:
        args.append('--test-faults')
    return args


def program(target, route):
    return str(pathlib.Path(target) / ROUTES[route][0])


def entry_adapter(target, route):
    """The test entry's adapter entry for a route."""
    return {'program': program(target, route), 'profile': ROUTES[route][1], 'args': adapter_args(route)}


if __name__ == '__main__':
    for name, (exe, profile, face) in ROUTES.items():
        print(f'{name:16} {exe:24} --profile {profile:12} fixture {face}')
