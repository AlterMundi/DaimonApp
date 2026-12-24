#!/usr/bin/env python3
"""Replays messages that a person wrote to their general conversation, each
with the topics it was handed to then, on isolated production entries with the
reference adapter: which topic gets it, whether it arrives as it was written
(but the blank ends, which the app's door takes off), and whether what comes of it returns.

The general's harness decides nothing here: where each message goes is read
from the cases. What is tried is the core between them. The cases are the
person's own words: their file stays with its owner (0600), out of this
repository, and only counts and the ids of the cases are printed.

CASES is a JSON list, in the order they were written:
  {"id": "...", "text": "...", "to": [topic, ...], "via": "app" | "telegram", "voice": false}
Topics are told apart by any value; they are served by NODES entries.

usage: replay_general.py <daimon-test-entry> <daimon-reference-adapter> CASES [FIRST [COUNT]]
"""
import json
import pathlib
import stat
import sys
import time

path = pathlib.Path(sys.argv[3])
# The app's door takes the blank ends off.
CASES = [{**case, 'text': case['text'].strip()} for case in json.loads(path.read_text())]
FIRST, COUNT = (int(a) for a in (sys.argv[4:6] + ['0', '100000'][len(sys.argv[4:6]):]))
sys.argv[3:] = []

from j_direct import answers, asked, flag_cli  # noqa: E402
from j_files import wait  # noqa: E402
from j_integradora import general  # noqa: E402
from j_topic_goal import shown  # noqa: E402

NAMES = ['Beta', 'Gamma', 'Delta', 'Epsilon']
HANDED = 'handed over word for word]\n'


def places(cases):
    """An entry for each topic, never the same for two topics of one message."""
    out = {}
    for case in cases:
        for to in case['to']:
            taken = {out[t] for t in case['to'] if t in out and t != to}
            if to not in out or out[to] in taken:
                used = list(out.values())
                out[to] = min((n for n in NAMES if n not in taken), key=used.count)
    return out


def said(node, what):
    file = node.root / 'entry' / 'adapter'
    (file / 'directives.json').write_text(json.dumps(what))


def at_rest(view):
    return (all(t['result'] for t in view['turns']) and all(o['outcome'] in ('settled', 'answered') for o in view['originals'])
            and all((c.get('commission') or {}).get('returns') for c in view['consultations']))


def replay(cases):
    began = time.monotonic()
    with general('Gamma', 'Delta', 'Epsilon') as (alpha, *topics, flag, root):
        by = {t.name: t for t in topics}
        for t in topics:
            said(t, {"[Your paired human's message": '[fixture:slow=100]'})
            (t.root / 'entry' / 'adapter' / 'answers.json').write_text(json.dumps({'': 'Done as you say.'}))
        expected = {n: [] for n in by}
        for case in cases:
            to = [(places([case]) if len(case['to']) > 1 else PLACE)[t] for t in case['to']]
            for n in to:
                expected[n].append(case['text'])
            # What the person writes into a turn that reads a return joins it, and the
            # fixture's model acts only on what opens a turn: every return is read first.
            wait('the general is at rest', lambda: at_rest(alpha.observe()), 60)
            said(alpha, {case['text']: f'[fixture:consult={"+".join(to)},hand_over,reply=Handed over.]'})
            if case['via'] == 'telegram':
                alpha.say(case['text'])
            else:
                flag_cli(flag, 'admit', alpha.key, 'old', 'web', 'human', f'web:{case["id"]}', json.dumps({
                    'client_id': case['id'], 'text': case['text'], 'author': 100, **({'voice': True} if case.get('voice') else {}),
                    'return': {'surface': 'web', 'conversation': alpha.key, 'message': case['id']}}))
            total = sum(map(len, expected.values()))
            # It is not written over while the general reads it.
            try:
                wait(f'{case["id"]} is handed over', lambda total=total: len(alpha.observe()['consultations']) == total, 60)
            except AssertionError:
                view = alpha.observe()
                [*_, last] = [o for o in view['originals'] if o['author']['kind'] == 'human']
                print(json.dumps({'asked': len(view['consultations']), 'expected': total, 'after': len(expected['Beta']),
                                  'outcome': last['outcome'], 'held': sum(c['to'] == c['from'] for c in view['consultations']),
                                  'place_in_its_turn': [t['originals'].index(last['id']) for t in view['turns'] if last['id'] in t['originals']]}))
                raise

        def owed():
            view = alpha.observe()
            # What each topic shows goes out as fast as the surface takes it.
            return view, (sum(len(e) - len(shown(by[n], '← Request from #Alpha')) for n, e in expected.items()),
                          sum(not (c.get('commission') or {}).get('returns') for c in view['consultations']),
                          sum(o['outcome'] not in ('settled', 'answered') for o in view['originals']))
        # As long as it goes on: one minute with nothing new is the end.
        (view, left), since = owed(), time.monotonic()
        while any(left) and time.monotonic() - since < 60:
            time.sleep(1)
            before = left
            view, left = owed()
            since = since if left == before else time.monotonic()
        wrong = [('left', *left)] if any(left) else []
        for n, node in by.items():
            got = [o['text'].split(HANDED, 1) for o in asked(node)]
            if [g[-1].strip() for g in got] != expected[n] or any(len(g) != 2 for g in got):
                wrong.append((n, 'text', len(got), len(expected[n])))
            if any(o['author']['words'] != 'person' or o['author']['id'] != alpha.key for o in asked(node)):
                wrong.append((n, 'author'))
            if len(shown(node, '← Request from #Alpha')) != len(expected[n]):
                wrong.append((n, 'shown', len(shown(node, '← Request from #Alpha'))))
        people = [o for o in view['originals'] if o['author']['kind'] == 'human']
        told = {o for d in view['deliveries'] if d['kind'] == 'answer' for o in d['covers']}
        unanswered = [o['id'] for o in people if o['id'] not in told]
        joined = sum(len(t['originals']) > 1 for x in topics for t in x.observe()['turns'])
        if len(people) != len(cases) or unanswered:
            wrong.append(('person', len(people), len(cases), len(unanswered)))
        print(json.dumps({'cases': len(cases), 'handed_over': sum(map(len, expected.values())),
                          'returns_read': sum(len(answers(alpha, n)) for n in by), 'joined_a_running_turn': joined,
                          'wrong': wrong, 'seconds': round(time.monotonic() - began)}), flush=True)
        return not wrong


if __name__ == '__main__':
    if stat.S_IMODE(path.stat().st_mode) & 0o077:
        sys.exit('the cases are the person\'s words: chmod 600')
    CASES = CASES[FIRST:FIRST + COUNT]
    PLACE = places(CASES)
    sys.exit(0 if replay(CASES) else 1)
