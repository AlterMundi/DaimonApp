#!/usr/bin/env python3
"""Native fixture harnesses for the conformance suite and the M3 journeys
(core-spec A.4, M3). Each acts out the suite's [fixture:...] directives in
a real harness's native protocol, so a production adapter is checked on its
own translation. No model, no network.

usage: native_fixture.py FACE STATE_DIR [native arguments...]
       native_fixture.py version STATE_DIR
FACE: claude-sdk | claude-console | codex | acp
"""
import json
import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
sys.dont_write_bytecode = True

from directives import owner_servers, version  # noqa: E402


def main():
    face, state, rest = sys.argv[1], sys.argv[2], sys.argv[3:]
    if face == 'version' or '--version' in rest:
        print(version(state))
        return
    if '--mcp-config' in rest:
        config = rest[rest.index('--mcp-config') + 1]  # a path, or the JSON itself
        config = config if config.startswith('{') else pathlib.Path(config).read_text()
        owner_servers(state, json.loads(config)['mcpServers'])
    if face == 'claude-sdk':
        from claude_fixture import Sdk
        Sdk(state, rest).run()
    elif face == 'claude-console':
        from claude_fixture import Console
        Console(state, rest).run()
    elif face == 'codex':
        from codex_fixture import AppServer
        AppServer(state, rest).run()
    elif face == 'acp':
        from acp_fixture import Agent
        Agent(state, rest).run()
    else:
        sys.exit(f'unknown face {face}')


if __name__ == '__main__':
    main()
