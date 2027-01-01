"""Explicit owner enrollment for interaction-only devices; no native owner."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import time
import tomllib
import uuid

from .alerts import has_bot
from .provider import Provider
from .private_state import private_directory, read_json, write_json
from scripts.speech_render import directory, sync_directory, lock, RenderError


# What `expires` of an app is ahead of its last day of use. It ends nothing: the app
# of a person stays theirs until they remove it. A release before this one read it as an end.
APP_LIFE = 30 * 86400
# Each v1 name has exactly the permission of the route that it is another name of.
V1_NAMES = {'topics':'sessions', 'changes':'events', 'commands':'commands', 'files':'files', 'voice':'voice',
            'speech':'audio', 'requests':'requests'}


def read_only_alerts(config, provider):
    """Alerts on a web-only application: only the read-only receiver that
    carries the daimon report (no delivery, no menu attention, no bot)."""
    alerts = config.get('alerts', {})
    return (alerts.get('deliver', False) is False and alerts.get('menu_attention', False) is False
            and not has_bot(provider))


def application_identity(config, provider):
    """Keep existing bot scopes intact; web-only receivers use an explicit ID."""
    if 'application_id' not in config:
        return config['bot_id']
    ident = config['application_id']
    human_ref = config.get('shared_auth', {}).get('human_ref')
    if (not isinstance(ident, str) or str(uuid.UUID(ident)) != ident
            or not isinstance(human_ref, str) or not re.fullmatch(r'human:[A-Za-z0-9:._/-]{1,240}', human_ref)
            or any(key in config for key in ('bot_id', 'bot_username', 'miniapp_short_name'))
            or getattr(provider, 'receiver', {}).get('telegram', {}).get('enabled') is not False
            or (config.get('alerts', {}).get('enabled') is True and not read_only_alerts(config, provider))
            or config.get('traffic', {}).get('enabled') is True):
        raise ValueError('Web-only application requires disabled Telegram and no bot adapters')
    return {'application_id': ident, 'human_ref': human_ref}


def current(grant, now):
    """Whether the time of an enrolled grant goes on. None is a device that keeps its access
    until it is removed; a grant without the name, or with anything else, has none."""
    end = grant.get('expires', 0)
    if end is None:
        return grant.get('scope') == 'interaction_only'
    return type(end) is int and now < end <= now + 30 * 86400


def authority(config, provider):
    return hashlib.sha256(json.dumps([application_identity(config, provider), config['origin'],
        config.get('prefix', '/sessions'), provider.binding_bytes.hex()],
        separators=(',', ':')).encode()).hexdigest()


def registered_human(config, human):
    """Who the person is: a number can be given to somebody else, and this names one."""
    return config.get('shared_auth', {}).get('human_ref', 'human:telegram:' + str(human))


def enrolled_for(grant, config, provider):
    """What an enrolled grant has to name. One that keeps its access until it is removed is
    for the application and its person, not for the settings of the receiving profile, so
    no update or change of those takes it away."""
    if grant.get('expires', 0) is not None:
        return authority(config, provider)
    return hashlib.sha256(json.dumps(['until-removed', application_identity(config, provider), config['origin'],
        config.get('prefix', '/sessions'), registered_human(config, provider.human), provider.human], separators=(',', ':')).encode()).hexdigest()


def permitted(method, path, scope='interaction_only', artifact_access=False, alerts_access=False, coordination_access=False, coordination_control_access=False, workspace_access=False, native_decision_access=False):
    if path == '/api/gateway/v1':  # The versioned client descriptor; it grants nothing itself.
        return method == 'GET' and scope in ('interaction_only', 'monitor_readonly')
    if named := re.fullmatch(r'/api/gateway/v1/(topics|changes|commands|files|voice|speech|requests)((?<=requests)/[a-f0-9]{32}(?:/receipt)?)?', path):
        path = '/api/interaction/' + V1_NAMES[named[1]] + (named[2] or '')
    if devices := re.fullmatch(r'/api/gateway/v1/devices(/waiting/[a-f0-9]{64}|/[a-f0-9]{64}/remove)?', path):
        # dashboard/devices.py lets only the person in their own browser do these.
        return scope == 'interaction_only' and (method == 'POST' if (devices[1] or '').endswith('/remove')
            else method in ('GET', 'POST') if devices[1] else method == 'GET')
    if topic := re.fullmatch(r'/api/gateway/v1/topics/([a-f0-9]{24})/(?:history|events)', path):
        path = '/api/interaction/sessions/' + topic[1]
    if re.fullmatch(r'/api/gateway/v1/stream/[0-9]+/files/[a-f0-9]{64}', path):
        # file.read: the event's permission, and that of the daimon's files.
        return (permitted(method, '/api/gateway/v1/stream', scope, artifact_access)
            and permitted(method, '/api/interaction/artifacts', scope, artifact_access))
    if path == '/api/gateway/v1/stream' or re.fullmatch(r'/api/gateway/v1/stream/[0-9]+/text', path):
        # stream.events reads the owner's originals, replies and statuses:
        # exactly the permission of original.list, and only for reading.
        return method == 'GET' and permitted('GET', '/api/interaction/inputs', scope, artifact_access, alerts_access,
            coordination_access, coordination_control_access, workspace_access, native_decision_access)
    if original := re.fullmatch(r'/api/gateway/v1/originals(?:(/[a-f0-9-]{36}|/telegram:[0-9]+)(/trace|/updates)?)?', path):
        # Each v1 original route has its interaction route's permission;
        # original.updates reads the same receipt first, so it has its permission.
        path = '/api/interaction/inputs' + (original[1] or '') + ('/trace' if original[2] == '/trace' else '')
    if method=='POST' and re.fullmatch(r'/api/interaction/requests/[a-f0-9]{32}',path):
        return scope=='interaction_only' and native_decision_access is True
    if path in ('/api/interaction/avatars/voice','/api/interaction/avatars/voice/previews'):
        return scope=='interaction_only' and method in ('GET','POST')
    if re.fullmatch(r'/api/interaction/avatars/missions/[a-f0-9-]{36}',path):
        return scope=='interaction_only' and method in ('GET','POST')
    if path=='/api/interaction/avatars' or path.startswith('/api/interaction/avatars/'):
        return scope=='interaction_only' and (method=='POST' and path=='/api/interaction/avatars'
            or method=='GET' and re.fullmatch(r'/api/interaction/avatars(?:/[a-f0-9-]{36})?',path) is not None)
    if path=='/api/interaction/heartbeat':
        return method=='GET' and scope in ('interaction_only','monitor_readonly') or method=='POST' and scope=='interaction_only'
    if path=='/api/interaction/voice/gpt-live' or path.startswith('/api/interaction/voice/gpt-live/'):
        return scope=='interaction_only' and (
            method=='POST' and path=='/api/interaction/voice/gpt-live'
            or method=='POST' and re.fullmatch(r'/api/interaction/voice/gpt-live/visits/[a-f0-9-]{36}/recordings/(?:[0-9]|[12][0-9]|3[01])',path) is not None
            or method=='GET' and path=='/api/interaction/voice/gpt-live/visits'
            or method=='GET' and re.fullmatch(r'/api/interaction/voice/gpt-live/visits/[a-f0-9-]{36}(?:/events)?',path) is not None)
    if path=='/api/interaction/voice/codex' or path.startswith('/api/interaction/voice/codex/'):
        return scope=='interaction_only'and (
            method=='POST'and path=='/api/interaction/voice/codex'
            or method=='POST'and re.fullmatch(r'/api/interaction/voice/codex/visits/[a-f0-9-]{36}/recordings/(?:[0-9]|[12][0-9]|3[01])',path)is not None
            or method=='POST'and re.fullmatch(r'/api/interaction/voice/codex/visits/[a-f0-9-]{36}/capture/ended',path)is not None
            or method=='GET'and re.fullmatch(r'/api/interaction/voice/codex/visits(?:/[a-f0-9-]{36})?',path)is not None)
    if path == '/api/interaction/commands':
        return method == 'GET' and scope == 'interaction_only'
    if path == '/api/interaction/sessions' or path.startswith('/api/interaction/sessions/'):
        return method == 'GET' and scope == 'interaction_only' and workspace_access is True and re.fullmatch(r'/api/interaction/sessions(?:/[a-f0-9]{24})?',path) is not None
    if path == '/api/interaction/coordination/control':
        return method == 'POST' and scope == 'interaction_only' and coordination_control_access is True
    if path == '/api/interaction/coordination':
        return method == 'GET' and scope == 'interaction_only' and coordination_access is True
    if path == '/api/interaction/foreground':
        return method=='GET' and scope in ('interaction_only','monitor_readonly')
    if path in ('/api/interaction/alerts', '/api/gateway/v1/alerts'):
        return scope == 'interaction_only' and alerts_access is True and method == 'GET'
    if path == '/api/interaction/artifacts' or path.startswith('/api/interaction/artifacts/'):
        return scope == 'interaction_only' and artifact_access is True and method == 'GET' and re.fullmatch(r'/api/interaction/artifacts(?:/[a-f0-9-]{36})?', path) is not None
    if path == '/api/interaction/internal' or path.startswith('/api/interaction/internal/'):
        return scope=='interaction_only' and (
            method=='GET' and re.fullmatch(r'/api/interaction/internal(?:/(?:requests|tasks)/[a-f0-9]{32}(?:/receipt)?)?',path) is not None
            or method=='POST' and re.fullmatch(r'/api/interaction/internal/(?:requests|tasks)/[a-f0-9]{32}',path) is not None)
    if scope == 'monitor_readonly':
        return method == 'GET' and re.fullmatch(r'/api/interaction(?:/(?:part|sonic|events|goals(?:/[a-f0-9-]{36})?|telegram-inputs|inputs(?:/(?:[a-f0-9-]{36}|telegram:[0-9]+)(?:/trace(?:/(?:original|[a-f0-9-]{36}))?|/image)?)?))?', path) is not None
    if scope != 'interaction_only':
        return False
    if method == 'GET':
        if re.fullmatch(r'/api/interaction/inputs/[a-f0-9-]{36}/files/[0-7]',path):return True
        if path == '/api/interaction/telegram-inputs' or re.fullmatch(r'/api/interaction/inputs/telegram:[0-9]+(?:/trace(?:/(?:original|[a-f0-9-]{36}))?|/image)', path):
            return True
        return re.fullmatch(r'/api/interaction(?:/(?:part|sonic|events|goals(?:/[a-f0-9-]{36})?|inputs(?:/[a-f0-9-]{36}(?:/image|/trace(?:/(?:original|[a-f0-9-]{36}))?)?)?|tasks(?:/[a-f0-9]{32})?|requests(?:/[a-f0-9]{32}(?:/receipt)?)?))?', path) is not None
    if method == 'POST':
        return path in ('/api/interaction/inputs', '/api/interaction/draft', '/api/interaction/voice', '/api/interaction/voice/limited', '/api/interaction/voice/openai', '/api/interaction/voice/openai/limited', '/api/interaction/voice/previous', '/api/interaction/voice/previous/limited', '/api/interaction/voice/openai-live', '/api/interaction/voice/openai-live/limited', '/api/interaction/voice/openai-live/interrupt', '/api/interaction/voice/previous-live', '/api/interaction/voice/previous-live/limited', '/api/interaction/voice/recover', '/api/interaction/voice/live', '/api/interaction/voice/openai/live', '/api/interaction/voice/openai/activity', '/api/interaction/voice/activity', '/api/interaction/voice/native', '/api/interaction/visual', '/api/interaction/files', '/api/interaction/audio') or re.fullmatch(r'/api/interaction/inputs/[a-f0-9-]{36}/(?:route|retry|voice-again)', path) is not None or re.fullmatch(r'/api/interaction/tasks/[a-f0-9]{32}', path) is not None
    return False


class Grants:
    def __init__(self, config, provider):
        selected = config.get('companion', {})
        self.default_profile = selected.get('presentation_profile', 'simple')
        if self.default_profile not in ('simple', 'explorer'):
            raise ValueError('Unknown companion presentation profile')
        self.root = None
        self.provider = provider
        self.config = config
        self.home = None  # The shared login, whose standing the app of a person has.
        if selected.get('enabled') is True:
            path = Path(selected['grants_dir'])
            if not path.is_absolute():
                raise ValueError('Absolute private companion grant directory required')
            self.root = directory(path)

    def authenticate(self, token):
        if self.root is None or not re.fullmatch(r'[A-Za-z0-9_-]{43}', token):
            return None
        try:
            private_directory(self.root)
            grant = read_json(self.root / (hashlib.sha256(token.encode()).hexdigest() + '.json'))
            if not isinstance(grant, dict):
                return None
            if not self.alive(grant):
                return None
            if grant.get('kind') == 'app':
                return self.used(hashlib.sha256(token.encode()).hexdigest(), grant)
            grant.setdefault('presentation_profile', self.default_profile)
            return grant
        except (OSError, ValueError, KeyError, TypeError):
            return None

    def alive(self, grant):
        """Whether a grant gives access now. The kind says whose standing it has:
        an enrolled device has what its grant names, under the authority of the
        receiving profile; the app of a person has what their Home session has,
        until they remove it."""
        now, kind = time.time(), grant.get('kind')
        if kind == 'app':
            if (self.home is None or not self.home.enabled or grant.get('human') != self.provider.human
                    or grant.get('device') not in Provider.CLIENT_DEVICES or not isinstance(grant.get('label'), str)
                    or type(grant.get('made')) is not int):
                return False
            whose = self.home.authority()
        elif kind is None:
            whose = enrolled_for(grant, self.config, self.provider)
        else:
            return False
        return (grant.get('schema') == 'telecodex.companion-grant/v1'
            and grant.get('scope') in ('interaction_only','monitor_readonly')
            and grant.get('presentation_profile', self.default_profile) in ('simple','explorer')
            and grant.get('authority') == whose
            and type(grant.get('human')) is int
            and (type(grant.get('expires')) is int if kind == 'app' else current(grant, now))
            and isinstance(grant.get('csrf'), str)
            and re.fullmatch(r'[A-Za-z0-9_-]{43}', grant['csrf']) is not None
            and type(grant.get('workspace_access', False)) is bool
            and type(grant.get('coordination_access', False)) is bool
            and type(grant.get('coordination_control_access', False)) is bool
            and self.provider.authorized(grant['human']))

    def used(self, ident, grant):
        """The app of a person as it is used: its last day of use is written,
        and it can what the person can now. A removed one is never written again."""
        if grant['expires'] < time.time() + APP_LIFE - 86400:
            with lock(self.root / 'owner-mutation.lock'):
                path = self.root / (ident + '.json')
                grant = read_json(path)
                if not isinstance(grant, dict) or grant.get('kind') != 'app' or not self.alive(grant):
                    return None
                grant['expires'] = int(time.time()) + APP_LIFE
                write_json(path, grant)
        person = hashlib.sha256(('daimonapp-person:' + grant['authority']).encode()).hexdigest()
        return {'kind': 'app', 'person': person, 'label': grant['label'], 'device': grant['device'], 'csrf': grant['csrf'],
                'expires': grant['expires'], **self.home.standing()}

    def enroll(self, label, output, seconds, *, scope='interaction_only', profile=None, artifact_access=False, coordination_access=False, workspace_access=False):
        """A new device of the owner. Without seconds it keeps its access until it is removed."""
        profile = self.default_profile if profile is None else profile
        if profile not in ('simple','explorer'):
            raise ValueError('Unknown companion presentation profile')
        if (scope not in ('interaction_only','monitor_readonly') or self.root is None or not isinstance(label, str) or not 1 <= len(label) <= 64
                or any(ord(c) < 32 for c in label)
                or seconds is not None and (type(seconds) is not int or not 60 <= seconds <= 30 * 86400)
                or seconds is None and scope != 'interaction_only'):
            raise ValueError('Enabled companion route, bounded label and lifetime required')
        if type(artifact_access) is not bool or artifact_access and scope != 'interaction_only':
            raise ValueError('File access requires an interaction device')
        if type(coordination_access) is not bool or coordination_access and scope != 'interaction_only':
            raise ValueError('Budget access requires an interaction device')
        if type(workspace_access) is not bool or workspace_access and scope != 'interaction_only':
            raise ValueError('Workspace access requires an interaction device')
        output = Path(output)
        if not output.is_absolute() or output.exists() or output.is_symlink():
            raise ValueError('Select a new absolute private device credential file')
        self.provider.assert_binding()
        human = self.provider.human
        if not self.provider.authorized(human):
            raise ValueError('Receiving human grant is unavailable')
        # Use the real owned entry before minting anything. The existing native
        # controller continues to enforce its owner, enrolled targets and actions.
        self.provider.presentation_list(0, 0)
        token, csrf = secrets.token_urlsafe(32), secrets.token_urlsafe(32)
        ident = hashlib.sha256(token.encode()).hexdigest()
        grant = {'schema':'telecodex.companion-grant/v1', 'scope':scope,
            'label':label, 'human':human,
            'presentation_profile':profile,
            'expires':None if seconds is None else int(time.time()) + seconds, 'csrf':csrf}
        grant['authority'] = enrolled_for(grant, self.config, self.provider)
        if workspace_access:
            grant['workspace_access'] = True
        if artifact_access:
            grant['artifact_access'] = True
        if coordination_access:
            grant['coordination_access'] = True
        credential = {'schema':'telecodex.companion-device/v1',
            'origin':self.config['origin'], 'prefix':self.config.get('prefix', '/sessions'),
            'authorization':'Companion ' + token, 'csrf':csrf,
            # A client reads a number here. It ends nothing: the grant does.
            'expires':grant['expires'] or 0, 'grant_id':ident}
        if scope == 'monitor_readonly':
            credential['scope'] = scope
        self.provider.assert_binding()
        if not self.provider.authorized(human):
            raise ValueError('Receiving human grant changed during enrollment')
        record = self.root / (ident + '.json')
        write_json(record, grant)
        try:
            # Publish the device credential only after its receiving grant exists.
            directory(output.parent)
            fd = os.open(output, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
            try:
                with os.fdopen(fd, 'w') as stream:
                    json.dump(credential, stream)
                    stream.flush()
                    os.fsync(stream.fileno())
                sync_directory(output.parent)
            except BaseException:
                output.unlink()
                raise
        except BaseException:
            record.unlink()
            sync_directory(self.root)
            raise
        return {'grant_id':ident, 'scope':scope, 'expires':grant['expires']}

    def workspace(self, ident, allow):
        if self.root is None or not re.fullmatch(r'[a-f0-9]{64}', ident) or type(allow) is not bool:
            raise ValueError('Select an enrolled interaction workspace grant')
        with lock(self.root / 'owner-mutation.lock'):
            path = self.root / (ident + '.json')
            grant = read_json(path)
            now = time.time()
            if (not isinstance(grant,dict) or grant.get('schema') != 'telecodex.companion-grant/v1'
                    or grant.get('scope') != 'interaction_only'
                    or grant.get('authority') != enrolled_for(grant, self.config, self.provider)
                    or type(grant.get('human')) is not int
                    or grant.get('human') != self.provider.human
                    or not current(grant, now)
                    or not self.provider.authorized(grant['human'])):
                raise ValueError('Existing current owner interaction grant required')
            self.provider.assert_binding()
            grant['workspace_access'] = allow
            write_json(path, grant)
            return {'grant_id':ident,'workspace_access':allow,'scope':grant['scope']}

    def revoke(self, ident):
        if self.root is None or not re.fullmatch(r'[a-f0-9]{64}', ident):
            raise ValueError('Select an enrolled companion grant')
        with lock(self.root / 'owner-mutation.lock'):
            path = self.root / (ident + '.json')
            if not path.exists():
                sync_directory(self.root)
                return {'revoked':True, 'already_absent':True}
            read_json(path)
            path.unlink()
            sync_directory(self.root)
            return {'revoked':True}

    def renew(self, ident, seconds):
        """Extend the same button enrollment without changing captured identity."""
        if (self.root is None or not re.fullmatch(r'[a-f0-9]{64}', ident)
                or type(seconds) is not int or not 60 <= seconds <= 30 * 86400):
            raise ValueError('Select an existing button grant and bounded lifetime')
        with lock(self.root / 'owner-mutation.lock'):
            self.provider.assert_binding()
            path = self.root / (ident + '.json')
            grant = read_json(path)  # Absent/revoked grants are never recreated.
            now = int(time.time())
            if (not isinstance(grant, dict)
                    or grant.get('schema') != 'telecodex.companion-grant/v1'
                    or grant.get('scope') != 'interaction_only'
                    or grant.get('authority') != authority(self.config, self.provider)
                    or type(grant.get('human')) is not int
                    or grant['human'] != self.provider.human
                    or type(grant.get('expires')) is not int
                    or not 0 < grant['expires'] <= now + 30 * 86400
                    or not isinstance(grant.get('csrf'), str)
                    or not re.fullmatch(r'[A-Za-z0-9_-]{43}', grant['csrf'])
                    or not self.provider.authorized(grant['human'])
                    or now + seconds <= grant['expires']):
                raise ValueError('Existing button authority and a later expiry required')
            self.provider.presentation_list(0, 0)
            self.provider.assert_binding()
            if (grant['authority'] != authority(self.config, self.provider)
                    or grant['human'] != self.provider.human
                    or not self.provider.authorized(grant['human'])):
                raise ValueError('Receiving human grant changed during renewal')
            renewed = {**grant, 'expires': now + seconds}
            write_json(path, renewed)
            return {'grant_id':ident, 'scope':grant['scope'], 'expires':renewed['expires'],
                    'previous_expires':grant['expires'], 'renewed':True}

    def reauthorize(self, ident, previous_authority):
        """Explicit owner adoption of a changed receiving profile, same device.

        Ordinary HTTP access and renewal never migrate authority. The owner names
        the retained old authority and validates the live new profile separately.
        No credential, scope, human or lifetime is changed by this operation.
        """
        if (self.root is None or not isinstance(ident,str)
                or not re.fullmatch(r'[a-f0-9]{64}',ident)
                or not isinstance(previous_authority,str)
                or not re.fullmatch(r'[a-f0-9]{64}',previous_authority)):
            raise ValueError('Select an existing grant and its exact previous authority')
        with lock(self.root / 'owner-mutation.lock'):
            self.provider.assert_binding()
            path = self.root / (ident + '.json')
            grant = read_json(path)
            if not isinstance(grant,dict):
                raise ValueError('Existing grant required')
            receiving = enrolled_for(grant,self.config,self.provider)
            now = int(time.time())
            if (grant.get('schema') != 'telecodex.companion-grant/v1'
                    or grant.get('scope') not in ('interaction_only','monitor_readonly')
                    or grant.get('authority') not in (previous_authority,receiving)
                    or type(grant.get('human')) is not int or grant['human'] != self.provider.human
                    or not current(grant, now)
                    or not isinstance(grant.get('csrf'),str)
                    or not re.fullmatch(r'[A-Za-z0-9_-]{43}',grant['csrf'])
                    or not self.provider.authorized(grant['human'])):
                raise ValueError('Existing unexpired same-human grant and exact old authority required')
            self.provider.presentation_list(0,0)
            self.provider.assert_binding()
            if (enrolled_for(grant,self.config,self.provider) != receiving
                    or grant['human'] != self.provider.human
                    or not self.provider.authorized(grant['human'])):
                raise ValueError('Receiving profile changed during explicit adoption')
            changed = grant['authority'] != receiving
            if changed:
                write_json(path,{**grant,'authority':receiving})
            return {'grant_id':ident,'scope':grant['scope'],'expires':grant['expires'],
                    'reauthorized':changed,'already_current':not changed}

    def artifacts(self, ident, allow):
        """Explicit owner change to this one device's retained-file permission."""
        if (self.root is None or not isinstance(ident,str) or
                not re.fullmatch('[a-f0-9]{64}',ident) or type(allow) is not bool):
            raise ValueError('Select one device and an explicit file permission')
        with lock(self.root / 'owner-mutation.lock'):
            self.provider.assert_binding()
            path=self.root/(ident+'.json');grant=read_json(path)
            if (not isinstance(grant,dict) or grant.get('schema')!='telecodex.companion-grant/v1' or grant.get('scope')!='interaction_only'
                    or grant.get('authority')!=enrolled_for(grant,self.config,self.provider)
                    or grant.get('human')!=self.provider.human or not current(grant, time.time())
                    or not self.provider.authorized(self.provider.human)):
                raise ValueError('Current same-human interaction grant required')
            write_json(path,{**grant,'artifact_access':allow})
            return {'grant_id':ident,'artifact_access':allow,'scope':grant['scope']}

    def coordination(self, ident, allow, *, control=False):
        """Explicit owner change to this one device's retained-budget read permission."""
        if (self.root is None or not isinstance(ident,str) or
                not re.fullmatch('[a-f0-9]{64}',ident) or type(allow) is not bool or type(control) is not bool):
            raise ValueError('Select one device and an explicit budget read permission')
        with lock(self.root / 'owner-mutation.lock'):
            self.provider.assert_binding()
            path=self.root/(ident+'.json');grant=read_json(path)
            if (not isinstance(grant,dict) or grant.get('schema')!='telecodex.companion-grant/v1' or grant.get('scope')!='interaction_only'
                    or grant.get('authority')!=enrolled_for(grant,self.config,self.provider)
                    or grant.get('human')!=self.provider.human or not current(grant, time.time())
                    or not self.provider.authorized(self.provider.human)):
                raise ValueError('Current same-human interaction grant required')
            if control:
                grant['coordination_control_access'] = allow
                if allow:
                    grant['coordination_access'] = True
            else:
                grant['coordination_access'] = allow
                if not allow:
                    grant['coordination_control_access'] = False
            write_json(path,grant)
            return {'grant_id':ident,'coordination_access':grant.get('coordination_access',False),
                    'coordination_control_access':grant.get('coordination_control_access',False),'scope':grant['scope']}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--config', required=True, type=Path)
    commands = parser.add_subparsers(dest='command', required=True)
    enroll = commands.add_parser('enroll')
    enroll.add_argument('--label', required=True)
    enroll.add_argument('--output', required=True, type=Path)
    life = enroll.add_mutually_exclusive_group()
    life.add_argument('--seconds', type=int, default=86400)
    life.add_argument('--until-removed', dest='seconds', action='store_const', const=None,
        help='No end: it keeps its access until revoke; only for an interaction device')
    enroll.add_argument('--scope', choices=['interaction_only','monitor_readonly'], default='interaction_only')
    enroll.add_argument('--profile', choices=['simple','explorer'])
    enroll.add_argument('--artifact-access', action='store_true')
    enroll.add_argument('--coordination-access', action='store_true')
    enroll.add_argument('--workspace-access', action='store_true')
    revoke = commands.add_parser('revoke')
    revoke.add_argument('grant_id')
    renew = commands.add_parser('renew')
    renew.add_argument('grant_id')
    renew.add_argument('--seconds', required=True, type=int)
    adopt = commands.add_parser('reauthorize')
    adopt.add_argument('grant_id')
    adopt.add_argument('--previous-authority',required=True)
    files=commands.add_parser('artifacts')
    files.add_argument('grant_id')
    decision=files.add_mutually_exclusive_group(required=True)
    decision.add_argument('--allow',dest='allow',action='store_true')
    decision.add_argument('--deny',dest='allow',action='store_false')
    budgets=commands.add_parser('coordination')
    budgets.add_argument('grant_id')
    budgets.add_argument('--control', action='store_true', help='Explicit signed funding-control permission; includes budget reading')
    budget_decision=budgets.add_mutually_exclusive_group(required=True)
    budget_decision.add_argument('--allow',dest='allow',action='store_true')
    budget_decision.add_argument('--deny',dest='allow',action='store_false')
    workspace=commands.add_parser('workspace')
    workspace.add_argument('grant_id')
    workspace_decision=workspace.add_mutually_exclusive_group(required=True)
    workspace_decision.add_argument('--allow',dest='allow',action='store_true')
    workspace_decision.add_argument('--deny',dest='allow',action='store_false')
    args = parser.parse_args()
    from .provider import Provider
    provider = None
    try:
        config = tomllib.loads(args.config.read_text())
        provider = Provider(config)
        grants = Grants(config, provider)
        if args.command == 'enroll':
            result = grants.enroll(args.label, args.output, args.seconds, scope=args.scope, profile=args.profile,artifact_access=args.artifact_access,coordination_access=args.coordination_access,workspace_access=args.workspace_access)
        elif args.command == 'workspace':
            result = grants.workspace(args.grant_id, args.allow)
        elif args.command == 'coordination':
            result = grants.coordination(args.grant_id, args.allow, control=args.control)
        elif args.command == 'renew':
            result = grants.renew(args.grant_id, args.seconds)
        elif args.command == 'reauthorize':
            result = grants.reauthorize(args.grant_id,args.previous_authority)
        elif args.command == 'artifacts':
            result = grants.artifacts(args.grant_id,args.allow)
        else:
            result = grants.revoke(args.grant_id)
        print(json.dumps(result))  # Never emit the credential or its private path.
    except (OSError, ValueError, KeyError, RenderError):
        parser.exit(2, 'Companion operation unavailable; inspect owner-local configuration and grant.\n')
    finally:
        if provider is not None:
            provider.close()


if __name__ == '__main__':
    main()
