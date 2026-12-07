import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { mkdtemp, realpath, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

import { frames, writeFrame } from '../worker-pipes.mjs';

const WORKER = fileURLToPath(new URL('./gateway-worker.mjs', import.meta.url));
const schema = 'daimon-gateway.muse-turn/v1';

/** An MSP host whose running turn works, then waits for one correction. */
async function steeringHost(dir) {
  const fixture = join(dir, 'muse');
  await writeFile(fixture, `#!${process.execPath}
const fs = require('node:fs');
const readline = require('node:readline');
const out = value => console.log(JSON.stringify({jsonrpc:'2.0', ...value}));
let running;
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
      running = {sessionId:request.params.sessionId, turnId};
      out({id:request.id, result:{commandId:turnId, turnId, status:'accepted', disposition:'started', startedNewTurn:true}});
      out({method:'item/completed', params:{...running, item:{kind:'userMessage', turnId}}});
      return out({method:'item/started', params:{...running, item:{kind:'reasoning', turnId}}});
    }
    case 'turn/steer':
      fs.writeFileSync(${JSON.stringify(join(dir, 'steer'))}, JSON.stringify(request.params));
      out({id:request.id, result:{commandId:request.params.commandId, status:'accepted', turnId:running.turnId}});
      out({method:'item/completed', params:{...running, item:{kind:'agentMessage', messagePhase:'finalAnswer',
        turnId:running.turnId, text:'Both handled.'}}});
      return out({method:'turn/completed', params:{...running, terminal:'completed'}});
    default: process.exit(42);
  }
});
`, { mode: 0o700 });
  return fixture;
}

test('Muse worker reports acceptance and a native steer receipt to Gateway', { timeout: 15_000 }, async () => {
  const dir = await realpath(await mkdtemp(join(tmpdir(), 'muse-worker-steer-')));
  try {
    const binary = await steeringHost(dir);
    const profile = join(dir, 'profile.json');
    await writeFile(profile, JSON.stringify({ binary, home: dir, provider: 'meta', model: 'muse-wonder-1.0-contributor' }),
      { mode: 0o600 });
    const child = spawn(process.execPath, [WORKER, '--profile', profile], { stdio: ['pipe', 'pipe', 'inherit'] });
    const output = frames(child.stdout);
    const next = async () => (await output.next()).value;
    const correlation = { schema, inputId: randomUUID(), sessionId: randomUUID() };
    await writeFrame(child.stdin, { ...correlation, type: 'start', text: 'Root original', body: {},
      workspace: dir, resumeNativeSessionId: null, topicId: '7' });
    const prepare = await next();
    assert.equal(prepare.type, 'prepare_submission');
    assert.equal(prepare.inputAcceptance, true);
    assert.equal(prepare.workAcceptance, true);
    assert.equal(prepare.steering, true);
    await writeFrame(child.stdin, { ...correlation, type: 'submission_decision', committed: true,
      longTurn: true, observeAcceptance: true, requireWork: true, steering: true });
    assert.deepEqual(await next(), { ...correlation, type: 'steer_ready' });
    const steer = randomUUID();
    await writeFrame(child.stdin, { ...correlation, type: 'steer', id: steer, text: 'And the bridge' });
    const received = [await next(), await next(), await next()];
    assert.deepEqual(received[0], { ...correlation, type: 'input_accepted',
      nativeSessionId: '018f0000-0000-4000-8000-000000000001' });
    assert.deepEqual(received[1], { ...correlation, type: 'steer_accepted', ids: [steer] });
    assert.equal(received[2].type, 'outcome');
    assert.equal(received[2].outcome.phase, 'completed');
    assert.deepEqual(received[2].outcome.steerSubmitted, [steer]);
    child.stdin.end();
    await new Promise(resolve => child.once('close', resolve));
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});
