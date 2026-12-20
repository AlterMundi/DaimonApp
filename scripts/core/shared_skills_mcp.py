#!/usr/bin/env python3
"""The daimon's shared skills as an MCP server over standard input and output,
for harnesses that do not take Claude plugins (Antigravity, Codex). It gives
what the old engine's worker gave agy (`adapters/acp/shared-skills.mjs`): the
catalog of skills and the text of one, read-only, with the same bounds.

  shared_skills_mcp.py --skills /home/debian/.agents/skills

The catalog is a directory of this user's, not writable by others, holding
one directory per skill (a name of [a-z0-9][a-z0-9_-]{0,79}) with SKILL.md.
"""
import argparse
import json
import os
import re
import stat
import sys

NAME = re.compile(r'^[a-z0-9][a-z0-9_-]{0,79}$')
MAX_SKILLS = 128
MAX_SKILL_BYTES = 32 * 1024
MAX_DESCRIPTION = 200
TOOL = 'shared_skill'


def catalog(root):
    """The installed skills, name -> path of its SKILL.md."""
    info = os.stat(root)
    if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o022:
        raise ValueError('invalid shared skills directory')
    names = sorted(n for n in os.listdir(root) if NAME.match(n))
    if len(names) > MAX_SKILLS:
        raise ValueError('the shared skill catalog exceeds its bound')
    found = {}
    for name in names:
        path = os.path.join(os.path.realpath(os.path.join(root, name)), 'SKILL.md')
        if os.path.isfile(path):
            found[name] = path
    return found


def read(path):
    """The text of one skill, refused when it is not this user's own file."""
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    try:
        info = os.fstat(fd)
        if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o002
                or (info.st_mode & 0o020 and info.st_gid != os.getgid())):
            raise ValueError('the skill file is outside the installed catalog')
        data = os.read(fd, MAX_SKILL_BYTES + 1)
    finally:
        os.close(fd)
    if len(data) > MAX_SKILL_BYTES:
        raise ValueError('the skill file exceeds its bound')
    return data.decode('utf-8')


def description(text):
    """The `description:` of a skill's front matter, if it has one."""
    if not text.startswith('---'):
        return ''
    for line in text.split('\n')[1:]:
        if line.strip() == '---':
            break
        if line.startswith('description:'):
            return line.split(':', 1)[1].strip().strip('"')[:MAX_DESCRIPTION]
    return ''


def call(root, args):
    skills = catalog(root)
    name = args.get('name')
    if name is None:
        listing = []
        for n, path in skills.items():
            try:
                listing.append({'name': n, 'description': description(read(path))})
            except (OSError, ValueError, UnicodeDecodeError):
                continue
        return json.dumps({'skills': listing}, ensure_ascii=False)
    if not isinstance(name, str) or name not in skills:
        raise ValueError('unknown shared skill')
    return read(skills[name])


def tools():
    return [{
        'name': TOOL,
        'description': ("The daimon's shared skills. Without a name: the catalog (name and description). "
                        'With a name: that skill\'s SKILL.md, whose instructions apply when its task is at hand.'),
        'annotations': {'readOnlyHint': True, 'openWorldHint': False},
        'inputSchema': {'type': 'object', 'properties': {'name': {'type': 'string'}}, 'required': []},
    }]


class Invalid(Exception):
    """A request the server answers with a JSON-RPC error of its own."""

    def __init__(self, code, message):
        super().__init__(message)
        self.code = code


def answer(id_, result):
    return {'jsonrpc': '2.0', 'id': id_, 'result': result}


def failure(id_, code, message):
    return {'jsonrpc': '2.0', 'id': id_, 'error': {'code': code, 'message': message}}


def params_of(msg):
    params = msg.get('params')
    if params is None:
        return {}
    if not isinstance(params, dict):
        raise Invalid(-32602, 'params must be an object')
    return params


def respond(root, msg):
    """The reply to one request; an invalid one gets its own error."""
    id_ = msg.get('id')
    method = msg.get('method')
    if not isinstance(method, str):
        raise Invalid(-32600, 'invalid request')
    params = params_of(msg)
    if method == 'initialize':
        version = params.get('protocolVersion', '2025-06-18')
        return answer(id_, {'protocolVersion': version if isinstance(version, str) else '2025-06-18',
                            'capabilities': {'tools': {}},
                            'serverInfo': {'name': 'shared_skills', 'version': '1'}})
    if method == 'tools/list':
        return answer(id_, {'tools': tools()})
    if method == 'tools/call':
        args = params.get('arguments')
        if args is None:
            args = {}
        if not isinstance(args, dict):
            raise Invalid(-32602, 'arguments must be an object')
        try:
            if params.get('name') != TOOL:
                raise ValueError('unknown tool')
            text, error = call(root, args), False
        except (OSError, ValueError, UnicodeDecodeError) as e:
            text, error = str(e) if isinstance(e, ValueError) else type(e).__name__, True
        return answer(id_, {'content': [{'type': 'text', 'text': text}], 'isError': error})
    if method == 'ping':
        return answer(id_, {})
    raise Invalid(-32601, 'method not found')


def main():
    p = argparse.ArgumentParser()
    p.add_argument('--skills', required=True)
    root = p.parse_args().skills
    for line in sys.stdin:
        if not line.strip():
            continue
        try:
            msg = json.loads(line)
        except ValueError:
            reply = failure(None, -32700, 'parse error')
        else:
            if not isinstance(msg, dict):
                reply = failure(None, -32600, 'invalid request')
            elif msg.get('id') is None:
                continue  # a notification takes no reply
            else:
                try:
                    reply = respond(root, msg)
                except Invalid as e:
                    reply = failure(msg.get('id'), e.code, str(e))
                except Exception:  # noqa: BLE001 - one bad request must not end the server
                    reply = failure(msg.get('id'), -32603, 'internal error')
        sys.stdout.write(json.dumps(reply, ensure_ascii=False) + '\n')
        sys.stdout.flush()


if __name__ == '__main__':
    main()
