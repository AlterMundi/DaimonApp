"""Finite Gemini text reading for the existing speech renderer.

Same contract as openai_speech.render: one attempt, verified mono 24 kHz PCM16
as it arrives, then the final WAV and its receipt. No cache, retry or fallback.
"""
import base64
from contextlib import suppress
import io
import json
import time
from urllib.request import HTTPRedirectHandler, Request, build_opener
import wave


class SpeechError(Exception):
    pass


class _NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, *_):
        return None


def connect(endpoint, fields, token, timeout):
    request = Request(endpoint, data=json.dumps(fields, ensure_ascii=False).encode(),
                      headers={'x-goog-api-key': token, 'Content-Type': 'application/json'})
    return build_opener(_NoRedirect).open(request, timeout=timeout)


def events(response, deadline):
    """The JSON of each `data:` line; other SSE lines carry nothing we use."""
    for _ in range(65536):
        if time.monotonic() >= deadline:
            raise SpeechError('speech-deadline')
        line = response.readline(1024 * 1024 + 1)
        if not line:
            return
        if len(line) > 1024 * 1024:
            raise SpeechError('speech-event-bound')
        if time.monotonic() >= deadline:
            raise SpeechError('speech-deadline')
        if line.startswith(b'data:') and line[5:].strip() != b'[DONE]':
            event = json.loads(line[5:])
            if not isinstance(event, dict):
                raise SpeechError('speech-event-shape')
            yield event
    raise SpeechError('speech-event-count-bound')


def render(config, fields, token, max_audio, *, connector=None, progress=None, on_pcm=None):
    started = time.monotonic()
    deadline = started + config['timeout_seconds']
    if progress:
        progress({'stage': 'response_intent', 'model': config['model']})
    response = (connector or connect)(config['endpoint'], fields, token, config['timeout_seconds'])
    pcm = bytearray()
    first_audio = usage = None
    try:
        for event in events(response, deadline):
            kind = event.get('event_type')
            if kind == 'error':
                raise SpeechError('speech-provider-error')
            if kind == 'step.delta' and event['delta'].get('type') == 'audio':
                delta = event['delta']
                if (delta.get('mime_type'), delta.get('sample_rate'), delta.get('channels')) != ('audio/l16', 24000, 1):
                    raise SpeechError('speech-audio-format')
                data = base64.b64decode(delta['data'], validate=True)
                if not data or len(data) % 2 or len(pcm) + len(data) > max_audio - 44:
                    raise SpeechError('speech-audio-bound')
                if first_audio is None:
                    first_audio = int((time.monotonic() - started) * 1000)
                pcm.extend(data)
                if on_pcm:
                    on_pcm(data)
            elif kind == 'interaction.completed':
                done = event['interaction']
                usage = done.get('usage')
                if done.get('status') != 'completed' or done.get('model') != config['model'] or not pcm:
                    raise SpeechError('speech-response-incomplete')
                if not isinstance(usage, dict) or len(json.dumps(usage).encode()) > 8192:
                    raise SpeechError('speech-usage-incomplete')
                break
        else:
            raise SpeechError('speech-response-incomplete')
    finally:
        with suppress(Exception):
            response.close()
    output = io.BytesIO()
    with wave.open(output, 'wb') as wav:
        wav.setnchannels(1)
        wav.setsampwidth(2)
        wav.setframerate(24000)
        wav.writeframes(pcm)
    receipt = {'model': config['model'], 'usage': usage, 'first_pcm_millis': first_audio,
               'generation_millis': int((time.monotonic() - started) * 1000),
               'audio_millis': len(pcm) * 1000 // 48000, 'hearing': 'not_observed'}
    if progress:
        progress({'stage': 'response_completed', **receipt})
    return output.getvalue(), receipt
