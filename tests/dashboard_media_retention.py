"""Scoped original-audio producer: real bytes, cancellation, caps and cleanup."""
import asyncio
from contextlib import closing
from datetime import datetime, timedelta, timezone
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import sys
import tempfile
import threading
import time
import uuid
import unittest
from unittest.mock import AsyncMock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from dashboard.media_retention import MediaRetention, RetentionUnavailable
from dashboard.provider import Provider, VoiceStorageFull
from dashboard.speech import Speech
from scripts import speech_render
import speech_render as fixture

NATIVE = '11111111-1111-4111-8111-111111111111'

class Originals(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name)
        self.config = {'directory':str(self.root/'handoff'), 'human_id':100,
            'chat_id':100,'topic_id':1,'native_thread':NATIVE,'max_bytes':256*1024*1024,'since':'2026-01-01T00:00:00+00:00'}
        self.retention = MediaRetention(self.config)
        self.source = {'entry_binding':[100,{'chat_id':100,'thread_id':1},2,NATIVE], 'id':'original','offset':0,'revision':'a'*64,'kind':'integrator_final','text':'Synthetic original.'}
    def tearDown(self):self.temp.cleanup()
    def receipts(self):return [json.loads(p.read_bytes()) for p in self.retention.root.glob('*.json')]
    def test_scope_checks_each_actor_entry_and_native(self):
        for binding in ([101,self.source['entry_binding'][1],2,NATIVE],
                        [100,{'chat_id':100,'thread_id':9},2,NATIVE],
                        [100,self.source['entry_binding'][1],2,'other-native'],[],None):
            self.assertIsNone(self.retention.begin({**self.source,'entry_binding':binding},'human','audio/wav',10))
        self.assertEqual(list(self.retention.root.iterdir()),[])
    def test_content_address_receipt_and_restart_retry_at_cap(self):
        data=b'original audio';receipt=self.retention.retain(self.source,'human','audio/wav',data)
        self.assertEqual((self.retention.root/receipt['audio_sha256']).read_bytes(),data)
        self.assertFalse(receipt['reconstruction']);self.assertEqual(receipt['playback'],'not_observed')
        other=MediaRetention(self.config);other.config['max_bytes']=1
        self.assertEqual(other.retain(self.source,'human','audio/wav',data),receipt)
        with self.assertRaises(RetentionUnavailable):other.begin(self.source,'assistant','audio/mpeg',100)
        self.assertEqual((other.root/receipt['audio_sha256']).read_bytes(),data)
    def test_reservation_bounds_concurrent_and_uncertain_growth(self):
        self.retention.config['max_bytes']=65536
        one=self.retention.begin(self.source,'assistant','audio/mpeg',20000)
        one.append(b'actual emitted bytes')
        with self.assertRaises(RetentionUnavailable):self.retention.begin(self.source,'assistant','audio/mpeg',20000)
        receipt=one.finish(complete=False)
        self.assertFalse(receipt['complete']);self.assertEqual(len(self.receipts()),1)
        self.assertEqual((self.retention.root/receipt['audio_sha256']).read_bytes(),b'actual emitted bytes')
        with self.assertRaises(RetentionUnavailable):one.append(b'x')
    def test_human_cleanup_retains_original_before_unlink(self):
        p=object.__new__(Provider);p.receiver={'db_path':str(self.root/'db')};p.media_retention=self.retention
        directory=self.root/'db.voice';directory.mkdir(mode=0o700)
        ident='22222222-2222-4222-8222-222222222222';data=b'owned human clip'
        path=directory/ident;path.write_bytes(data);path.chmod(0o600);digest=hashlib.sha256(data).hexdigest()
        value={**self.source,'id':ident,'text':'Original transcript','voice':{'mime':'audio/wav','audio_sha256':digest,
            'transcription':{'audio_sha256':digest,'capture_id':ident,'committed_at':'2026-10-29T00:00:00+00:00'}}}
        def stored():
            with closing(sqlite3.connect(self.root/'db')) as db:
                db.executescript('DROP TABLE IF EXISTS conversation_inputs;CREATE TABLE conversation_inputs(id TEXT,phase TEXT,doc TEXT)')
                db.execute('INSERT INTO conversation_inputs VALUES(?,?,?)',(ident,'accepted',json.dumps(value)));db.commit()
        stored()
        self.assertTrue(p.retire_voice_capture(value));self.assertFalse(path.exists())
        self.assertEqual((self.retention.root/digest).read_bytes(),data)
        # At capacity a newly committed original remains in the source location.
        path.write_bytes(data+b'new');path.chmod(0o600);digest=hashlib.sha256(path.read_bytes()).hexdigest()
        value['voice']['audio_sha256']=value['voice']['transcription']['audio_sha256']=digest
        self.retention.config['max_bytes']=1;stored()
        self.assertFalse(p.retire_voice_capture(value));self.assertTrue(path.exists())
    def held_clips(self, count, **over):
        """Held clips as Gateway keeps them, and a list answer that has no text (#2065)."""
        p=object.__new__(Provider);p.human=100;p.media_retention=self.retention
        p.receiver={'db_path':str(self.root/'db')}
        directory=self.root/'db.voice';directory.mkdir(mode=0o700)
        human,entry,session,native=self.source['entry_binding'];clips=[]
        with closing(sqlite3.connect(self.root/'db')) as db:
            db.execute('CREATE TABLE conversation_inputs(id TEXT,human_id INTEGER,phase TEXT,doc TEXT)')
            for n in range(count):
                ident=str(uuid.uuid4());data=b'clip %d'%n;digest=hashlib.sha256(data).hexdigest()
                path=directory/ident;path.write_bytes(data);path.chmod(0o600);os.utime(path,(1000+n,1000+n));clips.append(path)
                doc={'human':human,'entry':entry,'session':session,'native':native,'text':'Words',
                    'voice':{'mime':'audio/wav','audio_sha256':digest,'preserve_original':True,'transcription':
                        {'audio_sha256':digest,'capture_id':ident,'committed_at':'2026-10-29T00:00:00+00:00'}},**over}
                db.execute('INSERT INTO conversation_inputs VALUES(?,100,?,?)',(ident,'accepted',json.dumps(doc)))
            db.commit()
        def listed():
            with patch.object(p,'presentation',return_value={'items':[]}),patch.object(p,'input_instructions'):
                p.conversation_inputs()
            return [c.exists() for c in clips]
        return p,clips,listed
    def test_a_list_hands_over_and_retires_every_held_clip(self):
        p,clips,listed=self.held_clips(12)
        selected=p.media_retention;p.media_retention=None
        self.assertTrue(all(listed()))  # Without its archive a hold stays.
        p.media_retention=selected;selected.config['native_thread']='another'
        self.assertTrue(all(listed()))
        selected.config['native_thread']=NATIVE;selected.config['max_bytes']=1
        self.assertTrue(all(listed()))  # The archive takes nothing.
        selected.config['max_bytes']=256*1024*1024
        # One was handed over before and its cleanup missed.
        data=clips[3].read_bytes()
        selected.retain({'id':clips[3].name,'entry_binding':self.source['entry_binding']},'human','audio/wav',data)
        self.assertFalse(any(listed()))
        self.assertEqual(len(self.receipts()),12)
        self.assertEqual((self.retention.root/hashlib.sha256(data).hexdigest()).read_bytes(),data)
    def test_a_full_archive_keeps_back_only_the_clips_that_need_its_space(self):
        p,clips,listed=self.held_clips(128);store=clips[0].parent
        # The two that need none are the last of the walk, after many refusals.
        *_,handed,ordinary=store.iterdir()
        self.retention.retain({'id':handed.name,'entry_binding':self.source['entry_binding']},'human','audio/wav',handed.read_bytes())
        self.retention.config['max_bytes']=33000
        with closing(sqlite3.connect(self.root/'db')) as db:
            db.execute("UPDATE conversation_inputs SET doc=json_set(json_remove(doc,'$.voice.preserve_original'),'$.native','another') WHERE id=?",(ordinary.name,))
            db.commit()
        data=b'new recording';upload=lambda:Provider.retain_voice_capture(store,'new',data,hashlib.sha256(data).hexdigest())
        with self.assertRaises(VoiceStorageFull):upload()
        listed()
        self.assertEqual({c for c in clips if not c.exists()},{handed,ordinary})
        upload();self.assertEqual((store/'new').read_bytes(),data)
    def test_a_list_keeps_a_clip_without_committed_words(self):
        p,clips,listed=self.held_clips(2,text='')
        self.assertTrue(all(listed()))
        self.assertEqual(self.receipts(),[])
    def test_the_last_look_at_a_clip_is_under_the_lock_of_the_store(self):
        p,(clip,),listed=self.held_clips(1);data=clip.read_bytes();lock=clip.parent/'admission.lock'
        with speech_render.lock(lock):self.assertTrue(all(listed()))  # Busy: the next list does it.
        hand_over=self.retention.retain
        def changed(change):
            def retain(*args):
                receipt=hand_over(*args);change(receipt);return receipt
            with patch.object(self.retention,'retain',retain):return listed()
        def row(change):
            with closing(sqlite3.connect(self.root/'db')) as db:
                db.execute(f'UPDATE conversation_inputs SET doc={change}');db.commit()
        with closing(sqlite3.connect(self.root/'db')) as db:doc,=db.execute('SELECT doc FROM conversation_inputs').fetchone()
        self.assertTrue(all(changed(lambda _:row("json_remove(doc,'$.voice.transcription')"))),'its proof went')
        row("'"+doc+"'")
        self.assertTrue(all(changed(lambda r:(self.retention.root/(r['receipt']+'.json')).unlink())),'its receipt went')
        def another(_):
            new=clip.with_name('new');new.write_bytes(data);new.chmod(0o600);new.replace(clip)
        self.assertTrue(all(changed(another)),'it is another file')
        p.media_retention=None
        value={**json.loads(doc),'id':clip.name,'phase':'accepted'};value['voice'].pop('preserve_original')
        self.assertFalse(p.retire_voice_capture(value),'it is held since');self.assertTrue(clip.exists())
        p.media_retention=self.retention
        self.assertFalse(any(listed()))
    def test_a_cleanup_does_not_refuse_an_upload(self):
        p,(clip,),_=self.held_clips(1);data=b'new recording';holding=threading.Event()
        def cleanup():
            with speech_render.lock(clip.parent/'admission.lock'):holding.set();time.sleep(.05)
        thread=threading.Thread(target=cleanup);thread.start();holding.wait()
        Provider.retain_voice_capture(clip.parent,'new',data,hashlib.sha256(data).hexdigest());thread.join()
        self.assertEqual((clip.parent/'new').read_bytes(),data)
    def test_a_list_in_the_middle_of_a_publication_deletes_nothing(self):
        p,clips,listed=self.held_clips(3);data=b'new recording';link=os.link;seen=[]
        def published(*args,**kwargs):link(*args,**kwargs);seen.append(listed())
        with patch('dashboard.provider.os.link',published):
            Provider.retain_voice_capture(clips[0].parent,'new',data,hashlib.sha256(data).hexdigest())
        self.assertTrue(all(seen[0]));self.assertEqual((clips[0].parent/'new').read_bytes(),data)
        self.assertFalse(any(listed()));self.assertTrue((clips[0].parent/'new').exists())
    def test_corrupt_or_symlink_destination_preserves_capture(self):
        data=b'original';receipt=self.retention.retain(self.source,'human','audio/wav',data)
        path=self.retention.root/receipt['audio_sha256'];path.unlink();path.symlink_to(self.root/'unrelated')
        with self.assertRaises((RetentionUnavailable,OSError,ValueError)):
            self.retention.retain(self.source,'human','audio/wav',data)
    def test_ordinary_speech_reserves_before_renderer_and_protects_original(self):
        f=fixture.Render();f.setUp()
        try:
            speech=Speech({'binding':str(f.binding)});speech.media_retention=self.retention
            data=asyncio.run(speech.render(self.source))[0]
            self.assertEqual(len(f.calls),1)
            self.assertEqual(self.receipts()[0]['speaker'],'assistant')
            self.assertEqual((self.retention.root/hashlib.sha256(data).hexdigest()).read_bytes(),data)
            gate=AsyncMock()
            cached,receipt=asyncio.run(speech.render(self.source,before_synthesis=gate))
            self.assertEqual(cached,data)
            self.assertTrue(receipt['cache_hit'])
            self.assertEqual(len(f.calls),1)
            gate.assert_awaited_once()
            self.assertEqual((self.retention.root/hashlib.sha256(cached).hexdigest()).read_bytes(),cached)
            self.retention.config['max_bytes']=1
            with patch.object(speech,'_render',new=AsyncMock()) as render:
                with self.assertRaises(RetentionUnavailable):asyncio.run(speech.render(self.source))
                self.assertEqual(render.await_count,0)
        finally:f.tearDown()
    def test_denied_cached_speech_does_not_create_a_protected_original(self):
        f=fixture.Render();f.setUp()
        try:
            speech=Speech({'binding':str(f.binding)})
            asyncio.run(speech.render(self.source))
            speech.media_retention=self.retention
            for since in (self.retention.since, datetime.now(timezone.utc)+timedelta(days=1)):
                self.retention.since=since
                gate=AsyncMock(side_effect=PermissionError)
                with self.assertRaises(PermissionError):
                    asyncio.run(speech.render(self.source,before_synthesis=gate))
                gate.assert_awaited_once()
                self.assertEqual(list(self.retention.root.iterdir()),[])
            self.assertEqual(len(f.calls),1)
        finally:f.tearDown()

    def test_cancelled_cache_reader_retains_its_slot_until_disk_work_stops(self):
        f=fixture.Render();f.setUp()
        entered=threading.Event()
        release=threading.Event()
        gate=AsyncMock()
        def held_cache(*args):
            entered.set()
            if not release.wait(3):
                raise AssertionError('Cache reader was not released')
            return None
        async def cancel_read():
            speech=Speech({'binding':str(f.binding)})
            speech.capacity=asyncio.Semaphore(1)
            task=asyncio.create_task(speech.render(self.source,before_synthesis=gate))
            self.assertTrue(await asyncio.to_thread(entered.wait,1))
            task.cancel()
            await asyncio.sleep(0)
            try:
                self.assertTrue(speech.capacity.locked())
                self.assertFalse(task.done())
            finally:
                release.set()
            with self.assertRaises(asyncio.CancelledError):
                await task
            self.assertFalse(speech.capacity.locked())
        try:
            with patch.object(speech_render,'read_completed_wav',side_effect=held_cache):
                asyncio.run(cancel_read())
            gate.assert_not_awaited()
            self.assertEqual(f.calls,[])
        finally:
            release.set()
            f.tearDown()

    def test_cancel_after_wav_generated_preserves_same_cached_original(self):
        f=fixture.Render();f.setUp()
        try:
            speech=Speech({'binding':str(f.binding)});speech.media_retention=self.retention
            from dashboard.speech import speech_request
            payload=speech_request(self.source,f.config['language'])
            speech_render.render(f.binding,payload)
            with patch.object(speech,'_render',new=AsyncMock(side_effect=asyncio.CancelledError)):
                with self.assertRaises(asyncio.CancelledError):asyncio.run(speech.render(self.source))
            receipt=self.receipts()[0]
            self.assertGreater(receipt['audio_bytes'],44);self.assertFalse(receipt['complete'])
            self.assertEqual(len(f.calls),1,'no regeneration on cancellation')
        finally:f.tearDown()
    def test_actual_stream_preserved_before_first_yield_and_on_disconnect(self):
        f=fixture.Render();f.setUp()
        try:
            f.qwen_route();f.content_type='text/event-stream';f.data=f.stream_data()
            speech=Speech({'binding':str(f.binding),'streaming_output':True});speech.media_retention=self.retention
            async def interrupted():
                stream=speech.stream(self.source)
                first=await anext(stream)
                import base64
                self.assertEqual(next(self.retention.root.glob('*.part')).read_bytes(),base64.b64decode(first['data']))
                await stream.aclose()
            asyncio.run(interrupted())
            receipt=self.receipts()[0];self.assertFalse(receipt['complete'])
            self.assertEqual((self.retention.root/receipt['audio_sha256']).read_bytes(),b'ID3synthetic encoded audio')
            self.assertEqual(len(f.calls),1)
        finally:f.tearDown()
    def test_actual_stream_terminal_and_prune_keep_handoff(self):
        f=fixture.Render();f.setUp()
        try:
            f.qwen_route();f.content_type='text/event-stream';f.data=f.stream_data()
            speech=Speech({'binding':str(f.binding),'streaming_output':True});speech.media_retention=self.retention
            async def completed():return [frame async for frame in speech.stream(self.source)]
            frames=asyncio.run(completed());receipt=self.receipts()[0]
            self.assertTrue(receipt['complete']);self.assertEqual(frames[-1]['audio_sha256'],receipt['audio_sha256'])
            import time
            speech_render.prune_audio(speech_render.route(f.binding),now=time.time()+4000)
            self.assertEqual((self.retention.root/receipt['audio_sha256']).read_bytes(),b'ID3synthetic encoded audio')
        finally:f.tearDown()
    def test_earlier_human_capture_is_outside_forward_only_scope(self):
        source={**self.source,'voice':{'transcription':{'committed_at':'2025-01-01T00:00:00Z'}}}
        self.assertIsNone(self.retention.begin(source,'human','audio/wav',10))
    def test_voice_http_capacity_is_visible_without_native_submission(self):
        from dashboard_companion_io import Companion
        from dashboard.media_retention import RetentionUnavailable
        c=Companion('runTest');c.setUp()
        try:
            def full(*args, paired):raise RetentionUnavailable('Original audio storage full; originals preserved')
            c.provider.conversation_voice_submit=full
            headers={**c.headers,'content-type':'audio/wav','x-input-binding':'a'*64,
                     'x-input-id':'22222222-2222-4222-8222-222222222222','x-audio-sha256':hashlib.sha256(b'x').hexdigest()}
            response=c.client.post('/api/interaction/voice',content=b'x',headers=headers)
            self.assertEqual(response.status_code,507,response.text)
            self.assertIn('originals preserved',response.json()['detail'])
        finally:c.tearDown()

    def test_actual_receiver_capture_limit_is_http_storage_failure_before_native_admission(self):
        from dashboard_companion_io import Companion
        from dashboard.provider import Provider
        c=Companion('runTest');c.setUp()
        try:
            root=c.root/'full-receiver';root.mkdir(mode=0o700)
            for index in range(128):
                p=root/str(index);p.write_bytes(b'original');p.chmod(0o600)
            entered=[]
            def submit(metadata,data,*,paired):
                Provider.retain_voice_capture(root,metadata['id'],data,metadata['audio_sha256'])
                entered.append(metadata['id'])
                raise AssertionError('Full receiver cannot admit native work')
            c.provider.conversation_voice_submit=submit
            ident='22222222-2222-4222-8222-222222222222'
            headers={**c.headers,'content-type':'audio/wav','x-input-binding':'a'*64,
                     'x-input-id':ident,'x-audio-sha256':hashlib.sha256(b'x').hexdigest()}
            response=c.client.post('/api/interaction/voice',content=b'x',headers=headers)
            self.assertEqual(response.status_code,507,response.text)
            self.assertIn('not submitted',response.json()['detail'])
            self.assertEqual(entered,[]);self.assertFalse((root/ident).exists())
            self.assertEqual(sum(p.name!='admission.lock' for p in root.iterdir()),128)
        finally:c.tearDown()

    def test_nonblocking_lock_failure_is_visible_storage_failure(self):
        with speech_render.lock(self.retention.root/'.admission.lock'):
            with self.assertRaises(RetentionUnavailable):self.retention.begin(self.source,'human','audio/wav',10)

if __name__=='__main__':unittest.main()
