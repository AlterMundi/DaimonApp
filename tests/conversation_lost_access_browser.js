/* Losing access in Chromium, with the whole page (app.js, shared sign-in) and synthetic data only.
 * PLAYWRIGHT_MODULE and CHROMIUM may point at a local install. */
const http=require('node:http'),fs=require('node:fs'),path=require('node:path'),assert=require('node:assert/strict');
const {chromium}=require(process.env.PLAYWRIGHT_MODULE||'playwright');
const web=process.env.DASHBOARD_WEB||path.join(__dirname,'..','dashboard','web');
const owner='a'.repeat(64),visit='12345678-1234-4234-8234-123456789012';
const state={signed:true,deny:undefined,reads:[],held:[],hold:undefined,slowHome:0,codex:false,binding:'b'.repeat(64),draft:{revision:0,text:''},sentDrafts:true,home:0};
const topic={id:'topic',title:'Busy work',audio_key:'100:7',destination:{source:'session:7',revision:'a'.repeat(64)},latest_reply:{source:'session:7/42',revision:'a'.repeat(64)},fresh:true,execution:'idle',goal_state:'absent',last_activity_at:Date.now()/1000};
const json=(res,value,status=200)=>{res.writeHead(status,{'Content-Type':'application/json'});res.end(JSON.stringify(value));};
let origin,elsewhere,parent;
const server=http.createServer((req,res)=>{
  const url=new URL(req.url,'http://x'),u=url.pathname;
  if(u==='/'){let s=fs.readFileSync(path.join(web,'index.html'),'utf8').replace(/\s*<script src="https:\/\/telegram.org[^\n]*<\/script>/,'')
    .replace('<html lang="en"',`<html lang="en" data-shared-auth="true"${url.searchParams.has('surface')?` data-surface-parent="${parent}" data-surface-visit="${visit}"`:''}`)
    .replace('<body>','<body class="conversation-mode standalone-conversation">').replace(/(\s*)(<script src="assets\/app.js")/,'$1<script src="/access-client.js" defer></script>$1$2');
    state.home++;return void setTimeout(()=>{state.served=state.reads.length;res.writeHead(200,{'Content-Type':'text/html'});res.end(s);},state.slowHome);}
  if(u==='/access-client.js'){res.writeHead(200,{'Content-Type':'text/javascript'});return res.end(`window.DaimonHomeAccess={createClient:()=>({signIn:async()=>{if(window.top!==window)throw Error('top');location.assign(${JSON.stringify(elsewhere)}+'/?back='+encodeURIComponent(location.href));return {status:'redirecting'};}})};`);}
  if(u.startsWith('/assets/')){try{const p=path.join(web,u.slice(8)),b=fs.readFileSync(p);res.writeHead(200,{'Content-Type':p.endsWith('.js')?'text/javascript':p.endsWith('.css')?'text/css':'application/octet-stream'});return res.end(b);}catch{res.writeHead(404);return res.end();}}
  const api=u.replace(/^\/api\//,'');state.reads.push(api);
  // A held answer leaves whole when the test lets it go, with the status it is given.
  if(state.hold?.test(api)){state.held.push({api,go:status=>status?json(res,{detail:'No'},status):answer(req,res,url,api)});return;}
  answer(req,res,url,api);
});
function answer(req,res,url,api){
  if(!state.signed)return json(res,{detail:'Sign in'},401);
  if(api==='interaction/access')return json(res,{csrf:'fixture',label:'Fixture',actor_ref:'human:fixture:one'});
  if(state.deny?.route.test(api))return json(res,{detail:'No'},state.deny.status);
  if(api==='interaction/events'){res.writeHead(200,{'Content-Type':'text/event-stream'});return res.write(': open\n\n');}
  let body='';req.on('data',c=>body+=c);req.on('end',()=>{
    if(api==='interaction/draft'){if(!state.sentDrafts)return json(res,{},503);const v=JSON.parse(body);if(v.revision===state.draft.revision)state.draft={revision:v.revision+1,text:v.text};return json(res,state.draft);}
    if(api==='gateway/v1/originals'&&req.method==='POST')return json(res,{},503);
    if(api==='gateway/v1/originals')return json(res,{binding:state.binding,csrf:'fixture',more:false,items:[],entry_binding:[100,{chat_id:100,thread_id:3},28,'fixture'],...(url.searchParams.has('draft')?{conversation_draft:{...state.draft,owner}}:{})});
    if(api.startsWith('gateway/v1/originals/'))return json(res,{},503);
    if(api==='interaction')return json(res,{binding:state.binding,csrf:'fixture',more:false,newest:{delivery:0,native:8},can_speak:true,can_listen:true,can_transcribe:true,can_record:true,can_converse_codex:state.codex,goal_controls:[],items:[{id:'native:8',kind:'integrator_answer',label:'Fixture',sequence:8,revision:'a'.repeat(64),preview:'Shown before',observed_at:'2026-11-25T01:00:00Z',current:true,native_binding_current:true,text_characters:12}]});
    if(api==='interaction/sessions')return json(res,{schema:'daimon.session-workspace/v1',truncated:false,sessions:[topic]});
    if(api.startsWith('interaction/sessions/'))return json(res,{schema:'daimon.session-view/v1',session:topic.id,revision:'f'.repeat(64),before:50,after:150,has_earlier:false,more:false,items:[{kind:'message',role:'assistant',text:'Topic answer',id:'e'.repeat(32),position:50,next_position:150,timestamp:'2026-11-05T01:00:00Z',more:false}]});
    if(api==='voice/codex/visits')return json(res,{visits:[],more:false,before:null});
    json(res,{binding:state.binding,csrf:'fixture',items:[],more:false,cursor:0});
  });
}
const other=http.createServer((req,res)=>{const back=new URL(req.url,'http://x').searchParams.get('back');res.writeHead(200,{'Content-Type':'text/html'});
  res.end(back?`<title>Sign in</title><a id="in" href="${back.replace(/&/g,'&amp;').replace(/"/g,'')}">in</a>`:`<title>World</title><iframe style="width:100%;height:700px" src="${origin}/?view=conversation&client=standalone&surface=holodeck"></iframe>
  <script>window.ready=[];addEventListener('message',e=>{if(e.data?.type==='ready')ready.push(e.data.channel);});</script>`);});

const until=async(what,test,ms=15000)=>{const end=Date.now()+ms;for(;;){const value=await test();if(value)return value;if(Date.now()>end)throw Error('Waited for '+what);await new Promise(r=>setTimeout(r,20));}};
const names=()=>state.held.map(h=>h.api);
const take=route=>{const at=state.held.findIndex(h=>route.test(h.api));assert(at>=0,`${route} is not among ${names()}`);return state.held.splice(at,1)[0];};
(async()=>{
  for(const s of [server,other])await new Promise(r=>s.listen(0,'127.0.0.1',r));
  origin='http://127.0.0.1:'+server.address().port;elsewhere=parent='http://127.0.0.1:'+other.address().port;
  const browser=await chromium.launch({executablePath:process.env.CHROMIUM||undefined,args:['--no-sandbox']}),failures=[];
  const url=origin+'/?view=conversation&client=standalone',reply='[data-source-id="native:8"]';
  const shown=frame=>frame.locator(reply).waitFor({timeout:15000});
  const signedOut=page=>page.waitForFunction("document.title==='Sign in'",null,{timeout:8000});
  async function fresh(run,init){
    Object.assign(state,{signed:true,deny:undefined,reads:[],held:[],hold:undefined,slowHome:0,codex:false,binding:'b'.repeat(64),draft:{revision:0,text:''},sentDrafts:true});
    const context=await browser.newContext();if(init)await context.addInitScript(init);
    try{return await run(await context.newPage(),context);}finally{for(const h of state.held)h.go();await context.close();}
  }
  const test=async(name,run,init)=>{try{await fresh(run,init);console.log('ok  ',name);}catch(error){failures.push(name);console.log('FAIL',name,'\n    ',String(error.message).split('\n').slice(0,6).join('\n     '));}};
  const quiet=async page=>{await page.goto(url);await shown(page);await until('a still page',async()=>{const n=state.reads.length;await page.waitForTimeout(500);return n===state.reads.length;});};
  const round=page=>page.evaluate("void conversationView.refresh(true)");
  // The access is refused while other answers are on their way. The next page is
  // kept waiting, so what the old one still does is all there is to see.
  async function ends(page,refuse,late=()=>{while(state.held.length)state.held.shift().go();}){
    const home=state.home,reads=state.reads.length;
    // What the old page holds after each change of its body, told as it happens.
    const drawn=[];await page.exposeFunction('drew',text=>{drawn.push(text);});
    await page.evaluate("void new MutationObserver(()=>drew(document.body.innerHTML.trim())).observe(document.body,{childList:true,subtree:true,characterData:true})");
    state.signed=false;state.slowHome=700;await refuse();
    await until('the page to load again',()=>state.home>home,4000);
    late();await signedOut(page);
    assert.equal(state.home,home+1,'It loads again once');
    // The access itself may be asked once more before a 401 is believed.
    assert.deepEqual(state.reads.slice(reads,state.served).filter(read=>read!=='interaction/access'),[],'Something is read after the end');
    assert(drawn.length&&drawn.at(-1)==='','The page is emptied');
    assert(drawn.slice(drawn.indexOf('')).every(text=>!text),'Something is drawn after the end');
    state.hold=undefined;
  }
  const back=async page=>{state.slowHome=0;state.signed=true;await page.click('#in');await shown(page);};

  for(const status of [401,403])for(const first of [/^gateway\/v1\/originals$/,/^interaction$/])
    await test(`Reply 9: ${status} from ${first.source} before the other answer`,async page=>{
      await quiet(page);state.hold=/^(gateway\/v1\/originals|interaction|interaction\/sessions)$/;await round(page);
      await until('both reads',()=>names().includes('interaction')&&names().includes('gateway/v1/originals'));
      await ends(page,()=>take(first).go(status));
    });
  await test('Reply 9: the access expires with both answers on their way',async page=>{
    await quiet(page);state.hold=/^(gateway\/v1\/originals|interaction|interaction\/sessions)$/;await round(page);
    await until('both reads',()=>names().includes('interaction')&&names().includes('gateway/v1/originals'));
    await ends(page,()=>page.evaluate("void conversationView.unauthenticated()"));
  });

  const openTopic=async page=>{await page.locator('button',{hasText:'Busy work'}).first().evaluate(b=>b.click());await page.getByText('Topic answer').first().waitFor({timeout:8000,state:'attached'});};
  await test('Topics: an old list after a 401 of the same access',async page=>{
    await quiet(page);state.hold=/^interaction\/sessions/;await round(page);await until('the list',()=>names().includes('interaction/sessions'));
    await page.locator('button',{hasText:'Busy work'}).first().evaluate(b=>b.click());
    await until('the history',()=>names().includes('interaction/sessions/topic'));
    await ends(page,()=>take(/topic$/).go(401));
  });
  await test('Topics: an old list after a 403 of the panel alone',async page=>{
    await quiet(page);state.hold=/^interaction\/sessions/;await round(page);await until('the list',()=>names().includes('interaction/sessions'));
    await page.locator('button',{hasText:'Busy work'}).first().evaluate(b=>b.click());
    await until('the history',()=>names().includes('interaction/sessions/topic'));
    const home=state.home,rows=page.locator('.session-rail button',{hasText:'Busy work'});assert(await rows.count()>0,'The panel had its row');
    take(/topic$/).go(403);await until('the panel to close',async()=>await rows.count()===0,4000);
    const reads=state.reads.length;take(/^interaction\/sessions$/).go();await page.waitForTimeout(400);
    assert.equal(await rows.count(),0,'The old list is not drawn');
    assert.deepEqual(state.reads.slice(reads).filter(r=>r.startsWith('interaction/sessions')),[]);
    assert.equal(state.home,home,'The conversation stays');assert.equal(await page.locator(reply).count(),1);
  });

  for(const late of [undefined,403])await test(`Listening to a Topic: its part comes ${late||'whole'} after the end`,async page=>{
    await quiet(page);await openTopic(page);state.hold=/^interaction\/(audio|part)$/;
    await page.locator('.session-message-listen').first().evaluate(b=>b.click());await until('the audio',()=>names().includes('interaction/audio'));
    await round(page);await until('the part',()=>names().includes('interaction/part'));
    await ends(page,()=>page.evaluate("void conversationView.unauthenticated()"),()=>{while(state.held.length)state.held.shift().go(late);});
  });

  const recordings=()=>{let voice;window.letRecordings=()=>{};Object.defineProperty(window,'VoiceInput',{configurable:true,get:()=>voice,set:value=>{
    voice={...value,recoveryStore:(...args)=>{const store=value.recoveryStore(...args);return {...store,list:async()=>{if(window.holdRecordings)await new Promise(r=>{window.letRecordings=r;window.heldRecordings=true;});return store.list();}};}};}});
    window.holdRecordings=true;};
  await test('Codex visits: nothing is asked after the end',async page=>{
    state.codex=true;await page.goto(url);await shown(page);await page.waitForFunction('window.heldRecordings',null,{timeout:8000});await page.waitForTimeout(600);
    assert(!state.reads.includes('voice/codex/visits'));
    await ends(page,()=>page.evaluate("void conversationView.unauthenticated();letRecordings()"));
    assert(!state.reads.includes('voice/codex/visits'));
  },recordings);

  await test('The draft, the unconfirmed message and the recording come back',async page=>{
    await quiet(page);const field=page.locator('#conversation-message'),at=page.url();
    state.sentDrafts=false;await field.fill('Unconfirmed original');await page.locator('#conversation-compose').evaluate(f=>f.requestSubmit());
    await page.locator('.reply-pending-notice').first().waitFor({timeout:8000});
    await page.evaluate(async b=>{const blob=new Blob([new Uint8Array(4000)],{type:'audio/webm'});await VoiceInput.recoveryStore().put({id:crypto.randomUUID(),binding:b,blob,mime:'audio/webm',audio_sha256:'c'.repeat(64)});},state.binding);
    await field.fill('Borrador sin enviar ñ 🧭');
    state.signed=false;await round(page);await signedOut(page);await back(page);
    await until('the draft',async()=>await field.inputValue()==='Borrador sin enviar ñ 🧭',5000);
    assert.equal(await page.locator('.reply-pending-notice').count(),1);assert.equal(page.url(),at);
    assert.deepEqual(await page.evaluate(async()=>(await VoiceInput.recoveryStore().list()).map(v=>v.blob.size)),[4000]);
    await until('the recording offered',async()=>await page.locator('#conversation-talk').getAttribute('title')==='Retry sending the same recording',5000);
  });
  await test('Another conversation behind the same access: the page stays',async page=>{
    await quiet(page);const home=state.home;await page.evaluate("window.oldPage=true");
    state.binding='c'.repeat(64);const reads=state.reads.length;await round(page);
    await until('its read',()=>state.reads.length>reads);await page.waitForTimeout(800);
    assert.equal(state.home,home);assert.equal(await page.evaluate("window.oldPage"),true);await shown(page);
  });
  await test('Refused before it showed anything: it does not load for ever',async page=>{
    state.deny={route:/^(interaction|gateway\/v1\/originals)$/,status:403};const home=state.home;
    await page.goto(url);await page.waitForTimeout(2500);assert.equal(state.home,home+1);
  });
  await test('Holodeck: the frame returns to its entrance and the world stays',async page=>{
    await page.goto(elsewhere);const frame=()=>page.frames()[1];await shown(frame());await page.waitForFunction('ready.length>0');
    await page.evaluate("window.oldWorld=true");state.sentDrafts=false;await frame().locator('#conversation-message').fill('Desde el mundo');
    state.signed=false;await round(frame());const enter=()=>frame().getByRole('button',{name:'Sign in'});
    await until('the entrance',async()=>await enter().count().catch(()=>0)===1,8000);
    assert.equal(await frame().locator('[data-source-id]').count(),0);
    state.signed=true;await enter().click();await shown(frame());
    await until('the draft',async()=>await frame().locator('#conversation-message').inputValue()==='Desde el mundo',5000);
    assert.equal(await page.evaluate("oldWorld"),true);assert.equal(new Set(await page.evaluate("ready")).size,2,'A new channel');
  });
  await browser.close();for(const s of [server,other]){s.closeAllConnections();s.close();}
  console.log(failures.length?`${failures.length} failed`:'Lost access: the page ends, nothing old is read or drawn, and the unsent work comes back.');
  process.exitCode=failures.length?1:0;
})().catch(error=>{console.error(error);process.exit(1);});
