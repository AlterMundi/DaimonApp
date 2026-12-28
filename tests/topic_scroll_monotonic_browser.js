/* Local qualification (not run in CI, like the other Chromium checks): a
 * selected topic of the standalone conversation must never jump against the
 * reader's scroll direction. It serves the shipped shell and assets with a long
 * synthetic integrator stream (no provider, native or audio call), opens one
 * topic and scrolls it steadily up and then down with wheel steps and with
 * trackpad gestures (finger drags at phone size), while new events arrive and the
 * conversation refreshes. Every animation frame records where the messages in
 * view are; a message moving against the scroll direction, or the view
 * landing on messages unrelated to the previous frame, is a reverse jump.
 * PLAYWRIGHT_MODULE and CHROMIUM select a local Playwright and browser;
 * DASHBOARD_WEB selects the assets (to compare two checkouts);
 * QUALIFICATION_SIZES selects viewports (default 1366x768,1920x1080,390x844);
 * QUALIFICATION_SMOOTH=0 disables Chromium's animated wheel scrolling. */
const fs=require('node:fs'),path=require('node:path'),http=require('node:http'),assert=require('node:assert/strict');
const {chromium}=require(process.env.PLAYWRIGHT_MODULE||'playwright');
const publicRoot=path.resolve(process.env.DASHBOARD_WEB||path.join(__dirname,'../dashboard/web'));
const binding='a'.repeat(64),revision='b'.repeat(64),now=Date.now()/1000,topic='1'.repeat(24),other='2'.repeat(24);
const sessions=[
 {id:topic,title:'Harmonic Flow',audio_key:'100:7',destination:{source:'session:7',revision},fresh:true,execution:'idle',goal_state:'absent',last_activity_at:now},
 {id:other,title:'Moia Trek Bridge',audio_key:'100:8',destination:{source:'session:8',revision},fresh:true,execution:'working',goal_state:'active',last_activity_at:now-600},
 {id:'3'.repeat(24),title:'Conversation',audio_key:'100:1',destination:null,is_entry:true,fresh:true,execution:'idle',goal_state:'absent',last_activity_at:now}];
const events=[];let seq=0,turns=0;
const add=(where,kind,source,key,text,doc)=>events.push({seq:++seq,topic:where,session_id:where==='entry'?null:where,kind,source,key,at:new Date(Date.UTC(2026,11,1)+seq*20000).toISOString(),text,doc});
const words='el despeje del rotor y el registro grave con la fuente de banco a cinco voltios '.split(' ');
const prose=(n,size)=>Array.from({length:size},(_,i)=>words[(n*7+i)%words.length]).join(' ');
function turn(where){
 const n=turns++,id='in-'+n,local=10000+n;
 add(where,'original','interaction_sources',id,'Pregunta '+n+': '+prose(n,6+n%17),{channel:'web',role:'human',input_id:id});
 add(where,'status','interaction_instructions',id+':accepted',null,{input_id:id,phase:'accepted',local_turn:local});
 const fence='\u0060'.repeat(3);
 const body='Respuesta '+n+'\n\n'+prose(n,20+(n*37)%160)+(n%3?'\n\n- uno\n- dos\n- tres':'\n\n'+fence+'\ncode '+n+'\n'+fence)+(n%5?'':'\n\n'+prose(n+1,120));
 add(where,'reply','interaction_native_messages','t:'+local,body,{local_turn:local,item:'item-'+local});
 add(where,'status','turns',local+':completed',null,{local_turn:local,status:'completed'});
}
// About 900 turns in the selected topic among 9000 in the whole stream.
for(let n=0;n<9000;n++)turn(n%10===0?topic:n%10<4?'entry':other);
const server=http.createServer((req,res)=>{
 const url=new URL(req.url,'http://fixture.invalid');
 const json=(v,status=200)=>{res.writeHead(status,{'content-type':'application/json','cache-control':'no-store'});res.end(JSON.stringify(v));};
 if(url.pathname==='/fixture/arrive'){for(let n=0;n<3;n++)turn(n?other:topic);return json({seq});}
 if(url.pathname.startsWith('/api/')){
  const route=url.pathname.slice(5);
  if(route==='interaction/access')return json({csrf:'fixture-csrf',label:'Reader'});
  if(route==='interaction/sessions')return json({schema:'daimon.session-workspace/v1',sessions});
  if(route==='gateway/v1/stream'){
   if(url.searchParams.has('before')){const before=Number(url.searchParams.get('before'));const topic=url.searchParams.get('topic'),older=events.filter(e=>(!before||e.seq<before)&&(!topic||e.topic===topic));const items=older.slice(-256);
    return json({schema:'daimon.gateway-stream/v1',items,after:items.at(-1)?.seq??0,more:(items.at(-1)?.seq??0)<seq,before:items[0]?.seq??0,earlier:older.length>items.length,...(topic?{topic}:{})});}
   const after=Number(url.searchParams.get('after')||0),items=events.filter(e=>e.seq>after).slice(0,256);
   return json({schema:'daimon.gateway-stream/v1',items,after:items.at(-1)?.seq??after,more:items.length===256});
  }
  if(route.startsWith('interaction/sessions/'))return json({schema:'daimon.session-view/v1',revision:'c'.repeat(64),before:0,after:0,has_earlier:false,more:false,items:[]});
  if(route==='interaction')return json({binding,csrf:'fixture-csrf',items:[],cursor:{delivery:0,native:0,matrix:0},newest:{delivery:0,native:0,matrix:0},more:false,can_reply_updates:true,can_speak:false,activity:{connected:true,sessions:[],observed_at:now},goal_controls:{binding,items:[],cursor:0,more:false}});
  if(route==='interaction/alerts')return json({state:'available',producers:[],incidents:[],csrf:'fixture-csrf'});
  if(route==='interaction/sonic')return json({configured:false,connected:true,sources:[]});
  if(route==='interaction/events'){res.writeHead(200,{'content-type':'text/event-stream'});res.write(': synthetic fixture\n\n');return;}
  if(route==='interaction/voice/gpt-live/visits'||route==='interaction/voice/codex/visits')return json({visits:[],more:false,before:null});
  return json({binding,csrf:'fixture-csrf',items:[],cursor:0,newest:0,more:false,schema:route==='interaction/telegram-inputs'?'telecodex.telegram-input-list/v1':undefined});
 }
 const name=url.pathname.startsWith('/assets/avatar-workshop/')?url.pathname.slice('/assets/'.length):url.pathname.startsWith('/assets/')?path.basename(url.pathname):'index.html';
 const file=path.resolve(publicRoot,name);if(!file.startsWith(publicRoot+path.sep)||!fs.existsSync(file)){res.writeHead(404);return res.end();}
 let body=fs.readFileSync(file);
 if(name==='index.html')body=body.toString().replace('<html lang="en">','<html lang="en" data-shared-auth="true" data-style-policy="authored">').replace('    <script src="https://telegram.org/js/telegram-web-app.js" defer></script>','').replace('<body>','<body class="conversation-mode standalone-conversation">');
 res.writeHead(200,{'content-type':name.endsWith('.js')?'application/javascript':name.endsWith('.css')?'text/css':name.endsWith('.woff2')?'font/woff2':name.endsWith('.json')?'application/json':'text/html'});res.end(body);
});
// In the page: every frame, where the messages in view are.
const monitor=()=>{
 const log=document.querySelector('.session-messages');window.frames_=[];window.monitorOn=true;
 const sample=()=>{
  if(!window.monitorOn)return;
  // Every message of the window, in view or not, so that a fast fling that
  // moves farther than the view in one frame still has a common reference.
  const top=log.getBoundingClientRect().top,boxes={};
  for(const child of log.children)boxes[child.dataset.event]=child.getBoundingClientRect().top-top;
  window.frames_.push({t:performance.now(),dir:window.scrollDirection,scrollTop:log.scrollTop,boxes,first:log.firstElementChild?.dataset.event,count:log.children.length});
  requestAnimationFrame(sample);
 };requestAnimationFrame(sample);
};
function reverseJumps(frames){
 const jumps=[];
 for(let i=1;i<frames.length;i++){
  const a=frames[i-1],b=frames[i];if(!a.dir||a.dir!==b.dir)continue;
  const common=Object.keys(a.boxes).filter(id=>id in b.boxes);
  if(!Object.keys(a.boxes).length||!Object.keys(b.boxes).length)continue;
  if(!common.length){jumps.push({frame:i,dir:b.dir,kind:'lost',scrollTop:[a.scrollTop,b.scrollTop],first:[a.first,b.first]});continue;}
  // The message nearest the top of the view in the earlier frame.
  const ref=common.reduce((best,id)=>Math.abs(a.boxes[id])<Math.abs(a.boxes[best])?id:best,common[0]);
  const delta=b.boxes[ref]-a.boxes[ref];
  // Scrolling up moves the messages down (delta >= 0); down moves them up.
  if(b.dir==='up'?delta<-2:delta>2)jumps.push({frame:i,dir:b.dir,kind:'reverse',delta:Math.round(delta),scrollTop:[a.scrollTop,b.scrollTop],first:[a.first,b.first],count:[a.count,b.count]});
 }
 return jumps;
}
const wheelSteps=Number(process.env.QUALIFICATION_WHEEL_STEPS||700),gestures=Number(process.env.QUALIFICATION_GESTURES||80);
const sizes=(process.env.QUALIFICATION_SIZES||'1366x768,1920x1080,390x844').split(',').map(v=>v.split('x').map(Number));
(async()=>{let browser;const report={web:publicRoot,smooth:process.env.QUALIFICATION_SMOOTH!=='0',viewports:[]},errors=[];
 try{
  await new Promise(resolve=>server.listen(0,'127.0.0.1',resolve));const origin='http://127.0.0.1:'+server.address().port;
  browser=await chromium.launch({executablePath:process.env.CHROMIUM||'/usr/bin/chromium',headless:true,
   args:['--no-sandbox','--mute-audio',...(report.smooth?['--enable-smooth-scrolling']:['--disable-smooth-scrolling'])]});
  for(const [width,height] of sizes){
   const mobile=width<600;
   const context=await browser.newContext({viewport:{width,height},hasTouch:mobile,isMobile:mobile,deviceScaleFactor:mobile?3:1});
   await context.route('**/*',route=>new URL(route.request().url()).origin===origin?route.continue():route.abort());
   const page=await context.newPage();page.on('pageerror',error=>errors.push(String(error)));
   await page.goto(origin+'/?view=conversation&client=standalone',{waitUntil:'load'});
   await page.waitForSelector('.session-workspace',{state:'attached',timeout:15000});
   const toggle=page.locator('.session-workspace-toolbar button[aria-controls="session-rail"], .conversation-command-rail button[aria-controls="session-rail"]').first();
   await page.waitForFunction(()=>document.querySelector('.session-rail')?.textContent.includes('Harmonic Flow'),{},{timeout:15000}).catch(()=>{});
   if(!(await page.locator('.session-rail').isVisible()))await toggle.click();
   await page.locator('.session-rail').getByText('Harmonic Flow').first().click();
   await page.waitForFunction(()=>document.querySelector('.session-messages')?.children.length>=40,{},{timeout:30000});
   await page.waitForTimeout(1500);
   const cdp=await context.newCDPSession(page);
   const box=await page.evaluate(()=>{const r=document.querySelector('.session-messages').getBoundingClientRect();return {x:r.x+r.width/2,y:r.y+r.height/2,height:r.height};});
   await page.evaluate(monitor);
   // A finger drag (Chromium turns it into scrolling, with its fling).
   const drag=async distance=>{
    const steps=12,from=box.y-distance/2;
    await cdp.send('Input.dispatchTouchEvent',{type:'touchStart',touchPoints:[{x:box.x,y:from}]});
    for(let i=1;i<=steps;i++){await cdp.send('Input.dispatchTouchEvent',{type:'touchMove',touchPoints:[{x:box.x,y:from+distance*i/steps}]});await page.waitForTimeout(8);}
    await cdp.send('Input.dispatchTouchEvent',{type:'touchEnd',touchPoints:[]});
   };
   const gesture=distance=>mobile?drag(distance):cdp.send('Input.synthesizeScrollGesture',{x:Math.round(box.x),y:Math.round(box.y),yDistance:Math.round(distance),speed:1600,gestureSourceType:'mouse',preventFling:false});
   const row={size:width+'x'+height,log_height:Math.round(box.height),phases:[]};
   // A message above the view grows late (as when its text or controls
   // finish rendering); what is in view must not move.
   const grow=()=>page.evaluate(()=>{
    const log=document.querySelector('.session-messages'),top=log.getBoundingClientRect().top;
    const above=[...log.children].filter(child=>child.getBoundingClientRect().bottom<top-40).at(-1);
    if(above){const late=document.createElement('p');late.textContent='Late layout line';late.style.margin='0';late.style.height='37px';above.append(late);}
   });
   const arrive=async()=>{await page.evaluate(async()=>{await fetch('/fixture/arrive');document.querySelector('#conversation-refresh')?.click();});};
   for(const [dir,sign] of [['up',-1],['down',1]]){
    // A fling may still be moving the view: the next direction starts once it has stopped.
    await page.waitForFunction(()=>new Promise(resolve=>{const log=document.querySelector('.session-messages');let last=log.scrollTop,still=0;const tick=()=>{if(log.scrollTop===last){if(++still>=20)return resolve(true);}else{still=0;last=log.scrollTop;}requestAnimationFrame(tick);};tick();}),null,{timeout:15000});
    await page.evaluate(dir=>{window.scrollDirection=dir;},dir);
    const start=await page.evaluate(()=>({first:document.querySelector('.session-messages').firstElementChild?.dataset.event}));
    // Wheel: notched steps at a steady pace.
    if(!mobile){await page.mouse.move(box.x,box.y);for(let n=0;n<wheelSteps;n++){await page.mouse.wheel(0,sign*100);await page.waitForTimeout(25);if(n%60===30)await arrive();if(n%40===20)await grow();}}
    // Trackpad/touch: continuous gestures.
    for(let n=0;n<gestures;n++){
     await gesture(-sign*box.height*.6);await page.waitForTimeout(mobile?250:0);
     if(n%15===7)await arrive();if(n%10===4)await grow();
    }
    await page.waitForTimeout(600);
    const end=await page.evaluate(()=>({first:document.querySelector('.session-messages').firstElementChild?.dataset.event,top:document.querySelector('.session-messages').scrollTop}));
    row.phases.push({dir,start,end});
   }
   // Reading just above the latest message while a reply arrives: the view
   // stays where the reader moved it.
   await page.waitForTimeout(1500);
   await page.evaluate(()=>{window.scrollDirection='up';});
   for(let n=0;n<6;n++){
    if(mobile)await drag(30);else await page.mouse.wheel(0,-30);
    await page.waitForTimeout(120);await arrive();await page.waitForTimeout(250);
   }
   await page.evaluate(()=>{window.monitorOn=false;window.scrollDirection=undefined;});
   const frames=await page.evaluate(()=>window.frames_);
   const jumps=reverseJumps(frames);
   row.frames=frames.length;row.reverse_jumps=jumps.length;row.sample=jumps.slice(0,6);
   row.windows=frames.reduce((n,f,i)=>n+(i&&f.first!==frames[i-1].first?1:0),0);
   report.viewports.push(row);
   await context.close();
  }
  report.errors=errors;
  console.log(JSON.stringify(report,null,1));
  for(const row of report.viewports){assert(row.windows>0,row.size+': the scroll pages the topic window');assert.equal(row.reverse_jumps,0,row.size+': no message moves against the scroll direction');}
  assert.deepEqual(errors,[]);
 }catch(error){console.error(error);process.exitCode=1;}
 finally{await browser?.close();server.close();}
})();
