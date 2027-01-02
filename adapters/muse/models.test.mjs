import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdir, mkdtemp, readFile, realpath, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';

import { callTool } from './generation-mcp.mjs';
import { JOB_LEDGER, JOB_SCHEMA, parseAssetResult } from './models.mjs';

const sha = bytes => createHash('sha256').update(bytes).digest('hex');

const ledger = async workspace => (await readFile(join(workspace, JOB_LEDGER), 'utf8').catch(() => ''))
  .split('\n').filter(Boolean).map(line => JSON.parse(line));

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

test('a saved 3D package becomes a resumable receipt', async () => {
  const workspace = await realpath(await mkdtemp(join(tmpdir(), 'muse-3d-')));
  try {
    const text = await savedPackage(workspace);
    const parsed = parseAssetResult(text);
    assert.equal(parsed.jobId, '3d_d1b6c9a95f2b4262980c1e60ddbc735a');
    assert.equal(parsed.variant, 'nano');
    assert.equal(parsed.saved.companions[0].kind, 'texture');
    assert.deepEqual(parseAssetResult('The service did not finish; job 3d_abc can be checked later.'), { jobId: '3d_abc' });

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
    const receipts = await ledger(workspace);
    assert.equal(receipts.length, 1);
    assert.equal(receipts[0].schema, JOB_SCHEMA);
    assert.equal(receipts[0].conceptImage, join(workspace, 'generated_images', 'call_0.png'));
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
    assert.deepEqual(await ledger(workspace), []);
  } finally {
    await rm(workspace, { recursive: true, force: true });
  }
});
