#!/usr/bin/env python3
"""Native fixture harnesses for the conformance suite and the M3 journeys
(core-spec A.4, M3). Each acts out the suite's [fixture:...] directives in
a real harness's native protocol, so a production adapter is checked on its
own translation. No model, no network.

usage: native_fixture.py FACE STATE_DIR [native arguments...]
       native_fixture.py version STATE_DIR
       native_fixture.py usage --json    (Antigravity's, state in DAIMON_FIXTURE_STATE)
FACE: claude-sdk | claude-console | codex | goose | agy | muse
"""
import pathlib
import resource
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
sys.dont_write_bytecode = True

from directives import version  # noqa: E402


def main():
    face, state, rest = sys.argv[1], sys.argv[2], sys.argv[3:]
    # A check may limit what its adapter can write; the harness is not meant.
    hard = resource.getrlimit(resource.RLIMIT_FSIZE)[1]
    resource.setrlimit(resource.RLIMIT_FSIZE, (hard, hard))
    if face == 'version' or '--version' in rest:
        print(version(state))
        return
    if face == 'claude-sdk':
        from claude_fixture import Sdk
        Sdk(state, rest).run()
    elif face == 'claude-console':
        from claude_fixture import Console
        Console(state, rest).run()
    elif face == 'codex':
        from codex_fixture import AppServer
        AppServer(state, rest).run()
    elif face == 'goose':
        from goose_fixture import Goose
        Goose(state, rest).run()
    elif face == 'agy':
        from agy_fixture import Agy
        Agy(state, rest).run()
    elif face == 'muse':
        from muse_fixture import Muse
        Muse(state, rest).run()
    elif face == 'usage':
        from agy_fixture import usage
        usage()
    else:
        sys.exit(f'unknown face {face}')


if __name__ == '__main__':
    main()
