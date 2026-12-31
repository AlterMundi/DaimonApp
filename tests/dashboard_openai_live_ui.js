// Public Live WebRTC lifecycle/capture races, no provider or device access.
const assert=require('node:assert/strict'),fs=require('node:fs'),crypto=require('node:crypto').webcrypto;
const source=fs.readFileSync('dashboard/web/openai-live.js','utf8');
const sleep=ms=>new Promise(resolve=>setTimeout(resolve,ms));
async function until(test){for(let i=0;i<1000;i++){if(test())return;await sleep(1);}throw Error('Fixture did not reach its expected boundary');}
async function rejectsLocked(action){
 let timeout;
 try{return await Promise.race([assert.rejects(action,/still finishing/),new Promise((_,reject)=>{
  timeout=setTimeout(()=>reject(Error('Recovery operation did not refuse the in-flight upload')),200);
 })]);}finally{clearTimeout(timeout);}
}
function locks(){const held=new Set();return {async request(name,options,run){if(held.has(name))return run(null);held.add(name);try{return await run({name});}finally{held.delete(name);}}};}
function fixture({nativeChoice=false,entryReview=false,modeMismatch=false,reviewFirst=false,failReviewedPreparation=false,deferClose=false,nativeOutput=false,usageFailure=false,continuous=false,deferRenewalReady=false,throwClosingState=false,sourceDiagnostics=false,badBoundary=false,deferConnection=false,deferUploadHash=false,prepareVoice=false,voiceBackup=null}={}){
 const timers=[];
 const records=[],requests=[],sockets=[],peers=[],states=[],items=[],captions=[],historyBatches=[],order=[],historyStates=[],audios=[],usage=[],networkClocks=[];let readHistory=async()=>({visits:[],more:false,before:null});let selectedBinding;
 const binding='a'.repeat(64);let listener,permission=0,stops=0,recorderCloses=0,failUpload=false,beforeUpload=async()=>{},captureBytes=0,boundaryTail=0,selectedBackend=nativeChoice?'native':undefined;
 const trackListeners=new Map();
 const track={readyState:'live',stop(){stops++;this.readyState='ended';},addEventListener(name,run){trackListeners.set(name,run);},removeEventListener(name,run){if(trackListeners.get(name)===run)trackListeners.delete(name);}};
 const media={getTracks:()=>[track],getAudioTracks:()=>[track]};
 const navigator={locks:locks(),mediaDevices:{getUserMedia:async()=>{permission++;track.readyState='live';order.push('permission');return media;}}};
 class Socket{
  static OPEN=1;
  constructor(){this.readyState=1;this.sent=[];sockets.push(this);queueMicrotask(()=>this.onopen());}
  send(raw){const value=JSON.parse(raw);this.sent.push(value);const emit=value=>queueMicrotask(()=>this.onmessage({data:JSON.stringify(value)}));
   if(value.binding){this.id=value.id;order.push('admission');
    if(reviewFirst&&sockets.length===1){emit({type:'unconfirmed',id:this.id,message:'Tap Reconnect voice. Final usage unconfirmed.',
      replacement:{id:'12345678-1234-4234-8234-123456789abc',revision:'b'.repeat(64)}});return;}
    if(failReviewedPreparation&&sockets.length===2){emit({type:'context_preparing',id:this.id,replacement_accepted:value.replacement,voice_continuation:value.replacement.id});emit({type:'unconfirmed',id:this.id,message:'Synthetic context preparation failed.'});return;}
    emit({type:'prepared',id:this.id,mode:!modeMismatch&&value.backend==='native'?'public_live_native_comparison':'public_live_responses_comparison',admission:{id:this.id,remaining_seconds:600,max_input_pcm_bytes:600*32000,continuous_renewal:continuous,...(prepareVoice?{voice_choice:{}}:{}),...(voiceBackup?{voice_backup:voiceBackup}:{}),...(sourceDiagnostics?{source_close_reasons:['source_boundary_changed']}:{})}});}
   if(value.type==='offer'){order.push('offer');this.offered=true;emit({type:'answer',id:this.id,session:'live/provider:42',sdp:'v=0 answer'});}
   if(value.type==='close'&&!deferClose){
    const renewal=value.reason==='transport_renewal';
    emit({type:this.offered?'closed':'startup_ended',id:this.id,renewal_pending:renewal});
    if(renewal&&!deferRenewalReady)emit({type:'successor_ready',id:this.id,renewal:{id:this.id,token:'12345678-1234-4234-8234-123456789abc'}});
   }
  }
  close(){this.readyState=3;queueMicrotask(()=>this.onclose?.());}
 }
 class Peer{
  constructor(){this.connectionState='new';this.iceGatheringState='gathering';this.listeners=new Map();peers.push(this);}
  createDataChannel(label){assert.equal(label,'oai-events');order.push('data-channel');return this.channel={close(){}};}
  addTrack(){}async createOffer(){order.push('create-offer');assert.equal(typeof this.channel.onmessage,'function');return {type:'offer',sdp:'v=0 incomplete ICE'};}
  async setLocalDescription(value){this.localDescription=value;}
  addEventListener(name,run){this.listeners.set(name,run);}removeEventListener(name){this.listeners.delete(name);}
  ice(){this.iceGatheringState='complete';this.localDescription.sdp='v=0 gathered ICE';order.push('ice-complete');this.listeners.get('icegatheringstatechange')?.();}
  async setRemoteDescription(value){assert.equal(value.sdp,'v=0 answer');this.connectionState='connecting';if(!deferConnection)this.connect();}
  connect(){this.connectionState='connected';this.onconnectionstatechange();}
  started(){this.channel.onmessage({data:JSON.stringify({type:'session.started',session:{id:'live/provider:42'}})});}
  close(){this.connectionState='closed';this.onconnectionstatechange?.();}
 }
 const store={list:async()=>[...records],put:async v=>{records.push(v);},
  sealNative:async(v,refs)=>{for(const ref of refs){const index=records.findIndex(x=>x.id===ref.id);assert(index>=0);records.splice(index,1);}records.push(v);},
  discardNative:async refs=>{for(const ref of refs){const index=records.findIndex(x=>x.id===ref.id);assert(index>=0);records.splice(index,1);}},
  remove:async v=>{const index=records.findIndex(x=>x.id===v.id);if(index>=0)records.splice(index,1);}};
 const window={RTCPeerConnection:Peer,indexedDB:{},location:{href:'https://example.test/interaction/'},
  VoiceInput:{recoveryStore:key=>{assert.equal(key,'codex_voice');return store;}},StreamingVoice:{supported:()=>true,
   wav:parts=>new Blob([new Uint8Array(44),...parts],{type:'audio/wav'}),
   openCapture:async()=>{captureBytes=0;return {subscribe(fn){listener=fn;return ()=>{};},start(){order.push('recorder');},
    boundary(token){queueMicrotask(()=>{
     if(boundaryTail){const size=boundaryTail;boundaryTail=0;captureBytes+=size;listener({pcm:new Uint8Array(size).buffer});}
     listener({boundary:token,totalBytes:captureBytes+(badBoundary?2:0)});
    });},finish(){listener({finished:true});},close(){recorderCloses++;}};}}};
 const nativeOutputs=[],observers=[];
 window.WebRtcNativeAudio={observe:async(stream,options)=>{const observer={options,closed:0,close(){this.closed++;}};observers.push(observer);return observer;}};
 if(nativeOutput){
  window.NativeSpeechAudio={webrtcPcm:true};
  window.WebRtcNativeAudio={supported:()=>true,open:async options=>{
   assert.equal(options.sessionSeconds,600);order.push('native-ready');
   const output={closed:0,streams:[],close(){this.closed++;},attach(stream){this.streams.push(stream);},setEnabled(){},pause(){},resume(){}};
   output.activity=options.onActivity;nativeOutputs.push(output);return output;
  }};
 }
 let releaseUploadHash;
 const uploadHash=deferUploadHash?new Promise(resolve=>{releaseUploadHash=resolve;}):Promise.resolve();
 async function fetch(url,options){
  if(new URL(String(url)).searchParams.has('entry_check'))return {ok:true,json:async()=>({binding,replacement:entryReview?{id:'12345678-1234-4234-8234-123456789abc',revision:'b'.repeat(64)}:null})};
  if(!options.body)return readHistory(String(url),options);
  requests.push({url:String(url),sha:await uploadHash.then(async()=>crypto.subtle.digest('SHA-256',await options.body.arrayBuffer())),bytes:options.body.size});
  let aborted;
  try{await Promise.race([beforeUpload(),new Promise((resolve,reject)=>{
   aborted=()=>reject(Error('Upload clock expired'));options.signal?.addEventListener('abort',aborted,{once:true});
  })]);}finally{options.signal?.removeEventListener('abort',aborted);}
  if(failUpload)return {ok:false};
  const original=records.find(v=>v.engine==='gpt-live'&&!v.native_fragment&&String(url).endsWith('/recordings/'+v.ordinal));assert(original);
  return {ok:true,json:async()=>({visit:original.voice_visit,binding,recording:{ordinal:original.ordinal,
   audio_sha256:original.audio_sha256,audio_bytes:original.blob.size,work_replay:'never',...(options.headers['x-voice-capture-stop']?{capture_stop:'interrupted_prefix'}:{})}})};
 }
 const api=new Function('window','navigator','document','crypto','WebSocket','RTCPeerConnection','Audio','fetch','AbortSignal','setTimeout',source+';return window.PublicLiveConversation;')(
  window,navigator,{hidden:false},crypto,Socket,Peer,class{constructor(){this.paused=true;audios.push(this);}play(){this.paused=false;return Promise.resolve();}pause(){this.paused=true;}},fetch,
  {timeout(ms){const controller=new AbortController();networkClocks.push({ms,controller});return controller.signal;}},
  (run,ms)=>{if(continuous&&ms>470000&&ms<490000)timers.push(run);return setTimeout(run,ms);});
 let recovered=[];const engine=api.create({headers:()=>({'X-Dashboard-CSRF':'action'}),getBinding:()=>selectedBinding||binding,getBackend:()=>selectedBackend,onHistory:value=>historyStates.push(value),
  onState:value=>{states.push(value);if(throwClosingState&&value.working)throw Error('Synthetic presentation failure during close');},onItem:value=>items.push(value),onCaption:text=>captions.push(text),onHistoryItems:batch=>{historyBatches.push(batch);items.push(...batch);},onUsage:value=>{usage.push(value);if(usageFailure)throw Error('Diagnostic failed');},onRecovery:value=>{recovered=value;}});
 async function start(reconnect=false,options){
  const started=reconnect?engine.reconnect():engine.start(options);await until(()=>peers.at(-1)?.listeners.has('icegatheringstatechange'));
  peers.at(-1).ice();await until(()=>peers.at(-1).connectionState==='connected');peers.at(-1).started();assert.equal(await started,true);
 }
 return {engine,start,track,trackListeners,renew:()=>{assert(timers.length);timers.at(-1)();},store,records,requests,sockets,peers,states,items,captions,historyBatches,order,window,navigator,media,historyStates,audios,nativeOutputs,usage,observers,
  history:run=>{readHistory=run;},binding:value=>{selectedBinding=value;},backend:value=>{selectedBackend=value;},uploads:run=>{beforeUpload=run;},releaseUploadHash:()=>releaseUploadHash?.(),
  pcm:()=>{captureBytes+=32000;listener({pcm:new Uint8Array(32000).buffer});},boundaryTail:size=>{boundaryTail=size;},recovered:()=>recovered,fail:value=>{failUpload=value;},
  expireNetworkClocks:()=>{for(const clock of networkClocks)clock.controller.abort();},
  permission:()=>permission,stops:()=>stops,recorderCloses:()=>recorderCloses};
}
(async()=>{
 const liveCaption=fixture();await liveCaption.start();
 const transcript={type:'session.input_transcript.delta',event_id:'caption-1',delta:'Hola',session_id:'live/provider:42'};
 const channel=liveCaption.peers[0].channel,socket=liveCaption.sockets[0];
 channel.onmessage({data:JSON.stringify({...transcript,session_id:'other'})});
 assert.deepEqual(liveCaption.captions,[]);
 channel.onmessage({data:JSON.stringify(transcript)});
 assert.deepEqual(liveCaption.captions,['Hola']);
 assert.deepEqual(liveCaption.items,[],'WebRTC captions cannot write to Conversation history');
 socket.onmessage({data:JSON.stringify({type:'provider_event',event:transcript})});
 assert.deepEqual(liveCaption.captions,['Hola']);
 assert.equal(liveCaption.items.length,1);
 await liveCaption.engine.hold();
 channel.onmessage({data:JSON.stringify({...transcript,event_id:'late',delta:'!'} )});
 assert.deepEqual(liveCaption.captions,['Hola'],'Retired peers cannot update captions');
 // The sideband can request a source after SDP creation but before WebRTC's
 // connection-state event. Preserve the same request and microphone while
 // readiness is pending; source confirmation still waits for real uploads.
 for(const stopEarly of [false,true]){
  const early=fixture({nativeChoice:true,deferConnection:true}),starting=early.engine.start();
  try{
   await until(()=>early.peers[0]?.listeners.has('icegatheringstatechange'));early.peers[0].ice();
   await until(()=>early.peers[0].connectionState==='connecting');early.pcm();
   const socket=early.sockets[0],request=crypto.randomUUID(),event={data:JSON.stringify({type:'source_seal_requested',visit:socket.id,binding:'a'.repeat(64),request})};
   socket.onmessage(event);socket.onmessage(event);await sleep(5);
   assert(early.states.at(-1)?.starting,'A valid source request cannot terminate healthy WebRTC activation');
   assert.equal(early.stops(),0);assert(!socket.sent.some(x=>x.type==='close'||x.type==='source_sealed'));
   if(stopEarly){
    await early.engine.hold();assert.equal(await starting,false);early.peers[0].connect();await sleep(5);
    assert(!socket.sent.some(x=>x.type==='source_sealed'),'Stop retires the waiting source without an ACK');
    assert.equal(early.stops(),1);assert.equal(socket.sent.filter(x=>x.type==='close').length,1);
   }else{
    early.peers[0].connect();assert.equal(await starting,true);
    await until(()=>socket.sent.filter(x=>x.type==='source_sealed').length===2);
    assert.equal(early.requests.length,1,'Repeated same source request reuses its single confirmed prefix');
    for(const receipt of socket.sent.filter(x=>x.type==='source_sealed'))assert.deepEqual(receipt,{type:'source_sealed',request,through_ordinal:1,capture_bytes:32000});
    assert(early.engine.active);assert.equal(early.stops(),0);assert.equal(early.permission(),1);assert.equal(early.sockets.length,1);
   }
  }finally{await early.engine.hold();await starting;}
 }
 // A presentation callback must not strand the transport in closing: it would
 // leave Avatar's Reconnect disabled while retaining a microphone owner.
 const failedPresentation=fixture({throwClosingState:true});await failedPresentation.start();
 failedPresentation.pcm();await failedPresentation.engine.hold('Source needs review.','source_unconfirmed');
 assert.equal(failedPresentation.states.at(-1).working,false,'Close reaches a terminal UI state despite presentation failure');
 assert.equal(failedPresentation.engine.active,false);assert.equal(failedPresentation.stops(),1);
 assert.equal(failedPresentation.sockets[0].readyState,3);
 await until(()=>failedPresentation.requests.length===1&&failedPresentation.engine.originals.length===0);
 assert.equal(failedPresentation.requests.length,1,'The same original is saved once, without new speech/work');
 await failedPresentation.start();assert.equal(failedPresentation.permission(),2,'Only an explicit next start obtains another microphone owner');
 await failedPresentation.engine.hold();
 for(const diagnostic of [false,true]){
  const mismatch=fixture({sourceDiagnostics:diagnostic,badBoundary:true});await mismatch.start();mismatch.pcm();
  const socket=mismatch.sockets[0];socket.onmessage({data:JSON.stringify({type:'source_seal_requested',visit:socket.id,binding:'a'.repeat(64),request:crypto.randomUUID()})});
  await until(()=>mismatch.states.at(-1)?.working===false&&!mismatch.engine.active);
  assert.equal(socket.sent.find(v=>v.type==='close')?.reason,diagnostic?'source_boundary_changed':'source_unconfirmed','Only an advertised fixed diagnostic replaces the legacy close reason');
  assert(!socket.sent.some(v=>v.type==='source_sealed'),'Mismatched raw byte boundaries never gain a fabricated ACK');
 }
 // A transport handover retains one microphone/lock and never replays
 // retained closing speech into the successor. Source IDs stay per visit.
 // Optional iOS ownership is bound only after its own valid HTTP answer/SDP.
 // A delayed native receipt fences Listening, and Stop wins over that receipt.
 const ios=fixture({nativeChoice:true,continuous:true}),links=[];
 ios.window.__DaimonCaptureConnection=async(stream,link)=>{assert.equal(stream,ios.media);links.push(link);};
 try{await ios.start();assert.equal(links.length,1);assert.equal(links[0].visit,ios.sockets[0].id);assert.equal(links[0].predecessor,undefined);
 ios.renew();await until(()=>ios.peers[1]?.listeners.has('icegatheringstatechange'));ios.peers[1].ice();
 await until(()=>ios.states.at(-1).active&&links.length===2);
 assert.equal(links[1].predecessor,links[0].visit);assert.equal(links[1].visit,ios.sockets[1].id);
 assert.equal(ios.permission(),1);assert.equal(ios.stops(),0);}finally{await ios.engine.hold();}
 const iosLate=fixture({nativeChoice:true});let nativeLinkAck;
 iosLate.window.__DaimonCaptureConnection=()=>new Promise(r=>nativeLinkAck=r);
 const iosStarting=iosLate.engine.start();await until(()=>iosLate.peers[0]?.listeners.has('icegatheringstatechange'));iosLate.peers[0].ice();
 await until(()=>nativeLinkAck);assert(!iosLate.engine.hasAudio&&iosLate.states.at(-1).starting,'No Listening before native ownership acknowledgment');
 await iosLate.engine.hold();nativeLinkAck();assert.equal(await iosStarting,false);
 assert(!iosLate.engine.active);assert.equal(iosLate.permission(),1);assert.equal(iosLate.stops(),1);assert.equal(iosLate.sockets.length,1);
 const iosRefused=fixture({nativeChoice:true});
 iosRefused.window.__DaimonCaptureConnection=async()=>{throw Error('Native ownership not confirmed');};
 const iosAttempt=iosRefused.engine.start();await until(()=>iosRefused.peers[0]?.listeners.has('icegatheringstatechange'));iosRefused.peers[0].ice();
 assert.equal(await iosAttempt,false);assert.equal(iosRefused.permission(),1);assert.equal(iosRefused.stops(),1);assert.equal(iosRefused.sockets.length,1);
 const renewal=fixture({nativeChoice:true,continuous:true});await renewal.start();
 try{
  renewal.pcm();renewal.renew();
  await until(()=>renewal.peers[1]?.listeners.has('icegatheringstatechange'));
  assert.equal(renewal.permission(),1);assert.equal(renewal.stops(),0);
  assert.equal(renewal.recorderCloses(),1);
  const first=renewal.sockets[0],second=renewal.sockets[1];
  assert.equal(first.sent.filter(v=>v.type==='close').length,1);
  assert.equal(first.sent.at(-1).reason,'transport_renewal');
  assert.equal(second.sent[0].renewal.id,first.id);
  assert.equal(second.sent[0].voice_continuation,first.id);
  assert.notEqual(second.id,first.id);
  assert.equal(second.sent.filter(v=>v.type==='offer').length,0,'No replayed media or work before its own SDP');
  renewal.peers[1].ice();await until(()=>renewal.states.at(-1).active);
  await until(()=>renewal.requests.length===1);
  assert(renewal.requests[0].url.includes(first.id));
  assert.equal(renewal.trackListeners.size,1,'The same device-loss fence spans physical renewal');
  renewal.track.readyState='ended';renewal.trackListeners.get('ended')();
  assert(!renewal.engine.hasAudio);await until(()=>!renewal.states.at(-1).working);
  assert.equal(second.sent.find(v=>v.type==='close').reason,'capture_unavailable');
  assert.equal(renewal.stops(),1);assert.equal(renewal.sockets.length,2);assert.equal(renewal.trackListeners.size,0);
 }finally{await renewal.engine.hold();}
 // A provider can report its duration limit before our timer. It still needs
 // native readiness, keeps one capture, and never sends close to a dead call.
 const expired=fixture({nativeChoice:true,continuous:true});await expired.start();expired.pcm();
 const expire=(f,index,seconds=15)=>{const socket=f.sockets[index];socket.onmessage({data:JSON.stringify({
  type:'closed',id:socket.id,renewal_pending:true,finalization:{reason:'expired',voice_usage_confirmed:true,usage_seconds:seconds}})});};
 const readyExpiry=(f,index)=>{const socket=f.sockets[index];socket.onmessage({data:JSON.stringify({
  type:'successor_ready',id:socket.id,renewal:{id:socket.id,token:'12345678-1234-4234-8234-123456789abc'}})});};
 expire(expired,0);await sleep(5);
 assert.equal(expired.sockets.length,1,'Final usage alone never admits a successor');
 assert.equal(expired.stops(),0);assert.equal(expired.sockets[0].sent.filter(v=>v.type==='close').length,0);
 readyExpiry(expired,0);await until(()=>expired.peers[1]?.listeners.has('icegatheringstatechange'));
 expired.peers[1].ice();await until(()=>expired.states.at(-1).active);
 assert.equal(expired.permission(),1);assert.equal(expired.stops(),0);
 expire(expired,1);readyExpiry(expired,1);await until(()=>!expired.engine.active&&!expired.states.at(-1).working);
 assert.equal(expired.sockets.length,2,'Repeated short expiries cannot form a paid retry loop');
 assert.equal(expired.stops(),1);assert.match(expired.states.at(-1).message,/repeated short session limits/);
 const stoppedExpiry=fixture({nativeChoice:true,continuous:true});await stoppedExpiry.start();
 expire(stoppedExpiry,0);const stopExpiry=stoppedExpiry.engine.hold();readyExpiry(stoppedExpiry,0);await stopExpiry;await sleep(5);
 assert.equal(stoppedExpiry.sockets.length,1,'Stop wins while expired native context is draining');
 assert.equal(stoppedExpiry.stops(),1);
 const ordinaryExpiries=fixture({nativeChoice:true,continuous:true});await ordinaryExpiries.start();
 for(let index=0;index<2;index++){
  expire(ordinaryExpiries,index,300);readyExpiry(ordinaryExpiries,index);
  await until(()=>ordinaryExpiries.peers[index+1]?.listeners.has('icegatheringstatechange'));
  ordinaryExpiries.peers[index+1].ice();await until(()=>ordinaryExpiries.states.at(-1).active);
 }
 assert.equal(ordinaryExpiries.permission(),1,'Repeated normal duration limits preserve until-Stop capture');
 await ordinaryExpiries.engine.hold();assert.equal(ordinaryExpiries.stops(),1);
 const noExpiryRenewal=fixture();await noExpiryRenewal.start();expire(noExpiryRenewal,0);
 await until(()=>!noExpiryRenewal.engine.active&&!noExpiryRenewal.states.at(-1).working);
 assert.equal(noExpiryRenewal.sockets.length,1,'A noncontinuous mode never inherits renewal');
 const recoveryRenewal=fixture({nativeChoice:true,continuous:true});await recoveryRenewal.start();
 recoveryRenewal.renew();await until(()=>recoveryRenewal.peers[1]?.listeners.has('icegatheringstatechange'));
 recoveryRenewal.peers[1].ice();await until(()=>recoveryRenewal.states.at(-1).active);
 let releaseRenewedUpload;recoveryRenewal.uploads(()=>new Promise(resolve=>{releaseRenewedUpload=resolve;}));
 for(let n=0;n<30;n++)recoveryRenewal.pcm();
 await until(()=>recoveryRenewal.requests.length===1&&recoveryRenewal.recovered().length===1);
 const retained=recoveryRenewal.recovered()[0];
 assert.equal(retained.voice_visit,recoveryRenewal.sockets[1].id);
 await rejectsLocked(()=>recoveryRenewal.engine.retry(retained));
 await rejectsLocked(()=>recoveryRenewal.engine.discard(retained));
 assert.equal(recoveryRenewal.requests.length,1);
 await recoveryRenewal.engine.hold();
 await rejectsLocked(()=>recoveryRenewal.engine.retry(retained));
 await rejectsLocked(()=>recoveryRenewal.engine.discard(retained));
 assert.equal(recoveryRenewal.requests.length,1);assert.equal(recoveryRenewal.permission(),1);
 releaseRenewedUpload();await until(()=>!recoveryRenewal.recovered().length);await sleep(5);
 await recoveryRenewal.navigator.locks.request('daimon-native-voice:'+retained.voice_visit,{ifAvailable:true},lock=>assert(lock,'Settled queue releases its retired recovery lock'));
 const stopRenewal=fixture({nativeChoice:true,continuous:true,deferRenewalReady:true});await stopRenewal.start();
 stopRenewal.renew();await until(()=>stopRenewal.sockets[0].sent.some(v=>v.reason==='transport_renewal'));
 const stopped=stopRenewal.engine.hold();
 stopRenewal.sockets[0].onmessage({data:JSON.stringify({type:'successor_ready',id:stopRenewal.sockets[0].id,
  renewal:{id:stopRenewal.sockets[0].id,token:'12345678-1234-4234-8234-123456789abc'}})});
 await stopped;await sleep(5);assert.equal(stopRenewal.sockets.length,1,'Stop wins over late successor readiness');
 assert.equal(stopRenewal.stops(),1);
 // A real WebRTC creation has already started the provider. The optional
 // frontend data channel need not repeat a WebSocket startup event.
 const httpStarted=fixture(),httpStarting=httpStarted.engine.start();
 await until(()=>httpStarted.peers[0]?.listeners.has('icegatheringstatechange'));
 httpStarted.peers[0].ice();await until(()=>httpStarted.peers[0].connectionState==='connected');
 try{
  assert(httpStarted.states.at(-1).active&&!httpStarted.states.at(-1).starting,
   'Confirmed HTTP creation plus connected WebRTC must not wait for an optional session.started event');
  assert.equal(await httpStarting,true);assert.equal(httpStarted.sockets.length,1);
 }finally{await httpStarted.engine.hold();await httpStarting;}
 const playback=fixture();await playback.start();
 try{
  playback.peers[0].ontrack({streams:[{}]});await until(()=>playback.observers.length);
  const observation=playback.observers[0];assert.equal(playback.states.at(-1).playback,'idle','Opening a continuous audio stream is not speech');
  observation.options.onActivity(.2);assert.equal(playback.states.at(-1).playback,'playing');assert.equal(playback.states.at(-1).outputLevel,1);
  playback.engine.pause();assert.equal(playback.states.at(-1).outputLevel,0);assert.equal(playback.states.at(-1).playback,'paused');
  observation.options.onActivity(.2);assert.equal(playback.states.at(-1).outputLevel,0);
  playback.engine.resume();observation.options.onActivity(.1);assert.equal(playback.states.at(-1).playback,'playing');
  playback.engine.setEnabled(false);assert.equal(playback.states.at(-1).outputLevel,0);observation.options.onActivity(.2);assert.equal(playback.states.at(-1).playback,'idle');
  playback.engine.setEnabled(true);observation.options.onActivity(0);assert.equal(playback.states.at(-1).playback,'idle','Silence never becomes speaking from a transcript');
  await playback.engine.hold();assert.equal(observation.closed,1);const states=playback.states.length;observation.options.onActivity(.2);assert.equal(playback.states.length,states,'Late old output cannot animate a closed/replaced voice visit');
 }finally{await playback.engine.hold();}
 const slow=fixture();await slow.start();let releaseSlow;
 slow.uploads(()=>new Promise(resolve=>{releaseSlow=resolve;}));slow.pcm();
 const slowRequest=crypto.randomUUID();slow.sockets[0].onmessage({data:JSON.stringify({
  type:'source_seal_requested',visit:slow.sockets[0].id,binding:'a'.repeat(64),request:slowRequest})});
 await until(()=>releaseSlow);
 try{
  slow.expireNetworkClocks();await sleep(5);
  assert(slow.engine.active,'A healthy slow upload must not end voice when an application request clock expires');
  assert(!slow.sockets[0].sent.some(v=>v.type==='source_sealed'),'Only confirmed original bytes seal a source');
  releaseSlow();await until(()=>slow.sockets[0].sent.some(v=>v.type==='source_sealed'));
  assert.equal(slow.requests.length,1,'Waiting never creates a second upload or voice call');
  assert.equal(slow.sockets.length,1);assert.equal(slow.recovered().length,0);
 }finally{releaseSlow();await slow.engine.hold();}
 const optional=fixture();await optional.start();
 optional.sockets[0].onmessage({data:JSON.stringify({type:'notice',code:'native_results_unavailable'})});
 assert(optional.engine.active,'Earlier work failure cannot end the current voice');
 optional.pcm();await optional.engine.hold();
 assert.equal(optional.sockets[0].sent.find(v=>v.type==='close').reason,'explicit_stop');
 const uncertain=fixture();await uncertain.start();
 uncertain.sockets[0].onmessage({data:JSON.stringify({type:'notice',code:'native_handoff_unconfirmed'})});
 assert(uncertain.engine.active,'An unconfirmed delegated task must not end current speech');
 assert.match(uncertain.states.at(-1).message,/couldn’t confirm/);
 assert(!uncertain.sockets[0].sent.some(v=>v.type==='close'));
 uncertain.pcm();await uncertain.engine.hold();
 assert.equal(uncertain.sockets.length,1,'Uncertain work does not open another voice call');
 assert.equal(uncertain.permission(),1,'Uncertain work does not reacquire the microphone');
 assert.equal(uncertain.sockets[0].sent.find(v=>v.type==='close').reason,'explicit_stop');
 const transient=fixture();await transient.start();
 try{
  transient.peers[0].connectionState='disconnected';transient.peers[0].onconnectionstatechange();
  assert(transient.engine.active,'Temporary WebRTC disconnection must allow the same transport to recover');
  assert.match(transient.states.at(-1).message,/reconnect/i);
  assert.equal(transient.states.at(-1).reconnecting,true,'Avatar must know the same-call transport is reconnecting');
  assert(!transient.sockets[0].sent.some(v=>v.type==='close'));
  transient.peers[0].connectionState='connected';transient.peers[0].onconnectionstatechange();
  assert.equal(transient.states.at(-1).message,'Listening');assert.equal(transient.sockets.length,1);
  assert.equal(transient.states.at(-1).reconnecting,false,'Recovered transport clears the reconnecting view');
  assert.equal(transient.permission(),1,'Transport recovery does not reopen the microphone');
  transient.peers[0].connectionState='failed';transient.peers[0].onconnectionstatechange();
  await until(()=>!transient.engine.active);assert.equal(transient.stops(),1);assert.equal(transient.sockets[0].sent.find(v=>v.type==='close').reason,'transport_failed');
  assert.equal(transient.states.at(-1).reconnecting,false,'Terminal failure must allow the existing explicit reconnect control');
 }finally{await transient.engine.hold();}
 const endedPermission=fixture();
 endedPermission.navigator.mediaDevices.getUserMedia=async()=>{endedPermission.track.readyState='ended';return endedPermission.media;};
 assert.equal(await endedPermission.engine.start(),false,'An already-ended device cannot enter Listening');
 assert.equal(endedPermission.peers.length,0);assert.equal(endedPermission.trackListeners.size,0);
 const lostMicrophone=fixture({deferUploadHash:true});await lostMicrophone.start();
 try{
  const retiredEnded=lostMicrophone.trackListeners.get('ended');
  lostMicrophone.pcm();lostMicrophone.track.readyState='ended';retiredEnded?.();
  assert(!lostMicrophone.engine.hasAudio,'A removed microphone cannot keep showing Listening');
  await until(()=>lostMicrophone.sockets[0].sent.some(v=>v.type==='close'));
  assert.equal(lostMicrophone.sockets[0].sent.find(v=>v.type==='close').reason,'capture_unavailable');
  await until(()=>!lostMicrophone.states.at(-1).working);
  assert.equal(lostMicrophone.permission(),1);assert.equal(lostMicrophone.sockets.length,1,'Device loss never automatically opens another paid session');
  assert.equal(lostMicrophone.requests.length,0,'Stop does not wait for asynchronous upload verification');
  lostMicrophone.releaseUploadHash();await until(()=>lostMicrophone.requests.length===1);
  assert.equal(lostMicrophone.requests.length,1,'Retain the exact captured prefix');
  assert.equal(lostMicrophone.requests[0].bytes,32044,'One captured second plus its WAV header');
  await until(()=>!lostMicrophone.recovered().length);
  assert.equal(lostMicrophone.trackListeners.size,0,'Release the ended listener on Stop');
  await lostMicrophone.start();retiredEnded?.();
  assert(lostMicrophone.engine.hasAudio,'An old device event cannot close a later logical visit');
  assert.equal(lostMicrophone.sockets.length,2);
 }finally{lostMicrophone.releaseUploadHash();await lostMicrophone.engine.hold();}
 const diagnosticFailure=fixture({usageFailure:true});await diagnosticFailure.start();await diagnosticFailure.engine.hold();
 assert(!diagnosticFailure.engine.active,'A diagnostic callback failure cannot break voice cleanup');
 const metered=fixture({nativeChoice:true});await metered.start();
 assert.equal(metered.usage.at(-1).backend,'native');
 metered.sockets[0].onmessage({data:JSON.stringify({type:'provider_event',event:{type:'session.usage.updated',usage:{seconds:58}}})});
 assert.equal(metered.usage.at(-1).usage.seconds,58);
 metered.sockets[0].onmessage({data:JSON.stringify({type:'closed',id:metered.sockets[0].id,finalization:{voice_usage_confirmed:true,usage_seconds:71}})});
 await until(()=>!metered.engine.active);
 assert(metered.usage.some(v=>v.finalization?.usage_seconds===71));
 assert.equal(metered.usage.at(-1).closed,true);
 assert(metered.usage.every(v=>v.binding==='a'.repeat(64)&&v.visit===metered.sockets[0].id));
 const android=fixture({nativeOutput:true,deferClose:true});await android.start();
 assert(android.order.indexOf('native-ready')<android.order.indexOf('permission'));
 assert.equal(android.audios.length,0,'Native output never creates a second HTML Audio owner');
 const remote={id:'remote-native-output'};android.peers[0].ontrack({streams:[remote]});
 assert.deepEqual(android.nativeOutputs[0].streams,[remote]);
 const nativeClosing=android.engine.hold();
 await until(()=>android.sockets[0].sent.some(v=>v.type==='close'));
 assert.equal(android.nativeOutputs[0].closed,1,'Hold releases native output before provider final usage');
 android.sockets[0].onmessage({data:JSON.stringify({type:'closed',id:android.sockets[0].id})});await nativeClosing;
 const failedOutput=fixture({nativeOutput:true});
 failedOutput.window.WebRtcNativeAudio.open=async()=>{throw Error('Native focus unavailable');};
 assert.equal(await failedOutput.engine.start(),false);assert.equal(failedOutput.permission(),0);
 assert.equal(failedOutput.audios.length,0);assert.equal(failedOutput.peers.length,0);
 const lateOutput=fixture({nativeOutput:true});let releaseOutput,outputSignal;
 lateOutput.window.WebRtcNativeAudio.open=options=>{outputSignal=options.signal;return new Promise(resolve=>{releaseOutput=resolve;});};
 const lateStarting=lateOutput.engine.start();await until(()=>releaseOutput);await lateOutput.engine.hold();
 assert.equal(outputSignal.aborted,true,'Hold also cancels the unresolved native preparation owner');
 assert.equal(await lateStarting,false);let lateCloses=0;
 releaseOutput({close(){lateCloses++;}});await until(()=>lateCloses===1);
 assert.equal(lateOutput.permission(),0);assert.equal(lateOutput.audios.length,0);
 const draining=fixture({deferClose:true});await draining.start();
 draining.peers[0].ontrack({streams:[{id:'owned-provider-audio'}]});
 assert.equal(draining.audios[0].paused,false);
 const closing=draining.engine.hold('Background pause');
 await until(()=>draining.sockets[0].sent.some(v=>v.type==='close'));
 try{
  assert.equal(draining.audios[0].paused,true,'Owned output must stop while final usage is still draining');
  assert.equal(draining.audios[0].srcObject,null,'Release local audio routing without closing provider transport early');
  assert.equal(draining.sockets[0].readyState,1,'Keep the source receiver for session.closed');
  await draining.engine.hold();assert.equal(draining.sockets[0].sent.filter(v=>v.type==='close').length,1,'Repeated lifecycle signals share one close intent');
 }finally{draining.sockets[0].onmessage({data:JSON.stringify({type:'closed',id:draining.sockets[0].id})});await closing;}
 const entry=fixture({nativeChoice:true,entryReview:true});
 assert.equal(await entry.engine.start(),false);
 assert.equal(entry.sockets.length,0,'Known disconnected visit prompts before opening the socket');
 assert.equal(entry.permission(),0);
 assert.equal(entry.states.at(-1).reviewRequired,true);
 await entry.start(true);
 assert.equal(entry.sockets.length,1);
 assert.equal(entry.sockets[0].sent[0].replacement.revision,'b'.repeat(64));
 await entry.engine.hold();
 const clicked=fixture({nativeChoice:true,entryReview:true});
 await clicked.start(false,{avatarEntry:true});
 assert.equal(clicked.sockets.length,1,'An explicit Avatar click opens exactly one fresh transport');
 assert.deepEqual(clicked.sockets[0].sent[0].replacement,{id:'12345678-1234-4234-8234-123456789abc',revision:'b'.repeat(64)});
 assert.notEqual(clicked.sockets[0].id,clicked.sockets[0].sent[0].replacement.id,'No prior creation replay');
 assert.equal(clicked.permission(),1);
 await clicked.engine.hold();
 const reconnect=fixture({nativeChoice:true,reviewFirst:true});
 assert.equal(await reconnect.engine.start(),false);await until(()=>!reconnect.engine.active);
 assert.equal(reconnect.permission(),0,'A review offer does not request microphone permission');
 assert.equal(reconnect.sockets.length,1,'No automatic replacement or retry');
 assert.match(reconnect.states.at(-1).message,/Final usage unconfirmed/);
 await reconnect.start(true);
 assert.deepEqual(reconnect.sockets[1].sent[0].replacement,{id:'12345678-1234-4234-8234-123456789abc',revision:'b'.repeat(64)});
 await reconnect.engine.hold();
 const preparation=fixture({nativeChoice:true,reviewFirst:true,failReviewedPreparation:true});
 assert.equal(await preparation.engine.start(),false);assert.equal(await preparation.engine.reconnect(),false);
 assert.equal(preparation.permission(),0,'Failed context preparation never acquires a microphone');
 const resumed=preparation.engine.reconnect();await until(()=>preparation.sockets.length===3);
 assert.equal(preparation.sockets[2].sent[0].replacement,undefined,'A consumed review must not be submitted again after preparation fails');
 assert.equal(preparation.sockets[2].sent[0].voice_continuation,'12345678-1234-4234-8234-123456789abc','Keep the reviewed voice/context owner');
 await until(()=>preparation.peers[0]?.listeners.has('icegatheringstatechange'));preparation.peers[0].ice();await until(()=>preparation.peers[0].connectionState==='connected');preparation.peers[0].started();assert.equal(await resumed,true);await preparation.engine.hold();

 const native=fixture({nativeChoice:true}),nativeStart=native.engine.start();native.backend(undefined);
 await until(()=>native.peers[0]?.listeners.has('icegatheringstatechange'));
 assert.equal(native.sockets[0].sent[0].backend,'native','The native choice freezes before admission/permission');
 native.peers[0].ice();await until(()=>native.peers[0].connectionState==='connected');native.peers[0].started();
 assert.equal(await nativeStart,true);await native.engine.hold();
 const mismatch=fixture({nativeChoice:true,modeMismatch:true});
 assert.equal(await mismatch.engine.start(),false);assert.equal(mismatch.permission(),0,'Never fall back or open the mic after a changed backend admission');
 const f=fixture(),starting=f.engine.start();
 await until(()=>f.peers[0]?.listeners.has('icegatheringstatechange'));
 assert(f.order.indexOf('admission')<f.order.indexOf('permission'));
 assert(f.order.indexOf('recorder')<f.order.indexOf('create-offer'));
 assert(!f.sockets[0].sent.some(v=>v.type==='offer'),'No incomplete ICE offer is sent');
 f.peers[0].ice();await until(()=>f.peers[0].connectionState==='connected');
 assert(f.states.at(-1).active&&!f.states.at(-1).starting,'Validated HTTP creation starts WebRTC without another startup event');
 f.peers[0].started();assert.equal(await starting,true);
 assert.equal(f.sockets[0].sent.find(v=>v.type==='offer').sdp,'v=0 gathered ICE');
 f.records.push({id:'native-original',engine:'codex',codex_visit:'native',blob:new Blob(['native original']),binding:'a'.repeat(64)});
 f.fail(true);f.pcm();await f.engine.hold();await until(()=>f.requests.length===1);
 assert.equal(f.states.at(-1).message,'Voice ended.','A confirmed close must not stay labeled Finishing');
 assert.equal(f.recovered().length,1);const original=f.recovered()[0];assert.equal(original.engine,'gpt-live');
 f.fail(false);await f.engine.retry(original);
 assert.deepEqual(f.requests[0],f.requests[1],'Explicit retry retains the identical public original');
 assert.equal(f.records.length,1);assert.equal(f.records[0].id,'native-original','Public recovery never consumes native originals');
 assert(!f.sockets.flatMap(s=>s.sent).some(v=>['session.start','response.create'].includes(v.type)));
 const oldSocket=f.sockets[0];await f.start();oldSocket.onclose();assert(f.engine.active,'Retired socket cannot close the current visit');await f.engine.hold();

 const damaged=fixture({nativeChoice:true});
 const blob=new Blob([new Uint8Array(100)],{type:'audio/wav'});
 const hash=Buffer.from(await crypto.subtle.digest('SHA-256',await blob.arrayBuffer())).toString('hex');
 const fragment=(binding,offset)=>({id:crypto.randomUUID(),fragment_group:crypto.randomUUID(),
  voice_visit:crypto.randomUUID(),engine:'gpt-live',native_fragment:true,fragment_offset:offset,
  ordinal:0,binding,blob,audio_sha256:hash});
 const incomplete=fragment('a'.repeat(64),56),intact=fragment('a'.repeat(64),0),foreign=fragment('b'.repeat(64),56);
 damaged.records.push(incomplete,intact,foreign);
 await damaged.start(false,{avatarEntry:true});
 const recovered=damaged.recovered();
 assert.equal(recovered.length,2);
 assert(recovered.some(value=>value.id===intact.fragment_group&&value.captureStop==='interrupted_prefix'));
 const download=recovered.find(value=>value.id===incomplete.id);
 assert(download.downloadOnly&&download.blob===incomplete.blob);
 await assert.rejects(damaged.engine.retry(download),/Download the retained audio/);
 await assert.rejects(damaged.engine.discard(download),/Download the retained audio/);
 assert.equal(damaged.requests.length,0);
 await damaged.engine.hold();
 assert.deepEqual(damaged.records,[incomplete,intact,foreign],'No old recovery record is changed by a fresh entry');

 // The first seal fixes exact frames before awaiting uploads. Later microphone
 // frames keep recording; duplicate control cannot move the boundary or upload
 // another original. This is a raw prefix, never a completed speech/work claim.
 const sealed=fixture();await sealed.start();let releaseUpload;
 sealed.uploads(()=>new Promise(resolve=>{releaseUpload=resolve;}));sealed.pcm();sealed.boundaryTail(1000);
 const firstSeal=crypto.randomUUID(),sealSocket=sealed.sockets[0];
 const sealEvent=request=>sealSocket.onmessage({data:JSON.stringify({type:'source_seal_requested',
  visit:sealSocket.id,binding:'a'.repeat(64),request,delegation:'trusted-client-task'})});
 const acknowledgments=()=>sealSocket.sent.filter(row=>row.type==='source_sealed');
 sealEvent(firstSeal);await until(()=>releaseUpload);sealed.pcm();releaseUpload();
 await until(()=>acknowledgments().length===1);
 assert.deepEqual(acknowledgments()[0],{type:'source_sealed',request:firstSeal,through_ordinal:1,capture_bytes:33000});
 assert(sealed.engine.active);assert.equal(sealed.requests.length,1);assert.equal(sealed.requests[0].bytes,33044,'Worklet tail must be included before sealing');
 sealEvent(firstSeal);await until(()=>acknowledgments().length===2);
 assert.deepEqual(acknowledgments()[1],acknowledgments()[0]);assert.equal(sealed.requests.length,1);
 sealed.uploads(async()=>{});sealEvent(crypto.randomUUID());await until(()=>acknowledgments().length===3);
 assert.equal(acknowledgments()[2].through_ordinal,2);assert.equal(acknowledgments()[2].capture_bytes,65000);
 assert.equal(sealed.requests.length,2);await sealed.engine.hold();

 const missing=fixture();await missing.start();missing.fail(true);missing.pcm();
 missing.sockets[0].onmessage({data:JSON.stringify({type:'source_seal_requested',visit:missing.sockets[0].id,
  binding:'a'.repeat(64),request:crypto.randomUUID(),delegation:'trusted-client-task'})});
 await until(()=>!missing.engine.active);
 assert(!missing.sockets[0].sent.some(row=>row.type==='source_sealed'));
 assert.equal(missing.recovered().length,1);assert.equal(missing.requests.length,1,'Failed originals are never uploaded again by source sealing');

 const changedSource=fixture();await changedSource.start();let releaseChanged;
 changedSource.uploads(()=>new Promise(resolve=>{releaseChanged=resolve;}));changedSource.pcm();
 changedSource.sockets[0].onmessage({data:JSON.stringify({type:'source_seal_requested',
  visit:changedSource.sockets[0].id,binding:'a'.repeat(64),request:crypto.randomUUID()})});
 await until(()=>releaseChanged);changedSource.binding('b'.repeat(64));releaseChanged();
 await until(()=>!changedSource.engine.active);
 assert(!changedSource.sockets[0].sent.some(row=>row.type==='source_sealed'),'A late upload cannot acknowledge another conversation');

 const empty=fixture();await empty.start();empty.sockets[0].onmessage({data:JSON.stringify({
  type:'source_seal_requested',visit:empty.sockets[0].id,binding:'a'.repeat(64),request:crypto.randomUUID()})});
 await until(()=>empty.sockets[0].sent.some(row=>row.type==='source_sealed'));
 assert.equal(empty.sockets[0].sent.find(row=>row.type==='source_sealed').capture_bytes,0);
 assert.equal(empty.requests.length,0);await empty.engine.hold();

 const denied=fixture({nativeChoice:true,prepareVoice:true});
 denied.navigator.mediaDevices.getUserMedia=async()=>{throw new DOMException('Synthetic refusal','NotAllowedError');};
 assert.equal(await denied.engine.start({avatarEntry:true}),false);
 assert.equal(denied.sockets[0].sent.filter(v=>v.type==='close').length,1);
 assert(!denied.sockets[0].sent.some(v=>v.type==='offer'));
 assert.match(denied.states.at(-1).message,/Microphone access was denied/);
 assert.equal(await denied.engine.reconnect(),false);
 const admission=denied.sockets[1].sent[0];
 assert.equal(admission.voice_start,'new');
 assert(!admission.voice_continuation,'A visit cancelled before its offer cannot become a continuation');
 const permission=fixture();let resolvePermission;
 permission.navigator.mediaDevices.getUserMedia=()=>new Promise(resolve=>{resolvePermission=resolve;});
 const retired=permission.engine.start();await until(()=>resolvePermission);await permission.engine.hold();
 assert.equal(await retired,false);assert.equal(await permission.engine.start(),false,'No second permission request while the first is unresolved');
 resolvePermission(permission.media);await until(()=>permission.stops()===1);assert(!permission.sockets[0].sent.some(v=>v.type==='offer'));
 permission.navigator.mediaDevices.getUserMedia=async()=>{permission.track.readyState='live';return permission.media;};await permission.start();await permission.engine.hold();

 const recorder=fixture();let resolveRecorder;const open=recorder.window.StreamingVoice.openCapture;
 recorder.window.StreamingVoice.openCapture=()=>new Promise(resolve=>{resolveRecorder=resolve;});
 const retiredRecorder=recorder.engine.start();await until(()=>resolveRecorder);await recorder.engine.hold();assert.equal(await retiredRecorder,false);
 let lateClosed=0;resolveRecorder({close(){lateClosed++;}});await until(()=>lateClosed===1);
 recorder.window.StreamingVoice.openCapture=open;await recorder.start();await recorder.engine.hold();

 const ice=fixture(),retiredIce=ice.engine.start();await until(()=>ice.peers[0]?.listeners.has('icegatheringstatechange'));
 await ice.engine.hold();assert.equal(await retiredIce,false);assert.equal(ice.peers[0].listeners.size,0,'Retired ICE listener is removed');
 assert(!ice.sockets[0].sent.some(v=>v.type==='offer'));
 const history=fixture(),id=crypto.randomUUID(),olderId=crypto.randomUUID();let fail=true,reads=0;
 const first={event_id:'one',event:{event_id:'one',type:'session.input_transcript.delta',delta:'Mi corrección'}},
  second={event_id:'two',event:{event_id:'two',type:'session.output_transcript.delta',delta:'Confirmado.'}};
 history.history(async url=>{reads++;
  if(url.endsWith('/visits'))return {ok:true,json:async()=>({visits:[{id,created_at:1,state:'created'}],more:true,before:id})};
  if(url.includes('?before='))return {ok:true,json:async()=>({visits:[{id:olderId,created_at:0,state:'closed'}],more:false,before:null})};
  if(url.includes(olderId))return {ok:true,json:async()=>({items:[],after:0,revision:null,more:false})};
  if(url.includes('after=0'))return {ok:true,json:async()=>({items:[first],after:100,revision:'source',more:true})};
  if(fail)return {ok:false};
  return {ok:true,json:async()=>({items:[second],after:200,revision:'source',more:false})};
 });
 await assert.rejects(history.engine.restoreHistory());assert.equal(history.items.length,0,'Failed paged reads do not animate a partial visit');
 const afterFailure=reads;await history.engine.restoreHistory();assert.equal(reads,afterFailure,'Presence does not loop a failed source read');
 fail=false;await history.engine.restoreHistory(false,true);assert.deepEqual(history.items.map(v=>v.item.event_id),['one','two']);
 assert.equal(history.historyBatches.length,1);assert.equal(history.items[1].source_order,1);assert(history.items.every(v=>v.history));
 const beforeReads=reads;await history.engine.restoreHistory();assert.equal(reads,beforeReads,'Presence refresh does not rescan sources');
 await history.engine.restoreHistory(true);assert.equal(history.historyStates.at(-1).more,false);
 assert.equal(history.permission(),0);assert.equal(history.sockets.length,0);assert.equal(history.requests.length,0);
 history.engine.resetHistory();let finish;
 history.history(()=>new Promise(resolve=>{finish=resolve;}));const pending=history.engine.restoreHistory();await until(()=>finish);
 history.binding('b'.repeat(64));finish({ok:true,json:async()=>({visits:[{id,created_at:1}],more:false})});
 await assert.rejects(pending);assert.equal(history.items.length,2,'Changed binding cannot publish stale history');
 const returned=fixture();let returnReads=0,latestReads=0,failTail=true,wrongStatus=false;
 returned.history(async url=>({ok:true,json:async()=>url.endsWith('/visits')?
  {visits:[{id,created_at:0,state:'closed'}],more:true,before:id}:{items:[],after:0,revision:null,more:false}}));
 await returned.engine.restoreHistory();
 const initialBatches=returned.historyBatches.length;
 await returned.start();const ownVisit=returned.sockets[0].id;
 returned.history(async url=>{
  returnReads++;
  if(url.endsWith('/visits')){latestReads++;return {ok:true,json:async()=>({visits:[{id,created_at:2,state:'closed'}],more:false})};}
  if(url.endsWith('/visits/'+ownVisit))return {ok:true,json:async()=>({id:wrongStatus?id:ownVisit,created_at:1,state:'closed'})};
  if(url.includes('?before=')){
   assert(url.endsWith('?before='+id),'Exact return must preserve the previous history cursor');
   return {ok:true,json:async()=>({visits:[],more:false})};
  }
  assert(url.includes(ownVisit));
  if(url.includes('after=0'))return {ok:true,json:async()=>({items:[first],after:100,revision:'source',more:true})};
  return {ok:!failTail,json:async()=>({items:[second],after:200,revision:'source',more:false})};
 });
 await returned.engine.reconcileHistory();assert.equal(returnReads,0,'Do not snapshot the active visit');
 await returned.engine.hold();
 await assert.rejects(returned.engine.reconcileHistory());
 assert.equal(returned.historyBatches.length,initialBatches,'Do not publish a partial snapshot on return');
 failTail=false;await returned.engine.restoreHistory(false,true);
 assert.equal(returned.historyBatches.length,initialBatches+1);
 assert.deepEqual(returned.historyBatches.at(-1).map(value=>value.visit),[ownVisit,ownVisit]);
 assert.equal(latestReads,0,'Return and explicit retry read the exact visit even when the latest visit moved');
 wrongStatus=true;const beforeForeign=returnReads;
 await assert.rejects(returned.engine.reconcileHistory());
 assert.equal(returnReads,beforeForeign+1,'A different visit identity cannot reach the source page');
 assert.equal(returned.historyBatches.length,initialBatches+1);
 await returned.engine.restoreHistory(true,true);
 assert.equal(returned.historyStates.at(-1).more,false);
 const vm=require('node:vm');
 const backupMsg='Live conversation uses OpenAI; Ratios is for reading replies.';
 for(const voiceName of ['cedar','willow']){
  const backupNotice=fixture({voiceBackup:{provider:'openai-live',voice:voiceName,configured_voice:'profunda_octava',reason:'local_command_read_aloud_only',message:backupMsg}});
  await backupNotice.start();
  const activeState=backupNotice.states.find(s=>s.active===true&&s.voiceNotice===backupMsg);
  assert(activeState,`Active Live state (${voiceName}) should surface voiceNotice for the modal`);
  // Exercise real voice-mode.js modal to confirm voiceNotice is visible while listening===true.
  const mk=tag=>({tagName:tag.toUpperCase(),children:[],dataset:{},attributes:{},handlers:{},style:{},
    classList:{add(){},remove(){},toggle(){}},
    setAttribute(k,v){this.attributes[k]=String(v);},getAttribute(k){return this.attributes[k]??null;},removeAttribute(k){delete this.attributes[k];},
    addEventListener(k,fn){this.handlers[k]=fn;},
    append(...xs){for(const x of xs){x.parentNode=this;this.children.push(x);}},
    before(n){this.beforeNode=n;},replaceWith(){},focus(){},showModal(){this.open=true;},close(){this.open=false;},
  });
  const body=mk('body'),portrait=mk('div');body.append(portrait);
  const vmDoc={hidden:false,activeElement:null,body,createElement:mk,createComment:()=>mk('#comment'),addEventListener(){}};
  const vmCtx=vm.createContext({window:{addEventListener(){},matchMedia:()=>({matches:false,addEventListener(){}})},document:vmDoc,setTimeout,clearTimeout});
  vm.runInContext(fs.readFileSync('dashboard/web/voice-mode.js','utf8'),vmCtx);
  const mode=vmCtx.window.ConversationVoiceMode.mount({portrait,canEnter:()=>true,canStart:()=>true,onEnter(){},onSpeak(){},onSuspend(){},onLeave(){},getAttention:()=>0});
  mode.configure(true,true);
  portrait.handlers.click({isTrusted:true});
  mode.update({continuousState:activeState});
  const dialog=body.children.find(c=>c.tagName==='DIALOG');
  const noticeEl=dialog.children.find(c=>c.dataset?.voiceNotice==='true');
  assert(noticeEl,'Expected dedicated voiceNotice element in voice-mode dialog');
  assert.equal(noticeEl.hidden,false,'voiceNotice must be visible while Live conversation is active/listening');
  assert.equal(noticeEl.textContent,backupMsg);
  await backupNotice.engine.hold();
  mode.update({continuousState:backupNotice.states.at(-1)});
  assert.equal(noticeEl.hidden,true,'voiceNotice clears when Live session ends');
  mode.close();
 }
 // Verify Spanish localization of Live voiceNotice in openai-live.js.
 {
  const esNotice=fixture({voiceBackup:{provider:'openai-live',voice:'cedar',configured_voice:'profunda_octava',reason:'local_command_read_aloud_only',message:backupMsg}});
  esNotice.navigator.language='es-AR';
  await esNotice.start();
  const esActive=esNotice.states.find(s=>s.active===true&&s.voiceNotice==='La conversación en vivo usa OpenAI; Ratios es para leer respuestas.');
  assert(esActive,'Expected Spanish Live voiceNotice when navigator.language is es-AR');
  await esNotice.engine.hold();
 }
 // Exercise real voice-studio.js for local-command model-swap compatibility, disabled audition,
 // zero display of raw profunda_octava id (button & unnamed saved option), and reading-only Use copy.
 {
  const mk=tag=>({tagName:tag.toUpperCase(),children:[],dataset:{},attributes:{},handlers:{},style:{},value:'',textContent:'',disabled:false,hidden:false,
    classList:{add(){},remove(){},toggle(){}},
    setAttribute(k,v){this.attributes[k]=String(v);},getAttribute(k){return this.attributes[k]??null;},removeAttribute(k){delete this.attributes[k];},
    addEventListener(k,fn){this.handlers[k]=fn;},
    append(...xs){for(const x of xs){x.parentNode=this;this.children.push(x);}},
    replaceChildren(...xs){this.children=[];this.append(...xs);},
    querySelectorAll(sel){
      const out=[];
      const walk=el=>{for(const c of el.children||[]){
        if(sel==='button'&&c.tagName==='BUTTON')out.push(c);
        else if(sel==='[data-sample-play]'&&c.dataset?.samplePlay)out.push(c);
        walk(c);
      }};
      walk(this);return out;
    },
  });
  const container=mk('div');
  const previewPosts=[];
  const oldRevId='11111111-1111-4111-8111-111111111111';
  let voiceState={
    generation:1,
    active:oldRevId,
    audition_available:true,
    compatible_models:['gpt-live-1.1'],
    profiles:[
      {provider:'openai',api:'gpt-live',model:'gpt-live-1.1',voice:'cedar'},
      {provider:'local-command',api:'read-aloud',model:'ratios-t2-es-ar',voice:'profunda_octava'},
    ],
    versions:[{
      id:oldRevId,delivery:'',
      profile:{provider:'local-command',api:'read-aloud',model:'ratios-v2-es-ar',voice:'profunda_octava'},
    }],
  };
  const api=async(route,body)=>{
    if(route==='interaction/avatars/voice'&&!body)return voiceState;
    if(route==='interaction/avatars/voice'&&body?.action==='use'){
      voiceState={...voiceState,generation:voiceState.generation+1,active:body.id};
      return {generation:voiceState.generation,active:voiceState.active,versions:voiceState.versions};
    }
    if(route==='interaction/avatars/voice/previews'){
      if(body)previewPosts.push(body);
      return {generation:0,batches:[]};
    }
    throw Error('Unexpected route '+route);
  };
  const studioDoc={hidden:false,documentElement:{lang:'en'},addEventListener(){},createElement:mk,createElementNS:(_ns,tag)=>({...mk(tag),namespaceURI:_ns})};
  const studioCtx=vm.createContext({window:{addEventListener(){}},navigator:{language:'en'},document:studioDoc,TextEncoder,URL,Blob,crypto:require('node:crypto').webcrypto});
  vm.runInContext(fs.readFileSync('dashboard/web/voice-studio.js','utf8'),studioCtx);
  const studio=studioCtx.window.VoiceStudioUI.mount({parent:container,api,credential:()=>'cred'});
  studio.open();
  await new Promise(r=>setTimeout(r,20));
  const findAll=(el,pred)=>el.children.flatMap(c=>[...(pred(c)?[c]:[]),...findAll(c,pred)]);
  const useBtn=findAll(container,c=>c.tagName==='BUTTON'&&c.textContent==='Use this voice')[0];
  const listenBtn=findAll(container,c=>c.tagName==='BUTTON'&&(c.className||'').includes('voice-studio-play'))[0];
  assert(useBtn&&listenBtn,'Expected Use and Listen controls in Voice Studio');
  assert.equal(useBtn.disabled,false,'Saved local-command revision stays compatible across model swap (v2 -> t2)');
  assert.equal(listenBtn.disabled,true,'Listen preview button must be disabled for local-command profile');
  const localBtn=findAll(container,c=>c.tagName==='BUTTON'&&c.dataset?.voice==='profunda_octava')[0];
  assert(localBtn,'Expected local-command voice button');
  assert.equal(localBtn.textContent,'Ratios','Local-command button must show Ratios, never raw voice id');
  const savedOptions=findAll(container,c=>c.tagName==='OPTION');
  assert(savedOptions.some(o=>o.textContent.includes('Ratios')),'Unnamed saved local revision must fall back to Ratios');
  const allVisibleText=findAll(container,c=>typeof c.textContent==='string').map(c=>c.textContent).join('\n');
  assert(!allVisibleText.includes('profunda_octava'),'Voice Studio must never display raw profunda_octava id');
  useBtn.handlers.click();
  await new Promise(r=>setTimeout(r,20));
  const statusText=findAll(container,c=>c.attributes?.role==='status').map(c=>c.textContent).join('\n');
  assert(statusText.includes('Chosen for reading replies aloud. Live voice chats use OpenAI.'),'Reading-only Use confirmation must accurately state reading-only scope');
  assert(!statusText.includes('next voice chat'),'Reading-only Use confirmation must not promise next voice chat');
  localBtn.handlers.click();
  await new Promise(r=>setTimeout(r,20));
  assert.equal(previewPosts.length,0,'Clicking a Ratios local-command voice must not call OpenAI preview audition');
  studio.reset();
 }
 console.log('Public Live: admission/ICE/started ordering, exact original recovery, source sealing with later frames/duplicate control/missing uploads/empty prefix/changed owner, engine isolation/retirement fences and paged history passed.');
})().catch(error=>{console.error(error);process.exitCode=1;});
