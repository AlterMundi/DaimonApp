/* Shipped dashboard in Chromium: Listen in one topic's history. Driven by
 * tests/session_history_listen_browser_io.py, which owns the app and fixtures. */
const fs=require('node:fs'),path=require('node:path'),assert=require('node:assert/strict');
const {chromium}=require(process.env.PLAYWRIGHT_MODULE||'playwright');
const origin=process.env.LISTEN_ORIGIN,output=process.env.LISTEN_OUTPUT,device=JSON.parse(fs.readFileSync(process.env.LISTEN_DEVICE,'utf8'));
(async()=>{
  const browser=await chromium.launch({executablePath:'/usr/bin/chromium',headless:true,args:['--no-sandbox','--mute-audio','--autoplay-policy=no-user-gesture-required']});
  const report={audioRequests:[],steps:[]};
  try{
    const context=await browser.newContext({viewport:{width:1280,height:860},ignoreHTTPSErrors:true});
    await context.addInitScript(value=>sessionStorage.setItem('interaction-client',value),JSON.stringify(device));
    const page=await context.newPage();
    page.on('request',request=>{if(request.url().endsWith('/api/interaction/audio'))report.audioRequests.push(JSON.parse(request.postData()));});
    page.on('pageerror',error=>report.steps.push('page error: '+error.message));
    await page.goto(origin+'/sessions/?view=conversation&client=standalone');
    await page.getByRole('button',{name:'Show sessions'}).click();
    await page.locator('.session-row').filter({hasText:'Wiggle Stash'}).getByRole('button',{name:'Wiggle Stash'}).first().click();
    const listen=page.locator('.session-message-listen');
    await listen.first().waitFor();
    assert.equal(await listen.count(),2,'Both daimon replies offer Listen');
    assert.equal(report.audioRequests.length,0,'Opening the topic requests no audio');
    const long=page.locator('.session-message').filter({hasText:'field note 60'}).or(page.locator('.session-message').filter({hasText:'field note 1:'})).last();
    const longListen=long.locator('.session-message-listen');
    assert(await long.getByRole('button',{name:'Read the next part of this message'}).isVisible(),'The long reply is paginated');
    await long.scrollIntoViewIfNeeded();
    await page.screenshot({path:path.join(output,'01-topic-history-listen.png')});
    report.steps.push('topic shows Listen on both daimon replies, before any audio request');
    await longListen.click();
    await page.waitForFunction(()=>document.querySelector('#conversation-audio-state')?.textContent==='Playing this reply.'||!document.querySelector('#conversation-audio')?.paused,null,{timeout:30000});
    assert.equal(await longListen.textContent(),'Skip');
    assert.deepEqual([report.audioRequests[0].source.startsWith('session-message:'),report.audioRequests[0].offset],[true,0]);
    await page.screenshot({path:path.join(output,'02-playing-long-reply.png')});
    report.steps.push('long reply playing from offset 0; control shows Skip');
    const toggle=page.locator('#conversation-player button').filter({hasText:/Pause audio/});
    await toggle.click();
    await page.waitForFunction(()=>document.querySelector('#conversation-audio')?.paused===true);
    await page.waitForFunction(()=>[...document.querySelectorAll('.session-message-listen')].some(b=>b.textContent==='Resume audio'));
    const pausedRequests=report.audioRequests.length;
    await page.screenshot({path:path.join(output,'03-paused-resume-available.png')});
    report.steps.push('pause through the player keeps a Resume audio control');
    await page.locator('.session-message-listen',{hasText:'Resume audio'}).click();
    await page.waitForFunction(()=>!document.querySelector('#conversation-audio')?.paused);
    report.steps.push(`resume continued without new synthesis (${report.audioRequests.length-pausedRequests} new requests at resume)`);
    await page.waitForFunction(()=>document.querySelector('#conversation-audio-state')?.textContent==='End of reply.',null,{timeout:240000});
    const offsets=report.audioRequests.filter(r=>r.source===report.audioRequests[0].source).map(r=>r.offset);
    report.longReplyOffsets=offsets;
    report.steps.push(`long reply finished after ${offsets.length} canonical parts`);
    await page.screenshot({path:path.join(output,'04-long-reply-finished.png')});
    const telegram=page.locator('.session-message').filter({hasText:'desde Telegram'}).locator('.session-message-listen');
    await telegram.scrollIntoViewIfNeeded();await telegram.click();
    await page.waitForFunction(()=>document.querySelector('#conversation-audio-state')?.textContent==='Playing this reply.',null,{timeout:30000});
    await page.screenshot({path:path.join(output,'05-telegram-reply-playing.png')});
    await page.locator('#conversation-voice-replies').click();
    await page.waitForFunction(()=>document.querySelector('#conversation-audio')?.paused===true&&document.querySelector('#conversation-audio-state')?.textContent==='Audio off');
    const afterCancel=report.audioRequests.length;await page.waitForTimeout(3000);
    assert.equal(report.audioRequests.length,afterCancel,'Cancel requests nothing further');
    await page.screenshot({path:path.join(output,'06-cancelled.png')});
    report.steps.push('Telegram-originated reply played; Stop audio cancelled it with no further requests');
    const visible=await page.locator('.session-conversation').innerText();
    report.debugTextVisible=/session-message:|revision|offset|[a-f0-9]{32}/.test(visible);
    assert.equal(report.debugTextVisible,false,'No internal identifiers in the topic view');
    report.state='passed';
  }catch(error){report.state='failed';report.error=String(error.stack||error);process.exitCode=1;}
  finally{fs.writeFileSync(path.join(output,'browser-report.json'),JSON.stringify(report,null,2));await browser.close();}
})();
