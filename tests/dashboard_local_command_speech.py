"""Dashboard integration for local-command default read-aloud, OpenAI backup, and GPT-Live compatibility."""
import asyncio
import hashlib
import io
import json
from pathlib import Path
import queue
import sys
import tempfile
import time
import unittest
from unittest.mock import patch
import uuid
import wave

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from fastapi import FastAPI
from fastapi.testclient import TestClient
from dashboard.app import create_app
from dashboard.avatar_workshop import AvatarWorkshop
from dashboard.openai_live import LiveCall, session_spec
from dashboard.openai_live_api import install as install_live
from dashboard.native_history import NativeHistory
from dashboard.speech import Speech, SpeechUnavailable, speech_part
from dashboard.voice_studio import apply_choice, choice, configured_profiles
from scripts import speech_render as renderer

sys.path.insert(0, str(Path(__file__).resolve().parent))
import dashboard_native_context as context_fixtures


def wav_bytes(rate=48000, channels=1, frames=4800):
    buf = io.BytesIO()
    with wave.open(buf, 'wb') as handle:
        handle.setnchannels(channels)
        handle.setsampwidth(2)
        handle.setframerate(rate)
        handle.writeframes(b'\x03\x00' * frames * channels)
    return buf.getvalue()


def write_executable(path: Path, body: str):
    path.write_text('#!/usr/bin/env python3\n' + body)
    path.chmod(0o700)
    return path


class FakeProvider:
    human = 100
    binding_bytes = b'local-command-dashboard-fixture'

    def __init__(self, root: Path, text: str):
        self.root = root
        self.binding = 'a' * 64
        self.text = text
        self.revision = hashlib.sha256(text.encode()).hexdigest()
        self.receiver = {
            'db_path': str(root / 'receiver.sqlite'),
            'voice': {'transcription_profiles': {'openai': {'command': ['/bin/true']}}},
        }
        self.journal = context_fixtures.Journal()
        self.media_retention = None

    def authorized(self, human):
        return human == 100

    def assert_binding(self):
        pass

    def close(self):
        pass

    def status(self):
        return {'ok': True, 'sessions': []}

    def presentation(self, command):
        return {
            'binding': self.binding,
            'foreground_live_window': 'journal-input/v1',
            'voice_available': True,
            'foreground_context': 'v1',
            'foreground_resume': 'v1',
            'foreground_public_live_transcripts': 'v1',
        }

    def conversation_foreground_delegate(self, body):
        raise AssertionError('unused in this fixture')

    def presentation_list(self, *args):
        return {
            'binding': self.binding,
            'items': [{
                'id': 'native:1',
                'kind': 'integrator_answer',
                'sequence': 1,
                'revision': self.revision,
                'text_sha256': self.revision,
                'preview': self.text[:200],
            }],
        }

    def presentation_part(self, source, revision, offset):
        if source != 'native:1' or revision != self.revision or offset < 0 or offset >= len(self.text):
            raise ValueError('Unknown source')
        chunk = self.text[offset:offset + 1600]
        next_offset = offset + len(chunk) if offset + len(chunk) < len(self.text) else None
        return {
            'id': source,
            'kind': 'integrator_answer',
            'revision': revision,
            'offset': offset,
            'text': chunk,
            'next_offset': next_offset,
            'label': 'Conversation',
            'entry_binding': [100, {'chat_id': 100, 'thread_id': 7}, 1, 'thread'],
        }

    def public_live_binding(self, binding):
        return {
            'binding': binding,
            'entry_binding': [100, {'chat_id': 100, 'thread_id': 7}, 1, 'thread'],
            'native_thread': 'thread',
        }

    def public_live_integrator_context(self, frozen, max_bytes):
        return {
            'kind': 'current_integrator_conversation',
            'thread': frozen['native_thread'],
            'messages': [],
            'earlier_history_available': False,
        }

    def conversation_live_context(self, body):
        return self.journal.conversation_live_context(body)


class FakeLiveClient:
    instances = []

    def __init__(self, key):
        self.events = queue.Queue()
        self.sent = []
        self.spec = None
        FakeLiveClient.instances.append(self)

    def prepare_transport(self):
        return None

    def create(self, sdp, spec):
        self.spec = spec
        return LiveCall('live_opaque:provider/local-test', 'v=0 answer')

    def attach(self, call):
        self.session_id = call.session_id
        self.events.put({'type': 'session.started', 'event_id': 'start', 'session': {'id': call.session_id}})
        return self

    def receive(self):
        try:
            return self.events.get(timeout=0.02)
        except queue.Empty:
            return None

    def send(self, event):
        self.sent.append(event)
        if event['type'] == 'session.close':
            self.events.put({
                'type': 'session.closed',
                'event_id': 'closed',
                'reason': 'close_requested',
                'session': {'id': self.session_id},
                'usage': {'seconds': 1},
            })

    def detach(self):
        pass


class LocalCommandDashboard(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.long_text = ' '.join(f'Oración número {i} para probar partición corta en español.' for i in range(1, 20))
        self.provider = FakeProvider(self.root, self.long_text)
        self.key = self.root / 'openai.key'
        self.key.write_text('sk-synthetic-local-only')
        self.key.chmod(0o600)
        self.identity_file = self.root / 'identity.txt'
        self.identity_file.write_text('You are CompAII. Be concise.')
        self.identity_file.chmod(0o600)
        self.backend_file = self.root / 'backend.txt'
        self.backend_file.write_text('Backend instructions.')
        self.backend_file.chmod(0o600)
        self.weights = self.root / 'maria-v2.pt'
        self.weights.write_bytes(b'maria-v2-weights')
        self.weights.chmod(0o600)
        self.synth_log = self.root / 'local-calls.jsonl'
        self.synth_ok = write_executable(
            self.root / 'local-ok',
            f"""import io, json, sys, wave
req = json.loads(sys.stdin.buffer.read().decode())
with open({str(self.synth_log)!r}, 'a', encoding='utf-8') as out:
    out.write(json.dumps(req) + '\\n')
buf = io.BytesIO()
with wave.open(buf, 'wb') as handle:
    handle.setnchannels(1); handle.setsampwidth(2); handle.setframerate(48000)
    handle.writeframes(b'\\x04\\x00' * 4800)
sys.stdout.buffer.write(buf.getvalue())
""",
        )
        self.synth_fail = write_executable(
            self.root / 'local-fail',
            "import sys\n_ = sys.stdin.buffer.read()\nsys.exit(2)\n",
        )
        self.local_binding = self.root / 'local-route.json'
        self.write_local_route(self.synth_ok)
        self.openai_binding = self.root / 'openai-route.json'
        self.openai_binding.write_text(json.dumps({
            'schema': renderer.SCHEMA,
            'provider': 'openai-realtime',
            'model': 'gpt-realtime-2.1-mini',
            'voice': 'cedar',
            'language': 'es-AR',
            'instruction': 'Hablá español rioplatense.',
            'credential_file': str(self.key),
            'cache_root': str(self.root / 'openai-cache'),
        }))
        self.openai_binding.chmod(0o600)

    def write_local_route(self, exe: Path, model='maria-v2-es-ar', voice='profunda_octava'):
        self.local_binding.write_text(json.dumps({
            'schema': renderer.SCHEMA,
            'provider': 'local-command',
            'model': model,
            'voice': voice,
            'language': 'es-AR',
            'command': [str(exe)],
            'digest_files': [str(self.weights)],
            'cache_root': str(self.root / 'local-cache'),
            'timeout_seconds': 15,
        }))
        self.local_binding.chmod(0o600)

    def base_config(self, **overrides):
        state = self.root / 'state'
        state.mkdir(mode=0o700, exist_ok=True)
        cfg = {
            'origin': 'https://example.invalid',
            'state_dir': str(state),
            'bot_id': 42,
            'session_secret': 's' * 64,
            'voice_services_only': 'openai',
            'voice_services_default': 'openai',
            'speech_default': 'local',
            'speech': {'binding': str(self.local_binding), 'incremental_segments': True},
            'speech_openai': {'binding': str(self.openai_binding), 'incremental_segments': True},
            'openai_live': {
                'enabled': True,
                'api_key_file': str(self.key),
                'identity_file': str(self.identity_file),
                'backend_instructions_file': str(self.backend_file),
                'backend_model': 'explicit-backend',
                'session_seconds': 300,
                'match_conversation_voice': True,
                'backend_mode': 'native',
                'native_backend_enabled': True,
                'session_options': {'audio': {'output': {'voice': 'cedar'}}},
            },
            'voice_studio': {'voices': ['willow']},
        }
        cfg.update(overrides)
        return cfg

    def authenticated_client(self, config):
        app = create_app(config=config, provider=self.provider, validator=lambda raw, bot_id: 100)
        client = TestClient(app, base_url='https://example.invalid')
        self.addCleanup(client.close)
        launch = client.post('/api/session', json={'init_data': 'signed'}, headers={'Origin': 'https://example.invalid'})
        self.assertEqual(launch.status_code, 200, launch.text)
        cookie = launch.cookies['telecodex_dashboard']
        base_headers = {'Origin': 'https://example.invalid', 'Cookie': f'telecodex_dashboard={cookie}'}
        interaction = client.get('/api/interaction', headers=base_headers)
        self.assertEqual(interaction.status_code, 200, interaction.text)
        csrf = interaction.json()['csrf']
        headers = {**base_headers, 'X-Dashboard-CSRF': csrf}
        return app, client, headers

    def test_streaming_output_and_false_incremental_rejected_for_local_command(self):
        with self.assertRaisesRegex(ValueError, 'streaming_output'):
            Speech({'binding': str(self.local_binding), 'streaming_output': True})
        cfg = self.base_config(speech={'binding': str(self.local_binding), 'streaming_output': True})
        with self.assertRaisesRegex(ValueError, 'streaming_output'):
            create_app(config=cfg, provider=self.provider, validator=lambda raw, bot_id: 100)
        with self.assertRaisesRegex(ValueError, 'incremental_segments'):
            Speech({'binding': str(self.local_binding), 'incremental_segments': False})
        cfg_no_inc = self.base_config(speech={'binding': str(self.local_binding), 'incremental_segments': False})
        with self.assertRaisesRegex(ValueError, 'incremental_segments'):
            create_app(config=cfg_no_inc, provider=self.provider, validator=lambda raw, bot_id: 100)
        # Omitting incremental_segments still enforces 240-char chunking for local-command
        engine = Speech({'binding': str(self.local_binding)})
        self.assertTrue(engine.incremental)

    def test_speech_part_preserves_terminal_none_when_markdown_span_consumes_window(self):
        bold = '**' + ('palabra ' * 40).strip() + '**'
        self.assertGreater(len(bold), 240)
        source = {
            'id': 'native:1', 'kind': 'integrator_answer', 'offset': 0,
            'text': bold, 'next_offset': None,
        }
        selected = speech_part(source, 240)
        self.assertEqual(selected['text'], bold)
        self.assertIsNone(selected['next_offset'])

        # Non-terminal canonical window preserves its own next_offset when fully consumed
        source_more = {**source, 'next_offset': 1600}
        selected_more = speech_part(source_more, 240)
        self.assertEqual(selected_more['text'], bold)
        self.assertEqual(selected_more['next_offset'], 1600)

    def test_production_local_default_240_chunks_explicit_openai_backup_and_retired_blocked(self):
        # 1. Explicit speech_default='local' with voice_services_only='openai' (even omitting incremental_segments)
        cfg = self.base_config(speech={'binding': str(self.local_binding)})
        _, client, headers = self.authenticated_client(cfg)
        caps = client.get('/api/interaction', headers=headers).json()
        self.assertEqual(caps['voice_services_only'], 'openai')
        self.assertEqual(caps['voice_services_default'], 'openai')
        self.assertEqual(caps['speech_default_provider'], 'local-command')
        self.assertTrue(caps['can_openai_speech_backup'])
        self.assertFalse(caps['can_stream_speech'])

        openai_calls = []
        real_render = Speech._render

        async def spy_render(engine, source):
            if engine.receiving_route()['provider'] != 'local-command':
                openai_calls.append((engine.receiving_route()['provider'], source))
                data = wav_bytes(rate=24000, frames=2400)
                return data, {
                    'provider': engine.receiving_route()['provider'],
                    'audio_sha256': hashlib.sha256(data).hexdigest(),
                }
            return await real_render(engine, source)

        body = {'source': 'native:1', 'revision': self.provider.revision, 'offset': 0}
        with patch.object(Speech, '_render', spy_render):
            # Native-style request (no speech_provider) -> local-command with 240-char chunk & zero OpenAI calls
            first = client.post('/api/gateway/v1/speech', json=body, headers=headers)
            self.assertEqual(first.status_code, 200, first.text)
            self.assertEqual(first.headers['x-speech-provider'], 'local-command')
            end_offset = int(first.headers['x-presentation-end-offset'])
            self.assertGreater(end_offset, 0)
            self.assertLessEqual(end_offset, 240)
            next_offset = int(first.headers['x-presentation-next-offset'])
            self.assertEqual(next_offset, end_offset)
            lookahead = int(first.headers['x-presentation-lookahead-offset'])
            self.assertGreater(lookahead, next_offset)
            self.assertLessEqual(lookahead - next_offset, 240)
            self.assertEqual(renderer.audio_info(first.content, provider='local-command')['sample_rate_hz'], 48000)
            self.assertEqual(openai_calls, [], 'Default local-command must make zero OpenAI calls')

            # Mixed-version old web tab sending speech_provider='openai' WITHOUT speech_backup=true
            # is refused with 409 BEFORE any provider call (at offset 0 AND continuation offsets).
            for off in (0, next_offset):
                old_tab = client.post(
                    '/api/interaction/audio',
                    json={**body, 'offset': off, 'speech_provider': 'openai'},
                    headers=headers,
                )
                self.assertEqual(old_tab.status_code, 409, old_tab.text)
                self.assertIn('Refresh', old_tab.json()['detail'])
            self.assertEqual(openai_calls, [], 'Old web tab must never trigger paid OpenAI synthesis')

            # speech_backup=true with non-OpenAI provider is rejected
            bad_flag = client.post(
                '/api/interaction/audio',
                json={**body, 'speech_provider': 'local', 'speech_backup': True},
                headers=headers,
            )
            self.assertEqual(bad_flag.status_code, 409)
            self.assertEqual(openai_calls, [])

            # Explicit OpenAI backup from new web Settings (speech_backup=true) succeeds
            backup = client.post(
                '/api/interaction/audio',
                json={**body, 'speech_provider': 'openai', 'speech_backup': True},
                headers=headers,
            )
            self.assertEqual(backup.status_code, 200, backup.text)
            self.assertEqual(backup.headers['x-speech-provider'], 'openai-realtime')
            self.assertEqual(len(openai_calls), 1)

            # Frozen native contract /api/gateway/v1/speech accepts explicit speech_provider='openai' directly
            native_backup = client.post(
                '/api/gateway/v1/speech',
                json={**body, 'speech_provider': 'openai'},
                headers=headers,
            )
            self.assertEqual(native_backup.status_code, 200, native_backup.text)
            self.assertEqual(native_backup.headers['x-speech-provider'], 'openai-realtime')
            self.assertEqual(len(openai_calls), 2)

            # Retired legacy 'current' profile remains denied under voice_services_only=openai
            retired = client.post('/api/interaction/audio', json={**body, 'speech_provider': 'current'}, headers=headers)
            self.assertEqual(retired.status_code, 409)

        # Retired legacy provider in [speech] (e.g. qwen-tts) must remain blocked under speech_default='local'
        qwen_binding = self.root / 'qwen-route.json'
        qwen_binding.write_text(json.dumps({
            'schema': renderer.SCHEMA,
            'provider': 'qwen-tts',
            'model': 'qwen-tts-v1',
            'voice': 'Chelsie',
            'language': 'es-AR',
            'endpoint': 'https://dashscope.aliyuncs.com/api/v1/services/aigc/multimodal-generation/generation',
            'credential_file': str(self.key),
            'cache_root': str(self.root / 'qwen-cache'),
        }))
        qwen_binding.chmod(0o600)
        with self.assertRaisesRegex(ValueError, 'local-command'):
            create_app(config=self.base_config(speech={'binding': str(qwen_binding)}),
                       provider=self.provider, validator=lambda raw, bot_id: 100)
        # Without explicit speech_default, retired qwen-tts under voice_services_only=openai stays retired
        cfg_retired = self.base_config(speech={'binding': str(qwen_binding)})
        cfg_retired.pop('speech_default')
        _, client_retired, headers_retired = self.authenticated_client(cfg_retired)
        caps_retired = client_retired.get('/api/interaction', headers=headers_retired).json()
        self.assertEqual(caps_retired['speech_default_provider'], 'openai-realtime')

    def test_reading_default_independent_of_asr_and_fail_closed_on_restart(self):
        # 1. Without voice_services_only and without speech_default, a valid local-command
        #    route ALWAYS wins over voice_services_default='openai'.
        cfg_no_only = self.base_config()
        cfg_no_only.pop('voice_services_only')
        cfg_no_only.pop('speech_default')
        _, client, headers = self.authenticated_client(cfg_no_only)
        caps = client.get('/api/interaction', headers=headers).json()
        self.assertEqual(caps['voice_services_default'], 'openai')
        self.assertIsNone(caps['voice_services_only'])
        self.assertEqual(caps['speech_default_provider'], 'local-command')
        self.assertTrue(caps['can_openai_speech_backup'])

        # 2. Under voice_services_only='openai' WITHOUT speech_default, a mounted local-command
        #    route refuses startup rather than creating an ambiguous implicit fallback on restart.
        cfg_ambiguous = self.base_config()
        cfg_ambiguous.pop('speech_default')
        with self.assertRaisesRegex(ValueError, 'speech_default="local"'):
            create_app(config=cfg_ambiguous, provider=self.provider, validator=lambda raw, bot_id: 100)

        # 3. Missing binding or corrupt JSON at restart MUST refuse startup (NEVER fall back to OpenAI),
        #    both with explicit speech_default='local' AND without voice_services_only.
        corrupt = self.root / 'corrupt-route.json'
        corrupt.write_text('{not valid json')
        corrupt.chmod(0o600)
        missing = self.root / 'missing-route.json'
        for bad_path in (corrupt, missing):
            for mode in ('explicit_local', 'no_only_flag'):
                with self.subTest(bad=bad_path.name, mode=mode):
                    cfg = self.base_config(speech={'binding': str(bad_path)})
                    if mode == 'no_only_flag':
                        cfg.pop('voice_services_only')
                        cfg.pop('speech_default')
                    with self.assertRaisesRegex(ValueError, 'unreadable or invalid'):
                        create_app(config=cfg, provider=self.provider, validator=lambda raw, bot_id: 100)

    def test_supervisor_timeout_and_cancellation_kill_detached_local_descendants(self):
        for mode in ('timeout', 'cancel'):
            with self.subTest(mode=mode):
                started = self.root / f'sup-{mode}.started'
                survived = self.root / f'sup-{mode}.survived'
                grandchild = write_executable(
                    self.root / f'sup-{mode}-grandchild',
                    f"""import time
with open({str(started)!r}, 'w', encoding='utf-8') as out:
    out.write('1')
time.sleep(1.5)
with open({str(survived)!r}, 'w', encoding='utf-8') as out:
    out.write('ALIVE')
""",
                )
                slow_exe = write_executable(
                    self.root / f'sup-{mode}-tts',
                    f"""import subprocess, sys, time
_ = sys.stdin.buffer.read()
sys.stdout.close()
subprocess.Popen([sys.executable, {str(grandchild)!r}], start_new_session=True)
time.sleep(30)
""",
                )
                route_path = self.root / f'sup-{mode}-route.json'
                route_path.write_text(json.dumps({
                    'schema': renderer.SCHEMA,
                    'provider': 'local-command',
                    'model': 'ratios-v2-es-ar',
                    'voice': 'profunda_octava',
                    'language': 'es-AR',
                    'command': [str(slow_exe)],
                    'digest_files': [],
                    'cache_root': str(self.root / f'sup-{mode}-cache'),
                    'timeout_seconds': 20,  # inner timeout much longer than outer supervisor timeout
                }))
                route_path.chmod(0o600)
                engine = Speech({'binding': str(route_path), 'timeout_seconds': 1 if mode == 'timeout' else 15})
                source = {
                    'id': f'native:{mode}', 'kind': 'integrator_answer', 'offset': 0,
                    'text': f'Prueba de cierre supervisor {mode}.',
                    'entry_binding': [100, {'chat_id': 100, 'thread_id': 7}, 1, 'thread'],
                }

                async def run_case():
                    if mode == 'timeout':
                        with self.assertRaises(TimeoutError):
                            await engine.render(source)
                    else:
                        task = asyncio.create_task(engine.render(source))
                        deadline = time.monotonic() + 5.0
                        while not started.exists() and time.monotonic() < deadline:
                            await asyncio.sleep(0.05)
                        self.assertTrue(started.exists(), 'Expected detached grandchild to start')
                        task.cancel()
                        with self.assertRaises(asyncio.CancelledError):
                            await task
                    self.assertFalse(engine.capacity.locked(), 'Speech capacity slot must be released after kill')

                asyncio.run(run_case())
                self.assertTrue(started.exists(), 'Expected detached grandchild to start before supervisor kill')
                time.sleep(1.8)
                self.assertFalse(survived.exists(), f'Detached grandchild survived supervisor {mode}')

    def test_local_failure_returns_plain_503_zero_openai_fallback_and_explicit_retry_succeeds(self):
        self.write_local_route(self.synth_fail)
        _, client, headers = self.authenticated_client(self.base_config())
        openai_calls = []
        real_render = Speech._render

        async def spy_render(engine, source):
            if engine.receiving_route()['provider'] != 'local-command':
                openai_calls.append(engine.receiving_route()['provider'])
                data = wav_bytes(rate=24000, frames=2400)
                return data, {
                    'provider': engine.receiving_route()['provider'],
                    'audio_sha256': hashlib.sha256(data).hexdigest(),
                }
            return await real_render(engine, source)

        body = {'source': 'native:1', 'revision': self.provider.revision, 'offset': 0}
        with patch.object(Speech, '_render', spy_render):
            failed = client.post('/api/interaction/audio', json=body, headers=headers)
            self.assertEqual(failed.status_code, 503, failed.text)
            payload = failed.json()
            self.assertEqual(payload['speech_provider'], 'local-command')
            self.assertTrue(payload['backup_available'])
            self.assertEqual(payload['backup_provider'], 'openai')
            self.assertEqual(payload['detail'], 'Ratios could not read this message. You can choose OpenAI in Settings.')
            self.assertNotIn('no automatic fallback', payload['detail'].lower())
            self.assertEqual(failed.headers['x-speech-provider'], 'local-command')
            self.assertEqual(failed.headers['x-speech-backup-available'], 'openai')
            self.assertEqual(openai_calls, [], 'Failed local-command must NEVER silently fall back to OpenAI')

            # Explicit OpenAI backup via Settings (speech_backup=true) succeeds
            retry = client.post(
                '/api/interaction/audio',
                json={**body, 'speech_provider': 'openai', 'speech_backup': True},
                headers=headers,
            )
            self.assertEqual(retry.status_code, 200, retry.text)
            self.assertEqual(retry.headers['x-speech-provider'], 'openai-realtime')
            self.assertEqual(openai_calls, ['openai-realtime'])

    def test_hot_missing_or_unreadable_local_binding_returns_503_with_backup_available(self):
        _, client, headers = self.authenticated_client(self.base_config())
        body = {'source': 'native:1', 'revision': self.provider.revision, 'offset': 0}

        # Stale source revision must still return 409 before local route lookup
        stale = client.post('/api/interaction/audio', json={**body, 'revision': 'stale-rev'}, headers=headers)
        self.assertEqual(stale.status_code, 409)

        # Delete the local binding AFTER startup -> BOTH web and native endpoints return 503 with backup_available=true
        self.local_binding.unlink()
        for endpoint in ('/api/interaction/audio', '/api/gateway/v1/speech'):
            with self.subTest(case='deleted', endpoint=endpoint):
                res = client.post(endpoint, json=body, headers=headers)
                self.assertEqual(res.status_code, 503, res.text)
                payload = res.json()
                self.assertEqual(payload['detail'], 'Ratios could not read this message. You can choose OpenAI in Settings.')
                self.assertEqual(payload['speech_provider'], 'local-command')
                self.assertTrue(payload['backup_available'])
                self.assertEqual(payload['backup_provider'], 'openai')
                self.assertEqual(res.headers['x-speech-provider'], 'local-command')
                self.assertEqual(res.headers['x-speech-backup-available'], 'openai')

        # Corrupt JSON AFTER startup -> still 503 with backup_available=true
        self.local_binding.write_text('{corrupt')
        self.local_binding.chmod(0o600)
        res_corrupt = client.post('/api/interaction/audio', json=body, headers=headers)
        self.assertEqual(res_corrupt.status_code, 503, res_corrupt.text)
        self.assertTrue(res_corrupt.json()['backup_available'])

        # Hot-swapping the local binding to a non-local route AFTER startup -> still fails closed with 503!
        self.local_binding.write_text(self.openai_binding.read_text())
        self.local_binding.chmod(0o600)
        res_swap = client.post('/api/interaction/audio', json=body, headers=headers)
        self.assertEqual(res_swap.status_code, 503, res_swap.text)
        self.assertEqual(res_swap.json()['speech_provider'], 'local-command')
        self.assertTrue(res_swap.json()['backup_available'])

    def test_render_plan_runs_off_event_loop_when_media_retention_enabled(self):
        import threading
        from dashboard.media_retention import MediaRetention

        thread_uuid = str(uuid.uuid4())
        retention = MediaRetention({
            'directory': str(self.root / 'retained-media'),
            'human_id': 100,
            'chat_id': 100,
            'topic_id': 7,
            'native_thread': thread_uuid,
            'max_bytes': 16 * 1024 * 1024,
            'since': '2026-01-01T00:00:00+00:00',
        })
        engine = Speech({'binding': str(self.local_binding), 'incremental_segments': True})
        engine.media_retention = retention
        source = {
            'id': 'native:1', 'kind': 'integrator_answer', 'offset': 0,
            'text': 'Prueba de retención sin bloquear el loop.',
            'entry_binding': [100, {'chat_id': 100, 'thread_id': 7}, 1, thread_uuid],
            'revision': self.provider.revision,
        }
        plan_threads = []
        loop_thread = []
        real_plan = renderer.render_plan

        def spy_plan(*args, **kwargs):
            plan_threads.append(threading.get_ident())
            return real_plan(*args, **kwargs)

        async def run_case():
            loop_thread.append(threading.get_ident())
            with patch.object(renderer, 'render_plan', spy_plan):
                data, meta = await engine.render(source)
                self.assertEqual(meta['provider'], 'local-command')
                self.assertGreater(len(data), 44)

        asyncio.run(run_case())
        self.assertTrue(plan_threads, 'Expected render_plan to be called during retained render')
        self.assertNotIn(loop_thread[0], plan_threads, 'render_plan must run via retain_io off the asyncio event loop')

    def test_match_conversation_voice_live_opens_with_openai_backup_without_crashing(self):
        for mode in ('none', 'local', 'saved_openai_willow'):
            with self.subTest(mode=mode):
                FakeLiveClient.instances.clear()
                sub = self.root / f'live-case-{mode}'
                sub.mkdir(mode=0o700)
                cfg = self.base_config(state_dir=str(sub))
                app, client, headers = self.authenticated_client(cfg)
                profiles = configured_profiles(cfg)
                local_profile = next(p for p in profiles if p['provider'] == 'local-command')
                willow_profile = next(p for p in profiles if p['provider'] == 'openai' and p['voice'] == 'willow')
                expected_voice = 'cedar'
                if mode == 'local':
                    rev_id = str(uuid.uuid4())
                    app.state.avatar_workshop.voice_save(100, rev_id, local_profile, '', None, 0, 'Profunda octava')
                    app.state.avatar_workshop.voice_select(100, rev_id, 1, profiles)
                elif mode == 'saved_openai_willow':
                    rev_id = str(uuid.uuid4())
                    app.state.avatar_workshop.voice_save(100, rev_id, willow_profile, 'Warm and clear.', None, 0, 'Willow')
                    app.state.avatar_workshop.voice_select(100, rev_id, 1, profiles)
                    expected_voice = 'willow'
                with patch('dashboard.openai_live_api.OpenAILive', FakeLiveClient):
                    with client.websocket_connect('/api/interaction/voice/gpt-live', headers=headers) as ws:
                        visit = str(uuid.uuid4())
                        ws.send_json({
                            'id': visit,
                            'binding': self.provider.binding,
                            'csrf': headers['X-Dashboard-CSRF'],
                            'backend': 'native',
                            'voice_start': 'new',
                        })
                        prepared = None
                        for _ in range(5):
                            msg = ws.receive_json()
                            if msg['type'] == 'prepared':
                                prepared = msg
                                break
                        self.assertIsNotNone(prepared)
                        admission = prepared['admission']
                        self.assertEqual(admission['voice_choice']['profile']['provider'], 'openai')
                        self.assertEqual(admission['voice_choice']['profile']['voice'], expected_voice)
                        self.assertIn('voice_backup', admission)
                        self.assertEqual(admission['voice_backup']['provider'], 'openai-live')
                        self.assertEqual(admission['voice_backup']['voice'], expected_voice)
                        self.assertEqual(admission['voice_backup']['configured_voice'], 'profunda_octava')
                        self.assertEqual(admission['voice_backup']['reason'], 'local_command_read_aloud_only')
                        self.assertEqual(
                            admission['voice_backup']['message'],
                            'Live conversation uses OpenAI; Ratios is for reading replies.',
                        )
                        ws.send_json({'type': 'offer', 'sdp': 'v=0 offer'})
                        answer = ws.receive_json()
                        self.assertEqual(answer['type'], 'answer')
                        self.assertEqual(FakeLiveClient.instances[-1].spec['audio']['output']['voice'], expected_voice)
                        ws.send_json({'type': 'close', 'reason': 'user_stopped'})

    def test_apply_choice_rejects_local_command_for_gpt_live(self):
        cfg = self.base_config()
        profiles = configured_profiles(cfg)
        local_profile = next(p for p in profiles if p['provider'] == 'local-command')
        local_choice = choice(None, local_profile)
        spec = session_spec('You are CompAII.', client_delegation=True,
                            session_options={'audio': {'output': {'voice': 'cedar'}}})
        with self.assertRaisesRegex(ValueError, 'incompatible'):
            apply_choice(spec, local_choice, profiles)

    def test_selected_voice_freezes_local_and_openai_from_either_base_and_preserves_saved_openai(self):
        cfg = self.base_config()
        profiles = configured_profiles(cfg)
        local_profile = next(p for p in profiles if p['provider'] == 'local-command')
        openai_profile = next(p for p in profiles if p['provider'] == 'openai' and p['voice'] == 'willow')

        store = AvatarWorkshop(self.root / 'sel-workshop')
        local_id = str(uuid.uuid4())
        openai_id = str(uuid.uuid4())
        store.voice_save(100, local_id, local_profile, '', None, 0, 'Profunda octava')
        store.voice_save(100, openai_id, openai_profile, 'Calm and clear.', local_id, 1, 'Willow backup')

        local_engine = Speech({'binding': str(self.local_binding), 'incremental_segments': True})
        openai_engine = Speech({'binding': str(self.openai_binding), 'incremental_segments': True})

        # Select OpenAI backup revision: works from BOTH local-command base and openai-realtime base!
        store.voice_select(100, openai_id, 2, profiles)
        saved_openai = store.voice_for_conversation(100, profiles)
        from_local = local_engine.selected_voice(cfg, saved_openai)
        from_openai = openai_engine.selected_voice(cfg, saved_openai)
        self.assertEqual(from_local.receiving_route()['provider'], 'openai-live')
        self.assertEqual(from_local.receiving_route()['voice'], 'willow')
        self.assertEqual(from_openai.receiving_route()['provider'], 'openai-live')
        self.assertEqual(from_openai.receiving_route()['voice'], 'willow')

        # Existing saved OpenAI voice choice opens cleanly via explicit speech_provider='openai' + speech_backup=true,
        # while default local read-aloud stays on local-command (zero OpenAI spend!).
        app, client, headers = self.authenticated_client(cfg)
        app.state.avatar_workshop.voice_save(100, openai_id, openai_profile, 'Calm and clear.', None, 0, 'Willow backup')
        app.state.avatar_workshop.voice_select(100, openai_id, 1, profiles)
        seen_providers = []
        real_render = Speech._render

        async def spy_render(engine, source):
            prov = engine.receiving_route()['provider']
            seen_providers.append((prov, engine.receiving_route()['voice']))
            if prov != 'local-command':
                data = wav_bytes(rate=24000, frames=2400)
                return data, {'provider': prov, 'audio_sha256': hashlib.sha256(data).hexdigest()}
            return await real_render(engine, source)

        body = {'source': 'native:1', 'revision': self.provider.revision, 'offset': 0}
        with patch.object(Speech, '_render', spy_render):
            default_res = client.post('/api/interaction/audio', json=body, headers=headers)
            self.assertEqual(default_res.status_code, 200)
            self.assertEqual(default_res.headers['x-speech-provider'], 'local-command')
            openai_res = client.post(
                '/api/interaction/audio',
                json={**body, 'speech_provider': 'openai', 'speech_backup': True},
                headers=headers,
            )
            self.assertEqual(openai_res.status_code, 200)
            self.assertEqual(openai_res.headers['x-speech-provider'], 'openai-live')
        self.assertEqual(seen_providers, [('local-command', 'profunda_octava'), ('openai-live', 'willow')])

        # Select local-command revision: works from BOTH local-command base and openai-realtime base!
        store.voice_select(100, local_id, 3, profiles)
        saved_local = store.voice_for_conversation(100, profiles)
        frozen_local_a = local_engine.selected_voice(cfg, saved_local)
        frozen_local_b = openai_engine.selected_voice(cfg, saved_local)
        self.assertEqual(frozen_local_a.receiving_route()['provider'], 'local-command')
        self.assertEqual(frozen_local_a.receiving_route()['voice'], 'profunda_octava')
        self.assertEqual(frozen_local_b.receiving_route()['provider'], 'local-command')
        self.assertEqual(frozen_local_b.receiving_route()['voice'], 'profunda_octava')
        self.assertNotIn('instruction', frozen_local_a.receiving_route())

        # Model swap (Ratios v2 -> t2) keeps saved profunda_octava compatible!
        self.write_local_route(self.synth_ok, model='ratios-t2-es-ar', voice='profunda_octava')
        next_profiles = configured_profiles(cfg)
        compatible_local = store.voice_for_conversation(100, next_profiles)
        self.assertEqual(compatible_local['id'], local_id)
        frozen_t2 = local_engine.selected_voice(cfg, compatible_local)
        self.assertEqual(frozen_t2.receiving_route()['model'], 'ratios-t2-es-ar')

    def test_non_openai_current_reading_default_rejects_unmarked_openai_and_serves_gemini_default(self):
        # SabioAstra Case 1: speech_default="current", [speech]=gemini-tts,
        # voice_services_default="openai", no voice_services_only, [speech_openai] present.
        gemini_binding = self.root / 'gemini-route.json'
        gemini_binding.write_text(json.dumps({
            'schema': renderer.SCHEMA,
            'provider': 'gemini-tts',
            'model': 'gemini-3.8-flash-tts',
            'voice': 'Charon',
            'language': 'es-AR',
            'credential_file': str(self.root / 'unused-key'),
            'cache_root': str(self.root / 'gemini-cache'),
        }))
        gemini_binding.chmod(0o600)
        cfg = self.base_config()
        cfg['speech_default'] = 'current'
        cfg.pop('voice_services_only', None)
        cfg['voice_services_default'] = 'openai'
        cfg['speech'] = {'binding': str(gemini_binding), 'incremental_segments': True}
        _, client, headers = self.authenticated_client(cfg)

        caps = client.get('/api/interaction', headers=headers).json()
        self.assertEqual(caps['speech_default_provider'], 'gemini-tts')
        self.assertTrue(caps['can_openai_speech_backup'])
        self.assertEqual(caps['voice_services_default'], 'openai')

        seen = []

        async def spy_render(engine, source):
            prov = engine.receiving_route()['provider']
            seen.append((prov, source['offset']))
            data = wav_bytes(rate=24000, frames=2400)
            return data, {'provider': prov, 'audio_sha256': hashlib.sha256(data).hexdigest()}

        body = {'source': 'native:1', 'revision': self.provider.revision, 'offset': 0}
        with patch.object(Speech, '_render', spy_render):
            # Omitted speech_provider -> HTTP 200 gemini-tts!
            default_res = client.post('/api/interaction/audio', json=body, headers=headers)
            self.assertEqual(default_res.status_code, 200, default_res.text)
            self.assertEqual(default_res.headers['x-speech-provider'], 'gemini-tts')

            # Unmarked speech_provider='openai' WITHOUT speech_backup=true -> HTTP 409 (initial & continuation!)
            for off in (0, 240):
                unmarked = client.post(
                    '/api/interaction/audio',
                    json={**body, 'offset': off, 'speech_provider': 'openai'},
                    headers=headers,
                )
                self.assertEqual(unmarked.status_code, 409, unmarked.text)
            self.assertEqual(seen, [('gemini-tts', 0)], 'Unmarked OpenAI must be refused before any provider call')

            # Explicit OpenAI backup (speech_provider='openai', speech_backup=True) -> HTTP 200 openai-realtime!
            explicit = client.post(
                '/api/interaction/audio',
                json={**body, 'speech_provider': 'openai', 'speech_backup': True},
                headers=headers,
            )
            self.assertEqual(explicit.status_code, 200, explicit.text)
            self.assertEqual(explicit.headers['x-speech-provider'], 'openai-realtime')

            # Frozen native contract /api/gateway/v1/speech still accepts explicit speech_provider='openai' directly
            native_res = client.post(
                '/api/gateway/v1/speech',
                json={**body, 'speech_provider': 'openai'},
                headers=headers,
            )
            self.assertEqual(native_res.status_code, 200, native_res.text)
            self.assertEqual(native_res.headers['x-speech-provider'], 'openai-realtime')

    def test_transient_local_route_outage_preserves_explicit_openai_recovery_and_live_backup(self):
        # Follow-up 1: removing the local route binding AFTER startup must NEVER break
        # explicit OpenAI recovery (on both web & native endpoints) or Live voice_backup
        # for BOTH a saved local voice AND saved OpenAI Willow, while still refusing a
        # genuinely incompatible saved voice!
        for saved_mode in ('saved_local', 'saved_willow'):
            with self.subTest(saved_mode=saved_mode):
                FakeLiveClient.instances.clear()
                self.write_local_route(self.synth_ok)
                sub = self.root / f'outage-{saved_mode}'
                sub.mkdir(mode=0o700)
                cfg = self.base_config(state_dir=str(sub))
                app, client, headers = self.authenticated_client(cfg)
                profiles = configured_profiles(cfg)
                local_profile = next(p for p in profiles if p['provider'] == 'local-command')
                willow_profile = next(p for p in profiles if p['provider'] == 'openai' and p['voice'] == 'willow')
                rev_id = str(uuid.uuid4())
                if saved_mode == 'saved_local':
                    app.state.avatar_workshop.voice_save(100, rev_id, local_profile, '', None, 0, 'Ratios')
                    expected_audio_provider = 'openai-realtime'
                    expected_live_voice = 'cedar'
                else:
                    app.state.avatar_workshop.voice_save(100, rev_id, willow_profile, 'Warm and clear.', None, 0, 'Willow')
                    expected_audio_provider = 'openai-live'
                    expected_live_voice = 'willow'
                app.state.avatar_workshop.voice_select(100, rev_id, 1, profiles)

                # Simulate transient route outage AFTER startup
                self.local_binding.unlink()
                body = {'source': 'native:1', 'revision': self.provider.revision, 'offset': 0}

                async def spy_render(engine, source):
                    prov = engine.receiving_route()['provider']
                    data = wav_bytes(rate=24000, frames=2400)
                    return data, {'provider': prov, 'audio_sha256': hashlib.sha256(data).hexdigest()}

                with patch.object(Speech, '_render', spy_render):
                    # 1. Ordinary Listen still returns 503 with backup_available=true
                    default_res = client.post('/api/interaction/audio', json=body, headers=headers)
                    self.assertEqual(default_res.status_code, 503, default_res.text)
                    self.assertTrue(default_res.json()['backup_available'])
                    self.assertEqual(default_res.json()['backup_provider'], 'openai')

                    # 2. Explicit OpenAI backup returns 200 on BOTH /api/interaction/audio and /api/gateway/v1/speech!
                    web_recovery = client.post(
                        '/api/interaction/audio',
                        json={**body, 'speech_provider': 'openai', 'speech_backup': True},
                        headers=headers,
                    )
                    self.assertEqual(web_recovery.status_code, 200, web_recovery.text)
                    self.assertEqual(web_recovery.headers['x-speech-provider'], expected_audio_provider)

                    native_recovery = client.post(
                        '/api/gateway/v1/speech',
                        json={**body, 'speech_provider': 'openai'},
                        headers=headers,
                    )
                    self.assertEqual(native_recovery.status_code, 200, native_recovery.text)
                    self.assertEqual(native_recovery.headers['x-speech-provider'], expected_audio_provider)

                # 3. Live returns prepared WITH admission['voice_backup'] during the route outage!
                with patch('dashboard.openai_live_api.OpenAILive', FakeLiveClient):
                    with client.websocket_connect('/api/interaction/voice/gpt-live', headers=headers) as ws:
                        ws.send_json({
                            'id': str(uuid.uuid4()),
                            'binding': self.provider.binding,
                            'csrf': headers['X-Dashboard-CSRF'],
                            'backend': 'native',
                            'voice_start': 'new',
                        })
                        prepared = None
                        for _ in range(5):
                            msg = ws.receive_json()
                            if msg['type'] == 'prepared':
                                prepared = msg
                                break
                        self.assertIsNotNone(prepared, f'Expected prepared during outage for {saved_mode}')
                        admission = prepared['admission']
                        self.assertEqual(admission['voice_choice']['profile']['voice'], expected_live_voice)
                        self.assertIn('voice_backup', admission)
                        self.assertEqual(admission['voice_backup']['voice'], expected_live_voice)
                        self.assertEqual(admission['voice_backup']['configured_voice'], 'profunda_octava')
                        ws.send_json({'type': 'close', 'reason': 'user_stopped'})

        # 4. Genuine incompatible saved voice is STILL refused (HTTP 409) during a route outage!
        self.write_local_route(self.synth_ok)
        sub_bad = self.root / 'outage-incompatible'
        sub_bad.mkdir(mode=0o700)
        cfg_bad = self.base_config(state_dir=str(sub_bad))
        app_bad, client_bad, headers_bad = self.authenticated_client(cfg_bad)
        unconfigured_profile = {'provider': 'openai', 'api': 'gpt-live', 'model': 'gpt-live-1.1', 'voice': 'stone'}
        bad_id = str(uuid.uuid4())
        app_bad.state.avatar_workshop.voice_save(100, bad_id, unconfigured_profile, '', None, 0, 'Stone')
        app_bad.state.avatar_workshop.voice_select(100, bad_id, 1, [unconfigured_profile])
        self.local_binding.unlink()
        refused = client_bad.post(
            '/api/interaction/audio',
            json={'source': 'native:1', 'revision': self.provider.revision, 'offset': 0,
                  'speech_provider': 'openai', 'speech_backup': True},
            headers=headers_bad,
        )
        self.assertEqual(refused.status_code, 409)

    def test_openai_only_legacy_master_tab_receives_literal_openai_header(self):
        # Follow-up 3: unchanged OpenAI-only installations serving an already-open master tab
        # (which sends speech_provider='openai' without speech_backup and asserts
        # X-Speech-Provider === 'openai') keep receiving literal 'openai' on buffered & streaming.
        cfg = self.base_config()
        cfg.pop('speech', None)
        cfg.pop('speech_default', None)
        cfg['voice_services_only'] = 'openai'
        cfg['voice_services_default'] = 'openai'
        cfg['speech_openai'] = {'binding': str(self.openai_binding), 'incremental_segments': True, 'streaming_output': True}
        _, client, headers = self.authenticated_client(cfg)
        body = {'source': 'native:1', 'revision': self.provider.revision, 'offset': 0}

        async def spy_render(engine, source):
            data = wav_bytes(rate=24000, frames=2400)
            return data, {'provider': 'openai-realtime', 'audio_sha256': hashlib.sha256(data).hexdigest()}

        async def spy_stream(engine, source):
            yield {'type': 'audio', 'sequence': 0, 'data': 'AQACAA==', 'sha256': 'synthetic'}
            yield {'type': 'end', 'audio_bytes': 4, 'audio_sha256': 'synthetic',
                   'format': {'encoding': 'pcm_s16le', 'sample_rate_hz': 24000, 'channels': 1}}

        with patch.object(Speech, '_render', spy_render), patch.object(Speech, 'stream', spy_stream):
            # Old master tab (buffered): sends speech_provider='openai' without speech_backup -> literal 'openai'
            legacy_wav = client.post('/api/interaction/audio', json={**body, 'speech_provider': 'openai'}, headers=headers)
            self.assertEqual(legacy_wav.status_code, 200, legacy_wav.text)
            self.assertEqual(legacy_wav.headers['x-speech-provider'], 'openai')

            # Old master tab (streaming): sends stream=True + speech_provider='openai' -> literal 'openai'
            legacy_stream = client.post('/api/interaction/audio', json={**body, 'stream': True, 'speech_provider': 'openai'}, headers=headers)
            self.assertEqual(legacy_stream.status_code, 200, legacy_stream.text)
            self.assertEqual(legacy_stream.headers['x-speech-provider'], 'openai')

            # New client omitting speech_provider -> truthful 'openai-realtime'
            modern = client.post('/api/interaction/audio', json=body, headers=headers)
            self.assertEqual(modern.status_code, 200, modern.text)
            self.assertEqual(modern.headers['x-speech-provider'], 'openai-realtime')

    def test_midline_240_split_preserves_signed_operators_instead_of_fabricating_bullet_list(self):
        from dashboard.speech import speech_request
        from scripts import speech_render
        prefix = (
            'Para hacer la cuenta de lo que queda en la caja después de pagar los gastos de la semana '
            'vamos a partir del total que había el viernes y restar lo que salió el sábado y el domingo '
            'sin contar los reintegros que todavía no llegaron: 1200000'
        )
        minus_text = prefix + ' - 5000 pesos'
        plus_text = prefix + ' + 5000 pesos'
        spoken_parts = {}
        identities = {}
        for label, full_text in (('minus', minus_text), ('plus', plus_text)):
            src0 = {'entry_binding': ['demo', label], 'id': f'stream:{label}', 'kind': 'session_message',
                    'offset': 0, 'text': full_text, 'next_offset': None}
            part1 = speech_part(src0, 240)
            self.assertEqual(part1['next_offset'], 238)
            cont = {**src0, 'offset': part1['next_offset'], 'text': full_text[part1['next_offset']:], 'next_offset': None}
            part2 = speech_part(cont, 240)
            self.assertEqual(part1['text'] + part2['text'], full_text)
            req2 = speech_request(part2, 'es-AR')
            self.assertIs(req2.get('line_start'), False)
            _, fields, ident = speech_render.render_plan(str(self.local_binding), req2)
            spoken_parts[label] = fields['text']
            identities[label] = ident
        self.assertEqual(spoken_parts['minus'], ' - 5000 pesos')
        self.assertEqual(spoken_parts['plus'], ' + 5000 pesos')
        self.assertNotEqual(identities['minus'], identities['plus'])

    def test_midline_240_split_preserves_quantity_before_period_instead_of_fabricating_ordered_list(self):
        from dashboard.speech import speech_request
        from scripts import speech_render
        prefix = (
            'Ya revisamos las filas del resumen de las cuentas y comprobamos los pagos con los responsables '
            'de cada lugar y su documentación con los resultados anotados en el registro central del proyecto '
            'y el total de unidades aprobadas finalmente es'
        )
        t18 = prefix + ' 18. Queda pendiente el pago de mañana.'
        t19 = prefix + ' 19. Queda pendiente el pago de mañana.'
        spoken_parts = {}
        identities = {}
        for label, full_text in (('18', t18), ('19', t19)):
            src0 = {'entry_binding': ['demo', label], 'id': f'stream:{label}', 'kind': 'session_message',
                    'offset': 0, 'text': full_text, 'next_offset': None}
            part1 = speech_part(src0, 240)
            self.assertEqual(part1['next_offset'], 238)
            cont = {**src0, 'offset': part1['next_offset'], 'text': full_text[part1['next_offset']:], 'next_offset': None}
            part2 = speech_part(cont, 240)
            self.assertEqual(part1['text'] + part2['text'], full_text)
            req2 = speech_request(part2, 'es-AR')
            _, fields, ident = speech_render.render_plan(str(self.local_binding), req2)
            spoken_parts[label] = fields['text']
            identities[label] = ident
        self.assertEqual(spoken_parts['18'], ' 18. Queda pendiente el pago de mañana.')
        self.assertEqual(spoken_parts['19'], ' 19. Queda pendiente el pago de mañana.')
        self.assertNotEqual(identities['18'], identities['19'])

    def _parts_as_spoken(self, full_text):
        """Every part of a complete reply as the reader gets it: the bounds of speech_part, the context of the reply."""
        from dashboard.speech import speech_request
        from scripts import speech_render
        offset, raw, spoken, cuts = 0, '', [], []
        while offset < len(full_text):
            cuts.append(offset)
            part = speech_part({'entry_binding': ['demo', 'whole'], 'id': 'stream:1', 'kind': 'session_message',
                                'offset': offset, 'text': full_text[offset:], 'next_offset': None,
                                'line_start': speech_render.opens_block(full_text, offset)}, 240)
            raw += part['text']
            _, fields, _ = speech_render.render_plan(str(self.local_binding), speech_request(part, 'es-AR'))
            spoken.append(fields['text'])
            offset += len(part['text'])
        self.assertEqual(raw, full_text)
        return ' '.join(' '.join(spoken).split()), cuts

    def test_a_split_says_what_the_complete_reply_says_at_every_kind_of_line_break(self):
        from scripts import speech_render
        prefix = (
            'Ya revisamos las filas del resumen de las cuentas y comprobamos los pagos con los responsables '
            'de cada lugar y su documentación con los resultados anotados en el registro central del proyecto '
            'y el total de unidades aprobadas finalmente es'
        )
        rest = 'Queda pendiente el pago de mañana.'
        self.assertEqual(len(prefix), 238)
        for join in ('\n', '\r\n', '\n  '):
            for mark in ('18.', '19.', '18)'):
                with self.subTest(join=join, mark=mark):
                    text = prefix + join + mark + ' ' + rest
                    said, cuts = self._parts_as_spoken(text)
                    self.assertEqual(cuts, [0, 239 if join.startswith('\r') else 238])
                    self.assertTrue(said.endswith('es ' + mark + ' ' + rest), said)
                    self.assertEqual(said, ' '.join(speech_render.spoken_markdown(text, 'es-AR').split()))
        # Lists of the complete reply stay lists, wherever the split falls.
        for tail in ('\n\n18. ' + rest, '\n\n1. Primero.\n2. Segundo.', '\n1. Primero.\n2. Segundo.', '\n- Primero.\n- Segundo.'):
            with self.subTest(tail=tail):
                text = prefix + tail
                said, cuts = self._parts_as_spoken(text)
                self.assertGreater(len(cuts), 1)
                self.assertEqual(said, ' '.join(speech_render.spoken_markdown(text, 'es-AR').split()))

    def test_real_markdown_list_across_240_split_still_projects_list_markers(self):
        from dashboard.speech import speech_request
        from scripts import speech_render
        full_text = (
            'Resumen de la revisión de hoy con las tareas confirmadas para el equipo de trabajo en el taller '
            'y la lista de pasos siguientes ya acordados por todos.\n'
            '- Primer punto confirmado para hoy\n'
            '- Segundo punto confirmado para mañana\n'
            '1. Primera verificación en tablero\n'
            '2. Segunda verificación en equipo'
        )
        offset = 0
        raw_chunks = []
        spoken_chunks = []
        while offset < len(full_text):
            src = {'entry_binding': ['demo', 'list'], 'id': 'stream:list', 'kind': 'session_message',
                   'offset': offset, 'text': full_text[offset:], 'next_offset': None}
            part = speech_part(src, 240)
            raw_chunks.append(part['text'])
            req = speech_request(part, 'es-AR')
            _, fields, _ = speech_render.render_plan(str(self.local_binding), req)
            spoken_chunks.append(fields['text'])
            offset = part['next_offset'] if part['next_offset'] is not None else len(full_text)
        self.assertEqual(''.join(raw_chunks), full_text)
        self.assertGreaterEqual(len(raw_chunks), 2)
        joined_spoken = ''.join(spoken_chunks)
        self.assertNotIn('- Primer punto', joined_spoken)
        self.assertNotIn('- Segundo punto', joined_spoken)
        self.assertNotIn('1. Primera', joined_spoken)
        self.assertNotIn('2. Segunda', joined_spoken)
        self.assertIn('Primer punto confirmado para hoy', joined_spoken)
        self.assertIn('Segundo punto confirmado para mañana', joined_spoken)
        self.assertIn('Primera verificación en tablero', joined_spoken)
        self.assertIn('Segunda verificación en equipo', joined_spoken)


if __name__ == '__main__':
    unittest.main()
