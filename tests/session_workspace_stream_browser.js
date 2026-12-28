/* Local qualification (not run in CI, like the other Chromium checks): the
 * topic switch of the actual Sessions workspace in Chromium at 390x844 with a
 * synthetic integrator stream the size of the live one (about 50,000 events,
 * 5,000 in the selected topic). Measures click -> entries in the DOM and
 * click -> next frame, and that selection makes no network read.
 * PLAYWRIGHT_MODULE and CHROMIUM select a local Playwright and browser. */
const fs=require('node:fs'),path=require('node:path'),http=require('node:http'),assert=require('node:assert/strict');
const {chromium}=require(process.env.PLAYWRIGHT_MODULE||'playwright');
const web=path.resolve(__dirname,'../dashboard/web');
const scripts=['markdown-it.min.js','markdown.js','reply-listen.js','gateway-client.js','integrator-stream.js','session-workspace.js'];
const page=`<!doctype html><html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<link rel="stylesheet" href="/assets/style.css"></head><body><main id="conversation"><section class="conversation-panel">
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
  const browser=await chromium.launch({executablePath:process.env.CHROMIUM||undefined});
  try{
    const tab=await browser.newPage({viewport:{width:390,height:844}});
    await tab.goto(`http://127.0.0.1:${server.address().port}/`);
    await tab.waitForFunction(()=>window.store?.state==='ready',null,{timeout:60000});
    const result=await tab.evaluate(async()=>{
      const name=title=>[...document.querySelectorAll('.session-name')].find(node=>node.textContent===title);
      const back=document.querySelector('[aria-label="Back to the conversation"]');
      const before=window.reads.length,runs=[];
      for(const title of ['Busy work','Earlier work','Busy work','Earlier work','Busy work','Earlier work','Busy work']){
        if(!back.hidden)back.click();
        await new Promise(resolve=>requestAnimationFrame(()=>setTimeout(resolve)));
        const start=performance.now();
        name(title).click();
        const dom=performance.now()-start;
        const entries=document.querySelectorAll('.session-messages > article').length;
        await new Promise(resolve=>requestAnimationFrame(()=>setTimeout(resolve)));
        runs.push({title,dom_ms:+dom.toFixed(1),frame_ms:+(performance.now()-start).toFixed(1),entries});
      }
      return {events:window.total,selected_topic_events:window.inTopic,reads_on_selection:window.reads.length-before,runs};
    });
    console.log(JSON.stringify(result));
    assert.equal(result.reads_on_selection,2,'Each topic reads once what is missing of it');
    assert(result.runs.every(run=>run.entries>0));
    assert(Math.max(...result.runs.map(run=>run.dom_ms))<100,'Topic switch renders in under 100 ms');
  }finally{await browser.close();server.close();}
})().catch(error=>{console.error(error);process.exit(1);});
