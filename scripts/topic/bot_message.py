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
        with urllib.request.urlopen(ask, timeout=20) as answer:
            try:
                return True, 200, answer.read(65537)
            except (OSError, http.client.HTTPException):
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


def message_of(body, chat, thread):
    """The number of the message that Telegram says it put in this Topic. None: this is not that answer."""
    try:
        said = json.loads(body)
        message = said['result']
        number, topic = message['message_id'], message.get('message_thread_id')
        # A Topic is only the one that it names: one that it does not say may be any.
        whole = all(type(n) is int for n in (number, message['chat']['id'])) and (topic is None or type(topic) is int)
        there = said['ok'] is True and message['chat']['id'] == chat and topic == (thread or None)
        return number if whole and there and number > 0 else None
    except (ValueError, KeyError, TypeError, AttributeError, RecursionError):
        return None


def attempt(api, token, key, text, flagged, bot='telegram', leaves=lambda: None):
    """(what came of asking once for this text in the Topic `key`, seconds until it may be asked again, the answer):
    'held': not asked, the limit of the bot holds every entry; 'limited': Telegram asks to wait; 'unreached': nobody took it;
    'sent'; 'unknown': it may have arrived; 'gone': no such Topic any more; 'refused'. Only the first three have seconds.
    `flagged` asks the flag store, and `leaves` is called right before it is sent."""
    chat, thread = map(int, key.split(':'))
    # The writes of the bot are counted together, and a limit of Telegram holds every entry.
    if until := flagged('bot-write', bot):
        return 'held', max(1, until / 1000 - time.time()), b''
    ask = urllib.request.Request(f'{api}/bot{token}/sendMessage', method='POST',
                                 data=json.dumps({'chat_id': chat, **({'message_thread_id': thread} if thread else {}), 'text': text}).encode(),
                                 headers={'Content-Type': 'application/json'})
    leaves()
    sent, code, body = send(ask)
    if code == 429:
        try:
            seconds = max(1, int(json.loads(body)['parameters']['retry_after']))
        except (ValueError, KeyError, TypeError):
            seconds = 60
        flagged('bot-limited', bot, seconds)
        return 'limited', seconds, body
    if sent is not False:
        return 'sent' if sent else 'unknown', None, body
    if code is None:
        return 'unreached', 60, body
    return 'gone' if code == 400 and b'thread not found' in body else 'refused', None, body


def say(api, token, key, text, flagged, bot='telegram', leaves=lambda: None):
    """(how it ended, seconds until it may be tried again) of this text in the Topic `key`, by the bot that `token` is of. It ends 'said', 'gone' (no such
    Topic any more) or 'unknown': it may have arrived, so it is never sent again, nor counted as said. With none it was not said: seconds when it is only
    not now, None when Telegram refused it."""
    what, seconds, _ = attempt(api, token, key, text, flagged, bot, leaves)
    return {'sent': 'said', 'unknown': 'unknown', 'gone': 'gone'}.get(what), seconds
