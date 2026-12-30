"""Reuse a registered home's shared browser session for conversation access."""
import hashlib
import json
import re
import ssl
import time
from urllib.parse import urlsplit

import httpx

from .companion import permitted


# Share only TLS connections. Sending each request directly through the
# transport keeps cookies and responses out of a shared client session.
_identity_transport = httpx.HTTPTransport(
    verify=ssl.create_default_context(),
    trust_env=False,
    limits=httpx.Limits(max_connections=40, max_keepalive_connections=4, keepalive_expiry=5),
)
_identity_timeout = {'connect': 3, 'read': 3, 'write': 3, 'pool': 3}


def identity_response(origin, token):
    request = httpx.Request(
        'GET', origin + '/access/identity',
        headers={'Cookie': '__Host-home=' + token, 'Accept': 'application/json'},
        extensions={'timeout': _identity_timeout},
    )
    try:
        response = _identity_transport.handle_request(request)
        try:
            content_type = response.headers.get('Content-Type', '').split(';', 1)[0].strip().lower()
            if response.status_code not in (200, 401) or content_type != 'application/json':
                raise OSError('Shared authentication unavailable')
            body = bytearray()
            for chunk in response.iter_raw():
                if len(body) + len(chunk) > 8192:
                    raise OSError('Shared authentication unavailable')
                body.extend(chunk)
            try:
                value = json.loads(body)
            except (ValueError, RecursionError):
                raise OSError('Shared identity response unavailable') from None
            if response.status_code == 401:
                # Only Home's explicit anonymous/expired-session contract can
                # tell the app to offer sign-in.
                if isinstance(value, dict) and value.get('detail') == 'human_browser_required':
                    raise ValueError('Shared sign-in required')
                raise OSError('Shared identity response unavailable')
            return value
        finally:
            response.close()
    except httpx.HTTPError:
        raise OSError('Shared authentication unavailable') from None


class HomeAuth:
    def __init__(self, config, provider):
        self.provider = provider
        self.selected = config.get('shared_auth', {})
        self.enabled = self.selected.get('enabled') is True
        if not self.enabled:
            return
        self.origin = self.selected['home_origin']
        target = urlsplit(self.origin)
        self.entry = self.selected.get('entry_path', '/interaction/')
        if (target.scheme != 'https' or not target.hostname or target.username or target.password
                or target.path or target.query or target.fragment
                or not re.fullmatch(r'/[A-Za-z0-9_-]+/', self.entry)
                or any(ord(c) < 33 for c in self.origin)):
            raise ValueError('Exact registered HTTPS home and application path required')
        self.host = target.netloc
        self.artifacts = self.selected.get('artifact_access', False)
        if type(self.artifacts) is not bool:
            raise ValueError('Explicit shared conversation file permission required')
        self.alerts = self.selected.get('alerts_access', False)
        if type(self.alerts) is not bool:
            raise ValueError('Explicit shared conversation alert permission required')
        self.coordination = self.selected.get('coordination_access', False)
        if type(self.coordination) is not bool:
            raise ValueError('Explicit shared conversation budget permission required')
        self.coordination_control = self.selected.get('coordination_control_access', False)
        if type(self.coordination_control) is not bool:
            raise ValueError('Explicit shared human budget-control permission required')
        self.workspace = self.selected.get('workspace_access', False)
        if type(self.workspace) is not bool:
            raise ValueError('Explicit shared session workspace permission required')
        self.native_decisions = self.selected.get('native_decision_access', False)
        if type(self.native_decisions) is not bool:
            raise ValueError('Explicit shared native-request decision permission required')
        self.coordination = self.coordination or self.coordination_control
        self.binding = config['origin'] + config.get('prefix', '/sessions')
        if 'application_id' in config:
            self.binding += ':' + config['application_id']
        self.human_ref = self.selected.get('human_ref', 'human:telegram:' + str(provider.human))
        if (not isinstance(self.human_ref, str) or not re.fullmatch(r'human:[A-Za-z0-9:._/-]{1,240}', self.human_ref)
                or 'application_id' in config and 'human_ref' not in self.selected):
            raise ValueError('Select the exact registered shared human reference')
        if 'application_id' in config:
            self.binding += ':' + self.human_ref

    def authority(self):
        """Whose Home and which application: what an app of the person was accepted for."""
        return hashlib.sha256(json.dumps(['app', self.origin, self.binding, self.human_ref, self.provider.human],
                                         separators=(',', ':')).encode()).hexdigest()

    def standing(self):
        """What the person can do here now, in their browser or in an app of theirs."""
        return {'human': self.provider.human, 'scope': 'interaction_only', 'artifact_access': self.artifacts,
                'alerts_access': self.alerts, 'workspace_access': self.workspace, 'coordination_access': self.coordination,
                'coordination_control_access': self.coordination_control, 'native_decision_access': self.native_decisions,
                'presentation_profile': 'simple'}

    def authenticate(self, request):
        if not self.enabled or request.headers.get('host') != self.host:
            return None
        token = request.cookies.get('__Host-home', '')
        if not re.fullmatch(r'[A-Za-z0-9_-]{43}', token):
            return None
        value = identity_response(self.origin, token)
        if not isinstance(value, dict) or not isinstance(value.get('actor'), dict):
            raise OSError('Shared identity unavailable')
        actor = value.get('actor', {})
        expires = value.get('expires')
        if type(expires) is not int:
            raise OSError('Shared identity expiry unavailable')
        if expires <= time.time():
            raise ValueError('Shared sign-in expired')
        human = self.provider.human
        if (value.get('contract') != 'dm.home-session/v1' or value.get('origin') != self.origin
                or actor.get('kind') != 'human' or actor.get('ref') != self.human_ref
                or not self.provider.authorized(human)):
            raise PermissionError('This account has no receiving conversation grant')
        if request.url.path != '/api/interaction/access' and not permitted(
                request.method, request.url.path, 'interaction_only', self.artifacts, self.alerts, self.coordination, self.coordination_control, self.workspace, self.native_decisions):
            raise PermissionError('Shared browser access is limited to the conversation')
        return {**self.standing(), 'expires': expires,
                'csrf': hashlib.sha256(('shared-conversation:' + self.binding + ':' + token).encode()).hexdigest(),
                'label': actor.get('name', 'Your conversation')}
