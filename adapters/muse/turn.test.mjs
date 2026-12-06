import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { createHash, randomUUID } from 'node:crypto';
import { mkdir, mkdtemp, rm, rmdir, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { museCommandId, observeMuseCapacity, readSystemPromptAppend, runMuseTurn } from './turn.mjs';

const exec = promisify(execFile);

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
    for (const usage of ['available', 'exhausted', 'missing', 'stale']) {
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


const fixtureLog = fileURLToPath(new URL('./fixtures/system-prompt-append-session.jsonl', import.meta.url));

test('Muse readback returns the system prompt append recorded for each native run', async () => {
  // Recorded from Muse Code 1.4.25 serve --provider echo: two hosts set
  // run.system_prompt_append, the third resumed without it.
  const runs = {
    '01a23c97-c45e-7f63-b484-92937bd4e52a': 'ID-ONE',
    '01a23c97-c6ca-7dce-ae10-923d451f676e': 'ID-TWO',
    // The session keeps its last append when a later host omits the setting.
    '01a23c97-c903-7fbc-adea-d4213c8365b4': 'ID-TWO',
  };
  for (const [run, text] of Object.entries(runs)) {
    assert.equal(await readSystemPromptAppend(fixtureLog, run), text);
  }
  assert.equal(await readSystemPromptAppend(fixtureLog, museCommandId()), undefined);
  await assert.rejects(readSystemPromptAppend('relative.jsonl', museCommandId()), TypeError);
});

test('Muse places the standing identity at the system rank and reports its durable readback', async () => {
  const cwd = await mkdtemp(join(tmpdir(), 'muse-standing-identity-'));
  try {
    const fixture = join(cwd, 'muse');
    const log = join(cwd, 'session.jsonl');
    const sessionId = randomUUID();
    await writeFile(fixture, String.raw`#!${process.execPath}
const assert = require('node:assert/strict');
const fs = require('node:fs');
const readline = require('node:readline');
const flag = process.argv.indexOf('-c');
assert.ok(flag > 0);
const [key, ...value] = process.argv[flag + 1].split('=');
assert.equal(key, 'run.system_prompt_append');
const append = JSON.parse(value.join('='));
const recorded = process.env.MUSE_TEST_RECORDED ?? append;
const respond = (id, result) => console.log(JSON.stringify({jsonrpc:'2.0', id, result}));
const record = payload_type => payload => fs.appendFileSync(${JSON.stringify(log)},
  JSON.stringify({schema_version:1, record_type:'event', payload_type, payload}) + '\n');
readline.createInterface({input:process.stdin}).on('line', line => {
  const request = JSON.parse(line);
  switch (request.method) {
    case 'initialize':
      return respond(request.id, {schema:{version:1},sessionDurability:'durable',experimentalApi:true});
    case 'initialized': return;
    case 'account/read': return respond(request.id, {state:'accountLogin',credentialRequired:true});
    case 'session/start':
      return respond(request.id, {session:{sessionId:${JSON.stringify(sessionId)}, path:${JSON.stringify(log)},
        workspaceRoot:process.cwd(),status:'idle',approvalMode:{mode:'allowAll'}}});
    case 'turn/start': {
      const turnId = request.params.commandId;
      record('runtime.session.metadata')({kind:'metadata',record:{system_prompt_append:{source:'settings',text:recorded}}});
      record('runtime.session')({kind:'run',run_id:turnId,event:{kind:'started'}});
      respond(request.id, {commandId:turnId, turnId, status:'accepted', disposition:'started', startedNewTurn:true});
      const params = {sessionId:request.params.sessionId, turnId};
      console.log(JSON.stringify({jsonrpc:'2.0',method:'item/completed',params:{...params,
        item:{kind:'agentMessage',messagePhase:'finalAnswer',turnId,text:'Fixture reply.'}}}));
      console.log(JSON.stringify({jsonrpc:'2.0',method:'turn/completed',params:{...params,terminal:'completed'}}));
      return;
    }
    default: process.exit(42);
  }
});
`, { mode: 0o700 });
    const identity = 'Fixture standing identity.\nSecond line.\n';
    const run = env => runMuseTurn({
      binary: fixture, cwd, provider: 'meta', model: 'muse-wonder-1.0-contributor', env,
      commandId: museCommandId(), text: 'Synthetic original', timeoutMs: 5000,
      systemPromptAppend: identity, beforeSubmit: () => true,
    });
    const completed = await run({});
    assert.equal(completed.phase, 'completed', completed.reason);
    assert.equal(completed.standingIdentitySha256, createHash('sha256').update(identity).digest('hex'));
    // Muse keeps the settings text without its trailing newline (observed on
    // muse 1.4.26, 2026-12-06): still the selected identity, digest of the
    // bytes Gateway selected.
    const trimmed = await run({ MUSE_TEST_RECORDED: identity.trim() });
    assert.equal(trimmed.phase, 'completed', trimmed.reason);
    assert.equal(trimmed.standingIdentitySha256, completed.standingIdentitySha256);
    const changed = await run({ MUSE_TEST_RECORDED: 'Another identity.' });
    assert.equal(changed.phase, 'uncertain');
    assert.equal(changed.reason, 'muse_identity_readback_unconfirmed');
    assert.equal(changed.text, undefined);
    await assert.rejects(runMuseTurn({ binary: fixture, cwd, commandId: museCommandId(), text: 'x',
      systemPromptAppend: '', beforeSubmit: () => true }), TypeError);
  } finally {
    await rm(cwd, { recursive: true, force: true });
  }
});

test('real Muse records the standing identity as its system prompt append', {
  skip: !binary, timeout: 45_000,
}, async () => {
  const home = await mkdtemp(join(tmpdir(), 'muse-identity-home-'));
  const cwd = join(home, 'workspace');
  try {
    await mkdir(cwd);
    const identity = 'Fixture standing identity ' + randomUUID() + '.\n';
    const outcome = await runMuseTurn({ binary, cwd, provider: 'echo', env: { HOME: home, PATH: '/usr/bin:/bin' },
      commandId: museCommandId(), text: 'Synthetic original', systemPromptAppend: identity,
      beforeSubmit: async () => true });
    // The echo provider has no base instructions, so Muse refuses the run
    // instead of running it without the system rank text.
    assert.equal(outcome.phase, 'uncertain');
    assert.equal(outcome.reason, 'muse_native_result_unconfirmed');
    const { stdout } = await exec('find', [home, '-path', '*' + outcome.sessionId + '/session.jsonl']);
    // Muse stores the settings text trimmed; the worker accepts exactly that.
    assert.equal(await readSystemPromptAppend(stdout.trim(), outcome.nativeTurn), identity.trim());
  } finally {
    await rm(home, { recursive: true, force: true });
  }
});
