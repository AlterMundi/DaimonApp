"use strict";
window.VoiceInput = (() => {
  // Ordinary capture owns one unfinished original; explicit continuous mode can
  // retain two in-flight originals, together <=20MiB, in the same recovery key.
  // Native originals durably retained for review share that byte budget and
  // have a128-record ceiling; they never count as completed human speech. Never evict an
  // uncertain original for capacity. Matching confirmation/explicit discard
  // retires it. Reload only reads. Older clients retain the unknown two-item
  // envelope rather than overwriting it; use this decoder to recover both.
  function captureDatabase(){
    let opening;
    return async function db(){
      if(!opening)opening=new Promise((resolve,reject)=>{
        let settled=false;const timer=setTimeout(()=>{settled=true;reject(Error('Local recording storage timed out'));},3000);
        const request=window.indexedDB.open('daimon-voice-recovery',1);
        request.onupgradeneeded=()=>{request.result.createObjectStore('capture');};
        request.onsuccess=()=>{clearTimeout(timer);if(settled){request.result.close();return;}settled=true;resolve(request.result);};
        request.onerror=request.onblocked=()=>{clearTimeout(timer);settled=true;reject(Error('Local recording storage unavailable'));};
      });
      return opening;
    };
  }
  // Copies of recordings the server holds without their words yet. They live
  // apart from the unfinished ones, so they never hold up a new recording, and
  // the oldest leave first: the server has the original of every one. They are
  // for the person to save; a new transcription never uses them. Each is one
  // person's, and this is the one rule for whether it is still alive.
  const keptAlive=(item,person,sha)=>!!item?.id&&!!item.person&&!!item.audio_sha256&&Number.isFinite(item.blob?.size)
    &&Date.now()-item.kept_at<30*24*3600*1000&&(person===undefined||item.person===person)&&(sha===undefined||item.audio_sha256===sha);
  function keptStore(){
    if(!window.indexedDB)return;
    const db=captureDatabase(),limit=16,room=20*1024*1024;
    // Every change names exactly what it touches: one that finishes late, after
    // someone else came in, cannot take what is theirs.
    async function change(edit){
      const value=await db();return new Promise((resolve,reject)=>{
        const tx=value.transaction('capture','readwrite'),store=tx.objectStore('capture'),last=store.get('kept-owner'),request=store.get('kept');let items=[];
        const timer=setTimeout(()=>{try{tx.abort();}catch{}reject(Error('Local recording copies timed out'));},3000);
        request.onsuccess=()=>{
          const old=request.result,stored=old?.schema==='telecodex.voice-kept/v1'&&Array.isArray(old.items)?old.items:[];
          items=edit(stored.filter(v=>keptAlive(v)),last.result,store);
          let size=items.reduce((sum,v)=>sum+v.blob.size,0);
          while(items.length>limit||size>room)size-=items.shift().blob.size;
          if(items.length===stored.length&&items.every((v,n)=>v===stored[n]))return;
          if(items.length)store.put({schema:'telecodex.voice-kept/v1',items},'kept');else store.delete('kept');
        };
        tx.oncomplete=()=>{clearTimeout(timer);resolve(items);};tx.onerror=tx.onabort=()=>{clearTimeout(timer);reject(Error('Local recording copies unavailable'));};
      });
    }
    const same=(a,b)=>a.id===b.id&&a.audio_sha256===b.audio_sha256&&a.person===b.person;
    return {
      // A person the page verified leaves the store to their own copies.
      enter:person=>change((items,last,store)=>{
        if(last?.person!==person)store.put({person,at:Date.now()},'kept-owner');
        return items.filter(v=>keptAlive(v,person));
      }),
      refuse:person=>change(items=>items.filter(v=>!keptAlive(v,person))),
      // Unless someone else was verified, here or in another page, since it was taken in.
      keep:({ended,...item})=>change((items,last)=>last&&last.person!==item.person&&last.at>item.kept_at?items:[...items.filter(v=>!same(v,item)),item]),
      release:item=>change(items=>items.filter(v=>!same(v,item))),
      sweep:()=>change(items=>items)
    };
  }
  function recoveryStore(key='pending') {
    if(!['pending','codex_voice'].includes(key))throw Error('Unknown recording recovery key');
    if(!window.indexedDB)return;
    const db=captureDatabase();
    async function operation(mode,change){
      const value=await db();return new Promise((resolve,reject)=>{
        const tx=value.transaction('capture',mode),store=tx.objectStore('capture'),request=store.get(key);let result;
        const other=mode==='readwrite'?store.get(key==='pending'?'codex_voice':'pending'):undefined;
        let ready=false,otherReady=!other;
        const timer=setTimeout(()=>{try{tx.abort();}catch{}reject(Error('Local recording recovery timed out'));},3000);
        const changeReady=()=>{if(!ready||!otherReady)return;try{result=change(store,request.result,other?.result);}catch(error){reject(error);tx.abort();}};
        request.onsuccess=()=>{ready=true;changeReady();};
        if(other)other.onsuccess=()=>{otherReady=true;changeReady();};
        tx.oncomplete=()=>{clearTimeout(timer);resolve(result);};tx.onerror=tx.onabort=()=>{clearTimeout(timer);reject(Error('Local recording recovery unavailable'));};
      });
    }
    function records(old){
      if(!old)return [];
      if(['telecodex.voice-recovery/v5','telecodex.voice-recovery/v6','telecodex.voice-recovery/v7','telecodex.voice-recovery/v8'].includes(old.schema)){
        if(!Array.isArray(old.items)||!old.items.length||old.items.length>128||old.items.some(v=>!v.id||!v.blob||v.transcriptionProfile!==undefined&&!['openai','previous',...(!old.schema.endsWith('/v5')?['openai-live','previous-live']:[])].includes(v.transcriptionProfile))||new Set(old.items.map(v=>v.id)).size!==old.items.length||old.items.reduce((sum,v)=>sum+v.blob.size,0)>20*1024*1024)throw Error('Recording profile recovery is malformed');
        if(old.items.some(v=>v.avatarInterrupt!==undefined&&(!old.schema.endsWith('/v8')||v.avatarInterrupt!==true||v.transcriptionProfile!=='openai-live'||v.dictation||v.foreground_dialogue||v.captureStop)))throw Error('Interruption recovery is malformed');
        for(const item of old.items.filter(v=>v.dictation)){
          const d=item.dictation;
          if(!['telecodex.voice-recovery/v7','telecodex.voice-recovery/v8'].includes(old.schema)||typeof d.text!=='string'||!d.text.trim()||new TextEncoder().encode(d.text).length>32768||typeof d.automatic!=='string'||new TextEncoder().encode(d.automatic).length>65536||typeof d.automaticFinal!=='boolean'||!d.audio||!d.transcript)throw Error('Edited recording recovery is malformed');
        }
        return [...old.items];
      }
      if(['telecodex.voice-recovery/v3','telecodex.voice-recovery/v4'].includes(old.schema)){
        if(!Array.isArray(old.items)||old.items.length<(old.schema.endsWith('/v4')?1:3)||old.items.length>128||
            old.items.some(v=>!v.id||!v.blob||!Number.isFinite(v.blob.size))||
            new Set(old.items.map(v=>v.id)).size!==old.items.length||
            old.items.reduce((sum,v)=>sum+v.blob.size,0)>20*1024*1024)throw Error('Recording recovery is malformed');
        if(old.schema.endsWith('/v4')&&!old.items.some(v=>v.native_fragment===true))throw Error('Recording fragment envelope changed');
        for(const item of old.items.filter(v=>v.native_fragment===true)){
          if(!/^[a-f0-9-]{36}$/.test(item.fragment_group||'')||!Number.isSafeInteger(item.fragment_offset)||item.fragment_offset<0||item.fragment_offset>31*32000||!Number.isInteger(item.ordinal)||item.ordinal<0||item.ordinal>=32||item.native_review!==true||item.blob.size<=44||item.blob.size>64044)throw Error('Recording fragment is malformed');
        }
        return [...old.items];
      }
      if(old.schema==='telecodex.voice-recovery/v2'){
        if(!Array.isArray(old.items)||old.items.length!==2)throw Error('Recording recovery is malformed');
        return [...old.items];
      }
      if(!old.id||!old.blob)throw Error('Unknown recording recovery format');
      return [old];
    }
    function storeRecords(store,items){
      if(!items.length)store.delete(key);
      else if(items.some(v=>v.avatarInterrupt))store.put({schema:'telecodex.voice-recovery/v8',items},key);
      else if(items.some(v=>v.dictation))store.put({schema:'telecodex.voice-recovery/v7',items},key);
      else if(items.some(v=>['openai-live','previous-live'].includes(v.transcriptionProfile)))store.put({schema:'telecodex.voice-recovery/v6',items},key);
      else if(items.some(v=>v.transcriptionProfile!==undefined))store.put({schema:'telecodex.voice-recovery/v5',items},key);
      else if(items.some(v=>v.native_fragment===true))store.put({schema:'telecodex.voice-recovery/v4',items},key);
      else store.put(items.length===1?items[0]:{schema:items.length>2?'telecodex.voice-recovery/v3':'telecodex.voice-recovery/v2',items},key);
    }
    function boundedRecords(store,items,other){
      const combined=[...items,...records(other)];
      if(combined.reduce((n,v)=>n+(v.dictation?new TextEncoder().encode(JSON.stringify(v.dictation)).length:0),0)>262144)throw Error('Edited recording recovery is full');
      if(combined.length>128||combined.some(v=>!Number.isFinite(v.blob?.size))||combined.reduce((sum,v)=>sum+v.blob.size,0)>20*1024*1024)throw Error('Recording recovery limit reached');
      items.sort((a,b)=>(a.capture_started||0)-(b.capture_started||0));storeRecords(store,items);
    }
    function nativeBundle(value,fragments){
      if(key!=='codex_voice'||!Array.isArray(fragments)||fragments.length>32||new Set(fragments.map(v=>v.id)).size!==fragments.length)throw Error('Select exact native recording fragments');
      if(value&&(!value.blob||value.blob.size>20*1024*1024||value.native_fragment||new Blob([JSON.stringify({...value,blob:undefined})]).size>65536))throw Error('Invalid sealed native recording');
      return operation('readwrite',(store,old,other)=>{
        const items=records(old);
        const group=value?.id||fragments[0]?.fragment_group;
        if(fragments.some(v=>v.fragment_group!==group)||items.filter(v=>v.native_fragment===true&&v.fragment_group===group).length!==fragments.length)throw Error('Native recording fragment group changed');
        for(const ref of fragments){
          const item=items.find(v=>v.id===ref.id);
          if(!item||item.native_fragment!==true||item.audio_sha256!==ref.audio_sha256||item.binding!==ref.binding||item.fragment_group!==ref.fragment_group||item.fragment_offset!==ref.fragment_offset||value&&(item.binding!==value.binding||item.fragment_group!==value.id||item.codex_visit!==value.codex_visit||item.ordinal!==value.ordinal))throw Error('Native recording fragments changed');
        }
        const retained=items.filter(v=>!fragments.some(ref=>ref.id===v.id));
        if(value){if(retained.some(v=>v.id===value.id||v.binding!==value.binding))throw Error('Native recording identity changed');retained.push(value);}
        boundedRecords(store,retained,other);
      });
    }
    return {
      read:()=>operation('readonly',(_store,old)=>records(old)[0]),
      list:()=>operation('readonly',(_store,old)=>records(old)),
      put:(value,parallel=false)=>{
        const {blob,...meta}=value;
        if(value.native_fragment===true&&(key!=='codex_voice'||!value.fragment_group||!Number.isSafeInteger(value.fragment_offset)))return Promise.reject(Error('Invalid native recording fragment'));
        if(value.avatarInterrupt!==undefined&&(value.avatarInterrupt!==true||value.transcriptionProfile!=='openai-live'||value.dictation||value.foreground_dialogue||value.captureStop))return Promise.reject(Error('Invalid interruption recording'));
        if(!blob || blob.size>20*1024*1024 || new Blob([JSON.stringify(meta)]).size>65536)return Promise.reject(Error('Recording recovery limit reached'));
        return operation('readwrite',(store,old,other)=>{
          const items=records(old),index=items.findIndex(v=>v.id===value.id);
          if(value.native_fragment===true&&items.some(v=>v.id===value.fragment_group))throw Error('Native recording group is already sealed');
          if(index>=0){
            const prior=items[index];
            const markBeforeSend=prior.avatarInterrupt===undefined&&value.avatarInterrupt===true
              &&!prior.submissionRequested&&!prior.uncertainSubmission;
            if(prior.audio_sha256!==value.audio_sha256||prior.binding!==value.binding
                ||prior.avatarInterrupt!==value.avatarInterrupt&&!markBeforeSend)throw Error('Recording identity changed');
            items[index]=value;
          }
          else{
            if(items.length>=128||(parallel?items.filter(v=>v.native_review!==true&&v.reconnect_review!==true).length>=2:items.length>=1)||items.some(v=>v.binding!==value.binding))throw Error('Another unfinished recording is retained');
            items.push(value);
          }
          boundedRecords(store,items,other);
        });
      },
      sealNative:(value,fragments)=>nativeBundle(value,fragments),
      discardNative:fragments=>nativeBundle(undefined,fragments),
      review:value=>operation('readwrite',(store,old)=>{
        const items=records(old),item=items.find(v=>v.id===value.id);
        if(!item||item.audio_sha256!==value.audio_sha256||item.binding!==value.binding||
            !item.foreground_dialogue||item.foreground_dialogue!==value.foreground_dialogue)throw Error('Original review changed');
        item.native_review=true;storeRecords(store,items);
      }),
      reconnect:(values,binding,conversation=false)=>operation('readwrite',(store,old)=>{
        const items=records(old);
        if(items.some(v=>v.binding!==binding))throw Error('Reconnect recovery binding changed');
        for(const value of values){
          const item=items.find(v=>v.id===value.id);
          if(!item||item.binding!==value.binding||item.audio_sha256!==value.audio_sha256||!value.audio_sha256)throw Error('Reconnect recording changed');
          const eligible=conversation
            ?item.transcriptionProfile==='openai-live'&&!item.foreground_dialogue&&!item.submissionRequested&&!item.uncertainSubmission
            :item.foreground_dialogue&&item.foreground_dialogue===value.foreground_dialogue;
          if(!eligible)throw Error('Reconnect recording changed');
          item.reconnect_review=true; // Local review only; never a server receipt.
        }
        if(items.some(v=>v.native_review!==true&&v.reconnect_review!==true)||items.length>=128)throw Error('Review retained recordings before reconnecting');
        storeRecords(store,items);
      }),
      remove:value=>operation('readwrite',(store,old)=>storeRecords(store,records(old).filter(v=>v.id!==value.id||v.audio_sha256!==value.audio_sha256)))
    };
  }

  function mount({api, headers, getBinding, beforeOriginal, onOriginalAttempt=()=>{}, onOriginalDiscard=()=>{}, startRead=()=>undefined, onInput, onTiming=()=>{}, onTranscript=()=>{}, getReply=()=>undefined, getPlayback=()=>undefined, getCaptureQuestions=()=>undefined, canEditDraft=()=>false, getTranscriptionProfile=()=>undefined, canFinalizeOpenAIFile=()=>false, getVisual=()=>undefined, getFiles=()=>undefined, onFilesSent=()=>{}, onVisualSent=()=>{}, pauseAudio, onActivity=()=>{}, onLevel=()=>{}, getLevelSink=()=>undefined, unauthorized, telegram, onLocalDiscard=()=>{}, onKept=()=>{}}) {
    const box=document.querySelector('#conversation-voice'), button=document.querySelector('#conversation-talk'),send=document.querySelector('#conversation-send');
    const discard=document.querySelector('#conversation-voice-discard'), check=document.querySelector('#conversation-voice-check');
    const state=document.querySelector('#conversation-voice-state'),save=document.querySelector('#conversation-voice-save'),review=document.querySelector('#conversation-recording-review');
    const remaining=document.querySelector('#conversation-voice-remaining');
    const OPENING_MILLIS=20000,CONTEXT_WAIT_MILLIS=750,RECORDING_MILLIS=120000,clock=()=>window.performance?.now?.()??Date.now();
    // `visit` numbers each time someone comes in or the page no longer knows who
    // it is: what an earlier one was still doing changes nothing here.
    const copies=keptStore(),kept=new Map(),saving=new Map();let person,visit=0;
    const written=value=>{const proof=value.voice?.transcription;return proof?.capture_id===value.id&&!!proof.audio_sha256&&proof.audio_sha256===value.voice.audio_sha256;};
    const awaitsWords=value=>!written(value)&&(!!value.voice?.transcription||['preparing','preparation_unconfirmed'].includes(value.phase));
    const copyOf=(id,sha)=>{const item=kept.get(id);return person&&sha&&keptAlive(item,person,sha)?item:undefined;};
    function holding(items){
      const before=new Map(kept);kept.clear();
      for(const item of items)if(person&&keptAlive(item,person))kept.set(item.id,item);
      for(const id of new Set([...before.keys(),...kept.keys()]))if(before.get(id)!==kept.get(id))onKept(id);
    }
    async function releaseCopy(value){
      if(!written(value))return;
      endSaving(item=>item.id===value.id&&item.audio_sha256===value.voice.audio_sha256);
      const item=kept.get(value.id),owned=visit;
      if(!item||item.audio_sha256!==value.voice.audio_sha256)return;
      try{const items=await copies.release(item);if(owned===visit)holding(items);}catch{}
    }
    // Taken in as its upload is confirmed, before anything else can happen, so
    // that whatever ends it on the way finds it. The receipt says whose it is; it
    // does not say who is here now, so by itself it shows the copy to nobody.
    function admitCopy(value,frozen){
      if(!copies||frozen.dictation||!awaitsWords(value))return;
      if(!Array.isArray(value.entry_binding)||value.entry_binding[0]===undefined)return;
      const item={id:frozen.id,person:String(value.entry_binding[0]),kept_at:Date.now(),audio_sha256:frozen.audio_sha256,mime:frozen.mime,blob:frozen.blob};
      saving.set(item.id,item);return item;
    }
    // Written apart from the next recording, which does not wait for it.
    async function keepCopy(item){
      if(!item)return;
      try{
        if(item.ended)return;
        let items=await copies.keep(item);
        if(item.ended)items=await copies.release(item);
        if(person===item.person)holding(items);
      }catch{}finally{if(saving.get(item.id)===item)saving.delete(item.id);}
    }
    function endSaving(over){for(const item of saving.values())if(over(item))item.ended=true;}
    async function reread(){const owned=visit,items=await copies.sweep();if(owned===visit)holding(items);}
    // Each copy an earlier visit left is asked for once: its words may have come since.
    async function copiesOf(owner){
      if(!copies||!owner)return;
      if(person===owner){
        // Another page of this browser, or the days, may have ended some.
        if(kept.size)try{await reread();}catch{}
        return;
      }
      person=owner;endSaving(item=>item.person!==owner);holding([]);const owned=++visit;
      try{const items=await copies.enter(owner);if(owned!==visit)return;holding(items);}catch{return;}
      for(const item of [...kept.values()]){
        try{const value=await api(window.GatewayClientV1.receipt(item.id));if(owned!==visit)return;await releaseCopy(value);}
        catch(error){if(owned!==visit)return;if(error?.status===403)void refuseCopies(owner);if([401,403].includes(error?.status)){unauthorized(error);return;}}
      }
    }
    // Nobody verified: none is shown, and none ends, since a session that ran out
    // looks the same as one that was closed.
    function hideCopies(){person=undefined;visit++;holding([]);}
    // This person's own conversation refused them.
    async function refuseCopies(owner){
      if(!copies||!owner)return;
      endSaving(item=>item.person===owner);if(person===owner)hideCopies();
      try{await copies.refuse(owner);}catch{}
    }
    async function offerCopy(item){
      const name=`recording-${item.id}.${item.mime.includes('wav')?'wav':item.mime.includes('mp4')?'m4a':item.mime.includes('ogg')?'ogg':'webm'}`;
      if(window.NativeFiles?.save)return window.NativeFiles.save(item.blob,name);
      const url=window.URL.createObjectURL(item.blob),link=document.createElement('a');link.href=url;link.download=name;
      document.body.append(link);link.click();link.remove();setTimeout(()=>window.URL.revokeObjectURL(url),10000);return true;
    }
    const recovery=recoveryStore();let restoreBinding,restoring=false,continuousOwned=false,recoveryFree=false,lastConfirmed;
    let captureOriginal;
    function originalAttempt(value){if(captureOriginal?.id===value.id)captureOriginal.attempted=true;try{onOriginalAttempt({id:value.id,binding:value.binding});}catch{}}
    let checking=false,statusTimer,noticeDismissible=false;const statusAttempts=new Map();
    function clearStatusTimer(){clearTimeout(statusTimer);statusTimer=undefined;}
    function scheduleStatus(immediate=false){
      if(!available||pending?.retentionBlocked||pending?.interruptionNeedsReview||!pending?.uncertainSubmission||pending.binding!==getBinding()||document.hidden||window.navigator.onLine===false)return;
      const used=statusAttempts.get(pending.id)||0;if(used>=4)return;
      if(statusTimer!==undefined&&!immediate)return;
      clearStatusTimer();statusTimer=setTimeout(()=>{statusTimer=undefined;void checkStatus(true);},immediate?0:[1000,3000,10000,30000][used]);
    }
    function notice(text,attention=false){noticeDismissible=false;state.removeAttribute?.('data-live-caption');state.setAttribute('aria-live','polite');state.textContent=text;state.setAttribute('data-attention',String(attention));}
    function caption(text){notice(text);state.setAttribute('data-live-caption','true');state.setAttribute('aria-live','off');state.scrollLeft=state.scrollWidth;}
    let available=false, liveAvailable=false, openaiLiveAvailable=false, liveMode='prepared', generation=0, recorder, stream, parts=[], bytes=0, timer, pending, latestSaved, uploading=false, controller;
    let phase='idle', commit=false, readySelection,recordingStarted,countdownTimer,openingTimer,openingError,conversationCapture=false;
    let screenLock,screenLockRequest;
    function releaseScreenLock(){
      screenLockRequest=undefined;
      const old=screenLock;screenLock=undefined;
      if(old)try{void Promise.resolve(old.release()).catch(()=>{});}catch{}
    }
    function keepScreenAwake(){
      if(document.hidden||!['recording','editing'].includes(phase)||screenLock||screenLockRequest||!window.navigator?.wakeLock?.request)return;
      const request={},owned=generation;screenLockRequest=request;
      // Best effort only: denial must not discard or restart a recording.
      void Promise.resolve().then(()=>window.navigator.wakeLock.request('screen')).then(lock=>{
        if(screenLockRequest!==request||owned!==generation||document.hidden||!['recording','editing'].includes(phase)){
          try{void Promise.resolve(lock.release()).catch(()=>{});}catch{}return;
        }
        screenLock=lock;lock.addEventListener?.('release',()=>{if(screenLock===lock)screenLock=undefined;});
      }).catch(()=>{}).finally(()=>{if(screenLockRequest===request)screenLockRequest=undefined;});
    }
    let cueContext,cueSeconds=new Set();
    function closeCues(){
      const old=cueContext;cueContext=undefined;
      if(old)try{void old.close().catch(()=>{});}catch{}
    }
    function prepareCues(){
      closeCues();cueSeconds=new Set();
      try{
        const Context=window.AudioContext||window.webkitAudioContext;
        if(!Context)return;
        cueContext=new Context();
        // Unlock while start() still owns the recording-button gesture.
        void cueContext.resume().catch(()=>{});
      }catch{closeCues();}
    }
    function recordingCue(seconds){
      if(![10,5,3,2,1].includes(seconds)||cueSeconds.has(seconds))return;
      cueSeconds.add(seconds);
      const context=cueContext;
      if(!context||context.state!=='running'||document.hidden)return;
      try{
        const at=context.currentTime,tone=context.createOscillator(),level=context.createGain();
        tone.type='sine';tone.frequency.setValueAtTime(seconds===10?808:seconds===5?1010:1212,at);
        level.gain.setValueAtTime(0,at);level.gain.linearRampToValueAtTime(.12,at+.01);
        level.gain.setValueAtTime(.12,at+.07);level.gain.linearRampToValueAtTime(0,at+.1);
        tone.connect(level);level.connect(context.destination);
        tone.onended=()=>{tone.disconnect();level.disconnect();};tone.start(at);tone.stop(at+.11);
      }catch{/* A notification must never interrupt or submit the recording. */}
    }
    function countdown(){
      clearTimeout(countdownTimer);
      if(phase!=='recording')return;
      const seconds=Math.max(0,Math.ceil((RECORDING_MILLIS-(clock()-recordingStarted))/1000));
      recordingCue(seconds);
      if(remaining){remaining.hidden=false;
        remaining.textContent=`${Math.floor(seconds/60)}:${String(seconds%60).padStart(2,'0')} left`;
        remaining.setAttribute('aria-label',`${seconds} seconds of recording remaining`);
        remaining.setAttribute('data-near-limit',String(seconds<=15));
        if(conversationCapture)onActivity(true,{phase,uploading,pending:!!pending,message:state.textContent,remaining:seconds});
      }
      if(phase==='recording')countdownTimer=setTimeout(countdown,1000);
    }
    const separateControls=document.body?.classList.contains('conversation-surface')===true;
    const addControl=(label,action)=>{
      if(!separateControls)return undefined;
      const control=document.createElement('button');
      control.type='button';control.textContent=label;control.hidden=true;
      control.addEventListener('click',action);
      button.parentElement.append(control);
      return control;
    };
    const pauseButton=addControl('Pausar',()=>pauseCapture());
    const stopButton=addControl('Detener',()=>hold());
    const microphoneIcon=button.querySelector?.('svg')?.cloneNode(true);
    const supported=()=>!!(window.isSecureContext && window.MediaRecorder && typeof window.MediaRecorder.isTypeSupported==='function' && window.navigator?.mediaDevices?.getUserMedia && window.crypto?.subtle);
    const ownsSend=()=>['permission','recording','editing','ready','finalizing'].includes(phase) || uploading || !!pending;
    let ownedSend=false;
    function syncSend(){
      const owned=ownsSend();button.hidden=owned;
      if(send){send.type=owned?'button':'submit';
        const retry=!!pending&&phase!=='ready';
        send.textContent=separateControls?(retry?'Reintentar envío':'Enviar'):(pending?'Retry send':'Send');
        send.setAttribute('aria-label',separateControls?(retry?'Reintentar la misma grabación':owned?'Enviar audio':'Enviar mensaje'):
          pending?'Retry sending the same recording':owned?'Send voice message':'Send text message');
        if(owned)send.disabled=button.disabled || !(['recording','editing','ready'].includes(phase)||pending);else if(ownedSend)send.disabled=!getBinding();}
      ownedSend=owned;
    }
    let transcriptCapture,rawTranscript='',previewText='',edited=false,editBase,editAnchor=0,pausePromise,continuing=false;
    const continueButton=document.querySelector('#conversation-voice-continue');
    function transcript(text){
      rawTranscript=text;
      if(phase==='editing')return;
      previewText=editBase===undefined?text:editBase+(text.trim().split(/\s+/).slice(editAnchor).join(' ')?' '+text.trim().split(/\s+/).slice(editAnchor).join(' '):'');
      if(transcriptCapture)onTranscript({...transcriptCapture,active:true,text:previewText,editable:transcriptCapture?.editable,paused:false});
    }
    function editDraft(text){if(phase!=='editing'||typeof text!=='string')return;edited ||= text!==previewText;previewText=text;editBase=text;editAnchor=rawTranscript.trim()?rawTranscript.trim().split(/\s+/).length:0;}
    function pauseEditing(){
      if(!transcriptCapture||transcriptCapture.editable===false)return false;
      return pauseCapture();
    }
    function canPause(){return phase==='recording'&&!conversationCapture&&!!recorder?.pause&&!!recorder?.resume;}
    function pauseCapture(){
      if(!canPause())return false;
      const owned=generation,current=recorder;phase='editing';clearTimeout(countdownTimer);notice('Listening paused. Edit your message, then continue.');controls();
      // The original physical deadline remains in force; editing never renews it.
      pausePromise=Promise.resolve().then(()=>{if(owned===generation&&recorder===current&&phase==='editing')return current.pause();}).catch(()=>{if(owned===generation&&recorder===current)hold();});return true;
    }
    async function continueEditing(){
      if(phase!=='editing'||document.hidden||!recorder||continuing)return false;
      continuing=true;if(continueButton)continueButton.disabled=true;
      const owned=generation,current=recorder;editBase=previewText;editAnchor=rawTranscript.trim()?rawTranscript.trim().split(/\s+/).length:0;
      try{await pausePromise;if(owned!==generation||recorder!==current||phase!=='editing'||document.hidden)return false;await current.resume();if(owned!==generation||recorder!==current||phase!=='editing')return false;phase='recording';caption(current.transcriptionUnavailable?'Recording… Live text unavailable.':'Listening…');controls();countdown();if(transcriptCapture)onTranscript({...transcriptCapture,active:true,text:previewText,resumed:true});return true;}
      catch{hold();return false;}finally{continuing=false;if(continueButton)continueButton.disabled=document.hidden||continuing;}
    }
    if(separateControls&&continueButton)continueButton.textContent='Continuar';
    continueButton?.addEventListener('click',()=>{void continueEditing();});
    function controls() {
      if(transcriptCapture&&!['recording','editing'].includes(phase)){const ended=transcriptCapture;transcriptCapture=undefined;onTranscript({...ended,active:false,edited,text:previewText});}
      if(pauseButton){pauseButton.hidden=phase!=='recording'||conversationCapture;pauseButton.disabled=!canPause();}
      if(stopButton)stopButton.hidden=conversationCapture||!['recording','editing'].includes(phase);
      if(continueButton){continueButton.hidden=phase!=='editing';continueButton.disabled=document.hidden||continuing;}
      box.hidden=!available;
      if(phase!=='recording'){clearTimeout(countdownTimer);if(remaining)remaining.hidden=phase!=='editing';}
      if(phase==='idle' && !pending && microphoneIcon)button.replaceChildren(microphoneIcon.cloneNode(true));
      else button.textContent=phase==='recording'||phase==='ready'?'↑':pending?'↻':['permission','finalizing'].includes(phase)||uploading?'…':'🎙';
      if(pending)button.innerHTML='<svg class="control-icon" viewBox="0 0 24 24" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.8"><path d="M20 7v5h-5M20 12a8 8 0 1 0-2 5"/></svg>';
      button.setAttribute('aria-label',phase==='recording'?'Send voice message':phase==='ready'?'Send recording':pending?'Retry sending this recording':'Record a voice message');
      button.title=pending?'Retry sending the same recording':'Record a voice message';
      button.disabled=!available || !getBinding() || !supported() || restoring || uploading || pending?.interruptionNeedsReview || phase==='permission' || phase==='finalizing';
      button.setAttribute('aria-pressed',String(phase==='recording'));
      button.setAttribute('data-capture-phase',uploading?'sending':phase);
      button.setAttribute('data-capture-opening-error',openingError??'');
      syncSend();
      discard.hidden=!noticeDismissible&&!pending&&!['permission','recording','editing','ready','finalizing'].includes(phase);discard.disabled=uploading;
      if(save){save.hidden=!pending;save.disabled=uploading;}if(review)review.hidden=!pending;
      discard.textContent='×';discard.setAttribute('aria-label',noticeDismissible?'Dismiss recording notice':pending?'Discard local recording':'Discard recording');discard.title=noticeDismissible?'Dismiss recording notice':pending?'Discard local recording':'Discard recording';
      check.hidden=!pending; check.disabled=uploading||checking;check.textContent=checking?'Checking delivery…':'Check delivery';
      if(phase!=='recording')try{onLevel(0);}catch{}
      onActivity(uploading || ['permission','recording','editing','ready','finalizing'].includes(phase) || latestSaved?.phase==='preparing', {phase,uploading,pending:!!pending,message:state.textContent,transcribing:latestSaved?.phase==='preparing'});
    }
    function stopTracks() {clearTimeout(openingTimer);releaseScreenLock();closeCues();if(stream)for(const track of stream.getTracks())track.stop();stream=undefined;clearTimeout(timer);clearTimeout(countdownTimer);}
    function cancelRecording(message='Recording discarded. Nothing was sent.',reason='capture-cancelled',errorCode) {
      openingError=errorCode;
      if(captureOriginal&&!captureOriginal.attempted){try{onOriginalDiscard({id:captureOriginal.id,binding:captureOriginal.binding,reason});}catch{}}
      captureOriginal=undefined;
      clearStatusTimer();checking=false;generation++;commit=false;latestSaved=undefined;const old=recorder;recorder=undefined;
      if(old?.discard)old.discard();else if(old && old.state!=='inactive')old.stop();stopTracks();parts=[];bytes=0;phase='idle';notice(message,!!message && message!=='Recording discarded. Nothing was sent.');noticeDismissible=!!message&&!pending;controls();
    }
    function reset() {
      hideCopies(); // Until the page verifies whose conversation comes next.
      clearStatusTimer();statusAttempts.clear();checking=false;
      restoreBinding=undefined;
      controller?.abort();controller=undefined;pending=undefined;uploading=false;
      cancelRecording('');available=false;controls();
    }
    function deactivate() {
      // Background teardown is not an explicit Discard. Finalize the same
      // original for review, including an ordinary unedited voice message.
      if(phase==='permission')cancelRecording('Voice mode closed before recording began.');
      else if(['recording','editing'].includes(phase))hold();
      controller?.abort();
    }
    function configure(value,live=false,mode='prepared',openaiLive=false) {
      available=!!value;liveAvailable=!!live;openaiLiveAvailable=!!openaiLive;liveMode=mode==='captions'?'captions':'prepared';
      if(!available && ['permission','recording','editing','ready','finalizing'].includes(phase))cancelRecording();
      if(available && !supported())notice('Microphone unavailable in this browser. You can keep writing.',true);
      controls();
      if(available && recovery && getBinding() && restoreBinding!==getBinding() && !pending && phase==='idle')void restore();
    }
    async function restore(){
      const binding=getBinding(),owned=generation;restoreBinding=binding;restoring=true;controls();
      try {
        const value=await recovery.read();recoveryFree=!value;
        if(owned!==generation || binding!==getBinding() || phase!=='idle' || pending)return;
        if(value?.binding===binding && value.blob?.size>0 && value.blob.size<=20*1024*1024){
          pending={...value,uncertainSubmission:true,localRecovery:true};notice('An unfinished recording was recovered. '+(value.captureStop==='audio_flush_unconfirmed'?'The final audio buffer was not confirmed; its ending may be missing. ':value.captureStop==='duration_limit'?'It reached the duration limit; its ending may be incomplete. ':'')+'Check delivery, retry sending the same recording, or save a copy. Nothing was resent.',true);
        }
      }catch(_){if(owned===generation)notice('Local recovery unavailable. Keep this page open until your recording is confirmed.',true);}
      finally{if(owned===generation){restoring=false;controls();scheduleStatus();}}
    }
    const interruptionDelivered=value=>!value.retired&&['accepted','answered'].includes(value.phase);
    const interruptionNeedsReview=value=>value.retired||['retained_unsent','preparation_unconfirmed','cancelled','rejected'].includes(value.phase);
    async function confirmed(value,frozen,observation) {
      if(pending!==frozen || frozen.binding!==getBinding())return;
      if(value.id!==frozen.id || (frozen.dictation?value.text!==frozen.dictation.text:value.voice?.audio_sha256!==frozen.audio_sha256))throw Error('Voice capture does not match this recording.');
      if(!frozen.dictation&&(frozen.captureStop||null)!==(value.voice?.capture_stop||null))throw Error('Recording stop context does not match this capture.');
      if(!!frozen.avatarInterrupt!==!!value.voice?.avatar_interrupt)throw Error('Recording interruption request does not match this capture.');
      if(!!frozen.visual!==!!value.visual||Array.isArray(frozen.visual)!==Array.isArray(value.visual)||Array.isArray(frozen.visual)&&frozen.visual.length!==value.visual.length||frozen.visual&&Object.keys(frozen.visual).some(k=>JSON.stringify(frozen.visual[k])!==JSON.stringify(value.visual[k])))throw Error('Visual capture does not match this recording.');
      const fileValues=refs=>(refs||[]).map(file=>['file_id','sha256','name','mime','size'].map(key=>file[key]));
      if(JSON.stringify(fileValues(frozen.dictation?[...(frozen.files||[]),frozen.dictation.audio,frozen.dictation.transcript]:frozen.files))!==JSON.stringify(fileValues(value.files)))throw Error('Original files do not match this recording.');
      if(frozen.foreground_dialogue&&value.foreground_dialogue!==frozen.foreground_dialogue)throw Error('Avatar recording dialogue changed.');
      if(frozen.foreground_dialogue&&['foreground_captured','preparing','preparation_unconfirmed'].includes(value.phase)){
        notice('Voice original saved, but its interpretation is not confirmed. Your local copy is kept. Retry resumes interpretation of this same original; Check delivery only reads its status.',true);controls();return;
      }
      if(frozen.avatarInterrupt&&interruptionNeedsReview(value)){
        lastConfirmed=value;onInput(value,frozen.focusVersion,observation);
        pending={...frozen,interruptionNeedsReview:true,submissionRequested:false};
        notice('Recording saved, but no interruption was confirmed. You can save a copy or discard the local copy.',true);controls();return;
      }
      clearStatusTimer();onTiming(frozen.id,'retained');
      latestSaved={id:frozen.id,binding:frozen.binding,audio_sha256:frozen.audio_sha256,phase:value.phase,preparedText:frozen.preparedText};
      lastConfirmed=value;
      const settled=!frozen.avatarInterrupt||interruptionDelivered(value),copy=settled?admitCopy(value,frozen):undefined;
      onInput(value,frozen.focusVersion,observation);onVisualSent(frozen.visual);onFilesSent(frozen.files);pending=undefined;phase='idle';
      if(settled){
        try{await recovery?.remove(frozen);if(recovery)recoveryFree=(await recovery.list()).length===0;}catch{recoveryFree=false;}
        void keepCopy(copy);
      }
      const receipt=frozen.dictation&&!value.retired&&value.phase!=='retained_unsent'?'Edited message and originals saved.':value.phase==='foreground_captured'?'Voice original saved; its interpretation is pending. No work was started.':value.phase==='foreground'?'Voice original and interpretation saved in the foreground conversation.':value.phase==='answered'?'Recording and automatic transcript saved; answer recorded for the selected question.':value.retired?'This saved recording is no longer eligible to start work.':
        value.phase==='retained_unsent'?'Recording saved; no work was submitted. You can keep writing.':
        value.phase==='preparation_unconfirmed'?'Recording saved; transcription unconfirmed. Nothing was resubmitted.':
        value.phase==='preparing'?'Confirming transcript…':
        value.phase==='accepted'?'Recording confirmed and message sent.':
        'Recording and automatic transcript saved. Work may continue.';
      notice(receipt+(frozen.contextMissing?' World context was unavailable.':''),value.retired || ['retained_unsent','preparation_unconfirmed'].includes(value.phase));
      if(value.phase==='preparing'&&frozen.preparedText&&!frozen.contextMissing)caption(frozen.preparedText);
      controls();
      if(!continuousOwned&&recovery)void restore();
    }
    function observe(value,message) {
      void releaseCopy(value);
      if(value.voice?.avatar_interrupt===true&&interruptionDelivered(value)&&recovery&&pending?.id!==value.id){
        const binding=getBinding();
        if(binding&&(!value.binding||value.binding===binding)){
          void recovery.list().then(async items=>{
            const kept=items.find(item=>item.id===value.id&&item.binding===binding&&item.avatarInterrupt===true&&item.audio_sha256===value.voice.audio_sha256);
            if(kept&&binding===getBinding()&&pending?.id!==value.id)await releaseContinuous(kept,kept.audio_sha256);
          }).catch(()=>{});
        }
      }
      if(!latestSaved || pending || phase!=='idle' || latestSaved.binding!==getBinding()
        || latestSaved.id!==value.id || latestSaved.audio_sha256!==value.voice?.audio_sha256)return;
      latestSaved.phase=value.phase;controls();
      if(value.phase==='preparing'&&latestSaved.preparedText)caption(latestSaved.preparedText);
      else if(value.voice?.avatar_interrupt===true&&interruptionNeedsReview(value)){
        notice('Recording needs review. You can save a copy from Conversation.',true);
        if(!continuousOwned&&recovery)void restore();
      }else notice('');
    }
    async function uploadDictation(frozen,active){
      const d=frozen.dictation;
      const automatic=new Blob([d.automaticFinal?'Automatic transcript from the same recording:\n':'Automatic live preview, unverified:\n',d.automatic],{type:'text/plain'});
      for(const [ref,blob] of [[d.audio,frozen.blob],[d.transcript,automatic]]){
        if(!ref.sha256)ref.sha256=Array.from(new Uint8Array(await window.crypto.subtle.digest('SHA-256',await blob.arrayBuffer())),v=>v.toString(16).padStart(2,'0')).join('');
      }
      // Persist identities/hashes and the exact edited text before network effects.
      await recovery?.put(frozen,continuousOwned);
      for(const [ref,blob] of [[d.audio,frozen.blob],[d.transcript,automatic]]){
        if(pending!==frozen||frozen.binding!==getBinding()||active.signal.aborted)return;
        const response=await fetch('api/interaction/files',{method:'POST',credentials:'same-origin',signal:active.signal,headers:{...headers(),'Content-Type':'application/octet-stream','X-File-Reference':encodeURIComponent(JSON.stringify(ref))},body:blob});
        if(!response.ok)throw Object.assign(Error('Original attachment unconfirmed'),{status:response.status});
        const value=await response.json();if(Object.keys(ref).some(k=>value[k]!==ref[k]))throw Error('Original attachment changed');
      }
      if(pending!==frozen||frozen.binding!==getBinding()||active.signal.aborted)return;
      originalAttempt(frozen);
      const observation=startRead(),value=await api(window.GatewayClientV1.submit(),{client:window.GatewayClientV1.client('voice'),binding:frozen.binding,id:frozen.id,text:d.text,files:[...(frozen.files||[]),d.audio,d.transcript],...(frozen.reply?{reply:frozen.reply}:{}),...(frozen.visual?{visual:frozen.visual}:{}),...(frozen.playback?{playback:frozen.playback}:{})});
      await confirmed(value,frozen,observation);
    }
    async function upload(automatic=false) {
      if(!pending || uploading || pending.binding!==getBinding()||pending.interruptionNeedsReview||pending.dictation&&pending.retentionBlocked)return;
      if(pending.needsVisualSelection&&!pending.uncertainSubmission){
        try{const original=pending,visual=await getVisual();if(pending!==original||original.binding!==getBinding())return;pending={...original,id:window.crypto.randomUUID(),visual,needsVisualSelection:false};}
        catch(_){notice('Point again or remove the image before retrying this recording.',true);return;}
      }
      clearStatusTimer();
      // Record Send intent and the retry budget before any POST. Review-only
      // recordings and legacy recovery records never acquire automatic Send.
      const persistIntent=!pending.submissionRequested || automatic;
      if(persistIntent){
        pending={...pending,submissionRequested:true,automaticRetries:(pending.automaticRetries||0)+(automatic?1:0)};
      }
      const frozen=pending;onTiming(frozen.id,'send');uploading=true;controller=new AbortController();const active=controller;
      // Transport failure or explicit lifecycle cancellation ends a media POST;
      // an arbitrary application timer must not cut off a progressing upload.
      if(frozen.preparedText)caption(frozen.preparedText);else notice('Saving your recording…');controls();
      try {
        if(persistIntent && recovery){
          try{await recovery.put(frozen,continuousOwned);frozen.localRecovery=true;}
          catch{if(automatic){notice('Automatic recovery paused. Your recording is kept; retry or save a copy.',true);return;}}
        }
        if(pending!==frozen || frozen.binding!==getBinding() || active.signal.aborted)return;
        if(frozen.transcriptionProfile!==undefined&&!['openai','previous','openai-live','previous-live'].includes(frozen.transcriptionProfile))throw Error('Recording provider unavailable; no fallback');
        const route=frozen.avatarInterrupt?'api/interaction/voice/openai-live/interrupt'
        :frozen.transcriptionProfile?'api/interaction/voice/'+frozen.transcriptionProfile:'api/interaction/voice';
        if(frozen.dictation){await uploadDictation(frozen,active);return;}
        originalAttempt(frozen);
        const observation=startRead(),response=frozen.foreground_dialogue?await fetch('api/interaction/voice/recover',{
          method:'POST',credentials:'same-origin',signal:active.signal,
          headers:{...headers(),'Content-Type':frozen.mime,'X-Input-Binding':frozen.binding,'X-Input-Id':frozen.id,
            'X-Audio-Sha256':frozen.audio_sha256,'X-Foreground-Dialogue':frozen.foreground_dialogue,
            ...(frozen.captureQuestions!==undefined?{'X-Capture-Questions':JSON.stringify(frozen.captureQuestions)}:{})},body:frozen.blob
        }):await fetch(route+(frozen.captureStop?'/limited':''),{method:'POST',credentials:'same-origin',signal:active.signal,
          headers:{...headers(),...(frozen.reply?{'X-Reply-Source':(frozen.reply.context_only?'context:':'')+frozen.reply.source,'X-Reply-Revision':frozen.reply.revision}:{}),...(frozen.visual?{'X-Visual-Reference':JSON.stringify(frozen.visual)}:{}),...(frozen.playback?{'X-Playback-Context':JSON.stringify(frozen.playback)}:{}),...(frozen.captureQuestions!==undefined?{'X-Capture-Questions':JSON.stringify(frozen.captureQuestions)}:{}),...(frozen.captureStop?{'X-Recording-Stop':frozen.captureStop}:{}),...(frozen.files?.length?{'X-File-References':encodeURIComponent(JSON.stringify(frozen.files))}:{}),'Content-Type':frozen.mime,'X-Input-Binding':frozen.binding,'X-Input-Id':frozen.id,'X-Audio-Sha256':frozen.audio_sha256},body:frozen.blob});
        const value=await response.json();
        if(!response.ok){const error=new Error('Recording not confirmed');error.status=response.status;if(response.status===507)error.retentionFull=true;if(value.code==='visual_reselection'&&value.submission_attempted===false)error.visualReselection=true;throw error;}
        await confirmed(value,frozen,observation);
      } catch(e) {
        if(pending!==frozen)return;
        if(e.retentionFull){
          pending={...frozen,retentionBlocked:true};
          try{await recovery?.put(pending,continuousOwned);}catch{}
          notice('Audio storage is full or unavailable. This recording is kept. Check delivery only checks an earlier submission; it cannot repair storage. Retry after storage is restored, or save a copy.',true);return;
        }
        if(e.visualReselection){
          if(frozen.uncertainSubmission){pending={...frozen,needsVisualSelection:false};notice('An earlier submission is still unconfirmed. Keep this recording identity and check its status before starting another attempt.',true);return;}
          pending={...frozen,needsVisualSelection:true};notice('This attempt did not submit the recording. Point again or remove the image, then retry this recording.',true);return;
        }
        pending={...frozen,uncertainSubmission:true};
        notice('Recording unconfirmed. Check its status or retry this same recording. Delivery will be checked before a limited retry.'+(!frozen.localRecovery?' Keep this page open or save an audio copy before leaving.':''),true);
        if(e.status===401 || e.status===403)unauthorized(e);
      } finally {if(controller===active){controller=undefined;uploading=false;controls();scheduleStatus();}}
    }
    async function finish(owned,binding,mime,selection) {
      if(owned!==generation)return;
      if(recorder?.preparationTiming)onTiming(selection?.captureId,'prepared',recorder.preparationTiming);
      if(edited&&recorder?.preparedText){const before=phase;phase='recording';transcript(recorder.preparedText);phase=before;}
      const transcriptionProfile=selection?.ordinaryCapture && selection.transcriptionProfile==='openai-live' && recorder?.canFinalizeFile
        && !recorder.preparedText && canFinalizeOpenAIFile() ? 'openai' : selection?.transcriptionProfile;
      stopTracks();const preparedText=recorder?.preparedText||selection?.preparedText,captureStop=recorder?.captureStop||selection?.captureStop;recorder=undefined;
      const blob=new Blob(parts,{type:mime});parts=[];bytes=0;
      if(!blob.size){cancelRecording('No audio samples were captured. Nothing was sent.');return;}
      onTiming(selection?.captureId,'ready');
      phase='finalizing';controls();
      try {
        let contextMissing=selection?.contextMissing===true;
        if(selection?.contextPreparation){
          let contextTimer;
          try{
            const context=await Promise.race([selection.contextPreparation,
              new Promise((_,reject)=>{contextTimer=setTimeout(()=>reject(Error('World context unavailable')),CONTEXT_WAIT_MILLIS);})]);
            if(owned!==generation||binding!==getBinding())return;
            const files=[...(selection.files||[]),...context];
            if(files.length>8||files.reduce((n,file)=>n+file.size,0)>40*1024*1024)throw Error('Attachment capacity');
            selection={...selection,files};
          }catch{
            if(owned!==generation||binding!==getBinding())return;
            contextMissing=true;
            if(captureOriginal?.id===selection.captureId&&!captureOriginal.attempted){
              captureOriginal=undefined;
              try{onOriginalDiscard({id:selection.captureId,binding,reason:'preparation-failed'});}catch{}
            }
          }finally{clearTimeout(contextTimer);}
          selection={...selection,contextPreparation:undefined,contextMissing};
        }
        if(!blob.size || blob.size>20*1024*1024)throw Error('Recording outside limits');
        const digest=await window.crypto.subtle.digest('SHA-256',await blob.arrayBuffer());
        if(owned!==generation || binding!==getBinding())return;
        const audio_sha256=Array.from(new Uint8Array(digest),v=>v.toString(16).padStart(2,'0')).join('');
        const needsReview=!commit || captureStop==='audio_flush_unconfirmed' && !selection?.captureReviewed;
        let dictation;
        if(edited){
          if(!previewText.trim()||new TextEncoder().encode(previewText).length>32768)throw Error('Edited message outside limits');
          const automatic=preparedText||rawTranscript;
          const reference=(name,mime,size)=>({file_id:window.crypto.randomUUID(),name,mime,size});
          const automaticBlob=new Blob([preparedText?'Automatic transcript from the same recording:\n':'Automatic live preview, unverified:\n',automatic],{type:'text/plain'});
          dictation={text:previewText,automatic,automaticFinal:!!preparedText,audio:reference('Original recording.'+(mime.includes('wav')?'wav':mime.includes('ogg')?'ogg':mime.includes('mp4')?'m4a':'webm'),mime,blob.size),transcript:reference('Automatic transcript.txt','text/plain',automaticBlob.size)};

        }
        pending={dictation,transcriptionProfile,captureStop,id:selection?.captureId||window.crypto.randomUUID(),binding,audio_sha256,mime,blob,preparedText,reply:selection?.reference,focusVersion:selection?.version,visual:selection?.visual,files:selection?.files,playback:selection?.playback,captureQuestions:selection?.captureQuestions,...(contextMissing?{contextMissing:true}:{})};
        const attachmentsFull=dictation&&((selection?.files?.length||0)+2>8||blob.size+dictation.transcript.size+(selection?.files||[]).reduce((n,f)=>n+f.size,0)>40*1024*1024);
        if(attachmentsFull)pending.retentionBlocked=true;
        if(needsReview||attachmentsFull){
          const reviewed=pending;
          try{if(recovery){await recovery.put(reviewed);reviewed.localRecovery=true;}}catch{reviewed.localRecovery=false;}
          if(owned!==generation || binding!==getBinding() || pending!==reviewed)return;
          phase='ready';commit=false;parts=[blob];
          readySelection={binding,selection:{...selection,transcriptionProfile,captureId:pending.id,captureStop:pending.captureStop,preparedText,captureReviewed:true}};
          notice((attachmentsFull?'This recording and your edited draft are kept. Save the audio and reduce the original attachments before sending.':captureStop==='audio_flush_unconfirmed'
            ?'The final audio buffer was not confirmed. The ending may be missing. Send this fragment or discard it.'
            :captureStop==='duration_limit'?'Recording stopped at 2:00. The ending may be incomplete. Send this part or discard it.'
            :'Voice mode ended. Review this recording before sending it, or discard it.')
            +(!pending.localRecovery?' Keep this page open or save an audio copy before leaving.':''),true);
          controls();return;
        }
        phase='idle';await upload();
      } catch(_) {if(owned===generation)cancelRecording('Recording could not be finalized. Nothing was sent.');}
    }
    async function start(conversational=false) {
      if(!available || !getBinding() || !supported() || restoring || ownsSend() || document.hidden)return false;
      prepareCues();
      conversationCapture=conversational;
      const owned=++generation,binding=getBinding(),captureQuestions=getCaptureQuestions(),selection={captureId:window.crypto.randomUUID(),transcriptionProfile:getTranscriptionProfile(),...(conversational?{}:getReply()),playback:conversational?undefined:getPlayback(),...(captureQuestions!==undefined?{captureQuestions:JSON.parse(JSON.stringify(captureQuestions))}:{})};latestSaved=undefined;phase='permission';commit=false;parts=[];bytes=0;rawTranscript='';previewText='';edited=false;editBase=undefined;editAnchor=0;
      captureOriginal={id:selection.captureId,binding,attempted:false};
      openingError=undefined;
      openingTimer=setTimeout(()=>{
        if(owned===generation&&phase==='permission')
          cancelRecording('Microphone setup timed out. Check the site permission and try again.','preparation-failed','timeout');
      },OPENING_MILLIS);
      notice('Allow microphone access to begin.');pauseAudio();controls();
      try {
        let levelSink;
        try{levelSink=getLevelSink(binding);}catch{/* Optional projection stays local. */}
        const levelMeter=window.ConversationVoiceMode?.meter?.(value=>{
          try{onLevel(value);}catch{/* Presentation cannot interrupt capture. */}
          try{levelSink?.(value);}catch{/* Frame delivery cannot interrupt capture. */}
        },clock);
        // Freeze the host snapshot on this gesture. Recorder startup only
        // waits for human attachments and the media device.
        let contextPreparation;
        if(beforeOriginal){
          try{contextPreparation=Promise.resolve(beforeOriginal({id:selection.captureId,binding,modality:'audio',files:[]}));}
          catch(error){contextPreparation=Promise.reject(error);}
          contextPreparation.catch(()=>{});
        }
        let selectedVisual;
        try {const candidate=conversational?undefined:getVisual();selectedVisual=candidate?.then?await candidate:candidate;}
        catch(_){if(owned===generation)cancelRecording('Selected image unavailable. Choose another image or remove it before recording.','preparation-failed','image');return;}
        if(owned!==generation||binding!==getBinding()||document.hidden)return;
        const fileCandidate=conversational?undefined:getFiles();let selectedFiles=fileCandidate?.then?await fileCandidate:fileCandidate;
        if((selectedFiles?.length||0)>8||(selectedFiles||[]).reduce((n,f)=>n+f.size,0)>40*1024*1024)throw Error('Attachment capacity');
        if(owned!==generation||binding!==getBinding()||document.hidden)return;
        const frozenSelection={...selection,visual:selectedVisual,files:selectedFiles,contextPreparation,captureId:selection.captureId,ordinaryCapture:!conversational};
        onTiming(frozenSelection.captureId,'requested');
        const media=await window.navigator.mediaDevices.getUserMedia({audio:true,video:false});
        if(owned!==generation || binding!==getBinding() || document.hidden){for(const track of media.getTracks())track.stop();return;}
        stream=media;
        let current,previewUnavailable=false,hasTranscriptPreview=false;
        const fallbackMime=['audio/webm;codecs=opus','audio/ogg;codecs=opus','audio/mp4','audio/webm'].find(value=>window.MediaRecorder.isTypeSupported(value));
        const liveOnly=['openai-live','previous-live'].includes(frozenSelection.transcriptionProfile),openaiPreview=['openai','openai-live'].includes(frozenSelection.transcriptionProfile),selectedLiveMode=liveOnly?'prepared':openaiPreview?'captions':liveMode;
        const canonical=selectedLiveMode==='captions'&&fallbackMime?new window.MediaRecorder(media,{mimeType:fallbackMime,audioBitsPerSecond:64000}):undefined;
        if((selectedLiveMode!=='captions'||canonical)&&(openaiPreview?openaiLiveAvailable:liveAvailable)&&window.StreamingVoice?.supported()){
          let words=false;
          try{current=await window.StreamingVoice.create(media,{headers,binding,canonicalRecorder:canonical,id:frozenSelection.captureId,transcriptionProvider:openaiPreview?'openai':'current',
            turnDetection:!openaiPreview&&conversational,onEndpoint:()=>{if(conversationCapture&&owned===generation&&phase==='recording'&&words)submit();},
            onDetectionUnavailable:()=>{if(conversational&&owned===generation){conversationCapture=false;hold();}},
            onPCM:pcm=>{if(owned===generation&&phase==='recording'&&binding===getBinding()&&!document.hidden)levelMeter?.(pcm);},
            onUnavailable:()=>{previewUnavailable=true;if(owned===generation&&phase==='recording'){try{onLevel(0);}catch{}caption('Recording… Live text unavailable.');}},
            onPartial:text=>{if(owned===generation&&['recording','editing'].includes(phase)){words=!!text.trim();onTiming(frozenSelection.captureId,'partial');if(phase==='recording')caption(text||'Listening…');if(!conversational&&binding===getBinding())transcript(text);}}});hasTranscriptPreview=!!current;}catch{previewUnavailable=true;}
        }
        if(owned!==generation||binding!==getBinding()||document.hidden){current?.discard?.();for(const track of media.getTracks())track.stop();return;}
        current=current||canonical;
        const mime=current?(current.mimeType||'audio/wav'):fallbackMime;
        if(!mime)throw Error('No supported recording format');
        current=current||new window.MediaRecorder(media,{mimeType:mime,audioBitsPerSecond:64000});recorder=current;current.captureId=frozenSelection.captureId;
        current.addEventListener('dataavailable',event=>{
          if(owned!==generation || !event.data.size)return;
          bytes+=event.data.size;if(bytes>20*1024*1024){cancelRecording('Recording exceeded its size limit. Nothing was sent.');return;}
          parts.push(event.data);
        });
        current.addEventListener('error',()=>{if(owned===generation)cancelRecording('Recording failed. Nothing was sent.');});
        current.addEventListener('stop',()=>finish(owned,binding,mime,frozenSelection));
        current.start(250);clearTimeout(openingTimer);onTiming(frozenSelection.captureId,'started');phase='recording';if(!conversational&&hasTranscriptPreview){transcriptCapture={id:frozenSelection.captureId,binding,editable:canEditDraft()&&!!current.pause&&!!current.resume&&(frozenSelection.files?.length||0)+(contextPreparation?1:0)<=6&&(frozenSelection.files||[]).reduce((n,f)=>n+f.size,0)<=20*1024*1024-65536};onTranscript({...transcriptCapture,active:true,text:'',editable:transcriptCapture.editable});}recordingStarted=clock();caption(previewUnavailable?'Recording… Live text unavailable.':'Listening…');controls();countdown();
        keepScreenAwake();
        timer=setTimeout(()=>{if(owned===generation && ['recording','paused'].includes(current.state)){phase='finalizing';onTiming(frozenSelection.captureId,'ended');current.captureStop='duration_limit';current.stop();stopTracks();controls();}},RECORDING_MILLIS);
      } catch(error) {
        const reason={NotAllowedError:'Microphone permission was denied. Check this browser’s site permissions.',
          NotFoundError:'This browser could not find an accessible microphone.',
          NotReadableError:'The microphone could not be opened. It may be busy or unavailable to this browser.',
          NotSupportedError:'Audio recording is not supported by this browser.',
          SecurityError:'Microphone access is blocked by this browser.'}[error?.name];
        if(owned===generation)cancelRecording(reason || 'Microphone unavailable. You can keep writing.','preparation-failed',error?.name==='NotAllowedError'||error?.name==='SecurityError'?'access':'device');
      }
    }
    function submit(){
      if(uploading)return;
      if(edited&&(!previewText.trim()||new TextEncoder().encode(previewText).length>32768)){pauseEditing();notice('Write a message of at most 32 KiB before sending.',true);return;}
      if(['recording','editing'].includes(phase)){onTiming(recorder.captureId,'send');onTiming(recorder.captureId,'ended');commit=true;phase='finalizing';recorder.stop();stopTracks();controls();}
      else if(phase==='ready'&&pending?.dictation){phase='idle';return upload();}
      else if(phase==='ready'){commit=true;return finish(generation,readySelection.binding,parts[0].type,readySelection.selection);}
      else if(pending)return upload();
    }
    function hold(){
      conversationCapture=false;
      if(phase==='permission'){cancelRecording('Voice mode closed before recording began.');return;}
      if(['recording','editing'].includes(phase)){commit=false;phase='finalizing';onTiming(recorder.captureId,'ended');recorder.stop();stopTracks();controls();}
    }
    async function retainContinuous(original){
      if(!recovery||!original.blob?.size||original.blob.size>20*1024*1024)throw Error('Local recording recovery unavailable');
      const digest=await window.crypto.subtle.digest('SHA-256',await original.blob.arrayBuffer());
      const frozen={...original,audio_sha256:Array.from(new Uint8Array(digest),v=>v.toString(16).padStart(2,'0')).join(''),localRecovery:true};
      await recovery.put(frozen,true);recoveryFree=false;return frozen;
    }
    async function reviewNativeContinuous(original){
      if(!recovery||original.binding!==getBinding())throw Error('Original review binding changed');
      await recovery.review(original);
    }
    async function prepareReconnect(originals,conversation=false){
      if(!recovery||originals.some(v=>v.binding!==getBinding()))throw Error('Reconnect recording binding changed');
      await recovery.reconnect(originals,getBinding(),conversation);recoveryFree=true;
    }
    async function releaseContinuous(original,hash){
      if(original.binding!==getBinding()||original.audio_sha256!==hash)throw Error('Original confirmation changed');
      await recovery?.remove(original);if(recovery)recoveryFree=(await recovery.list()).length===0;
    }
    async function commitContinuous(frozen){
      if(frozen.binding!==getBinding()||uploading||pending&&pending.id!==frozen.id||['permission','recording','finalizing'].includes(phase))return {confirmed:false};
      pending=frozen;phase='idle';lastConfirmed=undefined;
      await upload();
      return {confirmed:!pending&&lastConfirmed?.id===frozen.id,value:lastConfirmed};
    }
    async function reviewContinuous(originals){
      if(continuousOwned||ownsSend())return;
      const owned=generation,binding=getBinding(),selected=originals.find(v=>v.binding===binding);
      if(!selected){if(recovery)void restore();return;}
      let frozen=selected;
      if(!frozen.audio_sha256){
        try{frozen=await retainContinuous(frozen);}catch{
          const digest=await window.crypto.subtle.digest('SHA-256',await frozen.blob.arrayBuffer());
          frozen={...frozen,audio_sha256:Array.from(new Uint8Array(digest),v=>v.toString(16).padStart(2,'0')).join(''),localRecovery:false};
        }
      }
      if(owned!==generation||binding!==getBinding()||ownsSend())return;
      pending=frozen;phase='idle';notice('Voice recording kept for review. Check its status, send the same original, save a copy, or discard it.'+(!frozen.localRecovery?' Keep this page open.':''),true);controls();
    }
    function continuousOwner(value){
      continuousOwned=value===true;
      if(!continuousOwned&&!ownsSend()&&recovery)void restore();
    }
    button.addEventListener('click',()=>{if(!ownsSend())return start();if(!separateControls)return submit();});
    send?.addEventListener('click',()=>{if(ownsSend())return submit();});
    discard.addEventListener('click',()=>{
      if(noticeDismissible){notice('');controls();return;}
      if(uploading)return;
      const frozen=pending,message=frozen?'Discard the local recording? An earlier submission may already be saved on the server. This does not cancel it. Save a copy first if you need the audio.':'Discard this voice recording? The recorded audio will be deleted without sending it. Choose Cancel to keep it.';
      if(window.confirm?.(message)){
        pending=undefined;if(frozen)void recovery?.remove(frozen).then(()=>{if(!continuousOwned&&!ownsSend())void restore();}).catch(()=>{});
        if(frozen)onLocalDiscard(frozen.id);
        cancelRecording(frozen?'Local recording discarded. Existing server work was not cancelled.':'Recording discarded. Nothing was sent.');
      }
    });
    save?.addEventListener('click',async()=>{
      if(!pending || uploading || !window.URL?.createObjectURL)return;
      const frozen=pending;
      if(window.NativeFiles?.save){
        try {const saved=await offerCopy(frozen);if(pending===frozen)notice(saved?'Recording copy saved. The original is kept; nothing was resent.':'Save cancelled. The recording is kept; nothing was sent.',true);}
        catch(error){if(pending===frozen)notice(error.message||'Could not save a copy. The recording is kept.',true);}return;
      }
      void offerCopy(frozen);
      notice('Recording copy offered for download. Check its saved status or retry the same original; nothing was resent.',true);
    });
    async function checkStatus(automatic=false){
      if(!pending||uploading||checking||pending.binding!==getBinding()||automatic&&(pending.interruptionNeedsReview||!available||document.hidden||window.navigator.onLine===false))return;
      const frozen=pending,owned=generation;clearStatusTimer();
      if(automatic){const used=statusAttempts.get(frozen.id)||0;if(used>=4)return;statusAttempts.set(frozen.id,used+1);while(statusAttempts.size>2)statusAttempts.delete(statusAttempts.keys().next().value);}
      checking=true;notice('Your recording is kept. Checking whether the message arrived…');controls();
      try {const observation=startRead();await confirmed(await api(window.GatewayClientV1.receipt(frozen.id)),frozen,observation);}
      catch(e){if(pending===frozen){
        if(automatic && !frozen.avatarInterrupt && !frozen.retentionBlocked && e.status===404 && frozen.submissionRequested===true && (frozen.automaticRetries||0)<2
          && available && !document.hidden && window.navigator.onLine!==false && owned===generation){
          checking=false;notice('Message not received yet. Retrying the same recording…');await upload(true);
        }else{
          notice(frozen.retentionBlocked?'No saved message was confirmed. Audio storage is still blocked; this recording is kept. Check delivery does not send it or repair storage. Retry after storage is restored, or save a copy.':[404,409].includes(e.status)?'No saved capture was confirmed. The local recording is kept: retry the same recording, save a copy, or discard the local copy.':'Could not confirm the saved recording. The local audio is kept; check again or retry the same recording. Nothing was resent.',true);
          if(e.status===401 || e.status===403)unauthorized(e);
        }
      }}
      finally{if(owned===generation){checking=false;controls();scheduleStatus();}}
    }
    check.addEventListener('click',()=>checkStatus());
    document.addEventListener('visibilitychange',()=>{
      if(document.hidden){
        releaseScreenLock();
        clearStatusTimer();
        // An explicitly started message may continue while its human reads
        // another browser tab. Only direct voice and pending permission suspend.
        if(conversationCapture||phase==='permission')deactivate();
      }else {keepScreenAwake();scheduleStatus(true);}
    });
    window.addEventListener('online',()=>scheduleStatus(true));
    window.addEventListener('nativecapturebackground',()=>{clearStatusTimer();deactivate();});
    window.addEventListener('pagehide',()=>{clearStatusTimer();deactivate();});telegram?.onEvent?.('deactivated',()=>{clearStatusTimer();deactivate();});
    controls();return {pauseEditing,editDraft,continueEditing,configure,reset,deactivate,observe,copiesOf,hideCopies,refuseCopies,keepsCopy:(id,sha)=>!!copyOf(id,sha),saveCopy:async(id,sha)=>{if(copyOf(id,sha))await reread();const item=copyOf(id,sha);if(!item)throw Error('This recording is no longer on this device.');return offerCopy(item);},submit,ownsSend,hold,startConversation:()=>liveAvailable&&liveMode==='prepared'&&start(true),retainContinuous,reviewNativeContinuous,prepareReconnect,releaseContinuous,commitContinuous,reviewContinuous,continuousOwner,canStartNative:()=>!!recovery&&!restoring&&!ownsSend(),canStartContinuous:(openai=false)=>!!recovery&&recoveryFree&&available&&(openai?openaiLiveAvailable:liveAvailable&&liveMode==='prepared')&&supported()&&!restoring&&!ownsSend(),syncControls:syncSend};
  }
  return {mount,recoveryStore};
})();
