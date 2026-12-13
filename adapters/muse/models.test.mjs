import assert from 'node:assert/strict';
import { createHash, randomUUID } from 'node:crypto';
import { spawn } from 'node:child_process';
import { mkdir, mkdtemp, readdir, readFile, realpath, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

import { frames, writeFrame } from '../worker-pipes.mjs';
import { callTool } from './generation-mcp.mjs';
import { deliverReceipts, JOB_SCHEMA, ledgerOffset, parseAssetResult, receiptsSince } from './models.mjs';

const WORKER = fileURLToPath(new URL('./gateway-worker.mjs', import.meta.url));
const sha = bytes => createHash('sha256').update(bytes).digest('hex');

/** A package as Muse Code 1.4.28 saves it, and its asset_generation result text. */
async function savedPackage(workspace, job = '3d_d1b6c9a95f2b4262980c1e60ddbc735a') {
  const directory = join(workspace, 'generated_models', 'call_1');
  await mkdir(directory, { recursive: true });
  const mesh = Buffer.from('glTF mesh');
  const texture = Buffer.from('texture');
  await writeFile(join(directory, 'mesh.glb'), mesh);
  await writeFile(join(directory, 'texture.png'), texture);
  await writeFile(join(directory, 'thumbnail.png'), 'preview');
  await mkdir(join(workspace, 'generated_images'), { recursive: true });
  await writeFile(join(workspace, 'generated_images', 'call_0.png'), 'concept');
  return `3D model downloaded (generate, job ${job}, variant nano).
Package directory: ${directory}/
Primary asset: ${directory}/mesh.glb (${mesh.length} bytes, sha256 ${sha(mesh)})
Companions: ${directory}/texture.png (texture, ${texture.length} bytes, sha256 ${sha(texture)})
Preview: ${directory}/thumbnail.png (shown below)
Import the primary asset by its absolute path and keep the directory together.`;
}

test('a saved 3D package becomes a resumable receipt and Gateway output files', async () => {
  const workspace = await realpath(await mkdtemp(join(tmpdir(), 'muse-3d-')));
  try {
    const text = await savedPackage(workspace);
    const parsed = parseAssetResult(text);
    assert.equal(parsed.jobId, '3d_d1b6c9a95f2b4262980c1e60ddbc735a');
    assert.equal(parsed.variant, 'nano');
    assert.equal(parsed.saved.companions[0].kind, 'texture');
    assert.deepEqual(parseAssetResult('The service did not finish; job 3d_abc can be checked later.'), { jobId: '3d_abc' });

    const start = await ledgerOffset(workspace);
    const calls = [];
    const result = await callTool({ workspace, binary: '/bin/false', home: workspace, model: 'm' }, 'generate_3d_model',
      { description: 'torre de piedra low-poly', variant: 'nano' }, async run => {
        calls.push(run);
        return { sessionId: 's1', terminal: 'completed', results: [
          { tool: 'image_generation', outcome: 'success', text: 'Saved generated image to generated_images/call_0.png' },
          { tool: 'asset_generation', outcome: 'success', text }] };
      });
    assert.equal(result.isError, false);
    assert.match(calls[0].prompt, /"variant":"nano"/);
    const receipts = await receiptsSince(workspace, start);
    assert.equal(receipts.length, 1);
    assert.equal(receipts[0].schema, JOB_SCHEMA);
    assert.equal(receipts[0].conceptImage, join(workspace, 'generated_images', 'call_0.png'));

    const out = join(workspace, 'out');
    await mkdir(out);
    const delivered = await deliverReceipts(workspace, out, receipts);
    assert.deepEqual(delivered.sort(), (await readdir(out)).sort());
    assert.ok(delivered.includes('muse-3d-3d_d1b6c9a95f2b4262980c1e60ddbc735a.glb'));
    assert.ok(delivered.includes('muse-3d-3d_d1b6c9a95f2b4262980c1e60ddbc735a-job.json'));
    assert.ok(delivered.includes('muse-3d-3d_d1b6c9a95f2b4262980c1e60ddbc735a-preview.png'));

    // A changed package is not delivered; its receipt stays in the ledger.
    await writeFile(join(workspace, 'generated_models', 'call_1', 'mesh.glb'), 'changed');
    const again = join(workspace, 'again');
    await mkdir(again);
    assert.deepEqual(await deliverReceipts(workspace, again, receipts), []);
  } finally {
    await rm(workspace, { recursive: true, force: true });
  }
});

test('the generation tool refuses pictures outside the workspace and reports a quota refusal', async () => {
  const workspace = await realpath(await mkdtemp(join(tmpdir(), 'muse-3d-')));
  try {
    const context = { workspace, binary: '/bin/false', home: workspace, model: 'm' };
    await assert.rejects(callTool(context, 'generate_3d_model', { description: 'x', image_path: '/etc/hostname' }),
      /PNG or JPEG file in this workspace/);
    const refused = await callTool(context, 'check_3d_job', { job_id: '3d_x', operation: 'status' }, async () => ({
      sessionId: 's', terminal: 'failed', refusal: 'Subscription quota exhausted. Your usage window resets at T',
      results: [] }));
    assert.equal(refused.isError, true);
    assert.match(refused.text, /quota exhausted/);
    assert.deepEqual(await receiptsSince(workspace, 0), []);
  } finally {
    await rm(workspace, { recursive: true, force: true });
  }
});

test('a Muse topic turn receives the human picture and returns the 3D package', { timeout: 15_000 }, async () => {
  const dir = await realpath(await mkdtemp(join(tmpdir(), 'muse-worker-3d-')));
  try {
    const workspace = join(dir, 'ws');
    const out = join(dir, 'out');
    await mkdir(workspace);
    await mkdir(out);
    const picture = Buffer.from([0xff, 0xd8, 0xff, 0xe0, 1, 2, 3]);
    const retained = join(dir, sha(picture));
    await writeFile(retained, picture);
    const text = await savedPackage(workspace);
    const receipt = { schema: JOB_SCHEMA, jobId: '3d_d1b6c9a95f2b4262980c1e60ddbc735a', saved: parseAssetResult(text).saved };
    const binary = join(dir, 'muse');
    // The fake host records its arguments and the turn input, and plays the
    // generation tool by appending the job receipt during the turn.
    await writeFile(binary, `#!${process.execPath}
const fs = require('node:fs');
const readline = require('node:readline');
fs.writeFileSync(${JSON.stringify(join(dir, 'args'))}, JSON.stringify(process.argv.slice(2)));
const out = value => console.log(JSON.stringify({jsonrpc:'2.0', ...value}));
readline.createInterface({input:process.stdin}).on('line', line => {
  const request = JSON.parse(line);
  switch (request.method) {
    case 'initialize':
      return out({id:request.id, result:{schema:{version:1}, sessionDurability:'durable', experimentalApi:true}});
    case 'initialized': return;
    case 'account/read': return out({id:request.id, result:{state:'accountLogin', credentialRequired:true}});
    case 'session/start':
      return out({id:request.id, result:{session:{sessionId:'018f0000-0000-4000-8000-000000000001',
        workspaceRoot:process.cwd(), status:'idle', approvalMode:{mode:'allowAll'}}}});
    case 'turn/start': {
      const turnId = request.params.commandId;
      const running = {sessionId:request.params.sessionId, turnId};
      fs.writeFileSync(${JSON.stringify(join(dir, 'input'))}, JSON.stringify(request.params.input));
      fs.appendFileSync(${JSON.stringify(join(workspace, '.muse-3d-jobs.jsonl'))}, ${JSON.stringify(JSON.stringify(receipt) + '\n')});
      out({id:request.id, result:{commandId:turnId, turnId, status:'accepted', disposition:'started', startedNewTurn:true}});
      out({method:'item/completed', params:{...running, item:{kind:'agentMessage', messagePhase:'finalAnswer',
        turnId, text:'Listo.'}}});
      return out({method:'turn/completed', params:{...running, terminal:'completed'}});
    }
    default: process.exit(42);
  }
});
`, { mode: 0o700 });
    const profile = join(dir, 'profile.json');
    await writeFile(profile, JSON.stringify({ binary, home: dir, provider: 'meta', model: 'muse-wonder-1.0-contributor' }),
      { mode: 0o600 });
    const child = spawn(process.execPath, [WORKER, '--profile', profile], { stdio: ['pipe', 'pipe', 'inherit'] });
    const output = frames(child.stdout);
    const correlation = { schema: 'daimon-gateway.muse-turn/v1', inputId: randomUUID(), sessionId: randomUUID() };
    await writeFrame(child.stdin, { ...correlation, type: 'start', text: 'Hacé esta torre en 3D', body: {},
      workspace, resumeNativeSessionId: null, topicId: '7', outputDirectory: out,
      attachments: [{ path: retained, mime: 'image/jpeg' }] });
    assert.equal((await output.next()).value.type, 'prepare_submission');
    await writeFrame(child.stdin, { ...correlation, type: 'submission_decision', committed: true });
    const outcome = (await output.next()).value;
    assert.equal(outcome.outcome.phase, 'completed');
    child.stdin.end();

    const args = JSON.parse(await readFile(join(dir, 'args'), 'utf8'));
    assert.ok(args.some(arg => arg.startsWith('mcpServers.muse_3d=') && arg.includes('generation-mcp.mjs')));
    const input = JSON.parse(await readFile(join(dir, 'input'), 'utf8'));
    const placed = 'telegram_images/' + sha(picture) + '.jpg';
    assert.match(input[0].text, new RegExp(placed));
    assert.deepEqual(input[1], { type: 'image', mediaType: 'image/jpeg', base64Data: picture.toString('base64') });
    assert.deepEqual(await readFile(join(workspace, placed)), picture);
    const files = await readdir(out);
    assert.ok(files.includes('muse-3d-3d_d1b6c9a95f2b4262980c1e60ddbc735a.glb'));
    assert.ok(files.includes('muse-3d-3d_d1b6c9a95f2b4262980c1e60ddbc735a-job.json'));
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});
