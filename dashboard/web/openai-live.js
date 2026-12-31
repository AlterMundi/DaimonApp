"use strict";
// Public GPT-Live owns continuous speech/Responses. The application retains
// originals and trusted sideband sources; it never commits synthetic turns.
window.PublicLiveConversation=(()=>{
  const supported=()=>!!(window.RTCPeerConnection&&window.StreamingVoice?.supported()&&window.VoiceInput?.recoveryStore&&window.indexedDB&&navigator.locks?.request);
  function create({headers,getBinding,getBackend=()=>undefined,onState=()=>{},onItem=()=>{},onHistoryItems=items=>items.forEach(onItem),onCaption=()=>{},onRecovery=()=>{},onHistory=()=>{},onUsage=()=>{}}){
    // Keep the existing two-store,20MiB/128-record budget across ALL engines.
    // The historical key/name does not select the provider or replay an input.
    const recovery=window.VoiceInput.recoveryStore('codex_voice'),originals=new Map(),confirmed=new Set(),seals=new Map();
    let binding,visit,socket,peer,channel,media,capture,audio,nativeAudio,nativeAudioAbort,unsubscribe,unlock,timer,finishAck,closedAck,abortOpen,activityObserver,activityAbort;
    let continuity=false,active=false,starting=false,closing=false,renewing=false,renewalReadyAck,logicalGeneration=0,paused=false,audible=true,epoch=0,pendingPermission=false,completionMessage;
    let bytes=0,total=0,ordinal=0,parts=[],fragmentParts=[],fragmentBytes=0,segment;
    let durable=Promise.resolve(),uploads=Promise.resolve(),persisting=0,sourceBoundary;
    let captureLocks,releaseMicrophone;
    let restored,restoring,historyBefore,historyGeneration=0,historyFailed,answeredVisit;
    let replacementReview,voiceContinuation,voiceBackup,outputLevel=0,inputLevel=0;
    const inputMeter=window.ConversationVoiceMode?.meter?.(value=>{inputLevel=value;state();});
    const digest=async blob=>[...new Uint8Array(await crypto.subtle.digest('SHA-256',await blob.arrayBuffer()))].map(v=>v.toString(16).padStart(2,'0')).join('');
    // View updates have no transport/capture authority. In particular a failed
    // Avatar/notice renderer cannot interrupt Stop before closing is cleared.
    const present=(callback,value)=>{try{callback(value);}catch{/* Keep owned audio cleanup running. */}};
    const isSpanish=()=>/^es(?:-|$)/i.test(String((typeof navigator!=='undefined'&&navigator?.language)||(typeof document!=='undefined'&&document.documentElement?.lang)||''));
    const backupNoticeText=backup=>!backup?'':backup.reason==='local_command_read_aloud_only'?(isSpanish()?'La conversación en vivo usa OpenAI; Ratios es para leer respuestas.':'Live conversation uses OpenAI; Ratios is for reading replies.'):(typeof backup.message==='string'?backup.message:'');
    const state=message=>present(onState,{active,starting,working:closing,untilStop:continuity,pending:originals.size>0,floor:false,
      reviewRequired:!!replacementReview&&replacementReview.binding===getBinding(),
      reconnecting:!closing&&(renewing||peer?.connectionState==='disconnected'),
      voiceNotice:active&&!closing?backupNoticeText(voiceBackup):'',
      audioEnabled:audible,audioPaused:paused,playback:paused?'paused':audible&&outputLevel>0?'playing':'idle',outputLevel:paused||!audible?0:outputLevel,inputLevel:active&&!closing?inputLevel:0,...(message?{message}:{})});
    const notify=()=>present(onRecovery,[...originals.values()]);
    const usage=value=>{try{onUsage({visit,binding,...value});}catch{/* Diagnostics never fail voice cleanup. */}};
    async function request(value,path,options={}){
      if(value.binding!==getBinding())throw Error('Recording belongs to another conversation');
      const response=await fetch(new URL('api/interaction/voice/gpt-live/visits/'+value.voice_visit+path,window.location.href),{
        ...options,headers:{...headers(),'x-voice-binding':value.binding,...options.headers}});
      if(!response.ok)throw Error('Original not confirmed. Keep the same local audio.');
      return response.json();
    }
    async function upload(value){
      const result=await request(value,'/recordings/'+value.ordinal,{method:'POST',body:value.blob,
        headers:{'content-type':'audio/wav',...(value.captureStop?{'x-voice-capture-stop':'interrupted_prefix'}:{})}});
      const receipt=result.recording;
      if(result.visit!==value.voice_visit||result.binding!==value.binding||receipt?.ordinal!==value.ordinal
          ||receipt.audio_sha256!==value.audio_sha256||receipt.audio_bytes!==value.blob.size||receipt.work_replay!=='never'
          ||value.captureStop&&receipt.capture_stop!=='interrupted_prefix')throw Error('Original receipt changed');
      if(value.native_fragments)await recovery.sealNative(value,value.native_fragments);
      if(value.voice_visit===visit&&value.binding===binding)confirmed.add(value.ordinal);
      await recovery.remove(value);originals.delete(value.id);notify();return receipt;
    }
    async function recoveredPrefix(id,fragments){
      if(fragments.length>32)return;
      fragments.sort((a,b)=>a.fragment_offset-b.fragment_offset);
      const first=fragments[0];let offset=0;
      for(const value of fragments){
        if(value.fragment_offset!==offset||value.binding!==first.binding||value.voice_visit!==first.voice_visit
            ||value.ordinal!==first.ordinal||value.blob.size<=44||value.blob.size>64044||await digest(value.blob)!==value.audio_sha256)
          return;
        offset+=value.blob.size-44;
      }
      if(offset>31*32000)return;
      const blob=window.StreamingVoice.wav(await Promise.all(fragments.map(v=>v.blob.slice(44).arrayBuffer())));
      return {...first,id,blob,native_fragment:undefined,fragment_group:undefined,fragment_offset:undefined,
        audio_sha256:await digest(blob),captureStop:'interrupted_prefix',native_fragments:fragments};
    }
    async function review(expectedEpoch=epoch){
      const selectedBinding=binding;
      const values=(await recovery.list()).filter(v=>v.engine==='gpt-live'&&v.binding===selectedBinding);
      const groups=new Map(),reviewed=new Map();
      for(const value of values){
        if(!value.native_fragment){reviewed.set(value.id,value);continue;}
        const group=groups.get(value.fragment_group)||[];group.push(value);groups.set(value.fragment_group,group);
      }
      for(const [id,fragments] of groups){
        if(expectedEpoch!==epoch||selectedBinding!==getBinding())return [];
        const prefix=await recoveredPrefix(id,fragments);
        if(prefix)reviewed.set(id,prefix);
        else for(const fragment of fragments)reviewed.set(fragment.id,{...fragment,downloadOnly:true});
      }
      if(expectedEpoch!==epoch||selectedBinding!==getBinding())return [];
      originals.clear();
      for(const [id,value] of reviewed)originals.set(id,value);
      notify();return [...originals.values()];
    }
    function withLock(id,run){return navigator.locks.request('daimon-native-voice:'+id,{ifAvailable:true},lock=>{
      if(!lock)throw Error('The microphone capture is still finishing in another page');return run();
    });}
    function checkpoint(){
      if(fragmentBytes<32000)return;
      if(persisting>=2){void hold('Local audio storage is falling behind. Your retained audio needs review.','local_storage');return;}
      const selected=segment,blob=window.StreamingVoice.wav(fragmentParts),offset=selected.offset;
      selected.offset+=fragmentBytes;fragmentParts=[];fragmentBytes=0;persisting++;
      durable=durable.then(async()=>{
        const value={id:crypto.randomUUID(),engine:'gpt-live',binding:selected.binding,voice_visit:selected.visit,
          ordinal:selected.ordinal,blob,mime:'audio/wav',capture_started:selected.started,native_review:true,
          native_fragment:true,fragment_group:selected.id,fragment_offset:offset,audio_sha256:await digest(blob)};
        await recovery.put(value,true);selected.fragments.push(value);
      }).catch(()=>{selected.failed=true;void hold('Local audio storage needs review. Save the retained original.','local_storage');}).finally(()=>{persisting--;});
    }
    function flush(prefix=false){
      if(!bytes)return;
      const selected=segment,owned=epoch,blob=window.StreamingVoice.wav(parts),index=ordinal++;
      parts=[];bytes=fragmentBytes=0;fragmentParts=[];
      segment={id:crypto.randomUUID(),binding,visit,ordinal,started:Date.now(),offset:0,fragments:[]};
      const sealed=durable.then(async()=>{
        const value={id:selected.id,engine:'gpt-live',binding:selected.binding,voice_visit:selected.visit,ordinal:index,
          blob,mime:'audio/wav',capture_started:selected.started,native_review:true,
          ...(prefix?{captureStop:'interrupted_prefix'}:{}),audio_sha256:await digest(blob)};
        originals.set(value.id,value);notify();
        await recovery.sealNative(value,selected.fragments);return value;
      });
      durable=sealed.catch(()=>{void hold('Local audio storage needs review. Save the retained original.','local_storage');});
      uploads=uploads.then(async()=>{const value=await sealed;try{await upload(value);}catch{if(owned===epoch)state('Original audio is kept for recovery.');}}).catch(()=>{if(owned===epoch)state('Original audio is kept for review.');});
    }
    const sourceFailure=reason=>Object.assign(Error('Voice source confirmation needs review'),{sourceReason:reason});
    async function sealSource(value,sourceReady){
      const owned=epoch;
      if((!active&&!starting)||closing||value.visit!==visit||value.binding!==binding||binding!==getBinding()
          ||typeof value.request!=='string'||!/^([a-f0-9]{8}-)([a-f0-9]{4}-){3}[a-f0-9]{12}$/.test(value.request))
        throw sourceFailure('source_owner_changed');
      let pending=seals.get(value.request);
      if(!pending){
        if(seals.size>=32)throw sourceFailure('source_boundary_limit');
        pending=(async()=>{
          // Sideband and WebRTC readiness arrive independently. Reserve this
          // bounded request now, but never confirm its source before the same
          // owned activation is ready. Stop/activation failure rejects the wait.
          await sourceReady;
          if(owned!==epoch||!active||closing||!capture||binding!==getBinding())
            throw sourceFailure('source_owner_changed');
          let timeout;
          try{
            // Reuse the recorder's existing processing boundary: it flushes
            // pending PCM before acknowledging, without stopping live media.
            const boundary=await new Promise((resolve,reject)=>{
              if(sourceBoundary)return reject(sourceFailure('source_boundary_overlap'));
              sourceBoundary={request:value.request,token:'public-seal:'+value.request,resolve,reject};
              timeout=setTimeout(()=>reject(sourceFailure('source_boundary_timeout')),3000);
              try{capture.boundary(sourceBoundary.token);}catch{reject(sourceFailure('source_capture_unavailable'));}
            });
            clearTimeout(timeout);
            try{await boundary.uploads;}catch{throw sourceFailure('source_upload_unconfirmed');}
            for(let n=0;n<boundary.through;n++)if(!confirmed.has(n))throw sourceFailure('source_upload_unconfirmed');
            return {type:'source_sealed',request:value.request,through_ordinal:boundary.through,capture_bytes:boundary.captureBytes};
          }finally{
            clearTimeout(timeout);
            if(sourceBoundary?.request===value.request)sourceBoundary=undefined;
          }
        })();
        seals.set(value.request,pending);
      }
      const receipt=await pending;
      if(owned!==epoch||!active||closing||binding!==getBinding()||socket?.readyState!==WebSocket.OPEN)
        throw sourceFailure('source_owner_changed');
      // This reports confirmed raw bytes, never transcript text, utterance end,
      // question authority, a provider command or permission to run native work.
      socket.send(JSON.stringify(receipt));
    }
    async function hold(message='Voice paused. Your original audio is kept.',reason='explicit_stop'){
      if(closing)return;logicalGeneration++;renewalReadyAck?.();renewalReadyAck=undefined;renewing=false;closing=true;active=starting=false;clearTimeout(timer);
      // Local playback stops immediately; the provider receiver remains alive
      // for the final usage event and independent native work keeps its owner.
      if(audio){audio.pause();audio.srcObject=null;}
      nativeAudioAbort?.abort();nativeAudioAbort=undefined;
      nativeAudio?.close();nativeAudio=undefined;activityAbort?.abort();activityAbort=undefined;activityObserver?.close();activityObserver=undefined;outputLevel=0;
      state(message);
      sourceBoundary?.reject(Error('Recording ended before source boundary confirmation'));sourceBoundary=undefined;
      abortOpen?.(Error('Voice activation ended'));abortOpen=undefined;
      if(capture){
        const finished=new Promise(resolve=>{finishAck=resolve;});capture.finish();
        let timeout;const complete=await Promise.race([finished,new Promise(resolve=>{timeout=setTimeout(()=>resolve(false),1000);})]);clearTimeout(timeout);
        flush(!complete);unsubscribe?.();unsubscribe=undefined;capture.close();capture=undefined;
      }
      releaseMicrophone?.();releaseMicrophone=undefined;
      for(const track of media?.getTracks()||[])track.stop();media=undefined;
      if(socket?.readyState===WebSocket.OPEN){
        const finalized=new Promise(resolve=>{closedAck=resolve;});
        try{socket.send(JSON.stringify({type:'close',reason}));}catch{closedAck(false);}
        let timeout;await Promise.race([finalized,new Promise(resolve=>{timeout=setTimeout(()=>resolve(false),35000);})]);clearTimeout(timeout);
      }
      usage({closed:true});
      ++epoch;socket?.close();socket=undefined;channel?.close();channel=undefined;peer?.close();peer=undefined;
      if(audio){audio.pause();audio.srcObject=null;audio=undefined;}
      // Durable local originals survive slow uploads. Do not hold the media
      // lock or freeze navigation for a whole queue of network timeouts.
      await durable;
      // Keep every physical visit's recovery fence until its automatic upload
      // queue settles, without holding Stop/navigation on network completion.
      const retired=unlock;unlock=undefined;uploads.then(()=>retired?.(),()=>retired?.());
      closing=false;voiceBackup=undefined;state(completionMessage||message);notify();
    }
    let shortExpiries=0;
    async function renew({finalized=false}={}){
      if(!active||starting||closing||renewing||document.hidden||binding!==getBinding())return;
      const logical=logicalGeneration,previous=visit,transport=socket;
      renewing=true;clearTimeout(timer);state('Reconnecting voice · keeping your microphone and conversation.');
      let timeout;
      const ready=new Promise(resolve=>{renewalReadyAck=resolve;});
      try{
        if(transport?.readyState!==WebSocket.OPEN)throw Error('Renewal transport is unavailable');
        if(!finalized){shortExpiries=0;transport.send(JSON.stringify({type:'close',reason:'transport_renewal'}));}
        const next=await Promise.race([ready,new Promise(resolve=>{timeout=setTimeout(()=>resolve(),85000);})]);
        clearTimeout(timeout);renewalReadyAck=undefined;
        if(logical!==logicalGeneration||closing||!renewing)return;
        if(!next||next.id!==previous||!/^([a-f0-9]{8}-)([a-f0-9]{4}-){3}[a-f0-9]{12}$/.test(next.token||'')
            ||document.hidden||binding!==getBinding())throw Error('Renewal context is not confirmed');
        // Raw speech during graceful close stays an interrupted prefix of the
        // OLD visit. It is never replayed into the successor as newly heard audio.
        if(capture){
          const finished=new Promise(resolve=>{finishAck=resolve;});capture.finish();
          let finishTimer;await Promise.race([finished,new Promise(resolve=>{finishTimer=setTimeout(resolve,1000);})]);clearTimeout(finishTimer);
          flush(true);unsubscribe?.();unsubscribe=undefined;capture.close();capture=undefined;
        }
        await durable;
        if(logical!==logicalGeneration||closing||document.hidden||binding!==getBinding())return;
        // The server has finalized usage, closed native context and released
        // its owner. Retire only transport/output; retain media and WebLock.
        ++epoch;socket=undefined;transport.close();channel?.close();channel=undefined;peer?.close();peer=undefined;
        if(audio){audio.pause();audio.srcObject=null;audio=undefined;}
        nativeAudioAbort?.abort();nativeAudioAbort=undefined;nativeAudio?.close();nativeAudio=undefined;
        activityAbort?.abort();activityAbort=undefined;activityObserver?.close();activityObserver=undefined;outputLevel=0;
        active=starting=renewing=false;
        await start({renewal:next,logical});
      }catch{
        if(logical===logicalGeneration&&!closing)await hold('Voice renewal needs review. Your original audio is kept.','transport_failed');
      }finally{clearTimeout(timeout);}
    }
    async function start({continuation=false,avatarEntry=false,renewal,logical}={}){
      if(active||starting||closing||document.hidden||!supported())return false;
      if(pendingPermission){state('Finish the pending microphone permission before trying again.');return false;}
      if(renewal&&(logical!==logicalGeneration||!media||!unlock))return false;
      if(!renewal){logicalGeneration++;captureLocks=new Map();continuity=false;shortExpiries=0;}
      starting=true;const owned=++epoch;binding=getBinding();visit=crypto.randomUUID();answeredVisit=undefined;
      completionMessage=undefined;voiceBackup=undefined;
      const backend=getBackend(),voiceParent=renewal?.id||(continuation&&voiceContinuation?.binding===binding?voiceContinuation.id:undefined);
      usage({});
      const current=()=>owned===epoch&&(active||starting)&&!closing&&binding===getBinding();
      const captionEvents=new Set();
      let captionRole,captionText='',directCaptions=false;
      function caption(event){
        if(!current()||!event||!['session.input_transcript.delta','session.output_transcript.delta'].includes(event.type)
            ||typeof event.event_id!=='string'||!event.event_id||event.event_id.length>1024
            ||typeof event.delta!=='string'||!event.delta||event.delta.length>32768)return false;
        if(captionEvents.has(event.event_id))return true;
        if(captionEvents.size>=8192)return false;
        captionEvents.add(event.event_id);
        captionText=((captionRole===event.type?captionText:'')+event.delta).slice(-800);
        captionRole=event.type;
        present(onCaption,captionText);
        return true;
      }

      function acceptReplacement(value){
        const prior=replacementReview,receipt=value.replacement_accepted;
        if(!current()||backend!=='native'||value.id!==visit||prior?.binding!==binding||prior.backend!==backend
            ||!receipt||Object.keys(receipt).length!==2||receipt.id!==prior.value.id||receipt.revision!==prior.value.revision)return;
        // Admission consumed this review, even if context preparation later
        // fails before permission. Keep its voice/context owner for the next
        // explicit start; never resubmit the consumed replacement descriptor.
        voiceContinuation=value.voice_continuation===receipt.id?{id:receipt.id,binding}:undefined;replacementReview=undefined;
      }
      const activity=rms=>{if(!current())return;const level=audible&&!paused?Math.round(Math.min(1,Math.max(0,Number.isFinite(rms)?rms:0)*6)*4)/4:0;if(level!==outputLevel){outputLevel=level;state();}};
      bytes=total=ordinal=fragmentBytes=0;parts=[];fragmentParts=[];
      confirmed.clear();seals.clear();
      segment={id:crypto.randomUUID(),binding,visit,ordinal,started:Date.now(),offset:0,fragments:[]};
      const aborted=new Promise((_,reject)=>{abortOpen=reject;});aborted.catch(()=>{});
      async function wait(promise,ms){let timeout;try{return await Promise.race([promise,aborted,new Promise((_,reject)=>{timeout=setTimeout(()=>reject(Error('Voice connection was not confirmed.')),ms);})]);}finally{clearTimeout(timeout);}}
      state('Preparing voice');
      try{
        if(!renewal)await review();if(!current())throw Error('Voice activation ended');
        if(backend==='native'&&!renewal&&(avatarEntry||!(replacementReview?.binding===binding&&replacementReview.backend===backend))){
          const check=new URL('api/interaction/voice/gpt-live/visits?entry_check=true',window.location.href);
          const response=await wait(fetch(check,{headers:{...headers(),'x-voice-binding':binding},
            cache:'no-store',redirect:'error',signal:AbortSignal.timeout(6000)}),6500);
          if(!response.ok)throw Error('Voice access could not be checked.');
          const entry=await wait(response.json(),2000);
          if(!current()||entry.binding!==binding)throw Error('Voice activation ended');
          const prior=entry.replacement;
          if(prior){
            if(!/^[a-f0-9-]{36}$/.test(prior.id||'')||!/^[a-f0-9]{64}$/.test(prior.revision||''))
              throw Error('Voice access could not be checked.');
            replacementReview={binding,backend,value:prior};
            // An explicit Avatar click already requested a fresh connection.
            // The server rechecks this exact known-created, ended predecessor
            // while holding the voice lease. No previous request is retried.
            if(!avatarEntry&&!continuation){
              starting=false;state('Tap Reconnect voice to continue. Your earlier recordings are kept.');
              return false;
            }
          }else if(avatarEntry)replacementReview=undefined;
        }else if(!continuation&&!renewal&&replacementReview?.binding===binding&&replacementReview.backend===backend){
          starting=false;state('Tap Reconnect voice to continue. Your earlier recordings are kept.');
          return false;
        }
        const locksForCapture=captureLocks;
        let granted;
        const locked=new Promise(resolve=>{granted=resolve;});
        void navigator.locks.request('daimon-native-voice:'+visit,{ifAvailable:true},async lock=>{
          if(!lock||!current()){granted(false);return;}
          await new Promise(resolve=>{
            locksForCapture.set(visit,resolve);
            unlock=()=>{for(const release of locksForCapture.values())release();locksForCapture.clear();};
            granted(true);
          });
        }).catch(()=>granted(false));
        if(!await wait(locked,3000))throw Error('Microphone capture is owned by another page');
        const url=new URL('api/interaction/voice/gpt-live',window.location.href);url.protocol=url.protocol==='https:'?'wss:':'ws:';
        const transport=socket=new WebSocket(url);let preparedResolve,answerResolve,readyResolve,priorVoiceContinuation;const sourceReasons=new Set();
        const prepared=new Promise(resolve=>{preparedResolve=resolve;}),answer=new Promise(resolve=>{answerResolve=resolve;}),ready=new Promise(resolve=>{readyResolve=resolve;});
        const sourceReady=Promise.race([ready,aborted]);sourceReady.catch(()=>{});
        transport.onopen=()=>{if(current())transport.send(JSON.stringify({id:visit,binding,csrf:headers()['X-Dashboard-CSRF']||headers()['x-dashboard-csrf'],
          ...(backend===undefined?{}:{backend}),...(renewal?{renewal}:{}),
          ...(replacementReview?.binding===binding&&replacementReview?.backend===backend?{replacement:replacementReview.value}:voiceParent?{voice_continuation:voiceParent}:{voice_start:'new'}),
          ...(headers().Authorization?{authorization:headers().Authorization}:{})}));};
        transport.onmessage=event=>{
          if(owned!==epoch)return;
          try{
            if(typeof event.data!=='string'||event.data.length>1024*1024)throw Error('Voice event exceeds bound');
            const value=JSON.parse(event.data);
            if(value.type==='prepared'){
              continuity=backend==='native'&&value.admission?.continuous_renewal===true;
              voiceBackup=value.admission?.voice_backup;
              for(const reason of value.admission?.source_close_reasons||[])if(typeof reason==='string'&&/^source_[a-z_]{1,40}$/.test(reason))sourceReasons.add(reason);
              priorVoiceContinuation=voiceContinuation;
              voiceContinuation=value.admission?.voice_choice?{id:visit,binding}:undefined;replacementReview=undefined;preparedResolve(value);}
            else if(value.type==='context_preparing'){
              acceptReplacement(value);state('Preparing your conversation');
            }
            else if(value.type==='answer'){if(value.id===visit)answeredVisit=visit;answerResolve(value);}
            else if(value.type==='startup_ended'&&value.id===visit&&closing){
              // A prepared visit that never opened WebRTC cannot be continued.
              if(voiceContinuation?.id===visit)voiceContinuation=priorVoiceContinuation;
              closedAck?.(true);
            }
            else if(value.type==='provider_event'){
              if(value.event?.type==='session.usage.updated')usage({usage:value.event.usage});
              if(!directCaptions)caption(value.event);
              onItem({visit,item:value.event,public_live:true});
            }
            else if(value.type==='notice'&&value.code==='native_results_unavailable')state('Voice connected · work results need review.');
            else if(value.type==='notice'&&value.code==='native_handoff_unconfirmed')state('Voice connected · I couldn’t confirm that task was received.');
            else if(value.type==='source_seal_requested')void sealSource(value,sourceReady).catch(error=>{
              if(owned===epoch&&!closing)void hold('Voice source could not be confirmed. Your original audio is kept.',sourceReasons.has(error?.sourceReason)?error.sourceReason:'source_unconfirmed');
            });
            else if(value.type==='finishing'){if(!closing&&!renewing)void hold(value.message||'Finishing voice; checking pending work.','server_finishing');}
            else if(value.type==='successor_ready'){if(renewing&&value.id===visit)renewalReadyAck?.(value.renewal);}
            else if(value.type==='closed'||value.type==='finalization_unconfirmed'||value.type==='unconfirmed'){
              acceptReplacement(value);
              if(value.finalization)usage({finalization:value.finalization,closed:true});
              if(backend==='native'&&value.replacement&&/^[a-f0-9-]{36}$/.test(value.replacement.id||'')
                  &&/^[a-f0-9]{64}$/.test(value.replacement.revision||''))
                replacementReview={binding,backend,value:value.replacement};
              completionMessage=value.message||(value.type==='closed'?'Voice ended.':undefined);
              closedAck?.(value.type==='closed');
              if(renewing&&value.type==='closed'&&value.renewal_pending===true)return;
              if(value.type==='closed'&&value.renewal_pending===true&&continuity&&active&&!starting&&!closing
                  &&!document.hidden&&binding===getBinding()&&value.finalization?.reason==='expired'
                  &&value.finalization.voice_usage_confirmed===true){
                // Keep one microphone through a confirmed provider expiry. A
                // second consecutive short expiry needs explicit review instead
                // of admitting a rapid chain of paid sessions.
                if(value.finalization.usage_seconds>=60)shortExpiries=0;
                if(++shortExpiries<=1){void renew({finalized:true});return;}
                completionMessage='Voice reached repeated short session limits. Tap Reconnect to continue.';
              }
              if(renewing)renewalReadyAck?.();
              abortOpen?.(Error('Voice connection ended. Original audio is kept.'));
              if(!closing){socket=undefined;transport.close();void hold(value.message||'Voice paused. Your original audio is kept.');}
            }
          }catch{if(!closing)void hold('Voice paused. Review the retained original.','event_processing');}
        };
        transport.onclose=()=>{if(owned!==epoch)return;if(renewing){renewalReadyAck?.();return;}closedAck?.(false);abortOpen?.(Error('Voice connection ended.'));
          if(owned===epoch&&!closing){socket=undefined;void hold('Voice connection ended. Your original audio is kept.');}};
        transport.onerror=()=>transport.close();
        const preparedValue=await wait(prepared,45000),admission=preparedValue.admission;
        if(backend==='native'&&preparedValue.mode!=='public_live_native_comparison')throw Error('The selected native voice comparison is unavailable.');
        if(!current()||admission?.id!==visit||!Number.isFinite(admission.remaining_seconds)||admission.remaining_seconds<=0
            ||admission.remaining_seconds>600||admission.max_input_pcm_bytes>600*32000)throw Error('Voice admission changed');
        const deadline=Date.now()+admission.remaining_seconds*1000;
        usage({backend:preparedValue.mode==='public_live_native_comparison'?'native':'responses'});
        // Freeze the Android output owner before provider creation. Older APKs
        // retain their existing browser path; a selected native failure never
        // silently starts another player or provider.
        const nativeOutput=window.NativeSpeechAudio?.webrtcPcm===true;
        if(nativeOutput){
          if(!window.WebRtcNativeAudio?.supported())throw Error('Native voice output is unavailable');
          nativeAudioAbort=new AbortController();
          const opening=window.WebRtcNativeAudio.open({sessionSeconds:Math.max(300,Math.ceil(admission.remaining_seconds)),
            signal:nativeAudioAbort.signal,onActivity:activity,
            onUnavailable:message=>{if(current())void hold(message,'native_output');}})
            .then(value=>{if(!current()){value.close();throw Error('Native voice output retired');}return value;});
          opening.catch(()=>{});nativeAudio=await wait(opening,10000);
          if(!current()){nativeAudio.close();nativeAudio=undefined;throw Error('Voice activation ended');}
          nativeAudio.setEnabled(audible);if(paused)nativeAudio.pause();
        }
        if(!renewal){
        pendingPermission=true;
        const permission=navigator.mediaDevices.getUserMedia({audio:{echoCancellation:true,noiseSuppression:true,autoGainControl:true}})
          .then(stream=>{if(!current()){for(const track of stream.getTracks())track.stop();throw Error('Microphone permission retired');}return stream;})
          .finally(()=>{pendingPermission=false;});
        permission.catch(()=>{});media=await wait(permission,Math.min(300000,admission.remaining_seconds*1000));
        const selectedMedia=media,selectedLogical=logicalGeneration,tracks=media.getAudioTracks();
        const ended=()=>{
          // Device loss is terminal for this logical microphone, unlike a
          // transient WebRTC disconnect. Never reopen permission or replay audio.
          if(media===selectedMedia&&selectedLogical===logicalGeneration&&!closing)
            void hold('Microphone disconnected. Reconnect voice when it is available.','capture_unavailable');
        };
        for(const track of tracks)track.addEventListener('ended',ended);
        releaseMicrophone=()=>{for(const track of tracks)track.removeEventListener('ended',ended);};
        if(!tracks.length||tracks.some(track=>track.readyState==='ended'))throw Error('Microphone is unavailable');

        }
        if(!current())throw Error('Voice activation ended');
        peer=new RTCPeerConnection();channel=peer.createDataChannel('oai-events');
        let sessionId,started=false,connected=false,leaseReady=typeof window.__DaimonCaptureConnection!=='function';
        const listening=()=>{if(current()&&!renewing&&started&&connected&&leaseReady){starting=false;active=true;state('Listening');readyResolve();}};
        channel.onmessage=event=>{
          if(!current()||typeof event.data!=='string'||event.data.length>1024*1024)return;
          try{
            const value=JSON.parse(event.data);
            const eventSession=value.session_id||value.session?.id;
            if(!sessionId||eventSession&&eventSession!==sessionId)return;
            if(value.type==='session.started'){if(eventSession===sessionId){started=true;listening();}}
            // Captions need no journal round trip. This path cannot create a
            // transcript record or authorize backend work.
            else if(caption(value))directCaptions=true;
          }catch{}

        };
        if(!nativeOutput){audio=new Audio();audio.autoplay=!paused;audio.muted=!audible;}
        peer.ontrack=event=>{
          if(!current())return;
          const stream=event.streams[0]||new MediaStream([event.track]);
          if(nativeOutput){try{nativeAudio.attach(stream);}catch{void hold('Native voice output is unavailable.','native_output');}return;}
          audio.srcObject=stream;audio.play().catch(()=>{if(!current())return;paused=true;state('Tap Resume audio to listen.');});
          activityAbort?.abort();activityObserver?.close();activityAbort=new AbortController();
          const signal=activityAbort.signal;
          if(window.WebRtcNativeAudio?.observe)void window.WebRtcNativeAudio.observe(stream,{sessionSeconds:Math.max(300,Math.ceil(admission.remaining_seconds)),signal,isPlaying:()=>current()&&!audio?.paused&&!audio?.muted,onActivity:activity})
            .then(value=>{if(!current()||signal.aborted)value.close();else activityObserver=value;}).catch(()=>{if(current()&&!signal.aborted)activity(0);});
        };
        peer.onconnectionstatechange=()=>{if(!current())return;connected=peer.connectionState==='connected';listening();
          // A transient ICE disconnection can recover on this same paid call.
          // Keep the explicit Stop and existing visit/capture bounds in force.
          if(peer.connectionState==='disconnected')state('Reconnecting audio. Your microphone recording is kept.');
          if(['failed','closed'].includes(peer.connectionState))void hold('Voice connection paused. Your original audio is kept.','transport_failed');};
        const recorder=window.StreamingVoice.openCapture(media,{sessionSeconds:Math.max(300,Math.ceil((deadline-Date.now())/1000))})
          .then(value=>{if(!current()){value.close();throw Error('Voice recorder retired');}return value;});
        recorder.catch(()=>{});capture=await wait(recorder,10000);
        if(!current())throw Error('Voice recorder retired');
        unsubscribe=capture.subscribe(value=>{
          if(owned!==epoch)return;
          if(value.boundary){
            if(sourceBoundary&&value.boundary===sourceBoundary.token){
              const pending=sourceBoundary;sourceBoundary=undefined;
              if(!Number.isSafeInteger(value.totalBytes)||value.totalBytes!==total)
                pending.reject(sourceFailure('source_boundary_changed'));
              else{
                // This callback runs after all preceding worklet PCM messages.
                // Freeze/flush before resolving, so later frames stay separate.
                const captureBytes=total;flush();
                pending.resolve({captureBytes,through:ordinal,uploads});
              }
            }
            return;
          }
          if(value.finished){finishAck?.(true);return;}
          if(value.captureError){if(!closing)void hold('Microphone recording paused. Review your originals.','capture_unavailable');return;}
          if(!value.pcm)return;
          const pcm=value.pcm;
          if(!(pcm instanceof ArrayBuffer)||!pcm.byteLength||pcm.byteLength%2||pcm.byteLength>32000||total+pcm.byteLength>admission.max_input_pcm_bytes){void hold('Voice recording reached its bound.','capture_bound');return;}
          inputMeter?.(pcm);
          parts.push(pcm);fragmentParts.push(pcm);bytes+=pcm.byteLength;fragmentBytes+=pcm.byteLength;total+=pcm.byteLength;checkpoint();
          if(bytes>=30*32000)flush();
          if(binding!==getBinding())void hold('Conversation changed. Your original audio is kept.','binding_changed');
        });
        timer=setTimeout(()=>{if(admission.continuous_renewal===true&&backend==='native')void renew();else void hold('Voice visit reached its time limit.','visit_deadline');},
          Math.max(0,deadline-Date.now()-(admission.continuous_renewal===true&&backend==='native'?120000:2000)));
        capture.start();for(const track of media.getAudioTracks())peer.addTrack(track,media);
        const offer=await wait(peer.createOffer(),10000);
        if(!current())throw Error('Voice offer retired');
        await wait(peer.setLocalDescription(offer),10000);
        if(peer.iceGatheringState!=='complete'){
          const gathering=peer;let changed;
          try{await wait(new Promise(resolve=>{
            changed=()=>{if(gathering.iceGatheringState==='complete')resolve();};
            gathering.addEventListener('icegatheringstatechange',changed);changed();
          }),10000);}finally{gathering.removeEventListener('icegatheringstatechange',changed);}
        }
        if(!current())throw Error('Voice offer retired');
        transport.send(JSON.stringify({type:'offer',sdp:peer.localDescription.sdp}));
        const result=await wait(answer,60000);sessionId=result.session;
        if(!current()||result.id!==visit||typeof sessionId!=='string'||!sessionId)throw Error('Voice answer changed');
        // WebRTC HTTP creation starts the session. Do not impose the separate
        // WebSocket startup event on an already negotiated, connected call.
        started=true;
        await wait(peer.setRemoteDescription({type:'answer',sdp:result.sdp}),10000);
        if(!leaseReady){
          // The iOS microphone owner spans physical transports. Only this
          // negotiated, source-bound successor may advance its600s session lease.
          // Stop/current ownership still wins over a late native acknowledgment.
          const selectedMedia=media,selectedVisit=visit;
          await wait(window.__DaimonCaptureConnection(selectedMedia,{visit:selectedVisit,predecessor:renewal?.id}),10000);
          if(!current()||media!==selectedMedia||visit!==selectedVisit)throw Error('Microphone connection retired');
          leaseReady=true;listening();
        }
        await wait(ready,15000);return true;
      }catch(error){if(owned===epoch&&!closing)await hold(error.name==='NotAllowedError'?'Microphone access was denied.':'Voice paused. Your original audio is kept.','activation_failed');return false;}
    }
    async function reconcileHistory(){
      const selected=binding,ended=answeredVisit,generation=historyGeneration;
      const current=()=>ended&&visit===ended&&getBinding()===selected&&historyGeneration===generation&&!active&&!starting&&!closing;
      if(!current())return;
      if(restoring)try{await restoring;}catch{/* A fresh read can recover the exact ended visit. */}
      if(current())await restoreHistory(false,true,ended);
    }
    async function restoreHistory(older=false,explicit=false,exactVisit){
      const selected=getBinding(),generation=historyGeneration;
      const failed=historyFailed?.binding===selected;
      if(explicit&&!older&&!exactVisit&&failed)exactVisit=historyFailed.visit;
      if(failed&&!explicit||!older&&!exactVisit&&restored===selected&&!failed)return;
      if(restoring)return restoring;
      if(older&&(!historyBefore||restored!==selected))return;
      const cursor=older?historyBefore:undefined;
      const ended=()=>visit===exactVisit&&answeredVisit===exactVisit&&!active&&!starting&&!closing;
      const sameBinding=()=>getBinding()===selected&&historyGeneration===generation;
      const current=()=>sameBinding()&&(!exactVisit||ended());
      if(exactVisit&&!current())return;
      const deadline=exactVisit?AbortSignal.timeout(15000):undefined;
      const read=async path=>{
        const response=await fetch(new URL('api/interaction/voice/gpt-live/visits'+path,window.location.href),{
          headers:{...headers(),'x-voice-binding':selected},signal:deadline||AbortSignal.timeout(15000)});
        if(!response.ok||!current())throw Error('Voice history unavailable');
        const value=await response.json();if(!current())throw Error('Voice history changed');return value;
      };
      onHistory({loading:true,more:!!historyBefore});
      restoring=(async()=>{
        // Local recording recovery must not delay the saved transcript.
        void review().catch(()=>{});
        let page;
        if(exactVisit){
          const entry=await read('/'+exactVisit);
          if(entry.id!==exactVisit||!['created','closed'].includes(entry.state))throw Error('Voice visit changed');
          page={visits:[entry]};
        }else{
          page=await read(cursor?'?before='+encodeURIComponent(cursor):'');
          if(!Array.isArray(page.visits)||page.visits.length>1||page.more&&(!/^[a-f0-9-]{36}$/.test(page.before||'')||page.before===cursor))throw Error('Voice history cursor changed');
        }
        for(const entry of page.visits){
          if(!/^[a-f0-9-]{36}$/.test(entry.id)||!Number.isFinite(entry.created_at))throw Error('Voice history source changed');
          // The current connection already forwards this visit. Restoring its
          // source concurrently must not duplicate live text or captions.
          if(entry.id===visit&&(active||starting||closing))continue;
          const seen=new Set(),items=[];
          let after=0,revision,sourceOrder=0;
          for(let n=0;n<128;n++){
            const value=await read('/'+entry.id+'/events?after='+after+(revision?'&revision='+encodeURIComponent(revision):''));
            if(!Array.isArray(value.items)||value.items.length>64||!Number.isSafeInteger(value.after)||value.after<after||value.after>2*1024*1024
                ||value.more&&value.after===after||revision&&revision!==value.revision)throw Error('Voice source cursor changed');
            for(const row of value.items){
              const order=sourceOrder++,event=row.event;if(!event||typeof row.event_id!=='string'||event.event_id!==row.event_id)throw Error('Voice source changed');
              if(seen.has(row.event_id))continue;
              if(seen.size>=8192)throw Error('Voice history exceeds its bound');
              seen.add(row.event_id);
              if(['session.input_transcript.delta','session.output_transcript.delta'].includes(event.type))
                items.push({visit:entry.id,item:event,public_live:true,history:true,source_order:order,observed_at:new Date(entry.created_at*1000).toISOString()});
            }
            if(!value.more)break;
            if(n===127)throw Error('Voice history page bound reached');
            after=value.after;revision=value.revision;
          }
          if(!current())throw Error('Voice history changed');
          onHistoryItems(items);
        }
        if(!exactVisit){
          if(older||restored!==selected)historyBefore=page.more?page.before:undefined;
          restored=selected;
        }
        historyFailed=undefined;onHistory({loading:false,more:!!historyBefore});
      })();
      try{return await restoring;}
      catch(error){
        if(current()){
          historyFailed={binding:selected,visit:exactVisit};
          onHistory({loading:false,more:!!historyBefore,error:true,older});
        }else if(sameBinding())onHistory({loading:false,more:!!historyBefore});
        throw error;
      }
      finally{restoring=undefined;}
    }
    return {start,hold,reconnect:()=>start({continuation:true}),restoreHistory,reconcileHistory,resetHistory:()=>{historyGeneration++;restored=historyBefore=historyFailed=answeredVisit=undefined;onHistory({loading:false,more:false});},
      retry:async value=>{
        if(value.native_fragment||value.downloadOnly)throw Error('Download the retained audio fragment for review');
        return withLock(value.voice_visit,()=>upload(value));
      },
      discard:async value=>{
        if(value.downloadOnly)throw Error('Download the retained audio fragment for review');
        return withLock(value.voice_visit,async()=>{
          if(value.native_fragments)await recovery.discardNative(value.native_fragments);else await recovery.remove(value);
          originals.delete(value.id);notify();
        });
      },
      setEnabled:value=>{audible=value===true;if(!audible)outputLevel=0;if(audio)audio.muted=!audible;nativeAudio?.setEnabled(audible);state();},
      pause:()=>{paused=true;outputLevel=0;audio?.pause();nativeAudio?.pause();state();},resume:()=>{paused=false;nativeAudio?.resume();const selected=audio;selected?.play().catch(()=>{if(selected===audio){paused=true;state();}});state();},
      release:()=>false,get originals(){return [];},get active(){return active||starting||closing;},get hasAudio(){return active;},get paused(){return paused;},get floor(){return false;}};
  }
  return {supported,create};
})();
