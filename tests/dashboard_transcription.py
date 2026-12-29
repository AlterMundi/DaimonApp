"""Streaming provider contract: revisable captions without dialogue/admission."""
import json
from pathlib import Path
import sys
import tempfile
import threading
import unittest
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from dashboard.transcription import TranscriptionStream, TranscriptionUnavailable


class Socket:
    def __init__(self):
        self.sent = []
        self.events = []
        self.closed = False
    def send(self, message): self.sent.append(json.loads(message))
    def recv(self): return json.dumps(self.events.pop(0))
    def close(self): self.closed = True


class StreamingTranscription(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.key = Path(self.temp.name) / 'key'
        self.key.write_text('synthetic-test-token')
        self.key.chmod(0o600)
        self.socket = Socket()
        self.connections = []
        def connect(*args, **kwargs):
            self.connections.append((args, kwargs))
            return self.socket
        self.stream = TranscriptionStream('wss://provider.test/api-ws/v1/realtime?model=qwen-audio-3.0-realtime-plus', self.key, connect)
    def tearDown(self):
        self.stream.close()
        self.temp.cleanup()
    def ready(self):
        self.socket.events.append({'type':'session.updated','session':{'turn_detection':None}})
        self.assertEqual(self.stream.receive(), {'type':'ready'})
    def transcript(self, text, stash='', final=False, item='utterance'):
        self.socket.events.append({'type':'conversation.item.input_audio_transcription.'+('completed' if final else 'delta'), 'item_id':item, **({'transcript':text} if final else {'text':text,'stash':stash})})
        return self.stream.receive()
    def test_partials_replace_and_finish_only_transcribes(self):
        with self.assertRaises(ValueError): self.stream.append(b'\0\0')
        self.ready();self.stream.append(b'\0\0'*1600)
        a=self.transcript('','diecisiete');b=self.transcript('','diecinueve')
        self.assertEqual(a['text'],'diecisiete');self.assertEqual(b['text'],'diecinueve')
        self.assertGreater(b['revision'],a['revision'])
        with self.assertRaises(ValueError): self.stream.result()
        self.stream.finish()
        self.assertEqual(self.transcript('Diecinueve.',final=True)['type'],'final')
        self.assertEqual(self.stream.result()['audio_millis'],100)
        self.assertEqual(self.stream.result()['text'],'Diecinueve.')
        self.assertEqual([x['type'] for x in self.socket.sent],['session.update','input_audio_buffer.append','input_audio_buffer.commit'])
        self.assertIsNone(self.socket.sent[0]['session']['turn_detection'])
        self.assertFalse(any('response' in x['type'] for x in self.socket.sent))
        with self.assertRaises(ValueError): self.stream.append(b'\0\0')
        with self.assertRaises(ValueError): self.stream.finish()
    def test_no_auto_response_or_nonmanual_readiness(self):
        for event in ({'type':'session.updated','session':{'turn_detection':{'type':'server_vad'}}},{'type':'response.created'},{'type':'error'}):
            self.stream.phase='opening';self.socket.events.append(event)
            with self.assertRaises(TranscriptionUnavailable):self.stream.receive()
            self.assertTrue(self.socket.closed)
        self.assertEqual(len(self.connections),1)
    def test_acknowledgment_omits_manual_configuration(self):
        self.socket.events.append({'type':'session.updated','session':{'model':self.stream.model,'modalities':['text']}})
        self.assertEqual(self.stream.receive(),{'type':'ready'})
        self.stream.append(b'\0\0')
        self.assertEqual(len(self.connections),1)
    def test_changed_item_premature_final_and_bounds(self):
        self.ready();self.stream.append(b'\0\0')
        self.transcript('draft')
        with self.assertRaises(TranscriptionUnavailable):self.transcript('other',item='other')
        self.stream.phase='ready'
        with self.assertRaises(TranscriptionUnavailable):self.transcript('early',final=True)
        self.stream.phase='ready'
        for pcm in (b'',b'x',b'x'*32002):
            with self.assertRaises(ValueError):self.stream.append(pcm)
        self.stream.audio_bytes=self.stream.max_audio_bytes
        with self.assertRaises(ValueError):self.stream.append(b'\0\0')
    def test_disconnect_is_terminal_without_reconnect(self):
        self.ready();self.stream.append(b'\0\0');self.stream.finish()
        with self.assertRaises(TranscriptionUnavailable):self.stream.receive()
        self.assertEqual(self.stream.phase,'failed');self.assertEqual(len(self.connections),1)
        with self.assertRaises(ValueError):self.stream.result()
    def test_concurrent_receivers_keep_wire_order_and_do_not_block_audio(self):
        self.ready();self.stream.append(b'\0\0')
        entered=threading.Event();release=threading.Event();second_read=threading.Event()
        events=[{'type':'conversation.item.input_audio_transcription.delta','item_id':'one','text':'old'},
                {'type':'conversation.item.input_audio_transcription.delta','item_id':'one','text':'new'}]
        def recv():
            event=events.pop(0)
            if event['text']=='old':entered.set();release.wait(2)
            else:second_read.set()
            return json.dumps(event)
        self.socket.recv=recv
        results=[]
        a=threading.Thread(target=lambda:results.append(self.stream.receive()))
        b=threading.Thread(target=lambda:results.append(self.stream.receive()))
        a.start();self.assertTrue(entered.wait(1));b.start()
        try:
            self.assertFalse(second_read.wait(.05))
            self.stream.append(b'\0\0')  # A blocked read must not stop capture.
        finally:release.set();a.join(2);b.join(2)
        self.assertFalse(a.is_alive());self.assertFalse(b.is_alive())
        self.assertEqual([x['text'] for x in results],['old','new'])
        self.assertEqual(self.stream.text,'new')

    def test_silent_receive_interval_preserves_the_same_stream(self):
        self.ready();self.stream.append(b'\0\0')
        original=self.socket.recv
        def timeout():raise TimeoutError('no new words yet')
        self.socket.recv=timeout
        self.assertEqual(self.stream.receive(),{'type':'status'})
        self.assertEqual(self.stream.phase,'ready');self.assertFalse(self.socket.closed)
        self.socket.recv=original
        self.assertEqual(self.transcript('continued')['text'],'continued')
        self.assertEqual(len(self.connections),1)

    def test_discard_does_not_commit(self):
        self.ready();self.stream.append(b'\0\0');self.stream.close()
        self.assertNotIn('input_audio_buffer.commit',[x['type'] for x in self.socket.sent])
        with self.assertRaises(ValueError):self.stream.result()


class GeminiStreamingTranscription(unittest.TestCase):
    # Reuse fixture ownership only; Qwen-specific wire assertions remain above.
    def setUp(self):
        StreamingTranscription.setUp(self)
        self.stream.close()
        self.socket = Socket()
        self.connections = []
        def connect(*args, **kwargs):
            self.connections.append((args, kwargs))
            return self.socket
        self.endpoint = 'wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent'
        self.stream = TranscriptionStream(self.endpoint, self.key, connect, provider='gemini')

    tearDown = StreamingTranscription.tearDown

    def ready(self):
        self.socket.events.append({'setupComplete': {}})
        self.assertEqual(self.stream.receive(), {'type': 'ready'})

    def event(self, value):
        self.socket.events.append(value)
        return self.stream.receive()

    def test_a_newer_model_is_chosen_by_name(self):
        connect=lambda *a,**k:self.socket
        self.stream=TranscriptionStream(self.endpoint,self.key,connect,provider='gemini',model='gemini-transcribe-live-1')
        self.assertEqual(self.socket.sent[-1]['setup']['model'],'models/gemini-transcribe-live-1')
        self.assertEqual(self.stream.model,'gemini-transcribe-live-1')
        for provider,model in (('gemini','gemini-live-1'),('openai','gemini-transcribe-live-1')):
            with self.subTest(provider=provider),self.assertRaisesRegex(ValueError,'supported live transcription model'):
                TranscriptionStream(self.endpoint,self.key,connect,provider=provider,model=model)

    def test_manual_transcription_replaces_interim_and_commits_once(self):
        setup = self.socket.sent[0]['setup']
        self.assertEqual(setup['model'], 'models/gemini-3.5-transcribe-live')
        self.assertEqual(setup['inputAudioTranscription']['mode'], 'VERBATIM')
        self.assertTrue(setup['realtimeInputConfig']['automaticActivityDetection']['disabled'])
        self.assertNotIn('?', self.connections[0][0][0])
        self.assertEqual(self.connections[0][1]['header'], ['x-goog-api-key: synthetic-test-token'])
        self.ready(); self.stream.append(b'\0\0' * 1600)
        first = self.event({'serverContent': {'interimInputTranscription': {'text': 'Diecisiete'}}})
        second = self.event({'serverContent': {'interimInputTranscription': {'text': 'Diecinueve'}}})
        self.assertEqual(second['text'], 'Diecinueve')
        self.assertGreater(second['revision'], first['revision'])
        self.stream.finish()
        final = self.event({'serverContent': {'inputTranscription': {'text': 'Diecinueve. The command is git status.'}}})
        self.assertEqual(final['type'], 'final')
        self.assertEqual(self.stream.result()['model'], 'gemini-3.5-transcribe-live')
        self.assertEqual(self.stream.result()['audio_millis'], 100)
        self.assertEqual(self.socket.sent[1], {'realtimeInput': {'activityStart': {}}})
        self.assertEqual(self.socket.sent[-1], {'realtimeInput': {'activityEnd': {}}})
        self.assertEqual(len(self.socket.sent), 4)
        with self.assertRaises(ValueError): self.stream.finish()

    def test_bounded_binary_json_and_invalid_utf8(self):
        self.socket.recv = lambda: b'{"setupComplete":{}}'
        self.assertEqual(self.stream.receive(), {'type': 'ready'})
        for raw in (b'\xff', b'x' * 65537):
            self.stream.phase = 'ready'
            self.socket.recv = lambda: raw
            with self.assertRaises(TranscriptionUnavailable): self.stream.receive()
            self.assertTrue(self.socket.closed)
        self.assertEqual(len(self.connections), 1)

    def test_final_is_never_accepted_before_send(self):
        self.ready(); self.stream.append(b'\0\0')
        with self.assertRaises(TranscriptionUnavailable):
            self.event({'serverContent': {'inputTranscription': {'text': 'Premature'}}})
        with self.assertRaises(ValueError): self.stream.result()
        self.assertTrue(self.socket.closed)

    def test_generated_content_tools_and_error_fail_without_reconnect(self):
        for value in ({'toolCall': {}}, {'error': {'code': 429}},
                      {'serverContent': {'modelTurn': {}, 'interimInputTranscription': {'text': 'Unsafe'}}},
                      {'serverContent': {'outputTranscription': {'text': 'Generated'}}},
                      {'setupComplete': {}, 'serverContent': {'modelTurn': {}}}):
            with self.subTest(event=value):
                self.stream.phase = 'opening'; self.socket.closed = False
                with self.assertRaises(TranscriptionUnavailable): self.event(value)
                self.assertEqual(self.stream.phase, 'failed')
                self.assertTrue(self.socket.closed)
        self.assertEqual(len(self.connections), 1)

    def test_exact_endpoint_and_provider_do_not_send_key_to_other_hosts(self):
        for endpoint, provider in ((self.endpoint + '?key=untrusted', 'gemini'),
                                   (self.endpoint.replace('googleapis.com', 'example.test'), 'gemini'),
                                   (self.endpoint, 'unknown')):
            with self.assertRaises(ValueError):
                TranscriptionStream(endpoint, self.key, lambda *_a, **_k: self.fail('Unexpected dial'), provider=provider)

    def test_disconnect_discard_and_malformed_final_preserve_no_result(self):
        self.ready(); self.stream.append(b'\0\0'); self.stream.finish()
        with self.assertRaises(TranscriptionUnavailable): self.stream.receive()
        self.assertEqual(len(self.connections), 1)
        with self.assertRaises(ValueError): self.stream.result()
        for text in ('', None, 'x' * 16001):
            self.stream.phase = 'finalizing'
            with self.assertRaises(TranscriptionUnavailable):
                self.event({'serverContent': {'inputTranscription': {'text': text}}})


class OpenAIStreamingTranscription(unittest.TestCase):
    def setUp(self):
        self.tmp=tempfile.TemporaryDirectory();self.key=Path(self.tmp.name)/'key'
        self.key.write_text('sk-'+'synthetic'*4);self.key.chmod(0o600)
        self.socket=Socket();self.connections=[]
        def connect(*args,**kwargs):
            self.connections.append((args,kwargs));return self.socket
        self.stream=TranscriptionStream('wss://api.openai.com/v1/realtime?intent=transcription',self.key,connect,provider='openai',transcription_options={'languages':['es'],'delay':'low'})
    def tearDown(self):self.stream.close();self.tmp.cleanup()
    def ready(self):
        self.socket.events.append({'type':'session.updated','session':self.socket.sent[0]['session']})
        self.assertEqual(self.stream.receive(),{'type':'ready'})
    def test_live_deltas_arrive_before_commit_without_generated_response(self):
        self.ready();self.stream.append(b'\0\0'*1600)
        for text,expected in [('Dale,','Dale,'),(' CompAII','Dale, CompAII')]:
            self.socket.events.append({'type':'conversation.item.input_audio_transcription.delta','item_id':'one','delta':text})
            self.assertEqual(self.stream.receive()['text'],expected)
        self.assertEqual(self.stream.audio_bytes,3200)
        import base64
        self.assertEqual(len(base64.b64decode(self.socket.sent[1]['audio'])),4798)
        self.assertEqual([v['type'] for v in self.socket.sent],['session.update','input_audio_buffer.append'])
        self.stream.close();self.assertTrue(self.socket.closed);self.assertEqual(len(self.connections),1)
    def test_resampling_is_packet_boundary_independent_and_preserves_input_hash(self):
        import struct,hashlib,base64
        pcm=struct.pack('<8h',-10000,-5000,0,5000,10000,15000,12000,3000)
        expected=self.stream._openai_pcm(pcm)
        self.stream._resample_count=self.stream._resample_tick=0;self.stream._resample_tail=None
        self.ready()
        for n in range(0,len(pcm),2):self.stream.append(pcm[n:n+2])
        actual=b''.join(base64.b64decode(v['audio']) for v in self.socket.sent[1:])
        self.assertEqual(actual,expected)
        self.assertEqual(self.stream.audio_sha256.hexdigest(),hashlib.sha256(pcm).hexdigest())
    def test_refuses_conversation_mode_vad_and_other_items_without_retry(self):
        self.socket.events.append({'type':'session.updated','session':{'type':'realtime','audio':{}}})
        with self.assertRaises(TranscriptionUnavailable):self.stream.receive()
        self.assertEqual(len(self.connections),1)
    def test_final_requires_committed_audio_and_correct_item(self):
        self.ready();self.stream.append(b'\0\0'*1600)
        self.socket.events.append({'type':'conversation.item.input_audio_transcription.delta','item_id':'one','delta':'Dale'})
        self.stream.receive();self.stream.finish()
        self.socket.events.append({'type':'conversation.item.input_audio_transcription.completed','item_id':'one','transcript':'Dale.'})
        self.assertEqual(self.stream.receive()['type'],'final');self.assertEqual(self.stream.result()['text'],'Dale.')


if __name__=='__main__':unittest.main()
