"""HTTP, SQLite, signature and real Unix-control journeys for the private dashboard."""
import base64
from contextlib import closing
import json
import http.server
import subprocess
import os
from pathlib import Path
import socket
import sqlite3
import sys
import tempfile
import threading
import time
import unittest
from unittest.mock import patch
from urllib.parse import urlencode

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.hazmat.primitives import serialization
from fastapi.testclient import TestClient
from dashboard.app import create_app, validate_launch
from dashboard.provider import Provider, control


class Receiver:
    def __init__(self):
        self.human = 100
        self.allowed = True
        self.failed = False
        self.resumes = []
    def authorized(self, human): return self.allowed and human == self.human
    def snapshot(self): return {'schema': 'test', 'sessions': [], 'stop': {'state':'no_operation'}}
    def close(self): pass
    def resume(self, nonce, operation):
        self.resumes.append((nonce, operation))
        if self.failed: raise TimeoutError()
        return {'state':'resuming','operation':operation}


class DashboardHTTP(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.config = {'state_dir':self.tmp.name, 'origin':'https://example.test',
                       'prefix':'/sessions', 'bot_id':123}
        os.chmod(self.tmp.name, 0o700)
        self.provider = Receiver()
        self.app = create_app(self.config,self.provider,lambda raw,bot:int(raw))
        self.client = TestClient(self.app,base_url='https://example.test')
        self.headers = {'origin':'https://example.test'}
    def tearDown(self): self.client.close(); self.tmp.cleanup()
    def login(self):
        response=self.client.post('/api/session',json={'init_data':'100'},headers=self.headers)
        self.assertEqual(response.status_code,200)
        cookie=response.headers['set-cookie']
        self.assertIn('HttpOnly',cookie);self.assertIn('Secure',cookie);self.assertIn('Path=/sessions',cookie)
        # Real reverse proxy strips the prefix upstream while browser cookie scope retains it.
        self.client.cookies.set('telecodex_dashboard',self.client.cookies.get('telecodex_dashboard'),path='/')
        return self.client.get('/api/state').json()['csrf']
    def resume(self,nonce,csrf):
        return self.client.post('/api/resume',json={'nonce':nonce,'operation':'op-A'},headers={**self.headers,'x-dashboard-csrf':csrf})
    def test_console_background_work_is_projected_bounded_or_not_at_all(self):
        from dashboard.provider import background_work
        work={'count':12,'items':[{'kind':'agent','description':'Review the parser','started_at':1800000000},
                                  {'kind':'shell','description':'Build','started_at':'later'}]}
        self.assertEqual(background_work(work),{'count':12,'items':[
            {'kind':'agent','description':'Review the parser','started_at':1800000000},
            {'kind':'shell','description':'Build','started_at':None}]})
        for invalid in (None,{'count':0,'items':[]},{'count':1,'items':[]},
                        {'count':1,'items':[{'kind':'other','description':'x'}]},
                        {'count':1,'items':[{'kind':'agent','description':'two\nlines'}]},
                        {'count':1,'items':[{'kind':'agent','description':'x'*81}]},
                        {'count':11,'items':[{'kind':'agent','description':'x'}]*11}):
            self.assertIsNone(background_work(invalid),invalid)
    def test_explicit_native_avatar_default_requires_its_configured_route_without_other_tts(self):
        self.provider.conversation_inputs=lambda *args:{'binding':'a'*64,'items':[]}
        self.provider.presentation_list=lambda *args:{'binding':'a'*64,'items':[]}
        for value,available in ((True,True),(False,False)):
            config={**self.config,'openai_live':{'default_native':value,'backend_mode':'native'}}
            with patch('dashboard.openai_live_api.install',return_value=available):
                app=create_app(config,self.provider,lambda raw,bot:int(raw))
            with TestClient(app,base_url='https://example.test') as client:
                response=client.post('/api/session',json={'init_data':'100'},headers=self.headers)
                token=response.json()['session_token']
                result=client.get('/api/interaction',headers={'authorization':'Bearer '+token}).json()
                self.assertEqual(result['avatar_voice_default'],'gpt-live-native' if value else None)
                self.assertNotEqual(result.get('voice_services_default'),'openai')
                self.assertEqual(result['can_converse_public_live_native'],available)
        for selection in ({'default_native':True},{'default_native':'true','backend_mode':'native'}):
            with patch('dashboard.openai_live_api.install',return_value=True):
                with self.assertRaises(ValueError):create_app({**self.config,'openai_live':selection},self.provider,lambda raw,bot:int(raw))

    def test_verified_image_preview_allows_local_blob_without_remote_image_sources(self):
        policy=self.client.get('/').headers['content-security-policy']
        directives=dict(part.strip().split(' ',1) for part in policy.split(';') if part.strip())
        self.assertEqual(directives['img-src'].split(), ["'self'", 'data:', 'blob:'])
        self.assertEqual(directives['connect-src'], "'self'")
        self.assertEqual(directives['default-src'], "'self'")

    def test_health_binds_maintenance_to_the_actual_voice_lock_without_stopping_other_routes(self):
        from dashboard.voice_admission import HEADER, maintenance_guard
        with maintenance_guard(self.config['state_dir']) as guard:
            health=self.client.get('/health')
            self.assertEqual(health.json(),{'ok':True})
            self.assertEqual(health.headers[HEADER],guard.header)
            self.login()

    def test_heartbeat_status_and_conditional_write_recheck_access(self):
        from dashboard.provider import ProviderUnavailable
        from dashboard.companion import permitted
        status={'schema':'telecodex.heartbeat-control/v1','admission_paused':True,
            'generation':1,'producer':{'state':'not_configured'},'executions':[]}
        self.provider.heartbeat_status=lambda:status
        def refuse(body):raise ValueError()
        self.provider.heartbeat_control=refuse
        self.assertEqual(self.client.get('/api/interaction/heartbeat').status_code,401)
        csrf=self.login()
        self.assertEqual(self.client.get('/api/interaction/heartbeat').json(),status)
        self.assertEqual(self.client.post('/api/interaction/heartbeat',json={'action':'resume','generation':1},headers={**self.headers,'x-dashboard-csrf':csrf}).status_code,409)
        self.assertTrue(permitted('GET','/api/interaction/heartbeat',scope='monitor_readonly'))
        self.assertTrue(permitted('POST','/api/interaction/heartbeat'))
        self.assertFalse(permitted('POST','/api/interaction/heartbeat',scope='monitor_readonly'))
        def revoke():self.provider.allowed=False;return status
        self.provider.heartbeat_status=revoke
        self.assertEqual(self.client.get('/api/interaction/heartbeat').status_code,401)
    def test_heartbeat_write_requires_csrf_and_preserves_unknown_outcome(self):
        from dashboard.provider import ProviderUnavailable
        calls=[]
        self.provider.heartbeat_control=lambda body:calls.append(body) or {'generation':2}
        self.assertEqual(self.client.post('/api/interaction/heartbeat',json={},headers=self.headers).status_code,401)
        csrf=self.login();body={'action':'set_paused','paused':True,'generation':1}
        self.assertEqual(self.client.post('/api/interaction/heartbeat',json=body,headers=self.headers).status_code,403)
        self.assertEqual(calls,[])
        headers={**self.headers,'x-dashboard-csrf':csrf}
        self.assertEqual(self.client.post('/api/interaction/heartbeat',json=body,headers=headers).json(),{'generation':2})
        def lost(body):calls.append(body);raise ProviderUnavailable()
        self.provider.heartbeat_control=lost
        response=self.client.post('/api/interaction/heartbeat',json=body,headers=headers)
        self.assertEqual(response.status_code,503);self.assertEqual(len(calls),2)
        def revoke(body):self.provider.allowed=False;return {'generation':3}
        self.provider.heartbeat_control=revoke
        self.assertEqual(self.client.post('/api/interaction/heartbeat',json=body,headers=headers).status_code,401)

    def test_avatar_recovery_runs_bounded_asr_before_existing_owner_completion(self):
        csrf=self.login();calls=[]
        ident='10000000-0000-4000-8000-000000000001';dialogue='20000000-0000-4000-8000-000000000002'
        raw=b'synthetic exact WAV';digest=__import__('hashlib').sha256(raw).hexdigest()
        media=Path(self.tmp.name)/ident;media.write_bytes(raw)
        helper=Path(self.tmp.name)/'synthetic_asr.py';helper.write_text('import json; print(json.dumps({"text":"Recovered original","final":True}))')
        phase=['foreground_captured']
        def prepare(metadata,data,selected):
            if selected!=dialogue or metadata['audio_sha256']!=digest or data!=raw:raise ValueError('Original changed')
            calls.append('prepare')
            current={'id':ident,'phase':phase[0],'foreground_dialogue':dialogue,'voice':{'audio_sha256':digest}}
            return {'current':current,**({'command':[sys.executable,str(helper)],'media':media,'timeout':2} if phase[0]=='foreground_captured' else {})}
        self.provider.conversation_voice_recover=prepare
        def complete(*args):calls.append('complete');phase[0]='foreground';return {'id':ident,'phase':'foreground','foreground_dialogue':dialogue,'voice':{'audio_sha256':digest}}
        self.provider.conversation_foreground_complete=complete
        headers={**self.headers,'x-dashboard-csrf':csrf,'content-type':'audio/wav','x-input-id':ident,'x-input-binding':'a'*64,'x-audio-sha256':digest,'x-foreground-dialogue':dialogue}
        self.assertEqual(self.client.post('/api/interaction/voice/recover',content=raw,headers=self.headers).status_code,403)
        self.assertEqual(self.client.post('/api/interaction/voice/recover',content=raw,headers={**headers,'x-audio-sha256':'b'*64}).status_code,400)
        self.assertEqual(calls,[])
        self.assertEqual(self.client.post('/api/interaction/voice/recover',content=raw,headers=headers).json()['phase'],'foreground')
        self.assertEqual(calls,['prepare','complete'])
        self.assertEqual(self.client.post('/api/interaction/voice/recover',content=raw,headers=headers).json()['phase'],'foreground')
        self.assertEqual(calls,['prepare','complete','prepare'],'Completed retry reads only')
        phase[0]='preparing'
        self.assertEqual(self.client.post('/api/interaction/voice/recover',content=raw,headers=headers).json()['phase'],'preparing')
        self.assertEqual(calls.count('complete'),1)

    def test_avatar_recovery_keeps_stored_scope_and_admits_local_only_exactly(self):
        import sqlite3,hashlib
        from dashboard.provider import ProviderUnavailable
        db=Path(self.tmp.name)/'recovery.sqlite3';conn=sqlite3.connect(db)
        conn.execute('CREATE TABLE conversation_inputs(id TEXT)');conn.commit();conn.close()
        provider=Provider.__new__(Provider);provider.human=100
        base=['/usr/bin/python3','/synthetic/interaction_asr.py','--binding','/synthetic/adapter.json']
        binding=Path(self.tmp.name)/'live-reader.json';binding.write_text(json.dumps({'provider':'live-result'}));binding.chmod(0o600)
        live=['/usr/bin/python3','/live/interaction_asr.py','--binding',str(binding)]
        provider.receiver={'db_path':str(db),'voice':{'transcription_command':base,'completed_transcription_command':base+['--completed-only'],'timeout_seconds':2,
            'transcription_profiles':{'previous-live':{'transcription_command':live,'completed_transcription_command':live+['--completed-only']}}}}
        provider.assert_binding=lambda:None;provider.authorized=lambda human:human==100
        provider.presentation=lambda command:{'binding':'a'*64}
        records={};admissions=[]
        provider.conversation_input_status=lambda ident:records[ident]
        def admit(meta,data,**kwargs):
            admissions.append(kwargs);ident=meta['id'];current={'id':ident,'phase':'foreground_captured','foreground_dialogue':kwargs['foreground_dialogue'],'voice':{'audio_sha256':meta['audio_sha256'],'transcription_profile':meta.get('transcription_profile')}}
            records[ident]=current
            with sqlite3.connect(db) as conn:conn.execute('INSERT INTO conversation_inputs VALUES(?)',(ident,))
            return current
        provider.conversation_voice_submit=admit
        raw=b'exact synthetic original';meta={'id':'10000000-0000-4000-8000-000000000001','binding':'a'*64,'mime':'audio/wav','audio_sha256':hashlib.sha256(raw).hexdigest()};dialogue='20000000-0000-4000-8000-000000000002'
        plan=provider.conversation_voice_recover(meta,raw,dialogue)
        self.assertEqual(admissions,[{'foreground_dialogue':dialogue,'defer_foreground':True}])
        self.assertEqual(plan['media'].read_bytes(),raw);self.assertEqual(plan['timeout'],2)
        self.assertEqual(plan['command'],live+['--completed-only'],'Retry cannot run the base file ASR')
        self.assertEqual(provider.conversation_voice_recover(meta,raw,dialogue)['media'],plan['media'])
        self.assertEqual(len(admissions),1,'Stored identity is not admitted twice or changed to ordinary input')
        binding.write_text(json.dumps({'provider':'openai','key_file':'/synthetic/forbidden'}))
        with self.assertRaises(ProviderUnavailable):provider.conversation_voice_recover(meta,raw,dialogue)
        binding.write_text(json.dumps({'provider':'live-result'}))
        records[meta['id']]['voice'].pop('transcription_profile')
        self.assertEqual(provider.conversation_voice_recover(meta,raw,dialogue)['command'],base+['--completed-only'])
        provider.receiver['voice'].pop('completed_transcription_command')
        with self.assertRaises(ProviderUnavailable):provider.conversation_voice_recover(meta,raw,dialogue)
        provider.receiver['voice']['completed_transcription_command']=base+['--completed-only']
        for changed in (dict(meta,audio_sha256='b'*64),dict(meta,binding='b'*64)):
            with self.assertRaises((ValueError,ProviderUnavailable)):provider.conversation_voice_recover(changed,raw,dialogue)
        with self.assertRaises(ValueError):provider.conversation_voice_recover(meta,raw,meta['id'])
        records[meta['id']]['phase']='foreground'
        self.assertNotIn('command',provider.conversation_voice_recover(meta,raw,dialogue),'Completed originals do not run ASR')
        records[meta['id']]['phase']='preparing'
        self.assertNotIn('command',provider.conversation_voice_recover(meta,raw,dialogue),'An already active completion is observed only')

    def test_explicit_openai_recording_route_refuses_missing_configuration_and_keeps_pin(self):
        from dashboard.companion import permitted
        csrf=self.login();retained=[]
        self.provider.conversation_voice_submit=lambda meta,data,*,paired: retained.append((meta,data)) or {'id':meta['id'],'phase':'preparing'}
        self.provider.receiver={'voice':{}}
        headers={**self.headers,'x-dashboard-csrf':csrf,'content-type':'audio/webm',
                 'x-input-binding':'a'*64,'x-input-id':'10000000-0000-4000-8000-000000000001','x-audio-sha256':'b'*64}
        path='/api/interaction/voice/openai'
        self.assertTrue(permitted('POST',path))
        self.assertFalse(permitted('POST',path,'monitor_readonly'))
        self.assertEqual(self.client.post(path,content=b'original',headers=headers).status_code,409)
        self.assertEqual(retained,[])
        self.provider.receiver['voice']['transcription_profiles']={'openai':{}}
        self.assertEqual(self.client.post(path,content=b'original',headers={**headers,'x-dashboard-csrf':'wrong'}).status_code,403)
        self.assertEqual(self.client.post(path,content=b'original',headers=headers).status_code,200)
        self.assertEqual(retained[-1][0]['transcription_profile'],'openai')
        self.assertEqual(retained[-1][1],b'original')
        self.assertEqual(self.client.post(path+'/limited',content=b'original',headers=headers).status_code,400)
        self.assertEqual(self.client.post(path+'/limited',content=b'original',headers={**headers,'x-recording-stop':'duration_limit'}).status_code,200)
        self.assertEqual(retained[-1][0]['transcription_profile'],'openai')
        self.assertEqual(retained[-1][0]['capture_stop'],'duration_limit')
        self.provider.receiver['voice']['transcription_profiles']['previous']={}
        self.assertEqual(self.client.post('/api/interaction/voice/previous',content=b'original',headers=headers).status_code,200)
        self.assertEqual(retained[-1][0]['transcription_profile'],'previous')
        self.assertEqual(self.client.post('/api/interaction/voice',content=b'original',headers=headers).status_code,200)
        self.assertNotIn('transcription_profile',retained[-1][0])
        for selected in ('openai-live','previous-live'):
            path='/api/interaction/voice/'+selected
            self.assertTrue(permitted('POST',path));self.assertFalse(permitted('POST',path,'monitor_readonly'))
            self.provider.receiver['voice']['transcription_profiles'][selected]={}
            self.assertEqual(self.client.post(path,content=b'original',headers=headers).status_code,200)
            self.assertEqual(retained[-1][0]['transcription_profile'],selected)


    def test_voice_playback_context_is_bounded_advisory_metadata(self):
        csrf=self.login();retained=[]
        self.provider.conversation_voice_submit=lambda metadata,data,*,paired: retained.append((metadata,data)) or {'id':metadata['id'],'phase':'preparing'}
        hint={'source':'native:7','revision':'a'*64,'segment_offset':240,'position_millis':3700,'duration_millis':12000,'state':'interrupted'}
        headers={**self.headers,'x-dashboard-csrf':csrf,'content-type':'audio/webm','x-input-binding':'a'*64,'x-input-id':'10000000-0000-4000-8000-000000000001','x-audio-sha256':'b'*64,'x-playback-context':json.dumps(hint)}
        response=self.client.post('/api/interaction/voice',content=b'synthetic',headers=headers)
        self.assertEqual(response.status_code,200);self.assertEqual(retained[0][0]['playback'],hint);self.assertEqual(retained[0][1],b'synthetic')
        limited=self.client.post('/api/interaction/voice/limited',content=b'synthetic',headers={**headers,'x-recording-stop':'duration_limit'})
        self.assertEqual(limited.status_code,200)
        self.assertEqual(retained[-1][0]['capture_stop'],'duration_limit')
        interrupted=self.client.post('/api/interaction/voice/limited',content=b'synthetic',headers={**headers,'x-recording-stop':'audio_flush_unconfirmed'})
        self.assertEqual(interrupted.status_code,200)
        self.assertEqual(retained[-1][0]['capture_stop'],'audio_flush_unconfirmed')
        self.assertEqual(self.client.post('/api/interaction/voice/limited',content=b'synthetic',headers=headers).status_code,400)
        self.assertEqual(self.client.post('/api/interaction/voice/limited',content=b'synthetic',headers={**headers,'x-recording-stop':'complete'}).status_code,400)

        for invalid in (dict(hint,position_millis=True),dict(hint,state='heard'),dict(hint,segment_offset=-1),dict(hint,source='native:0'),dict(hint,source='native:01'),dict(hint,source='native:9223372036854775808'),dict(hint,other='not supported')):
            self.assertEqual(self.client.post('/api/interaction/voice',content=b'synthetic',headers={**headers,'x-playback-context':json.dumps(invalid)}).status_code,400)
        self.assertEqual(len(retained),3,'Only the three valid recordings reach retaining/dispatch; malformed metadata must fail first')
        self.assertEqual(self.client.post('/api/interaction/voice',content=b'synthetic',headers={**headers,'x-playback-context':' '*2049}).status_code,400)
        with self.assertRaises(ValueError):Provider.check_playback(dict(hint,duration_millis=0))
        Provider.check_playback(dict(hint,duration_millis=None))

    def test_installable_manifest_and_authenticated_event_stream(self):
        manifest=self.client.get('/manifest.webmanifest')
        self.assertEqual(manifest.status_code,200)
        value=manifest.json()
        self.assertEqual(value['display'],'standalone')
        self.assertEqual(value['scope'],'/sessions/')
        self.assertEqual(value['start_url'],'/sessions/?view=conversation&client=standalone')
        for icon in value['icons']:
            name=icon['src'].rsplit('/',1)[-1]
            self.assertTrue(self.client.get('/assets/'+name).content.startswith(b'\x89PNG'))
        shell=self.client.get('/?view=conversation&client=standalone').text
        self.assertIn('rel="manifest"',shell)
        self.assertNotIn('telegram.org/js',shell)
        self.assertEqual(self.client.get('/api/interaction/events').status_code,401)
        self.login()
        self.provider.receiver={'db_path':str(Path(self.tmp.name)/'source.db')}
        async def events(paths, subscriptions, **_):
            self.assertEqual(paths,[Path(self.tmp.name)/'source.db'])
            self.assertEqual(set(subscriptions),{'conversation'})
            self.assertTrue(callable(subscriptions['conversation']))
            yield {'conversation'}
            yield set()
        with patch('dashboard.live.changes',events):
            response=self.client.get('/api/interaction/events')
        self.assertEqual(response.status_code,200)
        self.assertEqual(response.headers['x-accel-buffering'],'no')
        self.assertEqual(response.text,'data: {"changes": ["conversation"]}\n\n: keepalive\n\n')
        # The stream is named only when it has something new; what a notice came
        # too early for, or a lost look, is told at the next heartbeat.
        seen=iter([(1,7),(1,7),(2,7),sqlite3.OperationalError('Synthetic busy store'),(3,8),(3,8),(4,9),(4,9)])
        class Look:
            closed=0
            def __call__(self):
                value=next(seen)
                if isinstance(value,Exception):raise value
                return value
            def close(self):Look.closed+=1
        async def notices(paths, subscriptions, **_):
            yield {'conversation'}
            yield {'alerts'}
            for _ in range(2):yield {'conversation'}
            for _ in range(2):yield set()
            yield set()
            yield set()
        self.provider.stream_look=Look
        with patch('dashboard.live.changes',notices):
            response=self.client.get('/api/interaction/events')
        self.assertEqual([json.loads(line[6:])['changes'] if line.startswith('data') else line for line in response.text.split('\n\n') if line],
            [['conversation','stream'],['alerts'],['conversation'],['conversation'],['conversation','stream'],': keepalive',['conversation','stream'],': keepalive'])
        self.assertEqual(Look.closed,1)
        self.assertEqual(self.provider.resumes,[])

    def test_public_live_browser_transport_is_served_as_an_asset(self):
        response=self.client.get('/assets/openai-live.js')
        self.assertEqual(response.status_code,200)
        self.assertEqual(response.content,(Path(__file__).resolve().parents[1]/'dashboard/web/openai-live.js').read_bytes())
        self.assertEqual(self.client.get('/assets/not-a-public-asset.js').status_code,404)

    def test_private_data_and_actions_require_signed_allowed_owner(self):
        self.assertEqual(self.client.get('/api/state').status_code,401)
        self.assertEqual(self.client.post('/api/session',json={'init_data':'101'},headers=self.headers).status_code,403)
        csrf=self.login()
        self.assertEqual(self.client.get('/api/state').status_code,200)
        self.assertEqual(self.resume('action-123456789012','wrong').status_code,403)
        self.provider.allowed=False
        self.assertEqual(self.client.get('/api/state').status_code,401)
        self.assertEqual(self.resume('action-123456789012',csrf).status_code,401)
        self.assertEqual(self.provider.resumes,[])
    def test_conversation_header_names_are_presentation_and_escaped(self):
        app = create_app({**self.config, 'daimon_name':'CompAII <source>'}, self.provider, lambda raw,bot:int(raw))
        with TestClient(app, base_url='https://example.test') as client:
            text=client.get('/?view=conversation&client=standalone').text
            self.assertIn('id="conversation-daimon">CompAII &lt;source&gt;</span>',text)
            self.assertNotIn('DAIMON <span',text)
            self.assertEqual(text.count('id="conversation-account"'),1)
            self.assertIn('id="conversation-account" hidden',text)
        for value in ('', 'x'*81, 'name\nother', 123):
            with self.assertRaises(ValueError):
                create_app({**self.config,'daimon_name':value},self.provider)

    def test_origin_body_bounds_no_path_override_and_public_shell(self):
        self.assertEqual(self.client.get('/').status_code,200)
        self.assertEqual(self.client.get('/assets/app.js').status_code,200)
        self.assertEqual(self.client.get('/assets/voice-mode.js').status_code,200)
        self.assertEqual(self.client.get('/assets/space-grotesk-latin.woff2').status_code,200)
        self.assertIn('SIL',self.client.get('/assets/OFL.txt').text)
        self.assertEqual(self.client.get('/assets/app.py').status_code,404)
        self.assertEqual(self.client.post('/api/session',json={'init_data':'100'}).status_code,403)
        self.assertEqual(self.client.post('/api/session',content=b'x'*16385,headers=self.headers).status_code,413)
        csrf=self.login()
        self.assertEqual(self.client.post('/api/resume',json={'nonce':'action-123456789012','operation':'op-A','path':'/other'},headers={**self.headers,'x-dashboard-csrf':csrf}).status_code,400)
        self.assertEqual(self.provider.resumes,[])
    def test_paired_origin_keeps_owner_signature_and_action_boundaries(self):
        app = create_app({**self.config, 'additional_origins':['https://pair.example.test']},
                         self.provider, lambda raw,bot:int(raw))
        with TestClient(app,base_url='https://pair.example.test') as client:
            headers={'origin':'https://pair.example.test'}
            self.assertEqual(client.post('/api/session',json={'init_data':'101'},headers=headers).status_code,403)
            self.assertEqual(client.post('/api/session',json={'init_data':'100'},headers={'origin':'https://foreign.example.test'}).status_code,403)
            opened=client.post('/api/session',json={'init_data':'100'},headers=headers)
            self.assertEqual(opened.status_code,200)
            auth={'authorization':'Bearer '+opened.json()['session_token']}
            state=client.get('/api/state',headers=auth)
            self.assertEqual(state.status_code,200)
            self.assertEqual(client.post('/api/resume',json={'nonce':'origin-123456789012','operation':'op-A'},headers={**headers,**auth}).status_code,403)
            self.assertEqual(self.provider.resumes,[])
        for bad in (['https://pair.example.test/path'], ['https://pair.example.test:invalid'],
                    ['https://user@pair.example.test'], ['https://pair.example.test?secret=x'],
                    ['https://pair.example.test'] * 9, 'https://pair.example.test', [None]):
            with self.assertRaises(ValueError):create_app({**self.config,'additional_origins':bad},self.provider)

    def test_no_route_stops_everything(self):
        csrf=self.login()
        response=self.client.post('/api/stop',json={'nonce':'action-123456789012'},headers={**self.headers,'x-dashboard-csrf':csrf})
        self.assertIn(response.status_code,(404,405))
        self.assertIn('/stop all in Telegram',self.client.get('/').text)
        self.assertEqual(self.provider.resumes,[])
    def test_ambiguous_acceptance_and_crash_intent_are_not_replayed(self):
        csrf=self.login();self.provider.failed=True;nonce='ambiguous-123456789012'
        def resume(selected):
            return self.client.post('/api/resume',json={'nonce':selected,'operation':'op-A'},
                headers={**self.headers,'x-dashboard-csrf':csrf}).json()
        self.assertEqual(resume(nonce)['state'],'unconfirmed')
        self.assertEqual(resume(nonce)['state'],'unconfirmed')
        self.assertEqual(self.provider.resumes,[(nonce,'op-A')])
    def test_revocation_during_snapshot_denies_response(self):
        self.login()
        def revoke(): self.provider.allowed=False;return {'private':'hidden'}
        self.provider.snapshot=revoke
        response=self.client.get('/api/state')
        self.assertEqual(response.status_code,401);self.assertNotIn('hidden',response.text)

    def test_resume_intent_is_scoped_durable_and_not_replayed(self):
        csrf=self.login();nonce='resume-123456789012'
        def resume(operation='op-A', origin=True):
            return self.client.post('/api/resume',json={'nonce':nonce,'operation':operation},
                headers={**(self.headers if origin else {}),'x-dashboard-csrf':csrf})
        self.assertEqual(resume(origin=False).status_code,403)
        self.assertEqual(self.client.post('/api/resume',json={'nonce':nonce,'operation':'op-A'},headers=self.headers).status_code,403)
        self.assertEqual(resume('../foreign').status_code,400)
        self.assertEqual(self.provider.resumes,[])
        self.assertEqual(resume().json()['state'],'resuming')
        self.assertEqual(resume().json()['state'],'resuming')
        self.client.close()
        self.client=TestClient(create_app(self.config,self.provider,lambda raw,bot:int(raw)),base_url='https://example.test')
        csrf=self.login()
        self.assertEqual(resume().json()['state'],'resuming')
        self.assertEqual(self.provider.resumes,[(nonce,'op-A')])
        self.provider.failed=True
        self.assertEqual(resume('op-B').json()['state'],'unconfirmed')
        self.assertEqual(resume('op-B').json()['state'],'unconfirmed')
        self.assertEqual(self.provider.resumes,[(nonce,'op-A'),(nonce,'op-B')])
        self.provider.allowed=False
        self.assertEqual(resume().status_code,401)

    def test_cookie_restricted_webview_session_and_stop_survive_service_restart(self):
        response=self.client.post('/api/session',json={'init_data':'100'},headers=self.headers)
        self.assertEqual(response.status_code,200)
        token=response.json()['session_token']
        self.assertRegex(token,r'^[A-Za-z0-9_-]{43}$')
        self.client.cookies.clear()  # This is the restricted WebView boundary.
        denied=self.client.get('/api/state')
        self.assertEqual(denied.status_code,401)
        self.assertEqual(denied.json()['detail'],'Open the dashboard from this bot in Telegram')
        auth={'authorization':'Bearer '+token}
        state=self.client.get('/api/state',headers=auth)
        self.assertEqual(state.status_code,200)
        csrf=state.json()['csrf'];nonce='webview-123456789012'
        def submit():
            return self.client.post('/api/resume',json={'nonce':nonce,'operation':'op-A'},headers={**self.headers,**auth,'x-dashboard-csrf':csrf})
        self.assertEqual(self.client.post('/api/resume',json={'nonce':nonce,'operation':'op-A'},headers={**self.headers,**auth}).status_code,403)
        self.assertEqual(self.client.post('/api/resume',json={'nonce':nonce,'operation':'op-A'},headers={**auth,'x-dashboard-csrf':csrf}).status_code,403)
        self.assertEqual(submit().status_code,202)
        self.client.close()
        self.client=TestClient(create_app(self.config,self.provider,lambda raw,bot:int(raw)),base_url='https://example.test')
        self.assertEqual(self.client.get('/api/state',headers=auth).status_code,200)
        self.assertEqual(submit().json()['state'],'resuming')
        self.assertEqual(self.provider.resumes,[(nonce,'op-A')])
        # Hashes only: opaque credentials are never retained verbatim in SQLite.
        self.assertNotIn(token,(Path(self.tmp.name)/'dashboard.sqlite3').read_bytes().decode(errors='ignore'))
        self.provider.allowed=False
        self.assertEqual(self.client.get('/api/state',headers=auth).status_code,401)
        self.assertEqual(submit().status_code,401)

    def test_explicit_session_headers_are_bound_expiring_and_cannot_downgrade(self):
        response=self.client.post('/api/session',json={'init_data':'100'},headers=self.headers)
        token=response.json()['session_token']
        self.client.cookies.set('telecodex_dashboard',token,path='/')
        self.assertEqual(self.client.get('/api/state').status_code,200)
        for header in ['Basic '+token,'Bearer short','Bearer '+'a'*43,'Bearer '+token+', Bearer '+token]:
            self.assertEqual(self.client.get('/api/state',headers={'authorization':header}).status_code,401)
        self.assertEqual(self.client.get('/api/state',headers=[('authorization','Bearer '+token),('authorization','Bearer '+token)]).status_code,401)
        changed=Receiver();changed.receiver_bytes=b'changed receiving grant'
        with TestClient(create_app(self.config,changed,lambda raw,bot:int(raw)),base_url='https://example.test') as other:
            self.assertEqual(other.get('/api/state',headers={'authorization':'Bearer '+token}).status_code,401)
        with TestClient(create_app({**self.config,'bot_id':124},self.provider,lambda raw,bot:int(raw)),base_url='https://example.test') as other:
            self.assertEqual(other.get('/api/state',headers={'authorization':'Bearer '+token}).status_code,401)
        with closing(sqlite3.connect(Path(self.tmp.name)/'dashboard.sqlite3')) as db:
            db.execute('UPDATE sessions SET expires=?',(time.time()-1,));db.commit()
        self.assertEqual(self.client.get('/api/state',headers={'authorization':'Bearer '+token}).status_code,401)

    def test_receiving_revocation_during_bearer_read_denies_response(self):
        response=self.client.post('/api/session',json={'init_data':'100'},headers=self.headers)
        self.client.cookies.clear()
        def revoke(): self.provider.allowed=False;return {'private':'hidden'}
        self.provider.snapshot=revoke
        response=self.client.get('/api/state',headers={'authorization':'Bearer '+response.json()['session_token']})
        self.assertEqual(response.status_code,401);self.assertNotIn('hidden',response.text)


class MenuOperator(unittest.TestCase):
    def test_actual_http_menu_receipt_rollback_scope_and_unsafe_state(self):
        with tempfile.TemporaryDirectory() as temporary:
            root=Path(temporary);root.chmod(0o700)
            calls=[];menu={'type':'commands'}
            class Handler(http.server.BaseHTTPRequestHandler):
                def do_POST(self):
                    nonlocal menu
                    method=self.path.rsplit('/',1)[-1]
                    data=json.loads(self.rfile.read(int(self.headers['content-length'])))
                    calls.append((method,data))
                    if method=='getMe':result={'id':123,'username':'TestBot'}
                    elif method=='getChatMenuButton':result=menu
                    elif method=='setChatMenuButton':menu=data['menu_button'];result=True
                    else:raise ValueError(method)
                    raw=json.dumps({'ok':True,'result':result}).encode()
                    self.send_response(200);self.end_headers();self.wfile.write(raw)
                def log_message(self,*args):pass
            server=http.server.ThreadingHTTPServer(('127.0.0.1',0),Handler)
            threading.Thread(target=server.serve_forever,daemon=True).start()
            try:
                token=root/'token';token.write_text('synthetic-token');token.chmod(0o600)
                receiver=root/'receiver.toml'
                receiver.write_text(f'[telegram]\nbot_token_file="{token}"\napi_base="http://127.0.0.1:{server.server_port}"\n[session_control]\nhuman_id=100\n')
                config=root/'dashboard.toml'
                config.write_text(f'receiver_config="{receiver}"\nstate_dir="{root}"\norigin="https://example.test"\nprefix="/sessions"\nbot_id=123\nbot_username="TestBot"\n')
                def run(operation):
                    return subprocess.run([sys.executable,'-B','-m','dashboard.operator','--config',str(config),operation],capture_output=True,text=True,cwd=Path(__file__).resolve().parents[1])
                self.assertEqual(run('publish-menu').returncode,0)
                self.assertEqual(menu['text'],'Sessions')
                receipt=json.loads((root/'menu-before.json').read_text())
                self.assertEqual(receipt['binding']['human'],100)
                self.assertEqual(receipt['menu'],{'type':'commands'})
                self.assertEqual(run('restore-menu').returncode,0)
                self.assertEqual(menu,{'type':'commands'})
                plain_config = config.read_text()
                config.write_text(plain_config + 'launcher_url="https://pair.example.test/apps/"\n')
                self.assertEqual(run('publish-menu').returncode,0)
                self.assertEqual(menu,{'type':'web_app','text':'Apps','web_app':{'url':'https://pair.example.test/apps/'}})
                self.assertEqual(run('restore-menu').returncode,0)
                self.assertEqual(menu,{'type':'commands'})
                invalid_before=sum(method=='setChatMenuButton' for method,_ in calls)
                for url in ('https://t.me/OtherBot/matrix','https://user@pair.example.test/apps/', 'https://pair.example.test:invalid/apps/'):
                    config.write_text(plain_config + 'launcher_url='+json.dumps(url)+'\n')
                    self.assertNotEqual(run('publish-menu').returncode,0)
                self.assertEqual(sum(method=='setChatMenuButton' for method,_ in calls),invalid_before)
                config.write_text(plain_config)

                config.write_text(plain_config + 'miniapp_short_name="sessions"\n')
                self.assertEqual(run('publish-menu').returncode,0)
                self.assertEqual(menu['web_app']['url'],'https://t.me/TestBot/sessions?mode=compact')
                self.assertEqual(run('restore-menu').returncode,0)
                self.assertEqual(menu,{'type':'commands'})
                before=sum(method=='setChatMenuButton' for method,_ in calls)
                for invalid in ['', '../another', 'sessions?startapp=other', 'a'*65]:
                    config.write_text(plain_config + f'miniapp_short_name={json.dumps(invalid)}\n')
                    self.assertNotEqual(run('publish-menu').returncode,0)
                self.assertEqual(sum(method=='setChatMenuButton' for method,_ in calls),before)
                # A bad current selection must not obstruct a scoped rollback.
                self.assertEqual(run('restore-menu').returncode,0)
                config.write_text(plain_config)
                receiver.write_text(receiver.read_text().replace('human_id=100','human_id=101'))
                before=sum(method=='setChatMenuButton' for method,_ in calls)
                self.assertNotEqual(run('restore-menu').returncode,0)
                self.assertEqual(sum(method=='setChatMenuButton' for method,_ in calls),before)
                receiver.write_text(receiver.read_text().replace('human_id=101','human_id=100'))
                (root/'menu-before.json').unlink();(root/'menu-before.json').symlink_to(token)
                self.assertNotEqual(run('publish-menu').returncode,0)
                self.assertEqual(token.read_text(),'synthetic-token')
            finally:server.shutdown();server.server_close()


class SignedLaunch(unittest.TestCase):
    def test_independently_signed_menu_payload_and_tampering_policy(self):
        key=Ed25519PrivateKey.generate()
        public=key.public_key().public_bytes(serialization.Encoding.Raw,serialization.PublicFormat.Raw)
        def raw(age=0):
            pairs={'auth_date':str(int(time.time())-age),'user':json.dumps({'id':100,'first_name':'Human'})}
            message='123:WebAppData\n'+'\n'.join(f'{k}={v}' for k,v in sorted(pairs.items()))
            pairs['signature']=base64.urlsafe_b64encode(key.sign(message.encode())).decode().rstrip('=')
            pairs['hash']='0'*64
            return urlencode(pairs)
        # Independent fixture key only, never selected by production requests/config.
        with patch('init_data_py.validation._resolve_public_key',return_value=public):
            valid=raw();self.assertEqual(validate_launch(valid,123),100)
            for invalid,bot in [(valid+'&auth_date=0',123),(raw(400),123),(raw(-60),123),
                                (valid.replace('Human','Other'),123),(valid,124)]:
                with self.assertRaises(ValueError):validate_launch(invalid,bot)


class NativeMetadata:
    def status(self, tid): return {'type':'active' if tid=='root' else 'idle'}
    def rpc(self,method,params): return {'goal': {'threadId':params['threadId'],'status':'paused','objective':'Retained objective'}}
    def close(self): pass


class ProviderIO(unittest.TestCase):
    def test_heartbeat_exact_controls_never_downgrade_or_retry(self):
        from dashboard.provider import ProviderUnavailable
        p=Provider.__new__(Provider);p.human=100
        p.receiver={'session_control':{'socket_path':'unused'}}
        p.assert_binding=lambda:None;p.authorized=lambda human:True
        current={'schema':'telecodex.heartbeat-control/v1','generation':4,'admission_paused':True,
            'controls':{'schema':'telecodex.heartbeat-controls/v1','conditional_global':True,
                'conditional_lane':True,'actions':['set_paused','set_lane_paused']},
            'lanes':{'messaging':{'generation':2,'paused':True,'supported':True}}}
        p.heartbeat_status=lambda:current
        body={'action':'set_lane_paused','lane':'messaging','paused':False,'generation':2,'global_generation':4}
        with patch('dashboard.provider.control',return_value=current) as send:
            p.heartbeat_control(body)
            self.assertEqual(send.call_args.args[2],'heartbeat resume-lane messaging 4 2')
            p.heartbeat_control({'action':'set_paused','paused':True,'generation':4})
            self.assertEqual(send.call_args.args[2],'heartbeat pause 4')
            for wrong in [{**body,'global_generation':3},{**body,'generation':1},{**body,'lane':'sensory'},
                    {**body,'paused':1},{**body,'generation':True},{**body,'extra':'x'}]:
                with self.assertRaises(ValueError):p.heartbeat_control(wrong)
            self.assertEqual(send.call_count,2)
            current['controls']={}
            with self.assertRaises(ProviderUnavailable):p.heartbeat_control(body)
            self.assertEqual(send.call_count,2)
        current['controls']={'schema':'telecodex.heartbeat-controls/v1','conditional_lane':True,'actions':['set_lane_paused']}
        with patch('dashboard.provider.control',side_effect=ProviderUnavailable()) as send:
            with self.assertRaises(ProviderUnavailable):p.heartbeat_control(body)
            self.assertEqual(send.call_count,1)

    def test_integrator_message_reference_is_context_only_and_bounded(self):
        for source in ('native:1','native:9223372036854775807'):
            Provider.check_reply({'source':source,'revision':'a'*64,'context_only':True})
        for source in ('native:0','native:01','native:-1','native:9223372036854775808','native:abc'):
            with self.assertRaises(ValueError):Provider.check_reply({'source':source,'revision':'a'*64,'context_only':True})
        # Worker updates use native originals as routing references. The native
        # reader verifies worker kind, exact revision and owned current target.
        for source in ('native:1','native:9223372036854775807'):
            Provider.check_reply({'source':source,'revision':'a'*64})
        for source in ('native:0','native:01','native:-1','native:9223372036854775808','native:abc'):
            with self.assertRaises(ValueError):Provider.check_reply({'source':source,'revision':'a'*64})

    def test_worker_update_voice_reaches_retention_with_exact_routing_reference(self):
        import hashlib
        data=b'bounded synthetic recording'
        reference={'source':'native:42','revision':'a'*64}
        metadata={'id':'10000000-0000-4000-8000-000000000001',
                  'binding':'b'*64,'audio_sha256':hashlib.sha256(data).hexdigest(),
                  'mime':'audio/wav','reply':reference}
        self.provider.receiver['voice']=True
        calls=[]
        with patch.object(self.provider,'assert_binding'), \
             patch.object(self.provider,'check_files_original'), \
             patch.object(self.provider,'check_visual_original'), \
             patch.object(self.provider,'decorate_input',side_effect=lambda value:value), \
             patch.object(self.provider,'retire_voice_capture'), \
             patch.object(self.provider,'presentation',side_effect=lambda command:calls.append(command) or {'phase':'preparing'}):
            self.provider.conversation_voice_submit(metadata,data)
        retained=Path(str(self.db)+'.voice')/metadata['id']
        self.assertEqual(retained.read_bytes(),data)
        self.assertEqual(len(calls),1)
        submitted=json.loads(calls[0].removeprefix('input voice submit '))
        self.assertEqual(submitted['reply'],reference)
        self.assertNotIn('context_only',submitted['reply'],
                         'Explicit worker reply must keep its destination, not become integrator-only context')

    def setUp(self):
        self.tmp=tempfile.TemporaryDirectory();self.root=Path(self.tmp.name);self.root.chmod(0o700)
        self.db=self.root/'bridge.sqlite'
        with closing(sqlite3.connect(self.db)) as db:
            db.executescript('''CREATE TABLE users(tg_user_id INTEGER,allowed INTEGER);
                INSERT INTO users VALUES(100,1),(101,1);
                CREATE TABLE sessions(id INTEGER,chat_id INTEGER,thread_id INTEGER,session_title TEXT,
                    codex_thread_id TEXT,busy INTEGER,updated_at TEXT,creator_user_id INTEGER);
                INSERT INTO sessions VALUES(1,100,7,'Owned','root',1,'now',100),(2,101,8,'Foreign','foreign',1,'now',101);
                CREATE TABLE stop_operations(id TEXT,human INTEGER,phase TEXT,document TEXT);''')
        native=self.root/'native';(native/'sessions').mkdir(parents=True)
        self.rollout=native/'sessions'/'root.jsonl'
        self.rollout.write_text(json.dumps({'type':'session_meta','payload':{'id':'root'}})+'\n')
        self.rollout.chmod(0o600)
        with closing(sqlite3.connect(native/'state_5.sqlite')) as db:
            db.execute('CREATE TABLE threads(id TEXT,rollout_path TEXT,archived INTEGER,source TEXT,agent_nickname TEXT)')
            db.execute('INSERT INTO threads VALUES(?,?,0,?,?)',('root',str(self.rollout),'"cli"','Parent'))
            for child,parent in [('child','root'),('grandchild','child'),('foreign-child','foreign')]:
                db.execute('INSERT INTO threads VALUES(?,?,0,?,?)',(child,'',json.dumps({'subagent':{'thread_spawn':{'parent_thread_id':parent}}}),child))
            db.commit()
        receiver=self.root/'receiver.toml';receiver.write_text(f'db_path="{self.db}"\n[codex]\nbinary="codex"\n[session_control]\nhuman_id=100\nsocket_path="{self.root}/control.sock"\n')
        self.provider=Provider({'receiver_config':str(receiver),'native_home':str(native),'bot_username':'TestBot','storage':{'Host':'/'}})
        self.provider.native=NativeMetadata()
    def tearDown(self):self.provider.close();self.tmp.cleanup()
    def test_native_binding_scope_nested_tree_goal_and_host_data(self):
        result=self.provider.snapshot()
        self.assertEqual([s['title'] for s in result['sessions']],['Owned'])
        node=result['sessions'][0]
        self.assertEqual(node['goal']['status'],'paused')
        self.assertEqual([c['title'] for c in node['children']],['child','grandchild'])
        self.assertNotIn('foreign',json.dumps(result))
        self.assertGreater(result['host']['memory_total'],0)
        self.assertNotIn('rollout_path',json.dumps(result))
        self.assertFalse(self.provider.authorized(101));self.assertFalse(self.provider.authorized(999))
    def test_current_owned_titles_replace_only_stable_display_fallbacks(self):
        self.provider.receiver['interaction']={'chat_id':100}
        with closing(sqlite3.connect(self.db)) as db:
            db.execute("UPDATE sessions SET session_title='H.B. Guitar' WHERE id=1")
            db.commit()
        value={'routing_choices':[{'label':'t7','selector':'t7'}],
               'items':[{'label':'#t7','target':{'chat_id':100,'thread_id':7},'revision':'unchanged'},
                        {'label':'#t8','target':{'chat_id':101,'thread_id':8}},
                        {'label':'#Authored alias','target':{'chat_id':100,'thread_id':7}}]}
        result=self.provider.display_labels(value)
        self.assertEqual(result['routing_choices'],[{'label':'H.B. Guitar','selector':'t7'}])
        self.assertEqual([r['label'] for r in result['items']],['#H.B. Guitar','#t8','#Authored alias'])
        self.assertEqual(result['items'][0]['revision'],'unchanged')
        with closing(sqlite3.connect(self.db)) as db:
            db.execute('UPDATE sessions SET creator_user_id=101 WHERE id=1');db.commit()
        self.assertEqual(self.provider.display_labels({'label':'#t7','target':{'chat_id':100,'thread_id':7}})['label'],'#t7')

    def test_scope_changes_invalidate_cached_results(self):
        self.provider.snapshot()
        with closing(sqlite3.connect(self.db)) as db:db.execute('UPDATE sessions SET creator_user_id=101 WHERE id=1');db.commit()
        self.assertEqual(self.provider.snapshot()['sessions'],[])
    def test_receiving_grant_change_rejects_old_cookie_and_scheduled_stop(self):
        self.assertTrue(self.provider.authorized(100))
        path=self.provider.receiver_path
        path.write_text(path.read_text().replace('human_id=100','human_id=101'))
        self.assertFalse(self.provider.authorized(100))
        with patch('dashboard.provider.control') as call:
            with self.assertRaises(Exception):self.provider.resume('delayed-123456789012','op-A')
            call.assert_not_called()

    def test_unrelated_configuration_changes_preserve_cookie_and_read_grant(self):
        config={'state_dir':str(self.root/'dashboard'), 'origin':'https://example.test',
                'prefix':'/sessions','bot_id':123}
        with TestClient(create_app(config,self.provider,lambda raw,bot:int(raw)),base_url='https://example.test') as client:
            token=client.post('/api/session',json={'init_data':'100'},headers={'origin':'https://example.test'}).json()['session_token']
            auth={'authorization':'Bearer '+token}
            path=self.provider.receiver_path
            path.write_text(path.read_text()+'\n# harmless formatting\n[tribu]\ndeadline_seconds=30\n')
            self.assertTrue(self.provider.authorized(100))
            self.assertEqual(client.get('/api/state',headers=auth).status_code,200)
            # Requalified process uses the same semantic session binding.
            replacement=Provider(self.provider.config);replacement.native=NativeMetadata()
            with TestClient(create_app(config,replacement,lambda raw,bot:int(raw)),base_url='https://example.test') as restarted:
                self.assertEqual(restarted.get('/api/state',headers=auth).status_code,200)
            original=path.read_text()
            for altered in [original.replace('human_id=100','human_id=101'),
                            original.replace('control.sock','other.sock'),
                            original.replace('binary="codex"','binary="other"'),
                            original.replace(str(self.db),str(self.root/'foreign.sqlite')),
                            original+'\n[telegram]\napi_base="https://foreign.invalid"\n',
                            original+'\n[telegram]\nbot_token_file="/foreign"\n',
                            '[malformed']:
                path.write_text(altered)
                self.assertFalse(self.provider.authorized(100))
                self.assertEqual(client.get('/api/state',headers=auth).status_code,503)
                response=client.post('/api/session',json={'init_data':'100'},headers={'origin':'https://example.test'})
                self.assertEqual(response.status_code,503)
                self.assertIn('operator must requalify',response.json()['detail'])
                with patch('dashboard.provider.control') as call:
                    with self.assertRaises(Exception):self.provider.resume('delayed-123456789012','op-A')
                    call.assert_not_called()

    def test_stopping_everything_is_on_only_when_the_running_gateway_says_so(self):
        from dashboard.provider import ProviderUnavailable
        for told,on in (({'state':'no_operation','global_stop':True},True),({'state':'no_operation','global_stop':False},False),
                        ({'state':'no_operation'},False),({'global_stop':'true'},False),(None,False)):
            with patch('dashboard.provider.control',return_value=told) as call:
                self.assertIs(self.provider.global_stop(),on,told)
            self.assertEqual(call.call_args.args[1:],(None,'status'))
        for error in (ProviderUnavailable('gone'),TimeoutError(),ValueError('not JSON')):
            with patch('dashboard.provider.control',side_effect=error):self.assertIs(self.provider.global_stop(),False)
        # Configured is not on.
        self.provider.receiver.setdefault('engine_flag',{})['global_stop']='/releases'
        with patch('dashboard.provider.control',return_value={'state':'no_operation'}):self.assertIs(self.provider.global_stop(),False)
    def test_resume_selects_only_the_observed_owned_stopped_operation(self):
        with closing(sqlite3.connect(self.db)) as db:
            db.execute('INSERT INTO stop_operations VALUES(?,?,?,?)',('op-A',100,'stopped',json.dumps({'targets':[]})));db.commit()
        with patch('dashboard.provider.control',return_value={'state':'resuming'}) as call:
            self.assertEqual(self.provider.resume('resume-123456789012','op-A')['state'],'resuming')
            call.assert_called_once_with(self.provider.receiver['session_control']['socket_path'],'resume-123456789012','resume op-A')
        with closing(sqlite3.connect(self.db)) as db:
            db.execute('UPDATE stop_operations SET phase="resuming"');db.commit()
        with patch('dashboard.provider.control') as call:
            with self.assertRaises(Exception):self.provider.resume('another-123456789012','op-A')
            with self.assertRaises(Exception):self.provider.resume('another-123456789012','foreign')
            call.assert_not_called()
    def test_unix_provider_carries_the_exact_stable_nonce_once(self):
        path=self.root/'control.sock';server=socket.socket(socket.AF_UNIX);server.bind(str(path));os.chmod(path,0o600);server.listen()
        requests=[]
        def receive():
            for state in ['stopping','resuming']:
                with closing(server.accept()[0]) as stream:
                    data=stream.recv(4096);requests.append(json.loads(data))
                    stream.sendall(json.dumps({'ok':True,'result':{'state':state,'operation':'retained'}}).encode()+b'\n')
        worker=threading.Thread(target=receive);worker.start()
        result=control(path,'stable-nonce-12345678','status retained')
        resumed=control(path,'resume-nonce-12345678','resume retained')
        worker.join(timeout=2);server.close()
        self.assertEqual(requests,[{'command':'status retained','nonce':'stable-nonce-12345678'},
                                   {'command':'resume retained','nonce':'resume-nonce-12345678'}])
        self.assertEqual(result['operation'],'retained')
        self.assertEqual(resumed['state'],'resuming')
    def test_control_never_defaults_to_a_global_stop(self):
        # 2026-12-08: a probe sent a bare 'all' believing it was a listing and
        # stopped every owned conversation. No request leaves without an
        # explicit command, and 'all' is none.
        path=self.root/'unused.sock'
        with patch('socket.socket') as sock:
            with self.assertRaises(ValueError):control(path)
            with self.assertRaises(ValueError):control(path,'nonce-123456789012')
            with self.assertRaises(ValueError):control(path,None,'all')
            with self.assertRaises(ValueError):control(path,None,' stop all ')
            sock.assert_not_called()



# Additional appearance transport coverage is intentionally independent of native control.
class DashboardAppearance(unittest.TestCase):
    def test_configured_public_style_is_render_blocking_but_never_receives_private_api_credentials(self):
        with tempfile.TemporaryDirectory() as tmp:
            os.chmod(tmp,0o700)
            config={'state_dir':tmp,'origin':'https://example.test','prefix':'/sessions','bot_id':123,
                    'appearance_origin':'https://home.example.test'}
            with TestClient(create_app(config,Receiver(),lambda *_:100),base_url='https://example.test') as client:
                response=client.get('/')
                self.assertRegex(response.text, r'id="client-build" title="Client bundle [a-f0-9]{64}" aria-label="Client version [a-f0-9]{12}"')
                self.assertNotIn('id="client-build" hidden', response.text)
                from html.parser import HTMLParser
                class BuildLocation(HTMLParser):
                    def __init__(self):super().__init__();self.ids=[];self.technical=False
                    def handle_starttag(self, tag, attrs):
                        ident=dict(attrs).get('id')
                        if ident=='client-build':self.technical='conversation-diagnostics' in self.ids
                        if tag not in ('area','base','br','col','embed','hr','img','input','link','meta','param','source','track','wbr'):self.ids.append(ident)
                    def handle_endtag(self, tag):
                        if self.ids:self.ids.pop()
                location=BuildLocation();location.feed(response.text)
                self.assertFalse(location.technical,'The human-selected small served UI fingerprint belongs beside the app title')
                self.assertIn('data-home-style',response.text)
                self.assertIn('https://home.example.test/style.css?surface=sessions',response.text)
                self.assertIn('https://home.example.test/home-style.js',response.text)
                self.assertNotIn('unsafe-inline',response.headers['content-security-policy'])
                self.assertIn("connect-src 'self'",response.headers['content-security-policy'])
                self.assertEqual(response.headers['cache-control'],'no-store')
                import re
                path=re.search(r'assets/app.js\?v=[a-f0-9]{16}',response.text).group(0)
                self.assertIn('immutable',client.get('/'+path).headers['cache-control'])
                self.assertNotIn('immutable',client.get('/assets/app.js?v=old').headers['cache-control'])
                self.assertEqual(client.get('/api/state').status_code,401)
            with TestClient(create_app({**config,'conversation_appearance':'authored'},Receiver()),base_url='https://example.test') as client:
                standalone=client.get('/?view=conversation&client=standalone').text
                self.assertIn('data-style-policy="authored"',standalone)
                self.assertNotIn('data-conversation-legacy-avatar',standalone)
                self.assertIn('<body class="conversation-mode standalone-conversation">',standalone)
                self.assertIn('<h1>Daimon</h1>',standalone)
                self.assertNotIn('<h1>Sessions</h1>',standalone)
                self.assertNotIn('Connecting to Telegram',standalone)
                self.assertNotIn('<section id="conversation" hidden',standalone)
                self.assertIn('<h1>Sessions</h1>',client.get('/').text)
                self.assertNotIn('data-home-style',standalone)
                self.assertNotIn('home-style.js',standalone)
                self.assertIn('data-home-style',client.get('/').text)
            with TestClient(create_app({**config,'conversation_legacy_avatar':True},Receiver()),base_url='https://example.test') as client:
                self.assertIn('data-conversation-legacy-avatar="true"',client.get('/?view=conversation&client=standalone').text)
                self.assertNotIn('data-conversation-legacy-avatar',client.get('/').text)
            with self.assertRaises(ValueError): create_app({**config,'conversation_legacy_avatar':'false'},Receiver())
            with self.assertRaises(ValueError): create_app({**config,'conversation_appearance':'wrong'},Receiver())
            for origin in ('http://home.example.test','https://home.example.test/path','https://secret@home.example.test','https://home.example.test?token=x'):
                with self.assertRaises(ValueError):create_app({**config,'appearance_origin':origin},Receiver())


# Include the optional health transport contract in the existing dashboard CI
# entrypoint; the real installed package is additionally qualified when selected.
from dashboard_computer_health_io import HealthTests

if __name__ == '__main__': unittest.main()
