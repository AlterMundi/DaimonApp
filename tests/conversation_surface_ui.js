// Canonical frame protocol: synthetic parent/file metadata only, zero media/models.
const assert=require('node:assert/strict'),vm=require('node:vm'),fs=require('node:fs'),crypto=require('node:crypto').webcrypto;
const id=()=>crypto.randomUUID(),binding='b'.repeat(64),actor='human:fixture:one';
function boot(options){
 let now=500;
 const sent=[],events={},timers=[],domEvents={},parent={postMessage:(message,origin)=>sent.push({message,origin})};
 const storage=new Map();
 const window={parent,sessionStorage:{getItem:key=>storage.get(key),setItem:(key,value)=>storage.set(key,value)},addEventListener:(name,fn)=>events[name]=fn,removeEventListener:()=>{}};
 const document={hidden:false,addEventListener:(name,fn)=>domEvents[name]=fn,documentElement:{dataset:{surfaceParent:'https://world.test',surfaceVisit:id()}}};
 const context={window,crypto,document,TextEncoder,performance:{now:()=>now},setTimeout:(fn,ms)=>{const t={fn,ms};timers.push(t);return t;},clearTimeout:t=>{if(t)t.closed=true;}};
 vm.runInNewContext(fs.readFileSync('dashboard/web/conversation-surface.js','utf8'),context);
 const ui=window.ConversationSurface.create(options);ui.identity(actor);ui.bind(binding);const envelope=sent.at(-1).message;
 const receive=(value,source=parent,origin='https://world.test')=>events.message({source,origin,data:{...envelope,...value}});
 return{window,ui,sent,timers,receive,parent,events,envelope,document,domEvents,advance:ms=>now+=ms};
}
(async()=>{
 const topic='1'.repeat(64),reads=[];
 const room={room:topic,title:'Workshop',general:false,direct_available:true,private_text:'must not cross'};
 const explorer=boot({readTopics:async selected=>{reads.push(selected);return {schema:'daimon.topic-rooms/v1',rooms:[room]};}});
 const query={type:'topic-rooms-read',request:id(),room:topic};
 explorer.receive({type:'connect',features:{}});
 explorer.receive(query);
 assert.deepEqual(reads,[]);
 explorer.receive({type:'connect',features:{topicRooms:true}});
 explorer.receive(query,{},'https://wrong.test');
 assert.deepEqual(reads,[]);
 explorer.receive(query);
 await new Promise(resolve=>setImmediate(resolve));
 const catalogue=explorer.sent.at(-1).message;
 assert.equal(catalogue.type,'topic-rooms-readback');
 assert.equal(catalogue.request,query.request);
 assert.equal(catalogue.rooms[0].room,topic);
 assert.equal('private_text' in catalogue.rooms[0],false);
 assert.deepEqual(reads,[topic]);
 for(const count of [128,129,200]){
  const rooms=Array.from({length:count},(_,n)=>({room:(n+1).toString(16).padStart(64,'0'),title:'Room '+n,general:false,direct_available:true}));
  const many=boot({readTopics:async()=>({schema:'daimon.topic-rooms/v1',rooms})});
  many.receive({type:'connect',features:{topicRooms:true}});
  const seen=[];let after;
  do{
   many.receive({type:'topic-rooms-read',request:id(),...(after?{after}:{})});await new Promise(resolve=>setImmediate(resolve));
   const page=many.sent.at(-1).message;assert.equal(page.unavailable,undefined);seen.push(...page.rooms);after=page.next;
  }while(after);
  assert.equal(seen.length,count,'Every room is reached page by page');
 }
 let release,closes=0;
 const result=boot({openResult:async(room,current)=>{
   assert.equal(room,topic);
   await new Promise(resolve=>{release=resolve;});
   return current();
 },closeResult:()=>{closes++;}});
 result.receive({type:'connect',features:{topicResult:true}});
 const open={type:'topic-result-open',request:id(),room:topic};
 result.receive(open,{},'https://wrong.test');assert.equal(release,undefined);
 result.receive(open);assert.equal(typeof release,'function');
 result.receive({type:'topic-result-cancel',request:open.request});release();
 await new Promise(resolve=>setImmediate(resolve));
 assert.equal(result.sent.some(({message})=>message.type==='topic-result-readback'),false);
 const later={...open,request:id()};
 result.receive(later);release();
 await new Promise(resolve=>setImmediate(resolve));
 const resultAck=result.sent.at(-1).message;
 assert.equal(resultAck.opened,true);assert.equal(resultAck.request,later.request);
 assert.deepEqual(Object.keys(resultAck).sort(),['actor','binding','channel','opened','request','room','schema','type','visit'].sort());
 assert.ok(closes>0);
 const direct=boot({selectTopic:async(room,current)=>current()?{room}:null});
 direct.receive({type:'connect',features:{topicDirect:true}});
 const selected={type:'topic-direct-select',request:id(),room:topic};
 direct.receive(selected);
 await new Promise(resolve=>setImmediate(resolve));
 assert.equal(direct.sent.at(-1).message.type,'topic-direct-readback');
 assert.equal(direct.sent.at(-1).message.room,topic);
 direct.receive({...selected,request:id(),room:null});
 await new Promise(resolve=>setImmediate(resolve));
 assert.equal(direct.sent.at(-1).message.room,null);

 const field={value:''};
 const draft=direct.window.ConversationSurface.mountDraft({field,api:async()=>{},busy:()=>false,show:()=>{}});
 draft.bind('a'.repeat(64),binding);
 draft.observe({text:'Our conversation draft',revision:1});
 draft.setTopic(topic);
 assert.equal(field.value,'');
 draft.observe({text:'General server draft',revision:2});
 assert.equal(field.value,'');
 draft.change('Draft for the topic');
 draft.setTopic(undefined);
 assert.equal(field.value,'Our conversation draft');
 draft.setTopic(topic);
 assert.equal(field.value,'Draft for the topic');

 // An uncertain send never locks or occupies the composer: it is listed for
 // its own message, checked automatically with backoff, dismissible, and
 // resubmitted only by an explicit retry with the same identity.
 {
  const tick=()=>new Promise(resolve=>setImmediate(resolve)),plain=value=>JSON.parse(JSON.stringify(value));
  const composer={value:''},shown=[],checks=[],known=new Set(),own='d'.repeat(64);
  const pendingDraft=direct.window.ConversationSurface.mountDraft({field:composer,api:async()=>({revision:0,text:''}),busy:()=>false,
    show:(state,primary,other,pendings)=>shown.push({state,pendings:pendings||[]}),
    check:async original=>{checks.push(original);if(!known.has(original))throw Error('Message status unconfirmed');return {id:original,binding:own,phase:'accepted'};},
    retry:async()=>{throw Error('no automatic retry');}});
  pendingDraft.bind('a'.repeat(64),own);
  const first=id(),second=id(),third=id();
  composer.value='Uncertain words';pendingDraft.change('Uncertain words');
  pendingDraft.attempt({id:first,binding:own,text:'Uncertain words'});pendingDraft.observe();
  assert.equal(pendingDraft.lockedText(),undefined,'an uncertain send never locks the composer');
  assert.equal(shown.at(-1).state,'','the composer carries no uncertain-send banner');
  assert.deepEqual(plain(shown.at(-1).pendings.map(p=>[p.id,p.text])),[[first,'Uncertain words']]);
  assert.ok(Number.isSafeInteger(shown.at(-1).pendings[0].at),'the attempt time is shown on its message');
  pendingDraft.change('');
  assert.equal(pendingDraft.hasUnconfirmed('A new message'),false,'a new message can be sent at once');
  assert.equal(pendingDraft.hasUnconfirmed('Uncertain words'),true,'identical text is never sent under a second identity');
  pendingDraft.attempt({id:second,binding:own,text:'A new message'});pendingDraft.confirm({id:second,binding:own,phase:'accepted'});
  assert.deepEqual(plain(shown.at(-1).pendings.map(p=>p.id)),[first],'a later message does not hide the earlier uncertain one');
  const due=()=>direct.timers.filter(t=>!t.closed&&!t.ran&&t.ms>=2000);
  let wait=due().at(-1);assert.equal(wait.ms,2000);wait.ran=true;wait.fn();await tick();
  assert.deepEqual(checks,[first]);assert.equal(shown.at(-1).pendings[0].checks,1);
  wait=due().at(-1);assert.equal(wait.ms,4000,'automatic checks back off');
  known.add(first);wait.ran=true;wait.fn();await tick();
  assert.deepEqual(plain(shown.at(-1).pendings),[],'the notice disappears once the server shows the original accepted');
  assert.equal(due().length,0,'a resolved original is no longer polled');
  pendingDraft.attempt({id:third,binding:own,text:'Dismiss me'});pendingDraft.observe();
  pendingDraft.bind('a'.repeat(64),'e'.repeat(64));pendingDraft.bind('a'.repeat(64),own);await tick();
  assert.equal(checks.at(-1),third,'a reloaded uncertain original is checked, never resent');
  assert.deepEqual(plain(shown.at(-1).pendings.map(p=>p.id)),[third]);
  shown.at(-1).pendings[0].discard();
  assert.deepEqual(plain(shown.at(-1).pendings),[],'the notice is dismissible');
  assert.equal(due().length,0,'a dismissed attempt is no longer polled');
  assert.deepEqual(plain(pendingDraft.pending()),[]);
 }

 const b=boot();assert.equal(b.sent.length,1);assert.equal(b.sent[0].message.type,'ready');
 assert.equal(b.sent[0].origin,'https://world.test');
 await assert.rejects(b.ui.prepare({id:id(),binding,modality:'text'}));
 b.receive({type:'connect'},{});await assert.rejects(b.ui.prepare({id:id(),binding,modality:'text'}));
 b.receive({type:'connect'},b.parent,'https://evil.test');await assert.rejects(b.ui.prepare({id:id(),binding,modality:'text'}));
 b.receive({type:'connect',actor:'human:other'});await assert.rejects(b.ui.prepare({id:id(),binding,modality:'text'}));
 b.receive({type:'connect'});
 b.ui.playback(.8);assert.equal(b.sent.at(-1).message.type,'ready');
 b.receive({type:'connect',features:{avatarPlayback:true}}, {}, 'https://evil.test');
 b.ui.playback(.8);assert.equal(b.sent.at(-1).message.type,'ready');
 b.receive({type:'connect',features:{avatarPlayback:true}});
 b.ui.playback(.8);assert.equal(b.sent.at(-1).message.type,'avatar-playback');
 assert.equal(b.sent.at(-1).message.level,.75);
 b.document.hidden=true;b.domEvents.visibilitychange();
 assert.equal(b.sent.at(-1).message.level,0);
 b.document.hidden=false;
 for(const modality of ['text','audio']){
  const original=id(),promise=b.ui.prepare({id:original,binding,modality,files:[]}),request=b.sent.at(-1).message;
  assert.equal(request.id,original);assert.equal(request.modality,modality);assert(!('text' in request));
  const file={file_id:id(),sha256:'a'.repeat(64),name:'holodeck-situation.json',mime:'application/json',size:64000};
  b.receive({...request,type:'prepared',binding:'c'.repeat(64),file});assert(!b.timers.at(-1).closed);
  b.receive({...request,type:'prepared',file:{...file,size:65537}});assert(!b.timers.at(-1).closed);
  b.receive({...request,type:'prepared',request:id(),file});assert(!b.timers.at(-1).closed);
  b.receive({...request,type:'prepared',file});assert.equal((await promise)[0].sha256,file.sha256);
  b.ui.status({id:original,phase:'accepted',text:'PRIVATE',files:[file],audio:'PRIVATE'},true);
  assert.deepEqual(Object.keys(b.sent.at(-1).message).sort(),['actor','binding','busy','channel','id','phase','schema','type','visit'].sort());
 }
 const mic=boot(),sentMic=()=>mic.sent.filter(({message})=>message.type==='avatar-microphone').map(({message})=>message.level);
 assert.equal(mic.envelope.features.avatarMicrophone,true);
 const captureLevel=mic.ui.microphoneSink(binding);
 captureLevel(.95);
 mic.receive({type:'connect',features:{avatarMicrophone:true}},mic.parent,'https://elsewhere.test');
 captureLevel(.95);
 assert.deepEqual(sentMic(),[]);
 mic.receive({type:'connect',features:{avatarMicrophone:true}});
 captureLevel(.81);
 captureLevel(.98);
 captureLevel(0);
 captureLevel(.99);
 assert.deepEqual(sentMic(),[.75,0]);
 mic.advance(100);
 captureLevel(.98);
 mic.document.hidden=true;mic.domEvents.visibilitychange();
 captureLevel(.99);
 assert.deepEqual(sentMic(),[.75,0,1,0]);
 mic.document.hidden=false;mic.advance(100);
 captureLevel(.52);mic.receive({type:'connect',features:{}});
 mic.advance(100);captureLevel(.98);
 assert.deepEqual(sentMic(),[.75,0,1,0,.5,0]);
 mic.receive({type:'connect',features:{avatarMicrophone:true}});
 captureLevel(.6);
 mic.ui.bind('c'.repeat(64));
 assert.deepEqual(sentMic().slice(-2),[.5,0]);
 mic.receive({type:'connect',binding:'c'.repeat(64),features:{avatarMicrophone:true}});
 mic.advance(100);captureLevel(1);
 assert.deepEqual(sentMic().slice(-2),[.5,0],'a callback from the old recording cannot report under a later binding');
 for(const {message} of mic.sent.filter(({message})=>message.type==='avatar-microphone')){
  assert.deepEqual(Object.keys(message).sort(),['actor','binding','channel','level','schema','type','visit']);
  assert.equal(message.binding,binding,'the reset belongs to the departing identity');
 }
 const count=b.sent.length;b.ui.status({id:id(),phase:'accepted',text:'unrelated private history'});assert.equal(b.sent.length,count);
 await assert.rejects(b.ui.prepare({id:id(),binding,modality:'text',files:Array(8).fill({size:1})}));
 await assert.rejects(b.ui.prepare({id:id(),binding,modality:'audio',files:[{size:40*1024*1024}]}));
 const timeout=b.ui.prepare({id:id(),binding,modality:'text'});b.timers.at(-1).fn();await assert.rejects(timeout);assert.equal(b.sent.at(-1).message.type,'prepare','Timeout never sends another request');
 const cancelledId=id(),cancelled=b.ui.prepare({id:cancelledId,binding,modality:'audio'});const cancelRequest=b.sent.at(-1).message;
 b.ui.discard({id:cancelledId,binding,reason:'capture-cancelled'});await assert.rejects(cancelled);assert.equal(b.sent.at(-1).message.type,'discard');assert.equal(b.sent.at(-1).message.id,cancelledId);
 const afterDiscard=b.sent.length;b.ui.discard({id:cancelledId,binding,reason:'capture-cancelled'});b.receive({...cancelRequest,type:'prepared',file:{file_id:id(),sha256:'a'.repeat(64),name:'holodeck-situation.json',mime:'application/json',size:5}});assert.equal(b.sent.length,afterDiscard);
 const attemptedId=id(),attempted=b.ui.prepare({id:attemptedId,binding,modality:'text'}),prepared=b.sent.at(-1).message;
 b.receive({...prepared,type:'prepared',file:{file_id:id(),sha256:'a'.repeat(64),name:'holodeck-situation.json',mime:'application/json',size:5}});await attempted;b.ui.attempt({id:attemptedId,binding});const beforeUnsafe=b.sent.length;b.ui.discard({id:attemptedId,binding,reason:'preparation-failed'});assert.equal(b.sent.length,beforeUnsafe,'No source-only discard after any original attempt, including unknown outcomes');
 const changed=b.ui.prepare({id:id(),binding,modality:'audio'});b.ui.bind('c'.repeat(64));await assert.rejects(changed);
 const gone=boot();gone.receive({type:'connect'});const pending=gone.ui.prepare({id:id(),binding,modality:'audio'});gone.events.pagehide();await assert.rejects(pending);const beforeReturn=gone.sent.length;gone.events.pageshow({persisted:true});assert.equal(gone.sent.length,beforeReturn+1);assert.equal(gone.sent.at(-1).message.type,'ready','BFCache return needs a fresh handshake and never repeats preparation');
 console.log('PASS exact parent/frame/actor/binding/visit/channel, text/audio IDs, capacity, no private payload, no timeout replay and lifecycle fencing');
})().catch(e=>{console.error(e);process.exitCode=1;});
