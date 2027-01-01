"""The sending of a notice to the person by their Telegram bot.

It is a bridge (#1787): who decides what concerns the person is the receiver, and
the one that talks to them is to be the core, by the ways it has. This ends with
the crossing of Telegram to it.
"""
import json
import time
import urllib.error
import urllib.parse
import urllib.request

from .being import OwnerControlNotSubmitted, ProviderUnavailable, control
from .client import AlertsUnavailable, opener, private_token
from .notice import load as load_notices


def notices_for(config, provider):
    """The human's language: explicit alerts.language, then the receiver's human request language."""
    receiver = getattr(provider, 'receiver', None)
    telegram = receiver.get('telegram') if isinstance(receiver, dict) else None
    fallback = telegram.get('human_request_language') if isinstance(telegram, dict) else None
    settings = config.get('alerts', {})
    channel = settings.get('daimon_channel', [])
    if not isinstance(channel, list) or len(channel) > 16 or not all(isinstance(p, str) and 0 < len(p) <= 256 for p in channel):
        raise ValueError('Invalid daimon channel patterns')
    return load_notices(settings.get('language') or fallback, channel)


class Sender:
    def __init__(self, provider, config):
        self.provider, self.config = provider, config
        self.split = getattr(provider, 'telegram_split', None)
        self.verified = False
        self.next_send = 0
        self.notices = notices_for(config, provider)
        if self.split is not None:
            self.socket_path = provider.receiver['session_control']['socket_path']
            return
        telegram = provider.receiver['telegram']
        self.token_file = telegram['bot_token_file']
        self.token = private_token(self.token_file)
        self.base = telegram.get('api_base', 'https://api.telegram.org').rstrip('/')
        parts = urllib.parse.urlsplit(self.base)
        if (parts.scheme not in ('http', 'https') or not parts.hostname
                or parts.username or parts.password or parts.query or parts.fragment
                or (parts.scheme == 'http' and parts.hostname not in ('127.0.0.1', '::1'))):
            raise AlertsUnavailable('unsafe_telegram_endpoint')
        self.opener = opener()

    def assert_binding(self):
        self.provider.assert_binding()
        if self.split is None and private_token(self.token_file) != self.token:
            raise AlertsUnavailable('bot_binding_changed')

    def call(self, method, payload):
        self.assert_binding()
        if self.split is not None:
            return self.call_gateway(method, payload)
        request = urllib.request.Request(f'{self.base}/bot{self.token}/{method}',
            data=json.dumps(payload).encode(), headers={'Content-Type': 'application/json'})
        if method == 'sendMessage' and not self.provider.authorized(self.provider.human):
            raise AlertsUnavailable('receiving_grant_unavailable')
        try:
            try:
                response = self.opener.open(request, timeout=8)
            except urllib.error.HTTPError as error:
                response = error
            with response:
                raw = response.read(65537)
                if len(raw) > 65536:
                    return None
                return json.loads(raw)
        except (OSError, ValueError, RecursionError):
            return None

    def call_gateway(self, method, payload):
        request = {'credential_fingerprint': self.split['credential_fingerprint']}
        if method == 'getMe' and not payload:
            request = {'operation': 'status'}
        elif payload.get('chat_id') != self.provider.human:
            raise AlertsUnavailable('receiving_grant_unavailable')
        elif method == 'sendMessage' and set(payload) == {'chat_id', 'text'}:
            request.update(operation='alert', text=payload['text'])
        elif method == 'getChatMenuButton' and set(payload) == {'chat_id'}:
            request.update(operation='menu_read')
        elif method == 'setChatMenuButton' and set(payload) == {'chat_id', 'menu_button'}:
            request.update(operation='menu_write', menu=payload['menu_button'])
        else:
            raise AlertsUnavailable('unsupported_telegram_operation')
        try:
            result = control(self.socket_path, envelope={'sessions_telegram': request})
        except OwnerControlNotSubmitted:
            return None if method == 'getMe' else {'ok': False, 'not_submitted': True}
        except (OSError, ValueError, ProviderUnavailable):
            return None
        if method == 'getMe':
            if (not isinstance(result, dict)
                    or result.get('credential_fingerprint') != self.split['credential_fingerprint']):
                return None
            return {'ok': True, 'result': result}
        return result

    def verify(self):
        if self.split is not None or not self.verified:
            response = self.call('getMe', {})
            bot = response.get('result', {}) if isinstance(response, dict) else {}
            if (not isinstance(response, dict) or not isinstance(bot, dict) or response.get('ok') is not True
                    or type(bot.get('id')) is not int or bot['id'] != self.config['bot_id']
                    or bot.get('username') != self.config.get('bot_username')):
                raise AlertsUnavailable('receiving_bot_unconfirmed')
            self.verified = True

    def send(self, projection, card=None):
        # Same private-chat cadence as the existing activity companion.
        time.sleep(max(0, self.next_send - time.monotonic()))
        self.next_send = time.monotonic() + 1
        # Plain notice in the human's language; producer text, IDs and codes stay diagnostic.
        text = self.notices.render(projection, card=card)
        response = self.call('sendMessage', {'chat_id': self.provider.human, 'text': text})
        if isinstance(response, dict):
            result = response.get('result', {})
            if (response.get('ok') is True and isinstance(result, dict)
                    and type(result.get('message_id')) is int and result['message_id'] > 0
                    and isinstance(result.get('chat'), dict)
                    and type(result['chat'].get('id')) is int
                    and result['chat']['id'] == self.provider.human):
                return {'outcome': 'delivered', 'message_ref': f"telegram-{result['message_id']}",
                        'destination_ref': f'telegram-{self.provider.human}'}
            if response.get('ok') is False and (
                    response.get('not_submitted') is True or
                    type(response.get('error_code')) is int and 400 <= response['error_code'] < 500):
                return {'outcome': 'failed'}
        return {'outcome': 'uncertain'}
