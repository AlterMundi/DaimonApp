#!/usr/bin/env python3
"""U11 of tests/core_journeys/j_one_update.py: a Topic of Claude, one of Codex
and one of Muse, by their production adapters over the stand-ins of routes.py,
cross with one act, each once its harness says that it is at rest. The adapters
are those beside the reference adapter.

usage: one_update.py <daimon-entry> <daimon-reference-adapter> <telecodex> <daimon-engine-flag>
"""
import json
import pathlib
import subprocess
import sys
import time

sys.path.insert(1, str(pathlib.Path(__file__).resolve().parents[1] / 'core_journeys'))
import j_one_update as one
import j_rewrite_entry as rw
import routes
from j_rewrite_entry import report, wait
from j_topic_open import crossed, host, posts


def u11():
    harnesses = {60: ('claude-agent-sdk', 'claude'), 61: ('codex', 'codex'), 62: ('acp-muse', 'muse')}
    with host() as (x, h):
        for release in ('core-one', 'core-two'):
            for program in {routes.ALL_ROUTES[route][0] for route, _ in harnesses.values()}:
                subprocess.run(['strip', '-o', h.releases / release / 'bin' / program, pathlib.Path(rw.ADAPTER).with_name(program)], check=True)
            h.sums(release)
        servers = h.entry['adapter']['mcp_servers']
        listed = json.loads(pathlib.Path(servers).read_text())
        for server in listed['servers']:
            server['harnesses'] = [harness for _, harness in harnesses.values()]
        pathlib.Path(servers).write_text(json.dumps(listed))
        for thread, (route, harness) in harnesses.items():
            program, profile, _ = routes.ALL_ROUTES[route]
            h.entry['adapter'] = {'program': f'{{release}}/bin/{program}', 'profile': profile, 'args': routes.adapter_args(route, test_faults=False), 'mcp_servers': servers}
            h.entry['conversation']['harness'] = harness
            h.model()
            try:
                one.topics(x, h, thread)
            except AssertionError:
                print((h.state / f'daimon-t{thread}/acceptance.verdict').read_text()[-1500:], file=sys.stderr)
                raise
        native = {t: one.seen(h, f't{t}')['conversations'][0] for t in harnesses}
        assert [c['harness'] for c in native.values()] == ['claude', 'codex', 'muse'], native
        before = {t: one.files(h, f't{t}') for t in harnesses}
        x.j.admit('Work behind [fixture:background=60000,reply=it goes on behind]', topic=60)
        wait('it is behind', lambda: posts(x, 60, 'it goes on behind'), 40)
        h.used('core-two')
        for t in (61, 62):
            wait(f'{t} crossed', lambda: crossed(h, f't{t}', 'core-two'), 60)
        waits = one.status(h)[0]['t60']
        assert waits['state'] == 'has not crossed' and 'background work' in waits['why'], waits
        wait('and the first, when its work ended', lambda: crossed(h, 't60', 'core-two'), 120)
        for t in harnesses:
            x.j.admit(f'And now [fixture:reply=on the other side {t}]', topic=t)
            wait('it answers', lambda: posts(x, t, f'on the other side {t}'), 40)
        time.sleep(2)
        counts = {'answers': [len(posts(x, t, f'on the other side {t}')) for t in harnesses], 'same_files': before == {t: one.files(h, f't{t}') for t in harnesses},
                  'same_sessions': all(one.seen(h, f't{t}')['conversations'][0]['native_session'] == native[t]['native_session'] for t in harnesses)}
        assert counts == {'answers': [1, 1, 1], 'same_files': True, 'same_sessions': True}, counts
        report('U11 a Topic of Claude, one of Codex and one of Muse cross with one act, each when its harness is at rest', {**counts, 'waits': waits['why']})


if __name__ == '__main__':
    u11()
