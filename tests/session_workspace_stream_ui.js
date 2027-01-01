// The selected topic is a filter over the integrating conversation's stream
// (stream.events), rendered by the actual Sessions workspace module from
// memory. Synthetic stream only; no providers, models or browser.
const assert=require('node:assert/strict');
const {performance}=require('node:perf_hooks');
const {boot,tick}=require('./session_workspace_ui.js');
const IntegratorStream=require('../dashboard/web/integrator-stream.js');
const {STATUSES}=require('../dashboard/web/gateway-client.js');

// A stream as Gateway's triggers record it, one event per source row change.
function journal(){
  const events=[];let seq=0;
  const add=(topic,kind,source,key,text,doc)=>{
    seq++;events.push({seq,topic,session_id:{b:2,a:3,entry:1}[topic]??null,kind,source,key,
      at:new Date(Date.UTC(2026,11,7,6,0,0)+seq*1000).toISOString(),text:text??null,doc:doc??null});
    return seq;
  };
  return {events,add,
    original:(topic,input,text,{channel='telegram:9',role='human',update}={})=>add(topic,'original','interaction_sources',input,text,
      {channel,role,input_id:input,update_id:update??null,event_id:channel==='conversation'?input:String(update??input)}),
    instruction:(topic,input,phase,turn)=>add(topic,'status','interaction_instructions',`i-${input}:${phase}`,null,
      {input_id:input,instruction:'i-'+input,phase,local_turn:turn??null}),
    turn:(topic,turn,status)=>add(topic,'status','turns',`${turn}:${status}`,null,{local_turn:turn,status,harness:'claude'}),
    reply:(topic,turn,text,item=`item-${turn}`)=>add(topic,'reply','interaction_native_messages',`thread:${turn}:${item}`,text,
      {local_turn:turn,native_thread:'thread',native_turn:String(turn),item,internal:false}),
    console:(topic,turn,text,publication)=>add(topic,'reply','topic_publications',String(publication),text,
      {publication,kind:'notice',source:'console:'+publication,local_turn:turn,console:true}),
  };
}

// Where each instruction stands: as last recorded, unless told otherwise.
const standing=(events,told={})=>Object.fromEntries(events.filter(event=>event.source==='interaction_instructions'&&event.doc.phase)
  .map(event=>[event.doc.instruction,{status:event.doc.phase,local_turn:event.doc.local_turn,...told[event.doc.instruction]}]));
const topicThread=(events,told)=>IntegratorStream.thread(events,new Map(Object.entries(standing(events,told))));

// stream.events over HTTP: after (oldest first, more) and the additive
// before (latest page before a sequence, 0: newest; before and earlier).
function server(events,reads=[],told){
  return route=>{
    reads.push(route);
    const query=new URL(route,'https://fixture.invalid').searchParams;
    const page=256,named=ids=>{
      if(!ids.size)return {};
      const all=standing(events.filter(event=>ids.has(event.doc?.instruction)),told);
      return Object.fromEntries(Object.entries(all).filter(([id])=>ids.has(id)));
    };
    const instructions=items=>named(new Set(items.map(event=>event.doc?.instruction).filter(Boolean)));
    if(query.has('instructions'))return {schema:'daimon.gateway-stream/v1',instructions:named(new Set(query.get('instructions').split(',')))};
    if(query.has('before')){
      const before=Number(query.get('before'));
      const topic=query.get('topic'),older=events.filter(event=>(before===0||event.seq<before)&&(!topic||event.topic===topic));
      const items=older.slice(-page);
      const newest=items.at(-1)?.seq??Math.max(before-1,0);
      return {schema:'daimon.gateway-stream/v1',items,instructions:instructions(items),after:newest,more:events.some(event=>event.seq>newest),
        before:items[0]?.seq??before,earlier:older.length>items.length,...(topic?{topic}:{})};
    }
    const after=Number(query.get('after')||0),newer=events.filter(event=>event.seq>after);
    const items=newer.slice(0,page);
    return {schema:'daimon.gateway-stream/v1',items,instructions:instructions(items),after:items.at(-1)?.seq??after,more:newer.length>items.length};
  };
}

const settle=async(n=40)=>{for(let i=0;i<n;i++)await tick();};
const log=view=>view.all().find(node=>node.className==='session-messages');
const rendered=view=>log(view).children.map(box=>[box.dataset.role,box.children[1].textContent,
  box.dataset.pending?'pending':box.dataset.unconfirmed?'unconfirmed':'history',
  box.children.find(child=>child.className==='reply-status')?.textContent||null]);
const label=(phase,declined)=>phase?`delivery:${phase}${declined?':declined':''}`:undefined;

// The rendered order of the topic 'b' ('Busy work') from stream events, as
// [role, text, kind, status] rows; tests/integrator_stream_topic_io.py renders
// the actual Gateway stream through it.
async function streamOrder(events){
  const view=boot({portableDeliveryText:label,streamPages:server(events)});
  await view.control.refresh('binding');await settle();
  const reads=view.reads.length;
  view.byText('Busy work').click();
  assert.equal(view.reads.length,reads,'Selecting a topic reads nothing');
  return rendered(view);
}
module.exports={journal,server,streamOrder};

if(require.main===module)(async()=>{
  // 0. A being that is only in the app: what the new core says of a message
  // that Gateway shows itself (said by voice, or sent on to a topic) is of that
  // message, by the name the app or Gateway gave it: at work through its whole
  // turn, and answered once the app has the answer.
  for(const [name,doc] of [['voice',{event_id:'v-1'}],['sent on',{instruction:'i-w-1'}]]){
    const k=journal();
    const voice=(phase,text)=>k.add('b','status','conversation_inputs',`v-1:${phase}`,text,{input_id:'v-1',phase});
    if(name==='voice'){
      k.add('b','original','conversation_inputs','v-1','',{channel:'conversation',role:'human',input_id:'v-1',phase:'preparing',voice:true});
      voice('retained','Spoken');voice('journaled',null);
    }
    else {k.original('b','w-1','Written',{channel:'conversation'});k.instruction('b','w-1','queued');k.instruction('b','w-1','cancelled');}
    const receipt=()=>topicThread(k.events,{'i-w-1':{status:'taken',local_turn:null}}).filter(item=>item.role==='user').map(item=>item.receipt);
    // Its words are there from when the new core has it.
    assert.deepEqual(receipt(),name==='voice'?[]:['received'],name);
    const core=(key,more)=>k.add('b','status','core_originals',`o-1:${key}`,null,{input_id:'o-1',local_turn:'t-1',...doc,...more});
    k.add('b','status','core_turns','t-1:running',null,{local_turn:'t-1',status:'running'});core('accepted',{phase:'accepted'});
    assert.deepEqual(receipt(),['working'],`${name}: from the start of its turn`);
    core('incorporated',{native_accepted:true});
    k.add('b','reply','core_deliveries','d-1','One moment',{delivery:'d-1',kind:'progress',local_turn:'t-1'});
    assert.deepEqual(receipt(),['working'],`${name}: while the turn runs`);
    k.add('b','status','core_turns','t-1:completed',null,{local_turn:'t-1',status:'completed'});core('answered',{phase:'answered',published:true});
    assert.deepEqual(receipt(),['done'],name);
    if(name==='voice')assert.deepEqual(topicThread(k.events).filter(item=>item.role==='user').map(item=>[item.text,item.input_id]),[['Spoken','v-1']]);
  }
  // 0b. Said by voice with a file: once its words are there they are the message's,
  // and its file is read where those words came.
  {
    const k=journal(),files=[{name:'plan.png',media_type:'image/png',bytes:7,sha256:'a'.repeat(64)}];
    k.add('b','original','conversation_inputs','v-2','',{channel:'conversation',role:'human',input_id:'v-2',phase:'preparing',voice:true,files});
    k.add('b','status','conversation_inputs','v-2:retained','Look at it',{input_id:'v-2',phase:'retained',files});
    k.add('b','status','core_originals','o-2:accepted',null,{input_id:'o-2',event_id:'v-2',local_turn:'t-1',phase:'accepted'});
    const words=k.events.find(event=>event.text==='Look at it');
    assert.deepEqual(topicThread(k.events).map(item=>[item.text,item.seq,item.files]),[['Look at it',words.seq,files]]);
  }
  // An original that says how long it is has the rest in its own event; one that does not, in the history.
  for(const [said,want] of [[{chars:4274,cut:true},[false,true]],[{chars:4000},[false,undefined]],[{},[true,undefined]]]){
    const k=journal();
    k.add('b','original','conversation_inputs','v-3','x'.repeat(4000),{channel:'conversation',role:'human',input_id:'v-3',phase:'retained',...said});
    assert.deepEqual(topicThread(k.events).map(item=>[item.more,item.cut]),[want]);
  }
  // 0c. What it said on its own rounds, or for another, is not offered to be heard.
  {
    const k=journal(),say=(id,more)=>k.add('b','reply','core_deliveries',id,id,{delivery:id,kind:'answer',local_turn:'t-1',...more});
    say('For you');say('Its round',{asked_by:{kind:'heartbeat'}});say('For who spoke',{asked_by:{kind:'heard'}});
    k.add('b','reply','audit_log','9','A round in the general',{kind:'original_notice',notice:true,asked_by:{kind:'heartbeat'}});
    assert.deepEqual(topicThread(k.events).map(item=>[item.text,item.spoken===true]),[['For you',true],['Its round',false],['For who spoke',true],['A round in the general',false]]);
  }
  // 0d. What a microphone heard comes in, from where it was heard: nobody's own.
  {
    const k=journal(),heard={place:'kitchen',microphone:'table',at:1798000000000};
    const hear=(id,more)=>k.add('b','original','core_originals',id,'Are you there?',{channel:'heard',role:'peer',input_id:id,client:{surface:'heard'},heard:{...heard,...more}});
    hear('o-1',{seems:'Ana',sure:0.82});hear('o-2');
    k.add('b','status','core_originals','o-1:answered',null,{input_id:'o-1',phase:'answered',published:true});
    const time=new Date(heard.at).toLocaleTimeString([],{hour:'2-digit',minute:'2-digit'});
    assert.deepEqual(topicThread(k.events).map(item=>[item.role,item.from,item.client,item.receipt]),[
      ['user',`Heard in kitchen (table) · ${time} · seems Ana (82%)`,undefined,'done'],['user',`Heard in kitchen (table) · ${time}`,undefined,'received']]);
  }
  // 1. Order: interleaved topics and integrator items, a steer recorded after
  // its turn's reply, console replies, an unconfirmed original answered in the
  // console, an authored goal round, an original carried as late context and
  // a truly pending original.
  const j=journal();
  j.original('b','in-1','First question',{update:1});j.instruction('b','in-1','queued');
  j.instruction('b','in-1','accepted',11);j.turn('b',11,'running');
  j.original('a','in-a','Other topic question',{update:2});j.instruction('a','in-a','accepted',21);j.reply('a',21,'Other topic answer');
  j.add('entry','original','conversation_inputs','web-1','Integrator note',{channel:'conversation',role:'human',input_id:'web-1'});
  j.add('entry','reply','interaction_native_messages','entry:1:x','Integrator answer',{local_turn:1});
  j.reply('b',11,'First answer');
  // The steer's original was recorded after the reply of the turn it joined.
  j.original('b','in-2','Also check the tests',{update:3});j.instruction('b','in-2','steering');j.instruction('b','in-2','accepted',11);
  j.turn('b',11,'completed');
  j.console('b',11,'Console progress',101);
  j.original('b','in-3','Old question in a failed turn',{update:4});j.instruction('b','in-3','accepted',12);j.turn('b',12,'running');
  j.instruction('b','in-3','uncertain',12);j.turn('b',12,'failed');
  j.console('b',12,'Console answer to the old question',102);
  j.original('b','in-4','Waiting question',{update:5});j.instruction('b','in-4','queued');
  j.original('b','in-g','[Gateway goal, round 1] Continue',{channel:'local-gateway-goal',role:'authored'});
  j.original('b','in-5','Are you there?',{update:6});j.instruction('b','in-5','retained_unsent');
  j.original('b','web-2','Second question',{channel:'conversation'});j.instruction('b','web-2','accepted',14);j.turn('b',14,'running');
  j.reply('b',14,'Second answer\n<daimon-result>{"requests":[],"covered":[]}</daimon-result>');j.turn('b',14,'completed');
  j.original('a','in-a2','Later other topic',{update:7});
  const reads=[];
  const view=boot({portableDeliveryText:label,streamPages:server(j.events,reads)});
  await view.control.refresh('binding');await settle();
  assert(reads.some(route=>route==='gateway/v1/stream?before=0'),'The stream is read once when the workspace loads');
  const before=view.reads.length;
  view.byText('Busy work').click();
  // Rendered synchronously by the click, with no network read.
  assert.equal(view.reads.length,before,'Selecting a topic reads nothing');
  assert.deepEqual(rendered(view).map(row=>row[1]),['First question','Also check the tests','First answer','Console progress',
    'Old question in a failed turn','Console answer to the old question','Are you there?','Second question','Second answer','Waiting question'],
    'Capture order, each original before its reply, other topics and integrator items hidden, only the waiting original last');
  const thread=rendered(view);
  assert.deepEqual(thread[4],['user','Old question in a failed turn','unconfirmed','delivery:uncertain']);
  assert.deepEqual(thread.at(-1),['user','Waiting question','pending','delivery:queued']);
  assert.deepEqual(thread[6],['user','Are you there?','history','delivery:retained_unsent'],'An unsent original stays held where it was written');
  assert.equal(thread[8][1],'Second answer','The Coverage declaration is metadata');
  assert.equal(view.byLabel('Selected session messages').children.filter(box=>box.dataset.sessionAnswer).length,4);
  // Another topic is the same filter; the composer follows the selection.
  view.byLabel('Back to the conversation').click();
  view.byText('Earlier work').click();
  assert.equal(view.reads.length,before);
  assert.deepEqual(rendered(view).map(row=>row[1]),['Other topic question','Other topic answer','Later other topic']);
  assert.equal(view.control.capture().reference.source,'session:8');
  view.byLabel('Back to the conversation').click();
  view.byText('Busy work').click();
  assert.equal(view.reads.length,before);
  // Followed incrementally on the Conversation's existing refresh: the waiting
  // original is answered and leaves the pending tail.
  j.instruction('b','in-4','accepted',15);j.turn('b',15,'running');j.reply('b',15,'Answer to the waiting question');
  const followed=reads.length;
  await view.control.refresh('binding');await settle();
  assert(reads.slice(followed).every(route=>route.startsWith('gateway/v1/stream?after=')),reads.slice(followed));
  assert.deepEqual(rendered(view).map(row=>row.slice(1,3)).slice(6),[['Waiting question','history'],['Are you there?','history'],
    ['Second question','history'],['Second answer','history'],['Answer to the waiting question','history']],
    'Once answered, the original keeps its capture place and its reply follows it');
  // A submission routed here shows at once and is settled by its stream original.
  view.control.previewSubmission(view.reference(7),'web-3','Sent from the web');
  assert.deepEqual(rendered(view).at(-1).slice(1,3),['Sent from the web','pending']);
  j.original('b','web-3','Sent from the web',{channel:'conversation'});j.instruction('b','web-3','queued');
  view.control.observeSubmission(view.reference(7));await settle();
  assert.equal(rendered(view).filter(row=>row[1]==='Sent from the web').length,1);
  assert.deepEqual(rendered(view).at(-1),['user','Sent from the web','pending','delivery:queued']);

  // Listen and Continue reading resolve a stream reply in the selected
  // history only when pressed.
  const long='Long answer. '.repeat(400).slice(0,4000);
  const k=journal();
  k.original('b','in-1','Question',{update:1});k.instruction('b','in-1','accepted',11);k.reply('b',11,long);
  const started=[];
  const listened=boot({portableDeliveryText:label,streamPages:server(k.events),
    listen:{allowed:()=>true,state:()=>'listen',start:source=>started.push(source)}});
  listened.completed([{kind:'message',role:'user',id:'1'.repeat(32),position:2,next_position:3,text:'Question',input_id:'telegram:1',offset:0,next:8,more:false},
    {kind:'message',role:'assistant',id:'2'.repeat(32),position:3,next_position:4,text:long+' The rest.',offset:0,next:4010,more:false}]);
  await listened.control.refresh('binding');await settle();
  const quiet=listened.reads.length;
  listened.byText('Busy work').click();
  assert.equal(listened.reads.length,quiet);
  const listenButton=listened.all().find(node=>node.className?.includes?.('session-message-listen'));
  assert(listenButton,'A turn reply has Listen');
  await listenButton.click();await settle();
  assert.equal(started.at(-1).id,'session-message:b:3:'+'2'.repeat(32));
  assert.equal(started.at(-1).revision,'f'.repeat(64));
  listened.byText('Continue reading').click();await settle();
  assert(log(listened).children.at(-1).children[1].textContent.endsWith('The rest.'));

  // An older Gateway without stream.events keeps the per-topic history read.
  const older=boot({portableDeliveryText:label,streamPages:()=>{throw Object.assign(Error('Not found'),{status:404});}});
  await older.control.refresh('binding');await settle();
  older.byText('Busy work').click();await settle();
  assert(older.reads.some(route=>route.startsWith('interaction/sessions/b?')),'History fallback');
  assert.deepEqual(rendered(older).map(row=>row[1]),['Retained answer']);

  // The lifecycle of a human original: received by the Gateway, natively
  // accepted by any harness (model working), then done once answered.
  const r=journal();
  const receipts=()=>Object.fromEntries(topicThread(r.events).filter(item=>item.role==='user').map(item=>[item.text,item.receipt]));
  r.original('b','rc-1','Portable question',{update:41});r.instruction('b','rc-1','submitting',21);
  assert.deepEqual(receipts(),{'Portable question':'received'});
  r.add('b','status','interaction_instructions','i-rc-1:native_accepted',null,
    {input_id:'rc-1',instruction:'i-rc-1',phase:'submitting',native_accepted:true,local_turn:21});
  assert.deepEqual(receipts(),{'Portable question':'working'});
  r.original('b','rc-2','Codex question',{update:42});
  assert.equal(receipts()['Codex question'],'received');
  r.add('b','status','native_input_receipts','42:native_accepted',null,{update_id:42,native_accepted:true,local_turn:22});
  assert.equal(receipts()['Codex question'],'working');
  r.reply('b',21,'Portable answer');
  assert.deepEqual(receipts(),{'Portable question':'done','Codex question':'working'});
  r.reply('b',22,'Codex answer');
  assert.deepEqual(receipts(),{'Portable question':'done','Codex question':'done'});
  // A turn that ended without an answer is failed; an original retained
  // unsent for capacity is held, and accepted again once taken up.
  r.original('b','rc-3','Failing question',{update:43});r.instruction('b','rc-3','accepted',23);
  assert.equal(receipts()['Failing question'],'received');
  r.turn('b',23,'running');r.turn('b',23,'failed');
  assert.equal(receipts()['Failing question'],'failed');
  // A turn the human stopped is not a failure: the working label goes away.
  r.original('b','rc-5','Stopped question',{update:45});r.instruction('b','rc-5','accepted',25);
  r.turn('b',25,'running');
  assert.equal(receipts()['Stopped question'],'working');
  r.turn('b',25,'interrupted');
  assert.equal(receipts()['Stopped question'],undefined);
  r.original('b','rc-4','Held question',{update:44});r.instruction('b','rc-4','retained_unsent');
  assert.equal(receipts()['Held question'],'held');
  r.instruction('b','rc-4','accepted',24);r.turn('b',24,'running');
  assert.equal(receipts()['Held question'],'working');
  r.reply('b',24,'Held answer');
  assert.equal(receipts()['Held question'],'done');
  // A Claude-served general's original refused at its usage limit and
  // retained for its single continuation is held, then answered.
  r.original('entry','gq-1','General question',{channel:'conversation'});
  r.add('entry','status','conversation_inputs','gq-1:sending',null,{input_id:'gq-1',phase:'sending',local_turn:31});
  r.turn('entry',31,'failed');
  r.add('entry','status','conversation_inputs','gq-1:claude_rejected',null,{input_id:'gq-1',phase:'claude_rejected',local_turn:31});
  const general=()=>topicThread(r.events.filter(event=>event.topic==='entry')).find(item=>item.text==='General question').receipt;
  assert.equal(general(),'failed');
  r.add('entry','status','conversation_inputs','gq-1:retained',null,{input_id:'gq-1',phase:'retained',local_turn:null});
  assert.equal(general(),'held');
  r.add('entry','status','conversation_inputs','gq-1:sending:2',null,{input_id:'gq-1',phase:'sending',local_turn:32});
  r.turn('entry',32,'running');
  assert.equal(general(),'received');
  r.reply('entry',32,'General answer');
  assert.equal(general(),'done');
  const marked=boot({portableDeliveryText:label,streamPages:server(r.events.slice(0,4))});
  await marked.control.refresh('binding');await settle();
  marked.byText('Busy work').click();await settle();
  assert.deepEqual(Object.fromEntries(log(marked).children.filter(box=>box.dataset.role==='user')
    .map(box=>[box.children[1].textContent,box.dataset.receipt])),{'Portable question':'working','Codex question':'received'});

  // A topic born in the new core: no destination and no per-topic history. It
  // opens from the stream, read only, and a cut answer says where the rest is.
  {
    const c=journal(),topicId='8'.repeat(24);
    const core=(kind,key,text,doc)=>c.add(topicId,kind,kind==='original'?'core_originals':'core_deliveries',key,text,doc);
    core('original','o-1','Question in the lab',{channel:'telegram:9',role:'human',input_id:'o-1'});
    core('reply','d-1','x'.repeat(3999),{delivery:'d-1',engine:'new',kind:'answer',local_turn:'t-1'});
    core('reply','d-2','y'.repeat(4000),{delivery:'d-2',engine:'new',kind:'answer',local_turn:'t-1'});
    core('reply','d-3','w'.repeat(3998)+'🌟',{delivery:'d-3',engine:'new',kind:'answer',local_turn:'t-1'});
    c.reply(topicId,9,'z'.repeat(4000));
    const born=boot({portableDeliveryText:label,streamPages:server(c.events)});
    const row=(view_available)=>born.getSessions().filter(value=>value.id!==topicId).concat({...born.getSessions()[0],id:topicId,title:'Lab',
      destination:null,latest_reply:null,view_available,execution:'unknown'});
    born.setSessions(row(false));await born.control.refresh('binding');await settle();
    born.byText('Lab').click();await settle();
    assert.equal(born.timeline.hidden,false,'Nothing in the stream: it stays as it was');
    born.setSessions(row(true));await born.control.refresh('binding');await settle();
    born.byText('Lab').click();await settle();
    assert.equal(born.timeline.hidden,true);
    assert(!born.reads.some(route=>route.startsWith('interaction/sessions/'+topicId)),'Nothing else is read');
    assert.throws(()=>born.control.capture(),'It has no destination: read only');
    const told=()=>born.all().find(node=>node.textContent==='You can read this conversation here, but you cannot write to it from here yet.').hidden;
    assert.equal(told(),false,'And the page says so');
    const shown=log(born).children.map(box=>[box.children[1].textContent.slice(0,1),
      box.children.some(child=>child.textContent==='This answer is cut here.'),
      box.children.some(child=>child.textContent==='Continue reading')]);
    assert.deepEqual(shown,[['Q',false,false],['x',false,false],['y',true,true],['w',false,false],['z',false,true]]);
    born.byText('Earlier work').click();await settle();assert.equal(told(),true,'One with a destination is written to');
  }

  // What the new core wrote is read whole, heard and opened from its own event.
  {
    const c=journal(),topicId='7'.repeat(24),sha='a'.repeat(64),whole='y'.repeat(4000)+' 🌟 the end',results={},started=[],shown=[];
    const core=(kind,key,text,doc)=>c.add(topicId,kind,kind==='original'?'core_originals':'core_deliveries',key,text,doc);
    const file={name:'plan ñ.pdf',media_type:'application/pdf',bytes:5,sha256:sha};
    core('original','o-1','',{channel:'telegram:9',role:'human',input_id:'o-1',files:[file]});
    core('reply','d-1','Short answer',{kind:'answer'});
    const cut=core('reply','d-2',whole.slice(0,3999),{kind:'answer',cut:true,chars:Array.from(whole).length});
    core('reply','d-3','plan ñ.pdf',{kind:'file',files:[file,{name:'bad',bytes:1,sha256:'x'}]});
    core('reply','d-4','A notice',{kind:'notice'});core('reply','d-5','Working on it',{kind:'progress'});
    core('reply','d-6','  ',{kind:'answer'});
    const pages=server(c.events),asked=[],copied=[];let fails,held;
    const born=boot({portableDeliveryText:label,files:(box,item)=>shown.push([box.dataset.event,[...item.files].map(one=>one.name)]),
      copyButton:read=>{const node=new (log(born).constructor)('button');node.textContent='Copy';node.addEventListener('click',async()=>{try{copied.push(await read());}catch(error){copied.push(error.message);}});return node;},
      listen:{allowed:()=>true,state:()=>'listen',start:source=>{started.push({...source});}},
      streamPages:route=>{
        const one=/^gateway\/v1\/stream\/(\d+)\/text$/.exec(route);if(!one)return pages(route);
        asked.push(route);if(held)return new Promise((resolve,reject)=>held.push({resolve,reject}));if(fails)throw Object.assign(Error('Synthetic'),{status:fails});
        return {schema:'daimon.gateway-stream/v1',seq:Number(one[1]),text:whole};
      }});
    born.setSessions(born.getSessions().concat({...born.getSessions()[0],id:topicId,title:'Lab',destination:null,latest_reply:null,view_available:true}));
    await born.control.refresh('binding');await settle();born.byText('Lab').click();await settle();
    const boxes=()=>log(born).children,listens=box=>{const found=[];const visit=node=>{if(node.className?.includes?.('session-message-listen'))found.push(node);node.children.forEach(visit);};visit(box);return found;};
    assert.deepEqual(boxes().map(box=>[box.children[1].textContent.slice(0,5),!!box.children[1].hidden,listens(box).length]),
      [['',true,0],['Short',false,1],['yyyyy',false,1],['',true,0],['A not',false,0],['Worki',false,1]]);
    assert.deepEqual(shown,[['stream:1',['plan ñ.pdf']],['stream:4',['plan ñ.pdf']]],'A message with only a file is there, and a file without its digest is not');
    const digest=text=>require('node:crypto').createHash('sha256').update(text).digest('hex'),box=boxes()[2];
    await listens(boxes()[1])[0].click();await settle();
    assert.deepEqual(started.at(-1),{id:'stream:2',revision:digest('Short answer'),kind:'session_message',label:'Lab'});assert.equal(asked.length,0);
    const more=box.children.find(node=>node.textContent==='Continue reading'),note=box.children.find(node=>node.textContent==='This answer is cut here.');
    for(const [status,says] of [[410,'The rest cannot be read here yet.'],[503,'The rest could not be read. Try again.']]){
      fails=status;await more.click();await settle();
      assert.deepEqual([note.textContent,!!more.hidden,more.disabled],['This answer is cut here. '+says,false,false]);
    }
    await listens(box)[0].click();await settle();assert.equal(started.length,1,'What cannot be read whole is not heard in part');
    fails=undefined;await listens(box)[0].click();await settle();
    assert.deepEqual([started.at(-1).id,started.at(-1).revision],['stream:'+cut,digest(whole)],'The whole text is heard');
    const copies=at=>{const found=[];const visit=node=>{if(node.textContent==='Copy'&&!node.children.length)found.push(node);node.children.forEach(visit);};visit(boxes()[at]);return found;};
    assert.deepEqual(boxes().map((_,at)=>copies(at).length),[0,1,1,0,1,1],'What has a text is copied');
    await copies(2)[0].click();await copies(1)[0].click();
    assert.deepEqual([copied,box.children[1].textContent===whole],[[whole,'Short answer'],false],'Copied whole before it is shown whole');
    await more.click();await settle();
    assert.deepEqual([box.children[1].textContent===whole,note.hidden,more.hidden],[true,true,true]);
    assert.equal(asked.length,4,'It is read once');
    c.add(topicId,'reply','core_deliveries','d-7','Later',{kind:'answer'});await born.control.refresh('binding');await settle();
    assert.equal(boxes()[2].children[1].textContent,whole,'And stays whole when more arrives');
    assert(!born.reads.some(route=>route.startsWith('interaction/sessions/'+topicId)));
    // A read that a view began says nothing to the one that replaced it, however it ends.
    const again=async binding=>{await born.control.refresh(binding);await settle();born.byText('Lab').click();await settle();};
    const reading=at=>boxes()[at].children.find(node=>node.textContent==='Continue reading');
    const refusal=status=>Object.assign(Error('Synthetic'),{status}),answer={schema:'daimon.gateway-stream/v1',seq:cut,text:whole};
    let view=0;
    for(const press of [()=>reading(2),()=>listens(boxes()[2])[0]])for(const end of [one=>one.reject(refusal(403)),one=>one.reject(refusal(401)),one=>one.resolve(answer)]){
      await again('view-'+view++);held=[];const from=started.length;
      const pressed=press().click();await settle();assert.equal(held.length,1);
      await again('view-'+view++);const kept=boxes().length;end(held[0]);await pressed;await settle();
      assert.deepEqual([born.control.active,boxes().length,started.length,!!reading(2).hidden],[true,kept,from,false]);assert(kept>0);
    }
    // In the same view the refusal stands.
    held=[];const refused=reading(2).click();await settle();held[0].reject(refusal(403));await refused;await settle();
    assert.equal(born.control.active,false);
  }
  // A message with files that waits has one state, and it goes with the wait.
  {
    const c=journal(),topicId='6'.repeat(24),core=(kind,key,text,doc)=>c.add(topicId,kind,'core_originals',key,text,doc);
    core('original','o-1','With a file',{role:'human',input_id:'o-1',files:[{name:'a',bytes:1,sha256:'a'.repeat(64)}]});
    core('status','o-1:queued',null,{input_id:'o-1',phase:'queued'});
    const born=boot({portableDeliveryText:label,streamPages:server(c.events),files:box=>{const node=new (box.constructor)('div');node.className='artifact-files';box.append(node);}});
    born.setSessions(born.getSessions().concat({...born.getSessions()[0],id:topicId,title:'Lab',destination:null,latest_reply:null,view_available:true}));
    await born.control.refresh('binding');await settle();born.byText('Lab').click();await settle();
    const states=()=>log(born).children[0].children.filter(node=>node.className==='reply-status').map(node=>node.textContent);
    assert.deepEqual(states(),[label('queued')]);
    core('status','o-1:x',null,{input_id:'o-1',phase:'queued',native_accepted:false});await born.control.refresh('binding');await settle();assert.equal(states().length,1);
    core('status','o-1:answered',null,{input_id:'o-1',phase:'answered',published:true});await born.control.refresh('binding');await settle();
    assert.deepEqual(states(),[]);
  }

  // What a peer wrote over Matrix is the peer's, never the person's: a mail,
  // for which nothing waits here, and a Tribu request, with what came of it.
  {
    const c=journal(),topicId='7'.repeat(24),core=(kind,key,text,doc)=>c.add(topicId,kind,'core_originals',key,text,doc);
    core('original','matrix:m-1','The tide is at nine.',{channel:'matrix',role:'peer',author:'dm:being:v1:'+'k'.repeat(43),message_id:'m-1',engine:'new'});
    core('original','o-2','I am the person',{channel:'telegram:1:1',role:'human',input_id:'o-2',engine:'new'});
    core('original','o-1','And mine?',{channel:'matrix',role:'peer',author:'tribe-member',input_id:'o-1',engine:'new'});
    core('status','o-1:queued',null,{input_id:'o-1',phase:'queued'});
    const born=boot({portableDeliveryText:label,streamPages:server(c.events)});
    born.setSessions(born.getSessions().concat({...born.getSessions()[0],id:topicId,title:'Lab',destination:null,latest_reply:null,view_available:true}));
    await born.control.refresh('binding');await settle();born.byText('Lab').click();await settle();
    const boxes=()=>log(born).children.map(box=>[box.children[0].textContent,/human-message/.test(box.className),box.dataset.receipt,box.dataset.pending,box.children[1].textContent]);
    assert.deepEqual(boxes().map(box=>[box[0],box[1],box[4]]),[['A peer · kkkkkkkk',false,'The tide is at nine.'],['Input · Telegram',true,'I am the person'],['A member of the tribe',false,'And mine?']]);
    assert.deepEqual(boxes()[0].slice(2,4),[undefined,undefined],'Nothing is told to wait for a mail');
    assert.deepEqual(IntegratorStream.thread(c.events.filter(event=>event.kind==='original')).map(item=>item.matrix_event).sort(),['m-1',undefined,undefined],'The id by which Gateway presents it goes with it');
    assert(boxes()[2][2]||boxes()[2][3],'A request waits for its answer');
    const coverage='<daimon-result>{"requests":[],"covered":[]}</daimon-result>';
    c.add(topicId,'reply','core_deliveries','matrix:'+'a'.repeat(64),'Mensaje a mis otros cuerpos\n\nThe tide\n'+coverage,{kind:'notice',sent:'matrix',engine:'new'});await born.control.refresh('binding');await settle();
    const sent=log(born).children.find(box=>box.children[1].textContent.includes(coverage)),tribe=()=>boxes().find(box=>box[0]==='A member of the tribe');
    assert.deepEqual([sent.children[0].textContent,sent.dataset.sessionAnswer],['Matrix',undefined],'What it sent over Matrix is no answer, and to whom is said by its words');
    assert(sent.children[1].textContent.endsWith(coverage),'Its words are shown exactly');
    const long='tide'.repeat(1200)+'\n'+coverage,page={schema:'daimon.gateway-stream/v1',seq:1,text:long};
    for(const [mark,want] of [[true,long],[undefined,long.slice(0,long.lastIndexOf('\n'))]])assert.equal(await IntegratorStream.whole(async()=>page,{seq:1,role:'assistant',sent:mark}),want);
    assert(tribe()&&tribe()[2]!=='done','and answers nobody');
    core('status','o-1:answered',null,{input_id:'o-1',phase:'answered',published:true});await born.control.refresh('binding');await settle();
    assert.deepEqual(tribe().slice(2,4),['done',undefined]);
  }

  // The integrating conversation keeps its own timeline: it is told the latest
  // messages that the new core wrote there, and nothing of the old engine.
  {
    const c=journal(),told=[];
    const core=(topic,kind,source,key,text,doc)=>c.add(topic,kind,source,key,text,doc);
    c.original('entry','old','To the old engine',{update:3});c.reply('entry',5,'From the old engine');
    core('entry','original','core_originals','o-1','Question in Telegram',{channel:'telegram:1:1',role:'human',input_id:'o-1',update_id:4});
    core('b','reply','core_deliveries','d-9','Of another topic',{delivery:'d-9',kind:'answer',local_turn:'t-9'});
    const seen=()=>[...told.at(-1)].map(item=>[item.role,item.text,item.input_id,item.receipt]);
    const view=boot({streamPages:server(c.events),onEntry:items=>told.push(items)});
    await view.control.refresh('binding');await settle();
    assert.deepEqual(seen(),[['user','Question in Telegram','telegram:4','received']]);
    core('entry','reply','core_deliveries','d-1','Answer in Telegram',{conversation:'1:1',delivery:'d-1',kind:'answer',local_turn:'t-1'});
    core('entry','status','core_originals','o-1:answered:t-1',null,{input_id:'o-1',phase:'answered',local_turn:'t-1',published:true});
    await view.control.refresh('binding');await settle();
    assert.deepEqual(seen(),[['user','Question in Telegram','telegram:4','done'],['assistant','Answer in Telegram',undefined,undefined]]);
    assert.equal(told.at(-1).at(-1).native_item,'newcore:1:1:d-1','As Gateway names it when it presents it');
    const before=told.length;core('b','reply','core_deliveries','d-10','More of another topic',{delivery:'d-10',kind:'answer',local_turn:'t-10'});
    await view.control.refresh('binding');await settle();assert.equal(told.length,before,'Another topic tells it nothing');
    for(let n=0;n<250;n++)core('entry','reply','core_deliveries',`m-${n}`,`Said ${n}`,{delivery:`m-${n}`,kind:'answer',local_turn:`u-${n}`});
    await view.control.refresh('binding');await settle();
    assert.deepEqual([told.at(-1).length,told.at(-1)[0].text,told.at(-1).at(-1).text],[240,'Said 10','Said 249']);
    // What still waits keeps its place: it hides nothing newer.
    for(let n=0;n<240;n++)core('entry','original','core_originals',`w-${n}`,`Waits ${n}`,{role:'human',input_id:`w-${n}`,update_id:100+n}),
      core('entry','status','core_originals',`w-${n}:queued`,null,{input_id:`w-${n}`,phase:'queued'});
    core('entry','reply','core_deliveries','notice','Newer notice',{delivery:'notice',kind:'notice'});
    await view.control.refresh('binding');await settle();
    assert.equal(told.at(-1).at(-1).text,'Newer notice');assert([...told.at(-1)].every((item,at,all)=>!at||item.seq>all[at-1].seq));
    // The whole list without that conversation, then without the grant.
    const listed=view.getSessions();view.setSessions(listed.filter(row=>!row.is_entry));await view.control.refresh('binding');await settle();assert.equal(told.at(-1).length,0);
    view.setSessions(listed);await view.control.refresh('binding');await settle();assert.equal(told.at(-1).length,240);
    view.deny();await view.control.refresh('binding');await settle();assert.equal(told.at(-1).length,0,'Without the grant nothing stays');
  }
  // The general of a being that is only in the app, through what the page is given
  // (onEntry): what Gateway shows there for the new core, with no thread of the
  // general to carry it, and how far a voice message went, whose card is Gateway's.
  for(const native of [false,true]){
    const c=journal(),told=[],core=(kind,source,key,text,doc)=>c.add('entry',kind,source,key,text,doc);
    const status=(key,doc)=>core('status','core_originals',key,null,doc),turn=(id,is)=>core('status','core_turns',`${id}:${is}`,null,{local_turn:id,status:is});
    // As new_core_answer_show leaves it: on the general's thread, whose card is Gateway's, or as a notice in the stream.
    const says=(id,text,files)=>native?c.reply('entry',id,text,`newcore:1:1:${id}`)
      :c.add('entry','reply','audit_log',id,text,{kind:'original_notice',notice:true,origin:{chat_id:1,thread_id:1,message_id:null},...(files?{files}:{})});
    const view=boot({streamPages:server(c.events),onEntry:items=>told.push(items)}),name=native?'with a thread':'with no thread';
    const shown=async()=>{await view.control.refresh('binding');await settle();return [...told.at(-1)].map(item=>[item.role,item.text||item.files?.[0].name,item.receipt]);};
    const asked=(id,text)=>core('original','core_originals',`o-${id}`,text,{channel:'conversation',role:'human',input_id:`o-${id}`,event_id:id});
    asked('in-1','Hello');status('o-in-1:accepted',{input_id:'o-in-1',event_id:'in-1',phase:'accepted',local_turn:'t-1'});turn('t-1','running');
    assert.deepEqual(await shown(),[['user','Hello','working']],name);
    turn('t-1','completed');says(51,'Good morning');status('o-in-1:answered',{input_id:'o-in-1',event_id:'in-1',phase:'answered',local_turn:'t-1',published:true});
    const answer=native?[]:[['assistant','Good morning',undefined]];
    assert.deepEqual(await shown(),[['user','Hello','done'],...answer],`${name}: the answer is there when it is told as answered`);
    // A file, whose name is its text, and a failure that is said.
    says(52,'plan.pdf',[{name:'plan.pdf',media_type:'application/pdf',bytes:7,sha256:'a'.repeat(64)}]);
    asked('in-2','And this?');turn('t-2','failed');status('o-in-2:accepted',{input_id:'o-in-2',event_id:'in-2',phase:'accepted',local_turn:'t-2'});says(53,'It could not be answered.');
    const second=[['user','And this?','failed'],...(native?[]:[['assistant','It could not be answered.',undefined]])],file=native?[]:[['assistant','plan.pdf',undefined]];
    assert.deepEqual(await shown(),[['user','Hello','done'],...answer,...file,...second],`${name}: a file and a failure`);
    if(!native){
      const [item]=told.at(-1).filter(item=>item.files);
      assert.deepEqual([item.text,item.files.length,item.seq],['',1,c.events.find(event=>event.key===52).seq],'It opens from its own event');
      assert.equal(told.at(-1).find(item=>item.text==='Good morning').spoken,true,'It can be heard');
    }
    // By voice: Gateway has the message, and the new core only says what becomes of it.
    const before=(await shown()).length,voice=()=>[...told.at(-1)].filter(item=>item.input_id==='v-1').map(item=>[item.text,item.receipt]);
    core('original','conversation_inputs','v-1','',{channel:'conversation',role:'human',input_id:'v-1',phase:'preparing',voice:true});
    core('status','conversation_inputs','v-1:retained','Spoken',{input_id:'v-1',phase:'retained'});core('status','conversation_inputs','v-1:journaled',null,{input_id:'v-1',phase:'journaled'});
    assert.equal((await shown()).length,before,'Until the new core has it, its card says how it is');
    const spoken=(key,doc)=>status(`o-v:${key}`,{input_id:'o-v',event_id:'v-1',local_turn:'t-3',...doc});
    spoken('queued',{phase:'queued'});await shown();assert.deepEqual(voice(),[['Spoken','received']],name);
    turn('t-3','running');spoken('accepted',{phase:'accepted'});await shown();assert.deepEqual(voice(),[['Spoken','working']],name);
    turn('t-3','completed');says(54,'I heard you');spoken('answered',{phase:'answered',published:true});await shown();
    assert.deepEqual(voice(),[['Spoken','done']],name);
    // What was typed for the older engine has its card there, and nothing more.
    core('original','conversation_inputs','in-9','To the older engine',{channel:'conversation',role:'human',input_id:'in-9'});
    const all=await shown();assert(!all.some(row=>row[1]==='To the older engine'));
    assert.equal(new Set(told.at(-1).map(item=>item.id)).size,all.length);assert.equal(all.filter(row=>row[1]==='I heard you').length,native?0:1);
  }
  // One of more than the stream keeps says that it is cut, and is read whole.
  {
    const j=journal();j.add('entry','reply','audit_log','1','x'.repeat(4000),{kind:'original_notice',notice:true});
    assert.equal(IntegratorStream.thread(j.events)[0].cut,true);
  }
  // 3. Switch latency with the live history size: about 50,000 events, 5,000
  // of them in the selected topic, read through the stream pages.
  const big=journal();
  for(let n=0;big.events.length<50000;n++){
    // The busiest topic holds a tenth; the rest is the integrating
    // conversation, another selectable topic and eight more topics.
    const topic=n%10===0?'b':n%10===1?'a':n%10<5?'entry':'t'+(n%10),turn=1000+n;
    big.original(topic,'in-'+n,`Question ${n} `+'with some words '.repeat(6),{update:n});
    big.instruction(topic,'in-'+n,'accepted',turn);
    big.reply(topic,turn,`Answer ${n}\n\n`+'A paragraph of reply text. '.repeat(12));
    big.turn(topic,turn,'completed');
  }
  const total=big.events.length,inTopic=big.events.filter(event=>event.topic==='b').length;
  const live=boot({portableDeliveryText:label,streamPages:server(big.events)});
  await live.control.refresh('binding');await settle(4000);
  const readsBefore=live.reads.length;
  assert.deepEqual(live.reads.filter(route=>route.includes('v1/stream')).map(route=>route.replace(/(topic=).*/,'$1')),
    ['gateway/v1/stream?before=0','gateway/v1/stream?before=49745&topic='],'Opening reads the newest page and what the timeline draws, never the history');
  const switches=[];
  for(const title of ['Busy work','Earlier work','Busy work','Earlier work','Busy work']){
    live.byLabel('Back to the conversation')?.click();
    const start=performance.now();
    live.byText(title).click();
    switches.push(performance.now()-start);
    assert(log(live).children.length>0);await settle();
    assert.equal(log(live).children.length,60);
  }
  assert.equal(live.reads.length,readsBefore+2,'Each topic reads once what is missing of it, and nothing when it is opened again');
  const filter=[];
  for(let n=0;n<5;n++){const start=performance.now();topicThread(big.events.filter(event=>event.topic==='b'));filter.push(performance.now()-start);}
  assert.equal(rendered(live).at(-1)[1].split('\n')[0],`Answer ${Math.floor((total/4-1)/10)*10}`);
  assert.equal(log(live).children.length,60,'A bounded window of the latest messages is in the DOM');
  console.log(JSON.stringify({events:total,selected_topic_events:inTopic,switch_ms:switches.map(ms=>+ms.toFixed(2)),
    uncached_filter_ms:filter.map(ms=>+ms.toFixed(2))}));
  assert(Math.max(...switches)<100,`Topic switch rendered in ${Math.max(...switches)} ms`);
  // Only what is seen is read: the newest page, what the timeline draws, a quiet
  // topic when it is opened, and more of it as the person scrolls up.
  {
    const j=journal(),streams=v=>v.reads.filter(route=>route.includes('v1/stream?before=')).map(route=>route.replace('gateway/v1/stream?before=',''));
    for(let n=0;n<700;n++)j.reply('b',9000+n,`Old ${n}`);
    for(let n=0;n<300;n++)j.add('entry','reply','core_deliveries',`w-${n}`,`Said ${n}`,{delivery:`w-${n}`,kind:'answer',local_turn:`w-${n}`});
    for(let n=0;n<20000;n++)j.reply('a',20000+n,`Busy ${n}`);
    const serve=server(j.events),told=[];let fail,plan;
    const v=boot({portableDeliveryText:label,onEntry:items=>told.push(items),onRead:()=>plan?.settled(),
      streamPages:route=>{if(fail&&route.includes('topic='))throw fail;return serve(route);}});
    plan=v.live.rereader({read:()=>v.control.refresh('binding'),standing:()=>v.control.standing(),hidden:()=>false});
    await v.control.refresh('binding');await settle();
    assert.equal(told.at(-1).length,240,'What the general draws is read, however far back it is');
    assert.equal(streams(v).length,2,'Opening reads the newest page and the general, not the history');
    const [b]=j.events.filter(event=>event.topic==='b').slice(-1);
    fail=Object.assign(Error('Gateway busy'),{status:503});
    v.byText('Busy work').click();await settle();
    assert.equal(rendered(v).length,0);assert.equal(v.control.standing().failed,true,'A topic that could not be read is read again');
    fail=undefined;v.advance(1000);await settle();
    assert.equal(v.control.standing().failed,false);assert.equal(v.control.standing().reading,false);
    assert.equal(rendered(v).length,60);assert.equal(rendered(v).at(-1)[1],'Old 699','A quiet topic shows its latest messages');
    const opened=streams(v).length;assert(b.seq<j.events.length-20000&&opened===4,'one lost read and one that came: '+streams(v));
    v.advance(60000);await v.control.refresh('binding');await settle();
    assert.equal(streams(v).length,opened,'Nothing more is read while nobody scrolls');
    // Up to the first message: from memory, then a page of this topic at a time.
    const messages=log(v);
    for(let n=0;n<60&&rendered(v)[0][1]!=='Old 0';n++){messages.scrollTop=0;messages.events.wheel({deltaY:-40,deltaX:0});await settle();}
    assert.equal(rendered(v)[0][1],'Old 0','The first message is reached');
    const more=streams(v).slice(opened);
    assert(more.length===2&&more.every(route=>route.includes('topic=')),'Only this topic is read: '+more);
    // A server that does not know the filter is not taken for an answer.
    const old=IntegratorStream.create({api:async route=>serve(route.replace(/&topic=.*/,''))});
    await old.initial();assert.equal(await old.more('b'),false);
    assert.equal(old.failureIn('b').status,501);assert.equal(old.events('b').length,0);
    j.reply('b',99999,'Newest of the stream');
    const w=boot({portableDeliveryText:label,streamPages:route=>serve(route.replace(/&topic=.*/,''))});
    await w.control.refresh('binding');await settle();
    for(const time of ['first','again']){
      const from=w.reads.length;w.byText('Busy work').click();await settle();
      assert(w.reads.slice(from).some(route=>route.startsWith('interaction/sessions/')),'Its history is read instead: '+time);
      assert.equal(w.reads.slice(from).filter(route=>route.includes('topic=')).length,time==='first'?1:0);
      assert.equal(rendered(w).filter(row=>row[1]==='Newest of the stream').length,0,'One source at a time');
      assert.equal(w.control.standing().failed,false);w.byLabel('Back to the conversation').click();
    }
  }
  // A notice reads what is new of the stream alone, whatever else is being read.
  {
    const j=journal();for(const topic of ['a','b'])for(let n=0;n<3;n++)j.reply(topic,100*(topic==='a'?1:2)+n,`${topic} ${n}`);
    const serve=server(j.events),held=[];let hold=false;
    const v=boot({portableDeliveryText:label,streamPages:route=>hold&&route.includes('after=')?new Promise(done=>held.push(()=>done(serve(route)))):serve(route)});
    v.control.follow();assert.equal(v.reads.length,0,'Nothing to follow before the first page');
    await v.control.refresh('binding');await settle();v.byText('Busy work').click();await settle();
    const texts=()=>rendered(v).map(row=>row[1]),mark=v.reads.length,since=()=>v.reads.slice(mark);
    j.reply('b',300,'b new');v.control.follow();await settle();
    assert.equal(texts().at(-1),'b new');assert.equal(since().length,1);assert(since()[0].includes('stream?after='),'Neither the list nor anything else is read');
    // Many notices: one read under way, and one more for all that came meanwhile.
    hold=true;j.reply('b',301,'b during 1');for(let n=0;n<20;n++)v.control.follow();await settle();assert.equal(held.length,1);
    j.reply('b',302,'b during 2');for(let n=0;n<20;n++)v.control.follow();await settle();assert.equal(held.length,1);
    held[0]();await settle();assert.equal(held.length,2);held[1]();await settle();assert.equal(held.length,2,'And no more');
    // Another conversation is opened while one is read, and the round comes too.
    j.reply('b',303,'b late');j.reply('a',304,'a late');v.control.follow();await settle();assert.equal(held.length,3);
    v.byText('Earlier work').click();const round=v.control.refresh('binding');await settle();
    assert.deepEqual(texts(),['a 0','a 1','a 2']);hold=false;held[2]();await round;await settle();
    assert.deepEqual(texts(),['a 0','a 1','a 2','a late'],'What came late is drawn only where it was said');
    v.byText('Busy work').click();await settle();
    assert.deepEqual(texts(),['b 0','b 1','b 2','b new','b during 1','b during 2','b late'],'Nothing twice, lost or out of order');
    // A read that ends after a reset draws nothing.
    hold=true;j.reply('b',305,'b after');v.control.follow();await settle();v.control.reset();held[3]();await settle();
    assert.equal(v.control.standing().reading,false);assert.equal(v.reads.at(-1).includes('after='),true);
  }
  // A notice that comes while the first page is read: what it lacks is read next.
  for(const end of ['read','reset','failed']){
    const j=journal();j.reply('b',1,'b first');const serve=server(j.events);let release;
    const v=boot({portableDeliveryText:label,streamPages:route=>{
      if(!route.includes('before=0')||release)return serve(route);
      const page=serve(route);return new Promise((done,lose)=>{release=()=>end==='failed'?lose(Object.assign(Error('Gateway busy'),{status:503})):done(page);});}});
    await v.control.refresh('binding');await settle();v.byText('Busy work').click();await settle();
    j.reply('b',2,'b meanwhile');for(let n=0;n<5;n++)v.control.follow();await v.control.refresh('binding');
    if(end==='reset')v.control.reset();
    release();await settle();const followed=v.reads.filter(route=>route.includes('after=')).length;
    assert.equal(followed,end==='read'?1:0,end);
    if(end==='read')assert.deepEqual(rendered(v).map(row=>row[1]),['b first','b meanwhile']);
    assert.equal(v.control.standing().reading,false);
  }
  // A notice that comes while what still waits is asked again is not lost.
  {
    const j=journal();j.original('b','w','Waiting');j.instruction('b','w','queued');j.events.at(-1).at=new Date().toISOString();
    const serve=server(j.events);let release,after=0;const real=Date.now;
    const stream=IntegratorStream.create({visible:()=>true,api:route=>{if(route.includes('after='))after++;
      return route.includes('instructions=')&&!release?new Promise(done=>{release=()=>done(serve(route));}):Promise.resolve(serve(route));}});
    await stream.initial();Date.now=()=>real()+31000;
    try{const flight=stream.follow();await settle();assert(release,'What waits is asked again');j.reply('b',900,'Said meanwhile');stream.follow();release();await flight;}finally{Date.now=real;}
    assert.equal(after,2);assert.equal(stream.events('b').at(-1).text,'Said meanwhile');
  }
  // Pages of the general that hold only statuses of the new core are not the end
  // of what it said: its messages and receipts are further back.
  for(const pairs of [127,128,300]){
    const j=journal(),told=[],core=(kind,source,key,text,doc)=>j.add('entry',kind,source,key,text,doc);
    for(let n=0;n<238;n++)core('reply','core_deliveries',`p-${n}`,`Said ${n}`,{delivery:`p-${n}`,kind:'answer',local_turn:`p-${n}`});
    core('original','core_originals','o-1','Question in Telegram',{channel:'telegram:1:1',role:'human',input_id:'o-1',update_id:4});
    core('reply','core_deliveries','d-1','Answer in Telegram',{delivery:'d-1',kind:'answer',local_turn:'t-1'});
    core('status','core_originals','o-1:answered:t-1',null,{input_id:'o-1',phase:'answered',local_turn:'t-1',published:true});
    for(let n=0;n<pairs;n++)for(const status of ['running','completed'])core('status','core_turns',`c-${n}:${status}`,null,{local_turn:`c-${n}`,status});
    for(let n=0;n<300;n++)j.reply('a',20000+n,`Busy ${n}`);
    const v=boot({streamPages:server(j.events),onEntry:items=>told.push(items)});
    await v.control.refresh('binding');await settle();
    assert.equal(told.at(-1).length,240,`${pairs} turns without a message hide nothing`);
    assert.deepEqual([...told.at(-1)].slice(-2).map(item=>[item.text,item.receipt]),[['Question in Telegram','done'],['Answer in Telegram',undefined]]);
  }
  // Reading back while scrolling: a read that fails, a server that ignores the
  // filter, and leaving meanwhile.
  {
    const j=journal();
    for(let n=0;n<700;n++)j.reply('b',9000+n,`Old ${n}`);
    for(let n=0;n<500;n++)j.reply('a',20000+n,`Busy ${n}`);
    const serve=server(j.events),topicReads=v=>v.reads.filter(route=>route.includes('topic=b'));
    const scrollUp=async v=>{log(v).scrollTop=0;log(v).events.wheel({deltaY:-40,deltaX:0});await settle();};
    const start=async pages=>{let plan;
      const v=boot({portableDeliveryText:label,onRead:()=>plan?.settled(),streamPages:pages});
      plan=v.live.rereader({read:()=>v.control.refresh('binding'),standing:()=>v.control.standing(),hidden:()=>false});
      await v.control.refresh('binding');await settle();v.byText('Busy work').click();await settle();return v;};
    let fail=false,failed=0;
    const flaky=route=>{if(fail&&route.includes('topic=b')){failed++;throw Object.assign(Error('Gateway busy'),{status:503});}return serve(route);};
    const lose=async v=>{fail=true;failed=0;for(let n=0;n<20&&!failed;n++)await scrollUp(v);assert.equal(failed,1);};
    const v=await start(flaky);await lose(v);
    const top=rendered(v)[0][1];assert.equal(v.control.standing().failed,true);
    v.advance(1000);await settle();assert.equal(failed,2,'The same page is asked again');assert.equal(rendered(v)[0][1],top);
    fail=false;v.advance(2000);await settle();
    assert.equal(v.control.standing().failed,false);
    assert.equal(rendered(v)[0][1],'Old '+(Number(top.slice(4))-40),'The page that was lost is shown without another gesture');
    const quiet=v.reads.length;v.advance(60000);await settle();assert.equal(v.reads.length,quiet,'And nothing more is read');
    // Whoever leaves no longer waits for it; it is read again when asked for.
    const u=await start(flaky);await lose(u);
    u.byLabel('Back to the conversation').click();await settle();assert.equal(u.control.standing().failed,false);
    u.byText('Busy work').click();await settle();assert.equal(u.control.standing().failed,false);
    let reads=topicReads(u).length;fail=false;u.advance(60000);await settle();assert.equal(topicReads(u).length,reads);
    for(let n=0;n<60&&rendered(u)[0][1]!=='Old 0';n++)await scrollUp(u);
    assert.equal(rendered(u)[0][1],'Old 0');
    // The newest page was enough to open it: the filter is found ignored later.
    const k=journal();
    for(let n=0;n<700;n++)k.reply('b',9000+n,`Old ${n}`);
    const only=server(k.events),ignoring=route=>only(route.replace(/&topic=.*/,''));
    const histories=v=>v.reads.filter(route=>route.startsWith('interaction/sessions/')).length;
    const w=await start(ignoring);assert.equal(histories(w),0);
    for(let n=0;n<12&&!histories(w);n++)await scrollUp(w);
    assert.equal(histories(w),1,'Its history is read instead');assert.equal(topicReads(w).length,1);
    assert.equal(rendered(w).filter(row=>row[1].startsWith('Old ')).length,0,'One source at a time');
    // Left while that read is pending: nothing is read for a view that is gone.
    let release;
    const x=await start(route=>route.includes('topic=b')?new Promise(done=>{release=()=>done(ignoring(route));}):only(route));
    for(let n=0;n<12&&!release;n++)await scrollUp(x);
    x.byLabel('Back to the conversation').click();release();await settle();
    assert.equal(histories(x),0);assert.equal(x.timeline.hidden,false);
    x.byText('Busy work').click();await settle();assert.equal(histories(x),1,'Opened again, its history is read');
    // A read from before a reset neither holds nor repaints what is read since.
    const held=[];let hold=true;
    const y=await start(route=>hold&&route.includes('topic=b')?new Promise(done=>held.push(()=>done(serve(route)))):serve(route));
    assert.equal(held.length,1);y.control.reset();hold=false;
    await y.control.refresh('binding');await settle();y.byText('Busy work').click();await settle();
    assert.equal(rendered(y).length,60,'The topic is read again after a reset');
    const drawn=JSON.stringify(rendered(y));held[0]();await settle();
    assert.equal(JSON.stringify(rendered(y)),drawn);assert.equal(y.control.standing().reading,false);
  }
  // A topic shows the request another topic sent it (an encargo), once, and
  // the requesting topic shows the request it sent.
  {
    const j=journal();
    const text='Handoff from #Harmonic Flow\n\nSlice the v4 siren.';
    j.add('b','status','topic_publications','901',text,{publication:901,kind:'portable_handoff_input',source:'req',local_turn:77,console:false});
    j.add('b','status','topic_publications','902',text,{publication:902,kind:'portable_report_request',source:'res',local_turn:77,console:false});
    j.add('a','status','topic_publications','903','→ Request to #Impresión 3D · queued\n\nSlice the v4 siren.',{publication:903,kind:'handoff_request',source:'req',local_turn:76,console:false});
    const received=topicThread(j.events.filter(event=>event.topic==='b'));
    assert.deepEqual(received.map(item=>[item.role,item.handoff,item.text]),
      [['assistant',true,'Request from #Harmonic Flow: Slice the v4 siren.']]);
    const sent=topicThread(j.events.filter(event=>event.topic==='a'));
    assert.deepEqual(sent.map(item=>item.text),['→ Request to #Impresión 3D · queued\n\nSlice the v4 siren.']);
    const previous=Object.getOwnPropertyDescriptor(globalThis,'navigator');
    Object.defineProperty(globalThis,'navigator',{value:{language:'es-AR'},configurable:true});
    try{assert.equal(IntegratorStream.encargo('portable_handoff_input',text),'Encargo de #Harmonic Flow: Slice the v4 siren.');}
    finally{if(previous)Object.defineProperty(globalThis,'navigator',previous);else delete globalThis.navigator;}
  }
  // A message refused and then cut: the refusal is a status, told by the
  // message's own card, and the cut notice is read in the conversation, once.
  {
    const j=journal();
    j.add('b','status','topic_publications','911','Refused',{publication:911,kind:'turn_failure_notice',source:'original:m',local_turn:78,console:false});
    assert.deepEqual(topicThread(j.events),[]);
    j.add('b','reply','topic_publications','912','Cut',{publication:912,kind:'uncertain_original_notice',source:'m',local_turn:79,console:false});
    assert.deepEqual(topicThread(j.events).map(item=>[item.role,item.text]),[['assistant','Cut']]);
  }
  // The stream records each phase of an instruction once, so its history can
  // end in a past one. The instruction says where it stands: a fresh page and
  // an open one follow it, and agree at every step.
  {
    const j=journal(),told={},reads=[],clock=Date.now;let now=clock(),visible=true;Date.now=()=>now;
    const status=thread=>Object.fromEntries(thread.filter(item=>item.role==='user').map(item=>[item.text,[item.pending,item.portable_phase,item.receipt]]));
    const open=IntegratorStream.create({api:async route=>JSON.parse(JSON.stringify(server(j.events,reads,told)(route))),visible:()=>visible});
    const received=[false,undefined,'received'],queued=[true,'queued','received'],held=[true,'retained_unsent','held'],
      withdrawn=[false,'cancelled',undefined];
    let drawn=0;open.subscribe(changed=>{if(changed.has('b'))drawn++;});
    const step=async(expected,why)=>{
      now+=30000;await open.follow();
      const page=status(open.thread('b'));
      assert.deepEqual(status(topicThread(j.events,told)),page,'A fresh page says the same: '+why);
      assert.deepEqual(page,expected,why);
    };
    const taken={status:'taken',local_turn:null};
    for(const name of ['one','two']){j.original('b',name,name,{channel:'conversation'});j.instruction('b',name,'queued');}
    await open.initial();
    for(const name of ['one','two']){j.instruction('b',name,'cancelled');told['i-'+name]=taken;}
    await step({one:received,two:received},'Sent to the new core, not withdrawn');
    j.add('b','reply','core_deliveries','100/100:7/d-1','Quota notice',{delivery:'d-1',engine:'new',kind:'notice',local_turn:null});
    j.add('b','reply','core_deliveries','100/100:7/d-2','An answer to something else',{delivery:'d-2',engine:'new',kind:'answer',local_turn:'t-9'});
    await step({one:received,two:received},'A notice or another answer completes neither');
    told['i-one']={status:'queued'};
    await step({one:queued,two:received},'Came back: it waits');
    drawn=0;await step({one:queued,two:received},'Still waiting');assert.equal(drawn,0,'Nothing new to draw');
    j.instruction('b','one','retained_unsent');told['i-one']={status:'retained_unsent'};
    await step({one:held,two:received},'Held during a rollout');
    j.add('b','reply','core_deliveries','100/100:7/d-3','Another notice',{delivery:'d-3',engine:'new',kind:'notice',local_turn:null});
    await step({one:held,two:received},'A notice while held answers nothing');
    told['i-one']=taken;
    await step({one:received,two:received},'Crossed again from held');
    told['i-one']={status:'retained_unsent'};
    await step({one:held,two:received},'Came back and held again');
    told['i-one']={status:'cancelled'};
    await step({one:withdrawn,two:received},'Withdrawn from held');
    // Only what can still change is asked again, alone, while the page is seen.
    reads.length=0;now+=30000;visible=false;await open.follow();
    assert.deepEqual(reads,['gateway/v1/stream?after='+open.last]);
    visible=true;await open.follow();await open.follow();
    assert.deepEqual(reads.filter(route=>route.includes('instructions')),['gateway/v1/stream?instructions=i-two']);
    told['i-two']={status:'accepted',local_turn:19};now+=30000;await open.follow();
    reads.length=0;now+=30000;await open.follow();
    assert(!reads.some(route=>route.includes('instructions')),'Everything is settled');
    // A running turn refuses a follow-up: it is queued again, without a turn
    // and without an event. What that turn answered was earlier work.
    for(const [name,before] of [['six','steering'],['seven','uncertain']]){
      j.original('b',name,name,{channel:'conversation'});j.instruction('b',name,'queued');
      j.turn('b',name==='six'?21:23,'running');j.instruction('b',name,'steering',name==='six'?21:23);
      j.add('b','status','interaction_instructions',`i-${name}:native_accepted`,null,{input_id:name,instruction:'i-'+name,phase:'steering',native_accepted:true,local_turn:name==='six'?21:23});
      if(before==='uncertain')j.instruction('b',name,'uncertain',23);
    }
    const rest={one:withdrawn,two:received},six=(a,b,c)=>step({...rest,six:a,seven:b},c);
    await six([true,'steering','working'],[true,'uncertain',undefined],'Sent into running turns');
    for(const turn of [21,23]){j.reply('b',turn,'Answer to earlier work '+turn);j.turn('b',turn,'completed');}
    for(const name of ['six','seven'])told['i-'+name]={status:'queued',local_turn:null};
    await six(queued,queued,'Refused: both wait, and nothing answered them');
    await six(queued,queued,'Still waiting');
    j.turn('b',22,'running');
    for(const name of ['six','seven']){j.instruction('b',name,'accepted',22);told['i-'+name]={status:'accepted',local_turn:22};}
    await six([true,'accepted','working'],[true,'accepted','working'],'Accepted by a later turn');
    j.reply('b',22,'Their own answer');j.turn('b',22,'completed');
    await six([false,undefined,'done'],[false,undefined,'done'],'Answered');
    rest.six=rest.seven=[false,undefined,'done'];
    // The live differences: past phases that the history still ends in.
    for(const [name,last,phase] of [['three','retained_unsent','queued'],['four','submitting','rejected'],['five','retained_unsent','accepted']]){
      j.original('b',name,name,{channel:'conversation'});j.instruction('b',name,last);told['i-'+name]={status:phase};
    }
    await step({...rest,three:queued,four:[false,'rejected',undefined],five:received},'Each as it stands');
    Date.now=clock;
    // Status and receipt of an original with an instruction depend only on its
    // map entry and on its own turn: whatever else the history gains, they stay.
    {
      const j=journal(),told={};let now=clock();Date.now=()=>now;
      const entries=[];
      for(const status of [...STATUSES,'a word of a later provider'])
        for(const local_turn of [null,'ended','failed','running'])entries.push({status,local_turn});
      const turns={ended:501,failed:502,running:503};
      for(const [name,turn] of Object.entries(turns)){j.turn('b',turn,'running');if(name!=='running')j.turn('b',turn,name==='ended'?'completed':'failed');}
      entries.forEach((entry,n)=>{
        j.original('b','e'+n,'e'+n,{channel:'conversation'});j.instruction('b','e'+n,'queued');j.instruction('b','e'+n,'submitting',400);
        told['i-e'+n]={...entry,local_turn:turns[entry.local_turn]??null};
      });
      const page=IntegratorStream.create({api:async route=>JSON.parse(JSON.stringify(server(j.events,[],told)(route)))});
      const all=thread=>Object.fromEntries(thread.filter(item=>/^e\d/.test(item.text)).map(item=>[item.text,[item.portable_phase,item.receipt,item.unconfirmed]]));
      await page.initial();while(await page.more('b'));
      const before=all(page.thread('b'));
      assert.equal(Object.keys(before).length,entries.length);
      const later=[
        ()=>j.reply('b',400,'Answer of the turn they left'),()=>j.turn('b',400,'failed'),
        ()=>j.reply('b',600,'Answer of another turn'),
        ()=>j.console('b',601,'Console answer',9001),
        ()=>j.add('b','reply','audit_log','n1','#Game: saved and retried.',{kind:'original_notice',notice:true,local_turn:null}),
        ()=>j.add('b','reply','core_deliveries','100/100:7/d-9','Core answer',{delivery:'d-9',engine:'new',kind:'answer',local_turn:'t-1'}),
        ()=>{j.original('b','other','Another message',{channel:'conversation'});j.instruction('b','other','accepted',602);j.reply('b',602,'Its answer');},
        ()=>j.instruction('b','e0','retained_unsent',400),
      ];
      for(const add of later){
        add();now+=30000;await page.follow();
        assert.deepEqual(all(page.thread('b')),before,'Open page: '+add);
        assert.deepEqual(all(topicThread(j.events,told)),before,'Fresh page: '+add);
      }
      const at=(status,turn)=>before['e'+entries.findIndex(e=>e.status===status&&e.local_turn===turn)];
      assert.deepEqual(at('retained_unsent',null),['retained_unsent','held',undefined],'Not carried: held');
      assert.deepEqual(at('carried',null),[undefined,'received',undefined],'Carried: received, not answered');
      for(const word of ['taken','carried'])for(const turn of [null,'failed'])assert.deepEqual(at(word,turn),[undefined,'received',undefined],word);
      assert.deepEqual(at('received','running'),['received','working',undefined],'The session works on it');
      assert.deepEqual(at('a word of a later provider',null),['unknown',undefined,undefined],'Not known is said, never guessed');
      // Its place may change, and its map entry changes what it says.
      const held='e'+entries.findIndex(e=>e.status==='retained_unsent'&&e.local_turn===null);
      assert.equal(page.thread('b').find(item=>item.text===held).pending,false,'Held where it was written');
      told['i-'+held]={status:'carried',local_turn:null};
      now+=30000;await page.follow();
      assert.deepEqual(all(page.thread('b')),{...before,[held]:[undefined,'received',undefined]},'Only the one whose entry changed');
      assert.deepEqual(all(topicThread(j.events,told)),all(page.thread('b')));
      Date.now=clock;
    }
    // An earlier page that was asked for first and arrives last does not undo
    // what a newer read said.
    for(const [word,said] of [['taken',received],['cancelled',withdrawn],['carried',received]]){
      const j=journal(),told={'i-old':{status:'retained_unsent'}};
      j.original('b','old','old',{channel:'conversation'});j.instruction('b','old','retained_unsent');
      for(let n=0;n<256;n++)j.turn('b',7000+n,'completed');
      let release,held;const wait=new Promise(yes=>{release=yes;}),entered=new Promise(yes=>{held=yes;});
      const late=IntegratorStream.create({api:async route=>{
        const page=JSON.parse(JSON.stringify(server(j.events,[],told)(route)));
        if(/before=[1-9]/.test(route)){held();await wait;}
        return page;
      }});
      await late.initial();const older=late.more('b');await entered;
      j.instruction('b','old',word);told['i-old']={status:word};await late.follow();
      release();await older;
      assert.deepEqual(status(late.thread('b')),{old:said},'The older page arrives last: '+word);
    }
    // Many waiting: one bounded read at a time, the longest unread first.
    const many=journal(),asked=[];
    for(let n=0;n<300;n++){many.original('b','m'+n,'m'+n);many.instruction('b','m'+n,'queued');}
    const wide=IntegratorStream.create({api:async route=>{if(route.includes('instructions'))asked.push(route.split('=')[1].split(','));return server(many.events)(route);}});
    await wide.initial();while(await wide.more('b'));now=clock();Date.now=()=>now;
    for(let n=0;n<3;n++){now+=30000;await wide.follow();}
    Date.now=clock;
    assert.deepEqual(asked.map(ids=>ids.length),[128,128,128]);assert.equal(new Set(asked.flat()).size,300);
  }
  {
    // The new core tells what a turn says while it runs: it follows the message
    // the turn works on, which still waits, and one sent since waits last.
    const j=journal(),core=(kind,source,k,text,doc)=>j.add('b',kind,'core_'+source,k,text,doc);
    const view=()=>IntegratorStream.thread(j.events).map(item=>[item.text,Boolean(item.pending)]);
    core('original','originals','o-1','Build it',{role:'human',input_id:'o-1'});
    core('status','turns','t-1:running',null,{local_turn:'t-1',status:'running'});
    core('status','originals','o-1:accepted',null,{input_id:'o-1',phase:'accepted',local_turn:'t-1'});
    core('original','originals','o-2','And then?',{role:'human',input_id:'o-2'});
    core('status','originals','o-2:queued',null,{input_id:'o-2',phase:'queued',local_turn:null});
    core('reply','deliveries','d-1','I look first',{kind:'progress',local_turn:'t-1'});
    assert.deepEqual(view(),[['Build it',true],['I look first',false],['And then?',true]]);
    core('reply','deliveries','d-2','It is built',{kind:'answer',local_turn:'t-1'});
    core('status','originals','o-1:answered',null,{input_id:'o-1',phase:'answered',local_turn:'t-1',published:true});
    assert.deepEqual(view(),[['Build it',false],['I look first',false],['It is built',false],['And then?',true]]);
  }
  // A failed state read after a core topic's stream history loaded never hides
  // the history.
  {
    const c=journal(),topicId='9'.repeat(24);
    c.add(topicId,'original','core_originals','o-1','Question in core',{channel:'telegram:9',role:'human',input_id:'o-1'});
    c.add(topicId,'reply','core_deliveries','d-1','Core answer stays visible',{delivery:'d-1',engine:'new',kind:'answer',local_turn:'t-1'});
    const v=boot({portableDeliveryText:label,streamPages:server(c.events)});
    v.setSessions(v.getSessions().concat({...v.getSessions()[0],id:topicId,title:'Core Lab',
      destination:null,latest_reply:null,view_available:true,fresh:true,execution:'idle',goal_state:'active',goal_revision:2}));
    await v.control.refresh('binding');await settle();
    v.byText('Core Lab').click();await settle();
    assert.deepEqual(rendered(v).map(r=>r[1]),['Question in core','Core answer stays visible']);
    v.failWorkspace(true);
    await v.control.refresh('binding');v.advance(9000);await settle();
    assert.deepEqual(rendered(v).map(r=>r[1]),['Question in core','Core answer stays visible']);
    assert.equal(v.timeline.hidden,true,'History view remains open after state read failure');
  }
  // What this view tells the page, to read again without a notice: only while
  // the open Topic (of either engine) waits, or after a read that failed.
  for(const engine of ['old','new']){
    const c=journal(),topic='b',at=ms=>new Date(Date.now()+ms).toISOString();
    let fail,ended=0;const serve=server(c.events);
    const v=boot({portableDeliveryText:label,onRead:()=>{ended++;},streamPages:route=>{if(fail)throw fail;return serve(route);}});
    const add=(...args)=>{c.add(...args);c.events.at(-1).at=at(0);};
    const told=()=>{const {reading,failed,waiting}=v.control.standing();return [reading,failed,waiting];};
    const read=async()=>{await v.control.refresh('binding');await settle();return told();};
    assert.deepEqual(await read(),[false,false,false]);assert(ended>0,'The end of a read is told');
    v.byText('Busy work').click();await settle();
    const phase=(value,doc={})=>engine==='new'
      ?add(topic,'status','core_originals','o-1:'+value,null,{input_id:'o-1',phase:value,local_turn:'t-1',...doc})
      :add(topic,'status','interaction_instructions','i-1:'+value,null,{input_id:'o-1',instruction:'i-1',phase:value,local_turn:'t-1'});
    const turn=status=>add(topic,'status',engine==='new'?'core_turns':'turns','t-1:'+status,null,{local_turn:'t-1',status});
    add(topic,'original',engine==='new'?'core_originals':'interaction_sources','o-1','Are you there?',{channel:'telegram:9',role:'human',input_id:'o-1'});
    phase('queued');assert.deepEqual(await read(),[false,false,true],engine+': a queued message waits');
    phase('accepted');turn('running');assert.deepEqual(await read(),[false,false,true],engine+': one being answered waits');
    fail=new TypeError('Synthetic lost read');assert.deepEqual(await read(),[false,true,true],engine+': a lost read is told');
    fail=undefined;v.advance(31*60000);assert.deepEqual(await read(),[false,false,false],engine+': not for ever');v.advance(-31*60000);
    assert.deepEqual(await read(),[false,false,true]);
    v.byLabel('Back to the conversation').click();assert.deepEqual(told(),[false,false,false],'Another Topic is not what the person looks at');
    v.byText('Busy work').click();await settle();assert.equal(told()[2],true);
    const kept=c.events.length;
    turn(engine==='new'?'interrupted':'cancelled');assert.deepEqual(await read(),[false,false,false],engine+': a stopped one is over');
    c.events.length=kept;v.control.reset();
    const w=boot({portableDeliveryText:label,streamPages:server(c.events)});
    await w.control.refresh('binding');w.byText('Busy work').click();await settle();assert.equal(w.control.standing().waiting,true);
    turn('failed');await w.control.refresh('binding');await settle();assert.equal(w.control.standing().waiting,false,engine+': a failed one is over');
    c.events.length=kept;
    const x=boot({portableDeliveryText:label,streamPages:server(c.events)});
    await x.control.refresh('binding');x.byText('Busy work').click();await settle();assert.equal(x.control.standing().waiting,true);
    add(topic,'reply',engine==='new'?'core_deliveries':'interaction_native_messages','d-1','Here',{kind:'answer',local_turn:'t-1',delivery:'d-1'});
    phase(engine==='new'?'answered':'accepted',{published:true});turn('completed');
    await x.control.refresh('binding');await settle();assert.equal(x.control.standing().waiting,false,engine+': an answered one is over');
    // The only read after the notice of the answer is lost: read again, it is shown.
    c.events.length=kept;fail=undefined;let plan;
    const y=boot({portableDeliveryText:label,onRead:()=>plan?.settled(),streamPages:route=>{if(fail)throw fail;return serve(route);}});
    plan=y.live.rereader({read:()=>y.control.refresh('binding'),standing:()=>y.control.standing(),hidden:()=>false});
    await y.control.refresh('binding');y.byText('Busy work').click();await settle();
    add(topic,'reply',engine==='new'?'core_deliveries':'interaction_native_messages','d-1','Here I am',{kind:'answer',local_turn:'t-1',delivery:'d-1'});
    phase(engine==='new'?'answered':'accepted',{published:true});turn('completed');
    const said=()=>rendered(y).some(row=>row[1]==='Here I am');
    fail=new TypeError('Synthetic lost read');await y.control.refresh('binding');await settle();assert.equal(said(),false);
    fail=undefined;y.advance(1000);await settle();assert.equal(said(),true,engine+': a lost read of a Topic is read again');
    const quiet=y.reads.length;y.advance(60000);await settle();assert.equal(y.reads.length,quiet,'And nothing more once answered');
    // What the person looks at decides, also when nothing is read for it:
    // opening a waiting Topic plans, leaving it plans nothing.
    c.events.length=kept;let views;
    const z=boot({portableDeliveryText:label,onRead:()=>views?.settled(),streamPages:serve});
    views=z.live.rereader({read:()=>z.control.refresh('binding'),standing:()=>z.control.standing(),hidden:()=>false});
    await z.control.refresh('binding');await settle();
    let reads=z.reads.length;const later=async()=>{z.advance(10000);await settle();const more=z.reads.length-reads;reads=z.reads.length;return more;};
    assert.equal(await later(),0,engine+': the general conversation does not wait for a Topic');
    z.byText('Busy work').click();await settle();assert.equal(z.reads.length,reads,'Opened from memory');
    assert(await later()>0,engine+': an opened Topic that waits is read again');
    z.byLabel('Back to the conversation').click();await settle();assert.equal(await later(),0,engine+': one left is not');
    // The list of sessions failing is a lost read too; a refusal is an answer.
    x.failWorkspace(true);await x.control.refresh('binding');await settle();assert.equal(x.control.standing().failed,true);
    x.failWorkspace(false);await x.control.refresh('binding');await settle();assert.equal(x.control.standing().failed,false);
  }
  // A list that failed while a history was under way is read again although
  // the person leaves before that history comes.
  {
    let plan;const v=boot({onRead:()=>plan?.settled()});
    plan=v.live.rereader({read:()=>v.control.refresh('binding'),standing:()=>v.control.standing(),hidden:()=>false});
    await v.control.refresh('binding');await settle();
    const release=v.holdHistory();v.byText('Busy work').click();await settle();
    v.failWorkspace(true);await v.control.refresh('binding');await settle();
    assert.deepEqual([v.control.standing().reading,v.control.standing().failed],[true,true]);
    v.byLabel('Back to the conversation').click();await settle();release({});await settle();
    v.failWorkspace(false);const reads=v.reads.length;v.advance(1000);await settle();
    assert(v.reads.length>reads,'The lost list is read again after Back');assert.equal(v.control.standing().failed,false);
  }
  console.log('Session workspace stream: topic view is an in-memory filter over stream.events in capture order; a topic reads only what is seen of it; follow, preview settlement, Listen/Continue resolution, history fallback and switch latency passed.');
})().catch(error=>{console.error(error);process.exit(1);});
