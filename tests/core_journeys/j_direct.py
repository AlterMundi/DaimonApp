#!/usr/bin/env python3
"""Conversations of the new core ask each other directly (#1778): two
production entries sharing one engine flag store, with no old engine between
them, the reference adapter and a fake Bot API.

D1. a goal turn in Alpha consults Beta by name; Beta answers; Alpha receives
    the answer once, as the consultation's return.
D2. Beta restarts while it holds the request: the answer is neither lost
    nor received twice.
D3. a Stop in Alpha withdraws the request; Beta's later answer is
    suppressed.
D5. Alpha withdraws one request of several by itself, with no Stop: Beta,
    which runs it already, finishes it, and its answer is suppressed.
D6. Alpha withdraws a request that waits behind Beta's turn: it never runs.
    A new request is answered after both.
D4. a conversation the old engine owns is still asked through the old
    engine: the request stays pending in the ledger for it.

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
import urllib.request

from acceptance import gated
from harness import FakeBot, child, run
from j_files import ADAPTER, BIN, CHAT, RELAY, wait


class Node:
    """One production entry and its relay, on a shared flag store."""

    core = {}  # the entry's `core` settings, for a journey that changes them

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
            'adapter': {'program': str(pathlib.Path(ADAPTER).resolve()), 'profile': 'journey', 'args': []},
            'conversation': {'id': self.key, 'name': name, 'harness': 'reference'},
            'flag_store': str(flag), 'telegram': relay, 'telegram_pacing_ms': 0,
            'relay_secret': str(root / 'secret'), 'ask_outside': True,
            'status': '127.0.0.1:0', 'ready_file': str(root / 'ready.json'),
            'human': '100', 'being': 'test-being', 'embodiment': 'test-body',
            **({'core': self.core} if self.core else {})}))
        self.start()

    def start(self):
        ready = self.root / 'ready.json'
        ready.unlink(missing_ok=True)
        with open(self.root / 'entry.log', 'ab') as log:
            self.entry = child([str(BIN / 'daimon-entry'), str(self.root / 'entry.json')],
                               stdout=log, stderr=log, env=dict(os.environ))
        self.procs.append(self.entry)
        wait(f'the entry of {self.name}', lambda: ready.exists() and ready.read_text().strip())
        self.status = 'http://' + json.loads(ready.read_text())['status']

    def restart(self):
        self.entry.kill()
        self.entry.wait(10)
        self.start()

    def say(self, text, control=None):
        self.n += 1
        update = {'update_id': self.thread * 1000 + self.n, 'message': {
            'message_id': self.thread * 1000 + self.n, 'chat': {'id': CHAT}, 'message_thread_id': self.thread,
            'from': {'id': 100}, 'text': text}}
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
def pair():
    tmp = tempfile.TemporaryDirectory(prefix='core-direct-')
    root, bot = pathlib.Path(tmp.name), FakeBot()
    flag = root / 'flag.sqlite'
    nodes = []
    try:
        nodes.append(Node(root / 'alpha', bot, flag, 8, 'Alpha'))
        nodes.append(Node(root / 'beta', bot, flag, 9, 'Beta'))
        yield nodes[0], nodes[1], flag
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


def old_owner():
    with pair() as (alpha, beta, flag):
        with contextlib.closing(sqlite3.connect(flag, timeout=10)) as db, db:
            db.execute("INSERT INTO conversations(id, name, at) VALUES(?, 'Gamma', 0)", (f'{CHAT}:10',))
        alpha.say('Ask [fixture:consult=Gamma]')
        [(state, obligation, body)] = wait('the request', lambda: rows(
            flag, 'SELECT state, obligation, body FROM requests'))
        assert (state, obligation, json.loads(body)['selector']) == ('pending', None, 'Gamma')
        assert not rows(flag, 'SELECT 1 FROM obligations')
        assert not asked(beta)


if __name__ == '__main__':
    run([('D1 a goal turn consults another conversation of the engine directly', goal_asks),
         ('D2 a restart of the asked entry loses and repeats nothing', restart_holds),
         ('D3 a Stop withdraws the request; the late answer is suppressed', stop_withdraws),
         ('D5 a conversation withdraws its running request by itself; the late answer is suppressed', withdraws_running),
         ('D6 a conversation withdraws its waiting request: it never runs', withdraws_waiting),
         ('D4 a conversation of the old engine is still asked through it', old_owner)])
