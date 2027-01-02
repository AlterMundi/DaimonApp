#!/usr/bin/env python3
"""What the real harnesses give their sessions and their own subagents (#1784,
#2210), run by hand: the production entry, our adapters, the installed Claude
Code, Codex and Antigravity runtime, and a stand-in model on a local port, so
that nothing is billed and no account is used. Run it when a harness changes
version. Each line it prints is one case:

- `project`: asked about a project, the model starts a subagent in the
  background and ends its turn; with no turn running, that subagent starts
  another; the first request of each has to carry the project's guide, and no
  other's. With Claude the second one is of each kind in turn, begins with the
  being's identity and its own text, and has the same tools, one by one, as
  Claude Code's own helper of that kind, our change taken away
  (`identity-first=off`); those of an owner's MCP server are among them.
- `identity`: the session, a helper of it, and the session resumed by an entry
  started again. The first request of each begins with the identity and has the
  being's own text whole and once. Resumed once more, after both texts changed,
  it has the new ones: first, but with Codex, which keeps what the thread began
  with and adds the new ones, whole, after its history. With Codex also where
  its home has the own text in `AGENTS.md` and gives it by itself: also beside an
  empty `AGENTS.override.md`, and not beside one that says something, which Codex
  gives instead, until both files are gone.

  python3 -B tests/core_routes/project_subagents_real.py TARGET_DIR \\
      [--claude EXECUTABLE --agent-sdk sdk.mjs] [--codex EXECUTABLE] \\
      [--localharness EXECUTABLE] [--only project|identity]
"""
import argparse
import contextlib
import http.server
import json
import pathlib
import re
import sys
import tempfile
import threading
import time

import compaction_real

WORDS = {'later': 'GO_LATER', 'again': 'GO_AGAIN', 'main': 'GO_WORK', 'sub': 'SUB_WORK', 'nested': 'NESTED_WORK', 'special': 'DEEP_WORK'}
WHO = 'I am Beta, and this is who I am.'
OWN = 'My own long story, whole. ' + 'I remember. ' * 6000 + 'Here it ends.'
WHO_NOW, OWN_NOW = WHO.replace('this is', 'since today this is'), OWN.replace('remember', 'recalled')
STARTS = {'main': 'sub', 'sub': 'nested'}
# What the Agent SDK puts before any prompt, in a session and in a helper: no option takes it away.
FIXED = "You are a Claude agent, built on Anthropic's Claude Agent SDK."
DEFERRED = re.compile(r'The following deferred tools are now available[^\n]*((?:\n\S+)+)')
MCP_SERVER = pathlib.Path(__file__).resolve().parents[1] / 'native_fixtures' / 'mcp_server.py'


def texts(body):
    """Every text of a request, in the order it is sent: what leads it, then its messages."""
    def of(content):
        return [content] if isinstance(content, str) else [p.get('text') or '' for p in content or [] if isinstance(p, dict)]
    lead = body.get('system') or body.get('instructions') or (body.get('systemInstruction') or {}).get('parts')
    messages = body.get('messages') or body.get('input') or body.get('contents') or []
    return [t for content in (lead, *(m.get('content') or m.get('parts') for m in messages)) for t in of(content) if t]


def tools_of(body):
    """The tools of a request, by what it declares; some models of Codex have
    them in its first message."""
    more = [t for m in body.get('input') or [] if m.get('type') == 'additional_tools' for t in m.get('tools') or []]
    return [f for t in [*(body.get('tools') or []), *more] for f in t.get('functionDeclarations') or [t]]


def deferred(body):
    """The tools that Claude Code only names, to be loaded by `ToolSearch`:
    those of every MCP server among them."""
    return {name for t in texts(body) for names in DEFERRED.findall(t) for name in names.split()}


class Model(compaction_real.Model):
    """Of the first request of each session, by whose it is: its messages are
    in `first`, its texts in `sent` and its tools in `tools`."""

    def do_POST(self):
        body, s = json.loads(self.rfile.read(int(self.headers.get('Content-Length') or 0)) or b'{}'), self.server
        if 'v1internal' in self.path and 'GenerateContent' not in self.path:
            return self.out('application/json', b'{"cloudaicompanionProject":"none","models":{}}')
        body = body.get('request') or body
        text = json.dumps(body.get('messages') or body.get('input') or body.get('contents') or [])
        who, tools = next((w for w, word in WORDS.items() if word in text), None), tools_of(body)
        face = self.claude if '/messages' in self.path else self.gemini if 'v1internal' in self.path else self.codex
        if 'count_tokens' in self.path or not who or not tools:
            if 'count_tokens' not in self.path and face != self.codex:
                return self.reply(face(body, None, 900, False, 0))
            return self.out('application/json', b'{"input_tokens":1000}')
        with s.lock:
            begins = who not in s.first
            s.first.setdefault(who, text)
            s.sent.setdefault(who, texts(body))
            s.tools.setdefault(who, {t.get('name') or t.get('type') for t in tools} | deferred(body))
            s.number += 1
            n = s.number
        if begins and who == 'sub':
            s.ended.wait(30)  # the turn that started it is over
        starts = STARTS.get(who) if begins and STARTS.get(who) in s.kinds else None
        events = face({**body, 'tools': tools}, 'agent' if starts else None, 900, False, n)
        if starts and face == self.claude:
            events[2]['delta']['partial_json'] = json.dumps({
                'description': starts, 'prompt': f'{WORDS[starts]} do it', 'subagent_type': s.kinds[starts],
                'run_in_background': True})
        elif starts and face == self.codex:
            events[1]['item']['arguments'] = json.dumps({
                'message': f'{WORDS[starts]} do it', 'task_name': starts, 'fork_turns': 'none'})
        self.reply(events)

    @staticmethod
    def gemini(_body, tool, _used, _summary, _n):
        """One turn of Code Assist; it starts a copy of the session's own agent, and a specialist of ours."""
        part = {'functionCall': {'name': 'invoke_subagent', 'args': {'toolAction': 'x', 'toolSummary': 'x', 'Subagents': [
            {'TypeName': kind, 'Role': 'helper', 'Prompt': f'{WORDS[who]} do it'} for kind, who in (('self', 'sub'), ('deep', 'special'))]}}} if tool else {'text': 'finished'}
        return [{'response': {'candidates': [{'content': {'role': 'model', 'parts': [part]}, 'finishReason': 'STOP', 'index': 0}],
                              'usageMetadata': {'promptTokenCount': 5, 'candidatesTokenCount': 1, 'totalTokenCount': 6}}}]

    def reply(self, events):
        self.out('text/event-stream', ''.join((f'event: {e["type"]}\n' if 'type' in e else '') + f'data: {json.dumps(e)}\n\n'
                                              for e in events).encode())


@contextlib.contextmanager
def real(o, harness, model, kinds, options=(), home=None, instead=None):
    """A project's list, a conversation that asks, Beta over the real harness,
    and the stand-in. `home`: what the `AGENTS.md` of Codex's home says;
    `instead`: its `AGENTS.override.md`."""
    from j_direct import Node
    from project_checks import entries
    server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Model)
    server.sent, server.tools, server.kinds = {}, {}, kinds
    server.first, server.number, server.lock, server.ended = {}, 0, threading.Lock(), threading.Event()
    server.daemon_threads = True
    threading.Thread(target=server.serve_forever, daemon=True).start()
    with tempfile.TemporaryDirectory(prefix='core-subagents-', dir=o.scratch, ignore_cleanup_errors=True) as tmp, \
            entries(('Alpha', 'codex')) as (project, alpha):
        root = pathlib.Path(tmp)
        program, args = compaction_real.adapter(o, harness, model, root, server.server_port)
        profile = args[args.index('--profile') + 1]
        del args[args.index('--profile'):][:2]
        for option in options:
            args += ['--option', option]
        if home:
            (root / 'home' / 'AGENTS.md').write_text(home)
        if instead is not None:
            (root / 'home' / 'AGENTS.override.md').write_text(instead)
        servers = root / 'servers.json'
        servers.write_text(json.dumps({'servers': [{'name': 'notes', 'command': sys.executable, 'args': [str(MCP_SERVER)]}]}))
        servers.chmod(0o600)
        says(root, WHO, OWN)
        node = type('Real', (Node,), {
            'harness': harness, 'adapter': {'program': program, 'profile': profile, 'args': args, 'mcp_servers': str(servers)},
            'more': {'standing_identity': str(root / 'identity.md')},
            'projects': {'projects_registry': str(project.list)}})(
                root / 'beta', alpha.bot, alpha.flag_path, 20, 'Beta')
        try:
            yield project, alpha, node, server
        except AssertionError as e:
            raise AssertionError(f'{e}: {sorted(server.first)} {(node.root / "entry.log").read_text()[-1500:]}') from e
        finally:
            node.close()
            server.shutdown()
            if o.scratch:
                name = '-'.join([harness, *kinds.values(), *options, *(['home'] if home else [])])
                (pathlib.Path(o.scratch) / f'{name}.json').write_text(json.dumps(
                    {'sent': server.sent, 'tools': {w: sorted(t) for w, t in server.tools.items()}}))


def says(root, who, own):
    for name, text in (('identity.md', who), ('OWN-TEXT.md', own)):
        (root / name).write_text(text)
        (root / name).chmod(0o600)


def asks(alpha, node, text, more=''):
    """Another conversation asks: a person is owed words before any tool."""
    from j_direct import answers
    from project_checks import running, wait

    def got():
        return answers(alpha, 'Beta') or answers(alpha, node.key)
    before = len(got())
    alpha.say(f'{text} please [fixture:consult=Beta{more}]')
    back = wait('the answer', lambda: got()[before:], 90)
    assert 'finished' in back[0]['text'], back[0]['text']
    wait('the end of its turn', lambda: not running(node), 60)


def ready(alpha):
    from project_checks import given, running, wait
    alpha.say('Set it up [fixture:reply=begun]')
    wait('its first turn', lambda: 'begun' in given(alpha) and not running(alpha), 40)


def nested(o, harness, model, kind='', ours=True):
    """The project in each subagent; the tools of the one that a subagent started."""
    from project_checks import wait
    kinds = {'sub': 'general-purpose', 'nested': kind}
    with real(o, harness, model, kinds, () if ours else ('identity-first=off',)) as (project, alpha, node, server):
        ready(alpha)
        asks(alpha, node, 'GO_WORK', ',about=alpha-net')
        assert 'nested' not in server.first
        server.ended.set()
        wait('the subagent of its subagent', lambda: 'nested' in server.first, 60)
        time.sleep(1)
        for who, text in server.first.items():
            for words in ('Project alpha-net: current context', project.head(), 'docs/criteria/one.md', 'The first stage.'):
                assert words in text, (who, words, text[-4000:])
            assert 'beta-net' not in text, (who, text[-4000:])
        for who, sent in server.sent.items() if ours else ():
            begins(harness, who, sent, WHO, OWN)
        return server.tools['nested']


def begins(harness, who, sent, name, own, by_home=False):
    """The identity is the first text of ours, and the being's own text goes
    after it, whole and once: with it, or given by Codex from its home."""
    before = [t for t in sent[:3] if t == FIXED or t.startswith('x-anthropic-billing-header:')] if harness == 'claude' else []
    assert sent[:len(before)] == before and (FIXED in before) == (harness == 'claude'), (who, [t[:200] for t in sent[:3]])
    first = sent[len(before)].removeprefix('<identity>\n' if harness == 'antigravity' else '')
    assert first.startswith(f'{name}\n\n' + ('' if by_home else own)), (who, first[:400])
    whole = [n for n, t in enumerate(sent) if own in t]
    assert len(whole) == 1 and sent[whole[0]].count(own) == 1, (who, 'its own text', whole)
    if by_home:
        assert whole[0] > len(before) and sent[whole[0]].startswith('# AGENTS.md instructions'), (who, sent[whole[0]][:200])
    assert sum(t.count(name) for t in sent) == 1, (who, 'the identity', [t[:80] for t in sent if name in t])


def identity(o, harness, model, home=None, instead=None):
    """The session, a helper, and the session again with the texts of then."""
    from project_checks import wait
    by_home = bool(home) and not instead
    with real(o, harness, model, {'sub': 'general-purpose'},
              ('subagent=deep:gemini-3-flash',) if harness == 'antigravity' else (), home, instead) as (_, alpha, node, server):
        server.ended.set()
        ready(alpha)
        asks(alpha, node, 'GO_WORK')
        helpers = ('sub', 'special') if harness == 'antigravity' else ('sub',)
        wait('its helpers', lambda: all(h in server.first for h in helpers), 60)
        for who in ('main', *helpers):
            begins(harness, who, server.sent[who], WHO, OWN, by_home)
            assert not instead or sum(instead in t for t in server.sent[who]) == 1, (who, 'what its home gives instead')
        node.restart()
        asks(alpha, node, 'GO_AGAIN')
        assert 'GO_WORK' in server.first['again'], 'not the same session'
        begins(harness, 'again', server.sent['again'], WHO, OWN, by_home)
        says(node.root.parent, WHO_NOW, OWN_NOW)
        if by_home:
            (node.root.parent / 'home' / 'AGENTS.md').write_text(OWN_NOW)
        elif instead:
            for name in ('AGENTS.md', 'AGENTS.override.md'):
                (node.root.parent / 'home' / name).unlink()
        node.restart()
        asks(alpha, node, 'GO_LATER')
        sent = server.sent['later']
        assert 'GO_AGAIN' in server.first['later'], 'not the same session'
        said = f'a session, its helpers ({len(helpers)}) and the session resumed begin with the identity, with the own text whole and once'
        if harness != 'codex':
            begins(harness, 'later', sent, WHO_NOW, OWN_NOW)
            assert not any(WHO in t or OWN in t for t in sent), 'what the texts were before'
            return f'{said}; resumed after they changed, with the new ones'
        begins(harness, 'later', sent, WHO, OWN, by_home)
        now = [(n, t) for n, t in enumerate(sent) if WHO_NOW in t or OWN_NOW in t]
        assert [t.startswith('<model_instructions>') for _, t in now] == [True, False][:1 + by_home], [t[:200] for _, t in now]
        given = '\n'.join(t for _, t in now)
        assert given.count(WHO_NOW) == given.count(OWN_NOW) == 1, 'the new texts, whole and once'
        assert now[0][0] > max(n for n, t in enumerate(sent) if 'GO_WORK' in t), 'after the history'
        return f'{said}{" from its home" if by_home else ""}{", beside an empty override" if instead == "" else ""}{", and another text from its home" if instead else ""}; resumed after they changed, it begins as it did, and has the new ones whole after its history'


def project(o, harness, model, kind=''):
    has = nested(o, harness, model, kind)
    said = 'a subagent in the background, and the one it started with no turn running, had the guide'
    if harness != 'claude':
        return said
    if kind == 'web-fetch':
        # Claude Code offers this kind to no session that has WebFetch, as ours have: there is none to compare.
        assert has == {'WebFetch'}, has
        return f'{said}; its one tool is WebFetch'
    had = nested(o, harness, model, kind, ours=False)
    assert has == had, ('its tools', 'lost', sorted(had - has), 'new', sorted(has - had))
    servers = sorted(t for t in has if t.startswith('mcp__'))
    return f'{said}; its {len(has)} tools are those of Claude Code\'s own, {len(servers)} of MCP servers: {" ".join(sorted(has))}'


def main():
    a = argparse.ArgumentParser()
    a.add_argument('target')
    for option in ('--claude', '--agent-sdk', '--codex', '--localharness', '--scratch'):
        a.add_argument(option)
    a.add_argument('--only', choices=('project', 'identity'))
    a.add_argument('--kinds', default='general-purpose,claude,Explore,Plan,web-fetch,statusline-setup', help="Claude's, comma separated")
    o, failed = a.parse_args(), False
    sys.argv[1:] = [f'{o.target}/daimon-test-entry', f'{o.target}/daimon-reference-adapter']
    sonnet, astra, flash = 'claude-sonnet-5-5', 'gpt-6.3-astra', 'gemini-3-flash'
    cases = [(project, 'claude', sonnet, kind) for kind in o.kinds.split(',')] + [
        (project, 'codex', astra), (identity, 'claude', sonnet), (identity, 'codex', astra), (identity, 'codex', astra, OWN),
        (identity, 'codex', astra, OWN, ''), (identity, 'codex', astra, OWN, 'Another text of its home.'),
        (identity, 'antigravity', flash)]
    for case, harness, *how in cases:
        if not getattr(o, 'localharness' if harness == 'antigravity' else harness) or o.only not in (None, case.__name__):
            continue
        try:
            print('PASS', case.__name__, harness, *how[:2 if case is project else 1], '-', case(o, harness, *how), flush=True)
        except Exception as e:  # noqa: BLE001
            failed = True
            print('FAIL', case.__name__, harness, *how[:2 if case is project else 1], type(e).__name__, str(e)[:6000], flush=True)
    sys.exit(failed)


if __name__ == '__main__':
    main()
