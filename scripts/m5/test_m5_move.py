#!/usr/bin/env python3
"""The M5 driver's old-engine steps against a real isolated Gateway (M5
review r3): say-old reads the DaimonApp projection's result.items, links the
reply to the instruction's request and reads its full text part by part;
restore-check finds the routed instruction (literal text, source link) in the
topic's restore and the original in its source conversation by a read bounded
to its UUID (a lost clip elsewhere in the entry does not block); recall
compares whole words (ceibo77 never proves ceibo7); a role that
needs a word refuses to run without one; close counts only its own run's
relay probe. Zero model calls; the relay reaches no Telegram.

usage: test_m5_move.py <telecodex> <daimon-engine-flag>
"""
import json
import pathlib
import subprocess
import sys
import tempfile
import time

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[1] / 'tests'))
from session_requests_io import Sessions  # noqa: E402  the real old engine with topic sessions

OLD, FLAG = (str(pathlib.Path(p).resolve()) for p in sys.argv[1:3])
DRIVER = HERE / 'm5_move.py'


def main():
    tmp = tempfile.TemporaryDirectory(prefix='m5-driver-')
    root = pathlib.Path(tmp.name)
    j = Sessions(OLD, control=True)
    relay = None
    try:
        j.prepare()
        j.admit('/self#Alpha Work on the selected task.', topic=1)
        j.wait(lambda: j.instructions(7) and j.instructions(7)[0][1] == 'accepted')
        j.answer(7, 'Alpha is ready.')
        j.idle()
        chat = j.row('SELECT chat_id FROM sessions WHERE thread_id=7')[0][0]
        # The relay (no Telegram reached: no post is made), with a probe of
        # another run already in its log (M5 review r3).
        (root / 'token').write_text('0:fixture')
        relay_log = root / 'relay.log'
        relay = subprocess.Popen([sys.executable, '-B', str(HERE / 'telegram_relay.py'), '--token-file',
                                  str(root / 'token'), '--chat', str(chat), '--thread', '7', '--log', str(relay_log)])
        j.wait(lambda: relay_log.exists() and 'listen' in relay_log.read_text())
        port = json.loads(relay_log.read_text().splitlines()[0])['listen'].rsplit(':', 1)[1]
        import urllib.error
        import urllib.request
        for path in ('/bot/close-probe', '/bot/close-probe-another-run'):
            try:
                urllib.request.urlopen(f'http://127.0.0.1:{port}{path}', timeout=5)
            except urllib.error.HTTPError:
                pass
        time.sleep(1.1)
        plan = root / 'plan.json'
        plan.write_text(json.dumps({'relay_log': str(relay_log),
            'key': f'{chat}:7', 'work': str(root / 'work'), 'gateway': OLD, 'gateway_config': str(j.config),
            'flag': FLAG, 'flag_store': str(root / 'flag.sqlite'), 'selector': 'Alpha', 'floor_gb': 0,
            'turn_timeout': 60}))

        def driver(*args, ok=True, answer=None, kill=False):
            """One driver step; with answer, Alpha's fixture worker answers the
            turn the step's input starts."""
            starts = lambda: sum(1 for m in j.rpc if m.get('method') == 'turn/start'
                                 and m['params'].get('threadId') == 'native-topic-7')
            n, before = len(j.instructions(7)), starts()
            p = subprocess.Popen([sys.executable, '-B', str(DRIVER), str(plan), *args], stdout=subprocess.PIPE,
                                 stderr=subprocess.PIPE, text=True)
            if answer is not None:
                def running():
                    rows = j.instructions(7)
                    turn = len(rows) > n and json.loads(rows[-1][2]).get('local_turn')
                    return bool(turn and starts() > before
                                and j.row('SELECT status FROM turns WHERE id=?', (turn,)) == [('running',)])
                j.wait(running)
                time.sleep(0.5)
                if kill:
                    # The driver stops after the send, before it reads the reply.
                    p.kill()
                    p.wait(10)
                # The worker declares this instruction's request only.
                last = j.instructions(7)[-1]
                requests = json.loads(last[2])['requests']
                claim = {'requests': requests, 'covered': [last[0]], 'completed': requests}
                thread = 'native-topic-7'
                j.broadcast(thread, 'item/completed', {'turnId': j.runs[thread], 'item': {
                    'id': f'answer-{n}', 'type': 'agentMessage', 'phase': 'final_answer',
                    'text': answer + '\n<daimon-result>' + json.dumps(claim) + '</daimon-result>'}})
                j.broadcast(thread, 'turn/completed', {'turn': {'id': j.runs[thread], 'status': 'completed'}})
            if kill:
                return {'instruction': j.instructions(7)[-1][0]}
            stdout, stderr = p.communicate(timeout=180)
            out = json.loads(stdout.strip().splitlines()[-1]) if stdout.strip() else {}
            if (p.returncode == 0) != ok:
                print(j.row('SELECT t.id, t.status, f.reason FROM turns t LEFT JOIN turn_failure_reasons f ON f.turn_id=t.id'),
                      [m for m in j.rpc if m.get('method') in ('turn/start', 'turn/steer')][-3:], file=sys.stderr)
            assert (p.returncode == 0) == ok and out.get('ok') == ok, (args, stdout[-3000:], stderr[-2000:])
            return out

        # A role that needs a word refuses to run without it; stage words are checked.
        assert 'needs the expected word' in driver('say-old', 'What is the word?', '', 'ask-w2', ok=False)['anomaly']
        assert 'single words' in driver('stage1', '', ok=False)['anomaly']
        driver('run')
        # A reply longer than the page's preview, the word at its end: read
        # in full with presentation part.
        word = 'tamarindo42'
        long_answer = ' '.join(['The other engine kept the conversation.'] * 80) + f' The word is {word}.'
        said = driver('say-old', 'Which word did I teach you?', word, 'ask-w2', answer=long_answer)['result']
        # observe-old never gives a second verdict to the same instruction.
        again = driver('observe-old', said['instruction'], word, 'ask-w2', ok=False)['anomaly']
        assert 'no pending say-old of this run' in again, again
        assert said['answer'].endswith(f'The word is {word}.') and len(said['answer']) > 1600, len(said['answer'])
        # A reply without the word fails.
        missed = driver('say-old', 'And now?', word, 'ask-w2', ok=False, answer='I do not remember.')['anomaly']
        assert 'does not contain the expected word' in missed, (missed, j.row(
            'SELECT t.id, t.status, f.reason FROM turns t LEFT JOIN turn_failure_reasons f ON f.turn_id=t.id'),
            [(m.get('method'), m.get('params', {}).get('threadId')) for m in j.rpc][-12:],
            j.row('SELECT * FROM turns WHERE id=(SELECT max(id) FROM turns)'))
        # Recall is a whole word (M5 review r4): ceibo77 never proves ceibo7;
        # case and punctuation do not matter.
        missed = driver('say-old', 'Which word now?', 'ceibo7', 'ask-w2', ok=False,
                        answer='The word is ceibo77.')['anomaly']
        assert 'does not contain the expected word' in missed, missed
        driver('say-old', 'Which word, again?', 'ceibo7', 'ask-w1', answer='CEIBO7!')
        # An unrelated original of the entry lost its clip (as the entry's
        # known M1 voice losses): its export reports the loss, and the
        # restore-check, bounded to the UUIDs of this run, still passes.
        import sqlite3
        with sqlite3.connect(str(j.root / 'state.sqlite')) as db:
            db.execute("""INSERT INTO conversation_inputs(id,human_id,session_id,native_thread,phase,local_turn,retired,
                            doc,instance_id,created_at)
                          SELECT 'unrelated-lost-clip',human_id,session_id,native_thread,'completed',NULL,0,
                            json_set(doc,'$.voice',json('{"audio_sha256":"0000000000000000000000000000000000000000000000000000000000000000","mime":"audio/ogg"}')),
                            instance_id,created_at FROM conversation_inputs
                          WHERE session_id=(SELECT id FROM sessions WHERE thread_id=1) LIMIT 1""")
        snap = root / 'entry-snap.sqlite3'
        subprocess.run([OLD, 'continuity', 'snapshot', '--config', str(j.config), '--out', str(snap), '--floor-gb', '0'],
                       check=True, capture_output=True)
        entry = subprocess.run([OLD, 'continuity', 'export', '--store', str(snap), '--topic', f'{chat}:1', '--out',
                                str(root / 'entry.json.gz'), '--floor-gb', '0'], capture_output=True, text=True)
        assert json.loads(entry.stdout).get('conversations_with_losses'), entry.stdout[-800:]
        # The restore of Alpha holds the routed instructions, literal and
        # linked; each original is in its own (entry) conversation.
        checked = driver('restore-check')['result']
        assert checked['instructions'] == 2 and checked['sources'] == [f'{chat}:1'], checked
        # The requested UUID missing from its source conversation fails.
        first = next(json.loads(l) for l in (root / 'work' / 'moves.jsonl').open() if '"say-old"' in l)
        with sqlite3.connect(str(j.root / 'state.sqlite')) as db:
            db.execute("UPDATE conversation_inputs SET id='moved-away' WHERE id=?", (first['input'],))
        lost = driver('restore-check', ok=False)['anomaly']
        assert f'original {first["input"]} not in its source conversation' in lost, lost
        with sqlite3.connect(str(j.root / 'state.sqlite')) as db:
            db.execute("UPDATE conversation_inputs SET id=? WHERE id='moved-away'", (first['input'],))
            # The fixture's closing continuity round trip judges the whole store.
            db.execute("DELETE FROM conversation_inputs WHERE id='unrelated-lost-clip'")
        # Close binds the relay to this run: a probe named by its id, logged
        # after every record of the run. This run has no owner changes, so it
        # fails, with the relay covered and no post.
        closed = driver('close', ok=False)['anomaly']
        assert 'relay' not in closed and 'Telegram posts' not in closed, closed
        run_id = next(json.loads(l)['run'] for l in (root / 'work' / 'moves.jsonl').open()
                      if json.loads(l)['event'] == 'run.start')
        record = [json.loads(l) for l in (root / 'work' / 'moves.jsonl').open()][-1]
        assert record['event'] == 'close' and record['relay_covered'] and record['telegram_posts'] == 0, record
        probes = [json.loads(l) for l in relay_log.open() if 'probe' in l]
        assert [p['probe'] for p in probes][-1] == f'/bot/close-probe-{run_id}', probes
        # observe-old (M5 exit review): the same run recovers an input it
        # sent whose reading stopped, and closes it; an instruction this run
        # did not send, or one of an earlier run, is refused.
        driver('run')
        lost = driver('say-old', 'Which word, after the read stops?', 'ceibo7', 'ask-w2', answer='ceibo7', kill=True)
        j.wait(lambda: j.row("SELECT t.status FROM turns t WHERE t.id=(SELECT max(id) FROM turns)") == [('completed',)])
        stranger = driver('observe-old', said['instruction'], 'ceibo7', 'ask-w2', ok=False)['anomaly']
        assert 'no pending say-old of this run' in stranger, stranger
        recovered = driver('observe-old', lost['instruction'], 'ceibo7', 'ask-w2')['result']
        assert recovered['answer'] == 'ceibo7', recovered
        again = driver('observe-old', lost['instruction'], 'ceibo7', 'ask-w2', ok=False)['anomaly']
        assert 'no pending say-old of this run' in again, again
        driver('run')
        later = driver('observe-old', lost['instruction'], 'ceibo7', 'ask-w2', ok=False)['anomaly']
        assert 'no pending say-old of this run' in later, later
        print('PASS m5 driver: say-old and restore-check against an isolated Gateway')
    finally:
        if relay:
            relay.terminate()
        j.close()
        tmp.cleanup()


main()
