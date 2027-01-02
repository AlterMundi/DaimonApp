#!/usr/bin/env python3
"""Disposable preparation for one finalized interaction clip, with durable text.

Reuse the selected foreground voice-note helper. This adapter owns only its
private preparation cache; it never deletes the caller's original recording.
"""
import argparse
import hashlib
import importlib.util
import json
import io
import math
import os
from pathlib import Path
import re
import stat
import subprocess
import sys
import time
import wave
import uuid
from contextlib import contextmanager, nullcontext

from speech_render import (RenderError, atomic, canonical, directory, lock,
                           private_bytes, sync_directory)

MAX_SOURCE = 20 * 1024 * 1024
MAX_JOB = 32 * 1024 * 1024
DEFAULT_BUDGET = 128 * 1024 * 1024
PREPARED_BUDGET = 64 * 1024 * 1024
PREPARED_RECORD = 65536
# An unknown provider outcome is retained without automatic replay. Once no
# process holds its identity lock and it is older than this, its disposable
# preparation media is retired; the outcome record itself stays.
EARLIER = 'earlier-preparation'
UNKNOWN_OUTCOME_MAX_AGE = 7 * 24 * 3600
# What recognized a clip of a provider this adapter calls or reads itself: part
# of the retained result's identity, and so of its job and lock path. It is not
# the digest of this file, so an edit elsewhere never hides a finished result;
# give it another value only when the recognition itself changes. This one is
# what gateway-2026.12.25.1 and the release before this constant wrote (their
# own digest), so both find and lock the same jobs.
RECOGNITION = 'e4a58a7db96fd71349ea3ad92bfa4bbf0f3768c4809e6711f66a604d5065a5f4'
# The Gateway sets this for one call, when the person asked for a new
# transcription of the clip. It never overrides a completed-only reader.
NEW_ATTEMPT = 'DAIMON_VOICE_NEW_ATTEMPT'
# One recognition of one finished clip. Changing the provider is changing the
# binding; each has exactly one model, and none stands in for another.
FILE_MODELS = {'openai': 'gpt-transcribe', 'gemini': 'gemini-transcribe-1'}
LIVE_MODELS = ('qwen-audio-3.0-realtime-plus', 'gemini-3.5-transcribe-live',
               'gemini-transcribe-live-1', 'gemini-3.8-live', 'gpt-live-transcribe')


class NoReceipt(RenderError):
    """The live session of this clip left no completed transcript at all."""


class CannotBegin(RenderError):
    """What this command needs to begin (a module, a program, its binding) is not there."""


# Whether a provider may have been called for this clip: by this run, or by an
# earlier or parallel one that it cannot rule out.
provider_called = False


def called(value):
    global provider_called
    provider_called = value


@contextmanager
def needed_to_begin():
    try:
        yield
    except Exception as error:
        raise CannotBegin(str(error)) from error


def media_output(command):
    try:
        return subprocess.check_output(command, timeout=15, stderr=subprocess.DEVNULL)
    except (FileNotFoundError, PermissionError) as error:
        raise CannotBegin('asr-media-program-unavailable') from error


def digest(data):
    return hashlib.sha256(data).hexdigest()


def probe_duration(source):
    # The reused helper prefers first-audio-stream duration, then the container.
    # Bound preparation before it can write PCM, not only after paid execution.
    output = media_output(['ffprobe', '-v', 'error', '-select_streams', 'a:0',
        '-show_entries', 'stream=duration:format=duration', '-of', 'json', str(source)])
    if len(output) > 4096:
        raise RenderError('asr-duration-probe-bound')
    info = json.loads(output)
    stream = next(iter(info.get('streams', [])), {})
    durations = [float(value) for value in (stream.get('duration'),
                 info.get('format', {}).get('duration')) if value]
    if any(not math.isfinite(value) or not 0 < value <= 120 for value in durations):
        raise RenderError('interaction-asr-duration-bound')
    if durations:
        return max(durations), None
    # MediaRecorder emits streaming WebM without a declared duration. Decode at
    # most one second beyond our bound, then give the existing file helper a
    # finalized WAV. No provider is contacted and no disk payload is written yet.
    pcm = media_output(['ffmpeg', '-v', 'error', '-nostdin', '-i', str(source),
        '-t', '121', '-vn', '-ac', '1', '-ar', '16000', '-f', 's16le', 'pipe:1'])
    duration = len(pcm) / 32000
    if len(pcm) % 2 or not 0 < duration <= 120:
        raise RenderError('interaction-asr-duration-bound')
    return duration, pcm


def config(binding, data=None):
    """`data` is the binding already read: what is validated is what is hashed."""
    value = json.loads(private_bytes(binding, 16384) if data is None else data)
    if (not isinstance(value, dict)
            or set(value) - {'schema', 'helper', 'route_binding', 'cache_root', 'max_cache_bytes', 'streaming_cache_root', 'provider', 'key_file', 'model', 'models', 'languages', 'completed_only'}
            or type(value.get('completed_only',False)) is not bool
            or value.get('schema') != 'telecodex.interaction-asr/v1'
            or any(not isinstance(value.get(k), str) or not Path(value[k]).is_absolute()
                   for k in (('cache_root','streaming_cache_root') if value.get('provider')=='live-result' else ('key_file', 'cache_root') if value.get('provider') in FILE_MODELS else ('helper', 'route_binding', 'cache_root')))
            or type(value.get('max_cache_bytes', DEFAULT_BUDGET)) is not int
            or not MAX_JOB <= value.get('max_cache_bytes', DEFAULT_BUDGET) <= 1024**3):
        raise RenderError('invalid-interaction-asr-binding')
    if 'completed_only' in value and value.get('provider') is not None:
        raise RenderError('retirement-policy-is-only-for-retained-legacy-helper')
    if value.get('provider')=='live-result':
        models=value.get('models')
        if (not isinstance(models,list) or not 1<=len(models)<=4
                or any(model not in LIVE_MODELS for model in models)
                or len(set(models))!=len(models)
                or any(k in value for k in ('helper','route_binding','key_file','model'))):
            raise RenderError('live-result-reader-cannot-run-another-recognizer')
    elif value.get('provider') is not None:
        if (value['provider'] not in FILE_MODELS or value.get('model') != FILE_MODELS[value['provider']]
                or any(k in value for k in ('helper', 'route_binding', 'streaming_cache_root','models'))):
            raise RenderError('invalid-explicit-openai-route-no-fallback')
    elif any(k in value for k in ('key_file', 'model','models','languages')):
        raise RenderError('invalid-explicit-openai-route-no-fallback')
    languages = value.get('languages', [])
    if (value.get('provider') == 'live-result' and 'languages' in value
            or not isinstance(languages, list) or len(languages) > 8
            or any(not isinstance(tag, str) or not re.fullmatch(r'[a-z]{2,3}(?:-[A-Za-z0-9]{2,4})?', tag) for tag in languages)):
        raise RenderError('invalid-transcription-languages')
    if 'streaming_cache_root' in value and (not isinstance(value['streaming_cache_root'],str) or not Path(value['streaming_cache_root']).is_absolute()):
        raise RenderError('invalid-streaming-cache-binding')
    return value


def streaming_result(cfg, source, source_hash):
    root = cfg.get('streaming_cache_root')
    if root is None:
        return None
    try:
        ident = str(uuid.UUID(Path(source).name))
    except ValueError:
        return None  # Legacy source names retain the ordinary file-ASR path.
    if ident != Path(source).name:
        return None
    directory(root)
    try:
        record = json.loads(private_bytes(Path(root)/(ident+'.json'),65536))
    except FileNotFoundError:
        return None
    if (not isinstance(record,dict) or record.get('schema') != 'telecodex.streaming-transcript/v1'
            or record.get('capture_id') != ident or record.get('source_sha256') != source_hash
            or record.get('final') is not True
            or record.get('model') not in cfg.get('models',LIVE_MODELS[:-1])
            or not re.fullmatch('[a-f0-9]{64}',str(record.get('binding','')))
            or not isinstance(record.get('text'),str) or not record['text'].strip()
            or len(record['text'].encode()) > 16000):
        raise RenderError('invalid-completed-streaming-transcript')
    try:
        with wave.open(io.BytesIO(private_bytes(source,MAX_SOURCE)),'rb') as audio:
            if (audio.getnchannels(),audio.getsampwidth(),audio.getframerate(),audio.getcomptype()) != (1,2,16000,'NONE'):
                raise ValueError('Exact captured PCM required')
            pcm=audio.readframes(120*16000+1)
    except (ValueError,wave.Error,EOFError):
        raise RenderError('invalid-streaming-audio-original') from None
    if (not pcm or len(pcm)>120*32000 or digest(pcm)!=record.get('pcm_sha256')
            or len(pcm)*1000//32000 != record.get('audio_millis')):
        raise RenderError('streaming-audio-original-changed')
    return {'text':record['text'],'streaming_model':record['model']}


def payload_bytes(root):
    total = 0
    for path in root.rglob('*'):
        info = path.lstat()
        if (info.st_uid != os.getuid() or info.st_mode & 0o077
                or not (stat.S_ISREG(info.st_mode) or stat.S_ISDIR(info.st_mode))):
            raise RenderError('unsafe-asr-cache-artifact')
        if stat.S_ISREG(info.st_mode):
            total += info.st_size
    return total


def prepared_capacity(root):
    # Share the existing prepared-text quota with the web writer, including
    # recovery records and identity locks. Never evict an original or outcome.
    files = list(root.iterdir())
    total = 0
    for path in files:
        info = path.lstat()
        if not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
            raise RenderError('unsafe-prepared-cache-artifact')
        total += info.st_size
    if len(files) >= 32768 or total + PREPARED_RECORD > PREPARED_BUDGET:
        raise RenderError('prepared-transcription-storage-full')


def checked_directory(path):
    path = Path(path)
    info = path.lstat()
    if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
        raise RenderError('unsafe-asr-cache-directory')
    return path


def verified_state(state, identity):
    if (not isinstance(state, dict) or any(state.get(k) != v for k, v in identity.items())
            or state.get('phase') != 'completed'
            or state.get('result_sha256') != digest(canonical(state.get('result')))):
        raise RenderError('retained-asr-outcome-no-automatic-retry')
    return state


def retained_state(path, identity, new_attempt):
    """This clip's retained result, or None when a call may start.

    An unknown outcome is never replayed, unless the person asked for a new
    transcription. The caller holds the identity lock, so no call is running.
    """
    if not (path.exists() or path.is_symlink()):
        return None
    state = json.loads(private_bytes(path, 2*1024*1024))
    if new_attempt and unknown_outcome(state, identity):
        return None
    return verified_state(state, identity)


def unknown_outcome(state, identity):
    return (isinstance(state, dict) and state.get('phase') in ('intent', 'unconfirmed')
            and all(state.get(k) == v for k, v in identity.items()))


def earlier_attempts(path):
    """The unknown outcomes a new call follows: kept in its own state."""
    if not path.exists():
        return {}
    state = json.loads(private_bytes(path, 2*1024*1024))
    earlier = state.pop('earlier_attempts', [])
    return {'earlier_attempts': (earlier + [state])[-8:]}


def failure_cause(error):
    """A fixed class for the caller; never a provider's words or a path."""
    if isinstance(error, NoReceipt):
        return 'no_receipt'
    if isinstance(error, CannotBegin):
        return 'not_started'
    seen = []
    while error is not None and error not in seen and len(seen) < 8:
        seen.append(error)
        error = error.__cause__ or error.__context__
    for error in seen:
        status = next((value for value in (getattr(error, name, None)
            for name in ('status', 'status_code', 'code')) if type(value) is int), None)
        if status in (402, 429):
            return 'quota'
        if status in (408, 504):
            return 'timeout'
        if status is not None and 400 <= status < 500:
            return 'refusal'
    names = {kind.__name__ for error in seen for kind in type(error).__mro__}
    if names & {'TimeoutError', 'TimeoutExpired', 'TimeoutException'}:
        return 'timeout'
    if names & {'ConnectionError', 'URLError', 'TransportError', 'gaierror'}:
        return 'network'
    return 'other'


def final_result(state, preparation_deleted, include_retention):
    result = {'text': state['result']['text'], 'final': True}
    if state.get('preparation_kind') == 'streaming':
        model = state['result'].get('streaming_model')
        if model not in LIVE_MODELS:
            raise RenderError('invalid-completed-streaming-transcript')
        if model=='gpt-live-transcribe':
            # The existing native reader rejects unknown streaming_model names.
            # Its dedicated, pinned OpenAI-live profile records the configured
            # model; the exact actual model remains in the verified receipt.
            # Never mislabel this result as a supported Qwen/Gemini engine.
            result['live_model']=model
        else:
            result['streaming_model'] = model
    if include_retention:
        result['preparation_audio_deleted'] = preparation_deleted
    return result


def expire_unknown_preparation(job, now=None):
    """Retire disposable preparation media of an old, idle unknown outcome.

    The caller holds this job's identity lock. Only the adapter's private
    preparation tree is removed; state.json (the unknown outcome) and the
    caller's original stay, so the outcome is still never replayed.
    """
    state_path = job / 'state.json'
    info = state_path.lstat()
    if (time.time() if now is None else now) - info.st_mtime < UNKNOWN_OUTCOME_MAX_AGE:
        return False
    return any([remove_preparation(job / name) for name in ('preparation', EARLIER)])


def remove_preparation(preparation):
    try:
        checked_directory(preparation)
    except FileNotFoundError:
        return False
    payload_bytes(preparation)  # Refuse links or foreign files before removing.
    for path in sorted(preparation.rglob('*'), key=lambda p: len(p.parts), reverse=True):
        if path.is_dir():
            path.rmdir()
        else:
            path.unlink()
    preparation.rmdir()
    sync_directory(preparation.parent)
    return True


def reserve(root, job, state, limit):
    with lock(root / '.budget.lock'):
        used = 0
        for other in root.iterdir():
            if not re.fullmatch('[a-f0-9]{64}', other.name):
                continue
            # Accounting reads retained jobs. directory() establishes a durable
            # name and fsyncs its parent even when it already exists; repeating
            # that barrier for every past note delays the next provider call.
            info = other.lstat()
            if (not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid()
                    or info.st_mode & 0o077):
                raise RenderError('unsafe-asr-cache-directory')
            try:
                previous = json.loads(private_bytes(other / 'state.json', 2*1024*1024))
            except FileNotFoundError:
                previous = {}
            unknown = previous.get('phase') in ('intent', 'unconfirmed')
            in_flight = False
            if unknown and other != job:
                # Only a helper still running under this job's identity lock
                # may write more preparation media. An unknown outcome whose
                # process has ended (any provider) keeps only what it holds,
                # and after a bounded age even its preparation is retired.
                try:
                    with lock(other / '.lock', create=False):
                        expire_unknown_preparation(other)
                except FileNotFoundError:
                    pass
                except RenderError as error:
                    if str(error) != 'render-in-progress':
                        raise
                    in_flight = True
            actual = payload_bytes(other)
            # A running helper job occupies its maximum reservation. An explicit
            # OpenAI, Gemini or live-result job never writes media there (the PCM stays
            # in memory), so its retained bytes are its whole cost even while
            # its call is outstanding.
            protected = in_flight and previous.get('preparation_kind') not in (*FILE_MODELS, 'streaming')
            used += max(actual, MAX_JOB) if protected else actual
        if used + MAX_JOB > limit:
            raise RenderError('asr-cache-capacity-text-remains-available')
        atomic(job / 'state.json', canonical(state))


def retire_preparation(job, state):
    """Only media listed by this completed helper's manifest is disposable."""
    if state.get('preparation_kind') == 'streaming':
        return  # This completed path retained text only, never raw preparation.
    draft = Path(state['result']['draft_path'])
    preparation = job / 'preparation'
    if draft != draft.resolve() or '..' in draft.parts:
        raise RenderError('asr-preparation-path-mismatch')
    draft.relative_to(preparation)
    helper_job = draft.parents[2]
    manifest = json.loads(private_bytes(helper_job / 'manifest.json', 2*1024*1024))
    sources = manifest.get('sources')
    if (not isinstance(sources, list) or len(sources) != 1
            or sources[0].get('path') != str(helper_job / 'source.media')
            or sources[0].get('sha256') != state.get('prepared_source_sha256', state['source_sha256'])):
        raise RenderError('asr-preparation-source-mismatch')
    media = [(helper_job / 'source.media', sources[0]['sha256'])]
    if 'prepared_source_sha256' in state:
        media.append((preparation / 'input.wav', state['prepared_source_sha256']))
    for chunk in manifest['chunks']:
        if not re.fullmatch(r'chunks/[0-9]{5}\.wav', chunk['file']):
            raise RenderError('asr-preparation-chunk-mismatch')
        media.append((helper_job / chunk['file'], chunk['sha256']))
    for path, expected in media:
        # Validate all ancestors inside this adapter's cache, never follow a link.
        parent = path.parent
        while parent != job:
            directory(parent)
            parent = parent.parent
        try:
            data = private_bytes(path, MAX_JOB)
        except FileNotFoundError:
            continue  # Complete an interrupted retirement without ASR replay.
        if digest(data) != expected:
            raise RenderError('asr-preparation-media-changed')
        path.unlink()
        sync_directory(path.parent)


def openai_recognizer(key_file, languages=()):
    # Same custody reader and single-attempt HTTP implementation as Avatar.
    # Imports are deferred so the unchanged legacy CLI keeps its dependencies.
    # live_transcription is what `transcribe` imports: a lack of it shows here.
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
    from dashboard import live_transcription  # noqa: F401
    from dashboard.openai_live_transcription import OriginalTranscription
    return OriginalTranscription(key_file, languages=languages)


def gemini_recognizer(key_file, languages=()):
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
    from dashboard import live_transcription  # noqa: F401
    from dashboard.gemini_transcription import GeminiTranscription
    return GeminiTranscription(key_file, languages=languages)


def process_file(source, binding, binding_bytes, cfg, include_retention, completed_only, new_attempt=False):
    source_hash = digest(private_bytes(source, MAX_SOURCE))
    identity = {'schema': 'telecodex.interaction-asr-result/v1',
                'source_sha256': source_hash, 'route_sha256': digest(binding_bytes),
                'helper_sha256': RECOGNITION}
    root = directory(cfg['cache_root'])
    job = directory(root / digest(canonical(identity)))
    state_path = job / 'state.json'
    called(True)
    with lock(job / '.lock'):
        state = retained_state(state_path, identity, new_attempt and not completed_only)
        if state is None:
            called(False)
            if completed_only:
                raise RenderError('no-completed-transcript-no-asr-attempted')
            select = openai_recognizer if cfg['provider'] == 'openai' else gemini_recognizer
            with needed_to_begin():
                recognizer = select(cfg['key_file'], cfg.get('languages', ()))
            _, pcm = probe_duration(source)
            if pcm is None:
                pcm = media_output(['ffmpeg', '-v', 'error', '-nostdin', '-i', str(source),
                    '-t', '121', '-vn', '-ac', '1', '-ar', '16000', '-f', 's16le', 'pipe:1'])
            if not pcm or len(pcm) % 2 or len(pcm) > 120*32000:
                raise RenderError('interaction-asr-duration-bound')
            output = io.BytesIO()
            with wave.open(output, 'wb') as audio:
                audio.setnchannels(1); audio.setsampwidth(2); audio.setframerate(16000)
                audio.writeframes(pcm)
            # No derivative audio is written. Preserve the caller's exact raw
            # original, its intent and outcome under the existing cache quota.
            state = {**identity, 'phase': 'intent', 'preparation_kind': cfg['provider'],
                     'model': cfg['model'], 'audio_millis': len(pcm)*1000//32000,
                     **earlier_attempts(state_path)}
            reserve(root, job, state, cfg.get('max_cache_bytes', DEFAULT_BUDGET))
            started = time.monotonic()
            called(True)
            try:
                text = recognizer.transcribe(output.getvalue())
                if (not isinstance(text, str) or not text.strip() or '\0' in text
                        or len(text.encode()) > 16000
                        or private_bytes(binding, 16384) != binding_bytes
                        or digest(private_bytes(source, MAX_SOURCE)) != source_hash):
                    raise RenderError('invalid-final-interaction-transcript')
                result = {'text': text.strip()}
                state.update(phase='completed', result=result, result_sha256=digest(canonical(result)),
                             transcription_millis=int((time.monotonic()-started)*1000))
                atomic(state_path, canonical(state))
            except Exception:
                state['phase'] = 'unconfirmed'
                atomic(state_path, canonical(state))
                raise RenderError('asr-unconfirmed-no-automatic-retry') from None
        return final_result(state, True, include_retention)


def process_live_result(source, binding, binding_bytes, cfg, include_retention):
    """Read one completed live recognition; no key/helper/provider/fallback API.

    Missing or uncertain completion stays held. A later exact receipt can be
    adopted on a status/retry read without retranscribing any acoustic original.
    """
    source_hash=digest(private_bytes(source,MAX_SOURCE))
    identity={'schema':'telecodex.interaction-asr-result/v1',
              'source_sha256':source_hash,'route_sha256':digest(binding_bytes),
              'helper_sha256':RECOGNITION}
    root=directory(cfg['cache_root']);job=directory(root/digest(canonical(identity)))
    with lock(job/'.lock'):
        state_path=job/'state.json'
        if state_path.exists() or state_path.is_symlink():
            state=verified_state(json.loads(private_bytes(state_path,2*1024*1024)),identity)
        else:
            prepared=streaming_result(cfg,source,source_hash)
            if prepared is None:
                raise NoReceipt('live-transcript-not-complete')
            if private_bytes(binding,16384)!=binding_bytes:
                raise RenderError('live-transcript-binding-changed')
            state={**identity,'phase':'completed','preparation_kind':'streaming',
                   'result':prepared,'result_sha256':digest(canonical(prepared))}
            reserve(root,job,state,cfg.get('max_cache_bytes',DEFAULT_BUDGET))
        return final_result(state,True,include_retention)


def process(source, binding, include_retention=False, completed_only=False, new_attempt=False):
    called(False)
    with needed_to_begin():
        binding_bytes = private_bytes(binding, 16384)
        cfg = config(binding, binding_bytes)
    # Hot owner retirement preserves the same cache identity and source bytes.
    # It can only restrict the existing completed-only reader, never re-enable
    # a legacy recognizer through a caller flag or manufacture a missing result.
    completed_only = completed_only or cfg.get('completed_only',False)
    if cfg.get('provider')=='live-result':
        return process_live_result(source,binding,binding_bytes,cfg,include_retention)
    if cfg.get('provider') in FILE_MODELS:
        return process_file(source, binding, binding_bytes, cfg, include_retention, completed_only, new_attempt)
    source_hash = digest(private_bytes(source, MAX_SOURCE))
    with needed_to_begin():
        route_bytes = private_bytes(cfg['route_binding'], 16384)
        selected_route = json.loads(route_bytes)
        if selected_route.get('schema') != 'audio-transcription.route/v1':
            raise RenderError('invalid-selected-foreground-route')
        helper = Path(cfg['helper'])
        # Helper source is public code, while bindings and media remain private.
        helper_hash = digest(helper.read_bytes())
    identity = {'schema': 'telecodex.interaction-asr-result/v1',
                'source_sha256': source_hash, 'route_sha256': digest(route_bytes),
                'helper_sha256': helper_hash}
    if cfg.get('streaming_cache_root'):
        key = digest(canonical(identity))
        legacy_root = Path(cfg['cache_root'])
        if not legacy_root.exists() and not legacy_root.is_symlink():
            directory(legacy_root)  # Establish configured ancestors once.
        checked_directory(legacy_root)
        legacy_job = legacy_root / key
        legacy_job.mkdir(mode=0o700, exist_ok=True)
        checked_directory(legacy_job)
        # Reuse the exact existing identity lock, including with an older helper
        # already running. A lock name needs no durability barrier; paid file-ASR
        # still establishes its namespace/intent durably in process_cached().
        called(True)
        with lock(legacy_job / '.lock'):
            state_path = legacy_job / 'state.json'
            uncertain = False
            if state_path.exists() or state_path.is_symlink():
                previous = json.loads(private_bytes(state_path, 2*1024*1024))
                # Whatever is asked, a late streaming receipt of this clip is
                # adopted first, without rewriting the uncertain provider job.
                uncertain = unknown_outcome(previous, identity)
                if not uncertain:
                    return process_cached(source, cfg, identity, route_bytes, helper, include_retention, completed_only, locked=True, new_attempt=new_attempt)
            prepared_root = directory(cfg['streaming_cache_root'])
            mirror = prepared_root / ('asr-' + key + '.json')
            retained = mirror.exists() or mirror.is_symlink()
            if retained:
                state = verified_state(json.loads(private_bytes(mirror, PREPARED_RECORD)), identity)
                if state.get('preparation_kind') != 'streaming':
                    raise RenderError('invalid-completed-streaming-transcript')
                return final_result(state, not uncertain, include_retention)
            prepared = streaming_result(cfg, source, source_hash)
            if prepared is not None:
                state = {**identity, 'phase':'completed', 'preparation_kind':'streaming',
                         'result':prepared, 'result_sha256':digest(canonical(prepared))}
                data = canonical(state)
                if len(data) > PREPARED_RECORD:
                    raise RenderError('prepared-transcription-record-bound')
                with lock(prepared_root / '.lock'):
                    prepared_capacity(prepared_root)
                    atomic(mirror, data)
                return final_result(state, not uncertain, include_retention)
            return process_cached(source, cfg, identity, route_bytes, helper, include_retention, completed_only, locked=True, new_attempt=new_attempt)
    return process_cached(source, cfg, identity, route_bytes, helper, include_retention, completed_only, new_attempt=new_attempt)


def process_cached(source, cfg, identity, route_bytes, helper, include_retention, completed_only, locked=False, new_attempt=False):
    source_hash, helper_hash = identity['source_sha256'], identity['helper_sha256']
    selected_route = json.loads(route_bytes)
    root = directory(cfg['cache_root'])
    job = directory(root / digest(canonical(identity)))
    state_path = job / 'state.json'
    called(True)
    with nullcontext() if locked else lock(job / '.lock'):
        state = retained_state(state_path, identity, new_attempt and not completed_only)
        if state is None:
            called(False)
            prepared = streaming_result(cfg,source,source_hash)
            if prepared is not None:
                state = {**identity, 'phase':'completed', 'preparation_kind':'streaming',
                         'result':prepared, 'result_sha256':digest(canonical(prepared))}
                reserve(root,job,state,cfg.get('max_cache_bytes',DEFAULT_BUDGET))
            else:
                if completed_only:
                    raise RenderError("no-completed-transcript-no-asr-attempted")
                with needed_to_begin():
                    sys.path.insert(0, str(helper.parent))
                    spec = importlib.util.spec_from_file_location('selected_voice_note', helper)
                    module = importlib.util.module_from_spec(spec)
                    spec.loader.exec_module(module)
                _, pcm = probe_duration(source)
                state = {**identity, 'phase': 'intent', **earlier_attempts(state_path)}
                reserve(root, job, state, cfg.get('max_cache_bytes', DEFAULT_BUDGET))
                if (job / 'preparation').exists():
                    # What the unknown attempt before this one left; it is
                    # retired once an outcome is known, or with this one's.
                    remove_preparation(job / EARLIER)
                    (job / 'preparation').rename(job / EARLIER)
                    sync_directory(job)
                preparation = directory(job / 'preparation')
                helper_source = Path(source)
                if pcm is not None:
                    helper_source = preparation / 'input.wav'
                    with wave.open(str(helper_source), 'wb') as output:
                        output.setnchannels(1)
                        output.setsampwidth(2)
                        output.setframerate(16000)
                        output.writeframes(pcm)
                    state['prepared_source_sha256'] = digest(private_bytes(helper_source, MAX_SOURCE))
                    atomic(state_path, canonical(state))
                local_route = {**selected_route, 'cache_root': str(preparation)}
                atomic(job / 'route.json', canonical(local_route))
                # Same helper/provider behavior, isolated disposable preparation root.
                called(True)
                try:
                    result = module.process(helper_source, job / 'route.json')
                    if (not isinstance(result.get('text'), str) or not result['text'].strip()
                            or len(result['text'].encode()) > 16000
                            or digest(helper.read_bytes()) != helper_hash
                            or private_bytes(cfg['route_binding'], 16384) != route_bytes
                            or digest(private_bytes(source, MAX_SOURCE)) != source_hash):
                        raise RenderError('invalid-final-interaction-transcript')
                    # The generic helper declares completeness in its retained draft.
                    draft = Path(result['draft_path'])
                    draft.relative_to(preparation)
                    report = json.loads(private_bytes(draft, 2*1024*1024))
                    if report.get('processing_complete') is not True:
                        raise RenderError('incomplete-interaction-transcript')
                    state.update(phase='completed', result=result, result_sha256=digest(canonical(result)))
                    atomic(state_path, canonical(state))
                except Exception:
                    # Never turn an ambiguous provider operation into an automatic retry.
                    state['phase'] = 'unconfirmed'
                    atomic(state_path, canonical(state))
                    raise RenderError('asr-unconfirmed-no-automatic-retry') from None
        preparation_deleted = False
        try:
            retire_preparation(job, state)
            remove_preparation(job / EARLIER)
            preparation_deleted = True
        except (OSError, ValueError, KeyError, TypeError, RenderError):
            # Durable text remains usable; a later exact read can finish cleanup.
            pass
        return final_result(state, preparation_deleted, include_retention)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binding', type=Path, required=True)
    parser.add_argument('source', type=Path)
    parser.add_argument('--retention-receipt', action='store_true', help='Report verified adapter-owned preparation deletion separately from final text')
    parser.add_argument('--completed-only', action='store_true', help='Read verified completed text only; never prepare audio or call ASR')
    args = parser.parse_args()
    os.umask(0o077)
    try:
        print(json.dumps(process(args.source, args.binding, include_retention=args.retention_receipt,
                                 completed_only=args.completed_only, new_attempt=os.environ.get(NEW_ATTEMPT) == '1'), ensure_ascii=False))
        return 0
    except Exception as error:
        # Always an answer: one that ends without it never began, for its caller.
        print(json.dumps({'ok': False, 'error': 'interaction-asr-unavailable', 'cause': failure_cause(error),
                          'provider_called': provider_called, 'automatic_retry': False}))
        return 1


if __name__ == '__main__':
    sys.exit(main())
