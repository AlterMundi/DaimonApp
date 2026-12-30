"""The person's own devices: an app asks, the person accepts it in their Home, and it speaks as them.

The credential is a secret that the app makes and keeps: here only its SHA-256 is known, which is
also the name of its grant. The grant is a companion grant of the kind `app`. It keeps no
permission: what the app may do is what the person's Home session may do when it is used.
"""
import base64
import hashlib
import re
import threading
import time

from scripts.speech_render import lock, sync_directory

from .companion import APP_LIFE
from .private_state import read_json, write_json
from .provider import Provider

WAITING = 16
WAIT = 600


def code(challenge):
    """Six digits that both sides work out, for the person to compare."""
    number = int(hashlib.sha256(('daimonapp-code:' + challenge).encode()).hexdigest(), 16) % 10**6
    return f'{number:06d}'


def csrf(challenge):
    """The action token of an app: the app works it out too, so nothing has to be sent to it."""
    value = hashlib.sha256(('daimonapp-csrf:' + challenge).encode()).digest()
    return base64.urlsafe_b64encode(value).decode().rstrip('=')


class Devices:
    def __init__(self, grants):
        self.grants = grants
        self.asks = {}
        self.guard = threading.Lock()

    @property
    def enabled(self):
        return self.grants.root is not None and self.grants.home is not None and self.grants.home.enabled

    def _open(self, now):
        self.asks = {k: v for k, v in self.asks.items() if v['until'] > now}
        return self.asks

    def ask(self, body):
        """An app asks to be a device of the person. It is given nothing."""
        if not self.enabled:
            raise LookupError('Devices are not enabled')
        if not isinstance(body, dict) or set(body) != {'challenge', 'label', 'device'}:
            raise ValueError('Unknown request')
        challenge, label, device = body['challenge'], body['label'], body['device']
        if (not isinstance(challenge, str) or not re.fullmatch('[a-f0-9]{64}', challenge)
                or not isinstance(label, str) or not 1 <= len(label) <= 64 or not label.isprintable()
                or device not in Provider.CLIENT_DEVICES):
            raise ValueError('Unknown request')
        with self.guard:
            now = time.time()
            asks = self._open(now)
            if challenge not in asks:
                if (self.grants.root / (challenge + '.json')).exists():
                    raise ValueError('This device was accepted already')
                if len(asks) >= WAITING:
                    raise BlockingIOError('Too many devices are waiting')
                asks[challenge] = {'label': label, 'device': device, 'state': 'waiting', 'until': now + WAIT}
            home = self.grants.home
            return {'code': code(challenge), 'expires': int(asks[challenge]['until']),
                    'page': home.origin + home.entry + 'pair?device=' + challenge}

    def waiting(self, challenge):
        """What the person sees before they decide."""
        with self.guard:
            ask = self._open(time.time()).get(challenge)
            if ask is None or ask['state'] != 'waiting':
                raise LookupError('Nobody waits with this code')
            return {'label': ask['label'], 'device': ask['device'], 'code': code(challenge)}

    def decide(self, challenge, accept):
        """The person accepts or refuses. Only their Home session reaches this."""
        with self.guard:
            now = time.time()
            ask = self._open(now).get(challenge)
            if ask is None or ask['state'] != 'waiting':
                raise LookupError('Nobody waits with this code')
            if accept:
                self.grants.provider.assert_binding()
                human = self.grants.provider.human
                if not self.grants.provider.authorized(human):
                    raise PermissionError('The person has no access now')
                write_json(self.grants.root / (challenge + '.json'), {
                    'schema': 'telecodex.companion-grant/v1', 'kind': 'app', 'scope': 'interaction_only',
                    'label': ask['label'], 'device': ask['device'], 'human': human,
                    'authority': self.grants.home.authority(), 'made': int(now),
                    'expires': int(now) + APP_LIFE, 'csrf': csrf(challenge)})
            ask['state'] = 'accepted' if accept else 'refused'
            return {'state': ask['state']}

    def claim(self, body):
        """The app learns, once, what the person decided. Who asks shows the secret."""
        secret = body.get('secret') if isinstance(body, dict) and set(body) == {'secret'} else None
        if not isinstance(secret, str) or not re.fullmatch('[A-Za-z0-9_-]{43}', secret):
            raise ValueError('Unknown request')
        challenge = hashlib.sha256(secret.encode()).hexdigest()
        with self.guard:
            asks = self._open(time.time())
            ask = asks.get(challenge)
            if ask is None:
                raise LookupError('Nobody waits with this secret')
            if ask['state'] == 'waiting':
                return {'state': 'waiting'}
            del asks[challenge]
            if ask['state'] == 'refused':
                return {'state': 'refused'}
        grant = read_json(self.grants.root / (challenge + '.json'))
        home = self.grants.home
        return {'state': 'accepted', 'origin': home.origin, 'prefix': home.entry.rstrip('/'),
                'expires': grant['expires'], 'grant_id': challenge}

    def list(self):
        """The devices of the person that have access now."""
        if not self.enabled:
            return []
        found = []
        for path in self.grants.root.glob('*.json'):
            try:
                grant = read_json(path)
            except (OSError, ValueError):
                continue
            if isinstance(grant, dict) and grant.get('kind') == 'app' and self.grants.alive(grant):
                found.append({'id': path.stem, 'label': grant['label'], 'device': grant['device'],
                              'made': grant['made'], 'used': grant['expires'] - APP_LIFE,
                              'expires': grant['expires']})
        return sorted(found, key=lambda one: -one['used'])

    def remove(self, ident):
        """Takes a device back. Its next request finds nothing."""
        if not self.enabled or not re.fullmatch('[a-f0-9]{64}', ident):
            raise LookupError('No such device')
        with lock(self.grants.root / 'owner-mutation.lock'):
            path = self.grants.root / (ident + '.json')
            try:
                grant = read_json(path)
            except FileNotFoundError:
                raise LookupError('No such device') from None
            if not isinstance(grant, dict) or grant.get('kind') != 'app':
                raise LookupError('No such device')
            path.unlink()
            sync_directory(self.grants.root)


def install(app, devices, authorize_async, csrf_matches):
    from fastapi import HTTPException, Request
    from fastapi.responses import JSONResponse
    from starlette.concurrency import run_in_threadpool

    async def answer(call, *named):
        try:
            value = await run_in_threadpool(call, *named)
        except LookupError as error:
            raise HTTPException(404, str(error)) from None
        except PermissionError as error:
            raise HTTPException(403, str(error)) from None
        except BlockingIOError as error:
            raise HTTPException(429, str(error)) from None
        except ValueError as error:
            raise HTTPException(400, str(error)) from None
        except OSError:
            raise HTTPException(503, 'Devices unavailable; try again') from None
        return JSONResponse(value if value is not None else {}, headers={'Cache-Control': 'private, no-store'})

    async def body(request):
        try:
            return await request.json()
        except ValueError:
            raise HTTPException(400, 'Unknown request') from None

    async def person(request, write=False):
        """The person in their own browser: no device accepts, lists or removes another one."""
        session = await authorize_async(request)
        if request.headers.getlist('authorization') and dict(session).get('scope') is not None:
            raise HTTPException(403, 'Do this from your Home')
        if write and not csrf_matches(request, session):
            raise HTTPException(403, 'Action token missing')

    # `device.ask` and `device.claim` come from an app that has no credential yet.
    @app.post('/api/gateway/v1/devices/ask')
    async def ask(request: Request):
        return await answer(devices.ask, await body(request))

    @app.post('/api/gateway/v1/devices/claim')
    async def claim(request: Request):
        return await answer(devices.claim, await body(request))

    @app.get('/api/gateway/v1/devices')
    async def every(request: Request):
        await person(request)
        return await answer(lambda: {'devices': devices.list()})

    @app.get('/api/gateway/v1/devices/waiting/{challenge}')
    async def waiting(request: Request, challenge: str):
        await person(request)
        return await answer(devices.waiting, challenge)

    @app.post('/api/gateway/v1/devices/waiting/{challenge}')
    async def decide(request: Request, challenge: str):
        await person(request, write=True)
        value = await body(request)
        if not isinstance(value, dict) or set(value) != {'accept'} or type(value['accept']) is not bool:
            raise HTTPException(400, 'Unknown request')
        return await answer(devices.decide, challenge, value['accept'])

    @app.post('/api/gateway/v1/devices/{ident}/remove')
    async def remove(request: Request, ident: str):
        await person(request, write=True)
        return await answer(devices.remove, ident)
