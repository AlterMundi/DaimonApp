#!/usr/bin/env python3
"""Creation uses original human input, durable intent and existing worker paths.
The default uses synthetic boundaries. The opt-in CLI test uses real Antigravity
or MiniMax with a selected account, synthetic Telegram and an isolated Gateway.
"""
import json
import os
import pathlib
import shutil
import sys
import subprocess
import tomllib
import uuid
from semantic_routing_io import Semantic
from routing_io import Routing


class Creation(Semantic):
    managed_workspace_root = True
    def __init__(self,binary,unknown=False,retired=False,name="Gamma"):
        self.name=name
        self.retired=retired
        self.unknown=unknown
        self.topic_calls=0
        self.creation_outputs=[]
        super().__init__(binary)

    def created_topic(self,payload):
        self.topic_calls+=1
        assert payload=={'chat_id':100,'name':self.name}
        return {} if self.unknown else {'message_thread_id':77,'name':self.name}

    def create_args(self):
        return {'input_update':self.input_ref,'name':self.name,'reason':'The original input defines an independent new Gamma task.','context_selectors':[]}

    def call(self,ident,operation,arguments):
        if ident=='forged':ident,operation,arguments='create','create',self.create_args()
        super().call(ident,operation,arguments)

    def handle_extra_rpc(self,m,send):
        method=m.get('method');ident=m.get('id');p=m.get('params',{})
        if method=='turn/start' and self.entry and p['threadId']!=self.entry and p['threadId'] not in ('native-topic-7','native-topic-8'):
            return Routing.handle_extra_rpc(self,m,send)
        if method is None and ident in ('create','repeat-create','creation-status','inventory-created'):
            self.creation_outputs.append(m)
            value=m['result']
            if ident=='create':
                assert value['success'] is (not self.unknown and not self.retired)
                if not self.unknown and not self.retired:
                    outcome=json.loads(value['contentItems'][0]['text'])
                    assert outcome['kind']=='created_destination'
                    assert outcome['selector']=='t77'
                self.call('repeat-create','create',self.create_args())
            elif ident=='repeat-create':
                assert value['success'] is (self.unknown or (' ' in self.name and not self.retired))
                if self.unknown:assert json.loads(value['contentItems'][0]['text'])['phase']=='uncertain'
                elif ' ' in self.name and not self.retired:assert json.loads(value['contentItems'][0]['text'])['phase']=='ready'
                self.call('creation-status','creation_status',{'input_update':self.input_ref})
            elif ident=='creation-status':
                assert value['success']
                assert json.loads(value['contentItems'][0]['text'])['phase']==('retained_unsent' if self.retired else 'uncertain' if self.unknown else 'ready')
                self.call('inventory-created','candidates',{'mode':'inventory','selectors':[]})
            else:
                assert value['success']
                assert {c['label'] for c in json.loads(value['contentItems'][0]['text'])['candidates']}==({'Alpha','Beta'} if self.unknown or self.retired else {'Alpha','Beta',('t77' if ' ' in self.name else self.name)})
                send({'method':'turn/completed','params':{'threadId':self.entry,'turn':{'id':self.entry_turn,'status':'completed'}}})
            return True
        return super().handle_extra_rpc(m,send)


class InvalidTitle(Creation):
    def __init__(self,binary):
        self.rejections=[]
        super().__init__(binary,name=" bad title")

    def call(self,ident,operation,arguments):
        if ident=='create' and self.rejections:ident='corrected-create'
        super().call(ident,operation,arguments)

    def handle_extra_rpc(self,m,send):
        ident=m.get('id')
        if m.get('method') is None and ident=='corrected-create':
            return super().handle_extra_rpc({**m,'id':'create'},send)
        if m.get('method') is None and ident=='create' and not self.rejections:
            value=m['result'];assert value['success'] is False
            error=json.loads(value['contentItems'][0]['text'])
            assert error['kind']=='creation_rejected' and error['code']=='invalid_creation_title'
            assert error['stage']=='before_intent'
            assert self.topic_calls==0 and self.row('SELECT count(*) FROM interaction_creations')==[(0,)]
            self.rejections.append(error)
            self.call('rejected-status','creation_status',{'input_update':self.input_ref})
            return True
        if m.get('method') is None and ident=='rejected-status':
            assert m['result']['success']
            assert json.loads(m['result']['contentItems'][0]['text'])['phase']=='not_found'
            self.name='Diamond Badge'
            self.call('create','create',self.create_args())
            return True
        return super().handle_extra_rpc(m,send)


class Standalone(Creation):
    managed_workspace_root = False  # configures its own root below
    def handle_extra_rpc(self, message, send):
        if not self.routed:
            return Routing.handle_extra_rpc(self, message, send)
        if message.get('method') is None and message.get('id') == 'inputs':
            value = message['result']
            assert value['success'], value
            rows = json.loads(value['contentItems'][0]['text'])['inputs']
            current = next(row for row in rows if 'NATURAL-ROUTE' in row['text_excerpt'])
            self.input_ref = current.get('input_ref') or current['input_update']
            self.source_text = current['text_excerpt']
            self.call('create', 'create', self.create_args())
            return True
        if message.get('method') is None and message.get('id') == 'create':
            value = message['result']
            assert value['success'], {'reply':value,
                'creation':self.row('SELECT phase,topic,doc FROM interaction_creations'),
                'entry':self.row('SELECT thread_id,codex_thread_id,busy FROM sessions'),
                'input':self.row('SELECT phase,doc FROM conversation_inputs')}
            result = json.loads(value['contentItems'][0]['text'])
            assert result['selector'] == 't77' and result['dispatch_error'] is None
            self.creation_outputs.append(result)
            send({'method':'turn/completed','params':{'threadId':self.entry,'turn':{'id':self.entry_turn,'status':'completed'}}})
            return True
        return super().handle_extra_rpc(message, send)


class MixedStandalone(Standalone):
    def handle_extra_rpc(self,message,send):
        ident=message.get('id')
        if self.routed and message.get('method') is None and ident=='caps':
            value=message['result'];assert value['success'],value
            capabilities=json.loads(value['contentItems'][0]['text'])
            assert capabilities['operations']['create']['after_dispatch']=='retained-source/v1'
        if self.routed and message.get('method') is None and ident=='inputs':
            value=message['result'];assert value['success'],value
            rows=json.loads(value['contentItems'][0]['text'])['inputs']
            current=next(row for row in rows if 'NATURAL-ROUTE' in row['text_excerpt'])
            self.input_ref=current.get('input_ref') or current['input_update']
            self.source_text=current['text_excerpt']
            self.call('split-dispatch','dispatch',{'input_ref':self.input_ref,
                'destinations':[{'selector':'Alpha','relation':'new','requests':[]}]})
            return True
        if message.get('method') is None and ident=='split-dispatch':
            assert message['result']['success'],message
            self.prior_sources=self.row('SELECT id,doc FROM interaction_sources ORDER BY id')
            self.prior_instruction=self.instructions(7)[0][0]
            self.call('create','create',self.create_args())
            return True
        return super().handle_extra_rpc(message,send)


def standalone_destination(binary,mixed=False):
    j = MixedStandalone(binary) if mixed else Standalone(binary)
    try:
        j.prepare(seed_entry=True)
        j.stop()
        j.socket = j.root / 'owner.sock'
        text = j.config.read_text().replace('[telegram]\n', '[telegram]\nenabled=false\n')
        workspace_root = j.root / 'conversation-folders'
        workspace_root.mkdir(mode=0o700)
        text = text.replace('[interaction]\n',
                            '[interaction]\ntopic_workspace_root=' + json.dumps(str(workspace_root)) + '\n', 1)
        text = '\n'.join(line for line in text.splitlines() if not line.startswith('bot_token_file='))
        j.config.write_text(text + '\n[[interaction.targets]]\nname="Existing"\ntopic_id=76\n'
                            + '\n[session_control]\nhuman_id=100\nsocket_path=' + json.dumps(str(j.socket)) + '\n')
        before = j.row('SELECT count(*) FROM incoming_updates')
        j.start()
        j.wait_control_socket(j.socket)
        def owner(*args):
            return j.web_control(*args)['result']
        binding = owner('presentation', 'list', '0', '0')['binding']
        original = str(uuid.uuid4())
        owner('input', 'submit', json.dumps({'id':original,'binding':binding,'text':'NATURAL-ROUTE Start one standalone task from this exact browser original.'}))
        j.wait(lambda: len(j.creation_outputs) == 1)
        j.wait(lambda: len(j.instructions(77)) == 1 and j.instructions(77)[0][1] == 'accepted')
        assert j.topic_calls == 0
        assert j.row('SELECT count(*) FROM incoming_updates') == before
        assert j.row('SELECT count(*) FROM sessions WHERE thread_id=76') == [(0,)]
        assert j.row('SELECT count(*) FROM interaction_enrollments') == [(1,)]
        assert json.loads(j.instructions(77)[0][2])['text'] == j.source_text
        workspace = owner('topics', 'workspace', 'status', '77')
        assert workspace['folder_ready']
        folder = pathlib.Path(workspace['conversation_folder'])
        assert folder.parent == workspace_root.resolve() and folder.is_dir()
        assert workspace['working_directory'] == str(folder)
        assert j.row('SELECT count(*) FROM sessions WHERE cwd=?', (str(folder),)) == [(1,)]
        if mixed:
            j.wait(lambda:j.instructions(7) and j.instructions(7)[0][1]=='accepted')
            assert j.instructions(7)[0][0]==j.prior_instruction
            assert j.row('SELECT id,doc FROM interaction_sources ORDER BY id')==j.prior_sources
            assert j.row('SELECT count(*) FROM interaction_instructions')==[(2,)]
            assert j.instructions(77)[0][0]!=j.prior_instruction
            context=json.loads(j.row('SELECT doc FROM interaction_creations')[0][0])['context']
            assert context['creation_scope']['kind']=='additional_creation_from_same_original'
        j.stop(); j.start()
        assert j.topic_calls == 0 and j.row('SELECT count(*) FROM interaction_creations') == [(1,)]
        print('PASS standalone original creates one local worker without Telegram API/token, reserves uninitialized targets and retains enrollment across restart')
    finally:
        j.close()


def invalid_title_then_corrected(binary):
    j=InvalidTitle(binary)
    try:
        j.prepare()
        original=j.admit('NATURAL-ROUTE Start an independent named task.',topic=1)
        j.wait(lambda:len(j.creation_outputs)==4)
        j.wait(lambda:len(j.instructions(77))==1 and j.instructions(77)[0][1]=='accepted')
        assert len(j.rejections)==1 and j.topic_calls==1
        assert j.row('SELECT count(*) FROM interaction_creations')==[(1,)]
        assert json.loads(j.instructions(77)[0][2])['origin']['message_id']==original
        print('PASS safe preflight rejection has zero effects; inspected correction uses the same original and creates exactly one topic')
    finally:j.close()


def created_destination(binary,name="Gamma"):
    j=Creation(binary,name=name)
    try:
        j.prepare()
        original=j.admit('NATURAL-ROUTE Start the independent Gamma task from this exact original text.',topic=1)
        j.wait(lambda:len(j.creation_outputs)==4)
        j.wait(lambda:len(j.instructions(77))==1 and j.instructions(77)[0][1]=='accepted')
        assert j.topic_calls==1
        doc=json.loads(j.instructions(77)[0][2])
        assert doc['text']==j.source_text and doc['origin']['message_id']==original
        j.admit('#t77 Change the new task requirement to 17.',topic=1)
        j.wait(lambda:len(j.instructions(77))==2 and j.instructions(77)[1][1]=='accepted')
        assert j.row('SELECT session_title FROM sessions WHERE thread_id=77')==[(name,)]
        native=j.row('SELECT codex_thread_id FROM sessions WHERE thread_id=77')[0][0]
        j.wait(lambda:any(r.get('method')=='thread/name/set' and r.get('params')=={'threadId':native,'name':name} for r in j.rpc))
        rows=j.instructions(77)
        requests=sorted({r for _,_,doc in rows for r in json.loads(doc)['requests']})
        claim={'requests':requests,'covered':[r[0] for r in rows],'completed':requests}
        j.broadcast(native,'item/completed',{'turnId':j.runs[native],'item':{'id':'created-answer','type':'agentMessage','phase':'final_answer','text':'Gamma incorporated 17.\n<daimon-result>'+json.dumps(claim)+'</daimon-result>'}})
        j.broadcast(native,'turn/completed',{'turn':{'id':j.runs[native],'status':'completed'}})
        j.wait(lambda:j.has('Gamma incorporated 17.',1))
        j.idle()
        j.command('/new','The next message will start a fresh session',topic=77)
        assert j.row("SELECT value FROM bot_state WHERE key='session_title_owner:100:77'")==[(name,)]
        assert j.row('SELECT codex_thread_id,force_fresh_thread FROM sessions WHERE thread_id=77')==[(None,1)]
        j.stop();j.start()
        j.admit('#t77 Continue the retained created task.',topic=1)
        j.wait(lambda:len(j.instructions(77))==3 and j.instructions(77)[2][1]=='accepted')
        assert j.topic_calls==1 and j.row('SELECT count(*) FROM interaction_creations')==[(1,)]
        fresh=j.row('SELECT codex_thread_id FROM sessions WHERE thread_id=77')[0][0]
        j.wait(lambda:any(r.get('method')=='thread/name/set' and r.get('params')=={'threadId':fresh,'name':name} for r in j.rpc))
        assert j.row('SELECT count(*) FROM interaction_enrollments')==[(1,)]
        print('PASS one durable creation, original input preservation, repeat refusal, status inspection, observer enrollment, live explicit correction, correlated result and restart routing without another topic RPC')
    finally:j.close()


def uncertain_topic(binary):
    j=Creation(binary,unknown=True)
    try:
        j.prepare()
        original=j.admit('NATURAL-ROUTE Start an independent Gamma task.',topic=1)
        j.wait(lambda:len(j.creation_outputs)==4)
        j.idle()
        assert j.topic_calls==1 and j.row('SELECT count(*) FROM interaction_enrollments')==[(0,)]
        assert j.row("""SELECT count(*) FROM interaction_instructions i
                        JOIN interaction_sources x ON x.id=i.input_id
                        JOIN sessions destination ON destination.id=i.session_id
                       WHERE x.update_id=? AND destination.thread_id!=1""", (original,)) == [(0,)]
        assert j.row("""SELECT count(*) FROM interaction_sources
                       WHERE update_id=? AND json_array_length(doc,'$.target_sessions')>0""", (original,)) == [(0,)]
        assert j.row("SELECT phase FROM interaction_creations")==[('uncertain',)]
        j.stop();j.start()
        j.command('/interaction status','Interaction status',topic=1)
        j.idle()
        assert j.topic_calls==1 and j.row("SELECT phase FROM interaction_creations")==[('uncertain',)]
        print('PASS unconfirmed topic receipt remains inspectable uncertainty; repeated selection and restart do not create another topic or run a worker')
    finally:j.close()


def retired_before_send(binary):
    import sqlite3
    j=Creation(binary,retired=True)
    try:
        j.prepare()
        j.cooldown_once=True
        j.admit('/interaction status',topic=1)
        j.wait(j.cooldown_seen.is_set)
        j.admit('NATURAL-ROUTE Create Gamma after the held outbound slot.',topic=1)
        j.wait(lambda:j.row("SELECT phase FROM interaction_creations")==[('prepared',)])
        with sqlite3.connect(j.root/'state.sqlite') as db:
            db.execute("INSERT OR REPLACE INTO bot_state(key,value) VALUES('stop_admission_epoch:100','synthetic-retired-input')")
        j.wait(lambda:len(j.creation_outputs)==4)
        j.idle()
        assert j.topic_calls==0 and j.row("SELECT phase FROM interaction_creations")==[('retained_unsent',)]
        assert j.row('SELECT count(*) FROM interaction_enrollments')==[(0,)]
        print('PASS original input retired during outbound cooldown causes zero topic mutations and no worker admission; no Stop invoked')
    finally:j.close()


def first_hop_creation(binary, *, unknown=False, withdrawn=False, portable=False, codex_empty=False, codex_web=False,
                       steered=False):
    from warm_controller_io import Warm

    class RelayCreation(Warm):
        def __init__(self, binary):
            self.topic_calls = 0
            super().__init__(binary)

        def handle_extra_rpc(self, message, send):
            method = message.get('method')
            if codex_empty and method == 'model/list':
                send({'id': message['id'], 'result': {'data': [{
                    'id': 'astra-fixture',
                    'supportedReasoningEfforts': [{'reasoningEffort': 'high'}],
                }]}})
                return True
            return super().handle_extra_rpc(message, send)

        def created_topic(self, payload):
            self.topic_calls += 1
            assert payload == {'chat_id': 100, 'name': 'Independent Work'}
            return {} if unknown else {'message_thread_id': 77, 'name': payload['name']}

    j = RelayCreation(binary)
    j.managed_workspace_root = not codex_empty  # codex_empty configures its own root below
    try:
        j.prepare(seed_entry=True)
        if codex_empty:
            j.stop()
            workspace_root = j.root / 'conversation-folders'
            workspace_root.mkdir(mode=0o700)
            j.config.write_text(j.config.read_text().replace(
                '[interaction]\n', '[interaction]\ntopic_workspace_root=' + json.dumps(str(workspace_root)) + '\n', 1))
            j.start()
        j.allow_native_launch = True
        original_text = 'Please have General create the Independent Work topic for this request.'
        original = j.admit(original_text, topic=7)
        j.wait(lambda: j.row('SELECT count(*) FROM interaction_direct_parents') == [(1,)])
        alpha = j.access(7)
        parent = j.cli(alpha, 'coordination_inputs')['inputs'][0]
        unrelated = j.admit('An unrelated message in the same source topic.', topic=7)
        j.wait(lambda: j.row('SELECT count(*) FROM interaction_direct_parents') == [(2,)])
        handoff = j.cli(alpha, 'session_request', {
            'parent_instruction': parent['instruction'], 'request_id': 'create-first-hop',
            'selector': 'general', 'text': 'Select the retained human original for creation.'})
        assert handoff['new_admission']
        j.wait(lambda: j.instructions(1) and j.instructions(1)[0][1] == 'accepted')
        entry = j.access(1)
        j.answer(7, 'Relayed the human request.')
        j.wait(lambda: j.row("""SELECT t.status FROM turns t JOIN sessions s ON s.id=t.session_id
                                 WHERE s.thread_id=7 ORDER BY t.id DESC LIMIT 1""") == [('completed',)])
        if portable:
            import sqlite3
            # Reproduce the portable receipt emitted after an ordinary Claude
            # submission: no Codex receipt or synthetic direct-parent row.
            with sqlite3.connect(j.root / "state.sqlite") as db:
                turn, = db.execute("SELECT turn_id FROM incoming_updates WHERE update_id=?", (original,)).fetchone()
                db.execute("DELETE FROM interaction_direct_parents WHERE instruction=?", (parent["instruction"],))
                db.execute("DELETE FROM native_input_receipts WHERE update_id=?", (original,))
                db.execute("UPDATE incoming_updates SET status='handled',turn_id=NULL WHERE update_id=?", (original,))
                db.execute("UPDATE turns SET execution_harness='claude' WHERE id=?", (turn,))
                db.execute("""UPDATE interaction_instructions SET doc=json_set(doc,
                    '$.target_execution.harness','claude','$.target_execution.body',json(?),
                    '$.native_input_accepted',json('true')) WHERE id=?""",
                    (json.dumps({"kind":"body","being_ref":"dm:being:v1:"+"A"*43,"embodiment_id":"embodiment:fixture"}), parent["instruction"]))
            assert not j.row("SELECT 1 FROM native_input_receipts WHERE update_id=?", (original,))
        if steered:
            import sqlite3
            # The second original was steered into the running Claude root's
            # turn: its receipt is the steer's (accepted on that turn under the
            # root's anchor), never a native_input_accepted of its own.
            with sqlite3.connect(j.root / "state.sqlite") as db:
                root = parent["instruction"]
                turn, native, execution = db.execute(
                    "SELECT json_extract(doc,'$.local_turn'), json_extract(doc,'$.native_thread'),"
                    " json_extract(doc,'$.target_execution') FROM interaction_instructions WHERE id=?",
                    (root,)).fetchone()
                db.execute("INSERT OR REPLACE INTO bot_state(key,value) VALUES(?,?)",
                           (f'execution_root:{turn}', json.dumps(root)))
                steer, = db.execute("SELECT i.id FROM interaction_instructions i JOIN interaction_sources x"
                                    " ON x.id=i.input_id WHERE x.update_id=?", (unrelated,)).fetchone()
                db.execute("DELETE FROM interaction_direct_parents WHERE instruction=?", (steer,))
                db.execute("DELETE FROM native_input_receipts WHERE update_id=?", (unrelated,))
                db.execute("UPDATE incoming_updates SET status='handled',turn_id=NULL WHERE update_id=?", (unrelated,))
                db.execute("""UPDATE interaction_instructions SET phase='accepted', doc=json_remove(json_set(doc,
                    '$.local_turn',?,'$.native_thread',?,'$.native_turn',?,'$.target_execution',json(?)),
                    '$.native_input_accepted') WHERE id=?""",
                    (turn, native, f'gateway:claude:{root}', execution, steer))
            selection = {'harness': 'codex', 'model': 'astra-fixture', 'effort': 'high'}
            owner = {'input_ref': unrelated, 'origin_topic': 7, 'name': 'Independent Work',
                     'reason': 'The steered original explicitly requests a separate topic.',
                     'context_selectors': [], 'empty_profile': selection}
            # A steer whose anchor names another root is refused, before any effect.
            with sqlite3.connect(j.root / "state.sqlite") as db:
                db.execute("UPDATE interaction_instructions SET doc=json_set(doc,'$.native_turn','gateway:claude:other')"
                           " WHERE id=?", (steer,))
            refused = j.read('creation', 'empty', json.dumps(owner), ok=False)
            assert 'no current accepted native receipt' in json.dumps(refused), refused
            assert j.topic_calls == 0
            with sqlite3.connect(j.root / "state.sqlite") as db:
                db.execute("UPDATE interaction_instructions SET doc=json_set(doc,'$.native_turn',?) WHERE id=?",
                           (f'gateway:claude:{root}', steer))
            # The receipt lasts as long as its native session (M5 review r5).
            def later_turn(thread):
                with sqlite3.connect(j.root / "state.sqlite") as db:
                    return db.execute("""INSERT INTO turns(session_id,from_user_id,prompt,status,started_at,completed_at,
                        execution_harness,execution_generation,native_thread_id)
                        SELECT session_id,from_user_id,'later','completed',started_at,started_at,'claude',
                               execution_generation,? FROM turns WHERE id=?""", (thread, turn)).lastrowid
            # A renewal recorded after the receipt's turn invalidates it at
            # once, before any successor session answers.
            with sqlite3.connect(j.root / "state.sqlite") as db:
                db.execute("""INSERT INTO claude_native_renewals(session_id,generation,predecessor_turn,original)
                    SELECT session_id,execution_generation,id,'renewal-original' FROM turns WHERE id=?""", (turn,))
            refused = j.read('creation', 'empty', json.dumps(owner), ok=False)
            assert 'renewed' in json.dumps(refused), refused
            assert j.topic_calls == 0
            with sqlite3.connect(j.root / "state.sqlite") as db:
                db.execute("DELETE FROM claude_native_renewals WHERE original='renewal-original'")
            # A successor session that already answered: refused too.
            successor = later_turn('successor-native-session')
            refused = j.read('creation', 'empty', json.dumps(owner), ok=False)
            assert 'renewed' in json.dumps(refused), refused
            assert j.topic_calls == 0
            with sqlite3.connect(j.root / "state.sqlite") as db:
                db.execute("DELETE FROM turns WHERE id=?", (successor,))
            # Later turns of the same native session keep it valid.
            later_turn(native)
            later_turn(native)
            created = j.read('creation', 'empty', json.dumps(owner))['result']
            assert created['kind'] == 'created_empty_destination' and created['selector'] == 't77', created
            assert created['binding']['model'] == 'astra-fixture'
            assert j.topic_calls == 1
            assert j.read('creation', 'status-original', str(unrelated))['result']['phase'] == 'ready'
            print('PASS an original steered into a running Claude turn creates a topic by its steer receipt')
            return
        refs = {'input_ref': original}
        args = {**refs, 'name': 'Independent Work', 'reason': 'The original explicitly requests a separate topic.',
                'context_selectors': []}
        j.cli(entry, 'creation_status', {'input_ref': unrelated}, ok=False)
        j.cli(entry, 'create', {**args, 'input_ref': unrelated}, ok=False)
        assert j.topic_calls == 0
        assert j.cli(entry, 'creation_status', refs)['phase'] == 'not_found'
        if codex_empty:
            selection = {'harness': 'codex', 'model': 'astra-fixture', 'effort': 'high'}
            j.cli(entry, 'create', {**args, 'empty_profile': {**selection, 'effort': 'low'}}, ok=False)
            assert j.topic_calls == 0
            assert j.cli(entry, 'creation_status', refs)['phase'] == 'not_found'
            outcome = j.cli(entry, 'create', {**args, 'empty_profile': selection})
            assert outcome['kind'] == 'created_empty_destination'
            assert outcome['binding']['native_session'] is None
            assert outcome['binding']['harness'] == 'codex'
            assert outcome['binding']['model'] == 'astra-fixture'
            assert outcome['binding']['effort'] == 'high'
            cwd, folder, model, effort, native = j.row(
                'SELECT cwd,topic_folder,model,reasoning_effort,codex_thread_id FROM sessions WHERE thread_id=77')[0]
            assert cwd == folder and pathlib.Path(cwd).parent == workspace_root
            assert (model, effort, native) == ('astra-fixture', 'high', None)
            assert j.row('SELECT count(*) FROM turns t JOIN sessions s ON s.id=t.session_id WHERE s.thread_id=77') == [(0,)]
            assert not j.instructions(77)
            assert j.cli(entry, 'creation_status', refs)['phase'] == 'ready'
            if codex_web:
                j.stop()
                text = j.config.read_text().replace('[telegram]\n', '[telegram]\nenabled=false\n')
                j.config.write_text('\n'.join(line for line in text.splitlines()
                                              if not line.startswith('bot_token_file=')))
                j.start()
                j.wait_control_socket(j.socket)
                workspace = j.read('input', 'workspace')['result']
                destination = next(row for row in workspace['items'] if row['audio_key'] == '100:77')
                assert destination['runtime'] == {'harness': 'codex', 'model': 'astra-fixture',
                                                  'effort': 'high', 'quota_source': 'codex'}
                result = j.read('input', 'submit-human', json.dumps({
                    'id': str(uuid.uuid4()), 'binding': workspace['binding'],
                    'reply': destination['destination'], 'text': 'First human message from the web.',
                }))['result']
                assert result['routing']['target'] == {'chat_id': 100, 'thread_id': 77}
            else:
                j.admit('First human message to the new Codex conversation.', topic=77)
            def launched():
                return next((p for packets in j.packets.values() for p in packets
                             if any('First human message' in part.get('text', '') for part in p['input'])), None)
            j.wait(launched)
            assert launched()['model'] == 'astra-fixture' and launched()['effort'] == 'high'
            surface = 'Conversation with Telegram disabled' if codex_web else 'Telegram'
            print(f'PASS empty Codex topic starts on first {surface} input with the selected model and effort')
        elif withdrawn:
            import sqlite3
            from concurrent.futures import ThreadPoolExecutor

            j.cooldown_once = True
            j.admit('/interaction status', topic=1)
            j.wait(j.cooldown_seen.is_set)
            with ThreadPoolExecutor(max_workers=1) as pool:
                pending = pool.submit(j.cli, entry, 'create', args, ok=False)
                j.wait(lambda: j.row('SELECT phase FROM interaction_creations') == [('prepared',)])
                with sqlite3.connect(j.root / 'state.sqlite') as db:
                    db.execute("UPDATE interaction_session_requests SET phase='withdrawn'")
                pending.result()
            assert j.cli(entry, 'creation_status', refs)['phase'] == 'retained_unsent'
            j.cli(entry, 'creation_resume', refs, ok=False)
            assert j.topic_calls == 0
            assert j.row('SELECT count(*) FROM interaction_enrollments') == [(0,)]
        elif unknown:
            j.cli(entry, 'create', args, ok=False)
            assert j.cli(entry, 'creation_status', refs)['phase'] == 'uncertain'
            assert j.cli(entry, 'create', args)['phase'] == 'uncertain'
            assert j.cli(entry, 'creation_resume', refs)['phase'] == 'uncertain'
            assert j.row('SELECT count(*) FROM interaction_enrollments') == [(0,)]
        else:
            operation = j.cli(entry, 'create', args)['operation']
            assert operation['phase'] == 'ready'
            assert operation['intent']['origin']['thread_id'] == 7
            assert operation['intent']['original_text'] == original_text
            assert operation['intent']['original_relay']['parent'] == parent['instruction']
            assert operation['intent']['original_relay']['received'] == j.instructions(1)[0][0]
            assert j.cli(entry, 'creation_status', refs)['id'] == operation['id']
            j.wait(lambda: j.instructions(77) and j.instructions(77)[0][1] == 'accepted')
            assert len(j.instructions(7)) == 2
            assert j.row('SELECT count(*) FROM interaction_enrollments') == [(1,)]
        assert j.topic_calls == (0 if withdrawn else 1)
        assert j.row('SELECT count(*) FROM interaction_creations') == [(1,)]
        print('PASS exact accepted first hop, sibling refusal and one retained intent',
              {'unknown': unknown, 'withdrawn_before_send': withdrawn})
    finally:
        j.close()


def empty_profile_creation(binary, harness='antigravity', *, real_antigravity=None, real_minimax=None):
    label = {'antigravity': 'Antigravity', 'qwen': 'Qwen Code', 'minimax': 'MiniMax Code', 'claude': 'Claude Code'}[harness]
    title = {'antigravity': 'Empty Neon', 'qwen': 'Qwen', 'minimax': 'MiniMax', 'claude': 'Empty Claude'}[harness]
    section = f'interaction.{harness}_foreground'
    completion = f'{label} completed the fixture.'
    continuation = completion
    first_prompt = 'First explicit input after initialization.'
    resume_prompt = 'Continue this topic from Conversation.'
    live_provider = bool(real_antigravity or real_minimax)
    if live_provider:
        assert (harness == 'antigravity' and real_antigravity and not real_minimax
                or harness == 'minimax' and real_minimax and not real_antigravity)
        completion = f'{harness.upper()}-FIRST-{uuid.uuid4().hex[:12]}'
        continuation = f'{harness.upper()}-NEXT-{uuid.uuid4().hex[:12]}'
        first_prompt = (f'This is a synthetic Gateway test. Remember {continuation} for the next turn. '
                        f'For now reply with exactly {completion}, without tools.')
        resume_prompt += ' Reply with the marker you were asked to remember. Use no tools.'
    from warm_controller_io import Warm

    resident = not live_provider and os.environ.get('RESIDENT_WORKER_TEST_SYSTEMD') == '1'
    claude = harness == 'claude'
    restart_resident = resident and os.environ.get('RESIDENT_WORKER_TEST_RESTART') == '1'
    artifact = restart_resident and claude and os.environ.get('RESIDENT_WORKER_TEST_ARTIFACT') == '1'
    replace_artifact_dir = artifact and os.environ.get('RESIDENT_WORKER_TEST_REPLACE_ARTIFACT_DIR') == '1'
    resident_terminal = os.environ.get('RESIDENT_WORKER_TEST_TERMINAL') if restart_resident and claude else None
    assert resident_terminal in (None, 'uncertain', 'subscription_limited', 'interrupted', 'exited')
    interrupt_after = os.environ.get('RESIDENT_WORKER_TEST_INTERRUPT_AFTER') == '1'
    retry_reply = restart_resident and claude and os.environ.get('RESIDENT_WORKER_TEST_REPLAY_REPLY') == '1'
    recover_steer = restart_resident and claude and os.environ.get('RESIDENT_WORKER_TEST_STEER') == '1'
    steer_ack_before = recover_steer and os.environ.get('RESIDENT_WORKER_TEST_STEER_ACK_BEFORE') == '1'
    steer_after = recover_steer and os.environ.get('RESIDENT_WORKER_TEST_STEER_AFTER') == '1'

    class EmptyCreation(Warm):
        routed_source_topics = (1, 7, 8, 77)
        topic_calls = 0

        def observed_draft(self, payload):
            if payload.get('message_thread_id') == 77:
                if payload['text'] == 'Working…':
                    assert self.row("SELECT status FROM turns WHERE id=?", (payload['draft_id'],)) == [('running',)]
                    (self.root / 'claude-tool-preview-observed').touch()
                    return True
                assert 'Claude is still working.' in payload['text'], payload
                assert '<daimon-result>' not in payload['text'], payload
                if 'Resumed stream.' in payload['text']:
                    (self.root / 'resident-post-restart-draft').touch()
                    return True
                assert self.row("SELECT status FROM turns WHERE id=?", (payload['draft_id'],)) == [('running',)]
                if resident:
                    [(attempt, cursor)] = self.row(
                        "SELECT resident_attempt,resident_output_cursor FROM turns WHERE id=?", (payload['draft_id'],),
                    )
                    assert uuid.UUID(attempt)
                    assert cursor == 2, cursor
                    assert self.row(
                        "SELECT json_extract(doc,'$.native_input_accepted') FROM interaction_instructions "
                        "WHERE json_extract(doc,'$.local_turn')=? AND phase='submitting'", (payload['draft_id'],),
                    ) == [(1,)]
                if restart_resident:
                    (self.root / 'resident-draft-observed').touch()
                    return True
                release = self.root / 'release-telegram-ingress-fixture'
                if resident:
                    import sqlite3
                    state = self.root / 'resident' / uuid.UUID(attempt).hex
                    with sqlite3.connect(self.root / 'state.sqlite') as gateway_db:
                        gateway_db.execute('BEGIN IMMEDIATE')
                        release.touch()
                        def terminal():
                            with sqlite3.connect(state / 'journal.sqlite') as worker_db:
                                return worker_db.execute('SELECT status,code FROM terminal').fetchall()
                        self.wait(lambda: terminal() == [('exited', 0)], seconds=3)
                        assert (state / 'worker.sock').is_socket(), 'Broker retired before canonical settlement'
                else:
                    release.touch()
            return True

        def multipart_reply(self, method, headers, raw):
            from email import policy
            from email.parser import BytesParser

            assert artifact and not replace_artifact_dir and method == 'sendDocument'
            message = BytesParser(policy=policy.default).parsebytes(
                ('Content-Type: ' + headers['Content-Type'] + '\r\n\r\n').encode() + raw
            )
            fields = {part.get_param('name', header='content-disposition'): part
                      for part in message.iter_parts()}
            assert fields['chat_id'].get_payload() == '100'
            assert fields['message_thread_id'].get_payload() == '77'
            document = fields['document']
            self.resident_uploads.append((document.get_filename(), document.get_payload(decode=True)))
            return {'ok': True, 'result': {'message_id': 1950, 'message_thread_id': 77,
                                           'chat': {'id': 100, 'type': 'private'}}}

        def start(self):
            config = self.config.read_text()
            if harness == 'claude' and 'use_message_drafts=' not in config:
                config = config.replace('[telegram]\n', '[telegram]\nuse_message_drafts=true\n')
                self.config.write_text(config)
            if self.routed and artifact and '[interaction.artifact_store]' not in config:
                retained = self.root / 'retained'
                retained.mkdir(mode=0o700)
                config += '\n[interaction.artifact_store]\ndirectory=' + json.dumps(str(retained)) + '\n'
                self.config.write_text(config)
            if self.routed and f'[{section}]' not in config:
                workspace_root = self.root / 'conversation-folders'
                workspace_root.mkdir(mode=0o700)
                config = config.replace('[interaction]\n',
                            '[interaction]\ntopic_workspace_root=' + json.dumps(str(workspace_root)) + '\n', 1)
                profile = self.root / 'empty-profile.json'
                selected_profile = {'adapter': 'agy', 'model': 'gemini-4-neon',
                                    'effort': 'medium', 'cwd': str(self.root)}
                if harness == 'claude':
                    selected_profile = {
                        'sdk': str(self.root / 'sdk'), 'binary': '/bin/false',
                        'cwd': str(self.root), 'home': str(self.root), 'cliVersion': '2.1.325',
                        'model': 'opus', 'effort': 'medium', 'subscriptionEmail': 'fixture@example.test',
                        'matrixStatusCommand': ['/bin/false'],
                        'body': {'beingRef': 'dm:being:v1:' + 'a' * 43,
                                 'embodimentId': 'synthetic-agy', 'incarnationId': 'fixture-incarnation',
                                 'manifestHash': 'a' * 64},
                    }
                profile.write_text(json.dumps(selected_profile))
                profile.chmod(0o600)
                worker = self.root / 'paired-portable-worker.py'
                worker.write_text('''
import json
import os
import sys
import time
from pathlib import Path
if sys.argv[-1] == '--body-status':
    source = json.load(sys.stdin)['source']
    assert source == {'being_ref':'dm:being:v1:'+'a'*43,'embodiment_id':'synthetic-agy'}
    print(json.dumps({'schema':'dm.runtime.status/v1','integrity':'ok',
        'being_ref':source['being_ref'],'manifest_hash':'a'*64,
        'local_origin':{'incarnation_id':'fixture-incarnation','embodiment_id':source['embodiment_id']}}))
    sys.exit(0)
if '--observe-models' in sys.argv:
    print(json.dumps([{'value':'opus', 'resolved':'claude-opus-5-5'},
                      {'value':'claude-fable-5-2[1m]', 'resolved':'claude-fable-5-2'}]))
    sys.exit(0)
if '--observe-runtime' in sys.argv:
    print('{}')
    sys.exit(0)
# Handshake markers live beside this fixture; the managed workspace is isolated per topic.
MARK = Path(__file__).resolve().parent
first = json.loads(sys.stdin.readline())
# Gateway puts the client surface line ("From: Telegram") above the human's text.
if first.get('text', '').startswith('From: ') and '\\n' in first['text']:
    first['surface'], first['text'] = first['text'].split('\\n', 1)
correlation = {key: first[key] for key in ('schema', 'inputId', 'sessionId')}
harness, completion = sys.argv[2:4]
resume_key = 'resumeNativeSessionId' if harness == 'antigravity' else 'resume'
resume = first.get(resume_key)
session = resume or first['sessionId']
if harness == 'claude':
    owner_moved = first['text'] == 'Owner moved this topic to Claude.'
    # A topic created for Codex and moved by its owner runs the owner-configured worker.
    assert first.get('subscriptionRequired') is (None if owner_moved else True), first
    session = resume['sessionId'] if resume else first['freshNativeSessionId']
    if first['text'] == 'Continue the missing session.':
        assert resume and resume['sessionId'] == session
        print(json.dumps({**correlation,'type':'outcome','outcome':{
            'phase':'not_submitted','reason':'claude_resume_session_missing',
            'resumeUnavailable':{'sessionId':session,'scope':resume['scope']},
        }}), flush=True)
        sys.exit(0)
    if first['text'] == 'Handoff for the fresh session.':
        assert resume is None
        completion = 'Fresh session received the handoff.'
        (MARK / 'fresh-native-session').write_text(session)
    elif owner_moved:
        completion = 'Owner-configured Claude ran the moved topic.'
    elif first['text'] == 'Manage your own goal.':
        pass
    elif first['text'].startswith('/goal '):
        # The session's own goal arrives typed as Claude's native command at
        # the next turn boundary, in the same native session.
        assert first.get('nativeGoalCommand') is True and resume and resume['sessionId'] == session, first
        assert first['text'] == '/goal Keep the fixture green', first
        (Path(first['workspace']) / 'native-goal-command').write_text(first['text'])
        completion = 'Native goal command received.'
    elif first['text'] in ('Fable first', 'Fable last', 'Standing profile'):
        expected_model = 'claude-fable-5-2' if first['text'].startswith('Fable') else 'opus'
        assert first['selection'] == {'model':expected_model,'effort':'medium'}, first['selection']
        completion = f'Fixture ran {expected_model} for {first["text"]}'
    elif '[Gateway recovery, not written by the paired human]' in first['text']:
        # The one continuation of a cut turn resumes the same native session.
        assert resume and 'Exit without a resident outcome.' not in first['text'], first
        (MARK / 'rollout-continuation-resume').write_text(resume['sessionId'])
        completion = 'Recovered the cut turn once.'
    else:
        assert resume is None and 'historySeed' not in first
elif harness != 'qwen':
    session = '0c69fb41-9d72-46d6-a8f2-54aa63100855'
if 'Continue this topic from Conversation.' in json.dumps(first):
    assert resume and resume == session
if first['text'] == 'Apply this correction after the active turn.':
    assert resume and resume == session
def respond(frame):
    print(json.dumps({**correlation, **frame}), flush=True)
steer_root = harness in ('qwen', 'minimax') and 'Open a tool boundary for corrections.' in first['text']
resident_steer = harness == 'claude' and 'Recover a correction already written to Claude.' in first['text']
interrupt_fixture = harness == 'claude' and 'Confirm resident interruption.' in first['text']
correction = None
second_correction = None
respond({'type':'prepare_submission','nativeSessionId':session,
         'workspace':first['workspace'],'inputAcceptance':True,'workAcceptance':True,
         'targetedInterrupt':True,'longTurn':True,**({'steering':True} if steer_root or resident_steer or interrupt_fixture else {}),
         **({'sessionScope': 'b'*64, 'progressStream': True} if harness == 'claude' else {})})
decision = json.loads(sys.stdin.readline())
assert decision['committed']
if harness != 'claude':
    assert decision['longTurn']
if harness == 'antigravity':
    assert decision['observeAcceptance']
if decision.get('observeAcceptance'):
    respond({'type':'input_accepted','nativeSessionId':session})
if 'Hold the final for Telegram ingress projection.' in first['text']:
    callback_restart = harness == 'claude' and 'Retain controller receipts across restart.' in first['text']
    def callback(call):
        assert first['controller']
        respond({'type':'controller_call','nativeSessionId':session,'callId':call,
                 'operation':'capabilities','arguments':{}})
        answer = json.loads(sys.stdin.readline())
        assert answer['type'] == 'controller_reply' and answer['callId'] == call and answer['success'], answer
        assert 'operations' in json.loads(answer['text'])
    if callback_restart and 'Hold the controller reply before native write.' not in first['text']:
        callback(1)
    if resident_steer:
        assert decision['steering']
        respond({'type':'steer_ready'})
    if harness == 'claude':
        assert first['progressStream'] and decision['progressStream']
        respond({'type':'native_progress','progress':{'kind':'tool','name':'FixturePrivateTool'}})
        preview = MARK / 'claude-tool-preview-observed'
        until = time.monotonic() + 12
        while not preview.is_file():
            assert time.monotonic() < until
            time.sleep(0.03)
        respond({'type':'native_progress','progress':{'kind':'draft',
                 'text':'Claude is still working. <daimon-result>internal'}})
        cgroup = Path('/proc/self/cgroup')
        if cgroup.is_file():
            (MARK / 'native-cgroup').write_text(cgroup.read_text())
        (MARK / 'native-pid').write_text(str(os.getpid()))
    if 'Restart the portable fixture on the same worker.' in first['text']:
        (MARK / 'native-pid').write_text(str(os.getpid()))
        (MARK / 'native-cgroup').write_text(Path('/proc/self/cgroup').read_text())
    if callback_restart and 'Hold the controller reply before native write.' in first['text']:
        callback(1)
    if resident_steer:
        correction = json.loads(sys.stdin.readline())
        assert correction['type'] == 'steer' and correction['text'] == 'Correct the resident answer.'
        (MARK / 'resident-correction').write_text(correction['id'])
        if 'Acknowledge the correction before restart.' in first['text']:
            respond({'type':'steer_accepted','ids':[correction['id']]})
    if resident_steer and 'Accept a new correction after restart.' in first['text']:
        second_correction = json.loads(sys.stdin.readline())
        assert second_correction['type'] == 'steer' and second_correction['text'] == 'Correct the recovered answer.'
        (MARK / 'resident-later-correction').write_text(second_correction['id'])
        respond({'type':'native_progress','progress':{'kind':'draft',
                 'text':'Claude is still working. Resumed stream.'}})
    if interrupt_fixture:
        if 'Interrupt after restart.' in first['text']:
            attachment = MARK / 'resident-interrupt-attachment'
            until = time.monotonic() + 14
            while not attachment.is_file():
                assert time.monotonic() < until
                time.sleep(0.03)
            callback(2)
            respond({'type':'native_progress','progress':{'kind':'draft',
                     'text':'Claude is still working. Resumed stream.'}})
        assert decision['targetedInterrupt']
        assert json.loads(sys.stdin.readline()) == {**correlation, 'type':'interrupt'}
        (MARK / 'resident-native-interrupt').touch()
    marker = MARK / 'release-telegram-ingress-fixture'
    until = time.monotonic() + 14
    while not marker.is_file():
        assert time.monotonic() < until, 'The native final was never released'
        time.sleep(0.03)
    if 'Exit without a resident outcome.' in first['text']:
        sys.exit(5)
    fixture_outcome = {'sessionId': session}
    if interrupt_fixture:
        fixture_outcome.update(phase='interrupted', cancelled=[], steerSubmitted=[])
    elif 'Return the resident quota outcome.' in first['text']:
        fixture_outcome.update(phase='subscription_limited',
            limit={'window':'five_hour', 'resets_at':int(time.time()) + 60},
            workObserved=True, terminalObserved=True)
    elif 'Return the resident uncertain outcome.' in first['text']:
        fixture_outcome.update(phase='uncertain')
    if 'phase' in fixture_outcome:
        respond({'type':'outcome', 'outcome':fixture_outcome})
        sys.exit(0)
    if callback_restart:
        callback(2)
    if 'Write a file after Gateway restarts.' in first['text']:
        (Path(first['outputDirectory']) / 'resumed.txt').write_bytes(b'Resident output after restart.')

    if resident_steer:
        if 'Acknowledge the correction before restart.' not in first['text']:
            respond({'type':'steer_accepted','ids':[correction['id']]})
        if second_correction:
            respond({'type':'steer_accepted','ids':[second_correction['id']]})
        respond({'type':'steer_result','ids':[item['id'] for item in (correction, second_correction) if item],
                 'text':None})
if harness == 'antigravity' and first['text'] == 'Hold the active turn for one correction.':
    marker = MARK / 'release-antigravity-correction-fixture'
    until = time.monotonic() + 14
    while not marker.is_file():
        assert time.monotonic() < until, 'The native final was never released'
        time.sleep(0.03)
if harness == 'antigravity' and 'Continue this topic from Conversation.' in first['text']:
    release = MARK / 'release-accepted-original-fixture'
    until = time.monotonic() + 14
    while not release.is_file():
        assert time.monotonic() < until, 'The native final was never released'
        time.sleep(0.03)
if first['text'] == 'Coordinate one fixture task and retain the result.':
    assert first['controller']
    def controller(call_id, operation, arguments):
        respond({'type':'controller_call','nativeSessionId':session,'callId':call_id,
                 'operation':operation,'arguments':arguments})
        answer = json.loads(sys.stdin.readline())
        assert answer['type'] == 'controller_reply' and answer['callId'] == call_id and answer['success'], answer
        return json.loads(answer['text'])
    root = controller(1, 'coordination_inputs', {})['inputs'][0]['instruction']
    admitted = controller(2, 'session_request', {
        'parent_instruction':root,'request_id':'one-qualified-handoff','selector':'Beta',
        'text':'Relay back the selected canonical fixture result.'})
    assert admitted['new_admission']
if first['text'] == 'Manage your own goal.':
    # A session manages its own goal with session_goal; no human types /goal.
    assert first['controller']
    def own_goal(call_id, arguments):
        respond({'type':'controller_call','nativeSessionId':session,'callId':call_id,
                 'operation':'session_goal','arguments':arguments})
        answer = json.loads(sys.stdin.readline())
        assert answer['type'] == 'controller_reply' and answer['callId'] == call_id and answer['success'], answer
        return json.loads(answer['text'])
    result = own_goal(1, {'action':'set','condition':'Keep the fixture green'})
    assert result['attribution']['by'] == 'session' and result['attribution']['action'] == 'set', result
    if harness == 'claude':
        assert result['kind'] == 'local_session_request' and result['new_admission'], result
    else:
        assert result['harness'] == 'gateway' and result['goal']['status'] == 'active', result
        assert result['goal']['objective'] == 'Keep the fixture green', result
        done = own_goal(2, {'action':'complete'})
        assert done['goal']['status'] == 'complete' and done['attribution']['action'] == 'complete', done
    completion = 'Own goal recorded.'
if 'Qualified canonical fixture result.' in first['text']:
    assert first['controller'] and resume == session
    completion = 'Canonical fixture return resumed the same portable session.'
if 'Hold this input for targeted interrupt.' in first['text']:
    assert decision['targetedInterrupt']
    command = json.loads(sys.stdin.readline())
    assert command == {**correlation, 'type':'interrupt'}
    respond({'type':'outcome','outcome':{'phase':'interrupted','sessionId':session}})
    sys.exit(0)
if steer_root:
    assert decision.get('steering')
    respond({'type':'steer_ready'})
    first_edit = json.loads(sys.stdin.readline())
    second_edit = json.loads(sys.stdin.readline())
    third_edit = json.loads(sys.stdin.readline())
    assert all(item['type'] == 'steer' for item in (first_edit, second_edit, third_edit))
    assert 'Apply the confirmed correction.' in first_edit['text'], first_edit
    assert 'Preserve the uncertain correction.' in second_edit['text'], second_edit
    assert 'Queue an undrained correction.' in third_edit['text'], third_edit
    respond({'type':'steer_result','ids':[first_edit['id']],'text':None})
    respond({'type':'outcome','outcome':{'phase':'completed','sessionId':session,
        'text':'Confirmed portable correction final.',
        'steerSubmitted':[first_edit['id'],second_edit['id']]}})
    sys.exit(0)
if 'First explicit input after initialization.' in first['text']:
    time.sleep(float(sys.argv[1]))
respond({'type':'outcome','outcome':{'phase':'completed','sessionId':session,
                                    'text':completion,
                                    **({'steerSubmitted':[item['id'] for item in (correction, second_correction) if item]}
                                       if resident_steer else {})}})
''')
                delay = 135 if (os.environ.get('PORTABLE_TEST_PRODUCTION_DEADLINE') == '1' or
                                os.environ.get('AGY_TEST_PRODUCTION_DEADLINE') == '1') else 0
                command = ['/usr/bin/python3', str(worker), str(delay), harness, completion]
                if harness == 'qwen':
                    releases = self.root / 'worker-releases'
                    release = releases / 'original'
                    release.mkdir(parents=True, mode=0o700)
                    worker_entry = release / worker.name
                    worker_entry.write_bytes(worker.read_bytes())
                    selector = releases / 'selected'
                    selector.symlink_to(release.name)
                    launcher = pathlib.Path(__file__).resolve().parents[1] / 'scripts/selected_worker.py'
                    command = ['/usr/bin/python3', str(launcher), str(selector),
                               '/usr/bin/python3', worker.name, str(delay), harness, completion]
                projection = '[interaction]\ntelegram_projection=true\n'
                if harness == 'antigravity':
                    projection += 'telegram_entry_projection=true\n'
                config = config.replace('[interaction]\n', projection, 1)
                matrix = {
                    'body': {'beingRef': 'dm:being:v1:' + 'a' * 43,
                             'embodimentId': 'synthetic-agy', 'incarnationId': 'fixture-incarnation',
                             'manifestHash': 'a' * 64},
                    'matrixStatusCommand': ['/usr/bin/python3', str(worker)],
                }
                if real_antigravity:
                    node = shutil.which('node')
                    assert node is not None
                    adapter = pathlib.Path(__file__).resolve().parents[1] / 'adapters/acp/gateway-worker.mjs'
                    command = [node, str(adapter)]
                    profile.write_text(json.dumps({
                        'adapter': 'agy', 'binary': str(pathlib.Path(real_antigravity).resolve()),
                        'cwd': str(self.root), 'home': str(pathlib.Path.home()),
                        'model': 'gemini-4-neon', 'effort': 'medium',
                        **matrix,
                    }))
                    profile.chmod(0o600)
                elif real_minimax:
                    source_config = tomllib.loads(pathlib.Path(real_minimax).read_text())
                    worker_command = source_config['interaction']['minimax_foreground']['worker_command']
                    profile_argument = worker_command.index('--profile')
                    assert profile_argument == len(worker_command) - 2
                    command = worker_command[:profile_argument]
                    selected_worker = json.loads(pathlib.Path(worker_command[-1]).read_text())
                    guidance = self.root / 'fixture-body.md'
                    guidance.write_text('This is an isolated Gateway qualification. Follow the requested marker format.')
                    guidance.chmod(0o600)
                    profile.write_text(json.dumps({
                        'binary': selected_worker['binary'], 'stateRoot': selected_worker['stateRoot'],
                        'cwd': str(self.root), 'bodyGuidanceFile': str(guidance), **matrix,
                    }))
                    profile.chmod(0o600)
                command += ['--profile', str(profile)]
                if harness == 'claude':
                    command += ['--session-selection-v1']
                resident_config = ''
                if resident:
                    for key in ('XDG_RUNTIME_DIR', 'DBUS_SESSION_BUS_ADDRESS'):
                        self.extra_env = {**getattr(self, 'extra_env', {}), key: os.environ[key]}
                    state = self.root / 'resident'
                    state.mkdir(mode=0o700)
                    broker_dir = pathlib.Path(__file__).resolve().parents[1] / 'scripts'
                    fixture_broker = self.root / 'disconnect-broker.py'
                    fixture_broker.write_text(f'''import asyncio
import sys
from pathlib import Path
sys.path.insert(0, {str(broker_dir)!r})
import resident_worker

class DisconnectOnce(resident_worker.ResidentWorker):
    async def submit(self, seq, frame):
        hold = Path({str(self.root / 'controller-reply-held')!r})
        if {retry_reply!r} and frame.get("type") == "controller_reply" and frame.get("callId") == 1 and not hold.exists():
            hold.touch()
            release = Path({str(self.root / 'controller-reply-handoff')!r})
            async with asyncio.timeout(10):
                while not release.exists():
                    await asyncio.sleep(0.02)
            raise ConnectionResetError("synthetic Gateway exit before writing the callback reply")
        return await super().submit(seq, frame)

    def read(self, cursor):
        marker = Path({str(self.root / 'collector-disconnected')!r})
        if cursor == 2 and not marker.exists():
            marker.touch()
            raise ConnectionResetError("synthetic collector connection loss")
        return super().read(cursor)

resident_worker.ResidentWorker = DisconnectOnce
resident_worker.main()
''')
                    resident_config = f"""
[{section}.resident_worker]
systemd_run="/usr/bin/systemd-run"
broker_command=["/usr/bin/python3","-B",{json.dumps(str(fixture_broker))}]
state_root={json.dumps(str(state))}
"""
                self.config.write_text(config + f"""
[{section}]
interaction_direct=true
agy_cli={json.dumps(harness == "antigravity")}
worker_command={json.dumps(command)}
[{section}.transport]
command=["/usr/bin/python3",{json.dumps(str(worker))}]
source={{kind="body",being_ref="dm:being:v1:{'a' * 43}",embodiment_id="synthetic-agy"}}
timeout_seconds=5
""" + resident_config)
            return super().start()

        def created_topic(self, payload):
            self.topic_calls += 1
            assert payload == {'chat_id': 100, 'name': title}
            return {'message_thread_id': 77, 'name': payload['name']}

    j = EmptyCreation(binary)
    j.resident_uploads = []

    def assert_projected(expected):
        present = []
        def visible():
            present[:] = j.read('presentation', 'list', '0', '0')['result']['items']
            return any(item.get('preview') == expected and item.get('kind') == 'worker_result'
                       for item in present)
        j.wait(visible)
        selected_reply = next(item for item in present if item.get('preview') == expected
                              and item.get('kind') == 'worker_result')
        proof = j.read('presentation', 'part', selected_reply['id'], selected_reply['revision'], '0')['result']
        assert proof['text'] == expected and proof['target'] == {'chat_id': 100, 'thread_id': 77}, proof

    try:
        j.prepare(seed_entry=True)
        j.allow_native_launch = True
        original = j.admit(f'Create {title} using {label} with no first turn.', topic=7)
        j.wait(lambda: j.row('SELECT count(*) FROM interaction_direct_parents') == [(1,)])
        selected = {'harness': harness}
        if harness == 'antigravity':
            selected.update(model='gemini-4-neon', effort='medium')
        args = {'input_ref': original, 'name': title, 'reason': 'Explicitly requested empty topic.',
                'context_selectors': [], 'empty_profile': selected}
        j.read('creation', 'empty', json.dumps(args), ok=False)
        assert j.topic_calls == 0
        alpha = j.access(7)
        parent = j.cli(alpha, 'coordination_inputs')['inputs'][0]
        assert j.cli(alpha, 'session_request', {
            'parent_instruction': parent['instruction'], 'request_id': 'create-empty-first-hop',
            'selector': 'general', 'text': 'Use the exact original for an empty profiled topic.',
        })['new_admission']
        j.wait(lambda: j.instructions(1) and j.instructions(1)[0][1] == 'accepted')
        entry = j.access(1)
        j.cli(entry, 'create', {**args, 'empty_profile': {**selected, 'effort': 'high'}}, ok=False)
        j.cli(entry, 'create', {**args, 'context_selectors': ['Alpha']}, ok=False)
        if harness == 'qwen':
            # The failed answer leaves the independently accepted original.
            import sqlite3
            thread = 'native-topic-7'
            j.broadcast(thread, 'turn/completed', {'turn': {'id': j.runs[thread], 'status': 'failed'}})
            native_turn = 'SELECT turn_id FROM incoming_updates WHERE update_id=?'
            j.wait(lambda: j.row(f'SELECT status FROM turns WHERE id=({native_turn})',
                                 (original,)) == [('failed',)])
            j.read('creation', 'empty', json.dumps(args), ok=False)
            j.read('creation', 'empty', json.dumps({**args, 'origin_topic': 8}), ok=False)
            j.cli(entry, 'create', {**args, 'origin_topic': 7}, ok=False)
            with sqlite3.connect(j.root / 'state.sqlite') as db:
                receipt, = db.execute('SELECT native_turn FROM native_input_receipts WHERE update_id=?',
                                      (original,)).fetchone()
                db.execute('UPDATE native_input_receipts SET native_turn=? WHERE update_id=?',
                           ('unmatching-turn', original))
            try:
                j.read('creation', 'empty', json.dumps({**args, 'origin_topic': 7}), ok=False)
                assert j.topic_calls == 0
            finally:
                with sqlite3.connect(j.root / 'state.sqlite') as db:
                    db.execute('UPDATE native_input_receipts SET native_turn=? WHERE update_id=?',
                               (receipt, original))
        if harness == 'claude':
            profile_path = j.root / 'empty-profile.json'
            paired_profile = profile_path.read_text()
            unpaired_profile = json.loads(paired_profile)
            del unpaired_profile['subscriptionEmail']
            profile_path.write_text(json.dumps(unpaired_profile))
            try:
                j.cli(entry, 'create', args, ok=False)
            finally:
                profile_path.write_text(paired_profile)
        assert j.topic_calls == 0
        assert j.read('creation', 'status-original', str(original))['result']['phase'] == 'not_found'
        before = sum(m.get('method') in ('thread/start', 'turn/start') for m in j.rpc)
        if harness in ('antigravity', 'qwen', 'minimax'):
            # 13918ed7: a fixed-directory worker cannot create a managed conversation
            # until it supports a per-topic directory. No intent, topic or native work.
            owner_args = {**args, 'origin_topic': 7} if harness == 'qwen' else args
            refused = j.read('creation', 'empty', json.dumps(owner_args), ok=False)
            assert 'requires a fixed directory' in json.dumps(refused), refused
            if harness != 'qwen':
                refused = j.cli(entry, 'create', args, ok=False)
                assert 'fixed_topic_workspace_unavailable' in refused.stdout, refused.stdout
            assert j.topic_calls == 0
            assert j.read('creation', 'status-original', str(original))['result']['phase'] == 'not_found'
            assert sum(m.get('method') in ('thread/start', 'turn/start') for m in j.rpc) == before
            print(f'PASS {label} empty topic creation is refused before any effect: fixed worker directory')
            return
        if harness in ('claude', 'qwen', 'minimax'):
            j.read('creation', 'empty', json.dumps({**args, 'empty_profile': None}), ok=False)
            j.read('creation', 'empty', json.dumps({**args, 'context_selectors': ['Alpha']}), ok=False)
            assert j.topic_calls == 0
            owner_args = {**args, 'origin_topic': 7} if harness == 'qwen' else args
            created = j.read('creation', 'empty', json.dumps(owner_args))['result']
        else:
            created = j.cli(entry, 'create', args)
        assert created['kind'] == 'created_empty_destination' and created['selector'] == 't77'
        assert created['operation']['instructions'] == []
        binding = created['binding']
        assert {k: binding[k] for k in selected} == selected and binding['native_session'] is None
        workspace = j.read('topics', 'workspace', 'status', '77')['result']
        assert workspace['folder_ready']
        assert pathlib.Path(workspace['conversation_folder']).parent == j.root / 'conversation-folders'
        # A new Claude topic starts in its permanent folder; fixed workers keep their profile directory.
        working_directory = pathlib.Path(workspace['working_directory'])
        assert working_directory == (pathlib.Path(workspace['conversation_folder']) if claude else j.root)
        assert j.row('SELECT id,codex_thread_id,force_fresh_thread FROM sessions WHERE thread_id=77') == [
            (binding['conversation_id'], None, 1)]
        assert j.row('SELECT count(*) FROM turns WHERE session_id=?', (binding['conversation_id'],)) == [(0,)]
        assert j.instructions(77) == []
        assert sum(m.get('method') in ('thread/start', 'turn/start') for m in j.rpc) == before
        status = j.cli(entry, 'creation_status', {'input_ref': original})
        assert status['phase'] == 'ready' and status['id'] == created['operation']['id']
        assert j.read('creation', 'status-original', str(original))['result']['id'] == status['id']
        assert j.cli(entry, 'creation_resume', {'input_ref': original})['id'] == status['id']
        j.cli(entry, 'dispatch', {'input_ref': original,
              'destinations': [{'selector': 't77', 'relation': 'new', 'requests': []}]}, ok=False)
        assert j.instructions(77) == []
        assert j.row('SELECT count(*) FROM turns WHERE session_id=?', (binding['conversation_id'],)) == [(0,)]
        if harness == 'claude':
            assert status['intent']['context']['empty_profile'] == {'harness': 'claude'}
            assert j.topic_calls == 1
            # A Claude topic created with an older shared-directory binding moves
            # into its own permanent folder through a projectless migration.
            import sqlite3
            folder = workspace['conversation_folder']
            conversation = str(binding['conversation_id'])
            j.stop()
            with sqlite3.connect(j.root / 'state.sqlite') as db:
                db.execute('UPDATE sessions SET cwd=? WHERE thread_id=77', (str(j.root),))
            j.start()
            j.wait_control_socket(j.socket)
            assert j.read('topics', 'workspace', 'status', '77')['result']['working_directory'] == str(j.root)
            migration = str(uuid.uuid4())
            prepared = j.read('topics', 'workspace', 'prepare', '77', conversation, migration)['result']
            assert prepared['state'] == 'prepared', prepared
            committed = j.read('topics', 'workspace', 'commit', '77', conversation, migration)['result']
            assert committed['state'] == 'committed', committed
            moved = j.read('topics', 'workspace', 'status', '77')['result']
            assert moved['working_directory'] == folder, moved
            print(f'PASS {label} pinned Claude topic moves into its own folder')
            if not resident:
                j.admit('/model opus', topic=77)
                j.wait(lambda: j.has('Model set for the next turns', 77))
                j.admit('/effort medium', topic=77)
                j.wait(lambda: j.has('Effort set for the next turns', 77))
                j.admit('/model fable 2', topic=77)
                j.wait(lambda: j.has('Fable has 2 turns left', 77))
                assert j.row('SELECT count(*) FROM turns WHERE session_id=?', (binding['conversation_id'],)) == [(0,)]
                for text, model in (('Fable first', 'claude-fable-5-2'),
                                    ('Fable last', 'claude-fable-5-2'), ('Standing profile', 'opus')):
                    j.admit(text, topic=77)
                    j.wait(lambda: j.has(f'Fixture ran {model} for {text}', 77))
                assert j.row(
                    "SELECT count(*),count(DISTINCT native_thread_id) FROM turns "
                    "WHERE session_id=? AND status='completed' AND execution_harness='claude'",
                    (binding['conversation_id'],),
                ) == [(3, 1)]
                assert j.row('SELECT codex_thread_id FROM sessions WHERE thread_id=77') == [(None,)]
                assert sum(m.get('method') in ('thread/start', 'turn/start') for m in j.rpc) == before
                # The session sets its own goal without a human /goal: Gateway
                # announces it and types the native /goal at the next boundary.
                j.admit('Manage your own goal.', topic=77)
                j.wait(lambda: j.has('Own goal recorded.', 77))
                j.wait(lambda: j.has('Goal set by Daimon: Keep the fixture green', 77))
                goal_inputs = lambda: [row for row in j.instructions(77)
                                       if json.loads(row[2]).get('text') == '/goal Keep the fixture green']
                j.wait(lambda: len(goal_inputs()) == 1 and j.row(
                    'SELECT status FROM turns WHERE id=?', (json.loads(goal_inputs()[0][2])['local_turn'],)
                ) == [('completed',)])
                # The worker received it as Claude's native /goal command, in the same session.
                assert (working_directory / 'native-goal-command').read_text() == '/goal Keep the fixture green'
                print('PASS a Claude session sets its own goal: announced, then typed as native /goal at its next turn')
                from select import select
                [(old_native, old_generation)] = j.row(
                    "SELECT native_thread_id,execution_generation FROM turns WHERE session_id=? AND status='completed' ORDER BY id DESC LIMIT 1",
                    (binding['conversation_id'],),
                )
                missing = j.admit('Continue the missing session.', topic=77)
                # Product copy since eeab6b58 is the paired human's Spanish notice.
                j.wait(lambda: j.has("La sesión anterior no está disponible", 77) and j.has("/new en este topic", 77))
                pending = (
                    "SELECT i.phase,json_extract(i.doc,'$.preparation_failure'),t.native_thread_id "
                    "FROM interaction_instructions i JOIN interaction_sources s ON s.id=i.input_id "
                    "JOIN turns t ON t.id=json_extract(i.doc,'$.local_turn') WHERE s.update_id=?"
                )
                assert j.row(pending, (missing,)) == [('retained_unsent', 'claude_resume_session_missing', old_native)]
                assert not (j.root / 'fresh-native-session').exists()
                ready, _, _ = select([j.process.stdout, j.process.stderr], [], [], 1)
                assert ready, 'Missing operator diagnostic'
                logs = b''.join(os.read(stream.fileno(), 16384) for stream in ready).decode(errors='replace')
                assert 'claude_resume_session_missing' in logs and 'input was not submitted' in logs, logs

                j.admit('/new', topic=77)
                j.wait(lambda: j.has('The next message will start a fresh session', 77))
                assert not (j.root / 'fresh-native-session').exists()
                j.admit('Handoff for the fresh session.', topic=77)
                j.wait(lambda: j.has('Fresh session received the handoff.', 77))
                [(new_native, new_generation)] = j.row(
                    "SELECT native_thread_id,execution_generation FROM turns "
                    "WHERE session_id=? AND status='completed' AND native_thread_id<>?",
                    (binding['conversation_id'], old_native),
                )
                assert new_native and new_native == (j.root / 'fresh-native-session').read_text()
                assert new_generation != old_generation
                assert j.row(pending, (missing,)) == [('retained_unsent', 'claude_resume_session_missing', old_native)]
                print('PASS missing Claude session retains the original, explains /new, logs the reason, and starts fresh only on the later handoff')
                print('PASS Claude Code creates empty and restores Opus medium after two Fable turns on one native thread')
                # Owner migration (Moia Trek, 2026-12-05): the topic was created with a
                # Codex creation profile and its owner later configured it for Claude.
                # Before the fix every turn retained its original with "Select an
                # owner-configured direct worker ... Claude requires the paired
                # subscription worker". The owner harness supersedes the creation profile.
                import sqlite3
                j.stop()
                with sqlite3.connect(j.root / 'state.sqlite') as db:
                    db.execute("""UPDATE interaction_creations SET doc=json_set(doc,
                        '$.context.empty_profile',json('{"harness":"codex"}'))""")
                j.config.write_text(j.config.read_text()
                                    + '\n[[interaction.targets]]\nname="MovedClaude"\ntopic_id=77\nharness="claude"\n')
                j.start()
                j.wait_control_socket(j.socket)
                moved = j.admit('Owner moved this topic to Claude.', topic=77)
                outcome = (
                    "SELECT i.phase FROM interaction_instructions i "
                    "JOIN interaction_sources s ON s.id=i.input_id WHERE s.update_id=?"
                )
                j.wait(lambda: j.has('Owner-configured Claude ran the moved topic.', 77)
                       or j.row(outcome, (moved,)) == [('retained_unsent',)])
                if not j.has('Owner-configured Claude ran the moved topic.', 77):
                    ready, _, _ = select([j.process.stdout, j.process.stderr], [], [], 1)
                    logs = b''.join(os.read(stream.fileno(), 65536) for stream in ready).decode(errors='replace')
                    raise AssertionError('Owner-configured Claude retained the original: '
                                         + next((line for line in logs.splitlines()
                                                 if 'owner-configured direct worker' in line), logs[-2000:]))
                assert j.row(
                    "SELECT count(*) FROM turns WHERE session_id=? AND status='completed' AND execution_harness='claude'",
                    (binding['conversation_id'],),
                )[0][0] >= 5
                print('PASS owner-configured Claude supersedes a Codex creation profile for direct human input')
                return
            prompt = first_prompt + ' Hold the final for Telegram ingress projection.'
            if restart_resident:
                prompt += ' Retain controller receipts across restart.'
            if retry_reply:
                prompt += ' Hold the controller reply before native write.'
            if recover_steer:
                prompt += ' Recover a correction already written to Claude.'
            if steer_ack_before:
                prompt += ' Acknowledge the correction before restart.'
            if steer_after:
                prompt += ' Accept a new correction after restart.'
            if artifact:
                prompt += ' Write a file after Gateway restarts.'
            if resident_terminal:
                prompt += {
                    'uncertain': ' Return the resident uncertain outcome.',
                    'subscription_limited': ' Return the resident quota outcome.',
                    'interrupted': ' Confirm resident interruption.',
                    'exited': ' Exit without a resident outcome.',
                }[resident_terminal]
            if resident_terminal == 'interrupted' and interrupt_after:
                prompt += ' Interrupt after restart.'
            rollout = str(uuid.uuid4())
            fence = j.read('rollout', 'begin', rollout)['result']
            assert fence['ready'] and fence['preparing'] == 0
            j.read('rollout', 'cancel', str(uuid.uuid4()), ok=False)
            assert j.read('rollout', 'status', rollout)['result'] == fence
            update = j.admit(prompt, topic=77)
            query = ("SELECT i.phase,json_extract(i.doc,'$.local_turn') "
                     "FROM interaction_instructions i JOIN interaction_sources s ON i.input_id=s.id "
                     "WHERE s.update_id=?")
            j.wait(lambda: j.row(query, (update,)) == [('retained_unsent', None)])
            assert j.row('SELECT count(*) FROM turns WHERE session_id=?', (binding['conversation_id'],)) == [(0,)]
            j.stop()
            j.start()
            j.wait_control_socket(j.socket)
            assert not j.read('rollout', 'status', rollout)['result']['armed']
            if restart_resident:
                j.wait((j.root / 'resident-draft-observed').exists)
                j.wait((j.root / 'native-pid').exists)
                native = int((j.root / 'native-pid').read_text())
                [(local, native_thread, attempt)] = j.row(
                    "SELECT id,native_thread_id,resident_attempt FROM turns WHERE session_id=? AND status='running'",
                    (binding['conversation_id'],),
                )
                if artifact:
                    [(anchor,)] = j.row('SELECT resident_output_anchor FROM turns WHERE id=?', (local,))
                    anchor = json.loads(anchor)
                    out = pathlib.Path(anchor['directory'])
                    assert out.relative_to(working_directory).parts[:2] == ('.telecodex', 'turns')
                    assert out.name == 'out' and out.is_dir()
                    assert (out.stat().st_dev, out.stat().st_ino) == (anchor['device'], anchor['inode'])
                if retry_reply:
                    j.wait((j.root / 'controller-reply-held').exists)
                [(call_id, reply)] = j.row(
                    'SELECT call_id,reply FROM resident_controller_receipts WHERE turn_id=?', (local,),
                )
                assert call_id == 1 and reply
                first_reply = json.loads(reply)
                if retry_reply:
                    import sqlite3
                    with sqlite3.connect(j.root / 'resident' / uuid.UUID(attempt).hex / 'journal.sqlite') as worker_db:
                        assert worker_db.execute('SELECT count(*) FROM input').fetchone() == (2,)
                if recover_steer:
                    j.admit('Correct the resident answer.', topic=77)
                    j.wait((j.root / 'resident-correction').exists)
                    correction = (j.root / 'resident-correction').read_text()
                    phase = 'accepted' if steer_ack_before else 'steering'
                    j.wait(lambda: j.row('SELECT phase FROM interaction_instructions WHERE id=?',
                                         (correction,)) == [(phase,)])
                if resident_terminal == 'interrupted' and not interrupt_after:
                    j.admit('/interrupt', topic=77)
                    j.wait((j.root / 'resident-native-interrupt').exists)
                live_gate = str(uuid.uuid4())
                assert j.read('rollout', 'begin', live_gate)['result']['ready']
                predecessor = j.process.pid
                j.stop()
                assert pathlib.Path(f'/proc/{native}').exists()
                if replace_artifact_dir:
                    out.rename(out.with_name('original-output'))
                    out.mkdir()
                if retry_reply:
                    (j.root / 'controller-reply-handoff').touch()
                j.start()
                assert j.process.pid != predecessor
                j.wait_control_socket(j.socket)
                assert j.row(
                    "SELECT id,native_thread_id,resident_attempt,status FROM turns WHERE session_id=?",
                    (binding['conversation_id'],),
                ) == [(local, native_thread, attempt, 'running')]
                assert pathlib.Path(f'/proc/{native}').exists()
                if resident_terminal == 'interrupted' and interrupt_after:
                    # A post-restart draft is an observable successor attachment.
                    (j.root / 'resident-interrupt-attachment').touch()
                    j.wait((j.root / 'resident-post-restart-draft').exists)
                    j.admit('/interrupt', topic=77)
                    j.wait((j.root / 'resident-native-interrupt').exists)
                if steer_after:
                    j.admit('Correct the recovered answer.', topic=77)
                    j.wait((j.root / 'resident-later-correction').exists)
                    later = (j.root / 'resident-later-correction').read_text()
                    j.wait((j.root / 'resident-post-restart-draft').exists)
                    assert later != correction
                    assert j.row("SELECT phase,json_extract(doc,'$.local_turn') FROM interaction_instructions WHERE id=?",
                                 (later,)) == [('steering', local)]
                (j.root / 'release-telegram-ingress-fixture').touch()
            else:
                j.wait((j.root / 'release-telegram-ingress-fixture').exists)
            if resident_terminal:
                import sqlite3
                expected = 'cancelled' if resident_terminal == 'interrupted' else 'uncertain'
                j.wait(lambda: any(row[1] == expected and json.loads(row[2]).get('local_turn') == local
                                   for row in j.instructions(77)))
                [(session_turn, terminal_status, cursor)] = j.row(
                    'SELECT id,status,resident_output_cursor FROM turns WHERE id=?', (local,),
                )
                assert session_turn == local and terminal_status != 'running'
                [document] = [json.loads(row[2]) for row in j.instructions(77)
                              if json.loads(row[2]).get('local_turn') == local]
                if resident_terminal == 'subscription_limited':
                    assert document['subscription_limit']['window'] == 'five_hour'
                    assert isinstance(document['subscription_limit']['resets_at'], int)
                    j.wait(lambda: j.has('Claude Code reached its 5-hour usage limit.', 77))
                    assert sum(source.get('message_thread_id') == 77 and
                               'Claude Code reached its 5-hour usage limit.' in source.get('text', '')
                               for source, _ in j.messages) == 1
                if resident_terminal == 'interrupted':
                    assert document['native_interrupt_confirmed']
                assert j.row('SELECT count(*) FROM interaction_results WHERE local_turn=?', (local,)) == [(0,)]
                assert not j.has(completion, 77)
                [journal] = (j.root / 'resident').glob('*/journal.sqlite')
                j.wait(lambda: not (journal.parent / 'worker.sock').exists())
                with sqlite3.connect(journal) as db:
                    assert db.execute('SELECT max(seq) FROM output').fetchone() == (cursor,)
                    assert db.execute('SELECT status,code FROM terminal').fetchone() == (
                        'exited', 5 if resident_terminal == 'exited' else 0
                    )
                    written = db.execute(
                        "SELECT json_extract(frame,'$.type') FROM input WHERE status='written' ORDER BY seq"
                    ).fetchall()
                    assert written == [('start',), ('submission_decision',), ('controller_reply',)] + (
                        ([('controller_reply',)] if interrupt_after else []) + [('interrupt',)]
                        if resident_terminal == 'interrupted' else []
                    ), written
                print(f'PASS Gateway settled resident {resident_terminal} on the original turn')
                if resident_terminal == 'exited':
                    continuation = ("SELECT i.id,i.phase,json_extract(i.doc,'$.native_thread') "
                                    "FROM interaction_instructions i JOIN interaction_sources s ON s.id=i.input_id "
                                    "WHERE s.channel='local-rollout-continuation'")
                    j.wait(lambda: j.has('Recovered the cut turn once.', 77), seconds=30)
                    [(next_id, next_phase, next_thread)] = j.row(continuation)
                    assert next_phase == 'accepted' and next_thread == native_thread
                    assert j.row("SELECT phase,json_extract(doc,'$.rollout_cut.claim'),"
                                 "json_extract(doc,'$.rollout_cut.cause') FROM interaction_instructions "
                                 "WHERE json_extract(doc,'$.local_turn')=?", (local,)) == [
                        ('uncertain', next_id, 'resident_worker_exited')]
                    assert j.row('SELECT count(*) FROM interaction_results WHERE local_turn=?', (local,)) == [(0,)]
                    assert sum(source.get('message_thread_id') == 77 and
                               'Recovered the cut turn once.' in source.get('text', '')
                               for source, _ in j.messages) == 1
                    __import__('time').sleep(2)
                    assert len(j.row(continuation)) == 1
                    print('PASS one attributed continuation resumed the cut native session; the original was not resent')
                return
            j.wait(lambda: j.has(completion, 77))
            assert j.row("SELECT status,execution_harness FROM turns WHERE session_id=?",
                         (binding['conversation_id'],)) == [('completed', 'claude')]
            if artifact and replace_artifact_dir:
                assert (out / 'resumed.txt').is_file()
                assert j.row('SELECT phase FROM interaction_artifact_jobs WHERE local=?', (local,)) == []
                assert not j.resident_uploads
            elif artifact:
                import hashlib
                payload = b'Resident output after restart.'
                digest = hashlib.sha256(payload).hexdigest()
                j.wait(lambda: j.row('SELECT phase FROM interaction_artifact_jobs WHERE local=?',
                                     (local,)) == [('done',)])
                assert j.row('SELECT name,sha256 FROM interaction_artifacts WHERE source_local=?',
                             (local,)) == [('resumed.txt', digest)]
                j.wait(lambda: j.resident_uploads == [('resumed.txt', payload)])
            assert j.row('SELECT codex_thread_id FROM sessions WHERE thread_id=77') == [(None,)]
            assert sum(m.get('method') in ('thread/start', 'turn/start') for m in j.rpc) == before
            if resident:
                import sqlite3
                native_group = (j.root / 'native-cgroup').read_text()
                gateway_group = pathlib.Path(f'/proc/{j.process.pid}/cgroup').read_text()
                assert 'daimon-worker-' in native_group and native_group != gateway_group
                assert (j.root / 'collector-disconnected').exists()
                [journal] = (j.root / 'resident').glob('*/journal.sqlite')
                j.wait(lambda: not (journal.parent / 'worker.sock').exists())
                assert j.row(
                    "SELECT count(*) FROM interaction_results r JOIN turns t ON r.local_turn=t.id "
                    "WHERE t.session_id=? AND r.body=?",
                    (binding['conversation_id'], completion),
                ) == [(1,)]
                assert len([m for m, _ in j.messages
                            if m.get('message_thread_id') == 77 and completion in m.get('text', '')]) == 1
                [(attempt, cursor)] = j.row(
                    "SELECT resident_attempt,resident_output_cursor FROM turns WHERE session_id=?",
                    (binding['conversation_id'],),
                )
                assert uuid.UUID(attempt).hex == journal.parent.name
                with sqlite3.connect(journal) as db:
                    assert db.execute("SELECT max(seq) FROM output").fetchone() == (cursor,)
                    assert db.execute("SELECT status,code FROM terminal").fetchall() == [('exited', 0)]
                    written = db.execute(
                        "SELECT json_extract(frame,'$.type'),json_extract(frame,'$.callId') "
                        "FROM input WHERE status='written' ORDER BY seq"
                    ).fetchall()
                    assert written == [('start', None), ('submission_decision', None)] + (
                        [('controller_reply', 1)] + ([('steer', None)] if recover_steer else [])
                        + ([('steer', None)] if steer_after else [])
                        + [('controller_reply', 2)] if restart_resident else []
                    ), written
                    if recover_steer:
                        assert j.row('SELECT phase FROM interaction_instructions WHERE id=?',
                                     (correction,)) == [('accepted',)]
                    if steer_after:
                        assert j.row("SELECT phase,json_extract(doc,'$.local_turn') FROM interaction_instructions WHERE id=?",
                                     (later,)) == [('accepted', local)]
                    if restart_resident:
                        (retained_reply,) = db.execute('SELECT frame FROM input WHERE seq=3').fetchone()
                        assert json.loads(retained_reply) == first_reply
                print('PASS Gateway restarted, retained the same turn and delivered each callback reply once' if restart_resident
                      else 'PASS Gateway reconnected to the same external Claude worker after a collector connection loss')
            print('PASS Claude Code creates empty, then a later original shows a live draft before one final')
            return
        if not live_provider:
            first_prompt += ' Hold the final for Telegram ingress projection.'
        if restart_resident:
            first_prompt += ' Restart the portable fixture on the same worker.'
        first_update = j.admit(first_prompt, topic=77)
        j.wait(lambda: bool(j.instructions(77)))
        if not live_provider:
            def accepted_original():
                page = j.read('input', 'telegram-list', '0', 'before')['result']
                items = [item for item in page['items'] if item['id'] == f'telegram:{first_update}']
                return len(items) == 1 and items[0]['preview'] == first_prompt and items[0]['portable_phase'] == 'accepted'

            j.wait(accepted_original)
            trace = j.read('input', 'trace', f'telegram:{first_update}')['result']
            assert trace['text'] == first_prompt
            assert j.row(
                'SELECT COUNT(*) FROM interaction_results r JOIN turns t ON t.id=r.local_turn WHERE t.session_id=?',
                (binding['conversation_id'],),
            ) == [(0,)]
            if restart_resident:
                j.wait((j.root / 'native-cgroup').exists)
                worker = int((j.root / 'native-pid').read_text())
                worker_cgroup = (j.root / 'native-cgroup').read_text()
                predecessor = j.process.pid
                assert worker_cgroup != pathlib.Path(f'/proc/{predecessor}/cgroup').read_text()
                active = ('SELECT id,native_thread_id,resident_attempt,status FROM turns WHERE session_id=?')
                [(local, native, attempt, status)] = j.row(active, (binding['conversation_id'],))
                assert native and attempt and status == 'running'
                j.stop()
                assert pathlib.Path(f'/proc/{worker}').exists()
                j.start()
                assert j.process.pid != predecessor
                j.wait_control_socket(j.socket)
                assert j.row(active, (binding['conversation_id'],)) == [(local, native, attempt, 'running')]
                assert pathlib.Path(f'/proc/{worker}/cgroup').read_text() == worker_cgroup
            (j.root / 'release-telegram-ingress-fixture').touch()
        first = json.loads(j.instructions(77)[0][2])
        assert first['target_execution']['harness'] == harness
        j.admit('/status', topic=77)
        j.wait(lambda: j.has(f'{label} is ', 77))
        assert j.row('SELECT codex_thread_id FROM sessions WHERE thread_id=77') == [(None,)]
        j.wait(lambda: j.has(completion, 77), seconds=155)
        if not live_provider:
            assert accepted_original()
        assert j.row("SELECT status FROM turns WHERE session_id=? AND execution_harness=?",
                     (binding['conversation_id'], harness)) == [('completed',)]
        if restart_resident:
            import sqlite3
            journal = j.root / 'resident' / uuid.UUID(attempt).hex / 'journal.sqlite'
            j.wait(lambda: not (journal.parent / 'worker.sock').exists())
            with sqlite3.connect(journal.as_uri() + '?mode=ro', uri=True) as db:
                assert db.execute("SELECT json_extract(frame,'$.type') FROM input WHERE status='written' "
                                  "ORDER BY seq").fetchall() == [('start',), ('submission_decision',)]
                (cursor,) = db.execute('SELECT max(seq) FROM output').fetchone()
            assert j.row('SELECT native_thread_id,resident_attempt,resident_output_cursor FROM turns WHERE id=?',
                         (local,)) == [(native, attempt, cursor)]
            assert j.row('SELECT count(*) FROM interaction_results WHERE local_turn=?', (local,)) == [(1,)]
            assert sum(m.get('message_thread_id') == 77 and completion in m.get('text', '')
                       for m, _ in j.messages) == 1
            print(f'PASS {label} resident protocol reattached one native attempt without replay')
            return
        workspace = j.read('input', 'workspace')['result']
        status = workspace['portable_status']['100:77']
        assert status['session'] == binding['conversation_id']
        assert status['execution'] == 'idle'
        assert {k: status['runtime'][k] for k in selected} == selected
        chosen = next(row for row in workspace['items'] if row['audio_key'] == '100:77')
        assert {k: chosen['runtime'][k] for k in selected} == selected
        if live_provider:
            assert_projected(completion)
        original = {"id": str(uuid.uuid4()), "binding": workspace["binding"],
                    "text": resume_prompt, "reply": chosen["destination"]}
        # The owner-authenticated dashboard uses submit-human; ordinary
        # submit is the restricted companion path without local host access.
        submitted = j.read('input', 'submit-human', json.dumps(original))['result']
        assert submitted['routing']['target'] == {'chat_id': 100, 'thread_id': 77}
        if harness == 'antigravity' and not real_antigravity:
            j.wait(lambda: j.has(resume_prompt, 77))
            assert j.row("SELECT count(*) FROM interaction_results WHERE body=?", (completion,)) == [(1,)]
            j.wait(lambda: j.row(
                "SELECT phase FROM topic_publications WHERE kind='portable_topic_original' AND body LIKE ?",
                ('%' + resume_prompt,),
            ) == [('sent',)])
            (j.root / 'release-accepted-original-fixture').touch()
        j.wait(lambda: j.row(
            "SELECT count(*) FROM turns WHERE session_id=? AND execution_harness=? AND status='completed'",
            (binding['conversation_id'], harness)) == [(2,)], seconds=155)
        assert j.row("SELECT count(DISTINCT native_thread_id) FROM turns WHERE session_id=?",
                     (binding['conversation_id'],)) == [(1,)]
        assert j.row("SELECT phase FROM conversation_inputs WHERE id=?", (original['id'],)) == [('routed',)]
        final = json.loads(j.instructions(77)[-1][2])
        assert final['target_execution']['harness'] == harness
        if harness == 'antigravity' or live_provider:
            assert final['native_input_accepted']
            j.wait(lambda: j.row(
                "SELECT p.kind,p.phase FROM topic_publications p JOIN turns t ON t.id=p.local_turn "
                "WHERE t.session_id=? AND p.kind IN ('portable_topic_original','portable_topic_exchange') "
                "ORDER BY p.kind", (binding['conversation_id'],),
            ) == [('portable_topic_exchange', 'sent'), ('portable_topic_original', 'sent')])
        if live_provider:
            j.wait(lambda: j.has(continuation, 77) and j.has(resume_prompt, 77))
            assert_projected(continuation)
            assert j.row("SELECT count(*) FROM interaction_results WHERE body IN (?,?)",
                         (completion, continuation)) == [(2,)]
        else:
            assert j.row("SELECT count(*) FROM interaction_results WHERE body=?", (completion,)) == [(2,)]

        if harness == 'antigravity' and not live_provider:
            topic = (binding['conversation_id'],)
            prior = len(j.instructions(77))
            j.admit('Hold the active turn for one correction.', topic=77)
            j.wait(lambda: len(j.instructions(77)) == prior + 1
                   and json.loads(j.instructions(77)[-1][2]).get('native_input_accepted'))
            active = j.read('input', 'workspace')['result']
            destination = next(item['destination'] for item in active['items'] if item['audio_key'] == '100:77')
            correction = {'id': str(uuid.uuid4()), 'binding': active['binding'], 'reply': destination,
                          'text': 'Apply this correction after the active turn.'}
            j.read('input', 'submit-human', json.dumps(correction))
            j.wait(lambda: len(j.instructions(77)) == prior + 2 and j.instructions(77)[-1][1] == 'queued')
            assert j.row('SELECT count(*) FROM turns WHERE session_id=?', topic) == [(3,)]
            (j.root / 'release-antigravity-correction-fixture').touch()
            j.wait(lambda: j.row(
                "SELECT count(*), count(DISTINCT native_thread_id) FROM turns WHERE session_id=? AND status='completed'",
                topic,
            ) == [(4, 1)])
            assert len(j.instructions(77)) == prior + 2
            assert all(row[1] == 'accepted' and json.loads(row[2])['native_input_accepted']
                       for row in j.instructions(77)[-2:])
            j.wait(lambda: j.row("SELECT count(*) FROM interaction_results WHERE body=?", (completion,)) == [(4,)])
            print('PASS Antigravity queued correction resumes the exact native session once')

        if harness in ('qwen', 'minimax') and not live_provider:
            j.admit("Hold this input for targeted interrupt.", topic=77)
            j.wait(lambda: len(j.instructions(77)) == 3 and j.instructions(77)[-1][1] == 'submitting')
            j.admit('/interrupt', topic=77)
            j.wait(lambda: j.instructions(77)[-1][1] == 'cancelled')
            interrupted = json.loads(j.instructions(77)[-1][2])
            assert interrupted['native_interrupt_confirmed']
            assert j.row("SELECT count(*) FROM interaction_results WHERE body=?", (completion,)) == [(2,)]
            j.admit("Continue this topic from Conversation.", topic=77)
            j.wait(lambda: len(j.instructions(77)) == 4 and j.instructions(77)[-1][1] == 'accepted')
            assert j.row("SELECT count(DISTINCT native_thread_id) FROM turns WHERE session_id=?",
                         (binding['conversation_id'],)) == [(1,)]
            print(f'PASS {label} targeted interrupt and exact native resume')
            j.admit('Coordinate one fixture task and retain the result.', topic=77)
            j.wait(lambda: j.instructions(8) and j.instructions(8)[-1][1] == 'accepted')
            j.answer(8, 'Qualified canonical fixture result.')
            j.wait(lambda: j.row("SELECT count(*) FROM interaction_session_requests WHERE caller_topic=77 AND phase='returned'") == [(1,)])
            returned_text = 'Canonical fixture return resumed the same portable session.'
            j.wait(lambda: j.row("SELECT count(*) FROM interaction_results WHERE body=?", (returned_text,)) == [(1,)])
            assert j.row("SELECT count(DISTINCT native_thread_id) FROM turns WHERE session_id=?",
                         (binding['conversation_id'],)) == [(1,)]
            assert len(j.instructions(8)) == 1
            print(f'PASS {label} one attributed request and exact native return')

        if not live_provider:
            # The session sets and completes its own goal through the Gateway
            # goal loop, with no human /goal; Gateway announces each change.
            previously = len(j.instructions(77))
            j.admit('Manage your own goal.', topic=77)
            j.wait(lambda: j.has('Goal marked complete by Daimon.', 77))
            j.wait(lambda: len(j.instructions(77)) == previously + 1 and j.instructions(77)[-1][1] == 'accepted')
            j.wait(lambda: j.has('Goal set by Daimon: Keep the fixture green', 77))
            assert j.row("SELECT status,objective FROM gateway_goals WHERE thread_id=77") == [
                ('complete', 'Keep the fixture green')]
            print(f'PASS {label} session sets and completes its own goal through the Gateway goal loop')

        if harness in ('qwen', 'minimax') and not live_provider:
            previously = len(j.instructions(77))
            j.admit('Open a tool boundary for corrections.', topic=77)
            j.wait(lambda: len(j.instructions(77)) == previously + 1 and j.instructions(77)[-1][1] == 'submitting')
            correction_text = 'Apply the confirmed correction.'
            workspace = j.read('input', 'workspace')['result']
            active_topic = next(item for item in workspace['items'] if item['audio_key'] == '100:77')
            correction = {'id': str(uuid.uuid4()), 'binding': workspace['binding'],
                          'text': correction_text, 'reply': active_topic['destination']}
            j.read('input', 'submit-human', json.dumps(correction))
            j.wait(lambda: len(j.instructions(77)) == previously + 2 and j.instructions(77)[-1][1] == 'steering')
            j.admit('Preserve the uncertain correction.', topic=77)
            j.wait(lambda: len(j.instructions(77)) == previously + 3 and j.instructions(77)[-1][1] == 'steering')
            j.admit('Queue an undrained correction.', topic=77)
            j.wait(lambda: len(j.instructions(77)) == previously + 4
                   and j.instructions(77)[-1][1] == 'accepted')
            root, confirmed, uncertain, fresh = j.instructions(77)[-4:]
            assert [item[1] for item in (root, confirmed, uncertain, fresh)] == [
                'accepted', 'accepted', 'uncertain', 'accepted',
            ]
            docs = [json.loads(item[2]) for item in (root, confirmed, uncertain)]
            assert len({item['native_thread'] for item in docs}) == 1
            assert len({item['local_turn'] for item in docs}) == 1
            assert docs[0]['native_turn'] == docs[1]['native_turn'] == f'gateway:{harness}:{root[0]}'
            assert j.row("SELECT count(*) FROM interaction_results WHERE body='Confirmed portable correction final.'") == [(1,)]
            assert not docs[0].get('native_claude_resume_fenced')
            j.wait(lambda: j.row(
                "SELECT phase FROM topic_publications WHERE kind='portable_topic_original' AND source=?",
                (confirmed[0],),
            ) == [('sent',)], seconds=20)
            assert j.has(correction_text, 77)
            fresh_doc = json.loads(fresh[2])
            assert fresh_doc['native_thread'] == docs[0]['native_thread']
            assert fresh_doc['local_turn'] != docs[0]['local_turn']
            print(f'PASS {label} same-turn correction receipt and no replay of an uncertain correction')

        if real_minimax:
            acknowledgement = f'MINIMAX-HANDOFF-{uuid.uuid4().hex[:12]}'
            peer_result = f'MINIMAX-PEER-{uuid.uuid4().hex[:12]}'
            j.admit(
                'This is an isolated Gateway test. Use the interaction_controller MCP tool to call '
                'coordination_inputs with empty arguments. Then call session_request with that current '
                'original as parent_instruction, request_id minimax-global-fixture, selector Beta, '
                'and text: Reply with a fresh fixture marker. Make exactly one request. '
                f'Reply exactly {acknowledgement} after admission. When Gateway returns the peer result '
                'in a later turn, reply with only its marker. Do not poll for it.', topic=77,
            )
            j.wait(lambda: j.instructions(8) and j.instructions(8)[-1][1] == 'accepted', seconds=120)
            j.wait(lambda: j.has(acknowledgement, 77), seconds=120)
            j.answer(8, peer_result)
            j.wait(lambda: j.row(
                "SELECT count(*) FROM interaction_results r JOIN turns t ON t.id=r.local_turn "
                "WHERE t.session_id=? AND r.body=?",
                (binding['conversation_id'], peer_result),
            ) == [(1,)], seconds=120)
            assert j.row("SELECT count(*) FROM interaction_session_requests WHERE caller_topic=77 AND phase='returned'") == [(1,)]
            assert j.row("SELECT count(DISTINCT native_thread_id) FROM turns WHERE session_id=?",
                         (binding['conversation_id'],)) == [(1,)]
            assert len(j.instructions(8)) == 1
            print('PASS MiniMax Global attributed request and exact native return')

        assert sum(m.get('method') in ('thread/start', 'turn/start') for m in j.rpc) == before + (harness in ('qwen','minimax'))
        assert j.topic_calls == 1
        print(f'PASS {label} empty topic and Conversation send reusing the Telegram native session')
    finally:
        j.close()


if __name__=='__main__':
    binary=str(pathlib.Path(sys.argv[1]).resolve())
    standalone_destination(binary)
    standalone_destination(binary,mixed=True)
    created_destination(binary)
    created_destination(binary,"Diamond Badge")
    invalid_title_then_corrected(binary)
    uncertain_topic(binary)
    retired_before_send(binary)
    first_hop_creation(binary)
    first_hop_creation(binary, portable=True)
    first_hop_creation(binary, codex_empty=True)
    first_hop_creation(binary, codex_empty=True, codex_web=True)
    first_hop_creation(binary, portable=True, codex_empty=True, steered=True)
    first_hop_creation(binary, unknown=True)
    first_hop_creation(binary, withdrawn=True)
    for harness in ("antigravity", "claude", "qwen", "minimax"):
        empty_profile_creation(binary, harness)
    if agy := os.environ.get("AGY_TEST_AUTHENTICATED_BINARY"):
        empty_profile_creation(binary, real_antigravity=agy)
    if minimax := os.environ.get("MINIMAX_TEST_GLOBAL_GATEWAY_CONFIG"):
        empty_profile_creation(binary, "minimax", real_minimax=minimax)
