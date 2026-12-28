/* Local qualification (not run in CI, like the other Chromium checks): the
 * standalone conversation's side-rail layout in Chromium with the shipped
 * shell/assets and synthetic API fixtures only (no provider, native or audio
 * call). For each viewport it opens the general conversation and one selected
 * topic, saves screenshots and reports the share of the height the history
 * gets. PLAYWRIGHT_MODULE and CHROMIUM select a local Playwright and browser;
 * DASHBOARD_WEB selects the assets (to compare two checkouts);
 * QUALIFICATION_OUTPUT is a new absolute directory. */
const fs=require('node:fs'),path=require('node:path'),http=require('node:http'),assert=require('node:assert/strict');
const {chromium}=require(process.env.PLAYWRIGHT_MODULE||'playwright');
const output=process.env.QUALIFICATION_OUTPUT;assert(output&&path.isAbsolute(output)&&!fs.existsSync(output),'QUALIFICATION_OUTPUT: a new absolute directory');fs.mkdirSync(output,{recursive:true,mode:0o700});
const publicRoot=path.resolve(process.env.DASHBOARD_WEB||path.join(__dirname,'../dashboard/web'));
const binding='a'.repeat(64),revision='b'.repeat(64),errors=[];
const now=Date.now()/1000;
const sessions=[
 {id:'1'.repeat(24),title:'Harmonic Flow',audio_key:'100:7',destination:{source:'session:7',revision},fresh:true,execution:'idle',goal_state:'absent',last_activity_at:now,runtime:{harness:'claude',model:'claude-opus-5-5',effort:'medium',weekly_available_percent:98,weekly_resets_at:now+5*86400+23*3600}},
 {id:'2'.repeat(24),title:'Moia Trek Bridge · Escenas y referencias',audio_key:'100:8',destination:{source:'session:8',revision},fresh:true,execution:'working',goal_state:'active',last_activity_at:now-600},
 {id:'3'.repeat(24),title:'Conversation',audio_key:'100:1',destination:null,is_entry:true,fresh:true,execution:'idle',goal_state:'absent',last_activity_at:now,runtime:{harness:'codex',model:'gpt-6.2-sol',effort:'medium',weekly_available_percent:63,weekly_resets_at:now+2*86400}}];
const events=[];let seq=0;
const add=(topic,kind,source,key,text,doc)=>events.push({seq:++seq,topic,session_id:topic==='entry'?null:topic,kind,source,key,at:new Date(Date.UTC(2026,11,7,20)+seq*60000).toISOString(),text,doc});
const talk=[
 ['¿Cómo queda el despeje del rotor y el registro grave si lo probamos primero alimentado directo por USB?','Ajusté las tolerancias del cuerpo principal para la impresión de prueba. Si el eje viene bastante descentrado, subo la separación a 0,3 mm. Con solo los 5 V del USB, el grave queda en unos 36,5 Hz en vez de 40,4.\n\n1. **¿Cómo vas a alimentar la placa?** con la batería del kit o con una fuente.\n2. **¿Le agrego trabas a los tapones de registro antes de imprimir?** o probamos primero el sonido.'],
 ['Probemos primero el sonido sin trabas así iteramos más rápido; alimentación con fuente de banco a 5 V estables.','Perfecto. Dejo los tapones lisos con ajuste deslizante de 0,25 mm y preparo el STL listo para laminar.'],
 ['¿Y el soporte del eje? ¿Lo imprimimos en PETG o alcanza con PLA?','Para la primera prueba alcanza con PLA: la carga es baja y el calor del motor no llega a 50 °C. Si después lo dejamos sonando horas, paso a PETG.'],
];
for(const topic of [sessions[0].id,'entry'])talk.forEach(([q,a],n)=>{
 const turn=(topic==='entry'?2000:1000)+n,id='in-'+topic.slice(0,4)+'-'+n;
 add(topic,'original','interaction_sources',id,q,{channel:'web',role:'human',input_id:id});
 add(topic,'status','interaction_instructions',id+':accepted',null,{input_id:id,phase:'accepted',local_turn:turn});
 add(topic,'reply','interaction_native_messages','t:'+turn,a,{local_turn:turn,item:'item-'+turn});
 add(topic,'status','turns',turn+':completed',null,{local_turn:turn,status:'completed'});
});
const sources=talk.map(([q,a],i)=>({id:'native:'+(i+1),kind:'integrator_answer',revision,preview:a,observed_at:new Date(Date.UTC(2026,11,7,20)+i*60000).toISOString()}));
const base=()=>({binding,csrf:'fixture-csrf',items:[],cursor:0,newest:0,more:false});
const server=http.createServer(async(req,res)=>{
 const url=new URL(req.url,'http://fixture.invalid');
 const json=(v,status=200)=>{res.writeHead(status,{'content-type':'application/json','cache-control':'no-store'});res.end(JSON.stringify(v));};
 try{
  if(url.pathname.startsWith('/api/')){
   const route=url.pathname.slice(5);
   if(route==='interaction/access')return json({csrf:'fixture-csrf',label:'Nicolás'});
   if(route==='interaction/sessions')return json({schema:'daimon.session-workspace/v1',sessions});
   if(route==='gateway/v1/stream'){
    if(url.searchParams.has('before')){const before=Number(url.searchParams.get('before'));const topic=url.searchParams.get('topic'),older=events.filter(e=>(!before||e.seq<before)&&(!topic||e.topic===topic));const items=older.slice(-256);
     return json({schema:'daimon.gateway-stream/v1',items,after:items.at(-1)?.seq??0,more:false,before:items[0]?.seq??0,earlier:false,...(topic?{topic}:{})});}
    const after=Number(url.searchParams.get('after')||0),items=events.filter(e=>e.seq>after);
    return json({schema:'daimon.gateway-stream/v1',items,after:items.at(-1)?.seq??after,more:false});
   }
   if(route.startsWith('interaction/sessions/'))return json({schema:'daimon.session-view/v1',revision:'c'.repeat(64),before:50,after:100,has_earlier:false,more:false,items:[]});
   if(route==='interaction')return json({...base(),items:sources,cursor:{delivery:0,native:sources.length,matrix:0},newest:{delivery:0,native:sources.length,matrix:0},can_reply_updates:true,can_speak:true,activity:{connected:true,sessions:[],observed_at:now},goal_controls:{binding,items:[],cursor:0,more:false}});
   if(route==='interaction/part')return json({text:sources.find(v=>v.id===url.searchParams.get('source'))?.preview||'Synthetic text',next_offset:null});
   if(route==='interaction/alerts')return json({state:'available',producers:[],incidents:[],csrf:'fixture-csrf'});
   if(route==='interaction/sonic')return json({configured:false,connected:true,sources:[]});
   if(route==='interaction/events'){res.writeHead(200,{'content-type':'text/event-stream'});res.write(': synthetic fixture\n\n');return;}
   if(route==='interaction/voice/gpt-live/visits'||route==='interaction/voice/codex/visits')return json({visits:[],more:false,before:null});
   if(route==='gateway/v1/originals'&&req.method==='POST')return json({detail:'This visual fixture does not send'},503);
   return json({...base(),schema:route==='interaction/telegram-inputs'?'telecodex.telegram-input-list/v1':undefined});
  }
  const name=url.pathname.startsWith('/assets/avatar-workshop/')?url.pathname.slice('/assets/'.length):url.pathname.startsWith('/assets/')?path.basename(url.pathname):'index.html';
  const file=path.resolve(publicRoot,name);if(!file.startsWith(publicRoot+path.sep)||!fs.existsSync(file)){res.writeHead(404);return res.end();}
  let body=fs.readFileSync(file);
  if(name==='index.html')body=body.toString().replace('<html lang="en">','<html lang="'+(process.env.QUALIFICATION_LANG||'en')+'" data-shared-auth="true" data-style-policy="authored">').replace('    <script src="https://telegram.org/js/telegram-web-app.js" defer></script>','').replace('<body>','<body class="conversation-mode standalone-conversation">');
  res.writeHead(200,{'content-type':name.endsWith('.js')?'application/javascript':name.endsWith('.css')?'text/css':name.endsWith('.woff2')?'font/woff2':name.endsWith('.json')?'application/json':'text/html'});res.end(body);
 }catch(error){errors.push(String(error));res.writeHead(500);res.end('Fixture error');}
});
const sizes=(process.env.QUALIFICATION_SIZES||'390x844,1366x736,2560x1440,3840x2160').split(',').map(v=>v.split('x').map(Number));
(async()=>{let browser;const report={source:'shipped assets with synthetic HTTP fixtures',web:publicRoot,viewports:[]};
 try{
  await new Promise(resolve=>server.listen(0,'127.0.0.1',resolve));const origin='http://127.0.0.1:'+server.address().port;
  browser=await chromium.launch({executablePath:process.env.CHROMIUM||'/usr/bin/chromium',headless:true,args:['--no-sandbox','--mute-audio']});
  for(const [width,height] of sizes){
   const context=await browser.newContext({viewport:{width,height},locale:process.env.QUALIFICATION_LANG||'en'});
   await context.route('**/*',route=>new URL(route.request().url()).origin===origin?route.continue():route.abort());
   const page=await context.newPage();page.on('pageerror',error=>errors.push(String(error)));
   await page.goto(origin+'/?view=conversation&client=standalone',{waitUntil:'load'});
   await page.waitForFunction(()=>document.querySelector('#conversation-timeline')?.textContent.includes('36,5'),{},{timeout:15000});
   await page.waitForTimeout(400);
   const measure=()=>page.evaluate(()=>{
    const box=s=>{const n=document.querySelector(s);if(!n||!n.getClientRects().length)return null;const r=n.getBoundingClientRect();return {x:Math.round(r.x),y:Math.round(r.y),width:Math.round(r.width),height:Math.round(r.height)};};
    const visible=[...document.querySelectorAll('#conversation-timeline,.session-messages')].filter(n=>n.getClientRects().length&&!n.closest('[hidden]'));
    const history=visible.map(n=>n.getBoundingClientRect()).sort((a,b)=>b.height-a.height)[0];
    return {viewport:{width:innerWidth,height:innerHeight},history:history&&{y:Math.round(history.y),height:Math.round(history.height),share:+(history.height/innerHeight).toFixed(3)},
     rail:box('.session-rail'),commandRail:box('.conversation-command-rail'),header:box('main > header'),composer:box('#conversation-compose'),message:box('#conversation-message'),send:box('#conversation-send'),
     overflowX:document.documentElement.scrollWidth>innerWidth};
   });
   const row={size:width+'x'+height};
   await page.screenshot({path:path.join(output,'general-'+width+'x'+height+'.png')});row.general=await measure();
   const toggle=page.locator('.session-workspace-toolbar button[aria-controls="session-rail"], .conversation-command-rail button[aria-controls="session-rail"]').first();
   if(!(await page.locator('.session-rail').isVisible()))await toggle.click();
   await page.locator('.session-rail').getByText('Harmonic Flow').first().click();
   await page.waitForFunction(()=>document.querySelector('.session-messages')?.textContent.includes('36,5'),{},{timeout:15000});
   await page.waitForTimeout(400);
   await page.screenshot({path:path.join(output,'topic-'+width+'x'+height+'.png')});row.topic=await measure();
   if(process.env.QUALIFICATION_EVAL)row.probe=await page.evaluate(process.env.QUALIFICATION_EVAL);
   const docked=await page.locator('.session-workspace').getAttribute('data-rail-docked')==='true';
   row.docked=docked;
   if(docked){
    // The persistent rail folds away and comes back from the command rail.
    await toggle.click();await page.waitForTimeout(150);
    assert.equal(await page.locator('.session-rail').isVisible(),false,'The docked topic rail folds');
    await page.screenshot({path:path.join(output,'folded-'+width+'x'+height+'.png')});row.folded=await measure();
    await toggle.click();await page.waitForTimeout(150);
    assert.equal(await page.locator('.session-rail').isVisible(),true,'The folded topic rail opens again');
   }else{
    // The topic drawer slides in over the messages and closes from outside.
    await toggle.click();await page.waitForTimeout(300);
    assert.equal(await page.locator('.session-rail').isVisible(),true,'The topic drawer opens');
    await page.screenshot({path:path.join(output,'drawer-'+width+'x'+height+'.png')});row.drawer=await measure();
    await page.mouse.click(width-10,Math.round(height/2));await page.waitForTimeout(150);
    assert.equal(await page.locator('.session-rail').isVisible(),false,'Tapping outside closes the drawer');
    await page.locator('.command-rail-more').click();await page.waitForTimeout(150);
    assert.equal(await page.locator('.command-rail-tools').isVisible(),true,'The folded rail tools open');
    await page.screenshot({path:path.join(output,'tools-'+width+'x'+height+'.png')});
    await page.keyboard.press('Escape');
   }
   report.viewports.push(row);
   await context.close();
  }
  report.errors=errors;
 }catch(error){report.error=String(error.stack||error);report.errors=errors;process.exitCode=1;}
 finally{await browser?.close();server.close();fs.writeFileSync(path.join(output,'report.json'),JSON.stringify(report,null,2));console.log(JSON.stringify(report,null,1));}
})();
