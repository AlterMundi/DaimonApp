"use strict";
window.InteractionLive = (() => {
  function mount({headers, refresh, streamChanged, alertsChanged, expired, fetchStream=fetch}) {
    let active=false, suspended=false, controller, retry, heartbeat, generation=0, delay=1000, dirty=false, draining=false;
    async function update(){
      dirty=true;if(draining)return;draining=true;
      try{while(dirty && active && !suspended){dirty=false;await refresh();}}
      finally{draining=false;}
    }
    function disconnect(){
      generation++;clearTimeout(retry);clearTimeout(heartbeat);retry=heartbeat=undefined;
      controller?.abort();controller=undefined;
    }
    async function connect(){
      if(!active || suspended)return;
      const owned=++generation, selected=new AbortController();controller=selected;
      const current=()=>active && !suspended && generation===owned && controller===selected;
      // The server sends a heartbeat every15s. Bound a stalled fetch/read;
      // a reconnect only invalidates the retained view. The page's one poller
      // is rereader below, and only while a read failed or a message waits.
      const touch=()=>{if(!current())return;clearTimeout(heartbeat);heartbeat=setTimeout(()=>{if(current())selected.abort();},45000);};
      touch();
      try{
        const response=await fetchStream('api/interaction/events',{credentials:'same-origin',headers:headers(),signal:selected.signal});
        if(!current())return;
        if(response.status===401 || response.status===403){stop();expired();return;}
        if(!response.ok || !response.body)throw Error('Conversation stream unavailable');
        delay=1000;touch();
        const reader=response.body.getReader(),decoder=new TextDecoder();let pending='';
        try{
          while(current()){
            const {done,value}=await reader.read();if(!current() || done)break;
            touch();pending+=decoder.decode(value,{stream:true});
            if(pending.length>65536)throw Error('Conversation stream exceeded bound');
            let boundary;
            while((boundary=pending.indexOf('\n\n'))>=0){
              const event=pending.slice(0,boundary);pending=pending.slice(boundary+2);
              if(event.includes('event: expired')){stop();expired();return;}
              if(event.startsWith('data:')){
                let channels;
                try{channels=JSON.parse(event.slice(5)).changes;}catch{/* Legacy invalidation. */}
                // Not after the page's round of reads, which can take long.
                if(Array.isArray(channels) && channels.includes('stream'))streamChanged?.();
                if(!Array.isArray(channels) || channels.includes('conversation'))void update();
                if(!Array.isArray(channels) || channels.includes('alerts'))void alertsChanged?.();
              }
            }
          }
        }finally{await reader.cancel().catch(()=>{});}
      }catch(error){/* Current connection failures use the same bounded retry. */}
      if(current()){
        clearTimeout(heartbeat);heartbeat=undefined;controller=undefined;
        retry=setTimeout(()=>{retry=undefined;void connect();},delay);delay=Math.min(delay*2,10000);
      }
    }
    function start(){if(active)return;active=true;suspended=false;void connect();}
    function stop(){active=false;dirty=false;suspended=false;disconnect();}
    function reconnect(){if(!active || suspended)return;disconnect();void update();void connect();}
    window.addEventListener?.('pagehide',()=>{if(active){suspended=true;disconnect();}});
    window.addEventListener?.('pageshow',()=>{if(active){suspended=false;reconnect();}});
    window.addEventListener?.('online',reconnect);
    return {start,stop};
  }
  // The channel only says that something was written. A read lost after its
  // notice would wait for the next one, and a silent channel for its reconnect:
  // the page reads again by itself, soon after a read that failed and now and
  // then while a message of the person waits for its answer.
  const RETRY_MS=1000,RETRY_MAX_MS=10000,WAITING_MS=10000,WAITING_FOR_MS=30*60000;
  // A refusal is an answer; a read without one can succeed later.
  const lost=error=>!!error && error.status!==501 && !(error.status>=400 && error.status<500 && ![408,429].includes(error.status));
  // One whose state never settles is not waited for beyond this.
  const waits=at=>Math.abs(Date.now()-(typeof at==='number'?at:Date.parse(at)))<WAITING_FOR_MS;
  // standing() says how the page's reads are now: {reading, failed, waiting},
  // or nothing when it has none. Whoever ends a read, or changes which reads
  // matter, calls settled(); while one is under way nothing is added to it,
  // and its own end calls again.
  // A hidden page plans nothing: coming back to it reads by itself.
  function rereader({read,standing,hidden=()=>document.hidden===true}){
    let timer,attempt=0;
    function settled(){
      clearTimeout(timer);timer=undefined;
      const now=standing();
      if(now?.reading)return;
      if(!now?.failed)attempt=0;
      if(!now?.failed && !now?.waiting || hidden())return;
      timer=setTimeout(()=>{
        timer=undefined;
        // What was planned may be over, or have aged, without any read.
        const then=standing();
        if(hidden() || !then || then.reading || !then.failed && !then.waiting)return;
        if(then.failed)attempt++;
        void read();
      },now.failed?Math.min(RETRY_MS*2**attempt,RETRY_MAX_MS):WAITING_MS);
    }
    return {settled};
  }
  return {mount,rereader,lost,waits};
})();
