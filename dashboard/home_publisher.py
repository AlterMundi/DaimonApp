"""Scoped Home publisher: a topic's being publishes to its Home through Gateway.

The worker holds only a per-topic publisher grant. This receiving boundary
resolves the topic, the paired human and the being's Home binding, verifies
Home's own actor readback and then forwards one Home DAC action. Home makes the
only access decision (readers) and applies its per-surface `hiddenOn` filters.
The Home bearer stays in this process; it is never returned or logged.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import sqlite3
import sys
import time
import tomllib
from urllib.parse import quote, urlsplit

import httpx

from .companion import authority
from .gateway_local import Refusal  # noqa: F401  (one typed refusal for every Gateway binding)
from .private_state import private_directory, read_json, write_json
from .provider import ProviderUnavailable
from scripts.speech_render import RenderError, directory, sync_directory, lock

GRANT = 'daimon.home-topic-publisher-grant/v1'
CREDENTIAL = 'daimon.home-topic-publisher/v1'
BINDING = 'dm.home-dac-publisher/v1'
SURFACES = ('web', 'holodeck')
ACTIONS = {'publish': 'home.publish', 'set-visibility': 'home.set-visibility'}
LIMIT = 65536


def check(condition, status, reason):
    if not condition:
        raise Refusal(status, reason)


def loopback(base):
    try:
        target = urlsplit(base)
        port = target.port
    except (TypeError, ValueError):
        raise Refusal(503, 'home_binding_unavailable') from None
    check(target.scheme == 'http' and target.hostname in ('127.0.0.1', '::1')
          and port and not target.path.strip('/') and not target.query and not target.username,
          503, 'home_binding_unavailable')
    return base.rstrip('/')


def action_input(name, inputs):
    """Exact Home tool input; Home validates the publication itself."""
    if name == 'read':
        check(inputs == {}, 400, 'invalid_tool_input')
        return None
    check(name in ACTIONS and isinstance(inputs, dict)
          and set(inputs) == {'expectedRevision', 'idempotencyKey', 'args'}, 400, 'invalid_tool_input')
    revision, key, args = inputs['expectedRevision'], inputs['idempotencyKey'], inputs['args']
    check(isinstance(revision, str) and 0 < len(revision) <= 128
          and isinstance(key, str) and re.fullmatch(r'[A-Za-z0-9._:-]{1,128}', key)
          and isinstance(args, dict), 400, 'invalid_tool_input')
    check('topic' not in args, 400, 'topic_provenance_is_server_owned')
    hidden = args.get('hiddenOn', [])
    # A surface filter only hides on a known projection surface. Readers
    # (the grant) stay Home's single DAC decision.
    check(isinstance(hidden, list) and len(set(map(str, hidden))) == len(hidden)
          and all(value in SURFACES for value in hidden), 400, 'invalid_surface_filter')
    return {'expectedRevision': revision, 'idempotencyKey': key, 'args': dict(args)}


class HomePublisher:
    def __init__(self, config, provider, transport=None):
        selected = config.get('home_publisher', {})
        self.config = config
        self.provider = provider
        self.enabled = selected.get('enabled') is True
        self.transport = transport or httpx.HTTPTransport(trust_env=False, retries=0)
        if not self.enabled:
            return
        self.binding_path = Path(selected['binding'])
        self.root = Path(selected['grants_dir'])
        if not self.binding_path.is_absolute() or not self.root.is_absolute():
            raise ValueError('Absolute private Home binding and publisher grant directory required')
        self.root = directory(self.root)

    # Credentials -----------------------------------------------------------
    def owned_topic(self, topic):
        """The topic must still be the paired human's current binding generation."""
        check(isinstance(topic, str) and re.fullmatch('[a-f0-9]{24}', topic), 404, 'unknown_topic')
        try:
            self.provider.assert_binding()
            authorized = self.provider.authorized(self.provider.human)
            rows = self.provider.bindings() if authorized else []
        except (ProviderUnavailable, OSError, sqlite3.Error):
            raise Refusal(503, 'receiving_unavailable') from None
        check(authorized, 403, 'paired_human_unavailable')
        matches = [row for row in rows if self.provider.identity(row) == topic]
        check(len(matches) == 1, 409, 'topic_changed')
        return matches[0]

    def authenticate(self, header, topic):
        check(self.enabled, 404, 'home_publisher_not_configured')
        match = re.fullmatch(r'HomePublisher ([A-Za-z0-9_-]{43})', header or '')
        check(match is not None, 401, 'publisher_credential_required')
        try:
            private_directory(self.root)
            grant = read_json(self.root / (hashlib.sha256(match[1].encode()).hexdigest() + '.json'))
        except (OSError, ValueError):
            grant = None
        now = time.time()
        check(isinstance(grant, dict) and grant.get('schema') == GRANT
              and grant.get('authority') == authority(self.config, self.provider)
              and type(grant.get('human')) is int and grant['human'] == self.provider.human
              # Without an end, which is how it is issued, it stands until `revoke`.
              and ('expires' not in grant or type(grant['expires']) is int and now < grant['expires']),
              401, 'publisher_credential_unavailable')
        # The grant names one topic. Another topic on the same host is refused
        # before any Home request, even for the same being.
        check(secrets.compare_digest(str(grant.get('topic')), topic), 403, 'wrong_topic')
        return self.owned_topic(topic)

    def enroll(self, topic, output, seconds=None, label='Home publisher'):
        check(self.enabled, 404, 'home_publisher_not_configured')
        if (not isinstance(label, str) or not 1 <= len(label) <= 64 or any(ord(c) < 32 for c in label)
                or seconds is not None and (type(seconds) is not int or seconds < 60)):
            raise ValueError('Bounded label required, and a lifetime of a minute or more where one is given')
        output = Path(output)
        if not output.is_absolute() or output.exists() or output.is_symlink():
            raise ValueError('Select a new absolute private publisher credential file')
        self.owned_topic(topic)
        token = secrets.token_urlsafe(32)
        ident = hashlib.sha256(token.encode()).hexdigest()
        ends = {} if seconds is None else {'expires': int(time.time()) + seconds}
        grant = {'schema': GRANT, 'topic': topic, 'label': label, 'human': self.provider.human,
                 'authority': authority(self.config, self.provider), **ends}
        credential = {'schema': CREDENTIAL, 'topic': topic, 'authorization': 'HomePublisher ' + token,
                      'grant_id': ident, **ends}
        record = self.root / (ident + '.json')
        write_json(record, grant)
        try:
            directory(output.parent)
            fd = os.open(output, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
            try:
                with os.fdopen(fd, 'w') as stream:
                    json.dump(credential, stream)
                    stream.flush()
                    os.fsync(stream.fileno())
                sync_directory(output.parent)
            except BaseException:
                output.unlink()
                raise
        except BaseException:
            record.unlink()
            sync_directory(self.root)
            raise
        return {'grant_id': ident, 'topic': topic, **ends}

    def revoke(self, ident):
        if not self.enabled or not re.fullmatch(r'[a-f0-9]{64}', ident):
            raise ValueError('Select an enrolled Home publisher grant')
        with lock(self.root / 'owner-mutation.lock'):
            path = self.root / (ident + '.json')
            if path.exists():
                path.unlink()
            sync_directory(self.root)
            return {'revoked': True}

    def works(self, output, topic):
        """The grant of a credential file that is exactly as it was issued and gives access to this topic."""
        try:
            held = read_json(output)
            self.authenticate(held['authorization'], topic)
            ident = hashlib.sha256(held['authorization'].removeprefix('HomePublisher ').encode()).hexdigest()
            ends = {k: v for k, v in read_json(self.root / (ident + '.json')).items() if k == 'expires'}
            issued = {'schema': CREDENTIAL, 'topic': topic, 'authorization': held['authorization'], 'grant_id': ident, **ends}
            return ident if output.read_text() == json.dumps(issued) and output.lstat().st_nlink == 1 else None
        except (ValueError, KeyError, TypeError, AttributeError, FileNotFoundError):
            return None
        except Refusal as error:
            if error.status not in (401, 403):
                raise
            return None

    def enroll_all(self, chat, outputs):
        """Every topic of the paired human in this chat, a new one too, holds a grant that works, at
        OUTPUTS/THREAD.json, where the kit looks for it. One that works stands as it is. What is issued
        here carries its topic in its label: each pass first removes those that the file does not name,
        so an attempt that was cut, or that fails each time, leaves no more than one behind.
        A topic that fails does not stop the others."""
        check(self.enabled, 404, 'home_publisher_not_configured')
        outputs, made, failed, issued = directory(Path(outputs)), [], {}, {}
        with lock(outputs / 'enroll-all.lock'):
            for record in self.root.glob('*.json'):
                try:
                    issued.setdefault(read_json(record)['label'], set()).add(record.stem)
                except (ValueError, KeyError, TypeError, OSError):
                    continue
            for row in self.provider.bindings():
                thread = row['thread_id']
                if row['chat_id'] != chat or not thread or thread < 0:
                    continue
                output, new, label = outputs / f'{thread}.json', outputs / f'{thread}.json.new', f'every topic {chat}:{thread}'
                try:
                    topic = self.provider.identity(row)
                    stands = self.works(output, topic)
                    for ident in issued.get(label, set()) - {stands}:
                        self.revoke(ident)
                    if not stands:
                        new.unlink(missing_ok=True)
                        self.enroll(topic, new, label=label)
                        os.replace(new, output)
                        sync_directory(outputs)
                        made.append(thread)
                except (Refusal, RenderError, ValueError, OSError) as error:
                    failed[thread] = error.reason if isinstance(error, Refusal) else type(error).__name__
        return {'enrolled': made, 'failed': failed}

    # Home ------------------------------------------------------------------
    def binding(self):
        try:
            value = read_json(self.binding_path)
            if isinstance(value, dict) and set(value) == {'schema', 'base', 'home', 'actor', 'credential_file'}:
                credential = Path(value.pop('credential_file'))
                if not credential.is_absolute():
                    raise ValueError('Home publisher credential file must be absolute')
                native = read_json(credential)
                if not isinstance(native, dict) or set(native) != {'actor', 'token'} or native['actor'] != value['actor']:
                    raise ValueError('Home publisher credential actor does not match its binding')
                value['token'] = native['token']
        except (OSError, TypeError, ValueError):
            value = None
        check(isinstance(value, dict) and set(value) == {'schema', 'base', 'home', 'actor', 'token'}
              and value['schema'] == BINDING and all(isinstance(value[key], str) and value[key]
                                                     for key in ('home', 'actor', 'token')),
              503, 'home_binding_unavailable')
        return {**value, 'base': loopback(value['base'])}

    def http(self, binding, path, body=None):
        content = None if body is None else json.dumps(body, separators=(',', ':')).encode()
        headers = {'Authorization': 'Bearer ' + binding['token'], 'Accept': 'application/json'}
        if content is not None:
            headers['Content-Type'] = 'application/json'
        request = httpx.Request('POST' if content is not None else 'GET', binding['base'] + path,
                                headers=headers, content=content,
                                extensions={'timeout': {'connect': 3, 'read': 5, 'write': 3, 'pool': 3}})
        try:
            response = self.transport.handle_request(request)
            try:
                data = bytearray()
                for chunk in response.iter_raw():
                    data.extend(chunk)
                    if len(data) > LIMIT:
                        raise Refusal(503, 'home_unavailable')
                status = response.status_code
            finally:
                response.close()
            value = json.loads(data)
        except (httpx.HTTPError, ValueError, RecursionError):
            raise Refusal(503, 'home_unavailable') from None
        if status != 200:
            reason = value.get('reason') if isinstance(value, dict) else None
            reason = reason if isinstance(reason, str) and re.fullmatch(r'[a-z_]{1,64}', reason) else 'refused'
            raise Refusal(status if status in (400, 403, 404, 409) else 503, 'home_' + reason)
        return value

    def call(self, header, topic, name, inputs):
        selected = self.authenticate(header, topic)
        body = action_input(name, inputs)
        binding = self.binding()
        identity = self.http(binding, '/access/self')
        # Home's own readback must name the being's daimon actor in this Home.
        check(identity == {'home': binding['home'], 'actor': binding['actor'], 'role': 'daimon'},
              409, 'publisher_binding_mismatch')
        if body is None:
            return {'topic': topic, 'home': self.http(binding, '/resources/' + quote(binding['home'], safe=''))}
        chat, thread = selected.get('chat_id'), selected.get('thread_id')
        if name == 'publish' and type(chat) is int and type(thread) is int and thread > 0:
            topic_key = f'{chat}-{thread}'
            if re.fullmatch(r'-?[0-9]{1,20}-[1-9][0-9]{0,19}', topic_key):
                try:
                    schema = self.http(binding, '/schemas/publish')
                except Refusal as error:
                    if error.status != 404:
                        raise
                    schema = {}
                if isinstance(schema, dict) and isinstance(schema.get('properties'), dict) and 'topic' in schema['properties']:
                    body['args']['topic'] = topic_key
        # Re-check the grant and topic generation immediately before the write.
        self.authenticate(header, topic)
        result = self.http(binding, '/actions/' + ACTIONS[name], {'target': binding['home'], **body})
        return {'topic': topic, 'action': ACTIONS[name], 'result': result}


def main(argv=None):
    parser = argparse.ArgumentParser(description='Owner enrollment of a topic Home publisher grant')
    parser.add_argument('--config', type=Path, required=True)
    commands = parser.add_subparsers(dest='command', required=True)
    enroll = commands.add_parser('enroll')
    enroll.add_argument('topic')
    enroll.add_argument('output', type=Path)
    enroll.add_argument('--seconds', type=int, help='An end of its own; none: it stands until revoked')
    every = commands.add_parser('enroll-all', help='Every topic without a grant that works gets one, with no end')
    every.add_argument('chat', type=int)
    every.add_argument('outputs', type=Path)
    revoke = commands.add_parser('revoke')
    revoke.add_argument('grant_id')
    args = parser.parse_args(argv)
    from .provider import Provider
    config = tomllib.loads(args.config.read_text())
    provider = Provider(config)
    try:
        publisher = HomePublisher(config, provider)
        result = (publisher.enroll(args.topic, args.output, args.seconds) if args.command == 'enroll'
                  else publisher.enroll_all(args.chat, args.outputs) if args.command == 'enroll-all'
                  else publisher.revoke(args.grant_id))
    except (Refusal, ValueError, OSError) as error:
        parser.exit(1, (error.reason if isinstance(error, Refusal) else str(error)) + '\n')
    finally:
        provider.close()
    print(json.dumps(result))
    return 1 if result.get('failed') else 0


if __name__ == '__main__':
    sys.exit(main())
