/* Header compaction is paused during the interface redesign. */
(() => {
  const mounted = new WeakMap();
  function pageScroll(timeline,body){
    if(!document.addEventListener)return;
    const wheel=event=>{
      if(event.defaultPrevented||event.ctrlKey||event.metaKey||event.shiftKey||!event.deltaY
          ||!timeline.getClientRects().length||timeline.contains(event.target)
          ||document.querySelector('dialog[open],[aria-modal="true"]:not([hidden])'))return;
      if(event.target.closest?.('input,textarea,select,[contenteditable],iframe'))return;
      for(let node=event.target;node&&node!==body;node=node.parentElement){
        if(node.nodeType!==1)continue;
        const style=getComputedStyle(node);
        if(/auto|scroll/.test(style.overflowY)&&node.scrollHeight>node.clientHeight+1)return;
      }
      const scale=event.deltaMode===1?16:event.deltaMode===2?timeline.clientHeight:1;
      const before=timeline.scrollTop;
      timeline.scrollTop+=event.deltaY*scale;
      if(timeline.scrollTop!==before)event.preventDefault();
    };
    document.addEventListener('wheel',wheel,{passive:false});
    return {expand(){},syncScroll(){},destroy(){document.removeEventListener('wheel',wheel);}};
  }
  function mount({timeline,header=document.querySelector('header'),body=document.body,clock=()=>performance.now(),enabled=false}) {
    if(!timeline || !header)return;
    if(!enabled){
      body.classList.toggle('conversation-header-compact',false);
      if(mounted.has(timeline))return mounted.get(timeline);
      const relay=pageScroll(timeline,body);
      if(relay){const destroy=relay.destroy;relay.destroy=()=>{destroy();mounted.delete(timeline);};mounted.set(timeline,relay);}
      return relay;
    }
    if(mounted.has(timeline))return mounted.get(timeline);
    let previous=timeline.scrollTop,travel=0,direction=0,intentUntil=0,touchY,compact=false;
    const listeners=[];
    const on=(element,type,handler)=>{element.addEventListener(type,handler,{passive:true});listeners.push(()=>element.removeEventListener(type,handler));};
    function show(value){
      if(value && header.contains(document.activeElement))value=false;
      if(compact===value)return;
      compact=value;body.classList.toggle('conversation-header-compact',compact);
      // Header height changes may clamp the timeline; those are not new intent.
      previous=timeline.scrollTop;travel=0;
    }
    function intent(delta){
      const next=Math.sign(delta);if(!next)return;
      if(direction!==next)travel=0;
      direction=next;intentUntil=clock()+500;
    }
    on(timeline,'wheel',event=>intent(event.deltaY));
    on(timeline,'touchstart',event=>{touchY=event.touches[0]?.clientY;});
    on(timeline,'touchmove',event=>{const y=event.touches[0]?.clientY;if(touchY!==undefined && y!==undefined)intent(touchY-y);touchY=y;});
    on(timeline,'touchend',()=>{touchY=undefined;});
    on(timeline,'pointerdown',()=>{direction=0;travel=0;intentUntil=clock()+1000;});
    on(timeline,'keydown',event=>{
      if(event.target?.closest?.('input,textarea,select,[contenteditable="true"]'))return;
      if(['ArrowDown','PageDown','End',' '].includes(event.key))intent(event.shiftKey?-1:1);
      if(['ArrowUp','PageUp','Home'].includes(event.key))intent(-1);
    });
    on(timeline,'scroll',()=>{
      const top=timeline.scrollTop,delta=top-previous;previous=top;
      if(top<=8){show(false);return;}
      if(clock()>intentUntil || Math.abs(delta)<1)return;
      const next=Math.sign(delta);
      if(direction && next!==direction)return;
      if(direction!==next){direction=next;travel=0;}
      travel+=Math.abs(delta);
      if(next>0 && top>64 && travel>=40)show(true);
      if(next<0 && travel>=24)show(false);
    });
    on(header,'focusin',()=>show(false));
    const control={expand:()=>show(false),syncScroll:()=>{previous=timeline.scrollTop;travel=0;direction=0;intentUntil=0;},destroy(){listeners.forEach(close=>close());show(false);mounted.delete(timeline);}};
    mounted.set(timeline,control);return control;
  }
  window.ConversationHeader={mount};
})();
/* Side-rail layout: the DaimonApp layout study's selected alternative 3
 * ("Riel lateral"). One narrow command rail (sessions, apps, For you,
 * settings and the reply-audio controls), one whisper bar that carries the
 * identity, the selected topic, Raw and the model label, and a one-row
 * composer, so the history gets most of the height. It only re-parents
 * existing controls: each keeps its element, listeners, label and owner.
 * At least 700 CSS px wide the topic list is a persistent, collapsible rail
 * beside the conversation (SessionWorkspace docks it); narrower screens fold
 * the rail tools into the top bar and open the topics as a slide-in drawer. */
(() => {
  const spanish = lang => /^es(?:-|$)/i.test(String(lang||''));
  function labels(lang){
    const es=spanish(lang);
    return {
      rail:es?'Herramientas de la conversación':'Conversation tools',
      more:es?'Más herramientas':'More tools',
      less:es?'Ocultar herramientas':'Hide tools',
      replyIn:title=>es?'Responder en '+title+'…':'Reply in '+title+'…',
    };
  }
  // Grow the writing field with its text up to about a third of the screen.
  function fieldHeight(scrollHeight,viewportHeight){
    const max=Math.max(120,Math.min(220,Math.round(viewportHeight*0.34)));
    return Math.max(44,Math.min(scrollHeight,max));
  }
  // The model label on a phone: model and weekly share, without the harness
  // name, effort or reset time ("Opus 5.5 · 98%"); the full label stays the
  // element's text and title.
  function shortRuntime(value){
    const parts=String(value||'').split(' · ').map(part=>part.trim()).filter(Boolean);
    if(parts.length<2)return parts.join('');
    return parts.slice(1).filter(part=>!/^(?:low|medium|high|xhigh|max|minimal)$/i.test(part)).map(part=>part.replace(/^(\d+%)\s.*$/,'$1')).join(' · ');
  }
  const dots='<svg class="control-icon" viewBox="0 0 24 24" aria-hidden="true" focusable="false"><circle cx="5" cy="12" r="1.4"/><circle cx="12" cy="12" r="1.4"/><circle cx="19" cy="12" r="1.4"/></svg>';
  function mount({doc=document,win=window,lang=win.navigator?.language}={}){
    const body=doc.body,main=doc.querySelector('main'),header=main?.querySelector(':scope > header');
    const shell=doc.querySelector('.session-workspace'),toolbar=doc.querySelector('.session-workspace-toolbar');
    const toggle=toolbar?.querySelector('button[aria-controls="session-rail"]'),target=toolbar?.querySelector('.session-input-target');
    if(!body||!main||!header||!shell||!toggle||!target||body.classList.contains('side-rail-layout'))return;
    const text=labels(lang),el=(tag,cls)=>{const node=doc.createElement(tag);if(cls)node.className=cls;return node;};
    const back=target.previousElementSibling,unpin=target.nextElementSibling;
    const view=shell.querySelector('.session-conversation'),viewBar=view?.querySelector('.session-view-toolbar'),heading=viewBar?.querySelector('h3');
    const sessionRail=shell.querySelector('.session-rail');
    // Command rail: sessions and the tools that used to sit in the header and
    // beside the composer.
    const rail=el('nav','conversation-command-rail');rail.setAttribute('aria-label',text.rail);
    const primary=el('div','command-rail-primary'),tools=el('div','command-rail-tools');tools.id='conversation-command-tools';
    const top=el('div','command-rail-group'),audio=el('div','command-rail-group command-rail-audio');
    const more=el('button','command-rail-more');more.type='button';more.innerHTML=dots;
    more.setAttribute('aria-controls',tools.id);
    function showTools(open){rail.dataset.toolsOpen=String(open);more.setAttribute('aria-expanded',String(open));more.title=open?text.less:text.more;more.setAttribute('aria-label',more.title);}
    showTools(false);
    more.addEventListener('click',()=>showTools(rail.dataset.toolsOpen!=='true'));
    for(const node of [doc.querySelector('header .apps-launcher'),doc.querySelector('header .for-you-navigation'),doc.getElementById('conversation-settings-open')])if(node)top.append(node);
    const audioTools=doc.getElementById('conversation-audio-tools');if(audioTools)audio.append(audioTools);
    primary.append(toggle,more);tools.append(top,audio);rail.append(primary,tools);main.prepend(rail);
    // Whisper bar: the selected topic, its back/Raw/unpin controls and the
    // model label join the identity line; no band above or below the history.
    const topic=el('div','conversation-whisper-topic'),end=el('div','conversation-whisper-end');
    topic.append(...[back,target,viewBar,unpin].filter(Boolean));
    const runtime=doc.getElementById('conversation-runtime');
    for(const node of [runtime,doc.getElementById('conversation-account'),header.querySelector('.header-tools')])if(node)end.append(node);
    const identity=header.querySelector('.identity');
    if(identity)identity.after(topic);else header.prepend(topic);
    header.append(end);
    const draft=doc.getElementById('conversation-message'),basePlaceholder=draft?.getAttribute('placeholder')||'';
    function sync(){
      if(runtime)runtime.dataset.short=shortRuntime(runtime.textContent);
      const open=!!view&&!view.hidden;
      if(viewBar)viewBar.hidden=!open;
      target.hidden=open;
      body.dataset.topicOpen=String(open);
      const title=open?heading?.textContent?.trim():'';
      if(draft)draft.setAttribute('placeholder',title?text.replyIn(title):basePlaceholder);
    }
    const Observer=win.MutationObserver;
    if(Observer){
      const watch=new Observer(sync);
      if(view)watch.observe(view,{attributes:true,attributeFilter:['hidden']});
      for(const node of [heading,target,runtime].filter(Boolean))watch.observe(node,{childList:true,characterData:true,subtree:true});
    }
    sync();
    // The writing field grows with its text (native field-sizing when the
    // browser has it).
    const nativeSizing=!!win.CSS?.supports?.('field-sizing','content');
    function grow(){
      if(!draft||nativeSizing)return;
      draft.style.height='auto';
      draft.style.height=fieldHeight(draft.scrollHeight,win.innerHeight||800)+'px';
    }
    draft?.addEventListener('input',grow);
    draft?.form?.addEventListener('submit',()=>win.requestAnimationFrame?.(grow));
    // Close the folded tools and the topic drawer from outside or Escape.
    doc.addEventListener('pointerdown',event=>{
      const node=event.target;
      if(rail.dataset.toolsOpen==='true'&&!rail.contains(node))showTools(false);
      if(sessionRail&&!sessionRail.hidden&&shell.dataset.railDocked!=='true'&&!sessionRail.contains(node)&&!toggle.contains(node))toggle.click();
    });
    rail.addEventListener('keydown',event=>{if(event.key==='Escape'&&rail.dataset.toolsOpen==='true'){showTools(false);more.focus?.();event.stopPropagation();}});
    body.classList.add('side-rail-layout');
    return {sync,showTools};
  }
  window.ConversationLayout={mount,labels,fieldHeight,shortRuntime};
})();
