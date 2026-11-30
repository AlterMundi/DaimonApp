import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { mkdtemp, rm, rmdir, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { museCommandId, observeMuseCapacity, runMuseTurn } from './turn.mjs';

const binary = process.env.MUSE_TEST_BINARY;

test('Muse MSP returns a durable exact session and submits only journaled originals', {
  skip: !binary, timeout: 45_000,
}, async () => {
  const cwd = await mkdtemp(join(tmpdir(), 'muse-msp-native-'));
  try {
    const intended = [];
    const beforeSubmit = async original => { intended.push(original); return true; };
    const options = { binary, cwd, provider: 'echo', env: process.env, beforeSubmit };
    const firstCommand = museCommandId();
    const first = await runMuseTurn({ ...options, commandId: firstCommand, text: 'MSP ECHO ONE' });
    assert.equal(first.phase, 'completed', first.reason);
    assert.ok(first.text.includes('MSP ECHO ONE'));
    assert.equal(first.commandId, firstCommand);

    const secondCommand = museCommandId();
    const second = await runMuseTurn({ ...options, unrestricted: true, nativeSessionId: first.sessionId,
      commandId: secondCommand, text: 'MSP ECHO TWO' });
    assert.equal(second.phase, 'completed', second.reason);
    assert.equal(second.sessionId, first.sessionId);
    assert.notEqual(second.nativeTurn, first.nativeTurn);
    assert.ok(second.text.includes('MSP ECHO TWO'));
    assert.deepEqual(intended, [
      { sessionId: first.sessionId, commandId: firstCommand },
      { sessionId: first.sessionId, commandId: secondCommand },
    ]);

    const denied = await runMuseTurn({ ...options, nativeSessionId: first.sessionId,
      commandId: museCommandId(), text: 'Keep this unsent', beforeSubmit: async () => false });
    assert.deepEqual(denied, { phase: 'not_submitted', reason: 'gateway_submission_not_recorded' });

    const missing = await runMuseTurn({ ...options, nativeSessionId: randomUUID(),
      commandId: museCommandId(), text: 'Do not replace this missing session' });
    assert.deepEqual(missing, { phase: 'not_submitted', reason: 'muse_native_session_unconfirmed' });
    assert.equal(intended.length, 2);
  } finally {
    await rmdir(cwd);
  }
});

test('Muse uses the effective browser login independently of usage telemetry', async () => {
  const cwd = await mkdtemp(join(tmpdir(), 'muse-subscription-'));
  try {
    const fixture = join(cwd, 'muse');
    const sessionId = randomUUID();
    await writeFile(fixture, `#!${process.execPath}
const assert = require('node:assert/strict');
const readline = require('node:readline');
assert.equal(process.argv[2], 'serve');
assert.ok(process.argv.includes('muse-wonder-1.0-contributor'));
if (!process.env.MUSE_TEST_USAGE) {
  assert.ok(process.argv.includes('--disable-sandbox'));
  assert.ok(process.argv.includes('--trust-workspace'));
}
const respond = (id, result) => console.log(JSON.stringify({jsonrpc:'2.0', id, result}));
readline.createInterface({input:process.stdin}).on('line', line => {
  const request = JSON.parse(line);
  switch (request.method) {
    case 'initialize':
      assert.equal(request.params.capabilities.experimentalApi, true);
      return respond(request.id, {schema:{version:1},sessionDurability:'durable',experimentalApi:true});
    case 'initialized': return;
    case 'account/read': return respond(request.id, {state:process.env.MUSE_TEST_ACCOUNT,credentialRequired:true});
    case 'usage/refresh': {
      const mode = process.env.MUSE_TEST_USAGE;
      assert.ok(mode && process.env.MUSE_TEST_ACCOUNT === 'accountLogin');
      const now = Date.now();
      const window = {resetsAtMs:now + 60_000, usedPercent:mode === 'exhausted' ? 100 : 6};
      return respond(request.id, mode === 'missing' ? {} : {
        subscriptionActive: mode !== 'inactive',
        usage:{observedAtMs:mode === 'stale' ? now - 300_000 : now, window, weekly:window}
      });
    }
    case 'session/start':
      assert.equal(process.env.MUSE_TEST_USAGE, undefined);
      assert.equal(process.env.MUSE_TEST_ACCOUNT, 'accountLogin');
      assert.equal(request.params.approvalMode, 'allowAll');
      return respond(request.id, {session:{sessionId:${JSON.stringify(sessionId)},
        workspaceRoot:process.cwd(),status:'idle',approvalMode:{mode:'allowAll'}}});
    case 'turn/start': {
      const turnId = request.params.commandId;
      const work = process.env.MUSE_TEST_WORK;
      if (work) console.log(JSON.stringify({jsonrpc:'2.0',method:work==='draft' ? 'item/completed' : 'item/started',
        params:{sessionId:request.params.sessionId,item:{
          kind:work==='draft' ? 'agentMessage' : 'toolCall',text:work==='draft' ? 'Intermediate answer' : undefined,
          turnId:work==='foreign' ? 'another-turn' : turnId,
        }}}));
      respond(request.id, {commandId:turnId, turnId, status:'accepted', disposition:'started', startedNewTurn:true});
      const message = process.env.MUSE_TEST_PROVIDER_MESSAGE;
      const error = message
        ? {kind:'modelError',requestDenied:true,message}
        : {kind:'modelError',requestDenied:true,quota:{limitKind:'tierLimit',resetsAtMs:1796049047100}};
      console.log(JSON.stringify({jsonrpc:'2.0',method:'turn/completed',params:{
        sessionId:request.params.sessionId,turnId,terminal:'failed',error,
      }}));
      return;
    }
    default: process.exit(42);
  }
});
`, { mode: 0o700 });
    const allowed = [];
    for (const state of ['apiKey', 'envKey', 'loggedOut', 'accountLogin']) {
      const outcome = await runMuseTurn({
        binary: fixture, cwd, provider: 'meta', model: 'muse-wonder-1.0-contributor',
        env: {MUSE_TEST_ACCOUNT: state}, commandId: museCommandId(), text: 'Keep this original retained',
        timeoutMs: 5000,
        beforeSubmit(selected) { allowed.push(selected); return false; },
      });
      assert.deepEqual(outcome, {phase: 'not_submitted', reason: state === 'accountLogin'
        ? 'gateway_submission_not_recorded' : 'muse_subscription_credential_required'});
    }
    assert.deepEqual(allowed.map(row => row.sessionId), [sessionId]);
    for (const usage of ['available', 'exhausted', 'missing', 'stale', 'inactive']) {
      const observed = await observeMuseCapacity({
        binary: fixture, cwd, provider: 'meta', model: 'muse-wonder-1.0-contributor',
        env: {MUSE_TEST_ACCOUNT:'accountLogin', MUSE_TEST_USAGE:usage},
      });
      if (usage === 'available') assert.ok(observed?.availableUntilMs > Date.now());
      else assert.equal(observed, null);
    }
    assert.equal(await observeMuseCapacity({
      binary: fixture, cwd, provider: 'meta', model: 'muse-wonder-1.0-contributor',
      env: {MUSE_TEST_ACCOUNT:'apiKey', MUSE_TEST_USAGE:'available'},
    }), null);
    const commandId = museCommandId();
    const limited = await runMuseTurn({
      binary: fixture, cwd, provider: 'meta', model: 'muse-wonder-1.0-contributor',
      env: {MUSE_TEST_ACCOUNT:'accountLogin'}, commandId, text:'A synthetic subscription limit',
      timeoutMs:5000, beforeSubmit:() => true,
    });
    assert.deepEqual(limited, {
      phase:'subscription_limited', sessionId, commandId, nativeTurn:commandId, terminalObserved:true,
      limit:{window:'provider_tier',resets_at:1796049048},
    });
    for (const [receipt, expected] of [['tool', true], ['draft', true], ['foreign', undefined]]) {
      const evidence = await runMuseTurn({
        binary: fixture, cwd, provider: 'meta', model: 'muse-wonder-1.0-contributor',
        env: {MUSE_TEST_ACCOUNT:'accountLogin', MUSE_TEST_WORK:receipt},
        commandId: museCommandId(), text:'Check the exact native work receipt',
        timeoutMs:5000, beforeSubmit:() => true,
      });
      assert.equal(evidence.phase, 'subscription_limited');
      assert.equal(evidence.workObserved, expected);
    }
    for (const [message, limit] of [
      ['API error 429: Subscription quota exhausted. Your usage window resets at 2026-11-30T09:10:47Z.',
        {window:'provider_tier',resets_at:1796029847}],
      ['API error 429: Request rate too high.', undefined],
    ]) {
      const commandId = museCommandId();
      const outcome = await runMuseTurn({
        binary: fixture, cwd, provider: 'meta', model: 'muse-wonder-1.0-contributor',
        env: {MUSE_TEST_ACCOUNT:'accountLogin', MUSE_TEST_PROVIDER_MESSAGE:message},
        commandId, text:'An isolated provider failure', timeoutMs:5000, beforeSubmit:() => true,
      });
      assert.equal(outcome.phase, limit ? 'subscription_limited' : 'uncertain');
      assert.deepEqual(outcome.limit, limit);
      assert.equal(outcome.workObserved, undefined);
    }
  } finally {
    await rm(cwd, { recursive: true, force: true });
  }
});
