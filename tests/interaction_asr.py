#!/usr/bin/env python3
"""Durable transcript/disposable preparation contracts; no provider or sensor."""
import importlib.util
import json
import io
import uuid
import wave
import hashlib
import os
import shutil
import stat
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0,str(ROOT/'scripts'))
spec=importlib.util.spec_from_file_location('interaction_asr_adapter',ROOT/'scripts/interaction_asr.py')
asr=importlib.util.module_from_spec(spec);spec.loader.exec_module(asr)

HELPER='''import hashlib,json
from pathlib import Path

def process(source,binding):
    route=json.loads(Path(binding).read_text())
    root=Path(route['cache_root']);job=root/'source-identity'/'route-identity'
    job.mkdir(mode=0o700,parents=True,exist_ok=True)
    calls=Path(__file__).with_suffix('.calls')
    calls.write_text((calls.read_text() if calls.exists() else '')+'call\\n')
    if source.read_bytes()==b'failed operation' or Path(__file__).with_suffix('.lost').exists():raise RuntimeError('simulated uncertain provider')
    media=job/'source.media';media.write_bytes(source.read_bytes())
    chunks=job/'chunks';chunks.mkdir(mode=0o700,exist_ok=True)
    chunk=chunks/'00000.wav';chunk.write_bytes(b'prepared pcm')
    digest=lambda path:hashlib.sha256(path.read_bytes()).hexdigest()
    (job/'manifest.json').write_text(json.dumps({'sources':[{'path':str(media),'sha256':digest(media)}],
        'chunks':[{'file':'chunks/00000.wav','sha256':digest(chunk)}]}))
    output=job/'responses'/'request';output.mkdir(mode=0o700,parents=True,exist_ok=True)
    draft=output/'draft.json';draft.write_text(json.dumps({'processing_complete':True,'segments':[{'text':'Final words'}]}))
    return {'text':'Final words','segments':[{'text':'Final words'}],
        'received_duration_seconds':1,'review_status':'unreviewed','draft_path':str(draft)}
'''

class Retention(unittest.TestCase):
    def setUp(self):
        self.previous_umask=os.umask(0o077)
        self.temp=tempfile.TemporaryDirectory();self.root=Path(self.temp.name)
        self.source=self.root/'original.wav';self.source.write_bytes(b'original private audio')
        self.helper=self.root/'voice_note.py';self.helper.write_text(HELPER)
        self.route=self.root/'route.json';self.route.write_text(json.dumps({'schema':'audio-transcription.route/v1','provider':'fictional'}))
        self.binding=self.root/'adapter.json'
        self.cfg={'schema':'telecodex.interaction-asr/v1','helper':str(self.helper),
            'route_binding':str(self.route),'cache_root':str(self.root/'cache')}
        self.write_config()
        self.probe=patch.object(asr,'probe_duration',return_value=(1,None));self.probe.start()
    def tearDown(self):self.probe.stop();self.temp.cleanup();os.umask(self.previous_umask)
    def write_config(self):self.binding.write_text(json.dumps(self.cfg))
    def calls(self):
        path=self.helper.with_suffix('.calls');return len(path.read_text().splitlines()) if path.exists() else 0
    def run_asr(self):return asr.process(self.source,self.binding)
    def streaming_fixture(self):
        self.source=self.root/str(uuid.uuid4())
        pcm=b'\0\0'*1600
        buffer=io.BytesIO()
        with wave.open(buffer,'wb') as audio:
            audio.setnchannels(1);audio.setsampwidth(2);audio.setframerate(16000);audio.writeframes(pcm)
        self.source.write_bytes(buffer.getvalue())
        root=self.root/'streamed';root.mkdir(mode=0o700)
        self.cfg['streaming_cache_root']=str(root);self.write_config()
        value={'schema':'telecodex.streaming-transcript/v1','capture_id':self.source.name,
            'binding':'b'*64,'source_sha256':hashlib.sha256(self.source.read_bytes()).hexdigest(),
            'pcm_sha256':hashlib.sha256(pcm).hexdigest(),'audio_millis':100,
            'model':'qwen-audio-3.0-realtime-plus','text':'Live final words','final':True}
        record=root/(self.source.name+'.json');record.write_text(json.dumps(value))
        return record,value
    def live_only(self, model='gpt-live-transcribe'):
        record,value=self.streaming_fixture();value['model']=model;record.write_text(json.dumps(value))
        self.cfg={'schema':'telecodex.interaction-asr/v1','provider':'live-result',
            'models':[model],'cache_root':str(self.root/'cache'),
            'streaming_cache_root':str(record.parent)};self.write_config()
        return record,value
    def test_live_only_reuses_exact_words_and_never_calls_another_recognizer(self):
        record,value=self.live_only();original=self.source.read_bytes()
        with patch.object(asr,'openai_recognizer',side_effect=AssertionError('Second recognition forbidden')), \
             patch.object(asr,'process_cached',side_effect=AssertionError('File fallback forbidden')):
            result=asr.process(self.source,self.binding,include_retention=True)
            self.assertEqual(result,{'text':value['text'],'final':True,'live_model':'gpt-live-transcribe','preparation_audio_deleted':True})
            record.unlink()
            self.assertEqual(asr.process(self.source,self.binding,completed_only=True)['text'],value['text'])
        self.assertEqual(self.source.read_bytes(),original);self.assertEqual(self.calls(),0)
    def test_live_only_missing_or_late_result_cannot_trigger_file_asr(self):
        record,value=self.live_only();record.unlink()
        with patch.object(asr,'openai_recognizer',side_effect=AssertionError('No second model')):
            for completed in (False,True):
                with self.assertRaises(asr.NoReceipt):
                    asr.process(self.source,self.binding,completed_only=completed)
            record.write_text(json.dumps(value))
            self.assertEqual(asr.process(self.source,self.binding,completed_only=True)['text'],value['text'])
        self.assertEqual(self.calls(),0)
    def test_only_a_missing_live_receipt_is_told_as_such(self):
        record,value=self.live_only()
        def cause():
            output=io.StringIO()
            with patch.object(sys,'argv',['asr','--binding',str(self.binding),str(self.source)]),patch('sys.stdout',output):
                self.assertEqual(asr.main(),1)
            return json.loads(output.getvalue())['cause']
        for wrong in ({'source_sha256':'0'*64},{'final':False},{'text':''}):
            record.write_text(json.dumps({**value,**wrong}));self.assertEqual(cause(),'other')
        record.unlink();self.assertEqual(cause(),'no_receipt')
    def test_live_only_qwen_and_gemini_keep_their_actual_live_model(self):
        record,value=self.live_only('gemini-3.5-transcribe-live')
        result=asr.process(self.source,self.binding)
        self.assertEqual(result['streaming_model'],'gemini-3.5-transcribe-live');self.assertEqual(self.calls(),0)
    def test_live_only_rejects_wrong_model_and_fallback_configuration(self):
        record,value=self.live_only();value['model']='qwen-audio-3.0-realtime-plus';record.write_text(json.dumps(value))
        with self.assertRaisesRegex(asr.RenderError,'invalid-completed-streaming-transcript'):self.run_asr()
        self.cfg['key_file']=str(self.root/'forbidden-key');self.write_config()
        with self.assertRaisesRegex(asr.RenderError,'cannot-run-another-recognizer'):self.run_asr()
        self.assertEqual(self.calls(),0)
    def test_exact_completed_stream_skips_file_provider_and_retains_recovery(self):
        record,_=self.streaming_fixture()
        result=asr.process(self.source,self.binding,include_retention=True)
        self.assertEqual(result,{'text':'Live final words','final':True,'preparation_audio_deleted':True,'streaming_model':'qwen-audio-3.0-realtime-plus'})
        self.assertEqual(self.calls(),0)
        record.unlink()
        self.assertEqual(asr.process(self.source,self.binding,completed_only=True)['text'],'Live final words')
        self.assertEqual(self.calls(),0)
    def test_native_dialogue_transcript_uses_exact_existing_audio_receipt(self):
        record,value=self.streaming_fixture();value['model']='gemini-3.8-live'
        record.write_text(json.dumps(value))
        result=asr.process(self.source,self.binding,completed_only=True)
        self.assertEqual(result['text'],'Live final words')
        self.assertEqual(result['streaming_model'],'gemini-3.8-live')
        self.assertEqual(self.calls(),0)
    def identity_job(self):
        identity={'schema':'telecodex.interaction-asr-result/v1',
            'source_sha256':asr.digest(self.source.read_bytes()),
            'route_sha256':asr.digest(self.route.read_bytes()),'helper_sha256':asr.digest(self.helper.read_bytes())}
        return self.root/'cache'/asr.digest(asr.canonical(identity))
    def full_prepared_cache(self):
        root=self.root/'streamed';root.mkdir(mode=0o700,exist_ok=True)
        with (root/'retained.json').open('wb') as stream:stream.truncate(asr.PREPARED_BUDGET)
        self.cfg['streaming_cache_root']=str(root);self.write_config();return root
    def test_prepared_commit_does_not_rescan_or_sync_file_asr_history(self):
        record,_=self.streaming_fixture();(self.root/'cache').mkdir(mode=0o700)
        directory=asr.directory
        def checked(path):
            self.assertFalse(Path(path).is_relative_to(self.root/'cache'),'Prepared text must not establish another file-ASR outcome')
            return directory(path)
        with patch.object(asr,'directory',side_effect=checked),patch.object(asr,'reserve',side_effect=AssertionError('Historical file-ASR scan')):
            self.assertEqual(self.run_asr()['text'],'Live final words')
        self.assertEqual(len(list((self.root/'streamed').glob('asr-*.json'))),1)
        self.assertFalse(list((self.root/'cache').glob('*/state.json')))
        record.unlink();self.assertEqual(asr.process(self.source,self.binding,completed_only=True)['text'],'Live final words')
        self.assertEqual(self.calls(),0)
    def test_full_prepared_cache_preserves_legacy_completion_and_uncertainty(self):
        self.run_asr();self.full_prepared_cache()
        self.assertEqual(asr.process(self.source,self.binding,completed_only=True)['text'],'Final words')
        self.assertEqual(self.calls(),1)
        state=self.identity_job()/'state.json';value=json.loads(state.read_text());value['phase']='unconfirmed';state.write_text(json.dumps(value))
        with self.assertRaisesRegex(asr.RenderError,'retained-asr-outcome-no-automatic-retry'):
            self.run_asr()
        self.assertEqual(self.calls(),1)
    def late_receipt_fixture(self):
        record, value = self.streaming_fixture()
        self.run_asr()
        mirror = next(record.parent.glob('asr-*.json')); mirror.unlink()
        job = self.identity_job(); job.mkdir(mode=0o700, exist_ok=True)
        identity = {'schema':'telecodex.interaction-asr-result/v1',
            'source_sha256':asr.digest(self.source.read_bytes()),
            'route_sha256':asr.digest(self.route.read_bytes()),
            'helper_sha256':asr.digest(self.helper.read_bytes()), 'phase':'unconfirmed'}
        state = job/'state.json'; state.write_bytes(asr.canonical(identity))
        preparation = job/'preparation'; preparation.mkdir(mode=0o700)
        original = preparation/'retained.media'; original.write_bytes(b'uncertain provider evidence')
        return record, value, state, original
    def test_completed_only_adopts_late_receipt_without_rewriting_uncertain_job(self):
        record, value, state, original = self.late_receipt_fixture()
        state_before = state.read_bytes(); original_before = original.read_bytes()
        with patch.object(asr,'probe_duration',side_effect=AssertionError('No decoding or ASR retry')):
            for _ in range(2):
                result = asr.process(self.source,self.binding,completed_only=True,include_retention=True)
                self.assertEqual(result['text'],value['text'])
                self.assertFalse(result['preparation_audio_deleted'])
                record.unlink(missing_ok=True)  # Subsequent reads reuse the retained mirror.
        self.assertEqual(state.read_bytes(),state_before)
        self.assertEqual(original.read_bytes(),original_before)
        self.assertEqual(self.calls(),0)
        self.assertEqual(self.run_asr()['text'],value['text'])
        self.assertEqual(state.read_bytes(),state_before);self.assertEqual(self.calls(),0)
    def test_a_new_attempt_reads_the_late_receipt_and_its_mirror_before_any_call(self):
        for phase in ('unconfirmed','intent'):
            record, value, state, original = self.late_receipt_fixture()
            kept=json.loads(state.read_text());kept['phase']=phase;state.write_bytes(asr.canonical(kept))
            before=(state.read_bytes(),original.read_bytes())
            for _ in range(2):
                self.assertEqual(asr.process(self.source,self.binding,new_attempt=True)['text'],value['text'])
                record.unlink(missing_ok=True)
            self.assertEqual((state.read_bytes(),original.read_bytes()),before)
            self.assertEqual(self.calls(),0)
            shutil.rmtree(record.parent);shutil.rmtree(self.root/'cache')
    def test_a_new_attempt_keeps_the_evidence_of_the_unknown_one(self):
        record, value, state, original = self.late_receipt_fixture();record.unlink()
        before=json.loads(state.read_text())
        lost=self.helper.with_suffix('.lost');lost.touch()
        with self.assertRaisesRegex(asr.RenderError,'asr-unconfirmed'):
            asr.process(self.source,self.binding,new_attempt=True)
        lost.unlink()
        after=json.loads(state.read_text())
        self.assertEqual((after['phase'],after['earlier_attempts']),('unconfirmed',[before]))
        moved=state.parent/asr.EARLIER/original.name
        self.assertEqual(moved.read_bytes(),b'uncertain provider evidence')
        self.assertEqual(asr.process(self.source,self.binding,new_attempt=True)['text'],'Final words')
        done=json.loads(state.read_text())
        self.assertEqual([v['phase'] for v in done['earlier_attempts']],['unconfirmed']*2)
        self.assertFalse(moved.parent.exists())
    def test_completed_only_late_receipt_requires_matching_legacy_identity(self):
        record, value, state, _ = self.late_receipt_fixture()
        previous = json.loads(state.read_text()); previous['source_sha256']='a'*64
        state.write_bytes(asr.canonical(previous))
        with self.assertRaisesRegex(asr.RenderError,'retained-asr-outcome-no-automatic-retry'):
            asr.process(self.source,self.binding,completed_only=True)
        self.assertEqual(self.calls(),0)
    def test_completed_only_missing_or_changed_late_receipt_never_retries(self):
        record, value, state, _ = self.late_receipt_fixture()
        before = state.read_bytes()
        value['source_sha256']='a'*64;record.write_text(json.dumps(value))
        with self.assertRaisesRegex(asr.RenderError,'invalid-completed-streaming-transcript'):
            asr.process(self.source,self.binding,completed_only=True)
        record.unlink()
        with self.assertRaisesRegex(asr.RenderError,'retained-asr-outcome-no-automatic-retry'):
            asr.process(self.source,self.binding,completed_only=True)
        self.assertEqual(self.calls(),0);self.assertEqual(state.read_bytes(),before)
    def test_full_prepared_cache_does_not_disable_ordinary_file_fallback(self):
        root=self.full_prepared_cache();self.assertEqual(self.run_asr()['text'],'Final words')
        self.assertEqual(self.calls(),1);self.assertFalse(list(root.glob('asr-*.json')))
    def test_new_stream_completion_obeys_shared_prepared_quota(self):
        self.streaming_fixture();self.full_prepared_cache()
        with self.assertRaisesRegex(asr.RenderError,'prepared-transcription-storage-full'):
            self.run_asr()
        self.assertEqual(self.calls(),0);self.assertFalse(list((self.root/'streamed').glob('asr-*.json')))
    def test_late_old_helper_cannot_admit_file_asr_during_prepared_commit(self):
        self.streaming_fixture();original=asr.streaming_result;attempts=[]
        def late_writer(*args):
            job=self.identity_job()
            with self.assertRaisesRegex(asr.RenderError,'render-in-progress'):
                with asr.lock(job/'.lock'):attempts.append('old helper admitted')
            return original(*args)
        with patch.object(asr,'streaming_result',side_effect=late_writer):
            self.assertEqual(self.run_asr()['text'],'Live final words')
        self.assertEqual(attempts,[]);self.assertEqual(self.calls(),0)
        self.assertEqual(asr.process(self.source,self.binding,completed_only=True)['text'],'Live final words')
    def test_changed_flat_completion_is_refused_without_file_asr(self):
        self.streaming_fixture();self.run_asr()
        record=next((self.root/'streamed').glob('asr-*.json'));value=json.loads(record.read_text());value['result']['text']='Changed';record.write_text(json.dumps(value))
        with self.assertRaisesRegex(asr.RenderError,'retained-asr-outcome-no-automatic-retry'):
            self.run_asr()
        self.assertEqual(self.calls(),0)
    def test_stream_receipt_cannot_substitute_another_original(self):
        record,value=self.streaming_fixture();value['source_sha256']='a'*64;record.write_text(json.dumps(value))
        with self.assertRaisesRegex(asr.RenderError,'invalid-completed-streaming-transcript'):
            self.run_asr()
        self.assertEqual(self.calls(),0)
    def test_gemini_manual_final_reuses_completed_text_without_file_asr(self):
        record,value=self.streaming_fixture()
        value['model']='gemini-3.5-transcribe-live';record.write_text(json.dumps(value))
        self.assertEqual(self.run_asr(),{'text':'Live final words','final':True,'streaming_model':'gemini-3.5-transcribe-live'})
        record.unlink()
        self.assertEqual(asr.process(self.source,self.binding,completed_only=True)['streaming_model'],'gemini-3.5-transcribe-live')
        self.assertEqual(self.calls(),0)
    def test_unselected_stream_model_is_not_a_trusted_transcript(self):
        record,value=self.streaming_fixture()
        value['model']='gemini-conversational-agent';record.write_text(json.dumps(value))
        with self.assertRaisesRegex(asr.RenderError,'invalid-completed-streaming-transcript'):
            self.run_asr()
        self.assertEqual(self.calls(),0)
    def test_stream_receipt_pcm_integrity_and_identity(self):
        record,value=self.streaming_fixture();value['pcm_sha256']='a'*64;record.write_text(json.dumps(value))
        with self.assertRaisesRegex(asr.RenderError,'streaming-audio-original-changed'):
            self.run_asr()
        self.assertEqual(self.calls(),0)
    def test_a_later_live_text_is_read_without_a_call_or_a_change_of_the_uncertain_job(self):
        record,value=self.streaming_fixture();record.unlink()
        self.helper.write_text(HELPER.replace("if source.read_bytes()==b'failed operation'",'if source.exists()'))
        with self.assertRaisesRegex(asr.RenderError,'asr-unconfirmed'):
            self.run_asr()
        with self.assertRaisesRegex(asr.RenderError,'retained-asr-outcome-no-automatic-retry'):
            self.run_asr()
        before=[p.read_bytes() for p in (self.root/'cache').glob('*/state.json')]
        record.write_text(json.dumps(value))
        self.assertEqual(self.run_asr()['text'],'Live final words')
        self.assertEqual([p.read_bytes() for p in (self.root/'cache').glob('*/state.json')],before)
        self.assertEqual(self.calls(),1)

    def test_completed_text_reused_after_media_disposal_without_paid_replay(self):
        first=self.run_asr();self.assertEqual(first,{'text':'Final words','final':True})
        self.assertEqual(self.calls(),1);self.assertTrue(self.source.exists())
        self.assertFalse(list((self.root/'cache').rglob('source.media')))
        self.assertFalse(list((self.root/'cache').rglob('*.wav')))
        self.assertTrue(list((self.root/'cache').rglob('draft.json')))
        self.assertEqual(self.run_asr(),first);self.assertEqual(self.calls(),1)
    def test_cleanup_interruption_recovers_from_completed_receipt(self):
        with patch.object(asr,'retire_preparation',side_effect=OSError('crash seam')):
            self.run_asr()
        self.assertTrue(list((self.root/'cache').rglob('source.media')))
        self.run_asr();self.assertEqual(self.calls(),1)
        self.assertFalse(list((self.root/'cache').rglob('source.media')))
    def test_optional_preparation_receipt_distinguishes_pending_cleanup_without_asr_replay(self):
        with patch.object(asr,'retire_preparation',side_effect=OSError('deferred')):
            first=asr.process(self.source,self.binding,include_retention=True)
        self.assertFalse(first['preparation_audio_deleted'])
        self.assertTrue(list((self.root/'cache').rglob('source.media')))
        recovered=asr.process(self.source,self.binding,include_retention=True)
        self.assertTrue(recovered['preparation_audio_deleted'])
        self.assertFalse(list((self.root/'cache').rglob('source.media')))
        self.assertEqual(self.calls(),1)

    def test_owner_retirement_keeps_exact_completed_cache_without_new_provider_work(self):
        first=self.run_asr()
        self.assertEqual(self.calls(),1)
        self.cfg['completed_only']=True;self.write_config()
        with patch.object(asr,'probe_duration',side_effect=AssertionError('Retired provider preparation')):
            self.assertEqual(self.run_asr()['text'],first['text'])
            self.source.write_bytes(b'different original which must stay held')
            with self.assertRaises(asr.RenderError):self.run_asr()
        self.assertEqual(self.calls(),1)
        self.assertEqual(self.source.read_bytes(),b'different original which must stay held')
        self.cfg['completed_only']='false';self.write_config()
        with self.assertRaises(asr.RenderError):self.run_asr()

    def test_retirement_flag_cannot_fork_openai_or_live_result_cache_identities(self):
        for provider in ('openai','live-result'):
            self.cfg={'schema':'telecodex.interaction-asr/v1','provider':provider,
                'cache_root':str(self.root/'cache'),'completed_only':True}
            if provider=='openai':self.cfg.update(model='gpt-transcribe',key_file=str(self.root/'key'))
            else:self.cfg.update(models=['gpt-live-transcribe'],streaming_cache_root=str(self.root/'streaming'))
            self.write_config()
            with self.assertRaisesRegex(asr.RenderError,'retirement-policy-is-only'):asr.config(self.binding)
        self.assertEqual(self.calls(),0)

    def test_completed_only_reader_never_probes_or_calls_provider(self):
        with self.assertRaises(asr.RenderError):
            asr.process(self.source,self.binding,completed_only=True)
        self.assertEqual(self.calls(),0)
        self.run_asr()
        with patch.object(asr,'probe_duration',side_effect=AssertionError('Reader prepared audio')):
            self.assertEqual(asr.process(self.source,self.binding,completed_only=True)['text'],'Final words')
        self.assertEqual(self.calls(),1)

    def test_uncertain_helper_is_never_automatically_retried(self):
        self.source.write_bytes(b'failed operation')
        for _ in range(2):
            with self.assertRaises(asr.RenderError):self.run_asr()
        self.assertEqual(self.calls(),1)
        states=[json.loads(p.read_text()) for p in (self.root/'cache').glob('*/state.json')]
        self.assertEqual(states[0]['phase'],'unconfirmed')

    def test_the_person_can_ask_an_uncertain_helper_again(self):
        self.source.write_bytes(b'failed operation')
        for calls in (1,2):
            with self.assertRaises(asr.RenderError):asr.process(self.source,self.binding,new_attempt=calls==2)
            self.assertEqual(self.calls(),calls)
        with self.assertRaises(asr.RenderError):self.run_asr()
        with self.assertRaises(asr.RenderError):asr.process(self.source,self.binding,completed_only=True,new_attempt=True)
        self.assertEqual(self.calls(),2)

    def test_protected_reservation_blocks_new_audio_before_helper(self):
        self.cfg['max_cache_bytes']=asr.MAX_JOB;self.write_config()
        self.source.write_bytes(b'failed operation')
        with self.assertRaises(asr.RenderError):self.run_asr()
        self.source.write_bytes(b'another original')
        with self.assertRaisesRegex(asr.RenderError,'capacity'):self.run_asr()
        self.assertEqual(self.calls(),1)
    def test_finished_unknown_helper_outcome_counts_only_retained_bytes(self):
        # A helper whose process ended with an unknown outcome writes nothing
        # more; four such jobs once held the whole budget for six weeks.
        self.cfg['max_cache_bytes']=asr.MAX_JOB+1024*1024;self.write_config()
        self.source.write_bytes(b'failed operation')
        with self.assertRaisesRegex(asr.RenderError,'asr-unconfirmed'):self.run_asr()
        self.source.write_bytes(b'another original')
        self.assertEqual(self.run_asr()['text'],'Final words')
        self.source.write_bytes(b'failed operation')
        with self.assertRaisesRegex(asr.RenderError,'retained-asr-outcome'):self.run_asr()
        self.assertEqual(self.calls(),2)
    def test_running_helper_job_keeps_its_full_reservation(self):
        self.cfg['max_cache_bytes']=asr.MAX_JOB+1024*1024;self.write_config()
        root=self.root/'cache';root.mkdir(mode=0o700)
        running=root/('a'*64);running.mkdir(mode=0o700)
        (running/'state.json').write_text(json.dumps({'phase':'intent'}))
        job=root/('f'*64);job.mkdir(mode=0o700)
        with asr.lock(running/'.lock'):
            with self.assertRaisesRegex(asr.RenderError,'capacity'):
                asr.reserve(root,job,{'phase':'intent'},self.cfg['max_cache_bytes'])
        asr.reserve(root,job,{'phase':'intent'},self.cfg['max_cache_bytes'])
        self.assertEqual(json.loads((job/'state.json').read_text()),{'phase':'intent'})
    def test_old_idle_unknown_outcome_retires_preparation_without_replay(self):
        root=self.root/'cache';root.mkdir(mode=0o700)
        def unknown(name,age):
            old=root/(name*64);media=old/'preparation'/'source'/'chunks'
            media.mkdir(mode=0o700,parents=True)
            (media/'00000.wav').write_bytes(b'\0'*4096)
            (old/'route.json').write_text('{}');(old/'.lock').write_bytes(b'')
            state=old/'state.json';state.write_text(json.dumps({'phase':'unconfirmed'}))
            stamp=state.stat().st_mtime-age;os.utime(state,(stamp,stamp))
            return old
        stale=unknown('a',asr.UNKNOWN_OUTCOME_MAX_AGE+60)
        recent=unknown('b',60)
        job=root/('f'*64);job.mkdir(mode=0o700)
        asr.reserve(root,job,{'phase':'intent'},asr.DEFAULT_BUDGET)
        self.assertFalse((stale/'preparation').exists())
        self.assertEqual(json.loads((stale/'state.json').read_text()),{'phase':'unconfirmed'})
        self.assertTrue((stale/'route.json').exists())
        self.assertTrue((recent/'preparation'/'source'/'chunks'/'00000.wav').exists())
    def test_unknown_outcome_expiry_refuses_links_in_preparation(self):
        root=self.root/'cache';root.mkdir(mode=0o700)
        old=root/('a'*64);(old/'preparation').mkdir(mode=0o700,parents=True)
        outside=self.root/'outside.wav';outside.write_bytes(b'keep')
        (old/'preparation'/'link').symlink_to(outside)
        state=old/'state.json';state.write_text(json.dumps({'phase':'unconfirmed'}))
        stamp=state.stat().st_mtime-asr.UNKNOWN_OUTCOME_MAX_AGE-60;os.utime(state,(stamp,stamp))
        job=root/('f'*64);job.mkdir(mode=0o700)
        with self.assertRaisesRegex(asr.RenderError,'unsafe-asr-cache-artifact'):
            asr.reserve(root,job,{'phase':'intent'},asr.DEFAULT_BUDGET)
        self.assertEqual(outside.read_bytes(),b'keep')
        self.assertFalse((job/'state.json').exists())
    def test_history_accounting_is_read_only_and_new_intent_remains_durable(self):
        root=self.root/'cache';root.mkdir(mode=0o700)
        for n in range(40):
            old=root/f'{n:064x}';old.mkdir(mode=0o700)
            (old/'state.json').write_text(json.dumps({'phase':'completed'}))
            (old/'draft.json').write_text('retained transcript')
        job=root/('f'*64);job.mkdir(mode=0o700)
        synced=[];fsync=os.fsync
        def record(fd):
            info=os.fstat(fd)
            if stat.S_ISDIR(info.st_mode):synced.append((info.st_dev,info.st_ino))
            return fsync(fd)
        before={p:p.read_bytes() for p in root.glob('*/draft.json')}
        with patch.object(os,'fsync',side_effect=record):
            asr.reserve(root,job,{'phase':'intent'},asr.DEFAULT_BUDGET)
        self.assertEqual(json.loads((job/'state.json').read_text()),{'phase':'intent'})
        info=job.stat()
        self.assertEqual(synced,[(info.st_dev,info.st_ino)],'Only the new intent directory needs a durability barrier')
        self.assertEqual({p:p.read_bytes() for p in before},before)

    def test_accounting_rejects_symlink_or_nonprivate_history_before_reserving(self):
        root=self.root/'cache';root.mkdir(mode=0o700)
        job=root/('f'*64);job.mkdir(mode=0o700)
        old=root/('a'*64);old.symlink_to(self.root,target_is_directory=True)
        with self.assertRaisesRegex(asr.RenderError,'unsafe-asr-cache-directory'):
            asr.reserve(root,job,{'phase':'intent'},asr.DEFAULT_BUDGET)
        self.assertFalse((job/'state.json').exists())
        old.unlink();old.mkdir(mode=0o755);old.chmod(0o755)
        with self.assertRaisesRegex(asr.RenderError,'unsafe-asr-cache-directory'):
            asr.reserve(root,job,{'phase':'intent'},asr.DEFAULT_BUDGET)
        self.assertFalse((job/'state.json').exists())
    def test_changed_derivative_is_protected_and_text_still_available(self):
        with patch.object(asr,'retire_preparation',side_effect=OSError('defer')):self.run_asr()
        media=next((self.root/'cache').rglob('source.media'));media.write_bytes(b'changed')
        self.assertEqual(self.run_asr()['text'],'Final words')
        self.assertTrue(media.exists());self.assertEqual(self.calls(),1)
    def test_corrupt_completed_result_cannot_become_replay(self):
        self.run_asr();state=next((self.root/'cache').glob('*/state.json'))
        value=json.loads(state.read_text());value['result']['text']='changed';state.write_text(json.dumps(value))
        with self.assertRaises(asr.RenderError):self.run_asr()
        self.assertEqual(self.calls(),1)
    def test_cli_completes_and_reopens_with_only_final_text_stdout(self):
        probe=self.root/'ffprobe';probe.write_text('#!'+sys.executable+'\nprint('+repr(json.dumps({'format':{'duration':'1.0'}}))+')\n');probe.chmod(0o700)
        environment={**os.environ,'PATH':str(self.root)+os.pathsep+os.environ['PATH']}
        command=[sys.executable,str(ROOT/'scripts/interaction_asr.py'),'--binding',str(self.binding),str(self.source)]
        for _ in range(2):
            outcome=subprocess.run(command,capture_output=True,text=True,check=True,env=environment)
            self.assertEqual(json.loads(outcome.stdout),{'text':'Final words','final':True})
        self.assertEqual(self.calls(),1)
    def test_real_long_compressed_source_refused_before_helper_preparation(self):
        self.probe.stop()
        self.source=self.root/'long.flac'
        subprocess.run(['ffmpeg','-v','error','-f','lavfi','-i','anullsrc=r=16000:cl=mono',
            '-t','121','-c:a','flac',str(self.source)],check=True)
        self.assertLess(self.source.stat().st_size,asr.MAX_SOURCE)
        with self.assertRaisesRegex(asr.RenderError,'duration'):self.run_asr()
        self.assertEqual(self.calls(),0)
        self.assertFalse(list((self.root/'cache').rglob('*.wav')))
        self.assertFalse(list((self.root/'cache').glob('*/state.json')))

    def test_stream_and_container_duration_disagreement_cannot_expand_preparation(self):
        self.probe.stop()
        for stream,container in ((121,1),(1,121),(float('nan'),1)):
            metadata={'streams':[{'duration':str(stream)}],'format':{'duration':str(container)}}
            with patch.object(asr.subprocess,'check_output',return_value=json.dumps(metadata).encode()):
                with self.assertRaisesRegex(asr.RenderError,'duration'):self.run_asr()
        self.assertEqual(self.calls(),0)
        self.assertFalse(list((self.root/'cache').glob('*/state.json')))

    def streaming_webm(self, seconds):
        self.source=self.root/'browser.webm'
        audio=subprocess.check_output(['ffmpeg','-v','error','-f','lavfi','-i',
            'sine=frequency=440:sample_rate=16000','-t',str(seconds),'-c:a','libopus',
            '-live','1','-f','webm','pipe:1'])
        self.source.write_bytes(audio)

    def test_browser_stream_without_duration_is_finalized_and_media_retired(self):
        self.probe.stop();self.streaming_webm(1)
        before=self.source.read_bytes()
        duration,pcm=asr.probe_duration(self.source)
        self.assertGreater(duration,.9);self.assertIsNotNone(pcm)
        self.assertEqual(self.run_asr(),{'text':'Final words','final':True})
        state=json.loads(next((self.root/'cache').glob('*/state.json')).read_text())
        self.assertIn('prepared_source_sha256',state)
        self.assertEqual(self.source.read_bytes(),before)
        self.assertFalse(list((self.root/'cache').rglob('*.wav')))
        self.assertFalse(list((self.root/'cache').rglob('source.media')))
        self.assertEqual(self.run_asr()['text'],'Final words');self.assertEqual(self.calls(),1)

    def test_overlong_stream_without_duration_refused_before_helper(self):
        self.probe.stop();self.streaming_webm(121)
        with self.assertRaisesRegex(asr.RenderError,'duration'):self.run_asr()
        self.assertEqual(self.calls(),0)
        self.assertFalse(list((self.root/'cache').glob('*/state.json')))

    def test_nonprivate_source_refused_before_helper(self):
        self.source.chmod(0o644)
        with self.assertRaises(asr.RenderError):self.run_asr()
        self.assertEqual(self.calls(),0)

class OpenAIOriginal(unittest.TestCase):
    tearDown=Retention.tearDown
    write_config=Retention.write_config
    run_asr=Retention.run_asr
    def setUp(self):
        Retention.setUp(self)
        self.cfg={'schema':'telecodex.interaction-asr/v1','provider':'openai',
                  'model':'gpt-transcribe','key_file':str(self.root/'key'),
                  'cache_root':str(self.root/'cache')}
        self.write_config()

    def test_explicit_route_once_cached_recovery_without_other_vendors(self):
        from unittest.mock import Mock
        recognizer=Mock();recognizer.transcribe.return_value='Dale, Compai.'
        with patch.object(asr,'openai_recognizer',return_value=recognizer), \
             patch.object(asr,'probe_duration',return_value=(1,b'\1\0'*16000)), \
             patch.object(asr.importlib.util,'spec_from_file_location',side_effect=AssertionError('No legacy provider')):
            before=self.source.read_bytes()
            self.assertEqual(self.run_asr()['text'],'Dale, Compai.')
            self.assertEqual(asr.process(self.source,self.binding,completed_only=True)['text'],'Dale, Compai.')
            self.assertEqual(self.run_asr()['text'],'Dale, Compai.')
            self.assertEqual(recognizer.transcribe.call_count,1)
            self.assertEqual(self.source.read_bytes(),before)
            self.assertFalse(list((self.root/'cache').rglob('*.wav')))

    def test_unknown_call_is_not_replayed_and_completed_only_never_calls(self):
        from unittest.mock import Mock
        recognizer=Mock();recognizer.transcribe.side_effect=OSError('Lost response')
        with patch.object(asr,'openai_recognizer',return_value=recognizer), \
             patch.object(asr,'probe_duration',return_value=(1,b'\1\0'*16000)):
            with self.assertRaisesRegex(asr.RenderError,'no-completed'):asr.process(self.source,self.binding,completed_only=True)
            self.assertEqual(recognizer.transcribe.call_count,0)
            with self.assertRaisesRegex(asr.RenderError,'asr-unconfirmed'):self.run_asr()
            with self.assertRaisesRegex(asr.RenderError,'retained-asr-outcome'):self.run_asr()
            self.assertEqual(recognizer.transcribe.call_count,1)

    def test_a_result_of_the_installed_release_is_found_under_its_own_job(self):
        # Exactly what gateway-2026.12.25.1 wrote: its script's digest is in the
        # identity, which names the job directory and its lock.
        installed='e4a58a7db96fd71349ea3ad92bfa4bbf0f3768c4809e6711f66a604d5065a5f4'
        identity={'schema':'telecodex.interaction-asr-result/v1','source_sha256':asr.digest(self.source.read_bytes()),
                  'route_sha256':asr.digest(self.binding.read_bytes()),'helper_sha256':installed}
        result={'text':'Words of before'}
        job=self.root/'cache'/asr.digest(asr.canonical(identity));job.mkdir(mode=0o700,parents=True)
        (job/'state.json').write_bytes(asr.canonical({**identity,'phase':'completed','preparation_kind':'openai',
            'result':result,'result_sha256':asr.digest(asr.canonical(result))}))
        with patch.object(asr,'openai_recognizer',side_effect=AssertionError('No second call')):
            for mode in ({'completed_only':True},{'new_attempt':True},{}):
                self.assertEqual(asr.process(self.source,self.binding,**mode)['text'],'Words of before')
        # A job of any other script is not this clip's result.
        shutil.rmtree(job);other={**identity,'helper_sha256':'a'*64}
        job=self.root/'cache'/asr.digest(asr.canonical(other));job.mkdir(mode=0o700)
        (job/'state.json').write_bytes(asr.canonical({**other,'phase':'completed','preparation_kind':'openai',
            'result':result,'result_sha256':asr.digest(asr.canonical(result))}))
        with self.assertRaisesRegex(asr.RenderError,'no-completed'):
            asr.process(self.source,self.binding,completed_only=True)

    def test_the_person_can_ask_an_unknown_call_again_and_its_text_is_kept(self):
        from unittest.mock import Mock
        recognizer=Mock();recognizer.transcribe.side_effect=[OSError('Lost response'),'Its words']
        with patch.object(asr,'openai_recognizer',return_value=recognizer), \
             patch.object(asr,'probe_duration',return_value=(1,b'\1\0'*16000)):
            with self.assertRaisesRegex(asr.RenderError,'asr-unconfirmed'):self.run_asr()
            with self.assertRaisesRegex(asr.RenderError,'retained-asr-outcome'):
                asr.process(self.source,self.binding,completed_only=True,new_attempt=True)
            for _ in range(2):
                self.assertEqual(asr.process(self.source,self.binding,new_attempt=True)['text'],'Its words')
            self.assertEqual(self.run_asr()['text'],'Its words')
        self.assertEqual(recognizer.transcribe.call_count,2)

    def test_a_failed_call_names_a_fixed_class_and_nothing_else(self):
        from unittest.mock import Mock
        # As dashboard's recognizer and its HTTP library name them; neither is
        # a dependency of this adapter's own tests.
        class Unavailable(Exception):
            def __init__(self,status=None):self.status=status;super().__init__('private')
        class TransportError(Exception):pass
        class TimeoutException(TransportError):pass
        def lost(error):
            try:
                try:raise error
                except TransportError:raise Unavailable() from None
            except Unavailable as raised:return raised
        for error,cause in ((Unavailable(429),'quota'),(Unavailable(400),'refusal'),
                (Unavailable(503),'other'),(lost(TimeoutException('private')),'timeout'),
                (lost(TransportError('private')),'network'),(OSError('private'),'other')):
            recognizer=Mock();recognizer.transcribe.side_effect=error
            output=io.StringIO()
            with patch.object(asr,'openai_recognizer',return_value=recognizer), \
                 patch.object(asr,'probe_duration',return_value=(1,b'\1\0'*16000)), \
                 patch.object(sys,'argv',['asr','--binding',str(self.binding),str(self.source)]), \
                 patch.dict(os.environ,{asr.NEW_ATTEMPT:'1'}),patch('sys.stdout',output):
                self.assertEqual(asr.main(),1)
            self.assertEqual(json.loads(output.getvalue()),{'ok':False,'error':'interaction-asr-unavailable',
                'cause':cause,'provider_called':True,'automatic_retry':False})

    def answer(self,*python,path=None):
        # The real command, in an interpreter and an environment of its own.
        environment={k:v for k,v in os.environ.items() if k!='PYTHONPATH'}
        if path is not None:environment['PATH']=path
        done=subprocess.run([sys.executable,'-B',*python,str(ROOT/'scripts/interaction_asr.py'),'--binding',str(self.binding),
            str(self.source)],capture_output=True,text=True,env=environment,timeout=60)
        return done.returncode,json.loads(done.stdout)

    def test_a_command_that_cannot_begin_says_so_and_that_nobody_was_called(self):
        (self.root/'key').write_text('sk-'+'synthetic'*3)
        cannot=(1,{'ok':False,'error':'interaction-asr-unavailable','cause':'not_started',
            'provider_called':False,'automatic_retry':False})
        self.assertEqual(self.answer('-S'),cannot,'an interpreter without the modules')
        self.assertFalse(list((self.root/'cache').glob('*/state.json')),'nothing is left that would hold the next try')
        written=self.binding.read_text();self.binding.write_text('{')
        self.assertEqual(self.answer(),cannot,'a binding that cannot be read')
        self.binding.write_text(written)
        from unittest.mock import Mock
        for error in (FileNotFoundError('ffprobe'),PermissionError('ffprobe')):
            with patch.object(asr,'openai_recognizer',return_value=Mock()),patch.object(asr,'gemini_recognizer',return_value=Mock()), \
                 patch.object(asr.subprocess,'check_output',side_effect=error):
                self.probe.stop()
                try:
                    with self.assertRaises(asr.CannotBegin):self.run_asr()
                finally:self.probe.start()
            self.assertFalse(asr.provider_called,'a program that is not there')

    def test_an_earlier_unknown_call_or_one_that_runs_is_never_told_as_no_call(self):
        from unittest.mock import Mock
        recognizer=Mock();recognizer.transcribe.side_effect=OSError('Lost response')
        with patch.object(asr,'openai_recognizer',return_value=recognizer),patch.object(asr,'gemini_recognizer',return_value=recognizer), \
             patch.object(asr,'probe_duration',return_value=(1,b'\1\0'*16000)):
            for _ in range(2):
                with self.assertRaises(asr.RenderError):self.run_asr()
                self.assertTrue(asr.provider_called)
            with asr.lock(next((self.root/'cache').glob('*/state.json')).parent/'.lock'):
                with self.assertRaisesRegex(asr.RenderError,'render-in-progress'):self.run_asr()
            self.assertTrue(asr.provider_called)
            # Its outcome cannot even be written: still a call.
            write=asr.atomic
            def full(path,data):
                if json.loads(data).get('phase')=='unconfirmed':raise OSError('full')
                write(path,data)
            self.source.write_bytes(b'another original')
            with patch.object(asr,'atomic',side_effect=full),self.assertRaises(OSError):self.run_asr()
            self.assertTrue(asr.provider_called)

    def test_uncertain_openai_calls_do_not_exhaust_the_cache_for_later_originals(self):
        # An unknown OpenAI outcome stays retained and never replayed, but it
        # holds no media: it must not reserve a full job. Three such calls
        # under the default budget once refused every later voice original.
        from unittest.mock import Mock
        recognizer=Mock();recognizer.transcribe.side_effect=OSError('Lost response')
        with patch.object(asr,'openai_recognizer',return_value=recognizer), \
             patch.object(asr,'probe_duration',return_value=(1,b'\1\0'*16000)):
            for n in range(4):
                self.source.write_bytes(b'uncertain original %d'%n)
                with self.assertRaisesRegex(asr.RenderError,'asr-unconfirmed'):self.run_asr()
        self.assertEqual(recognizer.transcribe.call_count,4)
        recognizer=Mock();recognizer.transcribe.return_value='Later words'
        with patch.object(asr,'openai_recognizer',return_value=recognizer), \
             patch.object(asr,'probe_duration',return_value=(1,b'\1\0'*16000)):
            self.source.write_bytes(b'later original')
            self.assertEqual(self.run_asr()['text'],'Later words')
            # Each uncertain call is still retained without automatic replay.
            self.source.write_bytes(b'uncertain original 0')
            with self.assertRaisesRegex(asr.RenderError,'retained-asr-outcome'):self.run_asr()
        self.assertEqual(recognizer.transcribe.call_count,1)

    def test_explicit_route_cannot_select_legacy_previews_or_helper(self):
        self.cfg['streaming_cache_root']=str(self.root/'legacy');self.write_config()
        with self.assertRaisesRegex(asr.RenderError,'no-fallback'):self.run_asr()

class GeminiOriginal(OpenAIOriginal):
    """The same owner path; only the binding differs."""
    test_a_result_of_the_installed_release_is_found_under_its_own_job=None
    def setUp(self):
        super().setUp()
        self.cfg.update(provider='gemini',model='gemini-transcribe-1',languages=['es','es-419'])
        self.write_config()
        self.enterContext(patch.object(asr,'gemini_recognizer',lambda *a:asr.openai_recognizer(*a)))

    def test_a_binding_replaced_while_it_is_read_never_lends_its_identity(self):
        from unittest.mock import Mock
        gemini=self.binding.read_bytes();openai={**self.cfg,'provider':'openai','model':'gpt-transcribe'}
        self.binding.write_text(json.dumps(openai));before=self.binding.read_bytes()
        recognizer=Mock();recognizer.transcribe.return_value='Palabras de OpenAI.';read=asr.config
        def swap(*args):
            value=read(*args);self.binding.write_bytes(gemini);return value
        with patch.object(asr,'openai_recognizer',return_value=recognizer),patch.object(asr,'config',swap), \
             patch.object(asr,'probe_duration',return_value=(1,b'\1\0'*16000)),self.assertRaises(asr.RenderError):self.run_asr()
        states=[json.loads(p.read_text()) for p in (self.root/'cache').glob('*/state.json')]
        self.assertEqual([(s['route_sha256'],s['phase']) for s in states],[(asr.digest(before),'unconfirmed')])

    def test_a_binding_names_its_own_model_and_bounded_languages(self):
        for change in ({'model':'gpt-transcribe'},{'provider':'openai'},{'languages':'es'},{'languages':['spanish language']},{'languages':['es']*9}):
            with self.subTest(change=change):
                good=dict(self.cfg);self.cfg={**good,**change};self.write_config()
                with self.assertRaises(asr.RenderError):asr.config(self.binding)
                self.cfg=good


if __name__=='__main__':unittest.main()
