// Actual workspace module with a bounded DOM/network fixture. No providers.
const assert=require('node:assert/strict'),fs=require('node:fs'),vm=require('node:vm');
class Element{
  constructor(tag){this.tag=tag;this.children=[];this.dataset={};this.attrs={};this.events={};this.hidden=false;this.disabled=false;this._text='';this.scrollTop=0;this.scrollHeight=100;this.clientHeight=100;}
  set textContent(text){this._text=String(text);this.children=[];}get textContent(){return this._text+this.children.map(c=>c.textContent).join('');}
  get lastElementChild(){return this.children.at(-1);}
  setAttribute(key,value){this.attrs[key]=String(value);}addEventListener(key,fn){this.events[key]=fn;}
  append(...children){for(const child of children){child.remove();child.parentNode=this;this.children.push(child);}}
  insertBefore(child,before){child.remove();child.parentNode=this;const at=this.children.indexOf(before);this.children.splice(at<0?this.children.length:at,0,child);}
  replaceChildren(...children){for(const child of [...this.children])child.remove();this._text='';this.append(...children);}
  before(child){this.parentNode.insertBefore(child,this);}
  remove(){if(this.parentNode){const at=this.parentNode.children.indexOf(this);if(at>=0)this.parentNode.children.splice(at,1);this.parentNode=undefined;}}
  click(){if(!this.disabled)return this.events.click?.();}
  focus(){this.focused=true;}
  getBoundingClientRect(){return {top:0,bottom:0};}
}
const tick=()=>new Promise(resolve=>setImmediate(resolve));
function boot({storage=new Map(),defaultFilter,daimonName='Daimon',noticeHost=false,hosted=false,portableDeliveryText,listen,streamPages,sessionRows,lang,onEntry,onRead,files,copyButton,denied}={}){
  const document={createElement:tag=>new Element(tag)},window={navigator:lang?{language:lang}:undefined,localStorage:{getItem:k=>storage.get(k)||null,setItem:(k,v)=>storage.set(k,v),removeItem:k=>storage.delete(k)}},root=new Element('main'),timeline=new Element('div');root.append(timeline);
  let observer;
  window.IntersectionObserver=class{
    constructor(callback){this.callback=callback;this.nodes=new Set();observer=this;}
    observe(box){this.nodes.add(box);}
    unobserve(box){this.nodes.delete(box);}
    disconnect(){this.nodes.clear();}
  };
  const reference=(n,revision='a')=>({source:`session:${n}`,revision:revision.repeat(64)});
  const observedAt=Date.now()/1000;
  const row=(id,title,n)=>({id,title,audio_key:`100:${n}`,destination:reference(n),latest_reply:{...reference(n),source:`session:${n}/42`},fresh:true,execution:'idle',goal_state:'absent',last_activity_at:observedAt});
  let heldList, pendingItems, completedItems, acknowledgementItems, consoleReplies, unconfirmedItems, sessions=[row('b','Busy work',7),row('a','Earlier work',8),{...row('entry','Conversation',1),is_entry:true,destination:null,latest_reply:null}],deny=false,held,truncated=false,failHistory=false,failWorkspace=false,historyFailures=[],scanPage=false,resultRevision,now=Date.now();
  const timers=new Map();let timerId=0;const noticePanel=noticeHost?new Element('aside'):undefined;if(noticePanel)root.append(noticePanel);
  const reads=[],targets=[],replies=[],focuses=[],audioCalls=[],mutes=new Set(),solos=new Set();
  async function api(route){
    reads.push(route);
    if(deny)throw Object.assign(Error('No workspace'),{status:403});
    if(route==='interaction/sessions'&&failWorkspace)throw Object.assign(Error('Synthetic metadata outage'),{status:503});
    if(route==='interaction/sessions'&&heldList){const list=heldList;heldList=undefined;await list;}
    if(route==='interaction/sessions')return {schema:'daimon.session-workspace/v1',sessions,truncated,default_filter:defaultFilter};
    // The integrator stream (stream.events) when a fixture serves it; an
    // older Gateway without it is the session-view fallback below.
    if(streamPages&&route.startsWith('gateway/v1/stream'))return streamPages(route);
    const url=new URL(route,'https://fixture.invalid');
    if(held){const hold=held;held=undefined;return hold;}
    if(historyFailures.length)throw Object.assign(Error('Synthetic replaced history'),{status:historyFailures.shift()});
    if(failHistory)throw Object.assign(Error('Synthetic history connection lost'),{status:typeof failHistory==='number'?failHistory:undefined});
    return {schema:'daimon.session-view/v1',session:url.pathname.split('/').at(-1),revision:'f'.repeat(64),items:completedItems||[{kind:'message',role:'assistant',text:'Retained answer',result_revision:resultRevision,id:url.pathname,position:50,next_position:150,timestamp:'2026-11-05T01:00:00Z',next:15,more:false}],before:50,after:150,before_scan:scanPage,after_scan:scanPage,has_earlier:scanPage,more:scanPage,pending_items:pendingItems,unconfirmed_items:unconfirmedItems,handoff_acknowledgements:acknowledgementItems,console_replies:consoleReplies,links_input_ids:true};
  }
  vm.runInNewContext(fs.readFileSync('dashboard/web/reply-listen.js','utf8'),{window,document,Object});
  vm.runInNewContext(fs.readFileSync('dashboard/web/gateway-client.js','utf8'),{window,Object,encodeURIComponent});
  if(streamPages)vm.runInNewContext(fs.readFileSync('dashboard/web/integrator-stream.js','utf8'),{window,Promise,Map,Set,JSON,Number,Error,Object,Math,Array,String});
  if(sessionRows)sessions=sessionRows(row);
  vm.runInNewContext(fs.readFileSync('dashboard/web/live.js','utf8'),{window,document,Date:class extends Date{static now(){return now;}},setTimeout:(fn,ms)=>{const id=++timerId;timers.set(id,{fn,at:now+ms});return id;},clearTimeout:id=>timers.delete(id)});
  vm.runInNewContext(fs.readFileSync('dashboard/web/session-workspace.js','utf8'),{window,document,crypto:globalThis.crypto,TextEncoder,Uint8Array,URLSearchParams,Map,Set,JSON,Number,Error,Date:class extends Date{static now(){return now;}},setTimeout:(fn,ms)=>{const id=++timerId;timers.set(id,{fn,at:now+ms});return id;},clearTimeout:id=>timers.delete(id)});
  const control=window.SessionWorkspace.mount({timeline,api,daimonName,hosted,portableDeliveryText,listen,onEntry,onRead,files,copyButton,denied,noticeHost:noticePanel,onTarget:()=>targets.push(true),focusComposer:()=>focuses.push(true),onReply:(ref,title)=>replies.push({ref,title}),
    audio:row=>({muted:mutes.has(row.id),solo:solos.has(row.id),filtered:mutes.size+solos.size>0}),
    onAudio:(action,row)=>{audioCalls.push([action,row?.id]);if(action==='mute'){if(mutes.has(row.id))mutes.delete(row.id);else mutes.add(row.id);}if(action==='solo'){if(solos.has(row.id))solos.delete(row.id);else solos.add(row.id);}if(action==='reset'){mutes.clear();solos.clear();}control.syncAudio();}});
  const all=()=>{const result=[];const visit=n=>{result.push(n);n.children.forEach(visit);};visit(root);return result;};
  const byText=text=>all().find(n=>n.tag==='button'&&n.textContent===text);
  const byLabel=text=>all().find(n=>n.attrs['aria-label']===text);
  const rows=()=>all().filter(n=>n.className==='session-row');
  return {storage,root,timeline,control,live:window.InteractionLive,noticePanel,reads,targets,replies,focuses,audioCalls,rows,all,byText,byLabel,reference,
    failHistory:value=>{failHistory=value;},failOnce:status=>historyFailures.push(status),advance:ms=>{now+=ms;for(const [id,timer] of [...timers])if(timer.at<=now){timers.delete(id);timer.fn();}},scanPage:value=>{scanPage=value;},failWorkspace:value=>{failWorkspace=value;},setSessions:value=>{sessions=value;},setTruncated:value=>{truncated=value;},getSessions:()=>sessions,deny:()=>{deny=true;},
    resultHistory:value=>{resultRevision=value;},pending:value=>{pendingItems=value;},completed:value=>{completedItems=value;},acknowledgements:value=>{acknowledgementItems=value;},consoleReplies:value=>{consoleReplies=value;},unconfirmed:value=>{unconfirmedItems=value;},
    showResult(visible=true){observer.callback([...observer.nodes].map(target=>({
      target,isIntersecting:visible,intersectionRatio:visible?1:0
    })));},
    holdList(){let release;heldList=new Promise(resolve=>{release=resolve;});return release;},
    holdHistory(){let release;held=new Promise(resolve=>{release=resolve;});return release;}};
}
// The rendered order of one selected topic for a session-view payload, as
// [role, text, kind, status, shown time] rows. tests/gateway_client_conformance_topic_io.py
// renders the real reader's payload through it.
async function renderOrder(payload){
  const view=boot({portableDeliveryText:(phase,declined)=>phase?`delivery:${phase}${declined?':declined':''}`:undefined});
  view.completed(payload.items);view.pending(payload.pending_items);view.consoleReplies(payload.console_replies);
  view.unconfirmed(payload.unconfirmed_items);view.acknowledgements(payload.handoff_acknowledgements);
  await view.control.refresh('binding');view.byText('Busy work').click();await tick();
  const log=view.all().find(node=>node.className==='session-messages');
  return log.children.map(box=>[box.dataset.role,box.children[1].textContent,
    box.dataset.pending?'pending':box.dataset.unconfirmed?'unconfirmed':box.dataset.consoleReply?'console':'turn',
    box.children.find(child=>child.className==='reply-status')?.textContent||null,
    box.children.some(child=>child.tag==='time')]);
}
module.exports={boot,tick,renderOrder};
if(require.main===module)(async()=>{
  // A Claude topic: turn pairs, console replies published between them (one
  // with an estimated time), an original whose failed turn left delivery
  // unconfirmed and was answered in the console, and one truly waiting original.
  const thread=await renderOrder({
    items:[
      {kind:'message',role:'user',id:'q1',text:'First question',position:2,next_position:3,timestamp:'2026-12-07T06:14:48.000067213+00:00'},
      {kind:'message',role:'assistant',id:'a1',text:'First answer',position:3,next_position:4,timestamp:'2026-12-07T06:15:08.150161441+00:00'},
      {kind:'message',role:'user',id:'q2',text:'Second question',position:4,next_position:5,timestamp:'2026-12-07T09:00:00.000000000+00:00'},
      {kind:'message',role:'assistant',id:'a2',text:'Second answer',position:5,next_position:6,timestamp:'2026-12-07T09:00:30.000000000+00:00'}],
    console_replies:[
      {id:'console-reply:g:3',kind:'message',role:'assistant',text:'Earlier console reply',timestamp:'2026-12-07T06:40:00Z',timestamp_estimated:true},
      {id:'console-reply:g:4',kind:'message',role:'assistant',text:'Console reply at seven',timestamp:'2026-12-07T07:00:00.000+00:00'},
      {id:'console-reply:g:5',kind:'message',role:'assistant',text:'Console answer to the old question',timestamp:'2026-12-07T08:05:00.000+00:00'}],
    unconfirmed_items:[{id:'old',kind:'message',role:'user',text:'Old question in a failed turn',timestamp:'2026-12-07T08:00:00Z',input_id:'telegram:60',portable_phase:'uncertain',pending:false}],
    pending_items:[{id:'waiting',kind:'message',role:'user',text:'Waiting question',timestamp:'2026-12-07T09:10:00Z',input_id:'telegram:61',portable_phase:'queued',pending:true}],
    handoff_acknowledgements:[]});
  assert.deepEqual(thread.map(row=>row[1]),['First question','First answer','Earlier console reply','Console reply at seven',
    'Old question in a failed turn','Console answer to the old question','Second question','Second answer','Waiting question'],
    'Human originals and daimon replies interleave in time order; only a truly waiting original stays last');
  assert.deepEqual(thread[4],['user','Old question in a failed turn','unconfirmed','delivery:uncertain',true]);
  assert.equal(thread[2][4],false,'An estimated time orders the reply but is not shown');
  assert.equal(thread[3][4],true,'A recorded publication time is shown');
  assert.deepEqual(thread.at(-1).slice(2,4),['pending','delivery:queued']);
  const tie=await renderOrder({items:[],pending_items:[],handoff_acknowledgements:[],
    console_replies:[{id:'console-reply:g:9',kind:'message',role:'assistant',text:'Answer',timestamp:'2026-12-07T08:00:00Z'}],
    unconfirmed_items:[{id:'same',kind:'message',role:'user',text:'Question',timestamp:'2026-12-07T08:00:00.000+00:00',portable_phase:'uncertain',pending:false}]});
  assert.deepEqual(tie.map(row=>row[1]),['Question','Answer'],'A human original sorts before an answer at the same time');
  const narrow=boot();
  const narrowLog=narrow.all().find(node=>node.className==='session-messages');
  narrowLog.getBoundingClientRect=()=>({top:100,bottom:200});
  const appendNarrow=narrowLog.insertBefore.bind(narrowLog);
  narrowLog.insertBefore=(child,before)=>{
    child.getBoundingClientRect=()=>({bottom:child.dataset.consoleReply?90:80});
    appendNarrow(child,before);
  };
  narrowLog.scrollHeight=300;
  narrow.pending([{id:'saved-last',kind:'message',role:'user',text:'Still waiting',pending:true}]);
  narrow.consoleReplies([{id:'console-reply:g:1',kind:'message',role:'assistant',text:'Console progress'}]);
  await narrow.control.refresh('binding');
  narrow.byText('Busy work').click();await tick();
  assert.equal(narrowLog.scrollTop,180,'A pending tail must not hide the last retained turn reply on open');
  assert.equal(narrowLog.lastElementChild.dataset.event,'saved-last');
  const readOnly=boot(),portableId='7'.repeat(24);
  readOnly.setSessions(readOnly.getSessions().map(row=>row.id==='b'?{
    ...row,id:portableId,title:'Portable work',destination:null,latest_reply:null,
    view_available:true,fresh:true,execution:'working',runtime:{harness:'antigravity'}
  }:row));
  readOnly.acknowledgements([{id:'ack',kind:'message',role:'assistant',text:'I can work on it.',
    timestamp:'2026-11-05T00:00:00Z',handoff_acknowledgement:true,reply:{source:'handoff-ack:12',revision:'c'.repeat(64)}}]);
  await readOnly.control.refresh('binding');
  readOnly.byText('Portable work').click();await tick();
  assert.equal(readOnly.timeline.hidden,true);
  assert(readOnly.reads.some(route=>route.startsWith('interaction/sessions/'+portableId+'?')));
  assert.equal(readOnly.control.audioScope().audio_key,'100:7');
  assert.equal(readOnly.control.runtime().harness,'antigravity');
  const acknowledgement=readOnly.all().find(box=>box.dataset.event==='ack');
  assert.equal(acknowledgement.className,'session-message reply');
  assert.equal(acknowledgement.dataset.pending,undefined);
  assert(acknowledgement.textContent.includes('I can work on it.'));
  readOnly.byLabel('Reply to the request question').click();
  assert.equal(readOnly.replies.at(-1).ref.source,'handoff-ack:12');
  assert.equal(readOnly.control.canSend(),false);
  assert.throws(()=>readOnly.control.capture());
  readOnly.byLabel('Back to the conversation').click();
  assert.equal(readOnly.control.canSend(),true);
  assert.equal(readOnly.timeline.hidden,false);

  const hosted=boot({hosted:true});
  const topic='e'.repeat(64);
  hosted.setSessions(hosted.getSessions().map(row=>row.id==='b'?{...row,topic_ref:topic}:row));
  assert.equal(hosted.control.capture(),undefined);
  assert.equal((await hosted.control.selectHostedTopic(topic,'owned')).room,topic);
  assert.equal(hosted.control.capture().reference.source,'session:7');
  assert.equal(await hosted.control.selectHostedTopic('c'.repeat(64),'owned'),null);
  assert.equal(hosted.control.capture().reference.source,'session:7');
  assert.equal(await hosted.control.selectHostedTopic(topic,'owned',()=>false),null);
  assert.equal((await hosted.control.selectHostedTopic(null,'owned')).room,null);
  assert.equal(hosted.control.capture(),undefined);
  assert.equal(hosted.storage.has('interaction.followed-session.v1'),false);
  const resultTopic=boot({hosted:true}),revision='d'.repeat(64),session='7'.repeat(24);
  resultTopic.setSessions(resultTopic.getSessions().map(row=>row.id==='b'?{
    ...row,id:session,topic_ref:topic,result_available:true,result_revision:revision
  }:row));
  resultTopic.resultHistory(revision);
  let current=true;
  const openedResult=await resultTopic.control.readHostedResult(topic,'owned',()=>current);
  assert.equal(openedResult.item.text,'Retained answer');
  assert.equal(resultTopic.control.capture(),undefined,'Opening a result leaves General as recipient');
  assert.equal(await resultTopic.control.readHostedResult('c'.repeat(64),'owned',()=>true),null);
  resultTopic.resultHistory('a'.repeat(64));
  assert.equal(await resultTopic.control.readHostedResult(topic,'owned',()=>true),null,'Old canonical result is refused');
  current=false;
  assert.equal(await openedResult.part(0),null,'Leaving the room fences later reads');


  // Returning to a suspended view may fail one metadata read. Keep that normal
  // recovery quiet; a persistent failure uses the existing compact notice panel.
  const quiet=boot({noticeHost:true});await quiet.control.refresh('binding');
  quiet.byLabel('Show sessions').click();await tick();
  quiet.rows()[0].children[2].children[1].click();
  const frozenTarget=quiet.control.capture();
  quiet.failWorkspace(true);await quiet.control.refresh('binding');quiet.advance(1000);
  assert.equal(quiet.byLabel('Retry session status').hidden,true);
  assert(!quiet.noticePanel.textContent.includes('Session status is unavailable'));
  quiet.failWorkspace(false);await quiet.control.refresh('binding');quiet.advance(9000);
  assert.equal(quiet.byLabel('Retry session status').hidden,true,'Successful recovery cancels the delayed notice');
  quiet.failWorkspace(true);await quiet.control.refresh('binding');quiet.advance(8000);
  assert.equal(quiet.byLabel('Retry session status').hidden,false);
  assert.equal(quiet.byLabel('Retry session status').parentNode,quiet.noticePanel);
  assert(quiet.noticePanel.textContent.includes('Session status is unavailable'));
  assert.deepEqual(quiet.control.capture(),frozenTarget,'A metadata outage never redirects the draft');
  quiet.failWorkspace(false);await quiet.control.refresh('binding');
  assert(!quiet.noticePanel.textContent.includes('Session status is unavailable'));
  quiet.failWorkspace(true);await quiet.control.refresh('binding');quiet.control.reset();quiet.advance(9000);
  assert.equal(quiet.byLabel('Retry session status').hidden,true,'Old binding notices cannot reappear after reset');

  const saved=boot({portableDeliveryText:phase=>({steering:'Waiting to enter',accepted:'Received by the session'})[phase]});await saved.control.refresh('binding');
  saved.byText('Busy work').click();await tick();
  const inputId='a1111111-1111-4111-8111-111111111111';
  const original={kind:'message',role:'user',id:'pending-original',input_id:inputId,text:'Please start the selected work',pending:true};
  const start=saved.reads.length;
  saved.control.previewSubmission(saved.reference(7,'b'),inputId,original.text);
  assert.equal(saved.all().filter(node=>node.dataset.inputId===inputId).length,0,'Another revision cannot acquire the local text');
  saved.control.previewSubmission(saved.reference(7),inputId,original.text);
  assert.equal(saved.reads.length,start,'Local display precedes the network');
  const visible=()=>saved.all().filter(node=>node.dataset.inputId===inputId);
  assert.equal(visible().length,1);
  assert.match(visible()[0].textContent,/Sending/);
  saved.control.settlePreview(inputId,'Message saved.');
  assert.match(visible()[0].textContent,/Message saved/);
  saved.pending([{...original,portable_phase:"steering"}]);
  saved.control.observeSubmission(saved.reference(7,'b'));await tick();
  assert.equal(saved.reads.length,start,'A change to the selected revision fences the immediate refresh');
  saved.control.observeSubmission(saved.reference(7));await tick();
  assert.equal(saved.reads.length,start+1,'Admission refreshes only the selected history');
  assert.match(saved.reads.at(-1),/^interaction\/sessions\/b\?/);
  assert.equal(visible().length,1);
  assert.equal(visible()[0].dataset.event,'pending-original','The retained input replaces the local preview');
  assert.match(visible()[0].textContent,/Waiting to enter/);
  const pendingCard=visible()[0];
  saved.pending([{...original,portable_phase:"accepted"}]);
  saved.control.observeSubmission(saved.reference(7));await tick();
  assert.equal(visible().length,1);
  assert.equal(visible()[0],pendingCard,'A receipt updates the existing input card');
  assert.match(visible()[0].textContent,/Received by the session/);
  saved.pending([]);saved.completed([{...original,id:'completed-original',pending:false,position:150,next_position:160}]);
  saved.control.observeSubmission(saved.reference(7));await tick();
  assert.equal(visible().length,1);
  assert.equal(visible()[0].dataset.event,'completed-original','The final history supersedes the pending input');
  const general=boot({daimonName:'CompAII'}),entry=general.getSessions().find(row=>row.is_entry);
  entry.title='Daimon Interaction';entry.last_activity_at=1;
  general.getSessions()[0].execution='working';await general.control.refresh('binding');
  assert.equal(general.rows()[0].children[0].textContent,'CompAII','General conversation is always first, including when idle and old');
  general.byText('CompAII').click();assert.equal(general.control.capture().reference,undefined,'Display naming preserves the integrating destination');
  assert.equal(entry.title,'Daimon Interaction','The retained native title is not rewritten');
  const reviews=boot(),work=reviews.getSessions()[0],result='a'.repeat(64),next='b'.repeat(64);
  Object.assign(work,{id:'7'.repeat(24),result_available:true,result_revision:result});
  reviews.resultHistory(result);
  await reviews.control.refresh('binding');
  const state=fixture=>fixture.rows().find(row=>row.children[0].textContent==='Busy work').children[1].textContent;
  assert.match(state(reviews),/Result available/);
  reviews.failHistory(true);
  reviews.byText('Busy work').click();await tick();
  reviews.showResult();assert.match(state(reviews),/Result available/,'A failed history read cannot mark the result');
  reviews.failHistory(false);
  await reviews.byLabel('Retry reading this conversation').click();await tick();
  reviews.showResult(false);assert.match(state(reviews),/Result available/,'Off-screen results stay unread');
  reviews.showResult();assert.equal(state(reviews),'○ Idle');
  work.execution='working';work.latest_reply={...work.latest_reply,source:'session:7/43'};
  await reviews.control.refresh('binding');
  assert.equal(state(reviews),'⚙ Working','Later commentary does not reopen the reviewed result');
  const reopened=boot({storage:reviews.storage});
  reopened.setSessions(reviews.getSessions());await reopened.control.refresh('binding');
  assert.equal(state(reopened),'⚙ Working','Review survives a reload in the same binding');
  work.result_revision=next;await reviews.control.refresh('binding');
  reviews.showResult();assert.match(state(reviews),/Result available/,'Old visible history cannot clear a new result');
  work.result_revision=result;await reviews.control.refresh('different binding');
  assert.match(state(reviews),/Result available/,'A different binding never inherits a local review');
  const busy=boot(),backgrounded=busy.getSessions()[1],started=Math.floor(Date.now()/1000)-725;
  backgrounded.background={count:5,items:[{kind:'agent',description:'Review the parser',started_at:started},
    {kind:'shell',description:'Build the workspace',started_at:null},{kind:'agent',description:'Write docs',started_at:started},
    {kind:'agent',description:'Fourth',started_at:started}]};
  await busy.control.refresh('binding');
  const quietRow=busy.rows().find(row=>row.children[0].textContent==='Earlier work'),busyRow=busy.rows().find(row=>row.children[0].textContent==='Busy work');
  assert.equal(quietRow.children[3].textContent,'⚙ 5 in background: agent · Review the parser · 12m; command · Build the workspace; agent · Write docs · 12m (+2 more)');
  assert.equal(quietRow.children[3].hidden,false);assert.equal(quietRow.children[1].textContent,'○ Idle','The turn state stays the turn state');
  assert.equal(busyRow.children[3].hidden,true,'No background work, no line');
  assert.equal(busy.rows()[1],quietRow,'Background work keeps a session among the active ones');
  backgrounded.background=null;await busy.control.refresh('binding');
  assert.equal(quietRow.children[3].hidden,true,'Finished background work clears the line');

  const storage=new Map(),profile=boot({storage});
  const inventory=profile.getSessions().map((row,i)=>({...row,id:String(i+1).repeat(24)}));
  inventory[1].last_activity_at=Date.now()/1000-172800;
  profile.setSessions(inventory);await profile.control.refresh('binding');
  assert.equal(profile.rows().length,2,'Recent remains the ordinary default');
  profile.byLabel('Show all sessions').click();assert.equal(profile.rows().length,3);
  profile.rows().find(row=>row.children[0].textContent==='Busy work').children[2].children[1].click();
  profile.byText('Earlier work').click();await tick();
  assert.equal(profile.control.capture().reference.source,'session:8');
  const restored=boot({storage});restored.setSessions(inventory.map(row=>({...row,destination:row.destination?{...row.destination,revision:'c'.repeat(64)}:null})));
  await restored.control.refresh('binding');await tick();
  assert.equal(restored.control.capture().reference.source,'session:8');assert.equal(restored.control.capture().reference.revision,'c'.repeat(64),'Reload uses fresh authorized references');
  assert.equal(restored.focuses.length,0,'Restoring history does not take composer focus');
  restored.byLabel('Back to the conversation').click();assert.equal(restored.control.capture().reference.source,'session:7','Back restores the prior explicit pin');
  assert.equal(restored.rows().length,3,'All/recent preference survives reload');
  const persisted=storage.get('interaction.followed-session.v1');assert(!persisted.includes('session:')&&!persisted.includes('Earlier work'),'Only opaque navigation preferences are retained');
  const missing=boot({storage});missing.setSessions([]);await missing.control.refresh('binding');assert.throws(()=>missing.control.capture(),/saved session is unavailable/);
  // A long list is no reason to lose the saved destination.
  for(const count of [128,129,200]){
    const long=boot({storage});long.setSessions([...inventory,...Array.from({length:count-inventory.length},(_,n)=>({...inventory[0],id:(n+1).toString(16).padStart(24,'0'),title:'Other '+n,audio_key:`100:${n+100}`}))]);
    await long.control.refresh('binding');await tick();
    assert.equal(long.control.capture().reference.source,'session:7',`${count} sessions keep the saved destination`);assert.equal(long.control.canSend(),true);
  }
  // Until the sessions were read once, it holds the input: nothing goes elsewhere.
  const down=boot({storage});down.setSessions(inventory);down.failWorkspace(true);await down.control.refresh('binding');
  assert.equal(down.control.canSend(),false);assert.throws(()=>down.control.capture(),/saved session is unavailable/);
  down.failWorkspace(false);await down.control.refresh('binding');await tick();
  assert.equal(down.control.canSend(),true);assert.equal(down.control.capture().reference.source,'session:7');
  const released=boot({storage:new Map(storage)});released.setSessions(inventory);released.failWorkspace(true);await released.control.refresh('binding');
  released.byLabel('Back to the conversation').click();released.byLabel('Send to the conversation').click();
  assert.equal(released.control.canSend(),true,'The person can always return the input to the conversation');
  released.failWorkspace(false);await released.control.refresh('binding');assert.equal(released.control.capture(),undefined);
  // The choice of this view stays, also when it cannot be stored or another tab stores its own.
  for(const spoil of [view=>{view.storage.set=()=>{throw Error('full');};},view=>{const value=JSON.parse(storage.get('interaction.followed-session.v1'));other=JSON.stringify({...value,id:inventory.find(row=>row.destination?.source==='session:8').id});}]){
    for(const release of [true,false]){
      var other;const view=boot({storage:new Map(storage)});view.setSessions(inventory);view.failWorkspace(true);await view.control.refresh('binding');
      other=undefined;spoil(view);
      if(release)view.byLabel('Send to the conversation').click();
      if(other)view.storage.set('interaction.followed-session.v1',other);
      view.failWorkspace(false);await view.control.refresh('binding');await tick();
      assert.equal(view.control.canSend(),true);assert.equal(view.control.capture()?.reference.source,release?undefined:'session:7');
    }
  }
  const foreign=boot({storage});await foreign.control.refresh('different-binding');assert.equal(foreign.control.capture(),undefined,'Another binding cannot adopt the saved target');
  const allProfile=boot({defaultFilter:'all'});allProfile.setSessions(inventory);await allProfile.control.refresh('binding');assert.equal(allProfile.rows().length,3,'Explicit receiving profile can select all registered sessions');
  const f=boot();await f.control.refresh('binding');
  assert.equal(f.control.active,true);assert.equal(f.control.capture(),undefined);
  assert.deepEqual(f.rows().map(row=>row.children[0].textContent),['Daimon','Earlier work','Busy work']);
  f.getSessions()[0].execution='working';await f.control.refresh('binding');
  assert.equal(f.rows()[0].children[0].textContent,'Daimon');
  assert.equal(f.rows()[1].children[0].textContent,'Busy work');
  f.byLabel('Show sessions').click();
  await f.rows()[1].children[2].children[1].click();
  assert.equal(f.byLabel('Your sessions').hidden,true,'Pin selection collapses the menu');
  assert.equal(f.byLabel('Show sessions').focused,true,'Pin returns focus to the menu toggle');
  f.byLabel('Show sessions').click();
  assert.equal(f.control.capture().reference.source,'session:7');
  const selectedBeforeOutage=JSON.stringify(f.control.capture());
  f.failWorkspace(true);await tick();await f.control.refresh('binding');f.advance(8000);
  assert.equal(f.byLabel('Retry session status').hidden,false);
  assert.equal(JSON.stringify(f.control.capture()),selectedBeforeOutage,'Metadata failure keeps the exact selected destination');
  f.failWorkspace(false);await f.byLabel('Retry session status').click();
  assert.equal(f.byLabel('Retry session status').hidden,true);
  assert.equal(JSON.stringify(f.control.capture()),selectedBeforeOutage,'Retry does not route input or clear the pin');
  f.byText('Earlier work').click();await tick();
  assert.equal(f.timeline.hidden,true);assert.equal(f.control.capture().reference.source,'session:8');
  assert.equal(f.focuses.length,1);
  assert.equal(f.control.audioScope().audio_key,'100:8','Opening limits audio to the exact selected session');
  assert.equal(f.rows()[1].children[2].children[1].attrs['aria-pressed'],'true');
  assert.equal(f.rows()[2].children[2].children[1].attrs['aria-pressed'],'false','Opening does not pin');
  f.byLabel('Back to the conversation').click();
  assert.equal(f.timeline.hidden,false);assert.equal(f.control.capture().reference.source,'session:7','Back restores its explicit pin');
  assert.equal(f.control.audioScope(),undefined);
  assert.equal(f.byLabel('Send to the conversation').attrs['aria-pressed'],'true');
  f.byText('Daimon').click();
  assert.equal(f.control.capture().reference,undefined,'Selecting general temporarily selects the general destination');
  assert.equal(f.control.audioScope().is_entry,true);
  f.byLabel('Show all session updates').click();
  assert.equal(f.control.capture().reference.source,'session:7');
  f.byLabel('Show sessions').click();
  f.rows()[2].children[2].children[0].click();
  assert.equal(f.byLabel('Your sessions').hidden,true,'Exact-message reply collapses the menu');
  assert.equal(f.replies[0].ref.source,'session:8/42','Reply freezes the exact clicked latest message');
  f.getSessions()[1].latest_reply={...f.reference(8),source:'session:8/99'};
  await f.control.refresh('binding');assert.equal(f.replies[0].ref.source,'session:8/42');
  f.byLabel('Show sessions').click();
  f.rows()[1].children[2].children[2].click();
  assert.equal(f.byLabel('Your sessions').hidden,false,'Mute keeps the menu open');
  assert.equal(f.audioCalls[0][0],'mute');assert.equal(f.rows()[1].children[2].children[2].attrs['aria-pressed'],'true');
  assert.equal(f.byLabel('Hear all sessions: clear mute and solo').hidden,false);
  f.rows()[1].children[2].children[3].click();
  assert.equal(f.byLabel('Your sessions').hidden,false,'Solo keeps the menu open');
  assert.equal(f.rows()[1].children[2].children[3].attrs['aria-pressed'],'true');
  assert.equal(f.byLabel('Hear all sessions: clear mute and solo').parentNode.className,'session-rail-header','Reset lives in the menu header');
  f.byLabel('Hear all sessions: clear mute and solo').click();
  assert.equal(f.byLabel('Your sessions').hidden,false,'Reset keeps the menu open');
  assert.equal(f.byLabel('Hear all sessions: clear mute and solo').hidden,true);
  // A different native generation does not rewrite a pin or fall back to integration.
  f.getSessions()[0].destination=f.reference(7,'b');await f.control.refresh('binding');
  assert.equal(f.control.canSend(),false);assert.equal(f.control.capture().reference.revision,'a'.repeat(64));
  f.byLabel('Send to the conversation').click();assert.equal(f.control.canSend(),true);assert.equal(f.control.capture(),undefined);
  const separate=boot();await separate.control.refresh('binding');
  separate.byText('Earlier work').click();await tick();
  assert.equal(separate.byLabel('Clear pinned input destination').hidden,true);
  separate.rows().find(row=>row.children[0].textContent==='Busy work').children[2].children[1].click();
  assert.equal(separate.timeline.hidden,true,'Pinning a different session does not close the current view');
  separate.byLabel('Clear pinned input destination').click();
  assert.equal(separate.control.capture().reference.source,'session:8','Clearing pin does not redirect the current view');
  separate.byLabel('Back to the conversation').click();assert.equal(separate.control.capture(),undefined);
  // A failed initial history read stays actionable rather than returning to
  // an endless Reading indicator on every metadata observation.
  const broken=boot();await broken.control.refresh('binding');broken.failHistory(true);
  broken.byText('Busy work').click();await tick();
  assert.equal(broken.byLabel('Retry reading this conversation').hidden,false);
  assert(broken.root.textContent.includes('Conversation unavailable'));
  const initialReads=broken.reads.length;await broken.control.refresh('binding');await tick();
  assert.equal(broken.reads.length,initialReads+1,'Metadata refresh does not restart failed initial history');
  assert.equal(broken.byLabel('Retry reading this conversation').hidden,false);
  broken.failHistory(false);broken.byLabel('Retry reading this conversation').click();await tick();
  assert(broken.root.textContent.includes('Retained answer'));
  assert.equal(broken.byLabel('Retry reading this conversation').hidden,true);
  assert.equal(broken.control.capture().reference.source,'session:7','Reading retry preserves the selected destination');
  const automatic=boot();await automatic.control.refresh('binding');automatic.failHistory(true);
  automatic.byText('Busy work').click();await tick();automatic.failHistory(false);
  automatic.advance(5001);await automatic.control.refresh('binding');await tick();
  assert(automatic.root.textContent.includes('Retained answer'),'An existing metadata event recovers a failed initial read without a timer or click');
  assert.equal(automatic.control.capture().reference.source,'session:7');
  const interruptedRead=boot();await interruptedRead.control.refresh('binding');
  interruptedRead.byText('Busy work').click();await tick();
  interruptedRead.failHistory(503);await interruptedRead.control.refresh('binding');await tick();
  assert(interruptedRead.root.textContent.includes('Retained answer'),'A temporary read outage keeps the visible history');
  assert.equal(interruptedRead.byLabel('Retry reading this conversation').hidden,false);
  assert.equal(interruptedRead.control.capture().reference.source,'session:7');
  const replaced=boot();await replaced.control.refresh('binding');replaced.failOnce(409);
  replaced.byText('Busy work').click();await tick();await tick();
  assert(replaced.root.textContent.includes('Retained answer'),'A changed file gets one fresh read automatically');
  assert.equal(replaced.reads.filter(route=>route.startsWith('interaction/sessions/b?')).length,2);
  replaced.failHistory(409);await replaced.control.refresh('binding');await tick();await tick();
  const bounded=replaced.reads.length;await replaced.control.refresh('binding');await tick();
  assert.equal(replaced.reads.length,bounded+1,'A persistent conflict cannot cause a tight retry loop');
  assert.equal(replaced.control.capture().reference.source,'session:7','File recovery never changes the frozen input target');
  const scanning=boot();await scanning.control.refresh('binding');scanning.scanPage(true);
  scanning.byText('Busy work').click();await tick();await scanning.control.refresh('binding');await tick();
  assert(scanning.reads.at(-1).includes('after=150')&&scanning.reads.at(-1).includes('scan=true'));
  assert(!scanning.byText('Earlier')&&!scanning.byText('Newer'));
  const messages=scanning.byLabel('Selected session messages');
  assert.equal(messages.tabIndex,0);
  messages.scrollTop=0;messages.events.wheel({deltaY:-40,deltaX:0});await tick();
  assert(scanning.reads.at(-1).includes('before=50')&&scanning.reads.at(-1).includes('scan=true'));
  messages.events.touchstart({touches:[{clientY:80}]});
  messages.events.touchend({changedTouches:[{clientY:140}]});await tick();
  assert(scanning.reads.at(-1).includes('before=50'),'A touch gesture loads history even when the page is too short to scroll');
  messages.scrollTop=messages.scrollHeight;messages.events.keydown({target:messages,key:'PageDown'});await tick();
  assert(scanning.reads.at(-1).includes('after=150'),'Keyboard navigation reaches newer history');
  // Late selected-history reads cannot appear under another session's heading.
  const release=f.holdHistory();f.byText('Busy work').click();f.byText('Earlier work').click();await tick();
  release({schema:'daimon.session-view/v1',revision:'f'.repeat(64),items:[{text:'Stale other session',kind:'message',role:'assistant',id:'stale',position:1,next_position:2}],before:1,after:2});await tick();
  assert(!f.root.textContent.includes('Stale other session'));
  f.byLabel('Raw session view').click();await tick();
  assert(f.reads.at(-1).includes('technical=true'));
  const selectedTarget=f.control.capture();
  f.byLabel('Raw session view').click();await tick();
  assert(f.reads.at(-1).includes('technical=false'));
  assert.deepEqual(f.control.capture(),selectedTarget,'Changing presentation keeps the input destination');
  f.byLabel('Raw session view').click();await tick();
  f.byText('Busy work').click();await tick();
  assert(f.reads.at(-1).includes('technical=false'),'Opening a session always starts with the conversation');
  // Access loss removes visible history, keeps a refused old target, and leaves
  // the ordinary conversation available without a global sign-out/reset.
  f.deny();await f.control.refresh('binding');
  assert.equal(f.control.active,false);assert.equal(f.timeline.hidden,false);assert.equal(f.control.canSend(),false);
  assert(!f.root.textContent.includes('Retained answer'));
  f.byLabel('Clear pinned input destination').click();
  f.byLabel('Back to the conversation').click();assert.equal(f.control.capture(),undefined);
  f.control.reset();assert.equal(f.control.active,false);
  const aging=boot();const now=Date.now()/1000;const records=aging.getSessions();
  records[0].last_activity_at=now-86399;records[1].last_activity_at=now-86401;
  records[2].last_activity_at=now-172800;records[2].execution='working';
  await aging.control.refresh('binding');
  assert.deepEqual(aging.rows().map(row=>row.children[0].textContent),['Daimon','Busy work'],'Active now counts as activity; expired idle sessions are hidden');
  aging.rows()[1].children[2].children[1].click();
  records[0].last_activity_at=now-86401;await aging.control.refresh('binding');
  assert.equal(aging.control.capture().reference.source,'session:7');
  assert.equal(aging.control.canSend(),true,'Hiding an old row does not change an explicit destination');
  assert.equal(aging.byText('Busy work'),undefined);
  const icon=aging.rows()[0].children[2].children[2];assert(icon.innerHTML.includes('M11 5 6 9H3'));
  icon.click();assert(icon.innerHTML.includes('m16 9 5 6m0-6-5 6'));

  const titles=boot(),worker={kind:'worker_result',target:{chat_id:100,thread_id:7},label:'Unrelated display label'};
  await titles.control.refresh('binding');
  assert.equal(titles.control.pinState(worker).available,true);
  assert.equal(titles.control.pinSource(worker),true);assert.equal(titles.control.capture().reference.source,'session:7');
  assert.equal(titles.control.pinState(worker).pinned,true);
  assert.equal(titles.rows()[2].children[2].children[1].attrs['aria-pressed'],'true','Title pin updates the menu');
  assert.equal(titles.byLabel('Send to the conversation').attrs['aria-pressed'],'true','Destination unpin indicates the explicit pin');
  titles.rows()[2].children[2].children[1].click();assert.equal(titles.control.pinState(worker).pinned,false,'Menu unpin updates the title');
  assert.equal(titles.control.pinState({...worker,target:{chat_id:200,thread_id:7}}).available,false,'A matching label cannot select another target');
  titles.getSessions()[0].last_activity_at=now-172800;await titles.control.refresh('binding');
  assert.equal(titles.byText('Busy work'),undefined);assert.equal(titles.control.pinSource(worker),true,'Hidden old rows still resolve through the complete exact inventory');
  assert.equal(titles.control.pinSource({kind:'integrator_answer'}),true);assert.equal(titles.control.capture(),undefined,'Conversation title clears the worker pin');
  titles.setSessions([...titles.getSessions(),{...titles.getSessions()[0],id:'duplicate-target'}]);await titles.control.refresh('binding');
  assert.equal(titles.control.pinState(worker).available,false);assert.equal(titles.control.pinSource(worker),false,'Ambiguous exact targets are refused');
  titles.setSessions(titles.getSessions().slice(0,3));titles.setTruncated(true);await titles.control.refresh('binding');
  assert.equal(titles.control.pinSource(worker),false,'Incomplete inventory cannot grant a title pin');
  titles.setTruncated(false);titles.getSessions()[0].destination=null;await titles.control.refresh('binding');
  assert.equal(titles.control.pinState(worker).available,false,'Missing native-issued destination remains unavailable');
  titles.deny();await titles.control.refresh('binding');assert.equal(titles.control.pinSource(worker),false,'Grant loss prevents title pinning');

  // Topic-history Listen: daimon replies only, the exact retained event (never
  // the visible preview), existing permission, and no request before a press.
  const heard=[],listenStates=new Map();let mayListen=true;
  const topicView=boot({listen:{allowed:()=>mayListen,state:source=>listenStates.get(source.id)||'listen',start:source=>heard.push(source)}});
  const longId='c'.repeat(32),telegramId='d'.repeat(32);
  topicView.completed([
    {kind:'message',role:'user',id:'e'.repeat(32),text:'Asked from Telegram',position:10,next_position:20,timestamp:'2026-11-05T00:00:00Z'},
    {kind:'message',role:'assistant',id:telegramId,text:'Reply to the Telegram request',position:20,next_position:30,timestamp:'2026-11-05T00:01:00Z',next:29,characters:29,more:false},
    {kind:'message',role:'assistant',id:longId,text:'Long part. '.repeat(1454)+'Lo',position:30,next_position:40,timestamp:'2026-11-05T00:02:00Z',next:16000,characters:40000,more:true}]);
  topicView.pending([{kind:'message',role:'user',id:'pending-input',text:'Still sending',pending:true}]);
  topicView.acknowledgements([{id:'handoff-ack:1:2',kind:'message',role:'assistant',text:'On it.',timestamp:'2026-11-05T00:00:30Z',handoff_acknowledgement:true}]);
  topicView.consoleReplies([{id:'console-reply:1:3',kind:'message',role:'assistant',text:'Finished in the console.'}]);
  await topicView.control.refresh('binding');
  topicView.byText('Busy work').click();await tick();
  const listens=()=>topicView.all().filter(node=>node.className==='session-message-listen');
  assert.equal(listens().length,2,'Only retained daimon replies offer Listen');
  const boxOf=id=>topicView.all().find(node=>node.dataset.event===id);
  assert.equal(boxOf('console-reply:1:3').children[1].textContent,'Finished in the console.');
  assert.equal(boxOf('console-reply:1:3').parentNode.children.at(-2).dataset.event,'console-reply:1:3');
  assert.equal(boxOf('console-reply:1:3').parentNode.children.at(-1).dataset.event,'pending-input');
  const controlOf=id=>boxOf(id).children.flatMap(child=>child.children).find(node=>node.className==='session-message-listen');
  assert(controlOf(telegramId)&&controlOf(longId));
  assert.equal(controlOf(longId).textContent,'Listen');assert.equal(controlOf(longId).attrs['aria-label'],'Listen Busy work');
  assert(boxOf(longId).children.some(child=>child.textContent==='Continue reading'),'A long reply stays paginated for reading');
  assert.equal(heard.length,0,'Rendering history requests no audio');
  controlOf(longId).click();
  assert.deepEqual(JSON.parse(JSON.stringify(heard[0])),{id:'session-message:b:30:'+longId,revision:'f'.repeat(64),kind:'session_message',label:'Busy work'},
    'Listen names the whole retained event, not the visible part');
  controlOf(telegramId).click();assert.equal(heard[1].id,'session-message:b:20:'+telegramId,'A reply to a Telegram request is heard the same way');
  listenStates.set(heard[0].id,'skip');topicView.control.syncListen();
  assert.equal(controlOf(longId).textContent,'Skip');assert.equal(controlOf(longId).attrs['aria-label'],'Skip Busy work');
  listenStates.set(heard[0].id,'resume');topicView.control.syncListen();assert.equal(controlOf(longId).textContent,'Resume audio');
  mayListen=false;topicView.control.syncListen();
  assert.equal(controlOf(longId).hidden,true,'Listen follows the existing permission');
  controlOf(longId).click();assert.equal(heard.length,2,'A hidden control cannot start audio');
  mayListen=true;topicView.control.syncListen();
  const stale=controlOf(longId);
  topicView.byLabel('Back to the conversation').click();
  stale.click();assert.equal(heard.length,2,'Leaving the topic retires its controls');
  const noPlayer=boot();await noPlayer.control.refresh('binding');noPlayer.byText('Busy work').click();await tick();
  assert.equal(noPlayer.all().filter(node=>node.className==='session-message-listen').every(node=>node.hidden),true,'Without the Listen permission no control is shown');

  // Paused goal, sleeping topic with/without kept work (EN & ES), and a failed
  // follow-up state/history read never hides already-loaded history.
  {
    const statesView=boot({sessionRows:row=>[
      {...row('p','Paused topic',7),fresh:true,execution:'idle',goal_state:'paused',goal_revision:5},
      {...row('st','Stopped core',10),fresh:true,execution:'idle',goal_state:'paused',stopped:true,human_action_pending:null,result_available:null,latest_reply:null},
      {...row('sw','Sleeping waiting',8),fresh:false,execution:'queued',goal_state:'unknown',sleeping:true,waiting_count:2},
      {...row('si','Sleeping quiet',9),fresh:false,execution:'unknown',goal_state:'unknown',sleeping:true,waiting_count:0},
      {...row('entry','Conversation',1),is_entry:true,destination:null,latest_reply:null},
    ]});
    await statesView.control.refresh('binding');
    const stateOf=(v,title)=>v.rows().find(r=>r.children[0].textContent===title).children[1].textContent;
    assert(stateOf(statesView,'Paused topic').includes('Goal paused'),stateOf(statesView,'Paused topic'));
    assert(stateOf(statesView,'Stopped core').includes('Stopped'),stateOf(statesView,'Stopped core'));
    assert(!stateOf(statesView,'Stopped core').includes('Needs you'),stateOf(statesView,'Stopped core'));
    assert(!stateOf(statesView,'Stopped core').includes('Result available'),stateOf(statesView,'Stopped core'));
    assert.equal(statesView.rows().find(r=>r.children[0].textContent==='Stopped core').children[2].children[0].disabled,true);
    assert(stateOf(statesView,'Sleeping waiting').includes('Asleep')&&stateOf(statesView,'Sleeping waiting').includes('waiting to open'),
      stateOf(statesView,'Sleeping waiting'));
    assert(!stateOf(statesView,'Sleeping waiting').includes('Waiting to start'),stateOf(statesView,'Sleeping waiting'));
    assert.equal(stateOf(statesView,'Sleeping quiet'),'◌ Asleep');
    // Spanish copy for the same states.
    const esView=boot({lang:'es-AR',sessionRows:row=>[
      {...row('p','Tema pausado',7),fresh:true,execution:'idle',goal_state:'paused',goal_revision:5},
      {...row('st','Tema detenido',10),fresh:true,execution:'idle',goal_state:'absent',stopped:true},
      {...row('sw','Tema dormido',8),fresh:false,execution:'queued',goal_state:'unknown',sleeping:true,waiting_count:1},
      {...row('entry','Conversation',1),is_entry:true,destination:null,latest_reply:null},
    ]});
    await esView.control.refresh('binding');
    assert(stateOf(esView,'Tema pausado').includes('Objetivo pausado'),stateOf(esView,'Tema pausado'));
    assert(stateOf(esView,'Tema detenido').includes('Detenido'),stateOf(esView,'Tema detenido'));
    assert(stateOf(esView,'Tema dormido').includes('Dormido')&&stateOf(esView,'Tema dormido').includes('abrir'),
      stateOf(esView,'Tema dormido'));
    // Once history has loaded, a failed state or follow-up history read keeps
    // the loaded messages visible and never says "Conversation unavailable".
    statesView.byText('Paused topic').click();await tick();
    assert(statesView.root.textContent.includes('Retained answer'));
    statesView.failHistory(503);
    statesView.failWorkspace(true);
    await statesView.control.refresh('binding');await tick();
    statesView.control.observeSubmission(statesView.reference(7));await tick();
    const log=statesView.all().find(n=>n.className==='session-messages');
    assert(log.children.some(box=>box.textContent.includes('Retained answer')),'Loaded history stays visible');
    const histStatus=statesView.all().find(n=>n.className==='session-history-status');
    assert(!histStatus.textContent.includes('Conversation unavailable'),histStatus.textContent);
  }
  // Refused while a list is being read: with a 403 only this panel closes, and the
  // old list opens nothing; a 401 is of the whole page, which ends itself.
  for(const [status,ends] of [[403,false],[401,false],[401,true]]){
    const asked=[],view=boot({denied:error=>{asked.push(error.status);return ends;}});
    await view.control.refresh('binding');const release=view.holdList(),list=view.control.refresh('binding');
    view.failHistory(status);view.byText('Busy work').click();await tick();await tick();
    assert.deepEqual(asked,status===401?[401]:[]);if(ends)continue;
    const reads=view.reads.length;assert.equal(view.rows().length,0);
    release();await list;await tick();
    assert.equal(view.rows().length,0,'An old list does not open the closed panel');
    assert.equal(view.control.canSend(),false);assert.equal(view.reads.length,reads);
  }
  console.log('Session workspace: exact reply, pin/expand/Back, stale generation, late history, technical view, audio and grant loss passed.');
})().catch(error=>{console.error(error);process.exitCode=1;});
