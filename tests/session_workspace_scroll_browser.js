/* Local qualification (not run in CI, like the other Chromium checks): wheel
 * scrolling through a selected topic of the Sessions workspace in Chromium at
 * 390x844 over a synthetic integrator stream the size of the live one. Each
 * wheel step must move the messages in view by that step, also when the
 * topic's bounded window pages earlier or later messages in or out.
 * PLAYWRIGHT_MODULE and CHROMIUM select a local Playwright and browser. */
const fs=require('node:fs'),path=require('node:path'),http=require('node:http'),assert=require('node:assert/strict');
const {chromium}=require(process.env.PLAYWRIGHT_MODULE||'playwright');
const web=process.env.DASHBOARD_WEB||path.resolve(__dirname,'../dashboard/web');
const scripts=['markdown-it.min.js','markdown.js','reply-listen.js','gateway-client.js','integrator-stream.js','session-workspace.js'];
const page=`<!doctype html><html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<link rel="stylesheet" href="/assets/style.css">
<style>.session-workspace .session-messages{height:760px!important;max-height:760px!important;flex:none!important}</style></head><body><main id="conversation"><section class="conversation-panel">
<div id="conversation-timeline" class="conversation-timeline"></div><div id="compose-bar"></div></section></main>
${scripts.map(name=>`<script src="/assets/${name}"></script>`).join('')}
<script>
const events=[];let seq=0;
const add=(topic,kind,source,key,text,doc)=>events.push({seq:++seq,topic,session_id:null,kind,source,key,at:new Date(Date.UTC(2026,11,7)+seq*1000).toISOString(),text,doc});
for(let n=0;events.length<50000;n++){
  const topic=n%10===0?'b':n%10===1?'a':n%10<5?'entry':'t'+(n%10),turn=1000+n;
  add(topic,'original','interaction_sources','in-'+n,'Question '+n+' '+'with some **words** '.repeat(6),{channel:'telegram:9',role:'human',input_id:'in-'+n,update_id:n});
  add(topic,'status','interaction_instructions','i-'+n+':accepted',null,{input_id:'in-'+n,phase:'accepted',local_turn:turn});
  add(topic,'reply','interaction_native_messages','t:'+turn,'Answer '+n+'\\n\\n'+'A paragraph of *reply* text with \`code\`. '.repeat(12)+'\\n\\n- one\\n- two',{local_turn:turn,item:'item-'+turn});
  add(topic,'status','turns',turn+':completed',null,{local_turn:turn,status:'completed'});
}
window.reads=[];
const rows=[['b','Busy work',7],['a','Earlier work',8]].map(([id,title,n])=>({id,title,audio_key:'100:'+n,destination:{source:'session:'+n,revision:'b'.repeat(64)},fresh:true,execution:'idle',goal_state:'absent',last_activity_at:Date.now()/1000}));
rows.push({id:'entry',title:'Conversation',audio_key:'100:1',destination:null,is_entry:true,fresh:true,execution:'idle',last_activity_at:Date.now()/1000});
async function api(route){
  window.reads.push(route);
  if(route==='interaction/sessions')return {schema:'daimon.session-workspace/v1',sessions:rows,truncated:false};
  const query=new URL(route,location.href).searchParams;
  if(query.has('before')){const before=Number(query.get('before'));const topic=query.get('topic'),older=events.filter(e=>(!before||e.seq<before)&&(!topic||e.topic===topic));const items=older.slice(-256);
    return {schema:'daimon.gateway-stream/v1',items,after:items.at(-1)?.seq??0,more:(items.at(-1)?.seq??0)<seq,before:items[0]?.seq??before,earlier:older.length>items.length,...(topic?{topic}:{})};}
  const after=Number(query.get('after')||0),items=events.filter(e=>e.seq>after).slice(0,256);
  return {schema:'daimon.gateway-stream/v1',items,after:items.at(-1)?.seq??after,more:false};
}
window.store=IntegratorStream.create({api});
window.workspace=SessionWorkspace.mount({timeline:document.getElementById('conversation-timeline'),api,stream:window.store,
  toolbarHost:document.getElementById('compose-bar'),portableDeliveryText:()=>undefined});
window.total=events.length;window.inTopic=events.filter(e=>e.topic==='b').length;
workspace.refresh('binding');
</script></body></html>`;
const server=http.createServer((request,response)=>{
  const url=new URL(request.url,'http://127.0.0.1');
  if(url.pathname==='/'){response.writeHead(200,{'content-type':'text/html'});response.end(page);return;}
  const name=url.pathname.replace(/^\/assets\//,'');
  if(![...scripts,'style.css'].includes(name)){response.writeHead(404);response.end();return;}
  response.writeHead(200,{'content-type':name.endsWith('.css')?'text/css':'text/javascript'});
  response.end(fs.readFileSync(path.join(web,name)));
});
(async()=>{
  await new Promise(resolve=>server.listen(0,'127.0.0.1',resolve));
  const browser=await chromium.launch({executablePath:process.env.CHROMIUM||undefined,
    // Animated wheel scrolling would make the per-step offset depend on timing.
    args:['--disable-smooth-scrolling']});
  try{
    const tab=await browser.newPage({viewport:{width:390,height:844}});
    await tab.goto(`http://127.0.0.1:${server.address().port}/`);
    await tab.waitForFunction(()=>window.store?.state==='ready',null,{timeout:60000});
    await tab.evaluate(()=>[...document.querySelectorAll('.session-name')].find(node=>node.textContent==='Busy work').click());
    await tab.waitForTimeout(300);
    const box=await tab.evaluate(()=>{const r=document.querySelector('.session-messages').getBoundingClientRect();return {x:r.x+r.width/2,y:r.y+r.height/2};});
    await tab.mouse.move(box.x,box.y);
    const size=await tab.evaluate(()=>{const log=document.querySelector('.session-messages');return {scrollHeight:log.scrollHeight,clientHeight:log.clientHeight,top:log.scrollTop};});
    assert(size.scrollHeight>size.clientHeight*2,'The topic log scrolls: '+JSON.stringify(size));
    // Where the message at the top of the view is, relative to the view.
    const probe=()=>tab.evaluate(()=>{
      const log=document.querySelector('.session-messages'),top=log.getBoundingClientRect().top;
      const node=[...log.children].find(child=>child.getBoundingClientRect().bottom>top+1);
      return {clamped:log.scrollTop<=0||log.scrollHeight-log.clientHeight-log.scrollTop<=1,id:node?.dataset.event,offset:node&&node.getBoundingClientRect().top-top,first:log.children[0]?.dataset.event,
        last:log.lastElementChild?.dataset.event,count:log.children.length};
    });
    const offsetOf=id=>tab.evaluate(id=>{
      const log=document.querySelector('.session-messages'),node=[...log.children].find(child=>child.dataset.event===id);
      return node?node.getBoundingClientRect().top-log.getBoundingClientRect().top:null;
    },id);
    const jumps=[];let windows=0;
    for(const [direction,steps] of [[-1,400],[1,400]]){
      for(let n=0;n<steps;n++){
        const before=await probe();
        await tab.mouse.wheel(0,direction*120);
        await tab.evaluate(()=>new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(()=>setTimeout(resolve)))));
        const after=await probe(),moved=await offsetOf(before.id);
        if(after.first!==before.first||after.last!==before.last)windows++;
        // A step that reaches the start or end of the topic moves less.
        if(after.clamped&&moved!==null&&Math.abs(moved-before.offset)<=120)continue;
        if(moved===null||Math.abs(moved-before.offset+direction*120)>2)jumps.push({direction,step:n,expected:before.offset-direction*120,actual:moved});
      }
    }
    const result={wheel_steps:800,window_changes:windows,jumps:jumps.length,sample:jumps.slice(0,5)};
    console.log(JSON.stringify(result));
    assert(windows>0,'The scroll crossed at least one window edge');
    assert.equal(jumps.length,0,'Each wheel step moves the messages in view by that step');
  }finally{await browser.close();server.close();}
})().catch(error=>{console.error(error);process.exit(1);});
