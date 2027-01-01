"""Explicit bot menu selection; never starts or replaces the update consumer."""
import argparse
import hashlib
import json
import re
from pathlib import Path
import tomllib
import urllib.request
from urllib.parse import urlsplit

from scripts.activity_indicator import Telegram
from alerts.being import Being, control
from alerts.private import private_directory, read_json, write_json


def menu_selection(config):
    """Select the shared HTTPS launcher or this bot's existing Sessions entry."""
    launcher = config.get('launcher_url')
    if launcher is not None:
        try:
            if not isinstance(launcher, str) or any(c.isspace() or c in "\\\"'<>" for c in launcher):
                raise ValueError()
            parsed = urlsplit(launcher); parsed.port
            if (parsed.scheme != 'https' or not parsed.hostname or parsed.username or parsed.password
                    or parsed.query or parsed.fragment or parsed.hostname in ('t.me','telegram.me','telegram.dog')):
                raise ValueError()
        except ValueError:
            raise SystemExit('Invalid HTTPS launcher URL; no menu mutation requested') from None
        return {'type':'web_app','text':'Apps','web_app':{'url':launcher}}
    return sessions_selection(config)


def sessions_selection(config):
    """Keep alert destinations independent of the chosen bot menu."""
    short_name = config.get('miniapp_short_name')
    if short_name is None:
        url = config['origin'].rstrip('/') + config.get('prefix', '/sessions') + '/'
    else:
        username = config.get('bot_username')
        if not isinstance(short_name, str) or not re.fullmatch(r'[A-Za-z0-9_]{1,64}', short_name):
            raise SystemExit('Invalid registered Mini App short name; no menu mutation requested')
        if not isinstance(username, str) or not re.fullmatch(r'[A-Za-z0-9_]{1,64}', username):
            raise SystemExit('Invalid receiving bot username; no menu mutation requested')
        url = f'https://t.me/{username}/{short_name}?mode=compact'
    return {'type': 'web_app', 'text': 'Sessions', 'web_app': {'url': url}}


def split_menu(provider, method, payload):
    """The same for a bot that the Gateway has: it takes these of the menu alone, for its own person."""
    split = provider.telegram_split
    provider.assert_binding()
    if method == 'getMe':
        request = {'operation': 'status'}
    else:
        if payload['chat_id'] != provider.human:
            raise ValueError('another person')
        request = {'credential_fingerprint': split['credential_fingerprint'],
                   **{'getChatMenuButton': {'operation': 'menu_read'},
                      'setChatMenuButton': {'operation': 'menu_write', 'menu': payload.get('menu_button')}}[method]}
    result = control(provider.receiver['session_control']['socket_path'], envelope={'sessions_telegram': request})
    if method != 'getMe':
        return result
    if result.get('credential_fingerprint') != split['credential_fingerprint']:
        raise ValueError('another bot')
    return {'ok': True, 'result': result}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--config', required=True)
    parser.add_argument('operation', choices=['inspect-menu', 'publish-menu', 'restore-menu', 'prepare-telegram-split'])
    parser.add_argument('--gateway-config')
    parser.add_argument('--adapter-config')
    parser.add_argument('--output')
    parser.add_argument('--legacy-native-helpers', action='store_true')
    args = parser.parse_args()
    config = tomllib.loads(Path(args.config).read_text())
    if args.operation == 'prepare-telegram-split':
        if not all((args.gateway_config, args.adapter_config, args.output)):
            parser.error('Telegram split requires --gateway-config, --adapter-config and --output')
        from .telegram_split import prepare
        prepare(config, args.gateway_config, args.adapter_config, args.output,
                legacy_native_helpers=args.legacy_native_helpers)
        print(json.dumps({'state': 'prepared'}))
        return
    if any((args.gateway_config, args.adapter_config, args.output, args.legacy_native_helpers)):
        parser.error('Split profile options apply only to prepare-telegram-split')
    if 'application_id' in config:
        raise SystemExit('Web-only application has no Telegram menu')
    receiver_bytes = Path(config['receiver_config']).read_bytes()
    receiver = tomllib.loads(receiver_bytes.decode())
    provider = None
    if config.get('telegram_split_binding') is not None:
        provider = Being(config)
    else:
        telegram = Telegram(receiver['telegram'])  # Embedded compatibility path.
    human = receiver['session_control']['human_id']
    state = private_directory(config['state_dir'])
    binding = {'bot_id':config['bot_id'],'human':human,
               'receiver_hash': (provider.telegram_split['legacy_receiver_sha256'] if provider
                                 else hashlib.sha256(receiver_bytes).hexdigest())}

    def api(method, payload):
        try:
            if provider is not None:
                result = split_menu(provider, method, payload)
            else:
                request = urllib.request.Request(f'{telegram.base}/bot{telegram.token}/{method}',
                            data=json.dumps(payload).encode(), headers={'Content-Type':'application/json'})
                with urllib.request.urlopen(request, timeout=10) as response:
                    result = json.load(response)
            if not isinstance(result, dict) or result.get('ok') is not True:
                raise ValueError()
            return result['result']
        except Exception:
            # Credential-bearing URLs/exceptions never enter logs or model output.
            raise SystemExit('Telegram menu operation unconfirmed') from None

    bot = api('getMe', {})
    if bot.get('id') != config['bot_id'] or bot.get('username') != config.get('bot_username'):
        raise SystemExit('Receiving bot binding mismatch')
    previous = api('getChatMenuButton', {'chat_id':human})
    if args.operation == 'inspect-menu':
        print(json.dumps({'menu_type':previous['type'], 'text':previous.get('text'),
                          'has_main_web_app':bot.get('has_main_web_app', False)}))
        return
    rollback = state / 'menu-before.json'
    selected = menu_selection(config) if args.operation != 'restore-menu' else None
    if args.operation == 'restore-menu':
        record = read_json(rollback)
        if record.get('binding') != binding:
            raise SystemExit('Menu rollback belongs to another receiving scope')
        selected = record['menu']
    elif rollback.exists() or rollback.is_symlink():
        if read_json(rollback).get('binding') != binding:
            raise SystemExit('Existing menu rollback belongs to another receiving scope')
    else:
        write_json(rollback, {'binding':binding,'menu':previous})
    if Path(config['receiver_config']).read_bytes() != receiver_bytes:
        raise SystemExit('Receiving configuration changed; no menu mutation requested')
    api('setChatMenuButton', {'chat_id':human, 'menu_button':selected})
    observed = api('getChatMenuButton', {'chat_id':human})
    if observed != selected:
        raise SystemExit('Selected menu was not observed')
    write_json(state / 'menu-receipt.json', {'binding':binding,'operation':args.operation,'menu':observed})
    print(json.dumps({'state':'observed','menu_type':observed['type'],'text':observed.get('text')}))


if __name__ == '__main__':
    main()
