import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { createHash, randomUUID } from 'node:crypto';
import { mkdir, mkdtemp, readFile, rm, rmdir, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import {
  lastPromptTokens, museCommandId, observeMuseCapacity, quotaRunEvidence, readSystemPromptAppend, runMuseTurn,
  validLeanResume, validMuseMcpServers,
} from './turn.mjs';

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
    // No durable session log: the refusal may have followed work.
    assert.deepEqual(limited, {
      phase:'subscription_limited', reason:'quota_exhausted', sessionId, commandId, nativeTurn:commandId,
      terminalObserved:true, workObserved:true, quotaResumeBound:false, steerSubmitted:[],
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
      assert.equal(outcome.workObserved, limit ? true : undefined);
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


// Records shaped like Muse 1.4.26's durable session log (observed 2026-12-06).
const run = (runId, event) => ({schema_version:1, record_type:'event', payload_type:'runtime.session',
  payload:{kind:'run', run_id:runId, event}});
const task = (runId, event) => ({schema_version:1, record_type:'event', payload_type:'runtime.session',
  payload:{kind:'task', run_id:runId, task_id:runId, event}});
const refusal = runId => task(runId, {kind:'status', details:{facets:[
  {attempt:1, error_kind:'tier_limit', http_status:429, kind:'external_attempt', max_attempts:10,
    operation:'model.response', system:'meta'}], phase:'stream_failed'}});
const modelStep = (runId, tokens) => run(runId, {kind:'model_completed', estimated_prompt_tokens:tokens,
  usage:{input_tokens:tokens, cached_tokens:0, output_tokens:12}});
const jsonl = records => records.map(record => JSON.stringify(record)).join('\n') + '\n';

test('Muse quota evidence separates a refused request from a run that worked', async () => {
  const dir = await mkdtemp(join(tmpdir(), 'muse-quota-evidence-'));
  try {
    const log = join(dir, 'session.jsonl');
    const [refused, worked, earlier] = [museCommandId(), museCommandId(), museCommandId()];
    await writeFile(log, jsonl([
      run(earlier, {kind:'started'}), modelStep(earlier, 150_000), run(earlier, {kind:'terminal', terminal:'completed'}),
      run(refused, {kind:'started'}), refusal(refused),
      run(refused, {kind:'terminal', terminal:'failed', reason:'API error 429: Subscription quota exhausted.'}),
      // A transaction keeps its records as nested children.
      {children:[run(worked, {kind:'started'}), modelStep(worked, 210_000)]
        .map(record => ({record_json: JSON.stringify(record)}))},
      {schema_version:1, payload_type:'tool_batch.effect.started', payload:{}},
      refusal(worked), run(worked, {kind:'terminal', terminal:'failed'}),
    ]));
    assert.deepEqual(await quotaRunEvidence(log, refused), {refused:true, work:false});
    assert.deepEqual(await quotaRunEvidence(log, worked), {refused:true, work:true});
    assert.deepEqual(await quotaRunEvidence(log, museCommandId()), {refused:false, work:false});
    assert.equal(await lastPromptTokens(log), 210_000);
    await assert.rejects(quotaRunEvidence('relative.jsonl', refused), TypeError);
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test('Muse lean resume validates the offered seed exactly', () => {
  const text = 'Topic checkpoint.';
  const sha256 = createHash('sha256').update(text).digest('hex');
  assert.ok(validLeanResume({thresholdTokens:120_000, seed:{sha256, text}}));
  assert.ok(!validLeanResume({thresholdTokens:120_000, seed:{sha256:'0'.repeat(64), text}}));
  assert.ok(!validLeanResume({thresholdTokens:12, seed:{sha256, text}}));
  assert.ok(!validLeanResume({thresholdTokens:120_000, seed:{sha256, text}, extra:true}));
  const marked = '[end Gateway continuity block]';
  assert.ok(!validLeanResume({thresholdTokens:120_000,
    seed:{sha256:createHash('sha256').update(marked).digest('hex'), text:marked}}));
});

/** An MSP fixture host with a durable log per session. */
async function fixtureHost(dir) {
  const fixture = join(dir, 'muse');
  await writeFile(fixture, `#!${process.execPath}
const fs = require('node:fs');
const path = require('node:path');
const crypto = require('node:crypto');
const readline = require('node:readline');
const dir = ${JSON.stringify(dir)};
fs.appendFileSync(path.join(dir, 'hosts'), 'host\\n');
fs.appendFileSync(path.join(dir, 'argv'), JSON.stringify(process.argv.slice(2)) + '\\n');
let running;
let steers = 0;
const respond = (id, result) => console.log(JSON.stringify({jsonrpc:'2.0', id, result}));
const send = (method, params) => console.log(JSON.stringify({jsonrpc:'2.0', method, params}));
const record = (log, value) => fs.appendFileSync(log, JSON.stringify(value) + '\\n');
const session = id => ({sessionId:id, path:path.join(dir, id + '.jsonl'), workspaceRoot:process.cwd(),
  status:'idle', approvalMode:{mode:'allowAll'}});
readline.createInterface({input:process.stdin}).on('line', line => {
  const request = JSON.parse(line);
  switch (request.method) {
    case 'initialize':
      return respond(request.id, {schema:{version:1},sessionDurability:'durable',experimentalApi:true});
    case 'initialized': return;
    case 'account/read': return respond(request.id, {state:'accountLogin',credentialRequired:true});
    case 'session/resume':
      if (!fs.existsSync(path.join(dir, request.params.sessionId + '.jsonl'))) process.exit(43);
      return respond(request.id, {session:session(request.params.sessionId)});
    case 'session/start': {
      const id = crypto.randomUUID();
      fs.writeFileSync(path.join(dir, id + '.jsonl'), '');
      return respond(request.id, {session:session(id)});
    }
    case 'turn/steer': {
      fs.appendFileSync(path.join(dir, 'steers'), JSON.stringify(request.params) + '\\n');
      const text = request.params.input[0].text;
      if (!running || request.params.expectedTurnId !== running.turnId || text.includes('REFUSE')) {
        console.log(JSON.stringify({jsonrpc:'2.0', id:request.id, error:{code:-32030,
          message:'turn is not running', data:{kind:'commandRejected'}}}));
      } else {
        respond(request.id, {commandId:request.params.commandId, status:'accepted', turnId:running.turnId});
        send('item/completed', {...running, item:{kind:'userMessage', turnId:running.turnId, text}});
      }
      if (++steers === 2) {
        send('item/completed', {...running, item:{kind:'agentMessage', messagePhase:'finalAnswer',
          turnId:running.turnId, text:'Fixture reply with the correction.'}});
        send('turn/completed', {...running, terminal:'completed'});
        running = undefined;
      }
      return;
    }
    case 'turn/start': {
      const turnId = request.params.commandId;
      const log = path.join(dir, request.params.sessionId + '.jsonl');
      fs.appendFileSync(path.join(dir, 'inputs'), JSON.stringify(request.params) + '\\n');
      const run = event => record(log, {payload_type:'runtime.session', payload:{kind:'run', run_id:turnId, event}});
      run({kind:'started'});
      respond(request.id, {commandId:turnId, turnId, status:'accepted', disposition:'started', startedNewTurn:true});
      const params = {sessionId:request.params.sessionId, turnId};
      send('item/completed', {...params, item:{kind:'userMessage', turnId, text:'original'}});
      if (process.env.MUSE_TEST_MODE === 'quota') {
        record(log, {payload_type:'runtime.session', payload:{kind:'task', run_id:turnId, event:{kind:'status',
          details:{facets:[{kind:'external_attempt', http_status:429, error_kind:'tier_limit'}]}}}});
        run({kind:'terminal', terminal:'failed'});
        return send('turn/completed', {...params, terminal:'failed', error:{kind:'modelError',
          message:'API error 429 [request_id=fixture]: Subscription quota exhausted. Your usage window resets at 2026-12-07T00:00:00Z. (rate_limit_error)'}});
      }
      if (process.env.MUSE_TEST_MODE === 'steer') {
        // Work starts, then the turn waits for two corrections.
        running = params;
        return send('item/started', {...params, item:{kind:'reasoning', turnId}});
      }
      run({kind:'model_completed', usage:{input_tokens:Number(process.env.MUSE_TEST_TOKENS ?? 1000)}});
      run({kind:'terminal', terminal:'completed'});
      send('item/completed', {...params, item:{kind:'agentMessage', messagePhase:'finalAnswer', turnId, text:'Fixture reply.'}});
      return send('turn/completed', {...params, terminal:'completed'});
    }
    default: process.exit(42);
  }
});
`, { mode: 0o700 });
  return fixture;
}

test('Muse reports a quota refusal before work as a bound resume point', async () => {
  const dir = await mkdtemp(join(tmpdir(), 'muse-quota-bound-'));
  try {
    const binary = await fixtureHost(dir);
    const options = { binary, cwd: dir, provider: 'meta', model: 'muse-wonder-1.0-contributor', timeoutMs: 5000,
      beforeSubmit: () => true };
    const first = await runMuseTurn({ ...options, env: {}, commandId: museCommandId(), text: 'Create history' });
    assert.equal(first.phase, 'completed', first.reason);
    const commandId = museCommandId();
    const limited = await runMuseTurn({ ...options, env: { MUSE_TEST_MODE: 'quota' }, commandId,
      nativeSessionId: first.sessionId, text: 'Refused original' });
    assert.deepEqual(limited, {
      phase:'subscription_limited', reason:'quota_exhausted', sessionId:first.sessionId, commandId,
      nativeTurn:commandId, terminalObserved:true, workObserved:false, quotaResumeBound:true, steerSubmitted:[],
      limit:{window:'provider_tier', resets_at:1796601600},
    });
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test('Muse starts a fresh seeded session when the retained context exceeds the threshold', async () => {
  const dir = await mkdtemp(join(tmpdir(), 'muse-lean-resume-'));
  try {
    const binary = await fixtureHost(dir);
    const submitted = [];
    const options = { binary, cwd: dir, provider: 'meta', model: 'muse-wonder-1.0-contributor', timeoutMs: 5000,
      beforeSubmit: selected => { submitted.push(selected); return true; } };
    const first = await runMuseTurn({ ...options, env: { MUSE_TEST_TOKENS: '200000' },
      commandId: museCommandId(), text: 'Large history' });
    assert.equal(first.phase, 'completed', first.reason);
    const text = 'Checkpoint: the guitar round is half done.';
    const leanResume = { thresholdTokens: 120_000, seed: { sha256: createHash('sha256').update(text).digest('hex'), text } };

    // Below the threshold the retained session continues.
    const small = await runMuseTurn({ ...options, env: { MUSE_TEST_TOKENS: '1000' }, commandId: museCommandId(),
      nativeSessionId: first.sessionId, text: 'Small turn', leanResume: { ...leanResume, thresholdTokens: 300_000 } });
    assert.equal(small.phase, 'completed', small.reason);
    assert.equal(small.sessionId, first.sessionId);
    assert.equal(small.leanResume, undefined);

    const grow = await runMuseTurn({ ...options, env: { MUSE_TEST_TOKENS: '250000' }, commandId: museCommandId(),
      nativeSessionId: first.sessionId, text: 'Grow the context' });
    assert.equal(grow.sessionId, first.sessionId);
    const hostsBefore = (await readFile(join(dir, 'hosts'), 'utf8')).split('\n').filter(Boolean).length;
    const commandId = museCommandId();
    const lean = await runMuseTurn({ ...options, env: {}, commandId, nativeSessionId: first.sessionId,
      text: 'Continue the guitar round', leanResume });
    assert.equal(lean.phase, 'completed', lean.reason);
    assert.notEqual(lean.sessionId, first.sessionId);
    const receipt = { previousNativeSessionId: first.sessionId, contextTokens: 250_000, thresholdTokens: 120_000,
      seedSha256: leanResume.seed.sha256 };
    assert.deepEqual(lean.leanResume, receipt);
    assert.deepEqual(submitted.at(-1), { sessionId: lean.sessionId, commandId, leanResume: receipt });
    // A second host started the fresh session; the old log is untouched.
    const hostsAfter = (await readFile(join(dir, 'hosts'), 'utf8')).split('\n').filter(Boolean).length;
    assert.equal(hostsAfter - hostsBefore, 2);
    const inputs = (await readFile(join(dir, 'inputs'), 'utf8')).trim().split('\n').map(line => JSON.parse(line));
    const sent = inputs.at(-1).input[0].text;
    assert.ok(sent.startsWith('[Gateway continuity block sha256:' + leanResume.seed.sha256 + ']\n'), sent);
    assert.ok(sent.includes(text) && sent.endsWith('[end Gateway continuity block]\n\nContinue the guitar round'), sent);
    assert.equal(await lastPromptTokens(join(dir, first.sessionId + '.jsonl')), 250_000);

    await assert.rejects(runMuseTurn({ ...options, env: {}, commandId: museCommandId(), text: 'No session to slim',
      leanResume }), TypeError);
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});


test('Muse reports native work as acceptance and steers later originals into the running turn', async () => {
  const dir = await mkdtemp(join(tmpdir(), 'muse-steer-'));
  try {
    const binary = await fixtureHost(dir);
    const accepted = [];
    const receipts = [];
    const ready = [];
    const commandId = museCommandId();
    const [first, refused] = [randomUUID(), randomUUID()];
    const outcome = await runMuseTurn({
      binary, cwd: dir, provider: 'meta', model: 'muse-wonder-1.0-contributor', timeoutMs: 5000,
      env: { MUSE_TEST_MODE: 'steer' }, commandId, text: 'Root original', beforeSubmit: () => true,
      onInputAccepted(sessionId) { accepted.push(sessionId); },
      steers: {
        listen(submit) {
          ready.push(true);
          void (async () => {
            await submit({ id: first, text: 'Also check the bridge' });
            await submit({ id: refused, text: 'REFUSE this one' });
          })();
          return () => ready.push(false);
        },
        onAccepted(id) { receipts.push(id); },
      },
    });
    assert.equal(outcome.phase, 'completed', outcome.reason);
    assert.equal(outcome.text, 'Fixture reply with the correction.');
    // One acceptance, at the first native work, for the exact session.
    assert.deepEqual(accepted, [outcome.sessionId]);
    // The absorbed correction has its native receipt; the refused one is known unsent.
    assert.deepEqual(receipts, [first]);
    assert.deepEqual(outcome.steerSubmitted, [first]);
    assert.deepEqual(ready, [true, false]);
    const sent = (await readFile(join(dir, 'steers'), 'utf8')).trim().split('\n').map(line => JSON.parse(line));
    assert.equal(sent.length, 2);
    for (const steer of sent) {
      assert.equal(steer.expectedTurnId, commandId);
      assert.equal(steer.sessionId, outcome.sessionId);
      assert.notEqual(steer.commandId, commandId);
    }
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test('Muse never reports a quota refusal before work as an accepted original', async () => {
  const dir = await mkdtemp(join(tmpdir(), 'muse-quota-accept-'));
  try {
    const binary = await fixtureHost(dir);
    const options = { binary, cwd: dir, provider: 'meta', model: 'muse-wonder-1.0-contributor', timeoutMs: 5000,
      beforeSubmit: () => true };
    const first = await runMuseTurn({ ...options, env: {}, commandId: museCommandId(), text: 'Create history' });
    const accepted = [];
    const limited = await runMuseTurn({ ...options, env: { MUSE_TEST_MODE: 'quota' }, commandId: museCommandId(),
      nativeSessionId: first.sessionId, text: 'Refused original', onInputAccepted: id => accepted.push(id),
      steers: { listen: () => undefined, onAccepted() {} } });
    assert.equal(limited.phase, 'subscription_limited');
    assert.equal(limited.quotaResumeBound, true);
    assert.deepEqual(limited.steerSubmitted, []);
    assert.deepEqual(accepted, []);
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test('Muse serves the topic Home publisher as a host MCP setting', async () => {
  const dir = await mkdtemp(join(tmpdir(), 'muse-home-publisher-'));
  try {
    const binary = await fixtureHost(dir);
    const home_publisher = { command: '/usr/bin/env', args: ['-i', 'PATH=/usr/bin:/bin', '/opt/publisher', '--credential', '/grants/7.json'] };
    const outcome = await runMuseTurn({ binary, cwd: dir, provider: 'meta', model: 'muse-wonder-1.0-contributor',
      timeoutMs: 5000, env: {}, commandId: museCommandId(), text: 'Publish the page', beforeSubmit: () => true,
      mcpServers: { home_publisher } });
    assert.equal(outcome.phase, 'completed', outcome.reason);
    const argv = JSON.parse((await readFile(join(dir, 'argv'), 'utf8')).trim().split('\n').at(-1));
    const index = argv.indexOf('mcpServers.home_publisher=' + JSON.stringify(home_publisher));
    assert.ok(index > 0 && argv[index - 1] === '-c', JSON.stringify(argv));
    // The trusted workspace that lets Muse connect it.
    assert.ok(argv.includes('--trust-workspace'));
    assert.ok(!validMuseMcpServers({ home_publisher: { command: 'relative', args: [] } }));
    assert.ok(!validMuseMcpServers({ 'Bad-Name': home_publisher }));
    assert.ok(!validMuseMcpServers({ home_publisher: { ...home_publisher, env: {} } }));
    await assert.rejects(runMuseTurn({ binary, cwd: dir, provider: 'meta', model: 'muse-wonder-1.0-contributor',
      env: {}, commandId: museCommandId(), text: 'x', beforeSubmit: () => true,
      mcpServers: { home_publisher: { command: 'env', args: [] } } }), TypeError);
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});
