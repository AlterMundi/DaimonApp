#!/usr/bin/env python3
"""DMK curation as an MCP server over standard input and output: the
authorized write route of a new-core topic, for every harness.

  dmk_curate_mcp.py --memoryctl RUNTIME/scripts/memoryctl.py --binding FILE [--pool NAME]
                    --labels REGISTRY

The binding is the topic's DMK recall binding (`hmk.deep-recall.binding/v1` or `dmk.`,
the kit's `dmk_recall` custody adds `--binding`): the same being, body and pool
the reader uses. Every write goes through DMK's own `memoryctl.py` (its
revisions, history, secret scan and projection guards) on that pool, and
carries the body's label as `source_instance`: the record says which body of
the being wrote it, whatever the model asks.

The label follows one invariant (shared with the DMK session harvest):
`<being>.<harness>@<host>`, where `being` is the owner labels registry's name
(`dm.labels.registry/v1`, daimon-matrix `docs/embodiment-labels.md`) for the
binding's own `being_ref`, and harness and host are the binding's `body_ref`
(`<harness>:<host>:<name>`): the body running this server. All of it is read
from the binding of the pool written, each time the server starts; nothing on
the command line names the being. A being the registry does not name, or a
registry that is not the owner's private file, starts no server. The answer
reports the label and the `body_ref`.

Two tools, both writes and neither destructive:

- `dmk_remember` adds a record to `identity`, `library` or `episodes` with
  `memoryctl add-text --create-only`: DMK checks the title and inserts the
  record in one writer transaction, so a title already on the shelf (one a
  concurrent caller has just committed included) is a conflict that leaves
  that record untouched. Correct that record instead.
- `dmk_correct` revises one record with `memoryctl update --record-uid UID
  --if-revision N`: DMK resolves the immutable `record_uid` (as `dmk_recall`
  returns it) and compares it with the `expected_revision` read, both under
  its writer lock, so a record removed meanwhile (whose integer row another
  record may reuse) is a conflict and nothing changes. DMK keeps the earlier
  revision in its history and refuses Matrix projections.

Both answers report the `record_uid` and revision DMK committed, from the
write's own receipt. A DMK runtime without those two commands (v3.13.0 and
earlier) gets no write: every call is refused before DMK is run.

There is no delete, link, file import, embedding or maintenance command, and
no path or database reaches the model. The server runs where the harness
starts its MCP servers, outside the harness's command sandbox.
"""
import argparse
import contextlib
import json
import os
import pathlib
import re
import sqlite3
import stat
import subprocess
import sys

SCHEMAS = ('hmk.deep-recall.binding/v1', 'dmk.deep-recall.binding/v1')  # DMK v3's and v4's
SHELVES = ('identity', 'library', 'episodes')
TYPES = ('episodic', 'semantic', 'procedural')
PLACE = ('place', 'country', 'timezone')
MODES = ('observed', 'reported', 'inferred', 'generated')
VERSION = 'daimonapp-dmk-curate-mcp/1'
MAX_TEXT = 32 * 1024
MAX_TITLE = 200
MAX_TAGS = 16
TIMEOUT = 120
UID = re.compile(r'^[A-Za-z0-9:_-]{1,128}$')
BEING_NAME = re.compile(r'[a-z0-9][a-z0-9-]{0,30}')
LABELS_SCHEMA = 'dm.labels.registry/v1'
LABEL_PART = re.compile(r'[a-z0-9][a-z0-9-]{0,62}')
TAG = re.compile(r'^[^,\s][^,]{0,63}$')


def private_file(path, what, limit=64 * 1024):
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW)
    with os.fdopen(fd, 'rb') as f:
        info = os.fstat(f.fileno())
        if not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o022:
            raise ValueError(f'{what} must be a regular file of this user, not writable by others')
        return json.loads(f.read(limit))


BEING_REF = re.compile(r'dm:being:v1:[A-Za-z0-9_-]{43}')
DISCRIMINATOR = re.compile(r'[a-z0-9]{2,8}')
EMBODIMENT_ID = re.compile(r'embodiment:[A-Za-z0-9:._-]{1,180}')
OVERRIDE_FIELDS = frozenset({'discriminator', 'harness', 'host'})
DISPLAY_NAME = re.compile(r'(?=.*\S)[^\x00-\x1f\x7f-\x9f\u2028\u2029]{1,40}')  # what else it may be, daimon-matrix says


def validate_registry(value):
    """daimon-matrix `labels.validate_registry`, mirrored rule for rule (rule 7.2) but for what
    a chosen name may be (DISPLAY_NAME): exactly the
    keys schema, beings and overrides, and display_names where a being chose one (it is shown,
    and never signs); valid being refs and names, no shared name; overrides keyed by embodiment
    ID with only discriminator, harness and host. Patterns match whole strings (a trailing
    newline is refused)."""
    if not isinstance(value, dict) or set(value) - {'display_names'} != {'beings', 'overrides', 'schema'} \
            or value['schema'] != LABELS_SCHEMA:
        raise ValueError('labels_registry_invalid')
    beings, overrides = value['beings'], value['overrides']
    if not isinstance(beings, dict) or not isinstance(overrides, dict):
        raise ValueError('labels_registry_invalid')
    for ref, name in beings.items():
        if not BEING_REF.fullmatch(ref) or not isinstance(name, str) or not BEING_NAME.fullmatch(name):
            raise ValueError('labels_registry_invalid')
    if len(set(beings.values())) != len(beings):
        raise ValueError('labels_being_name_duplicated')
    for key, row in overrides.items():
        if not EMBODIMENT_ID.fullmatch(key) or not isinstance(row, dict) or not row or set(row) - OVERRIDE_FIELDS:
            raise ValueError('labels_registry_invalid')
        for field, text in row.items():
            pattern = DISCRIMINATOR if field == 'discriminator' else LABEL_PART
            if not isinstance(text, str) or not pattern.fullmatch(text):
                raise ValueError('labels_registry_invalid')
    shown = value.get('display_names', {})
    if not isinstance(shown, dict):
        raise ValueError('labels_registry_invalid')
    for ref, name in shown.items():
        if ref not in beings or not isinstance(name, str) or not DISPLAY_NAME.fullmatch(name):
            raise ValueError('labels_registry_invalid')
    for ref, name in shown.items():
        if name.casefold() in {n.casefold() for of in (beings, shown) for r, n in of.items() if r != ref}:
            raise ValueError('labels_display_name_duplicated')
    return value


def registry_name(path, being_ref):
    """The owner's name for `being_ref` in the labels registry, or why there is none.

    A binding names a body (`body_ref`), not an embodiment ID, so an owner override
    (keyed by embodiment ID) cannot be matched to it: while the registry holds any
    override, no label is derived here rather than one that may differ from the owner's."""
    value = validate_registry(private_file(path, 'the labels registry'))
    if value['overrides']:
        raise ValueError('labels_override_unresolved: the registry has embodiment overrides and a binding '
                         'names no embodiment; no label is derived')
    name = value['beings'].get(being_ref)
    if name is None:
        raise ValueError(f'labels_being_name_missing: the registry names no being for {being_ref}')
    return name


def label_of(body_ref, being_name):
    """`<being>.<harness>@<host>`: harness and host from `<kind>:<host>:<name>`."""
    parts = body_ref.split(':')
    if len(parts) != 3 or not all(LABEL_PART.fullmatch(p) for p in parts[:2]) or not parts[2]:
        raise ValueError('a labelled body needs a body_ref of the form <harness>:<host>:<name>')
    label = f'{being_name}.{parts[0]}@{parts[1]}'
    if len(label.encode()) > 128:
        raise ValueError('the body label exceeds 128 bytes')
    return label


class Options(argparse.ArgumentParser):
    def error(self, message):
        raise ValueError(message)


def options():
    """The server's options. topic_dmk.py reads a configured server's words with this same
    parser, so both read `--pool X` and `--pool=X` alike and refuse anything else."""
    p = Options(prog='dmk_curate_mcp.py', allow_abbrev=False)
    p.add_argument('--memoryctl', required=True)
    p.add_argument('--binding', required=True)
    p.add_argument('--pool', default='')
    p.add_argument('--labels', required=True,
                   help="the owner's labels registry (dm.labels.registry/v1): names the binding's being")
    return p


def load_binding(path, pool_name, labels):
    """The binding as DMK's reader checks it, the one pool written, and its body's label."""
    value = private_file(path, 'binding')
    if (not isinstance(value, dict) or value.get('schema') not in SCHEMAS
            or not all(isinstance(value.get(k), str) and value[k] for k in ('being_ref', 'body_ref'))
            or not isinstance(value.get('pools'), list) or not 1 <= len(value['pools']) <= 8):
        raise ValueError('explicit versioned being/body/pool binding required')
    pools = [p for p in value['pools'] if isinstance(p, dict)]
    if pool_name:
        pools = [p for p in pools if p.get('name') == pool_name]
    if len(pools) != 1:
        raise ValueError('name the one pool to write (--pool) when the binding has several')
    database = pools[0].get('database')
    if not isinstance(database, str) or not os.path.isabs(database):
        raise ValueError('the pool needs an absolute database path')
    body = value['body_ref']
    return {'being_ref': value['being_ref'], 'body_ref': body,
            'source_instance': label_of(body, registry_name(labels, value['being_ref'])),
            'pool': pools[0].get('name'), 'database': database}


def text(args, key, required=False, limit=MAX_TEXT):
    value = args.get(key)
    if value is None:
        if required:
            raise ValueError(f'{key} is required')
        return None
    if not isinstance(value, str) or not value.strip() or '\0' in value:
        raise ValueError(f'{key} must be non-empty text')
    if len(value.encode()) > limit:
        raise ValueError(f'{key} exceeds {limit} bytes')
    return value


def integer(args, key, minimum=None):
    value = args.get(key)
    if value is None:
        return None
    if type(value) is not int or (minimum is not None and value < minimum):
        raise ValueError(f'{key} must be an integer' + (f' >= {minimum}' if minimum is not None else ''))
    return value


def choice(args, key, options):
    value = args.get(key)
    if value is not None and value not in options:
        raise ValueError(f'{key} must be one of {", ".join(options)}')
    return value


def tags_of(args):
    value = args.get('tags')
    if value is None:
        return None
    if (not isinstance(value, list) or len(value) > MAX_TAGS
            or not all(isinstance(t, str) and TAG.match(t) for t in value)):
        raise ValueError(f'tags must be at most {MAX_TAGS} short labels without commas')
    return ','.join(value)


def metadata(binding, args, kept=None):
    """Attributed source metadata: the body is the binding's, never the model's.
    A correction keeps the record's other provenance unless it changes it."""
    meta = {**(kept or {}), 'source_instance': binding['source_instance'], 'source_version': VERSION}
    for key in ('subject', 'date_precision', 'correction_of'):
        value = text(args, key, limit=512)
        if value is not None:
            meta[key] = value
    mode = choice(args, 'mode', MODES)
    if mode:
        meta['mode'] = mode
    reported = integer(args, 'reported_at', 0)
    if reported is not None:
        meta['reported_at'] = reported
    evidence = args.get('evidence')
    if evidence is not None:
        if (not isinstance(evidence, list) or len(evidence) > 16
                or not all(isinstance(e, str) and 0 < len(e) <= 512 for e in evidence)):
            raise ValueError('evidence must be at most 16 attributed references')
        meta['evidence'] = evidence
    return json.dumps(meta, ensure_ascii=False)


def common(args, argv):
    """Options both tools share, appended to memoryctl's command line."""
    for key, flag in (('summary', '--summary'), ('actor', '--actor')):
        value = text(args, key, limit=4096 if key == 'summary' else 256)
        if value is not None:
            argv += [flag, value]
    tags = tags_of(args)
    if tags is not None:
        argv += ['--tags', tags]
    importance = args.get('importance')
    if importance is not None:
        if type(importance) not in (int, float) or not 0 <= importance <= 1:
            raise ValueError('importance must be between 0 and 1')
        argv += ['--importance', str(float(importance))]
    kind = choice(args, 'type', TYPES)
    if kind:
        argv += ['--type', kind]
    event = integer(args, 'event_ts', 0)
    if event is not None:
        argv += ['--event-ts', str(event)]
    place = args.get('place')
    if place is not None:  # DMK checks what it says, and its time zone
        if not isinstance(place, dict) or set(place) - set(PLACE) or 'place' not in place:
            raise ValueError(f'place is an object with {", ".join(PLACE)}; its own place is needed')
        argv += ['--location-json', json.dumps(place, ensure_ascii=False)]
    return argv


REQUIRED = (('add-text', '--create-only'), ('update', '--record-uid'))
CONFLICT = 'native record conflict'


def readonly(database):
    con = sqlite3.connect(pathlib.Path(database).as_uri() + '?mode=ro', uri=True, timeout=10)
    con.row_factory = sqlite3.Row
    return con


def record(database, where, value):
    with contextlib.closing(readonly(database)) as con:
        row = con.execute(f'SELECT c.id, c.record_uid, c.revision, c.title, c.source_metadata_json, c.embed_disabled, c.embed_disable_reason, s.name AS shelf FROM chapters c '
                          f'JOIN books b ON b.id = c.book_id JOIN shelves s ON s.id = b.shelf_id WHERE {where}',
                          value).fetchall()
    return [dict(r) for r in row]


class Curator:
    def __init__(self, memoryctl, binding):
        self.memoryctl = memoryctl
        self.binding = binding
        self.capable = None
        self.places = True

    def env(self):
        # `memoryctl.py` is whichever `current` selects: DMK v3 reads the first name, v4 the second.
        return {**os.environ, 'HMK_DB_PATH': self.binding['database'], 'DMK_DB_PATH': self.binding['database']}

    def require_native_conditions(self):
        """The runtime's memoryctl must offer create-if-absent and the
        UID-conditional update; without them no write is attempted."""
        if self.capable is None:
            missing = []
            for command, flag in REQUIRED:
                done = subprocess.run([sys.executable, '-B', self.memoryctl, command, '--help'], env=self.env(),
                                      stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=TIMEOUT)
                if done.returncode != 0 or flag not in done.stdout:
                    missing.append(f'{command} {flag}')
                self.places = self.places and '--location-json' in done.stdout
            self.capable = not missing
            self.missing = missing
        if not self.capable:
            raise ValueError('this DMK runtime cannot write safely through dmk_curate: its memoryctl lacks '
                             + ' and '.join(self.missing) + ' (DMK after v3.13.0, daimon-memory-kit#136); nothing was written')

    def run(self, argv):
        self.require_native_conditions()
        if '--location-json' in argv and not self.places:
            raise ValueError('this DMK runtime cannot keep a place (it needs v3.36.0): nothing was written; '
                             'say the place in the text and leave `place` out')
        done = subprocess.run([sys.executable, '-B', self.memoryctl, *argv], env=self.env(), stdin=subprocess.DEVNULL,
                              capture_output=True, text=True, timeout=TIMEOUT)
        if done.returncode != 0:
            lines = [ln for ln in (done.stderr or done.stdout).strip().splitlines() if ln.strip()]
            reason = lines[-1] if lines else f'exit {done.returncode}'
            if CONFLICT in reason or 'revision conflict' in reason:
                raise ValueError(f'conflict, nothing written: {reason[:500]}')
            raise ValueError(f'DMK refused the write: {reason[:500]}')
        try:
            receipt = json.loads(done.stdout)
        except ValueError:
            receipt = None
        if (not isinstance(receipt, dict) or receipt.get('ok') is not True
                or not isinstance(receipt.get('record_uid'), str) or type(receipt.get('revision')) is not int):
            raise ValueError('DMK gave no committed record_uid and revision; check the record with dmk_recall')
        return receipt

    def answer(self, receipt, shelf, **extra):
        return json.dumps({'ok': True, 'pool': self.binding['pool'], 'body_ref': self.binding['body_ref'],
                           'source_instance': self.binding['source_instance'],
                           'record_uid': receipt['record_uid'], 'revision': receipt['revision'], 'shelf': shelf,
                           'title': receipt.get('title'), **extra,
                           **({'embedding': f"disabled by DMK: {receipt.get('embed_disable_reason') or 'unknown'}"}
                              if receipt.get('embed_disabled') else {}),
                           'note': 'Lexical search finds it now; semantic vectors follow the configured '
                                   'embedding refresh.'}, ensure_ascii=False)

    def remember(self, args):
        self.require_native_conditions()
        shelf = choice(args, 'shelf', SHELVES)
        if shelf is None:
            raise ValueError(f'shelf is required: one of {", ".join(SHELVES)}')
        title = text(args, 'title', required=True, limit=MAX_TITLE)
        raw = text(args, 'text', required=True)
        argv = ['add-text', '--create-only', '--shelf', shelf, '--title', title, '--raw', raw]
        argv = common(args, argv) + ['--metadata-json', metadata(self.binding, args)]
        try:
            receipt = self.run(argv)
        except ValueError as e:
            if CONFLICT in str(e):
                raise ValueError('a record with this title is already on the shelf (nothing written): read it with '
                                 'dmk_recall and use dmk_correct at the revision read, or choose a distinct title') from e
            raise
        return self.answer({**receipt, 'title': receipt.get('title', title)}, shelf, action='added')

    def correct(self, args):
        self.require_native_conditions()
        uid = args.get('record_uid')
        if not isinstance(uid, str) or not UID.match(uid):
            raise ValueError('record_uid is required, as dmk_recall returns it')
        expected = integer(args, 'expected_revision', 1)
        if expected is None:
            raise ValueError('expected_revision is required: the revision you read')
        # Read only for the provenance a correction keeps; DMK itself resolves the
        # UID and compares it with the revision inside its write transaction.
        rows = record(self.binding['database'], 'c.record_uid = ?', (uid,))
        if len(rows) != 1:
            raise ValueError('no single record with this record_uid in the bound pool')
        if rows[0]['revision'] != expected:
            raise ValueError(f'revision conflict, nothing written: the record is at revision {rows[0]["revision"]}, '
                             f'not {expected}; read it again with dmk_recall')
        argv = ['update', '--record-uid', uid, '--if-revision', str(expected)]
        for key, flag in (('text', '--raw'), ('title', '--title')):
            value = text(args, key, limit=MAX_TITLE if key == 'title' else MAX_TEXT)
            if value is not None:
                argv += [flag, value]
        argv = common(args, argv)
        if len(argv) == 5:
            raise ValueError('nothing to correct: give text, title, summary, tags, importance, type, actor, event_ts or place')
        try:
            kept = json.loads(rows[0]['source_metadata_json'] or '{}')
        except ValueError:
            kept = {}
        argv += ['--metadata-json', metadata(self.binding, args, kept if isinstance(kept, dict) else {})]
        receipt = self.run(argv)
        if receipt['record_uid'] != uid:
            raise ValueError('DMK answered for another record; check it with dmk_recall')
        if receipt.get('noop'):
            return self.answer(receipt, rows[0]['shelf'], action='unchanged', previous_revision=expected)
        return self.answer(receipt, rows[0]['shelf'], action='corrected', previous_revision=expected)


PROVENANCE = {
    'subject': {'type': 'string', 'description': 'Who or what the memory is about.'},
    'mode': {'type': 'string', 'enum': list(MODES),
             'description': 'observed, reported (by a human or source), inferred or generated.'},
    'reported_at': {'type': 'integer', 'description': 'When it was reported (Unix seconds), if known.'},
    'date_precision': {'type': 'string', 'description': 'Precision of event_ts as stated: minute, day, month, year... '
                                                        'With day, its hour means nothing.'},
    'evidence': {'type': 'array', 'items': {'type': 'string'},
                 'description': 'Attributed references (message, document, commit) supporting it.'},
    'correction_of': {'type': 'string', 'description': 'The record_uid of an earlier belief this corrects; '
                                                       'that record stays.'},
}
FIELDS = {
    'summary': {'type': 'string', 'description': 'Self-contained recall text (stored as the summary).'},
    'tags': {'type': 'array', 'items': {'type': 'string'}, 'description': 'The actual subject/project labels.'},
    'importance': {'type': 'number', 'minimum': 0, 'maximum': 1},
    'type': {'type': 'string', 'enum': list(TYPES)},
    'event_ts': {'type': 'integer', 'description': 'When the event happened (Unix seconds), only if known: the time of the '
                                                   'fact, not of when it was told (reported_at). Its day and hour are those of '
                                                   'where the person was. If only the day is known, noon of that day there and '
                                                   'date_precision day; never midnight in UTC, which is the day before in America.'},
    'place': {'type': 'object', 'required': ['place'], 'additionalProperties': False,
              'description': 'Where it happened, when the person was not at home: travelling, or living somewhere else for a '
                             'time. Only as exact as what is known. Leave it out for what happened at home.',
              'properties': {'place': {'type': 'string', 'description': 'The town or region, as the person names it.'},
                             'country': {'type': 'string'},
                             'timezone': {'type': 'string', 'description': 'Of that place, as Europe/Madrid.'}}},
    'actor': {'type': 'string', 'description': 'Who acted or said it, when that matters.'},
    **PROVENANCE,
}
GUIDE = ('Write durable DMK memory of this being, attributed to this body. Search with dmk_recall first. '
         'Keep biographical memory, one record per real project with its milestones, lasting decisions and '
         'transferable lessons; leave current branch/CI/deploy state and next actions to the project record. '
         'Record the human or source, event and report dates, the place if it was not at home, uncertainty, and human decisions apart from '
         'assistant proposals. No secrets or credentials.')


def tools():
    write = {'readOnlyHint': False, 'destructiveHint': False, 'openWorldHint': False}
    return [
        {'name': 'dmk_remember', 'annotations': {**write, 'idempotentHint': False},
         'description': GUIDE + ' Adds a new record to identity (small lasting collaboration preferences), '
                                'library (durable knowledge and decision rationale) or episodes (shared experience).',
         'inputSchema': {'type': 'object', 'required': ['shelf', 'title', 'text'],
                         'properties': {'shelf': {'type': 'string', 'enum': list(SHELVES)},
                                        'title': {'type': 'string'}, 'text': {'type': 'string'}, **FIELDS}}},
        {'name': 'dmk_correct', 'annotations': {**write, 'idempotentHint': True},
         'description': GUIDE + ' Revises one record found with dmk_recall, at the revision you read; DMK keeps '
                                'the earlier revision in its history. Give only the fields that change.',
         'inputSchema': {'type': 'object', 'required': ['record_uid', 'expected_revision'],
                         'properties': {'record_uid': {'type': 'string'},
                                        'expected_revision': {'type': 'integer', 'minimum': 1},
                                        'title': {'type': 'string'}, 'text': {'type': 'string'}, **FIELDS}}},
    ]


class Invalid(Exception):
    def __init__(self, code, message):
        super().__init__(message)
        self.code = code


def respond(curator, msg):
    method = msg.get('method')
    if not isinstance(method, str):
        raise Invalid(-32600, 'invalid request')
    params = msg.get('params') or {}
    if not isinstance(params, dict):
        raise Invalid(-32602, 'params must be an object')
    if method == 'initialize':
        version = params.get('protocolVersion', '2025-06-18')
        return {'protocolVersion': version if isinstance(version, str) else '2025-06-18',
                'capabilities': {'tools': {}}, 'serverInfo': {'name': 'dmk_curate', 'version': '1'},
                'instructions': GUIDE}
    if method == 'tools/list':
        return {'tools': tools()}
    if method == 'ping':
        return {}
    if method == 'tools/call':
        args = params.get('arguments') or {}
        if not isinstance(args, dict):
            raise Invalid(-32602, 'arguments must be an object')
        handler = {'dmk_remember': curator.remember, 'dmk_correct': curator.correct}.get(params.get('name'))
        try:
            if handler is None:
                raise ValueError('unknown tool')
            out, error = handler(args), False
        except (ValueError, sqlite3.Error, subprocess.TimeoutExpired, OSError) as e:
            out, error = (str(e) if isinstance(e, ValueError) else f'DMK unavailable: {type(e).__name__}'), True
        return {'content': [{'type': 'text', 'text': out}], 'isError': error}
    raise Invalid(-32601, 'method not found')


def main():
    p = options()
    try:
        a = p.parse_args()
    except ValueError as e:
        sys.exit(f'dmk_curate_mcp.py: {e}')
    if not os.path.isabs(a.memoryctl) or not os.path.isfile(a.memoryctl):
        sys.exit('dmk_curate_mcp.py: --memoryctl must be the absolute path of DMK runtime memoryctl.py')
    try:
        binding = load_binding(a.binding, a.pool, a.labels)
    except (OSError, ValueError) as e:
        sys.exit(f'dmk_curate_mcp.py: {e}')
    curator = Curator(a.memoryctl, binding)
    for line in sys.stdin:
        if not line.strip():
            continue
        try:
            msg = json.loads(line)
        except ValueError:
            reply = {'jsonrpc': '2.0', 'id': None, 'error': {'code': -32700, 'message': 'parse error'}}
        else:
            if not isinstance(msg, dict):
                reply = {'jsonrpc': '2.0', 'id': None, 'error': {'code': -32600, 'message': 'invalid request'}}
            elif msg.get('id') is None:
                continue
            else:
                try:
                    reply = {'jsonrpc': '2.0', 'id': msg['id'], 'result': respond(curator, msg)}
                except Invalid as e:
                    reply = {'jsonrpc': '2.0', 'id': msg['id'], 'error': {'code': e.code, 'message': str(e)}}
                except Exception:  # noqa: BLE001 - one bad request must not end the server
                    reply = {'jsonrpc': '2.0', 'id': msg['id'], 'error': {'code': -32603, 'message': 'internal error'}}
        sys.stdout.write(json.dumps(reply, ensure_ascii=False) + '\n')
        sys.stdout.flush()


if __name__ == '__main__':
    main()
