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
                      [--name dmk] [--backup SUFFIX]
      Points the list's DMK server NAME at FILE for HARNESS only: `harnesses`
      and `custody` (kind dmk_recall, being and body read from FILE). The
      server must already be in the list (its command is the owner's choice).

Neither grants writing: DMK's MCP reader has no write tool, and a binding
has no mode that would give one.
"""
import argparse
import json
import os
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
    if server.get('harnesses') == [args.harness] and server.get('custody') == custody:
        print(f'{args.list}: {args.name} already reads as {binding["body_ref"]}')
        return
    if args.backup:
        with open(args.list, 'rb') as f:
            write_private(f'{args.list}{args.backup}', f.read().decode(), replace=False)
    server['harnesses'] = [args.harness]
    server['custody'] = custody
    write_private(args.list, json.dumps(listing, indent=1) + '\n', replace=True)
    print(f'{args.list}: {args.name} reads as {binding["body_ref"]} for {args.harness}')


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
    s.add_argument('--backup', help='keep the list as LIST+SUFFIX before changing it')
    args = parser.parse_args(argv)
    try:
        (bind if args.command == 'bind' else select)(args)
    except (OSError, ValueError) as e:
        print(f'topic_dmk: {e}', file=sys.stderr)
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())
