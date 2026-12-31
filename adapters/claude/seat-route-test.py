#!/usr/bin/env python3
"""seat-route.py between two proxies that are not real: what each of them gets, and what whoever asked reads.  seat-route-test.py [CLAUDE]
With the path of a Claude Code it also runs that one, with no login and with no network but these sockets: a session of several turns whose pool dies before an
answer, in the middle of one and between turns, and comes back. No provider is asked and no credential is read."""
import http.client, http.server, importlib.util, json, os, pathlib, socket, socketserver, subprocess, sys, tempfile, threading, time, types, uuid  # noqa: E401

ROUTE = pathlib.Path(__file__).resolve().with_name('seat-route.py')
spec = importlib.util.spec_from_file_location('seat_route', ROUTE)
sr = importlib.util.module_from_spec(spec)
spec.loader.exec_module(sr)
sr.REACH, sr.TELL = 0.5, 0.5


def answer(text):
    """What the provider streams for one answer."""
    rows = [('message_start', {'message': {'id': f'msg_{uuid.uuid4().hex[:20]}', 'type': 'message', 'role': 'assistant', 'model': 'claude-haiku-5-5', 'content': [], 'stop_reason': None, 'stop_sequence': None, 'usage': {'input_tokens': 1, 'output_tokens': 1}}}),
            ('content_block_start', {'index': 0, 'content_block': {'type': 'text', 'text': ''}}), ('content_block_delta', {'index': 0, 'delta': {'type': 'text_delta', 'text': text}}), ('content_block_stop', {'index': 0}),
            ('message_delta', {'delta': {'stop_reason': 'end_turn', 'stop_sequence': None}, 'usage': {'output_tokens': 1}}), ('message_stop', {})]
    return [f'event: {k}\ndata: {json.dumps({"type": k, **v})}\n\n'.encode() for k, v in rows]


class Fake:
    """A seat proxy at a socket: it can be up, down, cut before its answer (`cut`) or in the first bytes of it (`word`), cut in the middle of it, deaf, or it refuses."""

    def __init__(self, at, name):
        self.at, self.name, self.mode, self.seen, self.told, self.server = str(at), name, 'up', [], [], None
        self.takes = 204  # what it answers when it is told of a turn
        self.closed = []  # when whoever asked closed its side, for a request that was not answered
        self.up()

    def up(self):
        fake = self

        class H(http.server.BaseHTTPRequestHandler):
            protocol_version = 'HTTP/1.1'

            def log_message(self, *a):
                pass

            def do_POST(self):
                body = self.rfile.read(int(self.headers.get('content-length') or 0))
                if fake.mode == 'deaf':
                    time.sleep(8)
                if self.path == sr.TOLD:
                    fake.told.append(json.loads(body))
                    if fake.takes == 'silent':
                        time.sleep(1.5)
                        return self.connection.shutdown(socket.SHUT_RDWR)
                    if not fake.takes:
                        return self.connection.shutdown(socket.SHUT_RDWR)
                    self.send_response(fake.takes)
                    self.send_header('Content-Length', '0')
                    return self.end_headers()
                fake.when = time.monotonic()
                fake.seen.append((self.headers.get('x-claude-code-session-id'), self.path, body, dict(self.headers)))
                mode, fake.mode = fake.mode, 'up' if fake.mode in ('slow', 'cut-once') else fake.mode
                if mode == 'cut':
                    self.connection.shutdown(socket.SHUT_WR)  # no more of an answer; and then it sees when the other side is closed
                    self.connection.settimeout(3)
                    if self.connection.recv(1) == b'':
                        fake.closed.append(time.monotonic())
                    return None
                if mode == 'word':
                    self.connection.sendall(b'HTTP/1.1 200 OK\r\nContent-')
                    return self.connection.shutdown(socket.SHUT_RDWR)
                if isinstance(mode, int):
                    said = b'{"type":"error","error":{"type":"api_error","message":"refused"}}'
                    self.send_response(mode)
                    self.send_header('Content-Length', str(len(said)))
                    self.end_headers()
                    return self.wfile.write(said)
                if mode == 'slow':
                    time.sleep(2.5)  # silent for longer than it takes to be asked, and alive
                self.send_response(200)
                self.send_header('Content-Type', 'text/event-stream')
                self.send_header('Transfer-Encoding', 'chunked')
                self.end_headers()
                for i, row in enumerate(answer(f'served by {fake.name}')):
                    if i == 3 and mode in ('middle', 'cut-once'):
                        return self.connection.shutdown(socket.SHUT_RDWR)
                    self.wfile.write(b'%x\r\n' % len(row) + row + b'\r\n')
                self.wfile.write(b'0\r\n\r\n')

            def do_GET(self):
                self.send_response(529 if isinstance(fake.mode, int) else 204)
                self.end_headers()

        class S(sr.Server):
            def handle_error(self, *a):
                pass
        if os.path.exists(self.at):
            os.unlink(self.at)
        self.server = S(self.at, H)
        threading.Thread(target=self.server.serve_forever, kwargs={'poll_interval': 0.02}, daemon=True).start()

    def down(self):
        self.server.shutdown()
        self.server.server_close()

    def set(self, mode):
        self.mode = mode


class Line(http.client.HTTPConnection):
    def __init__(self, at):
        super().__init__('localhost', timeout=20)
        self.at = at

    def connect(self):
        self.sock = socket.socket(socket.AF_UNIX)
        self.sock.settimeout(20)
        self.sock.connect(self.at)


def turn(session, at, origin='human', text='a'):
    c = Line(at)
    c.request('POST', sr.TOLD, json.dumps({'session': session, 'textSha256': text * 64, 'origin': origin}))
    r = c.getresponse()
    r.read()
    return r.status, r.getheader('x-daimon-route')


def request(session, at, **headers):
    c = Line(at)
    c.request('POST', '/v1/messages?beta=true', b'{"x": 1}', {'x-claude-code-session-id': session, 'Authorization': 'Bearer placeholder', **{k.replace('_', '-'): v for k, v in headers.items()}})
    try:
        r = c.getresponse()
        text = r.read().decode()
    except (http.client.IncompleteRead, http.client.RemoteDisconnected, ConnectionResetError):
        return 'broken'
    return r.status, 'pool' if 'by pool' in text else 'own' if 'by own' in text else text[:60]


with tempfile.TemporaryDirectory(prefix='seat-route-') as d:
    d = pathlib.Path(d)
    at = str(d / 'claude.sock')
    pool, own = Fake(d / 'pool.sock', 'pool'), Fake(d / 'own.sock', 'own')
    state = d / 'state.json'
    route = sr.Route({'pool': pool.at, 'own': own.at, 'state': str(state)})
    server = sr.Server(at, sr.handler(route))
    threading.Thread(target=server.serve_forever, kwargs={'poll_interval': 0.02}, daemon=True).start()
    on = lambda: json.loads(state.read_text())['on']  # noqa: E731

    counts = lambda: (len(pool.seen), len(own.seen))  # noqa: E731
    again = lambda: route.repeated  # noqa: E731

    def one_more(where, does, times=1):
        """What `does` sends, and how many requests each of the two got by it."""
        was = counts()
        said = does()
        assert tuple(b - a for a, b in zip(was, counts())) == ((times, 0) if where == 'pool' else (0, times) if where == 'own' else where), (where, was, counts(), said)
        return said

    # (a) On the pool while it answers.
    assert turn('s1', at) == (204, 'pool') and one_more('pool', lambda: request('s1', at)) == (200, 'pool') and on() == 'pool' and not own.told
    assert pool.seen[-1][1:3] == ('/v1/messages?beta=true', b'{"x": 1}') and pool.seen[-1][3]['Authorization'] == 'Bearer placeholder'
    pool.set('slow')
    assert one_more('pool', lambda: request('s1', at)) == (200, 'pool'), 'a slow model is no pool that is down'
    # An answer is an answer: no quota, an overload, a fault of its own. Never sent again, never to the other.
    for status in (429, 500, 502, 503, 529):
        pool.set(status)
        assert one_more('pool', lambda: request('s1', at))[0] == status and one_more('pool', lambda: request('nobody', at))[0] == status
    assert not again() and not own.told

    # B1. It closed its line with no byte of an answer: once more, to the own login, with this side closed before, told of the turn before, and counted.
    pool.set('cut')
    assert one_more((1, 1), lambda: request('s1', at)) == (200, 'own') and own.told[-1] == pool.told[-1] and on() == 'own' and again() == 1
    assert own.seen[-1][:3] == pool.seen[-1][:3] and len(pool.closed) == 1 and pool.closed[-1] <= own.when, 'two alive at once'
    assert json.loads(state.read_text())['sent_again'] == 1
    assert one_more('own', lambda: request('s1', at)) == (200, 'own') and again() == 1, 'the rest of the turn stays there'
    # Not if one word of an answer came; nor in the middle of one: nothing is sent by itself, and what is asked again finds who is there.
    pool.set('up')
    for mode, reads in (('word', 529), ('middle', 'broken')):
        assert turn('s1', at) == (204, 'pool')
        pool.set(mode)
        said = one_more('pool', lambda: request('s1', at))
        assert (said == 'broken' if reads == 'broken' else said[0] == reads) and again() == 1, said
        pool.set('up')
        assert one_more('pool', lambda: request('s1', at)) == (200, 'pool')
        pool.down()
        assert one_more('own', lambda: request('s1', at)) == (200, 'own') and again() == 1
        pool.up()
    # Nor while it only is silent: whoever asked waits, or goes.
    assert turn('s1', at) == (204, 'pool')
    pool.set('deaf')
    c = Line(at)
    c.request('POST', '/v1/messages', b'{}', {'x-claude-code-session-id': 's1'})
    c.sock.settimeout(2)
    before = len(own.seen)
    try:
        c.getresponse()
        raise AssertionError('it answered')
    except TimeoutError:
        assert len(own.seen) == before and again() == 1
    c.close()
    pool.set('up')
    # Nor from the own login to the pool, once it was sent; nor a third time.
    pool.down()
    assert turn('s1', at) == (204, 'own')
    pool.up()
    own.set('cut')
    assert one_more('own', lambda: request('s1', at))[0] == 529 and again() == 1
    pool.set('cut')
    assert one_more((1, 1), lambda: request('new', at))[0] == 529 and again() == 2
    own.set('up')
    # One that asks not to change is never sent twice, nor moves once it has a place; and a new one that no pool can take has the other.
    assert one_more('pool', lambda: request('s4', at, x_daimon_never_moved='1'))[0] == 529 and again() == 2
    pool.set('up')
    assert turn('s5', at) == (204, 'pool')
    pool.down()
    assert one_more((0, 0), lambda: request('s5', at, x_daimon_never_moved='1'))[0] == 529
    assert one_more('own', lambda: request('s6', at, x_daimon_never_moved='1')) == (200, 'own')
    print('B1, one request and when it is sent again: PASS')

    # (b) (c) Down altogether, at the start of a turn and for a session that nobody told of; and the next turn goes back by itself.
    began = time.monotonic()
    assert turn('s2', at) == (204, 'own') and request('s2', at) == (200, 'own') and request('s3', at) == (200, 'own') and time.monotonic() - began < 1
    pool.up()
    assert turn('s2', at) == (204, 'pool') and request('s2', at) == (200, 'pool') and on() == 'pool'

    # B2. The very first request after a change, both ways: who takes it was told before; if it did not take that, a person's words do not go there.
    for origin in ('human', 'automatic'):
        name = f'to-pool-{origin}'
        pool.down()
        assert turn(name, at, origin) == (204, 'own')
        own.down()
        pool.up()
        told = len(pool.told)
        assert one_more('pool', lambda: request(name, at)) == (200, 'pool') and [x['origin'] for x in pool.told[told:]] == [origin]
        assert pool.told[-1]['session'] == name
        own.up()
        # The other way, and after a quarter of an hour.
        pool.down()
        told = len(own.told)
        assert one_more('own', lambda: request(name, at)) == (200, 'own') and not own.told[told:], 'it was told already'
        pool.up()
        name = f'to-own-{origin}'
        assert turn(name, at, origin) == (204, 'pool')
        pool.down()
        for takes, goes in ((529, origin == 'automatic'), (0, False), (204, True)):  # 0: it closes the line
            own.takes = takes
            said = one_more('own' if goes else (0, 0), lambda: request(name, at))
            assert said == (200, 'own') if goes else said[0] == 529, (origin, takes, said)
        assert own.told[-1]['origin'] == origin
        name = f'later-{origin}'
        assert turn(name, at, origin) == (204, 'own')
        pool.up()
        assert one_more('own', lambda: request(name, at)) == (200, 'own')
        route.sessions[name].absent -= sr.AGAIN + 1
        told = len(pool.told)
        assert one_more('pool', lambda: request(name, at)) == (200, 'pool') and [x['origin'] for x in pool.told[told:]] == [origin]
    # A message that joins a turn is told apart, and all of them go with it; the last thing said of a text is the one that counts.
    for text, origin in (('a', 'human'), ('b', 'human'), ('a', 'automatic')):
        assert turn('joined', at, origin, text) == (204, 'pool')
    pool.down()
    told = len(own.told)
    assert request('joined', at) == (200, 'own') and [(x['textSha256'][0], x['origin']) for x in own.told[told:]] == [('b', 'human'), ('a', 'automatic')]
    pool.up()
    print('B2, who takes a request knows who wrote it: PASS')

    # B3. A pool that refuses what it is told is there: the turn does not begin, or goes to it, and never to the login of the turn before.
    for takes in (529, 500, 429, 400):
        for origin in ('human', 'automatic'):
            pool.down()
            assert turn('s7', at, origin) == (204, 'own') and request('s7', at) == (200, 'own')
            pool.up()
            pool.takes, pool.mode = takes, 429
            assert turn('s7', at, origin)[0] == takes
            if origin == 'automatic':
                assert one_more('pool', lambda: request('s7', at))[0] == 429
            else:
                assert one_more((0, 0), lambda: request('s7', at))[0] == 529
            pool.takes, pool.mode = 204, 'up'
            assert one_more('pool', lambda: request('s7', at)) == (200, 'pool')
    # One that took the line and says nothing in time is not absent either; one that closes it with no word is.
    pool.takes = 'silent'
    began, told = time.monotonic(), len(own.told)
    assert turn('s8', at)[0] == 529 and time.monotonic() - began < 1 and len(own.told) == told
    pool.takes = 0
    assert turn('s8', at) == (204, 'own') and one_more('own', lambda: request('s8', at)) == (200, 'own')
    pool.takes = 204
    # Nobody: what Claude Code asks again.
    pool.down()
    own.down()
    assert request('s7', at)[0] == 529 and turn('s7', at)[0] == 529
    pool.up()
    own.up()
    assert turn('s7', at) == (204, 'pool')
    # The own login pays while the pool is not there, and not for as long as it is used: a turn that asks every five minutes tries the pool again a quarter of an
    # hour after the last try that found nobody. If it finds nobody again, that is when the next quarter begins.
    now = [time.time()]
    sr.time = types.SimpleNamespace(time=lambda: now[0], monotonic=time.monotonic)

    def every_five(minutes, asks='s9'):
        went = []
        for _ in range(minutes // 5):
            now[0] += 300
            was = counts()
            status, _ = request(asks, at)
            went.append((status, *(b - a for a, b in zip(was, counts()))))
        return went
    to_own, to_pool = (200, 0, 1), (429, 1, 0)
    pool.down()
    assert turn('s9', at) == (204, 'own') and request('s9', at) == (200, 'own')
    pool.up()
    pool.set(429)  # it is there, with no quota: it is not gone around
    assert every_five(30) == [to_own, to_own, *[to_pool] * 4]
    pool.set('up')
    pool.down()
    assert turn('s10', at) == (204, 'own')
    began = route.sessions['s10'].absent
    assert every_five(15, 's10') == [to_own] * 3 and route.sessions['s10'].absent - began == 900, 'it was tried at the quarter, and nobody was there'
    assert every_five(5, 's10') == [to_own] and route.sessions['s10'].absent - began == 900, 'not tried again before the next one'
    pool.up()
    pool.set(429)
    assert every_five(20, 's10') == [to_own, *[to_pool] * 3]
    pool.set('up')
    pool.down()
    assert turn('s11', at) == (204, 'own')
    pool.up()
    now[0] -= 86400  # a clock that is put back does not make it longer
    assert request('s11', at) == (200, 'pool')
    sr.time = time
    print('B3, only what has no connection is absent, and for a quarter of an hour at most: PASS')

    # B4. Who pays, asked many times; an answer that comes in pieces; and one that does not come whole, which is a failure and not an empty line.
    (d / 'conf.json').write_text(json.dumps({'socket': at}))
    for _ in range(300):
        status, said = sr.ask(at, 'GET', '/daimon/route')
        assert status == 200 and json.loads(said)['on'] == 'pool', said
    cli = lambda conf: subprocess.run([sys.executable, '-I', '-B', str(ROUTE), str(conf), 'ask'], capture_output=True, text=True)  # noqa: E731
    said = cli(d / 'conf.json')
    assert json.loads(said.stdout) == {**json.loads(state.read_text())}, said
    pieces = socket.socket(socket.AF_UNIX)
    pieces.bind(str(d / 'pieces.sock'))
    pieces.listen()
    (d / 'pieces.json').write_text(json.dumps({'socket': str(d / 'pieces.sock')}))

    def give(whole):
        line, _ = pieces.accept()
        line.recv(4096)
        for part in (b'HTTP/1.1 200 OK\r\nContent-Le', b'ngth: 13\r\n\r', b'\n', b'{"on": ', *([b'"own"', b'}'][:whole])):
            line.sendall(part)
            time.sleep(0.05)
        line.close()
    for whole, good in ((2, True), (0, False)):
        threading.Thread(target=give, args=(whole,), daemon=True).start()
        said = cli(d / 'pieces.json')
        assert (said.returncode == 0) == good and bool(said.stdout.strip()) == good, said
    (d / 'pieces.sock').unlink()
    (d / 'pieces.json').unlink()
    # As a program: one line as it starts, which says what it does not know, and nothing is chosen yet.
    (d / 'alone.json').write_text(json.dumps({x: str(d / f'alone/{x}') for x in ('socket', 'pool', 'own', 'state')}))
    alone = subprocess.Popen([sys.executable, '-I', '-B', str(ROUTE), str(d / 'alone.json')], stdout=subprocess.PIPE, text=True)
    first = json.loads(alone.stdout.readline())
    assert first['started'] and 'automatic' in first['turns_told_before'], first
    for _ in range(100):
        if (said := cli(d / 'alone.json')).returncode == 0:
            break
        time.sleep(0.05)
    assert json.loads(said.stdout)['on'] is None, said
    alone.terminate()
    assert alone.communicate(timeout=10)[0] == ''
    for x in ('socket', 'state'):
        (d / 'alone' / x).unlink()
    (d / 'alone.json').unlink()
    print('B4, who pays is said whole or not at all: PASS')
    assert not [f for f in d.rglob('*') if f.is_file() and f.name not in ('state.json', 'conf.json')]
    print('pool first, the own login while it cannot be reached, and back: PASS')

    if sys.argv[1:]:
        home, session = d / 'home', str(uuid.uuid4())
        (home / 'work').mkdir(parents=True)
        env = {'HOME': str(home), 'PATH': '/usr/bin:/bin', 'CLAUDE_CONFIG_DIR': str(home / 'c'), 'ANTHROPIC_UNIX_SOCKET': at, 'ANTHROPIC_BASE_URL': 'http://localhost', 'CLAUDE_CODE_OAUTH_TOKEN': 'seat-proxy-placeholder-not-a-credential',
               'CLAUDE_CODE_SUBSCRIPTION_TYPE': 'team', 'DISABLE_AUTOUPDATER': '1', 'CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC': '1'}

        def claude(first, before=lambda: None):
            assert turn(session, at)[0] == 204
            before()
            began = time.monotonic()
            done = subprocess.run(['bwrap', '--dev-bind', '/', '/', '--unshare-net', sys.argv[1], '-p', 'say it', '--session-id' if first else '--resume', session, '--model', 'haiku', '--tools', '', '--output-format', 'json'],
                                  cwd=home / 'work', env=env, capture_output=True, text=True, timeout=240, stdin=subprocess.DEVNULL)
            out = json.loads(done.stdout)
            out = out[-1] if isinstance(out, list) else out
            assert not done.returncode and out['session_id'] == session, (done.returncode, done.stdout[-600:], done.stderr[-300:])
            return out['result'], round(time.monotonic() - began, 1)

        def dies():
            """Its host goes away as soon as it began to answer."""
            n = len(pool.seen)
            while len(pool.seen) == n:
                time.sleep(0.002)
            pool.down()
        last = lambda who: len(json.loads([x for x in who.seen if x[0] == session and x[1].startswith('/v1/messages')][-1][2])['messages'])  # noqa: E731
        asked = lambda: [sum(x[0] == session and x[1].startswith('/v1/messages') and 'count' not in x[1] for x in w.seen) for w in (pool, own)]  # noqa: E731
        repeats, rows = again(), []
        told = [('on the pool', claude(True))]
        rows.append(asked())
        told.append(('it dies before its answer', claude(False, lambda: pool.set('cut'))))
        rows.append(asked())
        assert again() - repeats >= 1
        assert last(own) >= 3
        pool.set('up')
        told.append(('it is back', claude(False)))
        assert last(pool) >= 5
        repeats = again()
        told.append(('it dies in the middle of one', claude(False, lambda: (pool.set('middle'), threading.Thread(target=dies, daemon=True).start()))))
        assert again() == repeats, 'the router sent again what had an answer'
        told.append(('it is not there', claude(False)))
        pool.up()
        pool.set('up')
        told.append(('it is back', claude(False)))
        assert last(pool) >= 11, last(pool)
        for x in told:
            print(*x)
        print('requests that the pool and the own login got, before and after it died before its answer:', *rows)
        assert [x[1][0] for x in told] == [f'served by {w}' for w in ('pool', 'own', 'pool', 'own', 'own', 'pool')]
        print('one session of Claude Code through all of it, with every turn before in it: PASS')
