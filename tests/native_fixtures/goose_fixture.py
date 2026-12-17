"""Fake Goose (`goose acp`, as 1.60.2 describes itself): the ACP agent of
acp_fixture.py with what only Goose does. A session keeps its MCP servers and
its system prompt; loading it starts again what was not replaced. A steer is
first queued in a run and then told as taken. An error of its provider is also
written where the answer goes. It calls no provider."""
import json
import os
import uuid

from acp_fixture import Agent

PREFIX = '_goose/unstable/session/'


class Goose(Agent):
    QUOTA = 'Please check your account with your provider to add more credits, then resend your message to continue.'
    BUSY = 'Server error: Server error (503 Service Unavailable): overloaded'

    def __init__(self, state, argv):
        super().__init__(state, argv)
        self.run_id, self.open = None, None

    def emit(self, obj):
        if self.open is not None and obj.get('id') == self.open and ('result' in obj or 'error' in obj):
            self.open = None
            self.running(None)
        super().emit(obj)

    def running(self, run):
        self.run_id = run
        self.update(sessionUpdate='session_info_update', _meta={'goose': {'activeRunId': run}})

    def fail(self, msg, message, code=-32603):
        reason = 'credits_exhausted' if message == self.QUOTA else 'turn_failed'
        if msg.get('method') == 'session/prompt' and message != self.QUOTA:
            message = f'Ran into this error: {message}.\n\nPlease retry if you think this is a transient or recoverable error.'
            self.update(sessionUpdate='agent_message_chunk', messageId=f'msg_{uuid.uuid4()}', content={'type': 'text', 'text': message},
                        _meta={'goose': {'created': 1}})
            if message.startswith('Ran into this error: Authentication'):
                code, message = -32000, 'Authentication required'
        self.emit({'id': msg['id'], 'error': {'code': code, 'message': message, 'data': {'reason': reason}}})

    def update(self, **u):
        if u['sessionUpdate'] == 'agent_message_chunk':
            u.setdefault('_meta', {'goose': {'created': 1, 'inference': {'provider': 'openai', 'requestedModel': 'fixture'}}})
        super().update(**u)

    def hello(self):
        return {'agentInfo': {'name': 'goose', 'version': '1.60.2'},
                'agentCapabilities': {'loadSession': True, 'promptCapabilities': {'image': True}, 'mcpCapabilities': {'http': True},
                                      '_meta': {'goose': {'nativeSkills': {'enabled': os.environ.get('GOOSE_DISABLE_SKILLS') != 'true'}}}}}

    def options(self):
        return {'configOptions': [
            {'id': 'provider', 'type': 'select', 'currentValue': os.environ.get('GOOSE_PROVIDER')},
            {'id': 'model', 'category': 'model', 'type': 'select', 'currentValue': self.session.get('model')}]}

    def servers(self, p):
        """A new session has exactly what `enabledExtensions` selects, or its
        own too; a loaded one keeps what it had, replaced by name."""
        self.given = p

    def opened(self, method, params):
        chosen = (params.get('_meta') or {}).get('enabledExtensions')
        own = [] if chosen is not None or method == 'session/load' else [{'name': 'developer', 'command': '/bin/false', 'args': []}]
        had = {s['name']: s for s in self.session.get('servers') or own}
        for s in [e['server'] for e in chosen or []] + (params.get('mcpServers') or []):
            had[s['name']] = s
        self.session['servers'] = list(had.values())
        self.session.setdefault('model', os.environ.get('GOOSE_MODEL'))
        self.save()
        daimon = had.get('daimon')
        self.mcp = daimon and (daimon['command'], daimon.get('args', []))
        self.native.record.setdefault('opened', []).append([method, sorted(had), {s: had[s]['command'] for s in had}])
        self.native.record['env'] = dict(os.environ)
        self.native.save()
        return self.options()

    def other(self, msg, method, params):
        if method == PREFIX + 'extensions/list':
            path = self.dir / f"{params['sessionId']}.json"
            servers = json.loads(path.read_text()).get('servers', []) if path.exists() else []
            self.ok(msg, {'extensions': [{'extension': {'type': 'mcp', 'server': s}, 'extensionKey': s['name'].lower()} for s in servers]})
        elif method == PREFIX + 'extensions/remove':
            if not (self.state / 'keeps-servers').exists():
                self.session['servers'] = [s for s in self.session['servers'] if s['name'].lower() != params['extensionKey']]
                self.save()
            self.ok(msg, {})
        elif method == PREFIX + 'system-prompt/set':
            self.native.record['identity'] = params['text']
            self.native.record.setdefault('identities', []).append(params['text'])
            self.native.record['had'] = sorted(s['name'] for s in self.session['servers'])
            self.native.save()
            self.ok(msg, {})
        elif method == 'session/set_config_option':
            if not (self.state / 'keeps-model').exists():
                self.session[params['configId']] = params['value']
                self.save()
            self.ok(msg, self.options())
        elif method == PREFIX + 'steer':
            self.emit({'id': msg['id'], 'error': {'code': -32602, 'message': 'Invalid params', 'data': 'no active run to steer'}})
        else:
            super().other(msg, method, params)

    def prompt(self, msg, text):
        self.open = msg['id']
        self.running(f'run_{uuid.uuid4()}')
        super().prompt(msg, text)

    def steer_text(self, ev):
        if isinstance(ev, dict) and ev.get('method') == PREFIX + 'steer' and ev['params']['expectedRunId'] == self.run_id:
            return ''.join(b.get('text', '') for b in ev['params']['prompt'])
        return None

    def steered(self, ev):
        message = f'steer_{uuid.uuid4()}'
        self.ok(ev, {'runId': self.run_id, 'messageId': message})
        if not (self.state / 'keeps-steers').exists():
            self.update(sessionUpdate='user_message_chunk', messageId=message, content={'type': 'text', 'text': self.steer_text(ev)},
                        _meta={'goose': {'steer': True}})
