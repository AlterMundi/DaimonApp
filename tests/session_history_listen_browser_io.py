#!/usr/bin/env python3
"""Topic-history Listen through the shipped dashboard: actual app, provider,
telecodex receiver and a fixture native topic history. Speech is a local
synthetic endpoint that records the exact text it is asked to read. No
Telegram service, model or paid provider is used.

Then the same topic with what the new core writes there: a cut answer that is
read whole and heard from its own event, and a file that is opened.

Usage: python3 -B tests/session_history_listen_browser_io.py target/release/telecodex OUTPUT_DIR [history|core]
Requires PLAYWRIGHT_MODULE (or a resolvable playwright) and /usr/bin/chromium.
"""
import hashlib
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


CORE_REPLY = 'La respuesta del motor nuevo, completa. 🌟 ' * 130 + 'Y termina acá.'


def core_reply(provider, root, image):
    """What the new core's entry writes for the app: its rows, and the files staged beside the store."""
    store = root / 'engine-flag.sqlite'
    kept = Path(str(store) + '.files'); kept.mkdir(mode=0o700)
    sha = hashlib.sha256(image).hexdigest()
    (kept / sha).write_bytes(image); (kept / sha).chmod(0o600)
    provider.receiver['engine_flag'] = {'store': str(store)}
    files = [{'name': 'plano ñ.png', 'media_type': 'image/png', 'bytes': len(image), 'sha256': sha},
             {'name': 'ya no está.txt', 'media_type': 'text/plain', 'bytes': 3, 'sha256': hashlib.sha256(b'old').hexdigest()}]
    with sqlite3.connect(root / 'state.sqlite') as db:
        session, chat, human = db.execute('SELECT id,chat_id,creator_user_id FROM sessions WHERE thread_id=7').fetchone()
        if 'whole' not in [row[1] for row in db.execute('PRAGMA table_info(integrator_stream)')]:
            db.execute('ALTER TABLE integrator_stream ADD COLUMN whole TEXT')
        for key, text, whole, doc in (
                ('d-1', CORE_REPLY[:4000], CORE_REPLY, {'kind': 'answer', 'cut': True, 'chars': len(CORE_REPLY)}),
                ('d-2', 'plano ñ.png', None, {'kind': 'file', 'files': files})):
            db.execute("""INSERT INTO integrator_stream(human_id,session_id,kind,source,source_key,at,text,doc,whole)
                VALUES(?,?,'reply','core_deliveries',?,'2026-12-06T10:00:00.000Z',?,?,?)""",
                (human, session, f'{human}/{chat}:7/{key}', text, json.dumps({**doc, 'delivery': key, 'conversation': f'{chat}:7'}), whole))


def qualify(binary, output, which=('history', 'core')):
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
        # The page draws the Topic from the stream, where Gateway's triggers
        # record these same replies; the seed's own answer is not in this history.
        with sqlite3.connect(j.root / 'state.sqlite') as db:
            seeded = db.execute("""SELECT m.local_turn,m.native_turn FROM interaction_native_messages m JOIN turns t ON t.id=m.local_turn
                JOIN sessions s ON s.id=t.session_id WHERE s.thread_id=7""").fetchone()
            db.execute("DELETE FROM integrator_stream WHERE kind='reply' AND source='interaction_native_messages'")
            for item, text in (('telegram-reply', TELEGRAM_REPLY), ('long-report', LONG_REPLY)):
                db.execute("""INSERT INTO interaction_native_messages(native_thread,native_turn,item_id,local_turn,phase,text,observed_at,internal_handoff)
                    VALUES('native-topic-7',?,?,?,'final_answer',?,'2026-12-05T09:14:00Z',0)""", (seeded[1], item, seeded[0], text))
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
        Grants(config, provider).enroll('Listen qualification', device_file, 3600, workspace_access=True, artifact_access=True)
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
        def drive(name):
            return subprocess.run(['node', str(Path(__file__).with_name(name))],
                                  env=env, cwd=Path(__file__).resolve().parents[1], timeout=600)
        if 'core' in which:
            image = bytes.fromhex('89504e470d0a1a0a0000000d49484452000000010000000108040000 00b51c0c02'
                                  '0000000b4944415478da63fcff1f00030302 00efa319 0000000049454e44ae426082'.replace(' ', ''))
            core_reply(provider, j.root, image)
            assert drive('session_core_reply_browser.js').returncode == 0, 'browser driver failed: the new core'
            heard = [item['text'] for item in requested]
            assert ''.join(heard) == CORE_REPLY, [len(text) for text in heard]
            print('PASS new core in one topic: whole text read and heard, file opened and one no longer kept told.', flush=True)
            requested.clear()
            with sqlite3.connect(j.root / 'state.sqlite') as db:
                db.execute("DELETE FROM integrator_stream WHERE source='core_deliveries'")
        if 'history' not in which:
            return
        driver = drive('session_history_listen_browser.js')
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
    qualify(sys.argv[1], sys.argv[2], sys.argv[3:] or ('history', 'core'))
