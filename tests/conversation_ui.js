// Exercise the shipped conversation state machine with synthetic DOM/network.
// No native sessions, external providers, or models are called.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const vm = require("node:vm");

function boot(readOnly=false,standalone=false,options={}) {
  const artifactPayload=options.artifactBytes||"Actual fixture file",artifactMime=options.artifactMime||"application/octet-stream";
  const optionsForFixture=options;const streamedTransports=[];const budgetControlReceipts=new Map();
  const nodes = new Map(), requests = [], audioCalls=[], sourceOverrides=new Map();
  const copied=[],fileReads=[],recoveryPosts=[],statusReads=[],mediaActions=new Map();const mediaSession={setActionHandler:(name,fn)=>mediaActions.set(name,fn)};
  const gaps=new Map(),documentEvents=new Map(),windowEvents=new Map();
  const subscribe=(events,name,fn)=>events.set(name,[...(events.get(name)||[]),fn]);
  const clock={pending:()=>[...gaps.values()].map(t=>t.ms),fire(ms){
    const selected=[...gaps].filter(([,timer])=>timer.ms===ms);
    for(const [id,timer] of selected){gaps.delete(id);timer.fn();}
  }};
  const timeout=(fn,ms)=>{
    if(options.reread && [1000,2000,4000,8000,10000].includes(ms)){const id={};gaps.set(id,{fn,ms});return id;}
    if(options.clock && [60,180,450,1200].includes(ms)){const id={};gaps.set(id,{fn,ms});return id;}
    return setTimeout(fn,ms);
  };
  const cancelTimeout=id=>{if(gaps.has(id))gaps.delete(id);else clearTimeout(id);};
  let capture,intersection,pageFailure,continuousHooks,continuousMode,continuousSession,nativeHooks,nativeSession;const continuousCalls=[],microphoneConfigs=[];const replyTexts=new Map(),partReads=[],replyHolds=new Map();
  function element() {
    return {
      children: [], dataset: {}, handlers: {}, classList: {toggle() {}, contains() {return false;}},
      textContent: "", value:"", paused: true,
      setAttribute(name, value) { this[name] = value; },
      removeAttribute(name) { delete this[name]; },
      addEventListener(name, fn) { this.handlers[name] = fn; },
      append(...children) { this.appendCalls=(this.appendCalls||0)+1;for(const child of children){if(child.parentNode&&child.parentNode!==this)child.remove();child.parentNode=this;const at=this.children.indexOf(child);if(at>=0)this.children.splice(at,1);this.children.push(child);} },
      prepend(...children) {for(const child of [...children].reverse())this.insertBefore(child,this.children[0]);},
      replaceChildren(...children) { this.children = children; },
      insertBefore(child, before) {
        if(child.parentNode&&child.parentNode!==this)child.remove();child.parentNode=this;
        const previous = this.children.indexOf(child);
        if (previous >= 0) this.children.splice(previous,1);
        const at = this.children.indexOf(before);
        this.children.splice(at < 0 ? this.children.length : at, 0, child);
      },
      requestSubmit() {return this.handlers.submit?.({preventDefault(){}});},
      dispatchEvent(event) {return this.handlers[event.type]?.(event);},
      click() {this.clicked=true;},remove() {this.removed=true;if(this.parentNode){const at=this.parentNode.children.indexOf(this);if(at>=0)this.parentNode.children.splice(at,1);this.parentNode=undefined;}},
      before(...nodes) {this.beforeNodes=nodes;}, pause() { this.paused = true; }, play() {this.paused=false;this.ended=false;return Promise.resolve();}, load() {},
    };
  }
  const document = {
    documentElement:{dataset:{},lang:options.language||"en"}, hidden: false, body: element(), addEventListener(name,fn) {subscribe(documentEvents,name,fn);}, createElement: element,
    querySelector(selector) {
      if (!nodes.has(selector)) nodes.set(selector, element());
      return nodes.get(selector);
    },
  };
  let presentationProfile="simple";
  let count = 8, arriveDuringRecent = false, heldValidation, validationPending=false, renderAudio=false, multipart=false,audioFailures=0;
  const source = n => ({id:`native:${n}`, kind:standalone&&n===1?"integrator_progress":"integrator_answer", sequence:n, observed_at:new Date(1704067200000+n*1000).toISOString(),
    revision:`revision-${n}`, text_sha256:`sha-${n}`, preview:`Reply ${n}`,...sourceOverrides.get(n)});
  const originals = new Map(), telegramOriginals = new Map(), nativeRequests = new Map(), humanTasks=new Map(), nativePosts = [],taskPosts=[];
  let losePost = false, offlinePost = false, heldPost, heldInputs, heldRequests, heldStatus, heldRoute, routePhase="accepted", submitPhase = "accepted";
  // options.hold keeps each request that matches unanswered: its end is the test's.
  const heldRequest=route=>options.hold?.match.test(route)&&new Promise((resolve,reject)=>options.hold.calls.push({resolve,reject}));
  const api = async (route, body) => {
    const kept=heldRequest(route);if(kept)await kept;
    const whole=/^gateway\/v1\/stream\/(\d+)\/text$/.exec(route);
    if(whole&&options.wholeHeld)return new Promise((resolve,reject)=>options.wholeHeld.push({reject,resolve:()=>resolve({schema:'daimon.gateway-stream/v1',seq:Number(whole[1]),text:options.wholeText})}));
    if(whole){if(options.wholeStatus)throw Object.assign(Error('Synthetic'),{status:options.wholeStatus});return {schema:'daimon.gateway-stream/v1',seq:Number(whole[1]),text:options.wholeText};}
    const url = new URL(route, "https://fixture.invalid/");
    // Original list/submit/receipt/trace use Gateway client API v1 only.
    assert(!/^\/interaction\/inputs(?:\/[^/]+(?:\/trace)?)?$/.test(url.pathname),'Legacy original route '+url.pathname);
    if(url.pathname==="/interaction/commands"){
      requests.push({commands:url.searchParams.get("source"),body});
      return options.commandCatalog;
    }
    if(url.pathname==="/interaction/coordination"){requests.push({budget:true,body});return options.budgetReport;}
    if(url.pathname==="/interaction/coordination/control"){
      requests.push({budgetControl:true,body});
      if(!budgetControlReceipts.has(body.nonce)){
        const root=options.budgetReport.episodes[0].accounts.find(a=>a.kind==="episode");
        assert.equal(body.expected_revision,root.control_revision);
        root.paused=body.paused;root.control_revision++;
        budgetControlReceipts.set(body.nonce,{state:"confirmed",paused:root.paused,control_revision:root.control_revision});
      }
      if(options.controlLost){options.controlLost=false;throw Error("Synthetic lost control return");}
      return budgetControlReceipts.get(body.nonce);
    }
    if(pageFailure && url.pathname==="/interaction"){const value=typeof pageFailure==='string'?{name:pageFailure}:pageFailure;pageFailure=false;throw Object.assign(Error("Synthetic network suspension"),value);}
    if(url.pathname==="/interaction" && options.beforeTimeline)await options.beforeTimeline();
    if(url.pathname==='/interaction/telegram-inputs'){
      if(options.telegramDenied)throw Object.assign(Error('Telegram observation denied'),{status:403});
      const before=Number(url.searchParams.get('before')),after=url.searchParams.get('direction')==='after';
      const rows=[...telegramOriginals.values()].filter(v=>after?v.sequence>before:!before||v.sequence<before).sort((a,b)=>after?a.sequence-b.sequence:b.sequence-a.sequence);
      const items=rows.slice(0,8).map(v=>options.inputPreviews?{...v,text:undefined,preview:Array.from(v.text).slice(0,1000).join('')}:{...v});requests.push({telegram:true,body});
      return {schema:'telecodex.telegram-input-list/v1',instructions:Object.fromEntries(items.filter(v=>v.stands).map(v=>[v.instruction,v.stands])),binding:'fixture',items,cursor:items.at(-1)?.sequence||0,newest:Math.max(0,...items.map(v=>v.sequence)),more:rows.length>8};
    }
    if(url.pathname.endsWith('/trace/original')) {
      const id=decodeURIComponent(url.pathname.split('/').at(-3)),offset=Number(url.searchParams.get('offset'));
      const chars=Array.from((originals.get(id)||telegramOriginals.get(id)).text),end=options.inputPreviews?Math.min(offset+2048,chars.length):chars.length;
      if(options.inputPreviews)requests.push({originalPart:id,offset});
      return {id,source:'original',offset,text:chars.slice(offset,end).join(''),next_offset:end<chars.length?end:null};
    }
    if(url.pathname.endsWith('/trace')) {
      const id=decodeURIComponent(url.pathname.split('/').at(-2)),original=originals.get(id)||telegramOriginals.get(id);
      requests.push({trace:id,body});
      return {schema:'telecodex.conversation-trace/v1',id,text:original.longTrace?original.text.slice(0,2):original.text,text_next_offset:original.longTrace?2:null,phase:original.phase,read_only:true,
        ...(original.stands?{instructions:{[original.routing.instruction]:original.stands}}:original.instructions?{instructions:original.instructions}:{}),
        routes:[{label:'Alpha',instruction:original.stands?original.routing.instruction:'retained-instruction',requests:['parent-request'],relation:{kind:'amends'},transport_phase:original.stands?original.routing.phase:'accepted',forwarded_original:'Exact correction <script>literal</script>',target_available:true,results:[]}],
        evidence:'Receiver-retained original; native acceptance is not incorporation.'};
    }
    if (url.pathname === "/interaction/tasks") return {binding:"fixture",items:[...humanTasks.values()],cursor:humanTasks.size,more:false};
    if (url.pathname.startsWith("/interaction/tasks/")) {
      const task=humanTasks.get(url.pathname.split("/").at(-1));
      if(body){taskPosts.push({...body});task.state='cancelled';task.can_dismiss=false;return {id:task.id,binding:'fixture',revision:body.revision,dismissed:true};}
      return {...task,offset:0,next_offset:null};
    }
    if (url.pathname === "/interaction/requests") {
      if(options.requestFailure)throw new TypeError("Synthetic question registry outage");
      if(heldRequests){const held=heldRequests;heldRequests=undefined;held.started();await held.promise;}
      return {binding:"fixture",items:options.omitRequests?[]:[...nativeRequests.values()],cursor:nativeRequests.size,more:false};
    }
    if (url.pathname.startsWith("/interaction/requests/")) {
      if(options.questionDetailFailure)throw Object.assign(Error("Request no longer available"),{status:404});
      if (body) {nativePosts.push(JSON.parse(JSON.stringify(body)));throw new TypeError("Lost decision acknowledgement");}
      return {...nativeRequests.get(url.pathname.split("/").at(-1)),offset:0,next_offset:null};
    }
    if (url.pathname === "/gateway/v1/originals" && body) {
      if (offlinePost) {offlinePost=false;throw new TypeError("Offline before HTTP delivery");}
      const value = {...body,sequence:originals.size+1,phase:submitPhase,new_input:!originals.has(body.id)};
      originals.set(body.id,value);
      if (heldPost) { heldPost.started=true; await heldPost.promise; }
      if (losePost) { losePost=false; throw new TypeError("Lost POST acknowledgement"); }
      return value;
    }
    if (url.pathname.endsWith("/retry") && body) {
      recoveryPosts.push(body);const id=url.pathname.split("/").at(-2);
      const old=originals.get(id),value={...old,recoveries:[],routing:{...old.routing,phase:"accepted"}};
      originals.set(id,value);
      if(options.loseRecovery){options.loseRecovery=false;throw new TypeError("Lost recovery acknowledgment");}
      return value;
    }
    if (url.pathname.endsWith("/voice-again") && body) {
      const id=url.pathname.split("/").at(-2);recoveryPosts.push({id,...body});
      if(options.loseRecovery){options.loseRecovery=false;throw new TypeError("Lost recovery acknowledgment");}
      if(options.holdAgain){const answer={...originals.get(id),...options.voiceAgain};await options.holdAgain;return answer;}
      if(options.voiceAgain)originals.set(id,{...originals.get(id),...options.voiceAgain});
      return originals.get(id);
    }
    if (url.pathname.endsWith("/route") && body) {
      const id=url.pathname.split("/").at(-2);
      const value={...originals.get(id),phase:"routed",routing:{target:{thread_id:7},label:"Alpha",instruction:"instruction-1",phase:routePhase},continuation:{source:`input:${id}`,revision:"a".repeat(64)}};
      if(heldRoute){const held=heldRoute;heldRoute=undefined;held.started();await held.promise;}
      originals.set(id,value);return value;
    }
    if(url.pathname==="/interaction/foreground")return {items:options.foreground||[],before:0,more:false};
    if (url.pathname.startsWith("/gateway/v1/originals/")) {
      statusReads.push(url.pathname);
      if (heldStatus) {const held=heldStatus;heldStatus=undefined;held.started();await held.promise;if(held.fail)throw new TypeError("Delayed status failure");}
      return originals.get(url.pathname.split("/").at(-1));
    }
    if (url.pathname === "/gateway/v1/originals") {
      options.inputReads=(options.inputReads||0)+1;
      if(options.failInputs>0){options.failInputs--;throw new TypeError("Synthetic lost read");}
      const before=Number(url.searchParams.get("before")), direction=url.searchParams.get("direction");
      const rows=[...originals.values()].filter(v=>direction==="after"?v.sequence>before:!before||v.sequence<before);
      rows.sort((a,b)=>direction==="after"?a.sequence-b.sequence:b.sequence-a.sequence);
      const selected=rows.slice(0,8);
      const snapshot={binding:"fixture",...(options.inputEntryBinding?{entry_binding:options.inputEntryBinding}:{}),csrf:"synthetic",instructions:Object.fromEntries(selected.filter(v=>v.stands).map(v=>[v.routing.instruction,v.stands])),routing_choices:[{selector:"t7",label:"Alpha"},{selector:"t8",label:"Beta"}],items:selected.map(v=>options.inputPreviews?{...v,text:undefined,preview:Array.from(v.text).slice(0,1000).join('')}:{...v}),cursor:selected.at(-1)?.sequence||0,newest:Math.max(0,...selected.map(v=>v.sequence)),more:rows.length>8};
      if (heldInputs && (!heldInputs.direction || heldInputs.direction===direction)) {const held=heldInputs;heldInputs=undefined;held.started();await held.promise;}
      return snapshot;
    }
    if (url.pathname.endsWith("/part")) {
      if (heldValidation) { const held=heldValidation;heldValidation=undefined;held.started = true;validationPending=true; return held.promise.finally(()=>{validationPending=false;}); }
      const sourceId=url.searchParams.get('source'),offset=Number(url.searchParams.get('offset'));
      partReads.push({source:sourceId,offset});
      if(options.failTextOnce===sourceId){delete options.failTextOnce;throw new TypeError('Synthetic text connection lost');}
      if(sourceId.startsWith('live:')){
        const fields=sourceId.split(':'),end=Number(fields[4]),text=Array.from(options.liveText||options.responseDraft?.text||'').slice(0,end).join('');
        if(require('node:crypto').createHash('sha256').update(text).digest('hex')!==fields[5])throw Object.assign(Error('Changed live prefix'),{status:409});
        return {text:Array.from(text).slice(offset).join(''),offset,next_offset:null};
      }
      if(replyHolds.has(sourceId)){const hold=replyHolds.get(sourceId);replyHolds.delete(sourceId);hold.started();await hold.promise;}
      if(replyTexts.has(sourceId)){const text=Array.from(replyTexts.get(sourceId)),end=Math.min(offset+1600,text.length);return {text:text.slice(offset,end).join(''),next_offset:end<text.length?end:null};}
      return {text:"Selected reply", next_offset:null};
    }
    const direction = url.searchParams.get("direction");
    const cursor = Number(url.searchParams.get("native"));
    requests.push({direction, cursor});
    if (direction === "before" && arriveDuringRecent) { count += 9; arriveDuringRecent = false; }
    const numbers = Array.from({length:count}, (_, n) => n + 1)
      .filter(n => direction === "after" ? n > cursor : !cursor || n < cursor);
    if (direction === "before") numbers.reverse();
    const selected = numbers.slice(0, 8);
    return {binding:options.binding||"fixture", csrf:"synthetic",can_view_coordination:options.budgetsGranted===true,can_converse_native:options.nativeVoice===true,can_converse_codex:options.webRtcDriver?.engine==='codex',can_converse_public_live:options.webRtcDriver?.engine==='gpt-live',can_converse:options.continuous===true,can_converse_continuous:options.continuous===true, response_draft:options.responseDraft, can_listen:true,voice_services_default:options.openaiDefault?'openai':'current',voice_services_only:options.openaiOnly?'openai':null,speech_default_provider:options.speechDefaultProvider||null,can_openai_speech_backup:options.openaiSpeechBackup===true,can_openai_conversation:options.openaiConversation===true,openai_can_stream_speech:options.openaiStreamSpeech===true,openai_speech_live_response:options.openaiConversation===true,openai_can_stream_transcribe:options.openaiCaptions===true,can_openai_live_result:options.liveResult===true,can_openai_converse_continuous:options.openaiCanonical===true,can_previous_live_result:options.previousLiveResult===true,can_reply_updates:true,can_speak_live_response:options.liveSpeech===true,can_report_playback:options.playback===true,can_report_word_position:options.wordTiming===true,can_stream_speech:options.speechDefaultProvider==='local-command'?false:(options.openaiDefault?false:options.progressive===true),previous_can_stream_speech:options.progressive===true,can_download_files:options.fileAccess===true,can_open_stream_files:options.streamFiles===true,artifacts:options.artifacts,presentation_profile:presentationProfile,
      items:selected.map(source), cursor:{delivery:0,native:selected.at(-1) || cursor},
      newest:{delivery:0,native:Math.max(0,...selected)}, more:numbers.length > 8};
  };
  const context = vm.createContext({performance:options.monotonic?{now:options.monotonic}:performance,crypto:require("node:crypto").webcrypto,Date:optionsForFixture.confirmNow===undefined?Date:class extends Date{static now(){return optionsForFixture.confirmNow;}},window:{navigator:{language:options.language||'en',mediaSession,clipboard:options.copyRich?{write:async items=>{copied.push(await (await items[0].data['text/plain']).text());}}:{writeText:async text=>{if(options.copyDenied)throw Error("Clipboard permission denied");copied.push(text);}}},ClipboardItem:options.copyRich?class{constructor(data){this.data=data;}}:undefined,localStorage:options.followStorage?{getItem:key=>options.followStorage.get(key)??null,setItem:(key,value)=>options.followStorage.set(key,value)}:undefined,addEventListener(name,fn) {subscribe(windowEvents,name,fn);}}, document,
    location:{href:"https://fixture.invalid/?view=conversation"}, history:{replaceState() {}},
    URL, URLSearchParams, Event, AbortController, setTimeout:timeout, clearTimeout:cancelTimeout, TextEncoder, Blob, crypto:options.immediateHash?{...require("node:crypto"),subtle:{digest:(_algorithm,bytes)=>Promise.resolve(require("node:crypto").createHash('sha256').update(new Uint8Array(bytes)).digest())}}:options.hashHold?{...require("node:crypto"),subtle:{digest:(algorithm,bytes)=>options.hashHold.active?new Promise(resolve=>options.hashHold.releases.push(()=>resolve(require("node:crypto").createHash('sha256').update(bytes).digest()))):require("node:crypto").subtle.digest(algorithm,bytes)}}:require("node:crypto"),
    fetch:(_route, options) => {
      const kept=heldRequest(_route);if(kept)return kept;
      if(_route.startsWith('api/gateway/v1/stream/')){fileReads.push(_route);return Promise.resolve(optionsForFixture.fileStatus?new Response('{}',{status:optionsForFixture.fileStatus}):new Response(artifactPayload));}
      if(_route.startsWith('api/interaction/artifacts/'))return Promise.resolve(new Response(artifactPayload,{headers:{'Content-Type':artifactMime,'X-Artifact-Sha256':require('node:crypto').createHash('sha256').update(artifactPayload).digest('hex')}}));
      audioCalls.push(JSON.parse(options.body));
      optionsForFixture.preparationSignals?.push(options.signal);
      const parsedAudio=JSON.parse(options.body);
      if((optionsForFixture.localBackupFailure || optionsForFixture.localBackupFailOffset===parsedAudio.offset) && !parsedAudio.speech_provider){
        return Promise.resolve(new Response(JSON.stringify({detail:'Ratios could not read this message. You can choose OpenAI in Settings.',speech_provider:'local-command',backup_available:true,backup_provider:'openai'}),{status:503,headers:{'x-speech-provider':'local-command','x-speech-backup-available':'openai'}}));
      }
      if(audioFailures){audioFailures--;return Promise.resolve(new Response(JSON.stringify({detail:'Synthetic TTS outage'}),{status:503}));}
      if(renderAudio && parsedAudio.source.startsWith('live:')){
        const selected=parsedAudio,end=Number(selected.source.split(':')[4]),text=Array.from(optionsForFixture.liveText||optionsForFixture.responseDraft.text).slice(selected.offset,end).join('');
        const data=Buffer.from('synthetic live audio'),hash=require('node:crypto').createHash('sha256');
        return Promise.resolve(new Response(data,{headers:{...(optionsForFixture.progressive?{'content-type':'application/x-ndjson','x-audio-encoding':'mp3'}:{}),'x-presentation-source':selected.source,'x-presentation-revision':selected.revision,'x-presentation-offset':String(selected.offset),'x-presentation-next-offset':'','x-presentation-end-offset':String(end),'x-presentation-text-sha256':hash.update(text).digest('hex'),'x-presentation-prefetch':'true','x-audio-sha256':require('node:crypto').createHash('sha256').update(data).digest('hex')}}));
      }
      if(renderAudio){
        const selected=parsedAudio;if(optionsForFixture.failOffset===selected.offset)return Promise.resolve(new Response(JSON.stringify({detail:'Synthetic future preparation outage'}),{status:503}));const data=Buffer.from('synthetic audio'),hash=require('node:crypto').createHash('sha256').update(data).digest('hex');
        const providerHeader=selected.speech_provider==='openai'?'openai-realtime':(selected.speech_provider||optionsForFixture.speechDefaultProvider||undefined);
        if(optionsForFixture.incremental){
          const chars=Array.from(replyTexts.get(selected.source)||'Selected reply'),end=Math.min(chars.length,selected.offset+(selected.offset===0?120:300));
          const text=chars.slice(selected.offset,end).join(''),sha=require('node:crypto').createHash('sha256').update(text).digest('hex');
          const body=optionsForFixture.holdFirstBody && selected.offset===0 ? new ReadableStream({
            start(controller){
              optionsForFixture.holdFirstBody.release=()=>{controller.enqueue(data);controller.close();};
              options.signal.addEventListener('abort',()=>controller.error(new Error('Synthetic download cancelled')),{once:true});
            }
          }) : data;
          const response=new Response(body,{headers:{...(providerHeader?{'x-speech-provider':providerHeader}:{}),...(optionsForFixture.progressive?{'content-type':'application/x-ndjson','x-audio-encoding':optionsForFixture.audioEncoding||'mp3'}:{}),'x-presentation-source':selected.source,'x-presentation-revision':selected.revision,'x-presentation-offset':String(selected.offset),'x-presentation-next-offset':end<chars.length?String(end):'',...(optionsForFixture.liveLookahead && end<chars.length && end+300<chars.length?{'x-presentation-lookahead-offset':String(end+300)}:{}),'x-presentation-end-offset':String(end),'x-presentation-text-sha256':sha,'x-presentation-prefetch':'true','x-audio-sha256':hash}});
          if(optionsForFixture.futureReleases && selected.offset>0)return new Promise((resolve,reject)=>{optionsForFixture.futureReleases.set(selected.offset,()=>resolve(response));options.signal.addEventListener('abort',()=>reject(new Error('Synthetic preparation cancelled')),{once:true});});
          return Promise.resolve(response);
        }
        return Promise.resolve(new Response(data,{headers:{...(providerHeader?{'x-speech-provider':providerHeader}:{}),'x-presentation-source':selected.source,'x-presentation-revision':selected.revision,'x-presentation-offset':String(selected.offset),'x-presentation-next-offset':multipart&&selected.offset===0?'1600':'','x-audio-sha256':hash}}));
      }
      return new Promise((_resolve, reject) => {
      options.signal.addEventListener("abort", () => reject(new Error("Aborted")), {once:true});
    });},
  });
  vm.runInContext(fs.readFileSync("dashboard/web/requests.js", "utf8"), context);
  vm.runInContext(fs.readFileSync("dashboard/web/gateway-client.js", "utf8"), context);
  vm.runInContext(fs.readFileSync("dashboard/web/integrator-stream.js", "utf8"), context);
  vm.runInContext(fs.readFileSync("dashboard/web/microphone.js", "utf8"), context);
  if(options.capture)context.window.VoiceInput={mount(value){capture=value;return {configure(...args){microphoneConfigs.push(args);},reset(){},deactivate(){},observe(){},pauseEditing:()=>{continuousCalls.push(['edit-pause']);return true;},editDraft:text=>continuousCalls.push(['edit-draft',text]),ownsSend:()=>!!options.ownsVoice,submit:()=>options.voiceSubmit?.(),canStartContinuous:()=>true,canStartNative:()=>true,continuousOwner:v=>continuousCalls.push(['owner',v]),retainContinuous:v=>{continuousCalls.push(['retain',v]);return v;},commitContinuous:v=>{continuousCalls.push(['commit',v]);return v;},reviewContinuous:v=>continuousCalls.push(['review',v]),hold:()=>continuousCalls.push(['ordinary-hold']),startConversation:()=>continuousCalls.push(['ordinary-start'])};}};
  if(options.continuous){
    context.window.ContinuousConversation={create(hooks){continuousHooks=hooks;return continuousSession={active:false,floor:false,originals:[],canReconnect(){return !this.active;},reconnect(){continuousCalls.push(['reconnect']);this.start();},start(){this.active=true;continuousCalls.push(['start']);hooks.onState({active:true,starting:false,floor:false,pending:false});},hold(){this.active=false;continuousCalls.push(['hold']);return options.continuousHold?.();},release:id=>continuousCalls.push(['release',id])};}};
    if(options.continuousDriver){
      const driver=options.continuousDriver;
      context.window.crypto=context.crypto;
      context.window.navigator.mediaDevices={getUserMedia:async()=>({getTracks:()=>[{stop(){}}]})};
      const source={bytes:0,subscribe(fn){this.listener=fn;return ()=>{this.listener=undefined;};},observe(){},close(){},
        emit(n){this.bytes+=n;this.listener?.({pcm:new ArrayBuffer(n),totalBytes:this.bytes});}};
      context.window.StreamingVoice={
        openActivity:async hooks=>{driver.activity=hooks.onActivity;return {feed:()=>true,boundary:()=>true,close(){}};},
        openCapture:async()=>{driver.source=source;return source;},
        create:async()=>({state:'inactive',addEventListener(){},start(){this.state='recording';driver.ready=true;},stop(){this.state='inactive';}})
      };
      vm.runInContext(fs.readFileSync('dashboard/web/voice-session.js','utf8'),context);
      const create=context.window.ContinuousConversation.create;
      context.window.ContinuousConversation={create(hooks){continuousHooks=hooks;return continuousSession=create(hooks);}};
    }
    context.window.ConversationVoiceMode={mount(hooks){let enabled=false,direct=false;return continuousMode={active:false,updates:[],configure(value,next){if(this.active&&(!value||direct!==next))this.close();enabled=value;direct=next;},update(v){this.updates.push(v);if(v.connected===false)this.close();},open(){if(!enabled||!hooks.canEnter())return;hooks.onEnter();this.active=true;hooks.onSpeak();},suspend(){if(this.active)hooks.onSuspend();},reconnect(){if(hooks.canReconnect())return hooks.onReconnect();},resumeAudio(){hooks.onResumeAudio?.();},close(options){if(!this.active)return;this.active=false;hooks.onLeave(options);}};}};
  }
  Object.assign(context.window.navigator,options.device);
  if(options.progressive)context.window.SpeechStream={available:()=>true,open(_response,signal,{bufferedPcm}={}){
    const value={url:bufferedPcm?undefined:'blob:fixture-stream',bufferedPcm,signal,done:options.streamDone || Promise.resolve({complete:true,blob:new Blob(['verified encoded sample'],{type:'audio/mpeg'})}),onDecoderError(fn){this.decoderError=fn;},position:seconds=>options.wordPosition?.(seconds,Number(_response.headers.get("x-presentation-offset"))),cancelled:false,cancel(){this.cancelled=true;},onError(fn){this.transportError=fn;}};if(options.streamReady)value.ready=options.streamReady;streamedTransports.push(value);return value;
  }};
  if(options.liveSpeech)vm.runInContext(fs.readFileSync("dashboard/web/live-speech.js", "utf8"), context);
  if(options.timingEvents)context.window.ConversationTiming={mount:()=>Object.fromEntries(["bind","mark","input","source","pauseApplied"].map(name=>[name,(...args)=>options.timingEvents.push([name,...args])]))};
  if(options.nativeVoice)context.window.NativeConversation={supported:()=>true,create(hooks){nativeHooks=hooks;
    return nativeSession={active:false,floor:false,hasAudio:false,paused:false,originals:[],enabled:true,
      start(){this.active=true;continuousCalls.push(['native-start']);hooks.onState({active:true,starting:false,floor:false,pending:false});},
      hold(){this.active=false;continuousCalls.push(['native-hold']);},setEnabled(value){this.enabled=value;},
      pause(reason='manual'){this.paused=true;this.pauseReason=reason;hooks.onState({active:true,floor:false,pending:false,playback:'paused',pauseReason:reason});},
      resume(){this.paused=false;hooks.onState({active:true,floor:false,pending:false,playback:'playing'});},release(){}};
  }};
  if(options.nativeDriver){
    const driver=options.nativeDriver;context.window.crypto=context.crypto;context.window.location=context.location;context.navigator=context.window.navigator;
    context.window.navigator.mediaDevices={getUserMedia:async()=>({getTracks:()=>[{stop(){}}]})};
    context.WebSocket=class {
      static OPEN=1;
      constructor(){this.readyState=1;this.bufferedAmount=0;driver.socket=this;queueMicrotask(()=>this.onopen?.());}
      send(raw){if(typeof raw!=='string')return;const v=JSON.parse(raw);if(v.binding)queueMicrotask(()=>this.push({type:'ready',id:v.id,activity_mode:'manual'}));}
      push(v){this.onmessage({data:JSON.stringify(v)});}close(){this.readyState=3;}
    };
    context.window.AudioContext=class {
      constructor(){this.state='running';this.currentTime=0;this.destination={};driver.output=this;}
      suspend(){this.state='suspended';return Promise.resolve();}resume(){this.state='running';return Promise.resolve();}close(){this.state='closed';return Promise.resolve();}
      createBuffer(_channels,length,rate){return {duration:length/rate,copyToChannel(){}};}
      createBufferSource(){return {connect(){},disconnect(){},start(){},stop(){}};}
    };
    context.atob=atob;
    context.window.StreamingVoice={supported:()=>true,wav:parts=>new Blob(parts),openCapture:async()=>({subscribe(fn){driver.emit=fn;return ()=>{};},observe(){},start(){},close(){}})};
    vm.runInContext(fs.readFileSync('dashboard/web/native-conversation.js','utf8'),context);
    const create=context.window.NativeConversation.create;
    context.window.NativeConversation={supported:()=>true,create(hooks){const state=hooks.onState;hooks.onState=v=>{(driver.states||=[]).push(v);state(v);};return driver.engine=create(hooks);}};
    driver.pcm=n=>vm.runInContext(`new Uint8Array(${n}).buffer`,context);
  }
  if(options.workspace)context.window.SessionWorkspace={mount(hooks){options.workspace.hooks=hooks;return options.workspace;}};
  if(options.filesCapture)context.window.FileInput={mount(){return {capture:options.filesCapture,consumed(){},reset(){},hasFiles:()=>true};}};
  if(options.surface)context.window.ConversationSurface={create:hooks=>{options.surface.hooks=hooks;return options.surface;}};
  if(options.visualCapture)context.window.VisualInput={mount(){return {capture:options.visualCapture,consumed(){},reset(){}};}};
  if(options.webRtcDriver){
    const driver=options.webRtcDriver,name=driver.engine==='codex'?'CodexConversation':'PublicLiveConversation';
    context.window[name]={supported:()=>true,create(hooks){driver.hooks=hooks;return driver.session={active:false,originals:[],start(){this.active=true;hooks.onState({active:true,starting:false,playback:'idle',outputLevel:0});},hold(){this.active=false;},setEnabled(){},restoreHistory:async()=>{},reconcileHistory:async()=>driver.reconcile?.(),resetHistory(){}};}};
  }
  if(options.replyActivity){
    const activity=options.replyActivity;activity.levels=[];activity.clears=0;
    context.document.documentElement={dataset:{conversationLegacyAvatar:'true'}};
    context.window.AvatarWorkshopUI={mount:()=>({bind(){},reset(){},speechLevel:v=>activity.levels.push(v)})};
    context.window.WebRtcNativeAudio={watchElement(element,hooks){activity.element=element;activity.hooks=hooks;
      return {clear(){activity.clears++;hooks.onActivity(0);}};}};
  }
  if(options.companion){
    context.document.documentElement={dataset:{conversationLegacyAvatar:"true"}};
    context.window.ConversationCompanion={mount:()=>new Proxy({update:patch=>Object.assign(options.companion,patch)},{get:(value,key)=>value[key]||(()=>{})})};
  }
  vm.runInContext(fs.readFileSync("dashboard/web/reply-listen.js", "utf8"), context);
  vm.runInContext(fs.readFileSync("dashboard/web/conversation.js", "utf8"), context);
  if(options.reread)vm.runInContext(fs.readFileSync("dashboard/web/live.js", "utf8"), context);
  if(options.autoText)context.window.IntersectionObserver=class{
    constructor(callback){intersection=callback;}observe(){}unobserve(){}disconnect(){}
  };
  document.querySelector("#conversation-message").rows=1;
  const ui = context.window.Conversation.mount({api,readOnly,standalone,headers:() => ({}),setCsrf() {},modeChanged() {}});
  if(standalone){
    assert.equal(document.querySelector("#conversation-visual summary").textContent,"","Mount must preserve the authored paperclip, not overwrite it with text");
    assert.equal(document.querySelector("#conversation-message").rows,1);
    assert(!nodes.has("#conversation-sound-toggle"));
  }
  ui.authenticated();
  return {ui, copied,fileReads,statusReads, nodes, requests, originals,replyTexts,partReads,humanTasks,streamedTransports,
    continuous:()=>({hooks:continuousHooks,mode:continuousMode,session:continuousSession,calls:continuousCalls}),native:()=>({hooks:nativeHooks,session:nativeSession}),microphoneTranscript:value=>capture.onTranscript(value),microphoneState:(value,detail)=>capture.onActivity(value,detail),
    rangeGeometry(fn){context.document.createRange=fn;},
    reducedMotion(value){context.window.matchMedia=()=>({matches:value});},
    holdReplyText(id){let release,started;const entered=new Promise(yes=>{started=yes;}),promise=new Promise(yes=>{release=yes;});replyHolds.set(id,{promise,started});return {entered,release};},
    intersect(id,visible=true){const target=nodes.get('#conversation-timeline').children.find(c=>c.dataset.sourceId===id||c.dataset.inputId===id);assert(target,JSON.stringify({id,keys:nodes.get("#conversation-timeline").children.map(c=>c.dataset),state:nodes.get("#conversation-state")?.textContent}));intersection([{target,isIntersecting:visible}]);}, telegramOriginals, nativePosts,taskPosts,audioCalls,clock,recoveryPosts,
    profile(value){presentationProfile=value;},
    mediaSession,mediaActions,event(name,value){for(const fn of windowEvents.get(name)||[])fn(value);},
    hide(){document.hidden=true;for(const fn of documentEvents.get('visibilitychange')||[])fn();},
    show(){document.hidden=false;for(const fn of documentEvents.get('visibilitychange')||[])fn();},
    playbackContext(){return capture.getPlayback();},
    microphoneSelection(){return capture.getReply();},
    transcriptionProfile(){return capture.getTranscriptionProfile();},microphoneConfigs,
    capture(){capture.pauseAudio();capture.onActivity(true);},
    finishCapture(){capture.onActivity(false);},
    capturedInput(value){capture.onInput(value);},
    timingCapture(id,stage){capture.onTiming(id,stage);},
    failPage(name="TypeError",status){pageFailure={name,status};},failAudio(n=1){audioFailures=n;},
    closeNativeRequest(){Object.assign(nativeRequests.get('native-request'),{state:'answered',actionable:false});},
    overrideSource(n,value){sourceOverrides.set(n,value);},addReplies(n){count+=n;},audio(parts=false){renderAudio=true;multipart=parts;},
    nativeRequest(audioTrack="conversation",target={chat_id:100,thread_id:1}) {
      nativeRequests.set("native-request",{id:"native-request",binding:"fixture",revision:"native-revision",audio_track:audioTrack,target,state:"pending",actionable:true,kind:"question",title:"Scope",label:"Conversation",body:"Choose scope",choices:[{label:"Selected scope",action:{kind:"option",index:0}}],allows_text:true,can_cancel:true,question_index:0,question_total:1,recorded_revisions:[]});
    },
    advanceNativeRequest() {Object.assign(nativeRequests.get("native-request"),{revision:"native-revision-2",question_index:1,title:"Next question"});},
    holdPart() {
      let release,started;
      const entered=new Promise(yes=>{started=yes;}),promise=new Promise(yes=>{release=yes;});
      heldValidation={promise,started:false};
      Object.defineProperty(heldValidation,'started',{set(value){if(value)started();}});
      return {entered,release};
    },
    receivingPhase(value) {submitPhase=value;},
    lose() {losePost=true;},
    offline() {offlinePost=true;},
    routePhase(value){routePhase=value;},
    holdRoute() {
      let release, started;
      const entered=new Promise(yes=>{started=yes;}),promise=new Promise(yes=>{release=yes;});
      heldRoute={promise,started};return {entered,release};
    },
    holdStatus(fail=false) {
      let release, started;
      const entered=new Promise(yes=>{started=yes;}),promise=new Promise(yes=>{release=yes;});
      heldStatus={promise,started,fail};return {entered,release};
    },
    holdRequests() {
      let release,started;
      const entered=new Promise(yes=>{started=yes;}),promise=new Promise(yes=>{release=yes;});
      heldRequests={promise,started};return {entered,release};
    },
    holdInputs(direction) {
      let release, started;
      const entered=new Promise(yes=>{started=yes;}), promise=new Promise(yes=>{release=yes;});
      heldInputs={promise,started,direction};return {entered,release};
    },
    posting() {return !!heldPost?.started;},
    holdPost() {let release; const promise = new Promise(yes=>{release=yes;}); heldPost={promise}; return release;},
    arrive() { count = 58; arriveDuringRecent = true; },
    validating() { return validationPending; },
    hold() {
      let reject;
      const promise = new Promise((_, no) => { reject = no; });
      heldValidation = {promise}; return reject;
    },
  };
}

(async () => {
  const budgetOptions={budgetsGranted:true,budgetReport:{state:"available",episodes:[{id:"episode",objective:"Selected <script>literal</script>",participants:["CompAII","Eko"],work:{queued:1,intent:0},end:2000000000,constraints:["call_fuel_exhausted"],accounts:[{kind:"tribe",account_id:"tribe",available_calls:0,max_calls:3,available_charge:70,spent:10,reserved:20,unit:"test-units",active:0,uncertain:0,paused:false}],notice:{id:"a".repeat(64)}}]}};
  const budgets=boot(false,true,budgetOptions);await budgets.ui.refresh();
  assert.equal(budgets.requests.filter(r=>r.budget).length,0,"Regular refresh never polls budgets");
  assert.equal(budgets.nodes.get("#conversation-coordination").hidden,false);
  await budgets.nodes.get("#conversation-coordination-refresh").handlers.click();
  assert.equal(budgets.requests.filter(r=>r.budget).length,1);
  const budgetCards=budgets.nodes.get("#conversation-coordination-episodes");
  assert.equal(budgetCards.children[0].children[0].textContent,"Selected <script>literal</script>");
  await budgets.nodes.get("#conversation-coordination-refresh").handlers.click();
  assert.equal(budgetCards.children.length,1,"Manual refresh replaces the same card; no repeated notice queue");
  assert(budgets.requests.filter(r=>r.budget).every(r=>r.body===undefined),"Budget view has no write/native control request");
  budgetOptions.budgetsGranted=false;await budgets.ui.refresh();
  assert.equal(budgets.nodes.get("#conversation-coordination").hidden,true);assert.equal(budgetCards.children.length,0);
  await budgets.nodes.get("#conversation-coordination-refresh").handlers.click();
  assert.equal(budgets.requests.filter(r=>r.budget).length,2,"Revoked read permission cannot submit another read");
  const controlOptions={budgetsGranted:true,controlLost:true,budgetReport:{...budgetOptions.budgetReport,can_control:true,episodes:[{...budgetOptions.budgetReport.episodes[0],accounts:[{...budgetOptions.budgetReport.episodes[0].accounts[0],kind:"episode",account_id:"episode",control_revision:0}]}]}};
  const controls=boot(false,true,controlOptions);await controls.ui.refresh();
  await controls.nodes.get("#conversation-coordination-refresh").handlers.click();
  const controlButton=()=>controls.nodes.get("#conversation-coordination-episodes").children[0].children.find(c=>c.type==="button");
  const pause=controlButton();assert.equal(pause.textContent,"Pause new coordination");
  await pause.handlers.click();
  assert.equal(pause.textContent,"Check previous control");assert.equal(pause.disabled,false);
  await pause.handlers.click();
  const writes=controls.requests.filter(r=>r.budgetControl);
  assert.equal(writes.length,2);assert.equal(writes[0].body.nonce,writes[1].body.nonce,"Unknown return checks the same action instead of making a new control");
  const budgetResume=controlButton();assert.equal(budgetResume.textContent,"Resume coordination");assert.equal(budgetResume.disabled,false);
  await budgetResume.handlers.click();
  assert.equal(controlOptions.budgetReport.episodes[0].accounts[0].control_revision,2);
  assert.equal(controls.nativePosts.length,0,"Funding resume never starts native work");
  controlOptions.budgetsGranted=false;await controls.ui.refresh();
  const beforeRevoked=controls.requests.filter(r=>r.budgetControl).length;await budgetResume.handlers.click();
  assert.equal(controls.requests.filter(r=>r.budgetControl).length,beforeRevoked);
  const liveOptions={responseDraft:{provisional:true,text:"Useful early answer.",observed_at:"2100-01-01T00:00:00Z"}};
  const earlyDraft=boot(false,true,liveOptions);await earlyDraft.ui.refresh();
  const draftCard=earlyDraft.nodes.get('#conversation-timeline').children.find(c=>c.id==='conversation-response-draft');
  assert(draftCard && !draftCard.hidden);
  assert.equal(draftCard.children[1].textContent,"Useful early answer.");
  assert.equal(draftCard.children.length,2,"No Listen, reply or action controls on a provisional draft");
  assert.equal(earlyDraft.audioCalls.length,0);
  const draftTimeline=earlyDraft.nodes.get('#conversation-timeline');
  assert.equal(draftCard.dataset.timelineKey,"response-draft");
  assert.equal(draftTimeline.children.at(-1),draftCard,"Older canonical history stays before the draft");
  draftTimeline.scrollHeight=5000;draftTimeline.clientHeight=1000;draftTimeline.scrollTop=4000;
  liveOptions.responseDraft.text+=" More useful text.";await earlyDraft.ui.refresh();
  assert.equal(draftTimeline.scrollTop,5000,"A reader at the bottom follows growing text");
  draftTimeline.scrollTop=1000;liveOptions.responseDraft.text+=" Further text.";await earlyDraft.ui.refresh();
  assert.equal(draftTimeline.scrollTop,1000,"Reading older text preserves the viewport");
  liveOptions.responseDraft=null;await earlyDraft.ui.refresh();assert(draftCard.hidden);
  liveOptions.responseDraft={provisional:true,text:"Next draft"};await earlyDraft.ui.refresh();assert(!draftCard.hidden);
  earlyDraft.failPage("TypeError");await earlyDraft.ui.refresh();assert(draftCard.hidden,"Connection failure hides unconfirmed live display");
  for(const [language,day] of [["en","mon"]]) {
    const localized=boot(false,true,{language});
    const stamp=new Date(2026,9,26,23,40).toISOString();
    localized.overrideSource(8,{observed_at:stamp});
    await localized.ui.refresh();
    const message=localized.nodes.get('#conversation-timeline').children.find(c=>c.dataset.sourceId==='native:8');
    const time=message.children.find(c=>c.className==='message-time');
    assert.equal(time.textContent,`${day} 23:40`);
    assert.equal(time.dateTime,stamp);
    localized.overrideSource(8,{observed_at:'unavailable'});
    await localized.ui.refresh();assert.equal(time.hidden,true,'Unknown dates do not invent timestamps');
    localized.ui.stop();
  }
  const quoted=boot(false,true);await quoted.ui.refresh();
  const quotedCard=quoted.nodes.get('#conversation-timeline').children.find(card=>card.dataset.sourceId==='native:8');
  const replyHere=quotedCard.children[3].children.find(button=>button.textContent==='Reply to this message');
  assert(replyHere&&!replyHere.hidden);replyHere.handlers.click();
  quoted.nodes.get('#conversation-message').value='About that earlier answer';
  await quoted.nodes.get('#conversation-compose').handlers.submit({preventDefault(){}});
  const referenceOriginal=[...quoted.originals.values()].at(-1);
  assert.deepEqual(JSON.parse(JSON.stringify(referenceOriginal.reply)),{source:'native:8',revision:'revision-8',context_only:true});
  assert.equal(referenceOriginal.text,'About that earlier answer','Message replies carry a compact reference rather than copying the earlier answer');
  assert.equal(quoted.nativePosts.length,0,'An integrator message reference does not become a worker destination');quoted.ui.stop();
  const automatic=boot(false,true,{autoText:true});
  const bodies=new Map([['native:8','A complete answer. '.repeat(200)],['native:7','A second topic. '.repeat(200)],['native:6','A third topic. '.repeat(200)]]);
  const holds=new Map();
  for(const [id,text] of bodies){const n=Number(id.split(':')[1]);automatic.overrideSource(n,{preview:text.slice(0,20),text_characters:text.length});automatic.replyTexts.set(id,text);holds.set(id,automatic.holdReplyText(id));}
  automatic.overrideSource(8,{preview:bodies.get('native:8').slice(0,20),text_characters:bodies.get('native:8').length,correction_pending:true});
  automatic.overrideSource(7,{preview:bodies.get('native:7').slice(0,20),text_characters:bodies.get('native:7').length,native_binding_current:false});
  await automatic.ui.refresh();
  for(const id of bodies.keys())automatic.intersect(id);
  await new Promise(setImmediate);assert.equal(automatic.partReads.length,2,'Historical and correction-pending answers remain readable');
  await Promise.all([holds.get('native:8').entered,holds.get('native:7').entered]);
  assert.equal(automatic.partReads.length,2,'visible answers may use only two concurrent readers');
  const autoCompose=automatic.nodes.get('#conversation-compose'),autoDraft=automatic.nodes.get('#conversation-message');
  autoDraft.value='A direction while answer text is still arriving';await autoCompose.handlers.submit({preventDefault(){}});
  assert.equal(automatic.originals.size,1,'answer retrieval must not block the next human input');
  holds.get('native:8').release();holds.get('native:7').release();
  await holds.get('native:6').entered;holds.get('native:6').release();await new Promise(setImmediate);
  for(const [id,text] of bodies){
    const card=automatic.nodes.get('#conversation-timeline').children.find(c=>c.dataset.sourceId===id);
    assert.equal(card.children[2].textContent,text,'normal visible answers should expand without a Read reply click');
    assert.equal(card.children[3].children[0].hidden,true);
  }
  const loaded=automatic.partReads.length;for(const id of bodies.keys())automatic.intersect(id);await automatic.ui.refresh();await new Promise(setImmediate);
  assert.equal(automatic.partReads.length,loaded,'unchanged metadata/visibility must not reread completed text');
  automatic.overrideSource(8,{preview:'🙂🙂',text_characters:8,text_sha256:'new-emoji',revision:'emoji-revision'});automatic.replyTexts.set('native:8','🙂🙂abcdef');
  await automatic.ui.refresh();automatic.intersect('native:8');await new Promise(setImmediate);
  assert.equal(automatic.nodes.get('#conversation-timeline').children.find(c=>c.dataset.sourceId==='native:8').children[2].textContent,'🙂🙂abcdef','truncation uses Unicode code points, not UTF-16 units');
  {
    const originalsView=boot(false,true,{autoText:true,inputPreviews:true});
    const whole='🙂 Un mensaje de voz conserva cada palabra aunque su vista previa termine a mitad de frase. '.repeat(40)+'Final completo.';
    originalsView.originals.set('long-voice',{id:'long-voice',text:whole,voice:{audio_sha256:'a'.repeat(64)},sequence:1,phase:'accepted'});
    originalsView.telegramOriginals.set('telegram-voice',{id:'telegram-voice',text:whole,voice:{audio_sha256:'b'.repeat(64)},sequence:2,phase:'accepted',origin_kind:'telegram',read_only:true});
    await originalsView.ui.refresh();
    assert.equal(originalsView.requests.filter(r=>r.originalPart).length,0,'Offscreen originals must not fetch history');
    for(const id of ['long-voice','telegram-voice'])originalsView.intersect(id);
    await new Promise(setImmediate);
    for(const id of ['long-voice','telegram-voice']){
      const card=originalsView.nodes.get('#conversation-timeline').children.find(c=>c.dataset.inputId===id);
      assert.equal(card.children[1].textContent,'Automatic voice transcript:\n'+whole,'App and read-only Telegram transcripts expand completely');
      assert.equal(card.children[3].children[0].hidden,true);
    }
    const reads=originalsView.requests.filter(r=>r.originalPart).length;assert(reads>=4);
    await originalsView.ui.refresh();for(const id of ['long-voice','telegram-voice'])originalsView.intersect(id);await new Promise(setImmediate);
    assert.equal(originalsView.requests.filter(r=>r.originalPart).length,reads,'Metadata refresh retains full originals without fetching again');
    assert.equal(originalsView.nativePosts.length,0);assert.equal(originalsView.audioCalls.length,0);originalsView.ui.stop();
  }
  {
    const view=boot(false,true,{autoText:true,inputPreviews:true}),whole='Long original transcript. '.repeat(700);
    view.originals.set('bounded-original',{id:'bounded-original',text:whole,sequence:1,phase:'accepted'});
    await view.ui.refresh();view.intersect('bounded-original');await new Promise(setImmediate);
    const card=view.nodes.get('#conversation-timeline').children.find(c=>c.dataset.inputId==='bounded-original'),read=card.children[3].children[0];
    assert(!read.hidden);assert.equal(read.textContent,'Continue reading','The bounded reader must expose the remaining original');
    while(!read.hidden)await read.handlers.click();assert.equal(card.children[1].textContent,whole);view.ui.stop();
  }
  const deliveryCards=boot(false,true);
  const author={being_ref:"sender"};
  const own={being_ref:"sender",receiving_copy:"proved"};
  const peer={being_ref:"recipient",receiving_copy:"proved"};
  const unconfirmed={being_ref:"another-recipient",receiving_copy:"unknown"};
  const matrixStatus = (n, phase, members) => deliveryCards.overrideSource(n,{
    kind:"matrix_response", direction:"outgoing", handling:{phase,outcome:{author,members}}
  });
  matrixStatus(8,"submitted",[own,peer,unconfirmed]);
  matrixStatus(7,"submitted",[own,unconfirmed]);
  matrixStatus(6,"recipient_copy_proved",[peer]);
  matrixStatus(5,"uncertain",[]);
  await deliveryCards.ui.refresh();
  const plainStatus=n=>deliveryCards.nodes.get("#conversation-timeline").children
    .find(card=>card.dataset.sourceId===`native:${n}`).children
    .find(child=>child.className==="reply-status").textContent;
  assert.equal(plainStatus(8),"Partly delivered");
  assert.equal(plainStatus(7),"Sent · delivery unconfirmed","A sender copy does not count as recipient delivery");
  assert.equal(plainStatus(6),"Delivered");
  assert.equal(plainStatus(5),"Delivery not confirmed");
  deliveryCards.ui.stop();

  const localProgress=boot(false,true,{autoText:true});
  const completeLocalProgress='Queda establecido: seguimos con el trabajo. '.repeat(80)+'La última palabra permanece completa.';
  localProgress.overrideSource(8,{kind:'integrator_progress',preview:completeLocalProgress.slice(0,240),text_characters:Array.from(completeLocalProgress).length});
  localProgress.replyTexts.set('native:8',completeLocalProgress);
  await localProgress.ui.refresh();localProgress.intersect('native:8');await new Promise(setImmediate);
  const localProgressCard=localProgress.nodes.get('#conversation-timeline').children.find(c=>c.dataset.sourceId==='native:8');
  assert.equal(localProgressCard.children[2].textContent,completeLocalProgress,
               'Conversation progress must expand beyond its preview without a Read reply click');
  assert.equal(localProgressCard.children[3].children[0].hidden,true);
  const localReads=localProgress.partReads.length;assert(localReads>1);
  await localProgress.ui.refresh();localProgress.intersect('native:8');await new Promise(setImmediate);
  assert.equal(localProgress.partReads.length,localReads,'Completed local progress does not fetch its text again');
  localProgress.ui.stop();
  const progressText=boot(false,true,{autoText:true});
  const completeProgress='This update must remain complete on phones as well as TVs. '.repeat(60);
  progressText.overrideSource(8,{kind:'worker_progress',target:{chat_id:100,thread_id:7},label:'Realtime',preview:completeProgress.slice(0,160),text_characters:completeProgress.length});
  progressText.replyTexts.set('native:8',completeProgress);
  await progressText.ui.refresh();progressText.intersect('native:8');await new Promise(setImmediate);
  const visibleProgress=progressText.nodes.get('#conversation-timeline').children.find(c=>c.dataset.sourceId==='native:8');
  assert.equal(visibleProgress.children[1].textContent,completeProgress,'visible Update from cards must load full canonical text, without opening the inspector');
  progressText.ui.stop();
  const updateRetry=boot(false,true,{autoText:true,failTextOnce:'native:8'});
  const retryText='This update continues beyond its preview. '.repeat(12)+'Complete ending.';
  updateRetry.overrideSource(8,{kind:'worker_progress',target:{chat_id:100,thread_id:7},label:'Realtime',preview:retryText.slice(0,240),text_characters:retryText.length});updateRetry.replyTexts.set('native:8',retryText);
  await updateRetry.ui.refresh();updateRetry.intersect('native:8');await new Promise(setImmediate);
  const retryUpdate=updateRetry.nodes.get('#conversation-timeline').children.find(c=>c.dataset.sourceId==='native:8');
  const retryRead=retryUpdate.children.find(c=>c.className==='session-update-read');
  assert(retryRead&&!retryRead.hidden,'A truncated visible update needs a reader after an automatic text failure');
  assert.equal(retryRead.textContent,'Retry reading');
  assert.equal(retryUpdate.children.find(c=>c.className==='reply-error').textContent,'Synthetic text connection lost');
  await retryRead.handlers.click();assert.equal(retryUpdate.children[1].textContent,retryText);
  assert.equal(retryRead.hidden,true);assert.equal(retryUpdate.children.find(c=>c.className==='reply-error').hidden,true);
  updateRetry.ui.stop();
  const updateLimit=boot(false,true,{autoText:true});const longUpdateText='Long update. '.repeat(1400);
  updateLimit.overrideSource(8,{kind:'worker_progress',target:{chat_id:100,thread_id:7},label:'Realtime',preview:longUpdateText.slice(0,240),text_characters:longUpdateText.length});updateLimit.replyTexts.set('native:8',longUpdateText);
  await updateLimit.ui.refresh();updateLimit.intersect('native:8');await new Promise(setImmediate);
  const limitedUpdate=updateLimit.nodes.get('#conversation-timeline').children.find(c=>c.dataset.sourceId==='native:8');
  const continueUpdate=limitedUpdate.children.find(c=>c.className==='session-update-read');
  assert.equal(continueUpdate.hidden,false,'A bounded automatic reader must retain a visible continuation');
  assert.equal(continueUpdate.textContent,'Continue reading');
  for(let n=0;n<3&&!continueUpdate.hidden;n++)await continueUpdate.handlers.click();
  assert.equal(limitedUpdate.children[1].textContent,longUpdateText);assert.equal(continueUpdate.hidden,true);updateLimit.ui.stop();
  const scrolledAway=boot(false,true,{autoText:true});const longText='Visible text only. '.repeat(300);
  scrolledAway.overrideSource(8,{preview:'Visible',text_characters:longText.length});scrolledAway.replyTexts.set('native:8',longText);
  await scrolledAway.ui.refresh();const heldText=scrolledAway.holdReplyText('native:8');scrolledAway.intersect('native:8');await heldText.entered;
  scrolledAway.intersect('native:8',false);heldText.release();await new Promise(setImmediate);
  assert.equal(scrolledAway.partReads.length,1,'scrolling away must stop further automatic parts');
  scrolledAway.intersect('native:8');await new Promise(setImmediate);
  assert.equal(scrolledAway.nodes.get('#conversation-timeline').children.find(c=>c.dataset.sourceId==='native:8').children[2].textContent,longText,'returning to the reply resumes its remaining parts');
  const replacement=boot(false,true,{autoText:true});
  replacement.overrideSource(8,{preview:'Old',text_characters:2000});replacement.replyTexts.set('native:8','Old answer '.repeat(200));
  await replacement.ui.refresh();const oldText=replacement.holdReplyText('native:8');replacement.intersect('native:8');await oldText.entered;
  replacement.overrideSource(8,{preview:'New',text_characters:2600,text_sha256:'replacement-hash',revision:'replacement-revision'});replacement.replyTexts.set('native:8','New answer '.repeat(250));
  await replacement.ui.refresh();replacement.intersect('native:8');oldText.release();await new Promise(setImmediate);
  assert.equal(replacement.nodes.get('#conversation-timeline').children.find(c=>c.dataset.sourceId==='native:8').children[2].textContent,'New answer '.repeat(250),'late text from an earlier revision must not overwrite its replacement');
  const profile=boot(false,true);
  profile.profile("explorer");await profile.ui.refresh();
  assert(!profile.nodes.has("#conversation-diagnostics"),"Presentation profiles cannot revive the retired inspector");
  assert.equal(profile.nodes.get("#conversation-settings-open").hidden,false,"Conversation preferences have their own entry");
  const single=boot(false,true);
  single.originals.set('between',{id:'between',text:'A direction while work continues',sequence:1,phase:'accepted',received_at:'2024-01-01T00:00:04.500Z'});
  await single.ui.refresh();
  const workers=boot(false,true);
  workers.overrideSource(8,{kind:"worker_progress",label:"Alpha",target:{chat_id:100,thread_id:7},preview:"The newer useful update"});
  workers.overrideSource(7,{kind:"worker_progress",label:"Alpha",target:{chat_id:100,thread_id:7},preview:"An earlier raw update"});
  await workers.ui.refresh();
  const workerTimeline=workers.nodes.get('#conversation-timeline'),workerDetails=workers.nodes.get('#conversation-results');
  assert(!workerTimeline.children.some(c=>c.dataset.timelineKey==='native:8'),'raw worker commentary belongs under inspection');
  assert(workerDetails.children.some(c=>c.dataset.sequence==='8'),'raw update must remain inspectable');
  const compact=workerTimeline.children.filter(c=>c.dataset.timelineKey?.startsWith('session-update:'));
  assert.equal(compact.length,1,'parallel session updates must coalesce by actual target, not title');
  assert.equal(compact[0].children[1].textContent,'The newer useful update');
  const replyUpdate=compact[0].children.find(button=>button.textContent==='Reply to this update');
  assert(replyUpdate&&!replyUpdate.hidden);replyUpdate.handlers.click();
  workers.addReplies(1);workers.overrideSource(9,{kind:'worker_progress',label:'Alpha',target:{chat_id:100,thread_id:7},preview:'A later update while the human is replying'});
  await workers.ui.refresh();
  workers.nodes.get('#conversation-message').value='About this exact progress update';
  await workers.nodes.get('#conversation-compose').handlers.submit({preventDefault(){}});
  const progressReply=[...workers.originals.values()].at(-1);
  assert.deepEqual(JSON.parse(JSON.stringify(progressReply.reply)),{source:'native:8',revision:'revision-8'});
  assert.equal(progressReply.text,'About this exact progress update');

  workers.addReplies(1);workers.overrideSource(10,{kind:"worker_result",label:"Alpha",target:{chat_id:100,thread_id:7},preview:"The useful final answer"});
  await workers.ui.refresh();
  assert(workerTimeline.children.some(c=>c.dataset.timelineKey==='native:10'),'the only useful final answer must stay in the main chat');
  assert.equal(compact[0].removed,true,'a returned answer settles an earlier progress preview');
  const anchoredProgress=workerTimeline.children.find(c=>c.dataset.timelineKey==='input:'+progressReply.id);
  const exactProgress=workerTimeline.children[workerTimeline.children.indexOf(anchoredProgress)-1];
  assert.equal(exactProgress.dataset.sourceId,'native:8','A reply stays below its exact older update after coalescing and a final return');
  assert.equal(exactProgress.dataset.sourceRevision,'revision-8');
  assert.match(anchoredProgress.children[0].textContent,/reply to Alpha/);
  const threaded=boot(false,true);threaded.overrideSource(3,{kind:'worker_result',label:'Alpha',target:{chat_id:100,thread_id:7}});
  threaded.originals.set('reply-later',{id:'reply-later',text:'Second answer to Alpha',reply:{source:'native:3',revision:'revision-3'},sequence:2,phase:'accepted',received_at:'2024-01-01T00:00:12Z'});
  threaded.originals.set('reply-earlier',{id:'reply-earlier',text:'First answer to Alpha',reply:{source:'native:3',revision:'revision-3'},sequence:1,phase:'accepted',received_at:'2024-01-01T00:00:10Z'});
  await threaded.ui.refresh();const threadLane=threaded.nodes.get('#conversation-timeline');
  const order=()=>threadLane.children.map(c=>c.dataset.timelineKey);
  const target=order().indexOf('native:3');assert.deepEqual(order().slice(target,target+4),['native:3','input:reply-earlier','input:reply-later','native:4']);
  const retainedThreadReply=threadLane.children[target+1];assert.equal(retainedThreadReply.dataset.timelineTime,String(Date.parse('2024-01-01T00:00:10Z')),'Grouping never rewrites capture time');
  await threaded.ui.refresh();assert.equal(threadLane.children[target+1],retainedThreadReply,'Polling preserves the same reply node and adjacency');
  threaded.overrideSource(3,{revision:'new-revision-3'});await threaded.ui.refresh();
  assert.equal(order().at(-2),'input:reply-earlier','A different source revision is not silently used as the reply parent');
  threaded.ui.stop();
  const stream=single.nodes.get('#conversation-timeline');
  assert(!single.nodes.get('#conversation-observation')?.children.some(c=>c.id==='conversation-history-menu'));
  assert.equal(single.nodes.get('#conversation-refresh').hidden,true);
  const messageCards=()=>stream.children.filter(c=>c.dataset.timelineKey);
  assert.deepEqual(messageCards().map(c=>c.dataset.timelineKey),['native:1','native:2','native:3','native:4','input:between','native:5','native:6','native:7','native:8']);
  assert.equal(stream.children.find(c=>c.dataset.timelineKey==='native:1').children[1].textContent,'Progress update.');
  assert.equal(stream.children.find(c=>c.dataset.timelineKey==='input:between').children[0].textContent,'You');
  await single.ui.refresh();
  assert.equal(messageCards().length,9,'Refreshing keeps one card per saved input or native item');
  assert.equal(single.nodes.get('#conversation-history').hidden,true,'The legacy layout does not appear beside the standalone timeline');
  // Real browser review exposed lost follow mode when an existing voice card
  // grows from a placeholder into its transcript. Measure before DOM mutation.
  const follow=boot(false,true,{capture:true});await follow.ui.refresh();
  const live=follow.nodes.get('#conversation-timeline');
  const contentSize=node=>String(node.textContent||'').length+node.children.reduce((n,c)=>n+contentSize(c),0);
  Object.defineProperty(live,'scrollHeight',{get:()=>1000+contentSize(live)});
  live.clientHeight=200;live.scrollTop=live.scrollHeight-live.clientHeight;
  follow.overrideSource(8,{revision:'expanded',preview:'A newly expanded response '.repeat(30)});
  await follow.ui.refresh();
  assert.equal(live.scrollTop,live.scrollHeight,'A growing current reply retains live following');
  live.scrollTop=0;
  follow.overrideSource(8,{revision:'expanded-again',preview:'A further update '.repeat(60)});
  await follow.ui.refresh();
  assert.equal(live.scrollTop,0,'Updates never pull a reader away from earlier history');
  follow.capturedInput({id:'own-voice',phase:'preparing',voice:{audio_sha256:'owned'},sequence:1});
  assert.equal(live.scrollTop,live.scrollHeight,'An explicitly submitted voice input returns to the live conversation');
  follow.originals.set('own-voice',{id:'own-voice',phase:'accepted',voice:{audio_sha256:'owned'},text:'The committed automatic transcript '.repeat(20),sequence:1});
  await follow.ui.refresh();
  assert.equal(live.scrollTop,live.scrollHeight,'The committed transcript cannot silently leave following mode');
  const until=async check=>{for(let n=0;n<100;n++){if(check())return;await new Promise(resolve=>setTimeout(resolve,5));}throw Error("Voice transition did not finish");};
  const liveResult=boot(false,true,{capture:true,openaiConversation:true,openaiDefault:true,openaiCaptions:true,liveResult:true});await liveResult.ui.refresh();
  assert.equal(liveResult.transcriptionProfile(),'openai-live','A completed live result must never select the file recognizer');
  const directVoice=boot(false,true,{capture:true,continuous:true,openaiConversation:true,
    openaiDefault:true,openaiCaptions:true,liveResult:true,openaiCanonical:true});
  await directVoice.ui.refresh();
  const avatarEngine=directVoice.nodes.get('#conversation-voice-engine');
  assert.equal(avatarEngine.value,'gpt-live-native','An available direct mode does not replace the selected default');
  avatarEngine.value='conversation';avatarEngine.handlers.change();
  assert.equal(directVoice.continuous().hooks.getTranscriptionProvider(),'openai');
  directVoice.continuous().mode.open();
  assert(directVoice.continuous().calls.some(([action])=>action==='start'));
  directVoice.continuous().mode.suspend();
  directVoice.continuous().mode.reconnect();
  assert(directVoice.continuous().calls.some(([action])=>action==='reconnect'));
  const receipt=(id,phase)=>({id,phase,voice:{audio_sha256:'owned'},sequence:1});
  const firstQueued=receipt('voice-queued-a','queued'),secondQueued=receipt('voice-queued-b','queued');
  directVoice.continuous().hooks.onSent(receipt('foreign-voice','uncertain'),'foreign');
  directVoice.continuous().hooks.onSent(firstQueued,'fixture');
  directVoice.continuous().hooks.onSent(secondQueued,'fixture');
  const admissionNotice=()=>directVoice.continuous().mode.updates.filter(value=>Object.hasOwn(value,'admissionNotice')).at(-1)?.admissionNotice;
  assert.equal(admissionNotice(),'Recording saved. Waiting for Conversation.');
  directVoice.originals.set(firstQueued.id,receipt(firstQueued.id,'accepted'));
  await directVoice.ui.refresh();
  assert.equal(admissionNotice(),'Recording saved. Waiting for Conversation.','Another original still waits');
  directVoice.originals.set(secondQueued.id,receipt(secondQueued.id,'accepted'));
  await directVoice.ui.refresh();
  assert.equal(admissionNotice(),'','The same originals settled through ordinary reads');
  assert.equal(directVoice.nativePosts.length,0);
  directVoice.continuous().mode.close();
  const openaiOnly=boot(false,true,{capture:true,openaiConversation:true,openaiSpeechBackup:true,progressive:true,immediateHash:true});openaiOnly.audio();await openaiOnly.ui.refresh();
  assert.equal(openaiOnly.nodes.get('#conversation-services-choice').hidden,false);
  const services=openaiOnly.nodes.get('#conversation-services-engine');services.value='openai';services.handlers.change();
  assert.equal(openaiOnly.transcriptionProfile(),'openai');
  const openaiSpeechSelect=openaiOnly.nodes.get('#conversation-speech-engine');openaiSpeechSelect.value='openai';openaiSpeechSelect.handlers.change();
  const openaiCard=openaiOnly.nodes.get('#conversation-timeline').children.find(c=>c.dataset.sourceId==='native:8');await openaiCard.children[3].children[1].handlers.click();
  await until(()=>openaiOnly.audioCalls.length===1);
  assert.equal(openaiOnly.audioCalls[0].speech_provider,'openai');assert.equal(openaiOnly.audioCalls[0].speech_backup,true);assert.equal(openaiOnly.audioCalls[0].stream,undefined,'Batch OpenAI WAV must not silently use the default Qwen stream');
  services.value='current';services.handlers.change();assert.equal(openaiOnly.transcriptionProfile(),'openai','Do not switch the provider of an active preparation');
  const editable=boot(false,true,{capture:true});await editable.ui.refresh();const editableInput=editable.nodes.get('#conversation-message');const selectionEdits=[];editableInput.setSelectionRange=(a,b)=>selectionEdits.push([a,b]);
  const captureDraft={id:'edited-capture',binding:'fixture',active:true,editable:true,text:'Automatic opening'};
  editable.microphoneTranscript(captureDraft);assert.equal(editableInput.readOnly,false);
  editableInput.handlers.pointerdown();assert(editable.continuous().calls.some(v=>v[0]==='edit-pause'));
  editableInput.value='Human correction';editableInput.handlers.input();assert(editable.continuous().calls.some(v=>v[0]==='edit-draft'&&v[1]==='Human correction'));
  editable.microphoneTranscript({...captureDraft,text:'Human correction with later speech',resumed:true});assert.equal(editableInput.value,'Human correction with later speech');assert.deepEqual(selectionEdits.at(-1),[34,34]);
  editable.microphoneTranscript({...captureDraft,active:false,edited:true,text:editableInput.value});assert.equal(editableInput.value,'Human correction with later speech','Finalization preserves the edited draft');
  const transcript=boot(false,true,{capture:true});await transcript.ui.refresh();
  const transcriptInput=transcript.nodes.get('#conversation-message');
  transcriptInput.value='Earlier typed draft';transcriptInput.selectionStart=2;transcriptInput.selectionEnd=7;
  const restoredSelections=[];transcriptInput.setSelectionRange=(start,end)=>restoredSelections.push([start,end]);
  const speech={id:'one-capture',binding:'fixture',active:true,text:''};
  transcript.microphoneTranscript(speech);assert.equal(transcriptInput.value,'');assert.equal(transcriptInput.readOnly,true);
  transcript.microphoneTranscript({...speech,text:'Live recognized words'});assert.equal(transcriptInput.value,'Live recognized words');
  transcript.microphoneTranscript({...speech,id:'late-other-capture',active:false});assert.equal(transcriptInput.value,'Live recognized words');
  transcript.microphoneTranscript({...speech,binding:'another-binding',text:'Wrong owner'});assert.equal(transcriptInput.value,'Live recognized words');
  transcript.microphoneTranscript({...speech,active:false});assert.equal(transcriptInput.value,'Earlier typed draft');
  assert.deepEqual(restoredSelections,[[2,7]]);assert(!transcriptInput.readOnly);assert.equal(transcript.nativePosts.length,0);
  transcript.microphoneTranscript(speech);transcriptInput.value='A newer external draft';
  transcript.microphoneTranscript({...speech,text:'Late speech'});assert.equal(transcriptInput.value,'A newer external draft');
  transcript.microphoneTranscript({...speech,active:false});assert.equal(transcriptInput.value,'A newer external draft');
  const openaiDefault=boot(false,true,{capture:true,openaiConversation:true,openaiDefault:true,openaiCaptions:true});await openaiDefault.ui.refresh();
  assert.equal(openaiDefault.transcriptionProfile(),'openai','Selected server default applies before first capture');
  assert.equal(openaiDefault.nodes.get('#conversation-services-engine').value,'openai');
  assert.equal(openaiDefault.microphoneConfigs.at(-1)[3],true,'Selected OpenAI enables only its explicit live caption capability');
  openaiDefault.nodes.get('#conversation-services-engine').value='current';openaiDefault.nodes.get('#conversation-services-engine').handlers.change();
  assert.equal(openaiDefault.transcriptionProfile(),'previous','Explicit previous mode freezes its route despite the OpenAI default');
  assert.equal(openaiDefault.microphoneConfigs.at(-1)[3],false,'Previous mode cannot open the OpenAI caption route');
  const directOptions={capture:true,continuous:true,playback:true,immediateHash:true};
  const direct=boot(false,true,directOptions);direct.audio();await direct.ui.refresh();
  const bridge=direct.continuous();direct.nodes.get('#conversation-message').value='Keep this ordinary draft';bridge.mode.open();
  assert(bridge.session.active);assert(bridge.calls.some(v=>v[0]==='owner'&&v[1]===true));assert(!bridge.calls.some(v=>v[0]==='ordinary-start'));
  direct.microphoneState(true,{phase:'idle',uploading:true,pending:false});
  direct.addReplies(1);await direct.ui.refresh();const directPlayer=direct.nodes.get('#conversation-audio');await until(()=>!directPlayer.paused);
  assert(direct.audioCalls.length>0,'Armed continuous capture and an old upload cannot block ordinary Conversation speech');
  bridge.hooks.onInterrupt();bridge.session.floor=true;bridge.hooks.onState({active:true,starting:false,floor:true,pending:false});
  assert(directPlayer.paused,'Actual playback pauses on the confirmed speech-onset callback');assert.equal(direct.nativePosts.length,0,'Barge-in cannot cancel or answer native work');
  const bridgeOriginal={id:'source-bound-original'};assert.equal(bridge.hooks.retain(bridgeOriginal),bridgeOriginal);assert.equal(bridge.hooks.commit(bridgeOriginal),bridgeOriginal);
  const interruptedCalls=direct.audioCalls.length;
  direct.overrideSource(10,{kind:'worker_result',target:{chat_id:100,thread_id:7},label:'Alpha',preview:'Internal report ready'});
  direct.overrideSource(11,{preview:'Alpha reports that the plan is ready. Beta is still working.',native_returns:[{id:'exact-alpha-return',revision:'current-alpha-revision'}]});
  direct.addReplies(2);await direct.ui.refresh();
  assert.equal(direct.audioCalls.length,interruptedCalls,'Late result speech waits while the human owns the floor');
  assert(directPlayer.paused);
  bridge.session.floor=false;bridge.hooks.onState({active:true,starting:false,floor:false,pending:false});
  await until(()=>direct.audioCalls.length===interruptedCalls+1&&!directPlayer.paused);
  assert.equal(direct.audioCalls.at(-1).source,'native:11','Conversation speaks the integrated result, with internal worker audio still muted');
  assert.equal(direct.nativePosts.length,0,'Result playback cannot cancel or answer native work');
  await direct.ui.refresh();
  assert.equal(direct.audioCalls.length,interruptedCalls+1,'Repeated result observation cannot repeat speech or resume the interrupted old answer');
  let settleExit;
  const exitUI=boot(false,true,{...directOptions,continuousHold:()=>new Promise(resolve=>{settleExit=resolve;})});
  exitUI.audio();await exitUI.ui.refresh();
  const exit=exitUI.continuous(), exitDraft=exitUI.nodes.get('#conversation-message');
  exitDraft.value='Keep this draft as voice closes';
  exit.mode.open();
  const forwardReads=()=>exitUI.requests.filter(v=>v.direction==='after').length;
  let readsBefore=forwardReads();
  exit.mode.close({returnToText:true});
  await until(()=>forwardReads()>readsBefore);
  readsBefore=forwardReads();
  settleExit();
  await until(()=>forwardReads()>readsBefore);
  assert.equal(exitDraft.value,'Keep this draft as voice closes');
  assert.equal(exitUI.nativePosts.length,0,'Both handoff observations are read-only');
  exitUI.ui.stop();
  const floorDriver={},floorUI=boot(false,true,{capture:true,continuous:true,continuousDriver:floorDriver,immediateHash:true});
  floorUI.audio();await floorUI.ui.refresh();const floorBridge=floorUI.continuous();floorBridge.mode.open();await until(()=>floorDriver.ready);
  floorUI.addReplies(1);await floorUI.ui.refresh();const floorPlayer=floorUI.nodes.get('#conversation-audio');await until(()=>!floorPlayer.paused);
  floorDriver.source.emit(3200);floorDriver.activity({generation:1,onset:{generation:1,audio_bytes:3200},speaking:true});
  assert(floorPlayer.paused,'The real continuous coordinator interrupts the mounted player before captions');
  const beforeFloorRelease=floorUI.audioCalls.length;
  floorUI.overrideSource(10,{kind:'worker_result',target:{chat_id:100,thread_id:7},label:'Alpha',preview:'Internal report ready'});
  floorUI.addReplies(2);await floorUI.ui.refresh();assert.equal(floorUI.audioCalls.length,beforeFloorRelease);
  floorDriver.activity({generation:1,endpoint:{generation:1,audio_bytes:3200},speaking:false});
  await until(()=>floorUI.audioCalls.length>beforeFloorRelease&&!floorPlayer.paused);
  assert.equal(floorUI.audioCalls.at(-1).source,'native:11','A queued Conversation result can speak after the acoustic endpoint without waiting for an ASR caption');
  floorDriver.source.emit(3200);floorDriver.activity({generation:2,onset:{generation:2,audio_bytes:6400},speaking:true});
  assert(floorPlayer.paused,'Renewed speech reacquires the floor through the actual coordinator/player connection');
  assert.equal(floorUI.nativePosts.length,0);assert(!floorBridge.calls.some(v=>v[0]==='commit'),'Acoustic floor release cannot commit an original');
  floorBridge.mode.close();
  const hiddenDirect=boot(false,true,{capture:true,continuous:true,playback:true,immediateHash:true,clock:true});hiddenDirect.audio();await hiddenDirect.ui.refresh();
  const hiddenBridge=hiddenDirect.continuous();hiddenBridge.mode.open();hiddenDirect.addReplies(1);await hiddenDirect.ui.refresh();
  const hiddenPlayer=hiddenDirect.nodes.get('#conversation-audio');await until(()=>!hiddenPlayer.paused);
  hiddenBridge.mode.suspend();hiddenDirect.hide();
  assert(hiddenBridge.mode.active);assert(!hiddenBridge.session.active);assert(hiddenBridge.calls.some(v=>v[0]==='hold'));
  assert.equal(hiddenDirect.nodes.get('#conversation-voice-replies').dataset.voiceState,'on','Hidden capture cannot restore Voice off while the avatar reply is playing');
  assert.equal(hiddenPlayer.paused,false);assert(!hiddenBridge.calls.some(v=>v[0]==='owner'&&v[1]===false),'The Conversation-only mix stays owned until explicit exit');
  hiddenDirect.overrideSource(10,{kind:'worker_result',target:{chat_id:100,thread_id:7},label:'Alpha'});hiddenDirect.addReplies(2);await hiddenDirect.ui.refresh();
  hiddenPlayer.ended=true;await hiddenPlayer.handlers.ended();hiddenDirect.clock.fire(450);
  await until(()=>hiddenDirect.audioCalls.length===2&&!hiddenPlayer.paused);assert.equal(hiddenDirect.audioCalls.at(-1).source,'native:11','A later Conversation reply can play hidden while direct internal output stays muted');
  hiddenDirect.show();assert.equal(hiddenBridge.calls.filter(v=>v[0]==='start').length,1,'Returning cannot automatically reopen capture');
  hiddenBridge.mode.close();assert.equal(hiddenDirect.nodes.get('#conversation-voice-replies').dataset.voiceState,'off','Explicit exit still restores the previous Voice choice');hiddenDirect.ui.stop();
  directOptions.continuous=false;await direct.ui.refresh();assert(!bridge.mode.active);assert(bridge.calls.some(v=>v[0]==='hold'));
  assert(!bridge.calls.some(v=>v[0]==='ordinary-hold'),'A configuration change closes the previously selected continuous owner');
  assert.equal(direct.nodes.get('#conversation-message').value,'Keep this ordinary draft');direct.ui.stop();

  for(const pendingQuestion of [false,true]){
    const options={liveSpeech:true,immediateHash:true};
    const ready=boot(false,true,options);ready.addReplies(-8);ready.audio();await ready.ui.refresh();
    ready.nodes.get('#conversation-voice-replies').handlers.click();await ready.ui.refresh();
    await until(()=>!ready.nodes.get('#conversation-refresh').disabled);await new Promise(resolve=>setImmediate(resolve));
    assert.equal(ready.audioCalls.length,0);
    options.responseDraft={provisional:true,native_turn:'ready-physical',native_item:'ready-item',text:'Useful sentence. More',observed_at:'2100-01-01T00:00:00Z'};
    if(pendingQuestion)ready.nativeRequest();
    const questions=ready.holdRequests(),inputs=ready.holdInputs(),refresh=ready.ui.refresh();await questions.entered;
    await new Promise(resolve=>setImmediate(resolve));assert.equal(ready.audioCalls.length,0,'New speech waits for current question priority');
    questions.release();await inputs.entered;
    try{
      await until(()=>ready.audioCalls.length===1);
      assert(pendingQuestion?ready.audioCalls[0].source==='request:native-request':ready.audioCalls[0].source.startsWith('live:'),
        `Useful live speech must not wait for input history, and a current question retains priority: ${JSON.stringify({pendingQuestion,calls:ready.audioCalls})}`);
    }finally{inputs.release();await refresh;ready.ui.stop();}
  }
  {
    const options={liveSpeech:true,capture:true,immediateHash:true};
    const offline=boot(false,true,options);offline.addReplies(-8);offline.audio();await offline.ui.refresh();
    offline.nodes.get('#conversation-voice-replies').handlers.click();await offline.ui.refresh();
    await until(()=>!offline.nodes.get('#conversation-refresh').disabled);await new Promise(resolve=>setImmediate(resolve));
    options.responseDraft={provisional:true,native_turn:'offline-physical',native_item:'offline-item',text:'Wait for current questions. More',observed_at:'2100-01-01T00:00:00Z'};
    options.requestFailure=true;await offline.ui.refresh();offline.capture();offline.finishCapture();
    await new Promise(resolve=>setImmediate(resolve));assert.equal(offline.audioCalls.length,0,'Failed question observation cannot unlock new automatic speech');
    options.requestFailure=false;await offline.ui.refresh();await until(()=>offline.audioCalls.length===1);offline.ui.stop();
  }
  for(const pendingQuestion of [false,true]){
    const early=boot(false,true,{clock:true});early.audio();await early.ui.refresh();
    early.nodes.get('#conversation-voice-replies').handlers.click();
    const player=early.nodes.get('#conversation-audio');
    if(pendingQuestion)early.nativeRequest();
    early.addReplies(1);
    const questions=early.holdRequests(),refresh=early.ui.refresh();
    await questions.entered;
    try{
      assert.deepEqual(early.audioCalls.map(call=>call.source),['native:9'],'Confirmed reply synthesis starts before the question read settles');
      assert(player.paused,'Early preparation cannot play or take the floor');
    }finally{questions.release();await refresh;}
    await until(()=>!player.paused && !player.muted);
    assert.equal(early.nodes.get('#conversation-playing').textContent,pendingQuestion?'Conversation · Scope':'Conversation reply');
    if(pendingQuestion){
      player.ended=true;await player.handlers.ended();early.clock.fire(1200);
      await until(()=>early.nodes.get('#conversation-playing').textContent==='Conversation reply' && !player.paused && !player.muted);
    }
    assert.deepEqual(early.audioCalls.map(call=>call.source),pendingQuestion
      ?['native:9','request:native-request']:['native:9'],'The prepared reply is consumed without a second synthesis call');
    early.ui.stop();
  }
  for(const finishHashWhileReading of [false,true]){
    const hold={active:true,releases:[]},options={liveSpeech:true,hashHold:hold,responseDraft:{provisional:true,native_turn:'priority-physical',native_item:'priority-item',text:'An early sentence. More',observed_at:'2100-01-01T00:00:00Z'}};
    const race=boot(false,true,options);race.addReplies(-8);race.audio();await race.ui.refresh();race.nodes.get('#conversation-voice-replies').handlers.click();
    await until(()=>hold.releases.length===1);race.nativeRequest();const questions=race.holdRequests(),refresh=race.ui.refresh();await questions.entered;
    if(!finishHashWhileReading){questions.release();await refresh;}
    hold.releases.shift()();await until(()=>hold.releases.length===1);hold.releases.shift()();hold.active=false;
    await new Promise(resolve=>setImmediate(resolve));
    if(finishHashWhileReading){assert.equal(race.audioCalls.length,0,'An in-flight hash cannot bypass the question observation gate');questions.release();await refresh;}
    await until(()=>race.audioCalls.length===1);assert.equal(race.audioCalls[0].source,'request:native-request','A newly observed question precedes an asynchronously selected prefix');race.ui.stop();
  }
  {
    const options={liveSpeech:true,immediateHash:true,clock:true};
    const stale=boot(false,true,options);stale.addReplies(-8);stale.audio();await stale.ui.refresh();
    stale.nodes.get('#conversation-voice-replies').handlers.click();await stale.ui.refresh();await until(()=>!stale.nodes.get('#conversation-refresh').disabled);await new Promise(resolve=>setImmediate(resolve));stale.nativeRequest();await stale.ui.refresh();const player=stale.nodes.get('#conversation-audio');
    await until(()=>stale.audioCalls.length===1&&!player.paused&&!player.muted);player.ended=true;await player.handlers.ended();stale.clock.fire(1200);await new Promise(resolve=>setImmediate(resolve));
    options.omitRequests=true;options.questionDetailFailure=true;
    options.responseDraft={provisional:true,native_turn:'available-physical',native_item:'available-item',text:'A new useful answer. More',observed_at:'2100-01-01T00:00:00Z'};
    await stale.ui.refresh();
    try{
      assert.equal(stale.nodes.get('#conversation-voice-replies').dataset.voiceState,'on','Voice intent remains enabled during an absent old question');
      await until(()=>stale.audioCalls.length===2&&!player.paused&&!player.muted);assert(stale.audioCalls[1].source.startsWith('live:'),'One unavailable old question cannot silence the whole conversation');
      player.ended=true;await player.handlers.ended();stale.clock.fire(180);await new Promise(resolve=>setImmediate(resolve));options.omitRequests=false;options.questionDetailFailure=false;stale.advanceNativeRequest();await stale.ui.refresh();
      await until(()=>stale.audioCalls.length===3);assert.equal(stale.audioCalls[2].source,'request:native-request');assert.equal(stale.audioCalls[2].revision,'native-revision-2','Fresh registry metadata restores an available question without reviving an absent source');
    }finally{stale.ui.stop();}
  }
  for(const text of [
    'Puedo conservar el texto exacto y comenzar a explicar cada paso mientras seguimos trabajando juntos sin esperar a que termine toda la respuesta porque las palabras ya disponibles describen una acción concreta y útil para nuestra conversación y después continuamos con más detalles',
    'Corregirme cambia cómo sigo trabajando, pero no cancela las tareas que ya autorizaste: incorporo tu corrección y continúo'
  ]){
    const options={liveSpeech:true,clock:true,playback:true,capture:true,responseDraft:{provisional:true,native_turn:'long-physical',native_item:'long-item',text,observed_at:'2100-01-01T00:00:00Z'}};
    const longVoice=boot(false,true,options);longVoice.audio();await longVoice.ui.refresh();
    longVoice.nodes.get('#conversation-voice-replies').handlers.click();await longVoice.ui.refresh();
    const player=longVoice.nodes.get('#conversation-audio');await until(()=>longVoice.audioCalls.length===1&&!player.paused&&!player.muted);
    const end=Number(longVoice.audioCalls[0].source.split(':')[4]);assert(end>60&&end<=240);
    assert(options.responseDraft,'Useful speech must begin before native completion');
    player.currentTime=.5;player.duration=2;assert.equal(longVoice.playbackContext().segment_offset,0);
    const confirmed=text+'.';options.liveText=confirmed;options.responseDraft=null;longVoice.addReplies(1);
    longVoice.overrideSource(9,{native_turn:'long-physical',native_item:'long-item',text_characters:Array.from(confirmed).length,preview:confirmed});longVoice.replyTexts.set('native:9',confirmed);
    const prefixMedia=player.src;await longVoice.ui.refresh();await until(()=>longVoice.audioCalls.length===2);
    assert.equal(player.src,prefixMedia,'Canonical arrival cannot replace the active long-sentence prefix');
    player.ended=true;await player.handlers.ended();longVoice.clock.fire(180);
    await until(()=>longVoice.audioCalls.length===2&&!player.paused);
    assert.equal(longVoice.audioCalls[1].offset,end,'Canonical speech continues after the exact whole-word prefix');
    assert.equal(longVoice.nativePosts.length,0,'Early speech cannot answer questions or affect native jobs');longVoice.ui.stop();
  }
  const liveOptionsAudio={liveSpeech:true,clock:true,playback:true,capture:true,responseDraft:{provisional:true,native_turn:'physical',native_item:'early',text:'First useful sentence. Remaining text',observed_at:'2100-01-01T00:00:00Z'}};
  const liveVoice=boot(false,true,liveOptionsAudio);liveVoice.audio();await liveVoice.ui.refresh();
  liveVoice.nodes.get('#conversation-voice-replies').handlers.click();await liveVoice.ui.refresh();
  const livePlayer=liveVoice.nodes.get('#conversation-audio');await until(()=>liveVoice.audioCalls.length===1&&!livePlayer.paused&&!livePlayer.muted);
  const liveEnd=Number(liveVoice.audioCalls[0].source.split(':')[4]);assert.equal(liveVoice.audioCalls[0].offset,0);
  livePlayer.currentTime=.5;livePlayer.duration=2;
  assert(liveVoice.playbackContext().source.startsWith('live:'),'Capture retains a source-linked device cursor during early speech');
  const confirmedText='First useful sentence. Remaining text is now confirmed.';
  liveOptionsAudio.liveText=confirmedText;liveOptionsAudio.responseDraft=null;liveVoice.addReplies(1);
  liveVoice.overrideSource(9,{native_turn:'physical',native_item:'early',text_characters:Array.from(confirmedText).length,preview:confirmedText});liveVoice.replyTexts.set('native:9',confirmedText);
  const liveMedia=livePlayer.src;await liveVoice.ui.refresh();await until(()=>liveVoice.audioCalls.length===2);assert.equal(livePlayer.src,liveMedia,'Preparing the canonical tail cannot replace the active prefix');
  livePlayer.ended=true;await livePlayer.handlers.ended();liveVoice.clock.fire(180);
  await until(()=>liveVoice.audioCalls.length===2&&!livePlayer.paused);
  assert.equal(liveVoice.audioCalls[1].source,'native:9');assert.equal(liveVoice.audioCalls[1].offset,liveEnd,'Canonical speech starts after the reserved prefix');
  liveVoice.ui.stop();
  const hashHold={active:true,releases:[]},selectionOptions={liveSpeech:true,capture:true,hashHold,responseDraft:{provisional:true,native_turn:'held-physical',native_item:'held-item',text:'Useful interrupted sentence. More',observed_at:'2100-01-01T00:00:00Z'}};
  const selectionRace=boot(false,true,selectionOptions);selectionRace.audio();await selectionRace.ui.refresh();
  selectionRace.nodes.get('#conversation-voice-replies').handlers.click();await selectionRace.ui.refresh();await until(()=>hashHold.releases.length===1);
  selectionRace.capture();selectionRace.finishCapture();
  hashHold.releases.shift()();await until(()=>hashHold.releases.length===1);hashHold.releases.shift()();await new Promise(resolve=>setImmediate(resolve));
  assert.equal(selectionRace.audioCalls.length,0,'Capture invalidates an awaited prefix even after recording finishes');
  hashHold.active=false;await selectionRace.ui.refresh();await until(()=>selectionRace.audioCalls.length===1);
  selectionRace.ui.stop();
  const aheadOptions={liveSpeech:true,clock:true,immediateHash:true,responseDraft:{provisional:true,native_turn:'ahead-physical',native_item:'ahead-item',text:'First sentence. Waiting',observed_at:'2100-01-01T00:00:00Z'}};
  const ahead=boot(false,true,aheadOptions);ahead.audio();await ahead.ui.refresh();ahead.nodes.get('#conversation-voice-replies').handlers.click();await ahead.ui.refresh();
  const aheadPlayer=ahead.nodes.get('#conversation-audio');await until(()=>ahead.audioCalls.length===1&&!aheadPlayer.paused);
  const firstMedia=aheadPlayer.src;
  aheadOptions.responseDraft.text='First sentence. Second useful sentence. Waiting';await ahead.ui.refresh();await new Promise(resolve=>setImmediate(resolve));
  assert.equal(ahead.audioCalls.length,2,'The next live prefix is prepared while the first media still plays');
  assert.equal(aheadPlayer.src,firstMedia,'Preparation cannot replace the audible element');
  ahead.nativeRequest();await ahead.ui.refresh();
  aheadPlayer.ended=true;await aheadPlayer.handlers.ended();ahead.clock.fire(180);
  await until(()=>ahead.audioCalls.length===3&&!aheadPlayer.paused);
  assert.equal(ahead.audioCalls[2].source,'request:native-request','A pending question precedes the prepared live prefix');
  const questionMedia=aheadPlayer.src;
  aheadPlayer.ended=true;await aheadPlayer.handlers.ended();ahead.clock.fire(1200);
  await until(()=>aheadPlayer.src!==questionMedia&&!aheadPlayer.paused);
  assert.equal(ahead.audioCalls.length,3,'Returning from a question reuses the existing preparation');
  ahead.ui.stop();
  // A failed paid preparation is also retained across question priority. It is
  // consumed once, without silently retrying the same provider intent.
  const failedAheadOptions={liveSpeech:true,clock:true,immediateHash:true,responseDraft:{provisional:true,native_turn:'failed-ahead',native_item:'item',text:'First sentence. Waiting',observed_at:'2100-01-01T00:00:00Z'}};
  const failedAhead=boot(false,true,failedAheadOptions);failedAhead.audio();await failedAhead.ui.refresh();failedAhead.nodes.get('#conversation-voice-replies').handlers.click();await failedAhead.ui.refresh();
  const failedPlayer=failedAhead.nodes.get('#conversation-audio');await until(()=>failedAhead.audioCalls.length===1&&!failedPlayer.paused);
  failedAhead.failAudio();failedAheadOptions.responseDraft.text='First sentence. Second sentence. Waiting';await failedAhead.ui.refresh();await until(()=>failedAhead.audioCalls.length===2);
  failedAhead.nativeRequest();await failedAhead.ui.refresh();failedPlayer.ended=true;await failedPlayer.handlers.ended();failedAhead.clock.fire(180);
  await until(()=>failedAhead.audioCalls.length===3&&!failedPlayer.paused);
  failedPlayer.ended=true;await failedPlayer.handlers.ended();failedAhead.clock.fire(1200);await new Promise(resolve=>setImmediate(resolve));
  assert.equal(failedAhead.audioCalls.length,3,'An unsuccessful prepared prefix is not synthesized again after a question');
  assert.equal(failedPlayer.paused,true);failedAhead.ui.stop();
  for(const invalidate of ['capture','changed','stop']){
    const pendingOptions={liveSpeech:true,clock:true,capture:true,immediateHash:true,responseDraft:{provisional:true,native_turn:'parked-'+invalidate,native_item:'item',text:'First sentence. Waiting',observed_at:'2100-01-01T00:00:00Z'}};
    const pending=boot(false,true,pendingOptions);pending.audio();await pending.ui.refresh();pending.nodes.get('#conversation-voice-replies').handlers.click();await pending.ui.refresh();
    const player=pending.nodes.get('#conversation-audio');await until(()=>pending.audioCalls.length===1&&!player.paused);
    pendingOptions.responseDraft.text='First sentence. Second sentence. Waiting';await pending.ui.refresh();await until(()=>pending.audioCalls.length===2);
    pending.nativeRequest();await pending.ui.refresh();player.ended=true;await player.handlers.ended();pending.clock.fire(180);
    await until(()=>pending.audioCalls.length===3&&!player.paused);
    if(invalidate==='capture'){
      pending.capture();pending.finishCapture();await new Promise(resolve=>setImmediate(resolve));
      assert.equal(player.paused,true,'Capture pauses the question and holds the parked live item');
    }else if(invalidate==='stop'){
      pending.nodes.get('#conversation-voice-replies').handlers.click();
    }else {
      pendingOptions.responseDraft=null;pendingOptions.liveText='A changed canonical response.';pending.addReplies(1);
      pending.overrideSource(9,{native_turn:'parked-'+invalidate,native_item:'item',text_characters:pendingOptions.liveText.length,preview:pendingOptions.liveText});pending.replyTexts.set('native:9',pendingOptions.liveText);
      await pending.ui.refresh();const question=player.src;player.ended=true;await player.handlers.ended();pending.clock.fire(1200);
      await until(()=>pending.audioCalls.length===4&&player.src!==question&&!player.paused);
      assert.equal(pending.audioCalls[3].source,'native:9','Changed confirmation discards the parked live prefix');
    }
    pending.clock.fire(180);pending.clock.fire(450);pending.clock.fire(1200);await new Promise(resolve=>setImmediate(resolve));
    assert.equal(pending.audioCalls.length,invalidate==='changed'?4:3,'Invalidated parked preparations cannot restart or retry automatically');pending.ui.stop();
  }
  // Receiving trace: canonical tail is already queued/prefetched when voice
  // interrupts its live prefix. Releasing the floor must not resume that tail.
  const priorTailOptions={liveSpeech:true,clock:true,capture:true,immediateHash:true,incremental:true,responseDraft:{provisional:true,native_turn:'prior-tail-turn',native_item:'prior-tail-item',text:'First sentence. Unfinished',observed_at:'2100-01-01T00:00:00Z'}};
  const priorTail=boot(false,true,priorTailOptions);priorTail.audio();await priorTail.ui.refresh();
  priorTail.nodes.get('#conversation-voice-replies').handlers.click();await priorTail.ui.refresh();
  const priorTailPlayer=priorTail.nodes.get('#conversation-audio');await until(()=>priorTail.audioCalls.length===1&&!priorTailPlayer.paused);
  const priorTailText='First sentence. This older tail must await explicit resume.';
  priorTailOptions.liveText=priorTailText;priorTailOptions.responseDraft=null;priorTail.addReplies(1);
  priorTail.overrideSource(9,{native_turn:'prior-tail-turn',native_item:'prior-tail-item',text_characters:priorTailText.length,preview:priorTailText});priorTail.replyTexts.set('native:9',priorTailText);
  await priorTail.ui.refresh();await until(()=>priorTail.audioCalls.length===2);
  assert.equal(priorTail.audioCalls[1].source,'native:9','The canonical continuation was prepared before interruption');
  priorTail.capture();priorTail.finishCapture();await new Promise(resolve=>setImmediate(resolve));
  assert.equal(priorTailPlayer.paused,true,'Releasing the human floor cannot restart an already queued canonical tail');
  priorTail.addReplies(1);priorTail.overrideSource(10,{native_turn:'corrective-turn',native_item:'corrective-item',text_characters:2,preview:'11'});priorTail.replyTexts.set('native:10','11');
  await priorTail.ui.refresh();await until(()=>priorTail.audioCalls.length===3&&!priorTailPlayer.paused);
  assert.equal(priorTail.audioCalls[2].source,'native:10','The corrective answer precedes the interrupted older tail');
  priorTail.ui.stop();

  for(const arrival of ['queued','late']){
    const turnVoice=boot(false,true,{capture:true,clock:true,immediateHash:true});turnVoice.audio();await turnVoice.ui.refresh();
    turnVoice.nodes.get('#conversation-voice-replies').handlers.click();
    turnVoice.overrideSource(9,{kind:'integrator_progress',native_turn:'old-physical-turn',native_item:'old-commentary',preview:'First explanation.'});
    turnVoice.addReplies(1);await turnVoice.ui.refresh();const turnPlayer=turnVoice.nodes.get('#conversation-audio');
    await until(()=>turnVoice.audioCalls.length===1&&!turnPlayer.paused);
    const addOld=async()=>{turnVoice.overrideSource(10,{native_turn:'old-physical-turn',native_item:'different-final-item',preview:'Older final explanation.'});turnVoice.addReplies(1);await turnVoice.ui.refresh();};
    if(arrival==='queued')await addOld();
    turnVoice.capture();turnVoice.finishCapture();
    if(arrival==='late')await addOld();
    turnVoice.overrideSource(11,{native_turn:'corrective-physical-turn',native_item:'corrective-item',preview:'Your correction is understood.'});turnVoice.addReplies(1);await turnVoice.ui.refresh();
    await until(()=>turnVoice.audioCalls.length>=2&&!turnPlayer.paused);
    assert.equal(turnVoice.audioCalls.at(-1).source,'native:11','An interrupted turn cannot autoplay its different final item ('+arrival+')');
    const oldBox=turnVoice.nodes.get('#conversation-timeline').children.find(c=>c.dataset.sourceId==='native:10');assert(oldBox);
    await oldBox.children[3].children[1].handlers.click();
    await until(()=>turnVoice.audioCalls.length===3&&!turnPlayer.paused);
    assert.equal(turnVoice.audioCalls.at(-1).source,'native:10','Explicit Listen can still select the older final message');
    assert.equal(turnVoice.nativePosts.length,0,'Interrupting a spoken turn never cancels or answers native work');turnVoice.ui.stop();
  }
  const steeredVoice=boot(false,true,{capture:true,clock:true,immediateHash:true});steeredVoice.audio();await steeredVoice.ui.refresh();steeredVoice.nodes.get('#conversation-voice-replies').handlers.click();
  steeredVoice.overrideSource(9,{kind:'integrator_progress',native_turn:'shared-steered-turn',native_item:'before-correction',preview:'First explanation.'});steeredVoice.addReplies(1);await steeredVoice.ui.refresh();const steeredPlayer=steeredVoice.nodes.get('#conversation-audio');await until(()=>steeredVoice.audioCalls.length===1&&!steeredPlayer.paused);
  steeredVoice.capture();steeredVoice.finishCapture();
  steeredVoice.capturedInput({id:'unrelated-original',phase:'accepted',playback:{source:'native:9',revision:'different-revision',state:'interrupted'}});
  steeredVoice.overrideSource(10,{native_turn:'shared-steered-turn',native_item:'old-final-before-acceptance',preview:'The old queued answer.'});steeredVoice.addReplies(1);await steeredVoice.ui.refresh();
  steeredVoice.capturedInput({id:'accepted-correction',phase:'accepted',playback:{source:'native:9',revision:'revision-9',state:'interrupted'}});
  steeredVoice.overrideSource(11,{native_turn:'shared-steered-turn',native_item:'after-correction',preview:'The correction is incorporated.'});steeredVoice.addReplies(1);await steeredVoice.ui.refresh();await until(()=>steeredVoice.audioCalls.length===2&&!steeredPlayer.paused);
  assert.equal(steeredVoice.audioCalls.at(-1).source,'native:11','A new retained original can steer the same physical native turn without losing its later answer');assert.equal(steeredVoice.nativePosts.length,0);steeredVoice.ui.stop();
  const parallelTurn=boot(false,true,{capture:true,clock:true,immediateHash:true});parallelTurn.audio();await parallelTurn.ui.refresh();parallelTurn.nodes.get('#conversation-voice-replies').handlers.click();
  parallelTurn.overrideSource(9,{kind:'integrator_progress',native_turn:'shared-return-turn',native_item:'old-explanation',preview:'First explanation.'});parallelTurn.addReplies(1);await parallelTurn.ui.refresh();const parallelPlayer=parallelTurn.nodes.get('#conversation-audio');await until(()=>parallelTurn.audioCalls.length===1&&!parallelPlayer.paused);parallelTurn.capture();parallelTurn.finishCapture();
  parallelTurn.overrideSource(10,{kind:'integrator_progress',native_turn:'shared-return-turn',native_item:'new-return',native_returns:['result:new-alpha'],preview:'Alpha has a new result.'});parallelTurn.addReplies(1);await parallelTurn.ui.refresh();await until(()=>parallelTurn.audioCalls.length===2&&!parallelPlayer.paused);
  assert.equal(parallelTurn.audioCalls.at(-1).source,'native:10','A newly sourced meaningful return remains eligible in a shared physical turn');
  parallelTurn.overrideSource(11,{native_turn:'shared-return-turn',native_item:'old-final',preview:'The older explanation.'});parallelTurn.addReplies(1);await parallelTurn.ui.refresh();parallelPlayer.ended=true;await parallelPlayer.handlers.ended();parallelTurn.clock.fire(450);await new Promise(resolve=>setImmediate(resolve));assert.equal(parallelTurn.audioCalls.length,2,'An unrelated old final remains suppressed');assert.equal(parallelTurn.nativePosts.length,0);parallelTurn.ui.stop();
  const oldLiveOptions={liveSpeech:true,clock:true,capture:true,immediateHash:true,responseDraft:{provisional:true,native_turn:'old-streamed-turn',native_item:'old-streamed-commentary',text:'First spoken sentence. Unfinished'}};
  const oldLive=boot(false,true,oldLiveOptions);oldLive.audio();await oldLive.ui.refresh();oldLive.nodes.get('#conversation-voice-replies').handlers.click();await oldLive.ui.refresh();
  const oldLivePlayer=oldLive.nodes.get('#conversation-audio');await until(()=>oldLive.audioCalls.length===1&&!oldLivePlayer.paused);
  oldLive.capture();oldLive.finishCapture();oldLiveOptions.responseDraft={provisional:true,native_turn:'old-streamed-turn',native_item:'different-streamed-final',text:'Older streamed final sentence. Unfinished'};await oldLive.ui.refresh();await new Promise(resolve=>setImmediate(resolve));
  assert.equal(oldLive.audioCalls.length,1,'A different late live item of the interrupted turn cannot start synthesis');
  oldLiveOptions.responseDraft=null;oldLive.overrideSource(9,{native_turn:'new-streamed-correction',native_item:'new-correction',preview:'Correction received.'});oldLive.addReplies(1);await oldLive.ui.refresh();
  await until(()=>oldLive.audioCalls.length===2&&!oldLivePlayer.paused);assert.equal(oldLive.audioCalls.at(-1).source,'native:9');assert.equal(oldLive.nativePosts.length,0);oldLive.ui.stop();
  const interruptionOptions={liveSpeech:true,clock:true,capture:true,immediateHash:true,responseDraft:{provisional:true,native_turn:'interruption-physical',native_item:'interruption-item',text:'First sentence. Unfinished',observed_at:'2100-01-01T00:00:00Z'}};
  const interruptedLive=boot(false,true,interruptionOptions);interruptedLive.audio();await interruptedLive.ui.refresh();
  interruptedLive.nodes.get('#conversation-voice-replies').handlers.click();await interruptedLive.ui.refresh();
  const interruptedPlayer=interruptedLive.nodes.get('#conversation-audio');await until(()=>interruptedLive.audioCalls.length===1&&!interruptedPlayer.paused);
  interruptionOptions.responseDraft.text='First sentence. Second sentence. Unfinished';await interruptedLive.ui.refresh();
  interruptedLive.capture();interruptedLive.finishCapture();await new Promise(resolve=>setImmediate(resolve));
  assert.equal(interruptedLive.audioCalls.length,2,'Capture retains the one already prepared prefix without another synthesis');
  const interruptedText='First sentence. Second sentence. Confirmed tail.';interruptionOptions.liveText=interruptedText;interruptionOptions.responseDraft=null;interruptedLive.addReplies(1);
  interruptedLive.overrideSource(9,{native_turn:'interruption-physical',native_item:'interruption-item',text_characters:interruptedText.length,preview:interruptedText});interruptedLive.replyTexts.set('native:9',interruptedText);
  await interruptedLive.ui.refresh();assert.equal(interruptedLive.audioCalls.length,2,'Unchanged canonical confirmation does not synthesize interrupted narration');
  assert.equal(interruptedPlayer.paused,true);
  await interruptedPlayer.beforeNodes[0].handlers.click();await until(()=>!interruptedPlayer.paused&&!interruptedPlayer.muted);
  assert.equal(interruptedLive.audioCalls.length,2,'Explicit Play reuses the interrupted media');
  const interruptedMedia=interruptedPlayer.src;interruptedPlayer.ended=true;await interruptedPlayer.handlers.ended();interruptedLive.clock.fire(180);
  await until(()=>interruptedPlayer.src!==interruptedMedia&&!interruptedPlayer.paused);
  assert(interruptedLive.audioCalls[1].source.startsWith('live:'),'Explicit resume consumes the already prepared prefix');
  interruptedPlayer.ended=true;await interruptedPlayer.handlers.ended();interruptedLive.clock.fire(180);
  await until(()=>interruptedLive.audioCalls.length===3&&!interruptedPlayer.paused);
  assert.equal(interruptedLive.audioCalls[2].source,'native:9');
  assert.equal(interruptedLive.audioCalls[2].offset,Number(interruptedLive.audioCalls[1].source.split(':')[4]),'Explicit resume continues the matching canonical tail once');

  interruptedLive.ui.stop();

  // A captured provisional prefix can become a confirmed reply while paused.
  // Its validated word cursor must survive that handover and a view reload.
  for(const alignment of [true,false,'invalid']){
    const storage=new Map(),words={liveSpeech:true,clock:true,capture:true,playback:true,progressive:true,incremental:true,wordTiming:true,followStorage:storage,
      wordPosition:(seconds,offset)=>alignment==='invalid'?offset+9000:alignment?offset+(seconds>=4?20:0):undefined,
      responseDraft:{provisional:true,native_turn:'partial-live',native_item:'partial-item',text:'A useful spoken sentence with words. Unfinished',observed_at:'2100-01-01T00:00:00Z'}};
    const partial=boot(false,true,words);partial.audio();await partial.ui.refresh();partial.nodes.get('#conversation-voice-replies').handlers.click();await partial.ui.refresh();
    const player=partial.nodes.get('#conversation-audio');await until(()=>partial.audioCalls.length===1&&!player.paused&&!player.muted);
    player.currentTime=5;partial.capture();partial.finishCapture();
    const text='A useful spoken sentence with words. The confirmed remainder.';words.liveText=text;words.responseDraft=null;partial.addReplies(1);
    partial.overrideSource(9,{native_turn:'partial-live',native_item:'partial-item',text_characters:text.length,preview:text});partial.replyTexts.set('native:9',text);
    await partial.ui.refresh();
    const saved=JSON.parse(storage.get('interaction-speech-position:fixture')).find(row=>row.source==='native:9');
    assert.equal(saved.offset,alignment===true?20:0,'Provisional capture preserves the available exact word cursor through canonical handover');
    assert.equal(partial.audioCalls.length,1,'A paused prefix is not synthesized again on confirmation');
    if(alignment===true){player.currentTime=1;partial.ui.pause();assert.equal(JSON.parse(storage.get('interaction-speech-position:fixture')).find(row=>row.source==='native:9').offset,0,'A backward seek in the retained prefix replaces its newer cursor');player.currentTime=5;partial.ui.pause();}
    const reloaded=boot(false,true,{...words,followStorage:storage});reloaded.audio();reloaded.addReplies(1);
    reloaded.overrideSource(9,{native_turn:'partial-live',native_item:'partial-item',text_characters:text.length,preview:text});reloaded.replyTexts.set('native:9',text);await reloaded.ui.refresh();
    const card=reloaded.nodes.get('#conversation-timeline').children.find(c=>c.dataset.sourceId==='native:9');await card.children[3].children[1].handlers.click();
    assert.equal(reloaded.audioCalls.at(-1).offset,alignment===true?20:0);reloaded.ui.stop();
    {
      await player.beforeNodes[0].handlers.click();await until(()=>!player.paused&&!player.muted);
      player.ended=true;await player.handlers.ended();
      assert.equal(JSON.parse(storage.get('interaction-speech-position:fixture')).find(row=>row.source==='native:9').offset,Number(partial.audioCalls[0].source.split(':')[4]),'A completed prefix keeps its full boundary with missing or shorter word timing');
    }
    partial.ui.stop();
  }

  for(const failedCanonicalWrite of [false,true]){
    const storage=new Map();let rejectPositionWrite=false;
    const set=storage.set.bind(storage);storage.set=(key,value)=>{
      if(rejectPositionWrite && key==='interaction-speech-position:fixture')throw new Error('Synthetic storage quota');
      return set(key,value);
    };
    const options={liveSpeech:true,clock:true,capture:true,playback:true,progressive:true,incremental:true,wordTiming:true,followStorage:storage,
      wordPosition:(seconds,offset)=>offset+(seconds>=4?20:0),responseDraft:{provisional:true,native_turn:'reload-live',native_item:'reload-item',text:'A useful spoken sentence with words. Unfinished',observed_at:'2100-01-01T00:00:00Z'}};
    const original=boot(false,true,options);original.audio();await original.ui.refresh();original.nodes.get('#conversation-voice-replies').handlers.click();await original.ui.refresh();
    const player=original.nodes.get('#conversation-audio');await until(()=>original.audioCalls.length===1&&!player.paused&&!player.muted);
    player.currentTime=5;original.capture();original.finishCapture();original.ui.stop();
    assert.equal(JSON.parse(storage.get('interaction-live-speech:fixture'))[0].partial.end,20);
    const text='A useful spoken sentence with words. The confirmed remainder.';
    rejectPositionWrite=failedCanonicalWrite;
    const reloaded=boot(false,true,{...options,responseDraft:null,liveText:text});reloaded.audio();reloaded.addReplies(1);
    reloaded.overrideSource(9,{native_turn:'reload-live',native_item:'reload-item',text_characters:text.length,preview:text});reloaded.replyTexts.set('native:9',text);
    const validation=failedCanonicalWrite?undefined:reloaded.holdPart();
    const refresh=reloaded.ui.refresh();
    if(validation){
      await validation.entered;
      const pendingCard=reloaded.nodes.get('#conversation-timeline').children.find(c=>c.dataset.sourceId==='native:9');
      const listen=pendingCard.children[3].children[1];assert.equal(listen.disabled,true);
      await listen.handlers.click();assert.equal(reloaded.audioCalls.length,0,'Explicit Listen waits for exact restored-source validation');
      validation.release({text:'A useful spoken sentence with words. ',offset:0,next_offset:null});
    }
    await refresh;
    assert.equal(reloaded.audioCalls.length,0,'Restoring a cursor on the initial history page must not speak history');
    assert(validation || reloaded.partReads.some(row=>row.source.startsWith('live:')),'Initial canonical page revalidates the retained prefix');
    assert.equal(JSON.parse(storage.get('interaction-live-speech:fixture')).length,failedCanonicalWrite?1:0,'Retirement requires a successful canonical write');
    const card=reloaded.nodes.get('#conversation-timeline').children.find(c=>c.dataset.sourceId==='native:9');await card.children[3].children[1].handlers.click();
    assert.equal(reloaded.audioCalls.at(-1).offset,20,'Reload before confirmation preserves the unsaid boundary when canonical text arrives on the first page');
    {
      rejectPositionWrite=false;
      const resumedPlayer=reloaded.nodes.get('#conversation-audio');await until(()=>!resumedPlayer.paused&&!resumedPlayer.muted);
      resumedPlayer.currentTime=5;reloaded.ui.pause();
      assert.equal(JSON.parse(storage.get('interaction-speech-position:fixture')).find(row=>row.source==='native:9').offset,40);
      assert.equal(JSON.parse(storage.get('interaction-live-speech:fixture')).length,0,'A successful later canonical save retires the older backup');
      await reloaded.ui.refresh();
      assert.equal(JSON.parse(storage.get('interaction-speech-position:fixture')).find(row=>row.source==='native:9').offset,40,'Repeated history observation cannot rewind later canonical progress');
      reloaded.ui.stop();await card.children[3].children[1].handlers.click();
      assert.equal(reloaded.audioCalls.at(-1).offset,40,'Explicit Resume keeps progress after history refresh');
      resumedPlayer.currentTime=0;
    }
    reloaded.ui.stop();
    if(failedCanonicalWrite){
      rejectPositionWrite=false;
      const recovered=boot(false,true,{...options,responseDraft:null,liveText:text});recovered.audio();recovered.addReplies(1);
      recovered.overrideSource(9,{native_turn:'reload-live',native_item:'reload-item',text_characters:text.length,preview:text});recovered.replyTexts.set('native:9',text);
      await recovered.ui.refresh();
      assert.equal(JSON.parse(storage.get('interaction-speech-position:fixture')).find(row=>row.source==='native:9').offset,40,'Reload retains newer playback after storage recovers in the same view');
      assert.equal(recovered.audioCalls.length,0);recovered.ui.stop();
    }
  }

  const gapOptions={liveSpeech:true,clock:true,progressive:true,incremental:true,wordTiming:true,wordPosition:(_seconds,offset)=>offset+10,responseDraft:{provisional:true,native_turn:'gap-physical',native_item:'gap-item',text:'First sentence. Unfinished',observed_at:'2100-01-01T00:00:00Z'}};
  const gapVoice=boot(false,true,gapOptions);gapVoice.audio();await gapVoice.ui.refresh();gapVoice.failAudio();
  gapVoice.nodes.get('#conversation-voice-replies').handlers.click();await gapVoice.ui.refresh();await until(()=>gapVoice.clock.pending().includes(450));
  gapOptions.responseDraft.text='First sentence. Second sentence. Unfinished';await gapVoice.ui.refresh();gapVoice.clock.fire(450);
  const gapPlayer=gapVoice.nodes.get('#conversation-audio');await until(()=>gapVoice.audioCalls.length===2&&!gapPlayer.paused);
  gapPlayer.ended=true;await gapPlayer.handlers.ended();
  const gapText='First sentence. Second sentence. The confirmed tail.';gapOptions.liveText=gapText;gapOptions.responseDraft=null;gapVoice.addReplies(1);
  gapVoice.overrideSource(9,{native_turn:'gap-physical',native_item:'gap-item',text_characters:gapText.length,preview:gapText});gapVoice.replyTexts.set('native:9',gapText);
  await gapVoice.ui.refresh();gapVoice.clock.fire(180);await until(()=>gapVoice.audioCalls.length===3&&!gapPlayer.paused);
  gapPlayer.currentTime=5;gapVoice.ui.pause();
  const gapCard=gapVoice.nodes.get('#conversation-timeline').children.find(card=>card.dataset.sourceId==='native:9');
  await gapCard.children[3].children[1].handlers.click();
  await until(()=>gapVoice.audioCalls.length===4);
  assert.equal(gapVoice.audioCalls.at(-1).offset,0,'Pause during the canonical tail cannot overwrite an earlier unsaid prefix');
  gapVoice.ui.stop();



  let voiceSubmissions=0;
  const ownedVoice=boot(false,false,{capture:true,ownsVoice:true,voiceSubmit:()=>{voiceSubmissions++;}});await ownedVoice.ui.refresh();
  ownedVoice.nodes.get('#conversation-message').value='Keep this text draft while sending speech';
  await ownedVoice.nodes.get('#conversation-compose').handlers.submit({preventDefault(){}});
  assert.equal(voiceSubmissions,1);assert.equal(ownedVoice.nativePosts.length,0);assert.equal(ownedVoice.nodes.get('#conversation-message').value,'Keep this text draft while sending speech');ownedVoice.ui.stop();
  const voice=boot();voice.audio();await voice.ui.refresh();
  voice.nodes.get('#conversation-voice-replies').handlers.click();
  assert.equal(voice.audioCalls.length,0,'Enabling voice never recites old history');
  voice.addReplies(2);await voice.ui.refresh();
  const voicePlayer=voice.nodes.get('#conversation-audio');
  await until(()=>voice.audioCalls.length===1&&!voicePlayer.paused);
  voicePlayer.ended=true;await voicePlayer.handlers.ended();
  await until(()=>voice.audioCalls.length===2&&!voicePlayer.paused);
  assert.deepEqual(voice.audioCalls.map(r=>r.source),['native:9','native:10']);
  voicePlayer.ended=true;await voicePlayer.handlers.ended();await voice.ui.refresh();
  assert.equal(voice.audioCalls.length,2,'Refresh does not repeat played replies');
  voice.nodes.get('#conversation-voice-replies').handlers.click();
  voice.addReplies(1);await voice.ui.refresh();assert.equal(voice.audioCalls.length,2,'Turning voice off retains text without preparing more audio');
  // Hold only player gaps with a deterministic clock; network/media remain async.
  const paced=boot(false,false,{clock:true});paced.audio();await paced.ui.refresh();
  paced.nodes.get('#conversation-voice-replies').handlers.click();paced.addReplies(3);await paced.ui.refresh();
  const pacedPlayer=paced.nodes.get('#conversation-audio');
  await until(()=>paced.audioCalls.length===1&&!pacedPlayer.paused);
  paced.nativeRequest();await paced.ui.refresh();
  pacedPlayer.ended=true;await pacedPlayer.handlers.ended();
  assert.deepEqual(paced.clock.pending(),[450]);assert.equal(paced.audioCalls.length,1,'The next reply waits for a real silence interval');
  paced.clock.fire(450);await until(()=>paced.audioCalls.length===2&&!pacedPlayer.paused);
  assert.equal(paced.audioCalls[1].source,'request:native-request','A live question takes priority over queued worker output');
  pacedPlayer.ended=true;await pacedPlayer.handlers.ended();
  assert.deepEqual(paced.clock.pending(),[1200],'A question leaves a longer answer opportunity');
  assert.match(paced.nodes.get('#conversation-audio-state').textContent,/Talk to answer or change topic/);
  assert.equal(paced.nodes.get('#conversation-requests').hidden,false,'The actionable question remains visible');
  paced.clock.fire(1200);await until(()=>paced.audioCalls.length===3&&!pacedPlayer.paused);
  assert.equal(paced.audioCalls[2].source,'native:10');paced.ui.stop();

  // Skip drops every remaining segment of one message, preserving queue order.
  const skipping=boot(false,true,{clock:true,incremental:true});skipping.audio();
  skipping.replyTexts.set('native:9','Long sentence. '.repeat(150));await skipping.ui.refresh();
  skipping.nodes.get('#conversation-voice-replies').handlers.click();skipping.addReplies(3);await skipping.ui.refresh();
  const skipPlayer=skipping.nodes.get('#conversation-audio');
  await until(()=>skipping.audioCalls.length===2&&!skipPlayer.paused&&!skipPlayer.muted);
  const skipCard=skipping.nodes.get('#conversation-timeline').children.find(card=>card.dataset.sourceId==='native:9');
  const skipButton=skipCard.children[3].children[1];assert.equal(skipButton.textContent,'Skip');
  // play() first unlocks muted while canonical text is still being verified.
  // Emit ended only after the next reply is actually audible.
  await skipButton.handlers.click();await until(()=>skipping.audioCalls.some(call=>call.source==='native:10')&&!skipPlayer.paused&&!skipPlayer.muted);
  assert.equal(skipping.audioCalls.filter(call=>call.source==='native:9').length,2,'Already prepared continuation is cancelled rather than played or retried');
  assert.equal(skipButton.textContent,'Resume audio','Skip preserves the actual heard cursor for a later explicit resume');
  await skipping.ui.refresh();
  // Muted autoplay unlock can be running while the current source is verifying.
  // Emit ended only after the selected reply has confirmed playback.
  await until(()=>!skipPlayer.paused&&!skipPlayer.muted&&skipping.mediaSession.playbackState==='playing');
  skipPlayer.ended=true;await skipPlayer.handlers.ended();
  // Refresh/ended may still be preparing the owned next source. Fire only once
  // its silence timer exists, or continue if its next segment is already ready.
  await until(()=>skipping.clock.pending().includes(450)||skipping.audioCalls.some(call=>call.source==='native:11'));
  skipping.clock.fire(450);
  await until(()=>skipping.audioCalls.some(call=>call.source==='native:11'));
  assert.deepEqual([...new Set(skipping.audioCalls.map(call=>call.source))],['native:9','native:10','native:11']);
  assert.equal(skipping.nativePosts.length,0,'Skipping audio does not answer or change native work');skipping.ui.stop();

  const incremental=boot(false,true,{clock:true,incremental:true});incremental.audio();incremental.replyTexts.set('native:9','A sentence with Unicode 🙂. '.repeat(40));await incremental.ui.refresh();
  incremental.nodes.get('#conversation-voice-replies').handlers.click();incremental.addReplies(1);await incremental.ui.refresh();
  const early=incremental.nodes.get('#conversation-audio');await until(()=>incremental.audioCalls.length===2&&!early.paused).catch(error=>{throw Error(JSON.stringify({stage:'initial_incremental_playback',calls:incremental.audioCalls,state:incremental.nodes.get('#conversation-audio-state').textContent,paused:early.paused,muted:early.muted}));});
  assert.deepEqual(incremental.audioCalls.map(x=>x.offset),[0,120],'Exactly one future segment prepares during current playback');
  incremental.ui.pause();early.beforeNodes[0].handlers.click();await until(()=>!early.paused&&!early.muted);assert.equal(incremental.audioCalls.length,2,'Resume reuses the owned future attempt');
  early.ended=true;const continuing=early.handlers.ended();assert.deepEqual(incremental.clock.pending(),[60]);incremental.clock.fire(60);await continuing;await until(()=>incremental.audioCalls.length===3&&!early.paused).catch(e=>{throw Error(JSON.stringify({calls:incremental.audioCalls,state:incremental.nodes.get('#conversation-state').textContent,audioState:incremental.nodes.get('#conversation-audio-state').textContent,paused:early.paused,muted:early.muted}));});
  assert.deepEqual(incremental.audioCalls.map(x=>x.offset),[0,120,420],'Continuation consumes its exact cached attempt and prepares only the next segment');
  incremental.ui.stop();const stoppedCalls=incremental.audioCalls.length;incremental.clock.fire(60);await new Promise(r=>setImmediate(r));assert.equal(incremental.audioCalls.length,stoppedCalls,'Stop cannot revive prefetched speech');
  for (const audio of [
    {expiry:1000},{expiry:3000},
    {expiry:1000,progressive:true,audioEncoding:'pcm_s16le'},{expiry:3000,progressive:true,audioEncoding:'pcm_s16le'},
  ]) {
    const {expiry,...transport}=audio;
    let now=0;
    const continued=boot(false,true,{clock:true,incremental:true,monotonic:()=>now,...transport});
    continued.audio();continued.replyTexts.set('native:9','Measured sentence. '.repeat(80));await continued.ui.refresh();
    continued.nodes.get('#conversation-voice-replies').handlers.click();continued.addReplies(1);await continued.ui.refresh();
    const boundaryPlayer=continued.nodes.get('#conversation-audio');
    await until(()=>continued.audioCalls.length===2 && !boundaryPlayer.paused && !boundaryPlayer.muted);
    const reads=()=>continued.partReads.filter(read=>read.source==='native:9' && read.offset===120).length;
    assert.equal(reads(),0);
    boundaryPlayer.duration=4;boundaryPlayer.currentTime=2.5;
    await until(()=>{boundaryPlayer.handlers.timeupdate();return reads()===1;});
    assert(!boundaryPlayer.muted,'The first segment remains audible during the next exact read');
    await new Promise(resolve=>setImmediate(resolve));
    now=expiry;
    boundaryPlayer.ended=true;const handoff=boundaryPlayer.handlers.ended();
    continued.clock.fire(60);await handoff;
    await until(()=>!boundaryPlayer.paused && !boundaryPlayer.muted);
    assert.equal(reads(),expiry>2400?2:1,'Only a fresh verification from this handoff avoids a second read');
    assert.equal(continued.audioCalls.filter(call=>call.offset===120).length,1);
    continued.ui.stop();
  }
  const firstBody={},heldSignals=[],heldFuture=new Map();
  const earlyAudio=boot(false,true,{clock:true,incremental:true,holdFirstBody:firstBody,preparationSignals:heldSignals,futureReleases:heldFuture});
  earlyAudio.audio();earlyAudio.replyTexts.set('native:9','Measured sentence. '.repeat(80));await earlyAudio.ui.refresh();
  earlyAudio.nodes.get('#conversation-voice-replies').handlers.click();earlyAudio.addReplies(1);await earlyAudio.ui.refresh();
  const earlyAudioPlayer=earlyAudio.nodes.get('#conversation-audio');
  await until(()=>heldFuture.has(120));
  assert(earlyAudioPlayer.paused,'A validated boundary may prepare the successor but cannot play an incomplete first body');
  assert.deepEqual(earlyAudio.audioCalls.map(call=>call.offset),[0,120],'Start one exact successor while the first body is held');
  firstBody.release();
  await until(()=>!earlyAudioPlayer.paused&&!earlyAudioPlayer.muted);
  assert.deepEqual(earlyAudio.audioCalls.map(call=>call.offset),[0,120],'Playback reuses the successor already in flight');
  earlyAudioPlayer.ended=true;
  const handoff=earlyAudioPlayer.handlers.ended();
  assert.deepEqual(earlyAudio.clock.pending(),[60],'The verified buffered boundary has a shorter cancelable handoff');
  earlyAudio.ui.stop();
  await handoff;
  earlyAudio.clock.fire(60);
  assert.equal(heldSignals[1].aborted,true,'Stop cancels the exact successor during the handoff');
  assert.deepEqual(earlyAudio.audioCalls.map(call=>call.offset),[0,120],'The cancelled handoff cannot replay the successor');

  // Slow finalized-WAV voices use two exact future segments concurrently.
  const preparationSignals=[],futureReleases=new Map();
  const buffered=boot(false,true,{clock:true,incremental:true,liveLookahead:true,preparationSignals,futureReleases});buffered.audio();buffered.replyTexts.set('native:9','Measured sentence. '.repeat(120));await buffered.ui.refresh();
  buffered.nodes.get('#conversation-voice-replies').handlers.click();buffered.addReplies(1);await buffered.ui.refresh();
  const bufferedPlayer=buffered.nodes.get('#conversation-audio');await until(()=>buffered.audioCalls.length===3&&!bufferedPlayer.paused&&!bufferedPlayer.muted);
  assert.deepEqual(buffered.audioCalls.map(x=>x.offset),[0,120,420],'Two future exact parts start before the current part ends');
  assert.deepEqual([...futureReleases.keys()],[120,420],'Both futures are in flight without waiting for either response');
  futureReleases.get(120)();
  const originalMedia=bufferedPlayer.src;bufferedPlayer.ended=true;const bufferedContinue=bufferedPlayer.handlers.ended();buffered.clock.fire(60);await bufferedContinue;
  await until(()=>buffered.audioCalls.length===4&&!bufferedPlayer.paused&&!bufferedPlayer.muted);
  assert.notEqual(bufferedPlayer.src,originalMedia);
  assert.deepEqual(buffered.audioCalls.map(x=>x.offset),[0,120,420,720],'Promotion consumes existing parts once and fills only one free future slot');
  assert.equal(preparationSignals[2].aborted,false,'Promoting its predecessor does not cancel the owned next part');
  buffered.ui.stop();assert(preparationSignals[2].aborted&&preparationSignals[3].aborted,'Stop cancels both future preparations');
  const bufferedCount=buffered.audioCalls.length;buffered.clock.fire(60);await new Promise(r=>setImmediate(r));assert.equal(buffered.audioCalls.length,bufferedCount);assert.equal(buffered.nativePosts.length,0);

  // Barge-in pauses the existing media immediately without canceling its
  // stream or any native work. Reload can restart the interrupted segment,
  // never claim word-level hearing from an estimated position.
  const positionStorage=new Map();
  const barge=boot(false,true,{clock:true,incremental:true,progressive:true,capture:true,followStorage:positionStorage});
  barge.audio();barge.replyTexts.set('native:9','A retained mixed-language reply 🙂. '.repeat(40));await barge.ui.refresh();
  barge.nodes.get('#conversation-voice-replies').handlers.click();barge.addReplies(1);await barge.ui.refresh();
  const bargePlayer=barge.nodes.get('#conversation-audio');await until(()=>barge.audioCalls.length===2&&!bargePlayer.paused);
  bargePlayer.ended=true;const bargeNext=bargePlayer.handlers.ended();barge.clock.fire(180);await bargeNext;
  await until(()=>barge.audioCalls.length===3&&!bargePlayer.paused);bargePlayer.currentTime=7.5;
  const activeTransport=barge.streamedTransports[1],beforeBargeCalls=barge.audioCalls.length;
  barge.capture();assert.equal(bargePlayer.paused,true);assert.equal(bargePlayer.muted,true);
  assert.equal(bargePlayer.currentTime,7.5);assert.equal(activeTransport.cancelled,false,'Barge-in retains the bounded owned audio stream');
  await bargePlayer.beforeNodes[0].handlers.click();assert.equal(bargePlayer.paused,true,'Manual Play cannot leak audio into capture');
  barge.finishCapture();await bargePlayer.beforeNodes[0].handlers.click();
  assert.equal(bargePlayer.paused,false);assert.equal(bargePlayer.currentTime,7.5);
  assert.equal(barge.audioCalls.length,beforeBargeCalls,'Resume reuses the same media without synthesis');
  barge.capture();barge.finishCapture();
  const stored=JSON.parse(positionStorage.get('interaction-speech-position:fixture'));
  assert.deepEqual(stored.find(v=>v.source==='native:9'),{source:'native:9',revision:'revision-9',offset:120});
  assert(!JSON.stringify(stored).includes('mixed-language'),'Playback storage contains no transcript');
  barge.capture();const beforeWorker=barge.audioCalls.length;
  barge.addReplies(1);barge.overrideSource(10,{kind:'worker_result',label:'Worker',target:{chat_id:100,thread_id:77},current:true,native_binding_current:true});await barge.ui.refresh();
  assert.equal(barge.audioCalls.length,beforeWorker,'Worker returns wait while the microphone owns audio');
  barge.finishCapture();await until(()=>barge.audioCalls.length>beforeWorker&&!bargePlayer.paused);
  assert.equal(barge.audioCalls[beforeWorker].source,'native:10','Capture does not discard useful queued worker returns');

  const restored=boot(false,true,{incremental:true,followStorage:positionStorage});restored.audio();restored.addReplies(1);
  restored.replyTexts.set('native:9','A retained mixed-language reply 🙂. '.repeat(40));await restored.ui.refresh();
  const restoredCard=restored.nodes.get('#conversation-timeline').children.find(c=>c.dataset.sourceId==='native:9');
  const resume=restoredCard.children.flatMap(c=>c.children||[]).find(c=>c.textContent==='Resume audio');assert(resume);
  await resume.handlers.click();assert.equal(restored.audioCalls[0].offset,120,'Reload resumes at the last segment boundary, conservatively repeating the interrupted segment');
  assert(restored.partReads.some(v=>v.source==='native:9'&&v.offset===120),'Resume revalidates canonical source text');
  restored.overrideSource(9,{revision:'new-revision',text_sha256:'new-sha'});await restored.ui.refresh();
  assert(!JSON.parse(positionStorage.get('interaction-speech-position:fixture')).some(v=>v.source==='native:9'),'A source revision change retires the old playback cursor');
  assert.equal(barge.nativePosts.length,0);assert.equal(restored.nativePosts.length,0);barge.ui.stop();restored.ui.stop();
  const futureFailure=boot(false,true,{clock:true,incremental:true,failOffset:120});futureFailure.audio();futureFailure.replyTexts.set('native:9','Actual canonical text. '.repeat(40));await futureFailure.ui.refresh();
  futureFailure.nodes.get('#conversation-voice-replies').handlers.click();futureFailure.addReplies(1);await futureFailure.ui.refresh();
  const futurePlayer=futureFailure.nodes.get('#conversation-audio');await until(()=>futureFailure.audioCalls.length===2&&!futurePlayer.paused);
  futurePlayer.ended=true;const futureEnd=futurePlayer.handlers.ended();futureFailure.clock.fire(60);await futureEnd;
  assert.equal(futureFailure.audioCalls.filter(x=>x.offset===120).length,1,'Consuming a failed/uncertain future preparation never repeats its provider attempt');futureFailure.ui.stop();

  const nextBackground=boot(false,true,{clock:true});nextBackground.audio();await nextBackground.ui.refresh();
  nextBackground.nodes.get('#conversation-voice-replies').handlers.click();nextBackground.addReplies(1);await nextBackground.ui.refresh();
  const nextPlayer=nextBackground.nodes.get('#conversation-audio');await until(()=>nextBackground.audioCalls.length===1&&!nextPlayer.paused);
  nextBackground.hide();nextPlayer.ended=true;nextPlayer.paused=true;await nextPlayer.handlers.ended();nextBackground.clock.fire(450);
  nextBackground.addReplies(1);await nextBackground.ui.refresh();await until(()=>nextBackground.audioCalls.length===2&&!nextPlayer.paused);
  assert.equal(nextBackground.mediaSession.playbackState,'playing','A new reply after end-of-media starts while still hidden');
  assert.equal(nextBackground.nodes.get('#conversation-voice-replies').dataset.voiceState,'on');nextBackground.ui.stop();

  const background=boot(false,true,{clock:true});background.audio(true);await background.ui.refresh();
  background.nodes.get('#conversation-voice-replies').handlers.click();background.addReplies(1);await background.ui.refresh();
  const bgPlayer=background.nodes.get('#conversation-audio');await until(()=>background.audioCalls.length===1&&!bgPlayer.paused);
  background.hide();assert.equal(bgPlayer.paused,false,'Standalone Voice on keeps playing when another app is foreground');
  bgPlayer.ended=true;const bgEnding=bgPlayer.handlers.ended();background.clock.fire(180);await bgEnding;
  await until(()=>background.audioCalls.length===2&&!bgPlayer.paused);
  bgPlayer.paused=true;background.show();await until(()=>!bgPlayer.paused);
  assert.equal(background.audioCalls.length,2,'Returning resumes the same verified segment without replaying its input');
  assert.equal(background.mediaSession.playbackState,'playing','Opted-in playback is registered with the OS media session');
  background.hide();background.event('offline');assert.equal(bgPlayer.paused,false,'A network transition does not silence an already loaded reply');
  assert.equal(background.nodes.get('#conversation-voice-replies').dataset.voiceState,'on');
  bgPlayer.paused=true;background.event('online');await until(()=>!bgPlayer.paused);
  background.show();
  await until(()=>!background.nodes.get('#conversation-refresh').disabled);background.failPage();await background.ui.refresh();
  assert.equal(background.nodes.get('#conversation-voice-replies').dataset.voiceState,'on','A transient refresh failure cannot become a human pause');
  background.failPage('AbortError');await background.ui.refresh();
  assert.equal(background.nodes.get('#conversation-voice-replies').dataset.voiceState,'on','The API request deadline cannot become a human pause');
  background.mediaActions.get('pause')();assert.equal(bgPlayer.paused,true);assert.equal(background.mediaSession.playbackState,'paused');
  assert.equal(background.nodes.get('#conversation-voice-replies').dataset.lastPauseReason,'media-session','Retain the actual pause entry point locally for device diagnosis');
  background.show();assert.equal(bgPlayer.paused,true,'OS Pause is explicit human intent');
  background.mediaActions.get('play')();await until(()=>!bgPlayer.paused);
  background.ui.pause();background.hide();background.show();
  assert.equal(bgPlayer.paused,true,'Returning never overrides an explicit human pause');background.ui.stop();

  const speakerResume=boot(false,true,{clock:true});speakerResume.audio();await speakerResume.ui.refresh();
  speakerResume.nodes.get('#conversation-voice-replies').handlers.click();speakerResume.addReplies(1);await speakerResume.ui.refresh();
  const srPlayer=speakerResume.nodes.get('#conversation-audio');await until(()=>speakerResume.audioCalls.length===1&&!srPlayer.paused);
  assert.equal(srPlayer.beforeNodes[0].hidden,false,'Playing reply exposes Pause in the persistent panel');
  speakerResume.mediaActions.get('pause')();assert.equal(srPlayer.paused,true);assert.equal(srPlayer.beforeNodes[0].hidden,false,'Pause keeps the same item resumable');
  srPlayer.beforeNodes[0].handlers.click();
  await until(()=>!srPlayer.paused);
  assert.equal(speakerResume.audioCalls.length,1,'Speaker resume reuses the loaded reply, without another synthesis');
  speakerResume.addReplies(1);await speakerResume.ui.refresh();srPlayer.ended=true;await srPlayer.handlers.ended();speakerResume.clock.fire(450);
  await until(()=>speakerResume.audioCalls.length===2&&!srPlayer.paused);
  assert.equal(speakerResume.audioCalls[1].source,'native:10','New replies remain audible after speaker resume, without a Stop cycle');speakerResume.ui.stop();
  const emptyResume=boot(false,true,{clock:true});await emptyResume.ui.refresh();emptyResume.nodes.get('#conversation-voice-replies').handlers.click();emptyResume.addReplies(1);await emptyResume.ui.refresh();
  await until(()=>emptyResume.audioCalls.length===1);emptyResume.ui.pause();
  emptyResume.nodes.get('#conversation-voice-replies').handlers.click();emptyResume.nodes.get('#conversation-voice-replies').handlers.click();emptyResume.audio();emptyResume.addReplies(1);await emptyResume.ui.refresh();
  await until(()=>emptyResume.audioCalls.length===2&&!emptyResume.nodes.get('#conversation-audio').paused);
  assert.equal(emptyResume.audioCalls[1].source,'native:10','An aborted preparation cannot hold the resumed voice queue');
  assert.equal(emptyResume.audioCalls.filter(call=>call.source==='native:9').length,1,'Resuming never automatically retries the cancelled/uncertain synthesis');emptyResume.ui.stop();
  const captureResume=boot(false,true,{clock:true,capture:true});captureResume.audio();await captureResume.ui.refresh();captureResume.nodes.get('#conversation-voice-replies').handlers.click();captureResume.addReplies(1);await captureResume.ui.refresh();
  const crPlayer=captureResume.nodes.get('#conversation-audio');await until(()=>captureResume.audioCalls.length===1&&!crPlayer.paused);
  captureResume.capture();captureResume.mediaActions.get('pause')();captureResume.nodes.get('#conversation-voice-replies').handlers.click();captureResume.nodes.get('#conversation-voice-replies').handlers.click();
  captureResume.addReplies(1);await captureResume.ui.refresh();assert.equal(crPlayer.paused,true,'Resuming Voice cannot play output during recording');
  captureResume.finishCapture();await until(()=>captureResume.audioCalls.length===2&&!crPlayer.paused);
  assert.equal(captureResume.audioCalls[1].source,'native:10','Recording release drains the resumed queue without a Stop cycle');captureResume.ui.stop();

  for(const action of ['pause','stop','hide','disable','capture','offline','pagehide']){
    const gap=boot(false,false,{clock:true,capture:true});gap.audio(true);await gap.ui.refresh();
    gap.nodes.get('#conversation-voice-replies').handlers.click();gap.addReplies(1);await gap.ui.refresh();
    const player=gap.nodes.get('#conversation-audio');await until(()=>gap.audioCalls.length===1&&!player.paused);
    player.ended=true;const ending=player.handlers.ended();
    assert.deepEqual(gap.clock.pending(),[180],'A chunk boundary does not immediately start the next segment');
    if(action==='pause')gap.ui.pause();
    if(action==='stop')gap.ui.stop();
    if(action==='hide')gap.hide();
    if(action==='disable')gap.nodes.get('#conversation-voice-replies').handlers.click();
    if(action==='capture')gap.capture();
    if(['offline','pagehide'].includes(action))gap.event(action);
    await ending;gap.clock.fire(180);
    assert.equal(gap.audioCalls.length,1,`${action} cancels the chunk wait`);
    assert.deepEqual(gap.clock.pending(),[]);
    gap.ui.stop();
  }
  const outage=boot(false,false,{clock:true});outage.audio();await outage.ui.refresh();
  outage.nodes.get('#conversation-voice-replies').handlers.click();outage.failAudio();outage.addReplies(2);await outage.ui.refresh();
  await until(()=>outage.clock.pending().includes(450));
  assert.match(outage.nodes.get('#conversation-state').textContent,/^(?:.*Synthetic TTS outage.*)?$/);
  outage.clock.fire(450);await until(()=>outage.audioCalls.length===2&&!outage.nodes.get('#conversation-audio').paused);
  assert.equal(outage.audioCalls[1].source,'native:10','A failed TTS segment cannot strand the next independent reply');outage.ui.stop();

  const truncated=boot(false,true,{clock:true,incremental:true,progressive:true,followStorage:new Map()});
  truncated.audio();truncated.replyTexts.set('native:9','A retained sentence. '.repeat(45));await truncated.ui.refresh();
  truncated.nodes.get('#conversation-voice-replies').handlers.click();truncated.addReplies(2);await truncated.ui.refresh();
  const truncatedPlayer=truncated.nodes.get('#conversation-audio');
  await until(()=>truncated.audioCalls.length===2&&!truncatedPlayer.paused&&!truncatedPlayer.muted);
  const [badStream,failedTail]=truncated.streamedTransports;
  badStream.transportError(new Error('EOF before confirmation'));
  assert(failedTail.signal.aborted,'The unread tail of the failed reply cannot overtake its missing audio');
  assert(truncatedPlayer.paused);
  await until(()=>truncated.clock.pending().includes(450));truncated.clock.fire(450);
  await until(()=>truncated.audioCalls.some(call=>call.source==='native:10')&&!truncatedPlayer.paused&&!truncatedPlayer.muted);
  badStream.transportError(new Error('Late duplicate notification'));
  assert.equal(truncatedPlayer.paused,false,'A stale failure cannot stop a new reply');
  assert.deepEqual(truncated.audioCalls.filter(call=>call.source==='native:9').map(call=>call.offset),[0,120]);
  assert.equal(truncated.nativePosts.length,0,'Speech recovery never posts any input');truncated.ui.stop();

  const submittedClips=[],recordingId='same-recording';
  const dismissWhileRecording=boot(false,true,{capture:true,ownsVoice:true,voiceSubmit:()=>submittedClips.push(recordingId)});
  dismissWhileRecording.humanTasks.set('e'.repeat(32),{id:'e'.repeat(32),binding:'fixture',revision:'task-r1',state:'pending',can_dismiss:true,title:'Observation',label:'#Worker',preview:'Observe',body:'Observe this',next_offset:null});
  await dismissWhileRecording.ui.refresh();dismissWhileRecording.capture();dismissWhileRecording.nodes.get('#conversation-message').value='Keep my text too';
  const attention=dismissWhileRecording.nodes.get('#conversation-task-cards').children[0];
  await attention.children.find(child=>child.textContent==='Dismiss').handlers.click();
  assert.equal(dismissWhileRecording.taskPosts.length,1);assert.equal(dismissWhileRecording.nodes.get('#conversation-message').value,'Keep my text too','Dismiss must preserve the occupied draft');
  assert.equal(submittedClips.length,0,'Dismiss must not send/discard the recording');
  await dismissWhileRecording.nodes.get('#conversation-compose').handlers.submit({preventDefault(){}});
  assert.deepEqual(submittedClips,[recordingId],'The same recording still owns Send after dismissal');
  assert.equal(dismissWhileRecording.nativePosts.length,0,'Dismissing attention is not a native question answer');dismissWhileRecording.ui.stop();

  const followed=boot(false,true);followed.audio();await followed.ui.refresh();
  const lane=followed.nodes.get('#conversation-timeline'),followSwitch=followed.nodes.get('#conversation-follow');
  const scrolls=[];lane.contains=card=>lane.children.includes(card);lane.getBoundingClientRect=()=>({top:100});lane.scrollTop=0;
  lane.scrollTo=value=>{scrolls.push(value);lane.scrollTop=value.top;};
  const spokenCard=n=>lane.children.find(card=>card.dataset.sourceId===`native:${n}`);
  const listenButton=card=>card.children.flatMap(child=>child.children||[]).find(child=>['Listen','Resume audio','Skip'].includes(child.textContent));
  for(const cancel of [false,true]){
    let resolveStream;const streamDone=new Promise(resolve=>{resolveStream=resolve;});
    const fallback=boot(false,true,{incremental:true,progressive:true,streamDone,streamReady:()=>{assert(!fallback.streamedTransports[0].cancelled,'Verified Blob playback must not wait on its cancelled progressive stream');return Promise.resolve();}});fallback.audio();await fallback.ui.refresh();
    const card=fallback.nodes.get('#conversation-timeline').children.find(c=>c.dataset.sourceId==='native:8');
    await listenButton(card).handlers.click();const player=fallback.nodes.get('#conversation-audio');player.currentTime=3;
    const calls=fallback.audioCalls.length;player.paused=true;player.handlers.error();
    if(cancel)fallback.ui.stop();
    resolveStream({complete:true,blob:new Blob(['verified encoded sample'],{type:'audio/mpeg'})});
    await new Promise(setImmediate);await new Promise(setImmediate);
    assert.equal(fallback.audioCalls.length,calls,'Decoder fallback never requests synthesis again');
    if(cancel)assert.equal(player.paused,true,'Stop owns a late verified fallback');
    else {await until(()=>!player.paused&&!player.muted);assert.equal(player.currentTime,3,'Decoder fallback preserves the media cursor');assert.equal(fallback.streamedTransports[0].cancelled,true);}
    fallback.ui.stop();
  }
  for(const outcome of ['ready','stop','changed']){
    let releaseReady,enteredReady;
    const entered=new Promise(resolve=>{enteredReady=resolve;});
    const reserve=new Promise(resolve=>{releaseReady=resolve;});
    const reserved=boot(false,true,{incremental:true,progressive:true,streamReady:()=>{enteredReady();return reserve;}});
    reserved.audio();reserved.replyTexts.set('native:8','The selected sentence.');await reserved.ui.refresh();
    const card=reserved.nodes.get('#conversation-timeline').children.find(c=>c.dataset.sourceId==='native:8');
    const listening=listenButton(card).handlers.click();await entered;
    const player=reserved.nodes.get('#conversation-audio');
    assert.equal(player.muted,true,'Progressive speech stays muted while building its reserve');
    if(outcome==='stop')reserved.ui.stop();
    if(outcome==='changed')reserved.replyTexts.set('native:8','Changed source text.');
    releaseReady();await listening;await new Promise(setImmediate);
    assert.equal(reserved.audioCalls.length,1,'Readiness never requests another synthesis');
    if(outcome==='ready')assert.equal(player.muted,false,'A current source becomes audible after readiness');
    else assert(player.muted||player.paused,'Stop and changed sources cannot become audible after readiness');
    reserved.ui.stop();
  }
  for(const outcome of ['ready','stop','changed','incomplete']){
    let finish;
    const streamDone=new Promise(resolve=>{finish=resolve;});
    const mobile=boot(false,true,{incremental:true,progressive:true,audioEncoding:'pcm_s16le',device:{userAgent:'Android'},streamDone});
    mobile.audio();mobile.replyTexts.set('native:8','The selected sentence.');await mobile.ui.refresh();
    const card=mobile.nodes.get('#conversation-timeline').children.find(c=>c.dataset.sourceId==='native:8');
    const listening=listenButton(card).handlers.click();await new Promise(setImmediate);
    const player=mobile.nodes.get('#conversation-audio');
    assert.equal(mobile.streamedTransports[0].bufferedPcm,true);
    assert(player.paused && !player.src,'Mobile PCM cannot start on partial audio');
    if(outcome==='stop')mobile.ui.stop();
    if(outcome==='changed')mobile.replyTexts.set('native:8','Changed source text.');
    finish(outcome==='incomplete'?{complete:false}:{complete:true,blob:new Blob(['verified PCM WAV'],{type:'audio/wav'})});
    await listening;
    assert.equal(mobile.audioCalls.length,1,'Buffered playback must never synthesize again');
    if(outcome==='ready')assert(!player.paused && !player.muted && player.src.startsWith('blob:'),'A current verified WAV must play');
    else assert(player.paused||player.muted,'Only a current, complete part may become audible');
    mobile.ui.stop();
  }
  const buffering=boot(false,true,{incremental:true,progressive:true});buffering.audio();await buffering.ui.refresh();
  const heldBuffer=buffering.holdReplyText('native:8');
  const bufferingCard=buffering.nodes.get('#conversation-timeline').children.find(card=>card.dataset.sourceId==='native:8');
  const preparing=listenButton(bufferingCard).handlers.click();await heldBuffer.entered;
  assert.equal(buffering.streamedTransports.length,1);buffering.ui.pause();
  assert.equal(buffering.streamedTransports[0].signal.aborted,false,'Pause while validating/buffering preserves the one streaming attempt');
  heldBuffer.release();await preparing;
  await buffering.nodes.get('#conversation-audio').beforeNodes[0].handlers.click();
  assert.equal(buffering.audioCalls.length,1,'Play resumes the same buffered stream without another preparation');
  buffering.ui.stop();assert.equal(buffering.streamedTransports[0].cancelled,true,'Stop still cancels the owned stream');
  spokenCard(8).getBoundingClientRect=()=>({top:300});spokenCard(7).getBoundingClientRect=()=>({top:450});
  assert.equal(followSwitch["aria-pressed"],"true",'Follow is enabled by default');
  await listenButton(spokenCard(8)).handlers.click();
  assert.equal(scrolls.length,0,'Voice off preserves the reader position even with Follow enabled');
  followed.nodes.get('#conversation-voice-replies').handlers.click();followed.nodes.get('#conversation-voice-replies').handlers.click();
  followed.ui.pause();followSwitch.handlers.click();await listenButton(spokenCard(8)).handlers.click();assert.equal(scrolls.length,0,'Follow off never moves the chat');
  followSwitch.handlers.click();assert.equal(scrolls.length,1);assert.equal(scrolls[0].top,200,'Follow targets the verified spoken answer within the timeline');
  await listenButton(spokenCard(7)).handlers.click();assert.equal(scrolls.length,2,'A new answer follows its own source');
  followSwitch.handlers.click();await listenButton(spokenCard(8)).handlers.click();assert.equal(scrolls.length,2,'Disabling Follow preserves the reader position');
  followed.nodes.get('#conversation-voice-replies').handlers.click();followSwitch.handlers.click();
  await listenButton(spokenCard(7)).handlers.click();
  assert.equal(scrolls.length,2,'Turning Voice off also prevents subsequent Follow movement');followed.ui.stop();

  const replyActivity={},replyJaw=boot(false,true,{capture:true,playback:true,replyActivity});replyJaw.audio();await replyJaw.ui.refresh();
  assert.equal(replyActivity.hooks.isPlaying(),false);
  const jawCard=replyJaw.nodes.get('#conversation-timeline').children.find(c=>c.dataset.sourceId==='native:8');
  await listenButton(jawCard).handlers.click();assert.equal(replyActivity.hooks.isPlaying(),true);
  replyActivity.hooks.onActivity(.08);assert.equal(replyActivity.levels.at(-1),.5,'Existing workshop receives the live-path five-step quantization');
  replyJaw.capture();assert.equal(replyActivity.hooks.isPlaying(),false);assert.equal(replyActivity.levels.at(-1),0,'Microphone hold retires reply jaw observation');
  replyJaw.finishCapture();replyJaw.ui.stop();assert.equal(replyActivity.levels.at(-1),0);assert(replyActivity.clears>0);

  const playbackHint=boot(false,true,{capture:true,playback:true});playbackHint.audio();
  playbackHint.overrideSource(8,{revision:'a'.repeat(64)});await playbackHint.ui.refresh();
  const hintedCard=playbackHint.nodes.get('#conversation-timeline').children.find(c=>c.dataset.sourceId==='native:8');
  await listenButton(hintedCard).handlers.click();const hintedAudio=playbackHint.nodes.get('#conversation-audio');hintedAudio.currentTime=4.567;hintedAudio.duration=100;
  assert.deepEqual(JSON.parse(JSON.stringify(playbackHint.playbackContext())),{source:'native:8',revision:'a'.repeat(64),segment_offset:0,position_millis:4567,duration_millis:100000,state:'interrupted'});
  playbackHint.nodes.get('#conversation-message').value='Start a different topic';
  await playbackHint.nodes.get('#conversation-compose').handlers.submit({preventDefault(){}});
  const capturedHint=[...playbackHint.originals.values()][0];assert.equal(capturedHint.playback.state,'playing');
  assert.equal(capturedHint.playback.position_millis,4567);assert.equal(capturedHint.reply,undefined,'Media context cannot choose a reply destination');
  playbackHint.capture();assert.equal(hintedAudio.paused,true);playbackHint.finishCapture();playbackHint.ui.stop();
  const oldReceiver=boot(false,true,{capture:true});oldReceiver.audio();await oldReceiver.ui.refresh();
  const oldCard=oldReceiver.nodes.get('#conversation-timeline').children.find(c=>c.dataset.sourceId==='native:8');await listenButton(oldCard).handlers.click();
  assert.equal(oldReceiver.playbackContext(),undefined,'Older receivers never get an unsupported metadata field');oldReceiver.ui.stop();
  for(const capable of [false,true]){
    const timed=boot(false,true,{capture:true,playback:true,progressive:true,incremental:true,wordTiming:capable,wordPosition:seconds=>seconds>=4?20:0});
    timed.audio();timed.replyTexts.set('native:8','A longer canonical answer for timed speech. '.repeat(5));await timed.ui.refresh();
    const card=timed.nodes.get('#conversation-timeline').children.find(c=>c.dataset.sourceId==='native:8');
    await listenButton(card).handlers.click();const audio=timed.nodes.get('#conversation-audio');audio.currentTime=5;
    assert.equal(timed.playbackContext().word_offset,capable?20:undefined,'New cursor requires actual native capability');
    audio.currentTime=1;assert.equal(timed.playbackContext().word_offset,capable?0:undefined,'Backward seeking must not retain the maximum reported word');
    timed.capture();assert.equal(audio.paused,true);timed.finishCapture();timed.ui.stop();
  }
  // Explicit Resume uses the provider word cursor, never a duration estimate.
  for(const aligned of [true,false,'invalid']){
    const storage=new Map(),options={capture:true,playback:true,progressive:true,incremental:true,wordTiming:true,followStorage:storage,wordPosition:(seconds,offset)=>aligned==='invalid'?offset+9000:aligned?offset+(seconds>=4?20:0):undefined};
    const resumed=boot(false,true,options);resumed.audio();const text='A retained canonical response. '.repeat(20);resumed.replyTexts.set('native:8',text);resumed.overrideSource(8,{text_characters:text.length});await resumed.ui.refresh();
    const card=resumed.nodes.get('#conversation-timeline').children.find(c=>c.dataset.sourceId==='native:8');await listenButton(card).handlers.click();
    const player=resumed.nodes.get('#conversation-audio');player.currentTime=5;player.duration=10;resumed.ui.stop();
    const checkpoint=JSON.parse(storage.get('interaction-speech-position:fixture'))[0];
    assert.equal(checkpoint.offset,aligned===true?20:0,'Use only an available bounded provider word-end position');
    const reloaded=boot(false,true,{...options,followStorage:storage});reloaded.audio();reloaded.replyTexts.set('native:8',text);reloaded.overrideSource(8,{text_characters:text.length});await reloaded.ui.refresh();
    const nextCard=reloaded.nodes.get('#conversation-timeline').children.find(c=>c.dataset.sourceId==='native:8');await listenButton(nextCard).handlers.click();
    assert.equal(reloaded.audioCalls[0].offset,checkpoint.offset,'Reload and explicit Resume retain the exact selected source boundary');
    reloaded.ui.stop();
  }
  {
    const storage=new Map(),seek=boot(false,true,{progressive:true,incremental:true,wordTiming:true,followStorage:storage,wordPosition:seconds=>seconds>=4?20:0});seek.audio();seek.replyTexts.set('native:8','A source with aligned words. '.repeat(10));await seek.ui.refresh();
    const card=seek.nodes.get('#conversation-timeline').children.find(c=>c.dataset.sourceId==='native:8');await listenButton(card).handlers.click();const player=seek.nodes.get('#conversation-audio');
    player.currentTime=5;seek.ui.pause();assert.equal(JSON.parse(storage.get('interaction-speech-position:fixture'))[0].offset,20);
    player.currentTime=1;seek.ui.stop();assert.equal(JSON.parse(storage.get('interaction-speech-position:fixture'))[0].offset,0,'A backward seek keeps the current word cursor rather than its old high-water mark');
  }
  const updatesFollow=boot(false,true);updatesFollow.audio();
  updatesFollow.overrideSource(8,{kind:'worker_progress',target:{chat_id:100,thread_id:77},label:'Alpha'});
  await updatesFollow.ui.refresh();updatesFollow.nodes.get('#conversation-voice-replies').handlers.click();
  const updateLane=updatesFollow.nodes.get('#conversation-timeline');let updateScrolls=0;
  updateLane.contains=card=>updateLane.children.includes(card);updateLane.getBoundingClientRect=()=>({top:100});updateLane.scrollTop=0;
  updateLane.scrollTo=()=>{updateScrolls++;};
  const updateCard=updateLane.children.find(card=>card.children[0]?.children[0]?.textContent==='Update from Alpha');assert(updateCard);
  updateCard.getBoundingClientRect=()=>({top:350});
  const updateListen=updateCard.children.find(child=>child.textContent==='Listen');assert(updateListen&&!updateListen.hidden,'Visible progress updates expose Listen');
  await updateListen.handlers.click();
  assert.equal(updatesFollow.audioCalls.at(-1).source,'native:8','Progress Listen selects the exact retained update');
  assert.equal(updateScrolls,1,'Follow targets the visible Update from card for the exact spoken source');
  const updateAttempts=updatesFollow.audioCalls.length;await updateListen.handlers.click();
  assert.equal(updatesFollow.audioCalls.length,updateAttempts,'Skip cancels this update without repeating synthesis');assert.equal(updateListen.textContent,'Resume audio');updatesFollow.ui.stop();
  const readonlyUpdate=boot(true,true);readonlyUpdate.overrideSource(8,{kind:'worker_progress',target:{chat_id:100,thread_id:77},label:'Alpha'});await readonlyUpdate.ui.refresh();
  const readonlyProgress=readonlyUpdate.nodes.get('#conversation-timeline').children.find(card=>card.dataset.sourceId==='native:8');
  const readonlyListen=readonlyProgress.children.find(child=>child.textContent==='Listen');assert(readonlyListen.hidden);await readonlyListen.handlers.click();assert.equal(readonlyUpdate.audioCalls.length,0);

  {
  const rememberedOff=new Map([['interaction-follow-audio','false']]);
  const restoredFollow=boot(false,true,{followStorage:rememberedOff});
  assert.equal(restoredFollow.nodes.get('#conversation-follow')["aria-pressed"],"false",'The toggle restores the existing disabled preference');
  restoredFollow.nodes.get('#conversation-follow').handlers.click();
  assert.equal(rememberedOff.get('interaction-follow-audio'),'true','The button persists its enabled preference');
  assert.equal(restoredFollow.nodes.get('#conversation-follow')["aria-pressed"],"true");
  const followIcon=restoredFollow.nodes.get('#conversation-follow');let helpPrevented=false;
  followIcon.handlers.contextmenu({preventDefault(){helpPrevented=true;}});
  assert(helpPrevented);assert.match(restoredFollow.nodes.get('#conversation-audio-hint').textContent,/^Follow:/);
  assert.equal(followIcon["aria-expanded"],"true");
  followIcon.handlers.click();
  assert.equal(followIcon["aria-pressed"],"true",'The click following long press cannot toggle Follow');
  assert.equal(rememberedOff.get('interaction-follow-audio'),'true','Help preserves the saved Follow preference');
  assert.equal(restoredFollow.audioCalls.length,0,'Follow help never synthesizes or plays audio');restoredFollow.ui.stop();
  const followPreference=new Map(),tracked=boot(false,true,{clock:true,followStorage:followPreference});tracked.audio(true);
  const longText='🙂'.repeat(3200);
  tracked.replyTexts.set('native:8',longText);
  tracked.overrideSource(8,{preview:longText.slice(0,40),text_characters:3200});
  await tracked.ui.refresh();tracked.nodes.get('#conversation-voice-replies').handlers.click();
  const trackLane=tracked.nodes.get('#conversation-timeline'),trackPlayer=tracked.nodes.get('#conversation-audio');
  const trackCard=trackLane.children.find(card=>card.dataset.sourceId==='native:8');
  const trackBody=trackCard.children.find(child=>child.className==='reply-text');
  trackBody.firstChild={};
  trackLane.contains=card=>trackLane.children.includes(card);trackLane.scrollTop=0;
  trackLane.getBoundingClientRect=()=>({top:100,bottom:300,height:200,right:390});
  trackCard.getBoundingClientRect=()=>({top:300-trackLane.scrollTop});
  const trackingScrolls=[],ranges=[];
  trackLane.scrollTo=value=>{trackingScrolls.push(value);trackLane.scrollTop=value.top;};
  tracked.rangeGeometry(()=>{
    let offset;
    return {setStart(_node,value){offset=value;},setEnd(){},getBoundingClientRect(){
      ranges.push(offset);const top=400+Math.floor(offset/100)*20-trackLane.scrollTop;
      return {top,bottom:top+20,height:20};
    }};
  });
  await listenButton(trackCard).handlers.click();
  trackPlayer.duration=100;trackPlayer.currentTime=80;trackPlayer.handlers.timeupdate();
  await until(()=>ranges.length>0);
  assert.equal(tracked.partReads.filter(value=>value.source==='native:8').length,1,'Follow reuses the segment already validated for playback');
  assert.equal(ranges.at(-1),Math.floor(1599*.8)*2,'Canonical Unicode offsets become actual DOM UTF-16 offsets');
  assert(trackingScrolls.at(-1).top>200,'Long spoken segments advance the reading window beyond the answer beginning');
  const stablePosition=trackingScrolls.length;trackPlayer.duration=Infinity;trackPlayer.handlers.timeupdate();
  assert.equal(trackingScrolls.length,stablePosition,'Unknown duration never invents progress or resets the reader');trackPlayer.duration=100;
  const readCount=tracked.partReads.length;
  trackPlayer.handlers.timeupdate();assert.equal(tracked.partReads.length,readCount,'Media ticks reuse loaded immutable text');
  tracked.ui.pause();const pausedScrolls=trackingScrolls.length;trackPlayer.currentTime=90;trackPlayer.handlers.timeupdate();
  assert.equal(trackingScrolls.length,pausedScrolls,'Pause stops following as well as audio');
  await trackPlayer.beforeNodes[0].handlers.click();
  assert(trackingScrolls.slice(pausedScrolls).every(value=>value.top!==200),'Resume does not jump back to the answer beginning');
  const beforeHidden=trackingScrolls.length;tracked.hide();trackPlayer.currentTime=95;trackPlayer.handlers.timeupdate();
  assert.equal(trackingScrolls.length,beforeHidden,'Background playback does not move a hidden conversation');
  tracked.show();await until(()=>!tracked.nodes.get('#conversation-refresh').disabled);
  trackPlayer.ended=true;const trackEnded=trackPlayer.handlers.ended();tracked.clock.fire(180);await trackEnded;
  assert.equal(tracked.audioCalls.at(-1).offset,1600,'Multipart continuation retains its exact canonical offset');
  assert(trackingScrolls.slice(1).every(value=>value.top!==200),'Later chunks never restart following at the answer beginning');
  trackPlayer.duration=100;trackPlayer.currentTime=80;
  tracked.reducedMotion(true);trackPlayer.handlers.timeupdate();
  await until(()=>ranges.at(-1)>3200);
  assert.equal(trackingScrolls.at(-1).behavior,'instant','Reduced motion never introduces animated following');
  const preferenceBefore=followPreference.get('interaction-follow-audio');
  trackLane.handlers.wheel();assert.equal(followPreference.get('interaction-follow-audio'),preferenceBefore,'Manual reading does not overwrite the explicit Follow preference');assert.equal(tracked.nodes.get('#conversation-follow')["aria-pressed"],"true",'A gesture never switches Follow off');
  const manualScrolls=trackingScrolls.length;trackPlayer.currentTime=95;trackPlayer.handlers.timeupdate();
  assert.equal(trackingScrolls.length,manualScrolls,'Following waits while the person scrolls');
  tracked.clock.fire(180);assert(trackingScrolls.length>manualScrolls,'Following returns to spoken progress after scrolling settles');
  trackLane.handlers.pointerdown({pointerId:7});const heldScrolls=trackingScrolls.length;trackPlayer.currentTime=99;trackPlayer.handlers.timeupdate();
  assert.equal(trackingScrolls.length,heldScrolls,'A held finger owns the viewport');
  tracked.event('pointerup',{pointerId:7});assert(trackingScrolls.length>heldScrolls,'Releasing the finger resumes Follow');
  tracked.nodes.get('#conversation-follow').handlers.click();
  const explicitOff=trackingScrolls.length;trackLane.handlers.pointerdown({pointerId:8});tracked.event('pointercancel',{pointerId:8});trackPlayer.handlers.timeupdate();
  assert.equal(trackingScrolls.length,explicitOff,'Explicitly disabled Follow stays disabled after a gesture');
  tracked.nodes.get('#conversation-follow').handlers.click();
  const beforeRevision=trackingScrolls.length;
  tracked.overrideSource(8,{revision:'new-revision',text_sha256:'new-content'});await tracked.ui.refresh();
  trackPlayer.handlers.timeupdate();assert.equal(trackingScrolls.length,beforeRevision,'A changed source cannot keep driving Follow');tracked.ui.stop();
  }

  const telegramChat=boot(false,true);
  telegramChat.telegramOriginals.set('telegram:42',{id:'telegram:42',preview:'A human Telegram message',phase:'completed',portable_phase:'steering',sequence:42,capture_order:500,received_at:'2024-01-01T00:00:05.500Z',origin_kind:'telegram',read_only:true});
  await telegramChat.ui.refresh();
  const telegramLane=telegramChat.nodes.get('#conversation-timeline'),telegramBubble=telegramLane.children.find(card=>card.dataset.timelineKey==='input:telegram:42');
  assert(telegramBubble,'Standalone chat includes Telegram input without opening diagnostics');
  assert.equal(telegramBubble.children[0].textContent,'You');
  assert.equal(telegramBubble.dataset.timelineTime,String(Date.parse('2024-01-01T00:00:05.500Z')));
  assert.match(telegramBubble.children[2].textContent,/Waiting for the session to pick up this message/);
  telegramChat.telegramOriginals.get('telegram:42').portable_phase='accepted';
  const telegramCount=telegramLane.children.length;await telegramChat.ui.refresh();assert.equal(telegramLane.children.length,telegramCount,'Refresh does not duplicate Telegram originals');
  assert.match(telegramBubble.children[2].textContent,/Received by the session/);
  Object.assign(telegramChat.telegramOriginals.get('telegram:42'),{portable_phase:'uncertain',native_tool_declined:true});
  await telegramChat.ui.refresh();
  assert.equal(telegramLane.children.length,telegramCount);
  assert.match(telegramBubble.children[2].textContent,/session ended without a reply/);
  Object.assign(telegramChat.telegramOriginals.get('telegram:42'),{
    portable_phase:'rejected',native_tool_declined:false,subscription_limit:{window:null,resets_at:null},
  });
  await telegramChat.ui.refresh();
  assert.equal(telegramLane.children.length,telegramCount);
  assert.equal(telegramBubble.children[2].textContent,'Claude Code reached a limit. Your message is saved.');
  // Without a route it says a hold or a doubt, and otherwise nothing. What an
  // earlier read said does not stay.
  const {portable_phase:_,subscription_limit:_limit,...unrouted}=telegramChat.telegramOriginals.get('telegram:42');
  for(const [phase,said] of [['undetermined','Saved · delivery unconfirmed'],['journaled',''],['processing',''],['stop_held','Saved · not sent, this conversation was stopped'],
    ['rollout_held','Saved · waiting to send'],['handled',''],['closed_by_move','Saved · closed without being processed'],['journaled',''],['undetermined','Saved · delivery unconfirmed']]){
    telegramChat.telegramOriginals.set('telegram:42',JSON.parse(JSON.stringify({...unrouted,phase,portable_phase:null})));
    await telegramChat.ui.refresh();
    assert.equal(telegramBubble.children[2].textContent,said,phase);
  }
  // A route tells more than the row.
  telegramChat.telegramOriginals.set('telegram:42',{...unrouted,phase:'undetermined',portable_phase:'accepted'});
  await telegramChat.ui.refresh();assert.equal(telegramBubble.children[2].textContent,'Received by the session');
  assert(telegramChat.requests.filter(r=>r.telegram).every(r=>r.body===undefined),'Cross-surface observation never resubmits an original');telegramChat.ui.stop();
  // A message written here that Claude did not take, with Telegram out of it:
  // its own card says what to do, also when its turn never began.
  const untaken=boot(false,true,{telegramDenied:true,capture:true});await untaken.ui.refresh();
  const untakenLane=untaken.nodes.get('#conversation-timeline');
  const untakenStatus=(id,phase,subscription_limit=null)=>{
    untaken.capturedInput({id,preview:'Work',phase,subscription_limit,target:'claude',local_turn:null,routing:null,retired:false,received_at:'2024-01-01T00:00:06Z'});
    return untakenLane.children.find(card=>card.dataset.timelineKey==='input:'+id).children[2].textContent;
  };
  for(const phase of ['retained_unsent','claude_rejected']){
    assert.match(untakenStatus('untaken-'+phase,phase),/Your message is saved, but it is not sent by itself\. Send it again\./);
  }
  const untakenLimit=untakenStatus('untaken-limit','claude_rejected',{window:null,resets_at:null});
  assert.match(untakenLimit,/reached a limit\. Your message is saved, but it may not be sent by itself\. Check for a reply here before sending it again\./);
  assert.doesNotMatch(untakenStatus('untaken-limit','claude_replied'),/before sending it again|Send it again/);
  assert(untaken.requests.every(r=>r.body===undefined),'Showing it sends nothing');untaken.ui.stop();

  // What the new core has of this conversation comes from the stream: what was
  // said in Telegram, on both sides.
  {
    const options={workspace:{refresh(){},reset(){},syncAudio(){},pinState(){},capture(){}}},general=boot(false,true,options);
    const at=second=>`2024-01-01T00:01:0${second}.000Z`,lane=general.nodes.get('#conversation-timeline');
    general.telegramOriginals.set('telegram:50',{id:'telegram:50',preview:'With its card',phase:'journaled',portable_phase:null,sequence:50,capture_order:600,received_at:at(2),origin_kind:'telegram',read_only:true});
    await general.ui.refresh();
    const drawn=()=>lane.children.filter(box=>/^(stream:|input:telegram:)/.test(box.dataset.timelineKey)).map(box=>
      [box.dataset.event??box.dataset.timelineKey,box.children[1].className==='reply-text'?box.children[1].textContent:null,box.dataset.receipt,box.children.find(child=>child.className==='reply-status').textContent]);
    const older={id:'stream:1',role:'user',input_id:'telegram:49',text:'Without its card',timestamp:at(1),receipt:'done'},
      asked={id:'stream:2',role:'user',input_id:'telegram:50',text:'With its card',timestamp:at(2),receipt:'working',client:'Telegram'},
      answer={id:'stream:3',role:'assistant',text:'Answered in Telegram',timestamp:at(3)},long={id:'stream:4',role:'assistant',text:'Long',timestamp:at(4),cut:true};
    options.workspace.hooks.onEntry([older,asked,answer,long]);
    assert.deepEqual(drawn().map(([key,,receipt,status])=>[key,receipt,status]),[['stream:1','done',''],['input:telegram:50','working',''],['stream:3',undefined,''],['stream:4',undefined,'']]);
    const shown=key=>lane.children.find(box=>(box.dataset.event??box.dataset.timelineKey)===key);
    const hour=key=>shown(key).children.find(child=>child.className==='message-time').textContent;
    assert(hour('input:telegram:50').startsWith('Telegram · ')&&!hour('stream:1').includes(' · '),'Where it was written is said beside its hour, if it is known');
    await general.ui.refresh();assert(hour('input:telegram:50').startsWith('Telegram · '));
    assert.deepEqual(['stream:1','stream:3'].map(key=>[shown(key).children[0].textContent,shown(key).children[1].textContent]),[['You','Without its card'],['Conversation','Answered in Telegram']]);
    assert(shown('stream:4').children.some(child=>child.textContent==='This answer is cut here.'));
    // A peer's message, from Matrix, is not the person's.
    options.workspace.hooks.onEntry([older,asked,answer,long,{id:'stream:5',role:'user',from:'A peer · kkkkkkkk',text:'The tide is at nine.',timestamp:at(4)}]);
    assert.deepEqual([shown('stream:5').children[0].textContent,shown('stream:5').className,shown('stream:1').className],['A peer · kkkkkkkk','reply','reply human-message']);
    // Its own answer settles it, and a doubt of the new core is told on the card.
    options.workspace.hooks.onEntry([older,{...asked,receipt:'done'},answer,long]);
    assert.equal(shown('input:telegram:50').dataset.receipt,'done');assert.equal(lane.children.filter(box=>box.dataset.event==='stream:3').length,1);
    options.workspace.hooks.onEntry([older,{...asked,receipt:undefined,portable_phase:'uncertain'},answer]);
    assert.deepEqual(drawn().find(row=>row[0]==='input:telegram:50').slice(2),[undefined,'Saved · delivery unconfirmed']);
    assert.equal(shown('stream:4'),undefined,'What leaves the window goes');
    // Its card arrives later: the message is there once.
    general.telegramOriginals.set('telegram:49',{id:'telegram:49',preview:'Without its card',phase:'journaled',portable_phase:null,sequence:49,capture_order:599,received_at:at(1),origin_kind:'telegram',read_only:true});
    await general.ui.refresh();
    assert.deepEqual(drawn().map(row=>row[0]),['input:telegram:49','input:telegram:50','stream:3']);
    assert.equal(shown('input:telegram:49').dataset.receipt,'done');
    // Sixty are drawn, and one further back still settles the card it has.
    const many=Array.from({length:70},(_,n)=>({id:`stream:${100+n}`,role:'assistant',text:`Said ${n}`,timestamp:at(5)}));
    options.workspace.hooks.onEntry([{...older,receipt:'failed'},...many]);
    assert.equal(shown('input:telegram:49').dataset.receipt,'failed');
    assert.deepEqual([drawn().filter(row=>row[0].startsWith('stream:')).length,!!shown('stream:109'),!!shown('stream:110')],[60,false,true]);
    const note=()=>lane.children.find(box=>box.textContent==='Older messages are not shown here.');
    assert.equal(lane.children[lane.children.indexOf(note())+1],shown('stream:110'),'What is not drawn is told where it would be');
    options.workspace.hooks.onEntry(many.slice(0,60));assert.equal(note(),undefined);
    // Of the same instant, in the order of the stream.
    options.workspace.hooks.onEntry([9,10,11].map(n=>({id:`stream:${n}`,role:'assistant',text:`Said ${n}`,timestamp:at(5)})));
    assert.deepEqual(drawn().filter(row=>row[0].startsWith('stream:')).map(row=>row[0]),['stream:9','stream:10','stream:11']);
    // What was said of a card goes with what said it: out of the window, or without the grant.
    for(const after of [many,[]])for(const state of [{receipt:'working'},{receipt:'failed'},{portable_phase:'uncertain'}]){
      const card=()=>[shown('input:telegram:50').dataset.receipt,shown('input:telegram:50').children.find(child=>child.className==='reply-status').textContent];
      options.workspace.hooks.onEntry([{...asked,receipt:undefined,...state}]);assert.notDeepEqual(card(),[undefined,'']);
      options.workspace.hooks.onEntry(after);assert.deepEqual(card(),[undefined,'']);
    }
    // One that arrives both ways is shown once, whichever comes first.
    const known=lane.children.findLast(box=>/^native:/.test(box.dataset.sourceId)).dataset.sourceId,reply=()=>lane.children.filter(box=>box.dataset.sourceId===known),both={id:'stream:300',role:'assistant',text:'Both ways',timestamp:at(6),native_item:'newcore:1:1:d-1'};
    assert.equal(reply().length,1);options.workspace.hooks.onEntry([both]);assert(shown('stream:300'));
    general.overrideSource(Number(known.slice(7)),{native_item:'newcore:1:1:d-1'});await general.ui.refresh();
    assert.equal(shown('stream:300'),undefined);assert.equal(reply().length,1);
    options.workspace.hooks.onEntry([both,answer]);assert.equal(shown('stream:300'),undefined);assert(shown('stream:3'));
    options.workspace.hooks.onEntry([]);assert.deepEqual(drawn().map(row=>row[0]),['input:telegram:49','input:telegram:50']);
    general.ui.stop();
  }
  {
    // What the new core wrote in the general conversation: its files are opened,
    // a cut answer is read whole, and what was said is heard from its own event.
    const body='Actual fixture file',sha=require('node:crypto').createHash('sha256').update(body).digest('hex'),whole='L'.repeat(4000)+' and its end';
    const options={streamFiles:true,wholeText:whole,workspace:{refresh(){},reset(){},syncAudio(){},pinState(){},capture(){},syncListen(){},audioScope(){}}},g=boot(false,true,options);
    g.audio(true);await g.ui.refresh();
    const at=second=>`2024-01-01T00:02:0${second}.000Z`,lane=g.nodes.get('#conversation-timeline');
    const file={name:'plan.txt',media_type:'text/plain',bytes:body.length,sha256:sha},huge={...file,name:'huge.bin',bytes:50_000_001,sha256:'b'.repeat(64)};
    const items=[{id:'stream:5',seq:5,role:'user',text:'',timestamp:at(1),files:[file]},
      {id:'stream:6',seq:6,role:'assistant',text:whole.slice(0,4000),timestamp:at(2),cut:true,spoken:true},
      {id:'stream:7',seq:7,role:'assistant',text:'',timestamp:at(3),files:[file,huge]},{id:'stream:8',seq:8,role:'assistant',text:'A notice',timestamp:at(4)}];
    options.workspace.hooks.onEntry(items);
    const shown=id=>lane.children.find(box=>box.dataset.event===id),deep=(box,test)=>{const found=[];const visit=node=>{if(test(node))found.push(node);(node.children||[]).forEach(visit);};visit(box);return found;};
    const rowsOf=id=>deep(shown(id),node=>node.className==='artifact-file').map(row=>[row.children[0].textContent,row.children[0].disabled,row.children[1].textContent]);
    assert.deepEqual(rowsOf('stream:5'),[['↓ plan.txt',false,'1 KB']]);
    assert.deepEqual(rowsOf('stream:7'),[['↓ plan.txt',false,'1 KB'],['↓ huge.bin',true,'Too large to open here']]);
    const press=id=>deep(shown(id),node=>node.className==='artifact-file')[0].children[0].handlers.click();
    await press('stream:7');
    assert.deepEqual([g.fileReads,rowsOf('stream:7')[0][2],rowsOf('stream:5')[0][2]],[[`api/gateway/v1/stream/7/files/${sha}`],'Download ready','1 KB']);
    for(const [status,says] of [[410,'This file is no longer kept.'],[503,'The file could not be read now. Try again.']]){
      options.fileStatus=status;await press('stream:5');assert.equal(rowsOf('stream:5')[0][2],says);
    }
    options.fileStatus=undefined;
    const button=(id,text)=>deep(shown(id),node=>node.textContent===text&&!node.children?.length)[0];
    assert.deepEqual(['stream:5','stream:7','stream:8'].map(id=>[!!button(id,'Listen'),!!button(id,'Copy')]),[[false,false],[false,false],[false,true]]);
    options.wholeStatus=410;await button('stream:6','Continue reading').handlers.click();
    assert(button('stream:6','This answer is cut here. The rest cannot be read here yet.'));
    options.wholeStatus=undefined;await button('stream:6','Copy').handlers.click();assert.equal(g.copied.at(-1),whole,'What is copied is whole');
    g.replyTexts.set('stream:6',whole);await button('stream:6','Listen').handlers.click();
    for(let n=0;n<200&&!g.audioCalls.length;n++)await new Promise(setImmediate);
    assert.deepEqual([g.audioCalls[0].source,g.audioCalls[0].revision],['stream:6',require('node:crypto').createHash('sha256').update(whole).digest('hex')]);
    await button('stream:6','Continue reading').handlers.click();assert.equal(shown('stream:6').children[1].textContent,whole);
    // One that has its own card is opened there, once.
    const own=lane.children.findLast(box=>/^native:/.test(box.dataset.sourceId)),both={...items[2],id:'stream:9',seq:9,native_item:'newcore:1:1:d-9'};
    g.overrideSource(Number(own.dataset.sourceId.slice(7)),{native_item:'newcore:1:1:d-9'});await g.ui.refresh();
    for(let n=0;n<2;n++)options.workspace.hooks.onEntry([...items,both]);
    assert.equal(shown('stream:9'),undefined);
    const inCard=()=>deep(own,node=>node.className==='artifact-file');
    assert.equal(inCard().length,2);await inCard()[0].children[0].handlers.click();
    assert.deepEqual([g.fileReads.at(-1),inCard()[0].children[1].textContent],[`api/gateway/v1/stream/9/files/${sha}`,'Download ready']);
    // Without the permission they are named, and cannot be opened.
    options.streamFiles=false;await g.ui.refresh();
    assert.deepEqual(rowsOf('stream:5'),[['↓ plan.txt',true,'Files cannot be opened on this device']]);
    options.workspace.hooks.onEntry([]);assert.equal(shown('stream:6'),undefined);
    g.ui.stop();
    // A read of the conversation that was here says nothing to the one that is here now.
    const refusal=status=>Object.assign(Error('Synthetic'),{status});
    for(const text of ['Continue reading','Listen'])for(const end of [one=>one.reject(refusal(403)),one=>one.reject(refusal(401)),one=>one.resolve(),null]){
      options.binding='fixture';options.wholeHeld=[];const h=boot(false,true,options),timeline=h.nodes.get('#conversation-timeline'),there=id=>timeline.children.find(box=>box.dataset.event===id);
      h.audio(true);h.replyTexts.set('stream:6',whole);await h.ui.refresh();options.workspace.hooks.onEntry(items);
      const pressed=deep(there('stream:6'),node=>node.textContent===text&&!node.children?.length)[0].handlers.click();
      for(let n=0;n<20;n++)await new Promise(setImmediate);assert.equal(options.wholeHeld.length,1);
      if(!end){ // The same conversation: the refusal stands.
        options.wholeHeld[0].reject(refusal(401));await pressed;assert.equal(there('stream:8'),undefined);h.ui.stop();continue;
      }
      options.binding='another';await h.ui.refresh();options.workspace.hooks.onEntry([items[3]]);assert(there('stream:8'));
      end(options.wholeHeld[0]);await pressed;for(let n=0;n<50;n++)await new Promise(setImmediate);
      assert(there('stream:8'),'What is shown now stays');assert.equal(h.audioCalls.length,0,'And nothing of before is heard');
      h.ui.stop();
    }
    options.binding=options.wholeHeld=undefined;options.streamFiles=true;
    // The same of every other read that can close the view: what a view began
    // says nothing to a later one, also of the same conversation (A, B, A).
    const wait=async()=>{for(let n=0;n<40;n++)await new Promise(setImmediate);};
    const away=async h=>{options.binding='another';await h.ui.refresh();options.binding='fixture';await h.ui.refresh();};
    const signed=async h=>{h.ui.unauthenticated();h.ui.authenticated();};
    const many=Array.from({length:60},(_,n)=>({id:`stream:${100+n}`,seq:100+n,role:'assistant',text:`Later ${n}`,timestamp:at(5)}));
    const plan=h=>deep(h.nodes.get('#conversation-timeline').children.find(box=>box.dataset.event==='stream:7'),node=>node.className==='artifact-file')[0].children[0].handlers.click();
    const asked={id:'11111111-1111-4111-8111-111111111111',binding:'fixture',text:'Complete original',longTrace:true,sequence:1,phase:'accepted',visual:{width:1,height:1}};
    const card=h=>h.nodes.get('#conversation-inputs').children[0];
    const reads=[
      ['a file',/^api\/gateway\/v1\/stream\/7\/files/,plan,[away,signed]],
      ['a file whose message left the page',/^api\/gateway\/v1\/stream\/7\/files/,plan,[async()=>options.workspace.hooks.onEntry([...items,...many])]],
      ['the voice history',/^interaction\/foreground/,async h=>{void h.ui.refresh();},[away,signed]],
      ['Telegram',/^interaction\/telegram-inputs/,async h=>{void h.ui.refresh();},[signed]],
      ['the round',/^interaction\?/,async h=>{void h.ui.refresh();},[signed]],
      ['a selected image',/^api\/interaction\/inputs\/.*\/image/,h=>card(h).children[4].handlers.click(),[away,signed],false],
      ['a saved text',/\/trace\/original\?/,async h=>{const path=card(h).children[6];path.open=true;await path.children[3].handlers.click();
        void path.children[2].children[0].children[2].handlers.click();},[away,signed],false]];
    for(const [name,match,press,leaves,standalone=true] of reads)for(const leave of [...leaves,null]){
      options.binding='fixture';options.hold=undefined;const h=boot(false,standalone,options);
      if(!standalone)h.originals.set(asked.id,{...asked});
      await h.ui.refresh();if(standalone)options.workspace.hooks.onEntry(items);
      const lane=h.nodes.get(standalone?'#conversation-timeline':'#conversation-answers');
      const hold=options.hold={match,calls:[]};void press(h);await wait();assert.equal(hold.calls.length,1,name);
      options.hold=undefined;const [old]=hold.calls;
      if(leave){await leave(h);await wait();}
      if(standalone&&!name.includes('left'))options.workspace.hooks.onEntry(items);else if(leave===signed)await h.ui.refresh();
      const before=lane.children.length;assert(before>0,name);
      if(match.source.startsWith('^api'))old.resolve(new Response('{}',{status:401}));else old.reject(refusal(401));
      await wait();
      if(leave)assert.equal(lane.children.length,before,`${name}: what is shown now stays`);
      else assert.equal(lane.children.length,0,`${name}: in its own view the refusal stands`);
      h.ui.stop();
    }
    // Scrolled away, a download still ends; and one of another view leaves nothing pending.
    {
      options.binding='fixture';const h=boot(false,true,options),status=()=>deep(h.nodes.get('#conversation-timeline').children.find(box=>box.dataset.event==='stream:7'),node=>node.className==='artifact-file')[0].children.map(node=>node.textContent);
      await h.ui.refresh();options.workspace.hooks.onEntry(items);
      let hold=options.hold={match:/files/,calls:[]};const first=plan(h);await wait();options.workspace.hooks.onEntry([...items,...many]);
      hold.calls[0].resolve(new Response(body));await first;options.workspace.hooks.onEntry(items);assert.equal(status()[1],'Download ready');
      hold=options.hold={match:/files/,calls:[]};void plan(h);await wait();options.hold=undefined;await away(h);options.workspace.hooks.onEntry(items);
      assert.equal(status()[1],'1 KB');await plan(h);assert.equal(status()[1],'Download ready','It can be asked again at once');
      hold.calls[0].resolve(new Response('{}',{status:401}));await wait();assert.equal(status()[1],'Download ready');h.ui.stop();
    }
    options.binding=undefined;
  }
  const telegramDenied=boot(false,true,{telegramDenied:true});
  await telegramDenied.ui.refresh();
  const retainedReplies=telegramDenied.nodes.get('#conversation-timeline').children.length;
  assert(retainedReplies>0,'Denied optional Telegram observation preserves visible replies');
  telegramDenied.nodes.get('#conversation-message').value='Unsent draft';
  await telegramDenied.ui.refresh();
  assert.equal(telegramDenied.nodes.get('#conversation-message').value,'Unsent draft');
  assert.equal(telegramDenied.nodes.get('#conversation-timeline').children.length,retainedReplies);
  telegramDenied.ui.stop();

  const copyFixture=boot(false,true,{capture:true});await copyFixture.ui.refresh();
  const copyLane=copyFixture.nodes.get('#conversation-timeline');
  const copyCard=copyLane.children.find(c=>c.dataset.sourceId==='native:8');
  const copyAction=box=>{const visit=n=>n.className==='message-copy'?n:(n.children||[]).map(visit).find(Boolean);return visit(box);};
  const fullCopy='🙂 **Whole message**\n'+('A paragraph with code `git status`.\n'.repeat(110));
  copyFixture.replyTexts.set('native:8',fullCopy);copyFixture.overrideSource(8,{preview:'🙂 Preview',text_characters:Array.from(fullCopy).length});await copyFixture.ui.refresh();
  await copyAction(copyCard).handlers.click();assert.equal(copyFixture.copied.at(-1),fullCopy,'Copy resolves all exact Unicode pages, preserving source text rather than its preview');
  assert.equal(copyAction(copyCard).textContent,'Copied');assert(copyFixture.partReads.filter(v=>v.source==='native:8').length>1);
  copyFixture.capturedInput({id:'11111111-1111-4111-8111-111111111111',text:'My full message 🙂',phase:'accepted'});
  const ownCopy=copyLane.children.find(c=>c.dataset.timelineKey==='input:11111111-1111-4111-8111-111111111111');await copyAction(ownCopy).handlers.click();assert.equal(copyFixture.copied.at(-1),'My full message 🙂');
  copyFixture.overrideSource(9,{kind:'worker_progress',target:{chat_id:100,thread_id:7},preview:'Update preview',text_characters:30});copyFixture.addReplies(1);copyFixture.replyTexts.set('native:9','The complete update, not preview');await copyFixture.ui.refresh();
  const copiedUpdate=copyLane.children.find(c=>c.dataset.sourceId==='native:9');await copyAction(copiedUpdate).handlers.click();assert.equal(copyFixture.copied.at(-1),'The complete update, not preview');
  const historicalId='22222222-2222-4222-8222-222222222222';copyFixture.originals.set(historicalId,{id:historicalId,text:'Historical complete input 🙂',phase:'accepted'});copyFixture.capturedInput({id:historicalId,preview:'Historical preview',phase:'accepted'});
  const historicalCard=copyLane.children.find(c=>c.dataset.timelineKey==='input:'+historicalId);await copyAction(historicalCard).handlers.click();assert.equal(copyFixture.copied.at(-1),'Historical complete input 🙂','History preview resolves the original text endpoint');
  copyFixture.nativeRequest();await copyFixture.ui.refresh();const questionCopy=copyFixture.nodes.get('#conversation-request-cards').children[0];await copyAction(questionCopy).handlers.click();assert.equal(copyFixture.copied.at(-1),'Choose scope');assert.equal(copyFixture.nativePosts.length,0,'Copying a question cannot answer or approve it');
  const copiedBeforeChange=copyFixture.copied.length,heldCopy=copyFixture.holdReplyText('native:8'),copying=copyAction(copyCard).handlers.click();await heldCopy.entered;copyFixture.overrideSource(8,{revision:'new-copy-revision'});await copyFixture.ui.refresh();heldCopy.release();await copying;assert.equal(copyFixture.copied.length,copiedBeforeChange,'Revision change during paging cannot copy a partial or mixed message');assert.equal(copyAction(copyCard).textContent,'Copy failed');
  const copyTask={id:'copy-task',binding:'fixture',revision:'task-copy-rev',label:'Conversation',title:'A human action',body:'Complete human action body',preview:'Action preview',state:'pending',can_dismiss:true};copyFixture.humanTasks.set(copyTask.id,copyTask);await copyFixture.ui.refresh();await copyAction(copyFixture.nodes.get('#conversation-task-cards').children[0]).handlers.click();assert.equal(copyFixture.copied.at(-1),copyTask.body);assert.equal(copyFixture.taskPosts.length,0,'Copy cannot dismiss, reply to or complete a human action');
  assert.equal(copyFixture.audioCalls.length,0,'Copy never synthesizes speech');assert.equal(copyFixture.recoveryPosts.length,0,'Copy never resends input');copyFixture.ui.stop();
  const richCopy=boot(false,true,{copyRich:true});await richCopy.ui.refresh();await copyAction(richCopy.nodes.get('#conversation-timeline').children.find(c=>c.dataset.sourceId==='native:8')).handlers.click();assert.equal(richCopy.copied[0],'Selected reply','ClipboardItem accepts a promised full-text Blob');richCopy.ui.stop();
  const deniedCopy=boot(false,true,{copyDenied:true});await deniedCopy.ui.refresh();const deniedCard=deniedCopy.nodes.get('#conversation-timeline').children.find(c=>c.dataset.sourceId==='native:8');await copyAction(deniedCard).handlers.click();assert.equal(copyAction(deniedCard).textContent,'Copy failed');assert.equal(deniedCopy.copied.length,0);deniedCopy.ui.stop();

  const noPlayer=boot(false,false,{clock:true});noPlayer.audio();await noPlayer.ui.refresh();
  noPlayer.nodes.get('#conversation-voice-replies').handlers.click();noPlayer.failAudio();noPlayer.addReplies(2);await noPlayer.ui.refresh();
  await until(()=>noPlayer.clock.pending().includes(450));
  assert.equal(noPlayer.nodes.get('#conversation-player').hidden,false,'Audio controls remain visible after failure');
  noPlayer.ui.pause();noPlayer.clock.fire(450);await noPlayer.ui.refresh();
  assert.equal(noPlayer.audioCalls.length,1,'Pause cancels an interreply gap even without an active audio element');noPlayer.ui.stop();

  const reconnectVoice=boot(false,false,{clock:true});reconnectVoice.audio();await reconnectVoice.ui.refresh();
  reconnectVoice.nodes.get('#conversation-voice-replies').handlers.click();reconnectVoice.addReplies(2);await reconnectVoice.ui.refresh();
  const rp=reconnectVoice.nodes.get('#conversation-audio');await until(()=>reconnectVoice.audioCalls.length===1&&!rp.paused);
  rp.ended=true;await rp.handlers.ended();reconnectVoice.event('offline');reconnectVoice.clock.fire(450);
  reconnectVoice.addReplies(2);reconnectVoice.event('online');
  await until(()=>!reconnectVoice.nodes.get('#conversation-refresh').disabled);await reconnectVoice.ui.refresh();
  assert.equal(reconnectVoice.audioCalls.length,1,'Reconnect must not resume old queued audio or arrivals during suspension');
  assert.equal(reconnectVoice.nodes.get('#conversation-voice-replies').dataset.voiceState,'on');
  assert.equal(reconnectVoice.nodes.get('#conversation-voice-replies')['aria-pressed'],'true');
  assert.equal(reconnectVoice.nodes.get('#conversation-voice-replies')['aria-label'],'Stop audio and disable spoken replies');
  reconnectVoice.nodes.get('#conversation-voice-replies').handlers.click();reconnectVoice.nodes.get('#conversation-voice-replies').handlers.click();
  await reconnectVoice.ui.refresh();assert.equal(reconnectVoice.audioCalls.length,1,'Explicit resume starts from the loaded current conversation, not old audio');
  reconnectVoice.addReplies(1);await reconnectVoice.ui.refresh();await until(()=>reconnectVoice.audioCalls.length===2&&!rp.paused);
  assert.equal(reconnectVoice.audioCalls[1].source,'native:13');reconnectVoice.ui.stop();

  const changedGap=boot(false,false,{clock:true});changedGap.audio(true);await changedGap.ui.refresh();
  changedGap.nodes.get('#conversation-voice-replies').handlers.click();changedGap.addReplies(1);await changedGap.ui.refresh();
  const cp=changedGap.nodes.get('#conversation-audio');await until(()=>changedGap.audioCalls.length===1&&!cp.paused);
  cp.ended=true;const changing=cp.handlers.ended();changedGap.overrideSource(9,{revision:'replaced-source'});await changedGap.ui.refresh();
  await changing;changedGap.clock.fire(180);assert.equal(changedGap.audioCalls.length,1,'A changed source cancels its owned continuation gap');changedGap.ui.stop();

  const expiredQuestion=boot(false,false,{clock:true});expiredQuestion.audio();await expiredQuestion.ui.refresh();
  expiredQuestion.nodes.get('#conversation-voice-replies').handlers.click();expiredQuestion.addReplies(1);await expiredQuestion.ui.refresh();
  const eqp=expiredQuestion.nodes.get('#conversation-audio');await until(()=>expiredQuestion.audioCalls.length===1&&!eqp.paused);
  expiredQuestion.nativeRequest();await expiredQuestion.ui.refresh();expiredQuestion.closeNativeRequest();await expiredQuestion.ui.refresh();
  eqp.ended=true;await eqp.handlers.ended();expiredQuestion.clock.fire(450);
  await Promise.resolve();assert.equal(expiredQuestion.audioCalls.length,1,'A question closed before its queue slot must not be synthesized');expiredQuestion.ui.stop();

  const compactVoice=boot();compactVoice.audio();await compactVoice.ui.refresh();
  compactVoice.nodes.get('#conversation-voice-replies').handlers.click();
  compactVoice.overrideSource(9,{kind:'worker_progress',label:'#Alpha',target:{thread_id:7}});
  compactVoice.overrideSource(10,{kind:'worker_result',label:'#Alpha',target:{thread_id:7},current:true});
  compactVoice.addReplies(2);await compactVoice.ui.refresh();
  await until(()=>compactVoice.audioCalls.length===1&&!compactVoice.nodes.get('#conversation-audio').paused);
  assert.equal(compactVoice.audioCalls[0].source,'native:10','A final answer replaces pending voice progress from the same worker');
  const compactPlayer=compactVoice.nodes.get('#conversation-audio');compactPlayer.ended=true;await compactPlayer.handlers.ended();
  compactVoice.overrideSource(11,{kind:'worker_progress',label:'#Alpha',target:{thread_id:7},observed_at:'2024-01-01T00:00:09.500Z'});
  compactVoice.addReplies(1);await compactVoice.ui.refresh();
  assert.equal(compactVoice.audioCalls.length,1,'Late history paging cannot speak old progress after the final answer');
  compactVoice.ui.stop();
  const returnQueue=boot(false,true,{clock:true});returnQueue.audio();await returnQueue.ui.refresh();
  returnQueue.nodes.get('#conversation-voice-replies').handlers.click();
  returnQueue.addReplies(1);await returnQueue.ui.refresh();const returnPlayer=returnQueue.nodes.get('#conversation-audio');
  await until(()=>returnQueue.audioCalls.length===1&&!returnPlayer.paused);
  returnQueue.overrideSource(10,{kind:'integrator_progress',internal_evidence_input:true,native_return:'result:alpha',native_returns:['result:alpha'],preview:'Alpha has a result ready for review.'});
  returnQueue.overrideSource(11,{kind:'integrator_answer',preview:'Beta still needs your choice.'});
  returnQueue.addReplies(2);await returnQueue.ui.refresh();
  returnPlayer.ended=true;await returnPlayer.handlers.ended();returnQueue.clock.fire(450);
  await until(()=>returnQueue.audioCalls.length===2&&!returnPlayer.paused);
  assert.equal(returnQueue.audioCalls.at(-1).source,'native:10','A final answer cannot erase a queued source-bound internal-result announcement');
  returnPlayer.ended=true;await returnPlayer.handlers.ended();returnQueue.clock.fire(450);
  await until(()=>returnQueue.audioCalls.length===3&&!returnPlayer.paused);
  assert.equal(returnQueue.audioCalls.at(-1).source,'native:11','The following answer remains ordered after its meaningful announcement');
  await returnQueue.ui.refresh();assert.equal(returnQueue.audioCalls.length,3,'Reobservation cannot repeat an announcement');returnQueue.ui.stop();
  const muteStorage=new Map(),muted=boot(false,true,{clock:true,followStorage:muteStorage});muted.audio();
  const worker=(thread,label)=>({kind:'worker_result',label,target:{chat_id:100,thread_id:thread},current:true,native_binding_current:true});
  const scopeStore=new Map([['interaction-session-audio:fixture',JSON.stringify({version:1,muted:[],solo:['[100,7]']})]]);
  const scopeWorkspace={active:true,canSend:()=>true,capture:()=>undefined,pinState:()=>({available:false}),syncAudio(){},refresh(){},
    audioScope(){return this.row;},mount(hooks){this.hooks=hooks;return this;}};
  const scoped=boot(false,true,{clock:true,workspace:scopeWorkspace,followStorage:scopeStore});
  scoped.audio();await scoped.ui.refresh();
  scoped.nodes.get('#conversation-voice-replies').handlers.click();
  scoped.overrideSource(9,worker(7,'Alpha'));scoped.addReplies(1);await scoped.ui.refresh();
  const scopedPlayer=scoped.nodes.get('#conversation-audio');
  await until(()=>scoped.audioCalls.length===1&&!scopedPlayer.paused);
  const savedFilters=scopeStore.get('interaction-session-audio:fixture');
  scopeWorkspace.row={audio_key:'100:8'};scopeWorkspace.hooks.onTarget();
  assert(scopedPlayer.paused,'Opening another session stops the old session audio');
  scoped.overrideSource(10,worker(7,'Alpha'));
  scoped.overrideSource(11,worker(8,'Beta'));
  scoped.overrideSource(12,{kind:'integrator_answer'});
  scoped.addReplies(3);await scoped.ui.refresh();
  await until(()=>scoped.audioCalls.length===2&&!scopedPlayer.paused);
  assert.equal(scoped.audioCalls[1].source,'native:11','Only the selected session is audible, independent of the saved solo');
  assert.equal(scopeStore.get('interaction-session-audio:fixture'),savedFilters,'Opening does not change the saved audio mix');
  scopeWorkspace.row=undefined;scopeWorkspace.hooks.onTarget();
  assert(scopedPlayer.paused,'Restoring the saved mix stops audio excluded by that mix');
  scoped.overrideSource(13,worker(7,'Alpha'));scoped.addReplies(1);await scoped.ui.refresh();
  await until(()=>scoped.audioCalls.length===3&&!scopedPlayer.paused);
  assert.deepEqual(scoped.audioCalls.map(v=>v.source),['native:9','native:11','native:13'],'Leaving scope does not replay skipped sources');
  scoped.ui.stop();
  muted.overrideSource(8,{...worker(7,'Alpha'),kind:'worker_progress'});await muted.ui.refresh();
  const muteControl=(fixture,id)=>fixture.nodes.get('#conversation-timeline').children.find(c=>c.dataset.sourceId===id&&!c.removed).children[0].children.flatMap(c=>[c,...c.children]).find(c=>c.className==='session-audio-mute');
  const alphaMute=muteControl(muted,'native:8');assert(alphaMute);alphaMute.handlers.click();
  assert.equal(alphaMute['aria-pressed'],'true');assert.match(alphaMute['aria-label'],/Unmute.*Alpha/);
  const muteHeading=muted.nodes.get('#conversation-timeline').children.find(c=>c.dataset.sourceId==='native:8').children[0],attached=muteHeading.appendCalls;
  await muted.ui.refresh();assert.equal(muteHeading.appendCalls,attached,'Live refresh never detaches/re-appends the focused mute button');
  muted.nodes.get('#conversation-voice-replies').handlers.click();
  muted.overrideSource(9,worker(7,'Alpha'));muted.overrideSource(10,worker(8,'Beta'));muted.addReplies(2);await muted.ui.refresh();
  const mutedPlayer=muted.nodes.get('#conversation-audio');await until(()=>muted.audioCalls.length===1&&!mutedPlayer.paused);
  assert.equal(muted.audioCalls[0].source,'native:10','Muted Alpha stays visible while Beta is spoken');
  assert(muted.nodes.get('#conversation-timeline').children.some(c=>c.dataset.sourceId==='native:9'));
  muteControl(muted,'native:9').handlers.click();mutedPlayer.ended=true;await mutedPlayer.handlers.ended();muted.clock.fire(450);
  await Promise.resolve();assert.equal(muted.audioCalls.length,1,'Unmuting does not replay the silent backlog');
  muted.overrideSource(11,worker(7,'Renamed Alpha'));muted.addReplies(1);await muted.ui.refresh();
  await until(()=>muted.audioCalls.length===2&&!mutedPlayer.paused);
  muteControl(muted,'native:11').handlers.click();assert.equal(mutedPlayer.paused,true,'Mute stops the selected automatic playback');
  assert.equal(muted.nodes.get('#conversation-voice-replies').dataset.voiceState,'on','Mute does not pause global Voice or native work');
  muted.overrideSource(12,worker(7,'Renamed Alpha'));muted.overrideSource(13,worker(8,'Beta'));muted.addReplies(2);await muted.ui.refresh();
  await until(()=>muted.audioCalls.length===3&&!mutedPlayer.paused);assert.equal(muted.audioCalls[2].source,'native:13');
  const manualCard=muted.nodes.get('#conversation-timeline').children.find(c=>c.dataset.sourceId==='native:12');
  manualCard.children[3].children[1].handlers.click();await until(()=>muted.audioCalls.length===4&&!mutedPlayer.paused);
  assert.equal(muted.audioCalls[3].source,'native:12','Explicit Listen remains available for a muted session');muted.ui.stop();
  const restoredMute=boot(false,true,{followStorage:muteStorage});restoredMute.overrideSource(8,{...worker(7,'New label'),kind:'worker_progress'});await restoredMute.ui.refresh();
  assert.equal(muteControl(restoredMute,'native:8')['aria-pressed'],'true','Stable session identity and binding-scoped preference survive reload');restoredMute.ui.stop();
  const otherBinding=boot(false,true,{followStorage:new Map([['interaction-session-mutes:another-binding',JSON.stringify(['[100,7]'])]])});
  otherBinding.overrideSource(8,{...worker(7,'Alpha'),kind:'worker_progress'});await otherBinding.ui.refresh();
  assert.equal(muteControl(otherBinding,'native:8')['aria-pressed'],'false','Another conversation binding cannot mute this one');otherBinding.ui.stop();
  const mixStorage=new Map([['interaction-session-mutes:fixture',JSON.stringify(['[100,7]'])]]);
  const mix=boot(false,true,{clock:true,followStorage:mixStorage});mix.audio();
  mix.overrideSource(8,{...worker(7,'Alpha'),kind:'worker_progress'});await mix.ui.refresh();
  const filterControl=(fixture,id,name)=>fixture.nodes.get('#conversation-timeline').children.find(c=>c.dataset.sourceId===id&&!c.removed).children[0].children.flatMap(c=>[c,...c.children]).find(c=>c.className===`session-audio-${name}`);
  assert.equal(muteControl(mix,'native:8')['aria-pressed'],'true','Existing mute-only preferences migrate on first filter change');
  filterControl(mix,'native:8','solo').handlers.click();
  assert.equal(muteControl(mix,'native:8')['aria-pressed'],'false','Solo clears previous explicit mutes');
  assert.equal(filterControl(mix,'native:8','solo')['aria-pressed'],'true');
  assert.equal(filterControl(mix,'native:8','reset').hidden,false);
  mix.nodes.get('#conversation-voice-replies').handlers.click();
  mix.overrideSource(9,worker(7,'Alpha'));mix.overrideSource(10,worker(8,'Beta'));mix.addReplies(2);await mix.ui.refresh();
  const mixPlayer=mix.nodes.get('#conversation-audio');await until(()=>mix.audioCalls.length===1&&!mixPlayer.paused);
  assert.equal(mix.audioCalls[0].source,'native:9','Solo speaks Alpha and leaves Beta visible and silent');
  assert(mix.nodes.get('#conversation-timeline').children.some(c=>c.dataset.sourceId==='native:10'));
  filterControl(mix,'native:10','solo').handlers.click();
  assert.equal(filterControl(mix,'native:9','solo')['aria-pressed'],'true','Multiple solos form the audible selection');
  assert.equal(filterControl(mix,'native:10','solo')['aria-pressed'],'true');
  filterControl(mix,'native:9','solo').handlers.click();
  assert.equal(mixPlayer.paused,true,'Removing the active track from Solo stops its automatic audio');
  assert.equal(mix.nodes.get('#conversation-voice-replies').dataset.voiceState,'on');
  const persistedMix=boot(false,true,{followStorage:mixStorage});
  persistedMix.overrideSource(8,{...worker(8,'Renamed Beta'),kind:'worker_progress'});await persistedMix.ui.refresh();
  assert.equal(filterControl(persistedMix,'native:8','solo')['aria-pressed'],'true','Solo survives reload under stable session identity');persistedMix.ui.stop();
  filterControl(mix,'native:10','reset').handlers.click();
  assert.equal(filterControl(mix,'native:10','solo')['aria-pressed'],'false');
  assert.equal(filterControl(mix,'native:9','reset').hidden,true,'Reset restores the default mix everywhere');
  await Promise.resolve();assert.equal(mix.audioCalls.length,1,'Reset does not replay the previously silent backlog');
  mix.overrideSource(11,worker(7,'Alpha'));mix.addReplies(1);await mix.ui.refresh();
  await until(()=>mix.audioCalls.length===2&&!mixPlayer.paused);
  assert.equal(mix.audioCalls[1].source,'native:11','Reset restores future audio from previously filtered sessions');mix.ui.stop();
  const resetMix=boot(false,true,{followStorage:mixStorage});resetMix.overrideSource(8,{...worker(8,'Beta'),kind:'worker_progress'});await resetMix.ui.refresh();
  assert.equal(filterControl(resetMix,'native:8','reset').hidden,true,'Reset persists across reload');resetMix.ui.stop();
  const conversationStorage=new Map();
  const conversationMix=boot(false,true,{clock:true,followStorage:conversationStorage});conversationMix.audio();await conversationMix.ui.refresh();
  filterControl(conversationMix,'native:8','solo').handlers.click();
  assert.equal(filterControl(conversationMix,'native:8','solo')['aria-label'],'Remove solo from automatic audio updates from Conversation');
  conversationMix.nodes.get('#conversation-voice-replies').handlers.click();
  conversationMix.overrideSource(9,worker(7,'Alpha'));conversationMix.addReplies(2);await conversationMix.ui.refresh();
  const conversationPlayer=conversationMix.nodes.get('#conversation-audio');
  await until(()=>conversationMix.audioCalls.length===1&&!conversationPlayer.paused);
  assert.equal(conversationMix.audioCalls[0].source,'native:10','Solo Conversation excludes internal sessions');
  filterControl(conversationMix,'native:10','reset').handlers.click();
  filterControl(conversationMix,'native:10','mute').handlers.click();
  assert.equal(conversationPlayer.paused,true,'Mute Conversation stops its current automatic audio');
  conversationMix.overrideSource(11,worker(7,'Alpha'));conversationMix.addReplies(2);await conversationMix.ui.refresh();
  await until(()=>conversationMix.audioCalls.length===2&&!conversationPlayer.paused);
  assert.equal(conversationMix.audioCalls[1].source,'native:11','Mute Conversation leaves internal-session audio available');
  assert.equal(filterControl(conversationMix,'native:12','mute')['aria-pressed'],'true','Conversation cards share one mute identity');
  conversationMix.ui.stop();
  const restoredConversation=boot(false,true,{followStorage:conversationStorage});await restoredConversation.ui.refresh();
  assert.equal(filterControl(restoredConversation,'native:8','mute')['aria-pressed'],'true','Conversation filter survives reload');
  filterControl(restoredConversation,'native:8','reset').handlers.click();
  assert.equal(filterControl(restoredConversation,'native:8','mute')['aria-pressed'],'false');restoredConversation.ui.stop();
  for(const audioMix of [{muted:['conversation'],solo:[]},{muted:[],solo:['[100,7]']}]){
    const filteredOptions={liveSpeech:true,clock:true,responseDraft:{provisional:true,native_turn:'filtered-physical',native_item:'filtered-item',text:'A useful live sentence. Remaining',observed_at:'2100-01-01T00:00:00Z'},followStorage:new Map([['interaction-session-audio:fixture',JSON.stringify({version:1,...audioMix})]])};
    const filteredLive=boot(false,true,filteredOptions);filteredLive.audio();await filteredLive.ui.refresh();
    filteredLive.nodes.get('#conversation-voice-replies').handlers.click();await filteredLive.ui.refresh();
    await new Promise(resolve=>setTimeout(resolve,20));
    assert.equal(filteredLive.audioCalls.length,0,'The conversation mix also filters direct live-speech selection');filteredLive.ui.stop();
  }
  const questionMix=boot(false,true,{clock:true});questionMix.audio();await questionMix.ui.refresh();
  filterControl(questionMix,'native:8','solo').handlers.click();
  questionMix.nodes.get('#conversation-voice-replies').handlers.click();
  questionMix.nativeRequest("session",{chat_id:100,thread_id:7});await questionMix.ui.refresh();
  await new Promise(resolve=>setTimeout(resolve,20));
  assert.equal(questionMix.audioCalls.length,0,'Solo Conversation also excludes internal pending questions');
  questionMix.ui.stop();
  const localQuestionMix=boot(false,true,{clock:true});localQuestionMix.audio();await localQuestionMix.ui.refresh();
  filterControl(localQuestionMix,'native:8','solo').handlers.click();
  localQuestionMix.nodes.get('#conversation-voice-replies').handlers.click();
  localQuestionMix.nativeRequest();await localQuestionMix.ui.refresh();
  await until(()=>localQuestionMix.audioCalls.length===1);
  assert.equal(localQuestionMix.audioCalls[0].source,'request:native-request','Conversation questions remain audible under Solo Conversation');localQuestionMix.ui.stop();
  const timingEvents=[],timed=boot(false,true,{clock:true,capture:true,timingEvents});timed.audio();await timed.ui.refresh();
  timed.timingCapture('owned-recording','requested');timed.timingCapture('owned-recording','started');
  assert(timingEvents.some(event=>event[0]==='mark'&&event[1]==='owned-recording'&&event[2]==='started'));
  timed.nodes.get('#conversation-voice-replies').handlers.click();timed.addReplies(1);await timed.ui.refresh();
  const timedPlayer=timed.nodes.get('#conversation-audio');await until(()=>!timedPlayer.paused);
  const beforePlaying=timingEvents.filter(event=>event[0]==='source'&&event[2]===true).length;
  timedPlayer.muted=true;timedPlayer.handlers.playing();assert.equal(timingEvents.filter(event=>event[0]==='source'&&event[2]===true).length,beforePlaying,'Muted source validation is not playback timing');
  timedPlayer.muted=false;timedPlayer.handlers.playing();assert(timingEvents.some(event=>event[0]==='source'&&event[2]===true&&event[1].id==='native:9'));timed.ui.stop();
  const autoQuestion=boot();autoQuestion.audio();await autoQuestion.ui.refresh();
  autoQuestion.nodes.get('#conversation-voice-replies').handlers.click();autoQuestion.nativeRequest();await autoQuestion.ui.refresh();
  const questionPlayer=autoQuestion.nodes.get('#conversation-audio');
  await until(()=>autoQuestion.audioCalls.length===1&&!questionPlayer.paused);
  assert.equal(autoQuestion.audioCalls[0].source,'request:native-request');
  questionPlayer.ended=true;await questionPlayer.handlers.ended();
  autoQuestion.nodes.get('#conversation-message').value='Start another topic instead';
  await autoQuestion.nodes.get('#conversation-compose').handlers.submit({preventDefault(){}});
  assert.equal([...autoQuestion.originals.values()][0].reply.context_only,true,'An automatically spoken question cannot force the next human message into its session');
  assert.equal(autoQuestion.nativePosts.length,0,'Speaking a question never approves or answers it');
  autoQuestion.advanceNativeRequest();await autoQuestion.ui.refresh();await until(()=>autoQuestion.audioCalls.length===2);assert.equal(autoQuestion.audioCalls[1].revision,'native-revision-2','The next question in one native request must still be spoken');
  autoQuestion.ui.stop();
  for(const engine of ['codex','gpt-live']){
    const driver={engine},activity={},voiceAvatar=boot(false,true,{capture:true,continuous:true,webRtcDriver:driver,replyActivity:activity});
    voiceAvatar.audio();await voiceAvatar.ui.refresh();const selector=voiceAvatar.nodes.get('#conversation-voice-engine');selector.value=engine;selector.handlers.change();voiceAvatar.continuous().mode.open();
    assert(driver.session.active,'Selected engine starts in the existing Avatar owner');
    driver.hooks.onState({active:true,starting:false,playback:'playing',outputLevel:.75});assert.equal(activity.levels.at(-1),.75,'Decoded output level reaches the mounted avatar');
    driver.hooks.onState({active:true,starting:false,playback:'idle',outputLevel:0});assert.equal(activity.levels.at(-1),0,'Silence clears the avatar activity');
    driver.hooks.onState({active:true,starting:false,playback:'playing',outputLevel:.5});
    voiceAvatar.continuous().mode.close();assert.equal(activity.levels.at(-1),0,'Leaving clears the mouth before any late engine closure');
    driver.hooks.onState({active:false,starting:false,playback:'idle',outputLevel:1});assert.equal(activity.levels.at(-1),0,'Retired voice callbacks cannot reopen the mouth');voiceAvatar.ui.stop();
  }
  const savedVoice={engine:'gpt-live'},voiceText=boot(false,true,{capture:true,continuous:true,webRtcDriver:savedVoice});
  await voiceText.ui.refresh();const voiceSelector=voiceText.nodes.get('#conversation-voice-engine');
  voiceSelector.value='gpt-live';voiceSelector.handlers.change();voiceText.continuous().mode.open();
  const transcriptDelta=(visit,id,delta)=>({visit,item:{type:'session.output_transcript.delta',event_id:id,delta}});
  const liveDelta=transcriptDelta('own-visit','one','One answer');
  savedVoice.hooks.onItem(liveDelta);
  savedVoice.hooks.onHistoryItems([{...transcriptDelta('other-visit','else','Older voice'),history:true,source_order:0}]);
  const transcriptCards=()=>voiceText.nodes.get('#conversation-timeline').children.filter(card=>card.dataset.timelineKey?.startsWith('live:'));
  const provisionalTranscript=transcriptCards().find(c=>c.dataset.timelineKey.includes('own-visit'));
  assert(provisionalTranscript);
  savedVoice.reconcile=()=>savedVoice.hooks.onHistoryItems([liveDelta,transcriptDelta('own-visit','two',' with its saved tail.')]
    .map((value,source_order)=>({...value,history:true,source_order})));
  voiceText.continuous().mode.close({returnToText:true});
  await until(()=>provisionalTranscript.removed);
  const ownCards=transcriptCards().filter(card=>card.dataset.timelineKey.includes('own-visit'));
  assert.equal(ownCards.length,1,'The same visit has one transcript after returning to text');
  assert.equal(ownCards[0].children.find(c=>c.className==='reply-text').textContent,'One answer with its saved tail.');
  assert.equal(transcriptCards().length,2,'Another visit remains in the timeline');
  assert.equal(voiceText.nativePosts.length,0);voiceText.ui.stop();
  // Real native engine mounted through the Conversation callbacks: a caption
  // and local energy must not leave its queued output muted by another owner.
  const nativeDriver={},joined=boot(false,true,{capture:true,continuous:true,nativeVoice:true,nativeDriver,clock:true});
  joined.audio();await joined.ui.refresh();joined.continuous().mode.open();
  for(let n=0;n<20&&!nativeDriver.emit;n++)await new Promise(resolve=>setImmediate(resolve));
  assert(nativeDriver.engine.active);
  const joinedOutput=require('node:crypto').randomUUID();
  nativeDriver.socket.push({type:'assistant_utterance',utterance:{id:joinedOutput,text:'Synthetic integrated answer.',observed_at:Date.now()/1000,closed:false}});
  nativeDriver.socket.push({type:'audio',id:joinedOutput,sample_rate:24000,end:640,pcm:Buffer.alloc(640,1).toString('base64')});
  await new Promise(resolve=>setImmediate(resolve));
  assert(nativeDriver.engine.hasAudio,JSON.stringify(nativeDriver.states));
  nativeDriver.engine.pause('media-session');await new Promise(resolve=>setImmediate(resolve));
  assert(joined.continuous().mode.updates.some(v=>v.continuousState?.audioPaused===true),'The open avatar receives the explicit native pause state');
  const ownedWire=nativeDriver.socket;joined.continuous().mode.resumeAudio();await new Promise(resolve=>setImmediate(resolve));
  assert.equal(nativeDriver.engine.paused,false);assert.equal(nativeDriver.socket,ownedWire,'In-avatar recovery cannot open another voice connection');
  assert(nativeDriver.engine.active);assert(joined.continuous().mode.active);
  nativeDriver.emit({activityBytes:3200,totalBytes:3200,pcm:nativeDriver.pcm(3200)});
  await new Promise(resolve=>setImmediate(resolve));
  assert.equal(nativeDriver.output.state,'running','Full Conversation cannot let unconfirmed loudness suspend the response');
  const joinedInput=require('node:crypto').randomUUID();
  nativeDriver.socket.push({type:'capture_started',id:joinedInput,start:0});
  await new Promise(resolve=>setImmediate(resolve));
  assert.equal(nativeDriver.engine.hasAudio,false,'Confirmed input still retires output through the full Conversation callback');
  assert.equal(nativeDriver.output.state,'suspended');
  joined.continuous().mode.close();joined.ui.stop();
  const nativeAvatar=boot(false,true,{capture:true,continuous:true,nativeVoice:true,clock:true});
  nativeAvatar.audio();await nativeAvatar.ui.refresh();nativeAvatar.continuous().mode.open();
  assert.equal(nativeAvatar.native().session.active,true,'The avatar selects the mounted native mode');
  assert(!nativeAvatar.continuous().calls.some(v=>v[0]==='start'),'Native mode does not start the serial ASR/Sol/TTS coordinator');
  nativeAvatar.failPage('TypeError');await nativeAvatar.ui.refresh();
  assert.equal(nativeAvatar.continuous().mode.active,true,'An unrelated metadata refresh outage must not close the independently authenticated native avatar');
  assert.equal(nativeAvatar.native().session.active,true,'Existing native socket/capture stays owned by its own actor checks');
  assert.equal(nativeAvatar.native().session.paused,false,'A refresh outage is not human Pause');
  nativeAvatar.addReplies(1);await nativeAvatar.ui.refresh();
  assert.equal(nativeAvatar.audioCalls.length,0,'Canonical returns do not also launch ordinary TTS during native voice');
  const nativeRecord={id:'synthetic-voice-output',kind:'voice_foreground',speaker:'assistant',text:'Full generated voice text. '.repeat(200),observed_at:Date.now()/1000,closed:true,interrupted:true,cursor:1};
  nativeAvatar.native().hooks.onUtterance(nativeRecord);
  const voiceCard=nativeAvatar.nodes.get('#conversation-timeline').children.find(box=>box.children[0]?.textContent==='Voice conversation');
  assert.equal(voiceCard.children[2].textContent,nativeRecord.text,'Voice history does not render a truncated preview');
  await voiceCard.children[3].children[0].handlers.click();assert.equal(nativeAvatar.copied.at(-1),nativeRecord.text);
  const parentRecord={...nativeRecord,id:'missing-output',text:'',generated_bytes:640,interrupted:false,cursor:2};
  const recoveredRecord={...parentRecord,id:'recovered-output',text:'Approximate recovered words.',generated_bytes:0,cursor:3,
    derived_caption:{parent_source:parentRecord.id,draft:true}};
  nativeAvatar.native().hooks.onUtterance(recoveredRecord);
  nativeAvatar.native().hooks.onUtterance(parentRecord);
  let recoveredCards=nativeAvatar.nodes.get('#conversation-timeline').children.filter(box=>box.children[2]?.textContent===recoveredRecord.text);
  assert.equal(recoveredCards.length,1,'A caption arriving before its parent renders one associated response');
  assert(recoveredCards[0].children[1].textContent.includes('approximate'),'Recovered text is never presented as exact provider words');
  await recoveredCards[0].children[3].children[0].handlers.click();assert.equal(nativeAvatar.copied.at(-1),recoveredRecord.text);
  const earlierParent={...parentRecord,id:'earlier-missing-output',cursor:4};
  nativeAvatar.native().hooks.onUtterance(earlierParent);
  const missingCard=nativeAvatar.nodes.get('#conversation-timeline').children.find(box=>box.children[1]?.textContent==='Voice response — transcript unavailable.');
  assert(missingCard,'Missing provider words remain explicitly unavailable before recovery');
  const laterDraft={...recoveredRecord,id:'later-recovered-output',text:'Later approximate words.',cursor:5,
    derived_caption:{parent_source:earlierParent.id,draft:true}};
  nativeAvatar.native().hooks.onUtterance(laterDraft);
  assert.equal(missingCard.children[2].textContent,laterDraft.text,'A later caption updates its existing parent card');
  assert(missingCard.children[1].textContent.includes('approximate'));
  nativeAvatar.native().hooks.onUtterance(recoveredRecord);nativeAvatar.native().hooks.onUtterance(parentRecord);
  recoveredCards=nativeAvatar.nodes.get('#conversation-timeline').children.filter(box=>box.children[2]?.textContent===recoveredRecord.text);
  assert.equal(recoveredCards.length,1,'Refresh and delayed original metadata cannot duplicate or erase the recovered caption');
  nativeAvatar.native().session.hasAudio=true;nativeAvatar.native().hooks.onState({active:true,floor:false,pending:false,playback:'playing'});
  nativeAvatar.nodes.get('#conversation-audio').beforeNodes[0].handlers.click();assert.equal(nativeAvatar.native().session.paused,true);
  nativeAvatar.nodes.get('#conversation-audio').beforeNodes[0].handlers.click();assert.equal(nativeAvatar.native().session.paused,false);
  nativeAvatar.mediaActions.get('pause')();assert.equal(nativeAvatar.native().session.pauseReason,'media-session','Actual OS pause origin reaches the native owner');
  nativeAvatar.failPage('AbortError');await nativeAvatar.ui.refresh();assert.equal(nativeAvatar.native().session.paused,true,'A refresh recovery does not override an explicit native Pause');
  nativeAvatar.mediaActions.get('play')();assert.equal(nativeAvatar.native().session.paused,false);
  nativeAvatar.nodes.get('#conversation-voice-replies').handlers.click();assert.equal(nativeAvatar.native().session.enabled,false,'The existing speaker controls native speech too');
  nativeAvatar.continuous().mode.close();assert.equal(nativeAvatar.native().session.active,false);nativeAvatar.ui.stop();
  const nativeAccess=boot(false,true,{capture:true,continuous:true,nativeVoice:true,clock:true});
  nativeAccess.audio();await nativeAccess.ui.refresh();nativeAccess.continuous().mode.open();
  nativeAccess.failPage('Error',403);await nativeAccess.ui.refresh();
  assert.equal(nativeAccess.continuous().mode.active,false,'Actual access rejection still closes the avatar');
  assert.equal(nativeAccess.native().session.active,false,'Revoked access still releases native capture');nativeAccess.ui.stop();
  const fixture = boot();
  await fixture.ui.refresh();
  fixture.arrive(); // Fifty new replies, then nine more during metadata refresh.
  await fixture.ui.refresh();
  await fixture.ui.refresh();
  await fixture.ui.refresh();
  const cards = fixture.nodes.get("#conversation-answers").children;
  assert.equal(cards.length, 67, "A bounded refresh must not skip the unread backlog");
  assert.equal(new Set(cards.map(card => card.dataset.sequence)).size, 67);
  assert(fixture.requests.some(request => request.direction === "after" && request.cursor === 40),
    "Recent metadata must not move the contiguous forward cursor");

  // A held source check for A must not stop B selected while that check is pending.
  const rejectOld = fixture.hold();
  const first = cards.find(card => card.dataset.sequence === "1");
  const second = cards.find(card => card.dataset.sequence === "2");
  first.children[3].children[1].handlers.click();
  const refresh = fixture.ui.refresh();
  // Wait for the actual held validation, rather than a microtask count tied to
  // the number of bounded source/cursor observations in refresh.
  await until(()=>fixture.validating());
  assert(fixture.validating(), "The regression must actually hold A's validation");
  second.children[3].children[1].handlers.click();
  rejectOld(new Error("Old source changed"));
  await refresh;
  assert.equal(fixture.nodes.get("#conversation-player").hidden, false,
    "Failure of A must not hide B's player");
  assert.equal(fixture.nodes.get("#conversation-audio-state").textContent, "Preparing audio…");
  const statusButton=fixture.nodes.get("#conversation-audio-state"),statusHint=fixture.nodes.get("#conversation-audio-hint");
  assert.equal(statusButton.dataset.audioState,"preparing");
  const beforeExplain=fixture.audioCalls.length;
  statusButton.handlers.click();assert.equal(statusHint.hidden,false);assert.equal(statusHint.textContent,"Preparing audio…");
  assert.equal(fixture.audioCalls.length,beforeExplain,"Explaining a status must not request or play audio");
  statusButton.handlers.click();assert.equal(statusHint.hidden,true);
  let prevented=false;statusButton.handlers.contextmenu({preventDefault(){prevented=true;}});
  assert(prevented);assert.equal(statusHint.hidden,false);
  assert.equal(fixture.audioCalls.length,beforeExplain,"Long-press explanation must not request audio");
  fixture.event('keydown',{key:'Escape'});assert.equal(statusHint.hidden,true);
  fixture.ui.stop();
  // Shipped playback completion selects a question only after current-source validation.
  const spoken=boot();spoken.nativeRequest();spoken.audio(true);await spoken.ui.refresh();
  const findButton=(root,text)=>root.children.flatMap(child=>[child,...descendants(child)]).find(el=>el.textContent===text);
  function descendants(root){return root.children.flatMap(child=>[child,...descendants(child)]);}
  const question=spoken.nodes.get('#conversation-request-cards').children[0];
  await findButton(question,'Read request').handlers.click();
  await findButton(question,'Listen to question').handlers.click();
  const player=spoken.nodes.get('#conversation-audio');
  player.ended=true;await player.handlers.ended();
  assert(!spoken.nodes.get('#conversation-focus-label')?.textContent,'A partial spoken question cannot select its answer focus');
  player.ended=true;await player.handlers.ended();
  assert.match(spoken.nodes.get('#conversation-focus-label').textContent,/Reply to Conversation · Scope/);
  assert.equal(spoken.nodes.get('#conversation-audio-state').textContent,'Question finished. Press Talk to answer or change topic.');
  assert.equal(spoken.originals.size,0);assert.equal(spoken.nativePosts.length,0);
  const draftAnswer=spoken.nodes.get('#conversation-message');draftAnswer.value='My original answer';
  await spoken.nodes.get('#conversation-compose').handlers.submit({preventDefault(){}});
  assert.deepEqual(JSON.parse(JSON.stringify([...spoken.originals.values()][0].reply)),{source:'request:native-request',revision:'native-revision',context_only:true});
  spoken.ui.stop();

  const interrupted=boot();interrupted.nativeRequest();interrupted.audio();await interrupted.ui.refresh();
  const iq=interrupted.nodes.get('#conversation-request-cards').children[0];
  await findButton(iq,'Read request').handlers.click();await findButton(iq,'Listen to question').handlers.click();
  const ip=interrupted.nodes.get('#conversation-audio');ip.ended=true;
  const heldEnd=interrupted.holdPart(),end=ip.handlers.ended();await heldEnd.entered;
  interrupted.ui.stop();heldEnd.release();await end;
  assert.doesNotMatch(interrupted.nodes.get('#conversation-focus-label')?.textContent || '',/Reply to/,'Stopped audio cannot replace human reply focus after a delayed completion check');

  const advanced=boot();advanced.nativeRequest();advanced.audio();await advanced.ui.refresh();
  const aq=advanced.nodes.get('#conversation-request-cards').children[0];
  await findButton(aq,'Read request').handlers.click();await findButton(aq,'Listen to question').handlers.click();
  const rejectEnd=advanced.hold(),ap=advanced.nodes.get('#conversation-audio');ap.ended=true;
  const staleEnd=ap.handlers.ended();rejectEnd(new Error('Question advanced'));await staleEnd;
  assert.doesNotMatch(advanced.nodes.get('#conversation-focus-label')?.textContent || '',/Reply to/);
  assert.equal(advanced.nodes.get('#conversation-audio-state').textContent,'This question changed. Refresh before answering.');

  const sending = boot(); await sending.ui.refresh();
  const draft=sending.nodes.get("#conversation-message"), form=sending.nodes.get("#conversation-compose");
  draft.value="  Original message.  ";
  for(const guard of [{shiftKey:true},{isComposing:true},{keyCode:229},{ctrlKey:true},{altKey:true},{metaKey:true}]){
    let prevented=false;await draft.handlers.keydown({key:"Enter",...guard,preventDefault(){prevented=true;}});
    assert.equal(sending.originals.size,0,"Newlines and composition must not submit an original");assert.equal(prevented,false);
  }
  sending.lose(); await draft.handlers.keydown({key:"Enter",preventDefault(){}});
  assert.equal(draft.value,"  Original message.  ","Lost acknowledgment must preserve the draft");
  assert.equal(sending.originals.size,1);
  await draft.handlers.keydown({key:"Enter",preventDefault(){}});
  assert.equal(sending.originals.size,1,"Unknown POST must not be automatically duplicated");
  const retained=sending.nodes.get("#conversation-inputs").children[0];
  await retained.children[2].children[0].handlers.click();
  assert.match(retained.children[1].textContent,/Sent to your conversation/);
  assert.equal(draft.value,"","Status recovery must prevent accidental same-text resubmission");
  const seedRecovery=fixture=>fixture.originals.set('saved-route',{id:'saved-route',text:'The original is still saved.',phase:'routed',binding:'fixture',sequence:1,
    routing:{instruction:'retained-route',phase:'retained_unsent',label:'Alpha'},recoveries:[{instruction:'retained-route',label:'Alpha'}]});
  const recovered=boot();seedRecovery(recovered);await recovered.ui.refresh();
  const retrySaved=findButton(recovered.nodes.get('#conversation-inputs'),'Try again with #Alpha');assert(retrySaved && !retrySaved.hidden);
  recovered.nodes.get('#conversation-message').value='Keep my new draft';
  await retrySaved.handlers.click();assert.equal(recovered.nodes.get('#conversation-message').value,'Keep my new draft');assert.equal(recovered.recoveryPosts.length,1);assert.equal(recovered.originals.size,1);assert(retrySaved.hidden);
  assert.equal(recovered.recoveryPosts[0].instruction,'retained-route');recovered.ui.stop();
  const lostRecovery=boot(false,false,{loseRecovery:true});seedRecovery(lostRecovery);await lostRecovery.ui.refresh();
  const lostRetry=findButton(lostRecovery.nodes.get('#conversation-inputs'),'Try again with #Alpha');await lostRetry.handlers.click();
  assert(lostRetry.disabled,'Unknown recovery response must require status before another action');
  await lostRetry.handlers.click();assert.equal(lostRecovery.recoveryPosts.length,1);
  await findButton(lostRecovery.nodes.get('#conversation-inputs'),'Check status').handlers.click();assert(lostRetry.hidden);assert.equal(lostRecovery.originals.size,1);lostRecovery.ui.stop();
  const readonlyRecovery=boot(true);seedRecovery(readonlyRecovery);await readonlyRecovery.ui.refresh();
  const deniedRetry=findButton(readonlyRecovery.nodes.get('#conversation-inputs'),'Try again with #Alpha');assert(deniedRetry.hidden);await deniedRetry.handlers.click();assert.equal(readonlyRecovery.recoveryPosts.length,0);readonlyRecovery.ui.stop();

  // A recording without words: why, in plain words, and one press asks again.
  const wordless=(again,phase="preparation_unconfirmed")=>({id:"clip",phase,native_binding_current:true,sequence:1,voice:{audio_sha256:"c".repeat(64)},...(again?{voice_again:again}:{})});
  const failedOnce={offered:true,why_not:null,asked:2,failure:{class:"network",exit_status:1}};
  const clipOf=fixture=>{const list=fixture.nodes.get("#conversation-inputs");return {card:list.children[0],again:findButton(list,"Transcribe again"),status:()=>list.children[0].children[1].textContent};};
  {
    const options={loseRecovery:true,voiceAgain:{phase:"preparing",voice_again:{...failedOnce,offered:false,why_not:"preparing",asked:3}}};
    const page=boot(false,false,options);page.originals.set("clip",wordless(failedOnce));await page.ui.refresh();
    const clip=clipOf(page);assert.equal(clip.again.hidden,false);
    assert.equal(clip.status(),"Your recording is saved, but it was not sent: it has no words yet. The transcription service could not be reached.");
    await clip.again.handlers.click();assert.match(clip.status(),/not confirmed. You can press again: it is not transcribed twice/);assert.equal(clip.again.hidden,false);
    await clip.again.handlers.click();
    const asked={id:"clip",binding:"fixture",audio_sha256:"c".repeat(64),asked:2};
    assert.deepEqual(JSON.parse(JSON.stringify(page.recoveryPosts)),[asked,asked],"The page never raises the failure it asks for");
    assert.equal(clip.status(),"Confirming transcript…");assert.equal(clip.again.hidden,true);await clip.again.handlers.click();assert.equal(page.recoveryPosts.length,2);
    page.originals.set("clip",{...wordless(undefined,"accepted"),text:"The words"});await page.ui.refresh();
    assert.equal(clip.again.hidden,true);assert.doesNotMatch(clip.status(),/no words/);
    page.ui.stop();
  }
  for(const [again,said] of [[{offered:false,why_not:"held",asked:0,failure:null},/could not be transcribed\. Transcribing is on hold for now/],
      [{offered:false,why_not:"held",asked:0,failure:{class:"not_started",exit_status:1,provider_called:false,tries:4}},/The program that transcribes cannot run on the server right now\. Transcribing is on hold/],
      [{offered:false,why_not:"original_missing",asked:0,failure:{class:"timeout",exit_status:null}},/^This recording was not sent: it has no words\. The transcription took too long\. Its audio is no longer on the server\. To send it, record it again/],
      [{offered:false,why_not:"a_later_reason",asked:0,failure:{class:"a_later_class"}},/could not be transcribed\. It cannot be transcribed again now/],
      [undefined,/^Recording saved; transcription unconfirmed/]]){
    const page=boot();page.originals.set("clip",wordless(again));await page.ui.refresh();
    const clip=clipOf(page);assert.match(clip.status(),said);assert.equal(clip.again.hidden,true);
    await clip.again.handlers.click();assert.equal(page.recoveryPosts.length,0);page.ui.stop();
  }
  // The entry of a clip is the page's, or the one its receipt names; never another's.
  for(const [shape,shown] of [[{native_binding_current:false},false],[{native_binding_current:undefined},false],
      [{native_binding_current:undefined,entry_binding:["100",{chat_id:1,thread_id:null},1,"n"]},true],
      [{native_binding_current:undefined,entry_binding:["100",{chat_id:1,thread_id:null},1,"other"]},false]]){
    const page=boot(false,false,{inputEntryBinding:["100",{chat_id:1,thread_id:null},1,"n"]});
    page.originals.set("clip",{...wordless(failedOnce),...shape});await page.ui.refresh();
    assert.equal(clipOf(page).again.hidden,!shown);page.ui.stop();
  }
  // Said also for a recording meant for Claude Code: nobody received it yet.
  {
    const page=boot();page.originals.set("clip",{...wordless(failedOnce),target:"claude"});await page.ui.refresh();
    const clip=clipOf(page);assert.match(clip.status(),/service could not be reached/);assert.equal(clip.again.hidden,false);
    page.originals.set("clip",{...wordless({offered:false,why_not:"original_missing",asked:2,failure:null}),target:"claude"});await page.ui.refresh();assert.match(clip.status(),/record it again/);
    page.originals.set("clip",{...wordless({...failedOnce,offered:false,why_not:"preparing",asked:3},"preparing"),target:"claude"});await page.ui.refresh();
    assert.equal(clip.status(),"Confirming transcript…");page.ui.stop();
  }
  // Attempts keep their order, whichever read arrives last.
  {
    let answer;const options={holdAgain:new Promise(resolve=>{answer=resolve;}),voiceAgain:{phase:"preparing",voice_again:{...failedOnce,offered:false,why_not:"preparing",asked:3}}};
    const page=boot(false,false,options);page.originals.set("clip",wordless(failedOnce));await page.ui.refresh();const clip=clipOf(page);
    const press=clip.again.handlers.click();await page.ui.refresh();answer();await press;
    assert.equal(clip.status(),"Confirming transcript…","A read that began later saw the earlier failure");assert.equal(clip.again.hidden,true);
    await page.ui.refresh();assert.equal(clip.status(),"Confirming transcript…");assert.equal(clip.again.hidden,true);
    page.originals.set("clip",wordless({...failedOnce,asked:3,failure:{class:"quota",exit_status:1}}));await page.ui.refresh();
    assert.match(clip.status(),/usage limit/);assert.equal(clip.again.hidden,false);
    page.originals.set("clip",wordless({...failedOnce,offered:false,why_not:"preparing",asked:3},"preparing"));await page.ui.refresh();
    assert.match(clip.status(),/usage limit/,"A settled failure is past the preparation of its own attempt");page.ui.stop();
  }
  // Newer messages push it off the page: it is still followed until it settles.
  {
    const page=boot(),preparing=wordless({...failedOnce,offered:false,why_not:"preparing",asked:3},"preparing");
    page.originals.set("clip",preparing);await page.ui.refresh();
    for(let n=2;n<14;n++)page.originals.set("later-"+n,{id:"later-"+n,text:"Later "+n,phase:"accepted",sequence:n});
    await page.ui.refresh();const list=page.nodes.get("#conversation-inputs"),card=list.children.find(box=>box.dataset.inputId==="clip");
    assert.equal(card.children[1].textContent,"Confirming transcript…");
    page.originals.set("clip",wordless({...failedOnce,asked:3}));await page.ui.refresh();
    assert.match(card.children[1].textContent,/could not be reached/);const read=page.statusReads.length;
    await page.ui.refresh();assert.equal(page.statusReads.length,read,"A settled one is not read again");
    assert.equal(page.recoveryPosts.length,0,"Following it asks for nothing");page.ui.stop();
  }
  // Offered in the list, refused when asked: the reason shows and nothing was used up.
  {
    const page=boot(false,false,{voiceAgain:{voice_again:{...failedOnce,offered:false,why_not:"owner_unreadable"}}});
    page.originals.set("clip",wordless(failedOnce));await page.ui.refresh();const clip=clipOf(page);
    await clip.again.handlers.click();assert.match(clip.status(),/cannot take it right now/);assert.equal(clip.again.hidden,true);
    page.originals.set("clip",wordless(failedOnce));await page.ui.refresh();assert.equal(clip.again.hidden,false);page.ui.stop();
    const reader=boot(true);reader.originals.set("clip",wordless(failedOnce));await reader.ui.refresh();
    assert.equal(clipOf(reader).again.hidden,true);reader.ui.stop();
  }

  const release=sending.holdPost(); draft.value="Next message";
  const pending=form.handlers.submit({preventDefault(){}});
  await Promise.resolve(); assert(sending.posting());
  draft.value="A correction typed while the POST is pending";
  release(); await pending;
  assert.equal(draft.value,"A correction typed while the POST is pending");
  assert.equal(sending.originals.size,2);
  const reconnect=boot(); await reconnect.ui.refresh();
  const reconnectDraft=reconnect.nodes.get("#conversation-message"), reconnectForm=reconnect.nodes.get("#conversation-compose");
  reconnectDraft.value="Not delivered while offline";reconnect.offline();
  await reconnectForm.handlers.submit({preventDefault(){}});
  assert.equal(reconnect.originals.size,0);
  const unknown=reconnect.nodes.get("#conversation-inputs").children[0];
  await unknown.children[2].children[1].handlers.click();
  assert.equal(reconnect.originals.size,1,"An explicit same-UUID retry must recover a never-delivered request");
  await unknown.children[2].children[1].handlers.click();
  assert.equal(reconnect.originals.size,1);
  const original=[...reconnect.originals.values()][0]; original.phase="queued";
  const hold=reconnect.holdInputs();const refreshing=reconnect.ui.refresh();await hold.entered;
  original.phase="accepted";original.retired=true;
  await unknown.children[2].children[0].handlers.click();hold.release();await refreshing;
  assert.match(unknown.children[1].textContent,/earlier conversation binding/,
    "A stale pending snapshot must not overwrite newer retirement/acceptance evidence");
  for(let n=0;n<30;n++) {
    const id=`original-${n}`;reconnect.originals.set(id,{id,text:`Message ${n}`,phase:"accepted",sequence:n+2});
  }
  await reconnect.ui.refresh();await reconnect.ui.refresh();
  assert.equal(reconnect.nodes.get("#conversation-inputs").children.length,31,"More than eight arrivals must not leave an inaccessible history gap");
  const races=boot(), raceOriginal={id:"race-original",text:"A retained request",sequence:1,phase:"queued"};
  races.originals.set(raceOriginal.id,raceOriginal);await races.ui.refresh();
  const raceCard=races.nodes.get("#conversation-inputs").children[0];
  const late=races.holdStatus();const checking=raceCard.children[2].children[0].handlers.click();await late.entered;
  await races.ui.refresh();raceOriginal.phase="accepted";raceOriginal.retired=true;late.release();await checking;
  assert.match(raceCard.children[1].textContent,/earlier conversation binding/,
    "Older-started requests must retain terminal evidence actually observed later");
  const failure=races.holdStatus(true);const failing=raceCard.children[2].children[0].handlers.click();await failure.entered;
  await races.ui.refresh();const confirmed=raceCard.children[1].textContent;failure.release();await failing;
  assert.equal(raceCard.children[1].textContent,confirmed,"Late errors cannot overwrite a newer confirmed status");
  const answered=boot(), answerOriginal={id:"answered-original",text:"A selected question answer",sequence:1,phase:"queued"};
  answered.originals.set(answerOriginal.id,answerOriginal);await answered.ui.refresh();
  const answeredCard=answered.nodes.get("#conversation-inputs").children[0];
  const oldAnswerStatus=answered.holdStatus();const answerChecking=answeredCard.children[2].children[0].handlers.click();await oldAnswerStatus.entered;
  answerOriginal.phase="answered";await answered.ui.refresh();answerOriginal.phase="preparing";oldAnswerStatus.release();await answerChecking;
  assert.match(answeredCard.children[1].textContent,/Answer recorded/,"A late preparation read cannot undo an already recorded question answer");
  const matrix=boot(), matrixOriginal={id:"matrix-original",text:"Directed external work",sequence:1,phase:"accepted"};
  matrix.originals.set(matrixOriginal.id,matrixOriginal);await matrix.ui.refresh();
  const matrixCard=matrix.nodes.get("#conversation-inputs").children[0];
  matrixOriginal.phase="matrix_requested";await matrix.ui.refresh();
  assert.match(matrixCard.children[1].textContent,/selected daimon/,"Accepted input can advance to Matrix selection");
  matrixOriginal.phase="accepted";await matrix.ui.refresh();
  assert.match(matrixCard.children[1].textContent,/selected daimon/,"A stale native ACK cannot undo Matrix selection");
  const oldMatrixStatus=matrix.holdStatus();const matrixChecking=matrixCard.children[2].children[0].handlers.click();await oldMatrixStatus.entered;
  await matrix.ui.refresh();oldMatrixStatus.release();await matrixChecking;
  assert.match(matrixCard.children[1].textContent,/selected daimon/,"Older-started accepted responses preserve Matrix selection");
  const integrated=boot();integrated.nativeRequest();await integrated.ui.refresh();
  const requestBox=integrated.nodes.get("#conversation-request-cards").children[0];
  await requestBox.children[3].handlers.click();
  const answer=requestBox.children[6].children[1];answer.value="Keep this draft during conversation refresh";answer.handlers.input();
  await requestBox.children[5].children[0].handlers.click();
  const retry=requestBox.children[8].children.find(item=>item.textContent==="Retry this same decision");assert(!retry.hidden);
  await integrated.ui.refresh();
  assert.equal(integrated.nodes.get("#conversation-request-cards").children[0],requestBox,
    "Refreshing input metadata must not reset native request cards under an unchanged binding");
  assert.equal(answer.value,"Keep this draft during conversation refresh");assert(!retry.hidden);
  await retry.handlers.click();
  assert.deepEqual(integrated.nativePosts[0],integrated.nativePosts[1],"Conversation refresh must preserve the frozen unresolved decision");
  {
  const surfaceCalls=[],surfaceStatuses=[];
  const host={bind(){},identity(){},reservedFiles:1,reservedBytes:65536,prepare:async value=>{surfaceCalls.push(value);return [{file_id:'fixture-world',sha256:'a'.repeat(64),name:'holodeck-situation.json',mime:'application/json',size:64}];},status:value=>surfaceStatuses.push(value.id)};
  const hosted=boot(false,true,{surface:host});await hosted.ui.refresh();hosted.nodes.get('#conversation-message').value='Exact human words';
  await hosted.nodes.get('#conversation-compose').handlers.submit({preventDefault(){}});
  const canonical=[...hosted.originals.values()][0];assert.equal(canonical.id,surfaceCalls[0].id);assert.equal(canonical.binding,surfaceCalls[0].binding);assert.equal(canonical.text,'Exact human words');assert.equal(canonical.files.length,1);assert(surfaceStatuses.includes(canonical.id));
  const refused=boot(false,true,{surface:{...host,prepare:async()=>{throw Error('World context not confirmed');}}});await refused.ui.refresh();refused.nodes.get('#conversation-message').value='Kept draft';await refused.nodes.get('#conversation-compose').handlers.submit({preventDefault(){}});assert.equal(refused.originals.size,0);assert.equal(refused.nodes.get('#conversation-message').value,'Kept draft');
  const boundaryOrder=[],discards=[],attempts=[];let releaseFiles;
  const heldFiles=new Promise(resolve=>releaseFiles=resolve);
  const boundaryHost={...host,prepare:value=>{boundaryOrder.push('prepare');return host.prepare(value);},attempt:value=>attempts.push(value),discard:value=>discards.push(value)};
  const delayedFiles=boot(false,true,{surface:boundaryHost,filesCapture:()=>{boundaryOrder.push('files');return heldFiles;}});await delayedFiles.ui.refresh();delayedFiles.nodes.get('#conversation-message').value='Original before walking';
  const delayedSend=delayedFiles.nodes.get('#conversation-compose').handlers.submit({preventDefault(){}});
  assert.deepEqual(boundaryOrder,['prepare','files'],'Host preparation must precede the blocked file upload');assert.equal(delayedFiles.originals.size,0);
  releaseFiles([{file_id:'original-file',sha256:'b'.repeat(64),name:'notes.txt',mime:'text/plain',size:50}]);await delayedSend;
  const delayedOriginal=[...delayedFiles.originals.values()][0];assert.equal(delayedOriginal.files.length,2);assert.equal(delayedOriginal.id,attempts[0].id);assert.equal(discards.length,0);
  const failedFiles=boot(false,true,{surface:boundaryHost,filesCapture:async()=>{throw Error('Synthetic file preparation failure');}});await failedFiles.ui.refresh();failedFiles.nodes.get('#conversation-message').value='Draft survives preparation failure';await failedFiles.nodes.get('#conversation-compose').handlers.submit({preventDefault(){}});assert.equal(failedFiles.originals.size,0);assert.equal(discards.at(-1).reason,'preparation-failed');assert.equal(failedFiles.nodes.get('#conversation-message').value,'Draft survives preparation failure');
  const unknown=boot(false,true,{surface:boundaryHost});await unknown.ui.refresh();unknown.nodes.get('#conversation-message').value='Keep unknown original';unknown.lose();const discardedBefore=discards.length;await unknown.nodes.get('#conversation-compose').handlers.submit({preventDefault(){}});assert.equal(discards.length,discardedBefore,'No discard after an uncertain original POST');
  }
  const composerState=boot();await composerState.ui.refresh();composerState.receivingPhase("queued");
  composerState.nodes.get("#conversation-message").value="Newest composer message";
  await composerState.nodes.get("#conversation-compose").handlers.submit({preventDefault(){}});
  const sent=[...composerState.originals.values()][0];
  const queuedNotice=composerState.nodes.get("#conversation-send-state");
  const queuedCheck=composerState.nodes.get("#conversation-send-check");
  assert.equal(queuedNotice.textContent,"","A confirmed queued message does not show a duplicate composer notice");
  const composerCard=composerState.nodes.get("#conversation-inputs").children[0];
  assert.equal(composerCard.children[1].textContent,"Saved · in queue");
  assert.equal(queuedNotice["data-attention"],"false");
  assert.equal(queuedCheck.hidden,true);
  let queuedWrites=0;
  const storeQueuedOriginal=composerState.originals.set.bind(composerState.originals);
  composerState.originals.set=(...args)=>{queuedWrites++;return storeQueuedOriginal(...args);};
  await composerCard.children[2].children[0].handlers.click();
  assert.equal(composerCard.children[1].textContent,"Still in queue · waiting for a turn");
  sent.phase="accepted";await composerCard.children[2].children[0].handlers.click();
  assert.match(composerState.nodes.get("#conversation-send-state").textContent,/Sent to your conversation/,"Composer progress follows later native acceptance");
  assert.equal(composerState.statusReads.length,2);
  assert.equal(queuedWrites,0,"Checking a queued original must not submit it again");
  assert.equal(queuedCheck.hidden,true);
  sent.phase="queued";await composerState.ui.refresh();
  assert.match(composerState.nodes.get("#conversation-send-state").textContent,/Sent to your conversation/,"Older source observations cannot regress acceptance");
  const dismissible=boot();await dismissible.ui.refresh();dismissible.receivingPhase("uncertain");
  const dismissibleDraft=dismissible.nodes.get("#conversation-message"),noticeForm=dismissible.nodes.get("#conversation-compose");
  dismissibleDraft.value="Saved original whose notice can be closed";
  await noticeForm.handlers.submit({preventDefault(){}});
  const dismiss=dismissible.nodes.get("#conversation-send-dismiss"),feedback=dismissible.nodes.get("#conversation-send-feedback");
  const savedCard=dismissible.nodes.get("#conversation-inputs").children[0];
  assert.equal(dismiss.hidden,false);
  dismiss.handlers.click();
  assert.equal(feedback.hidden,true);
  assert.equal(dismissible.originals.size,1);
  assert.equal(dismissible.statusReads.length,0,"Dismissing is local and never checks or submits a message");
  await dismissible.ui.refresh();
  assert.equal(feedback.hidden,true,"Refresh cannot reopen the same notice");
  const cardStatus=savedCard.children[2].children[0];
  await cardStatus.handlers.click();
  assert.equal(dismissible.statusReads.length,1,"The message still has its own status control");
  assert.equal(feedback.hidden,true,"The same state stays dismissed after a manual check");
  [...dismissible.originals.values()][0].phase="retained_unsent";
  await cardStatus.handlers.click();
  assert.equal(feedback.hidden,false,"A different status for this message is visible");
  dismiss.handlers.click();
  dismissibleDraft.value="A new message can show the same kind of notice";
  await noticeForm.handlers.submit({preventDefault(){}});
  assert.equal(feedback.hidden,false);
  assert.equal(dismissible.originals.size,2);
  const composerLoss=boot();await composerLoss.ui.refresh();composerLoss.lose();const releaseLoss=composerLoss.holdPost();
  composerLoss.nodes.get("#conversation-message").value="Accepted before the POST acknowledgment was lost";
  const uncertainPost=composerLoss.nodes.get("#conversation-compose").handlers.submit({preventDefault(){}});
  assert(composerLoss.posting());await composerLoss.ui.refresh();releaseLoss();await uncertainPost;
  assert.match(composerLoss.nodes.get("#conversation-send-state").textContent,/Sent to your conversation/,"A lost POST response cannot erase acceptance already observed through history");
  // The compact composer keeps a read-only way to resolve its own lost ACK.
  const composerRecovery=boot();await composerRecovery.ui.refresh();composerRecovery.lose();
  const originalSet=composerRecovery.originals.set.bind(composerRecovery.originals);let inputWrites=0;
  composerRecovery.originals.set=(...args)=>{inputWrites++;return originalSet(...args);};
  composerRecovery.nodes.get("#conversation-message").value="Retain this original after a lost acknowledgment";
  await composerRecovery.nodes.get("#conversation-compose").handlers.submit({preventDefault(){}});
  const composerCheck=composerRecovery.nodes.get("#conversation-send-check");
  assert(composerCheck,"The shipped composer must expose the lost-ACK status control");
  assert.equal(composerCheck.hidden,false,'A lost POST exposes Check status without another Send');
  const statusHold=composerRecovery.holdStatus(),statusChecking=composerCheck.handlers.click();await statusHold.entered;
  assert.equal(composerCheck.disabled,true);await composerCheck.handlers.click();
  assert.equal(composerRecovery.statusReads.length,1,'Repeated clicks share the one status read');
  statusHold.release();await statusChecking;
  assert.equal(composerCheck.hidden,true,'Confirmed admission hides the recovery action');
  assert.equal(inputWrites,1,'Status reads must never resubmit the frozen original');
  assert.equal(composerRecovery.originals.size,1);assert.equal(composerRecovery.recoveryPosts.length,0);
  assert.equal(composerRecovery.nativePosts.length,0);composerRecovery.ui.stop();
  const revokedComposer=boot();await revokedComposer.ui.refresh();revokedComposer.lose();
  revokedComposer.nodes.get("#conversation-message").value="A separately retained lost ACK before access revocation";
  await revokedComposer.nodes.get("#conversation-compose").handlers.submit({preventDefault(){}});
  const revokedCheck=revokedComposer.nodes.get("#conversation-send-check");assert.equal(revokedCheck.hidden,false);
  revokedComposer.failPage('Error',403);await revokedComposer.ui.refresh();
  assert.equal(revokedCheck.hidden,true,'Revoking access removes the stale composer recovery target');
  revokedComposer.ui.stop();
  const voiceHistory=boot();
  voiceHistory.originals.set("voice-original",{id:"voice-original",sequence:1,text:"",phase:"preparing",voice:{audio_sha256:"a"}});
  await voiceHistory.ui.refresh();
  voiceHistory.originals.set("voice-original",{id:"voice-original",sequence:1,preview:"A finalized automatic transcript",phase:"accepted",voice:{audio_sha256:"a",transcription:{capture_id:"voice-original"}}});
  await voiceHistory.ui.refresh();
  assert.equal(voiceHistory.nodes.get("#conversation-inputs").children[0].children[0].textContent,"Automatic voice transcript:\nA finalized automatic transcript","Preparing empty text cannot hide the later history transcript preview");
  // Text acknowledgements and committed mic transcripts must project even
  // while a different read is blocked, without a status POST or extra reader.
  const confirming=boot();
  confirming.originals.set('confirmed-voice',{id:'confirmed-voice',sequence:1,text:'',phase:'preparing',voice:{audio_sha256:'owned'}});
  confirming.originals.set('confirmed-text',{id:'confirmed-text',sequence:2,text:'Plain text original',phase:'queued'});
  await confirming.ui.refresh();
  const slowQuestions=confirming.holdRequests(),slowRefresh=confirming.ui.refresh();
  await slowQuestions.entered;
  confirming.originals.set('confirmed-voice',{id:'confirmed-voice',sequence:1,text:'Already committed transcript',phase:'accepted',voice:{audio_sha256:'owned',transcription:{capture_id:'confirmed-voice'}}});
  confirming.originals.set('confirmed-text',{id:'confirmed-text',sequence:2,text:'Plain text original',phase:'accepted'});
  try {
    await confirming.ui.refresh();
    await until(()=>confirming.nodes.get('#conversation-inputs').children.some(card=>card.children[0]?.textContent.includes('Already committed transcript')));
    const textCard=confirming.nodes.get('#conversation-inputs').children.find(card=>card.children[0]?.textContent==='Plain text original');
    assert.match(textCard.children[1].textContent,/Sent to your conversation/);
    assert.equal(confirming.statusReads.length,0);
    assert.equal(confirming.nativePosts.length,0);
  } finally {slowQuestions.release();await slowRefresh;confirming.ui.stop();}
  const routed=boot();
  routed.originals.set("routing-original",{id:"routing-original",text:"#Unknown Work",sequence:1,phase:"awaiting_target"});
  await routed.ui.refresh();
  const routeCard=routed.nodes.get("#conversation-inputs").children[0],routeBox=routeCard.children[3];
  assert.equal(routeBox.hidden,false);assert.equal(routeBox.children[0].value,"");
  assert.equal(routeBox.children[1].disabled,true,"Ambiguous routing requires an explicit choice");
  routeBox.children[0].value="t7";routeBox.children[0].handlers.change();
  const holdRoute=routed.holdRoute(),routePost=routeBox.children[1].handlers.click();await holdRoute.entered;
  // This GET starts after the POST but samples awaiting_target before commit.
  const oldSnapshot=routed.holdInputs(),oldRefresh=routed.ui.refresh();await oldSnapshot.entered;
  holdRoute.release();await routePost;
  assert.match(routeCard.children[1].textContent,/#Alpha: sent to this session/);
  oldSnapshot.release();await oldRefresh;
  assert.match(routeCard.children[1].textContent,/#Alpha: sent to this session/,
    "A later-started GET with null routing cannot erase a committed route");
  assert.equal(routeBox.hidden,true,"A committed selection must not reopen ambiguity");
  routeCard.children[2].children[2].handlers.click();
  routed.nodes.get("#conversation-message").value="Amend the selected work";
  await routed.nodes.get("#conversation-compose").handlers.submit({preventDefault(){}});
  const amendment=[...routed.originals.values()].at(-1);
  assert.deepEqual(JSON.parse(JSON.stringify(amendment.reply)),{source:"input:routing-original",revision:"a".repeat(64)},"Reply must carry the server source identity, never client target IDs");
  assert.equal(routed.nodes.get("#conversation-focus").hidden,true,"Accepted retention consumes one-message focus");
  const earlierPost=boot();earlierPost.routePhase("queued");
  earlierPost.originals.set("early-route",{id:"early-route",text:"#Unknown Held route",sequence:1,phase:"awaiting_target"});
  await earlierPost.ui.refresh();
  const earlyCard=earlierPost.nodes.get("#conversation-inputs").children[0],earlyBox=earlyCard.children[3];
  earlyBox.children[0].value="t7";earlyBox.children[0].handlers.change();
  const heldQueued=earlierPost.holdRoute(),queuedPost=earlyBox.children[1].handlers.click();await heldQueued.entered;
  await earlierPost.ui.refresh(); // newer observation arrives first, before route commit
  heldQueued.release();await queuedPost;
  assert.match(earlyCard.children[1].textContent,/#Alpha: saved; waiting for this session/);
  assert.equal(earlyBox.hidden,true,"An older-started queued route response still proves immutable destination selection");
  // Where the instruction stands decides what is said, not the route's phase.
  const routedEarly=earlierPost.originals.get("early-route");
  for(const [phase,stands,said] of [["cancelled",{status:"taken"},/sent to this session/],
    ["cancelled",{status:"queued"},/saved; waiting for this session/],["retained_unsent",{status:"cancelled"},/not sent; withdrawn/]]){
    earlierPost.originals.set("early-route",{...routedEarly,stands,routing:{...routedEarly.routing,phase}});
    await earlierPost.ui.refresh();
    assert.match(earlyCard.children[1].textContent,said);
  }
  earlierPost.originals.set("early-route",routedEarly);
  // Every status in every place that shows it, while the route's own phase says
  // each of the others.
  {
    const {STATUSES}=require("../dashboard/web/gateway-client.js");
    const said={
      taken:["sent to this session. Work may continue.","Received by the session"],
      carried:["received as context; not sent as a separate request.","Received as context; not sent as a separate request"],
      received:["sent to this session. Work may continue.","Received by the session"],
      queued:["saved; waiting for this session.","Saved · waiting for the session"],
      submitting:["sending to this session…","Sending to the session…"],
      steering:["sending to this session…","Waiting for the session to pick up this message"],
      retained_unsent:["saved; not sent.","Saved · waiting to send"],
      accepted:["sent to this session. Work may continue.","Received by the session"],
      uncertain:["delivery unconfirmed. Check status.","Saved · delivery unconfirmed"],
      rejected:[undefined,"Saved · the session did not receive this message"],
      cancelled:["not sent; withdrawn.","Saved · sending cancelled"],
      "a word of a later provider":["its status is not known here.","Saved · its status is not known here"],
    };
    assert.deepEqual(Object.keys(said).slice(0,-1).sort(),[...STATUSES].sort());
    const waiting=["queued","submitting","steering"],undelivered=["retained_unsent","uncertain","rejected"];
    const phases=STATUSES.slice(3),limit={window:null,resets_at:null},limited=/reached a limit/;
    for(const [word,[route,telegram]] of Object.entries(said))for(const phase of phases){
      const why=`${word} against ${phase}`,shown={},ui=boot(false,true,{companion:shown}),panel=boot(),stands={status:word,local_turn:null};
      const original={id:"placed",text:"Placed",sequence:1,phase:"routed",stands,binding:"fixture",recoveries:[{instruction:"i-placed",label:"Alpha"}],
        routing:{target:{thread_id:7},label:"Alpha",instruction:"i-placed",phase}};
      const written={id:"telegram:7",text:"Written there",preview:"Written there",phase:"completed",portable_phase:phase,instruction:"i-telegram",stands,
        sequence:7,capture_order:7,received_at:"2024-01-01T00:00:05.500Z",origin_kind:"telegram",read_only:true};
      ui.originals.set("placed",original);ui.telegramOriginals.set("telegram:7",written);panel.originals.set("placed",original);
      await ui.ui.refresh();await panel.ui.refresh();
      const lane=ui.nodes.get("#conversation-timeline").children;
      const card=lane.find(c=>c.dataset.timelineKey==="input:placed"),there=lane.find(c=>c.dataset.timelineKey==="input:telegram:7");
      const status=card.children.find(c=>c.className==="reply-status"),text=status.textContent;
      if(route)assert.equal(text,"#Alpha: "+route,why);else assert.match(text,/^#Alpha: /,why);
      const bubble=there.children.find(c=>c.className==="reply-status");
      assert.equal(bubble.textContent,telegram,why);
      const inside=(from,test)=>{for(const child of from.children||[]){if(test(child))return child;const found=inside(child,test);if(found)return found;}};
      const saved=panel.nodes.get("#conversation-inputs").children[0];
      assert.equal(saved.children[1].textContent,text,"Your messages: "+why);
      const path=inside(saved,n=>n.className==="routing-trace");
      path.open=true;await path.children[3].handlers.click();
      assert.equal(path.children[2].children[1].children[1].textContent,text,"Routing path: "+why);
      const retry=inside(saved,n=>n.textContent==="Try again with #Alpha");
      assert.equal(!!retry,word==="retained_unsent","Recovery: "+why);
      assert.equal(shown.routing,waiting.includes(word),"Activity: "+why);
      // Why it was not delivered is told only while it stands undelivered.
      for(const [notice,reason] of [[{native_tool_declined:false,subscription_limit:limit},limited],[{subscription_limit:null,native_tool_declined:true},/session ended without a reply/]]){
        ui.originals.set("placed",{...original,routing:{...original.routing,...notice}});
        ui.telegramOriginals.set("telegram:7",{...written,...notice});await ui.ui.refresh();
        for(const [now,plain] of [[status.textContent,text],[bubble.textContent,telegram]])
          if(undelivered.includes(word))assert.match(now,reason,"Notice: "+why);else assert.equal(now,plain,"Notice: "+why);
      }
      ui.ui.stop();panel.ui.stop();
    }
    // A recording's confirmation is a read like any other.
    for(const [phase,status,said] of [["cancelled","taken",/sent to this session/],["retained_unsent","carried",/received as context/]]){
      const voice=boot(false,false,{capture:true});await voice.ui.refresh();
      voice.capturedInput({id:"spoken",text:"Spoken",binding:"fixture",phase:"routed",sequence:1,voice:{},instructions:{"i-spoken":{status}},
        routing:{target:{thread_id:7},label:"Alpha",instruction:"i-spoken",phase}});
      assert.match(voice.nodes.get("#conversation-inputs").children[0].children[1].textContent,said);voice.ui.stop();
    }
    // What the routing path reads changes the whole message, not only its text.
    {
      const read=boot(),held={id:"held",text:"Held",binding:"fixture",sequence:1,phase:"routed",stands:{status:"retained_unsent"},
        recoveries:[{instruction:"i-held",label:"Alpha"}],routing:{target:{thread_id:7},label:"Alpha",instruction:"i-held",phase:"retained_unsent"}};
      read.originals.set("held",held);await read.ui.refresh();
      const card=read.nodes.get("#conversation-inputs").children[0],deep=(from,test)=>{for(const n of from.children||[]){if(test(n))return n;const found=deep(n,test);if(found)return found;}};
      const again=deep(card,n=>n.textContent==="Try again with #Alpha");assert.equal(again.hidden,false);
      read.originals.set("held",{...held,stands:{status:"carried"}});
      const path=deep(card,n=>n.className==="routing-trace");path.open=true;await path.children[3].handlers.click();
      assert.match(card.children[1].textContent,/received as context/);
      assert.equal(again.hidden,true,"Nothing is left to try again");read.ui.stop();
    }
    // A message without a direct route: each place it could be tried again
    // with stands for itself.
    {
      const sent=boot(),recoveries=[{instruction:"i-one",label:"Alpha"},{instruction:"i-two",label:"Beta"}];
      const say=async(one,two)=>{sent.originals.set("sent",{id:"sent",text:"Sent",binding:"fixture",sequence:1,phase:"accepted",recoveries,
        instructions:{"i-one":{status:one},"i-two":{status:two}}});await check.handlers.click();};
      sent.originals.set("sent",{id:"sent",text:"Sent",binding:"fixture",sequence:1,phase:"accepted",recoveries});await sent.ui.refresh();
      const card=sent.nodes.get("#conversation-inputs").children[0],deep=(from,test)=>{for(const n of from.children||[]){if(test(n))return n;const found=deep(n,test);if(found)return found;}};
      const again=deep(card,n=>n.textContent==="Try again with #Alpha"),check=deep(card,n=>/^Check/.test(n.textContent)&&n.handlers?.click);
      await say("retained_unsent","retained_unsent");assert.equal(again.textContent,"Try again with #Alpha");
      await say("carried","retained_unsent");assert.equal(again.hidden,false);assert.equal(again.textContent,"Try again with #Beta","The other one still waits");
      const path=deep(card,n=>n.className==="routing-trace");path.open=true;
      sent.originals.set("sent",{...sent.originals.get("sent"),instructions:{"i-two":{status:"carried"}}});await path.children[3].handlers.click();
      assert.equal(again.hidden,true,"The routing path alone says it");
      await say("carried","taken");assert.equal(again.hidden,true);
      await again.handlers.click();assert.equal(sent.recoveryPosts.length,0,"Nothing is sent again");
      sent.ui.stop();
    }
    // A read that started earlier and ends later does not undo a newer one.
    const late=boot(),routing={target:{thread_id:7},label:"Alpha",instruction:"i-late",phase:"queued"};
    late.originals.set("late",{id:"late",text:"Late",sequence:1,phase:"routed",routing,stands:{status:"queued"}});
    await late.ui.refresh();
    const old=late.holdInputs("before"),slow=late.ui.refresh();await old.entered;
    late.originals.set("late",{id:"late",text:"Late",sequence:1,phase:"routed",routing,instructions:{"i-late":{status:"carried"}}});
    const lateCard=late.nodes.get("#conversation-inputs").children[0];
    const check=[];(function visit(n){if(/^Check/.test(n?.textContent||"")&&n.handlers?.click)check.push(n);n?.children?.forEach(visit);})(lateCard);
    await check[0].handlers.click();
    assert.match(lateCard.children[1].textContent,/received as context/);
    old.release();await slow;
    assert.match(lateCard.children[1].textContent,/received as context/,"The older read changes nothing");
    late.ui.stop();
  }
  // Only the lookup reads a route's own phase to say where an original stands:
  // the rest are the merges of a card's snapshots, which decide what is kept.
  {
    const own=/(?:\brout(?:e|ing)|\bcontrol|\br)\??\.phase\b|transport_phase|portable_phase|["']phase["']\s*\]|\binstructions\??\.(?:get|\[)/;
    const allowed={
      "gateway-client.js":["return route?.transport_phase ?? route?.phase;"],
      "integrator-stream.js":["const now = instructions.get(original.instruction);","const known = instructions.get(id);",/^if \(phase && \(waiting \|\| SETTLED_LABELS\.has\(phase\)\)\) original\.portable_phase = phase;$/],
      "session-workspace.js":["const delivery=portableDeliveryText(item.portable_phase,item.native_tool_declined,item.subscription_limit);"],
      "conversation.js":["const known=instructions.get(id);",
        "const statusOf=route=>gatewayClient().status(instructions.get(route?.instruction),route);",
        "const route={instruction:value.instruction,phase:value.portable_phase};",
        'box.children[2].textContent=portableDeliveryText(item.portable_phase)??"";',
        /^const phaseText = value => .* telegramText\(value\) \?\? portableDeliveryText\(writtenOf\(value\.id\)\?\.portable_phase\) \?\? retainedText\(value\.phase\) :/,
        /^if\(value\.routing && \(!card\.value\.routing \|\| \(value\.routing\.phase==="accepted" && /,
        /^else if\(card\.value\.routing\.phase==="accepted"\)value=/],
    };
    const found=[];
    for(const file of fs.readdirSync("dashboard/web").filter(name=>name.endsWith(".js")))
      for(const line of fs.readFileSync("dashboard/web/"+file,"utf8").split("\n").map(text=>text.trim().replace("window.GatewayClientV1.status(value.instructions?.[route.instruction],route)","")))
        if(own.test(line)&&!line.startsWith("//")&&!(allowed[file]||[]).some(rule=>rule.test?rule.test(line):rule===line))found.push(file+": "+line.slice(0,160));
    assert.deepEqual(found,[],"Use the lookup (GatewayClientV1.status)");
  }
  assert.equal(earlyCard.children[2].children[2].hidden,false,"The retained route also carries its reply source");
  const monitor=boot();monitor.originals.set('monitor-original',{id:'monitor-original',text:'Correct Alpha',sequence:1,phase:'accepted'});
  await monitor.ui.refresh();
  const monitorCard=monitor.nodes.get('#conversation-inputs').children[0],trace=monitorCard.children[6];
  trace.open=true;await trace.children[3].handlers.click();
  assert.equal(trace.children[2].children[0].children[1].textContent,'Correct Alpha');
  const traceStep=trace.children[2].children[1];
  assert.match(traceStep.children[0].textContent,/#Alpha · Correction/);
  assert.equal(traceStep.children[3].textContent,'Exact correction <script>literal</script>');
  assert.equal(monitor.requests.filter(r=>r.trace).length,1);
  assert.equal(monitor.requests.find(r=>r.trace).body,undefined,'Trace reads cannot submit or retry an input');
  assert.equal(monitor.originals.size,1);
  const paginated=boot();paginated.originals.set('long-trace',{id:'long-trace',text:'Complete immutable original',longTrace:true,sequence:1,phase:'accepted'});
  await paginated.ui.refresh();const longPath=paginated.nodes.get('#conversation-inputs').children[0].children[6];
  longPath.open=true;await longPath.children[3].handlers.click();
  const longOriginal=longPath.children[2].children[0];assert.equal(longOriginal.children[1].textContent,'Co');
  await longOriginal.children[2].handlers.click();assert.equal(longOriginal.children[1].textContent,'Complete immutable original');
  await paginated.ui.refresh();assert.equal(longPath.children[2].children[0].children[1].textContent,'Complete immutable original','Read-only refresh preserves expanded immutable text');
  const mixed=boot();
  mixed.originals.set('app-order',{id:'app-order',text:'App between Telegram captures',phase:'accepted',sequence:1,capture_order:2});
  for(let n=1;n<=10;n++)mixed.telegramOriginals.set(`telegram:${n}`,{id:`telegram:${n}`,text:`Telegram original ${n}`,preview:`Telegram original ${n}`,phase:'completed',sequence:n,capture_order:n===1?1:n+1,voice:n===3?{phase:'committed'}:null,origin_kind:'telegram',read_only:true});
  mixed.nodes.get('#conversation-sent').open=true;await mixed.ui.refresh();
  assert.equal(mixed.nodes.get('#conversation-inputs').children.length,9);
  const mixedCards=mixed.nodes.get('#conversation-inputs').children;
  assert.equal(mixedCards.length,9);
  assert.deepEqual(mixedCards.map(card=>Number(card.dataset.sequence)),[11,10,9,8,7,6,5,4,2]);
  const telegramCard=mixedCards.find(card=>card.children[0].textContent.includes('Telegram original 3'));
  assert.match(telegramCard.children[0].textContent,/Automatic voice transcript/);
  assert.equal(telegramCard.children[2].children[0].hidden,true,'Telegram originals expose no UUID status action');
  assert.equal(telegramCard.children[3].hidden,true,'Inspection cannot choose another destination for a Telegram original');
  const telegramPath=telegramCard.children[6];telegramPath.open=true;await telegramPath.children[3].handlers.click();
  assert.equal(telegramPath.children[2].children[0].children[1].textContent,'Telegram original 3');
  mixed.telegramOriginals.set('telegram:11',{id:'telegram:11',text:'New Telegram ingress',phase:'completed',sequence:11,capture_order:12,origin_kind:'telegram',read_only:true});
  await mixed.ui.refresh();assert.equal(mixed.nodes.get('#conversation-inputs').children[0].children[0].textContent,'New Telegram ingress');
  assert(mixed.requests.filter(r=>r.telegram||r.trace).every(r=>r.body===undefined),'All observation requests remain GET only');
  const png=Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jGQAAAABJRU5ErkJggg==','base64');
  const imageOptions={fileAccess:true,artifactBytes:png,artifactMime:'application/octet-stream'},imageClient=boot(false,false,imageOptions);
  const imageFile={id:'12345678-1234-5678-9876-123456789abc',name:'drawing.png',sha256:require('node:crypto').createHash('sha256').update(png).digest('hex'),bytes:png.length,available:true};
  imageClient.overrideSource(8,{artifacts:[imageFile]});await imageClient.ui.refresh();
  const imageCard=imageClient.nodes.get('#conversation-answers').children.find(card=>card.dataset.sequence==='8');
  await imageCard.children[5].children[1].children[2].handlers.click();
  assert.match(imageCard.children[5].children[2].src,/^blob:/);assert.equal(imageCard.children[5].children[2].alt,'drawing.png');
  assert.equal(imageCard.children[5].children[1].children[1].textContent,'Image verified');
  await imageCard.children[5].children[1].children[2].handlers.click();
  assert.equal(imageCard.children[5].children.length,2,'Closing an image removes its inline preview');
  imageOptions.fileAccess=false;await imageClient.ui.refresh();assert.equal(imageCard.children[5].hidden,true,'Revocation removes inline access');
  const unsafeBytes=Buffer.from('<svg xmlns="http://www.w3.org/2000/svg"><script>bad()</script></svg>');
  const unsafe=boot(false,false,{fileAccess:true,artifactBytes:unsafeBytes,artifactMime:'image/png'});
  unsafe.overrideSource(8,{artifacts:[{...imageFile,bytes:unsafeBytes.length,sha256:require('node:crypto').createHash('sha256').update(unsafeBytes).digest('hex')}]});await unsafe.ui.refresh();
  const unsafeCard=unsafe.nodes.get('#conversation-answers').children.find(card=>card.dataset.sequence==='8');
  await unsafeCard.children[5].children[1].children[2].handlers.click();
  assert.equal(unsafeCard.children[5].children.length,2,'A misleading image MIME/name cannot inline active content');
  assert.match(unsafeCard.children[5].children[1].children[1].textContent,/cannot be shown/);
  const fileOptions={fileAccess:true},fileClient=boot(false,false,fileOptions);
  fileClient.overrideSource(8,{artifact_status:'running',artifacts:[]});
  await fileClient.ui.refresh();
  const fileCard=fileClient.nodes.get('#conversation-answers').children.find(card=>card.dataset.sequence==='8');
  assert.match(fileCard.children[5].children[1].textContent,/Preparing files/);
  const file={id:'12345678-1234-5678-9876-123456789abc',name:'native-output.txt',sha256:require('node:crypto').createHash('sha256').update('Actual fixture file').digest('hex'),bytes:19,available:true};
  fileClient.overrideSource(8,{artifact_status:'done',artifacts:[file]});await fileClient.ui.refresh();
  await fileCard.children[5].children[1].children[0].handlers.click();
  assert.equal(fileCard.children[5].children[1].children[1].textContent,'Download ready');
  fileClient.overrideSource(8,{artifact_status:'partial',artifacts:[{...file,available:false}]});await fileClient.ui.refresh();
  assert.match(fileCard.children[5].children[1].textContent,/could not be prepared/);
  assert.equal(fileCard.children[5].children[2].children[0].disabled,true);
  fileOptions.fileAccess=false;await fileClient.ui.refresh();assert.equal(fileCard.children[5].hidden,true);
  fileOptions.fileAccess=true;fileClient.overrideSource(8,{artifact_status:'running',artifacts:[]});
  fileOptions.artifacts={items:[{...file,native_source:'native:8'}],jobs:[{native_source:'native:8',phase:'done'}]};
  await fileClient.ui.refresh();
  assert.equal(fileCard.children[5].children[1].children[0].disabled,false,'Late global file metadata must update an already-seen reply');
  assert.equal(fileCard.children[5].children[1].children[0].textContent,'↓ native-output.txt');
  {
    const f=boot(false,true),task={id:'a'.repeat(32),binding:'fixture',revision:'b'.repeat(64),state:'pending',kind:'task',title:'Observe the result',label:'#Alpha',body:'Tell us what you observed.',preview:'Tell us what you observed.',read_only:true};
    f.humanTasks.set(task.id,task);await f.ui.refresh();
    const card=f.nodes.get('#conversation-task-cards').children[0];
    await card.children.find(n=>n.textContent==='Read action').handlers.click();
    const reply=card.children.find(n=>n.textContent==='Reply in conversation');
    f.nodes.get('#conversation-message').value='Keep this draft';reply.handlers.click();
    assert.equal(f.nodes.get('#conversation-message').value,'Keep this draft');
    f.nodes.get('#conversation-message').value='';reply.handlers.click();
    f.nodes.get('#conversation-message').value='Here is what I observed';
    await f.nodes.get('#conversation-compose').handlers.submit({preventDefault(){}});
    const original=[...f.originals.values()].at(-1);
    assert.equal(original.text,'Here is what I observed');
    assert.equal(original.reply.source,'task:'+task.id);assert.equal(original.reply.revision,task.revision);assert.equal(original.reply.context_only,true);
  }
  const viewer=boot(true);
  viewer.originals.set('view-only',{id:'view-only',text:'#Missing Inspect only',sequence:1,phase:'awaiting_target',binding:'fixture'});
  await viewer.ui.refresh();
  const viewCard=viewer.nodes.get('#conversation-inputs').children[0];
  assert.equal(viewCard.children[3].hidden,true,'Read-only viewer cannot resolve a pending route');
  assert.equal(viewCard.children[2].children[0].hidden,true);
  assert.equal(viewer.nodes.get('#conversation-message').disabled,true);
  viewer.nodes.get('#conversation-message').value='Do not send';
  await viewer.nodes.get('#conversation-compose').handlers.submit({preventDefault(){}});
  assert.equal(viewer.originals.size,1);
  console.log("Conversation UI: paced/cancelable speech, question priority/expiry, TTS recovery, reconnect silence, history/routing, stale evidence, original-input recovery and native requests passed (zero model calls).");
})().catch(error => { console.error(error); process.exitCode = 1; });

// Progressive media transport: prove first append precedes completion, and that
// corruption/Stop cannot append later bytes. No browser/audio device is opened.
(async()=>{
  const crypto=require('node:crypto').webcrypto;
  const until=async fn=>{for(let n=0;n<200;n++){if(fn())return;await new Promise(r=>setTimeout(r,5));}throw Error('Stream fixture state not ready');};
  const hash=async raw=>Buffer.from(await crypto.subtle.digest('SHA-256',raw)).toString('hex');
  async function setup(){
    let latest,revoked=0;
    class Events{constructor(){this.events=new Map();}addEventListener(name,fn){this.events.set(name,fn);}fire(name){this.events.get(name)?.();}}
    class Media extends Events{
      static isTypeSupported(value){return value==='audio/mpeg';}
      constructor(){super();this.readyState='closed';this.appended=[];this.ahead=0;latest=this;}
      addSourceBuffer(){const buffer=new Events();this.sourceBuffer=buffer;buffer.buffered={length:1,start:()=>0,end:()=>this.ahead};buffer.updating=false;buffer.appendBuffer=raw=>{buffer.updating=true;this.appended.push(raw);queueMicrotask(()=>{buffer.updating=false;buffer.fire('updateend');});};buffer.abort=()=>{};return buffer;}
      endOfStream(){this.readyState='ended';}
      open(){this.readyState='open';this.fire('sourceopen');}
    }
    const window={MediaSource:Media},context={window,URL:{createObjectURL:()=> 'blob:synthetic-stream',revokeObjectURL(){revoked++;}},crypto,Uint8Array,TextDecoder,Blob,setTimeout,clearTimeout,atob,Error,Promise};
    vm.runInNewContext(fs.readFileSync('dashboard/web/speech-stream.js','utf8'),context);
    let controller;const response=new Response(new ReadableStream({start(value){controller=value;}}));
    const abort=new AbortController(),stream=window.SpeechStream.open(response,abort.signal);latest.open();
    const send=value=>controller.enqueue(new TextEncoder().encode(JSON.stringify(value)+'\n'));
    return {stream,media:latest,send,abort,close:()=>controller.close(),revoked:()=>revoked};
  }
  const raw=new TextEncoder().encode('synthetic encoded audio');
  const audio={type:'audio',sequence:0,data:Buffer.from(raw).toString('base64'),sha256:await hash(raw)};
  const end={type:'end',audio_bytes:raw.length,audio_sha256:await hash(raw)};
  const first=await setup();first.send(audio);await until(()=>first.media.appended.length===1);
  assert.equal(first.media.readyState,'open','First audio appended before terminal result');
  first.send({...end,alignment:{offset:240,words:[[240,244,0,200],[245,246,400,600]]}});first.close();assert.equal((await first.stream.done).complete,true);await until(()=>first.media.readyState==='ended');
  assert.equal(first.stream.position(.3),244);assert.equal(first.stream.position(.7),246);assert.equal(first.stream.position(.1),240,'Backward seek follows actual current media time');
  const reserve=await setup();reserve.send(audio);await until(()=>reserve.media.appended.length===1);
  let audible=false;const ready=reserve.stream.ready(0).then(()=>{audible=true;});
  await new Promise(r=>setImmediate(r));assert.equal(audible,false,'Tiny first fragment cannot make progressive speech audible');
  reserve.media.ahead=1.3;reserve.media.sourceBuffer.fire('updateend');await ready;
  assert.equal(audible,true);assert.equal(reserve.media.readyState,'open','Buffered playback can start before synthesis completes');
  reserve.send(end);reserve.close();await reserve.stream.done;
  const cancelledReady=await setup();cancelledReady.send(audio);await until(()=>cancelledReady.media.appended.length===1);
  const cancelledWait=cancelledReady.stream.ready();cancelledReady.abort.abort();
  await assert.rejects(cancelledWait,/closed/);await cancelledReady.stream.done;
  const decoder=await setup();let decoderErrors=0;decoder.stream.onDecoderError(()=>decoderErrors++);
  decoder.media.readyState='open';decoder.media.addSourceBuffer=()=>{throw Error('Synthetic decoder unavailable');};decoder.media.fire('sourceopen');
  decoder.send(audio);decoder.send(end);decoder.close();const retained=await decoder.stream.done;
  assert.equal(decoderErrors,1);assert(retained.complete&&retained.blob.size===raw.length,'Decoder failure retains only fully verified bytes for local fallback');decoder.stream.cancel();
  const unavailable=await setup();unavailable.send(audio);unavailable.send({...end,alignment:{offset:0,words:[[0,1,200,100]]}});unavailable.close();assert.equal((await unavailable.stream.done).complete,true);assert.equal(unavailable.stream.position(1),undefined,'Bad optional timing does not break successful audio');unavailable.stream.cancel();
  const bad=await setup();bad.send({...audio,sha256:'0'.repeat(64)});const failure=await bad.stream.done;
  assert.equal(failure.blob,undefined,'Incomplete or corrupt transport never supplies local fallback media');
  assert.equal(failure.complete,false);assert.equal(bad.media.appended.length,0,'Corrupt audio is never appended');
  const stopped=await setup();stopped.send(audio);stopped.abort.abort();await stopped.stream.done;
  assert.equal(stopped.media.appended.length,0,'Stop owns late hash/decode completion');assert.equal(stopped.revoked(),1);
  const broken=await setup();broken.send(audio);broken.close();assert.equal((await broken.stream.done).complete,false,'EOF without terminal result stays incomplete');
  first.stream.cancel();assert.equal(first.revoked(),1);
  console.log('Progressive speech transport: first append, exact framing/integrity, terminal completion, cancellation and incomplete EOF passed.');
})().catch(error=>{console.error(error);process.exitCode=1;});

// Input preparation uses the target selected before any asynchronous attachment
// work, and ordinary voice reads the same selection seam before permission.
(async()=>{
  const workspace={selected:{source:'session:7',revision:'a'.repeat(64)},active:true,valid:true,
    capture(){return {reference:JSON.parse(JSON.stringify(this.selected))};},canSend(){return this.valid;},
    refresh(){},syncAudio(){},reset(){}};
  let release,entered;const preparing=new Promise(resolve=>{entered=resolve;});
  const fixture=boot(false,true,{capture:true,workspace,visualCapture:()=>{entered();return new Promise(resolve=>{release=resolve;});}});
  await fixture.ui.refresh();
  const voice=fixture.microphoneSelection();assert.equal(voice.reference.source,'session:7');
  const draft=fixture.nodes.get('#conversation-message'),form=fixture.nodes.get('#conversation-compose');draft.value='An input frozen before attachment work';
  const sending=form.requestSubmit();await preparing;
  workspace.selected={source:'session:8',revision:'b'.repeat(64)};workspace.hooks.onTarget();
  assert.equal(voice.reference.source,'session:7','A later pin cannot mutate a captured voice target');
  release(undefined);await sending;
  assert.equal([...fixture.originals.values()].at(-1).reply.source,'session:7');
  assert.equal(fixture.microphoneSelection().reference.source,'session:8','Current pin survives the earlier send');
  workspace.valid=false;draft.value='Must not fall back to integration';const count=fixture.originals.size;
  await form.requestSubmit();assert.equal(fixture.originals.size,count);assert.match(fixture.nodes.get('#conversation-send-state').textContent,/Select your session again/);
  fixture.ui.stop();console.log('Workspace Conversation input: frozen text/voice targets across attachment preparation and stale-pin refusal passed.');
})().catch(error=>{console.error(error);process.exitCode=1;});

// A slow general timeline must not block the selected-session reader.
(async()=>{
  const started=[];
  const options={workspace:{refresh:binding=>started.push(binding),reset(){},syncAudio(){},pinState(){},capture(){}}};
  const f=boot(false,true,options);
  await f.ui.refresh();
  assert.deepEqual(started,['fixture']);
  let release,entered;
  const observing=new Promise(resolve=>{entered=resolve;});
  options.beforeTimeline=()=>{
    delete options.beforeTimeline;
    entered();
    return new Promise(resolve=>{release=resolve;});
  };
  const pending=f.ui.refresh();
  await observing;
  assert.deepEqual(started,['fixture','fixture'],'Workspace refresh begins even while the general timeline is blocked');
  release();await pending;
  assert.equal(started.length,2,'Each refresh reads the same binding once');
  f.ui.stop();
})().catch(error=>{console.error(error);process.exitCode=1;});

// Matrix originals and own response intents remain attributed, refreshable and contextual.
(async()=>{
  const f=boot(false,true);const id='matrix-inbox:11111111-1111-4111-8111-111111111111';
  f.overrideSource(8,{id,kind:'matrix_inbox',label:'Matrix · incoming · Eko',direction:'incoming',source_author:{being_ref:'signed-eko',embodiment_id:'signed-body'},preview:'A retained peer question.',revision:'a'.repeat(64),text_characters:25});
  f.overrideSource(7,{id:'matrix-response:11111111-1111-4111-8111-111111111111',kind:'matrix_response',label:'Matrix · outgoing',direction:'outgoing',preview:'An own response.',revision:'b'.repeat(64),handling:{phase:'uncertain'},parent_message_id:'11111111-1111-4111-8111-111111111111'});
  const echo='matrix-inbox:22222222-2222-4222-8222-222222222222';f.overrideSource(6,{id:echo,kind:'matrix_inbox',direction:'outgoing',preview:'An own response.',revision:'d'.repeat(64)});
  await f.ui.refresh();const cards=f.nodes.get('#conversation-timeline').children;
  const incoming=cards.find(c=>c.dataset.sourceId===id),outgoing=cards.find(c=>c.dataset.sourceId?.startsWith('matrix-response:'));
  assert(incoming);assert(outgoing);assert.equal(incoming.children[1].textContent,"Received");assert.equal(outgoing.children[1].textContent,"Delivery not confirmed");
  assert.match(incoming.children.find(c=>c.children?.[0]?.textContent==='Matrix details').children[1].textContent,/signed-eko/);
  const reply=incoming.children[3].children[2];assert.equal(reply.hidden,false);await reply.handlers.click();
  f.nodes.get('#conversation-message').value='Let us discuss this Matrix message';await f.nodes.get('#conversation-compose').handlers.submit({preventDefault(){}});
  const original=[...f.originals.values()].at(-1);assert.equal(original.reply.source,id);assert.equal(original.reply.context_only,true);
  f.overrideSource(7,{id:'matrix-response:11111111-1111-4111-8111-111111111111',kind:'matrix_response',label:'Matrix · outgoing',direction:'outgoing',preview:'An own response.',revision:'c'.repeat(64),handling:{phase:'recipient_copy_proved',outcome:{message_id:'22222222-2222-4222-8222-222222222222'}}});
  await f.ui.refresh();assert.equal(outgoing.children[1].textContent,"Delivered");assert.equal(cards.filter(c=>c.dataset.sourceId?.startsWith('matrix-response:')).length,1);
  assert(!f.nodes.get('#conversation-timeline').children.some(c=>c.dataset.sourceId===echo),'A native own-copy and observed response receipt must not duplicate speech');
  f.ui.stop();console.log('Matrix Conversation: attribution, delivery uncertainty refresh and context-only human discussion passed.');
})().catch(error=>{console.error(error);process.exitCode=1;});

// The general of a being that is only in the app, from the stream to the page: a
// voice message has its one card, which says how far it went, and what Gateway shows
// for the new core is drawn once beside the replies that have a card of their own.
(async()=>{
  const IntegratorStream=require("../dashboard/web/integrator-stream.js");
  const options={workspace:{refresh(){},reset(){},syncAudio(){},pinState(){},capture(){}}},f=boot(false,true,options),events=[];
  const lane=f.nodes.get('#conversation-timeline'),id='77777777-1111-4111-8111-111111111111';
  f.originals.set(id,{id,sequence:90,capture_order:900,phase:'journaled',voice:true,text:'Spoken',preview:'Spoken',received_at:'2024-01-01T00:03:00.000Z',native_binding_current:true});
  await f.ui.refresh();
  const add=(kind,source,key,text,doc)=>events.push({seq:events.length+1,topic:'entry',kind,source,key,at:`2024-01-01T00:03:0${events.length+1}.000Z`,text,doc});
  const told=async()=>{
    const stream=IntegratorStream.create({api:async()=>({schema:'daimon.gateway-stream/v1',items:events,instructions:{},before:1,after:events.length,earlier:false,more:false})});
    await stream.initial();options.workspace.hooks.onEntry(stream.core('entry',240));
  };
  const voice=()=>lane.children.filter(box=>box.dataset.inputId===id||box.children[1].textContent==='Spoken').map(box=>[box.dataset.inputId,box.dataset.receipt]);
  const drawn=()=>lane.children.filter(box=>box.dataset.event).map(box=>box.children[1].textContent),native=()=>lane.children.filter(box=>/^native:/.test(box.dataset.sourceId)).length;
  const cards=native();assert(cards>0);
  add('original','conversation_inputs',id,'',{channel:'conversation',role:'human',input_id:id,phase:'preparing',voice:true});add('status','conversation_inputs',id+':retained','Spoken',{input_id:id,phase:'retained'});
  await told();assert.deepEqual(voice(),[[id,undefined]]);
  const phase=(name,doc)=>add('status','core_originals','o-1:'+name,null,{input_id:'o-1',event_id:id,phase:name,local_turn:'t-1',...doc});
  add('status','core_turns','t-1:running',null,{local_turn:'t-1',status:'running'});phase('accepted');
  await told();assert.deepEqual(voice(),[[id,'working']]);
  // One reply has a card of its own; the answer to this one is a notice.
  add('reply','interaction_native_messages','n','Reply 8',{local_turn:8,internal:false});
  add('reply','audit_log','5','I heard you',{kind:'original_notice',notice:true});add('status','core_turns','t-1:completed',null,{local_turn:'t-1',status:'completed'});phase('answered',{published:true});
  for(let n=0;n<2;n++){await told();await f.ui.refresh();assert.deepEqual(voice(),[[id,'done']]);assert.deepEqual(drawn(),['I heard you']);assert.equal(native(),cards);}
  options.workspace.hooks.onEntry([]);assert.deepEqual([voice(),drawn()],[[[id,undefined]],[]],'Without access nothing of it stays');
  f.ui.stop();console.log('Conversation: the general of a being that is only in the app.');
})().catch(error=>{console.error(error);process.exitCode=1;});

// A peer's message is one card, by the id of its message, though both Gateway's
// presentation and the stream of the new core have it, whichever comes first.
(async()=>{
  const IntegratorStream=require("../dashboard/web/integrator-stream.js");
  const uuid=n=>`${String(n).repeat(8)}-1111-4111-8111-111111111111`,words='The tide is at nine.';
  // A mail, the answer to a request, one that only the stream has, with the same words, and a Tribu request.
  const inbox={id:'matrix-inbox:'+uuid(1),kind:'matrix_inbox',label:'Matrix · incoming · Fixture',direction:'incoming',preview:words,revision:'a'.repeat(64)};
  const result={id:'matrix:'+uuid(2),kind:'matrix_result',label:'#fixture',preview:words,revision:'b'.repeat(64),current:true,native_binding_current:true};
  const core=(seq,key,doc,text=words)=>({seq,kind:'original',source:'core_originals',key,at:`2024-01-01T00:02:0${seq}.000Z`,text,doc:{channel:'matrix',role:'peer',engine:'new',...doc}});
  const mail=n=>core(n,'matrix:'+uuid(n),{author:'dm:being:v1:'+'B'.repeat(43),message_id:uuid(n)});
  const events=[mail(1),mail(2),mail(3),core(4,'o-1',{author:'tribe-member',input_id:'o-1'})];
  // An answer that the general read with its own tools: Gateway has it, the stream has no row of it.
  const unwritten={...result,id:'matrix:'+uuid(5),label:'#only its card',revision:'c'.repeat(64)};
  const alone=['stream:3','stream:4'],both=[inbox.id,result.id,unwritten.id,...alone].sort();
  for(const first of ['the presentation','the stream','the stream alone']){
    const options={workspace:{refresh(){},reset(){},syncAudio(){},pinState(){},capture(){}}},f=boot(false,true,options);
    const lane=f.nodes.get('#conversation-timeline'),drawn=()=>lane.children.map(box=>box.dataset.event??box.dataset.sourceId).filter(id=>/^(stream|matrix)/.test(id)).sort();
    const present=()=>{f.overrideSource(8,inbox);f.overrideSource(7,result);f.overrideSource(6,unwritten);return f.ui.refresh();};
    const told=()=>options.workspace.hooks.onEntry(IntegratorStream.thread(events));
    if(first==='the presentation'){await present();assert.deepEqual(drawn(),[inbox.id,result.id,unwritten.id].sort());told();}
    else{
      if(first==='the stream alone')await f.ui.refresh();
      told();
      if(first==='the stream alone'){assert.deepEqual(drawn(),['stream:1','stream:2','stream:3','stream:4']);f.ui.stop();continue;}
      await present();
    }
    assert.deepEqual(drawn(),both,first+' first');
    // Read again, on both sides.
    told();await f.ui.refresh();assert.deepEqual(drawn(),both,first+' first, read again');
    for(const source of [inbox,result,unwritten]){
      const card=lane.children.find(box=>box.dataset.sourceId===source.id),reply=card.children[3].children[2];
      assert.equal(card.children[0].textContent,source.label,'Its card says whose it is');assert.equal(reply.hidden,false,'It is answered from its card');await reply.handlers.click();
      f.nodes.get('#conversation-message').value='Let us discuss it';await f.nodes.get('#conversation-compose').handlers.submit({preventDefault(){}});
      const sent=[...f.originals.values()].at(-1);assert.deepEqual([sent.reply.source,sent.reply.context_only],[source.id,true]);
    }
    f.ui.stop();
  }
  console.log('Matrix Conversation: one card for each message of a peer, in both orders.');
})().catch(error=>{console.error(error);process.exitCode=1;});

// Ordinary visibility speech stays untouched; technical receipt notes are opt-in.
(async()=>{
  const f=boot(false,true),id='matrix-publication:33333333-3333-4333-8333-333333333333';
  f.overrideSource(8,{id,kind:'matrix_visibility',label:'Communication record',preview:'Eko: An attributed ordinary message.',revision:'e'.repeat(64),text_characters:36,publication_id:'33333333-3333-4333-8333-333333333333',publication_resource:'selected-surface',publication_request_sha256:'f'.repeat(64),part_index:0,part_count:1,verification:'Committed owner-local visibility publication.'});
  const technical='matrix-publication:44444444-4444-4444-8444-444444444444';
  const raw='dm:being:v1:fixture-origin/embodiment:11111111-1111-4111-8111-111111111111 → dm:identity:v1:fixture-recipient\n\nIntegridad: ok — TEST-29';
  f.overrideSource(7,{id:technical,kind:'matrix_visibility',label:'Communication record',preview:raw,revision:'d'.repeat(64),text_characters:raw.length,part_index:0,part_count:1});
  await f.ui.refresh();
  assert(!f.nodes.get('#conversation-timeline').children.some(c=>c.dataset.sourceId===technical));
  const saved=f.nodes.get('#conversation-results').children.find(c=>c.dataset.sourceId===technical);
  assert(saved);assert.equal(saved.children[2].textContent,raw);
  assert.equal(saved.children[3].children[1].hidden,true);
  const card=f.nodes.get('#conversation-timeline').children.find(c=>c.dataset.sourceId===id);
  assert(card);assert.equal(card.children[1].textContent,'Communication');
  assert.equal(card.children[2].textContent,'Eko: An attributed ordinary message.');
  assert.doesNotMatch(card.children[1].textContent,/Durable|confirmation|verification|receipt/);
  const details=card.children.find(c=>c.children?.[0]?.textContent==='Matrix details');assert(details);assert(!details.open);
  const receipt=JSON.parse(details.children[1].textContent);assert.equal(receipt.publication,id.slice('matrix-publication:'.length));assert.equal(receipt.request_sha256,'f'.repeat(64));assert.match(receipt.diagnostic,/not a human message/);
  assert.equal(f.originals.size,0,'Rendering a publication cannot submit a new human input');
  f.ui.stop();console.log('Matrix visibility: unchanged attributed speech and receipt; diagnostics only in collapsed details passed.');
})().catch(error=>{console.error(error);process.exitCode=1;});

(async()=>{
  const reference={source:"session:12",revision:"a".repeat(64)};
  const f=boot(false,true,{
    workspace:{refresh(){},reset(){},syncAudio(){},pinState(){},canSend(){return true;},capture(){return {reference};}},
    commandCatalog:{harness:"claude",available:[{name:"commands",description:"Show this topic’s commands"},{name:"goal",description:"Read the goal"}],native:["goal","compact"]},
  });
  await f.ui.refresh();
  f.nodes.get("#conversation-message").value="/commands";
  await f.nodes.get("#conversation-compose").handlers.submit({preventDefault(){}});
  assert(f.requests.some(request=>request.commands===reference.source && request.body===undefined));
  const panel=f.nodes.get("#conversation-commands-list");
  assert.equal(panel.children[0].textContent,"Available in Conversation");
  assert.equal(panel.children[1].children[1].textContent,"/goal · Read the goal");
  assert.equal(panel.children.at(-1).textContent,"/compact");
  assert.equal(f.originals.size,0,"Command discovery must not submit a native input");
  f.ui.stop();
  console.log("Topic commands: selected Claude catalogue, availability and read-only behavior passed.");
})().catch(error=>{console.error(error);process.exitCode=1;});

(async()=>{
  // Topic-history replies use the same explicit Listen path and player as
  // timeline cards: no audio before the press, every canonical part in order,
  // and pause/resume/cancel through the existing controls.
  const until=async predicate=>{for(let n=0;n<200&&!predicate();n++)await new Promise(setImmediate);assert(predicate());};
  const syncs=[];
  const workspace={active:true,canSend:()=>true,capture:()=>undefined,pinState:()=>({available:false}),syncAudio(){},refresh(){},reset(){},
    syncListen(){syncs.push(true);},audioScope(){return this.row;}};
  const f=boot(false,true,{clock:true,workspace});f.audio(true);
  await f.ui.refresh();
  workspace.row={audio_key:'100:7'};workspace.hooks.onTarget();
  const source={id:`session-message:${'1'.repeat(24)}:42:${'a'.repeat(32)}`,revision:'f'.repeat(64),kind:'session_message',label:'Wiggle Stash'};
  const whole='Earlier Telegram request answered in full. '.repeat(60);
  f.replyTexts.set(source.id,whole);
  assert.equal(f.audioCalls.length,0,'Showing topic history requests no audio');
  assert.equal(workspace.hooks.listen.allowed(),true);
  assert.equal(workspace.hooks.listen.state(source),'listen');
  const player=f.nodes.get('#conversation-audio');
  await workspace.hooks.listen.start(source);
  await until(()=>f.audioCalls.length===1&&!player.paused);
  assert.deepEqual([f.audioCalls[0].source,f.audioCalls[0].revision,f.audioCalls[0].offset],[source.id,source.revision,0]);
  assert.equal(f.nodes.get('#conversation-playing').textContent,'Wiggle Stash');
  assert.equal(workspace.hooks.listen.state(source),'skip','The playing topic reply offers Skip');
  assert(syncs.length>0,'Player state changes relabel topic-history controls');
  f.ui.pause();
  assert.equal(player.paused,true);
  assert.equal(workspace.hooks.listen.state(source),'resume','Pause keeps a resumable boundary');
  await workspace.hooks.listen.start(source);
  await until(()=>!player.paused);
  assert.equal(f.audioCalls.length,1,'Resume reuses the same audio without new synthesis');
  player.ended=true;const handoff=player.handlers.ended();
  await new Promise(setImmediate);f.clock.fire(180);await handoff;
  await until(()=>f.audioCalls.length===2&&!player.paused);
  assert.equal(f.audioCalls[1].offset,1600,'The rest of a long reply is requested from the canonical text');
  assert(f.partReads.some(read=>read.source===source.id&&read.offset===1600));
  f.ui.stop();
  assert.equal(player.paused,true,'Stop cancels topic-history playback');
  const calls=f.audioCalls.length;f.clock.fire(1000);await new Promise(setImmediate);
  assert.equal(f.audioCalls.length,calls,'Cancel does not continue or repeat synthesis');
  workspace.row={audio_key:'100:8'};workspace.hooks.onTarget();
  await workspace.hooks.listen.start({...source,id:source.id.replace(':42:',':43:')});
  assert.equal(f.audioCalls.length,calls+1,'Each topic view hears its own selected reply');
  f.ui.stop();
  console.log('Topic history Listen: explicit press, full canonical parts, pause/resume/cancel and shared labels passed.');
})().then(async()=>{
  // The page reads again without a notice: after a read that failed, and while
  // a message waits (live.js rereader). Before, the answer waited for another
  // notice, for the channel's 45 s, or for the person to leave and come back.
  const options={reread:true},f=boot(false,true,options);
  const planned=()=>f.clock.pending(),settle=async()=>{for(let i=0;i<60;i++)await new Promise(setImmediate);};
  const at=minutes=>new Date(Date.now()-minutes*60000).toISOString();
  const say=(value={})=>f.originals.set('q',{id:'q',binding:'fixture',text:'Are you there?',target:'claude',sequence:1,received_at:at(0),phase:'claude_running',...value});
  const answer=()=>say({phase:'claude_replied',claude_reply:{message_id:'22222222-2222-4333-8444-555555555555',text:'Here I am',next_offset:null}});
  const words=node=>[node.textContent,...(node.children||[]).map(words)];
  const seen=ui=>JSON.stringify(ui.nodes.get('#conversation-timeline').children.map(words)).includes('Here I am'),shown=()=>seen(f);
  const notice=async()=>{await f.ui.refresh(true);await settle();};
  await notice();assert.deepEqual(planned(),[],'With nothing waiting the page reads nothing by itself');
  // A silent channel: the answer comes without a notice.
  say();await notice();assert.deepEqual(planned(),[10000]);
  f.clock.fire(10000);await settle();assert.deepEqual(planned(),[10000],'It still waits');assert.equal(shown(),false);
  answer();f.clock.fire(10000);await settle();
  assert.equal(shown(),true,'The answer is shown without a notice');assert.deepEqual(planned(),[],'And the page stops reading');
  // The only read after the notice fails, twice.
  f.ui.stop();const g=boot(false,true,options);
  const again=async ms=>{g.clock.fire(ms);await settle();};
  await g.ui.refresh(true);await settle();assert.deepEqual(g.clock.pending(),[]);
  g.originals.set('q',{id:'q',binding:'fixture',text:'Are you there?',target:'claude',sequence:1,received_at:at(0),phase:'claude_replied',
    claude_reply:{message_id:'22222222-2222-4333-8444-555555555555',text:'Here I am',next_offset:null}});
  options.failInputs=2;await g.ui.refresh(true);await settle();assert.deepEqual(g.clock.pending(),[1000]);
  await again(1000);assert.deepEqual(g.clock.pending(),[2000]);
  await again(2000);assert.deepEqual(g.clock.pending(),[]);
  assert(seen(g),'A lost read is read again');
  g.ui.stop();
  // In the background nothing is read; coming back reads at once.
  const h=boot(false,true,options);
  const put=value=>h.originals.set('q',{id:'q',binding:'fixture',text:'Are you there?',target:'claude',sequence:1,received_at:at(0),phase:'claude_running',...value});
  put();await h.ui.refresh(true);await settle();assert.deepEqual(h.clock.pending(),[10000]);
  h.hide();const before=options.inputReads;h.clock.fire(10000);await settle();assert.equal(options.inputReads,before,'A hidden page does not read');
  put({phase:'claude_replied',claude_reply:{message_id:'22222222-2222-4333-8444-555555555555',text:'Here I am',next_offset:null}});
  h.show();await settle();assert(seen(h),'Coming back shows it');
  assert.deepEqual(h.clock.pending(),[]);h.ui.stop();
  // It always ends: settled in any way, or after half an hour without it.
  for(const [value,expected] of [[{phase:'claude_rejected'},[]],[{phase:'claude_unconfirmed'},[]],[{phase:'cancelled'},[]],[{phase:'retained_unsent'},[]],
    [{retired:true},[]],[{received_at:at(31)},[]],[{received_at:undefined},[]],[{target:undefined,phase:'queued'},[10000]],[{target:undefined,phase:'accepted'},[10000]],[{target:undefined,phase:'answered'},[]]]){
    const one=boot(false,true,options);
    one.originals.set('q',{id:'q',binding:'fixture',text:'Are you there?',target:'claude',sequence:1,received_at:at(0),phase:'claude_running',...value});
    await one.ui.refresh(true);await settle();assert.deepEqual(one.clock.pending(),expected,JSON.stringify(value));one.ui.stop();
  }
  // Every status of the contract is either under way or not: a new one is decided here.
  {
    const {STATUSES,UNDER_WAY}=require('../dashboard/web/gateway-client.js');
    const over=['taken','carried','retained_unsent','accepted','uncertain','rejected','cancelled'];
    assert.deepEqual([...STATUSES].sort(),[...UNDER_WAY,...over].sort());
  }
  // A hosted page reads the Topics only with one selected: only then does what they failed to read count.
  {
    const known={standing:()=>({failed:true}),selectHostedTopic:async room=>({room}),active:true};
    const workspace=new Proxy(known,{get:(value,key)=>key in value?value[key]:()=>undefined});
    const surface={bind(){},identity(){},status(){},disconnect(){}},hosted=boot(false,true,{reread:true,workspace,surface});
    await hosted.ui.refresh(true);await settle();assert.deepEqual(hosted.clock.pending(),[],'Without a Topic');
    await surface.hooks.selectTopic('a'.repeat(64),()=>true);assert.deepEqual(hosted.clock.pending(),[1000],'With one');
    await surface.hooks.selectTopic(null,()=>true);assert.deepEqual(hosted.clock.pending(),[],'Left');
    hosted.ui.stop();
  }
  // One read at a time: while one has not come back, none is planned.
  const o=boot(false,true,options);await o.ui.refresh(true);await settle();
  o.originals.set('q',{id:'q',binding:'fixture',text:'Are you there?',target:'claude',sequence:1,received_at:at(0),phase:'claude_running'});
  const held=o.holdInputs(),refreshing=o.ui.refresh(true);await held.entered;await settle();
  assert.deepEqual(o.clock.pending(),[],'Nothing is added to a read under way');
  held.release();await refreshing;await settle();assert.deepEqual(o.clock.pending(),[10000]);o.ui.stop();
  // Ratios (local-command) default read-aloud under voice_services_only=openai:
  // sends no speech_provider by default, never falls back automatically on 503,
  // shows no per-reply fallback button, and lets the person switch explicitly to OpenAI
  // backup (with speech_backup=true) and back to Ratios in Settings.
  {
    const localOpts={openaiOnly:true,openaiDefault:true,openaiConversation:true,openaiStreamSpeech:true,speechDefaultProvider:'local-command',openaiSpeechBackup:true,localBackupFailure:true};
    const l=boot(false,false,localOpts);l.audio();
    await l.ui.refresh(true);await settle();
    const speechChoiceBox=l.nodes.get('#conversation-speech-choice');
    const speechEngine=l.nodes.get('#conversation-speech-engine');
    assert.equal(speechChoiceBox.hidden,false,'Read-aloud voice selector should be visible in Settings');
    assert.equal(speechEngine.value,'default','Default read-aloud voice in Settings is default (Ratios)');
    const cards=l.nodes.get('#conversation-answers').children;
    const findButtons=el=>el.children.flatMap(c=>[...(c.handlers?.click?[c]:[]),...findButtons(c)]);
    const listenBtn=findButtons(cards[0]).find(b=>b.textContent==='Listen');
    assert(listenBtn,'Expected Listen button on reply card');
    await listenBtn.handlers.click();await settle();
    assert.equal(l.audioCalls.length,1,'No automatic fallback on local-command 503');
    assert.equal(l.audioCalls[0].speech_provider,undefined,'Default local-command omits speech_provider');
    assert.equal(l.audioCalls[0].speech_backup,undefined,'Default local-command omits speech_backup');
    assert.equal(l.audioCalls[0].stream,undefined,'Local-command never requests stream=true');
    assert.equal(findButtons(cards[0]).find(b=>b.className==='speech-backup-retry'),undefined,'No per-reply fallback button on reply card');
    assert.match(l.nodes.get('#conversation-state').textContent,/Ratios.*Settings/i,'Status points to Settings without automatic fallback');
    // Switch explicitly to OpenAI backup in Settings -> sends speech_provider='openai' and speech_backup=true.
    speechEngine.value='openai';
    speechEngine.handlers.change();
    await listenBtn.handlers.click();await settle();
    assert.equal(l.audioCalls.length,2,'Settings OpenAI backup sends explicit OpenAI request');
    assert.equal(l.audioCalls[1].speech_provider,'openai');
    assert.equal(l.audioCalls[1].speech_backup,true);
    assert.equal(l.audioCalls[1].source,l.audioCalls[0].source);
    // Stop playback and switch back to Ratios (default) in Settings -> omits speech_provider and speech_backup.
    l.ui.stop();
    speechEngine.value='default';
    speechEngine.handlers.change();
    localOpts.localBackupFailure=false;
    const nextListen=findButtons(cards[1]).find(b=>b.textContent==='Listen');
    await nextListen.handlers.click();await settle();
    assert.equal(l.audioCalls.length,3);
    assert.equal(l.audioCalls[2].speech_provider,undefined,'Switching back to Ratios omits speech_provider');
    assert.equal(l.audioCalls[2].speech_backup,undefined,'Switching back to Ratios omits speech_backup');
    assert.equal(l.audioCalls[2].stream,undefined,'Switching back to Ratios never requests stream=true');
    l.ui.stop();
  }
  // Standalone timeline worker_progress 503 notice stays visible on the active timeline card
  // (not hidden inside collapsed Session replies) across polls, and switching to OpenAI in
  // Settings resumes cleanly on that exact revision and offset.
  {
    const longProgress='Primera parte del avance en curso. '.repeat(12);
    const progOpts={openaiOnly:true,openaiDefault:true,openaiConversation:true,openaiStreamSpeech:false,speechDefaultProvider:'local-command',openaiSpeechBackup:true,incremental:true,localBackupFailOffset:120};
    const p=boot(false,true,progOpts);p.audio();
    p.overrideSource(8,{kind:'worker_progress',target:{chat_id:100,thread_id:7},label:'Realtime',revision:'prog-rev-1',preview:longProgress.slice(0,180),text_characters:longProgress.length});
    p.replyTexts.set('native:8',longProgress);
    await p.ui.refresh(true);await settle();
    const timelineCards=p.nodes.get('#conversation-timeline').children;
    const visibleUpdate=timelineCards.find(c=>c.dataset?.sourceId==='native:8');
    assert(visibleUpdate,'Expected visible worker_progress card in standalone timeline');
    const visibleListen=visibleUpdate.children.find(c=>c.className==='session-update-listen');
    const visibleError=visibleUpdate.children.find(c=>c.className==='reply-error');
    assert(visibleListen&&visibleError,'Expected Listen and visible error node on timeline worker_progress card');
    // Segment 1 (offset 0) plays; segment 2 (offset 120) fails with Ratios 503.
    await visibleListen.handlers.click();await settle();
    p.nodes.get('#conversation-audio').ended=true;
    const endedPromise=p.nodes.get('#conversation-audio').handlers.ended();
    p.clock.fire(60);await endedPromise;await settle();
    // Refresh poll clears #conversation-state in standalone mode; visible timeline card error MUST stay visible!
    await p.ui.refresh(true);await settle();
    assert.equal(visibleError.hidden,false,'503 notice must remain visible on the standalone timeline worker_progress card');
    assert.equal(visibleError.textContent,'Ratios could not read this message. You can choose OpenAI in Settings.');
    assert.equal(p.audioCalls.filter(c=>c.speech_provider==='openai').length,0,'No automatic OpenAI call on worker_progress 503');
    // Switch to OpenAI in Settings -> clears notice, and clicking Listen resumes at exact revision & offset 120!
    const speechEngine=p.nodes.get('#conversation-speech-engine');
    speechEngine.value='openai';
    speechEngine.handlers.change();
    assert.equal(visibleError.hidden,true,'Switching to OpenAI in Settings clears prior Ratios notice');
    await visibleListen.handlers.click();await settle();
    const resumed=p.audioCalls.at(-1);
    assert.equal(resumed.source,'native:8');
    assert.equal(resumed.revision,'prog-rev-1');
    assert.equal(resumed.offset,120,'Resuming worker_progress with OpenAI preserves exact saved offset');
    assert.equal(resumed.speech_provider,'openai');
    assert.equal(resumed.speech_backup,true);
    p.ui.stop();
  }
  // SabioAstra Case 1 (SabioFable §6 cut): speechDefaultProvider='gemini-tts' with ASR
  // voice_services_default='openai' and no Settings change -> Listen sends NO speech_provider
  // and NO speech_backup on BOTH initial and continuation offsets!
  {
    const longText='Lectura con Gemini por defecto aunque ASR use OpenAI. '.repeat(8);
    const geminiOpts={openaiDefault:true,openaiConversation:true,speechDefaultProvider:'gemini-tts',openaiSpeechBackup:true,incremental:true};
    const g=boot(false,false,geminiOpts);g.audio();
    g.replyTexts.set('native:8',longText);
    await g.ui.refresh(true);await settle();
    const findButtons=el=>el.children?el.children.flatMap(c=>[...(c.handlers?.click?[c]:[]),...findButtons(c)]):[];
    const card=g.nodes.get('#conversation-answers').children.find(c=>c.dataset?.sourceId==='native:8')||g.nodes.get('#conversation-answers').children[0];
    const listenBtn=findButtons(card).find(b=>b.textContent==='Listen');
    await listenBtn.handlers.click();await settle();
    assert.equal(g.audioCalls[0].source,'native:8');
    assert.equal(g.audioCalls[0].offset,0);
    assert.equal(g.audioCalls[0].speech_provider,undefined,'Default non-OpenAI reader (gemini-tts) must NEVER send speech_provider');
    assert.equal(g.audioCalls[0].speech_backup,undefined,'Default non-OpenAI reader (gemini-tts) must NEVER send speech_backup');
    // Continuation offset (120) also omits speech_provider and speech_backup!
    const contCall=g.audioCalls.find(c=>c.offset===120);
    assert(contCall,'Expected continuation prefetch for offset 120');
    assert.equal(contCall.speech_provider,undefined,'Continuation offset must omit speech_provider');
    assert.equal(contCall.speech_backup,undefined,'Continuation offset must omit speech_backup');
    g.ui.stop();
  }
  // SabioAstra Case 2 (binding scope): OpenAI backup choice stays active across same-binding
  // polls, and resets back to default (with any pending audio error cleared) when binding changes!
  {
    const bindOpts={binding:'fixture',openaiOnly:true,openaiDefault:true,openaiConversation:true,openaiSpeechBackup:true,speechDefaultProvider:'local-command'};
    const b=boot(false,false,bindOpts);b.audio();
    await b.ui.refresh(true);await settle();
    const findButtons=el=>el.children?el.children.flatMap(c=>[...(c.handlers?.click?[c]:[]),...findButtons(c)]):[];
    const speechEngine=b.nodes.get('#conversation-speech-engine');
    speechEngine.value='openai';
    speechEngine.handlers.change();
    // Same-binding poll preserves OpenAI backup choice.
    await b.ui.refresh(true);await settle();
    assert.equal(speechEngine.value,'openai','Same-binding poll must preserve explicit OpenAI choice');
    const firstCard=b.nodes.get('#conversation-answers').children[0];
    await findButtons(firstCard).find(btn=>btn.textContent==='Listen').handlers.click();await settle();
    assert.equal(b.audioCalls.at(-1).speech_provider,'openai');
    assert.equal(b.audioCalls.at(-1).speech_backup,true);
    b.ui.stop();
    // Switch binding from 'fixture' -> 'second': MUST reset speechChoice to 'default'!
    bindOpts.binding='second';
    b.addReplies(1);
    await b.ui.refresh(true);await settle();
    assert.equal(speechEngine.value,'default','Binding transition must reset Read-aloud voice back to default');
    const secondCard=b.nodes.get('#conversation-answers').children[0];
    await findButtons(secondCard).find(btn=>btn.textContent==='Listen').handlers.click();await settle();
    const afterBind=b.audioCalls.at(-1);
    assert.equal(afterBind.source,'native:9');
    assert.equal(afterBind.speech_provider,undefined,'After binding change, Listen must NOT send speech_provider');
    assert.equal(afterBind.speech_backup,undefined,'After binding change, Listen must NOT send speech_backup');
    b.ui.stop();
  }
  // Spanish localization of Ratios 503 failure copy in conversation.js
  {
    const esOpts={language:'es-AR',openaiOnly:true,openaiDefault:true,openaiConversation:true,speechDefaultProvider:'local-command',openaiSpeechBackup:true,localBackupFailure:true};
    const es=boot(false,false,esOpts);es.audio();
    await es.ui.refresh(true);await settle();
    const findButtons=el=>el.children?el.children.flatMap(c=>[...(c.handlers?.click?[c]:[]),...findButtons(c)]):[];
    const card=es.nodes.get('#conversation-answers').children[0];
    await findButtons(card).find(btn=>btn.textContent==='Listen').handlers.click();await settle();
    assert.equal(es.nodes.get('#conversation-state').textContent,'Ratios no pudo leer este mensaje. Podés elegir OpenAI en Ajustes.');
    es.ui.stop();
  }
  console.log('Reading again: lost read, silent channel, background and return, one at a time and always an end passed.');
}).catch(error=>{console.error(error);process.exitCode=1;});
