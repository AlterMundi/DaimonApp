import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { randomUUID } from 'node:crypto';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { frames, writeFrame } from '../worker-pipes.mjs';
import { museCommandId, runMuseTurn } from './turn.mjs';

const binary = process.env.MUSE_TEST_BINARY;

test('Muse MSP returns a durable exact session and submits only journaled originals', {
  skip: !binary, timeout: 45_000,
}, async () => {
  const cwd = await mkdtemp(join(tmpdir(), 'muse-msp-native-'));
  try {
    const intended = [];
    const receipts = [];
    const beforeSubmit = async original => { intended.push(original); return true; };
    const options = { binary, cwd, provider: 'echo', env: { HOME: cwd, PATH: '/usr/bin:/bin' }, beforeSubmit,
      onInputAccepted(sessionId) { receipts.push(sessionId); } };
    const firstCommand = museCommandId();
    const first = await runMuseTurn({ ...options, commandId: firstCommand, text: 'MSP ECHO ONE' });
    assert.equal(first.phase, 'completed', first.reason);
    assert.ok(first.text.includes('MSP ECHO ONE'));
    assert.equal(first.commandId, firstCommand);
    assert.deepEqual(receipts, [first.sessionId]);

    const secondCommand = museCommandId();
    const second = await runMuseTurn({ ...options, nativeSessionId: first.sessionId,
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
    assert.deepEqual(receipts, [first.sessionId, first.sessionId]);
  } finally {
    await rm(cwd, { recursive: true, force: true });
  }
});

test('Muse accepts a replacement session-scoped MCP catalog on exact resume', {
  skip: !binary, timeout: 20_000,
}, async t => {
  const cwd = await mkdtemp(join(tmpdir(), 'muse-msp-catalog-'));
  t.after(() => rm(cwd, { recursive: true, force: true }));
  const signal = AbortSignal.timeout(15_000);
  let sessionId;
  for (const name of ['first_fixture', 'resumed_fixture']) {
    const child = spawn(binary, ['serve', '--provider', 'echo', '--disable-shell', '--disable-write'], {
      cwd, env: { HOME: cwd, PATH: '/usr/bin:/bin' }, signal, stdio: ['pipe', 'pipe', 'ignore'],
    });
    const exited = once(child, 'close');
    const pipe = frames(child.stdout);
    const send = value => writeFrame(child.stdin, { jsonrpc: '2.0', ...value }, signal);
    async function read(match) {
      for (;;) {
        const { done, value } = await pipe.next();
        assert.equal(done, false, 'Muse host closed before the selected receipt');
        if (match(value)) return value;
      }
    }
    async function request(id, method, params) {
      await send({ id, method, params });
      const reply = await read(frame => frame.id === id);
      assert.ok(reply.result, JSON.stringify(reply.error));
      return reply.result;
    }
    try {
      const host = await request(1, 'initialize', {
        clientInfo: { name: 'daimon_fixture', version: '1' },
        capabilities: { requestedCapabilities: ['sessionMcp'], experimentalApi: true },
      });
      assert.ok(host.grantedCapabilities.includes('sessionMcp'));
      await send({ method: 'initialized' });
      const opened = await request(2, sessionId ? 'session/resume' : 'session/start', {
        commandId: museCommandId(), recoveryMode: 'off',
        ...(sessionId ? { sessionId, excludeItems: true } : { workspaceRoot: cwd, approvalMode: 'denyUnmatched' }),
        config: { mcpServers: { [name]: { transport: 'stdio', command: '/usr/bin/true', mode: 'optional' } } },
      });
      if (sessionId) assert.equal(opened.session.sessionId, sessionId);
      sessionId = opened.session.sessionId;
      const catalog = JSON.stringify(await request(3, 'mcpServer/list', { sessionId }));
      assert.ok(catalog.includes(name));
      if (name === 'resumed_fixture') assert.ok(!catalog.includes('first_fixture'));
      const turn = await request(4, 'turn/start', {
        sessionId, commandId: museCommandId(), input: [{ type: 'text', text: 'Durable catalog fixture.' }],
      });
      const final = await read(frame => frame.method === 'turn/completed'
        && frame.params.sessionId === sessionId && frame.params.turnId === turn.turnId);
      assert.equal(final.params.terminal, 'completed');
    } finally {
      child.stdin.end();
      await pipe.return();
      await exited;
    }
  }
});

test('Muse retains a Meta original when the effective credential has no subscription', async () => {
  const cwd = await mkdtemp(join(tmpdir(), 'muse-subscription-'));
  try {
    const binary = join(cwd, 'muse');
    await writeFile(binary, `#!/bin/sh
[ "$*" = "usage --json" ] || exit 42
printf '%s\n' '{"allowance":null,"reason":"api_key","schemaVersion":1}'
`, { mode: 0o700 });
    const outcome = await runMuseTurn({
      binary, cwd, provider: 'meta', model: 'muse-wonder-1.0-contributor',
      commandId: museCommandId(), text: 'Keep this original retained',
      beforeSubmit() { assert.fail('Unqualified account reached the Gateway journal'); },
    });
    assert.deepEqual(outcome, {
      phase: 'not_submitted', reason: 'muse_subscription_credential_required',
    });
  } finally {
    await rm(cwd, { recursive: true, force: true });
  }
});

test('Muse fences receipts and interrupts to the selected native turn', { timeout: 8_000 }, async t => {
  const cwd = await mkdtemp(join(tmpdir(), 'muse-msp-receipt-'));
  t.after(() => rm(cwd, { recursive: true, force: true }));
  const stub = join(cwd, 'muse');
  const sessionId = randomUUID();
  const turnId = randomUUID();
  await writeFile(stub, `#!${process.execPath}
const { createInterface } = require('node:readline');
const assert = require('node:assert/strict');
const sessionId = ${JSON.stringify(sessionId)};
const turnId = ${JSON.stringify(turnId)};
let cancellation = false;
const send = (packet) => console.log(JSON.stringify({jsonrpc:'2.0', ...packet}));
createInterface({input:process.stdin}).on('line', line => {
  const {id, method, params} = JSON.parse(line);
  if (method === 'initialize') {
    send({id,result:{schema:{version:1},sessionDurability:'durable'}});
  } else if (method === 'session/start') {
    send({id,result:{session:{sessionId,workspaceRoot:params.workspaceRoot,status:'idle'}}});
  } else if (method === 'turn/start') {
    cancellation = params.input[0].text === 'Fixture held original.';
    const commandId = params.commandId;
    const receipt = {kind:'userMessage',turnId,commandId,text:params.input[0].text};
    for (const [target,item] of [['other-session',receipt],
        [sessionId,{...receipt,turnId:'other-turn'}],
        [sessionId,{...receipt,commandId:'other-command'}],
        [sessionId,{...receipt,text:'a different original'}]]) {
      send({method:'item/completed',params:{sessionId:target,item}});
    }
    send({id,result:{commandId,turnId,startedNewTurn:true,status:'accepted',disposition:'started'}});
    if (cancellation) {
      send({method:'item/completed',params:{sessionId,item:receipt}});
    } else {
      send({method:'item/completed',params:{sessionId,item:{
        kind:'agentMessage',messagePhase:'finalAnswer',text:'Fixture answer.',turnId,
      }}});
      send({method:'turn/completed',params:{sessionId,turnId,terminal:'completed'}});
    }
  } else if (method === 'turn/interrupt') {
    assert.equal(cancellation, true);
    assert.equal(params.sessionId, sessionId);
    assert.equal(params.turnId, turnId);
    assert.match(params.commandId, /^[0-9a-f-]{14}7/);
    send({id,result:{commandId:params.commandId,status:'accepted'}});
    send({method:'turn/completed',params:{sessionId,turnId,terminal:'cancelled'}});
  }
});
`, { mode: 0o700 });
  const outcome = await runMuseTurn({
    binary: stub, cwd, provider: 'echo', commandId: museCommandId(), text: 'Fixture original.',
    beforeSubmit: () => true, onInputAccepted: () => assert.fail('Unrelated native receipt'),
  });
  assert.equal(outcome.phase, 'completed');
  assert.equal(outcome.text, 'Fixture answer.');

  const cancel = new AbortController();
  const commandId = museCommandId();
  const cancelled = await runMuseTurn({
    binary: stub, cwd, provider: 'echo', commandId, text: 'Fixture held original.',
    beforeSubmit: () => true, onInputAccepted: () => cancel.abort(), interruptSignal: cancel.signal,
    timeoutMs: 5_000,
  });
  assert.deepEqual(cancelled, { phase: 'interrupted', commandId, sessionId, nativeTurn: turnId });

  const profilePath = join(cwd, 'profile.json');
  await writeFile(profilePath, JSON.stringify({ binary: stub, home: cwd, provider: 'echo', model: null }),
    { mode: 0o600 });
  const adapter = fileURLToPath(new URL('./gateway-worker.mjs', import.meta.url));
  const worker = spawn(process.execPath, [adapter, '--profile', profilePath],
    { stdio: ['pipe', 'pipe', 'ignore'] });
  t.after(() => worker.kill());
  const exited = once(worker, 'close');
  const timeout = AbortSignal.timeout(5_000);
  const pipe = frames(worker.stdout);
  const correlation = { schema: 'daimon-gateway.muse-turn/v1',
    inputId: randomUUID(), sessionId: randomUUID() };
  await writeFrame(worker.stdin, { ...correlation, type: 'start', text: 'Fixture held original.',
    body: {}, workspace: cwd, resumeNativeSessionId: null }, timeout);
  const { value: prepared } = await pipe.next();
  assert.equal(prepared.nativeSessionId, sessionId);
  assert.equal(prepared.inputAcceptance, true);
  assert.equal(prepared.targetedInterrupt, true);
  await writeFrame(worker.stdin, { ...correlation, type: 'submission_decision', committed: true,
    observeAcceptance: true, targetedInterrupt: true }, timeout);
  assert.deepEqual((await pipe.next()).value,
    { ...correlation, type: 'input_accepted', nativeSessionId: sessionId });
  await writeFrame(worker.stdin, { ...correlation, type: 'interrupt' }, timeout);
  assert.deepEqual((await pipe.next()).value, { ...correlation, type: 'outcome',
    outcome: { phase: 'interrupted', commandId: prepared.commandId, sessionId, nativeTurn: turnId } });
  assert.equal((await exited)[0], 0);
});

test('Muse applies workspace trust only when the owner profile enables it', async t => {
  const cwd = await mkdtemp(join(tmpdir(), 'muse-workspace-trust-'));
  t.after(() => rm(cwd, { recursive: true, force: true }));
  const stub = join(cwd, 'muse');
  await writeFile(stub, '#!/bin/sh\nprintf "%s\\n" "$@" > host-arguments\n', { mode: 0o700 });
  const profilePath = join(cwd, 'profile.json');
  const adapter = fileURLToPath(new URL('./gateway-worker.mjs', import.meta.url));
  const options = { binary: stub, home: cwd, provider: 'echo', model: null };
  const signal = AbortSignal.timeout(5_000);
  for (const trustWorkspace of [undefined, true]) {
    await writeFile(profilePath, JSON.stringify({ ...options, trustWorkspace }), { mode: 0o600 });
    const worker = spawn(process.execPath, [adapter, '--profile', profilePath], {
      stdio: ['pipe', 'pipe', 'ignore'], signal,
    });
    const exited = once(worker, 'close');
    await writeFrame(worker.stdin, {
      schema: 'daimon-gateway.muse-turn/v1', type: 'start', inputId: randomUUID(),
      sessionId: randomUUID(), workspace: cwd, text: 'Fixture.', body: {}, resumeNativeSessionId: null,
    }, signal);
    assert.equal((await exited)[0], 0);
    const args = (await readFile(join(cwd, 'host-arguments'), 'utf8')).trim().split('\n');
    assert.equal(args.includes('--trust-workspace'), trustWorkspace === true);
    assert.ok(args.includes('--disable-write') && args.includes('--disable-shell'));
  }
});
