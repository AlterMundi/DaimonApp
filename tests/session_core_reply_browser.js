/* Shipped dashboard in Chromium: what the new core wrote in one topic. Driven by
 * tests/session_history_listen_browser_io.py, which owns the app and fixtures. */
const fs=require('node:fs'),path=require('node:path'),assert=require('node:assert/strict');
const {chromium}=require(process.env.PLAYWRIGHT_MODULE||'playwright');
const origin=process.env.LISTEN_ORIGIN,output=process.env.LISTEN_OUTPUT,device=JSON.parse(fs.readFileSync(process.env.LISTEN_DEVICE,'utf8'));
(async()=>{
  const browser=await chromium.launch({executablePath:'/usr/bin/chromium',headless:true,args:['--no-sandbox','--mute-audio','--autoplay-policy=no-user-gesture-required']});
  const errors=[];
  try{
    const context=await browser.newContext({viewport:{width:1280,height:860},ignoreHTTPSErrors:true,acceptDownloads:true});
    await context.addInitScript(value=>sessionStorage.setItem('interaction-client',value),JSON.stringify(device));
    const page=await context.newPage(),audio=[];
    page.on('pageerror',error=>errors.push(error.message));
    page.on('request',request=>{if(request.url().endsWith('/api/interaction/audio'))audio.push(JSON.parse(request.postData()));});
    await page.goto(origin+'/sessions/?view=conversation&client=standalone');
    await page.getByRole('button',{name:'Show sessions'}).click();
    await page.locator('.session-row').filter({hasText:'Wiggle Stash'}).getByRole('button',{name:'Wiggle Stash'}).first().click();
    const answer=page.locator('.session-message').filter({hasText:'La respuesta del motor nuevo'});
    await answer.waitFor();
    assert.equal(await answer.getByText('This answer is cut here.').isVisible(),true);
    assert.equal((await answer.innerText()).includes('Y termina acá.'),false);
    await answer.scrollIntoViewIfNeeded();await page.screenshot({path:path.join(output,'11-core-cut.png')});
    // Heard whole while the page still shows its beginning.
    await answer.locator('.session-message-listen').click();
    await page.waitForFunction(()=>document.querySelector('#conversation-audio-state')?.textContent==='End of reply.',null,{timeout:60000});
    assert(audio.length>1&&audio.every(request=>/^stream:\d+$/.test(request.source)));
    await answer.getByRole('button',{name:'Read the whole message'}).click();
    await answer.getByText('Y termina acá.').waitFor();
    assert.equal(await answer.getByText('This answer is cut here.').isVisible(),false);
    await page.screenshot({path:path.join(output,'12-core-whole.png')});
    const files=page.locator('.session-message').filter({has:page.locator('.artifact-file')});
    const [download]=await Promise.all([page.waitForEvent('download'),files.getByRole('button',{name:'plano ñ.png'}).click()]);
    assert.equal(download.suggestedFilename(),'plano ñ.png');
    assert.equal(fs.readFileSync(await download.path()).subarray(1,4).toString(),'PNG');
    await files.getByRole('button',{name:'View image'}).click();
    await page.waitForFunction(()=>document.querySelector('.artifact-image-preview')?.naturalWidth===1);
    await files.getByRole('button',{name:'ya no está.txt'}).click();
    await files.getByText('This file is no longer kept.').waitFor();
    await files.scrollIntoViewIfNeeded();await page.screenshot({path:path.join(output,'13-core-files.png')});
    assert.deepEqual(errors,[]);
  }catch(error){console.error(String(error.stack||error),errors);process.exitCode=1;}
  finally{await browser.close();}
})();
