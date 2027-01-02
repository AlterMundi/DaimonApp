"""Receiving-owned metadata and authenticated owner-local conversation controls.

No bot update consumer, independent model client or arbitrary process kill.
"""
import hashlib
from contextlib import ExitStack, closing, contextmanager
import json
import math
import os
from pathlib import Path
import re
import socket
import sqlite3
import stat
import struct
import threading
import time
import tomllib

from scripts.activity_indicator import Native, Rollout, linked_child, readonly, timestamp, read_topic_inventory, topic_activity_inventory, pending_requests, goal_recovery_state, read_owner_json, inventory_source, read_core_states
from scripts.speech_render import RenderError, lock, opens_block, sync_directory
from .media_retention import RetentionUnavailable
from .private_state import read_json


class ProviderUnavailable(Exception):
    pass


class OwnerControlUnavailable(ProviderUnavailable):
    """The owner control socket could not be reached or did not finish replying."""


class OwnerControlNotSubmitted(OwnerControlUnavailable):
    """The owner socket was unavailable before any request bytes were written."""


class OwnerControlReplyUnavailable(OwnerControlUnavailable):
    """The owner socket closed before returning a complete acknowledgement."""


class OwnerControlRefused(ProviderUnavailable):
    """The owner answered with an explicit refusal (ok: false) and its reason."""
    def __init__(self, reason):
        super().__init__('Receiving operation was not confirmed; inspect its status')
        self.reason = reason


class OwnerControlIdentityMismatch(ProviderUnavailable):
    """The owner control socket or reply does not match the configured receiving identity."""


class SubmissionRefused(ProviderUnavailable):
    """The Gateway refused an original and its journal holds no row for it."""
    def __init__(self, reason):
        super().__init__(reason)
        self.reason = reason


class VoiceStorageFull(ProviderUnavailable, RetentionUnavailable):
    """Known admission refusal, also compatible with existing voice consumers."""
    pass


def background_work(value):
    """A resident console's running background work from the observer, bounded, or None."""
    if not isinstance(value,dict) or type(value.get('count')) is not int or not 0<value['count']<=100000:
        return None
    items=value.get('items')
    if not isinstance(items,list) or not 0<len(items)<=10:
        return None
    selected=[]
    for item in items:
        description=item.get('description') if isinstance(item,dict) else None
        if (item.get('kind') if isinstance(item,dict) else None) not in ('agent','shell') or not isinstance(description,str) \
                or not 0<len(description)<=80 or any(not c.isprintable() for c in description):
            return None
        started=item.get('started_at')
        selected.append({'kind':item['kind'],'description':description,
                         'started_at':started if type(started) in (int,float) and math.isfinite(started) else None})
    return {'count':max(value['count'],len(selected)),'items':selected}


def receiving_authority(receiver, *, legacy_native_helpers=False):
    """Only dependencies that select this dashboard's actor/data/control scope."""
    telegram = receiver.get('telegram', {})
    interaction = receiver.get('interaction')
    if legacy_native_helpers and isinstance(interaction, dict):
        # Some installed Sessions profiles excluded native-only helper selectors.
        interaction = {key: value for key, value in interaction.items()
                       if key not in ('private_projection', 'alerts_repair')}
    if isinstance(interaction, dict) and isinstance(interaction.get('matrix_transport'), dict):
        # Resource/tool ceilings constrain native work, not dashboard identity.
        # Keep all actor, route, credential and funding selectors in the binding.
        transport = {key: value for key, value in interaction['matrix_transport'].items()
                     if key != 'native_host_restrictions'
                     and not (legacy_native_helpers and key == 'native_attention_host_restrictions')}
        interaction = {**interaction, 'matrix_transport': transport}
    return json.dumps({
        'db_path': receiver.get('db_path'),
        'session_control': receiver.get('session_control'),
        'interaction': interaction,
        'voice': receiver.get('voice'),
        # Disabled transport is part of a web-only receiver's authority. Keep
        # legacy enabled/omitted bindings byte-identical while fencing any
        # post-start change away from explicitly disabled Telegram.
        'telegram': {**{key: telegram.get(key) for key in
                       ('api_base', 'bot_token', 'bot_token_file')},
                     **({'enabled': False} if telegram.get('enabled') is False else {}),
                     **({'external_polling': True, 'external_bot_id': telegram.get('external_bot_id')}
                        if telegram.get('external_polling') is True else {})},
        'native_binary': receiver.get('codex', {}).get('binary', 'codex'),
    }, sort_keys=True, separators=(',', ':')).encode()


def control(path, nonce=None, command=None, *, envelope=None, extra=None, timeout=12):
    """One bounded connect-only request; a lost acknowledgement is not retried.

    The command is always explicit, never a default. A Stop of everything is none:
    only the person orders it, with their own `/stop all`.
    """
    if envelope is None and not (isinstance(command, str) and command.strip()):
        raise ValueError('Control command required')
    if envelope is None and command.strip() in ('all', 'stop all'):
        raise ValueError('Everything is stopped only by /stop all, as a message of the person. Nothing was sent.')
    with socket.socket(socket.AF_UNIX) as stream:
        stream.settimeout(timeout)
        try:
            meta = Path(path).lstat()
            parent = Path(path).parent.lstat()
            if (not stat.S_ISSOCK(meta.st_mode) or meta.st_uid != os.getuid()
                    or meta.st_mode & 0o077 or not stat.S_ISDIR(parent.st_mode)
                    or parent.st_uid != os.getuid() or parent.st_mode & 0o077):
                raise ProviderUnavailable('Receiving control socket unavailable')
            stream.connect(str(path))
            _, uid, _ = struct.unpack('3i', stream.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))
            if uid != os.getuid():
                raise OwnerControlIdentityMismatch('Receiving control owner mismatch')
        except (OSError, ProviderUnavailable) as error:
            if envelope is not None:
                raise OwnerControlNotSubmitted('Receiving operation was not submitted') from error
            raise
        request = envelope if envelope is not None else {'command': command, 'nonce': nonce, **(extra or {})}
        stream.sendall(json.dumps(request).encode() + b'\n')
        data = bytearray()
        while b'\n' not in data:
            block = stream.recv(min(4096, 262145 - len(data)))
            if not block:
                raise OwnerControlReplyUnavailable('Receiving operation acknowledgement unavailable')
            if len(data) + len(block) > 262144:
                raise ProviderUnavailable('Receiving operation acknowledgement unavailable')
            data.extend(block)
        reply = json.loads(data)
        if reply.get('ok') is not True:
            reason = reply.get('error')
            raise OwnerControlRefused(reason[:400] if isinstance(reason, str) else None)
        return reply['result']


class Host:
    def __init__(self, storage):
        self.storage = storage
        self.previous = None

    def sample(self):
        now = time.monotonic()
        result = {'observed_at': time.time(), 'cpu_percent': None,
                  'network_rx_per_second': None, 'network_tx_per_second': None}
        try:
            cpu = list(map(int, Path('/proc/stat').read_text().splitlines()[0].split()[1:9]))
            # Guest time is already included in user/nice; do not count it twice.
            net = [line.split(':', 1) for line in Path('/proc/net/dev').read_text().splitlines()[2:]]
            rx = sum(int(values.split()[0]) for name, values in net if name.strip() != 'lo')
            tx = sum(int(values.split()[8]) for name, values in net if name.strip() != 'lo')
            current = now, sum(cpu), cpu[3] + cpu[4], rx, tx
            if self.previous:
                at, total, idle, prior_rx, prior_tx = self.previous
                elapsed = now - at
                if current[1] > total:
                    result['cpu_percent'] = round(100 * (1 - (current[2] - idle) / (current[1] - total)), 1)
                if elapsed > 0 and rx >= prior_rx and tx >= prior_tx:
                    result['network_rx_per_second'] = round((rx - prior_rx) / elapsed)
                    result['network_tx_per_second'] = round((tx - prior_tx) / elapsed)
            self.previous = current
            memory = {parts[0].rstrip(':'): int(parts[1]) * 1024
                      for line in Path('/proc/meminfo').read_text().splitlines()
                      if len(parts := line.split()) >= 2}
            result['memory_total'] = memory['MemTotal']
            result['memory_available'] = memory['MemAvailable']
            result['load_average'] = list(os.getloadavg())
            result['cpu_count'] = os.cpu_count()
            result['uptime_seconds'] = int(float(Path('/proc/uptime').read_text().split()[0]))
        except (OSError, ValueError, KeyError):
            result['metrics_unavailable'] = True
        result['storage'] = []
        for label, path in self.storage.items():
            try:
                disk = os.statvfs(path)
                result['storage'].append({'label': label, 'total': disk.f_blocks * disk.f_frsize,
                                          'available': disk.f_bavail * disk.f_frsize})
            except OSError:
                result['storage'].append({'label': label, 'unavailable': True})
        # Aggregate counters may count VPN/virtual links too; this is not ISP usage.
        result['network_scope'] = 'Aggregate non-loopback interfaces; virtual links may count traffic twice'
        return result



def observed_codex_weekly(db, directory):
    try:health=read_owner_json(Path(directory)/'health.json') if directory else {}
    except (OSError,ValueError):health={}
    observed=health.get('updated_at');available=health.get('weekly_available');reset=health.get('weekly_resets_at')
    if (health.get('source')==inventory_source(db) and health.get('connected') is True
            and type(observed) in (int,float) and math.isfinite(observed) and 0<=time.time()-observed<=20
            and type(available) in (int,float) and math.isfinite(available) and 0<=available<=100):
        return {'state':'observed','available_percent':available,'observed_at':observed,
            'resets_at':reset if type(reset) in (int,float) and math.isfinite(reset) and reset>0 else None}
    return {'state':'unavailable'}

PORTABLE_HARNESSES=('claude','antigravity','goose','muse','qwen','minimax')

class StreamLook:
    """Whether the store has other commits than at the last look, and its owner's
    newest stream event. One connection, used by one thread at a time."""

    def __init__(self, path, human):
        self.path, self.human, self.db, self.opened, self.file = path, human, None, 0, None

    def __call__(self):
        """The visible commits (they only compare with those of the same connection) and the newest sequence."""
        try:
            at = os.stat(self.path)
            if self.file != (at.st_dev, at.st_ino):  # The store was replaced: an open connection keeps the old one.
                self.close()
            if self.db is None:
                self.file = (at.st_dev, at.st_ino)
                self.db = sqlite3.connect(Path(self.path).resolve().as_uri() + '?mode=ro', uri=True, check_same_thread=False)
                self.opened += 1
            (commits,), = self.db.execute('PRAGMA data_version').fetchall()
            (newest,), = self.db.execute('SELECT MAX(seq) FROM integrator_stream WHERE human_id=?', (self.human,)).fetchall()
            return (self.opened, commits), newest
        except (sqlite3.Error, OSError):
            self.close()
            raise

    def close(self):
        db, self.db = self.db, None
        if db is not None:
            db.close()


class Provider:
    def __init__(self, config):
        self.config = config
        from .media_retention import MediaRetention
        self.media_retention = MediaRetention(config["media_retention"]) if config.get("media_retention") else None
        self.receiver_path = Path(config['receiver_config'])
        self.receiver_bytes = self.receiver_path.read_bytes()
        self.receiver = tomllib.loads(self.receiver_bytes.decode())
        self.selected_binding = receiving_authority(self.receiver)
        self.binding_bytes = self.selected_binding
        # Exact receiver bytes last verified against this selected binding.
        self.verified_receiver = (self.receiver_bytes, self.selected_binding)
        self.human = int(self.receiver['session_control']['human_id'])
        self.telegram_split_path = None
        self.telegram_split = None
        if config.get('telegram_split_binding') is not None:
            self.telegram_split_path = Path(config['telegram_split_binding'])
            from .telegram_split import verified_binding
            self.telegram_split = verified_binding(read_json(self.telegram_split_path), self)
            self.binding_bytes = bytes.fromhex(self.telegram_split['legacy_authority'])
        self.native_home = Path(config.get('native_home', Path.home() / '.codex'))
        self.native = None
        self.lock = threading.Lock()
        self.cache = None
        self.readers = {}
        self.host = Host(config.get('storage', {'Host': '/'}))

    def assert_binding(self):
        # Every request and receiver tick checks the binding several times; a
        # large receiver profile (an expression pack) costs ~20 ms of pure-Python
        # TOML parsing per check. Re-read the bytes every time but parse them
        # only when they differ from the bytes that last matched the binding.
        try:
            raw = self.receiver_path.read_bytes()
            current = (self.selected_binding if (raw, self.selected_binding) == self.verified_receiver
                       else receiving_authority(tomllib.loads(raw.decode())))
            if self.telegram_split_path is not None and read_json(self.telegram_split_path) != self.telegram_split:
                raise ValueError('Sessions Telegram binding changed')
        except (OSError, ValueError):
            raise ProviderUnavailable('Receiving configuration unavailable') from None
        if current != self.selected_binding:
            raise ProviderUnavailable('Receiving grant changed; operator must requalify the dashboard')
        self.verified_receiver = (raw, current)

    def close(self):
        if self.native:
            self.native.close()
            self.native = None

    def authorized(self, human):
        try:
            self.assert_binding()
        except (OSError, ProviderUnavailable):
            return False
        with closing(readonly(self.receiver['db_path'])) as db:
            row = db.execute('SELECT allowed FROM users WHERE tg_user_id=?', (human,)).fetchone()
            return human == self.human and bool(row and row[0])

    def bindings(self):
        self.assert_binding()
        with closing(readonly(self.receiver['db_path'])) as db:
            rows = db.execute('''SELECT s.id,s.chat_id,s.thread_id,s.session_title,s.codex_thread_id,
                s.busy,s.updated_at FROM sessions s JOIN users u ON u.tg_user_id=s.creator_user_id
                WHERE s.creator_user_id=? AND u.allowed=1 ORDER BY s.id''', (self.human,)).fetchall()
            return [dict(row) for row in rows]

    def presentation(self, command):
        """Use the configured controller and verify its returned entry provenance."""
        self.assert_binding()
        profile = self.receiver.get('interaction', {})
        if profile.get('human_id') != self.human or not self.authorized(self.human):
            raise ProviderUnavailable('Interaction presentation is not configured for this account')
        result = control(self.receiver['session_control']['socket_path'], None, command)
        self.assert_binding()
        if not self.authorized(self.human):
            raise ProviderUnavailable('Receiving presentation grant changed')
        items = result.get('items', []) if result.get('schema') == 'telecodex.presentation-list/v1' else [result]
        expected = {'chat_id':profile['chat_id'], 'thread_id':profile['topic_id']}
        for item in items:
            selected = item.get('entry_binding', [])
            if len(selected) != 4 or selected[0] != self.human or selected[1] != expected:
                raise OwnerControlIdentityMismatch('Loaded integrating entry does not match the receiving configuration')
        return self.display_labels(result)

    def display_labels(self, value):
        """Resolve stable t<ID> display fallbacks from current owner bindings only.

        Addresses, source revisions and authored aliases remain unchanged.
        """
        pending = []
        def visit(node):
            if isinstance(node, list):
                for child in node: visit(child)
            elif isinstance(node, dict):
                label = node.get('label')
                match = re.fullmatch(r'(#?)t([0-9]+)', label) if isinstance(label, str) else None
                if match:
                    tid = int(match[2])
                    target = node.get('target')
                    if isinstance(target, dict) and target.get('thread_id') == tid:
                        chat = target.get('chat_id')
                    elif node.get('selector') == 't'+str(tid):
                        chat = self.receiver['interaction']['chat_id']
                    else:
                        chat = None
                    if type(chat) is int:
                        pending.append((node, chat, tid, match[1]))
                for child in node.values(): visit(child)
        visit(value)
        if pending:
            with closing(readonly(self.receiver['db_path'])) as db:
                titles = {}
                for _, chat, tid, _ in pending:
                    key = (chat, tid)
                    if key in titles: continue
                    row = db.execute('''SELECT s.session_title FROM sessions s
                        JOIN users u ON u.tg_user_id=s.creator_user_id
                        WHERE s.creator_user_id=? AND u.allowed=1
                        AND s.chat_id=? AND s.thread_id=?''', (self.human, chat, tid)).fetchone()
                    title = row[0].strip() if row and isinstance(row[0], str) else ''
                    titles[key] = title if title and len(title)<=200 and not any(ord(c)<32 or ord(c)==127 for c in title) else None
                for node, chat, tid, prefix in pending:
                    if titles[(chat, tid)]: node['label'] = prefix+titles[(chat, tid)]
        return value

    def presentation_list(self, delivery, native, direction='after', matrix=None, inbox=None, responses=None, publications=None):
        if type(delivery) is not int or type(native) is not int or min(delivery, native) < 0:
            raise ValueError('Invalid presentation cursor')
        if direction not in ('after', 'before'):
            raise ValueError('Invalid presentation direction')
        operation = 'before' if direction == 'before' else 'list'
        if matrix is not None and (type(matrix) is not int or matrix < 0):
            raise ValueError('Invalid Matrix presentation cursor')
        suffix='' if matrix is None else f' {matrix}'
        if inbox is not None or responses is not None:
            if matrix is None or any(type(v) is not int or v<0 for v in (inbox,responses)):
                raise ValueError('Invalid Matrix source cursors')
            suffix+=f' {inbox} {responses}'
        if publications is not None:
            if type(publications) is not int or publications<0 or any(v is None for v in (matrix,inbox,responses)):
                raise ValueError('Invalid publication cursor')
            # Older receivers remain readable when this new optional capability is absent.
            if self.receiver.get('interaction',{}).get('matrix_publication'):
                suffix+=f' {publications}'
        return self.presentation(f'presentation {operation} {delivery} {native}'+suffix)

    def conversation_commands(self, topic):
        self.check_reply(topic)
        if topic is not None and (topic.get('context_only') or not topic['source'].startswith('session:')):
            raise ValueError('Select an owned topic')
        result = self.presentation('input commands ' + json.dumps(topic, separators=(',', ':')))
        if result.get('schema') != 'daimon.command-catalog/v1':
            raise ProviderUnavailable('Command list unavailable')
        return {key: result[key] for key in ('harness', 'available', 'native')}

    def _core_states(self):
        ef = self.receiver.get('engine_flag') or {}
        return read_core_states(
            ef.get('store'),
            core_state_root=self.config.get('core_state_root'),
            old_engine_off=ef.get('old_engine_off'),
        )

    def session_workspace(self):
        """All owned session metadata, without opening native/model processes."""
        self.assert_binding()
        if not self.authorized(self.human):raise ProviderUnavailable('Session audience unavailable')
        destinations={};latest_replies={};results_available={};runtimes={};entry_latest=None;entry_runtime=None;destinations_state='unavailable'
        portable_status={};portable_unread=False
        try:
            selected=self.presentation('input workspace')
        except (ProviderUnavailable, TimeoutError, OSError):
            selected=None  # Older or slow readers retain the metadata-only workspace.
        if selected is not None:
            if selected.get('schema')!='daimon.session-destinations/v1' or not isinstance(selected.get('items'),list):
                raise ProviderUnavailable('Session destination receipt unavailable')
            for item in selected['items']:
                if not isinstance(item,dict) or not isinstance(item.get('audio_key'),str):raise ProviderUnavailable('Invalid session destination')
                self.check_reply(item.get('destination'))
                if not item.get('destination',{}).get('source','').startswith('session:'):raise ProviderUnavailable('Missing session destination reference')
                latest=item.get('latest_reply')
                if latest is not None:
                    self.check_reply(latest)
                    if not latest['source'].startswith(item['destination']['source']+'/'):
                        raise ProviderUnavailable('Latest reply does not belong to the selected session')
                    latest_replies[item['audio_key']]=latest
                if type(item.get('result_available')) is bool:results_available[item['audio_key']]=item['result_available']
                destinations[item['audio_key']]=item['destination']
                runtimes[item['audio_key']]=item.get('runtime')
            entry_runtime=selected.get('entry_runtime')
            # What is running is secondary: however many there are, and whatever is
            # wrong with them, the list loads. control() bounds the reply's bytes.
            portable_status=selected.get('portable_status',{})
            # Broken is not absent: what it would have said is unknown.
            portable_unread=not isinstance(portable_status,dict)
            if portable_unread:portable_status={}
            entry_latest=selected.get('entry_latest_reply')
            if entry_latest is not None:
                self.check_reply(entry_latest)
                if not entry_latest['source'].startswith('native:') or entry_latest.get('context_only') is not True:
                    raise ProviderUnavailable('Latest conversation reply is not contextual evidence')
            destinations_state='available'
        from .session_view import result_revision
        directory=self.config.get('activity_state_dir')
        with closing(readonly(self.receiver['db_path'])) as db:
            core_states=self._core_states()
            inventory=(read_topic_inventory(db,Path(directory)/'topics.json',core_states=core_states)
                       if directory else topic_activity_inventory(db,{},core_states=core_states))
            # Archived sessions (#1561) stay in the store but leave the default list.
            archived=set()
            if db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='session_archive'").fetchone():
                archived={r[0] for r in db.execute('SELECT session_id FROM session_archive WHERE archived=1')}
            owned=[v for v in inventory['items'] if v['human']==self.human and v['session'] not in archived]
            if inventory['truncated']:
                raise ProviderUnavailable('Session inventory exceeds qualified bound')
            told=self.stream_activity(db,[v['session'] for v in owned])
            quota=observed_codex_weekly(db,directory)
            def runtime_view(runtime):
                if not isinstance(runtime,dict):
                    return None
                result={name:runtime[name] for name in ('harness','model','effort')
                        if isinstance(runtime.get(name),str)}
                available=runtime.get('weekly_available_percent')
                reset=runtime.get('weekly_resets_at')
                if runtime.get('quota_source')=='codex' and quota.get('state')=='observed':
                    available=quota['available_percent']
                    reset=quota.get('resets_at')
                if type(available) in (int,float) and 0 <= available <= 100:
                    result['weekly_available_percent']=available
                    if type(reset) in (int,float) and math.isfinite(reset) and reset>time.time():
                        result['weekly_resets_at']=reset
                    seen=runtime.get('weekly_seen_at')
                    if type(seen) in (int,float) and math.isfinite(seen) and seen>0:
                        result['weekly_seen_at']=seen
                available=runtime.get('session_available_percent')
                reset=runtime.get('session_resets_at')
                if type(available) in (int,float) and 0 <= available <= 100:
                    result['session_available_percent']=available
                    if type(reset) in (int,float) and math.isfinite(reset) and reset>time.time():
                        result['session_resets_at']=reset
                    seen=runtime.get('session_seen_at')
                    if type(seen) in (int,float) and math.isfinite(seen) and seen>0:
                        result['session_seen_at']=seen
                return result
            items=[]
            for row in owned:
                chat,topic=map(int,row['key'].split(':'))
                engine=row.get('engine','old')
                is_old=engine=='old'
                is_core=engine=='new'
                requests=(pending_requests(db,chat,topic,self.human) if row.get('native') else None) if is_old else None
                ident=self.identity({'id':row['session'],'chat_id':chat,'thread_id':topic,'codex_thread_id':row['native']})
                available=results_available.get(row['key']) if is_old else None
                latest_result=db.execute('''SELECT m.item_id FROM interaction_native_messages m
                    JOIN turns t ON t.id=m.local_turn WHERE t.session_id=? AND m.native_thread=?
                    AND COALESCE(m.phase,'final_answer') IN ('final_answer','final')
                    ORDER BY m.rowid DESC LIMIT 1''', (row['session'],row['native'])).fetchone() if available and is_old else None
                is_entry=chat==self.receiver['interaction']['chat_id'] and topic==self.receiver['interaction']['topic_id']
                if is_old:
                    runtime=runtime_view(entry_runtime if is_entry else runtimes.get(row['key']))
                    observation=portable_status.get(row['key'])
                    named=isinstance(observation,dict) and type(observation.get('session')) is int
                    portable_view=named and observation['session']==row['session']
                    # The observer only knows this topic's native thread, which may be a
                    # previous one: it does not stand in for a broken portable status.
                    broken=(row['key'] in portable_status and not named
                            or portable_unread and self.configured_harness(chat,topic) in PORTABLE_HARNESSES)
                    if portable_view or broken:
                        observation=observation if portable_view else {}
                        execution=observation.get('execution')
                        sampled=observation.get('observed_at')
                        selected_runtime=runtime_view(observation.get('runtime'))
                        runtime=selected_runtime or runtime
                        told_now=(execution in ('working','idle','queued') and type(sampled) in (int,float)
                                  and math.isfinite(sampled) and bool(selected_runtime))
                        # One that does not say it well leaves its own row unknown, never the list.
                        row={**row,'execution':execution if told_now else 'unknown',
                             'observed_at':sampled if told_now else None,'fresh':told_now,
                             'goal_state':'unknown','waiting_for_human':None,'tools_running':None,
                             'error':None,'marker':'⚙' if told_now and execution=='working' else ''}
                    sleeping=bool(row.get('sleeping'))
                    waiting_count=row.get('waiting_count')
                    if sleeping and portable_view and row['execution']=='queued':
                        waiting_count=max(waiting_count or 0,1)
                    if sleeping and (waiting_count or 0)>0 and row['execution'] not in ('working','running'):
                        row={**row,'execution':'queued'}
                else:
                    runtime=runtime_view(row.get('runtime')) if is_core else None
                    portable_view=False
                    sleeping=False
                    waiting_count=row.get('waiting_count') if is_core else None
                items.append({'id':ident,'topic_ref':self.logical_topic_ref(self.human,row['session'],chat,topic),
                    'runtime':runtime,'audio_key':row['key'],'title':row['title_summary'] or 'Untitled session',
                    # Two sources until no topic of this being runs on the old engine:
                    # then the observed one goes away and the stream's stays.
                    'last_activity_at':max((at for at in (row['last_observed_conversation_at'],told.get(row['session'])) if at),default=None),'observed_at':row['observed_at'],
                    **{k:row[k] for k in ('fresh','execution','goal_state','waiting_for_human','tools_running','error','marker')},
                    'goal_revision':row.get('goal_revision'),'engine':engine,'stopped':row.get('stopped'),
                    'sleeping':sleeping,'waiting_count':waiting_count,
                    'human_action_pending':(bool(requests and requests['pending']) or row['waiting_for_human'] is True) if is_old else row['waiting_for_human'],
                    'results_review':'unknown','result_available':available,'destination':destinations.get(row['key']),
                    # The stream has its conversation: it can be read without a destination.
                    'view_available':portable_view or row['session'] in told,
                    'result_revision':result_revision(latest_result[0]) if latest_result else None,
                    'latest_reply':(entry_latest if is_entry else latest_replies.get(row['key'])) if is_old else None,
                    'background':background_work(row.get('background')),
                    'is_entry':is_entry})
        items.sort(key=lambda v:(-(v['last_activity_at'] or 0),v['id']))
        self.assert_binding()
        if not self.authorized(self.human):raise ProviderUnavailable('Session audience changed')
        return {'schema':'daimon.session-workspace/v1','observed_at':time.time(),'sessions':items,
            'connected':inventory['connected'],'truncated':False,'destinations_state':destinations_state,
            'activity_meaning':'Latest retained conversation activity; observer refresh time is not session activity.',
            'input_authority':'Metadata only; destination selection requires native admission.'}

    def topic_rooms(self, room=None, *, include_projects=False, project_cursor=None, project_selection=None):
        """Project the current owned workspace into a bounded room catalogue."""
        if room is not None and (not isinstance(room,str) or re.fullmatch('[a-f0-9]{64}',room) is None):
            raise ValueError('Select a topic room')
        workspace=self.session_workspace()
        rooms=[]
        for row in workspace['sessions']:
            if room is not None and row['topic_ref'] != room:
                continue
            selected={'room':row['topic_ref'],'title':row['title'],'general':row['is_entry'],
                      'direct_available':row['is_entry'] or row['destination'] is not None}
            if include_projects and room is not None:
                execution=row['execution']
                selected['work']={
                    'execution':execution if row['fresh'] and execution in ('working','queued','idle') else 'unknown',
                    'question':row['human_action_pending'] is True,
                    'result':not row['is_entry'] and row['result_available'] is True,
                }
                chat,topic=map(int,row['audio_key'].split(':'))
                target={'chat_id':chat,'thread_id':topic}
                selection={**target, **({'cursor':project_cursor} if project_cursor is not None else {})}
                if project_selection is not None:
                    selection.update(project=project_selection['project'],repository=project_selection['repository'])
                    if project_selection.get('evidence'):
                        selection['evidence']=project_selection['evidence']
                try:
                    projects=self.presentation('input topic-projects '+json.dumps(selection,separators=(',',':')))
                except ProviderUnavailable:
                    pass  # Older owners can still describe the room.
                else:
                    if (projects.get('schema')!='daimon.topic-projects/v1' or projects.get('target')!=target
                        or projects.get('project')!=(project_selection or {}).get('project')
                        or not isinstance(projects.get('repositories'),list) or len(projects['repositories'])>8):
                        raise ProviderUnavailable('Invalid topic project projection')
                    next_page=projects.get('next')
                    restarted=projects.get('restarted',False)
                    if ((next_page is not None and (not isinstance(next_page,str) or
                         re.fullmatch(r'[0-9]{1,19}\.[0-9]{1,19}',next_page) is None))
                        or type(restarted) is not bool):
                        raise ProviderUnavailable('Invalid topic project page')
                    selected['projects']={'repositories':projects['repositories'],'next':next_page,'restarted':restarted}
                    if project_selection:
                        selected['projects']['project']=projects['project']
                        if project_selection.get('evidence'):
                            evidence=projects.get('evidence',[])
                            if not isinstance(evidence,list) or len(evidence)>8:
                                raise ProviderUnavailable('Invalid project evidence')
                            selected['projects']['evidence']=evidence
            rooms.append(selected)
        return {'schema':'daimon.topic-rooms/v1','rooms':rooms}

    def configured_harness(self, chat, topic):
        profile=self.receiver.get('interaction',{})
        return next((row.get('harness') for row in profile.get('targets',[])
                     if profile.get('chat_id')==chat and row.get('topic_id')==topic),None)

    def portable_session_runtime(self, selected):
        portable_harnesses=PORTABLE_HARNESSES
        expected=self.configured_harness(selected['chat_id'],selected['thread_id'])
        key=f"{selected['chat_id']}:{selected['thread_id']}"
        core_states=self._core_states()
        if not core_states.get('ownership_unknown') and key in core_states['new_owners']:
            return expected if expected in portable_harnesses else None
        try:
            receipt=self.presentation('input workspace')
        except (TimeoutError, OSError, OwnerControlUnavailable):
            # Only genuine unavailability falls back to the locally configured binding;
            # refusals (OwnerControlRefused) and identity mismatches propagate.
            return expected if expected in portable_harnesses else None
        portable=receipt.get('portable_status',{})
        if not isinstance(portable,dict):
            raise ProviderUnavailable('Portable routing inventory changed')
        state=portable.get(key)
        if state is None:
            if expected in portable_harnesses:raise ProviderUnavailable('Selected portable route unavailable')
            return None
        runtime=state.get('runtime') if isinstance(state,dict) else None
        harness=runtime.get('harness') if isinstance(runtime,dict) else None
        if (harness not in portable_harnesses or state.get('session')!=selected['id']
                or expected and harness!=expected):
            raise ProviderUnavailable('Selected portable route changed')
        return harness

    def session_view(self,ident,**window):
        """One explicitly selected owned root; never discover or open a model."""
        if not isinstance(ident,str) or not re.fullmatch('[a-f0-9]{24}',ident):
            raise ValueError('Select one owned session')
        self.assert_binding()
        if not self.authorized(self.human):raise ProviderUnavailable('Session audience unavailable')
        selected=next((r for r in self.bindings() if self.identity(r)==ident),None)
        if selected is None:
            raise ProviderUnavailable('Selected session binding is unavailable')
        portable=self.portable_session_runtime(selected)
        if portable:
            from .session_view import portable_binding, read_portable
            with closing(readonly(self.receiver['db_path'])) as db:
                db.execute('BEGIN')
                value=read_portable(db,selected['id'],self.human,portable,
                    codex_predecessor=selected.get('codex_thread_id'),**window)
            self.assert_binding()
            current=next((r for r in self.bindings() if self.identity(r)==ident),None)
            if current is None or self.portable_session_runtime(current)!=portable or not self.authorized(self.human):
                raise ProviderUnavailable('Selected portable conversation changed')
            with closing(readonly(self.receiver['db_path'])) as db:
                _, revision=portable_binding(db,current['id'],self.human,portable,
                    codex_predecessor=current.get('codex_thread_id'))
            if revision!=value['revision']:
                raise ProviderUnavailable('Selected portable conversation generation changed')
            return {**value,'session':ident,'title':current.get('session_title') or 'Untitled session'}
        if not selected.get('codex_thread_id'):
            raise ProviderUnavailable('Selected session binding is unavailable')
        with closing(readonly(self.native_home/'state_5.sqlite')) as db:
            row=db.execute('SELECT rollout_path FROM threads WHERE id=? AND archived=0',
                (selected['codex_thread_id'],)).fetchone()
        if row is None:raise ProviderUnavailable('Selected native history is unavailable')
        path=Path(row['rollout_path']).resolve()
        if not path.is_relative_to((self.native_home/'sessions').resolve()):
            raise ProviderUnavailable('Selected history is outside the native root')
        from .session_view import read, read_handoff_acknowledgements
        meta=path.stat()
        with closing(readonly(self.receiver['db_path'])) as db:
            db.execute('BEGIN')
            def routed_original(instruction):
                row=db.execute('''SELECT json_extract(src.doc,'$.text'),
                    CASE WHEN src.channel='conversation' THEN src.event_id END
                    FROM interaction_instructions i JOIN interaction_sources src ON src.id=i.input_id
                    WHERE i.id=? AND i.session_id=? AND src.human_id=?
                      AND src.channel!='local-session'
                      AND NOT EXISTS (SELECT 1 FROM interaction_session_authors a WHERE a.input_id=src.id)''',
                    (instruction,selected['id'],self.human)).fetchone()
                return tuple(row) if row else None
            value=read(path,selected['codex_thread_id'],expected_file=(meta.st_dev,meta.st_ino),
                routed_original=routed_original,**window)
            if window.get('event') is None and window.get('before') is None:
                value['handoff_acknowledgements']=read_handoff_acknowledgements(db, selected['id'], self.human)
        self.assert_binding()
        current=next((r for r in self.bindings() if self.identity(r)==ident),None)
        if current is None or self.identity(current)!=self.identity(selected) or not self.authorized(self.human):
            raise ProviderUnavailable('Selected session audience or binding changed')
        with closing(readonly(self.native_home/'state_5.sqlite')) as db:
            current_path=db.execute('SELECT rollout_path FROM threads WHERE id=? AND archived=0',
                (selected['codex_thread_id'],)).fetchone()
        if current_path is None or Path(current_path['rollout_path']).resolve()!=path:
            raise ProviderUnavailable('Selected native history binding changed')
        return {**value,'session':ident,'title':current.get('session_title') or 'Untitled session'}

    def session_message_part(self, source, revision, offset):
        """One retained assistant reply from an explicitly selected owned topic.

        The text is the selected history's exact event, read again on every
        call; the revision and event id fence a replaced or edited history. The
        caller (HTTP) separately requires the session-workspace grant.
        """
        _, ident, position, item = source.split(':')
        position = int(position)
        if position > 2**63-1:
            raise ValueError('Invalid session reply selection')
        try:
            view = self.session_view(ident, revision=revision, event=position, text_offset=offset)
            row = next((r for r in self.bindings() if self.identity(r) == ident), None)
        except (KeyError, sqlite3.Error):
            raise ProviderUnavailable('Selected session reply is unavailable') from None
        items = view.get('items')
        if row is None or view.get('revision') != revision or not isinstance(items, list) or len(items) != 1:
            raise ProviderUnavailable('Selected session reply is unavailable')
        value = items[0]
        characters = value.get('characters')
        if (value.get('id') != item or value.get('position') != position or value.get('kind') != 'message'
                or value.get('role') != 'assistant' or value.get('pending') or value.get('offset') != offset
                or type(characters) is not int or not 0 <= offset < characters or not isinstance(value.get('text'), str)):
            raise ProviderUnavailable('Selected session reply changed')
        text = value['text'][:1600]
        end = offset + len(text)
        if not text or end > characters:
            raise ProviderUnavailable('Selected session reply changed')
        before = ''
        while len(before) < offset:                     # what this part continues
            earlier = self.session_view(ident, revision=revision, event=position, text_offset=len(before))
            said = (earlier.get('items') or [{}])[0].get('text')
            if earlier.get('revision') != revision or not isinstance(said, str) or not said:
                raise ProviderUnavailable('Selected session reply changed')
            before += said
        return {'schema':'telecodex.presentation-part/v1', 'id':source, 'revision':revision,
            'kind':'session_message', 'label':str(view.get('title') or 'Session')[:200],
            'line_start': opens_block(before[:offset] + value['text'], offset),
            'entry_binding':[self.human, {'chat_id':row['chat_id'], 'thread_id':row['thread_id']}, row['id'], revision],
            'text':text, 'offset':offset, 'next_offset':end if end < characters else None,
            'current':True, 'playback':'not_observed'}

    def sonic_activity(self):
        """Finite read of the existing database-bound observer, never native work.

        Missing, stale or replaced observation is unknown. Limit the audience to
        the canonical routing registry and targets owned by its actual human.
        """
        self.assert_binding()
        profile=self.receiver.get('interaction',{})
        if profile.get('human_id')!=self.human or not self.authorized(self.human):
            raise ProviderUnavailable('Interaction state audience unavailable')
        selected={f"{profile['chat_id']}:{profile['topic_id']}":'Conversation'}
        # This supported read resolves configured, enrolled and discovered targets
        # through Store.interaction_profile, exactly as dispatch does. Never
        # reconstruct a competing registry from static dashboard configuration.
        # An after-maximum cursor returns metadata/choices without transporting
        # original messages. This is the existing input-list cursor contract.
        choices=self.presentation(f'input list {2**63-1} after')['routing_choices']
        # 127 local destinations plus at most 16 explicit Matrix destinations.
        if not isinstance(choices,list) or len(choices)>143:
            raise ProviderUnavailable('Routing membership unavailable')
        for target in choices:
            selector=target.get('selector')
            if not isinstance(selector,str) or not re.fullmatch(r't[1-9][0-9]{0,18}',selector):
                raise ValueError('Invalid routing membership')
            selected.setdefault(f"{profile['chat_id']}:{int(selector[1:])}",str(target['label'])[:128])
        directory=self.config.get('activity_state_dir')
        with closing(readonly(self.receiver['db_path'])) as db:
            core_states=self._core_states()
            inventory=(read_topic_inventory(db,Path(directory)/'topics.json',core_states=core_states)
                       if directory else topic_activity_inventory(db,{},core_states=core_states))
            owned={item['key']:item for item in inventory['items'] if item['human']==self.human}
            quota=observed_codex_weekly(db,directory)
            items=[]
            for key,label in selected.items():
                item=owned.get(key,{})
                chat,topic=map(int,key.split(':'))
                is_old=item.get('engine','old')=='old'
                requests=pending_requests(db,chat,topic,self.human) if item.get('session') and is_old else None
                items.append({'id':key,'label':label,'session':item.get('session'),
                    'observed_at':item.get('observed_at'),'fresh':item.get('fresh',False),
                    'execution':item.get('execution','unknown'),'goal_state':item.get('goal_state','unknown'),
                    'work_started_at':item.get('work_started_at'),
                    'waiting_for_human':item.get('waiting_for_human'),
                    'tools_running':item.get('tools_running'),'error':item.get('error'),
                    'pending':(bool(requests and requests['pending']) or item.get('waiting_for_human') is True) if is_old else item.get('waiting_for_human')})
        self.assert_binding()
        if not self.authorized(self.human):
            raise ProviderUnavailable('Interaction state audience changed')
        from dashboard.sonic import descriptor
        return {**descriptor(self.config),'schema':'telecodex.sonic-state/v1','observed_at':time.time(),
            'configured':bool(directory),'connected':inventory['connected'],
            'scope':'canonical routing registry and entry; current owned bindings only',
            'weekly_quota':quota,'sources':items,'truncated':inventory['truncated']}

    def presentation_part(self, source, revision, offset):
        import re
        if (not isinstance(source, str) or not re.fullmatch(r'(?:(?:delivery|input|matrix|matrix-inbox|matrix-response|matrix-publication):[a-f0-9-]{36}|native:[1-9][0-9]{0,18}|request:[a-f0-9]{32}|stream:[1-9][0-9]{0,18}|session-message:[a-f0-9]{24}:[0-9]{1,19}:[a-f0-9]{32}|live:[A-Za-z0-9_-]{1,128}:[A-Za-z0-9_-]{1,128}:[0-9]{1,5}:[0-9]{1,5}:[a-f0-9]{64})', source)
                or not isinstance(revision, str) or not re.fullmatch(r'[a-f0-9]{64}', revision)
                or type(offset) is not int or not 0 <= offset <= 10**9):
            raise ValueError('Invalid presentation selection')
        if source.startswith('live:'):
            return self.presentation(f'presentation speech {source} {revision} {offset}')
        if source.startswith('session-message:'):
            return self.session_message_part(source, revision, offset)
        if source.startswith('stream:'):
            return self.stream_message_part(source, revision, offset)
        if source.startswith('input:'):
            value = self.presentation(f'input status {self.input_id(source[6:])}')
            view = self.clarification_source(value)
            if view is None or view['revision'] != revision or offset >= len(view['text']):
                raise ProviderUnavailable('Selected destination question is no longer current')
            text = view['text'][offset:offset+1600]
            end = offset+len(text)
            return {**view,'schema':'telecodex.presentation-part/v1','text':text,
                'offset':offset,'next_offset':end if end<len(view['text']) else None,
                'line_start': opens_block(view['text'], offset)}
        if source.startswith('request:'):
            view = self.conversation_request_detail(source[8:], offset, revision)
            if (view.get('revision') != revision or view.get('offset') != offset
                    or view.get('kind') != 'question' or view.get('actionable') is not True):
                raise ProviderUnavailable('Selected question is no longer current')
            body = view['body']
            text = body[:1500]
            if not text.strip():
                raise ProviderUnavailable('Selected question has no spoken text')
            next_offset = offset + len(text) if len(body) > len(text) else view['next_offset']
            if offset == 0:
                text = str(view.get('label') or 'Conversation')[:200] + '. ' + text
            return {'schema':'telecodex.presentation-part/v1', 'id':source,
                'revision':revision, 'kind':'native_question', 'entry_binding':view['entry_binding'],
                'text':text, 'offset':offset, 'next_offset':next_offset,
                'current':True, 'playback':'not_observed'}
        return self.presentation(f'presentation part {source} {revision} {offset}')

    def artifacts(self):
        if not self.receiver.get('interaction', {}).get('artifact_store'):
            raise ProviderUnavailable('Retained files are not configured')
        return self.presentation('presentation artifacts list')

    def artifact_detail(self, ident):
        self.input_id(ident)
        return self.presentation('presentation artifacts detail '+ident)

    def artifact_open(self, ident):
        """Return an authenticated descriptor, never a model/client-selected path."""
        import re
        ref = self.artifact_detail(ident)
        selected = self.receiver.get('interaction', {}).get('artifact_store')
        if (not isinstance(selected, dict) or not re.fullmatch('[a-f0-9]{64}', ref.get('sha256', ''))
                or type(ref.get('bytes')) is not int or not 0 <= ref['bytes'] <= selected.get('max_file_bytes', 64*1024*1024)):
            raise ValueError('Artifact storage or reference unavailable')
        root = os.open(selected['directory'], os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
        stream = None
        try:
            meta = os.fstat(root)
            if meta.st_uid != os.getuid() or meta.st_mode & 0o077:
                raise ValueError('Artifact storage unavailable')
            descriptor = os.open(ref['sha256'], os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK,
                                 dir_fd=root)
            stream = os.fdopen(descriptor, 'rb')
            info = os.fstat(stream.fileno())
            if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid()
                    or info.st_size != ref['bytes'] or info.st_mode & 0o077
                    or hashlib.file_digest(stream, 'sha256').hexdigest() != ref['sha256']):
                raise ValueError('Artifact bytes changed or are unavailable')
            stream.seek(0)
            # Recheck the actual logical grant after disk I/O. Renewal does not
            # demand that the old physical native thread remain current.
            current = self.artifact_detail(ident)
            if ({k:v for k,v in current.items() if k != 'entry_binding'} !=
                    {k:v for k,v in ref.items() if k != 'entry_binding'} or
                    current.get('entry_binding', [])[:3] != ref.get('entry_binding', [])[:3]):
                raise ValueError('Artifact changed while opening')
            return ref, stream
        except BaseException:
            if stream is not None:
                stream.close()
            raise
        finally:
            os.close(root)

    @staticmethod
    def input_id(ident):
        import uuid
        if not isinstance(ident, str) or str(uuid.UUID(ident)) != ident:
            raise ValueError('Invalid conversation input identity')
        return ident

    INSTRUCTION_READ = 128  # An address of that many identities stays under 5 KiB.

    def instructions_now(self, named, db=None):
        """Where these instructions of the paired owner stand: {id: {status, local_turn}}.

        The instruction is the only source of an original's current status:
        the stream records each phase once, so its last one may be past, and
        Gateway can clear or change the turn it is bound to. Its status is said
        here once, in one word (instructionStatus in the contract), so that no
        reader has to combine these facts. The first that applies:
        taken: Gateway handed the original to the new core. It settles it as
        cancelled and keeps the receipt in `new_core_journal`; it was sent.
        carried: a later packet took in the original that was never sent
        itself. Gateway decides it in Store::late_context_status, one original
        at a time; this reads the same receipt and packet for a whole page.
        This copy goes away with that engine.
        received: the native session has it and works on it, although Gateway
        settles its phase only when the turn ends. Its condition is Gateway's
        own (DIRECT_PORTABLE_TELEGRAM_OUTCOME): the turn is of this same
        session, human, generation, harness and native thread.
        Otherwise, its phase.
        """
        named = sorted({value for value in named if isinstance(value, str)})
        if not named:
            return {}
        if db is None:
            with closing(readonly(self.receiver['db_path'])) as db:
                return self.instructions_now(named, db)
        return {row[0]: {'status': row[1], 'local_turn': row[2]} for row in db.execute(f'''SELECT i.id,CASE
                WHEN json_type(i.doc,'$.new_core_journal')='object' THEN 'taken'
                WHEN EXISTS(SELECT 1 FROM interaction_instructions p
                    WHERE p.id=json_extract(i.doc,'$.late_context.instruction')
                      AND (p.phase='accepted' OR json_extract(p.doc,'$.native_input_accepted')=1)) THEN 'carried'
                WHEN i.phase='submitting' AND json_extract(i.doc,'$.native_input_accepted')=1
                    AND EXISTS(SELECT 1 FROM turns t
                      JOIN conversation_entry_generations g ON g.session_id=t.session_id AND g.generation=t.execution_generation
                      WHERE t.id=json_extract(i.doc,'$.local_turn') AND t.session_id=i.session_id
                        AND t.from_user_id=json_extract(i.doc,'$.human_id') AND t.status='running'
                        AND t.execution_harness=json_extract(i.doc,'$.target_execution.harness')
                        AND t.native_thread_id=json_extract(i.doc,'$.native_thread')) THEN 'received'
                ELSE i.phase END,json_extract(i.doc,'$.local_turn')
            FROM interaction_instructions i WHERE i.id IN ({','.join('?' * len(named))})
              AND json_extract(i.doc,'$.human_id')=?''', (*named, self.human))}

    def routed_now(self, routes):
        return self.instructions_now(route.get('instruction') for route in routes if isinstance(route, dict))

    def input_instructions(self, *values):
        """Every instruction an original names: its route and each one it could be tried again with."""
        return self.routed_now(route for value in values for route in (value.get('routing'), *(value.get('recoveries') or [])))

    def input_now(self, value):
        """The receipt of a written original. A failed read here says nothing about the writing."""
        value = self.decorate_input(value)
        try:
            value['instructions'] = self.input_instructions(value)
        except (sqlite3.Error, OSError):
            pass
        return value

    def conversation_inputs(self, before=0, direction='before'):
        if type(before) is not int or not 0 <= before <= 2**63 - 1:
            raise ValueError('Invalid input history cursor')
        if direction not in ('before', 'after'):
            raise ValueError('Invalid input history direction')
        self.retire_voice_captures()
        page = self.presentation(f'input list {before} {direction}')
        for item in page['items']:
            self.decorate_input(item,page.get('routing_choices'),page['entry_binding'],page['binding'])
        page['instructions'] = self.input_instructions(*page['items'])
        return page

    def conversation_input_status(self, ident):
        value = self.decorate_input(self.presentation(f'input status {self.input_id(ident)}'))
        value['instructions'] = self.input_instructions(value)
        self.retire_voice_capture(value)
        return value

    def retire_voice_captures(self):
        """Before a list, every stored clip whose words are committed.

        A list item cannot do it: it carries a preview and no text to prove it by.
        One that a full archive refuses says nothing about the next one. A failure
        here never changes the list.
        """
        try:
            names = [path.name for path in Path(str(self.receiver['db_path'])+'.voice').iterdir()]
            with closing(readonly(self.receiver['db_path'])) as db:
                rows = [row for name in names for row in db.execute(
                    'SELECT id,phase,doc FROM conversation_inputs WHERE id=? AND human_id=?', (name, self.human))]
            retention = getattr(self, 'media_retention', None)
            for ident, phase, doc in rows:
                doc = json.loads(doc)
                value = {'id':ident, 'phase':phase, 'text':doc.get('text'), 'voice':doc.get('voice') or {},
                    'entry_binding':[doc.get(k) for k in ('human', 'entry', 'session', 'native')]}
                # A held clip that no archive can take is not even read.
                if value['voice'].get('preserve_original') is True and not (retention and retention.selected(value)):
                    continue
                self.retire_voice_capture(value)
        except FileNotFoundError:
            pass
        except (OSError, sqlite3.Error, ValueError, KeyError, TypeError, AttributeError):
            import logging
            logging.getLogger(__name__).warning('Committed voice cleanup deferred')

    @staticmethod
    def committed_voice(value):
        """The digest of the clip whose matching transcript this original has, if any."""
        voice = value.get('voice') or {}
        proof = voice.get('transcription') or {}
        # The intent requires both a transcript and an observed admission.
        # A disagreement or unconfirmed write retains the original bytes.
        if voice.get('avatar_interrupt') is True and value.get('phase') != 'accepted':
            return None
        digest = voice.get('audio_sha256')
        if (not isinstance(value.get('text'), str) or not value['text'].strip()
                or proof.get('capture_id') != value['id']
                or not isinstance(digest, str) or len(digest) != 64
                or proof.get('audio_sha256') != digest
                or not proof.get('committed_at')):
            return None
        return digest

    def retire_voice_capture(self, value):
        """Dispose only this receiver's clip after its matching durable transcript.

        Admission/delivery may still be pending: the retained transcript is the
        input from this point. A failed cleanup never changes admission or ASR.
        Status reads and lists also finish cleanup interrupted by a process exit.
        The last look and the unlink share the store's admission lock with every
        process that publishes a clip; when it is busy, a later read does it.
        """
        try:
            voice = value.get('voice') or {}
            ident = self.input_id(value['id'])
            digest = self.committed_voice(value)
            if digest is None:
                return False
            directory = Path(str(self.receiver['db_path'])+'.voice')
            info = directory.lstat()
            if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
                return False
            path = directory / ident
            fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
            with os.fdopen(fd, 'rb') as source:
                info = os.fstat(source.fileno())
                if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid()
                        or info.st_mode & 0o077 or not 0 < info.st_size <= 20*1024*1024
                        or hashlib.sha256(source.read(20*1024*1024+1)).hexdigest() != digest):
                    return False
                retention = getattr(self, 'media_retention', None)
                receipt = None
                if retention:
                    source.seek(0)
                    receipt = retention.retain(value, 'human', voice.get('mime', 'application/octet-stream'), source.read(20*1024*1024+1))
                if voice.get('preserve_original') is True and receipt is None:
                    # Removing/changing the capture selection cannot retire a
                    # hold already committed for this exact original.
                    value['media_retention'] = {'state':'pending', 'original_retained':True,
                        'message':'Original audio saved; archive handoff is pending. The protected receiver store remains bounded.'}
                    return False
                with closing(readonly(self.receiver['db_path'])) as db:
                    db.execute('PRAGMA busy_timeout=0')  # An upload may wait for this lock.
                    with lock(directory / 'admission.lock'):
                        row = db.execute('SELECT phase,doc FROM conversation_inputs WHERE id=?', (ident,)).fetchone()
                        if row is None:
                            return False
                        stored = {**json.loads(row[1]), 'id':ident, 'phase':row[0]}
                        current = path.lstat()
                        if (self.committed_voice(stored) != digest
                                or any(getattr(current, k) != getattr(info, k)
                                       for k in ('st_dev', 'st_ino', 'st_size', 'st_mtime_ns'))
                                or receipt is None and stored['voice'].get('preserve_original') is True
                                or receipt is not None and not retention.has(receipt)):
                            return False
                        path.unlink()
                sync_directory(directory)
            return True
        except (FileNotFoundError, RenderError):
            return False
        except RetentionUnavailable:
            value['media_retention'] = {'state':'pending', 'original_retained':True, 'message':'Original audio saved; archive handoff is pending. The protected receiver store remains bounded.'}
            return False
        except (OSError, sqlite3.Error, ValueError, KeyError, TypeError):
            # Cleanup cannot turn an already committed input into a failed or
            # replayable submission. No clip paths or content enter the log.
            import logging
            logging.getLogger(__name__).warning('Committed voice cleanup deferred')
            return False

    def conversation_input_trace(self, ident):
        value = self.presentation(f'input trace {self.trace_id(ident)}')
        value['instructions'] = self.routed_now(value.get('routes') or [])
        return value

    def conversation_input_trace_results(self, ident, instruction, before):
        if type(before) is not int or not 0 <= before <= 2**63-1:
            raise ValueError('Invalid trace result cursor')
        return self.presentation(f'input trace-results {self.trace_id(ident)} {self.input_id(instruction)} {before}')

    def conversation_input_trace_result(self, ident, source):
        if not isinstance(source,str) or not source.startswith('delivery:'):
            raise ValueError('Select a canonical delivery')
        selected='delivery:'+self.input_id(source.removeprefix('delivery:'))
        return self.presentation(f'input trace-result {self.trace_id(ident)} {selected}')

    @classmethod
    def trace_id(cls, ident):
        if isinstance(ident,str) and ident.startswith('telegram:'):
            value=ident.removeprefix('telegram:')
            if (not value.isascii() or not value.isdigit() or str(int(value))!=value
                    or not 0 <= int(value) <= 2**63-1):
                raise ValueError('Invalid Telegram trace identity')
            return ident
        return cls.input_id(ident)

    STREAM = 'daimon.gateway-stream/v1'
    STREAM_PAGE = 256

    # Statuses that the page shows as messages (HANDOFFS and the acknowledgement in integrator-stream.js).
    SHOWN_HANDOFFS = ('handoff_acknowledgement', 'portable_handoff_input', 'portable_report_request', 'handoff_request')

    def stream_activity(self, db, sessions):
        """{session: when its latest message that the page shows was written}, whichever engine wrote it.

        The latest by its own time: a delivery settled late is recorded late, with
        the time it was written. The last 20 are enough for that, and spare
        reading the whole stream for each list.
        """
        told = {}
        try:
            for session in sessions:
                at = db.execute(f"""SELECT MAX(at) FROM (SELECT at FROM integrator_stream
                    WHERE human_id=? AND session_id=? AND (trim(coalesce(text,''))<>'' OR json_array_length(doc,'$.files')>0) AND CASE kind
                        WHEN 'original' THEN json_extract(doc,'$.role') IN ('human','peer')
                        WHEN 'reply' THEN coalesce(json_extract(doc,'$.internal'),0)=0
                        ELSE source='topic_publications' AND json_extract(doc,'$.kind') IN ({','.join('?' * len(self.SHOWN_HANDOFFS))}) END
                    ORDER BY seq DESC LIMIT 20)""", (self.human, session, *self.SHOWN_HANDOFFS)).fetchone()[0]
                if at is not None:
                    told[session] = timestamp(at)
        except sqlite3.OperationalError:  # A Gateway without the stream: only its own activity is known.
            return {}
        return told

    def integrator_stream(self, after=0, limit=STREAM_PAGE, before=None, topic=None):
        """stream.events: the paired owner's integrator stream after a sequence.

        Gateway records every original, reply and status of every topic in one
        per-human stream at ingest time (SQLite triggers are its only writer).
        This read is read-only and returns only the paired owner's own events,
        oldest first; topic is the owner's topic identity when the event's
        session is one of the owner's bindings.

        With before (additive), the page is the latest events with a smaller
        sequence (before=0: the newest events), still oldest first; its
        before is the page's first sequence and earlier tells whether older
        events exist. after and more keep their meaning for following.
        With before, topic (the owner's topic identity) keeps only the events
        of that topic, and the page names it.

        instructions tells where the instructions the page names stand now;
        the events are the history and stay as recorded.
        """
        if type(after) is not int or not 0 <= after <= 2**63 - 1:
            raise ValueError('Invalid stream cursor')
        if before is not None and (type(before) is not int or not 0 <= before <= 2**63 - 1 or after):
            raise ValueError('Invalid stream cursor')
        if type(limit) is not int or not 1 <= limit <= self.STREAM_PAGE:
            raise ValueError('Invalid stream page')
        if not self.authorized(self.human):
            raise ProviderUnavailable('Integrator stream is not available for this account')
        topics = {row['id']: self.identity(row) for row in self.bindings()}
        if topic is not None:
            only = next((session for session, identity in topics.items() if identity == topic), None)
            if before is None or only is None:
                raise ValueError('Invalid stream topic')
        with closing(readonly(self.receiver['db_path'])) as db:
            try:
                if before is None:
                    rows = db.execute('''SELECT *
                        FROM integrator_stream WHERE human_id=? AND seq>? ORDER BY seq LIMIT ?''',
                        (self.human, after, limit + 1)).fetchall()
                else:
                    rows = db.execute(f'''SELECT *
                        FROM integrator_stream WHERE human_id=? AND seq<?{'' if topic is None else ' AND session_id=?'}
                        ORDER BY seq DESC LIMIT ?''',
                        (self.human, before or 2**63 - 1, *(() if topic is None else (only,)), limit + 1)).fetchall()
                    earlier = len(rows) > limit
                    rows = rows[:limit][::-1]
                    newest = rows[-1]['seq'] if rows else max(before - 1, 0)
                    later = db.execute('SELECT 1 FROM integrator_stream WHERE human_id=? AND seq>? LIMIT 1',
                                       (self.human, newest)).fetchone() is not None
                docs = {}
                for row in rows[:limit]:
                    try:
                        doc = json.loads(row['doc']) if row['doc'] is not None else None
                    except ValueError:
                        doc = None
                    docs[row['seq']] = doc if isinstance(doc, dict) else None
                now = self.instructions_now([doc.get('instruction') for doc in docs.values() if doc], db)
            except sqlite3.OperationalError:
                raise ProviderUnavailable('Integrator stream unavailable') from None
        items = []
        for row in rows[:limit]:
            text, doc = self.stream_told(row, docs[row['seq']])
            items.append({'seq': row['seq'], 'topic': topics.get(row['session_id']),
                          'session_id': row['session_id'], 'kind': row['kind'], 'source': row['source'],
                          'key': row['source_key'], 'at': row['at'], 'text': text, 'doc': doc})
        if before is not None:
            return {'schema': self.STREAM, 'items': items, 'instructions': now, 'after': newest, 'more': later,
                    'before': items[0]['seq'] if items else before, 'earlier': earlier,
                    **({} if topic is None else {'topic': topic})}
        return {'schema': self.STREAM, 'items': items, 'instructions': now,
                'after': items[-1]['seq'] if items else after, 'more': len(rows) > limit}

    @staticmethod
    def stream_told(row, doc):
        """What an event says to whoever reads it, as Gateway's own page: all its words.

        Of one that has only their start, that start, which says so and offers no more.
        """
        text, whole = row['text'], row['whole'] if 'whole' in row.keys() else None
        if whole is not None:
            return whole, None if doc is None else {**{k: v for k, v in doc.items() if k != 'cut'}, 'chars': len(whole)}
        if doc and doc.get('only_start') is True and text:
            return text[:3998] + '…', doc
        return text, doc

    def stream_event(self, seq, db):
        """One event of the paired owner's stream; the permission is that of stream.events."""
        if type(seq) is not int or not 0 < seq <= 2**63 - 1:
            raise ValueError('Invalid stream event')
        if not self.authorized(self.human):
            raise ProviderUnavailable('Integrator stream is not available for this account')
        row = db.execute('SELECT * FROM integrator_stream WHERE seq=? AND human_id=?', (seq, self.human)).fetchone()
        if row is None:
            raise ValueError('No such stream event')
        try:
            doc = json.loads(row['doc'] or '{}')
        except ValueError:
            doc = None
        return dict(row), doc if isinstance(doc, dict) else {}

    def stream_text(self, seq):
        """event.text: the whole text of one event. A page has it too; one of an earlier release may have cut it."""
        with closing(readonly(self.receiver['db_path'])) as db:
            row, doc = self.stream_event(seq, db)
            text, whole = row['text'] or '', row.get('whole')
            if row['source'] == 'audit_log':  # what the Gateway shows on its own is whole in its own row
                kept = db.execute("SELECT json_extract(details_json,'$.text') FROM audit_log WHERE id=? AND action='canonical_routing_notice'",
                                  (row['source_key'],)).fetchone()
                whole = kept[0] if kept else None
            if whole is None and (doc.get('cut') or len(text) >= 4000):
                raise LookupError('The whole text is not here')
        return {'schema': self.STREAM, 'seq': seq, 'text': text if whole is None else whole}

    MAX_STREAM_FILE = 50_000_000  # As the core's own bound of a file that it sends.

    def stream_message_part(self, source, revision, offset):
        """One spoken window of a reply of the new core, from its own event.

        The revision is the digest of the whole visible text, so a reply that
        changed is not heard as the one that was selected. As with
        session_message_part, HTTP requires the session-workspace grant.
        """
        from .session_view import _conversation_answer
        seq = int(source[len('stream:'):])
        try:
            with closing(readonly(self.receiver['db_path'])) as db:
                row, doc = self.stream_event(seq, db)
            # Where the general has no native thread, what the new core says is a notice of the Gateway.
            noticed = row['source'] == 'audit_log' and doc.get('kind') == 'original_notice'
            # Where a Gateway has only the app, the general's answers are those of its own turns; the event names their Topic by its session.
            turned = row['source'] in ('turns', 'interaction_native_messages', 'interaction_results') and not doc.get('internal')
            if row['kind'] != 'reply' or not (noticed or turned) and (row['source'] != 'core_deliveries' or doc.get('kind') not in ('answer', 'progress')):
                raise ProviderUnavailable('Selected reply has nothing to hear')
            text = _conversation_answer(self.stream_text(seq)['text'])
        except (LookupError, sqlite3.Error):
            raise ProviderUnavailable('Selected reply is unavailable') from None
        if hashlib.sha256(text.encode()).hexdigest() != revision or offset >= len(text):
            raise ProviderUnavailable('Selected reply changed')
        if noticed:
            chat, thread = doc['origin']['chat_id'], doc['origin']['thread_id']
        elif turned:
            chat, thread = next(((r['chat_id'], r['thread_id']) for r in self.bindings() if r['id'] == row['session_id']), (None, None))
            if chat is None:
                raise ProviderUnavailable('Selected reply is of no current conversation')
        else:
            chat, _, thread = row['source_key'].split('/')[1].rpartition(':')
            chat, thread = int(chat), int(thread) if thread else None
        title = next((r['session_title'] for r in self.bindings() if (r['chat_id'], r['thread_id']) == (chat, thread)), None)
        said = text[offset:offset + 1600]
        end = offset + len(said)
        return {'schema': 'telecodex.presentation-part/v1', 'id': source, 'revision': revision,
            'kind': 'session_message', 'label': str(title or 'Conversation')[:200],
            'entry_binding': [self.human, {'chat_id': chat, 'thread_id': thread}, row['session_id'], revision],
            'text': said, 'offset': offset, 'next_offset': end if end < len(text) else None,
            'line_start': opens_block(text, offset),
            'current': True, 'playback': 'not_observed'}

    def stream_file(self, seq, sha256):
        """file.read: a file of one event and its bytes, by the digest that the event names."""
        from .files import read_kept
        with closing(readonly(self.receiver['db_path'])) as db:
            _, doc = self.stream_event(seq, db)
        ref = next((f for f in doc.get('files') or [] if f['sha256'] == sha256), None)
        if ref is None:
            raise ValueError('The event has no such file')
        # What was uploaded with an original is beside the Gateway's store too, and there before the
        # core of its topic asked for it.
        for store in ((self.receiver.get('engine_flag') or {}).get('store'), self.receiver['db_path']):
            try:
                if store:
                    return ref, read_kept(store, ref['sha256'], ref['bytes'], self.MAX_STREAM_FILE)
            except (OSError, ValueError):
                continue
        raise LookupError('The file is no longer kept')

    def stream_look(self):
        """What one notice channel sees of the store, over a connection of its own."""
        return StreamLook(self.receiver['db_path'], self.human)

    def stream_instructions(self, named):
        """stream.events for instructions already read: only where they stand now."""
        if not named or len(named) > self.INSTRUCTION_READ:
            raise ValueError('Invalid instruction selection')
        for ident in named:
            self.input_id(ident)
        if not self.authorized(self.human):
            raise ProviderUnavailable('Integrator stream is not available for this account')
        return {'schema': self.STREAM, 'instructions': self.instructions_now(named)}

    def conversation_telegram_inputs(self, before=0, direction='before'):
        if type(before) is not int or not 0 <= before <= 2**63-1 or direction not in ('before','after'):
            raise ValueError('Invalid Telegram observation cursor')
        page = self.presentation(f'input telegram-list {before} {direction}')
        # Its portable phase is that of the instruction in the topic it was written in.
        updates = [item['sequence'] for item in page['items'] if item.get('portable_phase') is not None]
        with closing(readonly(self.receiver['db_path'])) as db:
            named = dict(db.execute(f'''SELECT s.update_id,i.id FROM interaction_sources s
                JOIN interaction_instructions i ON i.input_id=s.id
                JOIN sessions w ON w.id=i.session_id AND w.chat_id=s.origin_chat AND w.thread_id=s.origin_thread
                WHERE s.human_id=? AND s.channel LIKE 'telegram:%'
                  AND s.update_id IN ({','.join('?' * len(updates))})''', (self.human, *updates))) if updates else {}
            page['instructions'] = self.instructions_now(named.values(), db)
        for item in page['items']:
            if item['sequence'] in named:
                item['instruction'] = named[item['sequence']]
        return page

    def conversation_trace_text(self, ident, source, offset):
        max_offset = 65536 if source == 'claude-reply' else 32768
        if type(offset) is not int or not 0 <= offset <= max_offset:
            raise ValueError('Invalid trace text offset')
        selected = source if source in ('original', 'claude-reply') else self.input_id(source)
        return self.presentation(f'input trace-text {self.trace_id(ident)} {selected} {offset}')

    @classmethod
    def clarification_source(cls, value, choices=None, entry_binding=None, binding=None):
        if (value.get('clarifiable') is not True or value.get('phase')!='awaiting_target'
                or value.get('retired') is not False or value.get('routing')):
            return None
        ident = cls.input_id(value['id'])
        choices = value.get('routing_choices') if choices is None else choices
        if not isinstance(choices,list) or len(choices)>128:
            raise ProviderUnavailable('Destination choices unavailable')
        if any(not isinstance(item,dict) or 'label' not in item for item in choices):
            raise ProviderUnavailable('Destination labels unavailable')
        labels = [item['label'] for item in choices]
        if any(not isinstance(label,str) or not label.strip() or len(label)>200 for label in labels):
            raise ProviderUnavailable('Destination labels unavailable')
        original = value.get('text',value.get('preview'))
        if not isinstance(original,str) or not original.strip():
            raise ProviderUnavailable('Pending original unavailable')
        selected = value.get('entry_binding') if entry_binding is None else entry_binding
        generation = value.get('binding') if binding is None else binding
        import re
        if (not isinstance(selected,list) or len(selected)!=4 or not isinstance(generation,str)
                or not re.fullmatch('[a-f0-9]{64}',generation)):
            raise ProviderUnavailable('Pending conversation generation unavailable')
        excerpt = original[:240]+('…' if len(original)>240 else '')
        text = f'Where should I send your message: “{excerpt}”?'
        if labels:
            text += (' Some available conversations are: ' if len(labels)>8 else ' Available conversations are: ')+', '.join(labels[:8])+'.'
        text += ' You can name a conversation or discuss a different task.'
        view = {'id':'input:'+ident,'kind':'route_clarification','label':'Destination needed',
            'entry_binding':selected[:3]+[generation],
            'pending_input':ident,'text':text,'current':True,'playback':'not_observed'}
        view['revision'] = hashlib.sha256(json.dumps([view,choices],sort_keys=True,ensure_ascii=False,separators=(',',':')).encode()).hexdigest()
        return view

    @classmethod
    def decorate_input(cls, value, choices=None, entry_binding=None, binding=None):
        source = cls.clarification_source(value,choices,entry_binding,binding)
        if source is not None:
            value['clarification'] = {k:source[k] for k in ('id','revision','kind','label','current')}
        return value

    def conversation_foreground_retain(self, body):
        """Server-owned text retention; no ordinary work submission or routing."""
        if (not isinstance(body, dict) or not {'binding','id','text','dialogue_id'} <= set(body)
                or set(body)-{'binding','id','text','dialogue_id','capture_questions'}
                or not isinstance(body['binding'],str) or not re.fullmatch('[a-f0-9]{64}',body['binding'])
                or not isinstance(body['text'],str) or not body['text'].strip()
                or len(body['text'].encode())>32768 or '\0' in body['text']):
            raise ValueError('Select one bounded foreground original')
        self.input_id(body['id']);self.input_id(body['dialogue_id'])
        self.check_capture_questions(body.get('capture_questions'))
        return self.decorate_input(self.presentation('input foreground retain '+json.dumps(body,ensure_ascii=False)))

    def prepare_native_voice(self, binding):
        """Explicit voice entry only: initialize an empty own native context, no input."""
        value=self.presentation('input voice capabilities')
        entry=value.get('entry_binding')
        if (value.get('binding')!=binding or value.get('voice_available') is not True
                or not isinstance(entry,list) or len(entry)!=4 or entry[0]!=self.human):
            raise ProviderUnavailable('Configured voice entry unavailable or changed')
        if entry[3] not in (None,''):return
        self.presentation('input voice native initialize '+json.dumps({'binding':binding}))

    def public_live_binding(self, binding):
        """Resolve the integrating owner without borrowing Codex voice entitlement."""
        return self._voice_binding(binding, native=False)

    def public_live_integrator_context(self, frozen, max_bytes=16384):
        """Fresh current integrator conversation; existing observer, no work start."""
        if self.public_live_binding(frozen['binding'])!=frozen:
            raise ProviderUnavailable('Current integrator context owner changed')
        from .integrator_startup import read, integrating_sources
        if type(max_bytes) is not int or not 3072<=max_bytes<=24576:
            raise ValueError('Current integrator context needs semantic preparation')
        deadline=time.monotonic()+12
        def check():
            if time.monotonic()>=deadline:
                raise ProviderUnavailable('Current integrator context preparation deadline reached')
        native=Native(self.receiver['codex'].get('binary','codex'))
        try:
            result=read(native,frozen['native_thread'],max_bytes=max_bytes//2,check=check)
        finally:native.close()
        result['integrating_sources']=integrating_sources(self,frozen,max_bytes=max_bytes//2-256,check=check)
        if self.public_live_binding(frozen['binding'])!=frozen:
            raise ProviderUnavailable('Current integrator context owner changed during read')
        return result

    def heartbeat_status(self):
        """Read the existing configured owner console; never activate attention."""
        self.assert_binding()
        profile=self.receiver.get('interaction',{})
        if profile.get('human_id')!=self.human or not self.authorized(self.human):
            raise ProviderUnavailable('Heartbeat owner is unavailable')
        value=control(self.receiver['session_control']['socket_path'],None,'heartbeat status')
        self.assert_binding()
        if (not self.authorized(self.human) or value.get('schema')!='telecodex.heartbeat-control/v1'
                or type(value.get('admission_paused')) is not bool
                or type(value.get('generation')) is not int or not 0<=value['generation']<=2**53-1):
            raise ProviderUnavailable('Heartbeat status is unavailable')
        return value

    def heartbeat_control(self, body):
        """One conditional owner write. Never configure resources or retry a send."""
        if not isinstance(body,dict):
            raise ValueError('Select an exact heartbeat action')
        action=body.get('action')
        keys={'action','paused','generation'}
        if action=='set_lane_paused':keys|={'lane','global_generation'}
        if (action not in ('set_paused','set_lane_paused') or set(body)!=keys
                or type(body.get('paused')) is not bool
                or any(type(body.get(k)) is not int or not 0<=body[k]<=2**53-1
                       for k in keys & {'generation','global_generation'})
                or action=='set_lane_paused' and body.get('lane')!='messaging'):
            raise ValueError('Select an exact heartbeat action')
        current=self.heartbeat_status()  # Also rechecks the current actor/binding.
        caps=current.get('controls')
        kind='conditional_global' if action=='set_paused' else 'conditional_lane'
        if (not isinstance(caps,dict) or caps.get('schema')!='telecodex.heartbeat-controls/v1'
                or caps.get(kind) is not True or not isinstance(caps.get('actions'),list)
                or action not in caps['actions']):
            raise ProviderUnavailable('Conditional heartbeat controls unavailable')
        if action=='set_paused':
            if current['generation']!=body['generation']:
                raise ValueError('Heartbeat state changed; refresh')
            command=f"heartbeat {'pause' if body['paused'] else 'resume'} {body['generation']}"
        else:
            lanes=current.get('lanes')
            lane=lanes.get('messaging') if isinstance(lanes,dict) else None
            if (not isinstance(lane,dict) or lane.get('supported') is not True or type(lane.get('paused')) is not bool
                    or type(lane.get('generation')) is not int
                    or lane.get('generation')!=body['generation']
                    or current['generation']!=body['global_generation']):
                raise ValueError('Heartbeat lane changed or unavailable; refresh')
            command=f"heartbeat {'pause-lane' if body['paused'] else 'resume-lane'} messaging {body['global_generation']} {body['generation']}"
        self.assert_binding()
        if not self.authorized(self.human):raise ProviderUnavailable('Heartbeat owner unavailable')
        value=control(self.receiver['session_control']['socket_path'],None,command)
        self.assert_binding()
        if not self.authorized(self.human):raise ProviderUnavailable('Heartbeat owner unavailable')
        return value

    def codex_voice_binding(self, binding):
        """Resolve the current integrating thread and native voice entitlement."""
        return self._voice_binding(binding, native=True)

    def _voice_binding(self, binding, *, native):
        if not isinstance(binding,str) or not re.fullmatch('[a-f0-9]{64}',binding):
            raise ValueError('Select a frozen native voice binding')
        value=self.presentation('input voice native capabilities')
        entry=value.get('entry_binding')
        if (value.get('binding')!=binding or native and value.get('native_codex_voice')!='v1'
                or not isinstance(entry,list) or len(entry)!=4
                or entry[0]!=self.human or not isinstance(entry[3],str)
                or not re.fullmatch('[A-Za-z0-9_-]{1,128}',entry[3])):
            raise ProviderUnavailable('Native Codex voice owner is unavailable or changed')
        return {'binding':binding,'entry_binding':entry,'native_thread':entry[3]}

    def codex_voice_transcripts(self,frozen,sessions):
        """Reconcile retained voice only from the exact enrolled native root."""
        if self.codex_voice_binding(frozen['binding'])!=frozen:
            raise ProviderUnavailable('Native voice ownership changed')
        with closing(readonly(self.native_home/'state_5.sqlite'))as db:
            row=db.execute('SELECT rollout_path FROM threads WHERE id=? AND archived=0',
                (frozen['native_thread'],)).fetchone()
        if row is None:raise ProviderUnavailable('Native voice history is unavailable')
        path=Path(row['rollout_path']).resolve()
        if not path.is_relative_to((self.native_home/'sessions').resolve()):
            raise ProviderUnavailable('Native voice history is outside its root')
        meta=path.stat()
        from .codex_voice_history import native_transcripts
        result=native_transcripts(path,frozen['native_thread'],sessions,expected_file=(meta.st_dev,meta.st_ino))
        if self.codex_voice_binding(frozen['binding'])!=frozen:
            raise ProviderUnavailable('Native voice ownership changed during recovery')
        with closing(readonly(self.native_home/'state_5.sqlite'))as db:
            current=db.execute('SELECT rollout_path FROM threads WHERE id=? AND archived=0',
                (frozen['native_thread'],)).fetchone()
        if current is None or Path(current['rollout_path']).resolve()!=path:
            raise ProviderUnavailable('Native voice history binding changed')
        return result

    def codex_voice_memory(self,frozen,text,checkpoint=None):
        """Canonical context proof for the exact current enrolled native owner."""
        if self.codex_voice_binding(frozen['binding'])!=frozen:
            raise ProviderUnavailable('Native voice ownership changed')
        with closing(readonly(self.native_home/'state_5.sqlite'))as db:
            row=db.execute('SELECT rollout_path FROM threads WHERE id=? AND archived=0',
                (frozen['native_thread'],)).fetchone()
        if row is None:raise ProviderUnavailable('Native memory source unavailable')
        path=Path(row['rollout_path']).resolve()
        if not path.is_relative_to((self.native_home/'sessions').resolve()):
            raise ProviderUnavailable('Native memory source is outside its root')
        meta=path.stat()
        from .codex_voice_history import native_memory_proof
        proof=native_memory_proof(path,frozen['native_thread'],text,checkpoint,expected_file=(meta.st_dev,meta.st_ino))
        if self.codex_voice_binding(frozen['binding'])!=frozen:
            raise ProviderUnavailable('Native memory ownership changed')
        with closing(readonly(self.native_home/'state_5.sqlite'))as db:
            current=db.execute('SELECT rollout_path FROM threads WHERE id=? AND archived=0',
                (frozen['native_thread'],)).fetchone()
        if current is None or Path(current['rollout_path']).resolve()!=path:
            raise ProviderUnavailable('Native memory source binding changed')
        return proof

    def codex_voice_collect(self, frozen, native_turn):
        """Collect an already admitted native voice turn; never submit its input."""
        if (not isinstance(frozen,dict) or set(frozen)!={'binding','entry_binding','native_thread'}
                or not isinstance(native_turn,str) or not re.fullmatch('[A-Za-z0-9_-]{1,128}',native_turn)):
            raise ValueError('Select an observed native voice writer')
        if self.codex_voice_binding(frozen['binding'])!=frozen:
            raise ProviderUnavailable('Native voice ownership changed')
        value=self.presentation('input voice native attach '+json.dumps({
            'binding':frozen['binding'],'native_thread':frozen['native_thread'],'native_turn':native_turn}))
        if (value.get('binding')!=frozen['binding'] or value.get('entry_binding')!=frozen['entry_binding']
                or value.get('native_turn')!=native_turn
                or value.get('state') not in ('collecting','pending','not_current','attachment_queued')):
            raise ProviderUnavailable('Native voice collection is unconfirmed')
        return value

    def codex_voice_current(self, frozen):
        """Observe admitted work at a voice boundary without starting anything."""
        if self.codex_voice_binding(frozen['binding'])!=frozen:
            raise ProviderUnavailable('Native voice ownership changed')
        value=self.presentation('input voice native current')
        turn=value.get('native_turn')
        if (value.get('binding')!=frozen['binding'] or value.get('entry_binding')!=frozen['entry_binding']
                or value.get('native_codex_voice')!='v1'
                or turn is not None and (not isinstance(turn,str)or not re.fullmatch('[A-Za-z0-9_-]{1,128}',turn))):
            raise ProviderUnavailable('Native writer observation unavailable')
        return turn

    def conversation_foreground_delegate(self, body):
        """One immutable source-bound formulation to the existing integrator."""
        if (not isinstance(body,dict) or set(body) not in ({'binding','id','intent_id','formulation','source_ids'}, {'binding','id','intent_id','formulation','source_ids','live_window'})
                or not isinstance(body['binding'],str) or not re.fullmatch('[a-f0-9]{64}',body['binding'])
                or not isinstance(body['formulation'],str) or not body['formulation'].strip()
                or len(body['formulation'].encode())>8192 or '\0' in body['formulation']
                or not isinstance(body['source_ids'],list) or not 1<=len(body['source_ids'])<=(32 if 'live_window' in body else 8)
                or any(not isinstance(i,str) for i in body['source_ids'])
                or len(set(body['source_ids']))!=len(body['source_ids']) or body['id'] not in body['source_ids']):
            raise ValueError('Select a bounded attributed foreground formulation')
        if 'live_window' in body:
            window=body['live_window']
            if (not isinstance(window,dict) or set(window)!={'path','proof'}
                    or not isinstance(window['path'],str) or not Path(window['path']).is_absolute()
                    or not isinstance(window['proof'],dict)):
                raise ValueError('Select one source-bound Live input window')
        self.input_id(body['id']);self.input_id(body['intent_id'])
        for source in body['source_ids']:self.input_id(source)
        return self.decorate_input(self.presentation('input foreground delegate '+json.dumps(body,ensure_ascii=False)))

    def conversation_foreground_originals(self, dialogue, binding, before=0):
        """One bounded page of this live dialogue's exact owned source references."""
        self.input_id(dialogue)
        if (not isinstance(binding,str) or not re.fullmatch('[a-f0-9]{64}',binding)
                or type(before) is not int or not 0<=before<=2**63-1):
            raise ValueError('Select the bounded foreground source scope')
        page=self.presentation(f'input list {before} before')
        if page['binding']!=binding:
            raise ProviderUnavailable('Foreground original binding changed')
        sources=[{'id':row['id'],'phase':row['phase'],'capture_order':row.get('capture_order'),
                  'text_excerpt':row.get('preview','')[:200],'excerpt_bounded':True,
                  'voice':bool(row.get('voice'))}
                 for row in page['items'] if row.get('foreground_dialogue')==dialogue]
        return {'kind':'foreground_originals','sources':sources,'before':page.get('cursor'),
                'more':page.get('more',False),'source_data':True,
                'meaning':'References to retained human originals; excerpts are bounded. Captured/preparing originals are not ready for delegation. Retention or native acceptance does not establish work completion.'}

    def conversation_live_context(self,body):
        """Server-owned semantic producer; one request, never an audio/work retry."""
        if not isinstance(body,dict) or body.get('action') not in ('open','sync','close','checkpoint_needed','guidance','guidance_begin','guidance_outcome','rollover_read','rollover_commit','rollover_status','rollover_abort','pin_read','resume_read'):
            raise ValueError('Select a server-owned Live context operation')
        self.input_id(body.get('dialogue'));self.input_id(body.get('generation'))
        if len(json.dumps(body,ensure_ascii=False).encode())>131072:
            raise ValueError('Live context batch exceeds its bound')
        return self.presentation('input foreground context '+json.dumps(body,ensure_ascii=False))

    def conversation_foreground_interpret(self, body):
        """Import an exact completed machine interpretation; no ASR/work call."""
        keys={'binding','id','dialogue_id','audio_sha256','model','text','audio_millis','transcription_millis'}
        if (not isinstance(body,dict) or set(body)!=keys
                or body.get('model')!='gpt-transcribe'
                or any(not isinstance(body.get(k),str) or not re.fullmatch('[a-f0-9]{64}',body[k])
                       for k in ('binding','audio_sha256'))
                or not isinstance(body.get('text'),str) or not body['text'].strip()
                or len(body['text'].encode())>16000 or '\0' in body['text']
                or type(body.get('audio_millis')) is not int or not 1<=body['audio_millis']<=120000
                or type(body.get('transcription_millis')) is not int or not 0<=body['transcription_millis']<=120000):
            raise ValueError('Select one exact completed public interpretation')
        self.input_id(body['id']);self.input_id(body['dialogue_id'])
        return self.decorate_input(self.presentation('input foreground interpret '+json.dumps(body,ensure_ascii=False)))

    def conversation_foreground_complete(self, ident, binding, dialogue):
        """Read a now-completed receipt for the same retained acoustic original."""
        self.input_id(ident);self.input_id(dialogue)
        if not isinstance(binding,str) or not re.fullmatch('[a-f0-9]{64}',binding):
            raise ValueError('Select the original foreground binding')
        original=self.conversation_input_status(ident)
        if original.get('foreground_dialogue')!=dialogue:
            raise ValueError('Completed foreground original belongs to another dialogue')
        value=self.decorate_input(self.presentation('input voice recover '+json.dumps({'id':ident,'binding':binding})))
        self.retire_voice_capture(value)
        return value

    def conversation_input_submit(self, body, *, private_host_access=False):
        if not isinstance(body, dict) or not {'binding','id','text'} <= set(body) or set(body)-{'binding','id','text','reply','visual','playback','files','target','client','given_ago_ms'}:
            raise ValueError('Select the conversation and provide one original message')
        self.check_client(body.get('client'))
        self.check_given_ago(body)
        if 'target' in body and (body['target'] != 'claude'
                or set(body) & {'reply', 'visual', 'playback', 'files'}):
            raise ValueError('Claude currently accepts plain text')
        self.input_id(body['id'])
        self.check_reply(body.get('reply'))
        self.check_playback(body.get('playback'))
        from .visual import check_reference
        check_reference(body.get('visual'))
        self.check_visual_original(body.get('visual'),body['id'])
        self.check_files_original(body.get('files'),body['id'])
        import re
        if (not isinstance(body['binding'], str) or not re.fullmatch('[a-f0-9]{64}', body['binding'])
                or not isinstance(body['text'], str) or not body['text'].strip() and not body.get('files')
                or '\0' in body['text'] or len(body['text'].encode('utf-8')) > (16384 if 'target' in body else 32768)):
            raise ValueError('A message must contain text and fit the selected destination')
        # The Rust journal owns idempotency and exact-source checks. No retry.
        prefix = 'input submit-human ' if private_host_access is True else 'input submit '
        try:
            value = self.presentation(prefix + json.dumps(body, ensure_ascii=False))
        except OwnerControlRefused as refusal:
            # A refusal is "not sent" only when the journal, read after the
            # reply, holds no row for this id; otherwise it stays unconfirmed.
            if refusal.reason:
                try:
                    with closing(readonly(self.receiver['db_path'])) as db:
                        existing = db.execute('SELECT 1 FROM conversation_inputs WHERE id=? AND human_id=?',
                                              (body['id'], self.human)).fetchone()
                except (OSError, sqlite3.Error):
                    existing = True
                if not existing:
                    raise SubmissionRefused(refusal.reason) from None
            raise
        return self.input_now(value)

    CLIENT_SURFACES = ('telegram', 'daimonapp', 'daimonapp-web', 'holodeck', 'voice')
    CLIENT_DEVICES = ('phone', 'tablet', 'desktop', 'headset')

    LONGEST_AGO = 10 ** 15

    def check_given_ago(self, original):
        """How long ago the person gave it. The Gateway decides what that means."""
        if 'given_ago_ms' in original and (type(original['given_ago_ms']) is not int or not 0 <= original['given_ago_ms'] <= 2 * self.LONGEST_AGO):
            raise ValueError('Say in milliseconds how long ago it was given')

    def check_client(self, value):
        """Client surface and device class reported with an original (context, not authority)."""
        if value is None:
            return
        if (not isinstance(value, dict) or not {'surface'} <= set(value) or set(value) - {'surface', 'device'}
                or value['surface'] not in self.CLIENT_SURFACES
                or 'device' in value and value['device'] not in self.CLIENT_DEVICES):
            raise ValueError('Unsupported client surface')

    def check_visual_original(self,value,ident):
        if value is None:return
        self.assert_binding()
        if not self.authorized(self.human):raise ProviderUnavailable('Conversation unavailable')
        from .visual import check_reference,read_png,png_dimensions,VisualSelectionInvalid
        with closing(readonly(self.receiver['db_path'])) as db:
            existing=db.execute('SELECT 1 FROM conversation_inputs WHERE id=? AND human_id=?',(ident,self.human)).fetchone()
        if not existing:
            check_reference(value,fresh=True)
            for image in value if isinstance(value,list) else [value]:
                path=Path(str(self.receiver['db_path'])+'.visual')/image['image_sha256']
                try:
                    data=read_png(path,image['image_sha256'])
                    if png_dimensions(data)!=(image['width'],image['height']):raise ValueError('Selected dimensions changed')
                except (ValueError,OSError):raise VisualSelectionInvalid('Selected image unavailable. Select it again.') from None

    def check_files_original(self,files,ident):
        from .files import check_reference,read_file
        check_reference(files)
        if not files:return
        self.assert_binding()
        if not self.authorized(self.human):raise ProviderUnavailable('Conversation unavailable')
        for ref in files:
            try:read_file(self.receiver['db_path'],ref)
            except (ValueError,OSError):
                with closing(readonly(self.receiver['db_path'])) as db:
                    existing=db.execute('SELECT 1 FROM conversation_inputs WHERE id=? AND human_id=?',(ident,self.human)).fetchone()
                if existing:raise
                raise SubmissionRefused(f"The file {ref['name']} is no longer kept. Attach it again.") from None

    def conversation_file_upload(self,data,ref):
        self.assert_binding()
        if not self.receiver.get('interaction') or not self.authorized(self.human):raise ProviderUnavailable('Conversation unavailable')
        from .files import retain_file
        result=retain_file(self.receiver['db_path'],data,ref)
        self.assert_binding()
        if not self.authorized(self.human):raise ProviderUnavailable('Conversation grant changed')
        return result

    def conversation_file_read(self,ident,index):
        original=self.conversation_input_status(ident)
        files=original.get('files',[])
        if type(index) is not int or not 0<=index<len(files):raise ValueError('No selected file')
        from .files import read_file
        return files[index],read_file(self.receiver['db_path'],files[index])

    def conversation_visual_upload(self, data, expected):
        import re
        if not isinstance(expected,str) or not re.fullmatch('[a-f0-9]{64}',expected):
            raise ValueError('Select immutable image bytes')
        self.assert_binding()
        if not self.receiver.get('interaction') or not self.authorized(self.human):
            raise ProviderUnavailable('Conversation unavailable')
        from .visual import retain_png
        result=retain_png(self.receiver['db_path'],data,expected)
        self.assert_binding()
        if not self.authorized(self.human):raise ProviderUnavailable('Conversation grant changed')
        return result

    def conversation_visual_image(self, ident, index=0):
        self.input_id(ident)
        original=self.conversation_input_status(ident)
        ref=original.get('visual')
        images=ref if isinstance(ref,list) else [ref] if isinstance(ref,dict) else []
        if type(index) is not int or not 0<=index<len(images):raise ValueError('No selected image')
        ref=images[index]
        from .visual import read_png
        return read_png(Path(str(self.receiver['db_path'])+'.visual')/ref['image_sha256'],ref['image_sha256'])

    @classmethod
    def check_reply(cls, value):
        import re
        if value is None: return
        if (not isinstance(value, dict) or set(value) not in ({'source', 'revision'}, {'source', 'revision', 'context_only'})
                or 'context_only' in value and value['context_only'] is not True
                or not isinstance(value['source'], str) or not value['source'].startswith(('delivery:', 'input:', 'request:', 'matrix:', 'matrix-inbox:', 'matrix-response:', 'task:', 'native:', 'session:'))
                or not isinstance(value['revision'], str) or not re.fullmatch('[a-f0-9]{64}', value['revision'])):
            raise ValueError('Select one retained original or worker result')
        if value.get('context_only') and not value['source'].startswith(('request:', 'delivery:', 'input:', 'matrix:', 'matrix-inbox:', 'matrix-response:', 'task:', 'native:')):
            raise ValueError('Context must refer to a reported conversation source')
        if value['source'].startswith(('matrix:','matrix-inbox:','matrix-response:','task:')) and not value.get('context_only'):
            raise ValueError('Matrix/task references are selected contextual evidence')
        ident=value['source'].split(':', 1)[1]
        if value['source'].startswith(('native:','session:')):
            parts=ident.split('/') if value['source'].startswith('session:') else [ident]
            if len(parts)>2 or any(not re.fullmatch('[1-9][0-9]{0,18}',part) or int(part)>2**63-1 for part in parts):
                raise ValueError('Select one retained native message')
        elif value['source'].startswith(('request:','task:')):
            if not re.fullmatch('[a-f0-9]{32}',ident):
                raise ValueError('Select one current question')
        else:
            cls.input_id(ident)

    @classmethod
    def check_playback(cls, value):
        import re
        if value is None:return
        if (not isinstance(value,dict)
                or set(value) not in ({'source','revision','segment_offset','position_millis','duration_millis','state'}, {'source','revision','segment_offset','position_millis','duration_millis','state','word_offset'})
                or not isinstance(value['source'],str) or len(value['source'])>448
                or not isinstance(value['revision'],str) or not re.fullmatch('[a-f0-9]{64}',value['revision'])
                or type(value['segment_offset']) is not int or not 0<=value['segment_offset']<=1000000
                or 'word_offset' in value and (type(value['word_offset']) is not int or not value['segment_offset']<=value['word_offset']<=min(1000000,value['segment_offset']+1600))
                or type(value['position_millis']) is not int or not 0<=value['position_millis']<=3600000
                or value['duration_millis'] is not None and (type(value['duration_millis']) is not int or not 1<=value['duration_millis']<=3600000)
                or value['state'] not in ('playing','paused','interrupted')):
            raise ValueError('Invalid bounded device playback context')
        if value['source'].startswith('live:'):
            if not re.fullmatch(r'live:[A-Za-z0-9_-]{1,128}:[A-Za-z0-9_-]{1,128}:[0-9]{1,5}:[0-9]{1,5}:[a-f0-9]{64}',value['source']):
                raise ValueError('Invalid live playback source')
            fields=value['source'].split(':');start,end=int(fields[3]),int(fields[4])
            if (str(start)!=fields[3] or str(end)!=fields[4] or not 0<end-start<=640 or end>65536
                    or value['segment_offset']!=start or value.get('word_offset',start)>end):
                raise ValueError('Invalid live playback boundary')
        elif value['source'].startswith('native:'):
            suffix=value['source'][7:]
            if not re.fullmatch('[1-9][0-9]{0,18}',suffix) or int(suffix)>2**63-1:
                raise ValueError('Invalid native playback source')
        else:cls.check_reply({'source':value['source'],'revision':value['revision'],'context_only':True})

    def conversation_input_route(self, ident, body):
        import re
        self.input_id(ident)
        if (not isinstance(body, dict) or set(body) != {'binding', 'selector'}
                or not isinstance(body['binding'], str) or not re.fullmatch('[a-f0-9]{64}', body['binding'])
                or not isinstance(body['selector'], str) or not 1 <= len(body['selector']) <= 128):
            raise ValueError('Select one destination for this original message')
        return self.input_now(self.presentation('input route '+json.dumps({**body, 'id':ident})))

    def conversation_input_retry(self, ident, body, *, paired=False):
        import re
        self.input_id(ident)
        if (not isinstance(body, dict) or set(body) != {'binding', 'instruction'}
                or not isinstance(body['binding'], str) or not re.fullmatch('[a-f0-9]{64}', body['binding'])):
            raise ValueError('Select one saved, definitely-unsent route')
        self.input_id(body['instruction'])
        prefix = 'input retry-human ' if paired is True else 'input retry '
        return self.input_now(self.presentation(prefix+json.dumps({**body, 'id':ident})))

    def conversation_voice_again(self, ident, body):
        """Ask for one new transcription of a retained clip, for the failure the person saw.

        Gateway decides: the same request twice transcribes once, and one it
        cannot take now comes back with its reason and nothing consumed.
        """
        self.input_id(ident)
        if (not isinstance(body, dict) or set(body) != {'binding', 'audio_sha256', 'asked'}
                or any(not isinstance(body[key], str) or not re.fullmatch('[a-f0-9]{64}', body[key])
                       for key in ('binding', 'audio_sha256'))
                or type(body['asked']) is not int or not 0 <= body['asked'] < 2**32):
            raise ValueError('Select one saved recording and the failure it is for')
        if self.presentation('input voice capabilities').get('voice_again') != 'v1':
            raise ProviderUnavailable('This Gateway does not transcribe a saved recording again')
        value = self.decorate_input(self.presentation('input voice recover '+json.dumps({**body, 'id':ident, 'again':True})))
        value['instructions'] = self.input_instructions(value)
        self.retire_voice_capture(value)
        return value

    @staticmethod
    def check_capture_questions(value):
        import re
        if value is None:return
        if (not isinstance(value,dict) or len(value)>32
                or any(not isinstance(k,str) or not re.fullmatch('[a-f0-9]{32}',k)
                       or not isinstance(v,str) or not re.fullmatch('[a-f0-9]{64}',v) for k,v in value.items())):
            raise ValueError('Invalid bounded capture question restriction')

    def conversation_voice_recover(self, metadata, data, dialogue):
        """Read an exact retained result; Avatar recovery never starts ASR."""
        self.input_id(dialogue);self.input_id(metadata.get('id'))
        self.assert_binding()
        if not self.authorized(self.human):raise ProviderUnavailable('Voice recovery unavailable')
        # Existence is not inferred from an unavailable native status read.
        with closing(readonly(self.receiver['db_path'])) as db:
            exists=db.execute('SELECT 1 FROM conversation_inputs WHERE id=?',(metadata['id'],)).fetchone()
        if exists:
            current=self.conversation_input_status(metadata['id'])
            if (current.get('foreground_dialogue')!=dialogue
                    or current.get('voice',{}).get('audio_sha256')!=metadata.get('audio_sha256')):
                raise ValueError('Retained Avatar original changed')
            if self.presentation('input list 0 before').get('binding')!=metadata.get('binding'):
                raise ProviderUnavailable('Original conversation binding changed')
        else:
            profiles=self.receiver.get('voice',{}).get('transcription_profiles',{})
            if 'previous-live' not in profiles:
                raise ProviderUnavailable('Live result reader unavailable; keep the original')
            current=self.conversation_voice_submit({**metadata,'transcription_profile':'previous-live'},data,
                foreground_dialogue=dialogue,defer_foreground=True)
        if current.get('phase') not in ('foreground_captured','preparation_unconfirmed'):
            return {'current':current}  # Already preparing/completed: no ASR replay.
        # Restore missing server media only from the exact hash-checked local copy.
        if (not isinstance(data,bytes) or not 0<len(data)<=20*1024*1024
                or hashlib.sha256(data).hexdigest()!=metadata.get('audio_sha256')):
            raise ValueError('Original recovery bytes changed')
        directory=Path(str(self.receiver['db_path'])+'.voice')
        directory.mkdir(mode=0o700,parents=False,exist_ok=True)
        info=directory.lstat()
        if not stat.S_ISDIR(info.st_mode) or info.st_uid!=os.getuid() or info.st_mode&0o077:
            raise ProviderUnavailable('Original recording storage changed')
        sync_directory(directory.parent)
        self.retain_voice_capture(directory,metadata['id'],data,metadata['audio_sha256'])
        voice=self.receiver.get('voice',{})
        profile=current.get('voice',{}).get('transcription_profile')
        if profile is not None:
            selected=voice.get('transcription_profiles',{}).get(profile)
            if not isinstance(selected,dict):
                raise ProviderUnavailable('Original result reader unavailable; no fallback')
            voice={**voice,**selected}
        from .native_caption_recovery import CaptionRecovery
        command,_,timeout=CaptionRecovery.configuration(voice)
        # Recovery can read a completed historical result or the same live
        # receipt. It cannot run the base file recognizer to fill a missing one.
        completed=voice.get('completed_transcription_command')
        if (len(command)!=4 or Path(command[1]).name!='interaction_asr.py'
                or command[2]!='--binding' or completed!=command+['--completed-only']):
            raise ProviderUnavailable('Recovery requires a completed-only result reader')
        if profile in ('openai-live','previous-live'):
            from .private_state import read_json
            binding=read_json(Path(command[3]))
            if (not isinstance(binding,dict) or binding.get('provider')!='live-result'
                    or any(k in binding for k in ('key_file','helper','route_binding','model'))):
                raise ProviderUnavailable('Live recovery cannot select a file recognizer')
        return {'current':current,'command':completed,'media':directory/metadata['id'],'timeout':timeout}

    def conversation_voice_submit(self, metadata, data, *, foreground_dialogue=None,
                                  defer_foreground=False, paired=False):
        import re
        if not isinstance(metadata,dict) or not {'binding','id','audio_sha256','mime'} <= set(metadata) or set(metadata)-{'binding','id','audio_sha256','mime','reply','visual','playback','capture_questions','files','capture_stop','transcription_profile','avatar_interrupt','client','given_ago_ms'}:
            raise ValueError('Select one original voice recording')
        if metadata.get('transcription_profile') not in (None,'openai','previous','openai-live','previous-live'):
            raise ValueError('Unknown transcription profile; no fallback')
        avatar_interrupt=metadata.get('avatar_interrupt')
        if 'avatar_interrupt' in metadata and (avatar_interrupt is not True
                or metadata.get('transcription_profile')!='openai-live' or foreground_dialogue is not None
                or any(metadata.get(k) is not None for k in ('reply','visual','capture_stop')) or metadata.get('files')):
            raise ValueError('Avatar interruption requires a complete standalone recording')
        self.input_id(metadata['id'])
        if foreground_dialogue is not None:
            self.input_id(foreground_dialogue)
            metadata={**metadata,'foreground_dialogue':foreground_dialogue}
        if type(defer_foreground) is not bool or defer_foreground and foreground_dialogue is None:
            raise ValueError('Deferred completion requires a foreground capture')
        if defer_foreground:metadata={**metadata,'defer_foreground':True}
        if metadata.get('capture_stop') not in (None,'duration_limit','audio_flush_unconfirmed'):raise ValueError('Invalid recording stop reason')
        self.check_client(metadata.get('client'))
        self.check_given_ago(metadata)
        self.check_reply(metadata.get('reply'))
        self.check_playback(metadata.get('playback'))
        self.check_capture_questions(metadata.get('capture_questions'))
        from .visual import check_reference
        check_reference(metadata.get('visual'))
        self.check_visual_original(metadata.get('visual'),metadata['id'])
        self.check_files_original(metadata.get('files'),metadata['id'])
        if (not isinstance(data, bytes) or not 0 < len(data) <= 20*1024*1024
                or any(not isinstance(metadata[k], str) or not re.fullmatch('[a-f0-9]{64}', metadata[k]) for k in ('binding', 'audio_sha256'))
                or metadata['mime'] not in ('audio/webm', 'audio/webm;codecs=opus', 'audio/ogg', 'audio/ogg;codecs=opus', 'audio/mp4', 'audio/wav', 'audio/mpeg')
                or hashlib.sha256(data).hexdigest() != metadata['audio_sha256']):
            raise ValueError('Invalid bounded voice recording')
        self.assert_binding()
        if not self.receiver.get('voice') or not self.authorized(self.human):
            raise ProviderUnavailable('Voice input unavailable')
        capabilities = None
        if avatar_interrupt:
            capabilities=self.presentation('input voice capabilities')
            if capabilities.get('binding')!=metadata['binding'] or capabilities.get('voice_avatar_interrupt')!='v1':
                raise ProviderUnavailable('Avatar interruption unavailable; preserve the exact original')
        directory = Path(str(self.receiver['db_path'])+'.voice')
        directory.mkdir(mode=0o700, parents=False, exist_ok=True)
        info = directory.lstat()
        if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
            raise ProviderUnavailable('Voice recording storage unavailable')
        # Persist the newly created directory name before retaining any clip/capture.
        sync_directory(directory.parent)
        retention = getattr(self, 'media_retention', None)
        selected = None
        if retention:
            current = self.presentation('input list 0 before')
            if current['binding'] != metadata['binding']:
                raise ProviderUnavailable('Original conversation binding changed')
            selected = {'id':metadata['id'], 'entry_binding':current['entry_binding']}
        # The existing receiver store is bounded independently of the archive.
        # Complete and sync the exact original before any canonical admission.
        self.retain_voice_capture(directory, metadata['id'], data, metadata['audio_sha256'])
        archive_pending = False
        if retention:
            # Older native writers delete after ASR. Do not defer a selected
            # archive handoff unless the actual writer can persist its hold.
            protected = retention.selected(selected)
            if protected:
                capabilities = capabilities or self.presentation('input voice capabilities')
                if capabilities.get('binding') != metadata['binding']:
                    raise ProviderUnavailable('Original conversation binding changed')
                held = capabilities.get('voice_original_hold') == 'v1'
                # An earlier capture may already have an ASR worker holding
                # its old cleanup policy. Capability is not proof of a hold.
                with closing(readonly(self.receiver['db_path'])) as db:
                    previous = db.execute('SELECT doc FROM conversation_inputs WHERE id=?', (metadata['id'],)).fetchone()
                if previous is not None:
                    held = held and json.loads(previous[0]).get('voice', {}).get('preserve_original') is True
                if held:metadata = {**metadata, 'preserve_original':True}
            else:held = False
            try:retention.retain(selected, 'human', metadata['mime'], data)
            except RetentionUnavailable:
                if not held:raise
                archive_pending = True
        # The controller reserves original order/authority before asynchronous ASR.
        # A retry names the same clip and only inspects existing capture state.
        prefix = 'input voice submit '
        if paired is True:
            capabilities = capabilities or self.presentation('input voice capabilities')
            if capabilities.get('binding') != metadata['binding']:
                raise ProviderUnavailable('Original conversation binding changed')
            if capabilities.get('voice_paired_actor') == 'v1':
                prefix = 'input voice submit-human '
        value = self.input_now(self.presentation(prefix + json.dumps(metadata)))
        self.retire_voice_capture(value)
        if archive_pending:
            value['media_retention'] = {'state':'pending', 'original_retained':True,
                'message':'Original audio saved; archive handoff is pending. The protected receiver store remains bounded.'}
        return value

    @staticmethod
    def check_voice_capture_capacity(directory, incoming_bytes):
        """Check the shared spool without claiming storage or changing originals."""
        try:
            info = directory.lstat()
        except FileNotFoundError:
            return
        if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
            raise ProviderUnavailable('Voice recording storage changed')
        used = 0
        entries = 0
        inodes = set()
        try:
            for path in directory.iterdir():
                try:
                    info = path.lstat()
                except FileNotFoundError:
                    continue  # Confirmed cleanup may run concurrently.
                if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid()
                        or info.st_mode & 0o077):
                    raise ProviderUnavailable('Voice recording storage changed')
                if path.name != 'admission.lock':
                    entries += 1
                key = (info.st_dev, info.st_ino)
                if key not in inodes:
                    used += info.st_size
                    inodes.add(key)
                if entries >= 128 or used + incoming_bytes > 256 * 1024 * 1024:
                    raise VoiceStorageFull('Audio storage is full; existing originals are preserved. This recording was not submitted. Keep the local recording until storage is restored.')
        except FileNotFoundError:
            # A read-only startup check can race directory retirement. Actual
            # capture retention still checks the quota while holding the lock.
            return

    @staticmethod
    @contextmanager
    def voice_admission(directory):
        """The store's lock for an upload. A cleanup holds it for one unlink at a
        time, which must not refuse a recording: it is asked for again for a second."""
        until = time.monotonic() + 1
        with ExitStack() as held:
            while True:
                try:
                    held.enter_context(lock(directory / 'admission.lock'))
                    break
                except RenderError as exc:
                    if str(exc) != 'render-in-progress' or time.monotonic() >= until:
                        raise
                time.sleep(.005)
            yield

    @staticmethod
    def retain_voice_capture(directory, ident, data, digest):
        """Bound unresolved originals without expiring or discarding any input."""
        import secrets
        # Same budget for every receiving worker/process. Completed transcripts
        # release their original bytes through retire_voice_capture above.
        try:
            with Provider.voice_admission(directory):
                destination = directory / ident
                try:
                    fd = os.open(destination, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
                except FileNotFoundError:
                    fd = None
                if fd is not None:
                    with os.fdopen(fd, 'rb') as stream:
                        info = os.fstat(stream.fileno())
                        if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid()
                                or info.st_mode & 0o077):
                            raise ProviderUnavailable('Voice recording storage changed')
                        if hashlib.sha256(stream.read(20*1024*1024+1)).hexdigest() != digest:
                            raise ValueError('Original voice identity cannot be replaced')
                    sync_directory(directory)  # Finish an interrupted publication barrier.
                    return  # An exact retained retry needs no new space.
                Provider.check_voice_capture_capacity(directory, len(data))
                temporary = directory / ('.'+secrets.token_hex(16))
                try:
                    fd = os.open(temporary, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
                    with os.fdopen(fd, 'wb') as stream:
                        stream.write(data); stream.flush(); os.fsync(stream.fileno())
                    os.link(temporary, destination, follow_symlinks=False)
                    sync_directory(directory)
                finally:
                    temporary.unlink(missing_ok=True)
        except RenderError:
            raise ProviderUnavailable('Voice recording storage busy; check original status') from None

    @staticmethod
    def request_id(ident):
        import re
        if not isinstance(ident, str) or not re.fullmatch('[a-f0-9]{32}', ident):
            raise ValueError('Invalid native request identity')
        return ident

    def internal_pending(self, after=0):
        if type(after) is not int or not 0 <= after <= 2**63-1:
            raise ValueError('Invalid internal pending cursor')
        return self.presentation(f'requests internal list {after}')

    def conversation_requests(self, after=0):
        if type(after) is not int or not 0 <= after <= 2**63 - 1:
            raise ValueError('Invalid native request cursor')
        return self.presentation(f'requests list {after}')

    def conversation_tasks(self, after=0):
        if type(after) is not int or not 0<=after<=2**63-1:
            raise ValueError('Invalid task cursor')
        return self.presentation(f'requests tasks list {after}')

    def conversation_task_dismiss(self, ident, body, internal=False):
        import re
        self.request_id(ident)
        if (not isinstance(body, dict) or set(body) != {'binding','revision','action'}
                or body.get('action') != 'dismiss'
                or any(not isinstance(body.get(key), str) or not re.fullmatch('[a-f0-9]{64}', body[key])
                       for key in ('binding','revision'))):
            raise ValueError('Select the current action to dismiss')
        return self.presentation(('requests internal dismiss ' if internal else 'requests tasks dismiss ')+json.dumps({
            'id':ident,'binding':body['binding'],'revision':body['revision']},separators=(',',':')))

    def conversation_task_detail(self, ident, offset=0, revision=None, internal=False):
        import re
        self.request_id(ident)
        if type(offset) is not int or not 0<=offset<=10**9:
            raise ValueError('Invalid task text offset')
        if revision is not None and (not isinstance(revision,str) or not re.fullmatch('[a-f0-9]{64}',revision)):
            raise ValueError('Invalid task revision')
        if offset and revision is None:
            raise ValueError('Select the task revision before continuing')
        suffix=' '+revision if revision is not None else ''
        command='requests internal task' if internal else 'requests tasks detail'
        return self.presentation(f'{command} {ident} {offset}{suffix}')

    def goal_controls(self, before=0):
        if type(before) is not int or not 0 <= before <= 2**63 - 1:
            raise ValueError('Invalid goal-control cursor')
        return self.presentation(f'presentation goals list {before}')

    def goal_control_detail(self, ident):
        import uuid
        try:
            if str(uuid.UUID(ident)) != ident:
                raise ValueError('Invalid goal-control identity')
        except (ValueError, TypeError, AttributeError):
            raise ValueError('Invalid goal-control identity') from None
        return self.presentation(f'presentation goals detail {ident}')

    def conversation_request_detail(self, ident, offset=0, revision=None, internal=False):
        import re
        self.request_id(ident)
        if type(offset) is not int or not 0 <= offset <= 10**9:
            raise ValueError('Invalid request text offset')
        if revision is not None and (not isinstance(revision, str) or not re.fullmatch('[a-f0-9]{64}', revision)):
            raise ValueError('Invalid request revision')
        if offset and revision is None:
            raise ValueError('Select the request revision before continuing')
        suffix = ' ' + revision if revision is not None else ''
        command='requests internal request' if internal else 'requests detail'
        return self.presentation(f'{command} {ident} {offset}{suffix}')

    def conversation_decision_receipt(self, ident, revision, internal=False):
        import re
        self.request_id(ident)
        if not isinstance(revision, str) or not re.fullmatch('[a-f0-9]{64}', revision):
            raise ValueError('Invalid decision revision')
        command='requests internal receipt' if internal else 'requests receipt'
        return self.presentation(f'{command} {ident} {revision}')

    def conversation_request_decide(self, ident, body, internal=False):
        import re
        self.request_id(ident)
        if not isinstance(body, dict) or set(body) != {'binding', 'revision', 'action'}:
            raise ValueError('Select one exact request decision')
        for key in ('binding', 'revision'):
            if not isinstance(body[key], str) or not re.fullmatch('[a-f0-9]{64}', body[key]):
                raise ValueError('Invalid request binding or revision')
        action = body['action']
        if not isinstance(action, dict):
            raise ValueError('Invalid request action')
        kind = action.get('kind')
        valid = (
            kind == 'answer' and set(action) == {'kind', 'text'}
            and isinstance(action['text'], str) and action['text'].strip()
            and '\0' not in action['text'] and len(action['text'].encode('utf-8')) <= 32768
            or kind == 'option' and set(action) == {'kind', 'index'}
            and type(action['index']) is int and 0 <= action['index'] < 10
            or kind == 'approval' and set(action) == {'kind', 'choice'} and action['choice'] in ('a','s','d','c')
            or kind == 'cancel' and set(action) == {'kind'})
        if not valid:
            raise ValueError('Invalid request action')
        return self.presentation(('requests internal decide ' if internal else 'requests decide ') + json.dumps({**body, 'id':ident}, ensure_ascii=False))

    @staticmethod
    def logical_topic_ref(human, session, chat, topic):
        """Stable logical topic identity, independent of the native thread and title."""
        key=json.dumps(['daimon.logical-topic/v1',human,session,chat,topic],separators=(',',':'))
        return hashlib.sha256(key.encode()).hexdigest()

    @staticmethod
    def identity(row):
        return hashlib.sha256(json.dumps([row['id'], row['chat_id'], row['thread_id'],
                                          row['codex_thread_id']]).encode()).hexdigest()[:24]

    def global_stop(self):
        """Whether `/stop all` pauses anything here, as the running Gateway says.
        Its configuration only says that it was asked for."""
        try:
            told = control(self.receiver['session_control']['socket_path'], None, 'status', timeout=3)
        except (ProviderUnavailable, OSError, KeyError, ValueError):
            return False
        return isinstance(told, dict) and told.get('global_stop') is True

    def stop_status(self):
        with closing(readonly(self.receiver['db_path'])) as db:
            row = db.execute('''SELECT id,phase,document FROM stop_operations WHERE human=?
                AND phase!='superseded' ORDER BY rowid DESC LIMIT 1''', (self.human,)).fetchone()
            if not row:
                return {'state': 'no_operation'}
            op = json.loads(row['document'])
            return {'operation': row['id'], 'state': row['phase'],
                    'targets': [{'state': t['phase'], 'detail': t['reason']} for t in op['targets']],
                    'external_processes': 'Native inactivity does not certify host subprocess inactivity'}

    def snapshot(self):
        if not self.lock.acquire(blocking=False):
            raise ProviderUnavailable('Metadata refresh in progress; retry shortly')
        try:
            rows = self.bindings()
            scope = [(self.identity(row), row['session_title']) for row in rows]
            if self.cache and time.time() - self.cache['observed_at'] < 8 and self.cache['_scope'] == scope:
                return {key: value for key, value in self.cache.items() if not key.startswith('_')}
            started = time.monotonic()
            self.refresh_started = started
            sessions = []
            with closing(readonly(self.receiver['db_path'])) as backend:
                recoveries = {row['id']: goal_recovery_state(backend, self.human, row['chat_id'], row['thread_id'], row['codex_thread_id']) for row in rows}
            native_db = readonly(self.native_home / 'state_5.sqlite')
            try:
                if self.native is None:
                    self.native = Native(self.receiver['codex'].get('binary', 'codex'))
            except Exception:
                self.close()
            for row in rows:
                tid = row['codex_thread_id']
                node = {'id': self.identity(row), 'title': row['session_title'] or 'Untitled session',
                        'status': 'unknown', 'bridge_busy': bool(row['busy']), 'goal_state': 'unavailable',
                        'children': [], 'children_state': 'unavailable', 'elapsed_seconds': None}
                node['goal_recovery'] = recoveries.get(row['id'])
                if row['chat_id'] == self.human and row['thread_id'] > 0:
                    username = self.config.get('bot_username')
                    if username:
                        node['topic_url'] = f"https://t.me/{username}"
                        node['topic_link_scope'] = 'bot_chat'
                elif str(row['chat_id']).startswith('-100') and row['thread_id'] > 0:
                    node['topic_url'] = f"https://t.me/c/{str(row['chat_id'])[4:]}/{row['thread_id']}"
                try:
                    if tid and self.native and time.monotonic() - started < 12:
                        self.describe(node, tid, native_db)
                except Exception:
                    self.close()
                sessions.append(node)
            native_db.close()
            # A binding changed during native reads must not leak a retired conversation.
            if scope != [(self.identity(row), row['session_title']) for row in self.bindings()]:
                raise ProviderUnavailable('Session bindings changed; refresh again')
            result = {'schema': 'telecodex.sessions-dashboard/v1', 'observed_at': time.time(),
                      'provider': self.config.get('label', 'This receiving bot'), 'sessions': sessions,
                      'host': self.host.sample(), 'stop': {**self.stop_status(), 'global_stop': self.global_stop(),
                          'stop_in_app': self.receiver.get('telegram', {}).get('enabled') is False}, '_scope': scope}
            self.cache = result
            self.readers = {key: reader for key, reader in self.readers.items()
                            if key in {row['codex_thread_id'] for row in rows}}
            return {key: value for key, value in result.items() if not key.startswith('_')}
        finally:
            self.lock.release()

    def describe(self, node, tid, db):
        node['status'] = self.native.status(tid).get('type', 'unknown')
        response = self.native.rpc('thread/goal/get', {'threadId': tid})
        if response is not None and 'goal' in response:
            goal = response['goal']
            if goal is None:
                node['goal_state'] = 'none'
            elif goal.get('threadId') == tid:
                node['goal_state'] = 'known'
                node['goal'] = {key: goal.get(key) for key in ('status', 'tokensUsed', 'tokenBudget', 'timeUsedSeconds')}
                node['goal']['objective'] = str(goal.get('objective', ''))[:180]
            else:
                raise ProviderUnavailable('Goal binding mismatch')
        row = db.execute('SELECT rollout_path FROM threads WHERE id=? AND archived=0', (tid,)).fetchone()
        if row:
            path = Path(row['rollout_path']).resolve()
            if not path.is_relative_to((self.native_home / 'sessions').resolve()):
                raise ProviderUnavailable('Rollout outside receiving native sessions')
            reader = self.readers.get(tid)
            if reader is None or reader.path != path:
                reader = self.readers[tid] = Rollout(path, tid)
            reader.refresh()
            at = timestamp(reader.started)
            if node['status'] == 'active' and at is not None:
                node['elapsed_seconds'] = max(0, int(time.time() - at))
            node['tools_active'] = len(reader.calls) if node['status'] == 'active' else 0
            # Existing observer validates each referenced child's rooted native ancestry.
            frontier, seen, complete = [tid], {tid}, True
            for _ in range(8):
                if not frontier:
                    break
                next_frontier = []
                for parent in frontier:
                    candidates = db.execute('''SELECT id,agent_nickname FROM threads WHERE archived=0
                        AND json_extract(CASE WHEN json_valid(source) THEN source ELSE NULL END,
                        '$.subagent.thread_spawn.parent_thread_id')=? ORDER BY id LIMIT 33''', (parent,)).fetchall()
                    for candidate in candidates:
                        child = candidate['id']
                        if len(seen) > 32 or time.monotonic() - self.refresh_started >= 12:
                            complete = False
                            break
                        if child in seen or not linked_child(db, child, tid):
                            continue
                        seen.add(child)
                        next_frontier.append(child)
                        node['children'].append({'id': child, 'parent_id': parent,
                            'title': candidate['agent_nickname'] or 'Subagent',
                            'status': self.native.status(child).get('type', 'unknown')})
                frontier = next_frontier
            if frontier:
                complete = False
            node['native_id'] = tid
            node['children_state'] = 'observed_native_index' if complete else 'partial'
            node['children_limit'] = 'Receiving native index, up to 32 descendants and 8 levels; archived children excluded'

    def resume(self, nonce, operation):
        self.assert_binding()
        if not self.authorized(self.human):
            raise ProviderUnavailable('Receiving owner grant no longer authorizes Resume')
        observed = self.stop_status()
        if observed.get('operation') != operation or observed.get('state') != 'stopped':
            raise ProviderUnavailable('Selected Stop is no longer the observed stopped operation')
        self.assert_binding()
        # The native coordinator rechecks owned targets, bindings and stopped state.
        return control(self.receiver['session_control']['socket_path'], nonce, 'resume ' + operation)
