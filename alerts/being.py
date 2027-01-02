"""Who this being is for its alerts: its person, its store and its bot, as its configuration says.

What its configuration selects is its authority: if that changes while this runs, nothing
more is done with it. Nothing here reads a store of conversations.
"""
import hashlib
import json
import os
from pathlib import Path
import re
import socket
import stat
import struct
import tomllib

from .private import read_json

SPLIT_SCHEMA = 'daimon.sessions-telegram-split/v1'


class ProviderUnavailable(Exception):
    pass


class OwnerControlUnavailable(ProviderUnavailable):
    """The owner control socket could not be reached or did not finish replying."""


class OwnerControlNotSubmitted(OwnerControlUnavailable):
    """The owner socket was unavailable before any request bytes were written."""


class OwnerControlReplyUnavailable(OwnerControlUnavailable):
    """The owner socket closed before returning a complete acknowledgement."""


class OwnerControlRefused(ProviderUnavailable):
    """The owner answered with an explicit refusal (ok: false) and its reason."""
    def __init__(self, reason):
        super().__init__('Receiving operation was not confirmed; inspect its status')
        self.reason = reason


class OwnerControlIdentityMismatch(ProviderUnavailable):
    """The owner control socket or reply does not match the configured receiving identity."""


def receiving_authority(receiver, *, legacy_native_helpers=False):
    """Only dependencies that select this dashboard's actor/data/control scope."""
    telegram = receiver.get('telegram', {})
    interaction = receiver.get('interaction')
    if legacy_native_helpers and isinstance(interaction, dict):
        # Some installed Sessions profiles excluded native-only helper selectors.
        interaction = {key: value for key, value in interaction.items()
                       if key not in ('private_projection', 'alerts_repair')}
    if isinstance(interaction, dict) and isinstance(interaction.get('matrix_transport'), dict):
        # Resource/tool ceilings constrain native work, not dashboard identity.
        # Keep all actor, route, credential and funding selectors in the binding.
        transport = {key: value for key, value in interaction['matrix_transport'].items()
                     if key != 'native_host_restrictions'
                     and not (legacy_native_helpers and key == 'native_attention_host_restrictions')}
        interaction = {**interaction, 'matrix_transport': transport}
    return json.dumps({
        'db_path': receiver.get('db_path'),
        'session_control': receiver.get('session_control'),
        'interaction': interaction,
        'voice': receiver.get('voice'),
        # Disabled transport is part of a web-only receiver's authority. Keep
        # legacy enabled/omitted bindings byte-identical while fencing any
        # post-start change away from explicitly disabled Telegram.
        'telegram': {**{key: telegram.get(key) for key in
                       ('api_base', 'bot_token', 'bot_token_file')},
                     **({'enabled': False} if telegram.get('enabled') is False else {}),
                     **({'external_polling': True, 'external_bot_id': telegram.get('external_bot_id')}
                        if telegram.get('external_polling') is True else {})},
        'native_binary': receiver.get('codex', {}).get('binary', 'codex'),
    }, sort_keys=True, separators=(',', ':')).encode()


def control(path, nonce=None, command=None, *, envelope=None, extra=None, timeout=12):
    """One bounded connect-only request; a lost acknowledgement is not retried.

    The command is always explicit, never a default. A Stop of everything is none:
    only the person orders it, with their own `/stop all`.
    """
    if envelope is None and not (isinstance(command, str) and command.strip()):
        raise ValueError('Control command required')
    if envelope is None and command.strip() in ('all', 'stop all'):
        raise ValueError('Everything is stopped only by /stop all, as a message of the person. Nothing was sent.')
    with socket.socket(socket.AF_UNIX) as stream:
        stream.settimeout(timeout)
        try:
            meta = Path(path).lstat()
            parent = Path(path).parent.lstat()
            if (not stat.S_ISSOCK(meta.st_mode) or meta.st_uid != os.getuid()
                    or meta.st_mode & 0o077 or not stat.S_ISDIR(parent.st_mode)
                    or parent.st_uid != os.getuid() or parent.st_mode & 0o077):
                raise ProviderUnavailable('Receiving control socket unavailable')
            stream.connect(str(path))
            _, uid, _ = struct.unpack('3i', stream.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))
            if uid != os.getuid():
                raise OwnerControlIdentityMismatch('Receiving control owner mismatch')
        except (OSError, ProviderUnavailable) as error:
            if envelope is not None:
                raise OwnerControlNotSubmitted('Receiving operation was not submitted') from error
            raise
        request = envelope if envelope is not None else {'command': command, 'nonce': nonce, **(extra or {})}
        stream.sendall(json.dumps(request).encode() + b'\n')
        data = bytearray()
        while b'\n' not in data:
            block = stream.recv(min(4096, 262145 - len(data)))
            if not block:
                raise OwnerControlReplyUnavailable('Receiving operation acknowledgement unavailable')
            if len(data) + len(block) > 262144:
                raise ProviderUnavailable('Receiving operation acknowledgement unavailable')
            data.extend(block)
        reply = json.loads(data)
        if reply.get('ok') is not True:
            reason = reply.get('error')
            raise OwnerControlRefused(reason[:400] if isinstance(reason, str) else None)
        return reply['result']


def verified_binding(record, provider):
    if not isinstance(record, dict) or set(record) != {
        'schema', 'bot_id', 'bot_username', 'human', 'credential_fingerprint',
        'telegram_endpoint', 'gateway_authority_sha256', 'legacy_authority',
        'legacy_receiver_sha256', 'legacy_alerts_binding', 'alerts_projection',
        'traffic_config_sha256',
    } or record['schema'] != SPLIT_SCHEMA:
        raise ValueError('Invalid Sessions Telegram split binding')
    for key in ('credential_fingerprint', 'gateway_authority_sha256', 'legacy_receiver_sha256'):
        if not isinstance(record[key], str) or re.fullmatch(r'[0-9a-f]{64}', record[key]) is None:
            raise ValueError('Invalid Sessions Telegram binding digest')
    for key in ('legacy_alerts_binding', 'alerts_projection', 'traffic_config_sha256'):
        if record[key] is not None and (
                not isinstance(record[key], str) or re.fullmatch(r'[0-9a-f]{64}', record[key]) is None):
            raise ValueError('Invalid Sessions Telegram binding digest')
    gateway = provider.receiver.get('telegram', {})
    legacy = json.loads(bytes.fromhex(record['legacy_authority']))
    previously_selected = legacy.pop('telegram')
    current = json.loads(provider.selected_binding)
    current.pop('telegram')
    current_legacy = json.loads(receiving_authority(provider.receiver, legacy_native_helpers=True))
    current_legacy.pop('telegram')
    if (legacy not in (current, current_legacy) or provider.human != record['human'] or provider.config['bot_id'] != record['bot_id']
            or provider.config.get('bot_username') != record['bot_username']
            or gateway.get('enabled', True) is not True or gateway.get('external_polling') is not True
            or gateway.get('external_bot_id') not in (None, record['bot_id'])
            or any(gateway.get(key) for key in ('bot_token', 'bot_token_file', 'bot_token_env'))
            or previously_selected.get('bot_token') is not None
            or hashlib.sha256(provider.selected_binding).hexdigest() != record['gateway_authority_sha256']):
        raise ValueError('Sessions Telegram split authority changed')
    return record


class Being:
    def __init__(self, config):
        self.config = config
        self.receiver_path = Path(config['receiver_config'])
        self.receiver_bytes = self.receiver_path.read_bytes()
        self.receiver = tomllib.loads(self.receiver_bytes.decode())
        self.selected_binding = receiving_authority(self.receiver)
        self.binding_bytes = self.selected_binding
        # Exact receiver bytes last verified against this selected binding.
        self.verified_receiver = (self.receiver_bytes, self.selected_binding)
        self.human = int(self.receiver['session_control']['human_id'])
        self.telegram_split_path = None
        self.telegram_split = None
        if config.get('telegram_split_binding') is not None:
            self.telegram_split_path = Path(config['telegram_split_binding'])
            self.telegram_split = verified_binding(read_json(self.telegram_split_path), self)
            self.binding_bytes = bytes.fromhex(self.telegram_split['legacy_authority'])

    def assert_binding(self):
        # Every request and receiver tick checks the binding several times; a
        # large receiver profile (an expression pack) costs ~20 ms of pure-Python
        # TOML parsing per check. Re-read the bytes every time but parse them
        # only when they differ from the bytes that last matched the binding.
        try:
            raw = self.receiver_path.read_bytes()
            current = (self.selected_binding if (raw, self.selected_binding) == self.verified_receiver
                       else receiving_authority(tomllib.loads(raw.decode())))
            if self.telegram_split_path is not None and read_json(self.telegram_split_path) != self.telegram_split:
                raise ValueError('Sessions Telegram binding changed')
        except (OSError, ValueError):
            raise ProviderUnavailable('Receiving configuration unavailable') from None
        if current != self.selected_binding:
            raise ProviderUnavailable('Receiving grant changed; operator must requalify the dashboard')
        self.verified_receiver = (raw, current)

    def authorized(self, human):
        """Whether it is the person of this being, by a configuration that did not change."""
        try:
            self.assert_binding()
        except (OSError, ProviderUnavailable):
            return False
        return human == self.human


def has_bot(provider):
    """Whether the receiving configuration names a Telegram bot (directly or split)."""
    if getattr(provider, 'telegram_split', None) is not None:
        return True
    receiver = getattr(provider, 'receiver', None)
    telegram = receiver.get('telegram') if isinstance(receiver, dict) else None
    return isinstance(telegram, dict) and 'bot_token_file' in telegram
