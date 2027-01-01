// Execute the shipped bootstrap against WebView visibility and HTTP failures.
// Synthetic DOM/network only: this does not establish real Telegram acceptance.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const vm = require("node:vm");
const source = fs.readFileSync("dashboard/web/app.js", "utf8");
const settle = () => new Promise((resolve) => setImmediate(resolve));

function boot(fetchImpl, alertsImpl = () => Promise.resolve({ok:true, json:async () => ({state:"not_configured", csrf:"fixture-csrf",attention:{schema:"telecodex.alert-attention/v1",level:"unknown",count:0,symbol:"⚪"}})}), mode=false, shared=false) {
  const monitor=mode===true, standalone=mode==='conversation', device=monitor||standalone;
  const nodes = new Map(), requests = [], timers = new Map();
  let nextTimer = 0, monitorHeaders, signIns=0, unauthorized;
  const saved = new Map();
  const element = () => ({
    style: {}, setAttribute(name, value) { this[name] = value; }, textContent: "", disabled: false, handlers: {}, children: [], dataset: {},
    addEventListener(name, handler) { this.handlers[name] = handler; },
    append(...children) { this.children.push(...children); },
    replaceChildren(...children) { this.children = children; },
    close() {}, showModal() {}, querySelectorAll() { return []; },
  });
  const document = {
    hidden: true,
    documentElement: { dataset: shared?{sharedAuth:'true'}:{} },
    querySelector(selector) {
      if (!nodes.has(selector)) nodes.set(selector, element());
      return nodes.get(selector);
    },
    createElement() { return element(); },
    querySelectorAll() { return []; },
    addEventListener() {},
  };
  const context = vm.createContext({
    document,
    window: { addEventListener() {}, GatewayClientV1: require("../dashboard/web/gateway-client.js"), InteractionLive:{mount(){return {start(){},stop(){}};}}, Telegram: { WebApp: { initData: standalone ? undefined : "synthetic", ready() {} } },
      DaimonHomeAccess:{createClient(){return {async signIn(){signIns++;return {status:'redirecting'};}};}},
      ...(device?{Conversation:{mount(options){monitorHeaders=options.headers;unauthorized=options.onUnauthorized;options.modeChanged(true,true);return {authenticated(){},refresh:async()=>{}};}}}:{}) },
    sessionStorage:{getItem:k=>saved.get(k),setItem:(k,v)=>saved.set(k,v),removeItem:k=>saved.delete(k)},
    URL, location:{href:"https://fixture.invalid/sessions/"+(device?"?view="+(monitor?"monitor":"conversation"):""),origin:"https://fixture.invalid",pathname:"/sessions/"},
    AbortController,
    AbortSignal,
    crypto: { randomUUID: () => "synthetic-action-nonce" },
    fetch(route, options) {
      requests.push({ route, options });
      if (route === "api/traffic") return Promise.resolve({ok:true,json:async () => ({state:"not_configured"})});
      if (route === "api/alerts") return alertsImpl(route, options);
      if (route === "api/interaction/alerts") return shared ? alertsImpl(route,options)
        : Promise.resolve({ok:false,status:403,json:async()=>({detail:"No alert read grant"})});
      return fetchImpl(route, options);
    },
    setTimeout(callback, milliseconds) {
      const id = ++nextTimer;
      timers.set(id, { callback, milliseconds });
      return id;
    },
    clearTimeout(id) { timers.delete(id); },
    setInterval(callback, milliseconds) {
      if(!standalone)throw new Error("Hidden Sessions/monitor must not poll");
      const id=++nextTimer;timers.set(id,{callback,milliseconds});return id;
    },
    clearInterval() {},
  });
  vm.runInContext(source, context);
  return { context, nodes, requests, timers, headers:()=>monitorHeaders(), saved, signIns:()=>signIns, expire:()=>unauthorized({status:401}) };
}

const fixtureToken = "f".repeat(43);
const ok = () => Promise.resolve({ ok: true, json: async () => ({ ok: true, session_token: fixtureToken }) });
const unavailable = () => Promise.resolve({
  ok: false, json: async () => ({ detail: "Receiving metadata unavailable" }),
});
const hung = (options) => new Promise((resolve, reject) => {
  options.signal.addEventListener("abort", () => reject(new Error("Aborted")));
});

(async () => {
  // Exercise the shipped API reader: cut immutable JSON may retry once;
  // writes/auth failures must preserve once-only outcomes and HTTP status.
  const apiSource=source.slice(source.indexOf("async function api("),source.indexOf("\nfunction metric("));
  async function requestCase(route,body,responses){
    const calls=[],deadlines=[];
    const context=vm.createContext({AbortController,setTimeout:(fn,ms)=>{deadlines.push(ms);return setTimeout(fn,ms);},clearTimeout,
      csrf:"fixture",monitorOnly:false,deviceMode:false,sharedConversationConnected:false,authorizationHeaders:()=>({}),
      fetch:async (url,options)=>{calls.push({url,options});return responses.shift();}});
    vm.runInContext(apiSource,context);context.route=route;context.body=body;
    try{return {calls,deadlines,value:await vm.runInContext("api(route,body)",context)};}
    catch(error){return {calls,deadlines,error};}
  }
  const cut=(status=200)=>({ok:status===200,status,json:async()=>{throw new SyntaxError("Unexpected end of JSON input");}});
  const complete={ok:true,status:200,json:async()=>({text:"Exact saved text",offset:0,next_offset:null})};
  const audition=await requestCase("interaction/avatars/voice/previews",{action:"render"},[cut(),complete]);
  assert.deepEqual(audition.deadlines,[45000],"The thirty-second preview plus owned close must fit the finite HTTP deadline");
  assert.equal(audition.calls.length,1,"A cut audition response is not permission to generate again");
  for(const action of ["prepare","cancel","retire"]){
    const control=await requestCase("interaction/avatars/voice/previews",{action},[complete]);
    assert.deepEqual(control.deadlines,[20000],"Metadata and stop controls keep the ordinary deadline");
  }
  const immutableRoute="interaction/part?source=native%3A1&revision=exact-r&offset=0";
  const recovered=await requestCase(immutableRoute,undefined,[cut(),complete]);
  assert.equal(recovered.value.text,"Exact saved text");assert.equal(recovered.calls.length,2);
  assert.equal(recovered.calls[0].url,recovered.calls[1].url);assert.equal(recovered.calls[1].options.method,"GET");
  assert.equal(recovered.calls[0].options.signal,recovered.calls[1].options.signal,"One original deadline bounds both reads");
  const exhausted=await requestCase(immutableRoute,undefined,[cut(),cut()]);
  assert.equal(exhausted.calls.length,2);assert.match(exhausted.error.message,/Couldn't load this message/);
  const denied=await requestCase(immutableRoute,undefined,[cut(401)]);
  assert.equal(denied.calls.length,1);assert.equal(denied.error.status,401);
  const write=await requestCase("interaction/inputs",{text:"Do not replay"},[cut(),complete]);
  assert.equal(write.calls.length,1);assert.match(write.error.message,/Check current state/);
  const ordinary=await requestCase("state",undefined,[cut(),complete]);assert.equal(ordinary.calls.length,1);
  const alertAccess=()=>Promise.resolve({ok:true,json:async()=>({csrf:'shared-csrf',label:'Human'})});
  const conversationIncident={projection:{producer_id:'fixture',incident_id:'case',phase:'pending',summary:'A safe incident',action:'Inspect the retained attempt',processing_state:'open',severity:'error'},acknowledgments:[],deliveries:[],freshness:'fresh'};
  const handled={...conversationIncident,projection:{...conversationIncident.projection,incident_id:'handled',summary:'The daimon handles this'}};
  let alertSnapshot={state:'available',observer_state:'healthy',incidents:[conversationIncident,handled],resolved_incidents:[],
    person:{state:'known',alerts:[{id:'a'.repeat(32),since:1792000000,needs_you:true,title:'A service has a problem.',meaning:'A task waits.',next:'Renew it when you can.'}]},
    attention:{schema:'telecodex.alert-attention/v1',level:'error',count:1,symbol:'🔴'}};
  let alertFailure;
  const alertView=boot(alertAccess,()=>alertFailure ? Promise.resolve({ok:false,status:alertFailure,json:async()=>({detail:'Unavailable'})})
    : Promise.resolve({ok:true,json:async()=>alertSnapshot}),'conversation',true);
  await settle();await settle();
  const badge=alertView.nodes.get('#conversation-alerts-toggle'),panel=alertView.nodes.get('#operations');
  assert.equal(badge.hidden,false);assert.equal(badge.textContent,'🔴');assert.equal(badge.dataset.level,'error');
  assert.notEqual(panel.open,true,'An incident notification must not open a layer without human navigation');
  const texts=node=>[node.textContent,...(node.children||[]).flatMap(texts)];
  const inConversation=texts(alertView.nodes.get('#incidents'));
  assert(!inConversation.includes('Acknowledge'),'Conversation list grants no acknowledgment control');
  assert(['A service has a problem.','A task waits.','Renew it when you can.'].every(t=>inConversation.includes(t)),'The person reads plain words');
  assert(!inConversation.some(t=>/safe incident|daimon handles|Technical/.test(t||'')),'Nothing of a producer, nor of what the daimon handles');
  assert.match(alertView.nodes.get('#operations-summary').textContent,/Alerts · 1 for you$/);
  // In the conversation the badge, the count and the cards end together, also while the next reading hangs.
  alertSnapshot={...alertSnapshot,person:{...alertSnapshot.person,valid_for:1}};
  await vm.runInContext('refreshConversationAlerts()',alertView.context);
  assert.equal(badge.textContent,'🔴');
  const ends=[...alertView.timers.values()].filter(t=>t.milliseconds<=1000&&t.milliseconds>0).at(-1);
  const answered=alertSnapshot;alertSnapshot=undefined;ends.callback();
  assert.equal(badge.textContent,'⚪');assert.equal(badge.dataset.level,'unknown');
  assert.match(alertView.nodes.get('#operations-summary').textContent,/not known now$/);
  assert(!texts(alertView.nodes.get('#incidents')).includes('A service has a problem.'));
  alertSnapshot={...answered,person:{...answered.person,valid_for:0}};
  await settle();await vm.runInContext('refreshConversationAlerts()',alertView.context);
  assert.equal(badge.textContent,'⚪','one that holds no more when it comes is not shown');
  // Nothing of it stays to end later where the alerts are no more of this view.
  alertSnapshot=answered;await vm.runInContext('refreshConversationAlerts()',alertView.context);
  const ending=()=>[...alertView.timers.values()].filter(t=>t.milliseconds<=1000&&t.milliseconds>0).length,open=ending();
  vm.runInContext('clearConversationAlerts()',alertView.context);
  assert.equal(ending(),open-1);assert.equal(badge.hidden,true);
  alertSnapshot={...answered,person:{...answered.person,valid_for:undefined}};
  await vm.runInContext('refreshConversationAlerts()',alertView.context);assert.equal(badge.textContent,'🔴');
  badge.handlers.click();await settle();
  assert.equal(panel.open,true);assert.equal(panel.dataset.conversationOverlay,'true');assert.equal(badge['aria-expanded'],'true');
  alertView.nodes.get('#conversation-alerts-close').handlers.click();assert.equal(panel.open,false);
  const draft=alertView.context.document.querySelector('#conversation-message');draft.value='Unsent correction';
  alertFailure=503;await vm.runInContext('refreshConversationAlerts()',alertView.context);
  assert.equal(badge.dataset.level,'unknown');assert.equal(draft.value,'Unsent correction');
  assert.equal(vm.runInContext('authenticated',alertView.context),true,'Optional observation failures preserve the conversation');
  alertFailure=403;await vm.runInContext('refreshConversationAlerts()',alertView.context);
  assert.equal(badge.hidden,true);assert.equal(alertView.nodes.get('#incidents').children.length,0);
  const deniedCalls=alertView.requests.length;await vm.runInContext('refreshConversationAlerts()',alertView.context);
  assert.equal(alertView.requests.length,deniedCalls,'A known missing optional grant must not create a request loop');
  assert.equal(draft.value,'Unsent correction');assert.equal(vm.runInContext('authenticated',alertView.context),true);
  let finishOld;
  let staleAccessDenied=false;
  const staleAlert=boot(()=>staleAccessDenied?Promise.resolve({ok:false,status:401,json:async()=>({})}):alertAccess(),()=>new Promise(resolve=>finishOld=resolve),'conversation',true);
  await settle();staleAccessDenied=true;staleAlert.expire();
  finishOld({ok:true,json:async()=>alertSnapshot});await settle();await settle();
  assert.equal(staleAlert.nodes.get('#conversation-alerts-toggle').hidden,true,'A delayed response cannot restore a cleared alert view after sign-in expiry');
  assert.equal(staleAlert.nodes.get('#incidents').children.length,0);
  // A previously authorized Sessions action cannot repaint the Conversation list.
  let finishAck;
  const lateAck=boot((route)=>route==='api/session'?ok():route==='api/alerts/acknowledge'
    ?new Promise(resolve=>finishAck=resolve):unavailable(),()=>Promise.resolve({ok:true,json:async()=>alertSnapshot}));
  await settle();await settle();
  const ackCard=lateAck.nodes.get('#incidents').children.find(n=>n.className==='incident-record')
    .children.find(n=>n.dataset?.processingState==='open');
  const pendingAck=ackCard.children.at(-1).handlers.click();
  vm.runInContext('conversationMode=true;clearConversationAlerts()',lateAck.context);
  finishAck({ok:true,json:async()=>({request_id:'accepted-before-mode-change'})});await pendingAck;
  assert.equal(lateAck.nodes.get('#incidents').children.length,0,'Late Sessions completion cannot restore a cleared list');
  vm.runInContext('alerts('+JSON.stringify(alertSnapshot)+')',lateAck.context);
  assert(!texts(lateAck.nodes.get('#incidents')).includes('Acknowledge'),'Conversation remains read-only even for an unrestricted old snapshot');
  const shared=boot(()=>Promise.resolve({ok:true,json:async()=>({csrf:'shared-csrf',label:'Human'})}),undefined,'conversation',true);
  await settle();
  assert.equal(shared.requests[0].route,'api/interaction/access');
  assert.equal(shared.requests[0].options.credentials,'same-origin');
  assert.equal(shared.nodes.get('#feedback').children.length,0);
  assert.deepEqual(shared.nodes.get('#conversation-account').children.map(c=>c.textContent),['human: ','Human']);
  assert.equal(shared.nodes.get('#conversation-account').children[1].className,'human-name');
  assert.equal(shared.nodes.get('#conversation-account').hidden,false);
  assert.equal(shared.saved.size,0,'Shared auth must not copy its session into JS storage');
  assert.equal(shared.signIns(),0,'A remembered session reconnects without another login');
  assert.equal(shared.headers().Authorization,undefined);
  shared.expire();
  assert.equal(shared.nodes.get('#feedback').children[0].textContent,'Sign in again to reconnect.');
  assert.equal(shared.nodes.get('#feedback').children[1].textContent,'Sign in');
  assert.equal(shared.signIns(),0,'Expiry exposes login without replaying work or silently starting another ceremony');
  for(const status of [401,403,503]){
    const denied=boot(()=>Promise.resolve({ok:false,status,json:async()=>({})}),undefined,'conversation',true);
    await settle();
    assert.equal(denied.signIns(),status===401?1:0,'Only a missing session starts common sign-in');
    const button=denied.nodes.get('#feedback').children[1];
    assert.equal(button.textContent,status===401?'Sign in':'Retry connection');
    await button.handlers.click();
    assert.equal(denied.signIns(),status===401?2:0,'Service and account errors cannot start another sign-in');
  }
  let reads=0;
  const interrupted=boot(route=>Promise.resolve(route==='api/interaction/access'&&++reads===1
    ?{ok:false,status:503}:{ok:true,json:async()=>({csrf:'shared-csrf',label:'Human'})}),undefined,'conversation',true);
  await settle();
  assert.equal(interrupted.nodes.get('#feedback').children[1].textContent,'Retry connection');
  const foregroundRetry=[...interrupted.timers.values()].find(t=>t.milliseconds===1500);
  assert(foregroundRetry,'One startup retry is scheduled for a transient failure');
  interrupted.context.document.hidden=false;
  foregroundRetry.callback();await settle();
  assert.equal(interrupted.nodes.get('#feedback').children.length,0);
  assert.equal(reads,2);
  assert.equal(interrupted.signIns(),0,'Recovered access reuses the same browser session');
  const monitor=boot(()=>Promise.resolve({ok:true,json:async()=>({binding:"fixture",viewer:{label:"TEST <fixture>",expires:1900000000}})}),undefined,true);
  await settle();
  assert.equal(monitor.requests.length,0,"An unopened monitor must not use ambient owner cookies");
  assert.throws(()=>monitor.headers(),/monitor credential/);
  const upload=monitor.nodes.get("#feedback").children[0].children[0];
  const credential={scope:"monitor_readonly",origin:"https://fixture.invalid",prefix:"/sessions",expires:Date.now()/1000+3600,authorization:"Companion "+"m".repeat(43)};
  upload.files=[{size:400,text:async()=>JSON.stringify(credential)}];await upload.handlers.change();
  assert.equal(monitor.context.document.title,"Routing monitor · TEST <fixture>");
  assert.equal(monitor.nodes.get("#feedback").children[2].children[0].textContent,"Change monitor access");
  assert.equal(monitor.nodes.get("#feedback").children[0].textContent,"Source: TEST <fixture>");
  assert.equal(monitor.headers().Authorization,credential.authorization,"Direct image reads use the same restricted grant");
  assert.equal(monitor.requests[0].options.headers.Authorization,credential.authorization);
  assert.equal(monitor.requests[0].route,"api/gateway/v1/originals","The access check reads original.list");
  assert(monitor.requests.every(r=>r.options.method==="GET"));
  upload.files=[{size:400,text:async()=>JSON.stringify({...credential,scope:"interaction_only"})}];await upload.handlers.change();
  assert.equal(monitor.context.document.title,"Routing monitor");
  assert.throws(()=>monitor.headers(),/monitor credential/,"A failed selection cannot restore ambient cookie authority");
  const before=monitor.requests.length;
  await assert.rejects(vm.runInContext('api("interaction/inputs")',monitor.context),/monitor credential/);
  assert.equal(monitor.requests.length,before);
  const client=boot(()=>Promise.resolve({ok:true,json:async()=>({binding:"fixture",csrf:"server-csrf",viewer:{label:"Phone",expires:1900000000}})}),undefined,'conversation');
  await settle();
  assert.equal(client.requests.length,0,"Standalone chat must not open a Telegram session or use ambient owner cookies");
  const accessFile=client.nodes.get("#feedback").children[0].children[0];
  const access={...credential,schema:"telecodex.companion-device/v1",scope:undefined,csrf:"c".repeat(43),expires:1};
  accessFile.files=[{size:400,text:async()=>JSON.stringify(access)}];await accessFile.handlers.change();
  assert.equal(client.context.document.title,"Daimon Interaction · Phone");
  assert.equal(client.headers().Authorization,access.authorization);
  await vm.runInContext('api("gateway/v1/originals",{id:"synthetic",text:"Continue while a worker is active"})',client.context);
  const submitted=client.requests.at(-1);
  assert.equal(submitted.route,"api/gateway/v1/originals","A device submits through original.submit");
  assert.equal(submitted.options.method,"POST");
  assert.equal(submitted.options.headers["X-Dashboard-CSRF"],"server-csrf");
  assert.equal(submitted.options.headers.Authorization,access.authorization);
  const requestCount=client.requests.length;
  await assert.rejects(vm.runInContext('api("resume",{nonce:"forbidden"})',client.context),/limited to your conversation/);
  assert.equal(client.requests.length,requestCount);
  accessFile.files=[{size:400,text:async()=>JSON.stringify({...access,scope:"monitor_readonly"})}];await accessFile.handlers.change();
  assert.throws(()=>client.headers(),/conversation access file/);
  // Regression: previously this bootstrap skipped state and stayed on Reading….
  const launch = boot((route) => route === "api/session" ? ok() : unavailable());
  await settle();
  assert.deepEqual(launch.requests.map((x) => x.route), ["api/session", "api/alerts", "api/traffic", "api/state"]);
  assert.equal(launch.requests[0].options.headers.Authorization, undefined);
  assert.equal(launch.requests[1].options.headers.Authorization, `Bearer ${fixtureToken}`);
  assert.equal(launch.nodes.get("#overview").textContent, "State unavailable");
  assert.equal(launch.nodes.get("#refresh").disabled, false);
  assert.equal(launch.nodes.get("#resume").disabled, true);
  await launch.nodes.get("#refresh").handlers.click();
  assert.equal(launch.requests.filter((x) => x.route === "api/state").length, 2);

  // A hanging state fetch releases the in-flight guard and makes retry usable.
  const stalled = boot((route, options) => route === "api/session" ? ok() : hung(options));
  await settle();
  assert.equal(stalled.timers.size, 1);
  const deadline = [...stalled.timers.values()][0];
  assert.equal(deadline.milliseconds, 20000);
  deadline.callback();
  await settle();
  assert.match(stalled.nodes.get("#feedback").textContent, /timed out/);
  assert.equal(stalled.nodes.get("#refresh").disabled, false);
  assert.equal(vm.runInContext("refreshing", stalled.context), false);
  assert.equal(stalled.timers.size, 0);

  // Authentication timeout is an explicit connection failure, not native work.
  const auth = boot((route, options) => hung(options));
  [...auth.timers.values()][0].callback();
  await settle();
  assert.equal(auth.nodes.get("#overview").textContent, "Connection unavailable");
  assert.match(auth.nodes.get("#feedback").textContent, /reopen Sessions/);
  assert.equal(auth.nodes.get("#refresh").disabled, true);
  assert.deepEqual(auth.requests.map((x) => x.route), ["api/session"]);

  // A timed-out Resume remains uncertain and must never be auto-submitted again.
  const resume = boot((route, options) => route === "api/session" ? ok()
    : route === "api/resume" ? hung(options) : unavailable());
  await settle();
  const button = (op) => vm.runInContext(`controlButton(${JSON.stringify(op)}, false, 2)`, resume.context);
  const stopped = {state:"stopped",operation:"op-A"};
  button(stopped);
  assert.equal(resume.nodes.get("#resume").disabled, false);
  vm.runInContext('snapshot={stop:{state:"stopped",operation:"op-A"}}', resume.context);
  resume.nodes.get("#resume").handlers.click();
  resume.nodes.get("#cancel").handlers.click();
  await resume.nodes.get("#approve").handlers.click();
  assert.equal(resume.requests.filter((x) => x.route === "api/resume").length, 0);
  resume.nodes.get("#resume").handlers.click();
  const approval = resume.nodes.get("#approve").handlers.click();
  const resumeDeadline = [...resume.timers.values()][0];
  assert.equal(resumeDeadline.milliseconds, 30000);
  resumeDeadline.callback();
  await approval;
  const sentResume = resume.requests.filter((x) => x.route === "api/resume");
  assert.equal(sentResume.length, 1);
  assert.equal(sentResume[0].options.headers.Authorization, `Bearer ${fixtureToken}`);
  assert.equal(JSON.parse(sentResume[0].options.body).operation, "op-A");
  assert.equal(vm.runInContext("pendingNonce", resume.context), "synthetic-action-nonce");
  assert.match(resume.nodes.get("#feedback").textContent, /Check its status/);
  button(stopped);
  assert.equal(resume.nodes.get("#resume").disabled, true);
  // Nothing offers to stop everything, whatever an earlier Stop left.
  for (const state of ["resumed", "no_operation", "stopping", "partial", "unknown"]) {
    button({state,operation:"op-A"});
    assert.deepEqual([resume.nodes.get("#resume").hidden, resume.nodes.get("#resume").disabled], [true, true]);
  }

  // `/stop all` is offered only where the running Gateway says that it is on.
  // now: neither a read that failed nor an old observation offers it.
  {
    const lost = () => Promise.resolve({ok:false, status:503, json:async () => ({detail:"Receiving metadata unavailable"})});
    let answer = lost;
    const page = boot((route) => route === "api/session" ? ok() : route === "api/state" ? answer() : unavailable());
    const state = (told, age = 0) => () => Promise.resolve({ok:true, json:async () => ({csrf:"fixture-csrf", provider:"fixture",
      observed_at:Date.now() / 1000 - age, sessions:[], host:{}, stop:{state:"no_operation", global_stop:told}})});
    const read = async (next) => { answer = next; await vm.runInContext("refresh(true)", page.context); await settle();
      return [page.nodes.get("#stop-all").hidden, page.nodes.get("#stop-one").hidden]; };
    await settle();
    for (const [name, next, offered] of [["on", state(true), true], ["off", state(false), false], ["an earlier Gateway", state(), false],
      ["not a yes", state("true"), false], ["on again", state(true), true], ["a failed read", lost, false], ["a second one", lost, false],
      ["recovered", state(true), true], ["an old observation", state(true, 60), false], ["a fresh one", state(true), true]])
      assert.deepEqual(await read(next), [!offered, offered], `${name}: ${page.nodes.get("#feedback").textContent}`);
    assert.equal(page.nodes.get("#feedback").textContent, "");
    // A daimon with no Telegram is told so in its conversation.
    const words = () => page.nodes.get("#stop-all").textContent;
    assert.doesNotMatch(String(words()), /in the conversation/);
    vm.runInContext('offerStop({ global_stop: true, stop_in_app: true })', page.context);
    assert.match(words(), /Send \/stop all in the conversation/);
    // Back after a while: not offered while the state is being read again.
    vm.runInContext("snapshot.observed_at -= 60", page.context);
    let release; answer = () => new Promise((done) => { release = () => done(state(true)()); });
    const again = vm.runInContext("refresh(true)", page.context); await settle();
    assert.equal(page.nodes.get("#stop-all").hidden, true, "Not from what was read long ago");
    release(); await again; assert.equal(page.nodes.get("#stop-all").hidden, false);
  }

  // An unavailable native probe cannot suppress operational incidents/controls.
  // All producer text stays literal, and acknowledgment IDs survive rerender.
  const incident = {projection:{producer_id:"fixture",incident_id:"one",phase:"index",
    summary:"<img src=x onerror=attack()>",action:"Restore credit",processing_state:"open"},
    freshness:"stale",deliveries:[{state:"uncertain"}],acknowledgments:[]};
  const forPerson = {id:"b".repeat(32),since:1792000000,needs_you:true,title:"Something has a problem.",meaning:"A task waits.",next:"Write to me."};
  incident.person_alert = forPerson.id;
  const operations = {state:"available",observer_state:"unobserved",incidents:[incident],csrf:"alerts-csrf",
    person:{state:"known",alerts:[forPerson]},attention:{symbol:"🔴"}};
  const answers = (value) => () => Promise.resolve({ok:true,json:async () => value});
  const acknowledged = {...operations,attention:{symbol:""},person:{state:"known",alerts:[]},
    incidents:[{...incident,acknowledgments:[{request_id:"one"}],person_alert:null}]};
  let answer = answers(operations);
  const independent = boot((route) => route === "api/session" ? ok()
    : route === "api/alerts/acknowledge" ? Promise.resolve({ok:true,json:async () => ({request_id:"one"})})
    : unavailable(), () => answer());
  await settle();
  assert.equal(independent.nodes.get("#overview").textContent,"State unavailable");
  assert.equal(independent.nodes.get("#operations").hidden,false);
  assert.equal(independent.nodes.get("#operations").dataset.attention,"true");
  assert.match(independent.nodes.get("#operations-summary").textContent,/^🔴 Alerts · 1 for you$/);
  assert.match(independent.nodes.get("#alerts-state").textContent,/not been established/);
  assert.doesNotMatch(independent.nodes.get("#alerts-state").textContent,/waits was looked at/);
  vm.runInContext('alerts('+JSON.stringify({...operations,deliveries_behind_since:1793470000})+')',independent.context);
  assert.match(independent.nodes.get("#alerts-state").textContent,/Not every notice that waits was looked at yet, since .*2026/);
  vm.runInContext('alerts('+JSON.stringify(operations)+')',independent.context);
  const record = () => independent.nodes.get("#incidents").children.find((n) => n.className === "incident-record");
  assert.notEqual(record().open,true,"The technical record waits for who wants it");
  const activeArticle = () => record().children.find((n) => n.dataset?.processingState === "open");
  const article = activeArticle();
  assert.equal(article.children[1].textContent,"fixture · index");
  assert.equal(article.children[2].textContent,"Reported by: fixture · Resource: Unspecified");
  assert.equal(article.children[3].textContent,incident.projection.summary);
  assert.equal(article.children[5].children[0].textContent,"Issue date unavailable");
  const dated = {...incident, accepted_at:1793470000, observed_at:1793470000,
    projection:{...incident.projection,source_at:1792000000,updated_at:1793000000}};
  vm.runInContext('alerts('+JSON.stringify({...operations,incidents:[dated]})+')',independent.context);
  const dates = activeArticle().children[5];
  assert.equal(dates.children[0].textContent,"Issued: ");
  assert.equal(dates.children[1].datetime,new Date(dated.projection.source_at*1000).toISOString());
  assert.equal(dates.children[2].textContent," · Updated: ");
  assert.equal(dates.children[3].datetime,new Date(dated.projection.updated_at*1000).toISOString());
  // Current and legacy memory producers identify DMK without hiding exact provenance.
  for (const producer of ["hmk-compaii", "dmk-oliva", "other-reporter"]) {
    const attributed = {...incident, projection:{...incident.projection,producer_id:producer,
      resource_ref:"memory-worker",phase:"capture"}};
    vm.runInContext('alerts('+JSON.stringify({...operations,incidents:[attributed]})+')',independent.context);
    assert.equal(activeArticle().children[1].textContent,
      `${producer === "other-reporter" ? producer : "DMK (Memory)"} · capture`);
    assert.equal(activeArticle().children[2].textContent,`Reported by: ${producer} · Resource: memory-worker`);
  }
  vm.runInContext('alerts('+JSON.stringify(operations)+')',independent.context);
  assert.equal(article.dataset.acknowledgment,"unacknowledged");
  const acknowledge = activeArticle().children.at(-1);
  answer = answers(acknowledged);
  await acknowledge.handlers.click();
  assert.equal(acknowledge.textContent,"Acknowledged");
  assert.equal(independent.nodes.get("#operations").dataset.attention,"false");
  assert.equal(independent.nodes.get("#operations-summary").textContent,"Alerts · nothing for you");
  // It goes when the service has it, and not when the next reading comes, however long that takes.
  answer = answers(operations); await vm.runInContext("sessionAlerts()",independent.context);
  assert.match(independent.nodes.get("#operations-summary").textContent,/1 for you/);
  let read; answer = () => new Promise((resolve) => { read = resolve; });
  const marking = activeArticle().children.at(-1).handlers.click(); await settle(); await settle();
  assert.equal(independent.nodes.get("#operations-summary").textContent,"⚪ Alerts · not known now");
  assert.equal(independent.nodes.get("#operations").dataset.attention,"false");
  assert(!texts(independent.nodes.get("#incidents")).includes(forPerson.title));
  read({ok:true,json:async () => acknowledged}); await marking;
  assert.equal(independent.nodes.get("#operations-summary").textContent,"Alerts · nothing for you");
  // What the daimon handles asks nothing of the person, also while many are open.
  vm.runInContext('alerts('+JSON.stringify({...operations,incidents:[incident,incident],attention:{symbol:""},person:{state:"known",alerts:[]}})+')',independent.context);
  assert.equal(independent.nodes.get("#operations-summary").textContent,"Alerts · nothing for you");
  assert.equal(independent.nodes.get("#operations").dataset.attention,"false");
  vm.runInContext('alerts('+JSON.stringify({...operations,attention:{symbol:"⚪"},person:{state:"unknown",alerts:[]}})+')',independent.context);
  assert.equal(independent.nodes.get("#operations-summary").textContent,"⚪ Alerts · not known now");
  // What came while it was being acknowledged is newer: an older answer never takes its place.
  const other = {...operations,attention:{symbol:"🟠"},person:{state:"known",alerts:[{...forPerson,id:"c".repeat(32),title:"Another one."}]}};
  vm.runInContext('alerts('+JSON.stringify(operations)+')',independent.context);
  let finishOlder; answer = () => new Promise((resolve) => { finishOlder = resolve; });
  const older = activeArticle().children.at(-1).handlers.click(); await settle();
  answer = answers(other); await vm.runInContext("sessionAlerts()",independent.context);
  finishOlder({ok:true,json:async () => acknowledged}); await older;
  assert.equal(independent.nodes.get("#operations-summary").textContent,"🟠 Alerts · 1 for you");
  assert(texts(independent.nodes.get("#incidents")).includes("Another one."));
  // What cannot be read is not known: nothing of before stays as if it were now.
  answer = () => Promise.resolve({ok:false,status:503,json:async () => ({})});
  await vm.runInContext("sessionAlerts()",independent.context);
  assert.equal(independent.nodes.get("#operations-summary").textContent,"⚪ Alerts · not known now");
  assert.equal(independent.nodes.get("#operations").dataset.attention,"false");
  assert(!texts(independent.nodes.get("#incidents")).includes("Another one."));
  {
  // What was answered stops being shown when it does not hold any more, also while the next reading hangs.
  const finite = {...operations,person:{...operations.person,valid_for:1}};
  const summary = () => independent.nodes.get("#operations-summary").textContent;
  const deadline = () => [...independent.timers.values()].filter((t) => t.milliseconds <= 1000 && t.milliseconds > 0);
  const unheld = deadline().length;
  answer = answers(finite); await vm.runInContext("sessionAlerts()",independent.context);
  assert.match(summary(),/1 for you/);
  const [held] = deadline().slice(-1); assert.equal(deadline().length,unheld+1);
  answer = () => new Promise(() => {}); independent.context.document.hidden = false;
  const readings = () => independent.requests.filter((r) => r.route === "api/alerts").length, before = readings();
  held.callback();
  assert.equal(summary(),"⚪ Alerts · not known now");
  assert.equal(independent.nodes.get("#operations").dataset.attention,"false");
  assert(!texts(independent.nodes.get("#incidents")).includes(forPerson.title));
  assert.equal(readings(),before+1,"And it is read again");
  independent.context.document.hidden = true;
  // Nor is one shown that holds no more when it comes.
  for (const valid_for of [0,-1]) {
    answer = answers({...operations,person:{...operations.person,valid_for}});
    await vm.runInContext("sessionAlerts()",independent.context);
    assert.equal(summary(),"⚪ Alerts · not known now");
  }
  answer = () => new Promise((resolve) => setTimeout(() => resolve({ok:true,
    json:async () => ({...operations,person:{...operations.person,valid_for:0.02}})}),40));
  await vm.runInContext("sessionAlerts()",independent.context);
  assert.equal(summary(),"⚪ Alerts · not known now");
  }
  answer = answers(acknowledged);
  const sent = independent.requests.find((r) => r.route === "api/alerts/acknowledge");
  assert.equal(sent.options.headers["X-Dashboard-CSRF"],"alerts-csrf");
  const original = JSON.parse(sent.options.body).request_id;
  vm.runInContext('alerts('+JSON.stringify(operations)+')', independent.context);
  await activeArticle().children.at(-1).handlers.click();
  assert.equal(JSON.parse(independent.requests.filter((r) => r.route === "api/alerts/acknowledge").at(-1).options.body).request_id,original);
  assert.equal(independent.requests.some((r) => r.route === "api/resume"),false);
  // A resolved incident disappears from the human's view: no history, badge, note or attention.
  const resolved = {...incident, projection:{...incident.projection,processing_state:"resolved"}};
  for (const shape of [{incidents:[],resolved_incidents:[resolved]},{incidents:[resolved],resolved_incidents:[resolved]}]) {
    vm.runInContext('alerts('+JSON.stringify({...operations,...shape,attention:{symbol:""},person:{state:"known",alerts:[]}})+')',independent.context);
    assert.equal(independent.nodes.get("#operations").dataset.attention,"false");
    assert.equal(independent.nodes.get("#operations-summary").textContent,"Alerts · nothing for you");
    const shown = record().children;
    assert.equal(shown.some((n) => n.className === "incident-history"),false);
    assert.equal(shown.some((n) => n.dataset?.processingState === "resolved"),false);
    assert.doesNotMatch(shown.map((n) => n.textContent || "").join(" "),/Resolved/);
    // The empty notice counts open incidents, so a served resolved one cannot suppress it.
    assert.equal(shown.some((n) => n.textContent === "No open incidents reported in this receiving scope."),true);
  }
  // Acknowledgment changes attention; it never moves an open failure into history.
  const acknowledgedOpen = {...incident,acknowledgments:[{request_id:"ack-confirmed"}]};
  vm.runInContext('alerts('+JSON.stringify({...operations,incidents:[acknowledgedOpen],resolved_incidents:[resolved]})+')',independent.context);
  assert.equal(activeArticle().dataset.processingState,"open");
  assert.equal(activeArticle().dataset.acknowledgment,"acknowledged");
  // Traffic renders independently and keeps labels literal. Missing capture never claims health.
  const observed = {state:"available",observed_at:Date.now()/1000,capture_started:Date.now()/1000-300,
    meter_healthy:true,alerts_state:"available",requests_last_5m:150,dropped_records:2,
    cooldown:{state:"active",until:Date.now()/1000+120,methods:["sendMessage"]},
    totals:{requests:150,rate_limited:1,request_bytes:100,response_bytes:200,unknown_source:2,unknown_topic:3,incomplete:1},
    minutes:[],sources:[{source:"bridge",method:"sendChatAction",requests:149,rate_limited:0}],
    topics:[{name:"<img onerror=attack()>",requests:149,rate_limited:0}]};
  vm.runInContext('traffic('+JSON.stringify(observed)+')', independent.context);
  assert.match(independent.nodes.get("#traffic-summary").textContent,/30\/min.*Telegram limited/);
  assert.match(independent.nodes.get("#traffic-status").textContent,/Retry deadline/);
  assert.equal(independent.nodes.get("#traffic-topics").children[0].children[0].textContent, observed.topics[0].name);
  assert.equal(independent.nodes.get("#traffic-chart").children.length,60);
  observed.cooldown.state="awaiting_recovery";
  vm.runInContext('traffic('+JSON.stringify(observed)+')', independent.context);
  assert.match(independent.nodes.get("#traffic-status").textContent,/deadline alone does not confirm recovery/);
  vm.runInContext('traffic({state:"unavailable"})', independent.context);
  assert.equal(independent.nodes.get("#traffic-topics").children.length,0);
  assert.match(independent.nodes.get("#traffic-status").textContent,/cannot be confirmed/);
  assert.match(vm.runInContext('recoveryLabel({enabled:true,state:"waiting",next_attempt_at:Math.floor(Date.now()/1000)+120})', independent.context), /Goal recovery.*Waiting to retry.*next check/);
  assert.match(vm.runInContext('recoveryLabel({state:"uncertain"})', independent.context), /automatic replay held/);
  assert.equal(vm.runInContext('recoveryLabel({state:"untrusted provider text"})', independent.context), "");
  const disabledRecovery=vm.runInContext('recoveryLabel({enabled:false,state:"waiting",next_attempt_at:1})', independent.context);
  assert.match(disabledRecovery,/Disabled/);assert.doesNotMatch(disabledRecovery,/next check/);
  await require("./dashboard_health_ui.js")();
  console.log("dashboard UI: hidden launch, retry, HTTP deadlines and uncertain Resume passed");
})().catch((error) => { console.error(error); process.exitCode = 1; });

// Run appearance recovery through the existing dashboard CI entrypoint.
require("./dashboard_homemaker_ui.js");
