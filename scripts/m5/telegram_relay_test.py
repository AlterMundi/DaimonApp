"""telegram_relay.py: which failed sends are proven not to have been written, what it notes of each and what it answers."""
import contextlib
import json
import pathlib
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
import unittest.mock
import urllib.error
import urllib.request

import telegram_relay
from telegram_relay import NotSent, forward


@contextlib.contextmanager
def server(answers):
    """A port that takes connections: `answers(connection)` does with each. Gives (port, how many came)."""
    came = []
    with socket.create_server(('127.0.0.1', 0)) as at:
        def serve():
            with contextlib.suppress(OSError):
                while True:
                    c = at.accept()[0]
                    came.append(c)
                    with contextlib.suppress(OSError):
                        answers(c)
                    c.close()
        threading.Thread(target=serve, daemon=True).start()
        yield at.getsockname()[1], came
        at.close()


def closed():
    with socket.create_server(('127.0.0.1', 0)) as at:
        return at.getsockname()[1]


def cut(c):
    """Takes the whole request, as what is left unread would reset the connection."""
    c.settimeout(5)
    head, _, body = c.recv(65536).partition(b'\r\n\r\n')
    length = next((int(line.split(b':')[1]) for line in head.lower().split(b'\r\n') if line.startswith(b'content-length:')), 0)
    while len(body) < length and (more := c.recv(65536)):
        body += more


def post(url, body=b'{}', timeout=5):
    return urllib.request.Request(url, body, {'Content-Type': 'application/json'}, method='POST'), timeout


class Forward(unittest.TestCase):
    def test_no_connection_is_not_sent_whatever_stopped_it(self):
        for error in (socket.gaierror(-3, 'no name'), ConnectionRefusedError(), TimeoutError(), OSError(113, 'no route')):
            with unittest.mock.patch('socket.create_connection', side_effect=error), self.assertRaises(NotSent) as e:
                forward(*post('https://api.invalid/x'))
            self.assertEqual(str(e.exception), type(error).__name__)
        with self.assertRaises(NotSent):
            forward(*post(f'http://127.0.0.1:{closed()}/x'))

    def test_a_tls_that_is_not_made_is_not_sent(self):
        for answers in (cut, lambda c: time.sleep(1)):
            with server(answers) as (port, _), unittest.mock.patch.object(telegram_relay, 'CONNECT', .3), self.assertRaises(NotSent):
                forward(*post(f'https://127.0.0.1:{port}/x'))

    def test_what_began_to_be_written_may_have_arrived(self):
        def late(c):
            cut(c)
            time.sleep(1)
        for answers in (cut, late):
            with server(answers) as (port, came), self.assertRaises(OSError) as e:
                forward(*post(f'http://127.0.0.1:{port}/x', timeout=.4))
            self.assertNotIsInstance(e.exception, NotSent)
            self.assertEqual(len(came), 1)

        def elsewhere(c):  # written, and sent on to where nobody listens
            cut(c)
            c.sendall(f'HTTP/1.1 302 x\r\nLocation: http://127.0.0.1:{closed()}/\r\nContent-Length: 0\r\n\r\n'.encode())
        with server(elsewhere) as (port, _), self.assertRaises(OSError) as e:
            forward(*post(f'http://127.0.0.1:{port}/x'))
        self.assertNotIsInstance(e.exception, NotSent)

    def test_the_time_to_connect_is_not_the_time_to_answer(self):
        def slow(c):
            cut(c)
            time.sleep(.6)
            c.sendall(b'HTTP/1.1 200 x\r\nContent-Length: 2\r\n\r\nok')
        with server(slow) as (port, _), unittest.mock.patch.object(telegram_relay, 'CONNECT', .3), forward(*post(f'http://127.0.0.1:{port}/x')) as r:
            self.assertEqual(r.read(), b'ok')


class Relay(unittest.TestCase):
    def test_each_failed_send_is_noted_and_only_a_proven_one_says_not_sent(self):
        def short(c):
            cut(c)
            c.sendall(b'HTTP/1.1 200 x\r\nContent-Length: 9\r\n\r\nok')

        def alike(c):  # the API took it, and says what only the relay may say
            cut(c)
            c.sendall(b'HTTP/1.1 502 x\r\nContent-Length: 31\r\n\r\n{"ok":false,"relay":"not_sent"}')
        with tempfile.TemporaryDirectory() as d, server(cut) as (cuts, _), server(short) as (shorts, _), server(alike) as (alikes, _):
            (at := pathlib.Path(d, 'token')).write_text('S3CRET')
            for port, failed, written in ((closed(), 'ConnectionRefusedError', False), (cuts, 'RemoteDisconnected', True), (shorts, 'IncompleteRead', True), (alikes, 'HTTP 502', True)):
                log = pathlib.Path(d, f'log-{port}')
                relay = subprocess.Popen([sys.executable, '-B', telegram_relay.__file__, '--token-file', at, '--chat', '100', '--thread', '7',
                                          '--log', log, '--api', f'http://127.0.0.1:{port}'])
                try:
                    until = time.time() + 10
                    while not (log.exists() and log.read_text().endswith('\n')) and time.time() < until:
                        time.sleep(.05)
                    listen = json.loads(log.read_text().splitlines()[0])['listen']
                    body = json.dumps({'chat_id': 100, 'message_thread_id': 7, 'text': 'WORDS'}).encode()
                    with self.assertRaises(urllib.error.HTTPError) as e:
                        urllib.request.urlopen(post(f'http://{listen}/bot/sendMessage', body)[0], timeout=10)
                    self.assertEqual((e.exception.code, json.loads(e.exception.read()).get('relay')), (502, None if written else 'not_sent'))
                    noted = json.loads(log.read_text().splitlines()[-1])
                    self.assertEqual((noted['method'], noted['failed'], noted['written']), ('sendMessage', failed, written))
                    self.assertNotRegex(log.read_text(), 'S3CRET|WORDS')
                finally:
                    relay.kill()
                    relay.wait()


if __name__ == '__main__':
    unittest.main()
