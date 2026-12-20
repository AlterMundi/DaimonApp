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
            return line.split(':', 1)[1].strip().strip('"')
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


def answer(id_, result):
    return {'jsonrpc': '2.0', 'id': id_, 'result': result}


def main():
    p = argparse.ArgumentParser()
    p.add_argument('--skills', required=True)
    root = p.parse_args().skills
    for line in sys.stdin:
        try:
            msg = json.loads(line)
        except ValueError:
            continue
        id_ = msg.get('id')
        if id_ is None:
            continue
        method = msg.get('method')
        if method == 'initialize':
            reply = answer(id_, {'protocolVersion': (msg.get('params') or {}).get('protocolVersion', '2025-06-18'),
                                 'capabilities': {'tools': {}},
                                 'serverInfo': {'name': 'shared_skills', 'version': '1'}})
        elif method == 'tools/list':
            reply = answer(id_, {'tools': tools()})
        elif method == 'tools/call':
            params = msg.get('params') or {}
            try:
                if params.get('name') != TOOL:
                    raise ValueError('unknown tool')
                text, error = call(root, params.get('arguments') or {}), False
            except (OSError, ValueError, UnicodeDecodeError) as e:
                text, error = str(e) if isinstance(e, ValueError) else type(e).__name__, True
            reply = answer(id_, {'content': [{'type': 'text', 'text': text}], 'isError': error})
        elif method == 'ping':
            reply = answer(id_, {})
        else:
            reply = {'jsonrpc': '2.0', 'id': id_, 'error': {'code': -32601, 'message': 'method not found'}}
        sys.stdout.write(json.dumps(reply, ensure_ascii=False) + '\n')
        sys.stdout.flush()


if __name__ == '__main__':
    main()
