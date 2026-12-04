#!/usr/bin/env python3
"""Committed browser audio through actual HTTP/owner/SQLite/decoder/native; no models."""
import asyncio
import hashlib
import io
import json
import math
from pathlib import Path
import sqlite3
import struct
import sys
import time
from threading import Event
import uuid
import wave
from unittest.mock import patch
sys.path.insert(0,str(Path(__file__).resolve().parents[1]))
from fastapi.testclient import TestClient
from dashboard.app import create_app
from dashboard.companion import Grants
from dashboard.private_state import read_json
from dashboard.provider import Provider
from dashboard.live_transcription import wav_bytes
from conversation_requests_http_io import Requests

def audio(frequency=440,silence=False,frames=3200):
    target=io.BytesIO()
    with wave.open(target,'wb') as wav:
        wav.setparams((1,2,16000,0,'NONE','not compressed'))
        wav.writeframes(b''.join(struct.pack('<h',0 if silence else int(5000*math.sin(2*math.pi*frequency*i/16000))) for i in range(frames)))
    return target.getvalue()

def qualify(binary, stop_reason="duration_limit", profile=False, default=False, machine_source=False):
    j=Requests(str(Path(binary).resolve()));client=None
    try:
        j.start()
        for topic in (7,8,1):
            j.admit('Seed owned native context',topic=topic);j.wait(lambda:j.has('Initial goal turn delivered.',topic));j.idle()
        j.stop()
        transcriber=j.root/'asr.py';transcriber.write_text('''import hashlib,json,pathlib,sys,time
root=pathlib.Path(sys.argv[1]);digest=hashlib.sha256(pathlib.Path(sys.argv[-1]).read_bytes()).hexdigest()
item=json.loads((root/'transcripts.json').read_text())[digest]
if '--completed-only' in sys.argv:
    result=root/('completed-'+digest+'.json')
    if not result.exists():sys.exit(2)
    print(result.read_text());sys.exit(0)
if item.get('fail'):sys.exit(2)
with (root/'asr-calls').open('a') as output:output.write(digest+'\\n')
while item.get('hold') and not (root/('release-'+digest)).exists():time.sleep(.02)
print(json.dumps({'text':item['text'],'final':True}))
''')
        j.config.write_text(j.config.read_text()+j.target_config+'\n[voice]\ntranscriber_label="synthetic/no-inference"\ntimeout_seconds=20\ntranscription_command='+json.dumps(['/usr/bin/python3',str(transcriber),str(j.root)])+'\ncompleted_transcription_command='+json.dumps(['/usr/bin/python3',str(transcriber),str(j.root),'--completed-only'])+'\n')
        if profile:
            # Explicit new-client profiles must not fall back. Conversely,
            # classic captures must not acquire a new default after capture.
            base=j.config.read_text()
            if not default:base=base.replace('transcription_command='+json.dumps(['/usr/bin/python3',str(transcriber),str(j.root)]), 'transcription_command=["/usr/bin/false"]',1)
            command=['/usr/bin/false'] if default else ['/usr/bin/python3',str(transcriber),str(j.root)]
            j.config.write_text(base+('default_transcription_profile="openai"\n' if default else '')+'\n[voice.transcription_profiles.openai]\ntranscriber_label="synthetic/OpenAI-profile"\ntranscription_command='+json.dumps(command)+'\ncompleted_transcription_command='+json.dumps(command+['--completed-only'])+'\n')
        j.start();j.wait_control_socket(j.socket);j.routing=True
        binding=j.read('presentation','list','0','0')['result']['binding'];j.messages.clear()
        config={'receiver_config':str(j.config),'state_dir':str(j.root/'dashboard'),'origin':'https://example.test','bot_id':123}
        provider=Provider(config)
        client=TestClient(create_app(config,provider,lambda raw,bot:int(raw)),base_url=config['origin'])
        headers={'origin':config['origin']}
        token=client.post('/api/session',json={'init_data':'100'},headers=headers).json()['session_token'];headers['authorization']='Bearer '+token
        page=client.get('/api/interaction',headers=headers).json();assert page['can_speak'];headers['x-dashboard-csrf']=page['csrf']
        transcripts={};machine_receipts={}
        def offer_context(ident,label,x=0.0,room="matter",part=None):
            observation_id=str(uuid.uuid4());speaker='human:telegram:100'
            observation={'schema':'holodeck.situation/v1','id':observation_id,'observer':speaker,
                'inputAssociation':{'humanInputId':ident},'fixtureLabel':label}
            if machine_source:
                observation.update(run='fixture-world',edition='torus-v1',scope='structured-interior-room',
                    place={'id':room,'title':room},capturedAt=int(time.time()*1000),
                    clientReportedView={'value':{'connectionId':ident,'local':{'position':{'x':x,'y':0,'z':0}}}})
            if part:
                observation['referredWorktable']={'fixture':'worktable','part':part,'partLabel':part}
            data=json.dumps({'schema':'holodeck.native-situation-source/v1','human_input_id':ident,
                'speaker':speaker,'observation':observation}).encode()
            ref={'file_id':str(uuid.uuid4()),'name':'holodeck-situation.json','mime':'application/json',
                'size':len(data),'sha256':hashlib.sha256(data).hexdigest()}
            value=provider.reserve_conversation_machine_source(binding=binding,ident=ident,
                observation_id=observation_id,data=data,file=ref)
            assert value['storage']=='owner-journal' and value['retained_original'] is False
            assert value['source_sha256']==ref['sha256']
            machine_receipts[ident]=value['receipt']
            return value['receipt']
        def calls():
            p=j.root/'asr-calls';return p.read_text().splitlines() if p.exists() else []
        def register(data,text,hold=False):
            digest=hashlib.sha256(data).hexdigest();transcripts[digest]={'text':text,'hold':hold};(j.root/'transcripts.json').write_text(json.dumps(transcripts));return digest
        def upload(data,ident=None,selected=None,digest=None,stop=None,selected_binding=None):
            ident=ident or str(uuid.uuid4());digest=digest or hashlib.sha256(data).hexdigest()
            h={**(headers if selected is None else selected),'content-type':'audio/wav','x-input-binding':selected_binding if selected_binding is not None else binding,'x-input-id':ident,'x-audio-sha256':digest}
            if ident in machine_receipts:h['x-machine-source']=machine_receipts[ident]
            if stop is not None:h['x-recording-stop']=stop
            route='/api/interaction/voice/openai' if profile and not default else '/api/interaction/voice'
            return ident,client.post(route+('/limited' if stop is not None else ''),content=data,headers=h)
        def status(ident):
            result=client.get('/api/interaction/inputs/'+ident,headers=headers);assert result.status_code==200,result.text;return result.json()
        data=audio();digest=register(data,'Earlier spoken requirement13.',True)
        assert upload(data,selected={k:v for k,v in headers.items() if k!='authorization'})[1].status_code==401
        assert upload(data,selected={k:v for k,v in headers.items() if k!='x-dashboard-csrf'})[1].status_code==403
        assert upload(data,digest='0'*64)[1].status_code==400
        assert upload(b'x'*(20*1024*1024+1))[1].status_code==413
        failed_sync=str(uuid.uuid4())
        with patch('dashboard.provider.sync_directory',side_effect=OSError('Synthetic directory-sync failure')):
            assert upload(data,failed_sync)[1].status_code==503
        assert not calls() and j.row('SELECT count(*) FROM conversation_inputs WHERE id=?',(failed_sync,))==[(0,)]
        original=str(uuid.uuid4())
        if machine_source:
            assert provider.conversation_machine_source_capabilities()['machine_source']=='owner-journal/v1'
            offer_context(original,'Voice observation from Holodeck',part='Voice fixture screw')
        original,response=upload(data,original,stop=stop_reason);assert response.status_code==200,response.text
        assert response.json()['phase']=='preparing' and response.json()['text']==''
        j.wait(lambda:digest in calls());assert not j.packets,'Partial ASR admitted work'
        assert (Path(str(j.root/'state.sqlite')+'.voice')/original).is_file()
        repeated=upload(data,original,stop=stop_reason)[1];assert repeated.status_code==200 and not repeated.json()['new_input']
        assert upload(audio(555),original)[1].status_code==400
        assert calls().count(digest)==1
        # Native immutable-identity refusals use the existing unconfirmed-control
        # HTTP response; inspect the retained original rather than replaying it.
        assert upload(data,original)[1].status_code==503,'A retry cannot drop the duration-limit context'
        assert status(original)['voice']['capture_stop']==stop_reason
        if profile and not default:assert status(original)['voice']['transcription_profile']=='openai'
        if default:assert 'transcription_profile' not in status(original)['voice'],'A classic capture cannot change route when the default changes'
        assert calls().count(digest)==1
        later=str(uuid.uuid4());later_input={'binding':binding,'id':later,'text':'Later correction: requirement17.'}
        if machine_source:later_input['machine_source']=offer_context(later,'Text observation from Holodeck',part='Text fixture bracket')
        later_response=client.post('/api/interaction/inputs',json=later_input,headers=headers)
        assert later_response.status_code==200,later_response.text
        j.wait(lambda:status(later)['phase']=='accepted');assert len(j.packets)==1
        j.call('route-newer-text','dispatch',{'input_ref':later,'destinations':[{'selector':'Alpha','relation':'new','requests':[]}]})
        j.wait(lambda:j.instructions(7) and j.instructions(7)[0][1]=='accepted')
        (j.root/('release-'+digest)).touch()
        j.wait(lambda:j.row('SELECT phase FROM conversation_inputs WHERE id=?',(original,))==[('accepted',)])
        assert not Path(str(j.root/'state.sqlite')+'.voice').joinpath(original).exists(), 'Committed browser capture remained without another client read'
        retained=status(original);assert retained['text']=='Earlier spoken requirement13.'
        proof=retained['voice']['transcription'];assert proof['capture_id']==original and 'telegram_file_id' not in proof and proof['audio_sha256']==digest
        assert 'not verified written speech' in j.packets[-1][1]['input'][0]['text']
        assert proof['capture_stop']==stop_reason
        assert 'wait for or clarify the continuation' in j.packets[-1][1]['input'][0]['text']
        request=json.loads(j.instructions(7)[0][2])['requests']
        j.call('route-older-voice','dispatch',{'input_ref':original,'destinations':[{'selector':'Alpha','relation':'amends','requests':request}]})
        j.wait(lambda:len(j.instructions(7))==2 and j.instructions(7)[1][1]=='accepted')
        worker_packet=j.worker_packets['native-topic-7'][-1]['input'][0]['text']
        assert '"capture_id":"'+original+'"' in worker_packet and 'Earlier spoken requirement13.' in worker_packet
        if machine_source:
            assert 'Text observation from Holodeck' in j.packets[0][1]['input'][0]['text']
            assert 'Voice observation from Holodeck' in j.packets[1][1]['input'][0]['text']
            assert 'Voice observation from Holodeck' in worker_packet
            assert 'Text observation from Holodeck' not in worker_packet
            def selected_part(packet):
                block=packet.split('[Holodeck machine source]\n',1)[1]
                evidence=json.loads(next(line for line in block.splitlines() if line.startswith('{')))
                return evidence['observation']['referredWorktable']['part']
            assert selected_part(j.packets[0][1]['input'][0]['text'])=='Text fixture bracket'
            assert selected_part(j.packets[1][1]['input'][0]['text'])=='Voice fixture screw'
            assert selected_part(worker_packet)=='Voice fixture screw'
            for ident in (original,later):
                sealed=provider.read_conversation_machine_source(binding=binding,ident=ident)
                assert sealed['receipt']==machine_receipts[ident] and sealed['retained_original'] is True
                assert not status(ident).get('files')
            assert not Path(str(j.root/'state.sqlite')+'.files').exists()
        orders=j.row("SELECT event_id,id FROM original_ingress_order WHERE channel='conversation' ORDER BY id")
        assert orders[0][0]==original and orders[1][0]==later and orders[0][1]<orders[1][1]
        assert json.loads(worker_packet.split('Transport provenance: ',1)[1].split('\nCurrent instruction:',1)[0])['transcription']['capture_stop']==stop_reason
        assert '"capture_order":'+str(orders[0][1]) in worker_packet
        assert calls().count(digest)==1 and len(j.packets)==2
        assert not Path(str(j.root/'state.sqlite')+'.voice').joinpath(original).exists()
        if machine_source:
            with sqlite3.connect(j.root/'state.sqlite') as db:
                assert db.execute('UPDATE conversation_machine_sources SET expires=1 WHERE original=?',(original,)).rowcount==1
        repeated = upload(data,original,stop=stop_reason)[1]
        assert repeated.status_code==200 and calls().count(digest)==1
        assert not Path(str(j.root/'state.sqlite')+'.voice').joinpath(original).exists()
        # Silence fails before invoking ASR and leaves ordinary text controls usable.
        silent=audio(silence=True);register(silent,'Never use hallucinated silence')
        silent_id,r=upload(silent);assert r.status_code==200
        j.wait(lambda:status(silent_id)['phase']=='preparation_unconfirmed');assert len(calls())==1 and len(j.packets)==2
        assert 'voice_failure' not in status(silent_id),'Diagnostics belong in the existing technical trace only'
        trace=client.get('/api/interaction/inputs/'+silent_id+'/trace',headers=headers)
        assert trace.status_code==200,trace.text
        assert trace.json()['voice_failure']=={'stage':'audio_signal','interrupted':False,'completed_only':False}
        # Failed originals recover only already completed text, preserving order/identity.
        recovery_data=audio(610);recovery_digest=register(recovery_data,'Recovered original')
        transcripts[recovery_digest]['fail']=True
        (j.root/'transcripts.json').write_text(json.dumps(transcripts))
        recovery_id,r=upload(recovery_data,stop=stop_reason);assert r.status_code==200
        j.wait(lambda:status(recovery_id)['phase']=='preparation_unconfirmed')
        before_calls=list(calls())
        command={'binding':binding,'id':recovery_id}
        def recover():
            return j.read('input','voice','recover',json.dumps(command))
        recover()
        j.wait(lambda:status(recovery_id)['phase']=='preparation_unconfirmed')
        assert calls()==before_calls and not status(recovery_id)['text']
        (j.root/('completed-'+recovery_digest+'.json')).write_text(json.dumps({'text':'Recovered original','final':True}))
        recover();j.wait(lambda:status(recovery_id)['phase']=='accepted')
        assert calls()==before_calls and status(recovery_id)['text']=='Recovered original'
        saved=status(recovery_id)['voice']['transcription']
        assert saved['capture_id']==recovery_id and saved['audio_sha256']==recovery_digest
        assert saved['capture_stop']==stop_reason,'Completed-transcript recovery retains the same truncation context'
        assert not Path(str(j.root/'state.sqlite')+'.voice').joinpath(recovery_id).exists()
        recover();assert calls()==before_calls
        # The additional accepted original is real fixture work, not another upload.
        assert len(j.packets)==3
        # Restoring a revoked grant cannot revive an in-flight voice capture.
        data2=audio(660);digest2=register(data2,'Must not run after authority retirement',True)
        retired,r=upload(data2);assert r.status_code==200;j.wait(lambda:digest2 in calls())
        with sqlite3.connect(j.root/'state.sqlite') as db:
            db.execute('UPDATE users SET allowed=0 WHERE tg_user_id=100');db.execute('UPDATE users SET allowed=1 WHERE tg_user_id=100')
        (j.root/('release-'+digest2)).touch();j.wait(lambda:status(retired)['phase']=='preparation_unconfirmed')
        assert status(retired)['retired'] and len(j.packets)==3
        # Grant restoration creates a new browser binding. An old tab cannot
        # capture input with its retired generation, even for the same UUID.
        stale=upload(data2,retired)[1];assert stale.status_code==503,stale.text
        assert calls().count(digest2)==1
        current=client.get('/api/interaction/inputs',headers=headers)
        assert current.status_code==200,current.text
        assert current.json()['binding']!=binding
        binding=current.json()['binding']
        repeated=upload(data2,retired)[1];assert repeated.status_code==200,repeated.text
        assert repeated.json()['new_input'] is False and repeated.json()['retired']
        assert calls().count(digest2)==1 and len(j.packets)==3
        # Restart closes only fixture processes, retaining uncertainty without ASR/native replay.
        data3=audio(770);digest3=register(data3,'Never replay after restart',True)
        interrupted,r=upload(data3);assert r.status_code==200;j.wait(lambda:digest3 in calls())
        j.stop();j.start();j.wait_control_socket(j.socket)
        assert status(interrupted)['phase']=='preparation_unconfirmed'
        assert upload(data3,interrupted)[1].json()['new_input'] is False and calls().count(digest3)==1
        assert not j.messages,'Canonical microphone fabricated Telegram publication'
        if machine_source:
            # The exact packets below cross the canonical HTTP writer, owner
            # journal and native receiving boundary. No model is invoked.
            def send_situated(expected, x, room="matter", base=None, voice=False):
                ident=str(uuid.uuid4())
                receipt=offer_context(ident,expected,x,room)
                if voice:
                    voice_data=audio(840)
                    register(voice_data,'Observe situated fixture')
                    _,response=upload(voice_data,ident,stop=stop_reason)
                else:
                    response=client.post('/api/interaction/inputs',json={
                        'binding':binding,'id':ident,'text':'Observe situated fixture','machine_source':receipt,
                    },headers=headers)
                assert response.status_code==200,response.text
                j.wait(lambda:status(ident)['phase']=='accepted')
                method,params=j.packets[-1]
                assert params['clientUserMessageId']=='conversation:'+ident
                assert method in ('turn/start','turn/steer')
                packet=params['input'][0]['text']
                context=packet.split('[Holodeck machine source]\n',1)[1]
                evidence=json.loads(next(line for line in context.splitlines() if line.startswith('{')))
                delivery=evidence['delivery']
                assert delivery['kind']==expected,delivery
                assert evidence['receipt']==receipt and evidence['original_id']==ident
                assert not status(ident).get('files')
                assert ('observation' in evidence)==(expected=='full')
                if base is not None:assert delivery['base_original']==base
                if expected=='delta':assert sorted(delivery['changes'])==['pose']
                if expected=='unchanged':assert 'changes' not in delivery
                return ident
            initial=send_situated('full',0.0)
            selected={'id':initial,'binding':binding}
            archived=j.read('input','context','archive',json.dumps(selected))['result']
            assert archived['archived'] and archived['receipt']==machine_receipts[initial]
            assert j.read('input','context','archive',json.dumps(selected))['result']==archived
            unchanged=send_situated('unchanged',0.0,base=initial)
            spoken=send_situated('unchanged',0.0,base=unchanged,voice=True)
            send_situated('delta',2.0,base=spoken)
            with sqlite3.connect(j.root/'state.sqlite') as db:
                db.execute('UPDATE conversation_machine_source_checkpoint SET original=NULL')
            send_situated('full',2.0)
            j.broadcast(j.web_thread,'item/completed',{'turnId':j.web_turn,
                'item':{'type':'contextCompaction','id':'situated-compaction-fixture'}})
            j.wait(lambda:j.row('SELECT original FROM conversation_machine_source_checkpoint')==[(None,)])
            send_situated('full',2.0)
            send_situated('full',2.0,room='foyer')
            # A failed context proof must fail the original, including while a
            # client still holds an earlier visit's receipt during a rollout.
            before_packets=len(j.packets)
            before_asr=calls()
            borrowed=str(uuid.uuid4())
            borrowed_receipt=offer_context(borrowed,'Own receipt for borrowed claim')
            pending=str(uuid.uuid4())
            pending_receipt=offer_context(pending,'Pending wrong binding')
            expired=str(uuid.uuid4())
            expired_receipt=offer_context(expired,'Expired source')
            with sqlite3.connect(j.root/'state.sqlite') as db:
                db.execute('UPDATE conversation_machine_sources SET expires=1 WHERE original=?',(expired,))
            for ident,receipt,selected_binding in (
                (borrowed,pending_receipt,binding),
                (pending,pending_receipt,'0'*64),
                (expired,expired_receipt,binding),
            ):
                rejected=client.post('/api/interaction/inputs',json={
                    'binding':selected_binding,'id':ident,'text':'Refuse this context proof',
                    'machine_source':receipt,
                },headers=headers)
                assert rejected.status_code==503,rejected.text
                assert not j.row('SELECT id FROM conversation_inputs WHERE id=?',(ident,))
            machine_receipts[borrowed]=pending_receipt
            assert initial in machine_receipts
            for ident,selected_binding in ((borrowed,binding),(expired,binding),(pending,'0'*64),(initial,binding)):
                _,rejected=upload(audio(841),ident,selected_binding=selected_binding)
                assert rejected.status_code==(400 if ident==initial else 503),rejected.text
                if ident!=initial:
                    assert not j.row('SELECT id FROM conversation_inputs WHERE id=?',(ident,))
                assert not (Path(str(j.root/'state.sqlite')+'.voice')/ident).exists()
            previous=machine_receipts[original]
            machine_receipts[original]=pending_receipt
            try:
                _,rejected=upload(data,original,stop=stop_reason)
                assert rejected.status_code==503,rejected.text
                assert not (Path(str(j.root/'state.sqlite')+'.voice')/original).exists()
            finally:
                machine_receipts[original]=previous
            assert j.row('SELECT receipt,retained FROM conversation_machine_sources WHERE original=?',(borrowed,))==[(borrowed_receipt,0)]
            retry={'binding':binding,'id':initial,'text':'Observe situated fixture'}
            for wrong in ({'machine_source':pending_receipt},{}):
                rejected=client.post('/api/interaction/inputs',json={**retry,**wrong},headers=headers)
                assert rejected.status_code==503,rejected.text
            repeated=client.post('/api/interaction/inputs',json={**retry,'machine_source':archived['receipt']},headers=headers)
            assert repeated.status_code==200 and not repeated.json()['new_input'],repeated.text
            assert len(j.packets)==before_packets and calls()==before_asr
            assert client.post('/api/interaction/inputs',json={
                'binding':binding,'id':pending,'text':'Accept this exact proof','machine_source':pending_receipt,
            },headers=headers).status_code==200
            j.wait(lambda:status(pending)['phase']=='accepted')
            assert len(j.packets)==before_packets+1
            print('PASS native situated full, unchanged, pose patch, lost checkpoint and room boundary.')
            print('PASS HTTP refuses swapped, wrong-binding and expired proofs, preserves the archived retry and accepts the exact pending proof.')
        print('PASS committed browser voice: actual HTTP/owner/SQLite/decoder/native, one retained clip identity, final ASR only, source order before later text, attributed worker routing, silence, duplicate/changed upload, grant ABA and restart without replay; zero models.')
        if machine_source:print('PASS owner journal machine sources: exact text, delayed voice and routed native evidence, sealed readback and zero human attachment slots.')
    finally:
        if client:client.close()
        j.close()

def foreground_capture(binary):
    j=Requests(str(Path(binary).resolve()))
    try:
        j.start();j.admit('Seed foreground capture integrator',topic=1)
        j.wait(lambda:j.has('Initial goal turn delivered.',1));j.idle();j.stop()
        helper=j.root/'completed-foreground.py'
        helper.write_text("""import json,pathlib,sys
root=pathlib.Path(sys.argv[1])
if '--completed-only' not in sys.argv:
 (root/'unexpected-asr').touch();sys.exit(2)
with (root/'completed-calls').open('a') as out:out.write('read\\n')
print(json.dumps({'text':'Synthetic native foreground interpretation.','final':True,'streaming_model':'gemini-3.8-live'}))
""")
        j.config.write_text(j.config.read_text()+'\n[voice]\ntranscriber_label="synthetic/no-inference"\ntimeout_seconds=20\ntranscription_command='+json.dumps(['/usr/bin/python3',str(helper),str(j.root)])+'\ncompleted_transcription_command='+json.dumps(['/usr/bin/python3',str(helper),str(j.root),'--completed-only'])+'\n')
        # Direct bridge retention uses the same live-only profile as mounted
        # Avatar. Its reader cannot start the synthetic base recognizer.
        live_command=['/usr/bin/python3',str(helper),str(j.root),'--completed-only']
        j.config.write_text(j.config.read_text()+'\n[voice.transcription_profiles.previous-live]\ntranscriber_label="synthetic/same-live-result"\ntranscription_command='+json.dumps(live_command)+'\ncompleted_transcription_command='+json.dumps(live_command)+'\n')
        j.start();j.wait_control_socket(j.socket)
        config={'receiver_config':str(j.config),'state_dir':str(j.root/'dashboard'),'origin':'https://example.test','bot_id':123}
        provider=Provider(config);binding=j.read('presentation','list','0','0')['result']['binding']
        data=audio();ident=str(uuid.uuid4());dialogue=str(uuid.uuid4())
        body={'binding':binding,'id':ident,'audio_sha256':hashlib.sha256(data).hexdigest(),'mime':'audio/wav','capture_questions':{}}
        result=provider.conversation_voice_submit(body,data,foreground_dialogue=dialogue,defer_foreground=True)
        assert result['phase']=='foreground_captured'
        assert not (j.root/'completed-calls').exists() and not j.packets
        later=str(uuid.uuid4())
        provider.conversation_foreground_retain({'id':later,'binding':binding,'dialogue_id':dialogue,
                                                'text':'Use the later scope correction.'})
        provider.conversation_foreground_complete(ident,binding,dialogue)
        j.wait(lambda:provider.conversation_input_status(ident)['phase']=='foreground')
        saved=provider.conversation_input_status(ident)
        assert saved['voice']['transcription']['actual_transcriber']=='gemini-3.8-live'
        assert saved['voice']['transcription']['audio_sha256']==body['audio_sha256']
        assert saved['voice']['transcription']['capture_id']==ident
        assert saved['native_acceptance']=='not_requested' and not j.packets
        assert not (j.root/'unexpected-asr').exists()
        assert (j.root/'completed-calls').read_text().splitlines()==['read']
        again=provider.conversation_voice_submit(body,data,foreground_dialogue=dialogue)
        assert not again['new_input'] and again['phase']=='foreground'
        assert (j.root/'completed-calls').read_text().splitlines()==['read']
        delegated={'binding':binding,'id':later,'intent_id':str(uuid.uuid4()),
                   'formulation':'Resolve the selected synthetic request with the later correction.','source_ids':[ident,later]}
        provider.conversation_foreground_delegate(delegated)
        j.wait(lambda:provider.conversation_input_status(later)['phase']=='accepted')
        assert len(j.packets)==1
        orders=j.row("SELECT event_id FROM original_ingress_order WHERE channel='conversation' ORDER BY id")
        assert orders==[(ident,),(later,)],'Deferred transcript completion changed original capture order'
        text=j.packets[0][1]['input'][0]['text']
        assert saved['voice']['transcription']['interpretation'] in text and 'gemini-3.8-live' in text
        assert body['audio_sha256'] in text
        assert not provider.conversation_foreground_delegate(delegated)['new_input']
        assert len(j.packets)==1
        # An already captured original must finish its deferred retention even
        # when close happens before its first file/owner await. This uses the
        # actual owner command/SQLite, without interpreting or replaying audio.
        from dashboard.native_foreground import ForegroundBridge
        class ClosedStream:
            activity_mode='automatic';model='gemini-3.8-live'
        with wave.open(io.BytesIO(audio(990)),'rb') as wav:tail=wav.readframes(wav.getnframes())
        recovered=str(uuid.uuid4());recovery_dialogue=str(uuid.uuid4());checks=[]
        async def close_with_capture():
            async def authorize():
                caps=await asyncio.to_thread(provider.presentation,'input voice capabilities')
                assert caps['binding']==binding
                checks.append(True)
            bridge=ForegroundBridge(provider,ClosedStream(),j.root/'close-prepared',recovery_dialogue,binding,authorize)
            capture=bridge.capture(recovered,tail,{})
            await bridge.close()
            return await capture.reservation
        result=asyncio.run(close_with_capture())
        assert checks==[True] and result['phase']=='foreground_captured'
        saved=provider.conversation_input_status(recovered)
        assert saved['foreground_dialogue']==recovery_dialogue and saved['native_acceptance']=='not_requested'
        assert not saved.get('text') and not (j.root/'unexpected-asr').exists()
        assert Path(str(provider.receiver['db_path'])+'.voice',recovered).read_bytes()==wav_bytes(tail)
        assert (j.root/'completed-calls').read_text().splitlines()==['read']
        assert len(j.packets)==1,'Close recovery must not submit another native turn'
        # Public Live uses this SAME native foreground reservation, without
        # inventing transcript text, starting ASR or submitting a model turn.
        from dashboard.openai_live_visits import LiveCreations
        from dashboard.openai_live_originals import enroll_original
        public=LiveCreations(j.root/'public-visits');visit=str(uuid.uuid4())
        owner=provider.public_live_binding(binding);public.prepare(visit,provider.human,owner)
        receipt=public.recording(visit,provider.human,binding,0,audio(880),provider)
        from dashboard.provider import ProviderUnavailable
        native_submit=provider.conversation_voice_submit;native_calls=[]
        def lost_native_ack(*args,**kwargs):
            native_calls.append(True);native_submit(*args,**kwargs)
            raise ProviderUnavailable('Synthetic lost acknowledgement after actual native reservation')
        provider.conversation_voice_submit=lost_native_ack
        assert enroll_original(public,visit,provider.human,owner,0,provider)['state']=='unconfirmed'
        # Restart the App reader, retain the exact native write intent, and read
        # the actual SQLite/owner receipt instead of submitting it again.
        public=LiveCreations(j.root/'public-visits')
        enrolled=enroll_original(public,visit,provider.human,owner,0,provider)
        assert native_calls==[True]
        provider.conversation_voice_submit=native_submit
        assert enrolled['state']=='observed' and enrolled['work_admitted'] is False
        original=provider.conversation_input_status(receipt['id'])
        assert original['phase']=='foreground_captured' and original['foreground_dialogue']==visit
        assert not original.get('text') and original['native_acceptance']=='not_requested'
        assert not original['voice'].get('transcription')
        assert original['voice']['audio_sha256']==receipt['audio_sha256']
        assert enroll_original(public,visit,provider.human,owner,0,provider)==enrolled
        assert (j.root/'completed-calls').read_text().splitlines()==['read']
        assert len(j.packets)==1 and not (j.root/'unexpected-asr').exists()
        correction=str(uuid.uuid4())
        provider.conversation_foreground_retain({'id':correction,'binding':binding,
            'dialogue_id':visit,'text':'Later correction belongs after this public acoustic original.'})
        order=j.row("SELECT event_id FROM original_ingress_order WHERE channel='conversation' ORDER BY id")
        assert order.index((receipt['id'],))<order.index((correction,))
        # A fresh, complete public original uses OpenAI interpretation exactly
        # once, then imports its derivative into the SAME native source row.
        # The recognizer is synthetic; the owner socket/SQLite/WAV proof are real.
        from dashboard.openai_live_transcription import interpret_original, commit_interpretation
        # Separate fixture store: the preceding case intentionally leaves an
        # unconfirmed provider creation. This does not qualify visit renewal.
        active=LiveCreations(j.root/'public-import-visits');active_visit=str(uuid.uuid4())
        active.prepare(active_visit,provider.human,owner)
        sample=audio(990);acoustic=active.recording(active_visit,provider.human,binding,0,sample,provider)
        assert enroll_original(active,active_visit,provider.human,owner,0,provider)['state']=='observed'
        asr_calls=[]
        class SyntheticRecognizer:
            model='gpt-transcribe'
            def transcribe(self,data):
                assert data==sample;asr_calls.append(True)
                return 'Interpretación sintética: el destino corregido es Río Cobre.'
        derivative=interpret_original(active,active_visit,provider.human,owner,0,provider,SyntheticRecognizer())
        assert derivative['state']=='completed' and asr_calls==[True]
        native_interpret=provider.conversation_foreground_interpret;native_imports=[]
        def lost_import_ack(body):
            native_imports.append(dict(body));native_interpret(body)
            raise ProviderUnavailable('Synthetic lost acknowledgement after actual native interpretation import')
        provider.conversation_foreground_interpret=lost_import_ack
        assert commit_interpretation(active,active_visit,provider.human,owner,0,provider)['state']=='unconfirmed'
        restarted=LiveCreations(j.root/'public-import-visits')
        imported=commit_interpretation(restarted,active_visit,provider.human,owner,0,provider)
        assert imported['state']=='observed' and imported['work_admitted'] is False
        assert len(native_imports)==1 and asr_calls==[True]
        provider.conversation_foreground_interpret=native_interpret
        actual=provider.conversation_input_status(acoustic['id'])
        assert actual['text']==derivative['text'] and actual['phase']=='foreground'
        assert actual['voice']['preserve_original'] is True
        assert actual['capture_questions'] == {}
        proof=actual['voice']['transcription']
        assert proof['actual_transcriber']=='gpt-transcribe' and proof['capture_id']==acoustic['id']
        assert proof['audio_sha256']==acoustic['audio_sha256'] and proof['audio_millis']==200
        assert 'not' in proof['interpretation'].lower() and actual['native_acceptance']=='not_requested'
        assert not actual.get('foreground_delegation')
        assert j.row('SELECT count(*) FROM conversation_inputs WHERE id=?',(acoustic['id'],))==[(1,)]
        assert native_interpret(native_imports[0])['new_input'] is False
        assert len(j.packets)==1 and not (j.root/'unexpected-asr').exists()
        assert Path(str(provider.receiver['db_path'])+'.voice',acoustic['id']).read_bytes()==sample
        # A trusted client-delegation event can admit this SAME source into the
        # existing native integrator. Public creation/native inference are fake;
        # owner ingress, source freezing and SQLite admission are actual code.
        from dashboard.openai_live import LiveCall, session_spec
        from dashboard.openai_live_native_work import delegate_native
        class SyntheticCreation:
            def create(self,sdp,spec):
                assert spec['delegation']['type']=='client'
                return LiveCall('synthetic:client-delegation','v=0 synthetic answer')
        active.create(active_visit,provider.human,owner,'v=0 synthetic offer',
            session_spec('Synthetic qualification only.',client_delegation=True),SyntheticCreation())
        active.event(active_visit,provider.human,owner,{'type':'session.delegation.created',
            'event_id':'synthetic-native-work-event','offset_ms':200,
            'delegation':{'id':'synthetic-native-work','target':'client'}})
        from dashboard.openai_live_seals import request_seal, accept_seal
        boundary=request_seal(active,active_visit,provider.human,owner,'synthetic-native-work',provider)
        sealed=accept_seal(active,active_visit,provider.human,owner,{'type':'source_sealed',
            'request':boundary['request'],'through_ordinal':1,'capture_bytes':len(sample)-44},provider)
        assert sealed['recordings'][0]['audio_sha256']==acoustic['audio_sha256']
        assert sealed['work_admitted'] is False
        native_delegate=provider.conversation_foreground_delegate;native_work_calls=[]
        def lost_work_ack(body):
            native_work_calls.append(dict(body));native_delegate(body)
            raise ProviderUnavailable('Synthetic lost work acknowledgment after actual native admission')
        provider.conversation_foreground_delegate=lost_work_ack
        formulation='Resolve the synthetic request from the retained public acoustic source; incorporate its correction.'
        def work(history):
            return delegate_native(history,active_visit,provider.human,owner,
                'synthetic-native-work',[0],formulation,provider)
        assert work(active)['state']=='unconfirmed'
        assert work(LiveCreations(j.root/'public-import-visits'))['state']=='observed'
        assert len(native_work_calls)==1 and asr_calls==[True]
        provider.conversation_foreground_delegate=native_delegate
        j.wait(lambda:provider.conversation_input_status(acoustic['id'])['phase']=='accepted')
        delegated=provider.conversation_input_status(acoustic['id'])['foreground_delegation']
        assert delegated['formulation']==formulation and delegated['sources'][0]['text']==derivative['text']
        assert delegated['sources'][0]['voice']['audio_sha256']==acoustic['audio_sha256']
        assert len(j.packets)==2
        assert formulation in j.packets[-1][1]['input'][0]['text']
        assert acoustic['audio_sha256'] in j.packets[-1][1]['input'][0]['text']
        assert not work(active)['work_completed'] and len(native_work_calls)==1
        # The fixture's native peer now finishes that exact turn. Read the
        # actual canonical source/revision, return it once over a fake sideband,
        # and retain a context-injection ACK separately from unobserved hearing.
        from dashboard.openai_live_native_results import return_native_part
        native_text='Resultado nativo sintético: el destino corregido es Río Cobre.'
        j.broadcast(j.web_thread,'item/completed',{'turnId':j.web_turn,'item':{
            'id':'synthetic-public-result','type':'agentMessage','phase':'final_answer','text':native_text}})
        j.broadcast(j.web_thread,'turn/completed',{'turn':{'id':j.web_turn,'status':'completed'}})
        local=provider.conversation_input_status(acoustic['id'])['local_turn']
        def returned():
            return [row for row in provider.presentation_list(0,0,'before')['items']
                if row.get('kind')=='integrator_answer' and row.get('local_turn')==local]
        j.wait(lambda:bool(returned()))
        source=returned()[0];updates=[]
        class SyntheticSideband:
            def send(self,command):updates.append(dict(command))
        sideband=SyntheticSideband()
        def send_result(history):
            return return_native_part(history,active_visit,provider.human,owner,
                'synthetic-native-work',source['id'],source['revision'],0,provider,sideband)
        assert send_result(active)['state']=='sent'
        assert native_text in updates[0]['content'] and updates[0]['delegation_id']=='synthetic-native-work'
        active.event(active_visit,provider.human,owner,{'type':'session.commentary.appended',
            'event_id':'synthetic-native-result-ack','client_event_id':updates[0]['event_id']})
        returned_receipt=send_result(LiveCreations(j.root/'public-import-visits'))
        assert returned_receipt['state']=='context_injected' and returned_receipt['hearing']=='not_observed'
        assert len(updates)==1 and len(native_work_calls)==1 and len(j.packets)==2
        later=str(uuid.uuid4());provider.conversation_foreground_retain({'id':later,'binding':binding,
            'dialogue_id':active_visit,'text':'Later human correction is preserved after the acoustic original.'})
        order=j.row("SELECT event_id FROM original_ingress_order WHERE channel='conversation' ORDER BY id")
        assert order.count((acoustic['id'],))==1 and order.index((acoustic['id'],))<order.index((later,))
        print('PASS public gpt-transcribe import, client delegation and exact canonical native result return through actual owner/SQLite/WAV; one synthetic native admission and context append, lost-ACK restart reads, separate injection/hearing; no real inference or paid calls.')
        print('PASS native foreground WAV/proof and immediate-close deferred retention through actual owner/SQLite: actor/binding rechecked, exact unconfirmed WAV retained, no ASR/work/replay on close; one sourced native admission; zero models.')
    finally:j.close()

def archive_hold(binary, legacy=False):
    """Actual native ASR must retain a selected original across archive failure."""
    from dashboard.media_retention import MediaRetention
    j=Requests(str(Path(binary).resolve()));client=None
    try:
        j.start();j.admit('Seed protected archive entry',topic=1)
        j.wait(lambda:j.has('Initial goal turn delivered.',1));j.idle();j.stop()
        # The archive contract uses a real-form native UUID; this synthetic
        # peer normally seeds presentation-only names such as native-topic-7.
        with sqlite3.connect(j.root/'state.sqlite') as db:
            db.execute('UPDATE sessions SET codex_thread_id=? WHERE chat_id=100 AND thread_id=1',(str(uuid.uuid4()),))
        helper=j.root/'archive-asr.py'
        helper.write_text("""import hashlib,json,pathlib,sys,time
p=pathlib.Path(sys.argv[1]);digest=hashlib.sha256(pathlib.Path(sys.argv[-1]).read_bytes()).hexdigest()
p.open('a').write('asr\\n')
while (p.parent/('hold-'+digest)).exists():time.sleep(.02)
print(json.dumps({'text':'Keep this exact protected requirement.','final':True}))
""")
        j.config.write_text(j.config.read_text()+j.target_config+'\n[voice]\ntranscriber_label="synthetic/no-inference"\ntimeout_seconds=20\ntranscription_command='+json.dumps([sys.executable,str(helper),str(j.root/'archive-asr-calls')])+'\n')
        j.start();j.wait_control_socket(j.socket);j.routing=True
        page=j.read('input','list','0','before')['result'];binding=page['binding'];entry=page['entry_binding'];j.messages.clear()  # Exclude the earlier seed's Telegram reply.
        retention={'directory':str(j.root/'archive'),'human_id':100,'chat_id':entry[1]['chat_id'],
            'topic_id':entry[1]['thread_id'],'native_thread':entry[3],
            'since':'2026-01-01T00:00:00+00:00','max_bytes':1048576}
        original=audio(220);older=MediaRetention(retention).retain({'id':str(uuid.uuid4()),'entry_binding':entry},'human','audio/wav',original)
        config={'receiver_config':str(j.config),'state_dir':str(j.root/'dashboard'),'origin':'https://example.test','bot_id':123,
            'media_retention':{**retention,'max_bytes':1}}
        provider=Provider(config);client=TestClient(create_app(config,provider,lambda raw,bot:int(raw)),base_url=config['origin'])
        headers={'origin':config['origin']}
        token=client.post('/api/session',json={'init_data':'100'},headers=headers).json()['session_token'];headers['authorization']='Bearer '+token
        page=client.get('/api/interaction',headers=headers).json();headers['x-dashboard-csrf']=page['csrf']
        if not legacy:
            # Select archive protection while an earlier unheld ASR is running.
            # Capability must not be mistaken for that original's saved policy.
            prior_data=audio(770);prior_id=str(uuid.uuid4());prior_digest=hashlib.sha256(prior_data).hexdigest()
            gate=j.root/('hold-'+prior_digest);gate.touch()
            prior_meta={'binding':binding,'id':prior_id,'audio_sha256':prior_digest,'mime':'audio/wav'}
            selection=provider.media_retention;provider.media_retention=None
            admitted=provider.conversation_voice_submit(prior_meta,prior_data)
            provider.media_retention=selection
            j.wait(lambda:(j.root/'archive-asr-calls').exists())
            assert admitted['voice'].get('preserve_original') is not True
            # Also cover the transaction race beyond the adapter's preflight.
            refused=j.read('input','voice','submit',json.dumps({**prior_meta,'preserve_original':True}),ok=False)
            assert not refused.get('ok',False),refused
            from dashboard.media_retention import RetentionUnavailable
            try:provider.conversation_voice_submit(prior_meta,prior_data)
            except RetentionUnavailable:pass
            else:raise AssertionError('An existing unheld ASR was falsely upgraded')
            prior_path=Path(str(provider.receiver['db_path'])+'.voice')/prior_id
            assert prior_path.read_bytes()==prior_data
            assert len(j.row('SELECT id FROM conversation_inputs WHERE id=?',(prior_id,)))==1
            gate.unlink()
            j.wait(lambda:provider.presentation('input status '+prior_id)['phase']=='accepted')
            j.wait(lambda:not prior_path.exists())  # Original unselected cleanup contract.
            # This synthetic UUID peer intentionally leaves its turn unresolved.
            # Retain that uncertainty across restart; do not fabricate a reply.
            j.stop();j.start();j.wait_control_socket(j.socket)
            j.packets.clear();(j.root/'archive-asr-calls').unlink()
        data=audio(550);ident=str(uuid.uuid4());digest=hashlib.sha256(data).hexdigest()
        voice_headers={**headers,'content-type':'audio/wav','x-input-binding':binding,'x-input-id':ident,'x-audio-sha256':digest}
        def upload():return client.post('/api/interaction/voice',content=data,headers=voice_headers)
        def status():
            r=client.get('/api/interaction/inputs/'+ident,headers=headers);assert r.status_code==200,r.text;return r.json()
        response=upload();path=Path(str(provider.receiver['db_path'])+'.voice')/ident
        assert path.read_bytes()==data
        if legacy:
            assert response.status_code==507,response.text
            assert j.row('SELECT count(*) FROM conversation_inputs WHERE id=?',(ident,))==[(0,)]
            assert not (j.root/'archive-asr-calls').exists()
            print('PASS older writer refuses archive deferral before native input/ASR; exact original remains protected')
            return
        assert response.status_code==200,response.text
        assert response.json()['voice']['preserve_original'] is True
        assert response.json()['media_retention']['original_retained'] is True
        j.wait(lambda:status()['phase']=='accepted')
        assert status()['media_retention']['state']=='pending' and path.read_bytes()==data
        assert upload().json()['new_input'] is False
        fillers=[]
        for n in range(128):
            filler=path.parent/('synthetic-held-'+str(n));filler.write_bytes(b'held');filler.chmod(0o600);fillers.append(filler)
        refused=str(uuid.uuid4())
        full=client.post('/api/interaction/voice',content=data,
            headers={**voice_headers,'x-input-id':refused})
        assert full.status_code==507,full.text
        assert j.row('SELECT count(*) FROM conversation_inputs WHERE id=?',(refused,))==[(0,)]
        assert not (path.parent/refused).exists() and path.read_bytes()==data
        for filler in fillers:filler.unlink()  # Only these test-owned placeholders.
        j.stop();j.start();j.wait_control_socket(j.socket)
        assert status()['voice']['preserve_original'] is True and path.read_bytes()==data
        # Even a closed/changed archive selection cannot downgrade a saved hold.
        selected=provider.media_retention;provider.media_retention=None
        assert status()['media_retention']['original_retained'] is True and path.read_bytes()==data
        provider.media_retention=selected;selected.config['max_bytes']=retention['max_bytes']
        assert status()['phase']=='accepted' and not path.exists()
        assert (selected.root/digest).read_bytes()==data
        assert (selected.root/older['audio_sha256']).read_bytes()==original
        assert (j.root/'archive-asr-calls').read_text().splitlines()==['asr']
        assert len(j.packets)==1 and not j.messages,(len(j.packets),j.messages)
        print('PASS archive-full HTTP/native ASR, matching transcript and restart keep original until exact handoff; same-ID retry, unchanged old original, one ASR/native admission; zero models')
    finally:
        if client:client.close()
        j.close()

def avatar_interrupt(binary):
    class Interrupts(Requests):
        def __init__(self):
            self.interrupts=[]
            self.hold_start=None
            self.start_seen=Event()
            self.release_start=Event()
            super().__init__(str(Path(binary).resolve()))

        def handle_extra_rpc(self,message,send):
            if (message.get('method')=='turn/start' and self.hold_start
                    and message['params'].get('clientUserMessageId')=='conversation:'+self.hold_start):
                self.start_seen.set()
                assert self.release_start.wait(timeout=12),'Synthetic native start was not released'
            if message.get('method')=='turn/interrupt':
                params=message['params']
                self.interrupts.append(params)
                send({'id':message['id'],'result':{}})
                self.broadcast(params['threadId'],'turn/completed',{
                    'turn':{'id':params['turnId'],'status':'interrupted'}})
                return True
            return super().handle_extra_rpc(message,send)

    j=Interrupts()
    client=None
    try:
        transcriber=j.root/'prepared.py'
        transcriber.write_text("""import hashlib,json,pathlib,sys,time
root=pathlib.Path(sys.argv[1])
path=pathlib.Path(sys.argv[-1])
item=json.loads((root/'prepared.json').read_text())[hashlib.sha256(path.read_bytes()).hexdigest()]
if item.get('wait'):
    (root/'transcript-held').touch()
    while not (root/'release-transcript').exists():time.sleep(.02)
print(json.dumps({'text':item['text'],'final':True}))
""")
        command=json.dumps(['/usr/bin/python3',str(transcriber),str(j.root)])
        j.config.write_text(j.config.read_text()+
            f'\n[voice]\ntranscriber_label="synthetic/prepared"\ntimeout_seconds=15\n'
            f'transcription_command={command}\n[voice.transcription_profiles.openai-live]\n'
            f'transcriber_label="synthetic/prepared"\ntranscription_command={command}\n')
        j.start();j.admit('Seed the entry only.',topic=1)
        j.wait(lambda:j.has('Initial goal turn delivered.',1));j.idle()
        j.wait_control_socket(j.socket)
        config={'receiver_config':str(j.config),'state_dir':str(j.root/'dashboard'),
                'origin':'https://example.test','bot_id':123,
                'shared_auth':{'enabled':True,'home_origin':'https://example.test','human_ref':'human:telegram:100'},
                'companion':{'enabled':True,'grants_dir':str(j.root/'grants')}}
        provider=Provider(config)
        client=TestClient(create_app(config,provider,lambda raw,bot:int(raw)),base_url=config['origin'])
        headers={'origin':config['origin']}
        token=client.post('/api/session',json={'init_data':'100'},headers=headers).json()['session_token']
        headers['authorization']='Bearer '+token
        page=client.get('/api/interaction',headers=headers).json()
        headers['x-dashboard-csrf']=page['csrf']
        binding=page['binding']

        start,_=j.submit(binding,'Existing long turn.')
        def phase(ident):
            return j.row('SELECT phase FROM conversation_inputs WHERE id=?',(ident,))[0][0]
        j.wait(lambda:phase(start['id'])=='accepted')
        active=(j.web_thread,j.web_turn)
        phrases=[('  /interrupt respondé ahora',audio(515,frames=16000)),
                 ('Comenté la palabra interrupt',audio(390)),
                 ('barra interrupt es una cita en micrófono común',audio(620)),
                 ('/interrupt captura demorada',audio(730)),
                 ('/interrupt antes de que arranque',audio(810))]
        (j.root/'prepared.json').write_text(json.dumps({
            hashlib.sha256(data).hexdigest():{'text':text,'wait':index==3}
            for index,(text,data) in enumerate(phrases)}))
        ordinary_path='/api/interaction/voice/openai-live'
        interrupt_path=ordinary_path+'/interrupt'
        def upload(path,data,ident,actor_headers=headers):
            return client.post(path,content=data,headers={**actor_headers,'content-type':'audio/wav',
                'x-input-binding':binding,'x-input-id':ident,'x-audio-sha256':hashlib.sha256(data).hexdigest()})

        mismatch=str(uuid.uuid4());mismatch_result=upload(interrupt_path,phrases[1][1],mismatch)
        assert mismatch_result.status_code==200,mismatch_result.text
        j.wait(lambda:phase(mismatch)=='retained_unsent')
        assert client.get('/api/interaction/inputs/'+mismatch,headers=headers).status_code==200
        assert (Path(str(j.root/'state.sqlite')+'.voice')/mismatch).read_bytes()==phrases[1][1]
        assert j.interrupts==[] and len(j.packets)==1
        ordinary=str(uuid.uuid4());ordinary_result=upload(ordinary_path,phrases[2][1],ordinary)
        assert ordinary_result.status_code==200,ordinary_result.text
        j.wait(lambda:phase(ordinary)=='accepted')
        assert j.interrupts==[] and j.packets[-1][0]=='turn/steer'

        explicit=str(uuid.uuid4());recording=phrases[0][1]
        native_presentation=provider.presentation
        def legacy(command):
            value=native_presentation(command)
            if command=='input voice capabilities':
                value.pop('voice_avatar_interrupt',None)
            return value
        with patch.object(provider,'presentation',side_effect=legacy):
            assert upload(interrupt_path,recording,explicit).status_code==503
        assert j.row('SELECT count(*) FROM conversation_inputs WHERE id=?',(explicit,))==[(0,)]
        assert not (Path(str(j.root/'state.sqlite')+'.voice')/explicit).exists()
        assert j.interrupts==[]
        # Exercise the deployed Home end-to-end authority, including a recording
        # larger than the ordinary JSON/control-route body limit.
        assert len(recording)>16384
        home={'origin':config['origin'],'cookie':'__Host-home='+'h'*43}
        identity={'contract':'dm.home-session/v1','origin':config['origin'],
                  'expires':int(time.time())+3600,'actor':{'kind':'human','ref':'human:telegram:100'}}
        with patch('dashboard.home_auth.identity_response',return_value=identity):
            access=client.get('/api/interaction/access',headers=home)
            assert access.status_code==200,access.text
            assert upload(interrupt_path,recording,explicit,home).status_code==403
            home['x-dashboard-csrf']=access.json()['csrf']
            assert upload(interrupt_path,recording,explicit,{**home,'origin':'https://other.test'}).status_code==403
            assert j.row('SELECT count(*) FROM conversation_inputs WHERE id=?',(explicit,))==[(0,)]
            response=upload(interrupt_path,recording,explicit,home)
            assert response.status_code==200,response.text
        j.wait(lambda:phase(explicit)=='accepted')
        assert j.interrupts==[{'threadId':active[0],'turnId':active[1]}],j.interrupts
        method,packet=j.packets[-1]
        assert method=='turn/start' and packet['threadId']==active[0]
        assert packet['clientUserMessageId']=='conversation:'+explicit
        assert 'respondé ahora' in packet['input'][0]['text']
        device_file=j.root/'device.json'
        Grants(config,provider).enroll('Fixture device',device_file,3600)
        device=read_json(device_file)
        device_headers={'origin':config['origin'],'authorization':device['authorization'],'x-dashboard-csrf':device['csrf']}
        repeated=upload(interrupt_path,recording,explicit,device_headers)
        assert repeated.status_code==200,repeated.text
        value=repeated.json()
        assert not value['new_input'] and value['phase']=='accepted'
        assert value['voice']['audio_sha256']==hashlib.sha256(recording).hexdigest()
        assert value['voice']['transcription']['capture_id']==explicit
        assert value['voice']['avatar_interrupt'] is True
        assert len(j.interrupts)==1 and len(j.packets)==3
        assert j.row('SELECT count(*) FROM original_ingress_order WHERE event_id=?',(explicit,))==[(1,)]
        j.finish(j.web_thread,j.web_turn);j.idle()

        old,_=j.submit(binding,'Turn before a delayed transcript.')
        j.wait(lambda:phase(old['id'])=='accepted')
        late=str(uuid.uuid4())
        assert upload(interrupt_path,phrases[3][1],late).status_code==200
        j.wait(lambda:(j.root/'transcript-held').exists())
        j.finish(j.web_thread,j.web_turn);j.idle()
        successor,_=j.submit(binding,'A new turn while the transcript is held.')
        j.wait(lambda:phase(successor['id'])=='accepted')
        (j.root/'release-transcript').touch()
        j.wait(lambda:phase(late)=='queued')
        assert len(j.interrupts)==1,'A delayed command must not cancel a newer execution'
        j.finish(j.web_thread,j.web_turn)
        j.wait(lambda:phase(late)=='accepted')
        assert j.packets[-1][1]['clientUserMessageId']=='conversation:'+late
        assert len(j.interrupts)==1
        j.finish(j.web_thread,j.web_turn);j.idle()
        j.hold_start=str(uuid.uuid4())
        j.submit(binding,'A submitted turn has not started yet.',ident=j.hold_start)
        assert j.start_seen.wait(timeout=5)
        prestart=str(uuid.uuid4())
        assert upload(interrupt_path,phrases[4][1],prestart).status_code==200
        j.wait(lambda:phase(prestart)=='queued')
        assert len(j.interrupts)==1,'A request without a started execution must not interrupt'
        j.release_start.set()
        j.wait(lambda:phase(j.hold_start)=='accepted')
        j.finish(j.web_thread,j.web_turn)
        j.wait(lambda:phase(prestart)=='accepted')
        assert j.packets[-1][1]['clientUserMessageId']=='conversation:'+prestart
        j.finish(j.web_thread,j.web_turn);j.idle()
        print('PASS prepared Avatar interruption, exact predecessor, no pre-start cancellation or delayed successor cancellation, paired Home and Companion authority, large WAV, unchanged ordinary steer, disagreement held and same-ID no replay; zero models')
    finally:
        j.release_start.set()
        if client:client.close()
        j.close()


if __name__=='__main__':
    if '--machine-source' in sys.argv[2:]:qualify(sys.argv[1],machine_source=True)
    elif '--legacy-default-retention' in sys.argv[2:] or '--openai-default' in sys.argv[2:]:qualify(sys.argv[1],profile=True,default=True)
    elif '--openai-profile' in sys.argv[2:]:qualify(sys.argv[1],profile=True)
    elif '--archive-hold' in sys.argv[2:]:archive_hold(sys.argv[1])
    elif '--archive-legacy' in sys.argv[2:]:archive_hold(sys.argv[1],legacy=True)
    elif '--avatar-interrupt' in sys.argv[2:]:avatar_interrupt(sys.argv[1])
    else:
        qualify(sys.argv[1],profile=True)
        qualify(sys.argv[1],profile=True,default=True)
        foreground_capture(sys.argv[1])
        avatar_interrupt(sys.argv[1])
        for reason in ('duration_limit','audio_flush_unconfirmed'):
            qualify(sys.argv[1],reason,machine_source=reason=='duration_limit')
        archive_hold(sys.argv[1])
