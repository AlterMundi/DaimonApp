"""The client of the Daimon Alerts service of this host, and the codes of its refusals."""
import hashlib
import itertools
import json
import os
import re
import stat
import urllib.error
import urllib.parse
import urllib.request

from .contract import validate


class AlertsUnavailable(Exception):
    """Safe codes only; never propagate credential-bearing network exceptions."""


def identifier(value):
    if not isinstance(value, str) or not re.fullmatch(r'[A-Za-z0-9_-]{1,128}', value):
        raise AlertsUnavailable('invalid_identifier')
    return value


def private_token(path):
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd) as stream:
        info = os.fstat(stream.fileno())
        if not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
            raise AlertsUnavailable('unsafe_credential_reference')
        token = stream.read(4097).strip()
    if not token or len(token) > 4096 or not re.fullmatch(r'[!-~]+', token):
        raise AlertsUnavailable('invalid_credential_reference')
    return token


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


def opener():
    return urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect())


class Client:
    def __init__(self, config):
        self.base = config['base_url'].rstrip('/')
        parts = urllib.parse.urlsplit(self.base)
        if (parts.scheme != 'http' or parts.hostname not in ('127.0.0.1', '::1')
                or parts.username or parts.password or parts.query or parts.fragment
                or parts.path or not parts.port):
            raise ValueError('Alerts v1 requires a configured loopback HTTP endpoint')
        self.token_file = config['token_file']
        self.fingerprint = hashlib.sha256(private_token(self.token_file).encode()).hexdigest()
        self.opener = opener()

    def assert_binding(self):
        token = private_token(self.token_file)
        if hashlib.sha256(token.encode()).hexdigest() != self.fingerprint:
            raise AlertsUnavailable('credential_binding_changed')
        return token

    def call(self, method, path, shape, value=None):
        token = self.assert_binding()
        request = urllib.request.Request(self.base + path, method=method,
            data=json.dumps(value).encode() if value is not None else None,
            headers={'Authorization': 'Bearer ' + token,
                     'Content-Type': 'application/json'})
        try:
            with self.opener.open(request, timeout=5) as response:
                if response.status not in (200, 201):
                    raise AlertsUnavailable('operation_unconfirmed')
                raw = response.read(4 * 1024 * 1024 + 1)
                if len(raw) > 4 * 1024 * 1024:
                    raise AlertsUnavailable('response_too_large')
                result = validate(json.loads(raw), shape)
            return result
        except urllib.error.HTTPError as error:
            try:
                code = validate(json.loads(error.read(16384)), 'Error')['error']
            except (ValueError, KeyError, RecursionError, OSError):
                code = 'invalid_response'
            raise AlertsUnavailable(code) from None
        except (OSError, ValueError, RecursionError):
            raise AlertsUnavailable('service_unavailable') from None

    def pages(self, route, shape, cursor=None, **filters):
        """Each page, from a cursor of the service, with the cursor of the next one: None after the last."""
        seen = set()
        while True:
            query = {**filters, 'limit': 100}
            if cursor is not None:
                query['cursor'] = cursor
            page = self.call('GET', route + '?' + urllib.parse.urlencode(query), shape)
            if len(page['items']) > 100:
                raise AlertsUnavailable('invalid_response')
            cursor = page['next_cursor']
            if cursor is not None and (not re.fullmatch(r'[1-9][0-9]{0,19}', cursor) or cursor in seen):
                raise AlertsUnavailable('invalid_cursor')
            yield page['items'], cursor
            if cursor is None:
                return
            seen.add(cursor)

    def collection(self, route, shape, **filters):
        items, cursor = [], None
        # Bounded full pagination; a truncated view is explicitly labelled.
        for page, cursor in itertools.islice(self.pages(route, shape, **filters), 2):
            items.extend(page)
        return items, cursor is not None
