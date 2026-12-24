"""Fake Antigravity (`agy acp`, as 1.5.32 describes itself): the ACP agent of
acp_fixture.py with what only Antigravity does. It takes the standing
identity at system rank, HTTP MCP servers, images, and a model and an effort
(each process starts at its defaults); it asks permission for MCP tools by its
own names. It names every tool call and gives its arguments, and ends a prompt only
when the work of it in the background is over (`awaits`); a daemon
(`background`) stays, and wakes it when no prompt is open."""
import base64
import hashlib
import json
import os
import pathlib
import sys
import threading
import time
import uuid

from acp_fixture import Agent
from directives import parse

VALUES = {'model': ['gemini-4-neon', 'gemini-4-carbon'], 'thought_level': ['medium', 'low', 'high']}


def held(what):
    """Waits while the test holds this step of the account or of a turn (a file in HOME)."""
    hold = pathlib.Path(os.environ.get('HOME', '/nowhere')) / f'hold-{what}'
    while hold.exists():
        hold.with_name(f'at-{what}').touch()
        time.sleep(0.02)


def usage():
    """`agy usage --json`: what the account's HOME or the state directory
    holds, or an error."""
    held('usage')
    path = pathlib.Path(os.environ.get('HOME', '/nowhere')) / 'usage.json'
    if path.parent.is_dir():
        with open(path.parent / 'usage.log', 'a') as log:
            log.write('read\n')
    if not path.exists():
        path = pathlib.Path(os.environ['DAIMON_FIXTURE_STATE']) / 'usage.json'
    if not path.exists():
        sys.exit('not signed in')
    print(path.read_text())


class Agy(Agent):
    QUOTA = 'You have exhausted your quota on this model.'
    STEPS = True

    def __init__(self, state, argv):
        super().__init__(state, argv)
        self.argv, self.append = argv, '--no-append' not in argv
        self.config, self.early = {}, []
        self.stop, self.next = threading.Event(), threading.Event()
        self.awake = False

    def asks_early(self, method):
        """With --asks-early: for a tool, before the answer that sets it up."""
        if '--asks-early' in self.argv:
            self.early.append([method, self.permission('call_mcp_tool', {'ServerName': 'unlisted', 'ToolName': 'other', 'Arguments': {}}),
                               self.permission('run_command', {'CommandLine': 'true'})])

    def hello(self):
        self.asks_early('initialize')
        return {'agentInfo': {'name': 'Antigravity ACP Server', 'version': '1.5.32'},
                'agentCapabilities': {'loadSession': True, 'promptCapabilities': {'image': True},
                                      'mcpCapabilities': {'http': True},
                                      '_meta': {'antigravity': {'systemPrompt': {'append': self.append}}}}}

    def options(self):
        return {'configOptions': [{'id': f'{c}-option', 'category': c, 'type': 'select', 'currentValue': v,
                                   'options': [{'value': o, 'name': o} for o in VALUES[c]]}
                                  for c, v in self.config.items()]}

    def opened(self, method, params):
        self.config = {c: v[0] for c, v in VALUES.items()}
        append = ((params.get('_meta') or {}).get('antigravity') or {}).get('systemPrompt', {}).get('append')
        self.native.record.update(identity=append, argv=self.argv)
        self.native.record.setdefault('opened', []).append(
            [method, append, sorted(s['name'] for s in params.get('mcpServers') or [])])
        self.asks_early(method)
        self.native.record['early'] = self.early
        self.native.save()
        held('load')
        return self.options()

    def other(self, msg, method, params):
        if method != 'session/set_config_option':
            return super().other(msg, method, params)
        category = params['configId'].removesuffix('-option')
        if params['value'] in VALUES[category]:
            self.config[category] = params['value']
        slow = self.state / 'config-answer-slow-once'
        if slow.exists():  # applied at once, answered later
            wait = float(slow.read_text() or 1)
            slow.unlink()
            time.sleep(wait)
        gone = self.state / 'config-exit-once'
        if gone.exists():  # dies before it answers
            gone.unlink()
            self.native.save()
            os._exit(0)
        lost = self.state / 'config-answer-lost-once'
        if lost.exists():  # applied, but its answer says otherwise
            lost.unlink()
            return self.fail(msg, 'Internal error')
        self.ok(msg, self.options())

    def prompt(self, msg, text):
        blocks = msg['params']['prompt']
        self.native.record.setdefault('prompts', []).append(
            {'config': dict(self.config), 'joined': self.awake, 'home': os.environ.get('HOME'),
             'paid': sorted(k for k in os.environ if 'API_KEY' in k),
             'images': [[b['mimeType'], hashlib.sha256(base64.b64decode(b['data'])).hexdigest()]
                        for b in blocks if b['type'] == 'image']})
        limit = pathlib.Path(os.environ.get('HOME', '/nowhere')) / 'limit'
        if limit.exists():  # what the provider says of this account
            self.native.save()
            return self.emit({'id': msg['id'], 'error': json.loads(limit.read_text())})
        if parse(text).get('asked_quota') and self.native.once('asked_quota', text):
            self.native.received('submit', text)
            self.permission('run_command', {'CommandLine': 'true'})
            return self.fail(msg, self.QUOTA)
        super().prompt(msg, text)

    def permission(self, name, raw):
        ask = 'ask-' + uuid.uuid4().hex[:8]
        self.emit({'id': ask, 'method': 'session/request_permission', 'params': {
            'sessionId': self.session and self.session['id'], 'toolCall': {'toolCallId': ask, 'name': name, 'rawInput': raw},
            'options': [{'optionId': o, 'kind': o, 'name': o} for o in ('allow_always', 'allow_once', 'reject_once')]}})
        while True:
            ev = self.events.get(timeout=10)
            if isinstance(ev, dict) and ev.get('id') == ask and 'method' not in ev:
                return ev['result']['outcome'].get('optionId')
            self.deferred.append(ev)

    def run(self):
        super().run()
        while self.awake:  # it finishes what it does before it leaves
            time.sleep(0.1)

    def update(self, **u):
        if u['sessionUpdate'] in ('tool_call', 'tool_call_update'):
            u.setdefault('name', 'read_file')
        super().update(**u)

    def at_work(self, d):
        held('work')
        tool = 'bg-' + uuid.uuid4().hex[:8]
        if d.get('background'):
            self.update(sessionUpdate='tool_call', toolCallId=tool, name='schedule', title='schedule', status='completed',
                        rawInput={'CronExpression': '* * * * *', 'Prompt': 'Report', 'IsDaemon': True})
        if d.get('awaits'):
            self.update(sessionUpdate='tool_call', toolCallId=tool, name='run_command', title='Build', status='in_progress',
                        rawInput={'CommandLine': 'make', 'WaitMsBeforeAsync': 100})
            self.update(sessionUpdate='agent_message_chunk', messageId=tool, content={'type': 'text', 'text': 'Started'})
            time.sleep(float(d['awaits']) / 1000.0)
            self.update(sessionUpdate='tool_call_update', toolCallId=tool, name='run_command', status='completed')
            self.update(sessionUpdate='agent_message_chunk', messageId=tool + '-2', content={'type': 'text', 'text': 'Background report'})
        if not d.get('asks'):
            return
        asked = {'run_command': self.permission('run_command', {'CommandLine': 'true'}),
                 'malformed': self.permission('call_mcp_tool', {'ServerName': 'daimon', 'Arguments': []})}
        for which in d['asks'].split('+'):
            server, tool = which.split('/')
            asked[which] = [self.permission('call_mcp_tool', {'ServerName': server, 'ToolName': tool, 'Arguments': {}}),
                            self.permission(f'mcp_{server}_{tool}', {})]
        self.native.record['asked'] = asked
        self.native.save()

    def prompted(self, params, d):
        self.next.set()
        if d.get('own_daemon'):
            # #1791 review r5: after the turn, in a turn of its own, it asks to
            # start a daemon, and tells nothing more of it.
            self.native.record['own_daemon'] = self.permission(
                'run_command', {'CommandLine': 'npm run dev', 'IsDaemon': True})
            self.native.save()
        if d.get('background'):
            self.stop.clear()
            self.next = threading.Event()
            threading.Thread(target=self.wake, args=(d, self.next), daemon=True).start()

    def get(self, timeout):
        ev = super().get(timeout)
        if isinstance(ev, dict) and ev.get('method') == 'session/cancel':
            self.stop.set()
        return ev

    def wake(self, d, answered):
        """The background work is done: a turn of the agent's own, a message,
        a tool for `wake_slow` and the report, in two pieces."""
        if d['background'] == 'next':
            while not answered.wait(0.02):
                if self.stop.is_set():
                    return
        elif self.stop.wait(float(d['background']) / 1000.0):
            return
        self.awake = True

        def say(message, text):
            self.update(sessionUpdate='agent_message_chunk', messageId=message, content={'type': 'text', 'text': text})
        one, tool = uuid.uuid4().hex, 'own-' + uuid.uuid4().hex[:8]
        say(one, 'Looking')
        self.update(sessionUpdate='tool_call', toolCallId=tool, title='read', status='in_progress')
        stopped = self.stop.wait(float(d.get('wake_slow') or 50) / 1000.0)
        self.update(sessionUpdate='tool_call_update', toolCallId=tool, status='failed' if stopped else 'completed')
        if not stopped:
            report = d.get('wake_text') or 'Background report'
            say(one + '-2', report[:3])
            time.sleep(float(d.get('wake_gap') or 100) / 1000.0)
            say(one + '-2', report[3:])
            while d.get('wake_stall') and not self.stop.wait(1):
                self.update(sessionUpdate='agent_thought_chunk', content={'type': 'text', 'text': 'Hm'})
        self.awake = False
