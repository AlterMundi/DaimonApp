"""Isolated local-command speech renderer tests (real unshare -rn, zero network)."""
import io
import json
import os
from pathlib import Path
import socket
import stat
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import patch
import wave

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from scripts import speech_render as speech


def wav_bytes(rate=48000, channels=1, frames=4800, sampwidth=2):
    buf = io.BytesIO()
    with wave.open(buf, 'wb') as handle:
        handle.setnchannels(channels)
        handle.setsampwidth(sampwidth)
        handle.setframerate(rate)
        handle.writeframes(b'\x01\x00' * frames * channels)
    return buf.getvalue()


def write_executable(path: Path, body: str):
    path.write_text('#!/usr/bin/env python3\n' + body)
    path.chmod(0o700)
    return path


class LocalCommandSpeech(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.cache = self.root / 'cache'
        self.asset = self.root / 'model.weights'
        self.asset.write_bytes(b'maria-v2-synthetic-weights-v1')
        self.asset.chmod(0o600)
        self.capture_log = self.root / 'invocations.jsonl'
        self.synth = write_executable(
            self.root / 'fake-tts',
            f"""import io, json, os, sys, wave
raw = sys.stdin.buffer.read()
req = json.loads(raw.decode())
with open({str(self.capture_log)!r}, 'a', encoding='utf-8') as out:
    out.write(json.dumps({{'req': req, 'env': dict(os.environ)}}) + '\\n')
buf = io.BytesIO()
with wave.open(buf, 'wb') as handle:
    handle.setnchannels(1)
    handle.setsampwidth(2)
    handle.setframerate(48000)
    handle.writeframes(b'\\x02\\x00' * 4800)
sys.stdout.buffer.write(buf.getvalue())
""",
        )
        self.binding = self.root / 'local-route.json'
        self.write_route()

    def write_route(self, **overrides):
        value = {
            'schema': speech.SCHEMA,
            'provider': 'local-command',
            'model': 'maria-v2-es-ar',
            'voice': 'profunda_octava',
            'language': 'es-AR',
            'command': [str(self.synth)],
            'digest_files': [str(self.asset)],
            'cache_root': str(self.cache),
            'timeout_seconds': 15,
            **overrides,
        }
        self.binding.write_text(json.dumps(value))
        self.binding.chmod(0o600)
        return value

    def test_valid_route_spoken_markdown_48khz_and_cache_hit(self):
        request = {'scope': 'reply:1', 'text': 'Hola **CompAII**, mirá `codigo` y [enlace](https://example.invalid).'}
        first = speech.render(self.binding, request)
        self.assertEqual(first['provider'], 'local-command')
        self.assertFalse(first['cache_hit'])
        self.assertEqual(first['format'], {'sample_rate_hz': 48000, 'channels': 1, 'audio_millis': 100})
        self.assertEqual(first['voice'], 'profunda_octava')
        self.assertEqual(first['language'], 'es-AR')

        calls = [json.loads(line) for line in self.capture_log.read_text().splitlines()]
        self.assertEqual(len(calls), 1)
        expected_spoken = speech.spoken_markdown(request['text'], 'es-AR')
        self.assertNotIn('**', expected_spoken)
        self.assertEqual(
            calls[0]['req'],
            {
                'schema': speech.SCHEMA,
                'text': expected_spoken,
                'language': 'es-AR',
                'voice': 'profunda_octava',
            },
        )
        self.assertEqual(calls[0]['env'], speech.LOCAL_COMMAND_ENV)

        second = speech.render(self.binding, request)
        self.assertTrue(second['cache_hit'])
        self.assertEqual(second['render_id'], first['render_id'])
        self.assertEqual(second['provider'], 'local-command')
        self.assertEqual(len(self.capture_log.read_text().splitlines()), 1)

        # CLI invocation with --binding and --provider local-command also succeeds
        cli = subprocess.run(
            [sys.executable, '-B', str(Path(speech.__file__).resolve()),
             '--binding', str(self.binding), '--provider', 'local-command'],
            input=json.dumps(request).encode(),
            capture_output=True,
            check=True,
        )
        cli_out = json.loads(cli.stdout)
        self.assertTrue(cli_out['cache_hit'])
        self.assertEqual(cli_out['provider'], 'local-command')

    def test_cache_busts_on_model_executable_and_digest_file_changes(self):
        request = {'scope': 'reply:2', 'text': 'Una sola frase limpia.'}
        r1 = speech.render(self.binding, request)
        self.assertFalse(r1['cache_hit'])

        # 1. Changing model busts cache (e.g. MarIA-V2 -> MarIA-T2 config swap)
        self.write_route(model='maria-t2-es-ar')
        r2 = speech.render(self.binding, request)
        self.assertFalse(r2['cache_hit'])
        self.assertNotEqual(r2['render_id'], r1['render_id'])

        # 2. Changing executable bytes (command[0]) busts cache
        self.synth.write_text(self.synth.read_text() + '\n# revision 2\n')
        r3 = speech.render(self.binding, request)
        self.assertFalse(r3['cache_hit'])
        self.assertNotEqual(r3['render_id'], r2['render_id'])

        # 3. Changing digest_files bytes busts cache
        self.asset.write_bytes(b'maria-t2-synthetic-weights-v2')
        r4 = speech.render(self.binding, request)
        self.assertFalse(r4['cache_hit'])
        self.assertNotEqual(r4['render_id'], r3['render_id'])

    def test_missing_non_regular_or_unreadable_assets_fail_closed(self):
        request = {'scope': 'reply:3', 'text': 'Prueba de cierre seguro.'}
        # Missing digest_file
        self.write_route(digest_files=[str(self.root / 'missing.weights')])
        with self.assertRaisesRegex(speech.RenderError, 'local-command-asset-unavailable'):
            speech.render_plan(self.binding, request)

        # Non-regular digest_file (directory)
        folder = self.root / 'weights-dir'
        folder.mkdir()
        self.write_route(digest_files=[str(folder)])
        with self.assertRaisesRegex(speech.RenderError, 'local-command-asset-unavailable'):
            speech.render_plan(self.binding, request)

        # Non-regular digest_file (FIFO)
        fifo = self.root / 'weights.fifo'
        os.mkfifo(fifo)
        self.write_route(digest_files=[str(fifo)])
        with self.assertRaisesRegex(speech.RenderError, 'local-command-asset-unavailable'):
            speech.render_plan(self.binding, request)

        # Missing command[0]
        self.write_route(command=[str(self.root / 'missing-exe')], digest_files=[])
        with self.assertRaisesRegex(speech.RenderError, 'local-command-asset-unavailable'):
            speech.render_plan(self.binding, request)

        # Unreadable digest_file (when not root)
        if os.geteuid() != 0:
            unreadable = self.root / 'unreadable.weights'
            unreadable.write_bytes(b'secret')
            unreadable.chmod(0o000)
            self.addCleanup(lambda: unreadable.chmod(0o600))
            self.write_route(command=[str(self.synth)], digest_files=[str(unreadable)])
            with self.assertRaisesRegex(speech.RenderError, 'local-command-asset-unavailable'):
                speech.render_plan(self.binding, request)

    def test_forbidden_keys_and_relative_command_rejected(self):
        forbidden = [
            {'endpoint': 'https://example.invalid/tts'},
            {'credential_file': str(self.root / 'key')},
            {'env_file': str(self.root / 'env')},
            {'instruction': 'Speak warmly'},
            {'rate': 1.1},
            {'pitch': 1.0},
            {'ssml_breaks': True},
            {'purpose': 'read-aloud'},
            {'command': ['relative-bin']},
            {'command': []},
            {'digest_files': ['relative-weights.pt']},
            {'model': ''},
        ]
        for bad in forbidden:
            with self.subTest(bad=bad):
                self.write_route(**bad)
                with self.assertRaises(speech.RenderError):
                    speech.route(self.binding)

        # Non-local-command routes must reject command/digest_files
        key = self.root / 'key'
        key.write_text('sk-synthetic')
        key.chmod(0o600)
        bad_openai = {
            'schema': speech.SCHEMA,
            'provider': 'openai-realtime',
            'model': 'gpt-realtime-2.1-mini',
            'voice': 'cedar',
            'language': 'es-AR',
            'credential_file': str(key),
            'cache_root': str(self.cache),
            'command': [str(self.synth)],
        }
        with self.assertRaises(speech.RenderError):
            speech.route(bad_openai)

    def test_real_unshare_network_isolation_and_stripped_env(self):
        probe_out = self.root / 'probe.json'
        # Listen on a local TCP port in the parent netns; inside unshare -rn
        # the child has an isolated netns and cannot reach it or external IPs.
        server = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        server.bind(('127.0.0.1', 0))
        server.listen(1)
        port = server.getsockname()[1]
        self.addCleanup(server.close)

        probe = write_executable(
            self.root / 'net-probe',
            f"""import io, json, os, socket, sys, wave
_ = sys.stdin.buffer.read()
results = {{'env': dict(os.environ)}}
for name, target in [('parent_loopback', ('127.0.0.1', {port})), ('external_ip', ('192.0.2.1', 443))]:
    try:
        s = socket.create_connection(target, timeout=0.5)
        s.close()
        results[name] = 'connected'
    except OSError as exc:
        results[name] = type(exc).__name__ + ':' + str(exc.errno)
with open({str(probe_out)!r}, 'w', encoding='utf-8') as out:
    json.dump(results, out)
buf = io.BytesIO()
with wave.open(buf, 'wb') as handle:
    handle.setnchannels(1)
    handle.setsampwidth(2)
    handle.setframerate(48000)
    handle.writeframes(b'\\x01\\x00' * 4800)
sys.stdout.buffer.write(buf.getvalue())
""",
        )
        self.write_route(command=[str(probe)], digest_files=[])
        with patch.dict(os.environ, {'OPENAI_API_KEY': 'sk-should-not-leak', 'HOME': '/secret/home'}):
            rendered = speech.render(self.binding, {'scope': 'net:1', 'text': 'Aislamiento real.'})
        self.assertEqual(rendered['provider'], 'local-command')
        observed = json.loads(probe_out.read_text())
        self.assertEqual(observed['env'], speech.LOCAL_COMMAND_ENV)
        self.assertNotIn('OPENAI_API_KEY', observed['env'])
        self.assertNotIn('HOME', observed['env'])
        self.assertNotEqual(observed['parent_loopback'], 'connected')
        self.assertNotEqual(observed['external_ip'], 'connected')

        # Fail closed when unshare itself is missing/broken (never run without isolation!)
        self.write_route(command=[str(self.synth)], digest_files=[])
        with patch.object(speech.subprocess, 'Popen', side_effect=FileNotFoundError('unshare')):
            with self.assertRaisesRegex(speech.RenderError, 'unconfirmed'):
                speech.render(self.binding, {'scope': 'net:2', 'text': 'Sin unshare no corre.'})
        self.assertFalse(self.capture_log.exists())

    def test_failure_paths_zero_partial_audio_zero_retry_and_process_group_kill(self):
        # 1. Non-zero exit -> RenderError, zero audio.wav, zero automatic retry
        fail_exe = write_executable(
            self.root / 'fail-tts',
            f"""import io, os, sys, wave
_ = sys.stdin.buffer.read()
buf = io.BytesIO()
with wave.open(buf, 'wb') as handle:
    handle.setnchannels(1); handle.setsampwidth(2); handle.setframerate(48000)
    handle.writeframes(b'\\x01\\x00' * 4800)
sys.stdout.buffer.write(buf.getvalue())
sys.stdout.buffer.flush()
sys.exit(0 if os.path.exists({str(self.root / 'works')!r}) else 7)
""",
        )
        self.write_route(command=[str(fail_exe)], digest_files=[])
        req_fail = {'scope': 'fail:1', 'text': 'Fallo limpio.'}
        _, _, ident = speech.render_plan(self.binding, req_fail)
        with self.assertRaisesRegex(speech.RenderError, 'unconfirmed'):
            speech.render(self.binding, req_fail)
        self.assertFalse((self.cache / ident / 'audio.wav').exists())
        # Nobody outside was asked: who asks again is not left without it for ever.
        self.assertIsNone(speech.read_completed_wav(self.binding, req_fail))
        with self.assertRaisesRegex(speech.RenderError, 'unconfirmed'):
            speech.render(self.binding, req_fail)
        (self.root / 'works').touch()
        self.assertFalse(speech.render(self.binding, req_fail)['cache_hit'])
        self.assertTrue(speech.render(self.binding, req_fail)['cache_hit'])

        # 2. Timeout kills entire process tree (including detached background child!)
        child_started = self.root / 'child.started'
        child_marker = self.root / 'child.survived'
        grandchild = write_executable(
            self.root / 'grandchild-tts',
            f"""import time
with open({str(child_started)!r}, 'w', encoding='utf-8') as out:
    out.write('1')
time.sleep(1.5)
with open({str(child_marker)!r}, 'w', encoding='utf-8') as out:
    out.write('ALIVE')
""",
        )
        hang_exe = write_executable(
            self.root / 'hang-tts',
            f"""import subprocess, sys, time
_ = sys.stdin.buffer.read()
subprocess.Popen([sys.executable, {str(grandchild)!r}], start_new_session=True)
time.sleep(30)
""",
        )
        self.write_route(command=[str(hang_exe)], digest_files=[], timeout_seconds=1)
        req_timeout = {'scope': 'fail:2', 'text': 'Tiempo agotado.'}
        _, _, tid = speech.render_plan(self.binding, req_timeout)
        with self.assertRaisesRegex(speech.RenderError, 'unconfirmed'):
            speech.render(self.binding, req_timeout)
        self.assertFalse((self.cache / tid / 'audio.wav').exists())
        self.assertTrue(child_started.exists(), 'Expected detached grandchild to have started before timeout')
        time.sleep(1.8)
        self.assertFalse(child_marker.exists(), 'Detached grandchild survived timeout kill')

        # 3. Invalid / truncated WAV, stereo WAV, 12-bit WAV, IEEE float WAV, and stdout > MAX_AUDIO fail cleanly
        wav_48k_ok = bytearray(wav_bytes(48000, 1, 4800))
        wav_48k_12bit = bytes(wav_48k_ok[:34] + (12).to_bytes(2, 'little') + wav_48k_ok[36:])
        wav_48k_float = bytes(wav_48k_ok[:20] + (3).to_bytes(2, 'little') + wav_48k_ok[22:])
        with self.assertRaisesRegex(speech.RenderError, 'unexpected-synthesized-format'):
            speech.audio_info(wav_48k_12bit, provider='local-command')
        with self.assertRaisesRegex(speech.RenderError, 'unexpected-synthesized-format'):
            speech.audio_info(wav_48k_float, provider='local-command')
        cases = [
            ('truncated', wav_bytes(48000, 1, 4800)[:-20]),
            ('stereo', wav_bytes(48000, 2, 4800)),
            ('12bit', wav_48k_12bit),
            ('float', wav_48k_float),
            ('garbage', b'not a wav file at all'),
        ]
        for name, payload in cases:
            with self.subTest(case=name):
                bad_out = self.root / f'{name}.bin'
                bad_out.write_bytes(payload)
                bad_exe = write_executable(
                    self.root / f'bad-{name}',
                    f"""import sys
_ = sys.stdin.buffer.read()
with open({str(bad_out)!r}, 'rb') as f:
    sys.stdout.buffer.write(f.read())
""",
                )
                self.write_route(command=[str(bad_exe)], digest_files=[], timeout_seconds=5)
                req = {'scope': f'bad:{name}', 'text': f'Caso {name}.'}
                _, _, bid = speech.render_plan(self.binding, req)
                with self.assertRaisesRegex(speech.RenderError, 'unconfirmed'):
                    speech.render(self.binding, req)
                self.assertFalse((self.cache / bid / 'audio.wav').exists())

        # 4. Stdout > MAX_AUDIO (8 MB) fails bounded without writing audio.wav
        big_exe = write_executable(
            self.root / 'big-tts',
            """import sys
_ = sys.stdin.buffer.read()
chunk = b'A' * (1024 * 1024)
for _ in range(10):
    try:
        sys.stdout.buffer.write(chunk)
        sys.stdout.buffer.flush()
    except BrokenPipeError:
        break
""",
        )
        self.write_route(command=[str(big_exe)], digest_files=[], timeout_seconds=5)
        req_big = {'scope': 'fail:big', 'text': 'Demasiado grande.'}
        _, _, big_id = speech.render_plan(self.binding, req_big)
        with self.assertRaisesRegex(speech.RenderError, 'unconfirmed'):
            speech.render(self.binding, req_big)
        self.assertFalse((self.cache / big_id / 'audio.wav').exists())

    def test_a_whole_text_is_read_part_by_part(self):
        whole = '# Título\n\n' + 'Una frase de la respuesta. ' * 40 + '\n\n1. Uno\n2. Dos'
        program = Path(speech.__file__).resolve()
        def part(offset, scope='stream:7'):
            done = subprocess.run([sys.executable, str(program), '--part', '--binding', str(self.binding)],
                                  input=json.dumps({'scope': scope, 'text': whole, 'offset': offset}),
                                  capture_output=True, text=True, timeout=60)
            return done.returncode, json.loads(done.stdout)
        offset, parts = 0, []
        while offset is not None:
            code, said = part(offset)
            self.assertEqual(code, 0, said)
            begins, offset = offset, said['next_offset']
            parts.append(whole[begins:offset])
            self.assertLessEqual(len(parts[-1]), 240)
            self.assertTrue(Path(said['audio_path']).is_file())
        self.assertGreater(len(parts), 3)
        self.assertEqual(''.join(parts), whole)
        read = [json.loads(line)['req']['text'] for line in self.capture_log.read_text().splitlines()]
        self.assertEqual(len(read), len(parts))
        self.assertTrue(read[0].startswith('Título'))
        # The same part of the same text is made once; of another, again.
        self.assertTrue(part(0)[1]['cache_hit'])
        self.assertFalse(part(0, 'stream:8')[1]['cache_hit'])
        for wrong in (-1, len(whole), '0', True):
            self.assertEqual(part(wrong)[0], 1)

    def test_48khz_accepted_only_for_local_command_and_rejected_for_other_providers(self):
        wav48 = wav_bytes(rate=48000, channels=1, frames=4800)
        wav24 = wav_bytes(rate=24000, channels=1, frames=2400)
        self.assertEqual(speech.audio_info(wav48, provider='local-command')['sample_rate_hz'], 48000)
        self.assertEqual(speech.audio_info(wav24)['sample_rate_hz'], 24000)
        for other in (None, 'nvidia-magpie', 'qwen-tts', 'openai-realtime', 'openai-live', 'gemini-tts'):
            with self.subTest(provider=other):
                with self.assertRaisesRegex(speech.RenderError, 'unexpected-synthesized-format'):
                    speech.audio_info(wav48, provider=other)
        # Streaming must refuse local-command
        with self.assertRaisesRegex(speech.RenderError, 'streaming-provider-unavailable'):
            speech.stream_render(self.binding, {'scope': 's:1', 'text': 'Sin streaming.'}, lambda _: None)


if __name__ == '__main__':
    unittest.main()
