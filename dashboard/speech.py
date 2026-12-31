"""Source-linked synthesis; delivery to a client never claims playback."""
import asyncio
import base64
import copy
import hashlib
import json
import os
from pathlib import Path
import re
import signal
import stat
import sys

from scripts import speech_render


async def retain_io(method, *args, **kwargs):
    """Keep disk waits off the shared event loop, completing an owned write on cancel."""
    task = asyncio.create_task(asyncio.to_thread(method, *args, **kwargs))
    try:
        return await asyncio.shield(task)
    except asyncio.CancelledError:
        await task
        raise


class SpeechUnavailable(Exception):
    pass


def speech_part(source, bound=None):
    """Choose an exact canonical prefix; offsets remain Unicode character counts."""
    # Question labels and their synthetic prefixes keep the existing reader contract.
    if source.get('kind') == 'native_question':
        return source
    text = source['text']
    bound = bound or (240 if source['offset'] == 0 else 640)
    if len(text) <= bound:
        return source
    window = text[:bound]
    boundaries = []
    for m in re.finditer(r'[.!?](?:\s|$)|\n', window):
        if m.group().startswith('.'):
            line_begin = window.rfind('\n', 0, m.start()) + 1
            at_line_start = line_begin > 0 or source.get('offset', 0) == 0 or source.get('line_start') is True
            if at_line_start and re.fullmatch(r'[ \t]{0,3}\d{1,9}', window[line_begin:m.start()]):
                continue
        cut = m.end() - 1 if m.group().endswith('\n') else m.end()
        if cut >= 60:
            boundaries.append(cut)
    end = boundaries[-1] if boundaries else window.rfind(' ')
    if end < 60:
        end = bound
    # Keep ordinary links/code/emphasis together rather than feeding a TTS
    # segment half a label or URL. This is a conservative boundary preference;
    # Markdown interpretation itself belongs to the standard parser.
    spans = r'!?\[[^\]\n]*\]\([^\n]*?\)|(`+)[^`]*\1|\*\*[^*]*\*\*|__[^_]*__'
    for match in re.finditer(spans, text):
        if match.start() < end < match.end():
            end = match.start() if match.start() >= 60 else match.end()
            break
    if end >= len(text):
        return source
    return {**source, 'text':text[:end], 'next_offset':source['offset']+end}


def speech_request(source, language="en-US"):
    text = source['text']
    if source.get('kind') in ('worker_result','worker_progress','matrix_result') and source.get('offset') == 0:
        label = source.get('label')
        if not isinstance(label,str) or not label.strip():
            raise SpeechUnavailable('Selected work source has no audible label')
        label = label.strip().lstrip('#').strip().rstrip('.:;').rstrip()
        if not label:
            raise SpeechUnavailable('Selected work source has no audible label')
        introduction = 'Novedades desde' if language.split('-')[0] == 'es' else 'Update from'
        text = introduction + ' ' + label[:198] + '\n\n' + text
    scope = speech_render.sha(speech_render.canonical([source['entry_binding'],source['id'],source['offset']]))
    request = {'scope':scope,'text':text}
    if source.get('offset', 0) > 0 and source.get('line_start') is not True:
        request['line_start'] = False
        # Known to continue a paragraph: its line break is a space inside the sentence.
        if source.get('line_start') is False and re.match(r'[ \t]*\r?\n', text):
            request['text'] = ' ' + text.lstrip()
    return request


def canonical_word_alignment(source, payload, language, alignment):
    """Only exact plain-text projection can certify canonical word positions.

    Markdown/URL/topic-label transformations retain approximate Follow. Do not
    guess a canonical position from provider ordinals or a text similarity match.
    """
    text = payload['text']
    spoken = speech_render.spoken_markdown(text, language, line_start=payload.get('line_start', True))
    if (not isinstance(alignment, dict)
            or alignment.get('text_sha256') != hashlib.sha256(spoken.encode()).hexdigest()
            or not text.endswith(source['text']) or not spoken.endswith(source['text']) or not isinstance(alignment.get('words'), list)
            or not 1 <= len(alignment['words']) <= 512):
        return None
    prefix = len(spoken)-len(source['text']); result = []; previous = 0; last_time = 0
    for word in alignment['words']:
        if (not isinstance(word,list) or len(word)!=4 or any(type(n) is not int for n in word)):
            return None
        begin,end,start,stop = word
        if not previous <= begin < end <= len(spoken) or not last_time <= start < stop <= 3600000:
            return None
        previous=end;last_time=stop
        if begin >= prefix:
            result.append([source['offset']+begin-prefix,source['offset']+end-prefix,start,stop])
    return {'offset':source['offset'],'words':result} if result else None


class Speech:
    def __init__(self, config):
        self.binding = Path(config['binding'])
        self.timeout = config.get('timeout_seconds', 60)
        if not self.binding.is_absolute() or type(self.timeout) is not int or not 1 <= self.timeout <= 120:
            raise ValueError('Absolute owner speech binding and bounded deadline required')
        has_incremental = 'incremental_segments' in config
        self.incremental = config.get('incremental_segments', False)
        if type(self.incremental) is not bool:
            raise ValueError('incremental_segments must be a boolean')
        self.streaming = config.get('streaming_output',False)
        if type(self.streaming) is not bool:
            raise ValueError('streaming_output must be a boolean')
        try:
            is_local = speech_render.route(self.binding)['provider'] == 'local-command'
        except (OSError, ValueError, speech_render.RenderError):
            is_local = False
        if is_local:
            if self.streaming:
                raise ValueError('Local command speech cannot declare streaming_output')
            if has_incremental and not self.incremental:
                raise ValueError('Local command speech requires incremental_segments=true')
            self.incremental = True
        self.word_timestamps = config.get('word_timestamps',False)
        if type(self.word_timestamps) is not bool:
            raise ValueError('word_timestamps must be a boolean')
        self.live_response = config.get('live_response',False)
        if type(self.live_response) is not bool:
            raise ValueError('live_response must be a boolean')
        self.provider = None  # When set, every reading must find this provider in its route.
        self.capacity = asyncio.Semaphore(2)

    def selected_voice(self, config, revision):
        """Freeze the actor's selected voice for this reading; share existing quotas."""
        from .voice_studio import configured_profiles, choice, compatible_profile
        frozen=choice(revision,revision['profile'])
        # Read with the configured model; an earlier revision keeps its voice.
        current=compatible_profile(frozen['profile'],configured_profiles(config))
        if current is None:
            raise SpeechUnavailable('Selected voice is unavailable; no fallback')
        base=speech_render.route(self.binding)
        if current['provider']=='local-command':
            if base['provider']=='local-command':
                local_base=base
            else:
                local_cfg=config.get('speech')
                if not isinstance(local_cfg,dict) or not isinstance(local_cfg.get('binding'),str):
                    raise SpeechUnavailable('Selected local voice requires the configured local-command reader')
                local_base=speech_render.route(Path(local_cfg['binding']))
                if local_base['provider']!='local-command':
                    raise SpeechUnavailable('Selected local voice requires the configured local-command reader')
            if local_base['voice']!=current['voice'] or local_base['model']!=current['model']:
                raise SpeechUnavailable('Selected local voice is unavailable; no fallback')
            result=copy.copy(self)
            result.frozen_route=speech_render.route(local_base)
            result.provider='local-command'
            result.streaming=False
            return result
        if base['provider']=='openai-realtime':
            openai_base=base
        elif base['provider']=='local-command':
            openai_cfg=config.get('speech_openai')
            if not isinstance(openai_cfg,dict) or not isinstance(openai_cfg.get('binding'),str):
                raise SpeechUnavailable('Selected voice requires the configured OpenAI reader')
            openai_base=speech_render.route(Path(openai_cfg['binding']))
            if openai_base['provider']!='openai-realtime':
                raise SpeechUnavailable('Selected voice requires the configured OpenAI reader')
        else:
            raise SpeechUnavailable('Selected voice requires the configured OpenAI reader')
        api_key_file=config.get('openai_live',{}).get('api_key_file')
        if not isinstance(api_key_file,str):
            raise SpeechUnavailable('Selected voice requires the configured OpenAI Live credentials')
        route={k:openai_base[k] for k in ('schema','cache_root','language','audio_retention_seconds','audio_cache_max_bytes') if k in openai_base}
        route.update(provider='openai-live',model=current['model'],voice=current['voice'],
            credential_file=api_key_file,purpose='read-aloud',timeout_seconds=120,
            instruction=openai_base.get('instruction','')+'\n'+frozen['delivery'])
        result=copy.copy(self)
        result.frozen_route=speech_render.route(route)
        result.provider='openai-live'
        result.timeout=120
        result.streaming=False  # Frozen Live readings must never stream the default voice.
        return result

    def receiving_route(self):
        if getattr(self,'frozen_route',None):
            return self.frozen_route
        route=speech_render.route(self.binding)
        if self.provider and route['provider']!=self.provider:
            raise SpeechUnavailable('The selected voice provider is not the configured one; no fallback')
        return route

    def renderer(self, *extra):
        only=['--provider',self.provider] if self.provider else []
        return [sys.executable,str(Path(speech_render.__file__).resolve()),'--binding',str(self.binding),*only,*extra]

    async def render(self, source, *, before_synthesis=None):
        if self.capacity.locked():
            raise SpeechUnavailable('Speech preparation capacity is occupied')
        async with self.capacity:
            retention = getattr(self, 'media_retention', None)
            completed = None
            if before_synthesis is not None:
                # A protected original can create durable state even on a cache
                # hit. Compare the binding alone so a time cutoff cannot change
                # this decision while reading or reserving audio.
                protected = retention and retention.matches_source_binding(source)
                if not getattr(self, 'frozen_route', None) and not protected:
                    config_bytes = speech_render.private_bytes(self.binding, 16384)
                    route = self.receiving_route()
                    payload = speech_request(source, route['language'])
                    completed = await retain_io(speech_render.read_completed_wav, route, payload)
                    if speech_render.private_bytes(self.binding, 16384) != config_bytes:
                        raise SpeechUnavailable('Speech receiving binding changed')
                if completed is None:
                    await before_synthesis()
            original = await retain_io(retention.begin, source, 'assistant', 'audio/wav', speech_render.MAX_AUDIO) if retention else None
            fallback = None
            fallback_provider = None
            try:
                if original:
                    route = self.receiving_route()
                    fallback_provider = route['provider']
                    payload = speech_request(source, route['language'])
                    _, _, ident = await retain_io(speech_render.render_plan, route, payload)
                    fallback = Path(route['cache_root']) / ident
                data, result = completed if completed is not None else await self._render(source)
                if original:
                    await retain_io(original.append, data)
                    await retain_io(original.finish, complete=True)
                return data, result
            finally:
                if original and not original.closed:
                    # A renderer may have durably generated the WAV before its
                    # stdout/parent confirmation was cancelled. Reuse the same
                    # supported identity plan; never discover an unrelated job.
                    if fallback and not original.used:
                        try:
                            data = speech_render.private_bytes(fallback / 'audio.wav', speech_render.MAX_AUDIO)
                            speech_render.audio_info(data, provider=fallback_provider)
                            await retain_io(original.append, data)
                        except (OSError, ValueError, speech_render.RenderError):
                            pass
                    await retain_io(original.finish, complete=False)

    async def _render(self, source):
        # The caller supplies a controller-certified part, never browser-authored text.
        config_bytes = speech_render.private_bytes(self.binding, 16384)
        route = self.receiving_route()
        payload = speech_request(source, route['language'])
        text = payload['text']
        request = json.dumps(payload).encode()
        if getattr(self,'frozen_route',None):
            request=json.dumps({'route':route,'request':payload}).encode()
        command = [sys.executable, str(Path(speech_render.__file__).resolve()), '--reading-route'] if getattr(self,'frozen_route',None) else self.renderer()
        child = await asyncio.create_subprocess_exec(*command, stdin=asyncio.subprocess.PIPE,
            stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.DEVNULL, start_new_session=True)
        try:
            async with asyncio.timeout(self.timeout):
                child.stdin.write(request)
                await child.stdin.drain()
                child.stdin.close()
                output = bytearray()
                while chunk := await child.stdout.read(min(4096, 65537 - len(output))):
                    output.extend(chunk)
                    if len(output) > 65536:
                        raise SpeechUnavailable('Speech renderer output exceeds bound')
                code = await child.wait()
                if code != 0:
                    raise SpeechUnavailable('Speech render incomplete; no automatic provider retry')
        finally:
            # Only the renderer's owned process group, independent of all workers.
            try:
                os.killpg(child.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            await child.wait()
        if speech_render.private_bytes(self.binding, 16384) != config_bytes:
            raise SpeechUnavailable('Speech receiving binding changed')
        result = json.loads(output)
        if not isinstance(result, dict):
            raise SpeechUnavailable('Speech renderer response unavailable')
        render_id = result.get('render_id', '')
        if (result.get('schema') != 'telecodex.speech-audio/v1'
                or not isinstance(render_id, str) or not re.fullmatch(r'[a-f0-9]{64}', render_id)
                or result.get('provider') not in (None, route['provider'])
                or result.get('text_sha256') != hashlib.sha256(text.encode()).hexdigest()
                or result.get('voice') != route['voice'] or result.get('language') != route['language']):
            raise SpeechUnavailable('Speech render source mismatch')
        audio = Path(route['cache_root']) / render_id / 'audio.wav'
        if result.get('audio_path') != str(audio):
            raise SpeechUnavailable('Speech renderer selected an unrelated artifact')
        for directory in (audio.parent.parent, audio.parent):
            info = directory.lstat()
            if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
                raise SpeechUnavailable('Speech artifact directory unavailable')
        data = speech_render.private_bytes(audio, speech_render.MAX_AUDIO)
        if (hashlib.sha256(data).hexdigest() != result.get('audio_sha256')
                or speech_render.audio_info(data, provider=route['provider']) != result.get('format')):
            raise SpeechUnavailable('Speech artifact integrity failed')
        return data, result

    async def stream(self, source):
        if not self.streaming or self.capacity.locked():
            raise SpeechUnavailable('Streaming speech unavailable or occupied')
        if self.receiving_route()['provider'] == 'local-command':
            raise SpeechUnavailable('Local command speech cannot stream')
        async with self.capacity:
            retention = getattr(self, 'media_retention', None)
            pcm = self.receiving_route()['provider'] in speech_render.PCM_PROVIDERS
            mime = 'audio/pcm;rate=24000;channels=1;encoding=s16le' if pcm else 'audio/mpeg'
            original = await retain_io(retention.begin, source, 'assistant', mime, speech_render.MAX_AUDIO) if retention else None
            audio_hash = hashlib.sha256()
            config_bytes = speech_render.private_bytes(self.binding,16384)
            command = self.renderer('--stream')
            child = await asyncio.create_subprocess_exec(*command,stdin=asyncio.subprocess.PIPE,
                stdout=asyncio.subprocess.PIPE,stderr=asyncio.subprocess.DEVNULL,start_new_session=True,limit=65536)
            total = 0; ended = False
            try:
                async with asyncio.timeout(self.timeout):
                    language=self.receiving_route()['language']
                    payload=speech_request(source,language)
                    request={**payload, **({'timing':True} if self.word_timestamps else {})}
                    child.stdin.write(json.dumps(request).encode());await child.stdin.drain();child.stdin.close()
                    while raw := await child.stdout.readline():
                        total += len(raw)
                        if len(raw)>65536 or total>16*1024*1024 or ended:
                            raise SpeechUnavailable('Streaming speech output exceeds bound')
                        value=json.loads(raw)
                        if value.get('type') not in ('audio','end'):
                            raise SpeechUnavailable('Speech outcome retained; no automatic retry')
                        if speech_render.private_bytes(self.binding,16384)!=config_bytes:
                            raise SpeechUnavailable('Speech receiving binding changed')
                        ended=value['type']=='end'
                        if ended:
                            # Retain the terminal frame until the process confirms success.
                            terminal=value
                        else:
                            if original:
                                data = base64.b64decode(value['data'], validate=True)
                                if hashlib.sha256(data).hexdigest() != value.get('sha256'):
                                    raise SpeechUnavailable('Streamed original integrity failed')
                                await retain_io(original.append, data)
                                audio_hash.update(data)
                            yield value
                    if await child.wait()!=0 or not ended:
                        raise SpeechUnavailable('Streaming speech incomplete')
                    if original:
                        if terminal.get('audio_bytes') != original.used or terminal.get('audio_sha256') != audio_hash.hexdigest():
                            raise SpeechUnavailable('Streamed original terminal integrity failed')
                        await retain_io(original.finish, complete=True)
                    alignment=canonical_word_alignment(source,payload,language,terminal.pop('alignment',None))
                    if alignment is not None:
                        terminal['alignment']=alignment
                    yield terminal
            finally:
                try:os.killpg(child.pid,signal.SIGKILL)
                except ProcessLookupError:pass
                await child.wait()
                if original and not original.closed:
                    await retain_io(original.finish, complete=False)
