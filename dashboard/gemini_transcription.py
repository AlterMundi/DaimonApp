"""One source-bound Gemini interpretation; the same contract as OriginalTranscription."""
import base64
import json
import threading
import time

import httpx

from .openai_live_transcription import InterpretationUnavailable
from scripts.speech_render import private_bytes


class GeminiTranscription:
    model = 'gemini-transcribe-1'
    endpoint = 'https://generativelanguage.googleapis.com/v1beta/interactions'

    def __init__(self, key_file, *, languages=(), transport=None):
        # Fail before an intent/billable call.
        key = private_bytes(key_file, 16384).decode().strip()
        if not key or any(c.isspace() for c in key):
            raise InterpretationUnavailable('project_key_unavailable')
        self._key = key
        self._languages = list(languages)
        self._transport = transport
        self._attempted = False
        self._guard = threading.Lock()

    def transcribe(self, data):
        from .live_transcription import wav_bytes
        if (not isinstance(data, bytes) or not 44 < len(data) <= 120*32000+44
                or (len(data)-44) % 2 or wav_bytes(data[44:]) != data):
            raise ValueError('Interpret one exact bounded canonical WAV')
        with self._guard:
            if self._attempted:
                raise InterpretationUnavailable('already_attempted')
            self._attempted = True
        body = {'model': self.model, 'store': False,
                'input': [{'type': 'audio', 'mime_type': 'audio/wav', 'data': base64.b64encode(data).decode()}],
                'generation_config': {'transcription_config': {'language_codes': self._languages}}}
        try:
            deadline = time.monotonic()+30
            with httpx.Client(transport=self._transport, follow_redirects=False, trust_env=False,
                              timeout=httpx.Timeout(20, connect=5, write=10, pool=5)) as client:
                with client.stream('POST', self.endpoint, headers={'x-goog-api-key': self._key}, json=body) as response:
                    if response.status_code != 200:
                        rejected = 400 <= response.status_code < 500 and response.status_code != 408
                        raise InterpretationUnavailable('rejected' if rejected else 'unconfirmed', response.status_code)
                    raw = bytearray()
                    for part in response.iter_bytes():
                        if time.monotonic() > deadline or len(raw)+len(part) > 262144:
                            raise InterpretationUnavailable()
                        raw.extend(part)
            answer = json.loads(raw)
            if answer.get('status') != 'completed' or answer.get('model') != self.model:
                raise InterpretationUnavailable()
            text = ''.join(part['text'] for step in answer['steps'] if step.get('type') == 'model_output'
                           for part in step['content'] if part.get('type') == 'text')
            if not text.strip() or '\0' in text or len(json.dumps(text, ensure_ascii=False).encode()) > 16000:
                raise InterpretationUnavailable()
            return text.strip()
        except (httpx.HTTPError, OSError, ValueError, TypeError, AttributeError, KeyError):
            raise InterpretationUnavailable() from None
