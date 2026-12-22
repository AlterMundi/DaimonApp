#!/usr/bin/env python3
"""DMK for a new-core topic, with the body of the harness that serves it.

A DMK recall binding (`hmk.deep-recall.binding/v1`) names one being, one body
and the being's pools; DMK's reader answers with that body as the author of
the reading. Each harness is its own body of the being (`codex:itaca:compaii`,
`antigravity:itaca:compaii`, ...), so a topic's MCP list must name the binding
of its own harness: copying another harness's `dmk` entry reads as that body.

  topic_dmk.py bind --from BINDING --harness HARNESS --out FILE
      Issues the binding of HARNESS's body from an existing binding of the
      same being: the same being and pools, body `HARNESS:<rest of its body>`.
      FILE is new, private (0600), or already holds exactly that binding.

  topic_dmk.py select --list MCP_SERVERS --harness HARNESS --binding FILE
                      [--name dmk] [--being-name NAME] [--backup SUFFIX]
      Points the list's DMK server NAME at FILE for HARNESS only: `harnesses`
      and `custody` (kind dmk_recall, being and body read from FILE). The
      server must already be in the list (its command is the owner's choice).
      A curation server already in the list moves with it, in the same write:
      it gets the same harness and custody, and the pool it writes must be in
      FILE (named with `--pool` when FILE has several). A writer labelled with
      `--being-name` names the being it was configured for: a FILE of another
      being (`being_ref`) is refused unless `--being-name NAME` names the new
      being's owner name in the same call, which relabels the writer.
      Otherwise nothing is changed.

  topic_dmk.py curate --list MCP_SERVERS --script RELEASE/scripts/dmk_curate_mcp.py
                      [--pool NAME] [--being-name NAME] [--name dmk_curate] [--backup SUFFIX]
      Adds the curation server (`dmk_curate_mcp.py`, the write route) beside
      the list's `dmk` reader, already selected: the reader's DMK environment
      and interpreter, its runtime's `memoryctl.py`, and the same harness and
      custody, so it writes as the same body. A binding with several pools
      needs `--pool`, the one pool written. `--being-name` (the owner's name
      of the being, `compaii`) makes every record's `source_instance` the
      body label `NAME.<harness>@<host>` (`compaii.codex@itaca`), derived
      from the custody's body each time the server starts, so it follows a
      later `select`. Run `select` first.

DMK's MCP reader has no write tool and a binding has no mode that would give
one; writing is the curation server's, under the same binding.
"""
import argparse
import json
import os
import re
import stat
import sys

SCHEMA = 'hmk.deep-recall.binding/v1'
HARNESSES = ('claude', 'codex', 'goose', 'antigravity', 'muse')
LIMIT = 64 * 1024


def private_json(path):
    """A regular file of this user, mode 0600, read without following a link."""
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW)
    with os.fdopen(fd, 'rb') as f:
        info = os.fstat(f.fileno())
        if not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
            raise ValueError(f'{path}: not a private file of this user (mode 0600)')
        data = f.read(LIMIT + 1)
    if len(data) > LIMIT:
        raise ValueError(f'{path}: larger than {LIMIT} bytes')
    return json.loads(data)


def binding_of(value, path):
    if (not isinstance(value, dict) or value.get('schema') != SCHEMA
            or not all(isinstance(value.get(k), str) and value[k] for k in ('being_ref', 'body_ref'))
            or not isinstance(value.get('pools'), list) or not 1 <= len(value['pools']) <= 8):
        raise ValueError(f'{path}: not a {SCHEMA} binding')
    return value


def body_for(body_ref, harness):
    """The body of `harness` beside `body_ref` (`antigravity:itaca:compaii`
    -> `codex:itaca:compaii`)."""
    head, sep, rest = body_ref.partition(':')
    if not sep or head not in HARNESSES or not rest:
        raise ValueError(f'the body {body_ref!r} does not start with a harness ({", ".join(HARNESSES)})')
    return f'{harness}:{rest}'


def harness_of(body_ref):
    head = body_ref.partition(':')[0]
    return head if head in HARNESSES else None


def write_private(path, text, replace):
    tmp = f'{path}.{os.getpid()}.tmp'
    fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    try:
        with os.fdopen(fd, 'w') as f:
            f.write(text)
            f.flush()
            os.fsync(f.fileno())
        if replace:
            os.replace(tmp, path)
        else:
            os.link(tmp, path)  # fails if it exists: never overwrite a binding
            os.unlink(tmp)
    except BaseException:
        if os.path.exists(tmp):
            os.unlink(tmp)
        raise


def bind(args):
    source = binding_of(private_json(args.source), args.source)
    issued = {**source, 'body_ref': body_for(source['body_ref'], args.harness)}
    text = json.dumps(issued, sort_keys=True)
    if os.path.lexists(args.out):
        if private_json(args.out) != issued:
            raise ValueError(f'{args.out} exists with another binding; it is not replaced')
        print(f'{args.out}: already the binding of {issued["body_ref"]}')
        return
    write_private(args.out, text, replace=False)
    print(f'{args.out}: binding of {issued["body_ref"]} (being {issued["being_ref"]})')


CURATOR = 'dmk_curate_mcp.py'
BEING_NAME = re.compile(r'[a-z0-9][a-z0-9-]{0,30}')


def being_name_arg(server):
    words = server.get('args') or []
    for i, w in enumerate(words):
        if w == '--being-name' and i + 1 < len(words):
            return i + 1
    return None


def pool_names(binding):
    return [p.get('name') for p in binding['pools'] if isinstance(p, dict)]


def written_pool(binding, pool, where):
    """The one pool a curation server writes with this binding, or why not."""
    names = pool_names(binding)
    if pool is None:
        if len(names) != 1:
            raise ValueError(f'{where}: the binding has {len(names)} pools; name the one to write with --pool')
        return None
    if names.count(pool) != 1:
        raise ValueError(f'{where}: the binding has no single pool named {pool!r}')
    return pool


def pool_arg(server):
    words = server.get('args') or []
    for i, w in enumerate(words):
        if w == '--pool' and i + 1 < len(words):
            return words[i + 1]
        if w.startswith('--pool='):
            return w.partition('=')[2]
    return None


def curators(servers, reader):
    return [s for s in servers if isinstance(s, dict) and s is not reader
            and (s.get('custody') or {}).get('kind') == 'dmk_recall'
            and any(isinstance(w, str) and w.endswith(CURATOR) for w in s.get('args') or [])]


def select(args):
    if not os.path.isabs(args.binding):
        raise ValueError('--binding must be an absolute path')
    binding = binding_of(private_json(args.binding), args.binding)
    if harness_of(binding['body_ref']) != args.harness:
        raise ValueError(f'{args.binding} names the body {binding["body_ref"]!r}, not one of {args.harness}')
    listing = private_json(args.list)
    servers = listing.get('servers') if isinstance(listing, dict) else None
    found = [s for s in servers or [] if isinstance(s, dict) and s.get('name') == args.name]
    if len(found) != 1:
        raise ValueError(f'{args.list}: no single server named {args.name!r}; add its command first')
    server = found[0]
    if any(a == '--binding' or a.startswith('--binding=') for a in server.get('args', [])):
        raise ValueError(f'{args.list}: {args.name} gives --binding in args; custody sets it')
    custody = {'kind': 'dmk_recall', 'binding': args.binding,
               'being_ref': binding['being_ref'], 'body_ref': binding['body_ref']}
    writers = curators(servers, server)
    if args.being_name is not None and not BEING_NAME.fullmatch(args.being_name):
        raise ValueError('--being-name must match ^[a-z0-9][a-z0-9-]{0,30}$')
    relabel = []
    for writer in writers:  # every check before any change
        written_pool(binding, pool_arg(writer), f'{args.list}: {writer.get("name")}')
        at = being_name_arg(writer)
        previous = (writer.get('custody') or {}).get('being_ref')
        if at is None:
            continue
        if args.being_name is not None:
            relabel.append((writer, at))
        elif previous != binding['being_ref']:
            raise ValueError(f'{args.list}: {writer.get("name")} is labelled for being '
                             f'{writer["args"][at]!r} ({previous}); {args.binding} is another being '
                             f'({binding["being_ref"]}). Give --being-name for the new being, or remove the writer')
    moved = [server, *writers]
    if (all(s.get('harnesses') == [args.harness] and s.get('custody') == custody for s in moved)
            and all(w['args'][at] == args.being_name for w, at in relabel)):
        print(f'{args.list}: {args.name} already reads as {binding["body_ref"]}')
        return
    if args.backup:
        with open(args.list, 'rb') as f:
            write_private(f'{args.list}{args.backup}', f.read().decode(), replace=False)
    for s in moved:
        s['harnesses'] = [args.harness]
        s['custody'] = dict(custody)
    for writer, at in relabel:
        writer['args'][at] = args.being_name
    write_private(args.list, json.dumps(listing, indent=1) + '\n', replace=True)
    print(f'{args.list}: {args.name} reads as {binding["body_ref"]} for {args.harness}'
          + ''.join(f'; {w.get("name")} writes as it' for w in writers))


def curate(args):
    if not os.path.isabs(args.script):
        raise ValueError('--script must be an absolute path')
    listing = private_json(args.list)
    servers = listing.get('servers') if isinstance(listing, dict) else None
    readers = [s for s in servers or [] if isinstance(s, dict) and s.get('name') == 'dmk']
    if len(readers) != 1:
        raise ValueError(f'{args.list}: no single dmk reader; add it and run select first')
    reader = readers[0]
    custody = reader.get('custody') or {}
    harnesses = reader.get('harnesses') or []
    if (custody.get('kind') != 'dmk_recall' or len(harnesses) != 1
            or harness_of(custody.get('body_ref', '')) != harnesses[0]):
        raise ValueError(f'{args.list}: the dmk reader is not selected for one harness; run select first')
    words = reader.get('args') or []
    head = []
    for w in words:
        if not re.match(r'^[A-Za-z_][A-Za-z0-9_]*=', w):
            break
        head.append(w)
    rest = words[len(head):]
    if reader.get('command') != '/usr/bin/env' or len(rest) != 2 or not rest[1].endswith('_mcp.py'):
        raise ValueError(f'{args.list}: the dmk reader is not `/usr/bin/env [VAR=...] PYTHON .../dmk_mcp.py`')
    python, mcp = rest
    path = custody.get('binding')
    if not isinstance(path, str) or not os.path.isabs(path):
        raise ValueError(f'{args.list}: the dmk reader names no absolute binding; run select first')
    binding = binding_of(private_json(path), path)
    if (binding['being_ref'], binding['body_ref']) != (custody.get('being_ref'), custody.get('body_ref')):
        raise ValueError(f'{args.list}: the dmk reader\'s custody does not match {path}; run select again')
    pool = written_pool(binding, args.pool, path)
    if args.being_name is not None and not BEING_NAME.fullmatch(args.being_name):
        raise ValueError('--being-name must match ^[a-z0-9][a-z0-9-]{0,30}$')
    memoryctl = os.path.join(os.path.dirname(mcp), 'memoryctl.py')
    server = {'name': args.name, 'command': '/usr/bin/env',
              'args': [*head, python, '-B', args.script, '--memoryctl', memoryctl,
                       *(['--pool', pool] if pool is not None else []),
                       *(['--being-name', args.being_name] if args.being_name is not None else [])],
              'harnesses': list(harnesses), 'custody': dict(custody)}
    others = [s for s in servers if isinstance(s, dict) and s.get('name') == args.name]
    if [s for s in curators(servers, reader) if s not in others]:
        raise ValueError(f'{args.list}: another curation server is there; it is not replaced')
    if others == [server]:
        print(f'{args.list}: {args.name} already writes as {custody["body_ref"]}')
        return
    if others:
        raise ValueError(f'{args.list}: another {args.name} server is there; it is not replaced')
    if args.backup:
        with open(args.list, 'rb') as f:
            write_private(f'{args.list}{args.backup}', f.read().decode(), replace=False)
    servers.insert(servers.index(reader) + 1, server)
    write_private(args.list, json.dumps(listing, indent=1) + '\n', replace=True)
    print(f'{args.list}: {args.name} writes as {custody["body_ref"]} for {harnesses[0]}')


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest='command', required=True)
    b = sub.add_parser('bind', help="issue a harness body's binding from the being's existing one")
    b.add_argument('--from', dest='source', required=True)
    b.add_argument('--harness', required=True, choices=HARNESSES)
    b.add_argument('--out', required=True)
    s = sub.add_parser('select', help="point a topic's DMK server at its harness's binding")
    s.add_argument('--list', required=True)
    s.add_argument('--harness', required=True, choices=HARNESSES)
    s.add_argument('--binding', required=True)
    s.add_argument('--name', default='dmk')
    s.add_argument('--being-name', help='relabel a labelled curation writer for the binding\'s being')
    s.add_argument('--backup', help='keep the list as LIST+SUFFIX before changing it')
    c = sub.add_parser('curate', help="add the curation server beside the topic's selected DMK reader")
    c.add_argument('--list', required=True)
    c.add_argument('--script', required=True)
    c.add_argument('--pool', help="the binding's one pool to write (required when it has several)")
    c.add_argument('--being-name', help="the owner's name of the being; records carry the body label NAME.<harness>@<host>")
    c.add_argument('--name', default='dmk_curate')
    c.add_argument('--backup', help='keep the list as LIST+SUFFIX before changing it')
    args = parser.parse_args(argv)
    try:
        {'bind': bind, 'select': select, 'curate': curate}[args.command](args)
    except (OSError, ValueError) as e:
        print(f'topic_dmk: {e}', file=sys.stderr)
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())
