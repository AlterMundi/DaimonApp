import assert from 'node:assert/strict';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';

import { createMatrixStatusBroker, probeFoundation } from './matrix-broker.mjs';

test('the Claude tool reads the fixed owner body and rejects later generation drift', async () => {
  const dir = await mkdtemp(join(tmpdir(), 'claude-broker-'));
  try {
    const observation = join(dir, 'body.json');
    const command = [process.execPath, '-e', `
      const { readFileSync } = require('node:fs');
      if (process.argv[2] !== '--body-status') process.exit(1);
      const request = JSON.parse(readFileSync(0, 'utf8'));
      const status = JSON.parse(readFileSync(process.argv[1], 'utf8'));
      if (request.source.being_ref !== status.being_ref
          || request.source.embodiment_id !== status.local_origin.embodiment_id) process.exit(1);
      process.stdout.write(JSON.stringify(status));
    `, '--', observation];
    const expectedBody = {
      beingRef: 'fixture-being', embodimentId: 'fixture-body',
      incarnationId: 'fixture-live', manifestHash: 'fixture-manifest',
    };
    const status = {
      schema: 'dm.runtime.status/v1', integrity: 'ok', being_ref: expectedBody.beingRef,
      manifest_hash: expectedBody.manifestHash,
      local_origin: {
        embodiment_id: expectedBody.embodimentId, incarnation_id: expectedBody.incarnationId,
      },
    };
    await writeFile(observation, JSON.stringify(status));
    const broker = createMatrixStatusBroker({
      command, expectedBody, createSdkMcpServer: value => value,
      tool: (name, _description, _schema, call) => ({ name, call }),
    });
    expectedBody.beingRef = 'replacement';
    command[0] = '/does-not-exist';

    assert.deepEqual(await broker.readStatus(), status);
    assert.deepEqual(broker.server.tools.map(({ name }) => name), ['daimon_status']);
    const selected = await broker.server.tools[0].call({ source: expectedBody });
    assert.deepEqual(JSON.parse(selected.content[0].text), status);

    for (const drift of [
      { ...status, manifest_hash: 'another-manifest' },
      { ...status, local_origin: { ...status.local_origin, incarnation_id: 'another-incarnation' } },
    ]) {
      await writeFile(observation, JSON.stringify(drift));
      const refused = await broker.server.tools[0].call({});
      assert.deepEqual(refused, {
        isError: true, content: [{ type: 'text', text: 'Matrix body unavailable.' }],
      });
    }
  } finally {
    await rm(dir, { recursive: true });
  }
});

const PROBED = { beingRef: 'b', embodimentId: 'e', incarnationId: 'i', manifestHash: 'm' };

/** A Matrix client that takes `delay` ms to start. */
function client(delay, being = PROBED.beingRef) {
  return { command: process.execPath, args: ['-e', `
    const answer = (id, result) => process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id, result }) + '\\n');
    setTimeout(() => require('node:readline').createInterface({ input: process.stdin }).on('line', line => {
      const { id } = JSON.parse(line);
      if (id === 1) answer(1, { protocolVersion: '2025-06-18' });
      if (id === 2) answer(2, { isError: false, structuredContent: { ok: true, result: {
        schema: 'dm.runtime.status/v1', integrity: 'ok', being_ref: '${being}', manifest_hash: 'm',
        local_origin: { embodiment_id: 'e', incarnation_id: 'i' } } } });
    }), ${delay});
  `] };
}

test('a slow Matrix client is waited for, and another body is refused', async () => {
  const { signal } = new AbortController();
  // Longer than the 8 s that refused messages on a loaded host.
  assert.equal(await probeFoundation(client(9_000), PROBED, tmpdir(), signal), true);
  assert.equal(await probeFoundation(client(0, 'other'), PROBED, tmpdir(), signal), false);
});

/** Runs `script` in a client that ignores SIGTERM and keeps its output open for 20 s. */
const stubborn = script => ({ command: process.execPath, args: ['-e',
  `process.on('SIGTERM', () => {}); setTimeout(() => {}, 20_000); ${script}`] });

async function timed(probe) {
  const started = Date.now();
  return { answer: await probe, ms: Date.now() - started };
}

test('the limit ends a client that hangs, ignores SIGTERM or left a child on its output', async () => {
  const { signal } = new AbortController();
  for (const server of [
    client(20_000),
    stubborn(''),
    stubborn(`require('node:child_process').spawn('sleep', ['5'], { stdio: ['ignore', 'inherit', 'ignore'] });`),
  ]) {
    const { answer, ms } = await timed(probeFoundation(server, PROBED, tmpdir(), signal, 1_000));
    assert.equal(answer, false);
    assert.ok(ms < 4_000, `ended after ${ms} ms`);
  }
});

test('a client that answered and ignores SIGTERM does not hold the turn', async () => {
  const { args } = client(0);
  const { answer, ms } = await timed(probeFoundation(stubborn(args[1]), PROBED, tmpdir(), new AbortController().signal));
  assert.equal(answer, true);
  assert.ok(ms < 5_000, `ended after ${ms} ms`);
});

test('the end of the turn ends its probe', async () => {
  const stop = new AbortController();
  setTimeout(() => stop.abort(), 300);
  const { answer, ms } = await timed(probeFoundation(stubborn(''), PROBED, tmpdir(), stop.signal));
  assert.equal(answer, false);
  assert.ok(ms < 4_000, `ended after ${ms} ms`);
});
