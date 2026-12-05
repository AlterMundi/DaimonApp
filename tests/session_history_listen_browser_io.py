#!/usr/bin/env python3
"""Topic-history Listen through the shipped dashboard: actual app, provider,
telecodex receiver and a fixture native topic history. Speech is a local
synthetic endpoint that records the exact text it is asked to read. No
Telegram service, model or paid provider is used.

Usage: python3 -B tests/session_history_listen_browser_io.py target/release/telecodex OUTPUT_DIR
Requires PLAYWRIGHT_MODULE (or a resolvable playwright) and /usr/bin/chromium.
"""
import io
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import threading
import time
import wave

sys.path.insert(0, str(Path(__file__).resolve().parent))
from conversation_cold_entry_http_io import ColdEntry
import speech_render as speech_fixture


def tone(seconds):
    stream = io.BytesIO()
    with wave.open(stream, 'wb') as output:
        output.setparams((1, 2, 22050, 0, 'NONE', 'not compressed'))
        output.writeframes(b'\x00\x00' * int(22050 * seconds))
    return stream.getvalue()


TELEGRAM_REPLY = ('Sí, revisé el stash completo desde Telegram. Las piezas de la mochila están '
                  'separadas por tamaño y la lista de faltantes quedó en el tablero del taller.')
LONG_REPLY = '\n\n'.join(
    f'{n}. Wiggle Stash field note {n}: the rope, the lamps and the spare parts were checked one by one, '
    'and every item now has a place, a label and a short story about where it came from. ' * 3
    for n in range(1, 61))


def qualify(binary, output):
    import uvicorn
    from dashboard.app import create_app
    from dashboard.companion import Grants
    from dashboard.provider import Provider
    output = Path(output).resolve()
    j = ColdEntry(str(Path(binary).resolve()))
    voice = speech_fixture.Render(); voice.setUp(); voice.data = tone(1.2)
    server = None
    try:
        j.prepare()
        # The seed above arrived through the receiver's Telegram path. Its
        # retained turn prompt is the request this topic answered.
        with sqlite3.connect(j.root / 'state.sqlite') as db:
            telegram_request = db.execute('''SELECT t.prompt FROM turns t JOIN sessions s ON s.id=t.session_id
                WHERE s.thread_id=7 ORDER BY t.id LIMIT 1''').fetchone()[0]
        print('Telegram-admitted request:', telegram_request[:200], flush=True)
        with sqlite3.connect(j.root / 'state.sqlite') as db:
            db.execute("UPDATE sessions SET session_title='Wiggle Stash' WHERE thread_id=7")
        native_home = j.root / 'history-fixture'; sessions = native_home / 'sessions'; sessions.mkdir(parents=True)
        history = sessions / 'worker.jsonl'
        def message(role, text, **extra):
            return {'type': 'response_item', 'timestamp': extra.pop('timestamp'), 'payload': {
                'type': 'message', 'role': role,
                'content': [{'type': 'output_text' if role == 'assistant' else 'input_text', 'text': text}], **extra}}
        records = [{'type': 'session_meta', 'payload': {'id': 'native-topic-7'}},
                   message('user', telegram_request, timestamp='2026-12-04T21:02:00Z'),
                   message('assistant', TELEGRAM_REPLY, timestamp='2026-12-04T21:03:00Z', phase='final_answer', id='telegram-reply'),
                   message('user', 'Contame todo el informe de campo, completo.', timestamp='2026-12-05T09:10:00Z'),
                   message('assistant', LONG_REPLY, timestamp='2026-12-05T09:14:00Z', phase='final_answer', id='long-report')]
        history.write_text('\n'.join(map(json.dumps, records)) + '\n')
        with sqlite3.connect(native_home / 'state_5.sqlite') as db:
            db.execute('CREATE TABLE threads(id TEXT,rollout_path TEXT,archived INTEGER)')
            db.execute('INSERT INTO threads VALUES(?,?,0)', ('native-topic-7', str(history)))
        port = int(os.environ.get('LISTEN_PORT', '18765'))
        origin = f'https://127.0.0.1:{port}'
        config = {'receiver_config': str(j.config), 'state_dir': str(j.root / 'dashboard'), 'origin': origin, 'bot_id': 123,
                  'speech': {'binding': str(voice.binding), 'timeout_seconds': 10},
                  'companion': {'enabled': True, 'grants_dir': str(j.root / 'companion-grants')}}
        provider = Provider(config); provider.native_home = native_home
        # Record the canonical text each synthesis is asked to read.
        from dashboard import speech as speech_module
        requested = []
        original_render = speech_module.Speech.render
        async def recorded_render(self, source, **kwargs):
            requested.append({'id': source['id'], 'offset': source['offset'], 'text': source['text']})
            return await original_render(self, source, **kwargs)
        speech_module.Speech.render = recorded_render
        app = create_app(config, provider, lambda raw, bot: int(raw))
        device_file = j.root / 'device.json'
        Grants(config, provider).enroll('Listen qualification', device_file, 3600, workspace_access=True)
        # The deployed proxy serves the dashboard under its prefix over HTTPS.
        async def prefixed(scope, receive, send):
            if scope['type'] == 'http' and scope['path'].startswith('/sessions'):
                scope = {**scope, 'path': scope['path'][len('/sessions'):] or '/', 'raw_path': None}
            await app(scope, receive, send)
        certificate, key = j.root / 'local.crt', j.root / 'local.key'
        subprocess.run(['openssl', 'req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-days', '1', '-subj', '/CN=127.0.0.1',
                        '-keyout', str(key), '-out', str(certificate)], check=True, capture_output=True)
        server = uvicorn.Server(uvicorn.Config(prefixed, host='127.0.0.1', port=port, log_level='warning',
                                               ssl_certfile=str(certificate), ssl_keyfile=str(key)))
        thread = threading.Thread(target=server.run, daemon=True); thread.start()
        while not server.started: time.sleep(.05)
        output.mkdir(parents=True, exist_ok=True)
        env = {**os.environ, 'LISTEN_ORIGIN': origin, 'LISTEN_DEVICE': str(device_file), 'LISTEN_OUTPUT': str(output)}
        driver = subprocess.run(['node', str(Path(__file__).with_name('session_history_listen_browser.js'))],
                                env=env, cwd=Path(__file__).resolve().parents[1], timeout=600)
        report = json.loads((output / 'browser-report.json').read_text())
        texts = [item['text'] for item in requested]
        long_texts = [t for t in texts if t != TELEGRAM_REPLY]
        report['synthesis'] = {
            'requests': len(texts),
            'provider_calls': len(voice.calls),
            'parts': [(item['offset'], len(item['text'])) for item in requested],
            'long_reply_characters': len(LONG_REPLY),
            'long_reply_synthesized_characters': sum(len(t) for t in long_texts),
            'long_reply_fully_requested': ''.join(long_texts) == LONG_REPLY,
            'telegram_reply_requested': TELEGRAM_REPLY in texts,
        }
        (output / 'report.json').write_text(json.dumps(report, indent=2, ensure_ascii=False))
        assert driver.returncode == 0, 'browser driver failed'
        assert report['synthesis']['long_reply_fully_requested'], report['synthesis']
        assert report['synthesis']['telegram_reply_requested'], report['synthesis']
        print('PASS topic-history Listen: full canonical reply synthesized part by part, Telegram-originated reply, '
              'pause/resume/cancel in the shipped dashboard; zero models.')
    finally:
        if server: server.should_exit = True; time.sleep(.3)
        voice.tearDown(); j.close()


if __name__ == '__main__':
    qualify(sys.argv[1], sys.argv[2])
