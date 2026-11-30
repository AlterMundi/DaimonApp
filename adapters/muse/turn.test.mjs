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
let refused;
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
      const weekly = {resetsAtMs:now + 120_000,
        usedPercent:mode === 'exhausted' ? 100 : mode === 'invalid' ? 101 : 7};
      return respond(request.id, mode === 'missing' ? {} : {
        usage:{observedAtMs:mode === 'stale' ? now - 300_000 : now, window, weekly}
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
      const streamed = work === 'partial' || work === 'foreign-partial';
      if (work && work !== 'usage' && work !== 'input-only') console.log(JSON.stringify({jsonrpc:'2.0',method:work==='draft' ? 'item/completed' : 'item/started',
        params:{sessionId:request.params.sessionId,item:{
          kind:work==='draft' || streamed ? 'agentMessage' : 'toolCall',
          text:work==='draft' ? 'Intermediate answer' : undefined, itemId:'partial-item',
          turnId:work==='foreign' || work==='foreign-partial' ? 'another-turn' : turnId,
        }}}));
      respond(request.id, {commandId:turnId, turnId, status:'accepted', disposition:'started', startedNewTurn:true});
      if (streamed) console.log(JSON.stringify({jsonrpc:'2.0',method:'item/delta',
        params:{sessionId:request.params.sessionId,itemId:'partial-item',delta:'Partial answer'}}));
      const readback = process.env.MUSE_TEST_READBACK;
      const message = process.env.MUSE_TEST_PROVIDER_MESSAGE;
      const error = message
        ? {kind:'modelError',requestDenied:true,message}
        : {kind:'modelError',requestDenied:true,quota:{limitKind:'tierLimit',resetsAtMs:1796049047100}};
      if (readback) {
        error.retryable = true;
        refused = {turnId,terminal:'failed',error};
      }
      console.log(JSON.stringify({jsonrpc:'2.0',method:'turn/completed',params:{
        sessionId:request.params.sessionId,turnId,terminal:'failed',error,
        ...(['usage','input-only'].includes(work) ? {usage:{inputTokens:12,outputTokens:work==='usage' ? 1 : 0}} : {}),
      }}));
      return;
    }
    case 'session/read': {
      const mode = process.env.MUSE_TEST_READBACK;
      const sessionId = request.params.sessionId;
      const original = {kind:'userMessage',turnId:refused.turnId,commandId:refused.turnId};
      const history = {mode:mode==='snapshot' ? 'snapshot' : 'inline',items:[original]};
      if (mode === 'more-items') history.items.push({...original,kind:'toolCall'});
      if (mode === 'foreign-original') original.commandId = 'another-command';
      return respond(request.id, {
        session:{sessionId,status:'idle',activeTurnId:null}, lastTurn:refused, history,
      });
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
    for (const usage of ['available', 'exhausted', 'invalid', 'missing', 'stale']) {
      const observed = await observeMuseCapacity({
        binary: fixture, cwd, provider: 'meta', model: 'muse-wonder-1.0-contributor',
        env: {MUSE_TEST_ACCOUNT:'accountLogin', MUSE_TEST_USAGE:usage},
      });
      if (usage === 'available') assert.deepEqual(Object.keys(observed), ['availableUntilMs']);
      else if (usage === 'exhausted') {
        assert.deepEqual(Object.keys(observed), ['exhaustedUntilMs']);
        assert.ok(observed.exhaustedUntilMs > Date.now() + 60_000);
      } else assert.equal(observed, null);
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
    for (const [receipt, expected] of [
      ['tool', true], ['draft', true], ['partial', true], ['usage', true],
      ['foreign', undefined], ['foreign-partial', undefined], ['input-only', undefined],
    ]) {
      const evidence = await runMuseTurn({
        binary: fixture, cwd, provider: 'meta', model: 'muse-wonder-1.0-contributor',
        env: {MUSE_TEST_ACCOUNT:'accountLogin', MUSE_TEST_WORK:receipt},
        commandId: museCommandId(), text:'Check the exact native work receipt',
        timeoutMs:5000, beforeSubmit:() => true,
      });
      assert.equal(evidence.phase, 'subscription_limited');
      assert.equal(evidence.workObserved, expected);
    }
    for (const [readback, expected] of [
      ['original', false], ['more-items', undefined], ['snapshot', undefined],
      ['foreign-original', undefined],
    ]) {
      const evidence = await runMuseTurn({
        binary: fixture, cwd, provider: 'meta', model: 'muse-wonder-1.0-contributor',
        env: {MUSE_TEST_ACCOUNT:'accountLogin', MUSE_TEST_READBACK:readback},
        commandId: museCommandId(), text:'Check the durable readback after quota refusal',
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
