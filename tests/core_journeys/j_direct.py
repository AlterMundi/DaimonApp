#!/usr/bin/env python3
"""Conversations of the new core ask each other directly (#1778): two
production entries sharing one engine flag store, with the Gateway not between
them, the reference adapter and a fake Bot API.

D1. a goal turn in Alpha consults Beta by name; Beta answers; Alpha receives
    the answer once, as the consultation's return.
D2. Beta restarts while it holds the request: the answer is neither lost
    nor received twice.
D3. a Stop in Alpha withdraws the request; Beta's later answer is
    suppressed.
D8. Alpha withdraws one request of several by itself, with no Stop: Beta,
    which runs it already, finishes it, and its answer is suppressed.
D9. Alpha withdraws a request that waits behind Beta's turn: it never runs.
    A new request is answered after both.
D4. a conversation that no entry has is asked through the
    Gateway: the request stays pending in the ledger for it.
D5. Alpha and Beta ask each other at the same time: each gets the other's
    answer, once.
D6. a person orders A, then B, then C with one message: Alpha asks Beta and,
    when Beta's answer comes, asks Gamma, under the same person's order and
    with no new message. A Stop between the two hops ends the chain.
D7. a consultation with arbiter scope: the asked one answers once, and its
    own consultation of a third one is refused.
D10. Alpha asks Beta on what a microphone heard, and Beta asks Gamma in that
    turn: both read that it was heard, and that it is not the person's word.

usage: j_direct.py <daimon-test-entry> <daimon-reference-adapter>
(daimon-entry and daimon-engine-flag are taken from beside them)
"""
import contextlib
import json
import os
import pathlib
import secrets
import sqlite3
import subprocess
import sys
import tempfile
import time
import urllib.request

from acceptance import gated
from harness import FakeBot, Releases, child, run
from j_files import ADAPTER, BIN, CHAT, RELAY, wait


class Node:
    """One production entry and its relay, on a shared flag store."""

    core = {}  # the entry's `core` settings, for a journey that changes them
    own = {}  # by name, settings of one entry
    more = {}  # other settings of the entry
    projects = {}  # its projects.json
    harness, adapter = 'reference', {'program': str(pathlib.Path(ADAPTER).resolve()), 'profile': 'journey', 'args': []}

    def __init__(self, root, bot, flag, thread, name):
        self.root, self.bot, self.flag_path = root, bot, flag
        self.thread, self.name, self.key = thread, name, f'{CHAT}:{thread}'
        self.n, self.procs = 0, []
        try:
            self.begin(root, bot, flag, thread, name)
        except BaseException:
            self.close()  # a failed start leaves no relay behind (it would hold run_all's pipe)
            raise

    def begin(self, root, bot, flag, thread, name):
        root.mkdir(parents=True)
        (root / 'token').write_text('TEST')
        (root / 'secret').write_text(secrets.token_hex(32) + '\n')
        (root / 'secret').chmod(0o600)
        log = root / 'relay.log'
        self.procs.append(child(
            [sys.executable, '-B', str(RELAY), '--token-file', str(root / 'token'), '--chat', str(CHAT),
             '--thread', str(thread), '--journal', str(flag), '--human', '100',
             '--secret-file', str(root / 'secret'), '--log', str(log), '--api', bot.api.rsplit('/bot', 1)[0]]))
        wait('the relay', lambda: log.exists() and 'listen' in log.read_text())
        relay = 'http://' + json.loads(log.read_text().splitlines()[0])['listen'] + '/bot'
        flag_cli(flag, 'assign', self.key, 'new')
        (root / 'entry.json').write_text(json.dumps({
            'dir': str(root / 'entry'),
            'adapter': self.adapter,
            'conversation': {'id': self.key, 'name': name, 'harness': self.harness},
            'flag_store': str(flag), 'telegram': relay, 'telegram_pacing_ms': 0,
            'relay_secret': str(root / 'secret'), 'ask_outside': True,
            'status': '127.0.0.1:0', 'ready_file': str(root / 'ready.json'),
            'human': '100', 'being': 'test-being', 'embodiment': 'test-body',
            **({'core': self.core} if self.core else {}), **self.more, **self.own.get(name, {})}))
        if self.projects:
            (root / 'projects.json').write_text(json.dumps(self.projects))
        self.start()

    def start(self, program=None):
        """The entry: this release's, or `program` (an earlier one)."""
        ready = self.root / 'ready.json'
        ready.unlink(missing_ok=True)
        with open(self.root / 'entry.log', 'ab') as log:
            self.entry = child([str(program or BIN / 'daimon-entry'), str(self.root / 'entry.json')],
                               stdout=log, stderr=log, env=dict(os.environ))
        self.procs.append(self.entry)
        wait(f'the entry of {self.name}', lambda: ready.exists() and ready.read_text().strip())
        self.status = 'http://' + json.loads(ready.read_text())['status']

    def restart(self):
        self.entry.kill()
        self.entry.wait(10)
        self.start()

    def say(self, text, control=None, person=100, **more):
        self.n += 1
        update = {'update_id': self.thread * 1000 + self.n, 'message': {
            'message_id': self.thread * 1000 + self.n, 'chat': {'id': CHAT}, 'message_thread_id': self.thread,
            'from': {'id': person}, 'text': text, **more}}
        if control:
            update['x_control'] = control
        flag_cli(self.flag_path, 'admit', self.key, 'old', 'telegram', 'human',
                 f'tg:{update["update_id"]}', json.dumps(update))

    def observe(self):
        with urllib.request.urlopen(self.status + '/v1/observe', timeout=10) as r:
            return json.loads(r.read())

    def close(self):
        for p in self.procs:
            p.kill()
            p.wait(10)
        self.procs = []


def flag_cli(flag, *args):
    p = subprocess.run(gated([BIN / 'daimon-engine-flag', flag, *args]),
                       capture_output=True, text=True, timeout=20)
    assert p.returncode == 0, p.stdout + p.stderr
    return json.loads(p.stdout)


@contextlib.contextmanager
def pair(*more):
    """Alpha, Beta and those named besides, and their flag store."""
    tmp = tempfile.TemporaryDirectory(prefix='core-direct-')
    root, bot = pathlib.Path(tmp.name), FakeBot()
    flag = root / 'flag.sqlite'
    nodes = []
    try:
        nodes.append(Node(root / 'alpha', bot, flag, 8, 'Alpha'))
        nodes.append(Node(root / 'beta', bot, flag, 9, 'Beta'))
        nodes += [Node(root / name.lower(), bot, flag, 10 + i, name) for i, name in enumerate(more)]
        yield *nodes, flag
    finally:
        for n in nodes:
            n.close()
        bot.close()
        tmp.cleanup()


def rows(flag, sql):
    with contextlib.closing(sqlite3.connect(flag, timeout=10)) as db:
        return db.execute(sql).fetchall()


def consultation(node):
    cs = node.observe()['consultations']
    return cs[0] if len(cs) == 1 else None


def returned(node):
    """The consultation once it was answered. The plain answer of these
    journeys says nothing of being the end, so it stays open (ADR 0011)."""
    c = consultation(node)
    return c if c and last(c) else None


def last(c):
    return c['state'].get('original') or ((c.get('commission') or {}).get('returns') or [None])[-1]


def answers(node, name):
    """What the conversation received from the asked one: its return, or a
    late session result."""
    return [o for o in node.observe()['originals'] if o['author'].get('id') == name
            or name in o['author'].get('name', '')]


def finals(flag):
    return [(e, r) for e, r in rows(flag, 'SELECT event_id, receipt FROM obligation_events')
            if ':completed:' in e or ':final_unconfirmed:' in e]


def asked(beta):
    return [o for o in beta.observe()['originals'] if o['author']['kind'] == 'session']


def goal_asks():
    with pair() as (alpha, beta, flag):
        alpha.say('Plan it [fixture:goal=Ask Beta about the plan,goal_consult=Beta]')
        c = wait('the consultation of the goal turn', lambda: consultation(alpha))
        assert c['to'] == 'Beta' and c['original'] is None, c
        [o] = wait('the request at Beta', lambda: asked(beta))
        assert (o['author']['id'], o['author']['name']) == (alpha.key, 'Alpha'), o
        c = wait('the return at Alpha', lambda: returned(alpha), 30)
        [(state, obligation)] = rows(flag, 'SELECT state, obligation FROM requests')
        assert state == 'taken' and obligation.startswith('direct:'), (state, obligation)
        [(_, receipt)] = wait('the receipt', lambda: [f for f in finals(flag) if f[1]])
        assert receipt == last(c), (receipt, c)
        assert len(answers(alpha, 'Beta')) == 1, answers(alpha, 'Beta')


def restart_holds():
    with pair() as (alpha, beta, flag):
        alpha.say('Ask [fixture:consult=Beta,consulted_slow=4000]')
        wait('the request at Beta', lambda: asked(beta))
        wait("Beta's turn", lambda: any(t['state'] == 'running' for t in beta.observe()['turns']))
        beta.restart()
        c = wait('the return at Alpha', lambda: returned(alpha), 40)
        [(_, receipt)] = wait('the receipt', lambda: [f for f in finals(flag) if f[1]])
        assert receipt == last(c), (receipt, c)
        assert len(asked(beta)) == 1 and len(answers(alpha, 'Beta')) == 1


def stop_withdraws():
    with pair() as (alpha, beta, flag):
        alpha.say('Ask [fixture:consult=Beta,consulted_slow=3000]')
        wait('the request at Beta', lambda: asked(beta))
        alpha.say('/stop', control={'command': '/stop', 'args': ''})
        wait('the withdrawal', lambda: rows(flag, "SELECT 1 FROM obligations WHERE state = 'withdrawn'"))
        wait("Beta's answer, suppressed",
             lambda: rows(flag, "SELECT 1 FROM obligation_events WHERE receipt LIKE 'suppressed:%'"), 30)
        assert not answers(alpha, 'Beta'), alpha.observe()['originals']


def withdraw(node, cid):
    """The conversation withdraws its request with its own `report`."""
    node.say(f'No need of commission {cid}, which is still open [fixture:report=declined:not needed]')


def of(flag, cid):
    """The ledger's request of a consultation, its obligation, and the
    receipts of what came for it."""
    [(request, oid, state)] = rows(flag, 'SELECT r.state, o.id, o.state FROM requests r JOIN obligations o'
                                         f" ON o.id = r.obligation WHERE r.consultation = '{cid}'")
    return request, state, [r for (r,) in rows(
        flag, f"SELECT receipt FROM obligation_events WHERE obligation = '{oid}'")]


def fresh(alpha, beta, before):
    """The positive control: a new request is answered and read."""
    alpha.say('Ask again [fixture:consult=Beta]')
    wait('the fresh answer', lambda: len(answers(alpha, 'Beta')) == before + 1, 30)


def withdraws_running():
    with pair() as (alpha, beta, flag):
        alpha.say('Ask [fixture:consult=Beta,consulted_slow=4000]')
        wait("Beta's turn", lambda: any(t['state'] == 'running' for t in beta.observe()['turns']))
        cid = consultation(alpha)['id']
        withdraw(alpha, cid)
        wait('the withdrawal', lambda: of(flag, cid)[:2] == ('withdrawn', 'withdrawn'))
        assert any(t['state'] == 'running' for t in beta.observe()['turns']), 'Beta was cut'
        wait("Beta's answer, suppressed", lambda: of(flag, cid)[2] == ['suppressed:request withdrawn'], 30)
        assert [(o['outcome'], o['answers']) for o in asked(beta)] == [('settled', 1)], asked(beta)
        assert not answers(alpha, 'Beta'), alpha.observe()['originals']
        assert not any(c['stopped'] for c in alpha.observe()['conversations'])
        fresh(alpha, beta, 0)


def withdraws_waiting():
    with pair() as (alpha, beta, flag):
        beta.say('Work [fixture:slow=6000]')
        wait("Beta's own turn", lambda: any(t['state'] == 'running' for t in beta.observe()['turns']))
        alpha.say('Ask [fixture:consult=Beta]')
        [o] = wait('the request at Beta', lambda: asked(beta))
        assert o['outcome'] == 'queued', o
        cid = consultation(alpha)['id']
        withdraw(alpha, cid)
        wait('it is not to run', lambda: [o['outcome'] for o in asked(beta)] == ['interrupted'])
        assert any(t['state'] == 'running' for t in beta.observe()['turns']), "Beta's own turn was cut"
        fresh(alpha, beta, 0)
        [first] = [q for q in asked(beta) if q['id'] == o['id']]
        assert first['outcome'] == 'interrupted' and not first['attempts'], first
        assert of(flag, cid) == ('withdrawn', 'withdrawn', []), of(flag, cid)


def no_entry_has_it():
    with pair() as (alpha, beta, flag):
        with contextlib.closing(sqlite3.connect(flag, timeout=10)) as db, db:
            db.execute("INSERT INTO conversations(id, name, at) VALUES(?, 'Gamma', 0)", (f'{CHAT}:10',))
        alpha.say('Ask [fixture:consult=Gamma]')
        [(state, obligation, body)] = wait('the request', lambda: rows(
            flag, 'SELECT state, obligation, body FROM requests'))
        assert (state, obligation, json.loads(body)['selector']) == ('pending', None, 'Gamma')
        assert not rows(flag, 'SELECT 1 FROM obligations')
        assert not asked(beta)


def both_ways():
    with pair() as (alpha, beta, flag):
        alpha.say('Ask [fixture:consult=Beta,consulted_slow=1500]')
        beta.say('Ask too [fixture:consult=Alpha,consulted_slow=1500]')
        for node, other in ((alpha, beta), (beta, alpha)):
            wait(f'the return at {node.name}', lambda n=node: returned(n), 40)
            [request] = asked(node)
            assert request['author']['id'] == other.key, request
        wait('both receipts', lambda: len([f for f in finals(flag) if f[1]]) == 2)
        time.sleep(2)
        got = [[o['author']['kind'] for o in n.observe()['originals']] for n in (alpha, beta)]
        assert [sorted(g) for g in got] == [['conversation', 'human', 'session']] * 2, got


def script(node, name, text):
    path = node.root.parent / name
    path.write_text(text)
    return path


def chain():
    for stopped in (False, True):
        with pair('Gamma') as (alpha, beta, gamma, _):
            last_hop = script(alpha, 'c', '[fixture:reply=Gamma did it]')
            hop = script(alpha, 'b', f'[fixture:consult=Gamma,consulted_script={last_hop}]')
            first = script(alpha, 'a', f'[fixture:slow={2500 if stopped else 200},reply=Beta did it {{{hop}}}]')
            alpha.say(f'Have it done by Beta and then by Gamma [fixture:consult=Beta,consulted_script={first}]')
            wait('the request at Beta', lambda: asked(beta))
            if stopped:
                alpha.say('/stop', control={'command': '/stop', 'args': ''})
                wait('the stop', lambda: alpha.observe()['conversations'][0]['stopped'])
                time.sleep(5)
                assert not asked(gamma), 'the chain went on after the Stop'
                continue
            wait("Gamma's answer at Alpha", lambda: [o for o in alpha.observe()['originals'] if 'Gamma did it' in o['text']], 40)
            hops = {c['to']: c for c in alpha.observe()['consultations']}
            assert set(hops) == {'Beta', 'Gamma'}, hops
            assert {json.dumps(c['effective_author'], sort_keys=True) for c in hops.values()} == {'{"id": "100", "kind": "human"}'}, hops
            [order] = [o for o in alpha.observe()['originals'] if o['author']['kind'] == 'human']
            [request] = asked(gamma)
            assert request['author']['id'] == alpha.key and hops['Beta']['original'] == order['id'], (request, hops)


def arbiter():
    """The same question with each scope: only the arbiter's goes no further."""
    for scope in ('arbiter', 'consult'):
        with pair('Gamma') as (alpha, beta, gamma, flag):
            forwards = script(alpha, 'f', '[fixture:consult=Gamma]')
            alpha.say(f'Who is right? [fixture:{scope}=Beta,consulted_script={forwards}]')
            if scope == 'consult':
                wait('the request at Gamma', lambda: asked(gamma), 40)
                continue
            c = wait('the return at Alpha', lambda: returned(alpha), 40)
            assert c['scope'] == 'arbiter', c
            wait('the receipt', lambda: [f for f in finals(flag) if f[1]])
            time.sleep(2)
            assert len(asked(beta)) == 1 and len(answers(alpha, 'Beta')) == 1, answers(alpha, 'Beta')
            assert not asked(gamma) and not beta.observe()['consultations'], 'the arbiter forwarded it'



def heard():
    releases = Releases(new=BIN)  # noqa: F841 - its folder is there while this is
    with pair('Gamma') as (alpha, beta, gamma, flag):
        forwards = script(alpha, 'f', '[fixture:consult=Gamma]')
        flag_cli(flag, 'heard', alpha.key, 'mic:1', json.dumps({
            'text': f'Turn off the lights [fixture:consult=Beta,consulted_script={forwards}]', 'place': 'kitchen',
            'microphone': 'table', 'at': int(time.time() * 1000), 'seems': 'Ana'}))
        for node in (beta, gamma):
            [o] = wait(f'the request at {node.name}', lambda node=node: asked(node), 40)
            assert o['author']['words'] == 'another', o

            def read(node=node):
                return [f for f in (node.root / 'entry').rglob('native-*.json')
                        if 'asked on what the microphone table in kitchen heard' in f.read_text()]
            wait(f'{node.name} reads where it comes from', read)


if __name__ == '__main__':
    run([('D1 a goal turn consults another conversation of the engine directly', goal_asks),
         ('D2 a restart of the asked entry loses and repeats nothing', restart_holds),
         ('D3 a Stop withdraws the request; the late answer is suppressed', stop_withdraws),
         ('D8 a conversation withdraws its running request by itself; the late answer is suppressed', withdraws_running),
         ('D9 a conversation withdraws its waiting request: it never runs', withdraws_waiting),
         ('D4 a conversation that no entry has is asked through the Gateway', no_entry_has_it),
         ('D5 two conversations ask each other at once, one return each', both_ways),
         ('D6 one order goes from Alpha to Beta to Gamma; a Stop ends it', chain),
         ('D7 an arbiter answers once and forwards nothing', arbiter),
         ('D10 what is asked on something heard says so at every hop', heard)])
