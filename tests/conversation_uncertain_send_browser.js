/* Uncertain text send in Chromium at 390x844 with synthetic API fixtures only.
 * PLAYWRIGHT_MODULE and CHROMIUM may point at a local install. */
const http=require('node:http'),fs=require('node:fs'),path=require('node:path');
const {chromium}=require(process.env.PLAYWRIGHT_MODULE||'playwright');
const web=path.join(__dirname,'..','dashboard','web'),shot=process.env.QUALIFICATION_SCREENSHOTS;
const draft={revision:0,text:''};
const server=http.createServer((req,res)=>{
  const u=req.url.split('?')[0];
  if(u==='/'){let s=fs.readFileSync(path.join(web,'index.html'),'utf8');
    s=s.replace(/\s*<script src="(?:https:\/\/telegram.org[^"\n]*|assets\/app.js)" defer><\/script>/g,'');
    s=s.replace('<body>','<body class="conversation-mode standalone-conversation">').replace('<section id="conversation" hidden','<section id="conversation"');
    res.writeHead(200,{'Content-Type':'text/html'});return res.end(s);}
  if(u.startsWith('/assets/')){const p=path.join(web,u.slice(8));try{const b=fs.readFileSync(p);const t=p.endsWith('.js')?'text/javascript':p.endsWith('.css')?'text/css':'application/octet-stream';res.writeHead(200,{'Content-Type':t});return res.end(b);}catch{res.writeHead(404);return res.end();}}
  if(u==='/fixture-draft'){let body='';req.on('data',c=>body+=c);req.on('end',()=>{if(body){const i=JSON.parse(body);if(i.revision===draft.revision){draft.revision++;draft.text=i.text;}}res.writeHead(200,{'Content-Type':'application/json'});res.end(JSON.stringify(draft));});return;}
  res.writeHead(404);res.end();
});
const mount=`()=>{
  window.fixtureInputs=[];window.serverKnows=new Set();window.statusCalls=0;const originalFetch=window.fetch;
  const draftRead=async body=>await (await originalFetch('/fixture-draft',body?{method:'POST',body:JSON.stringify(body)}:undefined)).json();
  const entry_binding=[100,{chat_id:100,thread_id:3},28,'native-fixture'];
  window.routes=[];const api=async(route,body)=>{routes.push(route);
    if(route==='interaction/draft')return draftRead(body);
    if(route==='gateway/v1/originals'&&body){
      const {binding,...original}=body;
      const receipt={...original,entry_binding,phase:'accepted'};
      if(window.fixtureLoseRequest)throw Error('Network lost before the server');
      if(!fixtureInputs.some(i=>i.id===receipt.id))fixtureInputs.push(receipt);
      if(window.fixtureLoseAck)throw Error('Controlled lost acknowledgement');
      return receipt;
    }
    if(route.startsWith('gateway/v1/originals?'))return{binding:'b'.repeat(64),entry_binding,csrf:'fixture',more:false,
      items:fixtureInputs.map(({entry_binding,...receipt},index)=>({...receipt,sequence:index+1,native_binding_current:true})),
      ...(route.includes('draft=text')?{conversation_draft:{...await draftRead(),owner:'a'.repeat(64)}}:{})};
    if(route.startsWith('gateway/v1/originals/')){
      statusCalls++;
      const receipt=fixtureInputs.find(input=>route.endsWith(input.id));
      if(!receipt||window.fixtureStatusDown){const e=Error('Message status unconfirmed; check again without resending');e.status=503;throw e;}
      return receipt;
    }
    return{binding:'b'.repeat(64),csrf:'fixture',items:[],newest:{delivery:0,native:0},more:false,can_speak:true,can_download_files:true,can_select_claude:true,goal_controls:[]};
  };
  window.fixtureUI=Conversation.mount({api,headers:()=>({'X-Dashboard-CSRF':'fixture'}),setCsrf(){},modeChanged(){},standalone:true});fixtureUI.identity('human:fixture:one');fixtureUI.authenticated();return fixtureUI.refresh();
}`;
(async()=>{
  await new Promise(r=>server.listen(0,'127.0.0.1',r));
  const origin='http://127.0.0.1:'+server.address().port;
  const browser=await chromium.launch({executablePath:process.env.CHROMIUM||undefined,args:['--no-sandbox']});
  const out={};
  try{
    const page=await browser.newPage({viewport:{width:390,height:844},isMobile:true,hasTouch:true});
    const errors=[];page.on('pageerror',e=>errors.push(String(e)));
    await page.goto(origin+'/?view=conversation&client=standalone');
    await page.waitForFunction('!!window.Conversation');await page.evaluate('('+mount+')()');
    const field=page.locator('#conversation-message');
    const submit=()=>page.locator('#conversation-compose').evaluate(f=>f.requestSubmit());
    const text='Antigravity worked on the app design. We chose the side rail option, please check.';
    // A: request lost before the server.
    await page.evaluate('window.fixtureLoseRequest=true');
    await field.fill(text);await submit();
    const notice=page.locator('#conversation-timeline .human-message .reply-pending-notice');
    await notice.waitFor({timeout:5000});
    if(shot)await page.screenshot({path:shot+'-A.png'});
    const card=notice.locator('xpath=..');
    out.A_noticeOnCard=(await card.getAttribute('data-input-id'))===(await notice.getAttribute('data-input-id'));
    out.A_excerpt=(await notice.textContent()).includes('Antigravity worked on the app design');
    out.A_time=await notice.locator('time').textContent();
    out.A_cardButtons=await card.locator('.reply-actions button:visible').allTextContents();
    out.A_composerFree=(await field.inputValue())==='' && await field.isEnabled() && !(await page.locator('#conversation-compose').textContent()).includes('may already have been sent');
    out.A_composerFeedbackHidden=!(await page.locator('#conversation-send-feedback').isVisible());
    await field.fill('Edit me');await field.fill('');out.A_clearable=(await field.inputValue())==='';
    await page.evaluate('window.fixtureLoseRequest=false');
    await field.fill('A different new message');await submit();
    await page.waitForFunction('fixtureInputs.some(i=>i.text==="A different new message")',null,{timeout:5000});
    out.A_newSent=true;
    await page.waitForTimeout(2600);
    out.A_stillPendingAfterAutoCheck=await notice.isVisible();
    out.A_noReplay=await page.evaluate('!fixtureInputs.some(i=>i.text.startsWith("Antigravity"))');
    await notice.getByRole('button',{name:'Dismiss'}).click();
    out.A_dismissed=!(await page.locator('.reply-pending-notice').isVisible());
    out.A_noReplayAfterDismiss=await page.evaluate('!fixtureInputs.some(i=>i.text.startsWith("Antigravity"))');
    // B: server accepted but acknowledgement lost; automatic status resolves it.
    await page.evaluate('window.fixtureLoseAck=true');
    await field.fill('Second message whose acknowledgement is lost');await submit();
    await page.locator('.reply-pending-notice').waitFor({timeout:5000});
    await page.evaluate('window.fixtureLoseAck=false');
    await page.locator('.reply-pending-notice').waitFor({state:'detached',timeout:8000});
    out.B_autoResolved=true;
    out.B_single=await page.evaluate('fixtureInputs.filter(i=>i.text==="Second message whose acknowledgement is lost").length===1');
    // C: reload while unconfirmed; explicit Retry on the card uses the same id.
    await page.evaluate('window.fixtureLoseRequest=true');
    await field.fill('Third message, retried explicitly');await submit();
    await page.locator('.reply-pending-notice').waitFor({timeout:5000});
    const pendingId=await page.locator('.reply-pending-notice').getAttribute('data-input-id');
    await page.reload();await page.waitForFunction('!!window.Conversation');await page.evaluate('('+mount+')()');
    const again=page.locator('#conversation-timeline .reply-pending-notice');
    await again.waitFor({timeout:5000});
    out.C_reloadedOnSameCard=(await again.getAttribute('data-input-id'))===pendingId;
    out.C_composerFree=(await field.inputValue())==='';
    if(shot)await page.screenshot({path:shot+'-C.png'});
    await page.locator('[data-input-id="'+pendingId+'"] .reply-actions').getByRole('button',{name:'Retry this same message'}).click();
    await again.waitFor({state:'detached',timeout:5000});
    out.C_retriedSameId=await page.evaluate(id=>fixtureInputs.length===1&&fixtureInputs[0].id===id,pendingId);
    out.errors=errors;
  }finally{await browser.close();server.close();}
  for(const [k,v] of Object.entries(out))if(k!=='A_time'&&k!=='A_cardButtons'&&k!=='errors'&&v!==true)throw Error('Failed: '+k);
  if(out.errors.length)throw Error(out.errors.join('\n'));
  console.log('PASS uncertain send at 390x844: shown on its own message, composer free, new message sent, auto-resolved, dismissible, reload-checked, explicit same-identity retry',JSON.stringify(out));
})().catch(e=>{console.error(e);process.exit(1);});
