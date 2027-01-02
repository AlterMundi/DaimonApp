#!/usr/bin/env python3
"""The Gateway goes back to the release before, and comes here again, on the same
store and with the same configuration file: the host of j_topic_open.py, which
says what of it is not real, where only the Gateway's own program changes.

G1. the release before serves, then this one, then that one again, and this one:
    each answers a person in a Topic opened before and opens one that they create
    meanwhile, and each shows the same of a conversation that stays as text.
    Nobody writes in the configuration file, which has settings that this release
    does not read any more; no table goes and no turn that was there.

usage: gateway_rollback.py <daimon-entry> <daimon-reference-adapter> <telecodex> <daimon-engine-flag> OLD_TELECODEX
OLD_TELECODEX is the `telecodex` of the release before.
"""
import pathlib
import sys

OLD = pathlib.Path(sys.argv.pop(5)).resolve()
sys.path[1:1] = [str(pathlib.Path(__file__).resolve().parents[n]) + d for n, d in ((1, '/core_journeys'), (1, ''), (2, ''))]
from dashboard.provider import control  # noqa: E402
from j_topic_open import ask, gateway_alerts, host, person_opens, posts, report, sql_read, sql_write, wait  # noqa: E402

# What installed files have and a later release does not read: in its section,
# or in the one that `gateway_alerts` writes.
RETIRED = {'interaction': 'handoff_acknowledgement_topics = [7]\n', 'engine_flag': 'old_engine_off = true\n'}


def g1():
    with host() as (x, h):
        store, new = x.j.root / 'state.sqlite', x.j.binary
        tables = lambda: {name for name, in sql_read(store, "SELECT name FROM sqlite_master WHERE type = 'table'")}  # noqa: E731

        def text():
            """What the app is given of the conversation that stays as text, and the turns that it had."""
            session = sql_read(store, 'SELECT id FROM sessions WHERE thread_id = 7')[0][0]
            items, page = [], {'after': 0, 'more': True}
            while page['more']:
                page = control(str(x.j.socket), command=f'input stream {page["after"]}')
                items += [(i['kind'], i['text']) for i in page['items'] if i['session_id'] == session and i['text']]
            return items, sql_read(store, f'SELECT id, status FROM turns WHERE session_id = {session} ORDER BY id')
        more, _, _ = gateway_alerts(x)
        sql_write(store, "INSERT INTO turns(session_id, from_user_id, prompt, status, assistant_text, started_at, completed_at) SELECT id, 100, 'Hello', 'completed',"
                  " 'Hello from before', '2026-11-01T00:00:00Z', '2026-11-01T00:00:05Z' FROM sessions WHERE thread_id = 7")
        x.j.stop()
        settings = x.j.config.read_text()
        for section, line in RETIRED.items():
            assert settings.count(f'[{section}]\n') == 1
            settings = settings.replace(f'[{section}]\n', f'[{section}]\n{line}')
        x.j.config.write_text(settings + more)
        x.j.binary = OLD
        x.j.start()
        x.j.wait_control_socket(x.j.socket)
        installed, had, lived = x.j.config.read_bytes(), tables(), text()
        assert all(line.encode() in installed for line in RETIRED.values()) and lived[0], lived
        person_opens(x, 60, 'Garden')
        ask(x, h, 60, 'the garden is open')
        seen = {}
        for n, (name, program) in enumerate((('this one', new), ('the one before', OLD), ('this one again', new)), 1):
            x.j.stop()
            x.j.binary = program
            x.j.start()
            x.j.wait_control_socket(x.j.socket)
            x.j.admit(f'And now? [fixture:reply=served by number {n}]', topic=60)
            wait(f'{name} gives it to the Topic opened before', lambda n=n: posts(x, 60, f'served by number {n}'), 90)
            person_opens(x, 60 + n, f'Room {n}')
            ask(x, h, 60 + n, f'room {n} is open')
            seen[name] = {'file': x.j.config.read_bytes() == installed, 'tables': sorted(had - tables()), 'text': text() == lived, 'answers': len(posts(x, 60, f'served by number {n}')), 'alerts': h.told()}
            had |= tables()
        assert all(one == {'file': True, 'tables': [], 'text': True, 'answers': 1, 'alerts': []} for one in seen.values()), seen
        report('G1 the Gateway goes back to the release before on the same store and the same file, and serves, and comes here again', seen)


if __name__ == '__main__':
    g1()
