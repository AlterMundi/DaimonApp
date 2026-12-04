"""Frozen logical voice selection across real visit journals; no provider calls."""
import copy
from pathlib import Path
import sys
import tempfile
import unittest
import uuid
sys.path.insert(0,str(Path(__file__).resolve().parents[1]))
sys.path.insert(0,str(Path(__file__).resolve().parent))
from dashboard.avatar_workshop import AvatarWorkshop
from dashboard.voice_studio import choice,apply_choice,configured_profiles,LIVE_VOICES
import dashboard_openai_live as fixtures


class Choices(unittest.TestCase):
    setUp=fixtures.DurableCreation.setUp
    create=fixtures.DurableCreation.create
    closed=fixtures.DurableCreation.closed
    client=fixtures.DurableCreation.client
    success=fixtures.DurableCreation.success

    def test_repeated_physical_successors_keep_a_until_a_new_logical_start(self):
        profile={'provider':'openai','api':'gpt-live','model':'gpt-live-1','voice':'cedar'}
        self.spec['audio']={'output':{'voice':'cedar'}}
        store=AvatarWorkshop(Path(self.tmp.name)/'app-state');a=str(uuid.uuid4());b=str(uuid.uuid4())
        store.voice_save(100,a,profile,'Warm.',None,0);store.voice_select(100,a,1,[profile])
        first=choice(store.voice_for_conversation(100,[profile]),profile)
        self.visits.prepare(self.ident,100,self.owner,backend_mode='native',voice_choice=first)
        self.create();self.closed(usage=1)
        store.voice_save(100,b,profile,'Neutral.',a,2);store.voice_select(100,b,3,[profile])
        previous=self.ident
        for _ in range(3):
            ident=str(uuid.uuid4())
            prepared=self.visits.prepare(ident,100,self.owner,backend_mode='native',
                voice_choice=choice(None,profile),voice_continuation=previous)
            self.assertEqual(prepared['voice_choice'],first)
            self.assertTrue(apply_choice(self.spec,prepared['voice_choice'])['instructions'].endswith('Warm.'))
            self.create(ident=ident);self.closed(ident,usage=1)
            retained=self.visits.read(ident,100,self.owner)
            self.assertEqual(retained['voice_continuation_from'],previous)
            self.assertNotIn('voice_continuation_from',retained['voice_choice'])
            previous=ident
        new=choice(store.voice_for_conversation(100,[profile]),profile)
        self.assertEqual(new['revision'],b)
        prepared=self.visits.prepare(str(uuid.uuid4()),100,self.owner,backend_mode='native',voice_choice=new)
        self.assertEqual(prepared['voice_choice']['delivery'],'Neutral.')
        self.assertEqual(len(self.calls),4)

    def test_foreign_binding_and_corrupt_or_incompatible_choices_refuse(self):
        profile={'provider':'openai','api':'gpt-live','model':'gpt-live-1','voice':'cedar'}
        frozen=choice(None,profile)
        self.visits.prepare(self.ident,100,self.owner,backend_mode='native',voice_choice=frozen)
        self.create();self.closed(usage=1)
        changed=copy.deepcopy(self.owner);changed['binding']='b'*64
        with self.assertRaises(ValueError):self.visits.prepare(str(uuid.uuid4()),100,changed,backend_mode='native',voice_choice=frozen,voice_continuation=self.ident)
        corrupted=copy.deepcopy(frozen);corrupted['delivery']='Replacement'
        with self.assertRaises(ValueError):self.visits.prepare(str(uuid.uuid4()),100,self.owner,backend_mode='native',voice_choice=corrupted)
        with self.assertRaises(ValueError):apply_choice(self.spec,frozen)
        self.assertEqual(len(self.calls),1)

    def test_catalogue_only_reports_current_explicit_configuration(self):
        self.assertEqual(configured_profiles({}),[])
        config={'openai_live':{'enabled':True,'session_options':{'audio':{'output':{'voice':'cedar'}}}}}
        self.assertEqual(configured_profiles(config),[{'provider':'openai','api':'gpt-live','model':'gpt-live-1.1','voice':'cedar'}])
        config['voice_studio']={'voices':['marin']}
        profiles=configured_profiles(config);self.assertEqual([p['voice'] for p in profiles],['cedar','marin'])
        selected=choice(None,profiles[1])
        spec={**self.spec,'audio':{'output':{'voice':'cedar'}}}
        self.assertEqual(apply_choice(spec,selected,profiles)['audio']['output']['voice'],'marin')
        self.assertEqual(spec['audio']['output']['voice'],'cedar')
        with self.assertRaises(ValueError):apply_choice(spec,selected,profiles[:1])
        config['openai_live']['enabled']=False
        self.assertEqual(configured_profiles(config),[])


class ModelMigration(unittest.TestCase):
    """A voice saved for gpt-live-1 keeps its record and serves gpt-live-1.1."""
    legacy={'provider':'openai','api':'gpt-live','model':'gpt-live-1','voice':'cedar'}
    current={**legacy,'model':'gpt-live-1.1'}

    def config(self,**selected):
        return {'openai_live':{'enabled':True,'session_options':{'audio':{'output':{'voice':'cedar'}}},**selected},
                'voice_studio':{'voices':['marin','calandria']}}

    def spec(self,model='gpt-live-1.1'):
        return {'model':model,'instructions':'Owner','delegation':{'type':'client'},'audio':{'output':{'voice':'cedar'}}}

    def test_explicit_deprecated_model_and_unknown_model_configuration(self):
        self.assertEqual({p['model'] for p in configured_profiles(self.config())},{'gpt-live-1.1'})
        self.assertEqual({p['model'] for p in configured_profiles(self.config(model='gpt-live-1'))},{'gpt-live-1'})
        with self.assertRaises(ValueError):configured_profiles(self.config(model='gpt-live-2'))

    def test_documented_voice_catalogue_keeps_previous_and_adds_current_voices(self):
        for voice in ('marin','cedar','quartz','noeul','pearl','halo','calandria','compas','hornero','luciernaga','destello'):
            self.assertIn(voice,LIVE_VOICES)
        self.assertEqual(len(set(LIVE_VOICES)),len(LIVE_VOICES))

    def test_saved_gpt_live_1_revision_applies_to_current_session_without_rewriting_it(self):
        with tempfile.TemporaryDirectory() as tmp:
            store=AvatarWorkshop(Path(tmp)/'app-state');ident=str(uuid.uuid4())
            store.voice_save(100,ident,self.legacy,'Warm.',None,0)
            profiles=configured_profiles(self.config())
            store.voice_select(100,ident,1,profiles)
            revision=store.voice_for_conversation(100,profiles)
            self.assertEqual(revision['profile'],self.legacy,'The saved revision is immutable history')
            frozen=choice(revision,revision['profile'])
            result=apply_choice(self.spec(),frozen,profiles)
            self.assertEqual(result['model'],'gpt-live-1.1')
            self.assertEqual(result['audio']['output']['voice'],'cedar')
            self.assertTrue(result['instructions'].endswith('Warm.'))
            # Before this change, frozen visits applied the same choice without profiles.
            self.assertEqual(apply_choice(self.spec(),frozen)['model'],'gpt-live-1.1')
            # Until shutdown, an explicit gpt-live-1 receiver reads revisions saved for 1.1.
            explicit=configured_profiles(self.config(model='gpt-live-1'))
            self.assertEqual(apply_choice(self.spec('gpt-live-1'),choice(None,self.current),explicit)['model'],'gpt-live-1')

    def test_saved_gpt_live_1_reading_voice_uses_the_configured_model(self):
        import json
        from dashboard.avatar_workshop_voice import voice_profile
        from dashboard.speech import Speech, SpeechUnavailable
        from scripts import speech_render
        with tempfile.TemporaryDirectory() as tmp:
            root=Path(tmp);binding=root/'openai-route.json'
            binding.write_text(json.dumps({'schema':speech_render.SCHEMA,'provider':'openai-realtime',
                'model':'gpt-realtime-2.1-mini','voice':'cedar','language':'es-AR',
                'credential_file':str(root/'unused-key'),'cache_root':str(root/'cache')}))
            binding.chmod(0o600)
            config={**self.config(),'openai_live':{**self.config()['openai_live'],'api_key_file':str(root/'key')}}
            revision={'id':str(uuid.uuid4()),'profile':self.legacy,'delivery':'Calm.',
                      'sha256':voice_profile(self.legacy,'Calm.')[1]}
            route=Speech({'binding':str(binding)}).selected_voice(config,revision).receiving_route()
            self.assertEqual((route['provider'],route['model'],route['voice']),('openai-live','gpt-live-1.1','cedar'))
            self.assertIn('Calm.',route['instruction'])
            other={**revision,'profile':{**self.legacy,'voice':'willow'},'sha256':voice_profile({**self.legacy,'voice':'willow'},'Calm.')[1]}
            with self.assertRaises(SpeechUnavailable):Speech({'binding':str(binding)}).selected_voice(config,other)

    def test_unconfigured_voice_other_api_or_unknown_model_still_refuses(self):
        profiles=configured_profiles(self.config())
        for profile in ({**self.legacy,'voice':'willow'},{**self.legacy,'model':'gpt-live-2'},
                        {**self.legacy,'api':'realtime','model':'gpt-realtime-2.1'}):
            with self.assertRaises(ValueError):apply_choice(self.spec(),choice(None,profile),profiles)
        with self.assertRaises(ValueError):apply_choice({**self.spec(),'model':'gpt-live-2'},choice(None,self.current),profiles)
        with tempfile.TemporaryDirectory() as tmp:
            store=AvatarWorkshop(Path(tmp)/'app-state');ident=str(uuid.uuid4())
            store.voice_save(100,ident,{**self.legacy,'voice':'willow'},'',None,0)
            with self.assertRaises(ValueError):store.voice_select(100,ident,1,profiles)


if __name__ == '__main__':
    unittest.main()
