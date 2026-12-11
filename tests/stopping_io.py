#!/usr/bin/env python3
"""Scoped Stop through real Unix IPC/HTTP, native WebSocket and SQLite.
All conversations and model output are synthetic; no live model/bot calls.
"""
import copy,json,pathlib,subprocess,sys,time,sqlite3
import continuity_observation
from goals_io import Goals

class Stopping(Goals):
    continuity_round_trip=True # M1: J7 ends with a continuity round trip (core-spec §2.1).
    def outcome(self,update,topic):
        """The engine-neutral outcome of a Telegram original, read from its continuity bundle."""
        return continuity_observation.telegram_outcome(self.binary,self.root/'state.sqlite',update,topic)
    def stops(self,topic):
        return continuity_observation.stop_operations(self.binary,self.root/'state.sqlite',topic)
    def __init__(self,binary):
        super().__init__(binary,'hold')
        self.socket=self.root/'control.sock'
        self.children={};self.bad_ancestry=False
        self.config.write_text(self.config.read_text().replace('[telegram]',f'[session_control]\nsocket_path="{self.socket}"\nhuman_id=100\n[telegram]'))
    def start(self):
        super().start()
        self.wait_control_socket(self.socket)
    def handle_extra_rpc(self,request,send):
        p=request.get('params',{});method=request.get('method');ident=request.get('id')
        if method=='thread/list' and 'ancestorThreadId' in p:
            rows=[]
            if not p.get('archived'):
                for child,parent in self.children.items():
                    current=parent
                    while current in self.children:current=self.children[current]
                    if current==p['ancestorThreadId'] or self.bad_ancestry:
                        rows.append({'id':child,'parentThreadId':parent,'source':{'subAgent':{'thread_spawn':{'parent_thread_id':parent,'depth':1}}}})
            send({'id':ident,'result':{'data':rows,'nextCursor':None}});return True
        if method=='thread/read':
            send({'id':ident,'result':{'thread':{'id':p['threadId'],'status':{'type':'active' if self.holding.get(p['threadId']) else 'idle'}}}});return True
        if method=='turn/interrupt':
            thread=p['threadId'];current=self.holding.pop(thread,None)
            send({'id':ident,'result':{}})
            if current:self.broadcast(thread,'turn/completed',{'turn':{'id':current,'status':'interrupted'}})
            return True
        return False
    def control(self,args,ok=True):
        if args=='all':
            # A non-interactive client cannot send a global Stop; this fixture
            # sends the human-confirmed request the dashboard Stop dialog sends.
            refused=subprocess.run([self.binary,'--control',str(self.config),'stop','all'],capture_output=True,text=True,timeout=35,stdin=subprocess.DEVNULL)
            assert refused.returncode!=0 and 'Nothing was stopped' in refused.stderr,(refused.returncode,refused.stdout,refused.stderr)
            return self.confirmed_global_stop()
        result=subprocess.run([self.binary,'--control',str(self.config),'stop',*args.split()],capture_output=True,text=True,timeout=35)
        assert (result.returncode==0)==ok,(result.returncode,result.stdout,result.stderr)
        return json.loads(result.stdout)
    def confirmed_global_stop(self):
        import socket,uuid
        with socket.socket(socket.AF_UNIX) as stream:
            stream.settimeout(30);stream.connect(str(self.socket))
            stream.sendall(json.dumps({'command':'all','nonce':str(uuid.uuid4()),'confirm':'stop-all-owned-sessions','origin':'dashboard'}).encode()+b'\n')
            data=b''
            while b'\n' not in data:
                block=stream.recv(65536)
                if not block:break
                data+=block
        reply=json.loads(data)
        assert reply.get('ok') is True,reply
        return reply
    def raw_socket(self,request):
        import socket
        with socket.socket(socket.AF_UNIX) as stream:
            stream.settimeout(30);stream.connect(str(self.socket))
            stream.sendall(json.dumps(request).encode()+b'\n')
            data=b''
            while b'\n' not in data:
                block=stream.recv(65536)
                if not block:break
                data+=block
        return json.loads(data)
    def retained_stop(self,topics=(7,8)):
        """Seed an observed stopped operation as one created before global Stop was disabled."""
        import uuid
        ident=str(uuid.uuid4())
        targets=[]
        for topic in topics:
            chat,native=self.row('SELECT chat_id,codex_thread_id FROM sessions WHERE thread_id=?',(topic,))[0]
            targets.append({'key':{'chat_id':chat,'thread_id':topic},'native':native,'was_busy':True,'resume_goal':False,
                            'before':None,'paused':None,'phase':'native_stopped','reason':'','resume_turn':None,
                            'physical':None,'children':[],'child_goals':{}})
        document={'id':ident,'human':100,'phase':'stopped','targets':targets}
        with sqlite3.connect(self.root/'state.sqlite') as db:
            db.execute('INSERT INTO stop_operations VALUES(?,?,?,?,?)',(ident,100,'pre-switch-'+ident,'stopped',json.dumps(document)))
            db.execute("INSERT INTO bot_state(key,value) VALUES('stop_admission_epoch:100',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",(ident,))
        return ident
    def interrupted_pair(self):
        """Two topics whose running turns were interrupted per topic, as a Stop leaves them."""
        self.start();self.admit('Original unfinished first request',topic=7)
        self.wait(lambda:self.holding.get('native-topic-7'))
        self.admit('Original unfinished second request',topic=8)
        self.wait(lambda:self.holding.get('native-topic-8'))
        self.command('/stop','Stop signal sent.',topic=7);self.command('/stop','Stop signal sent.',topic=8)
        self.wait(lambda:not self.holding);self.idle()
    def operation(self):
        return self.row('SELECT id,phase FROM stop_operations ORDER BY rowid DESC LIMIT 1')[0]
    def preload(self,thread,status):
        self.goals[thread]={'threadId':thread,'objective':'Original work '+thread,'status':status,'tokenBudget':200,'tokensUsed':17,'timeUsedSeconds':8,'createdAt':10,'updatedAt':10}
    def seed(self):
        self.start();self.admit('Original unfinished first request',topic=7)
        self.wait(lambda:self.holding.get('native-topic-7'))
        self.admit('Original unfinished second request',topic=8)
        self.wait(lambda:self.holding.get('native-topic-8'))
        self.preload('native-topic-7','active');self.preload('native-topic-8','paused')

def stop_restart_resume(binary):
    j=Stopping(binary)
    try:
        j.seed();first=j.control('all')['result'];ident=first['operation']
        j.wait(lambda:j.operation()[1]=='stopped');j.idle()
        assert j.goals['native-topic-7']['status']=='paused' and j.goals['native-topic-8']['status']=='paused'
        assert j.native_turns==2
        assert j.control('all')['result']['operation']==ident
        held=j.admit('New input during Stop',topic=8)
        j.wait(lambda:j.outcome(held,8)=='held')
        assert j.native_turns==2
        j.stop();j.start()
        assert j.operation()==(ident,'stopped')
        assert j.control('status '+ident)['result']['state']=='stopped'
        j.control('resume '+ident)
        j.wait(lambda:j.native_turns==4)
        j.wait(lambda:j.goals['native-topic-7']['status']=='active')
        assert j.goals['native-topic-8']['status']=='paused'
        j.wait(lambda:j.operation()[1]=='resumed')
        starts=[x for x in j.rpc if x.get('method')=='turn/start']
        assert 'explicitly resumed' in starts[-2]['params']['input'][0]['text'] or 'explicitly resumed' in starts[-1]['params']['input'][0]['text']
        assert not any('Original unfinished' in x['params']['input'][0]['text'] for x in starts[2:])
        j.control('resume '+ident,False);assert j.native_turns==4
        print('PASS native goal/ordinary Stop, existing paused goal, caller-independent coordinator, retained ingress, dedup, restart and explicit non-replaying Resume')
    finally:j.close()

def changed_goal_and_other_hold(binary):
    j=Stopping(binary)
    try:
        j.seed();ident=j.control('all')['result']['operation'];j.wait(lambda:j.operation()[1]=='stopped');j.idle()
        j.goals['native-topic-7']['objective']='New human definition'
        j.control('resume '+ident,False);assert j.native_turns==2 and j.operation()[1]=='stopped'
        j.goals['native-topic-7']['objective']='Original work native-topic-7'
        with sqlite3.connect(j.root/'state.sqlite') as db:db.execute("INSERT INTO bot_state(key,value) VALUES('native_writer_hold:100:8','foreign-maintenance')")
        j.control('resume '+ident,False);assert j.native_turns==2
        assert j.row("SELECT value FROM bot_state WHERE key='native_writer_hold:100:8'")==[('foreign-maintenance',)]
        print('PASS changed goal and independent maintenance hold preserve fences and refuse Resume before any native effect')
    finally:j.close()

def native_children_and_ancestry(binary):
    j=Stopping(binary)
    try:
        j.seed();j.children={'child-one':'native-topic-7','grandchild':'child-one'}
        j.holding.update({'child-one':'child-turn','grandchild':'grandchild-turn'})
        j.preload('child-one','active')
        ident=j.control('all')['result']['operation'];j.wait(lambda:j.operation()[1]=='stopped');j.idle()
        assert not j.holding and j.goals['child-one']['status']=='paused'
        interrupted=[r['params']['threadId'] for r in j.rpc if r.get('method')=='turn/interrupt']
        assert 'child-one' in interrupted and 'grandchild' in interrupted
        j.control('resume '+ident);j.wait(lambda:j.native_turns==4)
        starts=[r['params']['input'][0]['text'] for r in j.rpc if r.get('method')=='turn/start'][2:]
        assert any('child-one' in text and 'native recovery' in text for text in starts)
        assert j.goals['child-one']['status']=='paused' # Recovery is delivered to parent, not falsely claimed.
        print('PASS verified descendant Stop including active child goal; attributed child recovery delivered to parent without claiming child resume')
    finally:j.close()
    j=Stopping(binary)
    try:
        j.seed();j.children={'foreign-child':'foreign-root'};j.holding['foreign-child']='foreign-turn';j.bad_ancestry=True
        ident=j.control('all')['result']['operation'];j.wait(lambda: any(t['phase']=='unconfirmed' for t in json.loads(j.row('SELECT document FROM stop_operations WHERE id=?',(ident,))[0][0])['targets']))
        assert j.holding['foreign-child']=='foreign-turn'
        assert not any(r.get('method')=='turn/interrupt' and r['params']['threadId']=='foreign-child' for r in j.rpc)
        j.control('release '+ident)
        assert j.operation()[1]=='released'
        print('PASS foreign ancestry rejected without foreign control; explicit release does not resume or replay work')
    finally:j.close()

def maintenance_restart(binary):
    j=Stopping(binary)
    try:
        j.seed();ident=j.control('all')['result']['operation']
        j.wait(lambda:j.operation()[1]=='stopped');j.idle()
        j.control('restart '+ident)
        before=[m for m in j.messages if 'Restarting after coordinated Stop' in m[1]['text']]
        assert sorted(m[1]['message_thread_id'] for m in before)==[7,8]
        j.control('restart '+ident)
        assert len([m for m in j.messages if 'Restarting after coordinated Stop' in m[1]['text']])==2
        assert j.native_turns==2 # Arming does not resume or restart the same boot.
        j.stop();j.start()
        j.wait(lambda:j.native_turns==4 and j.operation()[1]=='resumed')
        j.wait(lambda:j.goals['native-topic-7']['status']=='active')
        assert j.goals['native-topic-8']['status']=='paused'
        after=[m for m in j.messages if 'Service restarted after coordinated Stop' in m[1]['text']]
        assert sorted(m[1]['message_thread_id'] for m in after)==[7,8]
        j.stop();j.start();time.sleep(.4)
        assert j.native_turns==4
        print('PASS explicit one-reboot maintenance notices, active goal/turn continuation, preserved paused goal and no replay on a second reboot')
    finally:j.close()

def retained_operation_resume_and_release(binary):
    """An operation from before the switch is still readable, resumable and releasable."""
    j=Stopping(binary)
    try:
        j.interrupted_pair();turns=j.native_turns
        ident=j.retained_stop()
        held=j.admit('New input during the retained Stop',topic=8)
        j.wait(lambda:j.outcome(held,8)=='held')
        j.wait(lambda:j.has('/stop release '+ident,8))
        assert j.native_turns==turns
        assert j.control('status '+ident)['result']['state']=='stopped'
        j.control('resume '+ident)
        j.wait(lambda:j.native_turns==turns+2)
        j.wait(lambda:j.operation()==(ident,'resumed'))
        starts=[x['params']['input'][0]['text'] for x in j.rpc if x.get('method')=='turn/start'][-2:]
        assert all('explicitly requested Resume' in text for text in starts),starts
        assert not any('Original unfinished' in text or 'retained Stop' in text for text in starts)
        j.control('resume '+ident,False);assert j.native_turns==turns+2
        # The fixture holds resumed turns; end them per topic before the next case.
        j.wait(lambda:j.holding.get('native-topic-7') and j.holding.get('native-topic-8'))
        j.command('/stop','Stop signal sent.',topic=7);j.command('/stop','Stop signal sent.',topic=8)
        j.wait(lambda:not j.holding);j.idle()
        second=j.retained_stop(topics=(7,))
        assert j.control('release '+second)['result']['state']=='released'
        assert j.operation()==(second,'released')
        after=j.native_turns;j.admit('A new message after release',topic=7)
        j.wait(lambda:j.native_turns==after+1)
        print('PASS retained operation: held input answered with its ID, status, non-replaying Resume once, then release lifts the fence')
    finally:j.close()

def retained_operation_restart(binary):
    """A retained operation's explicit restart continuation still runs once after a service restart."""
    j=Stopping(binary)
    try:
        j.interrupted_pair();turns=j.native_turns
        ident=j.retained_stop()
        j.control('restart '+ident)
        before=[m for m in j.messages if 'Restarting after coordinated Stop' in m[1]['text']]
        assert sorted(m[1]['message_thread_id'] for m in before)==[7,8]
        j.stop();j.start()
        j.wait(lambda:j.native_turns==turns+2)
        j.stop();j.start();time.sleep(.4)
        assert j.native_turns==turns+2
        print('PASS retained operation: one explicit post-restart continuation, none on a second restart')
    finally:j.close()

def global_stop_disabled(binary):
    """Global Stop is refused on every route with no effect; per-topic Stop still works."""
    j=Stopping(binary)
    try:
        j.seed()
        turns=j.native_turns
        # Telegram /stop all from the paired human.
        j.command('/stop all','Global Stop is disabled',topic=7)
        # The terminal client refuses without asking or sending anything.
        cli=subprocess.run([j.binary,'--control',str(j.config),'stop','all'],capture_output=True,text=True,timeout=35,stdin=subprocess.DEVNULL)
        assert cli.returncode!=0 and 'Global Stop is disabled' in cli.stderr,(cli.returncode,cli.stdout,cli.stderr)
        # The owner socket refuses the bare incident request and the confirmed human-origin forms.
        import uuid
        for request in ({'command':'all','nonce':None},
                        {'command':'all','nonce':str(uuid.uuid4()),'confirm':'stop-all-owned-sessions','origin':'dashboard'},
                        {'command':'stop all','nonce':str(uuid.uuid4()),'confirm':'stop-all-owned-sessions','origin':'human-terminal'},
                        {'command':'ALL','nonce':str(uuid.uuid4()),'confirm':'stop-all-owned-sessions','origin':'dashboard'}):
            reply=j.raw_socket(request)
            assert reply.get('ok') is False and 'Global Stop is disabled' in reply['error'],reply
        time.sleep(.5)
        # Outcome, not mechanism: no conversation shows a stop operation. The old
        # engine's global admission epoch is not observed (a dropped mechanism, F4).
        assert not j.stops(7) and not j.stops(8)
        assert j.holding.get('native-topic-7') and j.holding.get('native-topic-8')
        assert not any(r.get('method')=='turn/interrupt' for r in j.rpc)
        assert j.goals['native-topic-7']['status']=='active' and j.native_turns==turns
        # Per-topic Stop still stops only its own topic.
        j.command('/stop','Stop signal sent.',topic=7)
        j.wait(lambda:not j.holding.get('native-topic-7'))
        assert j.holding.get('native-topic-8')
        assert not j.stops(7) and not j.stops(8)
        print('PASS global Stop refused on Telegram, terminal and owner socket with no fence, operation or epoch change; per-topic Stop still works')
    finally:j.close()

def combined_goal_pause_sequence(binary):
    """J5/J7 (core-spec §2.1, review B4): the native session is ready to
    continue its goal, a human correction arrives, the human pauses, a stale
    continuation arrives late, Gateway restarts. The pause holds, no later
    continuation reaches the human, and the correction is answered once."""
    j=Goals(binary,'hold')
    j.continuity_round_trip=True
    try:
        j.start();j.admit('/goal Finish the synthetic two-step work')
        j.wait(lambda:bool(j.holding))
        thread,turn=next(iter(j.holding.items()))
        j.wait(lambda:j.goals.get(thread,{}).get('status')=='active')
        correction=j.admit('Correction: use the second synthetic dataset.')
        j.wait(lambda:any(x.get('method')=='turn/steer' for x in j.rpc))
        j.command('/goal pause','Goal: paused')
        assert j.goals[thread]['status']=='paused'
        starts=sum(x.get('method')=='turn/start' for x in j.rpc);paused_at=len(j.rpc)
        j.holding.clear();j.finish(thread,turn)
        # The stale continuation the native loop had already begun.
        stale=turn+'-stale-continuation'
        j.broadcast(thread,'turn/started',{'turn':{'id':stale,'status':'inProgress'}})
        j.broadcast(thread,'item/completed',{'turnId':stale,'item':{'id':stale+'-answer','type':'agentMessage','phase':'final_answer','text':'Stale continuation output.'}})
        j.broadcast(thread,'turn/completed',{'turn':{'id':stale,'status':'completed'}})
        time.sleep(1.5)
        j.stop();j.start();time.sleep(4)
        assert j.goals[thread]['status']=='paused','the pause holds across the restart'
        assert sum(x.get('method')=='turn/start' for x in j.rpc)==starts,'no later continuation is started'
        assert not any(x.get('method')=='thread/goal/set' and x['params'].get('status')=='active' for x in j.rpc[paused_at:]),'nothing resumes the goal'
        published=[m['text'] for m,_ in j.messages if m.get('message_thread_id')==7]
        assert not any('Stale continuation output.' in t for t in published),('a stale continuation reached the human',published)
        assert sum('Initial goal turn delivered.' in t for t in published)==1,('one answer to the correction',published)
        outcome=continuity_observation.telegram_outcome(j.binary,j.root/'state.sqlite',correction,7)
        assert outcome=='settled',outcome
        print('PASS goal ready to continue, correction, pause, stale continuation and restart: pause held, no continuation reached the human, one answer to the correction')
    finally:j.close()

CLAUDE_HOOK_WORKER = r"""
import json, pathlib, sys, time
log, release = map(pathlib.Path, sys.argv[1:3])
if "--observe-models" in sys.argv:
    print(json.dumps([{"value": "opus", "resolved": "claude-opus-5-5"}])); sys.exit(0)
if "--observe-runtime" in sys.argv:
    print("{}"); sys.exit(0)
packet = json.loads(sys.stdin.readline())
ids = {key: packet[key] for key in ("schema", "inputId", "sessionId")}
text = packet["text"]
resume = packet.get("resume")
native = resume["sessionId"] if resume else packet.get("freshNativeSessionId", packet["sessionId"])
with log.open("a") as out:
    out.write(json.dumps({"input": packet["inputId"], "text": text[-300:]}) + "\n")
def send(kind, **fields):
    print(json.dumps(dict(ids, type=kind, **fields)), flush=True)
send("prepare_submission", nativeSessionId=native, workspace=packet.get("workspace"),
     sessionScope="a" * 64, inputAcceptance=True)
decision = json.loads(sys.stdin.readline())
assert decision["committed"], decision
if decision.get("observeAcceptance"):
    send("input_accepted", nativeSessionId=native)
if "/goal Finish the synthetic chapter" in text:
    # The native goal's stop hook is ready to continue; the continuation it
    # already started arrives after the human paused.
    deadline = time.monotonic() + 60
    while not release.exists() and time.monotonic() < deadline:
        time.sleep(0.05)
    send("outcome", outcome={"phase": "completed", "sessionId": native,
                             "text": "Late continuation after the pause."})
else:
    send("outcome", outcome={"phase": "completed", "sessionId": native, "text": "Reply to: " + text[-80:]})
"""


def claude_hook_late_continuation(binary):
    """J5/J7 on a Claude-served topic (core-spec §2.1, review B4): a native
    /goal is running, the human pauses, and the continuation the stop hook had
    already started arrives after the pause. Target outcome: the pause holds
    and no continuation reaches the human. The old engine's result is recorded
    as the M0-style baseline for this case."""
    from conversation_routing_io import CanonicalRouting
    j=CanonicalRouting(binary)
    try:
        j.start()
        for topic in (1,7):
            j.admit('Seed the synthetic topic.',topic=topic)
            j.wait(lambda:j.has('Initial goal turn delivered.',topic));j.idle()
        j.stop()
        worker=j.root/'hook-worker.py';worker.write_text(CLAUDE_HOOK_WORKER)
        log=j.root/'hook.jsonl';release=j.root/'hook-release'
        being='dm:being:v1:'+'A'*43
        host=j.root/'hook-host.py'
        host.write_text("import json,sys\nprint("+repr(json.dumps({'schema':'dm.runtime.status/v1','integrity':'ok','being_ref':being,'manifest_hash':'a'*64,'local_origin':{'embodiment_id':'embodiment:fixture','incarnation_id':'fixture'}}))+")\n")
        config=j.config.read_text()+j.target_config.replace('name="Alpha"','name="Alpha"\nharness="claude"')
        config+=f'''
[interaction.claude_foreground]
worker_command={json.dumps([sys.executable,str(worker),str(log),str(release)])}
interaction_direct=true
[interaction.claude_foreground.transport]
command={json.dumps([sys.executable,str(host)])}
source={{kind="body",being_ref="{being}",embodiment_id="embodiment:fixture"}}
timeout_seconds=5
'''
        j.config.write_text(config);j.routing=True;j.start();j.wait_control_socket(j.socket)
        def seen():
            return [json.loads(l) for l in log.read_text().splitlines()] if log.exists() else []
        j.admit('/goal Finish the synthetic chapter',topic=7)
        try:
            j.wait(lambda:any('/goal Finish the synthetic chapter' in e['text'] for e in seen()),seconds=60)
        except AssertionError:
            import os
            os.set_blocking(j.process.stderr.fileno(),False)
            try:print('gateway',os.read(j.process.stderr.fileno(),65536).decode(errors='replace')[-3000:])
            except BlockingIOError:pass
            print('topic7',[m.get('text') for m,_ in j.messages if m.get('message_thread_id')==7])
            raise
        before=len(j.messages)
        pause=j.admit('/goal pause',topic=7)
        time.sleep(5)
        answer=[m['text'] for m,_ in j.messages[before:] if m.get('message_thread_id')==7]
        release.write_text('go')
        time.sleep(6)
        published=[m['text'] for m,_ in j.messages if m.get('message_thread_id')==7]
        late=any('Late continuation after the pause.' in t for t in published)
        pause_outcome=continuity_observation.telegram_outcome(j.binary,j.root/'state.sqlite',pause,7)
        if late:
            # Known failure of the old engine (class F6, review B4): a Claude
            # native goal has no pause the engine enforces, so the continuation
            # its stop hook started reaches the human after the pause.
            print('KNOWN FAILURE (old engine, F6/B4) Claude hook: the late continuation reached the human after /goal pause; '
                  f'pause reply={answer[:1]!r}, pause original outcome={pause_outcome}')
        else:
            print(f'PASS Claude hook: no continuation reached the human after the pause; pause reply={answer[:1]!r}')
    finally:j.close()

if __name__=='__main__':
    binary=str(pathlib.Path(sys.argv[1]).resolve())
    global_stop_disabled(binary)
    combined_goal_pause_sequence(binary)
    claude_hook_late_continuation(binary)
    retained_operation_resume_and_release(binary)
    retained_operation_restart(binary)
    # The coordinator journeys below (stop_restart_resume, changed_goal_and_other_hold,
    # native_children_and_ancestry, maintenance_restart) need a global Stop entry.
    # They return with the bounded transaction; until then the entry is refused.

