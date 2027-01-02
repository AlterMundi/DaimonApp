#!/usr/bin/env python3
"""The two brakes around what a microphone heard (#2189): nothing that was heard,
nor a request made on it, comes to a release that would lose where it was heard. The entries are D10's of
j_direct.py (Alpha hears, asks Beta, and Beta asks Gamma), each started with the
programs of this release or of the earlier one, as its launcher would.

B1. the request comes to Beta while it is down, so Beta has nothing of it yet. No
    conversation of the host goes back while it is open: each says which it is,
    and the way out. Beta opens here, and both read where it was heard. A person
    closes it, all go back, and the earlier release answers. Here again Beta has
    where it was heard, as it was.
B2. Beta is served by an earlier release. Nothing heard is taken, whoever is
    named, and it is said which conversation is the reason; nor while that
    release is installed, which is named. With Beta closed and that one retired
    it is taken. The same with each MID_BIN.
B3. Beta goes back after it was heard and before Alpha asks: Beta is given
    nothing, and Alpha is told why. What is heard and an alert under the id of
    what it is told, before or after it, are other things: all are there, once.
B4. an alert has any id. Those that the earlier release had, or took with its entry
    down, are here once, also the ones called `heard:` or `gone_back:`; and those
    taken here are there once when the conversation goes back. The same with each
    MID_BIN.

usage: heard_brakes.py <daimon-test-entry> <daimon-reference-adapter> OLD_BIN [MID_BIN ...]
OLD_BIN is the `bin` of a release, or its programs, from before `heard`; MID_BIN
of one that has it, and not these brakes.
"""
import json
import pathlib
import subprocess
import sys
import time

sys.path[1:1] = [str(pathlib.Path(__file__).resolve().parents[1] / 'core_journeys')]
from harness import Releases, run  # noqa: E402
from j_direct import asked, flag_cli, pair, rows, script  # noqa: E402
from j_files import BIN, wait  # noqa: E402

OLD, *MIDS = (pathlib.Path(p).resolve() for p in sys.argv[3:])
ORIGIN = 'asked on what the microphone table in kitchen heard'


def number(bins):
    done = subprocess.run([str(bins / 'daimon-entry'), 'takes-over', '/dev/null/entry.json'], capture_output=True, text=True, timeout=30)
    return json.loads(done.stdout)['state']


def down(node):
    node.entry.kill()
    node.entry.wait(10)


def back(node, to=OLD):
    """Whether this conversation may go to the earlier release, its entry down: what blocks it. Where nothing does, it is left for it."""
    done = subprocess.run([str(BIN / 'daimon-entry'), 'rollback-check', str(node.root / 'entry.json'), '--for', str(number(to))],
                          capture_output=True, text=True, timeout=60)
    said = json.loads(done.stdout)
    assert 'error' not in said and said['ok'] is (done.returncode == 0), said
    return said['blockers']


def hears(flag, id, text, to=None):
    given = {'text': text, 'place': 'kitchen', 'microphone': 'table', 'at': int(time.time() * 1000), 'seems': 'Ana'}
    done = subprocess.run([str(BIN / 'daimon-engine-flag'), str(flag), 'heard', *([to.key] if to else []), id, json.dumps(given)],
                          capture_output=True, text=True, timeout=30)
    return json.loads(done.stdout).get('error') if done.returncode else None


def chain(alpha):
    """What Alpha hears: it asks Beta, which asks Gamma."""
    forwards = script(alpha, 'f', '[fixture:consult=Gamma]')
    return f'Turn off the lights [fixture:consult=Beta,consulted_script={forwards}]'


def reads_origin(node):
    return [f for f in (node.root / 'entry').rglob('native-*.json') if ORIGIN in f.read_text()]


def origin(node):
    """Where what it was asked was heard, by its store."""
    with_it = [json.loads(b) for (b,) in rows(node.root / 'entry/core.sqlite', "SELECT body FROM docs WHERE kind = 'original'")]
    return [((o.get('envelope') or {}).get('on_heard') or {}).get('place') for o in with_it if o['author']['kind'] == 'session']


def answers(node, text):
    node.say(f'Are you there? [fixture:reply={text}]')
    wait(f'{node.name} answers', lambda: [o for o in node.observe()['deliveries'] if text in (o.get('text') or '')], 60)


def not_taken_yet():
    releases = Releases(new=BIN)  # noqa: F841 - its folder is there while this is
    with pair('Gamma') as (alpha, beta, gamma, flag):
        down(beta)
        assert hears(flag, 'mic:1', chain(alpha), alpha) is None
        [(id, place)] = wait('the request is in the ledger', lambda: rows(
            flag, "SELECT id, json_extract(author, '$.on_heard.place') FROM obligations WHERE state = 'open'"), 40)
        assert place == 'kitchen' and not origin(beta)
        down(gamma)
        for node in (beta, gamma):
            [why] = back(node)
            assert id in why and alpha.key in why and 'close-projects' in why and 'it goes back by itself' in why, why
        for node in (beta, gamma):
            node.start()
        for node in (beta, gamma):
            wait(f'{node.name} reads where it comes from', lambda node=node: reads_origin(node), 40)
            assert origin(node) == ['kitchen']
        # Nobody says that it ended: a person closes what each asked and was asked.
        time.sleep(2)
        for node in (alpha, beta, gamma):
            down(node)
            assert back(node), f'{node.name} goes back with it open'
        for node in (alpha, beta, gamma):
            done = subprocess.run([str(BIN / 'daimon-entry'), 'close-projects', str(node.root / 'entry.json'), '--reason', 'we go back'],
                                  capture_output=True, text=True, timeout=60)
            assert done.returncode == 0, done
        for node in (alpha, beta, gamma):
            assert back(node) == [], (node.name, back(node))
            node.start(OLD / 'daimon-entry')
        answers(beta, 'At your service')
        assert len(asked(beta)) == 1 == len(asked(gamma)), 'it was asked again'
        down(beta)
        beta.start()
        assert origin(beta) == ['kitchen'], 'it was lost for good'


def taken_by_the_earlier():
    releases, call, taken = Releases(new=BIN), 'Hello? [fixture:reply=Yes]', []
    with pair() as (alpha, beta, flag):
        flag_cli(flag, 'receives', alpha.key, '90', '90')
        for n, old in enumerate([OLD, *MIDS]):
            down(beta)
            assert back(beta) == []
            beta.start(old / 'daimon-entry')
            for to in (None, alpha):
                no = hears(flag, f'mic:{n}', call, to)
                assert no and f'conversation {beta.key} is served by a program' in no and str(beta.entry.pid) in no and 'nothing was written' in no, no
            down(beta)
            releases.install(f'core-{n}', old)
            no = hears(flag, f'mic:{n}', call)
            assert no and no.split('. Give')[0].endswith(f'retired (`daimon-release retire REL`) from {releases.at}: core-{n}'), no
            releases.retire(f'core-{n}')
            assert hears(flag, f'mic:{n}', call) is None, 'one that is closed holds nothing, nor one that is gone'
            taken.append(f'mic:{n}')
            assert [r for (r,) in rows(flag, "SELECT json_extract(payload, '$.dedup') FROM journal WHERE entry = 'alert' ORDER BY seq")] == taken
            beta.start()


def alert(flag, node, id, text, bins=BIN):
    done = subprocess.run([str(bins / 'daimon-engine-flag'), str(flag), 'alert', node.key, id, text], capture_output=True, text=True, timeout=30)
    assert done.returncode == 0, done


def given(node):
    """What the conversation has, by its store: (the id it was given under, its text) of each."""
    return sorted(rows(node.root / 'entry/core.sqlite', "SELECT json_extract(body, '$.dedup'), json_extract(body, '$.text') FROM docs WHERE kind = 'original'"))


def has(node, flag, *wanted):
    """Each of these once, and nothing that waits."""
    def lacks():
        every = [text for _, text in given(node)]
        return [w for w in wanted if not any(w in text for text in every)], rows(flag, 'SELECT payload FROM journal WHERE applied = 0')
    try:
        wait(f'{node.name} has all of it', lambda: lacks() == ([], []), 40)
    except AssertionError:
        raise AssertionError('{} lacks {}, and in the journal wait {}'.format(node.name, *lacks())) from None
    for w in wanted:
        assert len([text for _, text in given(node) if w in text]) == 1, (w, given(node))


def gone_back_meanwhile(first):
    """What is heard, and an alert, come under the id `first` before, and under the one of the refusal after it, which is returned."""
    releases = Releases(new=BIN)  # noqa: F841 - its folder is there while this is
    with pair() as (alpha, beta, flag):
        down(beta)
        down(alpha)
        for _ in range(2):  # and given again
            assert hears(flag, first, 'Turn off the lights [fixture:consult=Beta]', alpha) is None
            alert(flag, alpha, first, 'the disk is full')
        assert back(beta) == [], 'nothing was asked yet'
        beta.start(OLD / 'daimon-entry')
        alpha.root.chmod(0o700)  # a door is opened in no other, and an answer is asked for there
        entry = alpha.root / 'entry.json'
        entry.write_text(json.dumps({**json.loads(entry.read_text()), 'door': str(alpha.root / 'door.sock')}))
        alpha.start()
        [told] = wait('Alpha is told', lambda: [o for o in alpha.observe()['originals'] if 'Not asked' in o['text']], 40)
        assert beta.key in told['text'] and 'nothing was written' in told['text'], told
        time.sleep(3)
        assert not asked(beta) and not rows(flag, 'SELECT id FROM obligations'), asked(beta)
        answers(beta, 'At your service')
        [refusal] = [id for id, text in given(alpha) if text == told['text']]
        has(alpha, flag, 'Turn off the lights', 'the disk is full', 'Not asked')
        if first != refusal:
            down(beta)
            for _ in range(2):
                assert hears(flag, refusal, 'And now? [fixture:reply=Here I am]', alpha) is None
                alert(flag, alpha, refusal, 'the fan is loud')
                has(alpha, flag, 'Turn off the lights', 'the disk is full', 'Not asked', 'And now?', 'the fan is loud')
            done = subprocess.run([str(BIN / 'daimon-engine-flag'), str(flag), 'heard-answer', alpha.key, refusal, '0', '30000'], capture_output=True, text=True, timeout=60)
            assert json.loads(done.stdout).get('text') == 'Here I am', done
        return refusal


def both_orders():
    refusal = gone_back_meanwhile('mic:1')
    assert gone_back_meanwhile(refusal) == refusal, 'the request has another id now: this shows nothing of the other order'


def alerts_cross():
    for old in (OLD, *MIDS):
        with pair() as (alpha, _, flag):
            # The earlier one has the first, and took the others with its entry down.
            down(alpha)
            alpha.start(old / 'daimon-entry')
            alert(flag, alpha, 'heard:had:1', 'alert one', old)
            has(alpha, flag, 'alert one')
            down(alpha)
            ids = {'heard:before:1': 'alert two', 'gone_back:c-e0000000004': 'alert three', 'plain:1': 'alert four'}
            for id, text in ids.items():
                alert(flag, alpha, id, text, old)
            alpha.start()
            has(alpha, flag, 'alert one', *ids.values())
            for id, text in {'heard:had:1': 'alert one', **ids}.items():
                alert(flag, alpha, id, text)
            has(alpha, flag, 'alert one', *ids.values())
            # And back to it.
            down(alpha)
            after = {'heard:after:1': 'alert five', 'gone_back:c-e0000000005': 'alert six', 'plain:2': 'alert seven'}
            for id, text in {**ids, **after}.items():
                alert(flag, alpha, id, text)
            assert back(alpha, old) == []
            alpha.start(old / 'daimon-entry')
            has(alpha, flag, 'alert one', *ids.values(), *after.values())


if __name__ == '__main__':
    assert number(OLD) < number(BIN) and b'journal_aside' not in (OLD / 'daimon-entry').read_bytes(), 'the earlier release knows what is heard: this shows nothing'
    run([('B1 no conversation goes back while a request made on something heard is open, also one that its entry does not have yet', not_taken_yet),
         ('B2 nothing heard is taken while an earlier release serves a conversation or is installed', taken_by_the_earlier),
         ('B3 whoever went back meanwhile is not asked on it, and whoever asks is told, whatever came under its id', both_orders),
         ('B4 an alert is delivered once here and in the earlier release, whatever its id', alerts_cross)])
