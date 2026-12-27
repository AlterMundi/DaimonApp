#!/usr/bin/env python3
"""The old engine switched off, and on again (`[engine_flag] old_engine_off`).

Everything here is synthetic: a real Gateway (the release build of the old
engine) with its fake Bot API and fake native app server, and the new core
with the reference adapter, around one flag store. Beta (100:8) has already
moved to the new core; Alpha (100:7), the general (100:1) and a Topic nobody
has served (100:55) are the old engine's.

O. off: what a person writes on Telegram (Alpha, the general, the new Topic)
   and in the app (to Alpha by name, to the general) is journaled once and in
   order, each is told plainly that it waits, no native turn starts, also
   across a restart; a Stop with nothing to stop is answered; the general's
   duties refuse with no effect; Beta answers on the new core as before.
M. while it stays off, Alpha moves to the new core by the handover: what
   waited is served there once, in order. A plain `assign` (a Topic opened on
   the new core with no history) is refused for a Topic with waiting items.
B. on again: what still waited runs on the old engine once, in order, and a
   message sent then stays behind it. Nothing of Alpha runs here.
R. the same with nobody moved: off, three messages and one from the app, on: all reach
   Alpha's native session once and in order (reversible).

C. daimon-deploy's own canary, off: its target is a conversation of the new
   core served by the production entry with the zero-quota `canary` profile.
   It verifies the Gateway's door, the journal, the entry and the answer shown
   in the app, with no turn of the old engine; with that entry gone it fails.

With `--also-bridge`, the new-core general's own journey
(j_integradora_bridge.py: heartbeat, app, commands, duties, Tribu, voice and
Stop) then runs against a Gateway with the old engine switched off.

usage: j_shutdown.py <daimon-test-entry> <daimon-reference-adapter> <telecodex>
                     <daimon-engine-flag> <daimon-continuity-bridge> [--also-bridge]
"""
import json
import os
import pathlib
import sqlite3
import subprocess
import sys
import time
import uuid

ALSO = '--also-bridge' in sys.argv
sys.argv = [a for a in sys.argv if a != '--also-bridge']
HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from j_flip_old import FLAG, Sessions2, cli, wait  # noqa: E402

SWITCH = 'old_engine_off = true\n'
WAITS = 'nothing is working on it yet'


def report(name, counts):
    print(json.dumps({'row': name, **counts}), flush=True)


def switch(x, off):
    """The operator's step: the setting, then the Gateway started again."""
    x.j.stop()
    text = x.j.config.read_text().replace(SWITCH, '')
    if off:
        text = text.replace('cross_engine = true\n', 'cross_engine = true\n' + SWITCH)
    assert (SWITCH in text) == off
    x.j.config.write_text(text)
    x.j.start()
    x.j.wait_control_socket(x.j.socket)


def natives(x):
    """What native sessions of the old engine were given: (thread, text)."""
    with x.j.lock:
        return [(r['params'].get('threadId'), '\n'.join(p.get('text', '') for p in r['params'].get('input', [])))
                for r in x.j.rpc if r.get('method') in ('turn/start', 'turn/startBoundedIfIdle', 'turn/steer', 'review/start')]


def read(x, needle, since=0):
    return sum(needle in text for _, text in natives(x)[since:])


def told(x, topic):
    return sum(WAITS in m['text'] for m, _ in list(x.j.messages) if m.get('message_thread_id') == topic)


def app(x, text):
    binding = x.j.read('presentation', 'list', '0', '0')['result']['binding']
    body = {'id': str(uuid.uuid4()), 'binding': binding, 'text': text}
    return body['id'], x.j.read('input', 'submit', json.dumps(body))['result']


def app_told(x):
    """What the app's stream shows: an answer in the general's native thread,
    or a visible notice while the general has none (as here)."""
    db = sqlite3.connect(f"file:{x.j.root / 'state.sqlite'}?mode=ro", uri=True, timeout=5)
    try:
        return sum(db.execute(q, (f'%{WAITS}%',)).fetchone()[0] for q in (
            "SELECT count(*) FROM audit_log WHERE action='canonical_routing_notice'"
            " AND json_extract(details_json,'$.visible')=1 AND json_extract(details_json,'$.text') LIKE ?",
            "SELECT count(*) FROM interaction_native_messages WHERE text LIKE ?"))
    finally:
        db.close()


def waiting(x, key):
    return [e for e in x.flag('journal', key)]


def untaken(x, key):
    db = sqlite3.connect(f'file:{x.store}?mode=ro', uri=True, timeout=5)
    try:
        return [d for d, in db.execute('SELECT dedup FROM journal WHERE conversation=? AND taken_by IS NULL', (key,))]
    finally:
        db.close()


def settle(x):
    """The seeded work of Alpha ends, so that nothing runs."""
    x.j.answer(7, 'The seeded work is done.')
    x.j.idle()


def last_served(x, since, needles, timeout=60):
    """Ends each turn that starts until every text arrived; their order."""
    threads = {}

    def pump():
        for thread, turn in list(x.j.runs.items()):
            if threads.get(thread) != turn:
                threads[thread] = turn
                time.sleep(.3)
                x.j.broadcast(thread, 'item/completed', {'turnId': turn, 'item': {
                    'id': f'a-{turn}', 'type': 'agentMessage', 'phase': 'final_answer', 'text': 'Served after the switch.'}})
                x.j.broadcast(thread, 'turn/completed', {'turn': {'id': turn, 'status': 'completed'}})
        return all(read(x, n, since) for n in needles)
    wait(f'{needles} served', pump, timeout)
    got = [text for _, text in natives(x)[since:]]
    joined = '\n'.join(got)
    return {n: read(x, n, since) for n in needles}, sorted(needles, key=joined.index) == list(needles)


def drill():
    # Only Beta is opted in to the flag, as its move needs with the engine on.
    x = Sessions2(topics='["100:8"]')
    try:
        j = x.j
        settle(x)
        x.r2(x.beta)
        switch(x, True)
        def offered():  # the menu of this start, not the one before
            return {c['command'] for c in getattr(j, 'command_menu', None) or []}
        wait('the menu of the new core', lambda: 'resume' in offered() and 'login' not in offered())
        start = len(natives(x))
        j.messages.clear()
        # Nothing waits in this Topic yet: a Stop is answered now, not kept.
        j.admit('/stop', topic=55)
        wait('the Stop is answered', lambda: any(m.get('message_thread_id') == 55 for m, _ in list(j.messages)))
        stop_told = told(x, 55)

        for text, topic in (('OFF-ALPHA-1', 7), ('OFF-ALPHA-2', 7), ('OFF-GENERAL-1', 1), ('OFF-NEW-1', 55), ('OFF-BETA-1', 8)):
            j.admit(text, topic=topic)
        wait('each was told on Telegram', lambda: told(x, 7) == 2 and told(x, 1) == 1 and told(x, 55) == 1)
        _, general = app(x, 'OFF-APP-GENERAL')
        assert general['phase'] == 'journaled', general
        _, named = app(x, '#Alpha OFF-APP-ALPHA')
        wait('told in the app', lambda: app_told(x) == 2)
        x.new.wait('Beta answers on the new core', lambda o: any(
            q['text'] == 'OFF-BETA-1' and q['outcome'] == 'settled' for q in o['originals']), timeout=30)
        def order(key):
            out = []
            for e in waiting(x, key):
                p = e['payload']
                out.append(p.get('text') or (p.get('message') or {}).get('text'))
            return out
        alpha = ['OFF-ALPHA-1', 'OFF-ALPHA-2', 'OFF-APP-ALPHA']
        before = {k: order(k) for k in (x.alpha, f'{x.chat}:1', f'{x.chat}:55')}
        # A restart changes nothing: still kept, still nothing running.
        switch(x, True)
        time.sleep(8)
        after = {k: order(k) for k in before}
        counts = {'waiting': after, 'same_after_restart': before == after,
                  'told_telegram': [told(x, t) for t in (7, 1, 55, 8)], 'told_app': app_told(x),
                  'app_alpha_phase': named.get('phase'), 'stop_kept': stop_told,
                  'old_native_turns': len(natives(x)) - start}
        assert [t.replace('#Alpha ', '') for t in after[x.alpha]] == alpha, counts
        assert after[f'{x.chat}:1'] == ['OFF-GENERAL-1', 'OFF-APP-GENERAL'] and after[f'{x.chat}:55'] == ['OFF-NEW-1'], counts
        assert counts['same_after_restart'] and counts['told_telegram'] == [2, 1, 1, 0] and counts['told_app'] == 2, counts
        assert counts['stop_kept'] == 0 and counts['old_native_turns'] == 0, counts
        report('O off: kept in order, told, no native turn; the new core answers', counts)

        # M: opening it with no history is refused; the handover takes it all.
        refused = cli(FLAG, x.store, 'assign', x.alpha, 'new', ok=False)
        new_refused = cli(FLAG, x.store, 'assign', f'{x.chat}:55', 'new', ok=False)
        x.r2(x.alpha)
        obs = x.new.wait('Alpha serves what waited', lambda o: sum(
            q['outcome'] == 'settled' and any(a in q['text'] for a in alpha) for q in o['originals']) == 3, timeout=60)
        kept = [q for q in obs['originals'] if q['conversation'] == x.alpha and any(a in q['text'] for a in alpha)]
        counts = {'assign_refused': 'engine' not in refused, 'assign_new_topic_refused': 'engine' not in new_refused,
                  'served': {a: [q['answers'] for q in kept if a in q['text']] for a in alpha},
                  'harness_read': {a: x.new_read(a) for a in alpha}, 'old_native_turns': len(natives(x)) - start}
        assert counts['assign_refused'] and counts['assign_new_topic_refused'], counts
        assert counts['served'] == {a: [1] for a in alpha} and set(counts['harness_read'].values()) == {1}, counts
        assert counts['old_native_turns'] == 0, counts
        report('M off: the handover gives the new core what waited, once', counts)

        # B: on again.
        switch(x, False)
        j.admit('ON-GENERAL-2', topic=1)
        general = ['OFF-GENERAL-1', 'OFF-APP-GENERAL', 'ON-GENERAL-2']
        j.allow_native_launch = True
        reads, in_order = last_served(x, start, general)
        fresh, _ = last_served(x, start, ['OFF-NEW-1'])
        time.sleep(3)
        reads = {n: read(x, n, start) for n in [*general, 'OFF-NEW-1']}
        counts = {'old_read': reads, 'in_order': in_order, 'alpha_on_old': sum(read(x, a, start) for a in alpha),
                  'alpha_on_new': [x.new_read(a) for a in alpha]}
        assert set(reads.values()) == {1} and in_order, (counts, natives(x)[start:])
        assert counts['alpha_on_old'] == 0 and counts['alpha_on_new'] == [1, 1, 1], counts
        report('B on again: what waited runs once, in order', counts)
    finally:
        x.close()


def reversible():
    x = Sessions2(topics='[]')
    try:
        settle(x)
        switch(x, True)
        start = len(natives(x))
        texts = [f'KEPT-{n}' for n in range(1, 4)]
        for text in texts:
            x.j.admit(text, topic=7)
        wait('told', lambda: told(x, 7) == 3)
        # And one from the app, by its name: its own again when it is on.
        app(x, '#Alpha KEPT-APP')
        texts.append('KEPT-APP')
        wait('told in the app', lambda: app_told(x) == 1)
        assert len(natives(x)) == start
        x.j.allow_native_launch = True
        switch(x, False)
        _, in_order = last_served(x, start, texts)
        time.sleep(3)
        reads = {t: read(x, t, start) for t in texts}
        left = untaken(x, x.alpha)
        assert set(reads.values()) == {1} and in_order and not left, (reads, in_order, left)
        report('R reversible: nothing kept was lost or doubled', {'old_read': reads, 'in_order': in_order, 'left': left})
    finally:
        x.close()


def canary():
    sys.path.insert(0, str(HERE.parents[1] / 'deploy' / 'daimon-deploy'))
    import daimon_deploy
    from j_flip_old import ADAPTER, ENTRY
    x, entry = Sessions2(topics='[]'), None
    try:
        settle(x)
        # One entry serves a flag store: the test's own gives way.
        x.new.kill()
        # As in production, the general has a native thread, where the app
        # shows the answers.
        with sqlite3.connect(x.j.root / 'state.sqlite', timeout=5) as db:
            db.execute("UPDATE sessions SET codex_thread_id='native-general' WHERE thread_id=1")
        # A conversation opened on the new core with no history, named Beta here.
        assert x.flag('assign', x.beta, 'new')['engine'] == 'new'
        ready = x.root / 'canary-ready.json'
        config = {
            'dir': str(x.root / 'canary'), 'adapter': {'program': ADAPTER, 'profile': 'canary', 'args': []},
            'conversation': {'id': x.beta, 'name': 'Canary', 'harness': 'reference'}, 'flag_store': x.store,
            'telegram': f'http://127.0.0.1:{x.j.telegram.server_port}/botFLIP', 'telegram_pacing_ms': 0,
            'status': '127.0.0.1:0', 'ready_file': str(ready), 'human': '100',
            'being': 'test-being', 'embodiment': 'test-body'}
        (x.root / 'canary.json').write_text(json.dumps(config))
        with open(x.root / 'canary.log', 'ab') as log:
            entry = subprocess.Popen([str(pathlib.Path(ENTRY).with_name('daimon-entry')), str(x.root / 'canary.json')],
                                     stdout=log, stderr=log)
        wait('the entry is ready', lambda: entry.poll() is None and ready.exists() and ready.read_text().strip())
        switch(x, True)
        start = len(natives(x))

        def run(timeout):
            return daimon_deploy.canary(x.j.binary, str(x.j.config), {'target': 'Beta', 'timeout_seconds': timeout})
        served = [run(60), run(60)]
        entry.kill()
        entry.wait(10)
        gone = run(8)
        counts = {'state': [r['state'] for r in served], 'served_by': [r.get('served_by') for r in served],
                  'entry_gone': gone['state'], 'old_native_turns': len(natives(x)) - start}
        assert counts == {'state': ['verified'] * 2, 'served_by': ['new_core'] * 2, 'entry_gone': 'failed',
                          'old_native_turns': 0}, (counts, served, gone)
        report('C off: the deploy canary goes through the production entry', counts)
    finally:
        if entry and entry.poll() is None:
            entry.kill()
            entry.wait(10)
        x.close()


if __name__ == '__main__':
    # J_ONLY=drill,reversible,canary runs a part (they are independent).
    for part in (drill, reversible, canary):
        if part.__name__ in os.environ.get('J_ONLY', part.__name__).split(','):
            part()
    if ALSO:
        env = {**os.environ, 'CORE_OLD_ENGINE_OFF': '1'}
        subprocess.run([sys.executable, '-B', str(HERE / 'j_integradora_bridge.py'), *sys.argv[1:3]], env=env, check=True)
    print('j_shutdown: all rows passed')
