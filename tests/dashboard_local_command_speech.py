"""Dashboard integration for local-command default read-aloud, OpenAI backup, and GPT-Live compatibility."""
import hashlib
import io
import json
from pathlib import Path
import queue
import sys
import tempfile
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
from dashboard.speech import Speech, SpeechUnavailable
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

    def test_streaming_output_rejected_for_local_command(self):
        with self.assertRaisesRegex(ValueError, 'streaming_output'):
            Speech({'binding': str(self.local_binding), 'streaming_output': True})
        cfg = self.base_config(speech={'binding': str(self.local_binding), 'streaming_output': True})
        with self.assertRaisesRegex(ValueError, 'streaming_output'):
            create_app(config=cfg, provider=self.provider, validator=lambda raw, bot_id: 100)

    def test_production_local_default_240_chunks_explicit_openai_backup_and_retired_blocked(self):
        for speech_default in ('local', None):
            with self.subTest(speech_default=speech_default):
                cfg = self.base_config()
                if speech_default is None:
                    cfg.pop('speech_default')
                _, client, headers = self.authenticated_client(cfg)
                caps = client.get('/api/interaction', headers=headers).json()
                self.assertEqual(caps['voice_services_only'], 'openai')
                self.assertEqual(caps['voice_services_default'], 'openai')
                self.assertEqual(caps['speech_default_provider'], 'local-command')
                self.assertTrue(caps['can_openai_speech_backup'])
                self.assertFalse(caps['can_stream_speech'])

                # Native-style request (no speech_provider) -> local-command with 240-char chunk & zero OpenAI calls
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

                    # Explicit OpenAI backup works cleanly and reports truthful provider
                    backup = client.post('/api/interaction/audio', json={**body, 'speech_provider': 'openai'}, headers=headers)
                    self.assertEqual(backup.status_code, 200, backup.text)
                    self.assertEqual(backup.headers['x-speech-provider'], 'openai-realtime')
                    self.assertEqual(len(openai_calls), 1)

                    # Retired legacy 'current' profile remains denied under voice_services_only=openai
                    retired = client.post('/api/interaction/audio', json={**body, 'speech_provider': 'current'}, headers=headers)
                    self.assertEqual(retired.status_code, 409)

        # Retired legacy provider in [speech] (e.g. qwen-tts) must remain blocked under voice_services_only=openai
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
        # Without explicit speech_default, retired qwen-tts under voice_services_only=openai stays ignored
        cfg_retired = self.base_config(speech={'binding': str(qwen_binding)})
        cfg_retired.pop('speech_default')
        _, client_retired, headers_retired = self.authenticated_client(cfg_retired)
        caps_retired = client_retired.get('/api/interaction', headers=headers_retired).json()
        self.assertEqual(caps_retired['speech_default_provider'], 'openai-realtime')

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
            self.assertIn('no automatic fallback', payload['detail'].lower())
            self.assertEqual(failed.headers['x-speech-provider'], 'local-command')
            self.assertEqual(failed.headers['x-speech-backup-available'], 'openai')
            self.assertEqual(openai_calls, [], 'Failed local-command must NEVER silently fall back to OpenAI')

            # Explicit one-tap OpenAI backup retry succeeds
            retry = client.post('/api/interaction/audio', json={**body, 'speech_provider': 'openai'}, headers=headers)
            self.assertEqual(retry.status_code, 200, retry.text)
            self.assertEqual(retry.headers['x-speech-provider'], 'openai-realtime')
            self.assertEqual(openai_calls, ['openai-realtime'])

    def test_match_conversation_voice_live_opens_with_openai_backup_without_crashing(self):
        for select_local_revision in (False, True):
            with self.subTest(select_local_revision=select_local_revision):
                FakeLiveClient.instances.clear()
                sub = self.root / f'live-case-{int(select_local_revision)}'
                sub.mkdir(mode=0o700)
                cfg = self.base_config(state_dir=str(sub))
                app, client, headers = self.authenticated_client(cfg)
                profiles = configured_profiles(cfg)
                local_profile = next(p for p in profiles if p['provider'] == 'local-command')
                if select_local_revision:
                    rev_id = str(uuid.uuid4())
                    app.state.avatar_workshop.voice_save(100, rev_id, local_profile, '', None, 0, 'Profunda octava')
                    app.state.avatar_workshop.voice_select(100, rev_id, 1, profiles)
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
                        self.assertEqual(admission['voice_choice']['profile']['voice'], 'cedar')
                        self.assertIn('voice_backup', admission)
                        self.assertEqual(admission['voice_backup']['provider'], 'openai-live')
                        self.assertEqual(admission['voice_backup']['voice'], 'cedar')
                        self.assertEqual(admission['voice_backup']['configured_voice'], 'profunda_octava')
                        self.assertEqual(admission['voice_backup']['reason'], 'local_command_read_aloud_only')
                        ws.send_json({'type': 'offer', 'sdp': 'v=0 offer'})
                        answer = ws.receive_json()
                        self.assertEqual(answer['type'], 'answer')
                        self.assertEqual(FakeLiveClient.instances[-1].spec['audio']['output']['voice'], 'cedar')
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

        # Existing saved OpenAI voice choice opens cleanly via explicit speech_provider='openai',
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
            openai_res = client.post('/api/interaction/audio', json={**body, 'speech_provider': 'openai'}, headers=headers)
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

        # Model swap (MarIA-V2 -> MarIA-T2) keeps saved profunda_octava compatible!
        self.write_local_route(self.synth_ok, model='maria-t2-es-ar', voice='profunda_octava')
        next_profiles = configured_profiles(cfg)
        compatible_local = store.voice_for_conversation(100, next_profiles)
        self.assertEqual(compatible_local['id'], local_id)
        frozen_t2 = local_engine.selected_voice(cfg, compatible_local)
        self.assertEqual(frozen_t2.receiving_route()['model'], 'maria-t2-es-ar')


if __name__ == '__main__':
    unittest.main()
