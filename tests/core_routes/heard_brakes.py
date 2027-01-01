#!/usr/bin/env python3
"""The two brakes around what a microphone heard (#2189): nothing that was heard,
nor a request made on it, comes to a release that does not know it, which would
take it as any other and lose where it was heard. The entries are D10's of
j_direct.py (Alpha hears, asks Beta, and Beta asks Gamma), each started with the
programs of this release or of the earlier one, as its launcher would.

B1. the request comes to Beta while it is down, so Beta has nothing of it yet. No
    conversation of the host goes back while it is open: each says which it is,
    and the way out. Beta opens here, and both read where it was heard. A person
    closes it, all go back, and the earlier release answers. Here again Beta has
    where it was heard, as it was.
B2. Beta is served by the earlier release. Nothing heard is taken, whoever is
    named, and it is said which conversation is the reason; nor while the
    release that `current` names, or the one to go back to, is that one. With
    Beta closed, and no such release, it is taken.
B3. Beta goes back after it was heard and before Alpha asks: Beta is given
    nothing, and Alpha is told why.

usage: heard_brakes.py <daimon-test-entry> <daimon-reference-adapter> OLD_BIN
OLD_BIN is the `bin` of a release, or its programs, from before `heard`.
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

OLD = pathlib.Path(sys.argv[3]).resolve()
ORIGIN = 'asked on what the microphone table in kitchen heard'


def number(bins):
    done = subprocess.run([str(bins / 'daimon-entry'), 'takes-over', '/dev/null/entry.json'], capture_output=True, text=True, timeout=30)
    return json.loads(done.stdout)['state']


def down(node):
    node.entry.kill()
    node.entry.wait(10)


def back(node):
    """Whether this conversation may go to the earlier release, its entry down: what blocks it. Where nothing does, it is left for it."""
    done = subprocess.run([str(BIN / 'daimon-entry'), 'rollback-check', str(node.root / 'entry.json'), '--for', str(number(OLD))],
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
    releases = Releases(new=BIN)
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
        releases.use('new')
        for node in (alpha, beta, gamma):
            assert back(node) == [], (node.name, back(node))
            node.start(OLD / 'daimon-entry')
        answers(beta, 'At your service')
        assert len(asked(beta)) == 1 == len(asked(gamma)), 'it was asked again'
        down(beta)
        beta.start()
        assert origin(beta) == ['kitchen'], 'it was lost for good'


def taken_by_the_earlier():
    releases = Releases(new=BIN, old=OLD)
    with pair() as (alpha, beta, flag):
        flag_cli(flag, 'receives', alpha.key, '9', '9')
        down(beta)
        assert back(beta) == []
        beta.start(OLD / 'daimon-entry')
        for to in (None, alpha):
            no = hears(flag, 'mic:1', 'Hello? [fixture:reply=Yes]', to)
            assert no and f'{beta.key} (Beta)' in no and 'nothing was written' in no, no
        down(beta)
        assert hears(flag, 'mic:1', 'Hello? [fixture:reply=Yes]') is None, 'one that is closed holds nothing'
        for current in ('old', 'new'):
            releases.use(current)
            no = hears(flag, 'mic:2', 'Hello? [fixture:reply=Yes]')
            assert no and 'old, the release' in no and ('to go back to' in no) is (current == 'new'), no
        assert [r for (r,) in rows(flag, "SELECT dedup FROM journal WHERE entry = 'alert'")] == ['heard:mic:1']
        (releases.at / 'old/bin').unlink()
        assert hears(flag, 'mic:2', 'Hello? [fixture:reply=Yes]') is None, 'nobody goes back to one that is not there'


def gone_back_meanwhile():
    releases = Releases(new=BIN)  # noqa: F841 - its folder is there while this is
    with pair() as (alpha, beta, flag):
        down(beta)
        down(alpha)
        assert hears(flag, 'mic:1', 'Turn off the lights [fixture:consult=Beta]', alpha) is None
        assert back(beta) == [], 'nothing was asked yet'
        beta.start(OLD / 'daimon-entry')
        alpha.start()
        [told] = wait('Alpha is told', lambda: [o for o in alpha.observe()['originals'] if 'Not asked' in o['text']], 40)
        assert beta.key in told['text'] and 'nothing was written' in told['text'], told
        time.sleep(3)
        assert not asked(beta) and not rows(flag, 'SELECT id FROM obligations'), asked(beta)
        answers(beta, 'At your service')


if __name__ == '__main__':
    assert number(OLD) < number(BIN) and b'journal_aside' not in (OLD / 'daimon-entry').read_bytes(), 'the earlier release knows what is heard: this shows nothing'
    run([('B1 no conversation goes back while a request made on something heard is open, also one that its entry does not have yet', not_taken_yet),
         ('B2 nothing heard is taken while an earlier release serves a conversation, is current or is the way back', taken_by_the_earlier),
         ('B3 whoever went back meanwhile is not asked on it, and whoever asks is told', gone_back_meanwhile)])
