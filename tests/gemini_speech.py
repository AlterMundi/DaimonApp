"""Gemini reading and transcription: the contract of the OpenAI routes, one attempt."""
import asyncio
import base64
import io
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch
import wave

import httpx

sys.path.insert(0,str(Path(__file__).resolve().parents[1]))
from scripts import gemini_speech, speech_render as speech
from dashboard.speech import Speech, SpeechUnavailable, speech_request
from dashboard.gemini_transcription import GeminiTranscription
from dashboard.live_transcription import wav_bytes
from dashboard.openai_live_transcription import InterpretationUnavailable

PCM=b'\x01\x02'*2400


def delta(**change):
    return {'event_type':'step.delta','delta':{'type':'audio','mime_type':'audio/l16','sample_rate':24000,
        'channels':1,'data':base64.b64encode(PCM).decode(),**change}}


def done(**change):
    return {'event_type':'interaction.completed','interaction':{'status':'completed',
        'model':'gemini-3.8-flash-tts','usage':{'total_tokens':9},**change}}


class Reading(unittest.TestCase):
    def setUp(self):
        tmp=tempfile.TemporaryDirectory();self.addCleanup(tmp.cleanup);root=Path(tmp.name)
        key=root/'key';key.write_text('synthetic');key.chmod(0o600);self.binding=root/'route'
        self.config={'schema':speech.SCHEMA,'provider':'gemini-tts','model':'gemini-3.8-flash-tts','voice':'Charon',
            'language':'es-AR','credential_file':str(key),'cache_root':str(root/'cache'),'instruction':'Rioplatense.'}
        self.write();self.request={'scope':'synthetic','text':'Dale, **CompAII**.'};self.sent=[]

    def write(self):
        self.binding.write_text(json.dumps(self.config));self.binding.chmod(0o600)

    def answers(self,*events):
        def connect(endpoint,fields,token,timeout):
            self.sent.append((endpoint,fields,token))
            return io.BytesIO(b''.join(b'event: x\ndata: '+json.dumps(e).encode()+b'\n\n' for e in events)+b'data: [DONE]\n')
        return patch.object(gemini_speech,'connect',connect)

    def test_one_call_streams_and_the_same_text_is_read_from_the_cache(self):
        with self.answers({'event_type':'interaction.created'},delta(),delta(),done()):
            for _ in range(2):
                frames=[];speech.stream_render(self.binding,self.request,frames.append)
                self.assertEqual(b''.join(base64.b64decode(f['data']) for f in frames if f['type']=='audio'),PCM*2)
            result=speech.render(self.binding,self.request)
        self.assertTrue(result['cache_hit']);self.assertEqual(len(self.sent),1)
        with wave.open(result['audio_path'],'rb') as audio:self.assertEqual(audio.getparams()[:3],(1,2,24000))
        endpoint,fields,_=self.sent[0];self.assertEqual(endpoint,speech.GEMINI_SPEECH)
        self.assertFalse(fields['store'])
        self.assertEqual(fields['input'][0]['content'],[{'type':'text','text':'Dale, CompAII.',
            'annotations':[{'type':'speech_metadata','style':'Rioplatense.'}]}])

    def test_an_incomplete_or_strange_answer_is_unknown_and_never_repeated(self):
        for events in ((delta(),),(done(),),(delta(),done(status='failed')),(delta(),done(model='other')),
                       (delta(sample_rate=16000),done()),(delta(data='AAAA'),done()),(delta(),{'event_type':'error'}),(delta(),[],done())):
            with self.subTest(events=events):
                self.sent=[];self.request['scope']=speech.sha(repr(events).encode())
                with self.answers(*events):
                    for _ in range(2):
                        with self.assertRaises(speech.RenderError):speech.render(self.binding,self.request)
                self.assertEqual(len(self.sent),1)

    def test_a_reader_kept_to_openai_never_gives_a_gemini_reading_after_the_file_changes(self):
        source={'entry_binding':'synthetic','id':'synthetic','offset':0,'text':'Dale, **CompAII**.','next_offset':None}
        with self.answers(delta(),done()):seeded=speech.render(self.binding,speech_request(source,'es-AR'))
        gemini=dict(self.config);engine=Speech({'binding':str(self.binding),'streaming_output':True})
        async def frames():return [frame async for frame in engine.stream(source)]
        self.assertEqual(asyncio.run(engine.render(source))[1]['render_id'],seeded['render_id'])
        self.assertEqual(asyncio.run(frames())[-1]['render_id'],seeded['render_id'])
        engine.provider='openai-realtime'
        self.config={**{k:gemini[k] for k in ('schema','language','credential_file','cache_root')},
            'provider':'openai-realtime','model':'gpt-realtime-2.1-mini','voice':'cedar'}
        self.write();allowed=engine.receiving_route()
        self.config=gemini;self.write()
        async def admitted():pass
        for ask in (lambda:engine.render(source),lambda:engine.render(source,before_synthesis=admitted),frames):
            with self.assertRaisesRegex(SpeechUnavailable,'no fallback'):asyncio.run(ask())
        # The file can change between that check and the renderer's own reading.
        engine.receiving_route=lambda:allowed
        with self.assertRaises(SpeechUnavailable):asyncio.run(engine.render(source))
        with self.assertRaises(SpeechUnavailable):asyncio.run(frames())
        for extra in ((),('--stream',)):
            out=subprocess.run(engine.renderer(*extra),input=json.dumps(speech_request(source,'es-AR')).encode(),capture_output=True)
            self.assertEqual((out.returncode,json.loads(out.stdout)['error']),(1,'speech-provider-mismatch'))

    def test_a_broken_line_or_a_completion_after_the_deadline_is_unknown(self):
        good=b'data: '+json.dumps(delta()).encode()+b'\n'
        end=b'data: '+json.dumps(done()).encode()+b'\n'
        cfg,fields,_=speech.render_plan(self.binding,self.request)
        for raw in (good+b'data: {"event_type":\n'+end,good+b'data: nothing\n'+end):
            with self.subTest(raw=raw[-90:]),self.assertRaises((ValueError,gemini_speech.SpeechError)):
                gemini_speech.render(cfg,fields,'x',speech.MAX_AUDIO,connector=lambda *a:io.BytesIO(raw))
        now=iter([0,1,2,3,4,99]);last=[0]
        def clock():last[0]=next(now,last[0]);return last[0]
        with patch.object(gemini_speech.time,'monotonic',clock),self.assertRaisesRegex(gemini_speech.SpeechError,'deadline'):
            gemini_speech.render(cfg,fields,'x',speech.MAX_AUDIO,connector=lambda *a:io.BytesIO(good+end))

    def test_a_route_is_exact(self):
        for change in ({'model':'gemini-2.5-flash-preview-tts'},{'endpoint':'https://unselected.example/'},{'rate':1.2},{'instruction':'x'*501}):
            with self.subTest(change=change):
                good=dict(self.config);self.config={**good,**change};self.write()
                with self.assertRaises(speech.RenderError):speech.route(self.binding)
                self.config=good


class Transcribing(unittest.TestCase):
    def setUp(self):
        tmp=tempfile.TemporaryDirectory();self.addCleanup(tmp.cleanup)
        self.key=Path(tmp.name)/'key';self.key.write_text('synthetic');self.key.chmod(0o600);self.sent=[]

    def ask(self,answer):
        def handle(request):
            self.sent.append(request)
            if isinstance(answer,Exception):raise answer
            return answer
        self.recognizer=GeminiTranscription(self.key,languages=['es'],transport=httpx.MockTransport(handle))
        return self.recognizer.transcribe(wav_bytes(b'\1\0'*3200))

    def test_the_exact_clip_and_its_words(self):
        steps=[{'type':'model_output','content':[{'type':'text','text':'Dale, che. '}]}]
        self.assertEqual(self.ask(httpx.Response(200,json={'status':'completed','model':'gemini-transcribe-1','steps':steps})),'Dale, che.')
        body=json.loads(self.sent[0].content);self.assertFalse(body['store'])
        self.assertEqual(base64.b64decode(body['input'][0]['data']),wav_bytes(b'\1\0'*3200))
        self.assertEqual(body['generation_config']['transcription_config']['language_codes'],['es'])
        self.assertNotIn('synthetic',str(self.sent[0].url))
        with self.assertRaises(InterpretationUnavailable):self.recognizer.transcribe(wav_bytes(b'\1\0'*3200))

    def test_refusals_and_losses_keep_their_kind(self):
        for answer,outcome in ((httpx.Response(429),'rejected'),(httpx.Response(503),'unconfirmed'),(httpx.ReadTimeout('lost'),'unconfirmed'),
                (httpx.Response(200,json={'status':'completed','model':'gemini-transcribe-1','steps':[]}),'unconfirmed'),
                (httpx.Response(200,json={'status':'in_progress'}),'unconfirmed')):
            with self.subTest(answer=answer),self.assertRaises(InterpretationUnavailable) as caught:self.ask(answer)
            self.assertEqual(caught.exception.outcome,outcome)


if __name__=='__main__':unittest.main()
