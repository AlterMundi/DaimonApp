#!/usr/bin/env python3
"""Which login pays for this body's Claude: the pool of another host while it can be reached, and the login of this body while it cannot.

  seat-route.py CONFIG      serves until it is stopped. CONFIG is {"socket", "pool", "own", "state"}: whole paths
  seat-route.py CONFIG ask  which one it is on now, and since when

`socket` is the one that this body's Claude speaks to (ANTHROPIC_UNIX_SOCKET). `pool` is the forwarded socket of the pool's seat proxy. `own` is a seat proxy
of this machine (seat-proxy.py, beside this file) whose only account is this body's own login. Neither credential passes here: each proxy puts its own.

Where a request goes is decided in one place (`Route.settle` and what it is asked by), by one rule: the pool is absent only when there is no connection to it.
Nothing listens there, or it closes the line without a word of answer. Any HTTP answer, a refusal or an error too, means that it is there, and is not gone around;
one that is silent is not absent either: it is waited for, and the keep-alive of the forward ends the line if its host went away.

- A turn is told before it begins (`/daimon/turn-origin`), and the pool is asked first, always: so a session goes back to it by itself, between turns.
- A request goes only to a proxy that was told who wrote what it carries: it is told again there first, whichever way the session changes. A person's words do
  not go to one that did not take that. Automatic ones do if it answered: it counts them as automatic without being told.
- The same request is sent a second time only when the pool closed its line before a byte of answer, from here to the own login, after this side is closed too,
  once. Each time is counted. What the pool's host had already passed on to the provider cannot be seen from here. In any other case whoever asked is told so, or
  its line is cut, and Claude Code's own retry is a new request.
- A request that asks not to change seats (x-daimon-never-moved) does not change here either, once its session has a place, and is never sent twice.
- A turn that goes on for long on the own login tries the pool again a quarter of an hour after the last try that found nobody there, however much it asks.
- What it was told is kept in memory only. A request of a turn that was told before it started, if it goes to a proxy that was not told, counts there as
  automatic: that is towards holding back sooner. The message and its author are not touched. It says once, as it starts, that it knows of no turn before.

It keeps no text: only, for each session, where it is and the last things that were told of its turns (hashes). It writes which one it is on, why, and how many
times a request was sent again. That is the last choice made, not a proof of payment."""
import http.server
import json
import os
import pathlib
import re
import select
import socket
import socketserver
import sys
import threading
import time

TOLD, NEVER = '/daimon/turn-origin', 'x-daimon-never-moved'
TELL = 1.3  # seconds for each of the two to take what is told of a turn: whoever tells it waits 3 in all
REACH = 3  # to connect, and for a small question to be answered
AGAIN = 900  # since the last try that found nobody at the pool
NOTES = 8  # what is kept of a session: a message that joins a turn is told apart
MAX_BODY, HEAD = 64 << 20, 64 << 10


class Absent(Exception):
    """There is no connection to it: nothing listens, or it closed the line with no answer."""


class Silent(Exception):
    """It took the connection and did not answer whole, or in time. Whether it is there is not known, so it is not absent."""


class Gone(Exception):
    """Whoever asked is not there any more."""


def dial(path, within=None):
    s = socket.socket(socket.AF_UNIX)
    s.settimeout(within or REACH)
    try:
        s.connect(path)
    except OSError as e:
        s.close()
        raise Absent(type(e).__name__) from None
    return s


def message(method, path, headers, body):
    lines = [f'{method} {path} HTTP/1.1', *(f'{k}: {v}' for k, v in headers if k.lower() not in ('connection', 'keep-alive', 'content-length')), f'Content-Length: {len(body)}', 'Connection: close']
    return '\r\n'.join(lines).encode('latin-1') + b'\r\n\r\n' + body


def status_of(head):
    m = re.match(rb'HTTP/1\.[01] (\d{3})\b', head)
    return int(m[1]) if m else None


def ask(path, method, target, body=b'', within=None):
    """A small request and its whole answer: (status, body)."""
    until, got = time.monotonic() + (within or REACH), b''
    with dial(path, within) as s:
        try:
            s.sendall(message(method, target, [('Host', 'localhost'), ('Content-Type', 'application/json')], body))
            while True:
                head, end, said = got.partition(b'\r\n\r\n')
                if end:
                    size = re.search(rb'(?im)^content-length: *(\d+)', head)
                    size = int(size[1]) if size else 0
                    if len(said) >= size or status_of(head) == 204:
                        break
                if len(got) > HEAD:
                    raise Silent('an answer too long')
                s.settimeout(max(0.01, until - time.monotonic()))
                part = s.recv(4096)
                if not part:
                    raise (Silent if got else Absent)('it closed the line')
                got += part
        except TimeoutError:
            raise Silent('it does not answer') from None
        except OSError as e:
            raise (Silent if got else Absent)(type(e).__name__) from None
    if status_of(head) is None:
        raise Silent('that is no answer')
    return status_of(head), said[:size]


class Session:
    def __init__(self):
        self.where, self.since, self.absent, self.notes = None, 0.0, 0.0, {}  # absent: when the pool was last tried and was not there; notes: {hash of a text: [what was told, who took it]}


class Route:
    def __init__(self, conf):
        self.at = {'pool': conf['pool'], 'own': conf['own']}
        self.file, self.lock = pathlib.Path(conf['state']), threading.Lock()
        self.sessions = {}
        self.on, self.since, self.why, self.repeated = None, int(time.time()), None, 0

    def of(self, name):
        """What is kept of a session. One with no name is nobody's: nothing of it is kept."""
        with self.lock:
            if not name:
                return Session()
            if name not in self.sessions and len(self.sessions) >= 500:
                self.sessions = dict(sorted(self.sessions.items(), key=lambda x: x[1].since)[-250:])
            return self.sessions.setdefault(name, Session())

    def place(self, session, where, why=None):
        with self.lock:
            session.where, session.since = where, time.time()
            if where != self.on:
                self.on, self.since, self.why = where, int(time.time()), why
                print(json.dumps({'on': where, 'why': why}), flush=True)
                self.write()

    def repeats(self):
        with self.lock:
            self.repeated += 1
            print(json.dumps({'sent_again': self.repeated, 'from': 'pool', 'to': 'own'}), flush=True)
            self.write()

    def said(self):
        return {'on': self.on, 'since': self.since, 'why': self.why, 'sent_again': self.repeated}

    def write(self):
        new = self.file.with_name(self.file.name + '.new')
        new.write_text(json.dumps(self.said()) + '\n')
        os.replace(new, self.file)

    def note(self, session, body):
        """Keeps what is told of a text: the last thing said of the same text is the one that counts."""
        digest = json.loads(body)['textSha256']
        with self.lock:
            session.notes.pop(digest, None)
            session.notes[digest] = [body, set()]
            while len(session.notes) > NOTES:
                del session.notes[next(iter(session.notes))]
        return digest

    def tell(self, session, where, only=None, within=None):
        """Tells a proxy what it was not told yet of a session. 204 if it took all; else its answer, and whether it leaves out something that a person wrote."""
        with self.lock:
            due = [n for d, n in session.notes.items() if where not in n[1] and only in (None, d)]
        status, human = 204, False
        for note in due:
            said, _ = ask(self.at[where], 'POST', TOLD, note[0], within)
            if said == 204:
                note[1].add(where)
            else:
                status, human = said, human or json.loads(note[0])['origin'] == 'human'
        return status, human

    def order(self, session, stays):
        if stays and session.where:
            return (session.where,)
        if session.where == 'own' and 0 <= time.time() - session.absent < AGAIN:
            return 'own', 'pool'
        return 'pool', 'own'

    def settle(self, session, order, act):
        """The one place that decides: `act` with the first that is not absent. Its answer, whatever it is, is the answer."""
        why = None
        for where in order:
            try:
                return where, act(where, why)
            except Absent as e:
                if where == 'pool':
                    session.absent = time.time()
                why = why or f'the {"pool" if where == "pool" else "own login"}: {e}'
        return None, None


class Whole:
    """Whether an answer ended where it said that it would."""

    def __init__(self, head):
        size = re.search(rb'(?im)^content-length: *(\d+)', head)
        self.left = 0 if status_of(head) in (204, 304) else int(size[1]) if size else None
        self.chunked, self.tail = bool(re.search(rb'(?im)^transfer-encoding: *chunked', head)), b''

    def add(self, data):
        if self.left is not None:
            self.left -= len(data)
        self.tail = (self.tail + data)[-7:]

    def end(self):
        return self.tail.endswith(b'\r\n0\r\n\r\n') or self.tail == b'0\r\n\r\n' if self.chunked else self.left in (None, 0)

    def known(self):
        """It is over with no need to see its line closed."""
        return self.end() and (self.chunked or self.left == 0)


def more(up, client):
    """The next bytes of an answer, or none if its line is closed. A model may think for minutes: silence says nothing."""
    ready = select.select([up, client], [], [])[0]
    if up not in ready:
        raise Gone
    try:
        return up.recv(65536)
    except OSError:
        return b''


def handler(route):
    class Handler(http.server.BaseHTTPRequestHandler):
        protocol_version = 'HTTP/1.1'

        def log_message(self, *args):
            pass

        def say(self, status, value=None, **headers):
            body = json.dumps(value).encode() if value is not None else b''
            self.close_connection = True
            self.send_response(status)
            for k, v in {**headers, 'Content-Type': 'application/json', 'Content-Length': str(len(body)), 'Connection': 'close'}.items():
                self.send_header(k.replace('_', '-'), v)
            self.end_headers()
            self.wfile.write(body)

        def refuse(self, status, kind, why):
            self.say(status, {'type': 'error', 'error': {'type': kind, 'message': why}})

        def forward(self):
            self.close_connection = True
            size = self.headers.get('content-length') or '0'
            if self.headers.get('transfer-encoding') or not re.fullmatch(r'\d{1,9}', size) or int(size) > MAX_BODY:
                return self.refuse(413 if size.isdigit() else 411, 'invalid_request_error', 'seat_route_wants_a_bounded_body')
            body = self.rfile.read(int(size))
            if len(body) != int(size):
                return None
            if self.path == '/daimon/route':
                return self.say(200, route.said())
            if self.command == 'POST' and self.path == TOLD:
                return self.told(body)
            return self.relay(body)

        def told(self, body):
            try:
                value = json.loads(body)
                if not all(isinstance(value[x], str) and value[x] for x in ('session', 'textSha256', 'origin')):
                    raise ValueError
            except (ValueError, KeyError, TypeError):
                return self.refuse(400, 'invalid_request_error', 'invalid_turn_origin')
            session = route.of(value['session'])
            digest = route.note(session, body)

            def act(where, why):
                try:
                    status, _ = route.tell(session, where, digest, TELL)
                except Silent:
                    status = None
                route.place(session, where, why)  # it is there, whatever it said: the request that follows goes nowhere else
                return status
            where, status = route.settle(session, ('pool', 'own'), act)
            if status == 204:
                return self.say(204, X_Daimon_Route=where)
            return self.refuse(status or 529, 'overloaded_error', 'seat_route_nobody_answers' if not where else f'seat_route: the {where} did not take what was told of the turn')

        def relay(self, body):
            stays = self.headers.get(NEVER) is not None
            session = route.of(self.headers.get('x-claude-code-session-id') or '')
            request = message(self.command, self.path, self.headers.items(), body)
            sent = False

            def act(where, why):
                nonlocal sent
                if sent and (stays or where != 'own'):
                    raise Silent('it was sent already')
                status, human = route.tell(session, where)
                if status != 204 and human:
                    raise Silent('it did not take who wrote this')
                up = dial(route.at[where])
                if sent:
                    route.repeats()
                route.place(session, where, why)
                sent = True
                try:
                    return self.carry(up, request, where)
                finally:
                    up.close()  # before anybody else is asked
            try:
                where, _ = route.settle(session, route.order(session, stays), act)
            except Silent as e:
                return self.refuse(529, 'overloaded_error', f'seat_route: {e}')
            if not where:
                return self.refuse(529, 'overloaded_error', 'seat_route_nobody_answers')

        def carry(self, up, request, where):
            """One request and its answer. Absent only if the line was closed with no byte of answer: from there on nothing is sent again."""
            up.settimeout(60)
            try:
                up.sendall(request)
            except TimeoutError:
                raise Silent('it does not take the request') from None
            except OSError:
                pass  # it may have answered before it closed: what is read says it
            head = b''
            while b'\r\n\r\n' not in head:
                part = more(up, self.connection)
                if not part:
                    raise (Silent if head else Absent)('it closed the line')
                head += part
                if len(head) > HEAD:
                    raise Silent('that is no answer')
            head, _, rest = head.partition(b'\r\n\r\n')
            if status_of(head) is None:
                raise Silent('that is no answer')
            whole = Whole(head)
            self.give(b'\r\n'.join([*(x for x in head.split(b'\r\n') if not re.match(rb'(?i)(connection|keep-alive):', x)), b'Connection: close']) + b'\r\n\r\n')
            while True:
                if rest:
                    whole.add(rest)
                    self.give(rest)
                if whole.known() or not (rest := more(up, self.connection)):
                    break
            if not whole.end():  # the line of whoever asked is cut as this one was: its retry is a new request, and finds who is there
                print(json.dumps({'cut': where}), flush=True)

        def give(self, data):
            try:
                self.connection.sendall(data)
            except OSError:
                raise Gone from None

        def handle_one_request(self):
            try:
                super().handle_one_request()
            except Gone:
                self.close_connection = True

        do_GET = do_POST = do_PUT = do_PATCH = do_DELETE = do_HEAD = forward
    return Handler


class Server(socketserver.ThreadingMixIn, socketserver.UnixStreamServer):
    daemon_threads, request_queue_size = True, 64

    def get_request(self):
        request, _ = super().get_request()
        return request, ('unix', 0)

    def handle_error(self, request, client_address):
        if isinstance(sys.exc_info()[1], (BrokenPipeError, ConnectionResetError)):
            return  # whoever asked read the first line and left
        print(json.dumps({'error': type(sys.exc_info()[1]).__name__}), flush=True)


def main():
    os.umask(0o077)
    conf = json.loads(pathlib.Path(sys.argv[1]).read_text())
    if sys.argv[2:] == ['ask']:
        try:
            status, said = ask(conf['socket'], 'GET', '/daimon/route')
            if status != 200 or 'on' not in json.loads(said):
                raise Silent('it says something else')
        except (Absent, Silent, ValueError) as e:
            sys.exit(f'who pays is not known: {e}')
        print(said.decode())
        return
    at = pathlib.Path(conf['socket'])
    for d in (at.parent, pathlib.Path(conf['state']).parent):
        d.mkdir(mode=0o700, parents=True, exist_ok=True)
    if at.is_socket():
        at.unlink()
    route = Route(conf)
    route.write()  # what was said before it started says nothing now
    print(json.dumps({'started': True, 'turns_told_before': 'not known: what they ask of a proxy that was not told counts as automatic'}), flush=True)
    with Server(str(at), handler(route)) as server:
        server.serve_forever(poll_interval=5)


if __name__ == '__main__':
    main()
