/* One owner-scoped workspace. Refresh reuses Conversation's existing events;
 * no extra poller, transcript persistence, model call or routing store. The
 * bounded notice grace changes presentation only; it never repeats a request. */
(() => {
  const pinIcon='<svg viewBox="0 0 24 24" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="m15 3 6 6-4 1-3 5-5-5 5-3Z"/><path d="m9 15-6 6"/></svg>';
  const replyIcon='<svg viewBox="0 0 24 24" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M4 4h16v12H9l-5 5Z"/><path d="M8 8h8M8 12h5"/></svg>';
  const muteIcon=muted=>'<svg viewBox="0 0 24 24" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M11 5 6 9H3v6h3l5 4Z"/>'+
    (muted?'<path d="m16 9 5 6m0-6-5 6"/>':'<path d="M15 8a6 6 0 0 1 0 8m3-11a10 10 0 0 1 0 14"/>')+'</svg>';
  const isSpanish=()=>{const nav=(typeof window!=='undefined'&&window.navigator)||(typeof navigator!=='undefined'?navigator:undefined);const lang=String(nav?.language||(typeof document!=='undefined'?document.documentElement?.lang:'')||'');return /^es(?:-|$)/i.test(lang);};
  const say=(en,es)=>isSpanish()?es:en;
  const active=row=>row.background?.count>0||(row.sleeping===true&&row.waiting_count>0)||row.fresh===true&&(row.execution==='working'||row.execution==='running'||row.execution==='queued'||row.tools_running===true||row.goal_state==='active');
  // A resident console's running background work: a count, then the first items with their age.
  const ages=seconds=>{seconds=Math.max(0,Math.floor(seconds));return seconds<60?`${seconds}s`:seconds<3600?`${Math.floor(seconds/60)}m`:`${Math.floor(seconds/3600)}h ${Math.floor(seconds%3600/60)}m`;};
  function backgroundLine(work,now){
    if(!(work?.count>0)||!Array.isArray(work.items))return '';
    const shown=work.items.slice(0,3).map(item=>[item.kind==='shell'?'command':'agent',item.description,...(Number.isFinite(item.started_at)?[ages(now-item.started_at)]:[])].join(' · '));
    const hidden=work.count-shown.length;
    return `⚙ ${work.count} in background: ${shown.join('; ')}${hidden>0?` (+${hidden} more)`:''}`;
  }
  const copy=value=>value&&JSON.parse(JSON.stringify(value));
  const el=(tag,text,cls)=>{const item=document.createElement(tag);if(text!==undefined)item.textContent=text;if(cls)item.className=cls;return item;};
  const button=(text,label,click)=>{const item=el('button',text);item.type='button';item.title=label;item.setAttribute('aria-label',label);item.addEventListener('click',click);return item;};
  function mount({timeline,api,toolbarHost,noticeHost,hosted=false,portableDeliveryText=()=>undefined,daimonName='Daimon',onTarget=()=>{},focusComposer=()=>{},onReply=()=>{},audio=()=>({}),onAudio=()=>{},files=()=>{},copyButton,onReady=()=>{},onEntry=()=>{},onRead=()=>{},denied=()=>false,listen={},stream=window.IntegratorStream?.create({api})}){
    if(!timeline?.parentNode)return;
    const shell=el('section',undefined,'session-workspace'),toolbar=el('div',undefined,'session-workspace-toolbar');
    shell.hidden=false;toolbar.hidden=true;shell.setAttribute('aria-label','Session workspace');
    const rail=el('aside',undefined,'session-rail');rail.id='session-rail';rail.hidden=true;rail.setAttribute('aria-label','Your sessions');
    const list=el('div',undefined,'session-list'),target=el('span','Conversation','session-input-target');
    const toggle=button('','Show sessions',()=>showRail(rail.hidden,true));
    toggle.innerHTML='<svg class="control-icon" viewBox="0 0 24 24" aria-hidden="true" focusable="false"><path d="M4 6h16M4 12h12M4 18h16"/></svg>';
    // Where the screen has room for it, the session list stays docked beside
    // the conversation; selecting a session keeps it open, and the toggle
    // folds it away. Narrower screens keep it as a sheet over the messages.
    const dockQuery=window.matchMedia?.('(min-width: 700px)');
    let docked=dockQuery?.matches===true,railFolded=false;
    function setRail(open){rail.hidden=!open;toggle.setAttribute('aria-expanded',String(open));toggle.title=open?'Hide sessions':'Show sessions';toggle.setAttribute('aria-label',toggle.title);}
    function showRail(open,user=false){
      if(docked&&!open&&!user)return;
      if(docked&&user)railFolded=!open;
      if(open)void refresh(binding);
      setRail(open);
    }
    function syncDock(){
      docked=dockQuery?.matches===true;shell.dataset.railDocked=String(docked);
      if(docked&&allowed&&!railFolded)setRail(true);
      else if(!docked&&!rail.hidden)setRail(false);
    }
    dockQuery?.addEventListener?.('change',syncDock);
    toggle.setAttribute('aria-controls',rail.id);toggle.setAttribute('aria-expanded','false');
    const reset=button('↺ Reset','Hear all sessions: clear mute and solo',()=>{onAudio('reset');toggle.focus?.();});
    reset.className='session-workspace-reset';
    reset.innerHTML='<svg class="control-icon" viewBox="0 0 24 24" aria-hidden="true" focusable="false"><path d="M3 10a9 9 0 1 1 1 7M3 4v6h6"/></svg><span>Reset</span>';
    const unpin=button('⌖','Send to the conversation',()=>{pin=undefined;changed();});
    unpin.innerHTML=pinIcon;
    const status=el('p','','session-workspace-status');status.setAttribute('role','status');status.setAttribute('data-attention','true');
    const retryStatus=button('Retry status','Retry session status',()=>refresh(binding));retryStatus.hidden=true;retryStatus.className='session-workspace-retry';
    const body=el('div',undefined,'session-workspace-body'),content=el('div',undefined,'session-workspace-content');
    const view=el('section',undefined,'session-conversation');view.hidden=true;view.setAttribute('aria-label','Selected session conversation');
    const viewBar=el('div',undefined,'session-view-toolbar'),heading=el('h3','Session');
    const back=button('←','Back to the conversation',()=>{expanded=undefined;leave();changed();toggle.focus?.();});
    back.innerHTML='<svg class="control-icon" viewBox="0 0 24 24" aria-hidden="true" focusable="false"><path d="m11 5-7 7 7 7M4 12h16"/></svg>';
    function setView(detail){
      if(technical===detail)return;
      technical=detail;syncView();clearHistory();show();
    }
    function syncView(){
      entries.dataset.raw=String(technical);
      technicalButton.setAttribute('aria-pressed',String(technical));
    }
    const technicalButton=button('Raw','Raw session view',()=>setView(!technical));
    technicalButton.setAttribute('aria-pressed','false');
    const retryHistory=button('Retry reading','Retry reading this conversation',()=>history(retryDirection));retryHistory.hidden=true;
    const entries=el('div',undefined,'session-messages');entries.setAttribute('role','log');entries.setAttribute('aria-label','Selected session messages');entries.tabIndex=0;
    const historyStatus=el('p','','session-history-status');historyStatus.setAttribute('role','status');
    const readOnlyNote=el('p','You can read this conversation here, but you cannot write to it from here yet.','session-read-only note');readOnlyNote.hidden=true;
    viewBar.append(heading,technicalButton);view.append(viewBar,readOnlyNote,historyStatus,retryHistory,entries);
    // The view follows new messages only while the reader is at the latest
    // one; any scroll up (away from it) stops that until they return.
    let historyScrollTop=0,touchStart,followLatest=true;
    function atLatest(){
      const streamed=streamTopic&&streamTopic===expanded?.id;
      return entries.scrollHeight-entries.clientHeight-entries.scrollTop<80&&(streamed?streamTo===undefined:!activeHistory?.moreAfter);
    }
    function pageAtEdge(direction){
      // The topic view keeps a bounded window of its stream; move it only
      // when the reader reaches that window's edge, never on every scroll.
      if(!view.hidden&&streamTopic&&streamTopic===expanded?.id){
        const margin=Math.max(24,entries.clientHeight/2);
        if(direction==='before'?entries.scrollTop<=margin:entries.scrollHeight-entries.clientHeight-entries.scrollTop<=margin)streamPage(direction);
        return;
      }
      if(view.hidden||!retryHistory.hidden||!activeHistory)return;
      if(direction==='before'&&activeHistory.hasEarlier&&entries.scrollTop<=24)void history('before');
      if(direction==='after'&&activeHistory.moreAfter&&entries.scrollHeight-entries.clientHeight-entries.scrollTop<=24)void history('after');
    }
    entries.addEventListener('scroll',()=>{
      const previous=historyScrollTop;
      historyScrollTop=entries.scrollTop;
      if(historyScrollTop===previous)return;
      if(historyScrollTop<previous)followLatest=false;
      else if(atLatest())followLatest=true;
      pageAtEdge(historyScrollTop<previous?'before':'after');
    },{passive:true});
    // At the edge a wheel or swipe may produce no scroll event (including a
    // short page). Use the gesture to keep the existing cursors reachable.
    entries.addEventListener('wheel',event=>{
      if(!event.ctrlKey&&Math.abs(event.deltaY)>Math.abs(event.deltaX))pageAtEdge(event.deltaY<0?'before':'after');
    },{passive:true});
    entries.addEventListener('touchstart',event=>{touchStart=event.touches.length===1?event.touches[0].clientY:undefined;},{passive:true});
    entries.addEventListener('touchend',event=>{
      const distance=event.changedTouches[0]?.clientY-touchStart;
      touchStart=undefined;
      if(Math.abs(distance)>24)pageAtEdge(distance>0?'before':'after');
    },{passive:true});
    entries.addEventListener('keydown',event=>{
      if(event.target!==entries)return;
      if(['PageUp','Home','ArrowUp'].includes(event.key))pageAtEdge('before');
      if(['PageDown','End','ArrowDown'].includes(event.key))pageAtEdge('after');
    });
    window.ConversationHeader?.mount({timeline:entries});
    shell.addEventListener('keydown',event=>{if(event.key==='Escape'&&!rail.hidden&&!docked){showRail(false);toggle.focus?.();event.stopPropagation();}});
    let showAll=false;
    const railHeading=el('h3','Sessions · 24h');
    function syncScope(){const label=showAll?'Show recent sessions':'Show all sessions';scopeToggle.textContent=label;scopeToggle.setAttribute('aria-label',label);scopeToggle.setAttribute('aria-pressed',String(showAll));railHeading.textContent=showAll?'Sessions · All':'Sessions · 24h';}
    const scopeToggle=button('Show all sessions','Show all sessions',()=>{showAll=!showAll;syncScope();remember();render();});scopeToggle.className='session-scope-toggle';
    const railHeader=el('div',undefined,'session-rail-header');railHeader.append(railHeading,reset);
    const railScroll=el('div',undefined,'session-rail-scroll');railScroll.append(railHeader,scopeToggle,list);rail.append(railScroll);toolbar.append(toggle,back,target,unpin);body.append(rail,content);shell.append(body,toolbar);(noticeHost||shell).append(status,retryStatus);
    if(toolbarHost)toolbarHost.insertBefore(toolbar,toolbarHost.firstChild);
    shell.dataset.railDocked=String(docked);
    timeline.before(shell);content.append(timeline,view);
    let binding,epoch=0,inventory=new Map(),rows=new Map(),pin,expanded,technical=false,allowed=false,loading=false,complete=false,restoreChecked=false,scopeSaved=false;
    let statusFailureAt, statusFailureTimer;
    const reviewed=new Map(), visibleResults=new Map();
    const reviewKey='interaction.reviewed-session-results.v1';
    const sessionId=id=>typeof id==='string'&&/^[a-f0-9]{24}$/.test(id);
    const resultId=id=>typeof id==='string'&&/^[a-f0-9]{64}$/.test(id);
    function loadReviewed(){
      reviewed.clear();
      if(!binding)return;
      try{
        const raw=window.localStorage?.getItem(reviewKey);
        if(!raw||raw.length>16384)return;
        const value=JSON.parse(raw);
        if(value.binding!==binding||!Array.isArray(value.results)||value.results.length>128)return;
        for(const pair of value.results)
          if(Array.isArray(pair)&&sessionId(pair[0])&&resultId(pair[1]))reviewed.set(pair[0],pair[1]);
      }catch{}
    }
    function reviewVisibleResult(){
      if(view.hidden||technical||!allowed||document.hidden||!expanded)return;
      const current=inventory.get(expanded.id), revision=current?.result_revision;
      if(!sessionId(current?.id)||!resultId(revision)||reviewed.get(current.id)===revision)return;
      if(![...visibleResults].some(([box,result])=>box.parentNode===entries&&result===revision))return;
      reviewed.delete(current.id);
      reviewed.set(current.id,revision);
      if(reviewed.size>128)reviewed.delete(reviewed.keys().next().value);
      try{window.localStorage?.setItem(reviewKey,JSON.stringify({binding,results:[...reviewed]}));}catch{}
      const row=rows.get(current.id);
      if(row)row.state.textContent=annotate(row.data);
    }
    const resultObserver=window.IntersectionObserver?new window.IntersectionObserver(changes=>{
      for(const entry of changes){
        if(entry.target.parentNode===entries&&entry.isIntersecting&&entry.intersectionRatio>0)
          visibleResults.set(entry.target,entry.target.dataset.resultRevision);
        else visibleResults.delete(entry.target);
      }
      reviewVisibleResult();
    },{root:entries,threshold:[0,0.01]}):undefined;
    document.addEventListener?.('visibilitychange',reviewVisibleResult);
    const statusFailureText='Session status is unavailable. Your input destination is unchanged.';
    function clearStatusFailure(){clearTimeout(statusFailureTimer);statusFailureTimer=undefined;statusFailureAt=undefined;}
    function observeStatusFailure(){
      statusFailureAt ??= Date.now();
      const owned=epoch;
      const show=()=>{
        statusFailureTimer=undefined;
        if(owned!==epoch || statusFailureAt===undefined || document.hidden===true)return;
        if(!status.textContent || status.textContent===statusFailureText){status.textContent=statusFailureText;retryStatus.hidden=false;}
      };
      if(Date.now()-statusFailureAt>=8000){clearTimeout(statusFailureTimer);show();}
      else if(statusFailureTimer===undefined)statusFailureTimer=setTimeout(show,8000-(Date.now()-statusFailureAt));
    }
    const followKey='interaction.followed-session.v1';
    function saved(){
      if(hosted)return;
      try{const raw=window.localStorage?.getItem(followKey);if(!raw||raw.length>1024)return;const value=JSON.parse(raw),opaque=id=>id===null||typeof id==='string'&&/^[a-f0-9]{24}$/.test(id);if(value?.version===1&&value.binding===binding&&opaque(value.id)&&(!Object.hasOwn(value,'view')||opaque(value.view))&&(!Object.hasOwn(value,'all')||typeof value.all==='boolean'))return value;}catch{}
    }
    function remember(){
      if(hosted)return;
      const id=pin?.id||null,view=expanded?.id||null;if(!binding||[id,view].some(v=>v!==null&&!/^[a-f0-9]{24}$/.test(v)))return;
      try{window.localStorage?.setItem(followKey,JSON.stringify({version:1,binding,id,view,all:showAll}));}catch{}
    }
    const localSubmissions=new Map(),listenButtons=new Map();
    const canListen=()=>!!(allowed&&listen.allowed?.());
    function syncListen(){
      for(const [button,{source,label}] of listenButtons){
        button.hidden=!canListen();
        // A stream reply is resolved to its history event only when pressed.
        window.ReplyListen?.apply(button,(source&&listen.state?.(source))||'listen',text=>`${text} ${source?.label||label}`);
      }
    }
    let streamTopic,streamFrom,streamTo,streamPaging=false,streamOwed;
    let activeHistory,retryDirection,historyBusy=false,refreshAfterRead=false,historyEpoch=0,observedAt=0,lastHistoryAttempt=0;
    function selected(){return expanded||pin;}
    const canOpen=row=>!!(row&&(row.is_entry||row.destination||row.view_available===true));
    function capture(){const value=selected();if(value&&!value.is_entry&&!value.destination)throw Error('Your saved session is unavailable. Select a destination before sending.');return value?copy({selected:true,...(!value.is_entry?{reference:value.destination}:{})}):undefined;}
    function changed(){remember();renderSelection();onTarget();}
    function renderSelection(){
      const current=selected();target.textContent=current&&!current.is_entry
        ?(current.readOnly?`Viewing ${current.title}`:`To ${current.title}`):'To the conversation';target.title=target.textContent;
      back.hidden=hosted||!expanded;
      const backLabel=expanded?.is_entry?'Show all session updates':'Back to the conversation';
      back.title=backLabel;back.setAttribute('aria-label',backLabel);
      unpin.hidden=!pin;unpin.setAttribute('aria-pressed',String(!!pin));
      unpin.title=pin?`Unpin ${pin.title}`:'Send to the conversation';
      unpin.setAttribute('aria-label',expanded?'Clear pinned input destination':'Send to the conversation');
      for(const [id,row] of rows){row.pin.setAttribute('aria-pressed',String(pin?.id===id));row.name.setAttribute('aria-current',String(expanded?.id===id));}
    }
    function sourceRow(source){
      if(hosted||!allowed||!complete||!source)return;
      const entry=['integrator_answer','integrator_progress','integrator_live'].includes(source.kind)||source.kind==='native_question'&&source.audio_track==='conversation';
      const target=source.target;
      if(!entry&&(!['worker_progress','worker_result','native_question'].includes(source.kind)||!Number.isSafeInteger(target?.chat_id)||!Number.isSafeInteger(target?.thread_id)))return;
      const matches=[...inventory.values()].filter(row=>entry?row.is_entry===true:row.audio_key===`${target.chat_id}:${target.thread_id}`);
      if(matches.length!==1)return;
      const row=matches[0];if(row.is_entry||row.destination?.source&&row.destination?.revision)return row;
    }
    function pinState(source){const row=sourceRow(source);return {available:!!row,pinned:!!row&&pin?.id===row.id};}
    function setPin(row){
      if(!allowed||!row||!row.is_entry&&!row.destination)return false;
      if(row.is_entry)pin=undefined;
      else pin=pin?.id===row.id?undefined:{id:row.id,title:row.title,destination:copy(row.destination)};
      changed();showRail(false);toggle.focus?.();return true;
    }
    function pinSource(source){return setPin(sourceRow(source));}
    function leave(){historyEpoch++;historyBusy=false;view.hidden=true;timeline.hidden=false;clearHistory();renderSelection();}
    function clearHistory(){historyEpoch++;historyBusy=false;refreshAfterRead=false;activeHistory=undefined;streamTopic=streamFrom=streamTo=streamOwed=undefined;streamPaging=false;localSubmissions.clear();listenButtons.clear();resultObserver?.disconnect();visibleResults.clear();entries.replaceChildren();historyScrollTop=0;touchStart=undefined;followLatest=true;historyStatus.textContent='';retryHistory.hidden=true;historyFailed=false;tell();}
    function open(row,{restore=false}={}){
      if(row.is_entry){expanded={id:row.id,title:row.title,is_entry:true};leave();showRail(false);changed();if(!restore)focusComposer();return;}
      if(!canOpen(row)){status.textContent='This session is unavailable for direct input. Its status remains visible.';return;}
      expanded={id:row.id,title:row.title,destination:copy(row.destination),audio_key:row.audio_key,readOnly:!row.destination};
      technical=false;syncView();clearHistory();view.hidden=false;timeline.hidden=true;heading.textContent=row.title;readOnlyNote.hidden=!expanded.readOnly;
      showRail(false);changed();if(!restore){if(expanded.readOnly)entries.focus?.();else focusComposer();}show(true);
    }
    function annotate(row){
      const states=[];
      if(row.human_action_pending)states.push(say('◆ Needs you','◆ Te necesita'));
      if(row.results_review===true || row.results_review==='pending')states.push(say('▣ Results to review','▣ Resultados para revisar'));
      else if(row.result_available===true&&(!row.result_revision||reviewed.get(row.id)!==row.result_revision))states.push(say('▣ Result available','▣ Resultado disponible'));
      if(row.goal_state==='blocked')states.push(say('⏸ Goal blocked','⏸ Objetivo bloqueado'));
      else if(row.goal_state==='active')states.push(say('◎ Goal active','◎ Objetivo activo'));
      else if(row.goal_state==='paused')states.push(say('⏸ Goal paused','⏸ Objetivo pausado'));
      if(row.tools_running)states.push(say('⚒ Tools running','⚒ Usando herramientas'));
      if(row.sleeping===true){
        if(row.waiting_count>0||row.execution==='queued')states.push(say('◌ Asleep · work waiting to open','◌ Dormido · trabajo esperando para abrir'));
        else states.push(say('◌ Asleep','◌ Dormido'));
      }else{
        if(row.execution==='working' || row.execution==='running')states.push(say('⚙ Working','⚙ Trabajando'));
        else if(row.stopped===true)states.push(say('⏸ Stopped','⏸ Detenido'));
        else if(row.execution==='queued')states.push(say('○ Waiting to start','○ Esperando para empezar'));
        else if(row.execution==='idle')states.push(say('○ Idle','○ Sin actividad'));
      }
      if(row.error)states.push(say('! Needs attention','! Necesita atención'));
      if(!row.fresh&&row.sleeping!==true)states.push(say('◌ Status not current','◌ Estado sin actualizar'));
      if(!states.length)states.push(say('? Status unknown','? Estado desconocido'));
      return states.join(' · ');
    }
    function syncAudio(){
      let filtered=!!audio({}).filtered;
      for(const [id,row] of rows){
        const value=audio(row.data);filtered ||= !!value.filtered;
        row.mute.setAttribute('aria-pressed',String(!!value.muted));row.solo.setAttribute('aria-pressed',String(!!value.solo));
        row.mute.title=`${value.muted?'Unmute':'Mute'} ${row.data.title}`;row.mute.setAttribute('aria-label',row.mute.title);
        row.solo.title=`${value.solo?'Remove solo from':'Solo'} ${row.data.title}`;row.solo.setAttribute('aria-label',row.solo.title);
        row.mute.innerHTML=muteIcon(!!value.muted);
      }
      reset.hidden=!filtered;
    }
    function render(){
      // Visibility is separate from intent: an expired row must not silently
      // erase a selected pin or change the target of an existing recording.
      const recent=[...inventory.values()].filter(row=>row.is_entry||showAll||active(row)||Number.isFinite(row.last_activity_at)&&row.last_activity_at>=observedAt-86400)
        .sort((a,b)=>Number(b.is_entry===true)-Number(a.is_entry===true)||Number(active(b))-Number(active(a))||(b.last_activity_at||0)-(a.last_activity_at||0)||a.id.localeCompare(b.id));
      const visible=new Set(recent.map(row=>row.id));
      for(const [id,row] of rows)if(!visible.has(id)){row.box.remove();rows.delete(id);}
      for(const data of recent){
        let row=rows.get(data.id);
        if(!row){
          row={data,box:el('article',undefined,'session-row')};
          row.name=button('',data.title,()=>open(row.data));row.name.className='session-name';
          row.state=el('p','','session-row-state');
          row.work=el('p','','session-row-background');
          row.reply=button('▱','Reply to the latest message',()=>{const ref=row.data.latest_reply;if(ref){showRail(false);onReply(copy(ref),row.data.title);}});
          row.pin=button('⌖','Pin as the input destination',()=>setPin(row.data));
          row.pin.innerHTML=pinIcon;row.reply.innerHTML=replyIcon;
          row.mute=button('','Mute this session',()=>onAudio('mute',row.data));
          row.solo=button('S','Solo this session',()=>onAudio('solo',row.data));
          const actions=el('div',undefined,'session-row-actions');actions.append(row.reply,row.pin,row.mute,row.solo);
          row.box.append(row.name,row.state,actions,row.work);rows.set(data.id,row);
        }
        row.data=data;row.name.textContent=data.title;row.name.title=data.title;row.state.textContent=annotate(data);
        row.work.textContent=backgroundLine(data.background,observedAt);row.work.hidden=!row.work.textContent;
        row.box.dataset.attention=String(!!data.human_action_pending||!!data.error||data.goal_state==='blocked');
        row.box.dataset.fresh=String(!!data.fresh);row.reply.disabled=!data.latest_reply;row.pin.disabled=!data.is_entry&&!data.destination;
        list.append(row.box); // Existing nodes retain focus while activity reorders.
      }
      renderSelection();syncAudio();
    }
    function resetBinding(next){
      clearStatusFailure();epoch++;loading=false;binding=next;resetStream();entryTold=undefined;entryItems=[];listFailed=historyFailed=false;loadReviewed();restoreChecked=false;
      // A saved selection holds the input until the sessions are read, or until
      // the person picks another destination. It is read only here: after that
      // the choices of this view count, whatever the storage says.
      const previous=saved(),held=id=>id?{id,title:'Saved session'}:undefined;pin=held(previous?.id);expanded=held(previous?.view);
      scopeSaved=typeof previous?.all==='boolean';showAll=previous?.all===true;syncScope();inventory.clear();rows.clear();list.replaceChildren();leave();
      allowed=false;complete=false;shell.hidden=false;toolbar.hidden=hosted||!selected();status.textContent='';retryStatus.hidden=true;onReady(false);onTarget();
    }
    let refreshFlight;
    // How this view's own reads are, for the page to read again by itself
    // (InteractionLive.rereader); onRead says that one ended.
    let listFailed=false,historyFailed=false,entryItems=[];
    const lost=error=>window.InteractionLive?.lost(error)??false,waits=at=>window.InteractionLive?.waits(at)??false;
    let telling=false;
    // Also what the person looks at decides which reads matter: said once the
    // change is whole, whether or not anything is read for it.
    function tell(){
      if(telling)return;telling=true;
      Promise.resolve().then(()=>{telling=false;onRead();});
    }
    const follow=()=>stream.follow().then(()=>{fillSeen();if(streamOwed&&!streamPaging)void readEarlier(streamOwed);tell();});
    const unanswered=item=>item.role==='user'&&(item.receipt==='working'||item.receipt==='received')
      &&item.phase!=='taken'&&item.phase!=='carried'&&waits(item.timestamp);
    function standing(){
      const topic=allowed&&expanded&&!expanded.is_entry&&!technical?expanded:undefined,streamed=!!topic&&streamTopic===topic.id;
      return {reading:loading||historyBusy||!!stream?.reading,
        failed:listFailed||lost(stream?.failure)||[entryId(),streamed?topic.id:undefined].some(owes)||!!topic&&!streamed&&historyFailed,
        waiting:allowed&&(entryItems.some(unanswered)||!!topic&&([...localSubmissions.values()].some(item=>waits(item.at))
          ||(streamed?stream.thread(topic.id).some(unanswered)
            :[...entries.children].some(box=>box.dataset.pending&&box.dataset.role==='user'&&waits(box.dataset.timestamp)))))};
    }
    function refresh(nextBinding){
      if(binding!==nextBinding)resetBinding(nextBinding);
      if(loading)return refreshFlight;
      if(!binding)return;
      refreshFlight=refreshCurrent();
      return refreshFlight;
    }
    async function refreshCurrent(){
      loading=true;const owned=epoch;
      try{
        const value=await api('interaction/sessions');if(owned!==epoch)return;
        if(value.schema!=='daimon.session-workspace/v1'||!Array.isArray(value.sessions))throw Error('Session workspace unavailable');
        clearStatusFailure();listFailed=false;observedAt=Number.isFinite(value.observed_at)&&value.observed_at>0?value.observed_at:Date.now()/1000;
        inventory=new Map(value.sessions.map(row=>[row.id,row.is_entry?{...row,title:typeof daimonName==='string'&&daimonName.trim()?daimonName.trim():'Daimon'}:row]));complete=value.truncated!==true;allowed=true;shell.hidden=false;toolbar.hidden=hosted;status.textContent='';retryStatus.hidden=true;if(docked&&!railFolded&&rail.hidden)setRail(true);
        // Never silently redirect a selected target after grant/binding loss.
        if(restoreChecked)for(const selection of [pin,expanded].filter(value=>value&&!value.is_entry)){
          const row=inventory.get(selection.id);
          if(selection.readOnly){
            if(row?.view_available!==true)status.textContent='The selected session is unavailable.';
            continue;
          }
          if(!row?.destination || row.destination.source!==selection.destination?.source || row.destination.revision!==selection.destination?.revision)
            status.textContent='Your selected session changed. Select it again before sending; the current destination has not been replaced.';
        }
        if(!restoreChecked){
          restoreChecked=true;if(!scopeSaved)showAll=value.default_filter==='all';syncScope();
          if(pin){const row=inventory.get(pin.id);pin=row?.destination&&!row.is_entry?{id:row.id,title:row.title,destination:copy(row.destination)}:{id:pin.id,title:'Unavailable saved session'};}
          const viewId=expanded?.id,viewRow=inventory.get(viewId);
          if(canOpen(viewRow))open(viewRow,{restore:true});
          else if(viewId)expanded={id:viewId,title:'Unavailable saved session'};
          if((pin&&!pin.destination)||(expanded&&!expanded.is_entry&&!expanded.destination&&!expanded.readOnly))status.textContent='Your saved session is unavailable. Select a destination before sending.';
          renderSelection();onTarget();
        }
        reviewVisibleResult();render();onReady(true);
        syncStream();tellEntry(new Set());
        if(expanded&&!expanded.is_entry&&!streamTopic&&(activeHistory||!retryHistory.hidden&&Date.now()-lastHistoryAttempt>=5000))
          void history(activeHistory?'after':undefined);
        return true;
      }catch(error){
        if(owned!==epoch)return;
        if(error.status===403||error.status===401){
          revoke(error);
        }else {observeStatusFailure();listFailed=lost(error);}
      }finally{if(owned===epoch){loading=false;tell();}}
    }
    async function selectHostedTopic(room,nextBinding,maySelect=()=>true){
      if(!hosted||!nextBinding||!maySelect())return null;
      if(room===null){
        pin=expanded=undefined;
        leave();changed();
        return {room:null};
      }
      if(typeof room!=='string'||!/^[a-f0-9]{64}$/.test(room)||!await refresh(nextBinding)||
        !maySelect()||nextBinding!==binding||!allowed||!complete)return null;
      const matches=[...inventory.values()].filter(row=>row.topic_ref===room&&!row.is_entry&&canOpen(row));
      if(matches.length!==1)return null;
      pin=undefined;
      const row=matches[0];
      open(row,{restore:true});
      return {room};
    }
    async function hostedRoom(room,nextBinding,current){
      if(!hosted||!resultId(room)||!nextBinding||!current()||!await refresh(nextBinding)||
        !current()||nextBinding!==binding||!allowed||!complete)return null;
      const matches=[...inventory.values()].filter(row=>row.topic_ref===room);
      return matches.length===1?matches[0]:null;
    }
    async function readHostedResult(room,nextBinding,current){
      const row=await hostedRoom(room,nextBinding,current);
      if(!row||row.is_entry||row.result_available!==true)return null;
      const revision=row.result_revision;
      const portable=['claude','antigravity','goose','muse'].includes(row.runtime?.harness);
      if(!sessionId(row.id)||!portable&&!resultId(revision))return null;
      const path=`interaction/sessions/${row.id}`,owned=epoch;
      const authorized=()=>current()&&owned===epoch&&allowed&&nextBinding===binding&&
        inventory.get(row.id)?.result_available===true&&inventory.get(row.id)?.result_revision===revision;
      const page=await api(path);
      if(!authorized()||page.schema!=='daimon.session-view/v1'||page.session!==row.id||!resultId(page.revision)||
        !Array.isArray(page.items)||page.items.length>80)return null;
      const item=[...page.items].reverse().find(entry=>entry.kind==='message'&&entry.role==='assistant'&&
        (portable||entry.result_revision===revision));
      if(!item||typeof item.text!=='string'||!Number.isSafeInteger(item.position))return null;
      return {title:row.title,item,async part(offset){
        if(!authorized())return null;
        const value=await api(path+'?'+new URLSearchParams({revision:page.revision,event:item.position,text_offset:offset}));
        const next=value.items?.[0];
        return authorized()&&value.revision===page.revision&&value.session===row.id&&
          next?.id===item.id&&next.offset===offset?next:null;
      }};
    }
    // A 403 can be of this panel only: it closes, also for the list being read.
    function revoke(error){
      if(error.status===401&&denied(error))return;
      epoch++;loading=false;clearStatusFailure();retryStatus.hidden=true;allowed=false;complete=false;resetStream();entryTold=undefined;entryItems=[];listFailed=historyFailed=false;onEntry([]);inventory.clear();rows.clear();list.replaceChildren();clearHistory();view.hidden=true;timeline.hidden=false;
      shell.hidden=false;rail.hidden=true;toolbar.hidden=hosted||!selected();
      status.textContent=selected()?'Session workspace access is unavailable. Return the input to the conversation, or restore access.':'';
      onReady(false);
    }
    function matchesDestination(reference){
      const destination=expanded?.destination;
      return allowed&&destination&&reference&&destination.source===reference.source&&destination.revision===reference.revision;
    }
    function observeSubmission(reference){
      if(!matchesDestination(reference))return;
      if(streamTopic===expanded.id){void follow();return;}
      if(historyBusy){refreshAfterRead=true;return;}
      void history(activeHistory?'after':undefined);
    }
    function previewSubmission(reference,id,text){
      const streamed=streamTopic===expanded?.id;
      if(!matchesDestination(reference)||!streamed&&!activeHistory?.linksInputIds||technical||!text.trim())return;
      if(localSubmissions.size>=8)return;
      const item={id:'original:'+id,input_id:id,kind:'message',role:'user',text,pending:true,local:true,at:Date.now()};
      localSubmissions.set(id,item);
      if(streamed)renderStream();else appendItem(item);
      followLatest=true;entries.scrollTop=entries.scrollHeight;
    }
    function settlePreview(id,state){
      const item=localSubmissions.get(id);
      if(!item)return;
      const box=[...entries.children].find(child=>child.dataset.event===item.id);
      if(state==='discarded'){localSubmissions.delete(id);box?.remove();return;}
      item.status=state;
      if(box)box.children[2].textContent=state;
    }
    // Journal times differ in precision and zone spelling; compare instants.
    const instant=value=>{const time=typeof value==='string'?Date.parse(value):NaN;return Number.isFinite(time)?time:undefined;};
    const roleOrder=role=>role==='user'?0:1;
    function chronological(item){
      const time=instant(item.timestamp),order=roleOrder(item.role);
      // Before the first pending entry, or the first entry that is later. A
      // human original sorts before an answer recorded at the same time.
      return [...entries.children].find(value=>{
        if(value.dataset.pending)return true;
        const other=instant(value.dataset.timestamp);
        return time!==undefined&&other!==undefined&&(other>time||other===time&&order<roleOrder(value.dataset.role));
      })||null;
    }
    function appendItem(item,prepend=false,consoleReply=false,unconfirmed=false){
      const found=[...entries.children].find(box=>box.dataset.event===item.id);
      if(found){updateBox(found,item);return;}
      const box=messageBox(item,{consoleReply,unconfirmed});
      if(prepend)entries.insertBefore(box,entries.children[0]||null);
      else if(item.pending)entries.append(box);
      else entries.insertBefore(box,chronological(item));
    }
    function updateBox(found,item){
      const delivery=portableDeliveryText(item.portable_phase,item.native_tool_declined,item.subscription_limit);
      const reply=[...found.children].find(child=>child.dataset.handoffReply);
      if(reply&&!item.stream)reply.hidden=!item.reply;
      const status=[...found.children].find(child=>child.className==='reply-status');
      if(delivery&&status&&status.textContent!==delivery)status.textContent=delivery;
      if(item.stream){
        if(item.receipt)found.dataset.receipt=item.receipt;else delete found.dataset.receipt;
        if(item.pending)found.dataset.pending="true";else delete found.dataset.pending;
        if(item.unconfirmed)found.dataset.unconfirmed="true";else delete found.dataset.unconfirmed;
        if(!delivery&&status&&!item.local)status.remove();
        else if(delivery&&!status)found.insertBefore(el('p',delivery,'reply-status'),found.children[2]||null);
      }
    }
    // A stream item is matched to the selected history only when an action
    // needs its exact event (Listen, Continue reading, a request reply).
    const comparable=text=>String(text||'').replace(/\s+/g,' ').trim().slice(0,160);
    async function resolveStreamItem(item){
      const owned=historyEpoch,selection=expanded,want=comparable(item.text);
      let query=new URLSearchParams({technical:'false'});
      for(let n=0;n<6&&selection;n++){
        const page=await api(`interaction/sessions/${selection.id}?${query}`);
        if(owned!==historyEpoch)return;
        if(page.schema!=='daimon.session-view/v1'||!Array.isArray(page.items))throw Error('Conversation unavailable');
        const found=[...page.items].reverse().find(value=>value.kind==='message'&&value.role===item.role&&!value.pending&&
          (item.input_id&&value.input_id===item.input_id||comparable(value.text)===want));
        if(found)return {...found,revision:page.revision};
        if(!page.has_earlier)return;
        query=new URLSearchParams({technical:'false',revision:page.revision,before:String(page.before)});
        if(page.before_scan)query.set('scan','true');
      }
    }
    async function resultRevisionOf(itemId){
      if(!globalThis.crypto?.subtle||!globalThis.TextEncoder)return;
      const digest=await globalThis.crypto.subtle.digest('SHA-256',new TextEncoder().encode(itemId));
      return [...new Uint8Array(digest)].map(byte=>byte.toString(16).padStart(2,'0')).join('');
    }
    function messageBox(item,{consoleReply=false,unconfirmed=false}={}){
      const delivery=portableDeliveryText(item.portable_phase,item.native_tool_declined,item.subscription_limit);
      const ordinary=!technical&&item.kind==='message';
      const messageStyle=ordinary?'session-message reply'+(item.role==='user'?' human-message':''):'session-message';
      const box=el('article',undefined,messageStyle);box.dataset.event=item.id;
      if(!item.stream){box.dataset.position=String(item.position);box.dataset.end=String(item.next_position);}
      if(ordinary&&item.role==='assistant'&&!item.pending)box.dataset.sessionAnswer="true";
      if(item.pending)box.dataset.pending="true";
      if(item.handoff_acknowledgement)box.dataset.handoffAcknowledgement="true";
      if(consoleReply)box.dataset.consoleReply="true";
      if(unconfirmed||item.stream&&item.unconfirmed)box.dataset.unconfirmed="true";
      if(item.role)box.dataset.role=item.role;
      if(item.timestamp)box.dataset.timestamp=item.timestamp;
      if(item.input_id)box.dataset.inputId=item.input_id;
      if(item.stream&&item.receipt)box.dataset.receipt=item.receipt;
      const label=item.kind==='message'?(item.role==='user'?'Input':expanded?.title||'Daimon'):item.kind==='tool_call'?`>_ ${item.name||'Tool'}`:item.kind==='tool_output'?'Tool output':'Reasoning summary';
      const caption=el(ordinary?'h3':'h4',label);
      const text=el(item.kind==='message'?'div':'pre',item.text,ordinary?'reply-text':'session-message-text');
      let sourceText=item.text;
      const renderText=()=>{
        box.dataset.characters=String(sourceText.length);
        if(item.kind==='message'&&window.ConversationMarkdown)window.ConversationMarkdown.render(text,sourceText);
        else text.textContent=sourceText;
      };
      renderText();
      text.hidden=!sourceText&&!!item.files;
      box.append(caption,text);
      if(item.files)files(box,item);
      // A read that this message begins is of this view: it neither changes nor
      // closes the one that is there when it ends.
      const began=historyEpoch,current=()=>began===historyEpoch&&box.parentNode===entries;
      const cut=item.cut?window.IntegratorStream.cutControl(item,{api,make:el,current,denied:revoke,show:whole=>{sourceText=whole;renderText();}}):undefined;
      if(item.handoff_acknowledgement&&item.reply&&resultId(item.reply.revision)){
        const reply=button('Reply','Reply to the request question',()=>onReply(copy(item.reply),label));
        reply.dataset.handoffReply="true";box.append(reply);
      }else if(item.stream&&item.latest_acknowledgement){
        // Its reply reference is read from the selected history when pressed.
        const owned=historyEpoch;
        const reply=button('Reply','Reply to the request question',async()=>{
          if(owned!==historyEpoch||!expanded)return;
          try{
            const page=await api(`interaction/sessions/${expanded.id}?technical=false`);
            if(owned!==historyEpoch)return;
            const ack=(Array.isArray(page.handoff_acknowledgements)?page.handoff_acknowledgements:[])
              .find(value=>typeof value?.id==='string'&&value.id.endsWith(':'+item.publication)&&resultId(value.reply?.revision));
            if(ack)onReply(copy(ack.reply),label);else historyStatus.textContent='This request question no longer takes a reply.';
          }catch(error){if(current()){if(error.status===401||error.status===403)revoke(error);else historyStatus.textContent='This request question could not be read. Select the session again.';}}
        });
        reply.dataset.handoffReply="true";box.append(reply);
      }
      if(item.local||delivery)box.append(el('p',delivery||item.status||'Sending…','reply-status'));
      // Every retained daimon reply in this topic can be heard in full, including
      // long paginated replies and ones whose request arrived from Telegram. The
      // exact native event is spoken from the server's canonical text, never the
      // visible preview. Pending, local and acknowledgement rows have no event.
      const actions=el('div',undefined,'reply-actions');
      const historyEvent=Number.isSafeInteger(item.position)&&typeof item.id==='string'&&/^[a-f0-9]{32}$/.test(item.id)&&activeHistory;
      if(ordinary&&item.role==='assistant'&&!item.pending&&!item.local&&!item.handoff_acknowledgement
          &&(historyEvent||item.stream&&(item.turn_reply||item.spoken))&&expanded&&!expanded.is_entry&&window.ReplyListen){
        const owned=historyEpoch,title=expanded.title||label;
        const owner={box,label:title,source:item.stream?undefined:{id:`session-message:${expanded.id}:${item.position}:${item.id}`,
          revision:activeHistory.revision,kind:'session_message',label:title}};
        const listenButton=window.ReplyListen.create({className:'session-message-listen',label:text=>`${text} ${title}`,
          onClick:async()=>{
            if(owned!==historyEpoch||!canListen()||!listenButtons.has(listenButton))return;
            if(!owner.source&&item.spoken){
              // The new core's own event has this reply: its digest says which text is heard.
              let revision;
              try{revision=await resultRevisionOf(cut?await cut.read():item.text);}catch(error){if(current()&&(error.status===401||error.status===403)){revoke(error);return;}}
              if(!current()||!canListen())return;
              if(!resultId(revision)){historyStatus.textContent='This reply cannot be heard here yet. Try again.';return;}
              owner.source={id:item.id,revision,kind:'session_message',label:title};
            }else if(!owner.source){
              let found;
              try{found=await resolveStreamItem(item);}catch(error){if(current()&&(error.status===401||error.status===403)){revoke(error);return;}}
              if(!current())return;
              if(!Number.isSafeInteger(found?.position)||!/^[a-f0-9]{32}$/.test(found?.id||'')){
                historyStatus.textContent='This reply cannot be heard here yet. Select the session again.';return;}
              owner.source={id:`session-message:${expanded.id}:${found.position}:${found.id}`,revision:found.revision,kind:'session_message',label:title};
            }
            return listen.start?.(owner.source);
          }});
        listenButton.hidden=!canListen();
        window.ReplyListen.apply(listenButton,(owner.source&&listen.state?.(owner.source))||'listen',text=>`${text} ${title}`);
        listenButtons.set(listenButton,owner);
        actions.append(listenButton);
      }
      // Copied whole: a message read in parts, once all of it is here.
      const copied=ordinary&&item.text&&copyButton?.(async()=>{
        const text=cut?await cut.read():sourceText;
        if(!current())throw Error('This conversation changed. Copy the message again.');
        return text;
      });
      if(copied){copied.hidden=!!item.more;actions.append(copied);}
      if(actions.children.length)box.append(actions);
      if(item.timestamp&&!item.timestamp_estimated){
        const time=el('time');time.dateTime=item.timestamp;
        const stamp=new Date(item.timestamp);
        time.textContent=ordinary&&Number.isFinite(stamp.valueOf())
          ?stamp.toLocaleString(undefined,{weekday:'short',hour:'numeric',minute:'2-digit'})
          :item.timestamp;
        box.append(time);
      }
      let offset=item.next,part=item.stream?undefined:{position:item.position,id:item.id};
      if(cut)box.append(cut.note,cut.more);
      if(item.more){
        const more=button('Continue reading','Read the next part of this message',async()=>{
          const owned=historyEpoch,selection=expanded;if(!selection||more.disabled)return;
          more.disabled=true;
          try{
            if(!part){
              // A stream event keeps its first 4000 characters; the selected
              // history holds the whole message and its later parts.
              const found=await resolveStreamItem(item);
              if(owned!==historyEpoch)return;
              if(!found||!Number.isSafeInteger(found.position))throw Error('Message unavailable');
              part={position:found.position,id:found.id,revision:found.revision};
              if(found.text.length>=sourceText.length||!found.more){sourceText=found.text;renderText();offset=found.next;more.hidden=!found.more;if(copied)copied.hidden=!more.hidden;return;}
              offset=found.next;sourceText=found.text;
            }
            const revision=part.revision||activeHistory?.revision;if(!revision)return;
            const result=await api(`interaction/sessions/${selection.id}?${new URLSearchParams({technical:String(technical),revision,event:part.position,text_offset:offset})}`);
            if(owned!==historyEpoch)return;
            const next=result.items?.[0];if(!next||next.id!==part.id||next.offset!==offset)throw Error('Message changed');
            sourceText+=next.text;renderText();offset=next.next;more.hidden=!next.more;if(copied)copied.hidden=!more.hidden;if(!item.stream)trimHistory(false,box);
          }catch(error){if(current()){if(error.status===401||error.status===403)revoke(error);else historyStatus.textContent='This message could not be read. Select the session again.';}}
          finally{if(owned===historyEpoch)more.disabled=false;}
        });box.append(more);
      }
      if(ordinary&&resultId(item.result_revision)){
        box.dataset.resultRevision=item.result_revision;
        resultObserver?.observe(box);
      }else if(ordinary&&item.result_item){
        const owned=historyEpoch;
        void resultRevisionOf(item.result_item).then(revision=>{
          if(owned!==historyEpoch||!resultId(revision)||box.parentNode!==entries)return;
          box.dataset.resultRevision=revision;resultObserver?.observe(box);
        }).catch(()=>{});
      }
      return box;
    }
    // The selected topic is a filter over the integrating conversation's
    // stream: selecting it renders at once what is in memory, and reads of its
    // own events what is missing of the messages drawn.
    const STREAM_WINDOW=60,STREAM_STEP=40,STREAM_MAX=240,STREAM_READS=8;
    function syncStream(){
      if(!stream)return;
      if(stream.retryable)resetStream();
      if(stream.state==='idle'){
        const own=fills;
        void stream.initial().then(ready=>{
          if(own!==fills)return;
          if(ready)fillSeen();
          else if(expanded&&!expanded.is_entry&&!view.hidden&&!technical&&!activeHistory&&!historyBusy){streamTopic=undefined;void history();}
          tell();
        });
      }else if(stream.state==='ready')void follow();
    }
    const entryId=()=>[...inventory.values()].find(row=>row.is_entry)?.id;
    // Reads back one topic until what is seen of it is there: once, and bounded
    // unless nothing of it can be shown yet. A read that failed leaves it to be
    // asked again. More than that is read as the person scrolls (streamPage).
    // They belong to one reading of the stream: what ends after a reset neither
    // holds nor repaints what is read since.
    const noFills=()=>({done:new Set(),busy:new Set()});
    let fills=noFills();
    function resetStream(){stream?.reset();fills=noFills();}
    // Whether an earlier read that failed will be asked again without the person.
    const owes=id=>!!id&&lost(stream?.failureIn(id))&&(!fills.done.has(id)||streamOwed?.topic===id);
    // A provider that cannot read one topic: its history is read instead, as
    // without the stream.
    const unfiltered=topic=>stream.failureIn(topic)?.status===501;
    async function fill(topic,seen,enough,shown=()=>true){
      const own=fills;
      if(own.done.has(topic)||own.busy.has(topic)||stream.state!=='ready'||unfiltered(topic))return;
      own.busy.add(topic);
      try{
        for(let n=0;stream.hasEarlier(topic)&&(n<STREAM_READS||!shown())&&!enough(n);n++)
          if(!await stream.more(topic)||own!==fills||!seen())return;
        own.done.add(topic);
      }finally{
        own.busy.delete(topic);
        if(own!==fills)tell();
        else if(streamTopic!==topic||!seen())tell();
        else if(unfiltered(topic)){clearHistory();void history();}
        else renderStream();
      }
    }
    function fillSeen(){
      if(stream?.state!=='ready')return;
      const entry=entryId();
      if(entry){
        // A page of the new core may hold only statuses, which this timeline does
        // not draw: its messages are further back. Where a whole page has what an
        // older engine answered and nothing of the new core, there are none.
        const core=()=>stream.events(entry).filter(event=>event.source.startsWith('core_'));
        const older=()=>!core().length&&stream.events(entry).some(event=>event.kind==='reply'&&event.source==='interaction_native_messages');
        void fill(entry,()=>entryId()===entry,n=>core().filter(event=>event.kind!=='status').length>=STREAM_MAX||n>0&&older());
      }
      const topic=streamTopic,seen=()=>!!topic&&!!expanded&&expanded.id===topic&&streamTopic===topic&&!view.hidden&&!technical;
      if(seen())void fill(topic,seen,()=>stream.thread(topic).length>=STREAM_WINDOW,()=>stream.thread(topic).length>0);
    }
    // The integrating conversation keeps its own timeline: it is told what the
    // new core wrote there, when the newest of it or how far back it goes changes.
    let entryTold;
    function tellEntry(changed){
      const id=entryId();
      // Without that conversation in the whole list, nothing of it stays.
      if(id?stream?.state!=='ready'||changed.size&&!changed.has(id):!complete)return;
      const items=id?stream.core(id,STREAM_MAX):[],told=JSON.stringify(items);
      if(told===entryTold)return;
      entryTold=told;entryItems=items;onEntry(items);
    }
    stream?.subscribe(tellEntry);
    let streamQueued=false;
    stream?.subscribe(changed=>{
      if(streamQueued||view.hidden||technical||!expanded||expanded.is_entry||activeHistory||historyBusy)return;
      if(changed.size&&!changed.has(expanded.id))return;
      streamQueued=true;
      Promise.resolve().then(()=>{streamQueued=false;if(!view.hidden&&expanded&&!expanded.is_entry&&!technical)renderStream(streamTopic!==expanded.id);});
    });
    function show(opening=false){
      if(!technical&&stream&&stream.state!=='unavailable'&&!unfiltered(expanded.id))renderStream(opening);
      else void history();
    }
    function streamItems(topic){
      const thread=stream.thread(topic);
      if(!localSubmissions.size)return thread;
      const known=new Set(thread.map(item=>item.input_id).filter(Boolean));
      for(const id of [...localSubmissions.keys()])if(known.has(id))localSubmissions.delete(id);
      return thread.concat([...localSubmissions.values()]);
    }
    function renderStream(opening=false){
      if(!expanded||expanded.is_entry||technical||!stream)return;
      if(stream.state!=='ready'){
        if(stream.state==='unavailable'){streamTopic=undefined;void history();}
        else {historyStatus.textContent='Reading…';if(stream.state==='idle')syncStream();}
        return;
      }
      const topic=expanded.id,first=streamTopic!==topic;
      if(first){streamTopic=topic;streamFrom=streamTo=undefined;opening=true;}
      const items=streamItems(topic);
      let end=streamTo===undefined?items.length:items.findIndex(item=>item.id===streamTo)+1;
      if(end<=0){end=items.length;streamTo=undefined;}
      let start=streamFrom===undefined?-1:items.findIndex(item=>item.id===streamFrom);
      // Fill the window when earlier events arrive for a short page.
      if(start<0||end-start<STREAM_WINDOW)start=Math.max(0,end-STREAM_WINDOW);
      const shown=items.slice(start,end);
      streamFrom=shown[0]?.id;
      // Anchor on the first message in view, so adding or trimming messages
      // above or below it leaves what the reader sees where it was.
      const viewportTop=entries.getBoundingClientRect?.().top;
      const anchor=viewportTop===undefined?undefined:[...entries.children].find(box=>box.getBoundingClientRect?.().bottom>viewportTop);
      const anchorTop=anchor?.getBoundingClientRect().top;
      const keep=new Set();
      const present=new Map([...entries.children].map(box=>[box.dataset.event,box]));
      shown.forEach((item,at)=>{
        let box=present.get(item.id);
        if(box)updateBox(box,item);else box=messageBox(item);
        keep.add(box);
        if(entries.children[at]!==box)entries.insertBefore(box,entries.children[at]||null);
      });
      for(const box of [...entries.children])if(!keep.has(box)){
        resultObserver?.unobserve(box);visibleResults.delete(box);
        for(const [button,owner] of listenButtons)if(owner.box===box)listenButtons.delete(button);
        box.remove();
      }
      historyStatus.textContent=shown.length?'':stream.hasEarlier(topic)?'Reading earlier messages…':'No messages yet.';
      retryHistory.hidden=true;
      if(opening)openAtLatest();
      else if(followLatest&&streamTo===undefined)entries.scrollTop=entries.scrollHeight;
      else if(anchor&&anchor.parentNode===entries)entries.scrollTop+=anchor.getBoundingClientRect().top-anchorTop;
      historyScrollTop=entries.scrollTop;
      onReady(true);if(first)fillSeen();tell();
    }
    // Earlier and later windows come from memory; only a topic whose earlier
    // events are not in this page yet reads earlier stream pages.
    async function streamPage(direction){
      if(streamPaging||!expanded||streamTopic!==expanded.id)return;
      const items=streamItems(streamTopic);
      const start=items.findIndex(item=>item.id===streamFrom);
      if(direction==='after'){
        if(streamTo===undefined)return;
        const end=items.findIndex(item=>item.id===streamTo)+1;
        const next=Math.min(items.length,end+STREAM_STEP);
        streamTo=next>=items.length?undefined:items[next-1].id;
        streamFrom=items[Math.max(0,start,next-STREAM_MAX)]?.id;
        renderStream();return;
      }
      if(start>0){
        const from=Math.max(0,start-STREAM_STEP),end=streamTo===undefined?items.length:items.findIndex(item=>item.id===streamTo)+1;
        streamFrom=items[from].id;
        if(end-from>STREAM_MAX)streamTo=items[from+STREAM_MAX-1].id;
        renderStream();return;
      }
      if(stream.hasEarlier(streamTopic))await readEarlier({topic:streamTopic,from:streamFrom});
    }
    // Reads the page before what is held of the open topic and moves the window
    // up to it. One that failed is owed: it is read again with the page's other
    // failed reads, and the window moves then if it still begins where it did.
    async function readEarlier({topic,from}){
      streamPaging=true;const owned=historyEpoch,before=streamItems(topic).length;let failed=false;
      // A status line above the messages would move them while the reader
      // scrolls; it is shown only while there is nothing to read yet.
      if(!entries.children.length)historyStatus.textContent='Reading earlier messages…';
      for(let n=0;n<STREAM_READS&&stream.hasEarlier(topic)&&streamItems(topic).length===before;n++)
        if(!await stream.more(topic)){failed=true;break;}
        else if(owned!==historyEpoch)break;
      tell();
      if(owned!==historyEpoch||streamTopic!==topic)return;
      streamPaging=false;
      streamOwed=failed&&lost(stream.failureIn(topic))?{topic,from}:undefined;
      if(unfiltered(topic)){clearHistory();void history();return;}
      const after=streamItems(topic),at=after.findIndex(item=>item.id===from);
      if(at>0&&streamFrom===from)streamFrom=after[Math.max(0,at-STREAM_STEP)].id;
      renderStream();
    }
    function openAtLatest(){
      followLatest=true;entries.scrollTop=entries.scrollHeight;
      if(entries.lastElementChild?.dataset.pending){
        // Replies are in time order; a console reply without a known time
        // has no place in it, so prefer the latest reply that has one.
        const answers=Array.from(entries.children).filter(box=>box.dataset.sessionAnswer);
        const answer=answers.findLast(box=>box.dataset.timestamp)||answers.at(-1);
        if(answer){
          const bottom=answer.getBoundingClientRect().bottom,viewport=entries.getBoundingClientRect();
          if(bottom<=viewport.top)entries.scrollTop+=bottom-viewport.bottom;
        }
      }
    }
    function trimHistory(backward,keep){
      const size=box=>Math.max(box.textContent.length,Number(box.dataset.characters)||0);
      const messages=[...entries.children].filter(box=>!box.dataset.pending&&!box.dataset.handoffAcknowledgement&&!box.dataset.consoleReply&&!box.dataset.unconfirmed);
      let characters=messages.reduce((sum,box)=>sum+size(box),0);
      while(messages.length>240 || characters>4*1024*1024){
        const box=backward?messages.pop():messages.shift();
        if(box===keep)break;
        characters-=size(box);
        if(backward){activeHistory.after=Number(box.dataset.position);activeHistory.moreAfter=true;}
        else {activeHistory.before=Number(box.dataset.end);activeHistory.hasEarlier=true;}
        resultObserver?.unobserve(box);visibleResults.delete(box);
        for(const [button,owner] of listenButtons)if(owner.box===box)listenButtons.delete(button);
        box.remove();
      }
    }
    async function history(direction,recovered=false){
      if(!allowed||!expanded||expanded.is_entry||historyBusy)return;
      historyBusy=true;lastHistoryAttempt=Date.now();retryHistory.hidden=true;const owned=historyEpoch,selection=expanded;
      const query=new URLSearchParams({technical:String(technical)});
      if(activeHistory){query.set('revision',activeHistory.revision);query.set(direction==='before'?'before':'after',activeHistory[direction==='before'?'before':'after']);
        if(activeHistory[direction==='before'?'beforeScan':'afterScan'])query.set('scan','true');}
      if(!activeHistory)historyStatus.textContent='Reading…';
      try{
        const result=await api(`interaction/sessions/${selection.id}?${query}`);if(owned!==historyEpoch)return;
        if(result.schema!=='daimon.session-view/v1'||!Array.isArray(result.items)||result.items.length>80)throw Error('Conversation unavailable');
        if(!activeHistory){activeHistory={linksInputIds:result.links_input_ids===true,revision:result.revision,before:result.before,after:result.after,beforeScan:result.before_scan,afterScan:result.after_scan,hasEarlier:result.has_earlier,moreAfter:result.more};}
        else if(direction==='before'){activeHistory.before=result.before;activeHistory.beforeScan=result.before_scan;activeHistory.hasEarlier=result.has_earlier;}else {activeHistory.after=result.after;activeHistory.afterScan=result.after_scan;activeHistory.moreAfter=result.more;}
        const previousHeight=entries.scrollHeight,previousTop=entries.scrollTop;
        if(direction==='before')for(const item of [...result.items].reverse())appendItem(item,true);
        else for(const item of result.items)appendItem(item);
        // Keep only a bounded DOM window. Removed messages remain in native
        // history and can be read again with its existing cursors.
        trimHistory(direction==='before');
        if(direction!=='before'&&!technical){
          const consoleReplies=Array.isArray(result.console_replies)?result.console_replies.slice(0,16)
            .filter(item=>item?.kind==='message'&&item.role==='assistant'&&typeof item.text==='string'):[];
          const consoleIds=new Set(consoleReplies.map(item=>item.id));
          for(const box of [...entries.children])if(box.dataset.consoleReply&&!consoleIds.has(box.dataset.event))box.remove();
          for(const item of consoleReplies)appendItem(item,false,true);
          // Originals whose ended turn left delivery unconfirmed are history,
          // not pending: they keep their capture time and delivery label.
          const unconfirmed=Array.isArray(result.unconfirmed_items)?result.unconfirmed_items.slice(0,8)
            .filter(item=>item?.kind==='message'&&item.role==='user'&&item.pending!==true&&typeof item.text==='string'):[];
          const unconfirmedIds=new Set(unconfirmed.map(item=>item.id));
          for(const box of [...entries.children])if(box.dataset.unconfirmed&&!unconfirmedIds.has(box.dataset.event))box.remove();
          for(const item of unconfirmed){localSubmissions.delete(item.input_id);appendItem(item,false,false,true);}
          if(Array.isArray(result.handoff_acknowledgements)){
            const messages=result.handoff_acknowledgements.slice(0,16)
              .filter(item=>item.kind==='message'&&item.role==='assistant'&&item.handoff_acknowledgement===true);
            const visible=new Set(messages.map(item=>item.id));
            for(const box of [...entries.children])if(box.dataset.handoffAcknowledgement&&!visible.has(box.dataset.event))box.remove();
            for(const item of messages)appendItem(item);
          }
          for(const item of result.items)if(item.role==='user')localSubmissions.delete(item.input_id);
          const pending=Array.isArray(result.pending_items)
            ?result.pending_items.slice(0,8).filter(item=>item.pending===true&&
              (item.role==='user'||(item.role==='assistant'&&item.handoff===true))):[];
          for(const item of pending)if(item.role==='user')localSubmissions.delete(item.input_id);
          pending.push(...localSubmissions.values());
          const visible=new Set(pending.map(item=>item.id));
          for(const box of [...entries.children])if(box.dataset.pending&&!visible.has(box.dataset.event))box.remove();
          for(const item of pending)appendItem(item);
        }
        historyStatus.textContent=result.skipped_records?'Some content could not be previewed.':entries.children.length?'':'No messages yet.';
        if(direction==='before')entries.scrollTop=previousTop+entries.scrollHeight-previousHeight;
        else if(!direction)openAtLatest();
        else if(direction==='after'&&followLatest)entries.scrollTop=entries.scrollHeight;
        historyScrollTop=entries.scrollTop;historyFailed=false;
        onReady(true);
      }catch(error){
        if(owned===historyEpoch){
          if(error.status===401||error.status===403)revoke(error);
          else {
            if(error.status===409)clearHistory();
            if(error.status===409&&!recovered)return history(undefined,true);
            historyFailed=lost(error);retryDirection=error.status===409?undefined:direction;
            historyStatus.textContent=error.status===409
              ? say('This conversation changed. Retry reading to refresh.','Esta conversación cambió. Volvé a leer para actualizar.')
              : entries.children.length
                ? say('Could not refresh right now. What loaded stays here.','No se pudo actualizar ahora. Lo que cargó sigue acá.')
                : say('Conversation unavailable. Your draft is kept.','Conversación no disponible. Tu borrador sigue guardado.');
            retryHistory.hidden=false;
          }
        }
      }
      finally{
        if(owned===historyEpoch){
          historyBusy=false;
          if(refreshAfterRead){refreshAfterRead=false;void history(activeHistory?'after':undefined);}
          tell();
        }
      }
    }
    function audioScope(){
      if(!allowed||!expanded)return;
      const current=inventory.get(expanded.id);
      if(!current)return {};
      if(current.is_entry===true&&expanded.is_entry===true)return current;
      if(expanded.readOnly)return current.view_available===true?current:{};
      return current.destination?.source===expanded.destination?.source
        &&expanded.destination&&current.destination.revision===expanded.destination.revision?current:{};
    }
    function runtime(){
      if(!allowed)return;
      const current=selected();
      if(!current)return [...inventory.values()].find(row=>row.is_entry)?.runtime;
      const row=inventory.get(current.id);
      if(current.is_entry)return row?.is_entry?row.runtime:undefined;
      if(current.readOnly)return row?.view_available===true?row.runtime:undefined;
      if(row?.destination?.revision===current.destination?.revision &&
          row?.destination?.source===current.destination?.source)return row?.runtime;
    }
    return {refresh,follow:()=>{if(['loading','ready'].includes(stream?.state))void follow();},standing,syncListen,selectHostedTopic,hostedRoom,readHostedResult,observeSubmission,previewSubmission,settlePreview,capture,syncAudio,pinState,pinSource,audioScope,runtime,reset:()=>resetBinding(undefined),get active(){return allowed;},
      canSend(){const value=selected();if(!value||value.is_entry)return true;const row=inventory.get(value.id);return !!(allowed&&value.destination&&row?.destination?.source===value.destination.source&&row.destination.revision===value.destination.revision);}};
  }
  window.SessionWorkspace={mount};
})();
