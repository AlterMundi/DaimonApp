#!/usr/bin/env python3
"""The commands of the model run each in a group (cgroup) of its own, on the production entry, as the unit of a Topic: systemd starts it, the adapter runs from a
release with its `work-scope`, and the harness is the stand-in of routes.py, which starts its commands and its MCP servers as the real one does.
  G1 a command is in work.slice/run-daimon-N.*.scope, the health says so, and the harness and every MCP server are in the group of the Topic.
     A unit that it starts has its lease. systemd-oomd takes it before the Topic: that one is to be avoided and the command is not, as systemd says of both
     while they live and the health does too
     Its group is killed, as systemd-oomd and the kernel do: the turn answers and so does the next one, and what the model read is what its harness says (SAYS)
  G2 no group can be made: the command works in the Topic's, the health and one alert say why, and the alert ends with the first that gets its group
  G4 the same where one gets its group at once, before any look of the entry: the alert opens once for all that had none, and ends; and an entry killed when
     its alert is written and what opened it is still there opens no other
  G3 a close with a command in progress waits, the command goes on, and once it ended the Topic closes
  G5 the end of a worker was begun and cut half way, with a command of it at work in its group: a stop of the Topic lets nothing go on that was stopped before
     it, and its next worker ends the harness and the command, in its other group too, before it takes the conversation; then the Topic closes
  G6 the same where that worker dies before what it began, so that nothing leads to the command any more: the conversation goes on, and no stop of the Topic is
     done while the command runs, with its entry up or down. Which one it is and how a person ends it are told; nobody ends it for that. Then the Topic closes
It kills units, so it runs on a systemd manager of its own.

By hand, when a harness changes version, also over the real ones, with a stand-in model on a local port (nothing is billed, no account is used):
  --claude EXECUTABLE --agent-sdk sdk.mjs     route claude-real
  --localharness EXECUTABLE                   route agy-real
And `--until-killed`: in G1 the command asks for memory until systemd-oomd kills it. Only in a virtual machine: it is refused anywhere else.

usage: command_groups.py TARGET_DIR [route...] [options]"""
import argparse
import contextlib
import http.server
import json
import os
import pathlib
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
import traceback
import types

REPO = pathlib.Path(__file__).resolve().parents[2]
sys.path[:0] = [str(REPO / 'tests'), str(REPO / 'scripts/topic')]
import own_manager  # noqa: E402

options = argparse.ArgumentParser()
options.add_argument('target')
options.add_argument('routes', nargs='*')
for name in ('--claude', '--agent-sdk', '--localharness'):
    options.add_argument(name)
options.add_argument('--until-killed', action='store_true')
OPTIONS = options.parse_args()
if not OPTIONS.until_killed:
    own_manager.own()
elif subprocess.run(['systemd-detect-virt', '--quiet', '--vm'], check=False).returncode:
    sys.exit('refused: --until-killed takes the memory of the machine, and this one is not virtual')
sys.argv[1:] = [OPTIONS.target]
import journeys  # noqa: E402
import releases  # noqa: E402
import routes  # noqa: E402

UNITS = pathlib.Path(os.environ['XDG_RUNTIME_DIR']) / 'systemd/user'
REAL = {'claude-real': routes.ALL_ROUTES['claude-agent-sdk'], 'agy-real': routes.ALL_ROUTES['agy-sdk']}
routes.ALL_ROUTES.update(REAL)
ROUTES = OPTIONS.routes or [*['claude-real'] * bool(OPTIONS.claude), *['agy-real'] * bool(OPTIONS.localharness)] or ['claude-agent-sdk', 'agy-sdk']
# It reads files too, as a build does: systemd-oomd acts only where pages are reclaimed, and with no swap those are of files.
GROWS = '''import itertools, pathlib, time
held = []
for file in itertools.cycle([f for f in pathlib.Path('/usr/lib').glob('*-linux-gnu/*.so*') if f.is_file()]):
    file.read_bytes()
    held.append(bytearray(b'x' * (4 << 20)))
    time.sleep(0.02)
'''
SERVER = REPO / 'tests/native_fixtures/mcp_server.py'
ALERT = '''import json, pathlib, sys
value = json.load(sys.stdin)
with open(sys.argv[1], 'a') as out:
    out.write(json.dumps(value) + '\\n')
print(json.dumps({**{k: value[k] for k in ('schema', 'producer_id', 'incident_id', 'revision')}, 'accepted_at': value['updated_at'], 'idempotent': False}))
'''


class Model(http.server.BaseHTTPRequestHandler):
    """The model of a real harness: it runs the command that the directive of the last message names, and answers with what the harness gave it back."""
    protocol_version = 'HTTP/1.1'

    def log_message(self, *_):
        pass

    def out(self, body, kind='application/json'):
        self.send_response(200)
        self.send_header('Content-Type', kind)
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        self.out(b'{"data":[]}')

    do_HEAD = do_GET

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        if ':' in self.path:
            return self.gemini(body)
        if 'count_tokens' in self.path:
            return self.out(b'{"input_tokens":10}')
        said = [x for m in self.last(body['messages'], lambda m: m['role'] == 'assistant') for x in ([{'type': 'text', 'text': m['content']}] if isinstance(m['content'], str) else m['content'])]
        line, answer = self.does([x['content'] for x in said if x['type'] == 'tool_result'], ''.join(x.get('text') or '' for x in said))
        blocks, stop = [({'type': 'text', 'text': ''}, {'type': 'text_delta', 'text': answer})], 'end_turn'
        if line and body.get('tools'):
            blocks.append(({'type': 'tool_use', 'id': f'toolu_{time.monotonic_ns()}', 'name': 'Bash', 'input': {}},
                           {'type': 'input_json_delta', 'partial_json': json.dumps({'command': line, 'description': 'it'})}))
            stop = 'tool_use'
        events = [{'type': 'message_start', 'message': {'id': f'msg_{time.monotonic_ns()}', 'type': 'message', 'role': 'assistant', 'model': body.get('model'), 'content': [],
                                                        'stop_reason': None, 'stop_sequence': None, 'usage': {'input_tokens': 9, 'output_tokens': 1}}},
                  *(e for n, (block, delta) in enumerate(blocks) for e in ({'type': 'content_block_start', 'index': n, 'content_block': block},
                                                                           {'type': 'content_block_delta', 'index': n, 'delta': delta}, {'type': 'content_block_stop', 'index': n})),
                  {'type': 'message_delta', 'delta': {'stop_reason': stop, 'stop_sequence': None}, 'usage': {'output_tokens': 5}}, {'type': 'message_stop'}]
        self.out(''.join(f'event: {e["type"]}\ndata: {json.dumps(e)}\n\n' for e in events).encode(), 'text/event-stream')

    @staticmethod
    def last(messages, own):
        """What came after its own last words."""
        return messages[max([n for n, m in enumerate(messages) if own(m)], default=-1) + 1:]

    @staticmethod
    def does(results, text):
        """(a line of shell or None, its words). A tool waits until the person had some words (the hook of the core), so there are always some."""
        found = re.findall(r'\[fixture:(command|reply)=([^\]]+)\]', text)
        # The result of a command that was cut comes with the next message, which is answered.
        if results and not (found and found[-1][0] == 'reply'):  # Claude Code gives the end of what went on in the background with a result, when that is first
            ended = re.findall('(?s)<task-notification>.*?</task-notification>', text)
            return None, 'the harness said: ' + ' '.join([r if isinstance(r, str) else ' '.join(map(str, r.values())) if isinstance(r, dict) else json.dumps(r) for r in results] + ended)
        if found:
            return (pathlib.Path(found[-1][1]).read_text(), 'I will run it.') if found[-1][0] == 'command' else (None, found[-1][1])
        return None, f'I am here, and read: {text[-1500:]}'

    def gemini(self, body):
        if 'enerateContent' not in self.path:
            return self.out(b'{"cloudaicompanionProject":"none","models":{}}')
        asked = body['request']
        parts = [p for m in self.last(asked['contents'], lambda m: m['role'] == 'model' and not any('functionResponse' in p for p in m['parts'])) for p in m['parts']]
        line, answer = self.does([p['functionResponse']['response'] for p in parts if 'functionResponse' in p], ''.join(p.get('text') or '' for p in parts))
        out = [{'text': answer}]
        if line:
            out.append({'functionCall': {'name': 'run_command', 'args': {'CommandLine': line, 'Cwd': str(self.server.root), 'WaitMsBeforeAsync': 10000, 'toolAction': 'Running it',
                                                                         'toolSummary': 'it'}}})
        said = {'response': {'candidates': [{'content': {'role': 'model', 'parts': out}, 'finishReason': 'STOP', 'index': 0}],
                             'usageMetadata': {'promptTokenCount': 9, 'candidatesTokenCount': 5, 'totalTokenCount': 14}}}
        if os.environ.get('SHOWS'):
            pathlib.Path(os.environ['SHOWS']).write_text(json.dumps(body, indent=1))
        self.out(f'data: {json.dumps(said)}\n\n'.encode() if 'stream' in self.path else json.dumps(said).encode(), 'text/event-stream' if 'stream' in self.path else 'application/json')


def real(route, root):
    """The adapter of a real harness, over the stand-in model: its options, as those of production, and an account that is none."""
    server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Model)
    server.root = root
    threading.Thread(target=server.serve_forever, daemon=True).start()
    at, home = f'http://127.0.0.1:{server.server_port}', root / 'home'
    home.mkdir()
    adapter = routes.entry_adapter(journeys.TARGET, route)
    if route == 'claude-real':
        args = ['--native', shutil.which('node'), '--native-arg', '{release}/agent-sdk-bridge.mjs', '--version-arg', '{release}/agent-sdk-bridge.mjs', '--version-arg', '--version',
                '--version-arg', '--claude-executable', '--version-arg', OPTIONS.claude, '--option', f'agent-sdk={OPTIONS.agent_sdk}', '--option', f'claude={OPTIONS.claude}',
                '--option', 'model=claude-sonnet-5-5']
        env = {'CLAUDE_CONFIG_DIR': home, 'ANTHROPIC_BASE_URL': at, 'ANTHROPIC_API_KEY': 'none', 'CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC': '1', 'DISABLE_AUTOUPDATER': '1'}
    else:
        token = home / '.gemini/antigravity-cli/antigravity-oauth-token'
        token.parent.mkdir(parents=True)
        token.write_text(json.dumps({'token': {'access_token': 'none', 'refresh_token': 'none', 'expiry': '2099-01-01T00:00:00Z'}}))
        relay = ['--relay', OPTIONS.localharness, '--upstream', at, '--token-url', f'{at}/token', '--user-agent', 'stand-in']
        args = ['--native', '{release}/bin/daimon-agy-sdk-adapter', *(x for a in relay[:2] for x in ('--native-arg', a)), '--version-arg', '--relay-version', '--version-arg', OPTIONS.localharness,
                '--option', 'model=gemini-3-flash', '--option', f'upstream={at}', '--option', f'token-url={at}/token', '--option', 'user-agent=stand-in']
        env = {}
    env = {'HOME': home, 'PATH': '/usr/local/bin:/usr/bin:/bin', **env, **{n: os.environ[n] for n in ('XDG_RUNTIME_DIR', 'DBUS_SESSION_BUS_ADDRESS')}}
    args += ['--option', 'start-timeout-ms=900000'] * OPTIONS.until_killed  # an emulated machine is slow
    return {**adapter, 'args': [*args, *(x for n, v in env.items() for x in ('--env', f'{n}={v}'))]}


def ctl(*args):
    return subprocess.run(['systemctl', '--user', *args], capture_output=True, text=True, timeout=60).stdout.strip()


def group(pid):
    return pathlib.Path(f'/proc/{pid}/cgroup').read_text().strip().split('::', 1)[1]


def release(target):
    """What this change is of a release: programs in its `bin`, and its files at their places."""
    at = pathlib.Path(tempfile.mkdtemp(prefix='core-release-')) / 'core-this'
    (at / 'bin').mkdir(parents=True)
    for program in {'daimon-entry', 'daimon-engine-flag', *(routes.ALL_ROUTES[r][0] for r in ROUTES)}:
        subprocess.run(['strip', '-o', at / 'bin' / program, pathlib.Path(target) / program], check=True)
    for line in (REPO / 'scripts/topic/release-files.txt').read_text().split():
        if (REPO / line).exists():  # the record of its acceptance is made with the release
            (at / line).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(REPO / line, at / line)
    shutil.copy(routes.BRIDGE, at)
    return at


class Topic(journeys.Production):
    """The entry as the unit of a Topic, which is what names the group of its commands."""

    def __init__(self, route, bus=True):
        self.route, self.unit, self.bus = route, f'daimon-g{os.getpid()}-{len(route)}', bus  # a dash of its own is no slice inside another
        super().__init__(route, adapter=self.adapter, alerts=self.alerts, unit_leases=lambda root: str(root / 'leases'), unit_shims=str(REPO / 'scripts/units'))

    def adapter(self, root):
        served = ['-c', f'cat /proc/self/cgroup >>{root}/server-groups; exec "$0" "$@"', sys.executable, str(SERVER)]
        servers = root / 'servers.json'
        servers.write_text(json.dumps({'servers': [{'name': 'listed', 'command': '/bin/sh', 'args': served}]}))
        servers.chmod(0o600)
        mine = real(self.route, root) if self.route in REAL else routes.entry_adapter(journeys.TARGET, self.route)
        # It, where the gate of a stop knows it: `.../bin/localharness`, with no argument.
        (root / 'bin').mkdir()
        (root / 'bin/localharness').symlink_to(routes.FIXTURES / 'localharness')
        mine['args'] = [a.replace(str(routes.FIXTURES / 'localharness'), str(root / 'bin/localharness')) for a in mine['args']]
        if not self.bus:
            mine['args'] = [a.replace(os.environ['XDG_RUNTIME_DIR'], f'{root}/run') for a in mine['args']]
        if not any(a.startswith('PATH=') for a in mine['args']):  # as in production: the entry puts its folder before it
            mine['args'] += ['--env', f'PATH={os.environ["PATH"]}']
        return {**mine, 'mcp_servers': str(servers)}

    def alerts(self, root):
        (root / 'alert.py').write_text(ALERT)
        return {'command': [sys.executable, str(root / 'alert.py'), str(root / 'alerts.jsonl')], 'producer_id': 'daimon-test', 'receiving_scope': 'body', 'resource_ref': 'test'}

    def start(self):
        UNITS.mkdir(parents=True, exist_ok=True)
        text = (f'[Service]\nSlice=work.slice\nKillMode=process\nExecStart={pathlib.Path(journeys.TARGET) / 'daimon-entry'} {self.root}/entry.json\n'
                f'StandardOutput=append:{self.root}/entry.log\nStandardError=append:{self.root}/entry.log\n')
        (UNITS / f'{self.unit}.service').write_text(releases.follows(self.unit.removeprefix('daimon-'), text))  # as every unit of a Topic that we open
        ctl('daemon-reload')
        ctl('start', self.unit)
        ready = self.root / 'ready.json'
        self.wait('the entry', lambda: ready.exists() and ready.read_text().strip())
        self.status = 'http://' + json.loads(ready.read_text())['status']
        self.proc = types.SimpleNamespace(pid=int(ctl('show', '-p', 'MainPID', '--value', self.unit)))
        self.group = group(self.proc.pid)
        assert self.group.endswith(f'/work.slice/{self.unit}.service'), self.group

    def close(self):
        self.proc = types.SimpleNamespace(kill=lambda: ctl('stop', self.unit), wait=lambda _: None)
        for pid in self.running():
            with contextlib.suppress(ProcessLookupError):
                os.kill(pid, signal.SIGKILL)
        super().close()
        (UNITS / f'{self.unit}.service').unlink()
        ctl('daemon-reload')

    def running(self):
        """The processes of its commands, by their group."""
        root = pathlib.Path('/sys/fs/cgroup' + ctl('show', '-p', 'ControlGroup', '--value')) / 'work.slice'
        found = []
        for procs in root.glob(f'run-{self.unit}.*.scope/cgroup.procs'):
            with contextlib.suppress(OSError):  # one that ended
                found += [int(p) for p in procs.read_text().split()]
        return found

    def health(self):
        return journeys.json.loads(journeys.urllib.request.urlopen(self.status + '/v1/health', timeout=10).read())

    def asks(self, line, name):
        """A message whose turn runs this line of shell."""
        (self.root / name).write_text(line)
        return self.say(f'Run it [fixture:command={self.root / name}]')

    def shown(self, text, timeout=40):
        return self.wait(text, lambda: next((m['text'] for m in self.bot.sent if re.search(text, m.get('text') or '')), None), timeout)

    def told(self):
        path = self.root / 'alerts.jsonl'
        return [a for a in map(json.loads, path.read_text().splitlines() if path.exists() else ()) if a['phase'] == 'commands_group']


# What the model reads of a command that was killed: the harness's own words, and nothing of ours. Claude Code says of one killed whole what it says of any
# that failed (a limit in the catalog). When one of these fails, a harness changed what it says: look at the row s-command-own-group.
SAYS = {
    ('whole', 'claude-real'): r'^the harness said: Exit code 1\nit began$',
    ('whole', 'agy-real'): r'The command exited with code 137\.\nOutput:\nit began\s*(\n\nLog: |$)',
    # The kernel and systemd-oomd end one process after the other: the shell may live to say it.
    # One that ran for 120 s is by then a task of Claude Code in the background: its end wakes the model.
    ('whole', 'machine'): r'Exit code (1|137)\nit began|exited with code 137\.\nOutput:\nit began|Background command .* failed with exit code (1|137)<',
    **{('child', r): r'(?s)line 1: +\d+ Killed .*and more' for r in ('claude-real', 'agy-real')},
    **{('whole', r): r'it began' for r in ('claude-agent-sdk', 'agy-sdk')}, **{('child', r): r'and more' for r in ('claude-agent-sdk', 'agy-sdk')},
}


@contextlib.contextmanager
def topic(route, **more):
    e = Topic(route, **more)
    try:
        yield e
    finally:
        e.close()


def g1(route):
    with topic(route) as e:
        said = e.asks('sed s/^0::// /proc/self/cgroup; exit 3', 'where')
        at = e.shown(re.escape(f'/work.slice/run-{e.unit}.'))
        journeys.answered(e, said)
        assert re.search(r'ended with 3: |xit(ed with)? code:? 3\b', at), at
        health = e.health()['commands']
        assert (health['state'], health['harness']) == ('own_group', route), health
        servers = (e.root / 'server-groups').read_text().split()
        assert servers and {s.removeprefix('0::') for s in servers} == {e.group}, (servers, e.group)
        # A unit that a command starts from inside its group has its lease all the same (docs/process-leases.md): both are by the PATH of the harness.
        unit = f'cog-lease-{e.unit}.service'
        journeys.answered(e, e.asks(f'systemd-run --user --collect --quiet --unit={unit} sleep 60; type systemd-run | head -1; tr "\\0" "\\n" </proc/$$/environ | grep ^PATH=', 'lease'))
        leases = [json.loads(p.read_text()) for p in (e.root / 'leases').glob('*.json')]
        assert [lease['unit'] for lease in leases] == [unit] and leases[0]['owner'], (leases, [m.get('text') for m in e.bot.sent])
        assert not re.search('PATH=.*topic/commands', e.bot.sent[-1]['text']), e.bot.sent[-1]['text']  # the command has the PATH of before
        ctl('stop', unit)
        e.wait('nothing else is there', lambda: not e.running())
        mine = [p for p in journeys.own_processes.find(e.root) if pathlib.Path(f'/proc/{p}').exists()]
        assert len(mine) > 1 and {group(p) for p in mine} == {e.group}, [(p, group(p)) for p in mine]

        (e.root / 'grows.py').write_text(GROWS)
        said = e.asks(f'echo it began; {sys.executable} {e.root}/grows.py; exit $?' if OPTIONS.until_killed else 'echo it began; sleep 600 & wait', 'grows')
        killed = e.wait('the command', lambda: len(e.running()) > 1 and e.running())
        assert e.health()['oomd'] == {'topic': 'avoid', 'commands': ['none']}, e.health()['oomd']
        said_by_systemd = [ctl('show', '-p', 'ManagedOOMPreference', '--value', u) for u in (e.unit, group(killed[0]).rsplit('/', 1)[1])]
        assert said_by_systemd == ['avoid', 'none'], said_by_systemd
        assert pathlib.Path(f'/proc/{killed[0]}/oom_score_adj').read_text().strip() == '900'
        if route == 'agy-real':
            time.sleep(12)  # localharness has then made it a task in the background: its end wakes the model
        for pid in killed * (not OPTIONS.until_killed):
            os.kill(pid, signal.SIGKILL)
        read = e.shown(SAYS['whole', route if not OPTIONS.until_killed else 'machine'], 60 if OPTIONS.until_killed else 40)
        assert not e.running(), read
        journeys.answered(e, said)
        if not OPTIONS.until_killed:
            journeys.answered(e, e.asks(f'{sys.executable} -c "import os; os.kill(os.getpid(), 9)"; echo and more', 'child'))
            read += '\n' + e.shown(SAYS['child', route])
        journeys.answered(e, e.say('And now [fixture:reply=it goes on]'))
        e.shown('it goes on')
        if route in REAL:  # a Stop of the person ends all of the command, by the harness's own way
            said = e.asks('sleep 700 & wait', 'long')
            e.wait('the command', lambda: len(e.running()) > 1)
            e.say('/stop', x_control={'command': '/stop', 'args': ''})
            e.wait('its end by the Stop', lambda: not e.running())
        assert ctl('show', '-p', 'MainPID', '-p', 'NRestarts', '--value', e.unit).split() == [str(e.proc.pid), '0']
        return read[read.index('it began') if route not in REAL else 0:][-1200:]


def g2(route):
    with topic(route, bus=False) as e:
        journeys.answered(e, e.say('Hello'))
        health = e.health()['commands']
        assert health['state'] == 'not_made' and 'no user bus' in health['reason'], health
        journeys.answered(e, e.asks('sed s/^0::// /proc/self/cgroup', 'where'))
        e.shown(re.escape(e.group))
        first = e.wait('its alert', e.told)
        assert first[0]['processing_state'] == 'open' and health['reason'] in first[0]['summary'], first
        (e.root / 'run').mkdir(exist_ok=True)  # a harness may have made it
        for name in ('bus', 'systemd'):
            (e.root / 'run' / name).symlink_to(pathlib.Path(os.environ['XDG_RUNTIME_DIR']) / name)
        journeys.answered(e, e.asks('echo it is back', 'again'))
        e.shown('it is back')
        assert e.health()['commands']['state'] == 'own_group'
        ends = e.wait('its end', lambda: [a for a in e.told() if a['processing_state'] == 'resolved'])
        assert {a['incident_id'] for a in e.told()} == {ends[0]['incident_id']}, e.told()
        return first[0]['summary']


def g4(route):
    with topic(route, bus=False) as e:
        run, there = e.root / 'run', pathlib.Path(os.environ['XDG_RUNTIME_DIR'])
        run.mkdir(exist_ok=True)
        for name in ('bus', 'systemd'):
            (run / name).symlink_to(there / name)
        journeys.answered(e, e.asks('true', 'first'))  # that of the start had no group
        e.wait('the alert of the start is over', lambda: not e.told() or e.told()[-1]['processing_state'] == 'resolved')
        time.sleep(6)
        before = len(e.told())
        [report] = e.root.rglob('commands.json')
        left, kept = report.with_name('commands-not-made.json'), e.root / 'kept.json'
        nested = f"DAIMON_COMMANDS_REPORT={json.loads(report.read_text())['harness']}={report} {pathlib.Path(journeys.TARGET).parent}/scripts/topic/work-scope"

        def fails_and_is_back(name):
            (run / 'bus').unlink()
            journeys.answered(e, e.asks(f'sed s/^0::// /proc/self/cgroup; {nested} true; {nested} true; ln -f {left} {kept}; ln -s {there}/bus {run}/bus; {nested} true; cat {report}', name))
            assert e.health()['commands']['state'] == 'own_group'
        states = lambda: [(a['incident_id'], a['processing_state']) for a in e.told()[before:]]  # noqa: E731
        fails_and_is_back('quick')
        e.wait('its end', lambda: len(states()) > 1)
        [(one, opened), (same, ended)] = states()
        assert (one, opened, ended) == (same, 'open', 'resolved') and 'no user bus' in e.told()[before]['summary'] and not left.exists(), e.told()
        # An entry that dies between its two writes: its alert is written, and what opened it is there.
        fails_and_is_back('killed')
        e.wait('it is taken', lambda: len(states()) > 2 and not left.exists())
        os.kill(e.proc.pid, signal.SIGKILL)
        assert states()[-1][1] == 'open', states()
        os.link(kept, left)
        (e.root / 'ready.json').unlink()
        ctl('reset-failed', e.unit)
        e.start()
        e.wait('its end', lambda: states()[-1][1] == 'resolved')
        time.sleep(11)  # two looks more
        two = states()[2][0]
        assert set(states()[2:]) == {(two, 'open'), (two, 'resolved')} and two != one and states()[-1][1] == 'resolved' and not left.exists(), states()
        journeys.answered(e, e.asks('echo it goes on', 'after'))
        return f'{len(states())} given'


@contextlib.contextmanager
def named_as_helpers():
    """The gate of a stop knows a harness and its helpers by their command lines, and the stand-ins have none of those: here all have a path that it takes for
    one. A command of the model is a shell for it, whatever its path."""
    with tempfile.TemporaryDirectory(prefix='mcp-') as at:
        tempfile.tempdir = at
        try:
            yield
        finally:
            tempfile.tempdir = None


@contextlib.contextmanager
def deployed(route):
    """The Topic, and what `deploy-topic.sh` does to it: its code and its words."""
    with named_as_helpers(), topic(route) as e:
        home = pathlib.Path(e.root / 'home')
        (home / '.local/state').mkdir(parents=True, exist_ok=True)
        (home / '.local/state' / e.unit).symlink_to(e.root)
        (e.root / 'core').symlink_to(e.root / 'entry')
        config = json.loads((e.root / 'entry.json').read_text())
        (e.root / 'entry.json').write_text(json.dumps({**config, 'status': e.status.removeprefix('http://')}))
        none = e.root / 'unfinished.py'
        none.write_text('print(0)\n')

        def deploy(act='--close'):
            done = subprocess.run(['/bin/bash', str(pathlib.Path(journeys.TARGET).parent / 'scripts/topic/deploy-topic.sh'), act, e.unit.removeprefix('daimon-')], capture_output=True,
                                  text=True, timeout=300, env={**os.environ, 'HOME': str(home), 'DAIMON_CORE_RELEASES': str(home), 'DAIMON_TOPIC_UNFINISHED': str(none)})
            return done.returncode, done.stdout + done.stderr
        yield e, deploy


def g3(route):
    with deployed(route) as (e, deploy):
        said = e.asks(f'while [ ! -e {e.root}/go ]; do date +%s%N >{e.root}/beats; sleep 0.1; done', 'works')
        e.wait('the command', (e.root / 'beats').exists)  # its group may first be that of the check of work-scope
        code, out = deploy()
        assert code == 3 and e.running(), (code, out)
        beat = (e.root / 'beats').read_text()
        e.wait('it goes on', lambda: (e.root / 'beats').read_text() not in ('', beat))
        (e.root / 'go').touch()
        journeys.answered(e, said)
        time.sleep(1)
        code, last = deploy()
        assert (code, ctl('show', '-p', 'MainPID', '--value', e.unit), e.running()) == (0, '0', []), (code, last)
        return out.strip().splitlines()[-1]


def is_now(pid):
    """Its state and its start; None when it does not run."""
    try:
        fields = pathlib.Path(f'/proc/{pid}/stat').read_text().rsplit(')', 1)[1].split()
    except OSError:
        return None
    return None if fields[0] in 'ZX' else (fields[0], fields[19])


def cut(e, deploy):
    """The end of its worker was begun and cut half way, with a command of it at work: (its worker, what is above the command and it by PID, the mark)."""
    e.asks(f'while [ ! -e {e.root}/go ]; do echo $$ >{e.root}/beats; sleep 0.1; done', 'works')
    e.wait('the command', lambda: (e.root / 'beats').exists() and (e.root / 'beats').read_text().strip())
    command, worker = int((e.root / 'beats').read_text()), e.worker()
    assert command in e.running(), (command, e.running())
    # As `lease::end` does it (crates/daimon-core/src/lease.rs), and no further: it is written, and what is above the command is stopped.
    above, at = [], command
    while at != e.proc.pid:
        at = int(pathlib.Path(f'/proc/{at}/stat').read_text().rsplit(')', 1)[1].split()[1])
        assert at > 1, f'the command {command} is not below the worker'
        above.insert(0, at)
    above = above[1:]
    assert above[0] == worker, (above, worker)
    mark = e.root / 'entry/adapter' / f'ending-{worker}-{is_now(worker)[1]}-{pathlib.Path("/proc/sys/kernel/random/boot_id").read_text().strip()}'
    assert mark.parent.is_dir()
    mark.touch()
    for pid in above:
        os.kill(pid, signal.SIGSTOP)
    code, out = deploy('--halt')
    assert code == 3 and mark.exists() and not (e.root / 'stopping').exists(), (code, out)
    assert [is_now(p)[0] for p in above] == ['T'] * len(above) and is_now(command)[0] != 'T', [(p, is_now(p)) for p in (*above, command)]
    return worker, command, {pid: is_now(pid)[1] for pid in above}, mark


def starts_again(e, mark, old, act):
    """Its entry ends by `act`, and the one that systemd starts has a worker that finished that end: nothing of `old` runs."""
    (e.root / 'ready.json').unlink()
    act()
    e.wait('the end is finished', lambda: not mark.exists() and all((is_now(p) or ('', ''))[1] != start for p, start in old.items()))
    e.status = 'http://' + e.wait('the entry', lambda: (e.root / 'ready.json').exists() and (e.root / 'ready.json').read_text().strip() and json.loads((e.root / 'ready.json').read_text())['status'])
    e.proc = types.SimpleNamespace(pid=int(ctl('show', '-p', 'MainPID', '--value', e.unit)))


def closed(e, deploy):
    time.sleep(1)
    code, out = deploy()
    assert (code, ctl('show', '-p', 'MainPID', '--value', e.unit), e.running()) == (0, '0', []) and not list((e.root / 'entry/adapter').glob('ending-*')), (code, out)
    return out.strip().splitlines()[-1]


def g5(route):
    with deployed(route) as (e, deploy):
        worker, command, above, mark = cut(e, deploy)
        starts_again(e, mark, {**above, command: is_now(command)[1]}, lambda: os.kill(e.proc.pid, signal.SIGKILL))
        (e.root / 'go').touch()  # the turn may be given again, with its command
        journeys.answered(e, e.say('And now [fixture:reply=it goes on]'))
        e.shown('it goes on')
        assert e.worker() != worker
        e.wait('no command is left', lambda: not e.running())
        return closed(e, deploy)


def g6(route):
    with deployed(route) as (e, deploy):
        worker, command, above, mark = cut(e, deploy)
        begun, scope = is_now(command)[1], group(command).rsplit('/', 1)[1]

        def dies():
            os.kill(worker, signal.SIGKILL)
            e.wait('its worker alone ended', lambda: (is_now(worker) or ('', ''))[1] != above[worker])
            os.kill(e.proc.pid, signal.SIGKILL)
        starts_again(e, mark, above, dies)
        journeys.answered(e, e.say('And now [fixture:reply=it goes on]'))
        e.shown('it goes on')
        assert e.worker() != worker

        def kept(act, ends=3):
            code, out = deploy(act)
            assert (code, is_now(command)[1]) == (ends, begun) and f'PID {command} goes on' in out and f'systemctl --user stop {scope}' in out, (code, out)
            return out
        time.sleep(1)
        if route in REAL and (is_now(command) or ('', ''))[1] != begun:  # a harness that still was above it: the record of the session led to both
            closed(e, deploy)
            return 'the next worker ended the command with its harness'
        said = kept('--close')
        assert ctl('show', '-p', 'MainPID', '--value', e.unit) == str(e.proc.pid), said
        ctl('stop', e.unit)
        assert ctl('show', '-p', 'MainPID', '--value', e.unit) == '0'
        # The entry is down, and with it whoever would answer for the command: a close does not end well, and a halt has nothing to stop and names it.
        kept('--halt', 0)
        kept('--close')
        (e.root / 'ready.json').unlink()
        e.start()
        if route.startswith('claude'):
            (e.root / 'go').touch()  # it ends by itself, or a person ends it as it says
        else:
            ctl('stop', scope)
        e.wait('it ended', lambda: (is_now(command) or ('', ''))[1] != begun and not e.running())
        journeys.answered(e, e.say('And then [fixture:reply=it is over]'))
        closed(e, deploy)
        return next(line for line in said.splitlines() if f'PID {command}' in line)


CASES = [
    ('claude', 'G1 Claude: a command is killed in its own group, its harness says what it says of it, and the conversation goes on', g1),
    ('claude', 'G2 Claude: with no group to be made the command works, and one alert says it until one is', g2),
    ('claude', 'G3 Claude: a close waits for the command in progress, which goes on', g3),
    ('claude', 'G4 Claude: one with no group is told though the next has it at once, in one alert that ends, also where the entry dies', g4),
    ('claude', 'G5 Claude: the end of a worker that was cut half way is finished with its command, in the other group, by the next one', g5),
    ('claude', 'G6 Claude: a command whose worker died before it keeps the Topic from closing, with its entry up or down, until it ends', g6),
    ('agy', 'G1 Antigravity: a command is killed in its own group, its harness says what it says of it, and the conversation goes on', g1),
    ('agy', 'G2 Antigravity: with no group to be made the command works, and one alert says it until one is', g2),
    ('agy', 'G3 Antigravity: a close waits for the command in progress, which goes on', g3),
    ('agy', 'G4 Antigravity: one with no group is told though the next has it at once, in one alert that ends, also where the entry dies', g4),
    ('agy', 'G5 Antigravity: the end of a worker that was cut half way is finished with its command, in the other group, by the next one', g5),
    ('agy', 'G6 Antigravity: a command whose worker died before it keeps the Topic from closing, with its entry up or down, until it ends', g6),
]


def main():
    at, failed = release(OPTIONS.target), []
    journeys.TARGET = str(at / 'bin')
    try:
        for route in ROUTES:
            for name, case in ((name, case) for of, name, case in CASES if route.startswith(of) and (case is g1 or not OPTIONS.until_killed)):
                name += ' (the real one)' * (route in REAL)
                try:
                    print(f'{case(route)}\nPASS {name}', flush=True)
                except Exception:  # noqa: BLE001 - each case is told
                    failed.append(name)
                    print(f'FAIL {name}\n{traceback.format_exc()}', flush=True)
    finally:
        shutil.rmtree(at.parent)
    sys.exit(f'failed: {failed}' if failed else 0)


if __name__ == '__main__':
    main()
