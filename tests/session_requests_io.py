#!/usr/bin/env python3
"""Attributed local session requests across native/HTTP/SQLite boundaries.
All accounts, turns and model output are simulated; no paid model call.
"""
import datetime
import json
import os
import pathlib
import subprocess
import sqlite3
import sys
import threading
import time
import uuid
from routing_io import Routing
from voice_io import Voice


def steer_text(params):
    return '\n'.join(part.get('text','') for part in params['input'])


def provenance_of(text):
    return json.loads(next(line.removeprefix('Transport provenance: ')
                           for line in text.splitlines() if line.startswith('Transport provenance: ')))


class Sessions(Routing):
    continuity_round_trip = True  # M1: J4 ends with a continuity round trip (core-spec §2.1).
    def __init__(self,binary,*,control=False):
        self.outputs={};self.tool_calls=0
        # A selected native steer receipt can be withheld to keep it outstanding.
        self.defer_steer=None;self.deferred_steer=None;self.steer_deferred=threading.Event()
        self.on_interrupt=None
        super().__init__(binary)
        self.audience_checks=control
        if not control:return
        self.socket=self.root/'control.sock'
        self.config.write_text(self.config.read_text().replace('[telegram]',f'[session_control]\nsocket_path="{self.socket}"\nhuman_id=100\n[telegram]'))

    def prepare(self,**kwargs):
        super().prepare(**kwargs)
        if not self.audience_checks:return
        self.wait_control_socket(self.socket)
        self.admit('/status',topic=1)
        self.wait(lambda:bool(self.row('SELECT id FROM sessions WHERE thread_id=1')))

    def read(self,*args,ok=True):
        p=subprocess.run([self.binary,'--control',str(self.config),*args],capture_output=True,text=True,timeout=15)
        assert (p.returncode==0)==ok,p.stderr
        return json.loads(p.stdout)

    def internal_delivery(self,text):
        rows=self.row('SELECT d.id,d.doc FROM interaction_deliveries d JOIN interaction_results r ON r.id=d.result_id WHERE r.body=?',(text,))
        assert rows and all(json.loads(doc)['internal'] for _,doc in rows)
        for ident,_ in rows:
            assert self.row('SELECT count(*) FROM interaction_public_deliveries WHERE id=?',(ident,))==[(0,)]
            assert self.row('SELECT count(*) FROM interaction_delivery_parts WHERE delivery_id=?',(ident,))==[(0,)]
            # Simulate a client that retained this source's valid public
            # revision before the scope correction. Only this synthetic fixture
            # mutates its own document; the runtime never exposes an override.
            with sqlite3.connect(self.root/'state.sqlite') as db:
                db.execute("UPDATE interaction_deliveries SET doc=json_set(doc,'$.internal',json('false')) WHERE id=?",(ident,))
            try:
                before=self.read('presentation','list','0','0')['result']
                cached=next(i for i in before['items'] if i['id']=='delivery:'+ident)
            finally:
                with sqlite3.connect(self.root/'state.sqlite') as db:
                    db.execute("UPDATE interaction_deliveries SET doc=json_set(doc,'$.internal',json('true')) WHERE id=?",(ident,))
            self.read('presentation','part','delivery:'+ident,cached['revision'],'0',ok=False)
        assert not self.has(text,1)
        page=self.read('presentation','list','0','0')['result']
        assert not any(text in i.get('preview','') for i in page['items'])
        return rows

    def handle_extra_rpc(self,m,send):
        if not m.get('method') and str(m.get('id','')).startswith('local-call-'):
            self.outputs[m['id']]=m['result'];return True
        if (self.routed and self.defer_steer and m.get('method')=='turn/steer'
                and self.defer_steer in steer_text(m['params'])):
            self.defer_steer=None
            self.packets.setdefault(m['params']['threadId'],[]).append(m['params'])
            self.deferred_steer=(m,send);self.steer_deferred.set()
            return True
        if self.on_interrupt and m.get('method')=='turn/interrupt':self.on_interrupt()
        return super().handle_extra_rpc(m,send)

    def steers(self,thread):
        with self.lock:
            return [steer_text(r['params']) for r in self.rpc
                    if r.get('method')=='turn/steer' and r['params']['threadId']==thread]

    def tool(self,topic,operation,arguments):
        self.tool_calls+=1;ident=f'local-call-{self.tool_calls}'
        thread=self.row('SELECT codex_thread_id FROM sessions WHERE thread_id=?',(topic,))[0][0]
        turn=self.runs[thread]
        send=next(send for selected,send in list(self.clients.values()) if selected==thread)
        send({'id':ident,'method':'item/tool/call','params':{'threadId':thread,'turnId':turn,'callId':ident,'tool':'interaction_controller','namespace':None,'arguments':{'operation':operation,'arguments':arguments}}})
        self.wait(lambda:ident in self.outputs)
        result=self.outputs[ident]
        return result['success'],json.loads(result['contentItems'][0]['text']) if result['success'] else result['contentItems'][0]['text']

    def request(self):
        parent=self.instructions(7)[0][0]
        args={'parent_instruction':parent,'request_id':'selected-dependency','selector':'/self#Beta','text':'Session Alpha asks Beta for the selected dependency answer. This text is written by Alpha, not the human.'}
        success,result=self.tool(7,'session_request',args)
        assert success,result
        return args,result

    def defer(self,topic):
        thread=self.row('SELECT codex_thread_id FROM sessions WHERE thread_id=?',(topic,))[0][0]
        turn=self.runs[thread];rows=self.instructions(topic)
        requests=sorted({r for row in rows for r in json.loads(row[2])['requests']})
        claim={'requests':requests,'covered':[row[0] for row in rows],'completed':[]}
        self.broadcast(thread,'item/completed',{'turnId':turn,'item':{'id':'deferred','type':'agentMessage','phase':'final_answer','text':'Independent work finished; selected dependency deferred.\n<daimon-result>'+json.dumps(claim)+'</daimon-result>'}})
        self.broadcast(thread,'turn/completed',{'turn':{'id':turn,'status':'completed'}})


def live_return(binary):
    j=Sessions(binary,control=True)
    try:
        j.prepare()
        j.admit('/self#Alpha Work on the selected task and consult Beta if useful.',topic=1)
        j.wait(lambda:j.instructions(7) and j.instructions(7)[0][1]=='accepted')
        ok,caps=j.tool(7,'capabilities',{});assert ok and 'session_request' in caps['operations']
        # Every owned topic is listed for any topic session, compactly at the top too.
        assert 'targets' in caps['operations'] and any(d.endswith('(t8)') for d in caps['destinations']),caps
        def listed(caller,other):
            ok,listed=j.tool(caller,'targets',{});assert ok,listed
            selectors={t['stable_selector']:t for t in listed['targets']}
            assert listed['caller']==f't{caller}' and other in selectors and selectors[f't{caller}'].get('self'),listed
        listed(7,'t8')
        ok,inputs=j.tool(7,'inputs',{});assert ok and inputs['inputs'][0]['eligible_human_parent']
        args,admitted=j.request()
        j.wait(lambda:j.instructions(8) and j.instructions(8)[0][1]=='accepted')
        listed(8,'t7')  # and back: the helper topic lists its caller too
        helper=j.instructions(8)[0][0]
        ok,repeated=j.tool(7,'session_request',args);assert ok and not repeated['new_admission']
        assert repeated['request']['id']==admitted['request']['id'] and len(j.instructions(8))==1
        ok,_=j.tool(7,'session_request',{**args,'text':'Changed bytes under the same id'});assert not ok
        ok,_=j.tool(7,'session_request',{**args,'request_id':'self','selector':'Alpha'});assert not ok
        ok,inputs=j.tool(8,'inputs',{});assert ok and not inputs['inputs'][0]['eligible_human_parent']
        ok,_=j.tool(8,'session_request',{**args,'parent_instruction':helper,'request_id':'recursive','selector':'Alpha'});assert not ok
        # A final item without a declaration wakes the caller once as evidence.
        # A declaration that omits the helper's coverage cannot settle it.
        thread='native-topic-8';turn=j.runs[thread]
        evidence={'turnId':turn,'item':{'id':'unreported','type':'agentMessage','phase':'final_answer','text':'Unreported helper evidence.'}}
        j.broadcast(thread,'item/completed',evidence)
        j.broadcast(thread,'item/completed',evidence)
        j.wait(lambda:len(j.instructions(7))==2 and j.instructions(7)[1][1]=='accepted')
        assert 'Task completion was not declared' in json.loads(j.instructions(7)[1][2])['text']
        assert len(j.internal_delivery('Unreported helper evidence.'))==1
        j.answer(8,'Incomplete helper evidence.',covered=[],item='partial',finish=False)
        j.wait(lambda:j.observe_results('Incomplete helper evidence.')==1)
        assert [c['state'] for c in j.observe_consultations()]==['pending']
        j.internal_delivery('Incomplete helper evidence.')
        assert len(j.instructions(7))==2
        j.answer(8,'Selected dependency completed.')
        j.wait(lambda:len(j.instructions(7))==3 and j.instructions(7)[2][1]=='accepted')
        returned=json.loads(j.instructions(7)[2][2]);assert returned['relation']['kind']=='context'
        assert returned['requests']==json.loads(j.instructions(7)[0][2])['requests']
        packet=j.packets['native-topic-7'][-1]['input'][0]['text']
        provenance=json.loads(next(l.removeprefix('Transport provenance: ') for l in packet.splitlines() if l.startswith('Transport provenance: ')))
        assert provenance['original_human_author'] is None and provenance['author']['kind']=='session_result'
        j.internal_delivery('Selected dependency completed.')
        assert len(j.runs)==2
        local_request=admitted['request']['id']
        assert 'text' not in admitted['instruction']
        ok,status=j.tool(7,'session_requests',{})
        assert ok and status['latest_request_id']==local_request and 'requests' not in status
        ok,status=j.tool(7,'session_requests',{'request_id':local_request})
        assert ok and status['request']['phase']=='returned' and 'requests' not in status
        ok,status=j.tool(7,'session_requests',{'list':True})
        assert ok and status['requests'][0]['phase']=='returned'
        ok,status=j.tool(7,'session_receive',{'request_id':admitted['request']['id']});assert ok and status['new_return_instruction'] is None and 'requests' not in status
        ok,status=j.tool(7,'session_receive',{'request_id':local_request,'include_requests':True})
        assert ok and status['new_return_instruction'] is None and status['requests'][0]['id']==local_request
        j.answer(7,'Original task completed with the attributed dependency.')
        j.wait(lambda:j.row("SELECT count(*) FROM interaction_public_deliveries WHERE phase!='delivered'")==[(0,)] and j.has('Original task completed with the attributed dependency.',1),seconds=25)
        j.idle()
        assert len(j.instructions(8))==1 and len(j.instructions(7))==3
        assert sum('Original task completed with the attributed dependency.' in m['text'] for m,_ in j.messages)==1, [m['text'] for m,_ in j.messages]
        page=j.read('presentation','list','0','0')['result']
        public=[i for i in page['items'] if 'Original task completed with the attributed dependency.' in i.get('preview','')]
        assert len(public)==1 and public[0]['sequence']>0
        print('PASS attributed local request, immutable retry, self/recursive refusal, live context return, original request correlation and committed human returns')
    finally:j.close()



def attributed_steers_yield_to_human(binary):
    j=Sessions(binary,control=True)
    try:
        j.prepare()
        j.admit('#Alpha Work and send Beta two scoped requests.',topic=1)
        j.wait(lambda:j.instructions(7) and j.instructions(7)[0][1]=='accepted')
        j.admit('#Beta Run the long synthetic task.',topic=1)
        j.wait(lambda:j.instructions(8) and j.instructions(8)[0][1]=='accepted')
        thread='native-topic-8';turn=j.runs[thread];root=j.instructions(8)[0][0]
        starts=len([r for r in j.rpc if r.get('method')=='turn/start' and r['params']['threadId']==thread])
        parent=j.instructions(7)[0][0]
        first_text='First attributed request for the running Beta turn.'
        second_text='Second attributed request for the running Beta turn.'
        human_text='Human correction arriving meanwhile.'
        # Keep the first request's native receipt outstanding: the turn has
        # not yet reached the point where it incorporates that input.
        j.defer_steer=first_text
        first={'parent_instruction':parent,'request_id':'first-steer','selector':'/self#Beta','text':first_text}
        ok,a=j.tool(7,'session_request',first);assert ok and a['new_admission'],a
        j.wait(j.steer_deferred.is_set)
        ok,b=j.tool(7,'session_request',{**first,'request_id':'second-steer','text':second_text})
        assert ok and b['new_admission'],b
        assert b['instruction']['phase']=='queued',b
        assert b['waiting_for']=='waiting for earlier input to reach the active turn',b
        j.admit('#Beta '+human_text,topic=1)
        j.wait(lambda:any(human_text in text for text in j.steers(thread)))
        assert not any(second_text in text for text in j.steers(thread))
        m,send=j.deferred_steer
        send({'id':m['id'],'result':{'turnId':turn}})
        j.wait(lambda:any(second_text in text for text in j.steers(thread)))
        steers=j.steers(thread)
        order=[next(i for i,text in enumerate(steers) if marker in text) for marker in (first_text,human_text,second_text)]
        assert order==sorted(order) and len(steers)==3,steers
        assert len([r for r in j.rpc if r.get('method')=='turn/start' and r['params']['threadId']==thread])==starts
        assert j.runs[thread]==turn
        first_source,human_source,second_source=(provenance_of(steers[i]) for i in order)
        assert human_source['original_human_author']==100 and human_source.get('author') is None
        for source in (first_source,second_source):
            assert source['original_human_author'] is None and source['author']['kind']=='session_request'
            assert source['author']['session']['thread_id']==7
        assert first_source['author']['parent_instruction']==second_source['author']['parent_instruction']==parent
        assert first_source['author']!=second_source['author']
        # Each steer settles its instruction when Gateway processes the native
        # receipt, shortly after the RPC above is observed.
        j.wait(lambda:all(phase=='accepted' for _,phase,_ in j.instructions(8)))
        rows={json.loads(doc)['text']:(ident,json.loads(doc)['requests']) for ident,phase,doc in j.instructions(8)}
        # Each attributed request receives its own declared result inside the
        # same running turn, and each returns to its caller separately.
        for marker,answer in ((second_text,'Second scoped answer.'),(first_text,'First scoped answer.')):
            ident,requests=next(value for text,value in rows.items() if marker in text)
            claim={'requests':requests,'covered':[ident],'completed':requests}
            j.broadcast(thread,'item/completed',{'turnId':turn,'item':{'id':'answer-'+ident,'type':'agentMessage',
                'phase':'final_answer','text':answer+'\n<daimon-result>'+json.dumps(claim)+'</daimon-result>'}})
        j.wait(lambda:sum(c['state']=='returned' for c in j.observe_consultations())==2)
        j.internal_delivery('First scoped answer.');j.internal_delivery('Second scoped answer.')
        for answer in ('First scoped answer.','Second scoped answer.'):
            j.wait(lambda:any(answer in text for text in j.steers('native-topic-7')))
        human_id,human_requests=next(value for text,value in rows.items() if human_text in text)
        requests=sorted(set(rows[next(t for t in rows if 'long synthetic task' in t)][1])|set(human_requests))
        claim={'requests':requests,'covered':[root,human_id],'completed':requests}
        j.broadcast(thread,'item/completed',{'turnId':turn,'item':{'id':'human-final','type':'agentMessage','phase':'final_answer',
            'text':'Beta finished the long task with the correction.\n<daimon-result>'+json.dumps(claim)+'</daimon-result>'}})
        j.broadcast(thread,'turn/completed',{'turn':{'id':turn,'status':'completed'}})
        j.wait(lambda:j.has('Beta finished the long task with the correction.',1),seconds=25)
        assert not j.has('First scoped answer.',1) and not j.has('Second scoped answer.',1)
        print('PASS two attributed requests steer one running turn after a later human input, each with its own returned result')
    finally:j.close()


def steer_as_the_turn_ends(binary, author, reply):
    """An input is written into a turn that ends before its reply (found by the
    entry journey of #1694: the answer of another session was lost)."""
    marker = 'Input at the end of the turn.'
    j = Sessions(binary, control=True)
    try:
        j.prepare()
        j.admit('#Alpha Work and ask Beta for a detail.', topic=1)
        j.wait(lambda: j.instructions(7) and j.instructions(7)[0][1] == 'accepted')
        thread = 'native-topic-7'
        first = j.instructions(7)[0][0]
        if author == 'session':
            j.request()
            j.wait(lambda: j.instructions(8) and j.instructions(8)[0][1] == 'accepted')
        j.defer_steer = marker
        if author == 'session':
            j.answer(8, marker)
        else:
            j.admit('#Alpha ' + marker, topic=1)
        j.wait(j.steer_deferred.is_set)
        m, send = j.deferred_steer
        turn = j.runs[thread]
        j.answer(7, 'Alpha ends its turn.', covered=[first])
        # Other work starts on the same thread: it is not this turn's.
        j.broadcast(thread, 'turn/started', {'turn': {'id': 'other', 'status': 'inProgress'}})
        time.sleep(.5)
        answer = {'accepted': {'result': {'turnId': turn}},
                  'refused': {'error': {'code': -32600, 'message': 'no active turn to steer'}}}.get(reply)
        if answer:
            try:
                send({'id': m['id'], **answer})
            except OSError:
                raise AssertionError(f'{reply}: Gateway closed the connection before the reply') from None

        def starts():
            return [r for r in list(j.rpc) if r.get('method') == 'turn/start'
                    and r['params']['threadId'] == thread and marker in steer_text(r['params'])]

        def told():
            return sum('acceptance is unconfirmed' in message['text'] for message, _ in list(j.messages))
        local = json.loads(j.instructions(7)[0][2])['local_turn']
        j.wait(lambda: j.row('SELECT status FROM turns WHERE id=?', (local,)) == [('completed',)], seconds=5)
        j.broadcast(thread, 'item/completed', {'turnId': 'other', 'item': {
            'id': 'other', 'type': 'agentMessage', 'phase': 'final_answer', 'text': 'Text of other work.'}})
        j.broadcast(thread, 'turn/completed', {'turn': {'id': 'other', 'status': 'completed'}})
        kept = reply != 'accepted'
        j.wait(lambda: j.instructions(7)[1][1] == ('uncertain' if kept else 'accepted'))
        j.wait(lambda: told() == kept)
        time.sleep(1)
        # Accepted: part of the turn. Otherwise kept and told once, never sent again by itself.
        assert (len(starts()), told()) == (0, kept), (starts(), j.messages)
        j.wait(lambda: j.has('Alpha ends its turn.' if kept else 'Alpha', 1))
        j.idle()
        assert not j.has('Text of other work.', 1), j.messages
        print(f'PASS an input of a {author} written as the turn ends, reply {reply}')
    finally:
        j.close()


class Stopped(Sessions):
    def starts(self, text):
        return sum(r.get('method') == 'turn/start' and text in steer_text(r['params']) for r in list(self.rpc))

    def told(self):
        """Inputs kept without an answer of the app-server: a message on Telegram,
        or the state DaimonApp shows with what was written there."""
        shown, = self.row("SELECT count(*) FROM conversation_inputs WHERE phase='uncertain'")[0]
        return shown + sum('acceptance is unconfirmed' in m['text'] or 'acceptance is being checked' in m['text']
                           for m, _ in list(self.messages))


class Stops(Stopped, Voice):
    """Every surface where the human can stop Alpha (topic 7)."""
    slow_notice = 0  # Seconds until Telegram confirms that a message is kept.

    def __init__(self, *args, **kwargs):
        self.notice_held = threading.Event()
        super().__init__(*args, **kwargs)

    def before_send_message_reply(self, payload):
        if 'acceptance is being checked' in payload['text']:
            self.notice_held.set()
            time.sleep(self.slow_notice)
        return super().before_send_message_reply(payload)

    def give(self, stop):
        if stop == 'voice':
            self.voice('#Alpha stop')
        elif stop == 'DaimonApp':
            binding = self.read('presentation', 'list', '0', '0')['result']['binding']
            self.read('input', 'submit', json.dumps({'id': str(uuid.uuid4()), 'binding': binding, 'text': '#Alpha stop'}))
        elif stop == 'owner socket':
            local = json.loads(self.instructions(7)[0][2])['local_turn']
            assert self.read('topics', 'interrupt-turn', '7', str(local))['result']['interruption_requested']
        else:
            self.admit(stop, topic=1 if stop.startswith('#') else 7)

    def open_steers(self, *markers):
        """Written to Alpha's turn, not answered yet."""
        steers = []
        for marker in markers:
            self.steer_deferred.clear()
            self.defer_steer = marker
            self.admit('#Alpha ' + marker, topic=1)
            self.wait(self.steer_deferred.is_set)
            steers.append(self.deferred_steer)

        def refuse_them():
            for steer in reversed(steers):
                refuse(steer)
            time.sleep(.3)
        return refuse_them


def stop_settles_open_steers(binary, stop, refused):
    """What was written to the turn before the human's Stop is kept and told, and
    does not start another turn. What comes after it, also while the stopped
    turn has not ended, starts the next one."""
    markers = ('First open input.', 'Second open input.')
    fresh = 'Fresh work after the Stop.'
    j = Stops(binary, control=True)
    try:
        j.prepare()
        j.admit('#Alpha Work for a while.', topic=1)
        j.wait(lambda: j.instructions(7) and j.instructions(7)[0][1] == 'accepted')
        refuse = j.open_steers(*markers)

        def turn_held():
            j.admit('#Alpha ' + fresh, topic=1)
            j.wait(lambda: len(j.instructions(7)) == 4)
            time.sleep(.3)
            refuse()
        if refused == 'before the turn ends':
            j.on_interrupt = turn_held
        j.give(stop)
        j.wait(lambda: any(r.get('method') == 'turn/interrupt' for r in list(j.rpc)))
        if refused == 'after the turn ended':
            time.sleep(.5)
            refuse()
        j.wait(lambda: [row[1] for row in j.instructions(7)][1:3] == ['uncertain', 'uncertain'])
        j.wait(lambda: j.told() == 2)
        if refused == 'after the turn ended':
            j.idle()
            time.sleep(1)
            assert not any(j.starts(marker) for marker in markers), j.rpc
            j.admit('#Alpha ' + fresh, topic=1)
        j.wait(lambda: len(j.instructions(7)) == 4 and j.instructions(7)[3][1] == 'accepted')
        assert j.starts(fresh) == 1 and not any(fresh in text for text in j.steers('native-topic-7')), j.rpc
        j.answer(7, 'Fresh work is done.', covered=[j.instructions(7)[3][0]])
        j.wait(lambda: j.has('Fresh work is done.', 1))
        assert not any(j.starts(marker) for marker in markers) and j.told() == 2, j.rpc
        print(f'PASS {stop!r} settles the open steers, refused {refused}')
    finally:
        j.close()


def stop_closes_the_turn_of_the_general(binary, surface):
    """The same two sides for what is written to the general itself."""
    before, fresh = 'Input before the Stop.', 'Input after the Stop.'
    j = Stopped(binary, control=True)

    def write(text):
        if surface == 'Telegram':
            return j.admit(text, topic=1)
        binding = j.read('presentation', 'list', '0', '0')['result']['binding']
        j.read('input', 'submit', json.dumps({'id': str(uuid.uuid4()), 'binding': binding, 'text': text}))
    try:
        j.prepare()
        j.allow_native_launch = True
        j.admit('Work for a while.', topic=1)
        j.wait(lambda: j.runs)
        thread, = j.runs
        j.steer_deferred.clear()
        j.defer_steer = before
        write(before)
        j.wait(j.steer_deferred.is_set)
        m, send = j.deferred_steer

        def turn_held():
            write(fresh)
            time.sleep(.5)
            send({'id': m['id'], 'error': {'code': -32600, 'message': 'no active turn to steer'}})
            time.sleep(1)
        j.on_interrupt = turn_held
        local, = j.row("SELECT id FROM turns WHERE status='running'")[0]
        assert j.read('topics', 'interrupt-turn', '1', str(local))['result']['interruption_requested']
        j.wait(lambda: j.starts(fresh) == 1 and j.told() == 1)
        j.answer(1, 'The fresh work is done.', thread=thread)
        j.idle()
        assert not j.starts(before) and j.starts(fresh) == 1 and j.told() == 1, j.rpc
        assert not any(fresh in text for text in j.steers(thread)), j.rpc
        print(f'PASS a Stop closes the turn of the general to what comes from {surface} after it')
    finally:
        j.close()


def refuse(steer, code=-32600):
    m, send = steer
    try:
        send({'id': m['id'], 'error': {'code': code, 'message': 'no active turn to steer'}})
    except OSError:
        pass  # Gateway does not wait for it any more.


def stop_behind_an_open_steer(binary, stop, routed, early=None):
    """A message to the turn and then the Stop, both in its own topic: the Stop
    waits there until the message has an outcome and its notice is sent. The
    turn ends and the message is refused, `routed` with one from the general
    topic, or the message gets the `early` error before that and only the other is
    refused: none of them starts another turn after the Stop."""
    markers, fresh = ['Open input of this topic.'], 'Fresh work after the Stop.'
    j = Stops(binary, control=True)
    try:
        j.prepare()
        j.allow_native_launch = True
        j.admit('#Alpha Work for a while.', topic=1)
        j.wait(lambda: j.instructions(7) and j.instructions(7)[0][1] == 'accepted')
        steers = []
        if routed:
            markers.append('Open input of the general.')
            j.open_steers(markers[1])
            steers.append(j.deferred_steer)
            j.steer_deferred.clear()
        j.defer_steer = markers[0]
        j.admit(markers[0], topic=7)
        j.wait(j.steer_deferred.is_set)
        direct = j.deferred_steer
        if not early:
            steers.insert(0 if routed == 'refused after it' else len(steers), direct)
        j.slow_notice = 1
        update = j.admit(stop, topic=7)
        j.wait(lambda: j.row('SELECT status FROM incoming_updates WHERE update_id=?', (update,)) == [('received',)])
        if early:
            refuse(direct, early)
            j.wait(j.notice_held.is_set)
        j.answer(7, 'The work is done.', covered=[j.instructions(7)[0][0]])
        for steer in steers:
            time.sleep(.3)
            refuse(steer)
        j.wait(lambda: j.row('SELECT status FROM incoming_updates WHERE update_id=?', (update,)) == [('handled',)])
        j.wait(lambda: j.told() == len(markers))
        j.idle()
        j.admit(fresh, topic=7)
        j.wait(lambda: j.starts(fresh))
        j.answer(7, 'Fresh work is done.')
        j.wait(lambda: j.has('Fresh work is done.', 7))
        assert ([j.starts(m) for m in markers], j.told(), j.starts(fresh)) == ([0] * len(markers), len(markers), 1), j.rpc
        print(f'PASS {stop!r} behind an open steer of its topic, one from the general: {routed}, early error: {early}')
    finally:
        j.close()


def stop_between_the_replies(binary):
    """The turn ended and one of its steers was refused; the Stop comes while
    the reply to the other is still awaited. Neither runs after it."""
    markers, fresh = ('First open input.', 'Second open input.'), 'Fresh work after the Stop.'
    j = Stops(binary, control=True)
    try:
        j.prepare()
        j.admit('#Alpha Work for a while.', topic=1)
        j.wait(lambda: j.instructions(7) and j.instructions(7)[0][1] == 'accepted')
        steers = []
        for marker in markers:
            j.open_steers(marker)
            steers.append(j.deferred_steer)
        j.answer(7, 'The work is done.', covered=[j.instructions(7)[0][0]])
        refuse(steers[0])
        time.sleep(.2)
        j.give('owner socket')
        refuse(steers[1])
        j.wait(lambda: [row[1] for row in j.instructions(7)][1:] == ['uncertain', 'uncertain'])
        j.wait(lambda: j.told() == 2)
        j.idle()
        j.admit('#Alpha ' + fresh, topic=1)
        j.wait(lambda: j.starts(fresh) == 1)
        j.answer(7, 'Fresh work is done.', covered=[j.instructions(7)[3][0]])
        j.wait(lambda: j.has('Fresh work is done.', 1))
        assert not any(j.starts(marker) for marker in markers) and j.told() == 2 and j.starts(fresh) == 1, j.rpc
        print('PASS a Stop between the replies to two open steers')
    finally:
        j.close()


def late_stop_leaves_the_next_execution(binary):
    """A spoken Stop is transcribed when its execution has ended: it does not
    stop the next one, whose refused steer still runs again."""
    marker = 'Input for the next execution.'
    j = Stops(binary, control=True)
    try:
        j.prepare()
        j.admit('#Alpha First work.', topic=1)
        j.wait(lambda: j.instructions(7) and j.instructions(7)[0][1] == 'accepted')
        gate = j.root / 'transcribe'
        update, _, clip = j.voice('#Alpha stop', gate=gate)
        j.wait(lambda: clip in j.calls())
        j.answer(7, 'First work is done.')
        j.wait(lambda: j.row('SELECT busy FROM sessions WHERE thread_id=7') == [(0,)])
        j.admit('#Alpha Next work.', topic=1)
        j.wait(lambda: len(j.instructions(7)) == 2 and j.instructions(7)[1][1] == 'accepted')
        refuse = j.open_steers(marker)
        gate.touch()
        j.wait(lambda: j.row('SELECT status FROM incoming_updates WHERE update_id=?', (update,)) == [('handled',)])
        refuse()
        j.answer(7, 'Next work is done.', covered=[j.instructions(7)[1][0]])
        j.wait(lambda: j.instructions(7)[2][1] == 'accepted')
        assert j.starts(marker) == 1 and j.told() == 0, j.rpc
        assert not any(r.get('method') == 'turn/interrupt' for r in list(j.rpc))
        print('PASS a late spoken Stop leaves the steers of the next execution')
    finally:
        j.close()


def scheduled_local_hold(binary, seconds):
    j = Sessions(binary, control=True)
    try:
        j.prepare()
        j.admit('/self#Alpha Schedule a reply from Beta.', topic=1)
        j.wait(lambda: j.instructions(7) and j.instructions(7)[0][1] == 'accepted')
        parent = j.instructions(7)[0][0]
        now = datetime.datetime.now(datetime.timezone.utc)
        start = now + datetime.timedelta(seconds=seconds)
        expires = start + datetime.timedelta(minutes=5)
        accepted, result = j.tool(7, 'session_request', {
            'parent_instruction': parent, 'request_id': 'hold-across-restart',
            'selector': '/self#Beta', 'text': 'One scheduled synthetic request.',
            'hold': {'start': {'not_before': start.isoformat()}, 'expires_at': expires.isoformat()},
        })
        assert accepted and result['new_admission'], result
        selected = result['request']['id']
        instruction = result['instruction']['id']
        assert result['request']['hold']['phase'] == 'held'
        assert j.observe_work(instruction) == 'retained_unsent'
        assert j.read('hold', 'show', selected)['result']['request']['hold']['phase'] == 'held'
        j.defer(7)
        j.idle()
        previous = j.process.pid
        j.stop()
        j.start()
        j.wait_control_socket(j.socket)
        assert j.process.pid != previous
        assert j.read('hold', 'show', selected)['result']['request']['hold']['phase'] == 'held'
        j.wait(lambda: j.instructions(8) and j.instructions(8)[0][1] == 'accepted', seconds=seconds + 15)
        assert datetime.datetime.now(datetime.timezone.utc) >= start
        assert len(j.instructions(8)) == 1 and j.instructions(8)[0][0] == instruction
        j.answer(8, 'Returned the scheduled synthetic request.')
        j.wait(lambda: bool(j.row(
            "SELECT id FROM interaction_session_requests WHERE id=? AND phase='returned'", (selected,)
        )))
        assert j.observe_results('Returned the scheduled synthetic request.') == 1
        print('PASS a held request survived Gateway restart, started at its retained time and returned once')
    finally:
        j.close()

def expired_dependency_returns_to_caller_after_restart(binary):
    j = Sessions(binary, control=True)
    try:
        j.prepare()
        initial_rpc_count = len(j.rpc)
        j.admit('/self#Alpha Schedule a dependency that will expire.', topic=1)
        j.wait(lambda: j.instructions(7) and j.instructions(7)[0][1] == 'accepted')
        parent = j.instructions(7)[0][0]
        now = datetime.datetime.now(datetime.timezone.utc)

        def send(key, start, expires):
            success, result = j.tool(7, 'session_request', {
                'parent_instruction': parent, 'request_id': key,
                'selector': '/self#Beta', 'text': key,
                'hold': {'start': start, 'expires_at': expires.isoformat()},
            })
            assert success and result['new_admission'], result
            assert result['request']['hold']['phase'] == 'held'
            return result['request']['id'], result['instruction']['id']

        prerequisite, _ = send('expiry-prerequisite', {
            'not_before': (now + datetime.timedelta(minutes=3)).isoformat(),
        }, now + datetime.timedelta(minutes=4))
        expires = now + datetime.timedelta(seconds=15)
        expiring, target = send('expiry-dependent', {
            'after_request': {'request_id': prerequisite},
        }, expires)
        j.defer(7)
        j.idle()

        def start_after(previous_pid):
            j.start()
            j.wait_control_socket(j.socket)
            assert j.process.pid != previous_pid

        def target_submissions():
            return [call['method'] for call in j.rpc[initial_rpc_count:]
                    if call.get('method') in ('turn/start', 'turn/steer')
                    and call.get('params', {}).get('threadId') == 'native-topic-8']

        def request():
            return j.read('hold', 'show', expiring)['result']['request']

        previous_pid = j.process.pid
        j.stop()
        retained = j.row('SELECT doc FROM interaction_session_requests WHERE id=?', (expiring,))
        assert json.loads(retained[0][0])['hold']['phase'] == 'held'
        time.sleep(max(0, (expires - datetime.datetime.now(datetime.timezone.utc)).total_seconds()))
        start_after(previous_pid)
        j.wait(lambda: request()['hold']['phase'] == 'expired'
               and bool(request()['return_instruction']), seconds=35)
        returned = request()['return_instruction']
        j.wait(lambda: j.observe_work(returned) == 'settled', seconds=25)
        assert j.observe_work(target) == 'cancelled'
        assert any(row[0] == returned for row in j.instructions(7))
        success, result = j.tool(7, 'session_receive', {'request_id': expiring})
        assert success and result['canonical_result']['status'] == 'hold_expired', result
        assert result['canonical_result']['return_instruction'] == returned
        assert not target_submissions(), target_submissions()
        j.answer(7, 'Acknowledged the expired synthetic request.')
        j.idle()
        previous_pid = j.process.pid
        j.stop()
        start_after(previous_pid)
        assert request()['return_instruction'] == returned
        assert sum(row[0] == returned for row in j.instructions(7)) == 1
        assert not target_submissions(), target_submissions()
        print('PASS an expired dependency returns once to the original caller across restarts')
    finally:
        j.close()


def current_human_original_cancels_exact_hold(binary):
    j = Sessions(binary, control=True)
    try:
        j.prepare()
        j.allow_native_launch = True
        j.admit('/self#Alpha Schedule a synthetic request to Beta.', topic=1)
        j.wait(lambda: j.instructions(7) and j.instructions(7)[0][1] == 'accepted')
        previous = j.instructions(7)[0][0]
        now = datetime.datetime.now(datetime.timezone.utc)
        ok, result = j.tool(7, 'session_request', {
            'parent_instruction': previous,
            'request_id': 'fixture-hold',
            'selector': '/self#Beta',
            'text': 'Synthetic request to hold.',
            'hold': {'start': {'not_before': (now + datetime.timedelta(minutes=5)).isoformat()},
                     'expires_at': (now + datetime.timedelta(minutes=10)).isoformat()},
        })
        assert ok and result['request']['hold']['phase'] == 'held', result
        held = result['request']['id']
        target = result['instruction']['id']
        j.defer(7)
        j.idle()
        j.admit('Cancel my scheduled request to Beta.', topic=7)
        j.wait(lambda: len(j.instructions(7)) == 2 and j.instructions(7)[1][1] == 'accepted')
        packet = j.packets['native-topic-7'][-1]
        context = ''.join(value['value'] for key, value in sorted(packet['additionalContext'].items())
                          if key == 'telecodex.runtime' or key.startswith('telecodex.runtime.'))
        assert held in context and 'session_request_cancel' in context
        ok, inputs = j.tool(7, 'coordination_inputs', {})
        current = j.instructions(7)[1][0]
        assert ok and any(item['instruction'] == current and item['eligible_human_parent'] for item in inputs['inputs']), inputs
        ok, refusal = j.tool(7, 'session_request_cancel',
                             {'request_id': held, 'original_instruction': previous})
        assert not ok and 'accepted in this native turn' in refusal, refusal
        assert j.read('hold', 'show', held)['result']['request']['hold']['phase'] == 'held'
        ok, settled = j.tool(7, 'session_request_cancel',
                             {'request_id': held, 'original_instruction': current})
        assert ok and settled['request']['hold']['phase'] == 'canceled', settled
        assert j.observe_work(target) == 'cancelled'
        ok, returned = j.tool(7, 'session_receive', {'request_id': held})
        assert ok and returned['canonical_result']['status'] == 'hold_canceled', returned
        canonical = returned['canonical_result']
        ok, repeated = j.tool(7, 'session_receive', {'request_id': held})
        assert ok and repeated['canonical_result'] == canonical, repeated
        assert repeated['new_return_instruction'] is None, repeated
        assert 'native-topic-8' not in j.runs
        print('PASS current human original carries the held request, stale original is refused, exact cancellation returns without target launch')
    finally:
        j.close()


def dependent_hold_and_cancellation(binary):
    j = Sessions(binary, control=True)
    try:
        j.prepare()
        j.admit('/self#Alpha Coordinate three cases with Beta.', topic=1)
        j.wait(lambda: j.instructions(7) and j.instructions(7)[0][1] == 'accepted')
        parent = j.instructions(7)[0][0]
        _, initial = j.request()
        initial_id = initial['request']['id']
        now = datetime.datetime.now(datetime.timezone.utc)
        expires = now + datetime.timedelta(minutes=10)

        def send(key, start):
            ok, result = j.tool(7, 'session_request', {
                'parent_instruction': parent, 'request_id': key,
                'selector': '/self#Beta', 'text': key,
                'hold': {'start': start, 'expires_at': expires.isoformat()},
            })
            assert ok and result['new_admission'], result
            return result['request']['id'], result['instruction']['id']

        blocked, blocked_input = send('wait-for-completion', {'after_request': {'request_id': initial_id}})
        canceled, canceled_input = send('do-not-run', {'not_before': (now + datetime.timedelta(minutes=4)).isoformat()})
        j.wait(lambda: j.instructions(8) and j.instructions(8)[0][1] == 'accepted')
        assert j.observe_work(blocked_input) == 'retained_unsent'
        chosen = j.read('hold', 'cancel', canceled)['result']['request']
        assert chosen['hold']['phase'] == 'canceled' and chosen['return_instruction']
        assert j.read('hold', 'cancel', canceled)['result']['request']['return_instruction'] == chosen['return_instruction']
        returned = j.tool(7, 'session_receive', {'request_id': canceled})[1]['canonical_result']
        assert returned['status'] == 'hold_canceled'
        assert returned['return_instruction'] == chosen['return_instruction']
        assert j.observe_work(canceled_input) == 'cancelled'
        prior_turn = j.runs['native-topic-8']
        j.answer(8, 'Prerequisite completed with exact native evidence.', finish=False)
        j.wait(lambda: j.read('hold', 'show', blocked)['result']['request']['hold']['phase'] == 'released')
        assert j.observe_work(blocked_input) == 'in_flight'
        assert all(item.get('params', {}).get('clientUserMessageId') != blocked_input
                   for item in j.rpc if item.get('method') == 'turn/steer')
        j.broadcast('native-topic-8', 'turn/completed', {'turn': {'id': prior_turn, 'status': 'completed'}})
        j.wait(lambda: j.row(
            'SELECT phase FROM interaction_instructions WHERE id=?', (blocked_input,)
        ) == [('accepted',)], seconds=85)
        assert j.read('hold', 'show', blocked)['result']['request']['hold']['phase'] == 'released'
        assert j.observe_work(canceled_input) == 'cancelled'
        assert j.runs['native-topic-8'] != prior_turn
        assert any(item.get('params', {}).get('clientUserMessageId') == blocked_input
                   for item in j.rpc if item.get('method') == 'turn/start')
        print('PASS dependency waits for task completion and an exact cancellation returns once')
    finally:
        j.close()


def general_continues_handoff(binary):
    j = Sessions(binary, control=True)
    try:
        j.prepare(max_active_workers=3, seed_entry=True)
        j.admit('#Alpha Confirm the selected work with the owner.', topic=1)
        j.wait(lambda: j.instructions(7) and j.instructions(7)[0][1] == 'accepted')
        original = j.instructions(7)[0][0]
        ok, first = j.tool(7, 'session_request', {
            'parent_instruction': original, 'request_id': 'ask-general',
            'selector': 'general', 'text': 'Please coordinate the selected question.'})
        assert ok, first
        j.wait(lambda: j.instructions(1) and j.instructions(1)[0][1] == 'accepted')
        general = j.instructions(1)[0][0]
        ok, caps = j.tool(1, 'capabilities', {})
        assert ok and 'coordination_inputs' in caps['operations']
        ok, inputs = j.tool(1, 'coordination_inputs', {})
        assert ok and inputs['inputs'][0]['instruction'] == general
        assert inputs['inputs'][0]['eligible_coordination_parent']
        assert not inputs['inputs'][0]['eligible_human_parent']
        ok, onward = j.tool(1, 'session_request', {
            'parent_instruction': general, 'request_id': 'ask-owner',
            'selector': 'Beta', 'text': 'Confirm the owner-side state.'})
        assert ok, onward
        j.wait(lambda: j.instructions(8) and j.instructions(8)[0][1] == 'accepted')
        j.defer(1)
        j.wait(lambda: j.row("SELECT t.status FROM turns t JOIN sessions s ON t.session_id=s.id WHERE s.thread_id=1 ORDER BY t.id DESC LIMIT 1") == [('completed',)])
        j.answer(8, 'Owner-side result for onward coordination.')
        j.wait(lambda: len(j.instructions(1)) == 2 and j.instructions(1)[1][1] == 'accepted')
        j.answer(1, 'General relays the verified owner result.',
                 thread=j.row('SELECT codex_thread_id FROM sessions WHERE thread_id=1')[0][0])
        # The general's deferred turn already returned one private advance to
        # Alpha (a native final that declared no completion), so Alpha's journal
        # holds original, advance and then the final return. Wait for the exact
        # return of Alpha's request: a count of two only held until the final
        # return was admitted, and a slower poll under load never saw it.
        def returned_to_alpha():
            rows = j.row("SELECT json_extract(doc,'$.return_instruction') FROM interaction_session_requests "
                         "WHERE caller_topic=7 AND phase='returned'")
            return bool(rows and rows[0][0]) and j.row(
                'SELECT phase FROM interaction_instructions WHERE id=?', (rows[0][0],)) == [('accepted',)]
        j.wait(returned_to_alpha)
        assert len(j.instructions(7)) == 3, j.instructions(7)
        j.answer(7, 'Char task completed with both handoffs.')
        j.wait(lambda: j.has('Char task completed with both handoffs.', 1))
        assert sum(c['state'] == 'returned' for c in j.observe_consultations()) == 2
        j.internal_delivery('Owner-side result for onward coordination.')
        j.internal_delivery('General relays the verified owner result.')
        print('PASS attributed worker → general → owner, private canonical returns and one human reply')
    finally:
        j.close()


def private_draft_does_not_become_public(binary):
    j = Sessions(binary, control=True)
    try:
        j.prepare()
        j.admit('#Alpha Consult Beta and return one answer.', topic=1)
        j.wait(lambda: j.instructions(7) and j.instructions(7)[0][1] == 'accepted')
        original = j.instructions(7)[0][0]
        j.request()
        j.wait(lambda: j.instructions(8) and j.instructions(8)[0][1] == 'accepted')
        thread = 'native-topic-8'
        turn = j.runs[thread]
        item = {'id': 'private-draft', 'type': 'agentMessage', 'phase': 'commentary'}
        j.broadcast(thread, 'item/started', {'turnId': turn, 'item': item})
        j.broadcast(thread, 'item/agentMessage/delta',
                    {'turnId': turn, 'itemId': item['id'], 'delta': 'Private prefix.'})
        entry_local = j.row(
            "SELECT t.id FROM turns t JOIN sessions s ON s.id=t.session_id "
            "WHERE s.thread_id=8 AND t.status='running' ORDER BY t.id DESC LIMIT 1"
        )[0][0]
        j.wait(lambda: j.row('SELECT private_handoff FROM turns WHERE id=?', (entry_local,)) == [(1,)])
        # Simulate an accepted human instruction joining after private output began.
        with sqlite3.connect(j.root / 'state.sqlite') as conn:
            conn.execute(
                """INSERT INTO interaction_instructions(id,input_id,session_id,sequence,phase,doc,instance_id)
                   SELECT 'fixture-later-human',human.input_id,entry.id,999,'accepted',
                          json_set(human.doc,'$.local_turn',?),human.instance_id
                   FROM interaction_instructions human JOIN sessions entry ON entry.thread_id=8
                   WHERE human.id=?""",
                (entry_local, original),
            )
        j.broadcast(thread, 'item/agentMessage/delta',
                    {'turnId': turn, 'itemId': item['id'], 'delta': ' Later suffix.'})
        j.broadcast(thread, 'item/completed',
                    {'turnId': turn, 'item': {**item, 'text': 'Private prefix. Later suffix.'}})
        j.wait(lambda: j.row("SELECT internal_handoff FROM interaction_native_messages "
                             "WHERE item_id='private-draft'") == [(1,)])
        assert not j.has('Private prefix.', 1)
        page = j.read('presentation', 'list', '0', '0')['result']
        assert all('Private prefix.' not in i.get('preview', '') for i in page['items'])
        # The synthetic row represents audience state only. It has no request
        # journal and must not enter the actual completion's coverage.
        with sqlite3.connect(j.root / 'state.sqlite') as conn:
            conn.execute("DELETE FROM interaction_instructions WHERE id='fixture-later-human'")
        j.allow_native_launch = True
        human_text = 'Please answer directly in this topic.'
        update = j.admit(human_text, topic=8)
        j.wait(lambda: any(packet.get('method') == 'turn/steer'
                           and packet['params'].get('clientUserMessageId') == f'telegram:100:100:{update}'
                           for packet in j.rpc))
        j.wait(lambda: j.row('SELECT native_thread,native_turn FROM native_input_receipts WHERE update_id=?', (update,))
               == [(thread, turn)])
        assert j.runs[thread] == turn
        j.answer(8, 'The authorized dependency result.')
        j.wait(lambda: len(j.instructions(7)) == 2 and j.instructions(7)[1][1] == 'accepted')
        j.internal_delivery('The authorized dependency result.')
        human_packets = [packet for packet in j.rpc if packet.get('method') in ('turn/start', 'turn/steer')
                         and packet['params'].get('clientUserMessageId') == f'telegram:100:100:{update}']
        assert [packet['method'] for packet in human_packets] == ['turn/steer']
        assert not j.has('Private prefix.', 8)
        assert not j.has('The authorized dependency result.', 8)
        print('PASS human steering reaches the current private native turn without opening its audience')
    finally:
        j.close()


def direct_topic_request_and_return(binary):
    j = Sessions(binary, control=True)
    try:
        j.prepare()
        j.allow_native_launch = True
        j.admit('Keep working here.', topic=7)
        j.wait(lambda: j.row('SELECT count(*) FROM interaction_direct_parents') == [(1,)])
        for fields in (
            {'forward_origin': {'type': 'hidden_user', 'date': 1, 'sender_user_name': 'Another human'}},
            {'via_bot': {'id': 214, 'is_bot': True, 'first_name': 'Another bot'}},
        ):
            previous = len(j.packets['native-topic-7'])
            update = j.admit('A quote delivered normally, but not a human authorization.',
                             topic=7, message_fields=fields)
            j.wait(lambda: len(j.packets['native-topic-7']) > previous)
            j.wait(lambda: j.row('SELECT status FROM incoming_updates WHERE update_id=?', (update,)) == [('started',)])
            ok, inputs = j.tool(7, 'inputs', {})
            assert ok and not any(i.get('original_ingress_update') == update for i in inputs['inputs'])
        original = 'Ask Beta for a scoped read-only result and bring it back here.'
        update = j.admit(original, topic=7)
        j.wait(lambda: j.row('SELECT count(*) FROM interaction_direct_parents') == [(2,)])
        ok, inputs = j.tool(7, 'inputs', {})
        assert ok, inputs
        selected = next(i for i in inputs['inputs'] if i['text_excerpt'] == original)
        assert selected['eligible_human_parent']
        assert selected['source_channel'] == 'telegram:123'
        assert selected['source_message']['thread_id'] == 7
        assert selected['original_ingress_update'] == update
        args = {
            'parent_instruction': selected['instruction'],
            'request_id': 'direct-read',
            'selector': 't8',
            'text': 'Check the synthetic value; make no changes.',
        }
        ok, refusal = j.tool(7, 'session_request', {k: v for k, v in args.items() if k != 'parent_instruction'})
        assert ok and refusal['kind'] == 'session_request_rejected' and not refusal['admitted']
        ok, admission = j.tool(7, 'session_request', args)
        assert ok and admission['new_admission'], admission
        j.wait(lambda: j.instructions(8) and j.instructions(8)[0][1] == 'accepted')
        ok, repeat = j.tool(7, 'session_request', args)
        assert ok and not repeat['new_admission']
        assert repeat['request']['id'] == admission['request']['id']
        assert len(j.instructions(8)) == 1
        helper_packet = j.packets['native-topic-8'][-1]['input'][0]['text']
        provenance = json.loads(next(
            line.removeprefix('Transport provenance: ')
            for line in helper_packet.splitlines() if line.startswith('Transport provenance: ')
        ))
        assert provenance['original_human_author'] is None
        assert provenance['author']['kind'] == 'session_request'
        assert provenance['author']['parent_instruction'] == selected['instruction']
        assert provenance['author']['human_parent']['origin'] == selected['source_message']
        j.answer(8, 'Scoped direct-topic dependency result.')
        j.wait(lambda: [c['state'] for c in j.observe_consultations()] == ['returned'])
        # Keep the original collector alive until the retained return accepts.
        # Observing the request row alone does not settle a steer in flight.
        thread = 'native-topic-7'
        return_id = j.row(
            "SELECT json_extract(doc,'$.return_instruction') FROM interaction_session_requests WHERE id=?",
            (admission['request']['id'],),
        )[0][0]
        j.wait(lambda: j.observe_work(return_id) == 'settled')
        j.wait(lambda: any(
            'Scoped direct-topic dependency result.' in packet['input'][0]['text']
            for packet in j.packets[thread]
        ))
        assert len(j.instructions(7)) == 3
        ok, selection = j.tool(7, 'session_receive', {'request_id': admission['request']['id']})
        assert ok and selection['new_return_instruction'] is None
        assert [packet['input'][0]['text'] for packet in j.packets[thread]].count(original) == 1
        assert len(j.instructions(8)) == 1
        assert not j.has('Scoped direct-topic dependency result.', 1)
        assert not j.has('Scoped direct-topic dependency result.', 7)
        j.broadcast(thread, 'turn/completed', {'turn': {'id': j.runs[thread], 'status': 'completed'}})
        print('PASS exact direct Telegram steer authorizes one attributed dependency and one internal return')
    finally:
        j.close()


def one_slot_deferred_return(binary):
    j=Sessions(binary,control=True)
    try:
        j.prepare(max_active_workers=1)
        source_starts=len([r for r in j.rpc if r.get('method')=='turn/start' and r['params']['threadId']=='native-topic-7'])
        original=j.admit('#Alpha Work and consult the selected existing Beta session.',topic=1)
        j.wait(lambda:j.instructions(7) and j.instructions(7)[0][1]=='accepted')
        _,admitted=j.request()
        assert j.instructions(8)[0][1]=='queued' and 'native-topic-8' not in j.runs
        j.defer(7)
        j.wait(lambda:j.instructions(8)[0][1]=='accepted')
        j.wait(lambda:j.row("SELECT t.status FROM turns t JOIN sessions s ON s.id=t.session_id WHERE s.thread_id=7 ORDER BY t.id DESC LIMIT 1")==[('completed',)])
        j.answer(8,'Dependency returned after the original turn ended.')
        j.wait(lambda:len(j.instructions(7))==2 and j.instructions(7)[1][1]=='accepted')
        assert len([r for r in j.rpc if r.get('method')=='turn/start' and r['params']['threadId']=='native-topic-7'])==source_starts+2
        rows=j.instructions(7);returned=rows[-1][0]
        claim={'requests':json.loads(rows[0][2])['requests'],'covered':[returned],'completed':[],'deferred':json.loads(rows[0][2])['requests']}
        j.broadcast('native-topic-7','item/completed',{'turnId':j.runs['native-topic-7'],'item':{'id':'internal-narration','type':'agentMessage','phase':'final_answer','text':'Original logical task resumed using returned evidence.\n<daimon-result>'+json.dumps(claim)+'</daimon-result>'}})
        j.wait(lambda:j.observe_results('Original logical task resumed using returned evidence.')==1)
        hidden=j.internal_delivery('Original logical task resumed using returned evidence.')
        # The human correction gets a separate public execution after the
        # private result collector reaches its exact native terminal.
        j.admit('#Alpha Correct the selected original requirement.',topic=1,reply=original)
        j.wait(lambda:len(j.instructions(7))==3 and j.instructions(7)[2][1]=='queued')
        source_thread='native-topic-7'
        j.broadcast(source_thread,'turn/completed',{'turn':{'id':j.runs[source_thread],'status':'completed'}})
        j.wait(lambda:len(j.instructions(7))==3 and j.instructions(7)[2][1]=='accepted')
        j.internal_delivery('Original logical task resumed using returned evidence.')
        j.answer(7,'Corrected original task completed using internal evidence.',item='corrected-final')
        # A prior result can be terminally withheld when this correction wins
        # the presentation race. Do not require it to be delivered again.
        j.wait(lambda:j.row("SELECT count(*) FROM interaction_public_deliveries WHERE phase NOT IN ('delivered','withheld')")==[(0,)] and j.has('Corrected original task completed using internal evidence.',1),seconds=25)
        j.idle()
        assert j.observe_consultation(admitted['request']['id']) == 'returned'
        assert sum('Corrected original task completed using internal evidence.' in m['text'] for m,_ in j.messages)==1
        j.stop();j.start();j.wait_control_socket(j.socket)
        j.internal_delivery('Original logical task resumed using returned evidence.')
        # Pre-upgrade records had no frozen audience. Retained authorship/coverage
        # filters those records without deleting delivery receipts or native text.
        with sqlite3.connect(j.root/'state.sqlite') as db:
            for ident,_ in hidden:
                db.execute("UPDATE interaction_deliveries SET doc=json_remove(doc,'$.internal') WHERE id=?",(ident,))
        assert all(j.row('SELECT count(*) FROM interaction_public_deliveries WHERE id=?',(ident,))==[(0,)] for ident,_ in hidden)
        page=j.read('presentation','list','0','0')['result']
        assert any('Corrected original task completed using internal evidence.' in i.get('preview','') for i in page['items'])
        print('PASS one worker slot: nonblocking dependency admission, deferred parent completion, helper execution, correlated automatic continuation without capacity deadlock')
    finally:j.close()


def deferred_logical_completion(binary):
    j=Sessions(binary,control=True)
    try:
        j.prepare(max_active_workers=1)
        j.admit('#Alpha Complete the original work after consulting Beta.',topic=1)
        j.wait(lambda:j.instructions(7) and j.instructions(7)[0][1]=='accepted')
        _,admitted=j.request();j.defer(7)
        j.wait(lambda:j.instructions(8) and j.instructions(8)[0][1]=='accepted')
        j.answer(8,'Internal completed dependency for unfinished human work.')
        j.wait(lambda:len(j.instructions(7))==2 and j.instructions(7)[1][1]=='accepted')
        j.answer(7,'The original human task is now complete with cumulative coverage.')
        j.wait(lambda:j.has('The original human task is now complete with cumulative coverage.',1));j.idle()
        assert sum('The original human task is now complete with cumulative coverage.' in m['text'] for m,_ in j.messages)==1
        j.internal_delivery('Internal completed dependency for unfinished human work.')
        print('PASS a genuinely unfinished human task can complete once after an internal return, covering original and returned instructions across physical executions')
    finally:j.close()


def local_preparation_wait_stays_private(binary):
    j = Sessions(binary, control=True)
    try:
        j.prepare(max_active_workers=2)
        j.admit('#Alpha Work here and ask Beta about the selected detail.', topic=1)
        j.wait(lambda: j.instructions(7) and j.instructions(7)[0][1] == 'accepted')
        j.block_binding = True
        _, admitted = j.request()
        j.wait(j.binding_held.is_set)
        assert j.instructions(8)[0][1] == 'queued'
        # The tool receipt omits source payload. Verify the retained origin
        # through the fixture journal before asserting that it stays private.
        assert j.row("""SELECT s.origin_message IS NOT NULL FROM interaction_instructions i
                         JOIN interaction_sources s ON s.id=i.input_id WHERE i.id=?""",
                     (admitted['instruction']['id'],)) == [(1,)]
        # Allow the 10 s notice and Telegram's outbound pacing to elapse.
        threading.Event().wait(15)
        assert j.instructions(8)[0][1] == 'queued'
        assert not j.has('native submission has not started', 1)
        j.release_binding.set()
        j.wait(lambda: j.instructions(8)[0][1] == 'accepted')
        print('PASS internal handoff preparation stays out of the human Telegram topic')
    finally:
        j.release_binding.set()
        j.close()


def later_helper_completion(binary):
    j = Sessions(binary, control=True)
    j.allow_native_launch = True
    try:
        j.prepare()
        j.admit('#Alpha Consult Beta and retain its result.', topic=1)
        j.wait(lambda: j.instructions(7) and j.instructions(7)[0][1] == 'accepted')
        _, admitted = j.request()
        request = admitted['request']['id']
        j.defer(7)
        j.wait(lambda: j.instructions(8) and j.instructions(8)[0][1] == 'accepted')
        j.broadcast('native-topic-8','turn/completed',
                    {'turn':{'id':j.runs['native-topic-8'],'status':'completed'}})
        j.idle()
        assert j.observe_consultation(request) == 'pending'
        assert len(j.instructions(7)) == 1

        native = 'native-topic-8'
        previous = j.runs[native]
        j.admit('Continue your existing work here.', topic=8)
        j.wait(lambda: j.runs.get(native) not in (None, previous))
        j.wait(lambda: j.row("SELECT count(*) FROM interaction_direct_parents") == [(1,)])
        j.answer(8, 'A direct reply without the original covered instruction.',
                 covered=[], item='not-the-selected-answer', finish=False)
        j.wait(lambda: j.row("SELECT count(*) FROM interaction_native_messages WHERE item_id='not-the-selected-answer'") == [(1,)])
        assert j.observe_consultation(request) == 'pending'

        helper = j.instructions(8)[0]
        selected = json.loads(helper[2])['requests']
        advance = 'Beta measured the artifact and left validation open.'
        progress_claim = {'requests': selected, 'covered': [helper[0]], 'completed': [], 'deferred': [helper[0]]}
        interim = {'turnId': j.runs[native], 'item': {'id': 'later-progress', 'type': 'agentMessage',
            'phase': 'final_answer', 'text': advance + '\n<daimon-result>' + json.dumps(progress_claim) + '</daimon-result>'}}
        j.broadcast(native, 'item/completed', interim)
        j.broadcast(native, 'item/completed', interim)
        j.wait(lambda: len(j.instructions(7)) == 2 and j.instructions(7)[1][1] == 'accepted')
        assert j.observe_consultation(request) == 'pending'
        assert len(j.internal_delivery(advance)) == 1
        assert 'left this dependency open' in json.loads(j.instructions(7)[1][2])['text']
        j.defer(7)
        j.wait(lambda: j.row("SELECT status FROM turns WHERE session_id=(SELECT id FROM sessions WHERE thread_id=7) ORDER BY id DESC LIMIT 1") == [('completed',)])

        claim = {'requests': selected, 'covered': [helper[0]], 'completed': selected}
        answer = 'Beta finished the exact deferred dependency.'
        params = {'turnId': j.runs[native], 'item': {'id': 'later-completion',
            'type': 'agentMessage', 'phase': 'final_answer',
            'text': answer + '\n<daimon-result>' + json.dumps(claim) + '</daimon-result>'}}
        j.broadcast(native, 'item/completed', params)
        j.broadcast(native, 'item/completed', params)
        j.broadcast(native, 'turn/completed', {'turn': {'id': j.runs[native], 'status': 'completed'}})
        j.wait(lambda: len(j.instructions(7)) == 3 and j.instructions(7)[2][1] == 'accepted')
        assert j.observe_consultation(request) == 'returned'
        assert len(j.internal_delivery(answer)) == 1
        assert len(j.instructions(8)) == 2
        j.answer(7, 'The consultation returned to its original caller.')
        j.idle()
        print('PASS a later native turn returns one private advance without closing its dependency, then returns one final after duplicate observations')
    finally:
        j.close()


def completed_group_not_renarrated(binary,mixed=False):
    j=Sessions(binary,control=True)
    try:
        j.prepare()
        j.admit('#Alpha First independently requested task.',topic=1)
        j.wait(lambda:j.instructions(7) and j.instructions(7)[0][1]=='accepted')
        j.admit('#Alpha Second independently requested task.',topic=1)
        j.wait(lambda:len(j.instructions(7))==2 and j.instructions(7)[1][1]=='accepted')
        _,admitted=j.request()
        j.wait(lambda:j.instructions(8) and j.instructions(8)[0][1]=='accepted')
        rows=j.instructions(7);requests=[json.loads(row[2])['requests'][0] for row in rows]
        assert requests[0]!=requests[1]
        claim={'requests':requests,'covered':[r[0] for r in rows],'completed':requests[:1] if mixed else requests}
        j.broadcast('native-topic-7','item/completed',{'turnId':j.runs['native-topic-7'],'item':{'id':'grouped-human','type':'agentMessage','phase':'final_answer','text':'Original grouped human answer.\n<daimon-result>'+json.dumps(claim)+'</daimon-result>'}})
        j.broadcast('native-topic-7','turn/completed',{'turn':{'id':j.runs['native-topic-7'],'status':'completed'}})
        j.wait(lambda:j.has('Original grouped human answer.',1))
        prior=j.row("SELECT d.request_id,d.doc FROM interaction_public_deliveries d JOIN interaction_results r ON r.id=d.result_id WHERE r.body='Original grouped human answer.'")
        assert len(prior)==1 and prior[0][0]==requests[1],'Exercise the non-primary first request'
        assert json.loads(prior[0][1])['completed'] is (not mixed)
        # Telegram can receive the streamed final answer before Gateway
        # settles the native turn. This case verifies a return after
        # completion; an earlier return may steer the still-running turn.
        j.wait(lambda: j.row(
            "SELECT t.status, s.busy FROM turns t JOIN sessions s ON s.id=t.session_id "
            "WHERE s.thread_id=7 ORDER BY t.id DESC LIMIT 1"
        ) == [('completed', 0)])
        j.answer(8,'Helper finished after original human work completed.')
        j.wait(lambda:len(j.instructions(7))==3 and j.instructions(7)[2][1]=='accepted')
        j.answer(7,'Unwanted repeated completion of the first original task.',item='unwanted-repeat')
        j.wait(lambda:j.observe_results('Unwanted repeated completion of the first original task.')==1)
        j.internal_delivery('Unwanted repeated completion of the first original task.')
        j.idle()
        assert sum('Original grouped human answer.' in m['text'] for m,_ in j.messages)==1
        print('PASS already completed secondary human request stays internal after helper return; mixed completion='+str(mixed))
    finally:j.close()


def cancelled_caller(binary):
    j=Sessions(binary,control=True)
    try:
        j.prepare()
        source_starts=len([r for r in j.rpc if r.get('method')=='turn/start' and r['params']['threadId']=='native-topic-7'])
        j.admit('#Alpha Selected original task.',topic=1)
        j.wait(lambda:j.instructions(7) and j.instructions(7)[0][1]=='accepted')
        _,admitted=j.request()
        j.wait(lambda:j.instructions(8) and j.instructions(8)[0][1]=='accepted')
        j.admit('/stop',topic=7)
        j.wait(lambda:j.observe_consultation(admitted['request']['id']) == 'withdrawn')
        j.answer(8,'Completed already accepted helper work after caller interruption.')
        j.wait(lambda:j.row('SELECT count(*) FROM interaction_deliveries')[0][0]>=1,seconds=25)
        j.internal_delivery('Completed already accepted helper work after caller interruption.')
        j.idle()
        assert len(j.instructions(7))==1
        assert len([r for r in j.rpc if r.get('method')=='turn/start' and r['params']['threadId']=='native-topic-7'])==source_starts+1
        print('PASS scoped caller stop withdraws automatic return and causal grant; completed accepted helper work remains canonical without restarting caller')
    finally:j.close()


def codex_session_goal(binary):
    """A Codex topic session sets, reads and pauses its own native goal with
    session_goal: no human /goal, the change attributed to the session."""
    j=Sessions(binary,control=True)
    try:
        j.prepare()
        j.admit('/self#Alpha Work on the selected task.',topic=1)
        j.wait(lambda:j.instructions(7) and j.instructions(7)[0][1]=='accepted')
        ok,caps=j.tool(7,'capabilities',{});assert ok and 'session_goal' in caps['operations'],caps
        ok,result=j.tool(7,'session_goal',{'action':'set','condition':'Finish the selected task'})
        assert ok and result['kind']=='goal' and result['harness']=='codex',result
        assert result['attribution']['by']=='session' and result['attribution']['action']=='set',result
        assert result['attribution']['condition']=='Finish the selected task',result
        j.wait(lambda:j.goals.get('native-topic-7',{}).get('objective')=='Finish the selected task')
        ok,status=j.tool(7,'session_goal',{'action':'status'})
        assert ok and status['goal']['objective']=='Finish the selected task' and 'attribution' not in status,status
        ok,paused=j.tool(7,'session_goal',{'action':'pause'})
        assert ok and paused['goal']['status']=='paused' and paused['attribution']['action']=='pause',paused
        ok,rejected=j.tool(7,'session_goal',{'action':'set'})
        assert ok and rejected['kind']=='goal_rejected',rejected
        ok,unknown=j.tool(7,'session_goal',{'action':'set','condition':'x','selector':'Nowhere'})
        assert ok and unknown['kind']=='clarification_required',unknown
        attributed=j.row("SELECT value FROM bot_state WHERE key LIKE 'goal_attribution:%:7'")
        assert attributed and json.loads(attributed[0][0])['action']=='pause',attributed
        print('PASS Codex session sets, reads and pauses its own native goal with session_goal, attributed and without a human /goal')
    finally:j.close()


if __name__=='__main__':
    binary=str(pathlib.Path(sys.argv[1]).resolve())
    codex_session_goal(binary)
    live_return(binary)
    attributed_steers_yield_to_human(binary)
    for author, reply in (('session', 'refused'), ('session', 'accepted'), ('session', 'absent'),
                          ('human', 'refused'), ('human', 'absent')):
        steer_as_the_turn_ends(binary, author, reply)
    for stop in ('/stop', '/interrupt', 'stop', '#Alpha stop', 'voice', 'DaimonApp', 'owner socket'):
        for refused in ('before the turn ends', 'after the turn ended'):
            stop_settles_open_steers(binary, stop, refused)
    late_stop_leaves_the_next_execution(binary)
    for surface in ('Telegram', 'DaimonApp'):
        stop_closes_the_turn_of_the_general(binary, surface)
    for stop in ('/stop', '/interrupt'):
        for routed in (None, 'refused before it', 'refused after it'):
            stop_behind_an_open_steer(binary, stop, routed)
        for early in (-32000, -32603):
            stop_behind_an_open_steer(binary, stop, 'refused after it', early)
    stop_between_the_replies(binary)
    scheduled_local_hold(binary, int(os.environ.get("SESSION_HOLD_TEST_SECONDS", "8")))
    expired_dependency_returns_to_caller_after_restart(binary)
    dependent_hold_and_cancellation(binary)
    current_human_original_cancels_exact_hold(binary)
    general_continues_handoff(binary)
    private_draft_does_not_become_public(binary)
    direct_topic_request_and_return(binary)
    one_slot_deferred_return(binary)
    local_preparation_wait_stays_private(binary)
    deferred_logical_completion(binary)
    later_helper_completion(binary)
    completed_group_not_renarrated(binary)
    completed_group_not_renarrated(binary,mixed=True)
    cancelled_caller(binary)
