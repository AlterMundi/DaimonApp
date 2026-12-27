#!/usr/bin/env python3
"""J5 (C5, C8; F6) and J7 (C8; F4): goals keep objective, status and
authorship and the session controls its goal inside and outside a turn; the
human stops one conversation and sees it stop while the others go on; a
pause survives restart and lease expiry; on an adapter without native
interrupt the turn is still stopped. The combined J5/J7 sequence runs in the
stop-hook form (a harness whose continuation is asked of the core by a stop
hook, the form named in the core plan's M1 review)."""
import time

from harness import OTHER, TOPIC, Entry, binaries, check_j1_invariants, run

ENTRY, ADAPTER = binaries()


def goal(obs, conv):
    return next((g for g in obs['goals'] if g['conversation'] == conv), None)


def continuations(obs, conv):
    return [t for t in obs['turns'] if t['continuation'] and t['conversation'] == conv]


def goals_inside_and_outside_a_turn():
    e = Entry(ENTRY, ADAPTER)
    try:
        e.bot.send(*TOPIC, '/goal Write the human report')
        obs = e.wait('human goal', lambda o: (goal(o, 'topic') or {}).get('objective') == 'Write the human report')
        g = goal(obs, 'topic')
        assert g['updated_by'] == {'kind': 'human', 'id': '100'} and g['status'] == 'active'
        # Outside any turn, the session reads and replaces its goal.
        reply = e.controller('topic', {'op': 'goal_get'})
        assert reply['goal']['objective'] == 'Write the human report', reply
        reply = e.controller('topic', {'op': 'goal_set', 'objective': 'Session objective'})
        assert reply['reply'] == 'ok', reply
        obs = e.observe()
        assert goal(obs, 'topic')['updated_by'] == {'kind': 'conversation', 'id': 'topic'}
        # Inside a turn: the session sets its goal, continues while it makes
        # progress and completes it by its own decision.
        u, _ = e.bot.send(*OTHER, 'Start [fixture:goal=Draft three sections,finish_after=3]')
        obs = e.wait('goal completed by the session', lambda o: (goal(o, 'other') or {}).get('status') == 'complete', timeout=20)
        assert len(continuations(obs, 'other')) == 3
        assert e.telegram_original(obs, u)['answers'] == 1
        assert sum('Continuing goal' in m['text'] for m in e.bot.messages(*OTHER)) >= 1 or e.wait('continuations visible', lambda o: sum('Continuing goal' in m['text'] for m in e.bot.messages(*OTHER)) == 3)
    finally:
        e.close()


def combined_sequence_stop_hook_form():
    """Hook ready to continue, a correction arrives, the human pauses, a
    stale continuation arrives late, the Gateway restarts: the pause holds,
    zero later continuations, one answer to the correction."""
    e = Entry(ENTRY, ADAPTER, profile='stop-hook')
    try:
        u, _ = e.bot.send(*TOPIC, 'Start [fixture:goal=Finish the chapter,hook_delay=1200]')
        e.wait_outcome(lambda o: e.telegram_original(o, u), 'settled')
        c, _ = e.bot.send(*TOPIC, 'Correction: use the second outline')
        e.bot.send(*TOPIC, '/pause')
        e.wait('paused', lambda o: (goal(o, 'topic') or {}).get('status') == 'paused')
        e.wait_outcome(lambda o: e.telegram_original(o, c), 'settled')
        time.sleep(1.5)   # the stale continuation arrives
        e.kill()
        e.start()
        time.sleep(1.5)
        obs = e.observe()
        assert goal(obs, 'topic')['status'] == 'paused', 'the pause did not hold'
        assert continuations(obs, 'topic') == [], 'a continuation ran'
        assert e.telegram_original(obs, c)['answers'] == 1
        shown = [m for m in e.bot.messages(*TOPIC) if e.telegram_original(obs, c)['id'] in m.get('x_covers', []) and m['x_kind'] == 'answer']
        assert len(shown) == 1, f'{len(shown)} answers to the correction'
        check_j1_invariants(e, obs)
    finally:
        e.close()


def stop_one_conversation():
    e = Entry(ENTRY, ADAPTER)
    try:
        u1, _ = e.bot.send(*TOPIC, 'Long work [fixture:hold]')
        u2, _ = e.bot.send(*OTHER, 'Other work [fixture:slow=1500]')
        e.wait('both running', lambda o: len([t for t in o['turns'] if t['state'] == 'running']) == 2)
        # Set while a turn runs (set on an idle conversation it would start
        # at once), so the Stop pauses an active goal.
        e.bot.send(*TOPIC, '/goal Keep working')
        e.wait('goal set', lambda o: (goal(o, 'topic') or {}).get('objective') == 'Keep working')
        e.bot.send(*TOPIC, '/stop')
        obs = e.wait_outcome(lambda o: e.telegram_original(o, u1), 'interrupted')
        e.wait('stop visible', lambda o: any(m['text'].startswith('Stopped') for m in e.bot.messages(*TOPIC)))
        other = next(t for t in obs['turns'] if e.telegram_original(obs, u2)['id'] in t['originals'])
        assert other['state'] == 'running', 'the other conversation was stopped too'
        e.wait_outcome(lambda o: e.telegram_original(o, u2), 'settled')
        held, _ = e.bot.send(*TOPIC, 'While stopped')
        e.wait_outcome(lambda o: e.telegram_original(o, held), 'held')
        # The stop and the paused goal survive a restart and every lease.
        e.kill()
        e.start()
        time.sleep(1.5)
        obs = e.observe()
        assert e.telegram_original(obs, held)['outcome'] == 'held'
        assert goal(obs, 'topic')['status'] == 'paused'
        assert e.received(e.telegram_original(obs, u1)['id']) == 1, 'the interrupted original was replayed'
        e.bot.send(*TOPIC, '/resume')
        obs = e.wait_outcome(lambda o: e.telegram_original(o, held), 'settled')
        # The Resume resumes the goal its Stop paused (#1881).
        assert goal(obs, 'topic')['status'] == 'active', 'the goal the Stop paused stayed paused'
        check_j1_invariants(e, obs)
    finally:
        e.close()


def stop_without_native_interrupt():
    e = Entry(ENTRY, ADAPTER, profile='end-worker')
    try:
        u1, _ = e.bot.send(*TOPIC, 'Long work [fixture:hold]')
        u2, _ = e.bot.send(*OTHER, 'Other work [fixture:slow=1200]')
        e.wait('both running', lambda o: len([t for t in o['turns'] if t['state'] == 'running']) == 2)
        e.bot.send(*TOPIC, '/stop')
        obs = e.wait_outcome(lambda o: e.telegram_original(o, u1), 'interrupted')
        turn = next(t for t in obs['turns'] if e.telegram_original(obs, u1)['id'] in t['originals'])
        assert turn['result']['result'] == 'interrupted' and turn['result']['cause']['cause'] == 'worker_ended', turn['result']
        # Review M2-r2 point 1: "Stopping" at the request, "Stopped" once,
        # after the host observed the end of the worker.
        e.wait('stopped visible', lambda o: any(m['text'].startswith('Stopped') for m in e.bot.messages(*TOPIC)))
        texts = [m['text'] for m in e.bot.messages(*TOPIC)]
        assert sum(t.startswith('Stopped') for t in texts) == 1, texts
        assert next(i for i, t in enumerate(texts) if t.startswith('Stopping')) < next(i for i, t in enumerate(texts) if t.startswith('Stopped')), texts
        obs = e.wait_outcome(lambda o: e.telegram_original(o, u2), 'settled')
        assert e.telegram_original(obs, u2)['answers'] == 1
    finally:
        e.close()


def stop_state(obs, conv):
    return next(c for c in obs['conversations'] if c['id'] == conv)['stop_state']


def stop_with_late_prepared():
    """Review M2-2: the stop arrives while the adapter is still preparing;
    its Prepared arrives after the stop. Nothing is committed, another
    conversation keeps working, and "Stopped" is said once, on confirmation."""
    e = Entry(ENTRY, ADAPTER)
    try:
        u1, _ = e.bot.send(*TOPIC, 'Prepared late [fixture:slow_prepare=500,slow_interrupt=1500]')
        e.wait('preparing', lambda o: any(t['state'] == 'preparing' for t in o['turns']))
        e.bot.send(*TOPIC, '/stop')
        e.wait('stopping', lambda o: stop_state(o, 'topic') == 'stopping')
        u2, _ = e.bot.send(*OTHER, 'The other conversation goes on')
        e.wait_outcome(lambda o: e.telegram_original(o, u2), 'settled')
        obs = e.wait('stopped', lambda o: stop_state(o, 'topic') == 'stopped')
        time.sleep(1.0)
        obs = e.observe()
        o1 = e.telegram_original(obs, u1)
        assert o1['outcome'] == 'held', o1['outcome']
        assert e.received(o1['id']) == 0, 'committed to the harness after the stop'
        assert all(a['state'] == 'not_sent' for a in o1['attempts']), o1['attempts']
        e.wait('stopped visible', lambda o: any(m['text'].startswith('Stopped') for m in e.bot.messages(*TOPIC)))
        assert len([m for m in e.bot.messages(*TOPIC) if m['text'].startswith('Stopped')]) == 1
    finally:
        e.close()


def stop_confirmed_late():
    """Review M2-2: an adapter slow to confirm the interrupt; the human sees
    "Stopping" at once and "Stopped" only after the confirmation. A resume
    before that is refused, and says so wherever it was asked."""
    # The adapter confirms within the grace: its worker is not ended for it.
    e = Entry(ENTRY, ADAPTER, core={'turn_deadline_ms': 20000, 'interrupt_grace_ms': 8000, 'retry_backoff_ms': 400})
    try:
        u1, _ = e.bot.send(*TOPIC, 'Long work [fixture:hold,slow_interrupt=3000]')
        e.wait('running', lambda o: any(t['state'] == 'running' for t in o['turns']))
        e.bot.send(*TOPIC, '/stop')
        e.wait('stopping visible', lambda o: any(m['text'].startswith('Stopping') for m in e.bot.messages(*TOPIC)))
        # Until its other store has the stop too, the test entry refuses with the error of a store.
        said = []
        e.wait('the stop in both stores', lambda o: said.append(e.control('topic', 'resume')) or said[-1].get('error') != 'adapter process')
        refused = said[-1]
        assert 'still stopping: the current turn was asked to stop' in refused.get('error', ''), refused
        e.bot.send(*TOPIC, '/resume')
        e.wait('the refusal visible', lambda o: any(m['text'].startswith('Not resumed: the current turn') for m in e.bot.messages(*TOPIC)))
        obs = e.observe()
        assert stop_state(obs, 'topic') == 'stopping', [m['text'] for m in e.bot.messages(*TOPIC)]
        assert not any(m['text'].startswith('Stopped') for m in e.bot.messages(*TOPIC)), 'stopped before confirmation'
        u2, _ = e.bot.send(*OTHER, 'Meanwhile')
        e.wait_outcome(lambda o: e.telegram_original(o, u2), 'settled')
        e.wait_outcome(lambda o: e.telegram_original(o, u1), 'interrupted')
        e.wait('stopped visible', lambda o: any(m['text'].startswith('Stopped') for m in e.bot.messages(*TOPIC)))
        texts = [m['text'] for m in e.bot.messages(*TOPIC)]
        assert next(i for i, t in enumerate(texts) if t.startswith('Stopping')) < next(i for i, t in enumerate(texts) if t.startswith('Stopped'))
        assert sum(t.startswith('Not resumed') for t in texts) == 1, texts
        assert e.control('topic', 'resume').get('ok'), 'not resumed once it stopped'
        u3, _ = e.bot.send(*TOPIC, 'And now')
        e.wait_outcome(lambda o: e.telegram_original(o, u3), 'settled')
    finally:
        e.close()


run([
    ('J7 stop with a late Prepared commits nothing', stop_with_late_prepared),
    ('J7 stopped only on confirmation', stop_confirmed_late),
    ('J5 goals inside and outside a turn', goals_inside_and_outside_a_turn),
    ('J5/J7 combined sequence, stop-hook form', combined_sequence_stop_hook_form),
    ('J7 stop one conversation; pause survives restart', stop_one_conversation),
    ('J7 stop without native interrupt', stop_without_native_interrupt),
])
