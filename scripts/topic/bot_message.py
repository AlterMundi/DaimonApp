"""One message of this host to a Topic by the bot, without its entry: what says that the entry is down, or that it does not take what it is given.

The one piece that sends it, for whoever has that to say: who opens the Topics and starts them, and who tells the alerts."""
import http.client
import json
import socket
import time
import urllib.error
import urllib.request


def not_begun(code, body):
    """Whether the relay of an entry says that nothing of it was sent (telegram_relay.py). Only its own word for it, as the entry reads it (telegram.rs,
    `refused`): any other 502 may have arrived."""
    try:
        return code == 502 and json.loads(body)['relay'] == 'not_sent'
    except (ValueError, KeyError, TypeError):
        return False


def send(ask, relay=False):
    """(whether it was sent, the code of the answer, its text) of one message for a Topic. `None` for the first where the answer was lost or is of one
    that cannot know: it may have arrived, and nobody sends it again. Only what surely was not sent, or was refused, is `False`. `relay`: it goes by the
    relay of an entry, and not to Telegram itself, which has no such word."""
    try:
        with urllib.request.urlopen(ask, timeout=20):
            return True, 200, b''
    except urllib.error.HTTPError as e:
        try:
            body = e.read()
        except (OSError, http.client.HTTPException):
            body = b''
        return (None if e.code >= 500 and not (relay and not_begun(e.code, body)) else False), e.code, body
    except urllib.error.URLError as e:
        return (False if isinstance(e.reason, (ConnectionRefusedError, socket.gaierror)) else None), None, b''
    except (OSError, http.client.HTTPException):
        return None, None, b''


def say(api, token, key, text, flagged, bot='telegram', leaves=lambda: None):
    """(how it ended, seconds until it may be tried again) of this text in the Topic `key`, by the bot that `token` is of. It ends 'said', 'gone' (no such
    Topic any more) or 'unknown': it may have arrived, so it is never sent again, nor counted as said. With none it was not said: seconds when it is only
    not now, None when Telegram refused it. `flagged` asks the flag store, and `leaves` is called right before it is sent."""
    chat, thread = map(int, key.split(':'))
    # The writes of the bot are counted together, and a limit of Telegram holds every entry.
    if until := flagged('bot-write', bot):
        return None, max(1, until / 1000 - time.time())
    ask = urllib.request.Request(f'{api}/bot{token}/sendMessage', method='POST',
                                 data=json.dumps({'chat_id': chat, 'message_thread_id': thread, 'text': text}).encode(),
                                 headers={'Content-Type': 'application/json'})
    leaves()
    sent, code, body = send(ask)
    if code == 429:
        try:
            seconds = max(1, int(json.loads(body)['parameters']['retry_after']))
        except (ValueError, KeyError, TypeError):
            seconds = 60
        flagged('bot-limited', bot, seconds)
        return None, seconds
    if sent is not False:
        return 'said' if sent else 'unknown', None
    return (None, 60) if code is None else ('gone' if code == 400 and b'thread not found' in body else None, None)
